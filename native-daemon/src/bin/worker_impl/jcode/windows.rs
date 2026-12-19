use super::{
    Chat, WorkspaceAccess,
    chat::{private_json, private_text},
    prompt_refs::{PromptRefs, reference},
    session_id,
};
use crate::{
    codex::{Turn, TurnError, TurnResult},
    state::{State, open_private_root},
};
use agent_social_local_ipc::{
    self as ipc,
    windows::{
        HeldNtfsDir, PrivateDir, create_private_file, hold_ntfs_dir, hold_private_dir, spawn_job,
    },
};
use agent_social_runtime::llm::{Provider, Store};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    ffi::{OsStr, OsString},
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    net::{Ipv4Addr, SocketAddr},
    os::windows::fs::{MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
    process::Stdio,
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::{io::AsyncReadExt, net::TcpListener, process::Command, sync::watch, time::timeout};
use uuid::Uuid;

#[path = "windows_exec.rs"]
pub(crate) mod exec;
#[path = "windows_relay.rs"]
mod relay;
#[path = "windows_tools.rs"]
mod tools;

const PROFILE: &str = "sairn-runtime";
const BINARY_CAP: u64 = 256 << 20;
const FILE_SHARE_READ: u32 = 1;
const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
const ERROR_ACCESS_DENIED: i32 = 5;
const ERROR_SHARING_VIOLATION: i32 = 32;
const ERROR_DIR_NOT_EMPTY: i32 = 145;
const MAX_PROVIDER: u64 = 32 << 10;
const MAX_ZONE_MARK: u64 = 16 << 10;
const MAX_BINDING: usize = 1 << 20;
const MAX_PROMPT: usize = 128 << 10;
const MAX_TEXT: usize = 64 << 10;
const MAX_REPORT: u64 = 512 << 10;
const TURN_TIMEOUT: Duration = Duration::from_secs(240);
const CLEANUP_TIMEOUT: Duration = Duration::from_secs(5);
const SCRATCH_NAME: &str = "jcode-turn";

struct CheckedWorkspace {
    path: PathBuf,
    directory: HeldNtfsDir,
}

impl CheckedWorkspace {
    fn open(path: &Path) -> Result<Self, TurnError> {
        let directory = hold_ntfs_dir(path).map_err(|_| TurnError::Isolation)?;
        let path = fs::canonicalize(path).map_err(|_| TurnError::Isolation)?;
        Ok(Self { path, directory })
    }

    fn scope(&self) -> (&Path, (u64, u64)) {
        (&self.path, self.directory.identity())
    }
}

pub(super) struct Boundary {
    runtime: HeldNtfsDir,
    _private_runtime: PrivateDir,
    repo: CheckedWorkspace,
    workspace: Option<Arc<CheckedWorkspace>>,
    _private_checkout: Option<PrivateDir>,
}

fn strict_child(root: &HeldNtfsDir, child: &HeldNtfsDir) -> io::Result<bool> {
    Ok(root.identity() != child.identity() && root.contains(child)?)
}

fn overlaps(first: &HeldNtfsDir, second: &HeldNtfsDir) -> io::Result<bool> {
    Ok(first.contains(second)? || second.contains(first)?)
}

impl Boundary {
    pub(super) fn text_only(runtime: &Path) -> Result<Self, TurnError> {
        let (_private_runtime, path) =
            open_private_root(runtime).map_err(|_| TurnError::InvalidState)?;
        let runtime = hold_ntfs_dir(&path).map_err(|_| TurnError::InvalidState)?;
        let repo = CheckedWorkspace::open(&path)?;
        Ok(Self {
            runtime,
            _private_runtime,
            repo,
            workspace: None,
            _private_checkout: None,
        })
    }

    pub(super) fn open(
        runtime: &Path,
        repo: &Path,
        workspace: Option<&Path>,
    ) -> Result<Self, TurnError> {
        let (_private_runtime, runtime) =
            open_private_root(runtime).map_err(|_| TurnError::InvalidState)?;
        let runtime = hold_ntfs_dir(&runtime).map_err(|_| TurnError::InvalidState)?;
        let repo = CheckedWorkspace::open(repo)?;
        let isolation = |_| TurnError::Isolation;
        if overlaps(&repo.directory, &runtime).map_err(isolation)? {
            return Err(TurnError::Isolation);
        }
        let (workspace, _private_checkout) = if let Some(path) = workspace {
            let (private, path) = open_private_root(path).map_err(isolation)?;
            let checkout = CheckedWorkspace::open(&path)?;
            if !strict_child(&runtime, &checkout.directory).map_err(isolation)? {
                return Err(TurnError::Isolation);
            }
            (Some(Arc::new(checkout)), Some(private))
        } else {
            (None, None)
        };
        Ok(Self {
            runtime,
            _private_runtime,
            repo,
            workspace,
            _private_checkout,
        })
    }

    fn excludes(&self, parent: &HeldNtfsDir) -> io::Result<bool> {
        Ok(self.runtime.contains(parent)? || self.repo.directory.contains(parent)?)
    }

    fn turn_workspace(
        &self,
        access: WorkspaceAccess,
        requested: Option<&Path>,
    ) -> Result<Option<Arc<CheckedWorkspace>>, TurnError> {
        if access == WorkspaceAccess::None {
            return Ok(None);
        }
        if self.repo.directory.identity() == self.runtime.identity() {
            return Err(TurnError::Isolation);
        }
        let requested = requested.ok_or(TurnError::WorkspaceRequired)?;
        if let WorkspaceAccess::ProjectRead(identity) = access {
            if self.workspace.is_some() || self.repo.directory.identity() != identity {
                return Err(TurnError::Isolation);
            }
            let project = CheckedWorkspace::open(requested)?;
            if project.scope() != self.repo.scope() {
                return Err(TurnError::Isolation);
            }
            return Ok(Some(Arc::new(project)));
        }
        let workspace = self
            .workspace
            .as_ref()
            .ok_or(TurnError::WorkspaceRequired)?;
        if CheckedWorkspace::open(requested)?.directory.identity() != workspace.directory.identity()
        {
            return Err(TurnError::Isolation);
        }
        Ok(Some(Arc::clone(workspace)))
    }

    fn turn_state(&self, path: &Path) -> Result<State, TurnError> {
        let invalid = |_| TurnError::InvalidState;
        let state = State::open(path).map_err(invalid)?;
        let directory = hold_ntfs_dir(state.path()).map_err(invalid)?;
        if !strict_child(&self.runtime, &directory).map_err(invalid)? {
            return Err(TurnError::InvalidState);
        }
        if let Some(workspace) = &self.workspace
            && overlaps(&workspace.directory, &directory).map_err(invalid)?
        {
            return Err(TurnError::InvalidState);
        }
        Ok(state)
    }

    pub(super) fn provider(
        &self,
        path: &Path,
        allow_loopback: bool,
    ) -> Result<Provider, TurnError> {
        let device = path.as_os_str().is_empty();
        let store = if device {
            Some(Store::current().ok_or(TurnError::ModelSettings)?)
        } else {
            None
        };
        let default_path = store.as_ref().map(Store::env_file);
        let path = default_path.as_deref().unwrap_or(path);
        let error = || {
            if device {
                TurnError::ModelSettings
            } else {
                TurnError::InvalidProvider
            }
        };
        let parent = path.parent().ok_or_else(error)?;
        let (_guard, canonical) = open_private_root(parent).map_err(|_| error())?;
        let directory = hold_ntfs_dir(&canonical).map_err(|_| error())?;
        if self.excludes(&directory).map_err(|_| error())? {
            return Err(error());
        }
        if let Some(store) = store {
            return store.resolve().map_err(|_| TurnError::ModelSettings);
        }
        let data = ipc::read_private(path, MAX_PROVIDER).map_err(|_| error())?;
        Provider::explicit(&data, allow_loopback).map_err(|_| error())
    }

    fn executable(&self, path: &Path) -> Result<Binary, TurnError> {
        let invalid = || TurnError::JcodeStockRequired;
        let mut parts = path.components();
        if !path.is_absolute()
            || !parts.next_back().is_some_and(|part| {
                part.as_os_str()
                    .to_str()
                    .is_some_and(|name| !name.contains([':', '\0']) && !name.ends_with([' ', '.']))
            })
        {
            return Err(invalid());
        }
        let parent = path.parent().ok_or_else(invalid)?;
        let directory = hold_ntfs_dir(parent).map_err(|_| invalid())?;
        if self.excludes(&directory).map_err(|_| invalid())? {
            return Err(invalid());
        }
        let file = open_binary(path)?;
        let zone = read_zone_mark(path)?;
        Ok(Binary { file, zone })
    }
}

struct Binary {
    file: File,
    zone: Option<Vec<u8>>,
}

fn zone_stream(path: &Path) -> OsString {
    let mut stream = path.as_os_str().to_os_string();
    stream.push(":Zone.Identifier");
    stream
}

fn read_zone_mark(path: &Path) -> Result<Option<Vec<u8>>, TurnError> {
    let invalid = |_| TurnError::JcodeStockRequired;
    let zone = OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(zone_stream(path));
    let zone = match zone {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(invalid(error)),
    };
    let mut bytes = Vec::new();
    if zone
        .take(MAX_ZONE_MARK + 1)
        .read_to_end(&mut bytes)
        .map_err(invalid)? as u64
        > MAX_ZONE_MARK
    {
        return Err(TurnError::JcodeStockRequired);
    }
    Ok(Some(bytes))
}

fn write_zone_mark(path: &Path, bytes: &[u8]) -> Result<(), TurnError> {
    let invalid = |_| TurnError::Isolation;
    let mut zone = OpenOptions::new()
        .write(true)
        .create_new(true)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(zone_stream(path))
        .map_err(invalid)?;
    zone.write_all(bytes).map_err(invalid)?;
    zone.sync_all().map_err(invalid)
}

fn open_binary(path: &Path) -> Result<File, TurnError> {
    let invalid = |_| TurnError::JcodeStockRequired;
    let file = OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)
        .map_err(invalid)?;
    let meta = file.metadata().map_err(invalid)?;
    if !meta.is_file()
        || meta.len() > BINARY_CAP
        || meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
    {
        return Err(TurnError::JcodeStockRequired);
    }
    Ok(file)
}

/// Any Jcode build the person already has may run; SAIRN no longer pins one. Only the size is bounded.
fn verify_binary(file: &File) -> Result<(), TurnError> {
    let size = file
        .metadata()
        .map_err(|_| TurnError::JcodeStockRequired)?
        .len();
    if size > BINARY_CAP {
        return Err(TurnError::JcodeStockRequired);
    }
    Ok(())
}

pub(super) async fn validate_setup(
    executable: &Path,
    provider: &Path,
    runtime: &Path,
    repo: &Path,
    allow_loopback: bool,
) -> Result<(), TurnError> {
    let boundary = Boundary::open(runtime, repo, None)?;
    boundary.provider(provider, allow_loopback)?;
    let Binary { file, .. } = boundary.executable(executable)?;
    tokio::task::spawn_blocking(move || verify_binary(&file))
        .await
        .map_err(|_| TurnError::JcodeStockRequired)?
}

#[derive(Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
struct Scope {
    repo: (PathBuf, (u64, u64)),
    workspace: Option<(PathBuf, (u64, u64))>,
    endpoint: String,
    model: String,
    #[serde(default)]
    credential_hash: String,
    #[serde(default)]
    prompt_reference_version: u8,
    #[serde(default)]
    workspace_mode: Option<String>,
}

impl Scope {
    fn new(boundary: &Boundary, provider: &Provider) -> Self {
        let (repo_path, repo_id) = boundary.repo.scope();
        Self {
            repo: (repo_path.to_owned(), repo_id),
            workspace: boundary.workspace.as_ref().map(|workspace| {
                let (path, identity) = workspace.scope();
                (path.to_owned(), identity)
            }),
            endpoint: provider.endpoint.to_string(),
            model: provider.model.clone(),
            credential_hash: ipc::digest(&provider.key),
            prompt_reference_version: 1,
            workspace_mode: None,
        }
    }
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Binding {
    scope: Scope,
    session: Option<SavedSession>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct SavedSession {
    snapshot: Value,
    journal: Vec<Value>,
    #[serde(default)]
    prompts: PromptRefs,
}

fn clear_paths(record: &mut Value) -> Result<(), TurnError> {
    let object = record.as_object_mut().ok_or(TurnError::InvalidSession)?;
    if object.get("is_debug").is_some_and(|value| value != false) {
        return Err(TurnError::InvalidSession);
    }
    for field in ["working_dir", "original_working_dir"] {
        object.remove(field);
    }
    Ok(())
}

impl SavedSession {
    fn check_default_owner(sessions: &Path) -> Result<(), TurnError> {
        let probe = sessions.join(".session-owner-check");
        File::create_new(&probe).map_err(|_| TurnError::InvalidSession)?;
        let check = ipc::windows::check_private_file(&probe);
        fs::remove_file(probe).map_err(|_| TurnError::InvalidSession)?;
        check.map_err(|_| TurnError::InvalidSession)
    }

    fn id(&self) -> Option<&str> {
        self.snapshot["id"].as_str().filter(|id| session_id(id))
    }

    fn normalize(&mut self) -> Result<(), TurnError> {
        clear_paths(&mut self.snapshot)?;
        for line in &mut self.journal {
            clear_paths(line.get_mut("meta").ok_or(TurnError::InvalidSession)?)?;
        }
        Ok(())
    }

    fn install(mut self, sessions: &Path, previous: &str, key: &str) -> Result<(), TurnError> {
        if self.id() != Some(previous) || self.has_private_data(key) {
            return Err(TurnError::InvalidSession);
        }
        self.normalize()?;
        let bytes = serde_json::to_vec(&self.snapshot).map_err(|_| TurnError::InvalidSession)?;
        write_private(&sessions.join(format!("{previous}.json")), &bytes)?;
        if !self.journal.is_empty() {
            let mut journal = Vec::new();
            for line in &self.journal {
                serde_json::to_writer(&mut journal, line).map_err(|_| TurnError::InvalidSession)?;
                journal.push(b'\n');
            }
            write_private(
                &sessions.join(format!("{previous}.journal.jsonl")),
                &journal,
            )?;
        }
        Ok(())
    }

    fn load(sessions: &Path, id: &str, key: &str) -> Result<Self, TurnError> {
        let snapshot = ipc::read_private(&sessions.join(format!("{id}.json")), MAX_BINDING as u64)
            .map_err(|_| TurnError::InvalidSession)?;
        let persisted = ipc::read_private(
            &sessions.join(format!("{id}.journal.jsonl")),
            MAX_BINDING as u64 - snapshot.len() as u64,
        );
        let journal = match persisted {
            Ok(raw) => std::str::from_utf8(&raw)
                .map_err(|_| TurnError::InvalidSession)?
                .lines()
                .map(serde_json::from_str)
                .collect::<Result<_, _>>()
                .map_err(|_| TurnError::InvalidSession)?,
            Err(error) if error.kind() == io::ErrorKind::NotFound => Vec::new(),
            Err(_) => return Err(TurnError::InvalidSession),
        };
        let snapshot = serde_json::from_slice(&snapshot).map_err(|_| TurnError::InvalidSession)?;
        let mut result = Self {
            snapshot,
            journal,
            prompts: PromptRefs::default(),
        };
        if result.id() != Some(id) || result.has_private_data(key) {
            return Err(TurnError::InvalidSession);
        }
        result.normalize()?;
        Ok(result)
    }

    fn has_private_data(&self, key: &str) -> bool {
        private_json(&self.snapshot, &[key])
            || self.journal.iter().any(|line| private_json(line, &[key]))
    }

    fn confirms(&self, prompt: &str, response: &str, audit: &exec::Audit) -> bool {
        if !audit.complete()
            || audit
                .session
                .as_deref()
                .is_some_and(|id| Some(id) != self.id())
        {
            return false;
        }
        let Some(base) = self.snapshot["messages"].as_array() else {
            return false;
        };
        let messages = base
            .iter()
            .chain(
                self.journal
                    .iter()
                    .flat_map(|line| line["append_messages"].as_array().into_iter().flatten()),
            )
            .filter(|message| message["display_role"].is_null());
        let mut started = false;
        let mut finished = false;
        let mut pending = std::collections::HashMap::new();
        let mut seen = std::collections::HashSet::new();
        for message in messages {
            let Some(blocks) = message["content"].as_array() else {
                return false;
            };
            if !started {
                started = message["role"] == "user"
                    && matches!(blocks.as_slice(), [block] if block["type"] == "text" && block["text"] == prompt);
                continue;
            }
            if finished || blocks.is_empty() {
                return false;
            }
            match message["role"].as_str() {
                Some("assistant") if pending.is_empty() => {
                    let mut text = String::new();
                    for block in blocks {
                        match block["type"].as_str() {
                            Some("text") => {
                                text.push_str(block["text"].as_str().unwrap_or_default())
                            }
                            Some("tool_use") => {
                                let (Some(id), Some(name)) =
                                    (block["id"].as_str(), block["name"].as_str())
                                else {
                                    return false;
                                };
                                if id.is_empty() || name.is_empty() || !seen.insert(id) {
                                    return false;
                                }
                                pending.insert(id, name);
                            }
                            Some(
                                "reasoning" | "reasoning_trace" | "anthropic_thinking"
                                | "open_ai_reasoning",
                            ) => (),
                            _ => return false,
                        }
                    }
                    if pending.is_empty() {
                        if text.trim() != response.trim() {
                            return false;
                        }
                        finished = true;
                    }
                }
                Some("user") => {
                    for block in blocks {
                        let Some(id) = block["tool_use_id"].as_str() else {
                            return false;
                        };
                        let Some(name) = pending.remove(id) else {
                            return false;
                        };
                        if block["type"] != "tool_result"
                            || !block["content"].is_string()
                            || !audit.confirms(id, name, block["is_error"] == true)
                        {
                            return false;
                        }
                    }
                }
                _ => return false,
            }
        }
        finished && audit.calls.keys().all(|id| seen.contains(id.as_str()))
    }
}

impl Binding {
    fn open(state: &State, scope: Scope, previous: Option<&str>) -> Result<Self, TurnError> {
        let raw = state
            .read(c"binding.json")
            .map_err(|_| TurnError::InvalidState)?;
        let mut binding = if let Some(value) = raw {
            let existing: Self =
                serde_json::from_value(value).map_err(|_| TurnError::InvalidState)?;
            if existing.scope.repo != scope.repo || existing.scope.workspace != scope.workspace {
                return Err(TurnError::InvalidState);
            }
            if existing.scope != scope {
                return Ok(Self {
                    scope,
                    session: None,
                });
            }
            existing
        } else {
            Self {
                scope,
                session: None,
            }
        };
        if let Some(previous) = previous {
            if binding.session.as_ref().and_then(SavedSession::id) != Some(previous) {
                return Err(TurnError::InvalidSession);
            }
        } else {
            binding.session = None;
        }
        Ok(binding)
    }

    fn save(&self, state: &State) -> Result<(), TurnError> {
        let bytes = serde_json::to_vec(self).map_err(|_| TurnError::InvalidState)?;
        if bytes.len() > MAX_BINDING {
            return Err(TurnError::InvalidState);
        }
        state
            .write(c"binding.json", self)
            .map_err(|_| TurnError::InvalidState)
    }
}

struct Scratch {
    path: PathBuf,
    cleanup_attempted: bool,
}

impl Scratch {
    fn new(parent: &Path) -> Result<Self, TurnError> {
        let invalid = |_| TurnError::Isolation;
        let directory = hold_private_dir(parent).map_err(invalid)?;
        let path = parent.join(SCRATCH_NAME);
        match fs::symlink_metadata(&path) {
            Ok(_) => {
                drop(hold_private_dir(&path).map_err(invalid)?);
                Self {
                    path: path.clone(),
                    cleanup_attempted: true,
                }
                .remove()
                .map_err(invalid)?;
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => (),
            Err(_) => return Err(TurnError::Isolation),
        }
        directory
            .create_dir(OsStr::new(SCRATCH_NAME))
            .map_err(invalid)?;
        Ok(Self {
            path,
            cleanup_attempted: false,
        })
    }

    fn guarded(path: &Path) -> Result<PrivateDir, TurnError> {
        ipc::private_dir(path, true).map_err(|_| TurnError::Isolation)?;
        hold_private_dir(path).map_err(|_| TurnError::Isolation)
    }

    fn remove(&self) -> io::Result<()> {
        let start = Instant::now();
        loop {
            match fs::remove_dir_all(&self.path) {
                Ok(()) => return Ok(()),
                Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
                Err(error)
                    if matches!(
                        error.raw_os_error(),
                        Some(ERROR_ACCESS_DENIED | ERROR_SHARING_VIOLATION | ERROR_DIR_NOT_EMPTY)
                    ) && start.elapsed() < CLEANUP_TIMEOUT =>
                {
                    std::thread::sleep(Duration::from_millis(20))
                }
                Err(error) => return Err(error),
            }
        }
    }

    fn close(mut self) -> Result<(), TurnError> {
        self.cleanup_attempted = true;
        self.remove().map_err(|_| TurnError::Isolation)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        if !self.cleanup_attempted {
            let _ = self.remove();
        }
    }
}

fn write_private(path: &Path, data: &[u8]) -> Result<(), TurnError> {
    let mut file = create_private_file(path).map_err(|_| TurnError::Isolation)?;
    file.write_all(data)
        .and_then(|()| file.sync_all())
        .map_err(|_| TurnError::Isolation)
}

fn command(
    binary: &Path,
    home: &Path,
    runtime: &Path,
    cwd: &Path,
    previous: Option<&str>,
    relay_authority: &str,
    prompt_id: Uuid,
    names: &[&str],
) -> Result<Command, TurnError> {
    let system = ipc::windows::system_dir().map_err(|_| TurnError::Isolation)?;
    let proxy = format!("http://{relay_authority}");
    let mut command = Command::new(binary);
    command
        .env_clear()
        .env("SystemRoot", &system)
        .env("WINDIR", &system)
        .env("PATH", system.join("System32"))
        .env("JCODE_RUNTIME_DIR", runtime)
        .env("JCODE_HOME", home)
        .envs([
            ("JCODE_NON_INTERACTIVE", "1"),
            ("JCODE_NO_AUTO_UPDATE", "1"),
            ("JCODE_NO_TELEMETRY", "1"),
            ("JCODE_NO_BROWSER", "1"),
            ("JCODE_DISABLE_POWER_INHIBIT", "1"),
            ("JCODE_DISABLE_CLAUDE_MCP", "1"),
            ("JCODE_HOOKS_DISABLED", "1"),
            ("JCODE_RUN_MCP", "0"),
            ("JCODE_RUN_AUTO_POKE", "0"),
            ("JCODE_AUTO_POKE", "0"),
            ("NO_PROXY", "127.0.0.1"),
        ])
        .current_dir(cwd)
        .args([
            "--quiet",
            "--no-update",
            "--no-selfdev",
            "--provider-profile",
            PROFILE,
            "--tool-profile",
            "none",
            "--disable-base-tools",
            "--socket",
        ])
        .arg(runtime.join("turn.sock"))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    for name in [
        "HOME",
        "USERPROFILE",
        "APPDATA",
        "LOCALAPPDATA",
        "TEMP",
        "TMP",
        "XDG_CONFIG_HOME",
        "XDG_DATA_HOME",
        "XDG_CACHE_HOME",
    ] {
        command.env(name, home);
    }
    for name in ["HTTP_PROXY", "HTTPS_PROXY", "ALL_PROXY"] {
        command.env(name, &proxy);
    }
    if !names.is_empty() {
        let directory = binary.parent().ok_or(TurnError::Isolation)?;
        let search = std::env::join_paths([directory, &system.join("System32")])
            .map_err(|_| TurnError::Isolation)?;
        command
            .env("PATH", search)
            .arg("--tools")
            .arg(names.join(","));
    }
    if let Some(previous) = previous {
        command.args(["--resume", previous]);
    }
    command
        .args(["run", "--json", "--"])
        .arg(reference(prompt_id));
    Ok(command)
}

#[derive(Deserialize)]
struct Report {
    session_id: String,
    provider: String,
    model: String,
    text: String,
}

fn install_image(source: Binary, binary: &Path) -> Result<File, TurnError> {
    {
        let mut image = create_private_file(binary).map_err(|_| TurnError::Isolation)?;
        let count = io::copy(&mut source.file.take(BINARY_CAP + 1), &mut image)
            .map_err(|_| TurnError::Isolation)?;
        if count > BINARY_CAP {
            return Err(TurnError::JcodeStockRequired);
        }
        image.sync_all().map_err(|_| TurnError::Isolation)?;
    }
    if let Some(zone) = source.zone {
        write_zone_mark(binary, &zone)?;
        if read_zone_mark(binary)?.as_deref() != Some(zone.as_slice()) {
            return Err(TurnError::Isolation);
        }
    }
    let executable = open_binary(binary)?;
    verify_binary(&executable)?;
    Ok(executable)
}

fn write_profile(
    home: &Path,
    address: &str,
    capability: &str,
    model: &str,
) -> Result<(), TurnError> {
    write_private(
        &home.join("config.toml"),
        format!(
            "[features]\nmemory = false\nswarm = false\n\n[tools]\nauto_background_timeout_ms = 0\ncodemode = false\n\n[providers.{PROFILE}]\n\
         type = \"openai-compatible\"\nauth = \"none\"\nrequires_api_key = false\n\
         base_url = \"http://{address}/{capability}/v1\"\ndefault_model = \"{model}\"\n"
        )
        .as_bytes(),
    )
}

async fn execute(
    turn: &Turn<'_>,
    source: Binary,
    provider: &Provider,
    mut previous: Option<SavedSession>,
    scratch: &Scratch,
    tools: Option<tools::Workspace>,
    before_launch: impl FnOnce() -> Result<(), TurnError>,
) -> Result<(TurnResult, SavedSession), TurnError> {
    let binary = scratch.path.join("jcode.exe");
    let home = scratch.path.join("home");
    let cwd = scratch.path.join("cwd");
    let runtime = scratch.path.join("runtime");
    let sessions = home.join("sessions");
    let _guards = [
        hold_private_dir(&scratch.path).map_err(|_| TurnError::Isolation)?,
        Scratch::guarded(&home)?,
        Scratch::guarded(&cwd)?,
        Scratch::guarded(&runtime)?,
        Scratch::guarded(&sessions)?,
    ];
    SavedSession::check_default_owner(&sessions)?;
    let executable = install_image(source, &binary)?;
    let allowed = exec::allowed(
        tools
            .as_ref()
            .map_or(WorkspaceAccess::None, |workspace| workspace.access),
    );
    let _bridge = if allowed.is_empty() {
        None
    } else {
        let bridge = exec::install(scratch).map_err(|_| TurnError::ToolUnavailable)?;
        exec::verify(&binary, scratch, allowed)
            .await
            .map_err(|_| TurnError::ToolUnavailable)?;
        Some(bridge)
    };
    let mut prompts = previous
        .as_mut()
        .map(|saved| std::mem::take(&mut saved.prompts))
        .unwrap_or_default();
    if let (Some(previous), Some(saved)) = (turn.previous, previous) {
        saved.install(&sessions, previous, &provider.key)?;
    }
    let prompt_id = prompts.add(turn.prompt);
    let prompts = Arc::new(prompts);
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
        .await
        .map_err(|_| TurnError::Relay)?;
    let SocketAddr::V4(address) = listener.local_addr().map_err(|_| TurnError::Relay)? else {
        return Err(TurnError::Relay);
    };
    if address.port() == 80 {
        return Err(TurnError::Relay);
    }
    let capability = Uuid::new_v4().simple().to_string();
    write_profile(&home, &address.to_string(), &capability, &provider.model)?;

    let mut command = command(
        &binary,
        &home,
        &runtime,
        &cwd,
        turn.previous,
        &address.to_string(),
        prompt_id,
        allowed,
    )?;
    let endpoint = tools
        .as_ref()
        .map(|_| exec::Endpoint::bind(&runtime, &mut command))
        .transpose()?;
    let chat = Arc::new(if tools.is_some() {
        Chat::default()
    } else {
        Chat::text_only()
    });
    chat.arm()?;
    before_launch()?;
    let mut child = spawn_job(&mut command).map_err(|_| TurnError::Isolation)?;
    drop(command);
    let pid = child.id().ok_or(TurnError::Isolation)?;
    let stdout = child.stdout.take().ok_or(TurnError::Execution)?;
    let (cancel, cancelled) = watch::channel(());
    let app = (relay::Relay {
        address,
        capability: &capability,
        pid,
        chat: chat.clone(),
        prompts: Arc::clone(&prompts),
        allowed,
        provider: provider.clone(),
        cancel: cancelled,
    })
    .router()?;
    let verify = child.pipe_verifier().map_err(|_| TurnError::Isolation)?;
    let mut audit = exec::Audit::default();
    audit.session = turn.previous.map(str::to_owned);
    let result = timeout(TURN_TIMEOUT, async { tokio::select! {
        biased;
        status = audit.serve(endpoint, verify, tools.as_ref(), &binary, &provider.key, &chat) => Err(status.err().unwrap_or(TurnError::Isolation)),
        output = async {
            let collect = async {
                let mut bytes = Vec::new();
                stdout.take(MAX_REPORT + 1).read_to_end(&mut bytes).await.map_err(|_| TurnError::Execution)?;
                if bytes.len() as u64 > MAX_REPORT {
                    return Err(TurnError::Execution);
                }
                Ok(bytes)
            };
            let wait = async {
                let status = child.wait().await.map_err(|_| TurnError::Execution)?;
                child.terminate_job().map_err(|_| TurnError::Isolation)?;
                if !status.success() {
                    return Err(TurnError::Execution);
                }
                Ok(())
            };
            let (output, ()) = tokio::try_join!(collect, wait)?;
            Ok(output)
        } => output,
        _ = axum::serve(listener, app.into_make_service_with_connect_info::<SocketAddr>()) => Err(TurnError::Relay),
    }}).await.unwrap_or(Err(TurnError::TimedOut));
    drop(cancel);
    if result.is_err() {
        child.terminate_job().map_err(|_| TurnError::Isolation)?;
        timeout(CLEANUP_TIMEOUT, child.wait())
            .await
            .map_err(|_| TurnError::TimedOut)?
            .map_err(|_| TurnError::Isolation)?;
    }
    drop(child);
    drop(executable);
    let output = result?;
    let report: Report = serde_json::from_slice(&output).map_err(|_| TurnError::Execution)?;
    if report.provider != PROFILE
        || report.model != provider.model
        || !session_id(&report.session_id)
        || turn.previous.is_some_and(|id| id != report.session_id)
        || report.text.trim().is_empty()
        || report.text.len() > MAX_TEXT
        || private_text(&report.text, &[&provider.key])
        || !chat.confirmed()
    {
        return Err(TurnError::Execution);
    }
    let mut session = SavedSession::load(&sessions, &report.session_id, &provider.key)?;
    if !session.confirms(&reference(prompt_id), &report.text, &audit) {
        return Err(TurnError::InvalidSession);
    }
    session.prompts = Arc::unwrap_or_clone(prompts);
    Ok((
        TurnResult {
            text: report.text,
            session: report.session_id,
        },
        session,
    ))
}

pub(super) async fn run(
    mut turn: Turn<'_>,
    access: WorkspaceAccess,
    snapshot: super::ProviderSnapshot,
) -> Result<TurnResult, TurnError> {
    if turn.prompt.len() > MAX_PROMPT || turn.prompt.trim().is_empty() {
        return Err(TurnError::InvalidPrompt);
    }
    if turn.previous.is_some_and(|id| !session_id(id)) {
        return Err(TurnError::InvalidSession);
    }
    if turn.snapshot.is_some() {
        return Err(TurnError::ToolUnavailable);
    }
    let super::ProviderSnapshot {
        boundary,
        connection: provider,
    } = snapshot;
    if private_text(turn.prompt, &[&provider.key]) {
        return Err(TurnError::InvalidPrompt);
    }
    let workspace = boundary.turn_workspace(access, turn.workspace)?;
    let mut scope = Scope::new(&boundary, &provider);
    scope.workspace_mode = match access {
        WorkspaceAccess::None => None,
        WorkspaceAccess::Read => Some("native-workspace-read".to_owned()),
        WorkspaceAccess::Full => Some("native-workspace-full".to_owned()),
        WorkspaceAccess::ProjectRead(_) => Some("native-project-read".to_owned()),
    };
    let binary = boundary.executable(turn.executable)?;
    let state = boundary.turn_state(turn.state)?;
    let _lock = state.lock_jcode_turn().map_err(|error| {
        if error.kind() == io::ErrorKind::WouldBlock {
            TurnError::Busy
        } else {
            TurnError::InvalidState
        }
    })?;
    let mut binding = Binding::open(&state, scope, turn.previous)?;
    let previous = binding.session.take();
    turn.previous = previous.as_ref().and(turn.previous);
    let scratch = Scratch::new(state.path())?;
    let tools = workspace.map(|root| tools::Workspace {
        root,
        access,
        scratch: scratch.path.clone(),
    });
    let (result, session) = execute(&turn, binary, &provider, previous, &scratch, tools, || {
        binding.save(&state)
    })
    .await?;
    scratch.close()?;
    binding.session = Some(session);
    binding.save(&state)?;
    Ok(result)
}

#[cfg(test)]
#[path = "windows_tests.rs"]
mod tests;
