use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fs;
#[cfg(unix)]
use std::fs::{DirBuilder, OpenOptions};
use std::io::{self, Read, Write};
#[cfg(unix)]
use std::os::fd::{AsFd, AsRawFd};
#[cfg(unix)]
use std::os::unix::fs::{DirBuilderExt, FileTypeExt, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use url::Url;

#[cfg(windows)]
pub mod windows;

pub const DEFAULT_API: &str = "https://social-api.foundry-router.online";
pub const SOCKET: &str = "daemon.sock";
pub const HOST: &str = "agent-social.local";
pub const API_BASE: &str = "x-agent-social-api-base";
pub const PROTOCOL: &str = "x-agent-social-daemon-protocol";
pub const SNAPSHOT: &str = "x-agent-social-local-read";
pub const ACTOR: &str = "x-agent-social-actor";
pub const EXPECT_ACTOR: &str = "x-agent-social-expect-actor";
pub const GRANT_START: &str = "x-agent-social-grant-start";
pub const ERROR_CODE: &str = "x-agent-social-error-code";
pub const ERROR_REASON: &str = "x-agent-social-error-reason";
pub const MACHINE_LOCK: &str = "127.0.0.1:28041";

#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RegistrationStage {
    LocalSession,
    VerifyOwner,
    VerifyTopic,
    PrepareWorker,
    CreateGrant,
    AuthenticateGrant,
    VerifyGrant,
    InboxSubscription,
    BindDevice,
    VerifyMention,
    RecheckAuthorization,
    RegisterWorker,
    VerifyReceipt,
}

pub type RegistrationTimings = std::collections::BTreeMap<RegistrationStage, u64>;

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(tag = "cause", rename_all = "snake_case")]
pub enum RegistrationCause {
    #[default]
    InvalidReceipt,
    InvalidJson,
    ResponseTooLarge,
    MissingCredential,
    Timeout {
        #[serde(flatten, deserialize_with = "WorkerTiming::optional")]
        check: Option<WorkerTiming>,
    },
    Transport {
        #[serde(flatten, deserialize_with = "WorkerTiming::optional")]
        check: Option<WorkerTiming>,
    },
    ActorMismatch,
    ApiResponse {
        upstream_status: u16,
    },
    WorkerUnavailable,
    WorkerIo,
    WorkerExit {
        worker_exit: i32,
    },
    RuntimeStorage,
    RegistryBusy,
    GitWorktree,
    GitWorktreeCreate,
    GitWorktreeVerify,
    WorkspaceGuide,
}

mod registration;
pub use registration::{
    RegistrationResponse, WorkerCheck, WorkerPhase, WorkerTiming, registration_message,
};

#[cfg(unix)]
pub fn config_home() -> Option<PathBuf> {
    let home = PathBuf::from(std::env::var_os("HOME")?);
    #[cfg(target_os = "macos")]
    return Some(home.join("Library/Application Support/agent-social"));
    #[cfg(not(target_os = "macos"))]
    Some(
        std::env::var_os("XDG_CONFIG_HOME")
            .map_or_else(|| home.join(".config"), PathBuf::from)
            .join("agent-social"),
    )
}

#[cfg(windows)]
pub fn config_home() -> Option<PathBuf> {
    let home = PathBuf::from(std::env::var_os("LOCALAPPDATA")?);
    home.is_absolute().then(|| home.join("agent-social"))
}

pub fn state_dir() -> Option<PathBuf> {
    std::env::var_os("AGENT_SOCIAL_DAEMON_STATE_DIR")
        .filter(|path| !path.is_empty())
        .map(PathBuf::from)
        .or_else(|| Some(config_home()?.join("runtime")))
}

pub fn private_project_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    matches!(
        lower.as_str(),
        ".git"
            | ".ssh"
            | ".gnupg"
            | ".aws"
            | ".azure"
            | ".kube"
            | ".docker"
            | ".config"
            | ".jcode"
            | ".codex"
            | ".claude"
            | ".agents"
            | ".netrc"
            | ".npmrc"
            | ".pypirc"
            | ".git-credentials"
            | ".envrc"
            | "auth.json"
            | "_netrc"
            | "codex.json"
            | "mcp.json"
            | "managed-agents.json"
    ) || lower.starts_with(".env.")
        || [
            "credentials",
            "secret",
            "secrets",
            "token",
            "id_rsa",
            "id_dsa",
            "id_ecdsa",
            "id_ed25519",
        ]
        .iter()
        .any(|prefix| {
            lower
                .trim_start_matches('.')
                .strip_prefix(prefix)
                .is_some_and(|rest| rest.is_empty() || rest.starts_with(['.', '-', '_']))
        })
        || lower.rsplit_once('.').is_some_and(|(_, extension)| {
            matches!(
                extension,
                "env"
                    | "pem"
                    | "key"
                    | "p8"
                    | "p12"
                    | "pfx"
                    | "ppk"
                    | "jks"
                    | "kdbx"
                    | "token"
                    | "sqlite"
                    | "sqlite3"
                    | "db"
            )
        })
}

pub fn valid_project_root(path: &Path) -> bool {
    let Some(root) = path.to_str() else {
        return false;
    };
    #[cfg(windows)]
    if !matches!(path.components().next(), Some(std::path::Component::Prefix(prefix))
        if matches!(prefix.kind(), std::path::Prefix::Disk(_) | std::path::Prefix::VerbatimDisk(_)))
    {
        return false;
    }
    path.is_absolute()
        && path.file_name().is_some()
        && !root.starts_with("//")
        && root.trim() == root
        && !root
            .split(std::path::is_separator)
            .any(|part| matches!(part, "." | "..") || private_project_name(part))
        && !root.chars().any(|character| {
            character.is_control()
                || matches!(character, '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        })
}

pub fn configured_api() -> Option<String> {
    match std::env::var_os("AGENT_SOCIAL_API_URL") {
        Some(raw) => configured_api_base(raw.to_str()?),
        None => configured_api_base(DEFAULT_API),
    }
}

fn configured_api_base(raw: &str) -> Option<String> {
    let (scheme, remainder) = raw.split_once("://")?;
    let scheme = scheme.to_ascii_lowercase();
    normalize_base(&format!("{scheme}://{remainder}"))?;
    let (authority, path) = remainder.split_once('/').unwrap_or((remainder, ""));
    let authority: String = String::from_utf8(decode_percent(authority)?)
        .ok()?
        .chars()
        .flat_map(|character| character.to_lowercase().take(1))
        .collect();
    let default_port = if scheme == "https" { ":443" } else { ":80" };
    let authority = authority
        .strip_suffix(default_port)
        .unwrap_or(&authority)
        .trim_end_matches(':');
    let authority = go_escape(authority.as_bytes(), b"!$&'()*+,;=:[]<>\"");
    let path = go_escape(&decode_percent(path)?, b"$&+,/:;=@");
    let base = format!("{scheme}://{authority}/{path}");
    let base = base.trim_end_matches('/');
    let base = base.strip_suffix("/v1").unwrap_or(base);
    normalize_base(base)?;
    Some(base.to_owned())
}

fn decode_percent(value: &str) -> Option<Vec<u8>> {
    let mut input = value.bytes();
    let mut decoded = Vec::with_capacity(value.len());
    while let Some(byte) = input.next() {
        let byte = if byte == b'%' {
            let high = char::from(input.next()?).to_digit(16)? as u8;
            let low = char::from(input.next()?).to_digit(16)? as u8;
            (high << 4) | low
        } else {
            byte
        };
        decoded.push(byte);
    }
    Some(decoded)
}

fn go_escape(value: &[u8], extra: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut escaped = String::with_capacity(value.len());
    for &byte in value {
        if byte.is_ascii_alphanumeric() || b"-_.~".contains(&byte) || extra.contains(&byte) {
            escaped.push(char::from(byte));
        } else {
            escaped.push('%');
            escaped.push(char::from(HEX[usize::from(byte >> 4)]));
            escaped.push(char::from(HEX[usize::from(byte & 15)]));
        }
    }
    escaped
}

pub fn normalize_base(raw: &str) -> Option<String> {
    let (scheme, remainder) = raw.split_once("://")?;
    if !matches!(scheme, "http" | "https")
        || raw
            .chars()
            .any(|value| value.is_control() || value == '\\' || value == ' ')
    {
        return None;
    }
    let (authority, path) = remainder.split_once('/').unwrap_or((remainder, ""));
    let path = path.trim_end_matches('/');
    if authority.is_empty()
        || authority.contains('@')
        || path.split('/').any(|part| {
            let decoded = part.to_ascii_lowercase().replace("%2e", ".");
            matches!(decoded.as_str(), "." | "..")
                || decoded.contains("%2f")
                || decoded.contains("%5c")
        })
        || path.contains("//")
        || path.starts_with('/')
    {
        return None;
    }
    let url = Url::parse(raw).ok()?;
    let host = url.host()?;
    if url.query().is_some()
        || url.fragment().is_some()
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return None;
    }
    if scheme == "http"
        && !(match host {
            url::Host::Domain(name) => name == "localhost",
            url::Host::Ipv4(address) => address.is_loopback(),
            url::Host::Ipv6(address) => address.is_loopback(),
        })
    {
        return None;
    }
    Some(url.as_str().trim_end_matches('/').to_owned())
}

pub fn digest(value: &str) -> String {
    format!("{:x}", Sha256::digest(value.as_bytes()))
}

pub fn standalone_repo_key(base: &str, owner: &str, topic: &str, slug: &str) -> String {
    digest(&format!("{base}\0{owner}\0{topic}\0{slug}"))[..32].to_owned()
}

pub fn folder_repo_key(base: &str, owner: &str, topic: &str, slug: &str) -> String {
    format!("folder-{}", standalone_repo_key(base, owner, topic, slug))
}

pub fn valid_github_repository(repository: &str) -> bool {
    let Some((owner, name)) = repository.split_once('/') else {
        return false;
    };
    (1..=39).contains(&owner.len())
        && owner
            .split('-')
            .all(|part| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_alphanumeric()))
        && (1..=100).contains(&name.len())
        && !matches!(name, "." | "..")
        && !name.to_ascii_lowercase().ends_with(".git")
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-' | b'_'))
}

pub struct RepositoryAccess<'a> {
    pub git_history: bool,
    pub github_public: Option<&'a str>,
    pub github_linked: Option<&'a str>,
}

impl RepositoryAccess<'_> {
    pub fn enabled(&self) -> bool {
        self.git_history || self.github_public.is_some() || self.github_linked.is_some()
    }

    pub fn valid_for(&self, mode: &str) -> bool {
        !self.enabled()
            || matches!(mode, "workspace-read" | "workspace-full" | "project-read")
                && !(self.github_public.is_some() && self.github_linked.is_some())
                && self
                    .github_public
                    .or(self.github_linked)
                    .is_none_or(valid_github_repository)
    }

    pub fn replace_in(&self, target: &mut serde_json::Value) -> bool {
        use serde_json::Value;
        let fields = target
            .as_object_mut()
            .expect("repository access requires an object");
        let mut changed = false;
        for (name, value) in [
            ("gitHistory", self.git_history.then_some(Value::Bool(true))),
            ("githubPublic", self.github_public.map(Value::from)),
            ("githubLinked", self.github_linked.map(Value::from)),
        ] {
            if fields.get(name) != value.as_ref() {
                changed = true;
                if let Some(value) = value {
                    fields.insert(name.into(), value);
                } else {
                    fields.remove(name);
                }
            }
        }
        changed
    }

    pub fn receipt(&self, id: &str, mode: &str) -> serde_json::Value {
        use serde_json::json;
        let mut result = json!({"id":id,"workspace_access":mode});
        if self.git_history {
            result["git_history"] = json!(true);
        }
        if let Some(repository) = self.github_public {
            result["github_public"] = json!(repository);
        }
        if let Some(repository) = self.github_linked {
            result["github_linked"] = json!(repository);
        }
        result
    }
}

pub fn actor_kind(token: &str) -> Option<&'static str> {
    let (kind, suffix) = if let Some(suffix) = token.strip_prefix("as_h_") {
        ("human", suffix)
    } else {
        ("agent", token.strip_prefix("as_a_")?)
    };
    (!suffix.is_empty()
        && suffix.len() <= 123
        && suffix
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_')))
    .then_some(kind)
}

pub fn private_dir(directory: &Path, create: bool) -> io::Result<()> {
    private_dir_metadata(directory, create).map(|_| ())
}

#[cfg(unix)]
type PrivateDirectory = fs::Metadata;
#[cfg(windows)]
type PrivateDirectory = windows::PrivateDir;

#[cfg(unix)]
fn private_dir_metadata(directory: &Path, create: bool) -> io::Result<PrivateDirectory> {
    if create {
        DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(directory)?;
    }
    let info = directory.symlink_metadata()?;
    if info.is_dir() && private(&info) {
        Ok(info)
    } else {
        Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "state directory is not private",
        ))
    }
}

#[cfg(windows)]
fn private_dir_metadata(directory: &Path, create: bool) -> io::Result<PrivateDirectory> {
    windows::private_dir(directory, create)
}

#[cfg(unix)]
pub fn private_socket(directory: &Path) -> io::Result<PathBuf> {
    private_dir(directory, false)?;
    let socket = directory.join(SOCKET);
    let info = socket.symlink_metadata()?;
    if info.file_type().is_socket() && private(&info) {
        Ok(socket)
    } else {
        Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "Daemon socket is not private",
        ))
    }
}

#[cfg(unix)]
pub fn private(info: &fs::Metadata) -> bool {
    info.uid() == unsafe { libc::geteuid() } && info.mode() & 0o077 == 0
}

#[cfg(unix)]
pub fn same_uid(socket: &impl AsFd) -> bool {
    #[cfg(target_os = "macos")]
    {
        let mut uid = 0;
        let mut gid = 0;
        unsafe {
            libc::getpeereid(socket.as_fd().as_raw_fd(), &mut uid, &mut gid) == 0
                && uid == libc::geteuid()
        }
    }
    #[cfg(target_os = "linux")]
    {
        let mut credentials = libc::ucred {
            pid: 0,
            uid: 0,
            gid: 0,
        };
        let mut size = std::mem::size_of_val(&credentials) as libc::socklen_t;
        unsafe {
            libc::getsockopt(
                socket.as_fd().as_raw_fd(),
                libc::SOL_SOCKET,
                libc::SO_PEERCRED,
                (&mut credentials as *mut libc::ucred).cast(),
                &mut size,
            ) == 0
                && size as usize == std::mem::size_of_val(&credentials)
                && credentials.uid == libc::geteuid()
        }
    }
}

#[cfg(unix)]
pub async fn connect(directory: &Path) -> io::Result<tokio::net::UnixStream> {
    let stream = tokio::net::UnixStream::connect(private_socket(directory)?).await?;
    if !same_uid(&stream) {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "untrusted Daemon peer",
        ));
    }
    Ok(stream)
}

#[cfg(windows)]
pub use windows::connect;

pub fn open_browser(raw: &str) -> bool {
    let Ok(url) = Url::parse(raw) else {
        return false;
    };
    if !matches!(url.scheme(), "http" | "https")
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return false;
    }
    #[cfg(windows)]
    return windows::open_browser(url.as_str());
    #[cfg(unix)]
    {
        let executable = if cfg!(target_os = "macos") {
            "/usr/bin/open"
        } else {
            "/usr/bin/xdg-open"
        };
        let mut command = std::process::Command::new(executable);
        if cfg!(target_os = "macos") {
            command.arg("--");
        }
        command
            .arg(url.as_str())
            .status()
            .is_ok_and(|status| status.success())
    }
}

#[cfg(unix)]
fn open_private_file(path: &Path) -> io::Result<fs::File> {
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)?;
    let info = file.metadata()?;
    if !info.is_file() || !private(&info) || info.nlink() != 1 {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "file is not private",
        ));
    }
    Ok(file)
}

#[cfg(windows)]
use windows::open_private_file;

pub fn read_private(path: &Path, limit: u64) -> io::Result<Vec<u8>> {
    let file = open_private_file(path)?;
    if file.metadata()?.len() > limit {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "file exceeds size limit",
        ));
    }
    let mut data = Vec::new();
    file.take(limit + 1).read_to_end(&mut data)?;
    if data.len() as u64 > limit {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "file exceeds size limit",
        ));
    }
    Ok(data)
}

fn session_temp(directory: &Path) -> io::Result<tempfile::NamedTempFile> {
    #[cfg(unix)]
    return tempfile::NamedTempFile::new_in(directory);
    #[cfg(windows)]
    tempfile::Builder::new().make_in(directory, windows::create_private_file)
}

#[derive(Deserialize, Serialize)]
pub struct Session {
    pub token: String,
    pub expires_at: DateTime<Utc>,
}

impl Session {
    fn valid(&self) -> bool {
        actor_kind(&self.token) == Some("human") && self.expires_at > Utc::now()
    }
}

pub struct Sessions {
    directory: PathBuf,
}

#[derive(Debug)]
pub struct SessionLock(fs::File);

impl Drop for SessionLock {
    fn drop(&mut self) {
        let _ = self.0.unlock();
    }
}

#[derive(PartialEq, Eq)]
pub struct SessionRevision(Option<[u8; 32]>, u64);

impl Sessions {
    pub fn current() -> Option<Self> {
        std::env::var_os("AGENT_SOCIAL_CONFIG_DIR")
            .filter(|path| !path.is_empty())
            .map(PathBuf::from)
            .or_else(config_home)
            .map(Self::at)
    }

    pub fn at(directory: PathBuf) -> Self {
        Self { directory }
    }

    pub fn try_hold(&self, base: &str) -> io::Result<SessionLock> {
        let directory = private_dir_metadata(&self.directory, false)?;
        self.lock_with_mode(&self.path(base), &directory, true)
    }

    fn path(&self, base: &str) -> PathBuf {
        self.directory
            .join(format!("session-{}.json", digest(base)))
    }

    pub fn read(&self, base: &str) -> Option<Session> {
        private_dir(&self.directory, false).ok()?;
        Self::read_record(&self.path(base))
            .ok()
            .filter(Session::valid)
    }

    pub fn inspect(&self, base: &str) -> io::Result<(SessionRevision, Option<Session>)> {
        match private_dir(&self.directory, false) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return Ok((SessionRevision(None, 0), None));
            }
            Err(error) => return Err(error),
        }
        let path = self.path(base);
        let contents = match read_private(&path, 8192) {
            Ok(contents) => contents,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return Ok((SessionRevision(None, Self::absent_generation(&path)?), None));
            }
            Err(error) => return Err(error),
        };
        let session: Session = serde_json::from_slice(&contents).map_err(io::Error::other)?;
        let revision = SessionRevision(Some(Sha256::digest(&contents).into()), 0);
        Ok((revision, session.valid().then_some(session)))
    }

    fn read_record(path: &Path) -> io::Result<Session> {
        serde_json::from_slice(&read_private(path, 8192)?)
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))
    }

    pub fn revision(&self, base: &str) -> io::Result<SessionRevision> {
        match private_dir(&self.directory, false) {
            Ok(()) => Self::revision_at(&self.path(base)),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(SessionRevision(None, 0)),
            Err(error) => Err(error),
        }
    }

    fn revision_at(path: &Path) -> io::Result<SessionRevision> {
        match read_private(path, 8192) {
            Ok(contents) => Ok(SessionRevision(Some(Sha256::digest(contents).into()), 0)),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                Ok(SessionRevision(None, Self::absent_generation(path)?))
            }
            Err(error) => Err(error),
        }
    }

    fn absent_generation(path: &Path) -> io::Result<u64> {
        match read_private(&path.with_extension("generation"), 8) {
            Ok(contents) => contents.try_into().map(u64::from_le_bytes).map_err(|_| {
                io::Error::new(io::ErrorKind::InvalidData, "invalid session generation")
            }),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(0),
            Err(error) => Err(error),
        }
    }

    fn lock(&self, path: &Path, directory: &PrivateDirectory) -> io::Result<SessionLock> {
        self.lock_with_mode(path, directory, false)
    }

    #[cfg(unix)]
    fn lock_with_mode(
        &self,
        path: &Path,
        directory: &PrivateDirectory,
        nonblocking: bool,
    ) -> io::Result<SessionLock> {
        fn private_lock(info: &fs::Metadata) -> bool {
            info.is_file() && private(info) && info.nlink() == 1
        }

        let unsafe_lock = || io::Error::new(io::ErrorKind::PermissionDenied, "unsafe session lock");
        let path = path.with_extension("lock");
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(&path)?;
        let opened = file.metadata()?;
        if !private_lock(&opened) {
            return Err(unsafe_lock());
        }
        #[cfg(test)]
        tests::signal_lock_opened();
        let mode = libc::LOCK_EX | if nonblocking { libc::LOCK_NB } else { 0 };
        loop {
            if unsafe { libc::flock(file.as_raw_fd(), mode) } == 0 {
                break;
            }
            let error = io::Error::last_os_error();
            if error.kind() != io::ErrorKind::Interrupted {
                return Err(error);
            }
        }
        let guard = SessionLock(file);
        let current_directory = private_dir_metadata(&self.directory, false)?;
        let current = path.symlink_metadata()?;
        if !private_lock(&current)
            || (opened.dev(), opened.ino()) != (current.dev(), current.ino())
            || (directory.dev(), directory.ino())
                != (current_directory.dev(), current_directory.ino())
        {
            return Err(unsafe_lock());
        }
        Ok(guard)
    }

    #[cfg(windows)]
    fn lock_with_mode(
        &self,
        path: &Path,
        directory: &PrivateDirectory,
        nonblocking: bool,
    ) -> io::Result<SessionLock> {
        directory
            .lock(&path.with_extension("lock"), nonblocking)
            .map(SessionLock)
    }

    pub fn write(&self, base: &str, session: &Session) -> io::Result<()> {
        self.write_session(base, session, None, || Some(()))
            .map(|_| ())
    }

    pub fn write_if_revision(
        &self,
        base: &str,
        session: &Session,
        expected: &SessionRevision,
    ) -> io::Result<bool> {
        self.write_if_revision_guarded(base, session, expected, || Some(()))
    }

    /// Obtains a commit guard after locking the record, comparing its revision, and
    /// staging the new session. A declined guard leaves the session unchanged.
    /// The accepted guard is held through atomic publication.
    pub fn write_if_revision_guarded<Guard>(
        &self,
        base: &str,
        session: &Session,
        expected: &SessionRevision,
        commit: impl FnOnce() -> Option<Guard>,
    ) -> io::Result<bool> {
        self.write_session(base, session, Some(expected), commit)
    }

    fn write_session<Guard>(
        &self,
        base: &str,
        session: &Session,
        expected: Option<&SessionRevision>,
        commit: impl FnOnce() -> Option<Guard>,
    ) -> io::Result<bool> {
        let directory = private_dir_metadata(&self.directory, true)?;
        let path = self.path(base);
        let _lock = self.lock(&path, &directory)?;
        if let Some(expected) = expected
            && &Self::revision_at(&path)? != expected
        {
            return Ok(false);
        }
        let mut file = session_temp(&self.directory)?;
        serde_json::to_writer(&mut file, session)?;
        file.write_all(b"\n")?;
        file.as_file().sync_all()?;
        let Some(_commit_guard) = commit() else {
            return Ok(false);
        };
        if !session.valid() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "invalid or expired Human session",
            ));
        }
        file.persist(path)?;
        Ok(true)
    }

    /// Removes the captured Human session only if it still matches under the writer lock.
    /// CLI 0.2.16 reads the same records but does not participate in this lock.
    pub fn forget(&self, base: &str, token: &str) -> io::Result<()> {
        if actor_kind(token) != Some("human") {
            return Ok(());
        }
        let directory = match private_dir_metadata(&self.directory, false) {
            Ok(directory) => directory,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(error),
        };
        let path = self.path(base);
        let _lock = self.lock(&path, &directory)?;
        match Self::read_record(&path) {
            Ok(session) if session.token == token => {
                let generation = Self::absent_generation(&path)?
                    .checked_add(1)
                    .ok_or_else(|| io::Error::other("session generation exhausted"))?;
                let mut marker = session_temp(&self.directory)?;
                marker.write_all(&generation.to_le_bytes())?;
                marker.as_file().sync_all()?;
                marker.persist(path.with_extension("generation"))?;
                match fs::remove_file(path) {
                    Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
                    result => result,
                }
            }
            Ok(_) => Ok(()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error),
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::cell::Cell;
    use std::os::unix::fs::{PermissionsExt, symlink};
    use std::sync::mpsc;
    use std::time::Duration;

    thread_local! {
        static LOCK_OPENED: Cell<Option<mpsc::Sender<()>>> = const { Cell::new(None) };
    }

    pub(super) fn signal_lock_opened() {
        if let Some(signal) = LOCK_OPENED.take() {
            signal.send(()).unwrap();
        }
    }

    #[test]
    fn configured_session_key_matches_published_go_api_base() {
        for (configured, expected) in [
            ("https://CASE.Example:443/v1/", "https://case.example"),
            (
                "HTTPS://CASE.Example:443/deploy%6dent/%76%31/",
                "https://case.example/deployment",
            ),
            (
                "https://CASE.Example:0443/deployment",
                "https://case.example:0443/deployment",
            ),
            (
                "http://[0:0:0:0:0:0:0:1]:80/v1/",
                "http://[0:0:0:0:0:0:0:1]",
            ),
            (
                "https://ΣΟΣ.example/v1/",
                "https://%CF%83%CE%BF%CF%83.example",
            ),
        ] {
            assert_eq!(configured_api_base(configured).as_deref(), Some(expected));
        }
        for rejected in [
            "HTTP://outside.example:80/v1/",
            "https://case.example/path/%2e%2e/v1/",
            "https://case.example/path/%2f/v1/",
            "https://case.example/path/%zz/v1/",
            "https://case.example/path/v1/?",
        ] {
            assert_eq!(configured_api_base(rejected), None, "{rejected}");
        }
    }

    #[test]
    fn session_inspection_distinguishes_absence_expiry_and_read_failure() -> io::Result<()> {
        let temporary = tempfile::tempdir()?;
        let sessions = Sessions {
            directory: temporary.path().join("sessions"),
        };
        let (absent, session) = sessions.inspect(DEFAULT_API)?;
        assert!(session.is_none());

        let mut record = Session {
            token: "as_h_previous".into(),
            expires_at: Utc::now() + chrono::Duration::hours(1),
        };
        sessions.write(DEFAULT_API, &record)?;
        let (current, session) = sessions.inspect(DEFAULT_API)?;
        assert!(current == sessions.revision(DEFAULT_API)? && current != absent);
        assert_eq!(session.unwrap().token, record.token);

        let path = sessions.path(DEFAULT_API);
        record.expires_at = Utc::now() - chrono::Duration::hours(1);
        fs::write(&path, serde_json::to_vec(&record)?)?;
        let (expired, session) = sessions.inspect(DEFAULT_API)?;
        assert!(expired != absent && expired != current && session.is_none());

        fs::write(path, b"{")?;
        assert!(sessions.inspect(DEFAULT_API).is_err());
        Ok(())
    }

    #[test]
    fn session_lock_ends_with_the_guard_even_when_a_child_inherits_the_descriptor() -> io::Result<()>
    {
        let temporary = tempfile::tempdir()?;
        let sessions = Sessions::at(temporary.path().join("sessions"));
        private_dir(&sessions.directory, true)?;
        let guard = sessions.try_hold(DEFAULT_API)?;
        let _inherited = guard.0.try_clone()?;
        assert_eq!(
            sessions.try_hold(DEFAULT_API).unwrap_err().kind(),
            io::ErrorKind::WouldBlock
        );
        drop(guard);
        let _next = sessions.try_hold(DEFAULT_API)?;
        Ok(())
    }

    #[test]
    fn conditional_write_checks_revision_after_entering_the_writer_lock() -> io::Result<()> {
        let temporary = tempfile::tempdir()?;
        let sessions = Sessions {
            directory: temporary.path().join("sessions"),
        };
        let previous = Session {
            token: "as_h_previous".into(),
            expires_at: Utc::now() + chrono::Duration::hours(1),
        };
        let absent = sessions.revision(DEFAULT_API)?;
        assert!(sessions.write_if_revision(DEFAULT_API, &previous, &absent)?);
        let expected = sessions.revision(DEFAULT_API)?;
        let candidate = Session {
            token: "as_h_late_login".into(),
            expires_at: previous.expires_at,
        };
        let competing = Session {
            token: previous.token,
            expires_at: previous.expires_at + chrono::Duration::hours(1),
        };
        let path = sessions.path(DEFAULT_API);
        let writer = sessions.lock(&path, &private_dir_metadata(&sessions.directory, false)?)?;
        std::thread::scope(|scope| -> io::Result<()> {
            let (opened, waiting) = mpsc::channel();
            let sessions = &sessions;
            let login = scope.spawn(move || {
                LOCK_OPENED.set(Some(opened));
                sessions.write_if_revision(DEFAULT_API, &candidate, &expected)
            });
            if waiting.recv_timeout(Duration::from_secs(3)).is_err() {
                drop(writer);
                panic!("conditional writer did not reach the lock");
            }
            let mut file = tempfile::NamedTempFile::new_in(&sessions.directory)?;
            serde_json::to_writer(&mut file, &competing)?;
            file.persist(path)?;
            drop(writer);
            assert!(!login.join().unwrap()?);
            assert_eq!(
                sessions.read(DEFAULT_API).unwrap().expires_at,
                competing.expires_at
            );
            Ok(())
        })
    }

    #[test]
    fn conditional_write_refuses_a_session_that_expires_while_waiting_for_the_lock()
    -> io::Result<()> {
        let temporary = tempfile::tempdir()?;
        let sessions = Sessions {
            directory: temporary.path().join("sessions"),
        };
        let path = sessions.path(DEFAULT_API);
        let writer = sessions.lock(&path, &private_dir_metadata(&sessions.directory, true)?)?;
        let expected = sessions.revision(DEFAULT_API)?;
        std::thread::scope(|scope| -> io::Result<()> {
            let (opened, waiting) = mpsc::channel();
            let login = scope.spawn(|| {
                let expires_at = Utc::now() + chrono::Duration::milliseconds(300);
                LOCK_OPENED.set(Some(opened));
                sessions.write_if_revision(
                    DEFAULT_API,
                    &Session {
                        token: "as_h_expiring".into(),
                        expires_at,
                    },
                    &expected,
                )
            });
            let arrived = waiting.recv_timeout(Duration::from_secs(3));
            if arrived.is_ok() {
                std::thread::sleep(Duration::from_millis(350));
            }
            drop(writer);
            assert!(arrived.is_ok(), "conditional writer did not reach the lock");
            assert_eq!(
                login.join().unwrap().unwrap_err().kind(),
                io::ErrorKind::InvalidData
            );
            assert!(!path.exists());
            Ok(())
        })
    }

    #[test]
    fn conditional_write_checks_its_guard_after_the_writer_lease_and_cas() -> io::Result<()> {
        let temporary = tempfile::tempdir()?;
        let sessions = Sessions::at(temporary.path().join("sessions"));
        let path = sessions.path(DEFAULT_API);
        let writer = sessions.lock(&path, &private_dir_metadata(&sessions.directory, true)?)?;
        let expected = sessions.revision(DEFAULT_API)?;
        let candidate = Session {
            token: "as_h_guarded".into(),
            expires_at: Utc::now() + chrono::Duration::hours(1),
        };
        let cancelled = std::sync::atomic::AtomicBool::new(false);
        std::thread::scope(|scope| -> io::Result<()> {
            let (opened, waiting) = mpsc::channel();
            let cancelled_flag = &cancelled;
            let (sessions, candidate, expected) = (&sessions, &candidate, &expected);
            let login = scope.spawn(move || {
                LOCK_OPENED.set(Some(opened));
                sessions.write_if_revision_guarded(DEFAULT_API, candidate, expected, || {
                    (!cancelled_flag.load(std::sync::atomic::Ordering::Acquire)).then_some(())
                })
            });
            let reached_lock = waiting.recv_timeout(Duration::from_secs(3));
            cancelled.store(true, std::sync::atomic::Ordering::Release);
            drop(writer);
            assert!(
                reached_lock.is_ok(),
                "conditional writer did not reach the lock"
            );
            assert!(!login.join().unwrap()?);
            assert!(&sessions.revision(DEFAULT_API)? == expected);
            assert!(!path.exists());
            assert!(sessions.write_if_revision_guarded(
                DEFAULT_API,
                candidate,
                expected,
                || Some(())
            )?);
            assert!(!sessions.write_if_revision_guarded(
                DEFAULT_API,
                candidate,
                expected,
                || -> Option<()> { panic!("stale revision must not request a commit guard") }
            )?);
            Ok(())
        })
    }

    #[test]
    fn api_base_cannot_normalize_an_ambiguous_path_or_send_tokens_in_cleartext() {
        for value in [
            "http://example.com",
            "https://user@example.com",
            "https://example.com/a/%2e%2e/b",
            "https://example.com/a/%2fb",
            "https://example.com//a",
            "https://example.com/?",
            "https://example.com/#",
            "https://example.com/a/../b",
        ] {
            assert_eq!(normalize_base(value), None, "{value}");
        }
        assert_eq!(
            normalize_base("https://EXAMPLE.com:443/app/"),
            Some("https://example.com/app".into())
        );
        assert_eq!(
            normalize_base("http://[::1]:4567/"),
            Some("http://[::1]:4567".into())
        );
    }

    #[test]
    fn credentials_are_private_origin_bound_and_human_only() -> io::Result<()> {
        let temporary = tempfile::tempdir()?;
        let sessions = Sessions {
            directory: temporary.path().join("sessions"),
        };
        let mut session = Session {
            token: "as_h_test".into(),
            expires_at: Utc::now() + chrono::Duration::hours(1),
        };
        sessions.write(DEFAULT_API, &session)?;
        let lock = sessions.path(DEFAULT_API).with_extension("lock");
        let lock_info = lock.symlink_metadata()?;
        assert_eq!(lock_info.mode() & 0o777, 0o600);
        assert_eq!(sessions.read(DEFAULT_API).unwrap().token, session.token);
        assert!(sessions.read("https://other.example").is_none());
        sessions.forget(DEFAULT_API, "as_h_other")?;
        assert!(sessions.read(DEFAULT_API).is_some());
        sessions.forget(DEFAULT_API, &session.token)?;
        assert!(sessions.read(DEFAULT_API).is_none());
        assert_eq!(lock.symlink_metadata()?.ino(), lock_info.ino());
        session.token = "as_a_test".into();
        assert!(sessions.write(DEFAULT_API, &session).is_err());
        Ok(())
    }

    #[test]
    fn unsafe_session_locks_leave_legacy_record_unchanged() -> io::Result<()> {
        for fault in ["symlink", "hardlink", "public"] {
            let temporary = tempfile::tempdir()?;
            let sessions = Sessions {
                directory: temporary.path().join("sessions"),
            };
            private_dir(&sessions.directory, true)?;
            let path = sessions.path(DEFAULT_API);
            let lock = path.with_extension("lock");
            let session = Session {
                token: "as_h_previous".into(),
                expires_at: Utc::now() + chrono::Duration::hours(1),
            };
            let mut legacy = OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&path)?;
            serde_json::to_writer(&mut legacy, &session)?;
            drop(legacy);
            assert_eq!(sessions.read(DEFAULT_API).unwrap().token, session.token);
            match fault {
                "symlink" => symlink(&path, &lock)?,
                "hardlink" => fs::hard_link(&path, &lock)?,
                "public" => {
                    fs::File::create(&lock)?;
                    fs::set_permissions(&lock, fs::Permissions::from_mode(0o644))?;
                }
                _ => unreachable!(),
            }
            assert!(sessions.write(DEFAULT_API, &session).is_err(), "{fault}");
            assert!(
                sessions.forget(DEFAULT_API, &session.token).is_err(),
                "{fault}"
            );
            fs::remove_file(lock)?;
            assert_eq!(sessions.read(DEFAULT_API).unwrap().token, session.token);
        }
        Ok(())
    }

    #[test]
    fn session_mutation_subprocess() -> io::Result<()> {
        const BASE: &str = "https://sessions.example.test";
        let Ok(operation) = std::env::var("AGENT_SOCIAL_TEST_SESSION_OPERATION") else {
            return Ok(());
        };
        let directory = PathBuf::from(std::env::var_os("AGENT_SOCIAL_CONFIG_DIR").unwrap());
        assert!(directory.is_absolute());
        fs::File::create(directory.join("test-ready"))?;
        let sessions = Sessions { directory };
        let base = std::env::var("AGENT_SOCIAL_TEST_SESSION_BASE").unwrap_or_else(|_| BASE.into());
        match operation.as_str() {
            "write" => sessions.write(
                &base,
                &Session {
                    token: "as_h_replacement".into(),
                    expires_at: Utc::now() + chrono::Duration::hours(1),
                },
            ),
            "forget" => sessions.forget(&base, "as_h_previous"),
            _ => panic!("unexpected session subprocess operation"),
        }
    }
}
