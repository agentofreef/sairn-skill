use super::{
    CheckedWorkspace, FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_READ,
    WorkspaceAccess, private_json, private_text,
};
use crate::worker_worktree::valid_workspace_segment;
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
const COPY_LIMIT: u64 = 32 << 20;
const ENTRY_LIMIT: usize = 4096;
const RESULT_LIMIT: usize = 1 << 20;
const MAX_FOREGROUND_MS: u64 = 30_000;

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

fn relative(path: &str) -> Result<PathBuf, FailureCode> {
    let mut result = PathBuf::new();
    for (index, segment) in path.split(['/', '\\']).enumerate() {
        if index == 0 && segment == "." {
            continue;
        }
        if !permitted(segment) {
            return Err(FailureCode::WorkspaceAccessDenied);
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

fn read(root: &Path, path: &Path) -> io::Result<String> {
    let (_parent, file) = checked_parent(root, path, false)?;
    let mut text = String::new();
    regular(&file)?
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

fn stage_file(root: &Path, copy: &Path, path: &Path, secrets: &[&str]) -> io::Result<()> {
    match read(root, path) {
        Ok(text) => write(copy, path, &text, secrets),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

fn entries(directory: &Path, secrets: &[&str]) -> io::Result<Vec<(String, bool)>> {
    let mut result = Vec::new();
    for (index, entry) in directory.read_dir()?.enumerate() {
        if index >= ENTRY_LIMIT {
            return Err(io::ErrorKind::FileTooLarge.into());
        }
        let entry = entry?;
        let name = entry.file_name().into_string().map_err(|_| denied())?;
        if !permitted(&name) || private_text(&name, secrets) {
            continue;
        }
        let metadata = entry.metadata()?;
        if metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0 {
            result.push((name, metadata.is_dir()));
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

#[derive(Debug, Eq, PartialEq)]
enum Stage {
    Empty,
    File(PathBuf),
    Tree,
}

fn staging(frame: &Value, access: WorkspaceAccess) -> Result<Stage, FailureCode> {
    if access == WorkspaceAccess::None || frame["type"] != "call" || frame["working_dir"] != "." {
        return Err(FailureCode::WorkspaceAccessDenied);
    }
    let input = &frame["input"];
    let name = frame["name"].as_str();
    if matches!(name, Some("bash" | "agentgrep"))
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
            let path = relative(file)?;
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
                        relative(file)?;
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
    for &key in paths {
        if let Some(path) = input[key].as_str() {
            relative(path.strip_suffix(['/', '\\']).unwrap_or(path))?;
        } else if !input[key].is_null() {
            stage = Stage::Empty;
        }
    }
    Ok(stage)
}

fn checked_result(raw: &[u8], id: &Value, secrets: &[&str]) -> Result<Value, FailureCode> {
    if raw.len() > RESULT_LIMIT {
        return Err(FailureCode::JcodeExecutionFailed);
    }
    let result: Value =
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
        let sandbox =
            CommandSandbox::new(&self.scratch).map_err(|_| FailureCode::LocalStateInvalid)?;
        let staged = match &stage {
            Stage::Empty => Ok(()),
            Stage::File(file) => stage_file(root, sandbox.path(), file, secrets),
            Stage::Tree => copy_inputs(root, sandbox.path(), secrets).await,
        };
        if let Err(error) = staged {
            let message = match error.kind() {
                io::ErrorKind::InvalidData => "Expected a UTF-8 text file.",
                io::ErrorKind::FileTooLarge => "Workspace input exceeds the sandbox limit.",
                _ => return Err(FailureCode::WorkspaceAccessDenied),
            };
            return Ok(json!({"type":"result","id":frame["id"],"error":message}));
        }
        let request = serde_json::to_vec(frame).map_err(|_| FailureCode::ToolCallInvalid)?;
        let raw = sandbox
            .jcode(binary, &request)
            .await
            .map_err(|_| FailureCode::JcodeExecutionFailed)?;
        let result = checked_result(&raw, &frame["id"], secrets)?;
        if frame["name"] == "write" && result["error"].is_null() {
            let Stage::File(file) = &stage else {
                return Err(FailureCode::JcodeExecutionFailed);
            };
            let content =
                read(sandbox.path(), file).map_err(|_| FailureCode::WorkspaceAccessDenied)?;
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
        json!({"type":"call", "working_dir":".", "name":name, "input":input})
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
    fn native_errors_survive_but_untrusted_results_fail_closed() {
        let check = |result: Value| {
            checked_result(
                &serde_json::to_vec(&result).unwrap(),
                &json!(7),
                &["private-fixture"],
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
        let stage = |name: &str| stage_file(root.path(), copy.path(), Path::new(name), secrets);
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
            assert!(stage_file(&root, &copy, path, &[]).is_err());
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
        copy_inputs(&root, &copy, &[]).await?;
        assert_eq!(copy.read_dir()?.count(), 0);
        assert_eq!(fs::read(owner)?, b"unchanged");
        fs::remove_dir(root.join("junction"))?;
        Ok(())
    }
}
