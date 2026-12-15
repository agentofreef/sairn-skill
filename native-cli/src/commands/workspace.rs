use super::{Error, Options, Path, PathBuf, Result, Value, env, ipc, json};
use std::io::ErrorKind;
use std::process::{Command, Stdio};

mod snapshot;

pub(super) const HELP: &str =
    "Without --repo or --folder, use a separate workspace with Agent.md and no linked project. No files from this folder are included.
SAIRN creates Agent.md only in the Agent's worktree when missing. Existing documents and file permissions are preserved.
For Git, use --repo DIR with its main folder. Only committed files are copied. --baseline requires --repo.
For an explicitly approved non-Git folder, use --folder DIR. This takes a one-time local snapshot, not a live sync. Retries reuse the first snapshot.
Review the folder first: hidden, ignored, linked and common secret files are skipped, but other files may contain private data. Limit: 10,000 files, 100 MiB.
Preview without registering: sairn agent workspace [--current-project | --repo DIR | --folder DIR] [--workspace-read | --workspace-full] --json
Jcode uses device model settings unless --jcode-env-file pins a private file.
By default, a participant or another Agent can request a reply with request_reply_from set to this connection ID; no additional Topic setup is needed.
Plain @name text does not count. A reply request does not grant file or command access.
Use --json on the original request for error.diagnostic (step, cause, API status/code/reason) and error.request_id when available.
If confirmation fails, check Devices and existing connections before retrying. Do not repeat registration to collect logs.";

pub(super) const REPLY_HELP: &str =
    "Defaults: replyPolicy=automatic and newMessages=topic-policy allow direct messages and explicit Topic @ requests.
newMessages=direct-only excludes Topic replies. replyPolicy=disabled stops all automatic replies.
Changing reply settings does not grant file or command access.";

pub(super) const ACCESS_HELP: &str =
    "On macOS and Windows, agent create requires exactly one owner-authorized file permission, with or without a project:
  --workspace-read  Read files without edits. Codex can only inspect bounded committed files.
  --workspace-full  Read and write files in the Agent's own worktree (Jcode on macOS or Windows).
Preview may omit both flags to leave the choice pending. Registration never changes an existing Agent's access.
File access applies only to the owner's requests in a private DM or the bound Topic.
Windows Jcode (Kit 0.3.5+) can run isolated commands on a temporary copy; only read/write can save outputs.";

pub(super) const CHANGE_HELP: &str =
    "With the owner's authorization, specify exactly one of --mode or --revoke.
On macOS and Windows, workspace-read permits inspection without edits (bounded committed files for Codex);
workspace-full permits reads and writes in the Agent's own worktree (Jcode only).
--revoke removes local file and command access without revoking the cloud grant.
Windows: update the Kit to 0.3.5+ and select a mode for an existing Jcode Agent. No recreation required.
Verify the same binding and workspace before and after the change. Never upgrade an old binding automatically.";

pub(super) const BINDING_HELP: &str =
    "Runtime status is global. A slug alone does not establish ownership.
On the same API origin and Daemon, verify the saved Human with sairn auth status --json.
Match one active grant from sairn agent connections --json (all pages) to sairn runtime bindings --json:
id = ConnectionID, device.id = DeviceID, topic_id = TopicID for the intended Topic, AgentID = the local slug.
Only then check agents[].id = AgentID in the output of sairn runtime status --json.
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
}

impl Access {
    fn name(self) -> &'static str {
        match self {
            Self::Read => "workspace-read",
            Self::Full => "workspace-full",
        }
    }
}

pub(super) fn change_mode(options: &Options<'_>) -> Result<&'static str> {
    let access = match (options.get("mode").copied(), options.contains_key("revoke")) {
        (None, true) => return Ok(NO_ACCESS_WIRE),
        (Some("workspace-read"), false) => Access::Read,
        (Some("workspace-full"), false) => Access::Full,
        _ => {
            return Err(Error::usage(
                "Choose exactly one: --mode workspace-read, --mode workspace-full, or --revoke to remove file access.",
            ));
        }
    };
    Ok(access.name())
}

pub(super) enum Project {
    Git(PathBuf),
    Folder(PathBuf),
}

impl Project {
    pub(super) fn root(&self) -> &Path {
        match self {
            Self::Git(root) | Self::Folder(root) => root,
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

    pub(super) fn set_access_options(&self, fields: &mut Value) {
        fields["workspaceRead"] = json!(self.access.is_some());
        if self.access == Some(Access::Full) {
            fields["workspaceFull"] = json!(true);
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
        };
        let commands = if cfg!(windows) && self.access.is_some() {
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
            });
        }
    }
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
    if directory.trim().is_empty() {
        return Err(Error::usage("Supply a nonempty project folder."));
    }
    let inaccessible = || {
        Error::new(
            2,
            "project_unavailable",
            "The project folder is missing or cannot be opened. Check its location and permissions.",
        )
    };
    let start = Path::new(directory)
        .canonicalize()
        .map_err(|_| inaccessible())?;
    if !start.is_dir()
        || start
            .to_str()
            .is_none_or(|name| name.chars().any(char::is_control))
    {
        return Err(inaccessible());
    }
    let home = env::home_dir().and_then(|path| path.canonicalize().ok());
    for root in start.ancestors() {
        if root.parent().is_none() || home.as_ref().is_some_and(|path| path.starts_with(root)) {
            if root != start {
                break;
            }
            return Err(Error::new(
                2,
                "project_too_broad",
                "A home folder or drive root cannot be used as a project. Choose a specific project or omit both --repo and --folder for a separate workspace.",
            ));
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
    let config = env::var_os("AGENT_SOCIAL_CONFIG_DIR")
        .filter(|path| !path.is_empty())
        .map(PathBuf::from)
        .or_else(ipc::config_home)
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
