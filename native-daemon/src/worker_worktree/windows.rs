use super::{
    GIT_POLL_MS, GIT_STDERR_LIMIT, Git, LINK_LIMIT, blocked, git_command as policy_command,
    invalid_checkout, is_absent, one_line,
};
use agent_social_local_ipc::windows::{
    HeldNtfsDir, PrivateDir, hold_ntfs_dir, hold_private_dir, pipe_available, same_file,
    spawn_job_std,
};
use std::{
    env,
    fs::{self, File, OpenOptions},
    io::{self, Read},
    ops::{Deref, DerefMut},
    os::windows::{fs::OpenOptionsExt, io::AsRawHandle},
    path::{Component, Path, PathBuf, Prefix},
    process::{Command, Output, Stdio},
    thread,
    time::{Duration, Instant},
};

const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
const FILE_SHARE_READ: u32 = 1;

pub(super) type Directory = HeldNtfsDir;

fn drive(path: &Path) -> Option<(u8, bool, usize)> {
    let mut parts = path.components();
    let Component::Prefix(prefix) = parts.next()? else {
        return None;
    };
    if parts.next()? != Component::RootDir {
        return None;
    }
    let (letter, verbatim) = match prefix.kind() {
        Prefix::Disk(letter) => (letter, false),
        Prefix::VerbatimDisk(letter) => (letter, true),
        _ => return None,
    };
    Some((letter, verbatim, prefix.as_os_str().len()))
}

pub(crate) fn valid_segment(part: &str) -> bool {
    if part.is_empty()
        || part.ends_with(['.', ' '])
        || part.chars().any(|character| {
            character.is_control() || matches!(character, ':' | '"' | '*' | '?' | '<' | '>' | '|')
        })
    {
        return false;
    }
    let stem = part
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end_matches(' ');
    let stem = stem.to_ascii_uppercase();
    !matches!(
        stem.as_str(),
        "AUX" | "CON" | "CONIN$" | "CONOUT$" | "NUL" | "PRN"
    ) && !stem
        .strip_prefix("COM")
        .or_else(|| stem.strip_prefix("LPT"))
        .is_some_and(|number| {
            matches!(
                number,
                "0" | "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
            )
        })
}

pub(super) fn validate_absolute(path: &Path) -> io::Result<()> {
    let error = || blocked("workspace or Git path is not a local drive path");
    let (_, verbatim, prefix_len) = drive(path).ok_or_else(error)?;
    let tail = path
        .to_str()
        .and_then(|text| text.get(prefix_len..))
        .ok_or_else(error)?;
    if (verbatim && tail.contains('/'))
        || !tail
            .split(['/', '\\'])
            .filter(|part| !part.is_empty())
            .all(valid_segment)
    {
        return Err(error());
    }
    Ok(())
}

fn hold(path: &Path) -> io::Result<Directory> {
    validate_absolute(path)?;
    hold_ntfs_dir(path)
}

pub(super) fn directory(path: &Path) -> io::Result<Directory> {
    hold(path).map_err(|_| {
        blocked("workspace or Git directory must be local NTFS without reparse points")
    })
}

pub(super) fn directory_identity(directory: &Directory) -> (u64, u64) {
    directory.identity()
}

pub(super) fn private_checkout_parent(path: &Path) -> io::Result<PrivateDir> {
    validate_absolute(path)?;
    hold_private_dir(path)
        .map_err(|_| blocked("checkout parent must be a private Windows directory"))
}

pub(super) fn private_checkout(path: &Path) -> io::Result<PrivateDir> {
    validate_absolute(path)?;
    hold_private_dir(path)
        .map_err(|_| blocked("managed checkout must be a private Windows directory"))
}

pub(super) fn checkout_overlaps(repo: &Path, checkout: &Path) -> io::Result<bool> {
    let repo = directory(repo)?;
    let parent = directory(checkout.parent().ok_or_else(invalid_checkout)?)?;
    if repo.contains(&parent)? {
        return Ok(true);
    }
    if !is_absent(checkout) {
        let checkout = directory(checkout)?;
        return checkout.contains(&repo);
    }
    Ok(false)
}

#[derive(Debug)]
pub(super) struct SnapshotStore {
    pub(super) path: PathBuf,
    held: Directory,
}

pub(super) fn open_snapshot_store(path: &Path) -> io::Result<SnapshotStore> {
    let original = directory(path)?;
    let path = fs::canonicalize(path).map_err(|_| blocked("cannot resolve workspace directory"))?;
    let held = directory(&path)?;
    if held.identity() != original.identity() {
        return Err(blocked(
            "workspace or Git directory changed during validation",
        ));
    }
    Ok(SnapshotStore { path, held })
}

pub(super) fn canonical_directory(path: &Path) -> io::Result<PathBuf> {
    Ok(open_snapshot_store(path)?.path)
}

pub(super) fn snapshot_store_identity(store: &SnapshotStore) -> io::Result<(u64, u64)> {
    Ok(store.held.identity())
}

pub(super) fn snapshot_command(store: &SnapshotStore) -> io::Result<GitCommand> {
    policy_command(&store.path)
}

pub(super) fn git_path_arg(path: &Path) -> io::Result<String> {
    validate_absolute(path)?;
    let (letter, _, _) = drive(path).ok_or_else(invalid_checkout)?;
    let mut result = format!("{}:/", char::from(letter));
    for part in path.components().skip(2) {
        let Component::Normal(part) = part else {
            return Err(invalid_checkout());
        };
        if !result.ends_with('/') {
            result.push('/');
        }
        result.push_str(part.to_str().ok_or_else(invalid_checkout)?);
    }
    Ok(result)
}

fn git_path(bytes: &[u8]) -> io::Result<&Path> {
    Ok(Path::new(
        std::str::from_utf8(bytes).map_err(|_| invalid_checkout())?,
    ))
}

pub(super) fn git_absolute_path(bytes: &[u8]) -> io::Result<PathBuf> {
    canonical_directory(git_path(bytes)?)
}

pub(super) fn registration_matches(
    bytes: &[u8],
    checkout: &Path,
    checkout_dir: Option<&Directory>,
) -> io::Result<bool> {
    let registered = git_path(bytes)?;
    match hold(registered) {
        Ok(registered) => {
            Ok(checkout_dir.is_some_and(|dir| registered.identity() == dir.identity()))
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            Ok(git_path_arg(registered)?.eq_ignore_ascii_case(&git_path_arg(checkout)?))
        }
        Err(error) => Err(error),
    }
}

struct GuardedFile {
    file: File,
    _parent: Directory,
}

fn open_regular(path: &Path) -> io::Result<GuardedFile> {
    validate_absolute(path)?;
    let parent = hold(path.parent().ok_or_else(invalid_checkout)?)?;
    let file = OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    same_file(&file, &file)?;
    Ok(GuardedFile {
        file,
        _parent: parent,
    })
}

pub(super) fn regular_file(path: &Path) -> bool {
    open_regular(path).is_ok()
}

fn link_contents(file: &GuardedFile) -> io::Result<Vec<u8>> {
    let mut data = Vec::new();
    (&file.file)
        .take(LINK_LIMIT + 1)
        .read_to_end(&mut data)
        .map_err(|_| invalid_checkout())?;
    if data.len() as u64 > LINK_LIMIT {
        return Err(invalid_checkout());
    }
    if data.ends_with(b"\r\n") {
        data.truncate(data.len() - 2);
    } else {
        data.truncate(one_line(&data).len());
    }
    Ok(data)
}

pub(super) fn read_git_link(path: &Path) -> io::Result<Vec<u8>> {
    link_contents(&open_regular(path)?)
}

fn link_target(base: &Path, data: &[u8]) -> io::Result<PathBuf> {
    let path = git_path(data)?;
    if path.is_absolute() {
        validate_absolute(path)?;
        return Ok(path.to_owned());
    }
    let text = path
        .to_str()
        .filter(|text| !text.is_empty())
        .ok_or_else(invalid_checkout)?;
    if path.has_root() || matches!(path.components().next(), Some(Component::Prefix(_))) {
        return Err(invalid_checkout());
    }
    let mut result = base.to_owned();
    let mut descending = false;
    for part in text.split(['/', '\\']) {
        match part {
            "." if !descending => {}
            ".." if !descending => {
                if !result.pop() {
                    return Err(invalid_checkout());
                }
            }
            part if valid_segment(part) => {
                descending = true;
                result.push(part);
            }
            _ => return Err(invalid_checkout()),
        }
    }
    Ok(result)
}

fn gitfile_target(base: &Path, marker: &GuardedFile) -> io::Result<PathBuf> {
    link_target(
        base,
        link_contents(marker)?
            .strip_prefix(b"gitdir: ")
            .ok_or_else(invalid_checkout)?,
    )
}

pub(super) struct GitLocation {
    pub(super) path: PathBuf,
    _directory: Directory,
    _marker: Option<GuardedFile>,
    _links: Option<(GuardedFile, GuardedFile)>,
}

pub(super) fn primary_git_dir(repo: &Path) -> io::Result<GitLocation> {
    let marker = repo.join(".git");
    let (target, marker) = if fs::symlink_metadata(&marker).is_ok_and(|info| info.is_dir()) {
        (marker, None)
    } else {
        let marker = open_regular(&marker).map_err(|_| invalid_checkout())?;
        (gitfile_target(repo, &marker)?, Some(marker))
    };
    let SnapshotStore { path, held } = open_snapshot_store(&target)?;
    if !is_absent(&path.join("commondir")) {
        return Err(blocked("source must be the primary Git checkout"));
    }
    Ok(GitLocation {
        path,
        _directory: held,
        _marker: marker,
        _links: None,
    })
}

pub(super) fn linked_checkout(checkout: &Path, common: &Path) -> io::Result<GitLocation> {
    let marker = open_regular(&checkout.join(".git")).map_err(|_| invalid_checkout())?;
    let SnapshotStore { path, held } = open_snapshot_store(&gitfile_target(checkout, &marker)?)?;
    if path.parent() != Some(&common.join("worktrees")) {
        return Err(invalid_checkout());
    }
    let common_link = open_regular(&path.join("commondir")).map_err(|_| invalid_checkout())?;
    let common_target = link_target(&path, &link_contents(&common_link)?)?;
    if canonical_directory(&common_target)? != common {
        return Err(invalid_checkout());
    }
    let backlink = open_regular(&path.join("gitdir")).map_err(|_| invalid_checkout())?;
    let target = link_target(&path, &link_contents(&backlink)?)?;
    let target = open_regular(&target).map_err(|_| invalid_checkout())?;
    if !same_file(&marker.file, &target.file)? {
        return Err(invalid_checkout());
    }
    Ok(GitLocation {
        path,
        _directory: held,
        _marker: Some(marker),
        _links: Some((common_link, backlink)),
    })
}

pub(super) struct GitCommand {
    command: Command,
    _program: GuardedFile,
    _system: Directory,
}

impl Deref for GitCommand {
    type Target = Command;

    fn deref(&self) -> &Self::Target {
        &self.command
    }
}

impl DerefMut for GitCommand {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.command
    }
}

fn git_program(
    installations: impl IntoIterator<Item = PathBuf>,
) -> io::Result<(PathBuf, GuardedFile)> {
    for installation in installations {
        let candidate = installation.join("bin").join("git.exe");
        match open_regular(&candidate) {
            Ok(held) => return Ok((candidate, held)),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
    }
    Err(io::Error::new(
        io::ErrorKind::NotFound,
        "Git for Windows was not found in Program Files or LOCALAPPDATA\\Programs",
    ))
}

pub(super) fn git_command(path: &Path) -> io::Result<GitCommand> {
    let installations = ["ProgramW6432", "ProgramFiles", "LOCALAPPDATA"]
        .into_iter()
        .filter_map(|name| {
            let root = PathBuf::from(env::var_os(name)?);
            Some(
                if name == "LOCALAPPDATA" {
                    root.join("Programs")
                } else {
                    root
                }
                .join("Git"),
            )
        });
    let (program, program_guard) = git_program(installations)?;
    let system_root = env::var_os("SystemRoot")
        .map(PathBuf::from)
        .ok_or_else(|| blocked("Windows system directory is unavailable"))?;
    let system = system_root.join("System32");
    let system_guard = directory(&system)?;
    let no_hooks = format!("core.hooksPath={}", git_path_arg(&program)?);
    let mut command = Command::new(program);
    command
        .current_dir(&system)
        .env_clear()
        .env("PATH", &system)
        .env("SystemRoot", &system_root)
        .env("WINDIR", &system_root)
        .env("NoDefaultCurrentDirectoryInExePath", "1")
        .args(["-C", &git_path_arg(path)?])
        .args([
            "-c",
            &no_hooks,
            "-c",
            "hook.reference-transaction.enabled=false",
            "-c",
            "hook.post-index-change.enabled=false",
            "-c",
            "hook.post-merge.enabled=false",
            "-c",
            "hook.post-checkout.enabled=false",
        ]);
    Ok(GitCommand {
        command,
        _program: program_guard,
        _system: system_guard,
    })
}

pub(super) fn capture_bounded(
    git: Git<'_>,
    command: &mut Command,
    stdout_limit: usize,
) -> io::Result<Output> {
    git.check_cancelled()?;
    let started = Instant::now();
    let mut child = spawn_job_std(
        command
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped()),
    )
    .map_err(|_| blocked("system Git could not run"))?;
    let capture_error = || blocked("cannot capture local Git output");
    let mut stdout = Some(child.stdout.take().ok_or_else(capture_error)?);
    let mut stderr = Some(child.stderr.take().ok_or_else(capture_error)?);
    let mut output = Vec::new();
    let mut errors = Vec::new();
    loop {
        git.check_cancelled()?;
        let elapsed = started.elapsed();
        if elapsed >= git.timeout {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "managed Git command timed out",
            ));
        }
        let drained_stdout = drain(&mut stdout, &mut output, stdout_limit)?;
        let drained_stderr = drain(&mut stderr, &mut errors, GIT_STDERR_LIMIT)?;
        if stdout.is_none()
            && stderr.is_none()
            && let Some(status) = child
                .try_wait()
                .map_err(|_| blocked("cannot wait for local Git"))?
        {
            return Ok(Output {
                status,
                stdout: output,
                stderr: errors,
            });
        }
        if !drained_stdout && !drained_stderr {
            thread::sleep(Duration::from_millis(GIT_POLL_MS as u64).min(git.timeout - elapsed));
        }
    }
}

fn drain(
    pipe: &mut Option<impl Read + AsRawHandle>,
    output: &mut Vec<u8>,
    limit: usize,
) -> io::Result<bool> {
    let Some(reader) = pipe else {
        return Ok(false);
    };
    let Some(available) =
        pipe_available(reader).map_err(|_| blocked("cannot read local Git output"))?
    else {
        *pipe = None;
        return Ok(false);
    };
    if available == 0 {
        return Ok(false);
    }
    let mut buffer = [0; 16 * 1024];
    let count = available.min(buffer.len());
    match reader.read(&mut buffer[..count]) {
        Ok(0) => *pipe = None,
        Ok(count) if count <= limit - output.len() => {
            output.extend_from_slice(&buffer[..count]);
            return Ok(true);
        }
        Ok(_) => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "managed Git output limit exceeded",
            ));
        }
        Err(error) if error.kind() == io::ErrorKind::BrokenPipe => *pipe = None,
        Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
        Err(_) => return Err(blocked("cannot read local Git output")),
    }
    Ok(false)
}

#[cfg(test)]
#[path = "windows_tests.rs"]
mod tests;
