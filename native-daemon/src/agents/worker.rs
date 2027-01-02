use super::{AgentKey, Failure, Grant, StatusCode, enrollment, ipc, runtime_unavailable, valid_id};
use agent_social_runtime::turn_evidence::LastTurn;
use serde::Deserialize;
use serde_json::Value;
use std::{
    io,
    path::PathBuf,
    process::{Output, Stdio},
    time::{Duration, Instant},
};
use tokio::{io::AsyncWriteExt, process::Command, time::timeout};
#[cfg(unix)]
use {
    std::{os::unix::fs::MetadataExt, process::ExitStatus},
    tokio::{io::AsyncReadExt, time::sleep},
};

#[cfg(windows)]
pub(super) use ipc::windows::JobChild as Child;
#[cfg(unix)]
pub(super) use tokio::process::Child;

const WORKER_CALL_TIMEOUT: Duration = Duration::from_secs(15);
const REGISTRATION_TIMEOUT: Duration = Duration::from_secs(45);

#[derive(Deserialize)]
pub(super) struct Inventory {
    pub(super) entries: Vec<WorkerEntry>,
    pub(super) runtime: Option<Value>,
}

#[derive(Deserialize)]
pub(super) struct WorkerEntry {
    pub(super) base: String,
    pub(super) id: String,
    #[serde(default)]
    alias: String,
    pub(super) settings: Option<Value>,
    pub(super) binding: Option<Value>,
    workspace: Option<Workspace>,
    #[serde(default)]
    pub(super) token: String,
    #[serde(default)]
    pub(super) runnable: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Workspace {
    owner: String,
    available: bool,
    path: PathBuf,
    mode: String,
    access: String,
    #[serde(default)]
    project_only: bool,
    harness: String,
    revision: u64,
    last_turn: Option<Value>,
    inbox_ready: Option<Value>,
}

impl Workspace {
    fn valid_location(&self, alias: &str) -> bool {
        if !self.path.is_absolute() {
            return false;
        }
        if self.mode == "live" {
            return self.harness == "jcode"
                && self.access == "project-read"
                && ipc::valid_project_root(&self.path);
        }
        if !self.path.ends_with(format!("worktree-{alias}")) {
            return false;
        }
        if self.mode == "unlinked" {
            return self.project_only
                && self.harness == "jcode"
                && self.access == "read-only"
                && !self.available;
        }
        !self.project_only && self.access != "project-read"
    }
}

impl WorkerEntry {
    pub(super) fn key(&self) -> AgentKey {
        (self.base.clone(), self.id.clone())
    }

    pub(super) fn inspector_workspace(&self, owner: &str, grant: &Grant) -> Option<Value> {
        let workspace = self.workspace.as_ref()?;
        let binding = self.binding.as_ref()?;
        let device = &grant.device.as_ref()?.id;
        if workspace.owner != owner
            || grant.id != self.id
            || grant.revoked_at.is_some()
            || grant.expires_at? <= chrono::Utc::now()
            || !valid_id(device, "dev_")
            || !valid_id(&grant.topic_id, "topic_")
            || !enrollment::valid_alias(&self.alias)
            || binding["AgentID"] != self.alias
            || binding["ConnectionID"] != self.id
            || binding["DeviceID"] != *device
            || binding["TopicID"] != grant.topic_id
            || !workspace.valid_location(&self.alias)
        {
            return None;
        }
        let capability = match workspace.harness.as_str() {
            "jcode" if agent_social_runtime::JCODE_WORKSPACE => "full",
            "codex" if cfg!(target_os = "macos") => "read",
            _ => "none",
        };
        let mut result = serde_json::json!({
            "alias": self.alias, "deviceId": device, "path": workspace.path,
            "mode": workspace.mode, "access": workspace.access, "harness": workspace.harness,
            "revision": workspace.revision.to_string(), "available": workspace.available, "capability": capability,
        });
        if workspace.project_only {
            result["projectOnly"] = Value::Bool(true);
        }
        if let Some(value) = &workspace.last_turn
            && let Ok(turn) = LastTurn::deserialize(value)
            && turn.valid()
        {
            result["lastTurn"] = serde_json::json!(turn);
        }
        if let Some(ready) = workspace.inbox_ready.as_ref().and_then(Value::as_bool) {
            result["inboxReady"] = Value::Bool(ready);
        }
        Some(result)
    }
}

impl Inventory {
    pub(super) fn mark_revoked(&mut self, base: &str, id: &str) {
        let agents = self
            .runtime
            .as_mut()
            .and_then(|runtime| runtime.get_mut("agents"))
            .and_then(Value::as_array_mut);
        let mut agents = agents.into_iter().flatten();
        for entry in self
            .entries
            .iter_mut()
            .filter(|entry| entry.base == base && entry.id == id)
        {
            entry.token.clear();
            entry.runnable = false;
            if !entry.alias.is_empty()
                && let Some(agent) =
                    agents.find(|agent| agent["id"].as_str() == Some(entry.alias.as_str()))
                && let Some(agent) = agent.as_object_mut()
            {
                agent.insert(
                    "status".into(),
                    Value::String("authorization_required".into()),
                );
                agent.insert("online".into(), Value::Bool(false));
                agent.remove("inboxReady");
                agent.remove("pendingWriteMessage");
            }
        }
    }

    pub(super) fn remove(&mut self, base: &str, id: &str) {
        let agents = self
            .runtime
            .as_mut()
            .and_then(|runtime| runtime.get_mut("agents"))
            .and_then(Value::as_array_mut);
        if let Some(agents) = agents {
            agents.retain(|agent| {
                !self.entries.iter().any(|entry| {
                    entry.base == base
                        && entry.id == id
                        && agent["id"].as_str() == Some(entry.alias.as_str())
                })
            });
        }
        self.entries
            .retain(|entry| entry.base != base || entry.id != id);
    }
}

pub(super) struct WorkerProgram {
    directory: PathBuf,
    pub(super) executable: Option<PathBuf>,
}

impl WorkerProgram {
    pub(super) fn new(directory: PathBuf) -> Self {
        Self {
            directory,
            executable: std::env::current_exe().ok().map(|path| {
                path.with_file_name("agent-social-worker")
                    .with_extension(std::env::consts::EXE_EXTENSION)
            }),
        }
    }

    pub(super) async fn inventory(
        &self,
        inspector: Option<(&str, &str)>,
    ) -> Result<Inventory, Failure> {
        let output = match inspector {
            Some((base, owner)) => self.call(&["roster", base, owner], None).await?,
            None => self.call(&["roster"], None).await?,
        };
        if !output.status.success() {
            return Err(runtime_unavailable());
        }
        let mut inventory: Inventory =
            serde_json::from_slice(&output.stdout).map_err(|_| runtime_unavailable())?;
        if inventory.entries.len() > 65 {
            return Err(runtime_unavailable());
        }
        for entry in &mut inventory.entries {
            entry.base = ipc::normalize_base(&entry.base)
                .filter(|_| valid_id(&entry.id, "agtc_"))
                .ok_or_else(runtime_unavailable)?;
        }
        Ok(inventory)
    }

    pub(super) async fn set(&self, base: &str, id: &str, body: Vec<u8>) -> Result<Value, Failure> {
        let unconfirmed = || {
            Failure::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                "agent_settings_unconfirmed",
            )
        };
        let output = self
            .call(&["set", base, id], Some(body))
            .await
            .map_err(|_| unconfirmed())?;
        match output.status.code() {
            Some(0) => serde_json::from_slice(&output.stdout).map_err(|_| unconfirmed()),
            Some(1) if output.stdout == b"settings_changed\n" => {
                Err(Failure::new(StatusCode::CONFLICT, "settings_changed"))
            }
            Some(2) => Err(Failure::new(
                StatusCode::BAD_REQUEST,
                "invalid_agent_settings",
            )),
            Some(3) => Err(Failure::new(StatusCode::NOT_FOUND, "agent_not_managed")),
            _ => Err(unconfirmed()),
        }
    }

    pub(super) async fn detach(&self, base: &str, id: &str) -> Result<(), Failure> {
        let output = self.call(&["detach", base, id], None).await?;
        output
            .status
            .success()
            .then_some(())
            .ok_or_else(runtime_unavailable)
    }

    pub(super) async fn manage(
        &self,
        base: &str,
        owner: &str,
        body: Vec<u8>,
    ) -> Result<Value, Failure> {
        self.manage_with_timeout(base, owner, body, WORKER_CALL_TIMEOUT)
            .await
    }

    pub(super) async fn register(
        &self,
        base: &str,
        owner: &str,
        body: Vec<u8>,
    ) -> Result<Value, Failure> {
        self.manage_with_timeout(base, owner, body, REGISTRATION_TIMEOUT)
            .await
    }

    async fn manage_with_timeout(
        &self,
        base: &str,
        owner: &str,
        body: Vec<u8>,
        limit: Duration,
    ) -> Result<Value, Failure> {
        use ipc::RegistrationCause;
        let unconfirmed = super::unconfirmed;
        let command = self
            .command(&["manage", base, owner])
            .map_err(|_| unconfirmed().because(RegistrationCause::WorkerUnavailable))?;
        let started = Instant::now();
        let output = manage_output(command, &body, limit)
            .await
            .map_err(|error| {
                unconfirmed().because(match error.kind() {
                    io::ErrorKind::TimedOut => RegistrationCause::Timeout {
                        check: Some(ipc::WorkerTiming {
                            worker_check: ipc::WorkerCheck::WorkerProcess,
                            phase: ipc::WorkerPhase::Process,
                            attempts: 1,
                            elapsed_ms: started.elapsed().as_millis() as u64,
                        }),
                    },
                    _ => RegistrationCause::WorkerIo,
                })
            })?;
        match output.status.code() {
            Some(0) => serde_json::from_slice(&output.stdout).map_err(|_| unconfirmed()),
            Some(exit @ (1 | 2)) => {
                let diagnostic =
                    serde_json::from_slice::<Value>(&output.stdout).unwrap_or_default();
                let upstream = ipc::RegistrationResponse::from_diagnostic(&diagnostic);
                let failure = if exit == 1 {
                    unconfirmed().because(
                        serde_json::from_value(diagnostic)
                            .unwrap_or(RegistrationCause::WorkerExit { worker_exit: 1 }),
                    )
                } else {
                    let reason = diagnostic.get("rejection").unwrap_or(&diagnostic);
                    serde_json::from_value(reason.clone())
                        .map(enrollment::rejection)
                        .unwrap_or_else(|_| {
                            Failure::new(StatusCode::BAD_REQUEST, "agent_management_rejected")
                        })
                };
                Err(match upstream {
                    Some(response) => failure.with_response(response),
                    None => failure,
                })
            }
            Some(3) => Err(super::connection_missing()),
            Some(4) => Err(super::enrollment::session_changed()),
            Some(5) => Err(Failure::new(
                StatusCode::BAD_REQUEST,
                "jcode_model_settings_required",
            )),
            Some(6) => Err(Failure::new(
                StatusCode::BAD_REQUEST,
                "invalid_jcode_env_file",
            )),
            Some(7) => Err(Failure::new(StatusCode::CONFLICT, "settings_changed")),
            Some(worker_exit) => {
                Err(unconfirmed().because(RegistrationCause::WorkerExit { worker_exit }))
            }
            None => Err(unconfirmed().because(RegistrationCause::WorkerIo)),
        }
    }

    pub(super) fn start(&self, base: &str, id: &str) -> Result<Child, Failure> {
        let mut command = self.command(&["run", base, id])?;
        command.stdin(Stdio::piped()).stdout(Stdio::null());
        spawn(&mut command).map_err(|_| runtime_unavailable())
    }

    async fn call(&self, arguments: &[&str], input: Option<Vec<u8>>) -> Result<Output, Failure> {
        let mut command = self.command(arguments)?;
        command.stdin(if input.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        });
        command.stdout(Stdio::piped());
        let mut child = spawn(&mut command).map_err(|_| runtime_unavailable())?;
        timeout(WORKER_CALL_TIMEOUT, async move {
            if let Some(input) = input
                && let Some(mut pipe) = child.stdin.take()
            {
                pipe.write_all(&input).await?;
            }
            child.wait_with_output().await
        })
        .await
        .map_err(|_| runtime_unavailable())?
        .map_err(|_| runtime_unavailable())
    }

    fn command(&self, arguments: &[&str]) -> Result<Command, Failure> {
        let executable = self.executable.as_ref().ok_or_else(runtime_unavailable)?;
        let mut command = Command::new(executable);
        command
            .arg(&self.directory)
            .args(arguments)
            .stderr(Stdio::null())
            .env_clear();
        #[cfg(unix)]
        {
            let metadata = executable
                .symlink_metadata()
                .map_err(|_| runtime_unavailable())?;
            if !metadata.is_file()
                || metadata.nlink() != 1
                || metadata.mode() & 0o6022 != 0
                || metadata.mode() & 0o100 == 0
                || (metadata.uid() != 0 && metadata.uid() != unsafe { libc::geteuid() })
            {
                return Err(runtime_unavailable());
            }
            command.current_dir("/").env("PATH", "/usr/bin:/bin");
            for variable in ["HOME", "TMPDIR"] {
                if let Some(value) = std::env::var_os(variable) {
                    command.env(variable, value);
                }
            }
        }
        #[cfg(windows)]
        {
            ipc::windows::check_private_file(executable).map_err(|_| runtime_unavailable())?;
            let windows = std::env::var_os("SystemRoot")
                .map(PathBuf::from)
                .filter(|path| path.is_absolute())
                .ok_or_else(runtime_unavailable)?;
            command
                .current_dir(executable.parent().ok_or_else(runtime_unavailable)?)
                .env("SystemRoot", &windows)
                .env("WINDIR", &windows)
                .env("PATH", windows.join("System32"));
            for variable in [
                "ProgramW6432",
                "ProgramFiles",
                "LOCALAPPDATA",
                "USERPROFILE",
                "TEMP",
                "TMP",
            ] {
                if let Some(value) = std::env::var_os(variable) {
                    command.env(variable, value);
                }
            }
        }
        if matches!(arguments, ["run" | "manage" | "roster", _, _])
            && let Some(config) = std::env::var_os("AGENT_SOCIAL_CONFIG_DIR")
        {
            command.env("AGENT_SOCIAL_CONFIG_DIR", config);
        }
        if matches!(arguments.first(), Some(&("run" | "manage"))) {
            for &name in agent_social_runtime::llm::ENVIRONMENT {
                if let Some(value) = std::env::var_os(name) {
                    command.env(name, value);
                }
            }
        }
        Ok(command)
    }
}

fn spawn(command: &mut Command) -> io::Result<Child> {
    #[cfg(unix)]
    return command.kill_on_drop(true).spawn();
    #[cfg(windows)]
    ipc::windows::spawn_job(command)
}

#[cfg(windows)]
async fn manage_output(mut command: Command, body: &[u8], limit: Duration) -> io::Result<Output> {
    let mut child = spawn(command.stdin(Stdio::piped()).stdout(Stdio::piped()))?;
    timeout(limit, async {
        if let Some(mut pipe) = child.stdin.take() {
            pipe.write_all(body).await?;
        }
        child.wait_with_output().await
    })
    .await?
}

#[cfg(unix)]
async fn manage_output(mut command: Command, body: &[u8], limit: Duration) -> io::Result<Output> {
    let mut child = ManagementChild(
        command
            .process_group(0)
            .kill_on_drop(true)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()?,
    );
    timeout(limit, async {
        if let Some(mut pipe) = child.0.stdin.take() {
            pipe.write_all(body).await?;
        }
        let mut stdout = Vec::new();
        if let Some(mut pipe) = child.0.stdout.take() {
            pipe.read_to_end(&mut stdout).await?;
        }
        Ok(Output {
            status: child.finish().await?,
            stdout,
            stderr: Vec::new(),
        })
    })
    .await?
}

#[cfg(unix)]
struct ManagementChild(Child);

#[cfg(unix)]
impl ManagementChild {
    fn group(&self) -> Option<libc::pid_t> {
        self.0
            .id()
            .and_then(|pid| libc::pid_t::try_from(pid).ok())
            .filter(|group| *group > 1 && *group != unsafe { libc::getpgrp() })
    }

    async fn finish(&mut self) -> io::Result<ExitStatus> {
        let group = self
            .group()
            .ok_or_else(|| io::Error::other("management process group is unavailable"))?;
        while !management_child_exited_unreaped(group, libc::WNOHANG)? {
            sleep(Duration::from_millis(10)).await;
        }
        kill_management_group(group)?;
        self.0.wait().await
    }
}

#[cfg(unix)]
impl Drop for ManagementChild {
    fn drop(&mut self) {
        if let Some(group) = self.group()
            && let Ok(exited) = management_child_exited_unreaped(group, libc::WNOHANG)
        {
            let _ = kill_management_group(group);
            if !exited {
                let _ = self.0.start_kill();
                #[cfg(all(test, feature = "worker-candidate"))]
                if let Some((entered, resume)) = REAP_PROBE.lock().unwrap().take() {
                    let _ = entered.send(group);
                    let _ = resume.recv_timeout(Duration::from_secs(5));
                }
                let _ = management_child_exited_unreaped(group, 0);
            }
            let _ = self.0.try_wait();
        }
    }
}

#[cfg(all(test, unix, feature = "worker-candidate"))]
type ReapProbe = (
    tokio::sync::oneshot::Sender<libc::pid_t>,
    std::sync::mpsc::Receiver<()>,
);

#[cfg(all(test, unix, feature = "worker-candidate"))]
static REAP_PROBE: std::sync::Mutex<Option<ReapProbe>> = std::sync::Mutex::new(None);

#[cfg(all(test, unix, feature = "worker-candidate"))]
pub(crate) fn pause_before_management_reap() -> (
    tokio::sync::oneshot::Receiver<libc::pid_t>,
    std::sync::mpsc::Sender<()>,
) {
    let (entered, observe) = tokio::sync::oneshot::channel();
    let (resume, paused) = std::sync::mpsc::channel();
    assert!(
        REAP_PROBE
            .lock()
            .unwrap()
            .replace((entered, paused))
            .is_none()
    );
    (observe, resume)
}

#[cfg(unix)]
fn management_child_exited_unreaped(pid: libc::pid_t, options: libc::c_int) -> io::Result<bool> {
    loop {
        let mut status: libc::siginfo_t = unsafe { std::mem::zeroed() };
        if unsafe {
            libc::waitid(
                libc::P_PID,
                pid as libc::id_t,
                &mut status,
                libc::WEXITED | libc::WNOWAIT | options,
            )
        } == 0
        {
            return Ok(unsafe { status.si_pid() } == pid);
        }
        let error = io::Error::last_os_error();
        if error.kind() != io::ErrorKind::Interrupted {
            return Err(error);
        }
    }
}

#[cfg(unix)]
fn kill_management_group(group: libc::pid_t) -> io::Result<()> {
    if unsafe { libc::killpg(group, libc::SIGKILL) } == 0 {
        return Ok(());
    }
    let error = io::Error::last_os_error();
    let code = error.raw_os_error();
    if code == Some(libc::ESRCH) || (cfg!(target_os = "macos") && code == Some(libc::EPERM)) {
        Ok(())
    } else {
        Err(error)
    }
}

#[cfg(all(test, unix))]
mod tests;

#[cfg(all(test, unix))]
mod management_group_tests {
    use super::*;
    use std::{
        ffi::CString,
        fs::{self, OpenOptions},
        io::Read,
        os::unix::{
            ffi::OsStrExt,
            fs::{OpenOptionsExt, PermissionsExt},
        },
    };

    #[tokio::test]
    async fn management_reports_fixed_provider_failures() {
        let directory = tempfile::tempdir().unwrap();
        let executable = directory.path().join("worker-fixture");
        fs::write(
            &executable,
            "#!/bin/sh\n/bin/cat >/dev/null\nprintf 'untrusted provider output'\nexit \"$4\"\n",
        )
        .unwrap();
        fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();
        let worker = WorkerProgram {
            directory: directory.path().to_owned(),
            executable: Some(executable),
        };
        for (exit_code, expected) in [
            ("5", "jcode_model_settings_required"),
            ("6", "invalid_jcode_env_file"),
        ] {
            let failure = worker
                .manage("https://example.invalid", exit_code, b"{}".to_vec())
                .await
                .unwrap_err();
            assert_eq!(failure.status, StatusCode::BAD_REQUEST);
            assert_eq!(failure.code, expected);
            assert!(failure.connection_id.is_none());
        }
    }

    #[tokio::test]
    async fn management_reaps_helper_and_kills_descendant_without_stdout() {
        let directory = tempfile::tempdir().unwrap();
        let fifo = directory.path().join("descendant");
        let ready = directory.path().join("ready");
        let pid_file = directory.path().join("pid");
        let fifo_path = CString::new(fifo.as_os_str().as_bytes()).unwrap();
        assert_eq!(unsafe { libc::mkfifo(fifo_path.as_ptr(), 0o600) }, 0);
        let mut witness = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NONBLOCK)
            .open(&fifo)
            .unwrap();
        let mut command = Command::new("/bin/sh");
        command
            .env_clear()
            .args([
                "-c",
                r#"body=$(/bin/cat) || exit 8
                   (exec 3>"$1"; printf x >&3; : >"$2"; exec /bin/sleep 15) </dev/null >/dev/null 2>&1 &
                   until [ -f "$2" ]; do /bin/sleep 0.01; done
                   printf '%s\n' "$$" >"$3"
                   printf '%s' "$body"
                   exec 1>&-
                   /bin/sleep 0.05
                   exit 1"#,
                "management-fixture",
            ])
            .arg(&fifo)
            .arg(&ready)
            .arg(&pid_file);

        let output = manage_output(command, b"received", Duration::from_secs(5))
            .await
            .unwrap();
        assert_eq!(output.status.code(), Some(1));
        assert_eq!(output.stdout, b"received");
        let pid: libc::pid_t = fs::read_to_string(pid_file)
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        assert!(pid > 1 && pid != unsafe { libc::getpgrp() });
        assert_eq!(
            management_child_exited_unreaped(pid, libc::WNOHANG)
                .unwrap_err()
                .raw_os_error(),
            Some(libc::ECHILD)
        );
        let mut marker = [0];
        witness.read_exact(&mut marker).unwrap();
        assert_eq!(marker, *b"x");
        timeout(Duration::from_secs(2), async {
            loop {
                match witness.read(&mut marker) {
                    Ok(0) => break,
                    Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                        sleep(Duration::from_millis(10)).await;
                    }
                    other => panic!("unexpected descendant pipe read: {other:?}"),
                }
            }
        })
        .await
        .expect("management left a live descendant after helper exit");
    }
}
