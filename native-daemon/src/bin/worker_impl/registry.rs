use super::project::Binding;
use agent_social_local_ipc as ipc;
#[cfg(windows)]
use agent_social_local_ipc::windows::{
    PrivateDir as Directory, hold_ntfs_dir, hold_private_dir, same_file,
};
use agent_social_runtime::turn_evidence::LastTurn;
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use chrono::{DateTime, FixedOffset, TimeDelta, Utc};
use icu_properties::{
    CodePointMapData,
    props::{GeneralCategory, GeneralCategoryGroup as Category},
};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
    ffi::OsStr,
    fs::File,
    io::{self, Read},
    net::IpAddr,
    path::{Component, Path, PathBuf},
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};
#[cfg(unix)]
use std::{
    ffi::CString,
    fs::{self, OpenOptions},
    os::{
        fd::{AsRawFd, FromRawFd},
        unix::ffi::OsStrExt,
        unix::fs::{MetadataExt, OpenOptionsExt},
    },
};

#[cfg(unix)]
type Directory = File;
#[cfg(unix)]
pub(crate) type CredentialRoot<'a> = (&'a Path, (u64, u64));
#[cfg(windows)]
pub(crate) type CredentialRoot<'a> = &'a Directory;

const SNAPSHOT_LIMIT: u64 = 1 << 20;
const TURN_LIMIT: u64 = 1024;
pub(crate) const MAX_AGENTS: usize = 64;
const CREDENTIAL_WAIT: Duration = Duration::from_secs(1);
#[cfg(unix)]
const LOCK_FLAGS: libc::c_int =
    libc::O_RDONLY | libc::O_CLOEXEC | libc::O_NONBLOCK | libc::O_NOFOLLOW;
const ZERO_TIME: &str = "0001-01-01T00:00:00Z";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RegistryError {
    State,
    Config,
}

impl std::fmt::Display for RegistryError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(match self {
            Self::State => "local runtime state is unavailable",
            Self::Config => "managed agents require valid private configuration",
        })
    }
}

impl std::error::Error for RegistryError {}

pub(crate) fn configs(state: &Path) -> Result<Vec<Value>, RegistryError> {
    State::open(state)?
        .configs()
        .map(|records| records.into_iter().map(|(raw, _)| raw).collect())
}

pub(crate) fn private_files(record: &Value) -> impl Iterator<Item = &Path> {
    [
        "credentialFile",
        "jcodeEnvFile",
        "codexEnvFile",
        "claudeEnvFile",
        "jcode",
        "codex",
        "claude",
    ]
    .into_iter()
    .filter_map(|field| record[field].as_str())
    .map(Path::new)
}

pub(crate) fn project_excludes_agents(
    state: &Path,
    root: &Path,
    configs: &[Value],
) -> Result<bool, RegistryError> {
    let legacy = State::open(state)?
        .legacy()
        .map_err(|_| RegistryError::Config)?;
    Ok(excludes_private_files(root, &legacy, configs.iter()))
}

fn excludes_private_files<'a>(
    root: &Path,
    legacy: &LegacyConfig,
    records: impl Iterator<Item = &'a Value>,
) -> bool {
    !project_conflict(root, Path::new(&legacy.credential_file))
        && !records
            .flat_map(private_files)
            .any(|path| project_conflict(root, path))
}

pub(crate) fn new_binding(
    state: &Path,
    alias: &str,
    connection: &str,
) -> Result<bool, RegistryError> {
    let state = State::open(state)?;
    let legacy = state.legacy().map_err(|_| RegistryError::Config)?;
    Ok(state.not_retired(alias) && (connection.is_empty() || legacy.connection_id != connection))
}

pub(crate) fn validate_configs(records: Vec<Value>) -> Result<Vec<Value>, RegistryError> {
    decode_configs(records).map(|records| records.into_iter().map(|(raw, _)| raw).collect())
}

pub(crate) fn settings(config: &Value) -> Result<Value, RegistryError> {
    decode_config(config).map(|config| json!(config.settings()))
}

#[derive(Clone)]
pub(crate) struct WorkspaceProfile {
    pub(crate) mode: &'static str,
    pub(crate) access: String,
    pub(crate) settings: Value,
}

pub(crate) fn workspace_profile(record: &Value) -> Result<WorkspaceProfile, RegistryError> {
    let config = decode_config(record)?;
    Ok(WorkspaceProfile {
        mode: config.workspace_source(),
        access: config.access().to_owned(),
        settings: json!(config.settings()),
    })
}

pub(crate) fn unlinked_workspace(directory: &Path, alias: &str) -> PathBuf {
    directory
        .canonicalize()
        .unwrap_or_else(|_| directory.to_owned())
        .join(format!("worktree-{alias}"))
}

pub(crate) fn valid_settings(value: &Value) -> bool {
    value.is_object()
        && serde_json::from_value::<Settings>(value.clone()).is_ok_and(|settings| settings.valid())
}

pub(crate) fn worker_base(origin: &str) -> Option<String> {
    let (scheme, host, port) = origin_parts(origin)?;
    let host = host.to_lowercase();
    if port.is_empty() || matches!((scheme, port), ("http", "80") | ("https", "443")) {
        Some(format!("{scheme}://{host}"))
    } else {
        Some(format!("{scheme}://{host}:{port}"))
    }
}

pub(crate) fn runnable(
    state: &Path,
    base: &str,
    id: &str,
) -> Result<Option<(Value, String)>, RegistryError> {
    let state = State::open(state)?;
    let mut configs = state.configs()?;
    let Some(position) = configs.iter().position(|(_, config)| {
        !config.paused
            && config.connection_id == id
            && worker_base(&config.api_origin).as_deref() == Some(base)
    }) else {
        return Ok(None);
    };
    let legacy = state.legacy().map_err(|_| RegistryError::Config)?;
    let config = &configs[position].1;
    if !state.can_run(config, &legacy)
        || config.live_project.as_ref().is_some_and(|project| {
            !excludes_private_files(&project.root, &legacy, configs.iter().map(|(raw, _)| raw))
        })
    {
        return Ok(None);
    }
    let (raw, config) = configs.swap_remove(position);
    let (send, receive) = mpsc::sync_channel(1);
    let deadline = Instant::now() + CREDENTIAL_WAIT;
    thread::Builder::new()
        .spawn(move || {
            let token = credential(
                Path::new(&config.credential_file),
                Some(state.credential_root()),
            );
            let _ = send.send(token);
        })
        .map_err(|_| RegistryError::State)?;
    let token = receive
        .recv_timeout(deadline.saturating_duration_since(Instant::now()))
        .ok()
        .flatten();
    Ok(token.map(|token| (raw, token)))
}

pub(crate) fn roster(state: &Path) -> Result<Value, RegistryError> {
    roster_for(state, None)
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub(crate) struct StoredTurn {
    pub(crate) binding: String,
    pub(crate) last_turn: LastTurn,
}

pub(crate) fn roster_for(
    state: &Path,
    inspector: Option<(&str, &str)>,
) -> Result<Value, RegistryError> {
    let state = State::open(state)?;
    let guard = state.snapshot_guard().map_err(|_| RegistryError::State)?;
    let configs = state.configs()?;
    let legacy = state.legacy();
    let mut entries = Vec::with_capacity(configs.len() + 1);
    let mut paths = Vec::with_capacity(configs.len() + 1);
    for (_, config) in &configs {
        let mut entry = json!({
            "base": worker_base(&config.api_origin),
            "id": config.connection_id,
            "alias": config.id,
            "settings": config.settings(),
        });
        if !config.device_id.is_empty() {
            entry["binding"] = json!({
                "AgentID": config.id, "ConnectionID": config.connection_id,
                "DeviceID": config.device_id, "TopicID": config.topic_id,
            });
        }
        if matches!(&legacy, Ok(legacy) if state.can_run(config, legacy)) {
            entry["runnable"] = json!(true);
        }
        paths.push((PathBuf::from(&config.credential_file), true));
        entries.push(entry);
    }
    if let Ok(legacy) = &legacy
        && !legacy.connection_id.is_empty()
    {
        entries.push(json!({"base": worker_base(&legacy.api_origin), "id": legacy.connection_id}));
        paths.push((PathBuf::from(&legacy.credential_file), false));
    }
    let now = Utc::now();
    let runtime = state.runtime(&configs, now);
    if let Some((base, owner)) = inspector {
        for ((raw, config), entry) in configs.iter().zip(&mut entries) {
            if config.device_id.is_empty()
                || entry["base"] != base
                || config.sender_id != owner
                || (config.baseline.is_empty() && !config.project_only)
                || !matches!(config.harness.as_str(), "jcode" | "codex")
                || config.access() == "read-write"
            {
                continue;
            }
            entry["workspace"] = json!({
                "owner":owner, "revision":config.revision,
                "path":state.workspace(config), "mode":config.workspace_mode(),
                "access":config.access(), "harness":config.harness,
            });
            if config.project_only {
                entry["workspace"]["projectOnly"] = json!(true);
            }
            if entry["runnable"] == true {
                let binding = super::local::fingerprint(raw);
                let name = format!("managed-{}.last-turn.json", config.id);
                let journal_name = format!("managed-{}.native-job.json", config.id);
                if let Ok(record) = state.json::<StoredTurn>(&name, TURN_LIMIT)
                    && record.last_turn.valid()
                    && let Ok(journal) =
                        state.json::<super::journal::Record>(&journal_name, SNAPSHOT_LIMIT)
                    && journal
                        .turn_binding(&super::local::journal_identity(base, raw), &binding)
                        .as_ref()
                        == Some(&record.binding)
                {
                    entry["workspace"]["lastTurn"] = json!(record.last_turn);
                }
                if let Ok(Some(view)) = state.stored_view(config)
                    && view.binding == binding
                {
                    entry["workspace"]["inboxReady"] = json!(state.ready(config, &view, now));
                }
            }
        }
    }
    if guard.is_none()
        && state
            .lock_file("status.lock")
            .map_err(|_| RegistryError::State)?
            .is_some()
    {
        return Err(RegistryError::State);
    }
    drop(guard);
    for ((_, config), entry) in configs.iter().zip(&mut entries) {
        if let Some(project) = &config.live_project
            && !legacy.as_ref().is_ok_and(|legacy| {
                excludes_private_files(&project.root, legacy, configs.iter().map(|(raw, _)| raw))
            })
        {
            entry["runnable"] = json!(false);
            if let Some(workspace) = entry.get_mut("workspace") {
                workspace["available"] = json!(false);
                workspace["inboxReady"] = json!(false);
            }
            continue;
        }
        if let Some(workspace) = entry.get_mut("workspace") {
            let available = if let Some(project) = &config.live_project {
                project.verify(&state.path).is_ok()
            } else {
                !config.project_only
                    && super::worker_worktree::checkout_available(
                        Path::new(&config.repo),
                        &config.baseline,
                        &state.workspace(config),
                        &config.branch,
                    )
            };
            workspace["available"] = json!(available);
        }
    }
    collect_tokens(
        &mut entries,
        paths,
        CREDENTIAL_WAIT,
        move |path, managed| credential(path, managed.then(|| state.credential_root())),
    );
    let mut result = json!({"entries": entries});
    if let Some(runtime) = runtime {
        result["runtime"] = runtime;
    }
    if serde_json::to_vec(&result)
        .map_err(|_| RegistryError::State)?
        .len() as u64
        > 4 * SNAPSHOT_LIMIT
    {
        return Err(RegistryError::State);
    }
    Ok(result)
}

struct State {
    directory: Directory,
    path: PathBuf,
    #[cfg(unix)]
    identity: (u64, u64),
}

impl State {
    fn open(path: &Path) -> Result<Self, RegistryError> {
        if !path.is_absolute() || path.to_str().is_none() {
            return Err(RegistryError::State);
        }
        #[cfg(unix)]
        {
            let path = clean_path(path);
            let directory = OpenOptions::new()
                .read(true)
                .custom_flags(LOCK_FLAGS | libc::O_DIRECTORY)
                .open(&path)
                .map_err(|_| RegistryError::State)?;
            let info = directory.metadata().map_err(|_| RegistryError::State)?;
            if !ipc::private(&info) {
                return Err(RegistryError::State);
            }
            Ok(Self {
                directory,
                path,
                identity: (info.dev(), info.ino()),
            })
        }
        #[cfg(windows)]
        {
            let (directory, path) =
                super::state::open_private_root(path).map_err(|_| RegistryError::State)?;
            Ok(Self { directory, path })
        }
    }

    fn credential_root(&self) -> CredentialRoot<'_> {
        #[cfg(unix)]
        return (&self.path, self.identity);
        #[cfg(windows)]
        return &self.directory;
    }

    fn json<T: DeserializeOwned>(&self, name: &str, limit: u64) -> io::Result<T> {
        let bytes = read_bounded(private_file(&self.directory, OsStr::new(name))?, limit)?;
        serde_json::from_slice(&bytes).map_err(|_| io::ErrorKind::InvalidData.into())
    }

    fn configs(&self) -> Result<Vec<(Value, ManagedConfig)>, RegistryError> {
        let records: Vec<Value> = match self.json("managed-agents.json", SNAPSHOT_LIMIT) {
            Ok(records) => records,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(_) => return Err(RegistryError::Config),
        };
        decode_configs(records)
    }

    fn legacy(&self) -> io::Result<LegacyConfig> {
        match self.json::<LegacyConfig>("config.json", 8192) {
            Ok(config) if config.valid() => Ok(config),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(LegacyConfig::default()),
            _ => Err(io::ErrorKind::InvalidData.into()),
        }
    }

    fn can_run(&self, config: &ManagedConfig, legacy: &LegacyConfig) -> bool {
        !config.paused
            && config.supported_by_worker()
            && config.connection_id != legacy.connection_id
            && self.not_retired(&config.id)
    }

    #[cfg(unix)]
    fn not_retired(&self, alias: &str) -> bool {
        let Ok(name) = CString::new(format!("managed-{alias}.retired.json")) else {
            return false;
        };
        let mut metadata = std::mem::MaybeUninit::<libc::stat>::uninit();
        let found = unsafe {
            libc::fstatat(
                self.directory.as_raw_fd(),
                name.as_ptr(),
                metadata.as_mut_ptr(),
                libc::AT_SYMLINK_NOFOLLOW,
            )
        };
        found == -1 && io::Error::last_os_error().kind() == io::ErrorKind::NotFound
    }

    #[cfg(windows)]
    fn not_retired(&self, alias: &str) -> bool {
        self.directory
            .open_file(OsStr::new(&format!("managed-{alias}.retired.json")))
            .is_err_and(|error| error.kind() == io::ErrorKind::NotFound)
    }

    fn snapshot_guard(&self) -> io::Result<Option<File>> {
        let Some(lock) = self.lock_file("status.lock")? else {
            return Ok(None);
        };
        let deadline = Instant::now() + Duration::from_secs(12);
        while !try_shared(&lock)? {
            if Instant::now() >= deadline {
                return Err(io::ErrorKind::TimedOut.into());
            }
            thread::sleep(Duration::from_millis(20));
        }
        let current = self
            .lock_file("status.lock")?
            .ok_or(io::ErrorKind::NotFound)?;
        if !same_file(&lock, &current)? {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        Ok(Some(lock))
    }

    fn lock_file(&self, name: &str) -> io::Result<Option<File>> {
        let name = OsStr::new(name);
        #[cfg(unix)]
        let file = private_file(&self.directory, name);
        #[cfg(windows)]
        let file = self.directory.open_lock(name);
        match file {
            Ok(file) => Ok(Some(file)),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error),
        }
    }

    fn lock_busy(&self, name: &str) -> io::Result<bool> {
        match self.lock_file(name)? {
            Some(file) => try_shared(&file).map(|acquired| !acquired),
            None => Ok(false),
        }
    }

    fn runtime(&self, configs: &[(Value, ManagedConfig)], now: DateTime<Utc>) -> Option<Value> {
        let snapshot = match self.json::<Snapshot>("status.json", SNAPSHOT_LIMIT) {
            Ok(snapshot)
                if snapshot.connections.len() <= 1 && snapshot.sessions.len() <= MAX_AGENTS =>
            {
                snapshot
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => Snapshot::default(),
            _ => return None,
        };
        let sessions: Vec<Value> = snapshot
            .sessions
            .into_iter()
            .flatten()
            .filter_map(|session| session.active(now))
            .collect();
        let mut runtime = json!({
            "updatedAt": ZERO_TIME, "connections": [], "sessions": sessions,
            "managedInboxReadiness": true, "serving": true,
        });
        if agent_social_runtime::JCODE_WORKSPACE {
            runtime["managedWorkspaceRead"] = json!(true);
        }
        if !configs.is_empty() {
            runtime["agents"] = json!(
                configs
                    .iter()
                    .map(|(_, config)| self.view(config, now))
                    .collect::<Vec<_>>()
            );
        }
        Some(runtime)
    }

    fn workspace(&self, config: &ManagedConfig) -> PathBuf {
        if let Some(project) = &config.live_project {
            project.root.clone()
        } else if config.project_only {
            unlinked_workspace(&self.path, &config.id)
        } else if config.baseline.is_empty() {
            PathBuf::from(&config.repo)
        } else {
            self.path.join(format!("worktree-{}", config.id))
        }
    }

    fn stored_view(&self, config: &ManagedConfig) -> io::Result<Option<StoredView>> {
        let view_file = format!("managed-{}.view.json", config.id);
        let view = self.json::<Option<StoredView>>(&view_file, SNAPSHOT_LIMIT)?;
        Ok(view.filter(|view| {
            config.supported_by_worker()
                && view.id == config.id
                && view.repo == config.repo
                && if config.project_only || config.live_project.is_some() {
                    self.workspace(config).as_os_str() == OsStr::new(&view.workspace)
                } else {
                    same_workspace(&self.workspace(config), Path::new(&view.workspace))
                }
                && view.baseline == config.baseline
                && safe_text(&view.status, 512)
        }))
    }

    fn ready(&self, config: &ManagedConfig, view: &StoredView, now: DateTime<Utc>) -> bool {
        view.online
            && view.inbox_ready
            && view.revision == config.revision
            && view.last_seen.is_some_and(|time| {
                nonzero_time(time)
                    && time <= now
                    && now.signed_duration_since(time) <= TimeDelta::seconds(36)
            })
            && matches!(
                self.lock_busy(&format!("managed-{}.worker-lock.json", config.id)),
                Ok(true)
            )
    }

    fn view(&self, config: &ManagedConfig, now: DateTime<Utc>) -> Value {
        let (mut status, mut online, mut ready, mut last_seen) =
            ("configured".to_owned(), false, false, None);
        match self.stored_view(config) {
            Ok(Some(view)) => {
                let current = self.ready(config, &view, now);
                (status, online, ready, last_seen) =
                    (view.status, view.online, view.inbox_ready, view.last_seen);
                if !config.paused && (status == "ready" || online || ready) && !current {
                    (status, online, ready) = ("connecting".to_owned(), false, false);
                }
            }
            Err(error) if error.kind() != io::ErrorKind::NotFound => {
                status = "status_unavailable".into()
            }
            _ => {}
        }
        if config.paused {
            let worker_lock = format!("managed-{}.worker-lock.json", config.id);
            let turn_lock = format!("managed-{}.turn-lock.json", config.id);
            status = if matches!(self.lock_busy(&worker_lock), Ok(false))
                && matches!(self.lock_busy(&turn_lock), Ok(false))
            {
                "paused"
            } else {
                "pausing"
            }
            .into();
            (online, ready) = (false, false);
        }
        let mut result = json!({
            "id": config.id, "name": config.settings().name,
            "baseline": config.baseline, "status": status, "online": online,
            "harness": if config.harness.is_empty() { "claude" } else { &config.harness },
            "workspaceAccess": config.access(),
        });
        if config.git_history {
            result["gitHistory"] = json!(true);
        }
        if let Some(repository) = &config.github_public {
            result["githubPublic"] = json!(repository);
        }
        if config.github_linked.is_some() {
            result["githubLinked"] = json!(true);
        }
        if config.live_project.is_none() {
            let workspace = self.workspace(config);
            let repo = if config.project_only {
                workspace.to_str().unwrap_or_default()
            } else {
                &config.repo
            };
            #[cfg(unix)]
            let repo_name = repo
                .trim_end_matches('/')
                .rsplit('/')
                .next()
                .filter(|name| !name.is_empty())
                .unwrap_or("/");
            #[cfg(windows)]
            let repo_name = Path::new(repo)
                .file_name()
                .and_then(OsStr::to_str)
                .unwrap_or("/");
            result["repo"] = json!(repo);
            result["repoName"] = json!(repo_name);
            result["workspace"] = json!(workspace);
        }
        if ready {
            result["inboxReady"] = json!(true);
        }
        if let Some(time) = last_seen.filter(|time| nonzero_time(*time)) {
            result["lastSeen"] = json!(wire_time(time));
        }
        if status == "awaiting_write_approval"
            && config.access() == "read-write"
            && let Ok(job) =
                self.json::<Job>(&format!("managed-{}.job.json", config.id), SNAPSHOT_LIMIT)
            && let Some(message) = job.pending_write_message(config)
        {
            result["pendingWriteMessage"] = json!(message);
        }
        result
    }
}

#[cfg(unix)]
fn open_at(directory: &File, name: &OsStr, flags: libc::c_int) -> io::Result<File> {
    let name = CString::new(name.as_bytes()).map_err(|_| io::ErrorKind::InvalidInput)?;
    let descriptor = unsafe { libc::openat(directory.as_raw_fd(), name.as_ptr(), flags) };
    if descriptor < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(unsafe { File::from_raw_fd(descriptor) })
}

#[cfg(unix)]
fn private_file(directory: &Directory, name: &OsStr) -> io::Result<File> {
    let file = open_at(directory, name, LOCK_FLAGS)?;
    let info = file.metadata()?;
    if !info.is_file() || !ipc::private(&info) || info.mode() & 0o7777 != 0o600 || info.nlink() != 1
    {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    Ok(file)
}

#[cfg(windows)]
fn private_file(directory: &Directory, name: &OsStr) -> io::Result<File> {
    directory.open_file(name)
}

fn read_bounded(file: File, limit: u64) -> io::Result<Vec<u8>> {
    if file.metadata()?.len() > limit {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut bytes = Vec::new();
    file.take(limit + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > limit {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(bytes)
}

#[cfg(unix)]
fn same_file(left: &File, right: &File) -> io::Result<bool> {
    let (left, right) = (left.metadata()?, right.metadata()?);
    Ok((left.dev(), left.ino()) == (right.dev(), right.ino()))
}

#[cfg(unix)]
fn try_shared(file: &File) -> io::Result<bool> {
    loop {
        if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_SH | libc::LOCK_NB) } == 0 {
            return Ok(true);
        }
        let error = io::Error::last_os_error();
        match error.kind() {
            io::ErrorKind::Interrupted => continue,
            io::ErrorKind::WouldBlock => return Ok(false),
            _ => return Err(error),
        }
    }
}

#[cfg(windows)]
fn try_shared(file: &File) -> io::Result<bool> {
    match file.try_lock_shared() {
        Ok(()) => Ok(true),
        Err(std::fs::TryLockError::WouldBlock) => Ok(false),
        Err(std::fs::TryLockError::Error(error)) => Err(error),
    }
}

fn clean_path(path: &Path) -> PathBuf {
    let mut clean = PathBuf::new();
    for part in path.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => {
                clean.pop();
            }
            part => clean.push(part.as_os_str()),
        }
    }
    clean
}

fn absolute_path(path: &str) -> bool {
    Path::new(path).is_absolute() && safe_text(path, 4096)
}

pub(crate) fn project_conflict(root: &Path, path: &Path) -> bool {
    if path.as_os_str().is_empty() {
        return false;
    }
    if within_workspace(root, path) {
        return true;
    }
    for ancestor in path.ancestors() {
        match ancestor.canonicalize() {
            Ok(resolved) => return within_workspace(root, &resolved),
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(_) => return true,
        }
    }
    true
}

fn safe_text(value: &str, limit: usize) -> bool {
    if value.len() > limit {
        return false;
    }
    let printable = if value.is_ascii() {
        value.bytes().all(|byte| (b' '..=b'~').contains(&byte))
    } else {
        let categories = CodePointMapData::<GeneralCategory>::new();
        let printable = Category::Letter
            .union(Category::Mark)
            .union(Category::Number)
            .union(Category::Punctuation)
            .union(Category::Symbol);
        value
            .chars()
            .all(|character| character == ' ' || printable.contains(categories.get(character)))
    };
    printable
        && !value.as_bytes().windows(48).any(|segment| {
            segment.starts_with(b"as_")
                && segment[3].is_ascii_lowercase()
                && segment[4] == b'_'
                && segment[5..]
                    .iter()
                    .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
        })
}

pub(crate) fn valid_id(value: &str, prefix: &str) -> bool {
    value.strip_prefix(prefix).is_some_and(|suffix| {
        suffix.len() == 32
            && suffix
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    })
}

pub(crate) fn valid_alias(value: &str, limit: usize) -> bool {
    value.len() <= limit
        && value.as_bytes().first().is_some_and(u8::is_ascii_lowercase)
        && value.bytes().all(|byte| {
            byte.is_ascii_lowercase() || byte.is_ascii_digit() || matches!(byte, b'_' | b'-')
        })
}

pub(crate) fn valid_name(value: &str) -> bool {
    !value.is_empty() && safe_text(value, 80)
}

pub(crate) fn valid_baseline(value: &str) -> bool {
    !value.is_empty() && safe_text(value, 255)
}

pub(crate) fn enrollment_branch(alias: &str, nonce: &str) -> String {
    const ALIAS_LIMIT: usize = super::worker_worktree::MANAGED_SLUG_LIMIT - 1 - 32;
    let branch = format!("agent-social/{alias}-{nonce}");
    if alias.len() <= ALIAS_LIMIT && safe_text(&branch, 100) {
        branch
    } else {
        format!(
            "agent-social/{}-{nonce}",
            &ipc::digest(alias)[..ALIAS_LIMIT]
        )
    }
}

fn valid_branch(alias: &str, branch: &str) -> bool {
    safe_text(branch, 100)
        && (branch.starts_with(&format!("agent-social/{alias}-"))
            || branch.rsplit_once('-').is_some_and(|(_, nonce)| {
                valid_id(nonce, "") && branch == enrollment_branch(alias, nonce)
            }))
}

#[test]
fn generated_branches_fit_and_stay_bound_to_the_full_alias() {
    let nonce = "a123c56789ab4def8123456789abcdef";
    for length in 1..=40 {
        let alias = "a".repeat(length);
        let branch = enrollment_branch(&alias, nonce);
        let slug = branch.strip_prefix("agent-social/").unwrap();
        assert!(slug.len() <= 63 && slug.ends_with(&format!("-{nonce}")));
        assert!(valid_branch(&alias, &branch));
        if length <= 30 {
            assert_eq!(slug, format!("{alias}-{nonce}"));
        } else {
            let other = format!("{}b", &alias[..length - 1]);
            assert!(!valid_branch(&other, &branch));
            assert!(valid_branch(&alias, &format!("agent-social/{alias}-old")));
        }
    }
    let alias = "as_a_example_agent";
    assert!(valid_branch(alias, &enrollment_branch(alias, nonce)));
}

pub(crate) fn valid_introduction(value: &str) -> bool {
    value.is_empty()
        || (safe_text(value, 2000)
            && value.chars().count() <= 500
            && value.chars().any(char::is_alphabetic))
}

fn origin_parts(raw: &str) -> Option<(&'static str, &str, &str)> {
    if !safe_text(raw, 512) || raw.contains(['?', '#']) {
        return None;
    }
    let (scheme, authority) = raw.strip_suffix('/').unwrap_or(raw).split_once("://")?;
    let scheme = match scheme.to_ascii_lowercase().as_str() {
        "http" => "http",
        "https" => "https",
        _ => return None,
    };
    if authority.contains('/') {
        return None;
    }
    ipc::normalize_base(&format!("{scheme}://{authority}"))?;
    let (host, port) = if authority.starts_with('[') {
        let end = authority.find(']')? + 1;
        (
            &authority[..end],
            authority[end..].strip_prefix(':').unwrap_or_default(),
        )
    } else {
        authority.rsplit_once(':').unwrap_or((authority, ""))
    };
    if scheme == "http"
        && !host.eq_ignore_ascii_case("localhost")
        && !host
            .trim_matches(['[', ']'])
            .parse::<IpAddr>()
            .is_ok_and(|ip| ip.to_canonical().is_loopback())
    {
        return None;
    }
    Some((scheme, host, port))
}

#[cfg(unix)]
fn within_workspace(root: &Path, path: &Path) -> bool {
    if clean_path(path).starts_with(clean_path(root)) {
        return true;
    }
    let Ok(info) = fs::metadata(root) else {
        return false;
    };
    path.ancestors().any(|parent| {
        fs::metadata(parent)
            .is_ok_and(|parent| (parent.dev(), parent.ino()) == (info.dev(), info.ino()))
    })
}

#[cfg(windows)]
fn within_workspace(root: &Path, path: &Path) -> bool {
    if clean_path(path).starts_with(clean_path(root)) {
        return true;
    }
    let Ok(root) = hold_ntfs_dir(root) else {
        return false;
    };
    path.ancestors()
        .find_map(|parent| hold_ntfs_dir(parent).ok())
        .is_some_and(|directory| root.contains(&directory).unwrap_or(false))
}

#[cfg(unix)]
fn same_workspace(expected: &Path, actual: &Path) -> bool {
    expected.as_os_str() == actual.as_os_str()
}

#[cfg(windows)]
fn same_workspace(expected: &Path, actual: &Path) -> bool {
    let Ok(expected) = hold_ntfs_dir(expected) else {
        return false;
    };
    hold_ntfs_dir(actual).is_ok_and(|actual| actual.identity() == expected.identity())
}

#[derive(Clone, Default, Deserialize, Serialize, PartialEq)]
#[serde(default, rename_all = "camelCase")]
struct Settings {
    name: String,
    introduction: String,
    new_messages: String,
    reply_policy: String,
    lazy_loading: bool,
    context_messages: i64,
}

impl Settings {
    fn valid(&self) -> bool {
        valid_name(&self.name)
            && valid_introduction(&self.introduction)
            && matches!(self.new_messages.as_str(), "topic-policy" | "direct-only")
            && matches!(self.reply_policy.as_str(), "automatic" | "disabled")
            && (0..=50).contains(&self.context_messages)
    }
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct ManagedConfig {
    id: String,
    name: String,
    description: String,
    repo: String,
    baseline: String,
    api_origin: String,
    connection_id: String,
    topic_id: String,
    sender_id: String,
    device_id: String,
    credential_file: String,
    #[serde(rename = "cli")]
    _cli: String,
    claude_env_file: String,
    claude: String,
    context_file: String,
    workspace_read: bool,
    workspace_full: bool,
    project_only: bool,
    #[serde(deserialize_with = "agent_social_runtime::non_null")]
    live_project: Option<Binding>,
    #[serde(deserialize_with = "agent_social_runtime::explicit_grant")]
    git_history: bool,
    #[serde(deserialize_with = "agent_social_runtime::non_null")]
    github_public: Option<String>,
    #[serde(deserialize_with = "agent_social_runtime::non_null")]
    github_linked: Option<String>,
    harness: String,
    codex: String,
    codex_env_file: String,
    jcode: String,
    jcode_env_file: String,
    branch: String,
    paused: bool,
    revision: u64,
    workspace_access: String,
    write_grant: u64,
    settings: Option<Settings>,
}

fn decode_config(raw: &Value) -> Result<ManagedConfig, RegistryError> {
    if !raw.is_object() {
        return Err(RegistryError::Config);
    }
    let config: ManagedConfig =
        serde_json::from_value(raw.clone()).map_err(|_| RegistryError::Config)?;
    config
        .valid()
        .then_some(config)
        .ok_or(RegistryError::Config)
}

fn decode_configs(records: Vec<Value>) -> Result<Vec<(Value, ManagedConfig)>, RegistryError> {
    if records.len() > MAX_AGENTS {
        return Err(RegistryError::Config);
    }
    let mut configs: Vec<(Value, ManagedConfig)> = Vec::with_capacity(records.len());
    for record in records {
        let config = decode_config(&record)?;
        if configs.iter().any(|(_, other)| config.conflicts(other)) {
            return Err(RegistryError::Config);
        }
        configs.push((record, config));
    }
    Ok(configs)
}

impl ManagedConfig {
    fn workspace_mode(&self) -> &'static str {
        match self.workspace_source() {
            "folder" => "project",
            mode => mode,
        }
    }

    fn workspace_source(&self) -> &'static str {
        if self.live_project.is_some() {
            return "live";
        }
        if self.project_only {
            return "unlinked";
        }
        let base = worker_base(&self.api_origin).unwrap_or_default();
        let managed = |key: String| {
            Path::new(&self.repo).ends_with(Path::new("agent-repositories").join(key))
        };
        if managed(ipc::standalone_repo_key(
            &base,
            &self.sender_id,
            &self.topic_id,
            &self.id,
        )) {
            "standalone"
        } else if managed(ipc::folder_repo_key(
            &base,
            &self.sender_id,
            &self.topic_id,
            &self.id,
        )) {
            "folder"
        } else {
            "project"
        }
    }

    fn supported_by_worker(&self) -> bool {
        #[cfg(unix)]
        return true;
        #[cfg(windows)]
        return cfg!(all(target_pointer_width = "64", feature = "native-worker"))
            && self.harness == "jcode"
            && matches!(
                self.access(),
                "read-only" | "workspace-read" | "workspace-full" | "project-read"
            )
            && (!self.baseline.is_empty() || self.project_only)
            && self.settings().context_messages == 0
            && worker_base(&self.api_origin)
                .as_deref()
                .is_some_and(|base| super::fixture::supports_base(base, true));
    }

    fn valid(&self) -> bool {
        let codex_configured = !self.codex.is_empty() || !self.codex_env_file.is_empty();
        let jcode_configured = !self.jcode.is_empty() || !self.jcode_env_file.is_empty();
        let claude_configured = !self.claude.is_empty() || !self.claude_env_file.is_empty();
        let (executable, env_file) = match self.harness.as_str() {
            "" | "claude" if !codex_configured && !jcode_configured => {
                (&self.claude, &self.claude_env_file)
            }
            "codex" if !claude_configured && !jcode_configured => {
                (&self.codex, &self.codex_env_file)
            }
            "jcode" if !claude_configured && !codex_configured && self.context_file.is_empty() => {
                (&self.jcode, &self.jcode_env_file)
            }
            _ => return false,
        };
        valid_alias(&self.id, 40)
            && valid_name(&self.name)
            && valid_introduction(&self.description)
            && [self.repo.as_str(), executable, &self.credential_file]
                .into_iter()
                .all(absolute_path)
            && (absolute_path(env_file) || self.harness == "jcode" && env_file.is_empty())
            && (self.context_file.is_empty()
                || (safe_text(&self.context_file, 512)
                    && !self.context_file.contains(['\\', ':'])
                    && self
                        .context_file
                        .split('/')
                        .all(|part| !part.is_empty() && !part.starts_with('.'))))
            && origin_parts(&self.api_origin).is_some_and(|(scheme, _, _)| {
                self.api_origin.starts_with(scheme) && !self.api_origin.ends_with('/')
            })
            && valid_id(&self.connection_id, "agtc_")
            && valid_id(&self.topic_id, "topic_")
            && valid_id(&self.sender_id, "usr_")
            && (self.device_id.is_empty() || valid_id(&self.device_id, "dev_"))
            && self
                .settings
                .as_ref()
                .is_none_or(|settings| *settings == Settings::default() || settings.valid())
            && matches!(
                self.workspace_access.as_str(),
                "" | "read-only" | "read-write"
            )
            && (self.write_grant == 0
                || (self.workspace_access == "read-write" && self.write_grant <= self.revision))
            && !(self.workspace_read && self.workspace_access == "read-write")
            && self.valid_project()
            && self.valid_repository_access()
            && (!self.workspace_full
                || (self.workspace_read && self.harness == "jcode" && !self.baseline.is_empty()))
            && (if self.baseline.is_empty() {
                self.branch.is_empty()
            } else {
                valid_baseline(&self.baseline) && valid_branch(&self.id, &self.branch)
            })
    }

    fn repository_access(&self) -> ipc::RepositoryAccess<'_> {
        ipc::RepositoryAccess {
            git_history: self.git_history,
            github_public: self.github_public.as_deref(),
            github_linked: self.github_linked.as_deref(),
        }
    }

    fn valid_repository_access(&self) -> bool {
        let repository = self.repository_access();
        if !repository.enabled() {
            return true;
        }
        self.harness == "jcode"
            && !self.device_id.is_empty()
            && repository.valid_for(self.access())
            && match self.workspace_source() {
                "live" => true,
                "project" => !self.baseline.is_empty(),
                "folder" => !self.baseline.is_empty() && !repository.git_history,
                _ => false,
            }
    }

    fn valid_project(&self) -> bool {
        if !self.project_only && self.live_project.is_none() {
            return true;
        }
        self.harness == "jcode"
            && !self.device_id.is_empty()
            && !self.workspace_read
            && !self.workspace_full
            && self.workspace_access != "read-write"
            && self.project_only == self.baseline.is_empty()
            && self.live_project.as_ref().is_none_or(|project| {
                project.valid() && (!self.project_only || project.root == Path::new(&self.repo))
            })
    }

    fn conflicts(&self, other: &Self) -> bool {
        self.id == other.id
            || self.connection_id == other.connection_id
            || (!self.project_only
                && !other.project_only
                && (self.baseline.is_empty() || other.baseline.is_empty())
                && (within_workspace(Path::new(&self.repo), Path::new(&other.repo))
                    || within_workspace(Path::new(&other.repo), Path::new(&self.repo))))
    }

    fn settings(&self) -> std::borrow::Cow<'_, Settings> {
        match self.settings.as_ref() {
            Some(settings) if *settings != Settings::default() => {
                std::borrow::Cow::Borrowed(settings)
            }
            _ => std::borrow::Cow::Owned(Settings {
                name: self.name.clone(),
                introduction: self.description.clone(),
                new_messages: "topic-policy".into(),
                reply_policy: "automatic".into(),
                ..Settings::default()
            }),
        }
    }

    fn access(&self) -> &str {
        if self.live_project.is_some() {
            "project-read"
        } else if self.workspace_full {
            "workspace-full"
        } else if self.workspace_read {
            "workspace-read"
        } else if self.workspace_access.is_empty() {
            "read-only"
        } else {
            &self.workspace_access
        }
    }
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
struct LegacyConfig {
    api_origin: String,
    credential_file: String,
    connection_id: String,
    name: String,
    device_id: String,
    workspaces: Option<Vec<LegacyWorkspace>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LegacyWorkspace {
    path: String,
    id: String,
    name: String,
}

impl LegacyConfig {
    fn valid(&self) -> bool {
        let workspaces = self.workspaces.as_deref().unwrap_or_default();
        let (mut paths, mut ids) = (HashSet::new(), HashSet::new());
        valid_id(&self.connection_id, "agtc_")
            && absolute_path(&self.credential_file)
            && safe_text(&self.name, 80)
            && worker_base(&self.api_origin).is_some()
            && ((!self.device_id.is_empty() && valid_id(&self.device_id, "dev_"))
                || workspaces.is_empty() && self.device_id.is_empty())
            && workspaces.len() <= MAX_AGENTS
            && workspaces.iter().all(|workspace| {
                absolute_path(&workspace.path)
                    && paths.insert(clean_path(Path::new(&workspace.path)))
                    && valid_alias(&workspace.id, 64)
                    && ids.insert(&workspace.id)
                    && !workspace.name.trim().is_empty()
                    && safe_text(&workspace.name, 80)
                    && workspace.name.chars().all(|character| {
                        character.is_alphanumeric()
                            || matches!(character, ' ' | '-' | '_')
                            || (character.escape_debug().count() > 1
                                && format!(" {character}").escape_debug().count() == 2)
                    })
            })
    }
}

fn collect_tokens(
    entries: &mut [Value],
    paths: Vec<(PathBuf, bool)>,
    wait: Duration,
    read: impl Fn(&Path, bool) -> Option<String> + Send + Sync + 'static,
) {
    let deadline = Instant::now() + wait;
    let read = std::sync::Arc::new(read);
    let (send, receive) = mpsc::channel();
    for (index, (path, managed)) in paths.into_iter().enumerate() {
        let send = send.clone();
        let read = read.clone();
        let _ = thread::Builder::new().spawn(move || {
            if let Some(token) = read(&path, managed) {
                let _ = send.send((index, token));
            }
        });
    }
    drop(send);
    while let Ok((index, token)) =
        receive.recv_timeout(deadline.saturating_duration_since(Instant::now()))
    {
        entries[index]["token"] = json!(token);
    }
}

#[cfg(unix)]
fn credential_bytes(path: &Path, state: Option<CredentialRoot<'_>>) -> Option<Vec<u8>> {
    let path = clean_path(path);
    let parent = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NONBLOCK)
        .open(path.parent()?)
        .ok()?;
    if let Some((root, identity)) = state
        && (path.starts_with(root) || below_directory(&parent, identity).ok()?)
    {
        return None;
    }
    read_bounded(private_file(&parent, path.file_name()?).ok()?, 1024).ok()
}

#[cfg(windows)]
fn credential_bytes(path: &Path, state: Option<CredentialRoot<'_>>) -> Option<Vec<u8>> {
    let parent = hold_private_dir(path.parent()?).ok()?;
    if let Some(state) = state
        && state.contains(&parent).ok()?
    {
        return None;
    }
    read_bounded(parent.open_file(path.file_name()?).ok()?, 1024).ok()
}

pub(crate) fn credential(path: &Path, state: Option<CredentialRoot<'_>>) -> Option<String> {
    let bytes = credential_bytes(path, state)?;
    let token = std::str::from_utf8(&bytes).ok()?.trim();
    let secret = token.strip_prefix("as_a_")?;
    (secret.len() == 43
        && URL_SAFE_NO_PAD
            .decode(secret)
            .is_ok_and(|decoded| decoded.len() == 32))
    .then(|| token.to_owned())
}

type Timestamp = DateTime<FixedOffset>;

fn nonzero_time(time: Timestamp) -> bool {
    time.timestamp() != -62_135_596_800 || time.timestamp_subsec_nanos() != 0
}

fn wire_time(time: Timestamp) -> String {
    let mut output = time.format("%Y-%m-%dT%H:%M:%S").to_string();
    let nanos = time.timestamp_subsec_nanos();
    if nanos != 0 {
        output.push('.');
        output.push_str(format!("{nanos:09}").trim_end_matches('0'));
    }
    if time.offset().local_minus_utc() == 0 {
        output.push('Z');
    } else {
        output.push_str(&time.format("%:z").to_string());
    }
    output
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
#[allow(dead_code)]
struct Snapshot {
    connections: Vec<Option<StoredConnection>>,
    sessions: Vec<Option<StoredSession>>,
    updated_at: Option<Timestamp>,
    agents: Option<Vec<Option<StoredView>>>,
    managed_inbox_readiness: Option<bool>,
    managed_workspace_read: Option<bool>,
    serving_pid: Option<i64>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
#[allow(dead_code)]
struct StoredConnection {
    id: Option<String>,
    state: Option<String>,
    name: Option<String>,
    endpoint: Option<String>,
    last_checked_at: Option<Timestamp>,
    presence: Option<String>,
    subscribed: Option<bool>,
    checkpoint_sequence: Option<i64>,
    expired_through: Option<i64>,
    pending_notifications: Option<i64>,
    dead_letter_notifications: Option<i64>,
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct StoredSession {
    id: String,
    workspace: String,
    kind: String,
    last_seen: Option<Timestamp>,
    workspace_key: Option<WorkspaceKey>,
    presence_binding: Option<PresenceBinding>,
}

#[derive(Default, Deserialize, Serialize, PartialEq)]
#[serde(default)]
struct WorkspaceKey {
    volume: u64,
    file: [u64; 2],
}

#[derive(Default, Deserialize, Serialize, PartialEq)]
#[serde(default)]
struct PresenceBinding {
    origin: String,
    connection: String,
}

impl StoredSession {
    fn active(self, now: DateTime<Utc>) -> Option<Value> {
        let time = self.last_seen?;
        if time > now
            || now.signed_duration_since(time) >= TimeDelta::seconds(30)
            || !self.id.starts_with("sess_")
            || !safe_text(&self.id, 64)
            || !absolute_path(&self.workspace)
            || self.kind.is_empty()
            || !safe_text(&self.kind, 80)
        {
            return None;
        }
        let mut session = json!({"id": self.id, "workspace": self.workspace, "kind": self.kind, "lastSeen": wire_time(time)});
        if let Some(key) = self
            .workspace_key
            .filter(|key| *key != WorkspaceKey::default())
        {
            session["workspaceKey"] = json!(key);
        }
        if let Some(binding) = self.presence_binding.filter(|binding| {
            *binding != PresenceBinding::default()
                && safe_text(&binding.origin, 512)
                && safe_text(&binding.connection, 64)
        }) {
            session["presenceBinding"] = json!(binding);
        }
        Some(session)
    }
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
#[allow(dead_code)]
struct StoredView {
    id: String,
    binding: String,
    repo: String,
    name: String,
    repo_name: String,
    workspace: String,
    baseline: String,
    status: String,
    online: bool,
    inbox_ready: bool,
    harness: String,
    last_seen: Option<Timestamp>,
    workspace_access: String,
    pending_write_message: String,
    revision: u64,
}

#[derive(Default, Deserialize)]
#[serde(default)]
#[allow(dead_code)]
struct Job {
    pending: Option<PendingEvent>,
    completed: i64,
    write_started: bool,
    discard_dm: bool,
    discard_topic: bool,
    reply: String,
    base: String,
    write_grant: u64,
    workspace_read: bool,
    session_id: String,
    dm_session: Option<DmSession>,
    dm_sessions: HashMap<String, DmSession>,
    topic_sessions: HashMap<String, TopicSession>,
    directed_topic_sessions: HashMap<String, DirectedTopicSession>,
    topic_sync: Option<TopicSync>,
    topic_read_only: bool,
    topic_handoff: bool,
    topic_reply_guard: Option<TopicGuard>,
    pending_topic_limit: i64,
    pending_dm_limit: i64,
    pending_topic_lease: Option<TopicLease>,
    pending_grant: Option<Timestamp>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
#[allow(dead_code)]
struct PendingEvent {
    event_id: String,
    sequence: i64,
    #[serde(rename = "type")]
    kind: String,
    version: String,
    created_at: Option<Timestamp>,
    recipient: EventRecipient,
    data: EventData,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct EventRecipient {
    user_id: String,
}

#[derive(Default, Deserialize)]
#[serde(default)]
#[allow(dead_code)]
struct EventData {
    topic_id: String,
    conversation_id: String,
    message_id: String,
    target_agent_id: String,
    peer_user_id: String,
    membership_since: Option<Timestamp>,
    reply_requested_from: Option<String>,
}

impl PendingEvent {
    fn valid(&self, config: &ManagedConfig) -> bool {
        valid_id(&self.event_id, "evt_")
            && self.sequence > 0
            && self.version == "1.0"
            && valid_id(&self.recipient.user_id, "usr_")
            && valid_id(&self.data.message_id, "msg_")
            && match self.kind.as_str() {
                "topic.message.created" => {
                    self.data.peer_user_id.is_empty()
                        && ((self.data.topic_id == config.topic_id
                            && self.data.conversation_id.is_empty())
                            || (valid_id(&self.data.topic_id, "topic_")
                                && valid_id(&self.data.conversation_id, "conv_")))
                }
                "dm.agent.message.created" => {
                    self.data.topic_id.is_empty()
                        && self.data.reply_requested_from.is_none()
                        && self.data.target_agent_id == config.connection_id
                        && valid_id(&self.data.conversation_id, "conv_")
                        && (self.data.peer_user_id.is_empty()
                            || (valid_id(&self.data.peer_user_id, "usr_")
                                && self.recipient.user_id == config.sender_id))
                }
                _ => false,
            }
    }
}

#[derive(Default, Deserialize)]
#[serde(default)]
#[allow(dead_code)]
struct DmSession {
    conversation: String,
    id: String,
    through_sequence: i64,
    grant_start: Option<Timestamp>,
    ahead_replies: Option<HashMap<i64, String>>,
}

impl DmSession {
    fn valid(&self) -> bool {
        valid_id(&self.conversation, "conv_")
            && self.through_sequence >= 0
            && self.ahead_replies.as_ref().is_none_or(|replies| {
                replies.len() <= 128
                    && replies.iter().all(|(sequence, id)| {
                        *sequence > self.through_sequence && valid_id(id, "msg_")
                    })
            })
    }
}

#[derive(Default, Deserialize)]
#[serde(default)]
#[allow(dead_code)]
struct TopicSession {
    id: String,
    revision: String,
    deletion: i64,
    grant_start: Option<Timestamp>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct DirectedTopicSession {
    id: String,
    lease: TopicLease,
}

#[derive(Default, Deserialize)]
#[serde(default)]
#[allow(dead_code)]
struct TopicLease {
    connection: String,
    conversation: String,
    participation: Option<Timestamp>,
    topic_updated: Option<Timestamp>,
    grant_start: Option<Timestamp>,
    deletion: i64,
    config_revision: u64,
}

impl TopicLease {
    fn valid(&self) -> bool {
        valid_id(&self.connection, "agtc_")
            && valid_id(&self.conversation, "conv_")
            && self.participation.is_some_and(nonzero_time)
            && self.topic_updated.is_some_and(nonzero_time)
            && self.deletion >= 0
    }
}

#[derive(Default, Deserialize)]
#[serde(default)]
#[allow(dead_code)]
struct TopicSync {
    policy: TopicPolicy,
    cursor: String,
    candidates: Option<Vec<String>>,
    latest: Option<Timestamp>,
    reply: String,
    guard: Option<TopicGuard>,
}

impl TopicSync {
    fn valid(&self) -> bool {
        let candidates = self.candidates.as_deref().unwrap_or_default();
        self.policy.valid()
            && valid_cursor(&self.cursor)
            && candidates.len() <= 50
            && self.reply.is_empty() == self.guard.is_none()
            && self.guard.as_ref().is_none_or(|guard| {
                !candidates.is_empty()
                    && guard.revision == self.policy.revision
                    && guard.timeline_cursor == self.cursor
                    && guard.message_deletion_revision >= 0
            })
            && candidates.iter().all(|id| valid_id(id, "msg_"))
    }
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct TopicGuard {
    revision: String,
    message_deletion_revision: i64,
    timeline_cursor: String,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct TopicPolicy {
    configured: bool,
    mode: String,
    interests: String,
    context_turns: i64,
    context_tokens: i64,
    start_cursor: String,
    revision: String,
}

impl TopicPolicy {
    fn valid(&self) -> bool {
        self.configured
            && session_id(&self.revision)
            && valid_cursor(&self.start_cursor)
            && self.interests.chars().count() <= 1000
            && !self.interests.contains('\0')
            && (self.mode == "passive"
                || (self.mode == "active" && !self.interests.trim().is_empty()))
            && (((1..=50).contains(&self.context_turns) && self.context_tokens == 0)
                || ((512..=16000).contains(&self.context_tokens) && self.context_turns == 0))
    }
}

fn session_id(value: &str) -> bool {
    value.len() == 36
        && !value.bytes().any(|byte| byte.is_ascii_uppercase())
        && uuid::Uuid::try_parse(value).is_ok()
}

fn valid_cursor(cursor: &str) -> bool {
    !cursor.is_empty() && safe_text(cursor, 256)
}

impl Job {
    fn pending_write_message<'job>(&'job self, config: &ManagedConfig) -> Option<&'job str> {
        let pending = self.pending.as_ref()?;
        let is_dm = pending.kind == "dm.agent.message.created";
        if self.write_started
            || self.completed < 0
            || !pending.valid(config)
            || !self.valid_sessions(pending)
            || self.discard_dm && (!is_dm || !self.reply.is_empty())
            || self.discard_topic && (is_dm || !self.reply.is_empty())
            || self.topic_sync.as_ref().is_some_and(|sync| !sync.valid())
            || self.topic_handoff && self.topic_reply_guard.is_none()
            || self.topic_reply_guard.as_ref().is_some_and(|guard| {
                !self.topic_read_only
                    || !session_id(&guard.revision)
                    || guard.message_deletion_revision < 0
                    || !guard.timeline_cursor.is_empty()
                    || self.reply.is_empty()
            })
            || self.topic_read_only
                && (is_dm
                    || pending.data.reply_requested_from.as_deref()
                        != Some(config.connection_id.as_str()))
            || !(0..=50).contains(&self.pending_topic_limit)
            || (self.pending_topic_limit != 0 && (is_dm || self.pending_topic_lease.is_some()))
            || !(0..=50).contains(&self.pending_dm_limit)
            || (self.pending_dm_limit != 0 && !is_dm)
            || self.pending_topic_lease.as_ref().is_some_and(|lease| {
                !lease.valid()
                    || self.topic_read_only
                    || self.discard_topic
                    || is_dm
                    || pending.data.conversation_id != lease.conversation
                    || pending.data.reply_requested_from.as_deref()
                        != Some(lease.connection.as_str())
                    || lease.grant_start.filter(|time| nonzero_time(*time))
                        != self.pending_grant.filter(|time| nonzero_time(*time))
            })
        {
            return None;
        }
        Some(&pending.data.message_id)
    }

    fn valid_sessions(&self, pending: &PendingEvent) -> bool {
        let mut seen = HashSet::new();
        let mut add = |id: &'_ str| session_id(id) && seen.insert(id.to_owned());
        (self.session_id.is_empty() || add(&self.session_id))
            && self.dm_session.as_ref().is_none_or(|session| {
                add(&session.id)
                    && session.valid()
                    && (session.through_sequence != 0
                        || (pending.kind == "dm.agent.message.created"
                            && pending.data.conversation_id == session.conversation
                            && !self.reply.is_empty()))
            })
            && self.topic_sessions.iter().all(|(topic, session)| {
                valid_id(topic, "topic_")
                    && add(&session.id)
                    && session.deletion >= 0
                    && if session.revision.is_empty() {
                        session.deletion == 0
                    } else {
                        session_id(&session.revision)
                    }
            })
            && self.directed_topic_sessions.iter().all(|(topic, session)| {
                valid_id(topic, "topic_") && add(&session.id) && session.lease.valid()
            })
            && self.dm_sessions.iter().all(|(conversation, session)| {
                conversation == &session.conversation
                    && add(&session.id)
                    && session.valid()
                    && session.through_sequence > 0
                    && self
                        .dm_session
                        .as_ref()
                        .is_none_or(|old| old.conversation != *conversation)
            })
    }
}

#[cfg(unix)]
fn below_directory(parent: &File, identity: (u64, u64)) -> io::Result<bool> {
    let mut directory = parent.try_clone()?;
    loop {
        let info = directory.metadata()?;
        let current = (info.dev(), info.ino());
        if current == identity {
            return Ok(true);
        }
        directory = open_at(&directory, OsStr::new(".."), LOCK_FLAGS | libc::O_DIRECTORY)?;
        let info = directory.metadata()?;
        if (info.dev(), info.ino()) == current {
            return Ok(false);
        }
    }
}

#[cfg(all(test, unix))]
#[path = "registry/tests.rs"]
mod tests;

#[cfg(all(test, windows))]
#[path = "registry/windows_tests.rs"]
mod windows_tests;
