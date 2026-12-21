use super::{Error, Options, Path, PathBuf, Result, Value, env, ipc, json};
use std::io::ErrorKind;
use std::process::{Command, Stdio};

mod snapshot;

pub(super) const HELP: &str =
    "Without --repo, --folder or --project-read, use a separate workspace with Agent.md and no linked project. No files from this folder are included.
SAIRN creates Agent.md only in the Agent's worktree when missing. Existing documents and file permissions are preserved.
For Git, use --repo DIR with its main folder. Only committed files are copied. --baseline requires --repo.
For an explicitly approved non-Git folder, use --folder DIR. This takes a one-time local snapshot, not a live sync. Retries reuse the first snapshot.
Review the folder first: hidden, ignored, linked and common secret files are skipped, but other files may contain private data. Limit: 10,000 files, 100 MiB.
Preview without registering: sairn agent workspace [--current-project | --repo DIR | --folder DIR] [--workspace-read | --workspace-full] --json
Preview a live directory instead: sairn agent workspace --project-read DIR --json
Jcode uses device model settings unless --jcode-env-file pins a private file.
Only with the owner's approval, --github-scopes requests integration.github.repository.read and integration.github.pull_request.read in addition to the default scopes (Jcode with a project only). It does not select a repository. Reuse requires the exact same scopes. Use agent access --github-linked OWNER/REPO separately to enable connected reads.
By default, a participant or another Agent can request a reply with request_reply_from set to this connection ID; no additional Topic setup is needed.
Plain @name text does not count. A reply request does not grant file or command access.
Use --json on the original request for error.diagnostic (step, cause, API status/code/reason) and error.request_id when available.
If confirmation fails, check Devices and existing connections before retrying. Do not repeat registration to collect logs.";

pub(super) const REPLY_HELP: &str =
    "Defaults: replyPolicy=automatic and newMessages=topic-policy allow direct messages and explicit Topic @ requests.
newMessages=direct-only excludes Topic replies. replyPolicy=disabled stops all automatic replies.
Changing reply settings does not grant file or command access.";

pub(super) const ACCESS_HELP: &str =
    "On macOS and Windows, agent create requires exactly one owner-authorized file permission. For a separate worktree:
  --workspace-read  Read files without edits. Codex can only inspect bounded committed files.
  --workspace-full  Read and write files in the Agent's own worktree (Jcode on macOS or Windows).
These worktree modes apply only to the owner's requests in a private DM or the bound Topic.
Windows Jcode (Kit 0.3.5+) can run isolated worktree commands on a temporary copy; only read/write can save outputs.
Alternatively, --project-read DIR is both the project and the permission. Do not combine it with --repo, --folder, --current-project, --baseline or either worktree flag.
Preview may omit all permissions to leave the choice pending. Registration never changes an existing Agent's access.";

pub(super) const PROJECT_READ: &str = "Only with explicit owner approval, Jcode reads the selected directory in place, including uncommitted changes and new files. \
No snapshot, commands, writes or Agent.md creation. Git history is off unless separately authorized. \
Admitted Human questions in DMs and all authorized Topics can trigger reads, including questions from other people. \
The model provider may receive private file contents and answers may disclose them to questioners and Topic readers. \
Agent requests cannot use this permission.";

pub(super) const CHANGE_HELP: &str =
    "With the owner's authorization, specify exactly one of --mode, --project-read DIR or --revoke.
For the owner's requests only, --mode workspace-read permits inspection without edits (bounded committed files for Codex);
--mode workspace-full permits reads and writes in the Agent's own worktree (Jcode only).
Preview live access with sairn agent workspace --project-read DIR --json. Confirm the exact directory before changing access.
For Jcode with a linked project only, optionally add --git-history (local Git metadata, not folder snapshots) and at most one GitHub source:
  --github-public OWNER/REPO  Anonymous public reads, without credentials.
  --github-linked OWNER/REPO  Connected reads. Requires existing integration.github.repository.read and integration.github.pull_request.read scopes (agent create --github-scopes). Private data is limited to the owner's DM.
The signed-in owner's access receipt shows the exact OWNER/REPO in github_linked. Global runtime status shows only githubLinked: true for this grant.
Use a literal OWNER/REPO, not a URL. Every access change replaces these grants. Omitted grants are cleared. Do not combine grants with --revoke.
--revoke needs no directory and removes local file and command access without restoring previous access or revoking the cloud grant.
Windows: worktree permissions require Kit 0.3.5+ and Jcode. No recreation required.
Verify the same binding and the expected workspace before and after the change. Never upgrade an old binding automatically.";

pub(super) const BINDING_HELP: &str =
    "Runtime status is global. A slug alone does not establish ownership.
On the same API origin and Daemon, verify the saved Human with sairn auth status --json.
Match one active grant from sairn agent connections --json (all pages) to sairn runtime bindings --json:
id = ConnectionID, device.id = DeviceID, topic_id = TopicID for the intended Topic, AgentID = the local slug.
Only then check agents[].id = AgentID in the output of sairn runtime status --json.
Live project paths are omitted from global status. The signed-in owner can verify them in Devices.
If the match is missing or ambiguous, do not disclose paths or permissions or change access.";

const NO_ACCESS_WIRE: &str = "read-only";

pub(super) fn describe_status(status: &mut Value) {
    if let Some(agents) = status.get_mut("agents").and_then(Value::as_array_mut) {
        for agent in agents {
            if agent["workspaceAccess"] == NO_ACCESS_WIRE {
                agent["workspaceAccess"] = json!("No file access authorized");
            }
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Access {
    Read,
    Full,
    ProjectRead,
}

impl Access {
    fn name(self) -> &'static str {
        match self {
            Self::Read => "workspace-read",
            Self::Full => "workspace-full",
            Self::ProjectRead => "project-read",
        }
    }
}

pub(super) fn change_mode(options: &Options<'_>) -> Result<&'static str> {
    let access = match (
        options.get("mode").copied(),
        options.contains_key("revoke"),
        options.contains_key("project-read"),
    ) {
        (None, true, false) => return Ok(NO_ACCESS_WIRE),
        (Some("workspace-read"), false, false) => Access::Read,
        (Some("workspace-full"), false, false) => Access::Full,
        (None, false, true) => Access::ProjectRead,
        _ => {
            return Err(Error::usage(
                "Choose exactly one: --mode workspace-read, --mode workspace-full, --project-read DIR, or --revoke to remove file access.",
            ));
        }
    };
    Ok(access.name())
}

pub(super) fn repository_access<'args>(options: &Options<'args>) -> ipc::RepositoryAccess<'args> {
    ipc::RepositoryAccess {
        git_history: options.contains_key("git-history"),
        github_public: options.get("github-public").copied(),
        github_linked: options.get("github-linked").copied(),
    }
}

pub(super) enum Project {
    Git(PathBuf),
    Folder(PathBuf),
    Live(PathBuf),
}

impl Project {
    pub(super) fn root(&self) -> &Path {
        match self {
            Self::Git(root) | Self::Folder(root) | Self::Live(root) => root,
        }
    }
}

pub(super) struct Plan {
    pub(super) project: Option<Project>,
    pub(super) harness: &'static str,
    access: Option<Access>,
}

impl Plan {
    pub(super) fn select(options: &Options<'_>) -> Result<Self> {
        let access = match (
            options.contains_key("workspace-read"),
            options.contains_key("workspace-full"),
        ) {
            (false, false) => None,
            (true, false) => Some(Access::Read),
            (false, true) => Some(Access::Full),
            (true, true) => {
                return Err(Error::usage(
                    "Choose --workspace-read or --workspace-full, not both.",
                ));
            }
        };
        let harness = match options.get("harness").copied() {
            None | Some("jcode") => "jcode",
            Some("codex") if cfg!(windows) => {
                return Err(Error::new(
                    2,
                    "agent_harness_unsupported",
                    "Windows Agents support Jcode only. Use --harness jcode or register the Codex Agent on macOS.",
                ));
            }
            Some("codex") => "codex",
            _ => return Err(Error::usage("--harness must be jcode or codex.")),
        };
        if let Some(directory) = options.get("project-read") {
            if access.is_some()
                || ["repo", "folder", "current-project", "baseline"]
                    .into_iter()
                    .any(|option| options.contains_key(option))
            {
                return Err(Error::usage(
                    "Use --project-read DIR instead of --repo, --folder, --current-project, --baseline, --workspace-read or --workspace-full.",
                ));
            }
            return Ok(Self {
                project: Some(Project::Live(live_root(directory, options)?)),
                harness,
                access: Some(Access::ProjectRead),
            });
        }
        if access == Some(Access::Full)
            && (harness != "jcode" || !cfg!(any(target_os = "macos", windows)))
        {
            return Err(Error::new(
                2,
                "workspace_full_unsupported",
                "--workspace-full requires Jcode on macOS or Windows. Codex supports only --workspace-read for bounded committed-file inspection.",
            ));
        }
        let project = select_project(options)?;
        if !matches!(project, Some(Project::Git(_))) && options.contains_key("baseline") {
            return Err(Error::usage(
                "--baseline requires a project selected with --repo.",
            ));
        }
        if options
            .get("baseline")
            .is_some_and(|branch| branch.trim().is_empty())
        {
            return Err(Error::usage("--baseline needs a local branch name."));
        }
        Ok(Self {
            project,
            harness,
            access,
        })
    }

    fn pending_message(&self) -> &'static str {
        if self.harness == "codex" {
            "File permission pending. Codex requires the owner's approval for --workspace-read (bounded committed files only, no edits)."
        } else if !cfg!(any(target_os = "macos", windows)) {
            "File permission pending. Registration requires the owner's approval for --workspace-read (inspection only)."
        } else {
            "File permission pending. Before registering, ask the owner to choose --workspace-read (read only) or --workspace-full (read and write)."
        }
    }

    pub(super) fn for_creation(options: &Options<'_>) -> Result<Self> {
        let plan = Self::select(options)?;
        if plan.access.is_none() {
            return Err(Error::usage(plan.pending_message()));
        }
        Ok(plan)
    }

    pub(super) fn wire_access(&self) -> &'static str {
        self.access.map_or(NO_ACCESS_WIRE, Access::name)
    }

    fn reads_worktree(&self) -> bool {
        matches!(self.access, Some(Access::Read | Access::Full))
    }

    pub(super) fn set_access_options(&self, fields: &mut Value) {
        fields["workspaceRead"] = json!(self.reads_worktree());
        if self.access == Some(Access::Full) {
            fields["workspaceFull"] = json!(true);
        } else if self.access == Some(Access::ProjectRead) {
            fields["projectRead"] = json!(true);
        }
    }

    pub(super) fn summary(&self) -> String {
        let source = match &self.project {
            Some(Project::Git(_)) => {
                "Separate copy of the project's committed files. SAIRN adds Agent.md in this copy only if missing."
            }
            Some(Project::Folder(_)) => {
                "One-time snapshot of the approved folder. No sync or writes to the original. Hidden, ignored, linked and common secret files are excluded; check for other private data before sharing. SAIRN adds Agent.md in this copy only if missing."
            }
            Some(Project::Live(_)) => "Live project, read only.",
            None => {
                "Separate workspace with Agent.md and no linked project. No files from this folder are included."
            }
        };
        let permission = match self.access {
            None => self.pending_message(),
            Some(Access::Read) if self.harness == "codex" => {
                "Codex may inspect bounded committed files only for the owner's requests in a private DM or the bound Topic. It cannot edit them."
            }
            Some(Access::Read) => {
                "The Agent may read files here only for the owner's requests in a private DM or the bound Topic. It cannot edit them."
            }
            Some(Access::Full) => {
                "Jcode tools may read and write files only in this workspace and only for the owner's requests in a private DM or the bound Topic."
            }
            Some(Access::ProjectRead) => PROJECT_READ,
        };
        let commands = if cfg!(windows) && self.reads_worktree() {
            " Commands run in an isolated temporary copy. Saving outputs requires read/write."
        } else {
            ""
        };
        format!("{source} {permission}{commands}")
    }

    pub(super) fn preview(&self) -> Value {
        let mut preview = json!({"preview":true,"workspace_access":self.access.map(Access::name)});
        if self.access.is_none() {
            preview["workspace_access_required"] = json!(true);
        }
        self.describe(&mut preview);
        preview
    }

    pub(super) fn describe(&self, value: &mut Value) {
        value["workspace_summary"] = json!(self.summary());
        value["workspace_mode"] = json!(if self.project.is_some() {
            "project"
        } else {
            "standalone"
        });
        if let Some(project) = &self.project {
            value["project_root"] = json!(project.root());
            value["project_source"] = json!(match project {
                Project::Git(_) => "git",
                Project::Folder(_) => "folder",
                Project::Live(_) => "live",
            });
        }
    }
}

fn inaccessible() -> Error {
    Error::new(
        2,
        "project_unavailable",
        "The project folder is missing or cannot be opened. Check its location and permissions.",
    )
}

fn project_path(directory: &str) -> Result<&Path> {
    if directory.trim().is_empty() {
        return Err(Error::usage("Supply a nonempty project folder."));
    }
    Ok(Path::new(directory))
}

fn project_directory(directory: &Path, home: Option<&Path>) -> Result<PathBuf> {
    let start = directory.canonicalize().map_err(|_| inaccessible())?;
    if !start.is_dir()
        || start
            .to_str()
            .is_none_or(|name| name.chars().any(char::is_control))
    {
        return Err(inaccessible());
    }
    if start.parent().is_none() || home.is_some_and(|path| path.starts_with(&start)) {
        return Err(Error::new(
            2,
            "project_too_broad",
            "A home folder or drive root cannot be used as a project. Choose a specific project directory.",
        ));
    }
    Ok(start)
}

fn config_home() -> Option<PathBuf> {
    env::var_os("AGENT_SOCIAL_CONFIG_DIR")
        .filter(|path| !path.is_empty())
        .map(PathBuf::from)
        .or_else(ipc::config_home)
}

pub(super) fn live_root(directory: &str, options: &Options<'_>) -> Result<PathBuf> {
    if !cfg!(any(target_os = "macos", windows))
        || options
            .get("harness")
            .is_some_and(|harness| *harness != "jcode")
    {
        return Err(Error::new(
            2,
            "project_read_unsupported",
            "--project-read requires Jcode on macOS or Windows. Codex cannot read a live project.",
        ));
    }
    let directory = project_path(directory)?;
    if directory
        .components()
        .any(|part| part == std::path::Component::ParentDir)
    {
        return Err(Error::usage("Supply --project-read DIR without '..'."));
    }
    let absolute = std::path::absolute(directory).map_err(|_| inaccessible())?;
    #[cfg(windows)]
    let _held = ipc::windows::hold_ntfs_dir(&absolute).map_err(|_| inaccessible())?;
    let home = env::home_dir().and_then(|path| path.canonicalize().ok());
    let root = project_directory(&absolute, home.as_deref())?;
    #[cfg(unix)]
    if absolute != root {
        return Err(inaccessible());
    }
    if !ipc::valid_project_root(&root) {
        return Err(Error::usage(
            "Choose a project, not a private data directory.",
        ));
    }
    let runtime = options
        .get("state-dir")
        .map(PathBuf::from)
        .or_else(ipc::state_dir);
    for private in [config_home(), runtime].into_iter().flatten() {
        if let Ok(private) = private.canonicalize()
            && (root.starts_with(&private) || private.starts_with(&root))
        {
            return Err(Error::new(
                2,
                "workspace_storage_overlap",
                "The selected directory overlaps SAIRN's private data. Choose a separate project folder.",
            ));
        }
    }
    Ok(root)
}

fn select_project(options: &Options<'_>) -> Result<Option<Project>> {
    let (directory, discover, folder) = match (
        options.get("repo"),
        options.get("folder"),
        options.contains_key("current-project"),
    ) {
        (None, None, false) => return Ok(None),
        (None, None, true) => (".", true, false),
        (Some(path), None, false) => (*path, false, false),
        (None, Some(path), false) => (*path, true, true),
        _ => {
            return Err(Error::usage(
                "Choose only one project source: --current-project, --repo or --folder.",
            ));
        }
    };
    let home = env::home_dir().and_then(|path| path.canonicalize().ok());
    let start = project_directory(project_path(directory)?, home.as_deref())?;
    for root in start.ancestors() {
        if root.parent().is_none() || home.as_ref().is_some_and(|path| path.starts_with(root)) {
            break;
        }
        match root.join(".git").symlink_metadata() {
            Ok(metadata) if metadata.is_dir() => {
                if folder {
                    return Err(Error::new(
                        2,
                        "folder_in_repository",
                        "This folder belongs to a Git project. Preview it with --current-project and use --repo with the primary folder. No files were imported.",
                    ));
                }
                return Ok(Some(Project::Git(root.to_owned())));
            }
            Ok(_) => {
                return Err(Error::new(
                    2,
                    "project_not_primary",
                    "This folder is a linked checkout or has external Git data. Choose the original project folder instead.",
                ));
            }
            Err(error) if error.kind() == ErrorKind::NotFound && discover => continue,
            Err(error) if error.kind() == ErrorKind::NotFound => break,
            Err(_) => return Err(inaccessible()),
        }
    }
    if discover {
        return Ok(Some(Project::Folder(start)));
    }
    Err(Error::new(
        2,
        "project_not_found",
        "No Git project was found here. Choose its primary folder or, for an approved non-Git snapshot, preview --folder DIR. No files were changed.",
    ))
}

fn storage_error() -> Error {
    Error::new(
        1,
        "workspace_storage_unavailable",
        "SAIRN could not open its private workspace folder. Check folder permissions and available disk space.",
    )
}

fn git_missing() -> Error {
    Error::new(
        1,
        "workspace_git_unavailable",
        "SAIRN needs Git to prepare a separate workspace. Install Git or repair the SAIRN setup, then try again.",
    )
}

#[cfg(unix)]
fn git_program() -> Result<Command> {
    let mut command = Command::new("/usr/bin/git");
    command.env_clear().env("PATH", "/usr/bin:/bin");
    Ok(command)
}

#[cfg(windows)]
fn git_program() -> Result<Command> {
    let git = ["ProgramW6432", "ProgramFiles", "LOCALAPPDATA"]
        .into_iter()
        .filter_map(|key| {
            let mut root = PathBuf::from(env::var_os(key)?);
            if key == "LOCALAPPDATA" {
                root.push("Programs");
            }
            Some(root.join("Git/bin/git.exe"))
        })
        .find(|file| file.is_absolute() && file.is_file())
        .ok_or_else(git_missing)?;
    let system = PathBuf::from(env::var_os("SystemRoot").ok_or_else(git_missing)?);
    let mut command = Command::new(git);
    command
        .env_clear()
        .env("PATH", system.join("System32"))
        .env("SystemRoot", &system)
        .env("WINDIR", &system)
        .env("NoDefaultCurrentDirectoryInExePath", "1");
    Ok(command)
}

fn git_command(repo: &Path) -> Result<Command> {
    let mut command = git_program()?;
    command
        .current_dir(repo)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_NO_LAZY_FETCH", "1")
        .args([
            "--git-dir=.git",
            "--work-tree=.",
            "--no-replace-objects",
            "-c",
            "core.hooksPath=/dev/null",
            "-c",
            "core.fsmonitor=false",
            "-c",
            "protocol.allow=never",
            "-c",
            "maintenance.auto=false",
        ]);
    Ok(command)
}

fn git(repo: &Path, arguments: &[&str], failure: fn() -> Error) -> Result<()> {
    let output = git_command(repo)?
        .args(arguments)
        .output()
        .map_err(|_| git_missing())?;
    if !output.status.success() || !output.stdout.is_empty() {
        return Err(failure());
    }
    Ok(())
}

fn invalid_source() -> Error {
    Error::new(
        1,
        "workspace_baseline_changed",
        "The separate workspace has a missing or changed starting point. It was not replaced. Check the existing Agent before retrying.",
    )
}

pub(super) struct PrivateRepository {
    pub(super) path: PathBuf,
    pub(super) snapshot: Option<(usize, bool)>,
}

pub(super) fn private_repository(
    base: &str,
    owner: &str,
    options: &Options<'_>,
    runtime: &Path,
    folder: Option<&Path>,
) -> Result<PrivateRepository> {
    let config = config_home()
        .filter(|path| path.is_absolute() && path.parent().is_some())
        .ok_or_else(storage_error)?;
    ipc::private_dir(&config, false).map_err(|_| storage_error())?;
    let config = config.canonicalize().map_err(|_| storage_error())?;
    let parent = config.join("agent-repositories");
    let runtime = runtime.canonicalize().map_err(|_| storage_error())?;
    if let Some(folder) = folder {
        snapshot::check_location(folder, &config, &runtime)?;
    }
    if parent.starts_with(&runtime) || runtime.starts_with(&parent) {
        return Err(Error::new(
            2,
            "workspace_storage_overlap",
            "The Agent data folder and the Runtime folder overlap. Choose a separate Runtime folder.",
        ));
    }
    ipc::private_dir(&parent, true).map_err(|_| storage_error())?;
    let key = if folder.is_some() {
        ipc::folder_repo_key
    } else {
        ipc::standalone_repo_key
    };
    let repo = parent.join(key(base, owner, options["topic-id"], options["id"]));
    let mut reused = true;
    match repo.symlink_metadata() {
        Err(error) if error.kind() == ErrorKind::NotFound => {
            let staging = tempfile::Builder::new()
                .prefix("creating-")
                .tempdir_in(&parent)
                .map_err(|_| storage_error())?;
            let source = staging.path().join("source");
            ipc::private_dir(&source, true).map_err(|_| storage_error())?;
            #[cfg(windows)]
            if folder.is_some() {
                ipc::private_dir(&source.join(".git"), true).map_err(|_| storage_error())?;
            }
            git(
                &source,
                &["init", "--quiet", "--template=", "--initial-branch=main"],
                || {
                    Error::new(
                        1,
                        "workspace_init_failed",
                        "Git could not initialize the private folder. Check your Git installation and disk space.",
                    )
                },
            )?;
            let snapshot = folder
                .map(|folder| snapshot::stage(&source, folder, options))
                .transpose()?;
            git(
                &source,
                &[
                    "-c",
                    "user.name=SAIRN",
                    "-c",
                    "user.email=workspace@sairn.invalid",
                    "commit",
                    "--quiet",
                    "--allow-empty",
                    "--no-gpg-sign",
                    "-m",
                    if folder.is_some() {
                        "Start from a SAIRN folder snapshot"
                    } else {
                        "Start a separate SAIRN workspace"
                    },
                ],
                || {
                    Error::new(
                        1,
                        "workspace_commit_failed",
                        "Git could not save the workspace starting point. Check available disk space and retry.",
                    )
                },
            )?;
            if let Some(snapshot) = snapshot {
                snapshot.save(&source)?;
            }
            reused = std::fs::rename(&source, &repo).is_err();
            if reused && !repo.is_dir() {
                return Err(storage_error());
            }
        }
        Err(_) => return Err(storage_error()),
        Ok(_) => {}
    }
    ipc::private_dir(&repo, false).map_err(|_| storage_error())?;
    if !repo
        .join(".git")
        .symlink_metadata()
        .is_ok_and(|info| info.is_dir())
    {
        return Err(invalid_source());
    }
    let snapshot = if let Some(folder) = folder {
        Some((snapshot::verify(&repo, folder)?, reused))
    } else {
        git(
            &repo,
            &["ls-tree", "--name-only", "refs/heads/main"],
            invalid_source,
        )?;
        None
    };
    Ok(PrivateRepository {
        path: repo.canonicalize().map_err(|_| storage_error())?,
        snapshot,
    })
}
