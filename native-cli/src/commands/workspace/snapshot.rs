use super::{Error, Options, Result, git, git_command, invalid_source, ipc, storage_error};
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    process::Stdio,
};

const MAX_FILES: usize = 10_000;
const MAX_BYTES: u64 = 100 * 1024 * 1024;
const MAX_LIST: u64 = 4 * 1024 * 1024;
const STAMP: &str = ".git/sairn-folder-v1.json";

fn unavailable() -> Error {
    Error::new(
        1,
        "folder_snapshot_failed",
        "SAIRN could not read the selected folder consistently. Check file permissions and whether files moved, then retry with the same folder.",
    )
}

fn too_large() -> Error {
    Error::new(
        2,
        "folder_snapshot_too_large",
        "Choose a smaller project folder or exclude generated files with .gitignore. Snapshot limit: 10,000 files, 100 MiB of content and 4 MiB of file names.",
    )
}

pub(super) fn check_location(folder: &Path, config: &Path, runtime: &Path) -> Result<()> {
    #[cfg(windows)]
    let source = ipc::windows::hold_ntfs_dir(folder).map_err(|_| unavailable())?;
    for protected in [config, runtime] {
        #[cfg(windows)]
        let overlaps = {
            let target = ipc::windows::hold_ntfs_dir(protected).map_err(|_| storage_error())?;
            source
                .contains(&target)
                .and_then(|inside| Ok(inside || target.contains(&source)?))
                .map_err(|_| unavailable())?
        };
        #[cfg(unix)]
        let overlaps = folder.starts_with(protected) || protected.starts_with(folder);
        if overlaps {
            return Err(Error::new(
                2,
                "workspace_storage_overlap",
                "The selected folder overlaps SAIRN's private data. Choose a separate project folder; no files were imported.",
            ));
        }
    }
    Ok(())
}

fn candidates(repo: &Path, folder: &Path) -> Result<Vec<u8>> {
    let root = folder.to_str().ok_or_else(unavailable)?;
    #[cfg(windows)]
    let root = root
        .strip_prefix(r"\\?\")
        .unwrap_or(root)
        .replace('\\', "/");
    let mut child = git_command(repo)?
        .arg(format!("--work-tree={root}"))
        .args([
            "ls-files",
            "--others",
            "--exclude-standard",
            "-z",
            "--exclude=.*",
            "--exclude=node_modules/",
            "--exclude=target/",
            "--exclude=dist/",
            "--exclude=build/",
            "--exclude=__pycache__/",
            "--exclude=venv/",
        ])
        .stdout(Stdio::piped())
        .spawn()
        .map_err(|_| unavailable())?;
    let mut bytes = Vec::new();
    let read = child
        .stdout
        .take()
        .unwrap()
        .take(MAX_LIST + 1)
        .read_to_end(&mut bytes);
    let status = child.wait().map_err(|_| unavailable())?;
    if bytes.len() as u64 > MAX_LIST {
        return Err(too_large());
    }
    if read.is_err() || !status.success() {
        return Err(unavailable());
    }
    Ok(bytes)
}

fn excluded(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.split('/').any(|part| {
        part.is_empty()
            || part.starts_with('.')
            || part.contains(['\\', ':'])
            || part.chars().any(char::is_control)
            || matches!(
                part,
                "node_modules"
                    | "target"
                    | "dist"
                    | "build"
                    | "__pycache__"
                    | "venv"
                    | "codex.json"
            )
            || [
                "credentials",
                "secrets",
                "secret",
                "token",
                "id_rsa",
                "id_ed25519",
                "id_ecdsa",
                "id_dsa",
            ]
            .iter()
            .any(|prefix| {
                part == *prefix
                    || part
                        .strip_prefix(prefix)
                        .is_some_and(|rest| rest.starts_with(['.', '-', '_']))
            })
            || part.rsplit_once('.').is_some_and(|(_, ext)| {
                matches!(
                    ext,
                    "env"
                        | "pem"
                        | "key"
                        | "p12"
                        | "pfx"
                        | "jks"
                        | "kdbx"
                        | "token"
                        | "sqlite"
                        | "sqlite3"
                        | "db"
                )
            })
    })
}

#[cfg(unix)]
fn open_regular(path: &Path, info: &fs::Metadata) -> io::Result<Option<File>> {
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
    if info.nlink() != 1 {
        return Ok(None);
    }
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)?;
    let opened = file.metadata()?;
    if !opened.is_file()
        || opened.nlink() != 1
        || opened.dev() != info.dev()
        || opened.ino() != info.ino()
    {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(Some(file))
}

#[cfg(windows)]
fn open_regular(path: &Path, info: &fs::Metadata) -> io::Result<Option<File>> {
    use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
    const HIDDEN_SYSTEM_OR_REPARSE: u32 = 0x2 | 0x4 | 0x400;
    const OPEN_REPARSE_POINT: u32 = 0x0020_0000;
    if info.file_attributes() & HIDDEN_SYSTEM_OR_REPARSE != 0 {
        return Ok(None);
    }
    let _parent = ipc::windows::hold_ntfs_dir(path.parent().ok_or(io::ErrorKind::InvalidInput)?)?;
    let file = OpenOptions::new()
        .read(true)
        .share_mode(1)
        .custom_flags(OPEN_REPARSE_POINT)
        .open(path)?;
    Ok(ipc::windows::same_file(&file, &file).ok().map(|_| file))
}

pub(super) fn stage(repo: &Path, folder: &Path, options: &Options<'_>) -> Result<Snapshot> {
    let protected: Vec<PathBuf> = [
        "jcode-env-file",
        "codex-env-file",
        "token-file",
        "jcode",
        "codex",
    ]
    .iter()
    .filter_map(|key| options.get(key))
    .filter_map(|path| Path::new(path).canonicalize().ok())
    .collect();
    let mut files = 0;
    let mut remaining = MAX_BYTES;
    let listing = candidates(repo, folder)?;
    for raw in listing
        .split(|byte| *byte == 0)
        .filter(|raw| !raw.is_empty())
    {
        let name = std::str::from_utf8(raw).map_err(|_| unavailable())?;
        if excluded(name) {
            continue;
        }
        let relative = Path::new(name);
        let path = folder.join(relative);
        let info = path.symlink_metadata().map_err(|_| unavailable())?;
        if !info.is_file()
            || protected.contains(&path)
            || path.canonicalize().map_err(|_| unavailable())? != path
        {
            continue;
        }
        let Some(input) = open_regular(&path, &info).map_err(|_| unavailable())? else {
            continue;
        };
        if files >= MAX_FILES || info.len() > remaining {
            return Err(too_large());
        }
        let destination = repo.join(relative);
        fs::create_dir_all(destination.parent().unwrap()).map_err(|_| storage_error())?;
        let mut output = File::create_new(&destination).map_err(|_| storage_error())?;
        let copied =
            io::copy(&mut input.take(info.len() + 1), &mut output).map_err(|_| storage_error())?;
        if copied != info.len() {
            return Err(unavailable());
        }
        remaining -= copied;
        files += 1;
    }
    if files == 0 {
        return Err(Error::new(
            2,
            "folder_snapshot_empty",
            "No eligible project files were found. Check the folder and its .gitignore, or choose a separate workspace without --folder. No Agent was registered.",
        ));
    }
    git(repo, &["add", "--all", "--", "."], storage_error)?;
    Ok(Snapshot {
        source: ipc::digest(&folder.to_string_lossy()),
        files,
        commit: String::new(),
    })
}

#[derive(Serialize, Deserialize)]
pub(super) struct Snapshot {
    source: String,
    files: usize,
    commit: String,
}

fn head(repo: &Path) -> Result<String> {
    let output = git_command(repo)?
        .args(["rev-parse", "--verify", "refs/heads/main^{commit}"])
        .output()
        .map_err(|_| invalid_source())?;
    if !output.status.success() {
        return Err(invalid_source());
    }
    String::from_utf8(output.stdout).map_err(|_| invalid_source())
}

impl Snapshot {
    pub(super) fn save(mut self, repo: &Path) -> Result<()> {
        self.commit = head(repo)?;
        let path = repo.join(STAMP);
        #[cfg(unix)]
        let file = {
            use std::os::unix::fs::OpenOptionsExt;
            OpenOptions::new()
                .create_new(true)
                .write(true)
                .mode(0o600)
                .open(path)
        };
        #[cfg(windows)]
        let file = ipc::windows::create_private_file(&path);
        let mut file = file.map_err(|_| storage_error())?;
        serde_json::to_writer(&mut file, &self).map_err(|_| storage_error())?;
        file.flush().map_err(|_| storage_error())
    }
}

pub(super) fn verify(repo: &Path, folder: &Path) -> Result<usize> {
    let stamp = ipc::read_private(&repo.join(STAMP), 1024).map_err(|_| invalid_source())?;
    let saved: Snapshot = serde_json::from_slice(&stamp).map_err(|_| invalid_source())?;
    if saved.source != ipc::digest(&folder.to_string_lossy()) {
        return Err(Error::new(
            2,
            "agent_project_mismatch",
            "This Agent ID already has a snapshot of a different folder. Verify the original folder or use a new ID. Nothing was replaced.",
        ));
    }
    if saved.files == 0 || saved.commit != head(repo)? {
        return Err(invalid_source());
    }
    Ok(saved.files)
}
