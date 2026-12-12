use super::{Error, Options, Path, PathBuf, Result, Value, env, ipc, json};
use std::io::ErrorKind;
use std::process::{Command, Stdio};

pub(super) const HELP: &str =
    "Without --repo, use a separate, empty workspace. No files from this folder are included.
For a specific project, use --repo DIR with its main Git folder. Only committed files are copied.
The Agent uses conversation context only unless you explicitly grant --workspace-read.
Preview without registering: sairn agent workspace [--current-project | --repo DIR] --json
Jcode uses device model settings unless --jcode-env-file pins a private file.
Windows supports Jcode with conversations only. Codex and project reading require macOS.";

pub(super) struct Plan {
    pub(super) project: Option<PathBuf>,
    read: bool,
}

impl Plan {
    pub(super) fn select(options: &Options<'_>) -> Result<Self> {
        let project = match (options.get("repo"), options.contains_key("current-project")) {
            (Some(_), true) => {
                return Err(Error::usage(
                    "Choose --current-project or --repo, not both.",
                ));
            }
            (Some(directory), false) => {
                if directory.trim().is_empty() {
                    return Err(Error::usage("--repo needs a project folder."));
                }
                Some(project_root(Path::new(directory), false)?)
            }
            (None, true) => Some(project_root(Path::new("."), true)?),
            (None, false) => None,
        };
        let read = options.contains_key("workspace-read");
        if project.is_none() && (read || options.contains_key("baseline")) {
            return Err(Error::usage(
                "Choose the project with --repo before requesting file access or a branch. For a separate workspace, omit --workspace-read and --baseline.",
            ));
        }
        if options
            .get("baseline")
            .is_some_and(|branch| branch.trim().is_empty())
        {
            return Err(Error::usage("--baseline needs a local branch name."));
        }
        if cfg!(windows) && read {
            return Err(Error::new(
                2,
                "workspace_read_unsupported",
                "Windows Agents currently use conversations only. Omit --workspace-read to continue without file access.",
            ));
        }
        Ok(Self { project, read })
    }

    pub(super) fn summary(&self) -> &'static str {
        match (&self.project, self.read) {
            (None, _) => {
                "Separate workspace. No files from this folder are included. The Agent uses conversations only."
            }
            (Some(_), false) => {
                "Separate copy of the project's committed files. The Agent uses conversations only and cannot read the files."
            }
            (Some(_), true) => {
                "Separate copy of the project's committed files. The Agent may read them for authorized requests, but cannot edit them."
            }
        }
    }

    pub(super) fn describe(&self, value: &mut Value) {
        value["workspace_summary"] = json!(self.summary());
        value["workspace_mode"] = json!(if self.project.is_some() {
            "project"
        } else {
            "standalone"
        });
        value["workspace_access"] = json!(if self.read {
            "workspace-read"
        } else {
            "read-only"
        });
        if let Some(root) = &self.project {
            value["project_root"] = json!(root);
        }
    }
}

fn project_root(directory: &Path, discover: bool) -> Result<PathBuf> {
    let inaccessible = || {
        Error::new(
            2,
            "project_unavailable",
            "The project folder is missing or cannot be opened. Check its location and permissions.",
        )
    };
    let start = directory.canonicalize().map_err(|_| inaccessible())?;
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
                "A home folder or drive root cannot be used as a project. Choose a specific project or omit --repo for a separate workspace.",
            ));
        }
        match root.join(".git").symlink_metadata() {
            Ok(metadata) if metadata.is_dir() => return Ok(root.to_owned()),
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
    Err(Error::new(
        2,
        "project_not_found",
        "No Git project was found here. Choose the project's main folder or omit --repo to start separately. No files were changed.",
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

fn git(repo: &Path, arguments: &[&str], failure: fn() -> Error) -> Result<()> {
    let output = git_program()?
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
        ])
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

pub(super) fn standalone(
    base: &str,
    owner: &str,
    topic: &str,
    slug: &str,
    runtime: &Path,
) -> Result<PathBuf> {
    let config = env::var_os("AGENT_SOCIAL_CONFIG_DIR")
        .filter(|path| !path.is_empty())
        .map(PathBuf::from)
        .or_else(ipc::config_home)
        .filter(|path| path.is_absolute() && path.parent().is_some())
        .ok_or_else(storage_error)?;
    ipc::private_dir(&config, false).map_err(|_| storage_error())?;
    let parent = config
        .canonicalize()
        .map_err(|_| storage_error())?
        .join("agent-repositories");
    let runtime = runtime.canonicalize().map_err(|_| storage_error())?;
    if parent.starts_with(&runtime) || runtime.starts_with(&parent) {
        return Err(Error::new(
            2,
            "workspace_storage_overlap",
            "The Agent data folder and the Runtime folder overlap. Choose a separate Runtime folder.",
        ));
    }
    ipc::private_dir(&parent, true).map_err(|_| storage_error())?;
    let key = ipc::digest(&format!("{base}\0{owner}\0{topic}\0{slug}"));
    let repo = parent.join(&key[..32]);
    match repo.symlink_metadata() {
        Err(error) if error.kind() == ErrorKind::NotFound => {
            let staging = tempfile::Builder::new()
                .prefix("creating-")
                .tempdir_in(&parent)
                .map_err(|_| storage_error())?;
            let source = staging.path().join("source");
            ipc::private_dir(&source, true).map_err(|_| storage_error())?;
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
                    "Start a separate SAIRN workspace",
                ],
                || {
                    Error::new(
                        1,
                        "workspace_commit_failed",
                        "Git could not save the empty starting point. Check available disk space and retry.",
                    )
                },
            )?;
            if std::fs::rename(&source, &repo).is_err() && !repo.is_dir() {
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
    git(
        &repo,
        &["ls-tree", "--name-only", "refs/heads/main"],
        invalid_source,
    )?;
    repo.canonicalize().map_err(|_| storage_error())
}
