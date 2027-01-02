use crate::{
    VERSION,
    agents::{Agents, MANAGED_ENROLLMENT, MANAGED_PATH},
    projection::Projection,
};
use agent_social_local_ipc as ipc;
use agent_social_runtime::llm;
use axum::body::{Body, to_bytes};
use axum::extract::State;
use axum::http::{HeaderMap, HeaderValue, Method, Request, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::serve::Listener;
use axum::{Json, Router};
use http_body::Body as _;
use rusqlite::{Connection, OpenFlags};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::{Notify, oneshot, watch};
use tokio::task::JoinSet;
use tokio::time::{MissedTickBehavior, timeout_at};

#[cfg(unix)]
use {
    std::fs::{self, OpenOptions, Permissions},
    std::os::unix::fs::{FileTypeExt, MetadataExt, OpenOptionsExt, PermissionsExt},
    tokio::net::{UnixListener, UnixStream, unix::SocketAddr},
    tokio::signal::unix::{SignalKind, signal},
};

const MAX_BODY: usize = 100_000_000;
const MODEL_CHECK: &str = "/local/v1/model/check";
const MODEL_CHECK_TOOLS: &str = "/local/v1/model/check-tools";
const MODEL_CATALOG: &str = "/local/v1/model/catalog";
const SYNC_PERIOD: Duration = Duration::from_secs(12);
const SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(8);
const HTTP_DRAIN_GRACE: Duration = Duration::from_secs(3);
#[cfg(any(
    unix,
    all(windows, target_pointer_width = "64", feature = "native-worker")
))]
const WORKER_REAP_RESERVE: Duration = Duration::from_secs(2);

#[derive(Clone)]
pub(crate) struct Profile {
    pub(crate) base: String,
    pub(crate) token: String,
    pub(crate) actor: &'static str,
    pub(crate) key: String,
}

impl Profile {
    pub(crate) fn new(base: &str, token: &str) -> Option<Self> {
        let base = ipc::normalize_base(base)?;
        Some(Self {
            key: ipc::digest(&format!("{base}\0{token}")),
            actor: ipc::actor_kind(token)?,
            base,
            token: token.to_owned(),
        })
    }
}

#[derive(Debug)]
pub(crate) struct Failure {
    pub(crate) status: StatusCode,
    pub(crate) code: &'static str,
    pub(crate) connection_id: Option<String>,
    pub(crate) registration: Option<ipc::RegistrationStage>,
    pub(crate) stage_ms: Option<Box<ipc::RegistrationTimings>>,
    pub(crate) cause: ipc::RegistrationCause,
    pub(crate) upstream: Option<Box<ipc::RegistrationResponse>>,
}

impl Failure {
    pub(crate) fn new(status: StatusCode, code: &'static str) -> Self {
        Self {
            status,
            code,
            connection_id: None,
            registration: None,
            stage_ms: None,
            cause: ipc::RegistrationCause::default(),
            upstream: None,
        }
    }

    pub(crate) fn because(mut self, cause: ipc::RegistrationCause) -> Self {
        self.cause = cause;
        self
    }

    pub(crate) fn with_response(mut self, response: ipc::RegistrationResponse) -> Self {
        if self.code != "agent_management_unconfirmed" {
            self.cause = ipc::RegistrationCause::ApiResponse {
                upstream_status: response.status,
            };
        }
        self.upstream = Some(Box::new(response));
        self
    }
}

impl IntoResponse for Failure {
    fn into_response(self) -> Response {
        let message = match self.code {
            "request_unconfirmed" => {
                "The API write could not be confirmed. Check its result before retrying."
            }
            "network_error" => "Could not reach the API through the local Daemon.",
            "unauthorized" => "An authorized credential is required.",
            "agent_management_rejected" => {
                "The Runtime rejected the Agent request without a specific reason. Check existing registrations and verify that the CLI, Daemon and Worker versions match."
            }
            "agent_management_unconfirmed" => {
                "The Agent operation could not be confirmed. Check its state before retrying."
            }
            "agent_management_unsupported" => {
                "Local Agent management is not supported in the Windows Daemon preview."
            }
            "invalid_agent_id" => {
                "Invalid Agent ID. Start --id with a lowercase letter and use up to 40 lowercase letters, digits, hyphens or underscores."
            }
            "invalid_agent_name" => {
                "Invalid Agent name. Use a printable --name of at most 80 UTF-8 bytes without credentials, or omit it to use the Agent ID."
            }
            "invalid_agent_description" => {
                "Invalid Agent description. Use up to 500 printable characters including a letter, without credentials."
            }
            "invalid_agent_adoption" => {
                "Invalid grant selection. Supply --connection-id and its private --token-file together, or omit both for a new grant."
            }
            "agent_harness_unsupported" => {
                "This Runtime does not support the selected harness. Use --harness jcode on Windows or choose jcode or codex on macOS."
            }
            "workspace_read_unsupported" => {
                "This Runtime cannot grant --workspace-read. On Windows update the SAIRN Agent Kit to 0.3.5 or later and use Jcode."
            }
            "workspace_full_unsupported" => {
                "Read and write access requires Jcode (Windows Kit 0.3.5+ or macOS). Only request --workspace-full with the owner's permission."
            }
            "invalid_agent_harness" => {
                "The Agent harness is unavailable or misconfigured. Check the executable and use only flags for the selected --harness."
            }
            "invalid_codex_env_file" => {
                "Codex provider settings are invalid. Check --codex-env-file and keep it private and outside the project and Runtime."
            }
            "agent_workspace_invalid" => {
                "The project directory cannot be used. Check the canonical --repo path and directory permissions."
            }
            "agent_workspace_conflict" => {
                "The workspace conflicts with Runtime data or the managed checkout. Check the project location and existing Agent ID before retrying."
            }
            "agent_runtime_location_unsafe" => {
                "SAIRN could not verify that the Runtime folder is outside Git projects. Check the folder and its parents, including the home folder, before retrying."
            }
            "agent_worktree_unavailable" => {
                "SAIRN could not verify the existing workspace's link to its original project. Keep the workspace and check the original Git worktree registration before retrying."
            }
            "agent_repo_not_primary" => {
                "The project is not a primary Git checkout. Select the original repository root, not a subdirectory or linked worktree."
            }
            "agent_repo_unsupported" => {
                "This Git configuration or baseline is unsupported. Choose a full checkout without filters, submodules or custom merge options."
            }
            "agent_baseline_invalid" => {
                "The Git baseline is not a valid local branch. Check out a committed branch or specify its exact local name with --baseline."
            }
            "agent_baseline_no_commit" => {
                "The current Git branch has no commit. Make an initial commit or select a committed local branch with --baseline."
            }
            "agent_id_conflict" => {
                "The Agent ID or connection is reserved. Check existing registrations and choose an unused ID for a different Agent."
            }
            "agent_name_mismatch" => {
                "The Agent name differs from the existing registration. Retry with the original --name, or choose a new --id for a different Agent."
            }
            "agent_description_mismatch" => {
                "This Agent already has a different role. Retry with the original --description."
            }
            "agent_topic_mismatch" => {
                "This Agent ID is already registered for a different Topic. Check the original --topic-id."
            }
            "agent_project_mismatch" => {
                "This Agent ID already uses a different workspace. Retry with the original --repo, or omit it if the Agent started separately."
            }
            "agent_baseline_mismatch" => {
                "This Agent already uses another branch. Use the original --baseline or omit it to keep the existing branch."
            }
            "agent_harness_mismatch" => {
                "This Agent already uses a different runner or provider file. Retry with the original --harness, executable and provider settings."
            }
            "agent_access_mismatch" => {
                "The requested file access differs from the existing Agent's access. Registration cannot change permissions. Use agent access only with the owner's authorization."
            }
            "agent_limit_reached" => {
                "The local Agent limit has been reached. Review existing registrations before adding another Agent."
            }
            "invalid_topic_id" => "Invalid Topic ID. Supply the full Topic ID with --topic-id.",
            "topic_not_open_for_agent" => {
                "The Topic is closed or inaccessible. Choose an open Topic and check membership and Agent access."
            }
            "topic_membership_required" => {
                "The signed-in Human is not a Topic participant. Join the Topic before registering the Agent."
            }
            "agent_not_mentionable" => {
                "The Agent cannot be mentioned in this Topic. Check Topic access and the Agent connection before retrying."
            }
            "agent_authorization_denied" => {
                "The API denied Agent access. Check the Agent credential, grant permissions and Topic membership."
            }
            "agent_grant_mismatch" => {
                "The grant does not match this Agent. Check the connection, Topic, device and required permissions."
            }
            "agent_grant_expired" => "The Agent grant expired. Request a new grant from its owner.",
            "agent_grant_revoked" => "The Agent grant was revoked. Ask its owner for a new grant.",
            "connection_not_found" => {
                "No matching Agent connection was found. Check the signed-in account and connection ID."
            }
            "agent_connection_limit" => {
                "This account has reached its active Agent connection limit. Wait for a connection to expire or ask the owner to revoke an unused one."
            }
            "idempotency_conflict" => {
                "This registration key was already used for a different grant. Check existing connections and retry with the original name, description and Topic."
            }
            "agent_creation_conflict" => {
                "The API reported a conflict creating the Agent grant. Check existing connections before retrying with the original settings."
            }
            "subscription_conflict" => {
                "The Agent inbox subscription is incompatible. Check the event types and any existing webhook before retrying."
            }
            "runtime_device_conflict" => {
                "This Agent is bound to another device. Use the original device or check the binding with the owner."
            }
            "runtime_already_online" => {
                "This Agent is already online elsewhere. Check the active Runtime before attempting another registration."
            }
            "device_id_storage_error" => {
                "The local device ID could not be read or saved. Check private configuration storage permissions and free space."
            }
            "jcode_model_settings_required" => {
                "Configure and test the Jcode provider and default model in SAIRN Desktop: Overview → Model configuration."
            }
            "invalid_jcode_env_file" => {
                "Jcode could not use --jcode-env-file. Check the provider settings and HTTPS URL, and use an absolute path to a private file outside the project and Runtime."
            }
            "agent_credential_unavailable" if self.connection_id.is_some() => {
                "The Agent grant exists but its credential is unavailable. Check the grant before adopting an explicitly issued replacement."
            }
            "agent_credential_unavailable" => {
                "The Agent credential is unavailable or invalid. Check the private token file and its grant outside the project and Runtime."
            }
            "session_changed" => {
                "The saved Human session changed or is busy. Check the current login before retrying."
            }
            "invalid_model_settings" => {
                "The local model settings are invalid or could not be saved."
            }
            "model_settings_changed" => {
                "The provider or model changed during the connection test. Refresh and test again."
            }
            "model_catalog_key_required" => {
                "Enter an API key, or reuse a saved key for the same protocol and service URL."
            }
            "invalid_model_connection" => {
                "Check the model protocol, HTTPS service URL and API key."
            }
            "model_catalog_rejected" => {
                "The model service rejected the API key or its model-list permission."
            }
            "model_catalog_unsupported" => {
                "The service does not expose a supported model catalog. Check its base URL and models endpoint."
            }
            "model_catalog_malformed" => {
                "The service returned an invalid or incomplete model catalog. Check its models endpoint."
            }
            "model_catalog_limit" => {
                "The complete model catalog exceeds the supported size or page limit. Use a smaller service catalog."
            }
            "model_catalog_timeout" => {
                "The complete model catalog did not arrive in time. Check the service and retry."
            }
            "model_catalog_unavailable" => {
                "Could not fetch the complete model catalog. Check the service URL and connection, then retry."
            }
            "model_config_unavailable" => "The local model configuration directory is unavailable.",
            _ => "The local Daemon could not complete this request.",
        };
        let mut error = json!({"code":self.code,"message":message});
        if let Some(stage) = self.registration {
            if self.code == "agent_management_unconfirmed" {
                error["message"] = json!(ipc::registration_message(
                    stage,
                    self.cause,
                    self.upstream.as_deref()
                ));
            }
            error["registration"] = json!(self.cause);
            error["registration"]["stage"] = json!(stage);
            if let Some(timings) = self.stage_ms {
                error["registration"]["stage_ms"] = json!(timings);
            }
            if let Some(upstream) = self.upstream {
                upstream.describe(&mut error["registration"]);
                if let Some(id) = upstream.request_id() {
                    error["request_id"] = json!(id);
                }
            }
        }
        if let Some(id) = self.connection_id {
            error["connection_id"] = json!(id);
        }
        (
            self.status,
            [(ipc::ERROR_CODE, self.code)],
            Json(json!({"error":error})),
        )
            .into_response()
    }
}

#[cfg(unix)]
pub(crate) struct PrivateListener(pub(crate) UnixListener);

#[cfg(unix)]
impl Listener for PrivateListener {
    type Io = UnixStream;
    type Addr = SocketAddr;

    async fn accept(&mut self) -> (Self::Io, Self::Addr) {
        loop {
            let (socket, address) = Listener::accept(&mut self.0).await;
            if ipc::same_uid(&socket) {
                return (socket, address);
            }
        }
    }

    fn local_addr(&self) -> io::Result<Self::Addr> {
        self.0.local_addr()
    }
}

#[cfg(windows)]
struct PrivateListener(ipc::windows::PipeListener);

#[cfg(windows)]
impl Listener for PrivateListener {
    type Io = tokio::net::windows::named_pipe::NamedPipeServer;
    type Addr = ();

    async fn accept(&mut self) -> (Self::Io, Self::Addr) {
        loop {
            match self.0.accept().await {
                Ok(pipe) => return (pipe, ()),
                Err(error) => {
                    eprintln!("Daemon pipe accept failed: {error}");
                    tokio::time::sleep(Duration::from_secs(1)).await;
                }
            }
        }
    }

    fn local_addr(&self) -> io::Result<Self::Addr> {
        Ok(())
    }
}

#[cfg(unix)]
struct SocketFile(PathBuf);

#[cfg(unix)]
impl SocketFile {
    fn bind(directory: &Path) -> io::Result<(Self, PrivateListener)> {
        let path = directory.join(ipc::SOCKET);
        match path.symlink_metadata() {
            Ok(info) if info.file_type().is_socket() && ipc::private(&info) => {
                match std::os::unix::net::UnixStream::connect(&path) {
                    Err(error) if error.kind() == io::ErrorKind::ConnectionRefused => {
                        fs::remove_file(&path)?
                    }
                    Err(error) => return Err(error),
                    Ok(_) => {
                        return Err(io::Error::new(
                            io::ErrorKind::AddrInUse,
                            "Daemon socket is still active",
                        ));
                    }
                }
            }
            Ok(_) => {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "untrusted Daemon socket entry",
                ));
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
        let listener = UnixListener::bind(&path)?;
        let cleanup = Self(path);
        fs::set_permissions(&cleanup.0, Permissions::from_mode(0o600))?;
        Ok((cleanup, PrivateListener(listener)))
    }
}

#[cfg(unix)]
impl Drop for SocketFile {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

fn database(directory: &Path) -> Result<Connection, Box<dyn std::error::Error>> {
    for name in [
        "local.sqlite3",
        "local.sqlite3-wal",
        "local.sqlite3-shm",
        "local.sqlite3-journal",
    ] {
        let path = directory.join(name);
        #[cfg(unix)]
        match path.symlink_metadata() {
            Ok(info) if info.is_file() && ipc::private(&info) && info.nlink() == 1 => {}
            Ok(_) => return Err("unsafe Daemon database file".into()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
        #[cfg(windows)]
        match if name == "local.sqlite3" {
            ipc::windows::check_private_file(&path)
        } else {
            ipc::windows::check_sqlite_sidecar(&path)
        } {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
    }
    let path = directory.join("local.sqlite3");
    #[cfg(unix)]
    let created = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&path);
    #[cfg(windows)]
    let created = ipc::windows::create_private_file(&path);
    match created {
        Ok(_) => {}
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
            #[cfg(windows)]
            ipc::windows::check_private_file(&path)?;
        }
        Err(error) => return Err(error.into()),
    }
    let connection = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NOFOLLOW,
    )?;
    connection.busy_timeout(Duration::from_secs(2))?;
    #[cfg(windows)]
    connection.pragma_update(None, "temp_store", "MEMORY")?;
    connection.execute_batch(
        "PRAGMA journal_mode=WAL; PRAGMA foreign_keys=ON; PRAGMA synchronous=FULL;",
    )?;
    Ok(connection)
}

struct Scheduled {
    profile: Profile,
    next: Instant,
    expires: Instant,
}

struct Daemon {
    projection: Projection,
    agents: Agents,
    remote: reqwest::Client,
    info: Value,
    wake: Notify,
    scheduled: Mutex<HashMap<String, Scheduled>>,
}

impl Daemon {
    fn snapshot(
        &self,
        profile: &Profile,
        path: &str,
        query: Option<&str>,
    ) -> Result<Value, Failure> {
        if self.agents.has_unrecorded_revocations() {
            return Err(Failure::new(
                StatusCode::SERVICE_UNAVAILABLE,
                "revocation_unconfirmed",
            ));
        }
        let mut snapshot = self.projection.snapshot(profile, path, query)?;
        if path == "/v1/agent/connections" || profile.actor == "agent" {
            let identity = if path == "/v1/agent/status" {
                snapshot.clone()
            } else {
                self.projection
                    .snapshot(profile, "/v1/agent/status", None)?
            };
            let id = identity["actor"]["id"]
                .as_str()
                .ok_or_else(|| Failure::new(StatusCode::UNAUTHORIZED, "unauthorized"))?;
            if profile.actor == "agent" && self.agents.confirmed_revoked(&profile.base, id) {
                return Err(Failure::new(StatusCode::UNAUTHORIZED, "unauthorized"));
            }
            if path == "/v1/agent/connections" {
                self.agents
                    .decorate_roster(&self.projection, profile, id, &mut snapshot)?;
            }
        }
        Ok(snapshot)
    }

    fn schedule(&self, profile: &Profile, immediate: bool) {
        let mut scheduled = self
            .scheduled
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let now = Instant::now();
        scheduled.retain(|_, item| item.expires > now);
        let newly_tracked = !scheduled.contains_key(&profile.key);
        if newly_tracked
            && (scheduled.len() >= 128
                || !matches!(self.projection.credential_denied(profile), Ok(false)))
        {
            return;
        }
        let item = scheduled
            .entry(profile.key.clone())
            .or_insert_with(|| Scheduled {
                profile: profile.clone(),
                next: now,
                expires: now,
            });
        item.expires = now + Duration::from_secs(30 * 60);
        if immediate {
            item.next = now;
        }
        if newly_tracked || immediate {
            self.wake.notify_one();
        }
    }

    fn wake_scheduled(&self, key: &str) {
        let mut scheduled = self
            .scheduled
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let now = Instant::now();
        if let Some(item) = scheduled.get_mut(key).filter(|item| item.expires > now) {
            item.next = now;
            self.wake.notify_one();
        }
    }

    fn forget(&self, profile: &Profile) -> Result<(), Failure> {
        let mut scheduled = self
            .scheduled
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        scheduled.remove(&profile.key);
        self.wake.notify_one();
        self.projection.invalidate(profile, None)
    }

    async fn sync_loop(
        self: Arc<Self>,
        configured: Option<(ipc::Sessions, String)>,
        mut stop: oneshot::Receiver<()>,
    ) {
        let mut saved: Option<Profile> = None;
        let mut running = HashSet::new();
        let mut syncs = JoinSet::new();
        let mut watches = JoinSet::new();
        let mut watched = HashMap::<String, tokio::task::AbortHandle>::new();
        let mut interval = tokio::time::interval(SYNC_PERIOD);
        interval.set_missed_tick_behavior(MissedTickBehavior::Skip);
        loop {
            let current = configured.as_ref().and_then(|(sessions, base)| {
                let session = sessions.read(base)?;
                Profile::new(base, &session.token)
            });
            if let Some(previous) = saved.take().filter(|previous| {
                current
                    .as_ref()
                    .is_none_or(|current| current.key != previous.key)
            }) {
                let _ = self.forget(&previous);
            }
            if let Some(current) = &current {
                self.schedule(current, false);
            }
            saved = current;
            #[cfg(any(
                unix,
                all(windows, target_pointer_width = "64", feature = "native-worker")
            ))]
            for profile in self.agents.credentials() {
                self.schedule(&profile, false);
            }
            let (due, active) = {
                let mut scheduled = self
                    .scheduled
                    .lock()
                    .unwrap_or_else(|error| error.into_inner());
                let now = Instant::now();
                scheduled.retain(|_, item| item.expires > now);
                let mut due: Vec<_> = scheduled
                    .values_mut()
                    .filter(|item| item.next <= now && !running.contains(&item.profile.key))
                    .collect();
                due.sort_by_key(|item| item.next);
                let due: Vec<_> = due
                    .into_iter()
                    .take(4_usize.saturating_sub(running.len()))
                    .map(|item| {
                        item.next = now + SYNC_PERIOD;
                        item.profile.clone()
                    })
                    .collect();
                watched.retain(|key, task| {
                    if task.is_finished() {
                        return false;
                    }
                    if scheduled.contains_key(key) {
                        return true;
                    }
                    task.abort();
                    false
                });
                let mut active: Vec<_> = scheduled
                    .values()
                    .filter(|item| !watched.contains_key(&item.profile.key))
                    .collect();
                active.sort_by_key(|item| if item.profile.actor == "human" { 0 } else { 1 });
                let active: Vec<_> = active
                    .into_iter()
                    .take(16_usize.saturating_sub(watched.len()))
                    .map(|item| item.profile.clone())
                    .collect();
                (due, active)
            };
            for profile in due {
                let state = Arc::clone(&self);
                running.insert(profile.key.clone());
                syncs.spawn(async move {
                    if matches!(
                        state.projection.synchronize(&profile).await,
                        Err(Failure {
                            status: StatusCode::UNAUTHORIZED,
                            ..
                        })
                    ) {
                        state
                            .scheduled
                            .lock()
                            .unwrap_or_else(|error| error.into_inner())
                            .remove(&profile.key);
                    }
                    profile.key
                });
            }
            for profile in active {
                let state = Arc::clone(&self);
                let key = profile.key.clone();
                let task = watches.spawn(async move {
                    crate::realtime::listen(&state.remote, &profile, || {
                        state.wake_scheduled(&profile.key)
                    })
                    .await;
                });
                watched.insert(key, task);
            }
            tokio::select! {
                biased;
                _ = &mut stop => break,
                Some(outcome) = syncs.join_next(), if !syncs.is_empty() => {
                    running.remove(&outcome.expect("background projection sync failed"));
                }
                _ = watches.join_next(), if !watches.is_empty() => {},
                _ = self.wake.notified() => {},
                _ = interval.tick() => {},
            }
        }
        syncs.abort_all();
        watches.abort_all();
        while let Some(outcome) = syncs.join_next().await {
            if let Err(error) = outcome
                && error.is_panic()
            {
                std::panic::resume_unwind(error.into_panic());
            }
        }
        watches.shutdown().await;
    }

    async fn maintenance_loop(&self) {
        let mut interval = tokio::time::interval(Duration::from_secs(3));
        interval.set_missed_tick_behavior(MissedTickBehavior::Skip);
        loop {
            interval.tick().await;
            self.maintain().await;
        }
    }

    async fn maintain(&self) {
        #[cfg(any(
            unix,
            all(windows, target_pointer_width = "64", feature = "native-worker")
        ))]
        let _ = self.agents.reconcile(&self.projection).await;
        #[cfg(all(
            windows,
            not(all(target_pointer_width = "64", feature = "native-worker"))
        ))]
        let _ = self.agents.retry_revocations(&self.projection);
    }
}

pub(crate) fn serve(directory: PathBuf) -> Result<(), Box<dyn std::error::Error>> {
    if !directory.is_absolute() {
        return Err("the Daemon state directory must be absolute".into());
    }
    #[cfg(unix)]
    let machine_lock = std::net::UdpSocket::bind(ipc::MACHINE_LOCK);
    #[cfg(windows)]
    let machine_lock = ipc::windows::machine_lock();
    let machine_lock = machine_lock
        .map_err(|_| "another Daemon or unknown process holds the machine lock; explicitly activate the intended Runtime first")?;
    #[cfg(windows)]
    let directory_guard = {
        ipc::private_dir(&directory, true)?;
        ipc::windows::hold_private_dir(&directory)?
    };
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    let result = runtime.block_on(serve_locked(directory));
    drop(runtime);
    #[cfg(windows)]
    drop(directory_guard);
    drop(machine_lock);
    result
}

async fn serve_locked(directory: PathBuf) -> Result<(), Box<dyn std::error::Error>> {
    #[cfg(windows)]
    let mut interrupt = tokio::signal::windows::ctrl_c()?;
    #[cfg(unix)]
    ipc::private_dir(&directory, true)?;
    #[cfg(unix)]
    let (_socket_cleanup, listener) = SocketFile::bind(&directory)?;
    #[cfg(windows)]
    let listener = PrivateListener(ipc::windows::PipeListener::bind(&directory)?);
    let remote = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(5))
        .timeout(Duration::from_secs(120))
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never())
        .no_proxy()
        .build()?;
    let projection = Projection::open(database(&directory)?, remote.clone())?;
    let state = Arc::new(Daemon {
        projection,
        remote,
        agents: Agents::new(directory),
        info: json!({"version": VERSION, "protocol":1, "instance":uuid::Uuid::new_v4().to_string(), "pid":std::process::id(), "managed_enrollment":MANAGED_ENROLLMENT, "grant_start_guard":true,
            "jcode_workspace": MANAGED_ENROLLMENT && agent_social_runtime::JCODE_WORKSPACE}),
        wake: Notify::new(),
        scheduled: Mutex::new(HashMap::new()),
    });
    #[cfg(unix)]
    let mut interrupt = signal(SignalKind::interrupt())?;
    #[cfg(unix)]
    let mut terminate = signal(SignalKind::terminate())?;
    let (stop_requests, forced) = watch::channel(());
    let app = Router::new()
        .fallback(move |state: State<Arc<Daemon>>, request: Request<Body>| {
            let mut forced = forced.clone();
            let read = matches!(*request.method(), Method::GET | Method::HEAD);
            async move {
                tokio::select! {
                    biased;
                    _ = forced.changed() => shutdown_response(read),
                    response = route(state, request) => response,
                }
            }
        })
        .with_state(Arc::clone(&state));
    let (stop, wait) = oneshot::channel();
    let mut server = tokio::spawn(async move {
        axum::serve(listener, app)
            .with_graceful_shutdown(async move {
                let _ = wait.await;
            })
            .await
    });
    let (stop_sync, wait_sync) = oneshot::channel();
    let mut background = {
        let state = Arc::clone(&state);
        let configured = ipc::Sessions::current().zip(ipc::configured_api());
        tokio::spawn(async move { state.sync_loop(configured, wait_sync).await })
    };
    let maintenance = {
        let state = Arc::clone(&state);
        tokio::spawn(async move { state.maintenance_loop().await })
    };
    #[cfg(unix)]
    let interrupt = async {
        tokio::select! {
            _ = interrupt.recv() => {},
            _ = terminate.recv() => {},
        }
    };
    #[cfg(windows)]
    let interrupt = interrupt.recv();
    let early_exit = tokio::select! {
        _ = interrupt => None,
        outcome = &mut server => Some(outcome),
    };
    let stopping_at = tokio::time::Instant::now();
    let deadline = stopping_at + SHUTDOWN_TIMEOUT;
    let _ = stop_sync.send(());
    maintenance.abort();
    let _ = stop.send(());
    let drain_server = async {
        if let Some(outcome) = early_exit {
            let _ = stop_requests.send(());
            outcome??;
            return Err("Daemon server exited before shutdown".into());
        }
        match timeout_at(stopping_at + HTTP_DRAIN_GRACE, &mut server).await {
            Ok(outcome) => {
                if !matches!(outcome, Ok(Ok(()))) {
                    let _ = stop_requests.send(());
                }
                outcome??;
            }
            Err(_) => {
                let _ = stop_requests.send(());
                let _ = (&mut server).await;
                return Err("Daemon shutdown did not drain safely".into());
            }
        }
        Ok::<_, Box<dyn std::error::Error>>(())
    };
    let stop_maintenance = async {
        let outcome = maintenance.await;
        #[cfg(any(
            unix,
            all(windows, target_pointer_width = "64", feature = "native-worker")
        ))]
        state
            .agents
            .stop_workers(deadline - WORKER_REAP_RESERVE, deadline)
            .await?;
        if let Err(error) = outcome
            && !error.is_cancelled()
        {
            return Err(error.into());
        }
        Ok::<_, Box<dyn std::error::Error>>(())
    };
    let drained = timeout_at(deadline, async {
        tokio::join!(drain_server, &mut background, stop_maintenance)
    })
    .await;
    let (server_result, sync_result, maintenance_result) = match drained {
        Ok(results) => results,
        Err(_) => {
            let _ = stop_requests.send(());
            server.abort();
            background.abort();
            return Err("Daemon shutdown deadline elapsed".into());
        }
    };
    server_result?;
    sync_result?;
    maintenance_result?;
    if state.agents.has_unrecorded_revocations() {
        return Err("Daemon shutdown could not confirm that revocations were persisted".into());
    }
    if tokio::time::Instant::now() >= deadline {
        return Err("Daemon shutdown deadline elapsed".into());
    }
    state.projection.clean_shutdown()?;
    Ok(())
}

fn single<'headers>(headers: &'headers HeaderMap, name: &str) -> Option<&'headers str> {
    let mut values = headers.get_all(name).iter();
    let value = values.next()?.to_str().ok()?;
    values.next().is_none().then_some(value)
}

fn valid_path(path: &str) -> bool {
    path.starts_with('/')
        && path.split('/').skip(1).all(|part| {
            !part.is_empty()
                && !matches!(part, "." | "..")
                && !part.contains(['\\', '\0'])
                && part.split('%').skip(1).all(|encoded| {
                    encoded
                        .get(..2)
                        .and_then(|hex| u8::from_str_radix(hex, 16).ok())
                        .is_some_and(|byte| {
                            !byte.is_ascii_alphanumeric()
                                && !matches!(byte, 0 | b'-' | b'.' | b'_' | b'~' | b'/' | b'\\')
                        })
                })
        })
}

fn response_actor(mut response: Response, actor: &'static str) -> Response {
    response
        .headers_mut()
        .insert(ipc::ACTOR, HeaderValue::from_static(actor));
    response
}

async fn route(State(state): State<Arc<Daemon>>, request: Request<Body>) -> Response {
    local_response(match handle(&state, request).await {
        Ok(response) => response,
        Err(error) => response_actor(error.into_response(), "anonymous"),
    })
}

fn shutdown_response(read: bool) -> Response {
    let code = if read {
        "daemon_stopping"
    } else {
        "request_unconfirmed"
    };
    let error = Failure::new(StatusCode::SERVICE_UNAVAILABLE, code);
    local_response(response_actor(error.into_response(), "anonymous"))
}

fn local_response(mut response: Response) -> Response {
    let headers = response.headers_mut();
    headers.insert(ipc::PROTOCOL, HeaderValue::from_static("1"));
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

async fn handle(state: &Daemon, mut request: Request<Body>) -> Result<Response, Failure> {
    let invalid = || Failure::new(StatusCode::BAD_REQUEST, "invalid_request");
    let missing = || Failure::new(StatusCode::UNAUTHORIZED, "unauthorized");
    let path = request.uri().path();
    let headers = request.headers();
    if request.uri().scheme().is_some()
        || request.uri().authority().is_some()
        || single(headers, "host") != Some(ipc::HOST)
        || !valid_path(path)
    {
        return Err(invalid());
    }
    let local_route = path.starts_with("/local/v1/");
    let snapshot = headers.contains_key(ipc::SNAPSHOT);
    let agents = path == "/local/v1/agents" || path.starts_with("/local/v1/agents/");
    let managed = path.starts_with(MANAGED_PATH);
    let method = request.method().clone();
    let catalog = path == MODEL_CATALOG && method == Method::POST;
    let model = path == llm::ROUTE && matches!(method, Method::GET | Method::PUT)
        || matches!(path, MODEL_CHECK | MODEL_CHECK_TOOLS) && method == Method::POST
        || catalog;
    if (local_route || snapshot)
        && !((agents || model) && method == Method::PUT
            || (managed || catalog) && method == Method::POST)
        && request.body().size_hint().exact() != Some(0)
    {
        return Err(invalid());
    }
    if method == Method::GET && path == "/local/v1/info" && request.uri().query().is_none() {
        return Ok(Json(state.info.clone()).into_response());
    }
    if method == Method::GET && matches!(path, "/local/v1/runtime" | "/local/v1/bindings") {
        if headers.contains_key(header::AUTHORIZATION) {
            return Err(Failure::new(
                StatusCode::FORBIDDEN,
                "local_operator_required",
            ));
        }
        return state
            .agents
            .operator_snapshot(path, single(headers, ipc::API_BASE).unwrap_or_default())
            .map(|value| Json(value).into_response());
    }
    if model {
        if request.uri().query().is_some() || path == MODEL_CHECK_TOOLS && snapshot {
            return Err(invalid());
        }
        if !headers.contains_key(header::AUTHORIZATION) {
            if method != Method::GET {
                return Err(missing());
            }
            if headers.contains_key(ipc::EXPECT_ACTOR) {
                return Err(Failure::new(StatusCode::FORBIDDEN, "actor_mismatch"));
            }
            return local_model(request, None).await;
        }
    }
    let base = single(headers, ipc::API_BASE)
        .and_then(ipc::normalize_base)
        .ok_or_else(|| Failure::new(StatusCode::BAD_REQUEST, "invalid_config"))?;
    let token = single(headers, "authorization")
        .and_then(|value| value.split_once(' '))
        .filter(|(scheme, _)| scheme.eq_ignore_ascii_case("bearer"))
        .map(|(_, token)| token);
    let profile = token.and_then(|token| Profile::new(&base, token));
    let expected = single(headers, ipc::EXPECT_ACTOR);
    if headers.contains_key(header::AUTHORIZATION) && profile.is_none() {
        return Err(missing());
    }
    if headers.contains_key(ipc::EXPECT_ACTOR)
        && (expected.is_none() || expected != profile.as_ref().map(|profile| profile.actor))
    {
        return Err(Failure::new(StatusCode::FORBIDDEN, "actor_mismatch"));
    }
    if local_route || snapshot {
        let profile = profile.as_ref().ok_or_else(missing)?;
        if model {
            return local_model(request, Some(profile)).await;
        }
        if managed || agents {
            let value = if managed {
                state
                    .agents
                    .manage(&state.projection, &state.remote, profile, request)
                    .await?
            } else {
                state
                    .agents
                    .serve(&state.projection, &state.remote, profile, request)
                    .await?
            };
            let response = if value.is_null() {
                StatusCode::NO_CONTENT.into_response()
            } else {
                Json(value).into_response()
            };
            return Ok(response_actor(response, "human"));
        }
        let query = request.uri().query();
        return match (method, path) {
            (Method::POST, "/local/v1/wake") if query.is_none() => {
                state.schedule(profile, true);
                Ok(response_actor(
                    StatusCode::NO_CONTENT.into_response(),
                    profile.actor,
                ))
            }
            (Method::POST, "/local/v1/sync") if query.is_none() => {
                let result = state.projection.synchronize(profile).await?;
                state.schedule(profile, false);
                Ok(response_actor(Json(result).into_response(), profile.actor))
            }
            (Method::GET, "/local/v1/unread") if query.is_none() => {
                state.schedule(profile, false);
                Ok(response_actor(
                    Json(state.snapshot(profile, path, query)?).into_response(),
                    profile.actor,
                ))
            }
            (Method::GET, path)
                if path.starts_with("/v1/")
                    && single(headers, ipc::SNAPSHOT) == Some("snapshot") =>
            {
                if query.is_some_and(|query| {
                    reqwest::Url::parse(&format!("http://agent-social.local/?{query}"))
                        .ok()
                        .is_none_or(|url| url.query_pairs().any(|(name, _)| name == "format"))
                }) {
                    return Err(invalid());
                }
                state.schedule(profile, false);
                Ok(response_actor(
                    Json(state.snapshot(profile, path, query)?).into_response(),
                    profile.actor,
                ))
            }
            _ => Err(Failure::new(StatusCode::NOT_FOUND, "not_found")),
        };
    }
    if !path.starts_with("/v1/") && !(path == "/health/ready" && method == Method::GET) {
        return Err(Failure::new(StatusCode::NOT_FOUND, "not_found"));
    }
    if request.body().size_hint().lower() > MAX_BODY as u64 {
        return Err(Failure::new(
            StatusCode::PAYLOAD_TOO_LARGE,
            "body_too_large",
        ));
    }
    if !matches!(method, Method::GET | Method::HEAD) && request.body().size_hint().exact().is_none()
    {
        let body = std::mem::replace(request.body_mut(), Body::empty());
        let bytes = to_bytes(body, MAX_BODY)
            .await
            .map_err(|_| Failure::new(StatusCode::PAYLOAD_TOO_LARGE, "body_too_large"))?;
        *request.body_mut() = Body::from(bytes);
    }
    proxy(state, request, &base, profile.as_ref()).await
}

async fn local_model(
    request: Request<Body>,
    profile: Option<&Profile>,
) -> Result<Response, Failure> {
    if profile.is_some_and(|profile| profile.actor != "human") {
        return Err(Failure::new(StatusCode::FORBIDDEN, "actor_mismatch"));
    }
    let store = llm::Store::current()
        .ok_or_else(|| Failure::new(StatusCode::SERVICE_UNAVAILABLE, "model_config_unavailable"))?;
    if matches!(request.uri().path(), MODEL_CATALOG | MODEL_CHECK_TOOLS) {
        let profile =
            profile.ok_or_else(|| Failure::new(StatusCode::UNAUTHORIZED, "unauthorized"))?;
        if request.uri().path() == MODEL_CHECK_TOOLS {
            return model_tools(&store, profile).await;
        }
        return model_catalog(request, &store, profile).await;
    }
    let method = request.method().clone();
    let update = if method == Method::PUT {
        Some(read_model_body(request).await?)
    } else {
        None
    };
    let session_lock = if let Some(profile) = profile {
        let sessions = ipc::Sessions::at(store.directory().to_owned());
        let changed = || Failure::new(StatusCode::CONFLICT, "session_changed");
        let revision = model_session(&sessions, profile)?;
        if method == Method::GET {
            None
        } else {
            let lock = sessions.try_hold(&profile.base).map_err(|_| changed())?;
            if model_session(&sessions, profile)? != revision {
                return Err(changed());
            }
            Some(lock)
        }
    } else {
        None
    };

    let report = if let Some(update) = update {
        store
            .save(update)
            .map_err(|_| Failure::new(StatusCode::BAD_REQUEST, "invalid_model_settings"))?;
        store.report()
    } else if method == Method::POST {
        let (report, tested) = store.report_with_provider();
        drop(session_lock);
        if let Some(tested) = tested {
            let status = tested.check().await;
            let (mut current, active) = store.report_with_provider();
            if !active.is_some_and(|provider| provider.fingerprint() == tested.fingerprint()) {
                return Err(Failure::new(StatusCode::CONFLICT, "model_settings_changed"));
            }
            current.status = status;
            current
        } else {
            report
        }
    } else {
        store.report()
    };
    let response = Json(report).into_response();
    Ok(if profile.is_some() {
        response_actor(response, "human")
    } else {
        response
    })
}

fn model_session(
    sessions: &ipc::Sessions,
    profile: &Profile,
) -> Result<ipc::SessionRevision, Failure> {
    let changed = || Failure::new(StatusCode::CONFLICT, "session_changed");
    let (revision, session) = sessions.inspect(&profile.base).map_err(|_| changed())?;
    session
        .filter(|session| session.token == profile.token)
        .map(|_| revision)
        .ok_or_else(changed)
}

async fn model_tools(store: &llm::Store, profile: &Profile) -> Result<Response, Failure> {
    let sessions = ipc::Sessions::at(store.directory().to_owned());
    let revision = model_session(&sessions, profile)?;
    let tested = store.resolve();
    let expected = tested.as_ref().map(llm::Provider::fingerprint);
    let current = || {
        let changed = || Failure::new(StatusCode::CONFLICT, "session_changed");
        let _lock = sessions.try_hold(&profile.base).map_err(|_| changed())?;
        if model_session(&sessions, profile)? != revision {
            return Err(changed());
        }
        if store.resolve().as_ref().map(llm::Provider::fingerprint) != expected {
            return Err(Failure::new(StatusCode::CONFLICT, "model_settings_changed"));
        }
        Ok(())
    };
    let status = match &tested {
        Ok(provider) => provider.check_tools(|| current().is_ok()).await,
        Err(status) => *status,
    };
    current()?;
    Ok(response_actor(
        Json(json!({"status":status})).into_response(),
        "human",
    ))
}

async fn model_catalog(
    request: Request<Body>,
    store: &llm::Store,
    profile: &Profile,
) -> Result<Response, Failure> {
    let sessions = ipc::Sessions::at(store.directory().to_owned());
    let changed = || Failure::new(StatusCode::CONFLICT, "session_changed");
    let revision = model_session(&sessions, profile)?;
    let connection = read_model_body(request).await?;
    if model_session(&sessions, profile)? != revision {
        return Err(changed());
    }
    let result = store.catalog(connection).await;
    if model_session(&sessions, profile)? != revision {
        return Err(changed());
    }
    let catalog = result.map_err(|error| {
        use llm::CatalogError::*;
        let (status, code) = match error {
            KeyRequired => (StatusCode::BAD_REQUEST, "model_catalog_key_required"),
            InvalidConnection => (StatusCode::BAD_REQUEST, "invalid_model_connection"),
            Rejected => (StatusCode::BAD_GATEWAY, "model_catalog_rejected"),
            Unsupported => (StatusCode::BAD_GATEWAY, "model_catalog_unsupported"),
            Malformed => (StatusCode::BAD_GATEWAY, "model_catalog_malformed"),
            Limit => (StatusCode::BAD_GATEWAY, "model_catalog_limit"),
            Timeout => (StatusCode::GATEWAY_TIMEOUT, "model_catalog_timeout"),
            Unavailable => (StatusCode::BAD_GATEWAY, "model_catalog_unavailable"),
        };
        Failure::new(status, code)
    })?;
    Ok(response_actor(Json(catalog).into_response(), "human"))
}

async fn read_model_body<T: serde::de::DeserializeOwned>(
    request: Request<Body>,
) -> Result<T, Failure> {
    let json_type = single(request.headers(), header::CONTENT_TYPE.as_str())
        .and_then(|value| value.split(';').next())
        .is_some_and(|value| value.trim().eq_ignore_ascii_case("application/json"));
    if !json_type {
        return Err(Failure::new(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "invalid_content_type",
        ));
    }
    let invalid = || Failure::new(StatusCode::BAD_REQUEST, "invalid_json");
    let bytes = tokio::time::timeout(
        Duration::from_secs(3),
        to_bytes(request.into_body(), llm::LIMIT as usize),
    )
    .await
    .map_err(|_| invalid())?
    .map_err(|error| {
        if std::error::Error::source(&error)
            .is_some_and(|source| source.is::<http_body_util::LengthLimitError>())
        {
            Failure::new(StatusCode::PAYLOAD_TOO_LARGE, "body_too_large")
        } else {
            invalid()
        }
    })?;
    serde_json::from_slice(&bytes).map_err(|_| invalid())
}

async fn proxy(
    state: &Daemon,
    incoming: Request<Body>,
    base: &str,
    profile: Option<&Profile>,
) -> Result<Response, Failure> {
    let (request, body) = incoming.into_parts();
    #[cfg(any(
        unix,
        all(windows, target_pointer_width = "64", feature = "native-worker")
    ))]
    let _enrollment = if request.method == Method::DELETE
        && request.uri.path() == "/v1/auth/session"
        && profile.is_some_and(|profile| profile.actor == "human")
    {
        Some(state.agents.lock_enrollment_for_logout().await)
    } else {
        None
    };
    let writable = !matches!(request.method, Method::GET | Method::HEAD | Method::OPTIONS);
    let mut upstream = state.remote.request(
        request.method.clone(),
        format!("{base}{}", request.uri.path_and_query().unwrap()),
    );
    if request.headers.contains_key(ipc::GRANT_START) {
        let segments: Vec<_> = request.uri.path().split('/').collect();
        let stamp = single(&request.headers, ipc::GRANT_START)
            .filter(|value| chrono::DateTime::parse_from_rfc3339(value).is_ok());
        if request.method != Method::POST
            || !profile.is_some_and(|profile| profile.actor == "agent")
            || !matches!(
                segments.as_slice(),
                ["", "v1", "dm" | "topics", _, "messages"]
            )
        {
            return Err(Failure::new(StatusCode::FORBIDDEN, "invalid_grant_target"));
        }
        upstream = upstream.header(
            ipc::GRANT_START,
            stamp.ok_or_else(|| Failure::new(StatusCode::BAD_REQUEST, "invalid_grant_start"))?,
        );
    }
    for name in [
        "accept",
        "accept-encoding",
        "authorization",
        "content-type",
        "if-match",
        "idempotency-key",
        "range",
        ipc::EXPECT_ACTOR,
    ] {
        for value in request.headers.get_all(name) {
            upstream = upstream.header(name, value);
        }
    }
    if body.size_hint().exact() != Some(0) {
        if let Some(length) = body.size_hint().exact() {
            upstream = upstream.header(header::CONTENT_LENGTH, length);
        }
        let bounded = Body::new(http_body_util::Limited::new(body, MAX_BODY));
        upstream = upstream.body(reqwest::Body::wrap_stream(bounded.into_data_stream()));
    }
    let remote = upstream.send().await.map_err(|_| {
        Failure::new(
            StatusCode::BAD_GATEWAY,
            if writable {
                "request_unconfirmed"
            } else {
                "network_error"
            },
        )
    })?;
    let status = remote.status();
    if let Some(profile) = profile {
        let code = single(remote.headers(), ipc::ERROR_CODE).unwrap_or_default();
        let matched = single(remote.headers(), ipc::ACTOR) == Some(profile.actor);
        let confirmed = status.is_success();
        if confirmed && !matched {
            return Err(Failure::new(
                StatusCode::BAD_GATEWAY,
                if writable {
                    "request_unconfirmed"
                } else {
                    "invalid_response"
                },
            ));
        }
        if status == StatusCode::UNAUTHORIZED && code == "unauthorized"
            || confirmed
                && request.method == Method::DELETE
                && request.uri.path() == "/v1/auth/session"
        {
            state.forget(profile)?;
        } else if confirmed
            && profile.actor == "human"
            && request.method == Method::DELETE
            && status == StatusCode::NO_CONTENT
            && let Some(id) = crate::agents::proxy_revocation_id(request.uri.path())
        {
            state
                .agents
                .record_proxy_revocation(&state.projection, profile, &id)?;
            state.schedule(profile, true);
        } else if matched
            && let Some(room) =
                room_invalidation(&request.method, request.uri.path(), status, code, confirmed)
        {
            if profile.actor != "agent"
                || !(status == StatusCode::FORBIDDEN && !request.uri.path().ends_with("/messages"))
            {
                state.projection.invalidate(profile, Some(room))?;
            }
            state.schedule(profile, true);
        } else if confirmed {
            state.schedule(profile, writable);
        }
    }
    let mut response = Response::builder().status(status);
    for name in [
        "content-type",
        "content-length",
        "content-encoding",
        "content-disposition",
        "content-range",
        "accept-ranges",
        "etag",
        "retry-after",
        "location",
        "www-authenticate",
        ipc::ACTOR,
        ipc::ERROR_CODE,
        "x-request-id",
    ] {
        for value in remote.headers().get_all(name) {
            response = response.header(name, value);
        }
    }
    response
        .body(Body::from_stream(remote.bytes_stream()))
        .map_err(|_| Failure::new(StatusCode::BAD_GATEWAY, "invalid_response"))
}

fn room_invalidation<'route>(
    method: &Method,
    path: &'route str,
    status: StatusCode,
    code: &str,
    confirmed: bool,
) -> Option<(&'static str, &'route str)> {
    let parts: Vec<_> = path.strip_prefix("/v1/")?.split('/').collect();
    let kind = match parts.first().copied()? {
        "topics" => "topics",
        "dm" | "conversations" => "conversations",
        _ => return None,
    };
    let id = *parts.get(1)?;
    let denied = (status == StatusCode::NOT_FOUND && code == "not_found")
        || (status == StatusCode::FORBIDDEN && code == "forbidden");
    let room_read = method == Method::GET
        && matches!(parts.as_slice(), [_, _] | [_, _, "messages" | "mentions"]);
    let destructive = matches!(
        (method, parts.as_slice()),
        (&Method::POST, ["topics", _, "leave"])
            | (&Method::DELETE, ["topics", _])
            | (&Method::PUT, ["dm", _, "clear"])
            | (&Method::DELETE, ["topics", _, "messages", _])
    );
    (denied && room_read || confirmed && destructive).then_some((kind, id))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn forced_shutdown_preserves_protocol_and_does_not_confirm_writes() {
        for (read, code) in [(true, "daemon_stopping"), (false, "request_unconfirmed")] {
            let response = shutdown_response(read);
            assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
            assert_eq!(response.headers()[ipc::PROTOCOL], "1");
            assert_eq!(response.headers()[ipc::ERROR_CODE], code);
        }
    }

    #[test]
    fn traversal_and_encoded_separator_do_not_reach_the_upstream() {
        assert!(valid_path("/v1/topics/topic_test/messages"));
        for bad in [
            "/v1//me",
            "/v1/../me",
            "/v1/%2e./me",
            "/v1/%61gent/connections/agtc_test",
            "/v1/agent/connections/%61gtc_test",
            "/v1/a%2",
            "/v1/a%2Fb",
            "/v1/a%5Cb",
            "/v1/a%00b",
        ] {
            assert!(!valid_path(bad), "{bad}");
        }
    }

    #[cfg(all(
        windows,
        not(all(target_pointer_width = "64", feature = "native-worker"))
    ))]
    #[tokio::test]
    async fn preview_blocks_local_management_but_persists_cloud_revocation() {
        const ID: &str = "agtc_01010101010101010101010101010101";
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let (sent, mut received) = tokio::sync::mpsc::unbounded_channel();
        let app = Router::new().fallback(move |request: Request<Body>| {
            sent.send((request.method().clone(), request.uri().path().to_owned()))
                .unwrap();
            async { (StatusCode::NO_CONTENT, [(ipc::ACTOR, "human")]) }
        });
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let directory = tempfile::tempdir().unwrap();
        let remote = reqwest::Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(3))
            .build()
            .unwrap();
        let state = Arc::new(Daemon {
            projection: Projection::open(Connection::open_in_memory().unwrap(), remote.clone())
                .unwrap(),
            agents: Agents::new(directory.path().to_owned()),
            remote,
            info: Value::Null,
            wake: Notify::new(),
            scheduled: Mutex::new(HashMap::new()),
        });
        state.maintain().await;
        let request = |method: Method, path: &str, actor: &str, token: &str, body: Body| {
            Request::builder()
                .method(method)
                .uri(path)
                .header(header::HOST, ipc::HOST)
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .header(ipc::API_BASE, &base)
                .header(ipc::EXPECT_ACTOR, actor)
                .header(header::CONTENT_TYPE, "application/json")
                .body(body)
                .unwrap()
        };
        let repo = directory.path().join("must-not-initialize");
        let local = format!("/local/v1/agents/{ID}");
        let blocked = ["create", "pause", "resume", "migrate", "access"]
            .into_iter()
            .map(|action| {
                let body = if action == "access" {
                    json!({"options":{"id":"preview-fixture"}, "mode":"workspace-full"})
                } else {
                    json!({"options":{"id":"preview-fixture", "repo":repo, "baseline":"main"}, "initializeRepo":true})
                };
                (
                    Method::POST,
                    format!("{MANAGED_PATH}{action}"),
                    Body::from(body.to_string()),
                )
            })
            .chain([
                (
                    Method::PUT,
                    local.clone(),
                    Body::from(
                        json!({
                            "name": "preview-fixture",
                            "introduction": "",
                            "newMessages": "all",
                            "replyPolicy": "manual",
                            "lazyLoading": false,
                            "contextMessages": 20,
                        })
                        .to_string(),
                    ),
                ),
                (Method::DELETE, local.clone(), Body::empty()),
                (Method::POST, format!("{local}/hide"), Body::empty()),
            ]);
        for (method, path, body) in blocked {
            let response = route(
                State(state.clone()),
                request(method, &path, "human", "as_h_fixture", body),
            )
            .await;
            assert_eq!(response.status(), StatusCode::NOT_IMPLEMENTED, "{path}");
            assert_eq!(
                response.headers()[ipc::ERROR_CODE],
                "agent_management_unsupported"
            );
        }
        let response = route(
            State(state.clone()),
            request(
                Method::POST,
                "/local/v1/managed-agents/create",
                "agent",
                "as_a_AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA",
                Body::empty(),
            ),
        )
        .await;
        assert_eq!(response.status(), StatusCode::FORBIDDEN);
        assert_eq!(response.headers()[ipc::ERROR_CODE], "actor_mismatch");
        assert!(received.try_recv().is_err());
        assert!(
            std::fs::read_dir(directory.path())
                .unwrap()
                .next()
                .is_none()
        );

        let cloud = format!("/v1/agent/connections/{ID}");
        let response = route(
            State(state.clone()),
            request(
                Method::DELETE,
                &cloud,
                "human",
                "as_h_fixture",
                Body::empty(),
            ),
        )
        .await;
        assert_eq!(response.status(), StatusCode::NO_CONTENT);
        assert_eq!(received.try_recv().unwrap(), (Method::DELETE, cloud));
        state.maintain().await;
        let db = state.projection.db.lock().unwrap();
        assert!(crate::agents::persisted_proxy_revocation(&db, &base, ID).unwrap());
        server.abort();
    }

    #[cfg(all(
        windows,
        not(all(target_pointer_width = "64", feature = "native-worker"))
    ))]
    #[test]
    fn preview_does_not_spawn_a_sibling_worker() {
        let temp = tempfile::tempdir().unwrap();
        let probe = temp.path().join("preview-test.exe");
        let worker = temp.path().join("agent-social-worker.exe");
        let marker = temp.path().join("worker-started");
        std::fs::copy(std::env::current_exe().unwrap(), &probe).unwrap();
        let compiled = std::process::Command::new(option_env!("RUSTC").unwrap_or("rustc"))
            .arg(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/tests/support/windows_worker_probe.rs"
            ))
            .arg("-o")
            .arg(&worker)
            .current_dir(temp.path())
            .output()
            .unwrap();
        assert!(
            compiled.status.success(),
            "{}",
            String::from_utf8_lossy(&compiled.stderr)
        );
        assert!(
            std::process::Command::new(&worker)
                .arg(temp.path())
                .arg("roster")
                .status()
                .unwrap()
                .success()
        );
        assert_eq!(std::fs::read(&marker).unwrap(), b"ran");
        std::fs::remove_file(&marker).unwrap();

        let output = std::process::Command::new(probe)
            .args([
                "--exact",
                "daemon::tests::preview_blocks_local_management_but_persists_cloud_revocation",
            ])
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success() && stdout.contains("1 passed"),
            "{stdout}\n{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(!marker.exists(), "Daemon spawned the sibling Worker");
    }

    #[cfg(windows)]
    #[test]
    fn database_refuses_linked_sidecars_and_creates_private_sqlite_files()
    -> Result<(), Box<dyn std::error::Error>> {
        use std::io::Write as _;
        let temp = tempfile::tempdir()?;
        let directory = temp.path().join("state");
        ipc::private_dir(&directory, true)?;
        let _directory_guard = ipc::windows::hold_private_dir(&directory)?;
        let source = directory.join("source");
        let sentinel = b"must not be touched by SQLite";
        ipc::windows::create_private_file(&source)?.write_all(sentinel)?;
        for name in [
            "local.sqlite3",
            "local.sqlite3-wal",
            "local.sqlite3-shm",
            "local.sqlite3-journal",
        ] {
            let linked = directory.join(name);
            std::fs::hard_link(&source, &linked)?;
            let error = database(&directory).expect_err("accepted a hard-linked SQLite file");
            assert_eq!(
                error.downcast_ref::<io::Error>().map(io::Error::kind),
                Some(io::ErrorKind::PermissionDenied),
                "wrong error for {name}: {error}"
            );
            assert_eq!(std::fs::read(&linked)?, sentinel);
            std::fs::remove_file(linked)?;
            assert!(!directory.join("local.sqlite3").exists());
        }

        let database = database(&directory)?;
        database.execute_batch("CREATE TABLE acl_test(value INTEGER)")?;
        ipc::windows::check_private_file(&directory.join("local.sqlite3"))?;
        for name in ["local.sqlite3-wal", "local.sqlite3-shm"] {
            ipc::windows::check_sqlite_sidecar(&directory.join(name))
                .map_err(|error| format!("SQLite sidecar {name} is not private: {error}"))?;
        }
        Ok(())
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn socket_never_unlinks_live_or_untrusted_entries() -> io::Result<()> {
        let directory = tempfile::tempdir()?;
        let (socket, listener) = SocketFile::bind(directory.path())?;
        assert!(SocketFile::bind(directory.path()).is_err());
        let path = socket.0.clone();
        drop(listener);
        drop(socket);
        fs::write(&path, b"do not delete")?;
        assert!(SocketFile::bind(directory.path()).is_err());
        assert_eq!(fs::read(path)?, b"do not delete");
        Ok(())
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn human_logout_waits_for_the_enrollment_guard() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let received = Arc::new(Notify::new());
        let notify = received.clone();
        let app = Router::new().fallback(move |request: Request<Body>| {
            let notify = notify.clone();
            async move {
                assert_eq!(request.method(), Method::DELETE);
                assert_eq!(request.uri().path(), "/v1/auth/session");
                notify.notify_one();
                (StatusCode::NO_CONTENT, [(ipc::ACTOR, "human")])
            }
        });
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let dir = tempfile::tempdir().unwrap();
        let remote = reqwest::Client::builder().no_proxy().build().unwrap();
        let state = Arc::new(Daemon {
            projection: Projection::open(Connection::open_in_memory().unwrap(), remote.clone())
                .unwrap(),
            agents: Agents::new(dir.path().to_owned()),
            remote,
            info: Value::Null,
            wake: Notify::new(),
            scheduled: Mutex::new(HashMap::new()),
        });
        let in_flight = state.agents.lock_enrollment_for_logout().await;
        let logout = tokio::spawn({
            let state = state.clone();
            async move {
                let request = Request::delete("/v1/auth/session")
                    .header(header::HOST, ipc::HOST)
                    .header(header::AUTHORIZATION, "Bearer as_h_fixture")
                    .header(ipc::API_BASE, base)
                    .header(ipc::EXPECT_ACTOR, "human")
                    .body(Body::empty())
                    .unwrap();
                handle(&state, request).await
            }
        });
        assert!(
            tokio::time::timeout(Duration::from_millis(50), received.notified())
                .await
                .is_err()
        );
        drop(in_flight);
        let result = tokio::time::timeout(Duration::from_secs(3), logout)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert_eq!(result.status(), StatusCode::NO_CONTENT);
        server.abort();
    }

    #[test]
    fn only_confirmed_destructive_writes_invalidate_the_room() {
        let topic = "/v1/topics/topic_test";
        assert_eq!(
            room_invalidation(&Method::DELETE, topic, StatusCode::NO_CONTENT, "", true),
            Some(("topics", "topic_test"))
        );
        assert_eq!(
            room_invalidation(
                &Method::DELETE,
                topic,
                StatusCode::FORBIDDEN,
                "forbidden",
                false
            ),
            None
        );
        let route = "/v1/dm/conv_test/clear";
        assert_eq!(
            room_invalidation(&Method::PUT, route, StatusCode::OK, "", true),
            Some(("conversations", "conv_test"))
        );
        assert_eq!(
            room_invalidation(&Method::PUT, route, StatusCode::OK, "", false),
            None
        );
        assert_eq!(
            room_invalidation(
                &Method::GET,
                "/v1/dm/conv_test/messages",
                StatusCode::NOT_FOUND,
                "upstream",
                false
            ),
            None
        );
    }
}

#[cfg(all(test, unix))]
#[path = "daemon_integration_tests.rs"]
mod integration_tests;
