use super::{
    CheckedWorkspace, ERROR_ACCESS_DENIED, ERROR_SHARING_VIOLATION, FILE_ATTRIBUTE_REPARSE_POINT,
    FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_READ, WorkspaceAccess, private_json, private_text,
};
use crate::{jcode::chat::private_project_data, worker_worktree::valid_workspace_segment};
use agent_social_local_ipc::windows::{CommandSandbox, HeldNtfsDir, hold_ntfs_dir, same_file};
use agent_social_runtime::llm::FailureCode;
use serde_json::{Value, json};
use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    os::windows::fs::{MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
    sync::Arc,
};

const FILE_LIMIT: u64 = 128 << 10;
const FILE_READ_ATTRIBUTES: u32 = 0x0080;
const ERROR_LOCK_VIOLATION: i32 = 33;
const ERROR_VIRUS_INFECTED: i32 = 225;
const ERROR_VIRUS_DELETED: i32 = 226;
const COPY_LIMIT: u64 = 32 << 20;
const ENTRY_LIMIT: usize = 4096;
const PROJECT_PATH_LIMIT: usize = 1024;
const RESULT_LIMIT: usize = 1 << 20;
const MAX_FOREGROUND_MS: u64 = 30_000;
const INCOMPLETE: &str = "Results are incomplete: some data was unavailable. Do not infer absence.";
const INPUT_UNAVAILABLE: &str = "Results are incomplete: a workspace input was unavailable. The tool did not run. Do not retry this operation. Use agentgrep mode=find for names and read other available files.";
const INPUT_TOO_LARGE: &str = "Results are incomplete: this file exceeds the 128 KiB read limit. Do not retry this file. Read other available files.";
const FIND_ONLY: &str = "Only agentgrep mode=find is available. Use path '.' for names, then read with a relative file_path for text.";

pub(super) struct Workspace {
    pub(super) root: Arc<CheckedWorkspace>,
    pub(super) access: WorkspaceAccess,
    pub(super) scratch: PathBuf,
}

fn denied() -> io::Error {
    io::ErrorKind::PermissionDenied.into()
}

fn safe_segment(name: &str) -> bool {
    valid_workspace_segment(name)
        && !name.contains(['/', '\\'])
        && !name
            .split('~')
            .skip(1)
            .any(|suffix| suffix.starts_with(|ch: char| ch.is_ascii_digit()))
}

fn permitted(name: &str, project: bool) -> bool {
    let lower = name.to_ascii_lowercase();
    (!project || crate::project::permitted(name))
        && !matches!(
            lower.as_str(),
            ".git"
                | ".gitconfig"
                | ".jcode"
                | ".claude"
                | ".claude.json"
                | ".codex"
                | ".agents"
                | ".config"
                | ".mcp.json"
                | "mcp.json"
                | ".envrc"
                | ".ssh"
                | ".npmrc"
                | ".pypirc"
                | ".netrc"
                | "_netrc"
                | ".git-credentials"
                | ".aws"
                | ".azure"
                | ".docker"
                | ".kube"
                | ".gnupg"
                | "auth.json"
                | "credentials"
                | "credentials.json"
                | "credentials.toml"
                | "id_dsa"
                | "id_ecdsa"
                | "id_rsa"
                | "id_ed25519"
        )
        && ![
            ".env", ".pem", ".key", ".p8", ".p12", ".pfx", ".ppk", ".kdbx", ".token",
        ]
        .iter()
        .any(|suffix| lower.ends_with(suffix))
        && !lower.starts_with(".env.")
}

fn relative(path: &str, project: bool) -> Result<Option<PathBuf>, FailureCode> {
    if project && path.len() > PROJECT_PATH_LIMIT {
        return Err(FailureCode::WorkspaceAccessDenied);
    }
    let mut result = PathBuf::new();
    let mut visible = true;
    for (index, segment) in path.split(['/', '\\']).enumerate() {
        if index == 0 && segment == "." {
            continue;
        }
        if !safe_segment(segment) {
            return Err(FailureCode::WorkspaceAccessDenied);
        }
        visible &= permitted(segment, project);
        result.push(segment);
    }
    if !visible && !project {
        return Err(FailureCode::WorkspaceAccessDenied);
    }
    Ok(visible.then_some(result))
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

fn bounded_file(path: &Path) -> io::Result<File> {
    let attributes = OpenOptions::new()
        .access_mode(FILE_READ_ATTRIBUTES)
        .share_mode(FILE_SHARE_READ)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    same_file(&attributes, &attributes)?;
    if attributes.metadata()?.len() > FILE_LIMIT {
        return Err(io::ErrorKind::FileTooLarge.into());
    }
    let file = match regular(path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Err(denied()),
        opened => opened?,
    };
    if !same_file(&attributes, &file)? {
        return Err(denied());
    }
    if file.metadata()?.len() > FILE_LIMIT {
        return Err(io::ErrorKind::FileTooLarge.into());
    }
    Ok(file)
}

fn read_text(file: &Path) -> io::Result<String> {
    let mut text = String::new();
    bounded_file(file)?
        .take(FILE_LIMIT + 1)
        .read_to_string(&mut text)?;
    if text.len() as u64 > FILE_LIMIT {
        return Err(io::ErrorKind::FileTooLarge.into());
    }
    Ok(text)
}

fn write(root: &Path, path: &Path, text: &str, secrets: &[&str]) -> io::Result<()> {
    if text.len() as u64 > FILE_LIMIT {
        return Err(io::ErrorKind::FileTooLarge.into());
    }
    if private_project_data(text, secrets) {
        return Err(denied());
    }
    let (_parent, file) = checked_parent(root, path, true)?;
    match bounded_file(&file) {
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

#[derive(Debug)]
enum Staged {
    Ready,
    Partial,
    Unavailable,
}

fn blocked_input(error: &io::Error) -> bool {
    matches!(
        error.raw_os_error(),
        Some(
            ERROR_ACCESS_DENIED
                | ERROR_SHARING_VIOLATION
                | ERROR_LOCK_VIOLATION
                | ERROR_VIRUS_INFECTED
                | ERROR_VIRUS_DELETED
        )
    )
}

fn stage_file(
    root: &Path,
    copy: &Path,
    path: &Path,
    secrets: &[&str],
    project: bool,
) -> io::Result<Staged> {
    let missing = |error: &io::Error| !project && error.kind() == io::ErrorKind::NotFound;
    let (_parent, source) = match checked_parent(root, path, false) {
        Err(error) if missing(&error) => return Ok(Staged::Ready),
        checked => checked?,
    };
    match read_text(&source) {
        Ok(text) => write(copy, path, &text, secrets).map(|()| Staged::Ready),
        Err(error) if missing(&error) => Ok(Staged::Ready),
        Err(error) if !project && blocked_input(&error) => Ok(Staged::Unavailable),
        Err(error) => Err(error),
    }
}

fn stage_name(source: &Path, target: &Path) -> io::Result<()> {
    let file = OpenOptions::new()
        .access_mode(FILE_READ_ATTRIBUTES)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(source)?;
    same_file(&file, &file)?;
    let name = target
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(denied)?;
    File::create_new(target)?.write_all(name.as_bytes())
}

fn entry_info(
    entry: fs::DirEntry,
    secrets: &[&str],
    project: bool,
) -> io::Result<Option<(String, bool)>> {
    let name = entry.file_name().into_string().map_err(|_| denied())?;
    if !safe_segment(&name) || !permitted(&name, project) || private_text(&name, secrets) {
        return Ok(None);
    }
    let metadata = entry.metadata()?;
    Ok(
        (metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0)
            .then_some((name, metadata.is_dir())),
    )
}

async fn stage_find(
    root: &Path,
    copy: &Path,
    scope: &Path,
    secrets: &[&str],
    project: bool,
) -> io::Result<bool> {
    if !scope.as_os_str().is_empty() {
        let (_parent, source) = checked_parent(root, scope, false)?;
        let metadata = fs::symlink_metadata(&source)?;
        if metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err(denied());
        }
        if metadata.is_file() {
            let target = copy.join(scope);
            fs::create_dir_all(target.parent().ok_or_else(denied)?)?;
            stage_name(&source, &target)?;
            return Ok(false);
        }
    }
    let mut directories = vec![scope.to_owned()];
    let mut remaining = ENTRY_LIMIT;
    let mut incomplete = false;
    while let Some(relative) = directories.pop() {
        let source = root.join(&relative);
        let open = || -> io::Result<_> {
            let held = hold_ntfs_dir(&source)?;
            let entries = source.read_dir()?;
            fs::create_dir_all(copy.join(&relative))?;
            Ok((held, entries))
        };
        let (_held, entries) = match open() {
            Ok(directory) => directory,
            Err(error) if relative == scope => return Err(error),
            Err(_) => {
                incomplete = true;
                continue;
            }
        };
        for entry in entries {
            if remaining == 0 {
                return Ok(true);
            }
            remaining -= 1;
            match entry.and_then(|entry| entry_info(entry, secrets, project)) {
                Ok(Some((name, directory))) => {
                    let child = relative.join(&name);
                    if project && child.as_os_str().len() > PROJECT_PATH_LIMIT {
                        incomplete = true;
                    } else if directory {
                        directories.push(child);
                    } else {
                        incomplete |= stage_name(&source.join(name), &copy.join(child)).is_err();
                    }
                }
                Ok(None) => incomplete |= project,
                Err(_) => incomplete = true,
            }
            tokio::task::yield_now().await;
        }
    }
    Ok(incomplete)
}

fn entries(directory: &Path, secrets: &[&str]) -> io::Result<Vec<(String, bool)>> {
    let mut result = Vec::new();
    for (index, entry) in directory.read_dir()?.enumerate() {
        if index >= ENTRY_LIMIT {
            return Err(io::ErrorKind::FileTooLarge.into());
        }
        if let Some(info) = entry_info(entry?, secrets, false)? {
            result.push(info);
        }
    }
    result.sort_unstable();
    Ok(result)
}

async fn copy_inputs(root: &Path, copy: &Path, secrets: &[&str]) -> io::Result<Staged> {
    let mut directories = vec![PathBuf::new()];
    let mut remaining = COPY_LIMIT;
    let mut count = 0;
    while let Some(relative) = directories.pop() {
        let source = root.join(&relative);
        let _held = hold_ntfs_dir(&source)?;
        for (name, directory) in entries(&source, secrets)? {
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
                let loaded = regular(&source.join(name))
                    .and_then(|file| file.take(remaining + 1).read_to_end(&mut input));
                if let Err(error) = loaded {
                    if error.kind() == io::ErrorKind::NotFound || blocked_input(&error) {
                        return Ok(Staged::Unavailable);
                    }
                    return Err(error);
                }
                remaining = remaining
                    .checked_sub(input.len() as u64)
                    .ok_or(io::ErrorKind::FileTooLarge)?;
                if !private_project_data(&String::from_utf8_lossy(&input), secrets) {
                    File::create_new(target)?.write_all(&input)?;
                }
            }
            tokio::task::yield_now().await;
        }
    }
    Ok(Staged::Ready)
}

#[derive(Debug, Eq, PartialEq)]
enum Stage {
    Empty,
    Unavailable(&'static str),
    File(PathBuf),
    Find(PathBuf),
    Tree,
}

fn staging(frame: &Value, access: WorkspaceAccess) -> Result<Stage, FailureCode> {
    if access == WorkspaceAccess::None || frame["type"] != "call" || frame["working_dir"] != "." {
        return Err(FailureCode::WorkspaceAccessDenied);
    }
    let input = &frame["input"];
    let name = frame["name"].as_str();
    let project = matches!(access, WorkspaceAccess::ProjectRead(_));
    if project && !matches!(name, Some("read" | "agentgrep")) {
        return Err(FailureCode::WorkspaceAccessDenied);
    }
    if (project || matches!(name, Some("bash" | "agentgrep")))
        && (input["run_in_background"] == true
            || input["timeout"]
                .as_u64()
                .is_some_and(|millis| millis > MAX_FOREGROUND_MS))
    {
        return Err(FailureCode::WorkspaceAccessDenied);
    }
    let mut stage = Stage::Tree;
    let paths: &[&str] = match name {
        Some("write") if access != WorkspaceAccess::Full => {
            return Err(FailureCode::WorkspaceAccessDenied);
        }
        Some("read" | "write") => {
            let Some(file) = input["file_path"]
                .as_str()
                .filter(|file| !file.trim().is_empty())
            else {
                return Ok(Stage::Empty);
            };
            let Some(path) = relative(file, project)? else {
                return Ok(Stage::Unavailable(INCOMPLETE));
            };
            if path.file_name().is_none() {
                return Err(FailureCode::WorkspaceAccessDenied);
            }
            return Ok(Stage::File(path));
        }
        Some("agentgrep") => {
            if input["mode"] == "outline" && input["file"].is_null() && input["file_path"].is_null()
            {
                for fallback in [&input["query"], &input["pattern"], &input["terms"][0]] {
                    if let Some(file) = fallback.as_str() {
                        relative(file, project)?;
                    }
                }
            }
            &["path", "file", "file_path"]
        }
        Some("bash") => {
            if let Some(command) = input["command"]
                .as_str()
                .filter(|command| !command.trim().is_empty())
            {
                if command.len() > 8000 || command.contains(['\0', '\r', '\n']) {
                    return Err(FailureCode::WorkspaceAccessDenied);
                }
            } else {
                stage = Stage::Empty;
            }
            &["workdir", "working_dir", "cwd", "directory"]
        }
        _ => return Err(FailureCode::ToolNameInvalid),
    };
    let mut scope = None;
    for &key in paths {
        if let Some(path) = input[key].as_str() {
            if let Some(path) = relative(path.strip_suffix(['/', '\\']).unwrap_or(path), project)? {
                scope.get_or_insert(path);
            } else {
                stage = Stage::Unavailable(INCOMPLETE);
            }
        } else if !input[key].is_null() {
            stage = if project {
                Stage::Unavailable(INCOMPLETE)
            } else {
                Stage::Empty
            };
        }
    }
    if name == Some("agentgrep") {
        if project && input["mode"] != "find" {
            return Ok(Stage::Unavailable(FIND_ONLY));
        }
        if input["mode"] == "find" && stage == Stage::Tree {
            return Ok(Stage::Find(scope.unwrap_or_default()));
        }
    }
    Ok(stage)
}

fn checked_result(
    raw: &[u8],
    id: &Value,
    secrets: &[&str],
    incomplete: bool,
) -> Result<Value, FailureCode> {
    if raw.len() > RESULT_LIMIT {
        return Err(FailureCode::JcodeExecutionFailed);
    }
    let mut result: Value =
        serde_json::from_slice(raw).map_err(|_| FailureCode::JcodeExecutionFailed)?;
    if result["type"] != "result"
        || !id.is_u64()
        || &result["id"] != id
        || result["metadata"]["background"] == true
        || result["metadata"]["timeout_promoted"] == true
        || result
            .get("images")
            .is_some_and(|images| !images.as_array().is_some_and(Vec::is_empty))
        || result
            .get("output")
            .is_some_and(|output| !output.is_string())
        || !(result["error"].is_string()
            || (result["error"].is_null() && result["output"].is_string()))
        || private_json(&result, secrets)
    {
        return Err(FailureCode::JcodeExecutionFailed);
    }
    if incomplete {
        let field = if result["error"].is_string() {
            "error"
        } else {
            "output"
        };
        let text = result[field]
            .as_str()
            .ok_or(FailureCode::JcodeExecutionFailed)?;
        result[field] = json!(format!("{INCOMPLETE}\n{text}"));
    }
    Ok(result)
}

impl Workspace {
    pub(super) async fn execute(
        &self,
        frame: &Value,
        binary: &Path,
        secrets: &[&str],
    ) -> Result<Value, FailureCode> {
        let stage = staging(frame, self.access)?;
        if private_json(frame, secrets) {
            return Err(FailureCode::WorkspaceAccessDenied);
        }
        let root = &self.root.path;
        if let WorkspaceAccess::ProjectRead(identity) = self.access
            && (self.root.directory.identity() != identity
                || !hold_ntfs_dir(root).is_ok_and(|current| current.identity() == identity))
        {
            return Err(FailureCode::WorkspaceAccessDenied);
        }
        let unavailable =
            |message: &str| Ok(json!({"type":"result","id":frame["id"],"error":message}));
        if let Stage::Unavailable(message) = stage {
            return unavailable(message);
        }
        let sandbox =
            CommandSandbox::new(&self.scratch).map_err(|_| FailureCode::LocalStateInvalid)?;
        let project = matches!(self.access, WorkspaceAccess::ProjectRead(_));
        let staged = match &stage {
            Stage::Empty => Ok(Staged::Ready),
            Stage::File(file) => stage_file(root, sandbox.path(), file, secrets, project),
            Stage::Find(scope) => stage_find(root, sandbox.path(), scope, secrets, project)
                .await
                .map(|partial| {
                    if partial {
                        Staged::Partial
                    } else {
                        Staged::Ready
                    }
                }),
            Stage::Tree if !project => copy_inputs(root, sandbox.path(), secrets).await,
            Stage::Tree | Stage::Unavailable(_) => return Err(FailureCode::WorkspaceAccessDenied),
        };
        let incomplete = match staged {
            Ok(Staged::Ready) => false,
            Ok(Staged::Partial) => true,
            Ok(Staged::Unavailable) if frame["name"] == "write" => {
                return Err(FailureCode::WorkspaceAccessDenied);
            }
            Ok(Staged::Unavailable) => return unavailable(INPUT_UNAVAILABLE),
            Err(error) => {
                let message = match error.kind() {
                    io::ErrorKind::FileTooLarge if matches!(stage, Stage::File(_)) => {
                        INPUT_TOO_LARGE
                    }
                    _ if project || matches!(stage, Stage::Find(_)) => INCOMPLETE,
                    io::ErrorKind::InvalidData => "Expected a UTF-8 text file.",
                    io::ErrorKind::FileTooLarge => "Workspace input exceeds the sandbox limit.",
                    _ => return Err(FailureCode::WorkspaceAccessDenied),
                };
                return unavailable(message);
            }
        };
        let request = serde_json::to_vec(frame).map_err(|_| FailureCode::ToolCallInvalid)?;
        let raw = sandbox
            .jcode(binary, &request)
            .await
            .map_err(|_| FailureCode::JcodeExecutionFailed)?;
        let result = checked_result(&raw, &frame["id"], secrets, incomplete)?;
        if frame["name"] == "write" && result["error"].is_null() {
            let Stage::File(file) = &stage else {
                return Err(FailureCode::JcodeExecutionFailed);
            };
            let (_parent, staged_file) = checked_parent(sandbox.path(), file, false)
                .map_err(|_| FailureCode::WorkspaceAccessDenied)?;
            let content =
                read_text(&staged_file).map_err(|_| FailureCode::WorkspaceAccessDenied)?;
            if frame["input"]["content"].as_str() != Some(content.as_str()) {
                return Err(FailureCode::JcodeExecutionFailed);
            }
            write(root, file, &content, secrets).map_err(|_| FailureCode::WorkspaceAccessDenied)?;
        }
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use FailureCode::WorkspaceAccessDenied;

    fn call(name: &str, input: Value) -> Value {
        json!({"type":"call", "id":7, "working_dir":".", "name":name, "input":input})
    }

    #[test]
    fn project_discovery_never_requests_file_bodies_or_commands() {
        let project = WorkspaceAccess::ProjectRead((1, 2));
        for access in [project, WorkspaceAccess::Read, WorkspaceAccess::Full] {
            let find = |input| staging(&call("agentgrep", input), access);
            for input in [
                json!({"mode":"find","path":"."}),
                json!({"mode":"find","query":"readme"}),
            ] {
                assert_eq!(find(input), Ok(Stage::Find(PathBuf::new())));
            }
            for key in ["path", "file", "file_path"] {
                assert_eq!(
                    find(json!({"mode":"find",key:"./src/"})),
                    Ok(Stage::Find("src".into()))
                );
            }
        }
        let policy = |name, input| staging(&call(name, input), project);
        assert_eq!(
            policy("read", json!({"file_path":"./README.md"})),
            Ok(Stage::File("README.md".into()))
        );
        for name in ["bash", "write", "edit", "apply_patch", "shell"] {
            assert_eq!(policy(name, json!({})), Err(WorkspaceAccessDenied));
        }
        for path in [
            "..",
            "../file",
            ".env/../file",
            "C:/root",
            r"\\host\share",
            "GIT~1",
            "file:stream",
            "NUL.txt",
        ] {
            assert_eq!(
                policy("read", json!({"file_path":path})),
                Err(WorkspaceAccessDenied)
            );
            for mode in ["grep", "find"] {
                assert_eq!(
                    policy("agentgrep", json!({"mode":mode,"path":path})),
                    Err(WorkspaceAccessDenied)
                );
            }
        }
    }

    #[tokio::test]
    async fn project_checks_each_call_and_returns_safe_errors_without_execution() -> io::Result<()>
    {
        let root = tempfile::tempdir()?;
        let other = tempfile::tempdir()?;
        let checked = CheckedWorkspace::open(root.path()).unwrap();
        let access = WorkspaceAccess::ProjectRead(checked.directory.identity());
        let mut workspace = Workspace {
            root: Arc::new(checked),
            access,
            scratch: root.path().join("unused"),
        };
        let binary = Path::new("unused");
        for mode in [
            Value::Null,
            json!("grep"),
            json!("outline"),
            json!("trace"),
            json!("smart"),
        ] {
            let request = call("agentgrep", json!({"mode":mode,"path":"."}));
            let result = workspace.execute(&request, binary, &[]).await.unwrap();
            assert_eq!(result, json!({"type":"result","id":7,"error":FIND_ONLY}));
        }
        for path in [
            ".env",
            "src/secret.yaml",
            "data.sqlite",
            ".jcode/config",
            "token.txt",
        ] {
            let request = call("read", json!({"file_path":path}));
            let result = workspace.execute(&request, binary, &[]).await.unwrap();
            assert_eq!(result, json!({"type":"result","id":7,"error":INCOMPLETE}));
            assert_eq!(
                staging(
                    &call("agentgrep", json!({"mode":"find","path":path})),
                    access
                ),
                Ok(Stage::Unavailable(INCOMPLETE))
            );
        }
        let request = call("read", json!({"file_path":"file.txt"}));
        workspace.access = WorkspaceAccess::ProjectRead(hold_ntfs_dir(other.path())?.identity());
        assert_eq!(
            workspace.execute(&request, binary, &[]).await,
            Err(WorkspaceAccessDenied)
        );
        workspace.access = access;
        Arc::get_mut(&mut workspace.root).unwrap().path = other.path().to_owned();
        assert_eq!(
            workspace.execute(&request, binary, &[]).await,
            Err(WorkspaceAccessDenied)
        );
        Ok(())
    }

    fn locked_oversized_text(path: &Path) -> io::Result<File> {
        fs::write(path, vec![b'a'; FILE_LIMIT as usize + 1])?;
        let lock = OpenOptions::new().read(true).share_mode(0).open(path)?;
        assert_eq!(
            File::open(path).unwrap_err().raw_os_error(),
            Some(ERROR_SHARING_VIOLATION)
        );
        Ok(lock)
    }

    #[test]
    fn single_file_limit_rejects_locked_text_before_content_access() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let path = Path::new("large.txt");
        let source = root.path().join(path);
        let _lock = locked_oversized_text(&source)?;
        let other = Path::new("notes.txt");
        fs::write(root.path().join(other), "available")?;
        for project in [true, false] {
            let copy = tempfile::tempdir()?;
            let error = stage_file(root.path(), copy.path(), path, &[], project).unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::FileTooLarge);
            assert_eq!(copy.path().read_dir()?.count(), 0);
            stage_file(root.path(), copy.path(), other, &[], project)?;
            assert_eq!(fs::read(copy.path().join(other))?, b"available");
        }
        assert_eq!(
            read_text(&source).unwrap_err().kind(),
            io::ErrorKind::FileTooLarge
        );
        Ok(())
    }

    #[test]
    fn single_file_limit_accepts_an_authorized_script_at_the_limit() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let script = "echo ok\n".repeat(16 * 1024);
        assert_eq!(script.len() as u64, FILE_LIMIT);
        fs::write(root.path().join("example.ps1"), &script)?;
        for project in [true, false] {
            let copy = tempfile::tempdir()?;
            let path = relative("example.ps1", project).unwrap().unwrap();
            let staged = stage_file(root.path(), copy.path(), &path, &[], project)?;
            assert!(matches!(staged, Staged::Ready));
            assert_eq!(fs::read_to_string(copy.path().join(path))?, script);
        }
        Ok(())
    }

    #[test]
    fn single_file_limit_does_not_disclose_the_size_of_a_hard_link() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let outside = tempfile::tempdir()?;
        let owner = outside.path().join("owner.txt");
        let path = Path::new("alias.txt");
        fs::write(&owner, vec![b'a'; FILE_LIMIT as usize + 1])?;
        fs::hard_link(&owner, root.path().join(path))?;
        let _lock = OpenOptions::new().read(true).share_mode(0).open(&owner)?;
        for project in [true, false] {
            let copy = tempfile::tempdir()?;
            let error = stage_file(root.path(), copy.path(), path, &[], project).unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
            assert_eq!(copy.path().read_dir()?.count(), 0);
        }
        Ok(())
    }

    #[tokio::test]
    async fn single_file_limit_keeps_locked_names_available_to_find() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let path = Path::new("large.txt");
        let _lock = locked_oversized_text(&root.path().join(path))?;
        for project in [true, false] {
            for scope in [Path::new(""), path] {
                let copy = tempfile::tempdir()?;
                assert!(!stage_find(root.path(), copy.path(), scope, &[], project).await?);
                assert_eq!(fs::read(copy.path().join(path))?, b"large.txt");
            }
        }
        Ok(())
    }

    #[tokio::test]
    async fn single_file_limit_tells_jcode_to_skip_only_the_oversized_input() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let scratch = tempfile::tempdir()?;
        let parent = scratch.path().join("private");
        agent_social_local_ipc::private_dir(&parent, true)?;
        let _lock = locked_oversized_text(&root.path().join("large.txt"))?;
        let checked = Arc::new(CheckedWorkspace::open(root.path()).unwrap());
        let project = WorkspaceAccess::ProjectRead(checked.directory.identity());
        let request = call("read", json!({"file_path":"large.txt"}));
        let binary = Path::new("must-not-run");
        for access in [project, WorkspaceAccess::Read, WorkspaceAccess::Full] {
            let workspace = Workspace {
                root: Arc::clone(&checked),
                access,
                scratch: parent.clone(),
            };
            let result = workspace.execute(&request, binary, &[]).await.unwrap();
            assert_eq!(result["id"], request["id"]);
            let message = result["error"].as_str().unwrap();
            assert!(message.contains("128 KiB"), "{message}");
            assert!(message.contains("Do not retry"), "{message}");
            assert!(message.contains("other available files"), "{message}");
            if access == WorkspaceAccess::Full {
                let write = call(
                    "write",
                    json!({"file_path":"large.txt","content":"replacement"}),
                );
                let result = workspace.execute(&write, binary, &[]).await.unwrap();
                assert_eq!(result["error"], INPUT_TOO_LARGE);
                assert_eq!(
                    fs::metadata(root.path().join("large.txt"))?.len(),
                    FILE_LIMIT + 1
                );
            }
        }
        Ok(())
    }

    #[tokio::test]
    async fn blocked_worktree_input_stops_only_the_affected_read_tool() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let scratch = tempfile::tempdir()?;
        let parent = scratch.path().join("private");
        agent_social_local_ipc::private_dir(&parent, true)?;
        let path = root.path().join("locked.txt");
        fs::write(&path, "locked body")?;
        let lock = OpenOptions::new().read(true).share_mode(0).open(&path)?;
        let mut workspace = Workspace {
            root: Arc::new(CheckedWorkspace::open(root.path()).unwrap()),
            access: WorkspaceAccess::Read,
            scratch: parent,
        };
        let binary = Path::new("must-not-run");
        for access in [WorkspaceAccess::Read, WorkspaceAccess::Full] {
            workspace.access = access;
            for request in [
                call("read", json!({"file_path":"locked.txt"})),
                call(
                    "agentgrep",
                    json!({"mode":"grep","query":"text","path":"."}),
                ),
                call("bash", json!({"command":"dir"})),
            ] {
                let result = workspace.execute(&request, binary, &[]).await.unwrap();
                assert_eq!(
                    result,
                    json!({"type":"result","id":7,"error":INPUT_UNAVAILABLE})
                );
            }
        }
        let write = call(
            "write",
            json!({"file_path":"locked.txt","content":"replacement"}),
        );
        assert_eq!(
            workspace.execute(&write, binary, &[]).await,
            Err(WorkspaceAccessDenied)
        );
        drop(lock);
        assert_eq!(fs::read(&path)?, b"locked body");
        let read = call("read", json!({"file_path":"locked.txt"}));
        assert_eq!(
            workspace.execute(&read, binary, &["locked body"]).await,
            Err(WorkspaceAccessDenied)
        );
        Ok(())
    }

    #[test]
    fn a_blocked_parent_guard_is_not_a_blocked_input_file() -> io::Result<()> {
        const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
        let root = tempfile::tempdir()?;
        let copy = tempfile::tempdir()?;
        let directory = root.path().join("subdir");
        fs::create_dir(&directory)?;
        fs::write(directory.join("notes.txt"), "example")?;
        let _lock = OpenOptions::new()
            .read(true)
            .share_mode(0)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
            .open(&directory)?;
        let path = Path::new("subdir/notes.txt");
        let error = checked_parent(root.path(), path, false).unwrap_err();
        assert_eq!(error.raw_os_error(), Some(ERROR_SHARING_VIOLATION));
        assert!(stage_file(root.path(), copy.path(), path, &[], false).is_err());
        assert!(!copy.path().join(path).exists());
        Ok(())
    }

    #[tokio::test]
    async fn losing_an_enumerated_file_invalidates_the_copy() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let copy = tempfile::tempdir()?;
        fs::write(root.path().join("first.txt"), "first")?;
        let second = root.path().join("second.txt");
        fs::write(&second, "second")?;
        let (result, removed) = tokio::join!(
            biased;
            copy_inputs(root.path(), copy.path(), &[]),
            async {
                assert!(copy.path().join("first.txt").is_file());
                fs::remove_file(second)
            }
        );
        removed?;
        assert!(matches!(result?, Staged::Unavailable));
        Ok(())
    }

    #[test]
    fn only_windows_input_blocks_are_recoverable() {
        for code in [5, 32, 33, 225, 226] {
            assert!(blocked_input(&io::Error::from_raw_os_error(code)));
        }
        assert!(!blocked_input(&denied()));
        assert!(!blocked_input(&io::Error::from_raw_os_error(87)));
    }

    #[tokio::test]
    async fn escaped_credentials_never_reach_staged_files() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let copy = tempfile::tempdir()?;
        let path = Path::new("settings.json");
        let secrets = &["fixture-private"];
        let escaped = r#"{"nested":[{"value":"fixture\u002dprivate"}]}"#;
        assert!(!private_text(escaped, secrets));
        fs::write(root.path().join(path), escaped)?;
        for project in [true, false] {
            let error = stage_file(root.path(), copy.path(), path, secrets, project).unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
            assert!(!copy.path().join(path).exists());
        }
        copy_inputs(root.path(), copy.path(), secrets).await?;
        assert_eq!(copy.path().read_dir()?.count(), 0);
        Ok(())
    }

    #[tokio::test]
    async fn only_filtered_entries_are_not_an_empty_live_project() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let copy = tempfile::tempdir()?;
        let scope = Path::new("");
        assert!(!stage_find(root.path(), copy.path(), scope, &[], true).await?);
        fs::write(root.path().join(".env"), "private")?;
        fs::create_dir(root.path().join(".ssh"))?;
        assert!(stage_find(root.path(), copy.path(), scope, &[], true).await?);
        assert!(!stage_find(root.path(), copy.path(), scope, &[], false).await?);
        assert_eq!(copy.path().read_dir()?.count(), 0);
        Ok(())
    }

    #[tokio::test]
    async fn find_path_limit_applies_only_to_live_projects() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let directory = PathBuf::from_iter(["d".repeat(204).as_str(); 5]);
        let file = directory.join("notes.md");
        assert!(file.as_os_str().len() > PROJECT_PATH_LIMIT);
        fs::create_dir_all(root.path().join(directory))?;
        fs::write(root.path().join(&file), "body")?;
        for project in [true, false] {
            let copy = tempfile::tempdir()?;
            let incomplete =
                stage_find(root.path(), copy.path(), Path::new(""), &[], project).await?;
            assert_eq!(incomplete, project);
            assert_eq!(copy.path().join(&file).is_file(), !project);
        }
        Ok(())
    }

    #[tokio::test]
    async fn find_stages_only_names_and_keeps_usable_entries_after_a_failure() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let source = root.path();
        let outside = tempfile::tempdir()?;
        let secrets = &["fixture-private"];
        fs::create_dir(source.join("src"))?;
        fs::write(source.join("src/current.txt"), "initial")?;
        fs::write(source.join("README.md"), "private project body")?;
        fs::write(source.join("secret.yaml"), "private")?;
        fs::write(source.join(".env"), "private")?;
        fs::write(source.join("fixture-private.txt"), "private")?;
        fs::write(source.join("ordinary.txt"), secrets[0])?;
        File::create(source.join("large.bin"))?.set_len(COPY_LIMIT + 1)?;
        fs::write(outside.path().join("outside"), "private")?;
        fs::hard_link(outside.path().join("outside"), source.join("alias"))?;
        for project in [true, false] {
            let copy = tempfile::tempdir()?;
            assert!(stage_find(source, copy.path(), Path::new(""), secrets, project).await?);
            for name in ["README.md", "src/current.txt", "ordinary.txt", "large.bin"] {
                assert_eq!(
                    fs::read_to_string(copy.path().join(name))?,
                    Path::new(name).file_name().unwrap().to_str().unwrap()
                );
            }
            for name in ["alias", ".env", "fixture-private.txt"] {
                assert!(!copy.path().join(name).exists());
            }
            assert_eq!(copy.path().join("secret.yaml").exists(), !project);
        }
        let copy = tempfile::tempdir()?;
        assert!(!stage_find(source, copy.path(), Path::new("src"), secrets, true).await?);
        assert_eq!(copy.path().read_dir()?.count(), 1);
        let path = Path::new("src/current.txt");
        assert_eq!(fs::read_to_string(copy.path().join(path))?, "current.txt");
        for contents in ["initial", "edited"] {
            fs::write(source.join(path), contents)?;
            let copy = tempfile::tempdir()?;
            stage_file(source, copy.path(), path, secrets, true)?;
            assert_eq!(fs::read_to_string(copy.path().join(path))?, contents);
        }
        for name in ["missing", "alias", "ordinary.txt", "large.bin"] {
            assert!(stage_file(source, copy.path(), Path::new(name), secrets, true).is_err());
            assert!(!copy.path().join(name).exists());
        }
        Ok(())
    }

    #[test]
    fn malformed_arguments_get_no_files_or_extra_access() {
        for (name, key) in [
            ("read", "file_path"),
            ("write", "file_path"),
            ("bash", "command"),
        ] {
            for input in [
                json!({}),
                json!({key:null}),
                json!({key:42}),
                json!({key:["text"]}),
                json!({key:""}),
            ] {
                assert_eq!(
                    staging(&call(name, input), WorkspaceAccess::Full),
                    Ok(Stage::Empty)
                );
            }
        }
        assert_eq!(
            staging(&call("read", json!({})), WorkspaceAccess::None),
            Err(WorkspaceAccessDenied)
        );
        assert_eq!(
            staging(&call("write", json!({})), WorkspaceAccess::Read),
            Err(WorkspaceAccessDenied)
        );
        assert_eq!(
            staging(
                &call("bash", json!({"workdir":".."})),
                WorkspaceAccess::Read
            ),
            Err(WorkspaceAccessDenied)
        );
    }

    #[test]
    fn foreground_only_even_after_background_rewrite_or_with_malformed_command() {
        for name in ["bash", "agentgrep"] {
            let policy = |input| staging(&call(name, input), WorkspaceAccess::Read);
            for input in [
                json!({"run_in_background":true}),
                json!({"command":42,"run_in_background":true}),
                json!({"command":"dir","run_in_background":false,"timeout":600_000}),
                json!({"command":42,"timeout":30_001}),
                json!({"timeout":600_000}),
            ] {
                assert_eq!(policy(input), Err(WorkspaceAccessDenied), "{name}");
            }
            assert_eq!(
                policy(json!({"command":"dir","run_in_background":false,"timeout":30_000})),
                Ok(Stage::Tree)
            );
        }
    }

    #[test]
    fn paths_accept_local_dot_prefixes_but_reject_escapes_and_private_inputs() {
        let policy = |name, input| staging(&call(name, input), WorkspaceAccess::Read);
        assert_eq!(
            policy("read", json!({"file_path":"./README.md"})),
            Ok(Stage::File("README.md".into()))
        );
        for path in [".", "./", "./README.md", "./src/", r".\src\"] {
            assert_eq!(policy("agentgrep", json!({"path":path})), Ok(Stage::Tree));
        }
        for path in [
            "../escape",
            r".\..\escape",
            "/",
            "//host/share",
            r"C:\escape",
            r"\root",
            "file:stream",
            "NUL.txt",
            "GIT~1",
            "dir./file",
            "./.GiT/config",
            ".env.dev",
            ".ssh/id_rsa",
            ".Jcode/config",
            ".claude/hooks",
            ".mcp.json",
        ] {
            for frame in [
                call("read", json!({"file_path":path})),
                call("write", json!({"file_path":path})),
                call("agentgrep", json!({"path":path})),
                call("agentgrep", json!({"file_path":path})),
                call("agentgrep", json!({"mode":"outline", "query":path})),
                call("bash", json!({"command":"dir", "workdir":path})),
            ] {
                assert_eq!(
                    staging(&frame, WorkspaceAccess::Full),
                    Err(WorkspaceAccessDenied),
                    "{frame}"
                );
            }
        }
    }

    #[test]
    fn partial_find_warns_in_the_field_jcode_delivers() {
        for field in ["output", "error"] {
            let response = json!({"type":"result", "id":7, "output":"", field:"native"});
            let raw = serde_json::to_vec(&response).unwrap();
            let result = checked_result(&raw, &json!(7), &[], true).unwrap();
            assert_eq!(result[field], format!("{INCOMPLETE}\nnative"));
        }
    }

    #[test]
    fn native_errors_survive_but_untrusted_results_fail_closed() {
        let check = |result: Value| {
            checked_result(
                &serde_json::to_vec(&result).unwrap(),
                &json!(7),
                &["private-fixture"],
                false,
            )
        };
        let error = json!({"type":"result", "id":7, "error":"missing file_path"});
        assert_eq!(check(error.clone()), Ok(error));
        let valid = json!({
            "type":"result", "id":7, "output":"ok", "images":[],
            "metadata":{"background":false, "timeout_promoted":false}
        });
        assert_eq!(check(valid.clone()), Ok(valid.clone()));
        for (field, value) in [
            ("type", json!("call")),
            ("id", json!(8)),
            ("images", json!([{}])),
            ("metadata", json!({"background":true})),
            ("metadata", json!({"timeout_promoted":true})),
            ("metadata", json!({"data":"private-fixture"})),
        ] {
            let mut invalid = valid.clone();
            invalid[field] = value;
            assert_eq!(check(invalid), Err(FailureCode::JcodeExecutionFailed));
        }
    }

    #[tokio::test]
    async fn staging_limits_files_and_filters_startup_and_credentials() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let copy = tempfile::tempdir()?;
        let secrets = &["private-fixture"];
        for name in ["one", "two", ".env", ".mcp.json"] {
            fs::write(root.path().join(name), "text")?;
        }
        fs::create_dir(root.path().join(".jcode"))?;
        fs::write(root.path().join("secret"), secrets[0])?;
        let stage =
            |name: &str| stage_file(root.path(), copy.path(), Path::new(name), secrets, false);
        stage("missing")?;
        stage("one")?;
        assert_eq!(fs::read(copy.path().join("one"))?, b"text");
        assert_eq!(copy.path().read_dir()?.count(), 1);
        assert!(stage("secret").is_err());
        File::create(root.path().join("large"))?.set_len(FILE_LIMIT + 1)?;
        assert_eq!(
            stage("large").unwrap_err().kind(),
            io::ErrorKind::FileTooLarge
        );
        fs::remove_file(root.path().join("large"))?;
        fs::remove_file(copy.path().join("one"))?;
        copy_inputs(root.path(), copy.path(), secrets).await?;
        assert_eq!(copy.path().read_dir()?.count(), 2);
        assert!(copy.path().join("one").is_file() && copy.path().join("two").is_file());
        Ok(())
    }

    #[tokio::test]
    async fn hardlinks_and_junctions_cannot_be_staged_or_replaced() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path().join("work");
        let copy = temp.path().join("copy");
        let outside = temp.path().join("outside");
        fs::create_dir(&root)?;
        fs::create_dir(&copy)?;
        fs::create_dir(&outside)?;
        let owner = outside.join("owner.txt");
        fs::write(&owner, "unchanged")?;
        let blocked = |file: &str| {
            let path = Path::new(file);
            assert!(stage_file(&root, &copy, path, &[], false).is_err());
            assert!(write(&root, path, "changed", &[]).is_err());
        };
        fs::hard_link(&owner, root.join("linked.txt"))?;
        blocked("linked.txt");
        assert!(copy_inputs(&root, &copy, &[]).await.is_err());
        fs::remove_file(root.join("linked.txt"))?;
        let cmd = PathBuf::from(std::env::var_os("SystemRoot").unwrap()).join(r"System32\cmd.exe");
        let result = std::process::Command::new(cmd)
            .current_dir(&root)
            .args(["/d", "/c", "mklink", "/j", "junction", r"..\outside"])
            .output()?;
        assert!(result.status.success(), "{result:?}");
        assert_eq!(
            root.join("junction").canonicalize()?,
            outside.canonicalize()?
        );
        blocked("junction/owner.txt");
        assert!(
            stage_find(&root, &copy, Path::new("junction"), &[], true)
                .await
                .is_err()
        );
        assert!(stage_find(&root, &copy, Path::new(""), &[], true).await?);
        assert!(!stage_find(&root, &copy, Path::new(""), &[], false).await?);
        copy_inputs(&root, &copy, &[]).await?;
        assert_eq!(copy.read_dir()?.count(), 0);
        assert_eq!(fs::read(owner)?, b"unchanged");
        fs::remove_dir(root.join("junction"))?;
        Ok(())
    }
}
