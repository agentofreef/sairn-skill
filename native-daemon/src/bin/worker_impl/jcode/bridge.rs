use super::{Chat, session_id};
use crate::codex::{
    TurnError, TurnResult,
    darwin::{private_json, private_text},
    project_tools::{self, ProjectTools},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::HashSet,
    fs::{self, Metadata},
    io,
    os::{
        fd::AsRawFd,
        unix::fs::{FileTypeExt, MetadataExt, PermissionsExt},
    },
    process::ExitStatus,
    sync::atomic::{AtomicU32, Ordering},
    time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader},
    net::UnixStream,
    process::{Child, Command},
    time::{sleep, timeout},
};

const CONTROL_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_FRAME: usize = 4 << 20;
const MAX_WIRE: usize = 16 << 20;
const MAX_FRAMES: usize = 16_384;
const MAX_TEXT: usize = 64 << 10;

#[path = "bash.rs"]
mod bash;
#[cfg(test)]
use super::prompt_refs;
pub(crate) use bash::Shell;
#[cfg(not(test))]
#[path = "prompt_refs.rs"]
mod prompt_refs;

#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(transparent)]
pub(crate) struct Prompts(prompt_refs::PromptRefs);

impl Prompts {
    pub(crate) fn add(&mut self, text: &str) -> String {
        prompt_refs::reference(self.0.add(text))
    }

    pub(crate) fn resolve(&self, raw: &[u8], limit: usize) -> Option<Vec<u8>> {
        let mut body: Value = serde_json::from_slice(raw).ok()?;
        let messages = body.get_mut("messages")?.as_array_mut()?;
        let first = messages.iter().position(|message| {
            !matches!(message["role"].as_str(), Some("system" | "developer"))
        })?;
        let context = &messages[first];
        if context["role"] == "user"
            && context.as_object()?.len() == 2
            && let Some(text) = context["content"].as_str()
            && text.starts_with("<system-reminder>\n# Session Context\nDate: ")
            && text.lines().nth(5) == Some("OS: macos")
            && text.ends_with("\n</system-reminder>")
            && !text.contains("sairn-prompt-ref-")
        {
            messages.remove(first);
            return self.0.resolve(&serde_json::to_vec(&body).ok()?, limit);
        }
        self.0.resolve(raw, limit)
    }
}

pub(crate) struct Socket {
    root: tempfile::TempDir,
    main: String,
    debug: String,
}

impl Socket {
    pub(crate) fn new() -> Result<Self, TurnError> {
        let root = tempfile::Builder::new()
            .prefix("sairn-jc-")
            .permissions(fs::Permissions::from_mode(0o700))
            .tempdir_in("/private/tmp")
            .map_err(|_| TurnError::Isolation)?;
        let path = root.path().to_str().ok_or(TurnError::Isolation)?;
        let main = format!("{path}/turn.sock");
        let debug = format!("{path}/turn-debug.sock");
        if debug.len() >= 104 {
            return Err(TurnError::Isolation);
        }
        Ok(Self { root, main, debug })
    }

    pub(crate) fn name(&self) -> &str {
        &self.main
    }

    pub(crate) fn policy(&self, binary: &str) -> String {
        let literal = |path: &str| format!("(literal {})", json!(path));
        let main = literal(&self.main);
        let debug = literal(&self.debug);
        let parent = literal(self.root.path().to_str().expect("checked path"));
        let lock = literal(&format!("{}.daemon.lock", self.main));
        format!(
            "\n(allow file-read-metadata {parent} (literal \"/private/tmp\"))\n\
             (allow file-read* {main})\n\
             (with-filter (process-path {binary})\n\
                 (allow network-outbound (remote unix-socket {main})))\n\
             (allow file-read* {debug} {lock})\n\
             (with-filter (process-path {binary})\n\
                 (allow file-write* {main} {debug} {lock})\n\
                 (allow network-outbound (remote unix-socket {debug}))\n\
                 (allow network-bind (local unix-socket {main}) (local unix-socket {debug}))\n\
                 (allow network-inbound (local unix-socket {main}) (local unix-socket {debug})))",
            binary = json!(binary),
        )
    }

    fn identity(&self, path: &str) -> Result<(u64, u64), TurnError> {
        let uid = unsafe { libc::geteuid() };
        let parent = fs::symlink_metadata(self.root.path()).map_err(|_| TurnError::Isolation)?;
        let entry = fs::symlink_metadata(path).map_err(|_| TurnError::Isolation)?;
        let owned =
            |metadata: &Metadata, mode| metadata.uid() == uid && metadata.mode() & 0o777 == mode;
        if !parent.is_dir()
            || !owned(&parent, 0o700)
            || !entry.file_type().is_socket()
            || !owned(&entry, 0o600)
        {
            return Err(TurnError::Isolation);
        }
        Ok((entry.dev(), entry.ino()))
    }

    async fn connect(&self, pid: u32, identity: (u64, u64)) -> Result<UnixStream, TurnError> {
        if self.identity(&self.main)? != identity {
            return Err(TurnError::Isolation);
        }
        let stream = timeout(CONTROL_TIMEOUT, UnixStream::connect(&self.main))
            .await
            .map_err(|_| TurnError::Isolation)?
            .map_err(|_| TurnError::Isolation)?;
        let mut uid = 0;
        let mut gid = 0;
        let mut peer: libc::pid_t = 0;
        let mut len = std::mem::size_of_val(&peer) as libc::socklen_t;
        let fd = stream.as_raw_fd();
        let same_process = unsafe {
            libc::getpeereid(fd, &mut uid, &mut gid) == 0
                && uid == libc::geteuid()
                && libc::getsockopt(
                    fd,
                    libc::SOL_LOCAL,
                    libc::LOCAL_PEERPID,
                    (&mut peer as *mut libc::pid_t).cast(),
                    &mut len,
                ) == 0
                && len as usize == std::mem::size_of_val(&peer)
                && u32::try_from(peer).ok() == Some(pid)
        };
        if !same_process || self.identity(&self.main)? != identity {
            return Err(TurnError::Isolation);
        }
        Ok(stream)
    }
}

fn exited(pid: u32) -> Result<bool, TurnError> {
    let pid = pid as libc::pid_t;
    loop {
        let mut info: libc::siginfo_t = unsafe { std::mem::zeroed() };
        let status = unsafe {
            libc::waitid(
                libc::P_PID,
                pid as libc::id_t,
                &mut info,
                libc::WEXITED | libc::WNOWAIT | libc::WNOHANG,
            )
        };
        if status == 0 {
            return Ok(unsafe { info.si_pid() } == pid);
        }
        if io::Error::last_os_error().kind() != io::ErrorKind::Interrupted {
            return Err(TurnError::Execution);
        }
    }
}

pub(crate) enum Tools<'a> {
    Native(Shell<'a>),
    Project(ProjectTools<'a>),
    TextOnly,
}

impl Tools<'_> {
    fn configuration(&self) -> Value {
        match self {
            Self::Native(_) => json!({"custom":[bash::definition()]}),
            Self::Project(_) => json!({"enabled":[], "custom":project_tools::definitions()}),
            Self::TextOnly => json!({"enabled":[]}),
        }
    }

    fn confirmed(&self, list: &[Value]) -> bool {
        match self {
            Self::Native(_) => ["bash", "read", "write"]
                .iter()
                .all(|name| list.iter().any(|tool| tool["name"] == *name)),
            Self::Project(_) => {
                list.len() == project_tools::NAMES.len()
                    && project_tools::NAMES
                        .iter()
                        .all(|name| list.iter().any(|tool| tool["name"] == *name))
            }
            Self::TextOnly => list.is_empty(),
        }
    }
}

pub(crate) struct Exchange<'a> {
    pub(crate) cwd: &'a str,
    pub(crate) tools: Tools<'a>,
    pub(crate) previous: Option<&'a str>,
    pub(crate) prompt: &'a str,
    pub(crate) chat: &'a Chat,
    pub(crate) serve_pid: &'a AtomicU32,
    pub(crate) secrets: &'a [&'a str],
}

struct Server {
    process: ManagedProcess,
    identity: (u64, u64),
}

struct ManagedProcess {
    child: Child,
    pid: u32,
}

impl ManagedProcess {
    async fn finish(&mut self) -> Result<ExitStatus, TurnError> {
        while !exited(self.pid)? {
            sleep(Duration::from_millis(10)).await;
        }
        loop {
            if let Some(status) = self.drain()? {
                return Ok(status);
            }
            sleep(Duration::from_millis(10)).await;
        }
    }

    fn drain(&mut self) -> Result<Option<ExitStatus>, TurnError> {
        let pid = self.pid as libc::pid_t;
        if unsafe { libc::killpg(pid, libc::SIGKILL) } != 0
            && !matches!(
                io::Error::last_os_error().raw_os_error(),
                Some(libc::ESRCH | libc::EPERM)
            )
        {
            return Err(TurnError::Execution);
        }
        if !exited(self.pid)? {
            return Ok(None);
        }
        let mut members = [0 as libc::pid_t; 2];
        let count = unsafe {
            *libc::__error() = 0;
            libc::proc_listpgrppids(
                pid,
                members.as_mut_ptr().cast(),
                size_of_val(&members) as libc::c_int,
            )
        };
        if count < 0 || (count == 0 && io::Error::last_os_error().raw_os_error() != Some(0)) {
            return Err(TurnError::Execution);
        }
        if count > members.len() as libc::c_int
            || members
                .into_iter()
                .any(|member| member != 0 && member != pid)
        {
            return Ok(None);
        }
        self.child
            .try_wait()
            .map_err(|_| TurnError::Execution)?
            .map(Some)
            .ok_or(TurnError::Execution)
    }
}

impl Drop for ManagedProcess {
    fn drop(&mut self) {
        while self.child.id().is_some() && !matches!(self.drain(), Ok(Some(_))) {
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

impl Server {
    fn verify(&self, socket: &Socket) -> Result<(), TurnError> {
        if exited(self.process.pid)? {
            return Err(TurnError::Execution);
        }
        if socket.identity(socket.name())? != self.identity {
            return Err(TurnError::Isolation);
        }
        Ok(())
    }

    async fn stop(mut self) -> Result<(), TurnError> {
        let pid = self.process.pid;
        if exited(pid)? || unsafe { libc::kill(pid as libc::pid_t, libc::SIGTERM) } != 0 {
            return Err(TurnError::Execution);
        }
        let status = self.process.finish().await?;
        status.success().then_some(()).ok_or(TurnError::Execution)
    }
}

async fn start_serve(socket: &Socket, mut serve: Command) -> Result<Server, TurnError> {
    let (mut readiness, signal) = UnixStream::pair().map_err(|_| TurnError::Isolation)?;
    let fd = signal.as_raw_fd();
    serve.env("JCODE_READY_FD", fd.to_string());
    unsafe {
        serve.pre_exec(move || {
            if libc::fcntl(fd, libc::F_SETFD, 0) < 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let child = serve.spawn().map_err(|_| TurnError::Isolation)?;
    let pid = child.id().ok_or(TurnError::Isolation)?;
    let process = ManagedProcess { child, pid };
    drop(signal);
    let ready = timeout(CONTROL_TIMEOUT, readiness.read_u8())
        .await
        .map_err(|_| TurnError::Isolation)?
        .map_err(|_| TurnError::Isolation)?;
    if ready != b'R' {
        return Err(TurnError::Isolation);
    }
    let identity = socket.identity(socket.name())?;
    socket.identity(&socket.debug)?;
    Ok(Server { process, identity })
}

pub(crate) async fn launch(
    socket: &Socket,
    serve: Command,
    config: Exchange<'_>,
) -> Result<TurnResult, TurnError> {
    let server = start_serve(socket, serve).await?;
    let mut stream = socket.connect(server.process.pid, server.identity).await?;
    config
        .serve_pid
        .store(server.process.pid, Ordering::Release);
    let (input, output) = stream.split();
    let mut wire = Wire::new(input, output, config.secrets);
    let (attachment, request_id) = timeout(CONTROL_TIMEOUT, wire.prepare(&config))
        .await
        .map_err(|_| TurnError::Execution)??;
    server.verify(socket)?;
    config.chat.arm()?;
    wire.send(
        request_id,
        json!({"type":"message","content":config.prompt}),
    )
    .await?;
    let text = wire.turn(&attachment, request_id, &config.tools).await?;
    if !config.chat.confirmed() {
        return Err(TurnError::Execution);
    }

    server.verify(socket)?;
    timeout(CONTROL_TIMEOUT, server.stop())
        .await
        .map_err(|_| TurnError::Execution)??;
    Ok(TurnResult {
        text,
        session: attachment.session,
    })
}

struct Attachment {
    session: String,
    generation: Option<String>,
    next_turn: u64,
}

struct Wire<'a, Reader, Writer> {
    input: BufReader<Reader>,
    output: Writer,
    secrets: &'a [&'a str],
    remaining: usize,
    frames: usize,
}

impl<'a, Reader: AsyncRead + Unpin, Writer: AsyncWrite + Unpin> Wire<'a, Reader, Writer> {
    fn new(input: Reader, output: Writer, secrets: &'a [&'a str]) -> Self {
        Self {
            input: BufReader::new(input),
            output,
            secrets,
            remaining: MAX_WIRE,
            frames: MAX_FRAMES,
        }
    }

    async fn send(&mut self, id: u64, mut data: Value) -> Result<(), TurnError> {
        data["id"] = json!(id);
        if private_json(&data, self.secrets) {
            return Err(TurnError::Execution);
        }
        let mut frame = serde_json::to_vec(&data).map_err(|_| TurnError::Execution)?;
        frame.push(b'\n');
        self.output
            .write_all(&frame)
            .await
            .map_err(|_| TurnError::Execution)
    }

    async fn frame(&mut self) -> Result<Value, TurnError> {
        let mut raw = Vec::new();
        let bounded = self.remaining.min(MAX_FRAME);
        let count = (&mut self.input)
            .take(bounded as u64 + 1)
            .read_until(b'\n', &mut raw)
            .await
            .map_err(|_| TurnError::Execution)?;
        self.frames = self.frames.checked_sub(1).ok_or(TurnError::Execution)?;
        if count > bounded || !raw.ends_with(b"\n") {
            return Err(TurnError::Execution);
        }
        self.remaining -= count;
        let text = std::str::from_utf8(&raw).map_err(|_| TurnError::Execution)?;
        let frame: Value = serde_json::from_str(text).map_err(|_| TurnError::Execution)?;
        if frame["type"].as_str().is_none()
            || private_text(text, self.secrets)
            || private_json(&frame, self.secrets)
        {
            return Err(TurnError::Execution);
        }
        Ok(frame)
    }

    async fn reply(
        &mut self,
        id: u64,
        kind: &str,
        session: Option<&str>,
    ) -> Result<Value, TurnError> {
        loop {
            let frame = self.frame().await?;
            if frame["id"].as_u64() == Some(id) {
                if frame["type"] == kind {
                    return Ok(frame);
                }
                if kind == "tools"
                    && frame["type"] == "error"
                    && frame["message"] == "Session is busy"
                {
                    return Err(TurnError::Busy);
                }
            }
            notice(&frame, session)?;
        }
    }

    async fn prepare(&mut self, config: &Exchange<'_>) -> Result<(Attachment, u64), TurnError> {
        let mut subscribe = json!({"type":"subscribe", "supports_turn_identity":true,
            "continue_on_disconnect":true});
        if let Some(previous) = config.previous {
            subscribe["target_session_id"] = json!(previous);
            subscribe["client_has_local_history"] = json!(false);
        } else {
            subscribe["working_dir"] = json!(config.cwd);
        }
        const SUBSCRIBE: u64 = 1;
        self.send(SUBSCRIBE, subscribe).await?;
        self.reply(SUBSCRIBE, "ack", config.previous).await?;
        let mut session = None::<String>;
        let mut generation = None;
        let mut next_turn = 1;
        loop {
            let frame = self.frame().await?;
            match frame["type"].as_str() {
                Some("session") if session.is_none() => {
                    let observed = frame_session(&frame)?;
                    if config.previous.is_some_and(|id| id != observed) {
                        return Err(TurnError::InvalidSession);
                    }
                    session = Some(observed.to_owned());
                }
                Some("turn_state") if config.previous.is_some() && generation.is_none() => {
                    if Some(frame_session(&frame)?) != config.previous
                        || !frame.get("turn_id").is_some_and(Value::is_null)
                    {
                        return Err(TurnError::InvalidSession);
                    }
                    generation = Some(turn_generation(&frame)?.to_owned());
                    next_turn = frame["latest_turn_id"]
                        .as_u64()
                        .and_then(|latest| latest.checked_add(1))
                        .ok_or(TurnError::Execution)?;
                }
                Some("history" | "model_changed")
                    if config.previous.is_some() && frame["id"].as_u64() == Some(SUBSCRIBE) =>
                {
                    if frame["type"] == "history" && Some(frame_session(&frame)?) != config.previous
                    {
                        return Err(TurnError::InvalidSession);
                    }
                }
                Some("done") if frame["id"].as_u64() == Some(SUBSCRIBE) => {
                    if session.is_some() {
                        break;
                    }
                    if generation.is_none() {
                        return Err(TurnError::InvalidSession);
                    }
                }
                _ => notice(&frame, config.previous)?,
            }
        }
        let session = session.ok_or(TurnError::InvalidSession)?;
        if config.previous.is_some() && generation.is_none() {
            return Err(TurnError::InvalidSession);
        }
        let expected = Some(session.as_str());
        self.send(2, json!({"type":"state"})).await?;
        self.reply(2, "ack", expected).await?;
        let state = self.reply(2, "state", expected).await?;
        if frame_session(&state)? != session
            || state["is_processing"] != false
            || state["pending_soft_interrupts"].as_u64() != Some(0)
        {
            return Err(TurnError::InvalidSession);
        }

        self.send(3, json!({"type":"ping"})).await?;
        self.reply(3, "ack", expected).await?;
        let pong = self.reply(3, "pong", expected).await?;
        if pong["native_ssh_protocol"] != 1
            || pong["user_connected_session_dirs"][&session] != config.cwd
        {
            return Err(TurnError::InvalidSession);
        }
        self.send(
            4,
            json!({"type":"configure_tools","tools":config.tools.configuration()}),
        )
        .await?;
        self.reply(4, "ack", expected).await?;
        let mut request_id = 5;
        let tools = loop {
            self.send(request_id, json!({"type":"list_tools"})).await?;
            let reply = self.reply(request_id, "tools", expected).await;
            request_id += 1;
            match reply {
                Err(TurnError::Busy) => sleep(Duration::from_millis(50)).await,
                other => break other?,
            }
        };
        if !tools["tools"]
            .as_array()
            .is_some_and(|list| config.tools.confirmed(list))
        {
            return Err(TurnError::ToolUnavailable);
        }
        Ok((
            Attachment {
                session,
                generation,
                next_turn,
            },
            request_id,
        ))
    }

    async fn turn(
        &mut self,
        attachment: &Attachment,
        request_id: u64,
        tools: &Tools<'_>,
    ) -> Result<String, TurnError> {
        let session = Some(attachment.session.as_str());
        self.reply(request_id, "ack", session).await?;
        let identity = loop {
            let frame = self.frame().await?;
            if frame["type"] == "turn_started" {
                let identity = &frame["identity"];
                let generation = turn_generation(identity)?;
                if attachment
                    .generation
                    .as_deref()
                    .is_some_and(|expected| expected != generation)
                    || identity["turn_id"].as_u64() != Some(attachment.next_turn)
                {
                    return Err(TurnError::InvalidSession);
                }
                break identity.clone();
            }
            notice(&frame, session)?;
        };
        let mut text = String::new();
        let mut ended = false;
        let mut calls = HashSet::new();
        let mut pending = HashSet::new();
        loop {
            let frame = self.frame().await?;
            if frame["type"] == "tool_call" {
                if frame_session(&frame)? != attachment.session {
                    return Err(TurnError::InvalidSession);
                }
                let id = frame["call_id"]
                    .as_str()
                    .filter(|id| session_id(id))
                    .ok_or(TurnError::Execution)?;
                if ended || !calls.insert(id.to_owned()) {
                    return Err(TurnError::Execution);
                }
                let result_id = request_id + calls.len() as u64;
                let name = frame["name"].as_str().ok_or(TurnError::Execution)?;
                let response = match tools {
                    Tools::Native(shell) if name == "bash" => {
                        shell.result(id, &frame["input"], self.secrets).await?
                    }
                    Tools::Project(project) => {
                        project
                            .result(id, name, &frame["input"], calls.len(), self.secrets)
                            .await?
                    }
                    _ => return Err(TurnError::Execution),
                };
                self.send(result_id, response).await?;
                pending.insert(result_id);
                continue;
            }
            if frame["type"] == "ack" && frame["id"].as_u64().is_some_and(|id| pending.remove(&id))
            {
                continue;
            }
            if frame["type"] != "turn_event" {
                notice(&frame, session)?;
                continue;
            }
            if frame["identity"] != identity {
                return Err(TurnError::InvalidSession);
            }
            let event = &frame["event"];
            match event["type"].as_str() {
                Some("kv_cache_request" | "retry_rollback" | "tool_exec") => {
                    if event["type"] == "tool_exec" {
                        crate::turn::TurnTrace::current().tool_started();
                    }
                    text.clear();
                    ended = false;
                }
                Some(kind @ ("text_delta" | "text_replace" | "text_suffix_replace")) => {
                    let addition = if kind == "text_suffix_replace" {
                        let old = event["old_text"].as_str().ok_or(TurnError::Execution)?;
                        let prefix = text.strip_suffix(old).ok_or(TurnError::Execution)?.len();
                        text.truncate(prefix);
                        &event["new_text"]
                    } else {
                        if kind == "text_replace" {
                            text.clear();
                        } else if ended {
                            return Err(TurnError::Execution);
                        }
                        &event["text"]
                    };
                    let addition = addition.as_str().ok_or(TurnError::Execution)?;
                    if addition.contains('\0') || addition.len() > MAX_TEXT - text.len() {
                        return Err(TurnError::Execution);
                    }
                    text.push_str(addition);
                }
                Some("message_end") => {
                    ended = matches!(event["stop_reason"].as_str(), Some("stop" | "end_turn"));
                }
                Some("done")
                    if ended
                        && pending.is_empty()
                        && event["id"].as_u64() == Some(request_id)
                        && !text.trim().is_empty()
                        && !private_text(&text, self.secrets) =>
                {
                    return Ok(text.trim().to_owned());
                }
                Some("soft_interrupt_queue") if event["pending"].as_u64() == Some(0) => (),
                Some("pong") if event["id"].as_u64() == Some(0) => (),
                Some(
                    "text_done"
                    | "tool_start"
                    | "tool_input"
                    | "tool_done"
                    | "reasoning_delta"
                    | "reasoning_done"
                    | "connection_phase"
                    | "connection_type"
                    | "status_detail"
                    | "service_tier_reported"
                    | "upstream_provider"
                    | "kv_cache_miss"
                    | "tokens",
                ) => (),
                _ => notice(event, session)?,
            }
        }
    }
}

fn frame_session(frame: &Value) -> Result<&str, TurnError> {
    frame["session_id"]
        .as_str()
        .filter(|id| session_id(id))
        .ok_or(TurnError::InvalidSession)
}

fn turn_generation(frame: &Value) -> Result<&str, TurnError> {
    frame["runtime_generation"]
        .as_str()
        .filter(|id| session_id(id))
        .ok_or(TurnError::InvalidSession)
}

fn notice(frame: &Value, session: Option<&str>) -> Result<(), TurnError> {
    if frame["type"] == "batch_progress" {
        return if Some(frame_session(&frame["progress"])?) == session {
            Ok(())
        } else {
            Err(TurnError::InvalidSession)
        };
    }
    if !matches!(
        frame["type"].as_str(),
        Some(
            "swarm_status"
                | "swarm_plan"
                | "mcp_status"
                | "todos"
                | "side_panel_state"
                | "applet_state"
                | "side_pane_images"
                | "session_renamed"
                | "available_models_updated"
                | "model_usage_updated"
                | "reasoning_effort_changed"
        )
    ) {
        return Err(TurnError::Execution);
    }
    if frame.get("session_id").is_some() && Some(frame_session(frame)?) != session {
        return Err(TurnError::InvalidSession);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::codex::darwin::isolated_jcode_command;
    use tokio::net::{TcpListener, UnixListener};

    const SESSION: &str = "session-exact";
    const SHELL: Shell<'static> = Shell {
        binary: "/private/tmp/fixture-jcode",
        cwd: CWD,
        access: crate::jcode::WorkspaceAccess::Read,
    };
    const GENERATION: &str = "runtime-fresh";
    const CWD: &str = "/synthetic";
    const PROVIDER_KEY: &str = "synthetic-provider-key-bridge";
    const RELAY_KEY: &str = "synthetic-loopback-key-bridge";
    const PROMPT: &str = "synthetic private prompt must not enter the process configuration";

    fn frames(events: impl IntoIterator<Item = Value>) -> Vec<u8> {
        let mut data = Vec::new();
        for event in events {
            serde_json::to_writer(&mut data, &event).unwrap();
            data.push(b'\n');
        }
        data
    }

    #[tokio::test]
    async fn socket_rejects_a_same_uid_listener_with_the_wrong_pid_or_inode() {
        let socket = Socket::new().unwrap();
        let listener = UnixListener::bind(socket.name()).unwrap();
        let mode = fs::Permissions::from_mode(0o600);
        fs::set_permissions(socket.name(), mode.clone()).unwrap();
        let identity = socket.identity(socket.name()).unwrap();
        let pid = std::process::id();
        drop(socket.connect(pid, identity).await.unwrap());
        assert!(matches!(
            socket.connect(pid ^ 1, identity).await,
            Err(TurnError::Isolation)
        ));

        fs::remove_file(socket.name()).unwrap();
        let replacement = UnixListener::bind(socket.name()).unwrap();
        fs::set_permissions(socket.name(), mode).unwrap();
        assert!(matches!(
            socket.connect(pid, identity).await,
            Err(TurnError::Isolation)
        ));
        drop((listener, replacement));
    }

    fn ack(id: u64) -> Value {
        json!({"type":"ack", "id":id})
    }

    fn prepare_frames() -> Vec<Value> {
        vec![
            ack(1),
            json!({"type":"turn_state", "session_id":SESSION, "runtime_generation":GENERATION,
                "turn_id":null, "latest_turn_id":3}),
            json!({"type":"history", "id":1, "session_id":SESSION}),
            json!({"type":"done", "id":1}),
            json!({"type":"session", "session_id":SESSION}),
            json!({"type":"done", "id":1}),
            ack(2),
            json!({"type":"state", "id":2, "session_id":SESSION, "is_processing":false,
                "pending_soft_interrupts":0}),
            ack(3),
            json!({"type":"pong", "id":3, "native_ssh_protocol":1,
                "user_connected_session_dirs":{SESSION:CWD}}),
            ack(4),
            json!({"type":"tools", "id":5, "tools":[{"name":"read"}, {"name":"write"}, {"name":"bash"}, {"name":"glob"}]}),
        ]
    }

    #[tokio::test]
    async fn project_overlay_requires_the_exact_effective_tools_on_resume() {
        let chat = Chat::project();
        let config = Exchange {
            cwd: CWD,
            tools: Tools::Project(ProjectTools {
                root: std::path::Path::new("/private/never-sent"),
                identity: (3, 7),
            }),
            previous: Some(SESSION),
            prompt: PROMPT,
            chat: &chat,
            serve_pid: &AtomicU32::new(0),
            secrets: &[],
        };
        for tools in [
            json!([]),
            json!([{"name":"project_list"},{"name":"project_list"}]),
            json!([{"name":"project_list"},{"name":"project_read"},{"name":"read"}]),
            json!([{"name":"project_read"},{"name":"bash"}]),
        ] {
            let mut replies = prepare_frames();
            replies.last_mut().unwrap()["tools"] = tools;
            let data = frames(replies);
            let mut wire = Wire::new(data.as_slice(), tokio::io::sink(), &[]);
            assert_eq!(
                wire.prepare(&config).await.err(),
                Some(TurnError::ToolUnavailable)
            );
        }
        let mut replies = prepare_frames();
        replies.last_mut().unwrap()["tools"] = project_tools::definitions();
        let data = frames(replies);
        let mut wire = Wire::new(data.as_slice(), Vec::new(), &[]);
        wire.prepare(&config).await.unwrap();
        let output = String::from_utf8(wire.output).unwrap();
        assert!(!output.contains("never-sent"));
        let overlay: Value = serde_json::from_str(output.lines().nth(3).unwrap()).unwrap();
        assert_eq!(overlay["tools"]["enabled"], json!([]));
        assert_eq!(overlay["tools"]["custom"], project_tools::definitions());
    }

    #[tokio::test]
    async fn native_resume_checks_binding_idle_state_and_tools_before_the_prompt() {
        let config = Exchange {
            cwd: CWD,
            tools: Tools::Native(SHELL),
            previous: Some(SESSION),
            prompt: PROMPT,
            chat: &Chat::default(),
            serve_pid: &AtomicU32::new(0),
            secrets: &[],
        };
        let mut busy = prepare_frames();
        busy.last_mut().unwrap()["id"] = json!(6);
        busy.insert(
            11,
            json!({"type":"error", "id":5, "message":"Session is busy"}),
        );
        let data = frames(busy);
        let mut wire = Wire::new(data.as_slice(), Vec::new(), &[]);
        let (attached, next_request) = wire.prepare(&config).await.unwrap();
        assert_eq!(attached.session, SESSION);
        assert_eq!(attached.generation.as_deref(), Some(GENERATION));
        assert_eq!(attached.next_turn, 4);
        assert_eq!(next_request, 7);
        let requests: Vec<Value> = String::from_utf8(wire.output)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert_eq!(
            requests,
            vec![
                json!({"type":"subscribe", "id":1, "target_session_id":SESSION,
                "client_has_local_history":false, "continue_on_disconnect":true, "supports_turn_identity":true}),
                json!({"type":"state", "id":2}),
                json!({"type":"ping", "id":3}),
                json!({"type":"configure_tools", "id":4, "tools":{"custom":[bash::definition()]}}),
                json!({"type":"list_tools", "id":5}),
                json!({"type":"list_tools", "id":6}),
            ]
        );
        for (index, field, value, expected) in [
            (0, "id", json!(2), TurnError::Execution),
            (1, "turn_id", json!(3), TurnError::InvalidSession),
            (
                2,
                "session_id",
                json!("session-unknown"),
                TurnError::InvalidSession,
            ),
            (
                4,
                "session_id",
                json!("session-unknown"),
                TurnError::InvalidSession,
            ),
            (7, "is_processing", json!(true), TurnError::InvalidSession),
            (
                7,
                "pending_soft_interrupts",
                json!(1),
                TurnError::InvalidSession,
            ),
            (
                9,
                "user_connected_session_dirs",
                json!({SESSION:"/other"}),
                TurnError::InvalidSession,
            ),
            (11, "id", json!(4), TurnError::Execution),
            (
                11,
                "tools",
                json!([{"name":"read"}]),
                TurnError::ToolUnavailable,
            ),
        ] {
            let mut replies = prepare_frames();
            replies[index][field] = value;
            let data = frames(replies);
            let mut wire = Wire::new(data.as_slice(), tokio::io::sink(), &[]);
            assert_eq!(wire.prepare(&config).await.err(), Some(expected));
        }
    }

    #[tokio::test]
    async fn native_turn_fences_output_and_refuses_stale_partial_or_interactive_events() {
        let attached = Attachment {
            session: SESSION.into(),
            generation: Some(GENERATION.into()),
            next_turn: 4,
        };
        let identity = json!({"runtime_generation":GENERATION, "turn_id":4});
        let started = json!({"type":"turn_started", "identity":identity});
        let event =
            |payload: Value| json!({"type":"turn_event", "identity":identity, "event":payload});
        let delta = |text: &str| event(json!({"type":"text_delta", "text":text}));
        let end = event(json!({"type":"message_end", "stop_reason":"stop"}));
        let done = event(json!({"type":"done", "id":6}));
        let heartbeat = json!({"type":"pong", "id":0});
        let batch_progress = |session| {
            json!({"type":"batch_progress", "progress":{
                "session_id":session, "tool_call_id":"call-batch", "total":2, "completed":1
            }})
        };
        let secrets = [PROVIDER_KEY];
        let good = frames([
            json!({"type":"available_models_updated"}),
            ack(6),
            started.clone(),
            delta("working"),
            event(json!({"type":"tool_exec"})),
            batch_progress(SESSION),
            event(json!({"type":"kv_cache_request"})),
            delta("discarded attempt"),
            event(json!({"type":"retry_rollback"})),
            delta("ordinary draft"),
            event(heartbeat.clone()),
            event(json!({"type":"text_suffix_replace", "old_text":"draft", "new_text":"answer"})),
            end.clone(),
            done.clone(),
        ]);
        let mut wire = Wire::new(good.as_slice(), tokio::io::sink(), &secrets);
        let trace = crate::turn::TurnTrace::default();
        assert_eq!(
            trace
                .scope(wire.turn(&attached, 6, &Tools::Native(SHELL)))
                .await
                .unwrap(),
            "ordinary answer"
        );
        assert_eq!(trace.tool_count(), 1);

        let mut stale = done.clone();
        stale["identity"]["runtime_generation"] = json!("runtime-stale");
        let mut stale_heartbeat = event(heartbeat.clone());
        stale_heartbeat["identity"]["turn_id"] = json!(3);
        let before_valid_reply =
            |unexpected| vec![unexpected, delta("answer"), end.clone(), done.clone()];
        for (tail, expected) in [
            (vec![delta("unconfirmed")], TurnError::Execution),
            (vec![batch_progress(SESSION)], TurnError::Execution),
            (
                before_valid_reply(batch_progress("wrong-session")),
                TurnError::InvalidSession,
            ),
            (vec![delta("partial"), done.clone()], TurnError::Execution),
            (
                vec![
                    delta("stopped"),
                    end.clone(),
                    event(json!({"type":"turn_stopped"})),
                    done.clone(),
                ],
                TurnError::Execution,
            ),
            (
                vec![
                    delta("incomplete"),
                    event(json!({"type":"message_end", "stop_reason":"length"})),
                    done.clone(),
                ],
                TurnError::Execution,
            ),
            (
                vec![delta("answer"), end.clone(), stale],
                TurnError::InvalidSession,
            ),
            (
                vec![
                    delta("answer"),
                    end.clone(),
                    event(json!({"type":"done", "id":1})),
                ],
                TurnError::Execution,
            ),
            (
                before_valid_reply(json!({"type":"stdin_request"})),
                TurnError::Execution,
            ),
            (
                before_valid_reply(
                    json!({"type":"tool_call","session_id":"other","call_id":"sdk-1","name":"bash","input":{"command":"true"}}),
                ),
                TurnError::InvalidSession,
            ),
            (
                before_valid_reply(
                    json!({"type":"tool_call","session_id":SESSION,"call_id":"sdk-1","name":"unknown","input":{}}),
                ),
                TurnError::Execution,
            ),
            (before_valid_reply(ack(7)), TurnError::Execution),
            (before_valid_reply(heartbeat), TurnError::Execution),
            (
                before_valid_reply(stale_heartbeat),
                TurnError::InvalidSession,
            ),
            (
                before_valid_reply(event(json!({"type":"pong", "id":6}))),
                TurnError::Execution,
            ),
            (
                before_valid_reply(event(json!({"type":"soft_interrupt_queue", "pending":1}))),
                TurnError::Execution,
            ),
            (vec![delta(PROVIDER_KEY)], TurnError::Execution),
            (
                vec![
                    delta("synthetic-provider-"),
                    delta("key-bridge"),
                    end.clone(),
                    done.clone(),
                ],
                TurnError::Execution,
            ),
        ] {
            let data = frames([ack(6), started.clone()].into_iter().chain(tail));
            let mut wire = Wire::new(data.as_slice(), tokio::io::sink(), &secrets);
            assert_eq!(
                wire.turn(&attached, 6, &Tools::Native(SHELL)).await,
                Err(expected)
            );
        }
    }

    #[tokio::test]
    #[ignore = "opt-in official Jcode; private socket and synthetic relay only"]
    async fn official_private_serve_connection_requires_its_ready_socket_and_peer() {
        let binary = fs::canonicalize(crate::jcode::tests::stock()).unwrap();
        super::super::verify_stock(&binary).await.unwrap();
        let binary = binary.to_str().unwrap();
        let home = tempfile::tempdir_in("/private/tmp").unwrap();
        let scratch = tempfile::tempdir_in("/private/tmp").unwrap();
        let socket = Socket::new().unwrap();
        let relay = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = relay.local_addr().unwrap();
        let cwd = home.path().to_str().unwrap();
        let secrets = [PROVIDER_KEY, RELAY_KEY];
        let serve = isolated_jcode_command(
            binary,
            cwd,
            home.path(),
            scratch.path(),
            &socket,
            address.port(),
            &Tools::Native(Shell {
                binary,
                cwd,
                access: crate::jcode::WorkspaceAccess::None,
            }),
            &secrets,
        )
        .unwrap();
        super::super::configure(home.path(), &address.to_string(), "bridge-test").unwrap();
        let command = serve.as_std();
        for value in command.get_args().chain(
            command
                .get_envs()
                .flat_map(|(key, value)| [Some(key), value].into_iter().flatten()),
        ) {
            assert!(!private_text(
                &value.to_string_lossy(),
                &[PROMPT, PROVIDER_KEY, RELAY_KEY]
            ));
        }
        let server = start_serve(&socket, serve).await.unwrap();
        let identity = server.identity;
        let pid = server.process.pid;
        drop(socket.connect(pid, identity).await.unwrap());
        drop(server);
        assert!(matches!(
            socket.connect(pid, identity).await,
            Err(TurnError::Isolation)
        ));
        assert!(
            timeout(Duration::from_millis(50), relay.accept())
                .await
                .is_err()
        );
    }
}
