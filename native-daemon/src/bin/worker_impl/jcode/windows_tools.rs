use super::{
    CheckedWorkspace, FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_READ, WorkspaceAccess, private_text,
};
use crate::{jcode::workspace_tools::Action, worker_worktree::valid_workspace_segment};
use agent_social_local_ipc::windows::{CommandSandbox, HeldNtfsDir, hold_ntfs_dir, same_file};
use agent_social_runtime::llm::FailureCode;
use serde_json::{Value, json};
use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    os::windows::fs::OpenOptionsExt,
    path::{Path, PathBuf},
    sync::Arc,
};

const FILE_LIMIT: u64 = 128 << 10;
const COPY_LIMIT: u64 = 32 << 20;
const ENTRY_LIMIT: usize = 4096;

pub(super) struct Workspace {
    pub(super) root: Arc<CheckedWorkspace>,
    pub(super) access: WorkspaceAccess,
    pub(super) scratch: PathBuf,
}

fn denied() -> io::Error {
    io::ErrorKind::PermissionDenied.into()
}

fn permitted(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    valid_workspace_segment(name)
        && !name.contains(['/', '\\'])
        && !lower
            .split_once('~')
            .is_some_and(|(_, suffix)| suffix.starts_with(|ch: char| ch.is_ascii_digit()))
        && !matches!(
            lower.as_str(),
            ".git"
                | ".ssh"
                | ".npmrc"
                | ".netrc"
                | "_netrc"
                | ".git-credentials"
                | ".aws"
                | ".gnupg"
                | "id_rsa"
                | "id_ed25519"
        )
        && ![".env", ".pem", ".key", ".p12", ".pfx", ".token"]
            .iter()
            .any(|suffix| lower.ends_with(suffix))
        && !lower.starts_with(".env.")
}

fn relative(path: &str) -> io::Result<PathBuf> {
    if path == "." {
        return Ok(PathBuf::new());
    }
    let mut result = PathBuf::new();
    for segment in path.split(['/', '\\']) {
        if !permitted(segment) {
            return Err(denied());
        }
        result.push(segment);
    }
    Ok(result)
}

fn regular(path: &Path) -> io::Result<File> {
    let file = OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    same_file(&file, &file)?;
    Ok(file)
}

fn checked_parent(root: &Path, path: &Path, create: bool) -> io::Result<(HeldNtfsDir, PathBuf)> {
    let mut target = root.to_owned();
    let mut guard = hold_ntfs_dir(root)?;
    for part in path.parent().ok_or_else(denied)? {
        target.push(part);
        if create {
            match fs::create_dir(&target) {
                Ok(()) => (),
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => (),
                Err(error) => return Err(error),
            }
        }
        guard = hold_ntfs_dir(&target)?;
    }
    target.push(path.file_name().ok_or_else(denied)?);
    Ok((guard, target))
}

fn checked_file(root: &Path, path: &Path) -> io::Result<(HeldNtfsDir, File)> {
    let (parent, file) = checked_parent(root, path, false)?;
    Ok((parent, regular(&file)?))
}

fn read(root: &Path, path: &Path) -> io::Result<String> {
    let (_parent, file) = checked_file(root, path)?;
    let mut text = String::new();
    file.take(FILE_LIMIT + 1).read_to_string(&mut text)?;
    if text.len() as u64 > FILE_LIMIT {
        return Err(io::ErrorKind::FileTooLarge.into());
    }
    Ok(text)
}

fn write(root: &Path, path: &Path, text: &str, secrets: &[&str]) -> io::Result<()> {
    if text.len() as u64 > FILE_LIMIT {
        return Err(io::ErrorKind::FileTooLarge.into());
    }
    if private_text(text, secrets) {
        return Err(denied());
    }
    let (_parent, file) = checked_parent(root, path, true)?;
    match regular(&file) {
        Ok(_) => (),
        Err(error) if error.kind() == io::ErrorKind::NotFound => (),
        Err(error) => return Err(error),
    }
    let mut temporary = tempfile::NamedTempFile::new_in(file.parent().ok_or_else(denied)?)?;
    temporary.write_all(text.as_bytes())?;
    temporary.as_file().sync_all()?;
    temporary.persist(&file).map_err(|error| error.error)?;
    Ok(())
}

fn checked_entries(directory: &Path) -> io::Result<(HeldNtfsDir, fs::ReadDir)> {
    let held = hold_ntfs_dir(directory)?;
    Ok((held, directory.read_dir()?))
}

fn entries(directory: &Path) -> io::Result<Vec<(String, bool)>> {
    let (_held, entries) = checked_entries(directory)?;
    let mut result = Vec::new();
    for (index, entry) in entries.enumerate() {
        if index >= ENTRY_LIMIT {
            return Err(io::ErrorKind::FileTooLarge.into());
        }
        let entry = entry?;
        let name = entry.file_name().into_string().map_err(|_| denied())?;
        if !permitted(&name) {
            continue;
        }
        let kind = entry.file_type()?;
        if !kind.is_symlink() && (kind.is_file() || kind.is_dir()) {
            result.push((name, kind.is_dir()));
        }
    }
    result.sort_unstable();
    Ok(result)
}

async fn copy_inputs(root: &Path, copy: &Path, secrets: &[&str]) -> io::Result<()> {
    let mut directories = vec![PathBuf::new()];
    let mut remaining = COPY_LIMIT;
    let mut count = 0;
    while let Some(relative) = directories.pop() {
        let source = root.join(&relative);
        let _held = hold_ntfs_dir(&source)?;
        for (name, directory) in entries(&source)? {
            count += 1;
            if count > ENTRY_LIMIT {
                return Err(io::ErrorKind::FileTooLarge.into());
            }
            let child = relative.join(&name);
            let target = copy.join(&child);
            if directory {
                fs::create_dir(target)?;
                directories.push(child);
            } else {
                let mut input = Vec::new();
                regular(&source.join(name))?
                    .take(remaining + 1)
                    .read_to_end(&mut input)?;
                remaining = remaining
                    .checked_sub(input.len() as u64)
                    .ok_or(io::ErrorKind::FileTooLarge)?;
                if !private_text(&String::from_utf8_lossy(&input), secrets) {
                    File::create_new(target)?.write_all(&input)?;
                }
            }
            tokio::task::yield_now().await;
        }
    }
    Ok(())
}

impl Workspace {
    pub(super) fn check_batch(&self, actions: &[(String, Action)]) -> Result<(), FailureCode> {
        if actions.len() < 2 {
            return Ok(());
        }
        let root = &self.root.path;
        for (_, action) in actions {
            if !action.authorized(self.access) {
                return Err(FailureCode::WorkspaceAccessDenied);
            }
            let checked = match action {
                Action::ReadFile { path } => {
                    relative(path).and_then(|file| checked_file(root, &file).map(drop))
                }
                Action::ListFiles { path } => {
                    relative(path).and_then(|dir| checked_entries(&root.join(dir)).map(drop))
                }
                _ => return Err(FailureCode::ToolBatchUnsupported),
            };
            if let Err(error) = checked
                && error.kind() != io::ErrorKind::NotFound
            {
                return Err(FailureCode::WorkspaceAccessDenied);
            }
        }
        Ok(())
    }

    pub(super) async fn invoke(
        &self,
        action: Action,
        secrets: &[&str],
    ) -> Result<Value, FailureCode> {
        match self.apply(action, secrets).await {
            Ok(value) => Ok(value),
            Err(error) if error.kind() == io::ErrorKind::PermissionDenied => {
                Err(FailureCode::WorkspaceAccessDenied)
            }
            Err(error) => Ok(json!({"error":match error.kind() {
                io::ErrorKind::NotFound => "Workspace path or requested command output not found.",
                io::ErrorKind::InvalidData => "Expected a UTF-8 text file.",
                io::ErrorKind::FileTooLarge => "Workspace input or output too large. Select a smaller directory or file.",
                io::ErrorKind::TimedOut => "Command timed out. No output was saved.",
                _ => "Windows could not complete this isolated operation.",
            },"os_code":error.raw_os_error()})),
        }
    }

    async fn apply(&self, action: Action, secrets: &[&str]) -> io::Result<Value> {
        if !action.authorized(self.access) {
            return Err(denied());
        }
        let root = &self.root.path;
        match action {
            Action::ListFiles { path } => {
                let items = entries(&root.join(relative(&path)?))?;
                let names = items
                    .into_iter()
                    .map(|(name, directory)| if directory { format!("{name}/") } else { name })
                    .collect::<Vec<_>>();
                Ok(json!({"entries":names}))
            }
            Action::ReadFile { path } => Ok(json!({"text":read(root, &relative(&path)?)?})),
            Action::WriteFile { path, content } => {
                write(root, &relative(&path)?, &content, secrets)?;
                Ok(json!({"saved":path,"bytes":content.len()}))
            }
            Action::RunCli {
                command,
                directory,
                output,
            } => {
                let directory = relative(directory.as_deref().unwrap_or("."))?;
                let output = output.as_deref().map(relative).transpose()?;
                let source = root.join(&directory);
                let _held = hold_ntfs_dir(&source)?;
                let sandbox = CommandSandbox::new(&self.scratch)?;
                copy_inputs(&source, sandbox.path(), secrets).await?;
                let (code, text) = sandbox.run(&command).await?;
                let mut result = json!({"exit_code":code,"output":text,"saved":null});
                if code == 0
                    && let Some(path) = output
                {
                    let content = read(sandbox.path(), &path)?;
                    write(&source, &path, &content, secrets)?;
                    result["saved"] = json!(directory.join(path));
                }
                Ok(result)
            }
        }
    }
}
