use super::{
    Binary, Chat, CheckedWorkspace, Scratch, TurnError, WorkspaceAccess, command, install_image,
    open_binary, private_json, read_zone_mark, relay, session_id, spawn_job, tools::Workspace,
    write_private, write_profile,
};
use crate::turn::TurnTrace;
use agent_social_local_ipc::windows::{PipeListener, connect_with_server_pid};
use agent_social_runtime::llm::FailureCode;
use axum::{
    Json, Router,
    body::Bytes,
    extract::ConnectInfo,
    http::{StatusCode, header},
    routing::{get, post},
};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
    env,
    fs::File,
    future::pending,
    io::{self, BufRead, Read, Write},
    net::{Ipv4Addr, SocketAddr},
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::{TcpListener, windows::named_pipe::NamedPipeServer},
    process::Command,
    time::timeout,
};
use uuid::Uuid;

const MAX_CALLS: usize = 12;
const MAX_FRAME: usize = 512 << 10;
const MAX_RESULT: usize = 1 << 20;

pub(super) fn allowed(access: WorkspaceAccess) -> &'static [&'static str] {
    match access {
        WorkspaceAccess::None => &[],
        WorkspaceAccess::ProjectRead(_) => &["agentgrep", "read"],
        WorkspaceAccess::Read => &["agentgrep", "read", "bash"],
        WorkspaceAccess::Full => &["agentgrep", "read", "bash", "write"],
    }
}

pub(super) fn exact_tools(request: &[u8], allowed: &[&str]) -> bool {
    let Ok(body) = serde_json::from_slice::<Value>(request) else {
        return false;
    };
    body["functions"].is_null()
        && body["web_search_options"].is_null()
        && body["tools"].as_array().is_some_and(|tools| {
            tools.len() == allowed.len()
                && allowed.iter().all(|name| {
                    tools
                        .iter()
                        .any(|tool| tool["type"] == "function" && tool["function"]["name"] == *name)
                })
        })
}

pub(crate) fn bridge() -> io::Result<()> {
    let denied = || io::Error::from(io::ErrorKind::PermissionDenied);
    let directory = env::var_os("JCODE_RUNTIME_DIR").ok_or_else(denied)?;
    let nonce = env::var("SAIRN_EXEC_NONCE")
        .ok()
        .and_then(|value| Uuid::parse_str(&value).ok())
        .ok_or_else(denied)?;
    let expected = env::var("SAIRN_EXEC_PARENT")
        .ok()
        .and_then(|value| value.parse::<u32>().ok())
        .ok_or_else(denied)?;
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(async {
            let (mut pipe, pid) = connect_with_server_pid(Path::new(&directory)).await?;
            if expected != pid {
                return Err(denied());
            }
            pipe.write_all(nonce.as_bytes()).await?;
            let mut input = io::stdin().lock();
            let mut output = io::stdout().lock();
            let mut pipe = BufReader::new(pipe);
            let mut bytes = Vec::new();
            loop {
                bytes.clear();
                if input
                    .by_ref()
                    .take(MAX_FRAME as u64)
                    .read_until(b'\n', &mut bytes)?
                    == 0
                {
                    return Ok(());
                }
                if !bytes.ends_with(b"\n") {
                    return Err(denied());
                }
                pipe.write_all(&bytes).await?;
                bytes.clear();
                (&mut pipe)
                    .take(MAX_RESULT as u64 + 1)
                    .read_until(b'\n', &mut bytes)
                    .await?;
                if !bytes.ends_with(b"\n") {
                    return Err(denied());
                }
                output.write_all(&bytes)?;
                output.flush()?;
            }
        })
}

pub(super) fn install(scratch: &Scratch) -> Result<File, TurnError> {
    #[cfg(test)]
    let worker = std::path::PathBuf::from(
        env::var_os("SAIRN_TEST_WORKER_WINDOWS").ok_or(TurnError::ToolUnavailable)?,
    );
    #[cfg(not(test))]
    let worker = env::current_exe().map_err(|_| TurnError::ToolUnavailable)?;
    let image = Binary {
        file: open_binary(&worker)?,
        zone: read_zone_mark(&worker)?,
    };
    install_image(image, &scratch.path.join("sh.exe"))
}

pub(super) struct Endpoint {
    listener: PipeListener,
    nonce: Uuid,
}

impl Endpoint {
    pub(super) fn bind(runtime: &Path, command: &mut Command) -> Result<Self, TurnError> {
        let listener = PipeListener::bind(runtime).map_err(|_| TurnError::Isolation)?;
        let nonce = Uuid::new_v4();
        command
            .env("JCODE_EXEC_WORKER", "sairn-jcode-exec")
            .env("JCODE_EXEC_WORKDIR", ".")
            .env("SAIRN_EXEC_NONCE", nonce.simple().to_string())
            .env("SAIRN_EXEC_PARENT", std::process::id().to_string());
        Ok(Self { listener, nonce })
    }

    async fn accept(
        mut self,
        verify: impl Fn(&NamedPipeServer) -> bool,
    ) -> io::Result<BufReader<NamedPipeServer>> {
        let mut pipe = self.listener.accept().await?;
        if !verify(&pipe) {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        let mut nonce = [0; 16];
        pipe.read_exact(&mut nonce).await?;
        if self.nonce.as_bytes() != &nonce {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        Ok(BufReader::new(pipe))
    }
}

#[derive(Default)]
pub(super) struct Audit {
    pub(super) session: Option<String>,
    pub(super) calls: HashMap<String, String>,
    requests: HashSet<u64>,
    delivered: usize,
}

impl Audit {
    pub(super) fn complete(&self) -> bool {
        self.delivered == self.calls.len()
    }

    pub(super) fn confirms(&self, id: &str, name: &str, error: bool) -> bool {
        let Some(dispatched) = self.calls.get(id) else {
            return error;
        };
        let history = name.strip_prefix("functions.").unwrap_or(name);
        dispatched == history
            || matches!(
                (dispatched.as_str(), history),
                ("read", "Read" | "read_file" | "file_read")
                    | ("write", "Write" | "write_file" | "file_write")
                    | ("bash", "Bash" | "shell" | "shell_exec")
                    | ("agentgrep", "Grep" | "grep" | "file_grep")
            )
    }

    fn admit(
        &mut self,
        frame: &Value,
        names: &[&str],
        secrets: &[&str],
    ) -> Result<(), FailureCode> {
        use FailureCode::*;
        if frame["type"] != "call" || frame["working_dir"] != "." || private_json(frame, secrets) {
            return Err(WorkspaceAccessDenied);
        }
        let name = frame["name"]
            .as_str()
            .filter(|name| names.contains(name))
            .ok_or(WorkspaceAccessDenied)?;
        let session = frame["session_id"]
            .as_str()
            .filter(|id| session_id(id))
            .ok_or(ToolCallIdentityInvalid)?;
        let id = frame["id"].as_u64().ok_or(ToolCallIdentityInvalid)?;
        let call = frame["tool_call_id"]
            .as_str()
            .filter(|id| !id.is_empty() && id.len() <= 512 && !id.contains(char::is_control))
            .ok_or(ToolCallIdentityInvalid)?;
        if self.session.get_or_insert_with(|| session.to_owned()) != session {
            return Err(WorkspaceAccessDenied);
        }
        if self.calls.len() >= MAX_CALLS {
            return Err(ToolCallLimit);
        }
        if self.calls.contains_key(call) || !self.requests.insert(id) {
            return Err(ToolCallDuplicate);
        }
        self.calls.insert(call.to_owned(), name.to_owned());
        Ok(())
    }

    pub(super) async fn serve(
        &mut self,
        endpoint: Option<Endpoint>,
        verify: impl Fn(&NamedPipeServer) -> bool,
        workspace: Option<&Workspace>,
        binary: &Path,
        key: &str,
        chat: &Chat,
    ) -> Result<(), TurnError> {
        let (Some(endpoint), Some(workspace)) = (endpoint, workspace) else {
            return pending().await;
        };
        let trace = TurnTrace::current();
        let mut pipe = endpoint
            .accept(verify)
            .await
            .map_err(|_| TurnError::Isolation)?;
        loop {
            let frame = match receive(&mut pipe).await {
                Ok(frame) => frame,
                Err(error) if error.kind() == io::ErrorKind::UnexpectedEof && chat.confirmed() => {
                    return pending().await;
                }
                Err(_) => return Err(TurnError::Isolation),
            };
            let result = async {
                self.admit(&frame, allowed(workspace.access), &[key])?;
                trace.tool_started();
                workspace.execute(&frame, binary, &[key]).await
            }
            .await
            .map_err(|code| {
                trace.fail(code, Some(200));
                TurnError::Isolation
            })?;
            send(&mut pipe, &result)
                .await
                .map_err(|_| TurnError::Isolation)?;
            self.delivered += 1;
        }
    }
}

async fn receive(pipe: &mut BufReader<NamedPipeServer>) -> io::Result<Value> {
    let mut bytes = Vec::new();
    pipe.take(MAX_FRAME as u64)
        .read_until(b'\n', &mut bytes)
        .await?;
    if bytes.is_empty() {
        return Err(io::ErrorKind::UnexpectedEof.into());
    }
    if !bytes.ends_with(b"\n") {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(serde_json::from_slice(&bytes)?)
}

async fn send(pipe: &mut BufReader<NamedPipeServer>, result: &Value) -> io::Result<()> {
    let mut bytes = serde_json::to_vec(result)?;
    if bytes.len() > MAX_RESULT {
        return Err(io::ErrorKind::InvalidData.into());
    }
    bytes.push(b'\n');
    pipe.write_all(&bytes).await
}

pub(super) async fn verify(
    binary: &Path,
    scratch: &Scratch,
    names: &'static [&'static str],
) -> Result<(), TurnError> {
    let home = scratch.path.join("probe-home");
    let runtime = scratch.path.join("probe-runtime");
    let cwd = scratch.path.join("probe-cwd");
    let _guards = [
        Scratch::guarded(&home)?,
        Scratch::guarded(&runtime)?,
        Scratch::guarded(&cwd)?,
    ];
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
        .await
        .map_err(|_| TurnError::Relay)?;
    let SocketAddr::V4(local) = listener.local_addr().map_err(|_| TurnError::Relay)? else {
        return Err(TurnError::Relay);
    };
    let address = local.to_string();
    let capability = Uuid::new_v4().simple().to_string();
    write_profile(&home, &address, &capability, "fixture-model")?;
    let mut launch = command(
        binary,
        &home,
        &runtime,
        &cwd,
        None,
        &address,
        Uuid::new_v4(),
        names,
    )?;
    let endpoint = Endpoint::bind(&runtime, &mut launch)?;
    let calls = names.iter().enumerate().map(|(index, name)| {
        let input = match *name {
            "read" => json!({"file_path":"probe.txt"}),
            "agentgrep" => json!({"mode":"find","query":"probe.txt","path":"."}),
            "bash" => json!({"command":"echo probe"}),
            "write" => json!({"file_path":"probe-output.txt","content":"probe"}),
            _ => unreachable!(),
        };
        json!({"index":index,"type":"function","id":format!("probe_{index}"),"function":{"name":name,"arguments":input.to_string()}})
    }).collect::<Vec<_>>();
    let frame = json!({"choices":[{"index":0,"delta":{"role":"assistant","tool_calls":calls},"finish_reason":"tool_calls"}]});
    write_private(&cwd.join("probe.txt"), b"sairn-probe-only")?;
    let workspace = Workspace {
        root: Arc::new(CheckedWorkspace::open(&cwd)?),
        access: WorkspaceAccess::Read,
        scratch: scratch.path.clone(),
    };
    let mut child = spawn_job(&mut launch).map_err(|_| TurnError::Isolation)?;
    let pid = child.id().ok_or(TurnError::Isolation)?;
    let verify = child.pipe_verifier().map_err(|_| TurnError::Isolation)?;
    let owns = move |peer| matches!(peer, SocketAddr::V4(peer) if relay::owns_connection(pid, peer, local));
    let served = Arc::new(AtomicBool::new(false));
    let app = Router::new()
        .route(
            &format!("/{capability}/v1/models"),
            get(
                move |ConnectInfo(peer): ConnectInfo<SocketAddr>| async move {
                    if !owns(peer) {
                        return Err(StatusCode::FORBIDDEN);
                    }
                    Ok(Json(
                        json!({"object":"list","data":[{"id":"fixture-model","object":"model"}]}),
                    ))
                },
            ),
        )
        .route(
            &format!("/{capability}/v1/chat/completions"),
            post(
                move |ConnectInfo(peer): ConnectInfo<SocketAddr>, body: Bytes| async move {
                    if !owns(peer)
                        || !exact_tools(&body, names)
                        || served.swap(true, Ordering::AcqRel)
                    {
                        return Err(StatusCode::FORBIDDEN);
                    }
                    Ok((
                        [(header::CONTENT_TYPE, "text/event-stream")],
                        format!("data: {frame}\n\ndata: [DONE]\n\n"),
                    ))
                },
            ),
        );
    let check = async {
        let mut pipe = endpoint.accept(verify).await?;
        let mut audit = Audit::default();
        let mut remaining = names.iter().copied().collect::<HashSet<_>>();
        while !remaining.is_empty() {
            let call = receive(&mut pipe).await?;
            if audit.admit(&call, names, &[]).is_err()
                || !remaining.remove(call["name"].as_str().unwrap_or(""))
            {
                return Err(io::Error::from(io::ErrorKind::PermissionDenied));
            }
            let result = if call["name"] == "read" {
                let result = workspace
                    .execute(&call, binary, &[])
                    .await
                    .map_err(|_| io::ErrorKind::PermissionDenied)?;
                if !result["error"].is_null()
                    || !result["output"]
                        .as_str()
                        .is_some_and(|text| text.contains("sairn-probe-only"))
                {
                    return Err(io::Error::from(io::ErrorKind::PermissionDenied));
                }
                result
            } else {
                json!({"type":"result","id":call["id"],"output":"probe"})
            };
            send(&mut pipe, &result).await?;
        }
        Ok(())
    };
    let verified = tokio::select! {
        result = timeout(Duration::from_secs(40), check) => matches!(result, Ok(Ok(()))),
        _ = child.wait() => false,
        _ = axum::serve(listener, app.into_make_service_with_connect_info::<SocketAddr>()) => false,
    };
    child.terminate_job().map_err(|_| TurnError::Isolation)?;
    child.wait().await.map_err(|_| TurnError::Isolation)?;
    verified.then_some(()).ok_or(TurnError::ToolUnavailable)
}

#[cfg(test)]
mod tests {
    use super::super::{PromptRefs, SavedSession};
    use super::*;
    use FailureCode::*;

    fn request(index: usize) -> Value {
        json!({"type":"call","id":index,"tool_call_id":format!("request-{index}"),
            "session_id":"session_1","working_dir":".","name":"read","input":{}})
    }

    #[test]
    fn bridge_checks_grants_identity_and_budget_before_execution() {
        let names = allowed(WorkspaceAccess::Read);
        let mut audit = Audit::default();
        assert_eq!(
            audit.admit(&request(0), &[], &[]),
            Err(WorkspaceAccessDenied)
        );
        assert_eq!(audit.admit(&request(0), names, &[]), Ok(()));
        for (field, value, code) in [
            ("id", json!(0), ToolCallDuplicate),
            ("tool_call_id", json!("request-0"), ToolCallDuplicate),
            ("tool_call_id", Value::Null, ToolCallIdentityInvalid),
            ("session_id", json!("session_2"), WorkspaceAccessDenied),
            ("name", json!("write"), WorkspaceAccessDenied),
            ("working_dir", json!(".."), WorkspaceAccessDenied),
            (
                "input",
                json!({"file_path":"secret"}),
                WorkspaceAccessDenied,
            ),
            ("type", json!("probe_env"), WorkspaceAccessDenied),
            ("type", json!("cancel"), WorkspaceAccessDenied),
        ] {
            let mut call = request(1);
            call[field] = value;
            assert_eq!(audit.admit(&call, names, &["secret"]), Err(code));
        }
        for index in 1..MAX_CALLS {
            assert_eq!(audit.admit(&request(index), names, &[]), Ok(()));
        }
        assert_eq!(
            audit.admit(&request(MAX_CALLS), names, &[]),
            Err(ToolCallLimit)
        );
    }

    #[test]
    fn session_requires_delivered_results_for_this_prompt_and_session() {
        let mut audit = Audit::default();
        audit
            .admit(&request(1), allowed(WorkspaceAccess::Read), &[])
            .unwrap();
        let mut saved = SavedSession {
            snapshot: json!({"id":"session_1", "messages":[
                {"role":"user","content":[{"type":"text","text":"reference"}]},
                {"role":"assistant","content":[{"type":"tool_use","name":"functions.Read","id":"request-1"}]},
                {"role":"user","content":[{"type":"tool_result","tool_use_id":"request-1","content":"text"}]},
                {"role":"assistant","content":[{"type":"text","text":"answer"}]}
            ]}),
            journal: Vec::new(),
            prompts: PromptRefs::default(),
        };
        let confirmed =
            |saved: &SavedSession, audit: &Audit| saved.confirms("reference", "answer", audit);
        assert!(!confirmed(&saved, &audit));
        audit.delivered += 1;
        assert!(confirmed(&saved, &audit));
        assert!(!confirmed(&saved, &Audit::default()));
        assert!(!saved.confirms("other", "answer", &audit));
        assert!(!saved.confirms("reference", "other", &audit));
        for (position, field, replacement) in [
            (1, "name", "write"),
            (1, "name", "unlisted"),
            (2, "tool_use_id", "other"),
            (2, "type", "text"),
        ] {
            let original = saved.snapshot["messages"][position]["content"][0][field].take();
            saved.snapshot["messages"][position]["content"][0][field] = json!(replacement);
            assert!(!confirmed(&saved, &audit));
            saved.snapshot["messages"][position]["content"][0][field] = original;
        }
        saved.snapshot["id"] = json!("other");
        assert!(!confirmed(&saved, &audit));
    }
}
