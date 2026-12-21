use agent_social_runtime::EnrollmentRejection;
use std::{
    fs, io,
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

#[cfg(unix)]
use std::{
    ffi::OsStr,
    fs::{DirBuilder, File, Metadata, OpenOptions},
    io::Read,
    os::{
        fd::{AsRawFd, RawFd},
        unix::{
            ffi::OsStrExt,
            fs::{DirBuilderExt, MetadataExt, OpenOptionsExt},
            process::CommandExt,
        },
    },
    path::Component,
    process::Child,
    time::Instant,
};

#[path = "worker_worktree/guide.rs"]
pub(crate) mod guide;
#[path = "worker_worktree/history.rs"]
mod history;
pub(crate) use history::{contains_credentials, recent_history};
#[cfg(test)]
#[path = "worker_worktree/history_tests.rs"]
pub(crate) mod history_tests;
#[cfg(windows)]
#[path = "worker_worktree/windows.rs"]
mod windows;
#[cfg(windows)]
pub(crate) use windows::valid_segment as valid_workspace_segment;
#[cfg(windows)]
use windows::{
    Directory, GitCommand, SnapshotStore, canonical_directory, directory, directory_identity,
    git_absolute_path, git_path_arg, open_snapshot_store, regular_file, snapshot_command,
    snapshot_store_identity,
};
#[cfg(unix)]
type Directory = Metadata;
#[cfg(unix)]
type SnapshotStore = File;
#[cfg(unix)]
type GitCommand = Command;

const GIT_TIMEOUT: Duration = Duration::from_secs(5);
const GIT_POLL_MS: u128 = 10;
const GIT_STDOUT_LIMIT: usize = 32 * 1024 * 1024;
const GIT_STDERR_LIMIT: usize = 1024 * 1024;
const LOCAL_GIT: Git<'static> = Git {
    timeout: GIT_TIMEOUT,
    cancelled: None,
};
#[cfg(all(unix, test))]
const SYNC_GIT: Git<'static> = LOCAL_GIT;

#[derive(Clone, Copy)]
struct Git<'cancel> {
    timeout: Duration,
    cancelled: Option<&'cancel AtomicBool>,
}

#[derive(Default)]
pub(crate) struct CancelGitOnDrop(Arc<AtomicBool>);

impl CancelGitOnDrop {
    pub(crate) fn flag(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.0)
    }
}

impl Drop for CancelGitOnDrop {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Release);
    }
}

#[derive(Debug)]
pub(crate) struct SyncedCheckout {
    pub(crate) base: String,
    pub(crate) snapshot: Option<GitSnapshot>,
}

#[derive(Clone, Debug)]
pub(crate) struct GitSnapshot {
    checkout: PathBuf,
    identity: (u64, u64),
    store: Arc<SnapshotStore>,
    commit: String,
}

impl GitSnapshot {
    pub(crate) fn matches(&self, path: &Path, identity: Option<(u64, u64)>) -> bool {
        self.checkout == path && identity == Some(self.identity)
    }

    pub(crate) fn read(&self, path: &str, limit: usize, cancelled: &AtomicBool) -> Option<Vec<u8>> {
        if !safe_path(Path::new(path))
            || path.split('/').any(|part| matches!(part, "" | "." | ".."))
            || (cfg!(windows) && path.contains(['\\', ':']))
        {
            return None;
        }
        let git = Git {
            cancelled: Some(cancelled),
            ..LOCAL_GIT
        };
        let run = |args: &[&str], limit| {
            let mut command = snapshot_command(&self.store).ok()?;
            command
                .args(["--bare", "--git-dir=.", "--literal-pathspecs"])
                .args(args);
            git.run_bounded(&mut command, limit).ok()
        };
        let entry = run(
            &["ls-tree", "-z", "--full-tree", &self.commit, "--", path],
            path.len() + 128,
        )?;
        let header = std::str::from_utf8(
            entry
                .strip_suffix(b"\0")?
                .strip_suffix(path.as_bytes())?
                .strip_suffix(b"\t")?,
        )
        .ok()?;
        let object = header
            .strip_prefix("100644 blob ")
            .or_else(|| header.strip_prefix("100755 blob "))?;
        if object.len() != self.commit.len()
            || !valid_oid(object)
            || run(&["cat-file", "-t", object], 16)? != b"blob\n"
        {
            return None;
        }
        run(&["cat-file", "blob", object], limit)
    }
}

#[derive(Debug)]
struct BaselineBlock(EnrollmentRejection, &'static str);

impl std::fmt::Display for BaselineBlock {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "managed worktree operation blocked: {}", self.1)
    }
}

impl std::error::Error for BaselineBlock {}

pub(crate) fn baseline_rejection(error: &io::Error) -> Option<EnrollmentRejection> {
    error
        .get_ref()
        .and_then(|cause| cause.downcast_ref::<BaselineBlock>())
        .map(|block| block.0)
}

fn baseline_block(reason: EnrollmentRejection, detail: &'static str) -> io::Error {
    io::Error::other(BaselineBlock(reason, detail))
}

pub(crate) fn current_baseline(repo: &Path) -> io::Result<String> {
    let repo = canonical_repo(repo)?;
    #[cfg(windows)]
    let _repo_guard = directory(&repo)?;
    let _primary = primary_common_dir(LOCAL_GIT, &repo)?;
    let invalid_head = || {
        baseline_block(
            EnrollmentRejection::BaselineInvalid,
            "source HEAD must be attached to an exact local branch",
        )
    };
    let read_head = || {
        let head = LOCAL_GIT.output(&repo, &["symbolic-ref", "--quiet", "--no-recurse", "HEAD"])?;
        match head.status.code() {
            Some(0) => Ok(head.stdout),
            Some(1) => Err(invalid_head()),
            _ => Err(blocked("cannot read source HEAD")),
        }
    };
    let head = read_head()?;
    let baseline = std::str::from_utf8(one_line(&head))
        .ok()
        .and_then(|reference| reference.strip_prefix("refs/heads/"))
        .filter(|name| !name.is_empty())
        .ok_or_else(invalid_head)?;
    let reference = baseline_reference(LOCAL_GIT, &repo, baseline)?;
    direct_commit(LOCAL_GIT, &repo, &reference)
        .map_err(|error| enrollment_branch_error(&repo, baseline, error))?;
    if read_head()? != head {
        return Err(blocked("source HEAD changed during validation"));
    }
    Ok(baseline.to_owned())
}

pub(crate) fn verify_baseline(repo: &Path, baseline: &str) -> io::Result<()> {
    let repo = canonical_repo(repo)?;
    #[cfg(windows)]
    let _repo_guard = directory(&repo)?;
    let (_primary, _, base) = local_baseline(LOCAL_GIT, &repo, baseline)
        .map_err(|error| enrollment_branch_error(&repo, baseline, error))?;
    guard_baseline(LOCAL_GIT, &repo, &base)
}

fn enrollment_branch_error(repo: &Path, baseline: &str, error: io::Error) -> io::Error {
    if error.kind() != io::ErrorKind::NotFound
        || baseline_rejection(&error) != Some(EnrollmentRejection::BaselineInvalid)
    {
        return error;
    }
    let reference = format!("refs/heads/{baseline}");
    match LOCAL_GIT.output(repo, &["symbolic-ref", "--quiet", "--no-recurse", "HEAD"]) {
        Ok(head) if head.status.success() && one_line(&head.stdout) == reference.as_bytes() => {
            baseline_block(
                EnrollmentRejection::BaselineNoCommit,
                DIRECT_COMMIT_REQUIRED,
            )
        }
        Ok(_) => error,
        Err(failure) => failure,
    }
}

pub(crate) fn prepare(
    repo: &Path,
    baseline: &str,
    checkout: &Path,
    branch: &str,
) -> io::Result<String> {
    let git = LOCAL_GIT;
    let (repo, checkout) = workspace_paths(repo, checkout)?;
    let parent = checkout.parent().ok_or_else(invalid_checkout)?;
    #[cfg(windows)]
    let _repo_guard = directory(&repo)?;
    require_checkout_location(git, &repo, &checkout, baseline, branch)?;
    if checkout
        .file_name()
        .is_some_and(|name| name.as_encoded_bytes().eq_ignore_ascii_case(b".git"))
    {
        return Err(invalid_checkout());
    }
    if !is_absent(&checkout) {
        return Err(blocked("new checkout path must not exist"));
    }
    let parent_info = directory(parent)?;
    #[cfg(windows)]
    let private_parent = windows::private_checkout_parent(parent)?;
    #[cfg(unix)]
    if !safe_parent(&parent_info) {
        return Err(blocked(
            "checkout parent must be owner-controlled or protected by the sticky bit",
        ));
    }
    let (primary, baseline_ref, base) = local_baseline(git, &repo, baseline)?;
    let common = &primary.path;
    let branch_ref = format!("refs/heads/{branch}");
    let admin = common.join("worktrees");
    let _admin_guard = (!is_absent(&admin))
        .then(|| directory(&admin))
        .transpose()?;
    guard_baseline(git, &repo, &base)?;
    verify_registration(git, &repo, &checkout, &branch_ref, None)?;
    require_new_branch(git, &repo, &branch_ref)?;
    if direct_commit(git, &repo, &baseline_ref)? != base {
        return Err(blocked("baseline changed during validation"));
    }
    require_same_parent(git, parent, &parent_info)?;

    #[cfg(unix)]
    DirBuilder::new()
        .mode(0o700)
        .create(&checkout)
        .map_err(|_| blocked("cannot create new managed checkout directory"))?;
    #[cfg(windows)]
    private_parent
        .create_dir(checkout.file_name().ok_or_else(invalid_checkout)?)
        .map_err(|_| blocked("cannot create new managed checkout directory"))?;
    let checkout_info = directory(&checkout)?;
    require_same_parent(git, parent, &parent_info)?;
    let register = || -> io::Result<()> {
        #[cfg(windows)]
        verify_registration(git, &repo, &checkout, &branch_ref, None)?;
        git.run_command(
            git_command(&repo)?
                .args([
                    "worktree",
                    "add",
                    "--quiet",
                    "--no-checkout",
                    "--no-track",
                    "-b",
                    branch,
                    "--",
                ])
                .arg(git_path_arg(&checkout)?)
                .arg(&base),
        )
        .map_err(|error| {
            git_error_context(error, || {
                blocked("system Git could not register the new managed checkout")
            })
        })?;
        Ok(())
    };
    if let Err(error) = register() {
        let expected = directory_identity(&checkout_info);
        drop(checkout_info);
        if directory(&checkout).is_ok_and(|current| directory_identity(&current) == expected) {
            let _ = fs::remove_dir(&checkout);
        }
        return Err(error);
    }
    require_same_parent(git, parent, &parent_info)?;
    let inspect = || inspect_checkout(git, common, &repo, &checkout, &branch_ref, &checkout_info);
    let initial = inspect()?;
    if initial.head != base || !is_absent(&initial.git_dir.join("index")) {
        return Err(blocked("new checkout does not match its approved baseline"));
    }
    guard_git(git, &checkout)?;
    let mut entries = fs::read_dir(&checkout)?;
    if entries
        .next()
        .transpose()?
        .is_none_or(|entry| entry.file_name() != ".git")
        || entries.next().is_some()
    {
        return Err(blocked("new checkout already contains files"));
    }
    git.run(
        &checkout,
        &[
            "read-tree",
            "--prefix=",
            "-u",
            "--no-recurse-submodules",
            &base,
        ],
    )
    .map_err(|error| {
        git_error_context(error, || blocked("cannot populate new managed checkout"))
    })?;
    require_index(&initial.git_dir)?;
    if !initial.matches(&inspect()?) {
        return Err(blocked("checkout changed during creation"));
    }
    require_clean_checkout(git, &checkout)?;
    Ok(base)
}

pub(crate) fn verify_checkout_parent(parent: &Path) -> io::Result<()> {
    require_plain_directory(LOCAL_GIT, parent)
}

pub(crate) enum EnrollmentState {
    Pending,
    Registered,
}

pub(crate) fn verify_enrollment_checkout(
    repo: &Path,
    baseline: &str,
    checkout: &Path,
    branch: &str,
    state: EnrollmentState,
) -> io::Result<()> {
    let git = LOCAL_GIT;
    let (repo, checkout) = workspace_paths(repo, checkout)?;
    #[cfg(windows)]
    let _repo_guard = directory(&repo)?;
    let checkout_info = directory(&checkout)?;
    #[cfg(windows)]
    let _checkout_guard = windows::private_checkout(&checkout)?;
    require_checkout_location(git, &repo, &checkout, baseline, branch)?;
    let (primary, _, base) = local_baseline(git, &repo, baseline)?;
    let branch_ref = format!("refs/heads/{branch}");
    let inspect = || {
        inspect_checkout(
            git,
            &primary.path,
            &repo,
            &checkout,
            &branch_ref,
            &checkout_info,
        )
    };
    let initial = inspect()?;
    require_index(&initial.git_dir)?;
    guard_git(git, &checkout)?;
    if matches!(state, EnrollmentState::Pending) {
        guard_commit(git, &checkout, &initial.head)?;
        require_clean_checkout(git, &checkout)?;
        if !ancestor(git, &checkout, &initial.head, &base)? {
            return Err(invalid_checkout());
        }
    }
    if !initial.matches(&inspect()?) {
        return Err(invalid_checkout());
    }
    Ok(())
}

#[cfg(all(unix, test))]
pub(crate) fn sync(
    repo: &Path,
    baseline: &str,
    checkout: &Path,
    branch: &str,
    previous_base: &str,
) -> io::Result<String> {
    sync_checkout(
        SYNC_GIT,
        repo,
        baseline,
        checkout,
        branch,
        previous_base,
        false,
    )
    .map(|synced| synced.base)
}

pub(crate) fn sync_with_cancel(
    repo: &Path,
    baseline: &str,
    checkout: &Path,
    branch: &str,
    previous_base: &str,
    pin_snapshot: bool,
    cancelled: &AtomicBool,
) -> io::Result<SyncedCheckout> {
    let git = Git {
        cancelled: Some(cancelled),
        ..LOCAL_GIT
    };
    let synced = sync_checkout(
        git,
        repo,
        baseline,
        checkout,
        branch,
        previous_base,
        pin_snapshot,
    )?;
    git.check_cancelled()?;
    Ok(synced)
}

fn sync_checkout(
    git: Git<'_>,
    repo: &Path,
    baseline: &str,
    checkout: &Path,
    branch: &str,
    previous_base: &str,
    pin_snapshot: bool,
) -> io::Result<SyncedCheckout> {
    git.check_cancelled()?;
    let (repo, checkout) = workspace_paths(repo, checkout)?;
    #[cfg(windows)]
    let _repo_guard = directory(&repo)?;
    let checkout_info = directory(&checkout)?;
    if baseline.is_empty() {
        if checkout != repo || !previous_base.is_empty() {
            return Err(blocked("plain workspace must use its registered directory"));
        }
        require_plain_directory(git, &checkout)?;
        if pin_snapshot {
            return Err(blocked(
                "workspace-read requires a committed managed checkout",
            ));
        }
        return Ok(SyncedCheckout {
            base: String::new(),
            snapshot: None,
        });
    }
    #[cfg(windows)]
    let _checkout_guard = windows::private_checkout(&checkout)?;
    require_checkout_location(git, &repo, &checkout, baseline, branch)?;
    let (primary, baseline_ref, base) = local_baseline(git, &repo, baseline)?;
    let common = &primary.path;
    let store = pin_snapshot
        .then(|| open_snapshot_store(common))
        .transpose()?;
    let branch_ref = format!("refs/heads/{branch}");
    let inspect = || inspect_checkout(git, common, &repo, &checkout, &branch_ref, &checkout_info);
    let initial = inspect()?;
    let head = &initial.head;
    require_index(&initial.git_dir)?;
    let synced = |head: &str| -> io::Result<SyncedCheckout> {
        let snapshot = if let Some(store) = store {
            if directory_identity(&directory(common)?) != snapshot_store_identity(&store)? {
                return Err(blocked("Git directory changed during sync"));
            }
            Some(GitSnapshot {
                checkout: checkout.clone(),
                identity: directory_identity(&checkout_info),
                store: Arc::new(store),
                commit: head.to_owned(),
            })
        } else {
            None
        };
        Ok(SyncedCheckout {
            base: base.clone(),
            snapshot,
        })
    };

    if !previous_base.is_empty() {
        if !valid_oid(previous_base) || previous_base.len() != base.len() {
            return Err(blocked("invalid previous baseline"));
        }
        if one_line(&git.run(&checkout, &["cat-file", "-t", previous_base])?) != b"commit"
            || !ancestor(git, &checkout, previous_base, head)?
        {
            return Err(blocked(
                "managed branch no longer contains its previous baseline",
            ));
        }
        if previous_base == base {
            return synced(head);
        }
        if !ancestor(git, &checkout, previous_base, &base)? {
            return Err(blocked("managed baseline moved backward or diverged"));
        }
    }

    guard_git(git, &checkout)?;
    require_clean_checkout(git, &checkout)?;
    if ancestor(git, &checkout, &base, head)? {
        return synced(head);
    }
    if !ancestor(git, &checkout, head, &base)? {
        return Err(blocked("managed branch diverged from its baseline"));
    }
    guard_commit(git, &checkout, &base)?;
    if !initial.matches(&inspect()?) || direct_commit(git, &repo, &baseline_ref)? != base {
        return Err(blocked("checkout or baseline changed during validation"));
    }
    require_index(&initial.git_dir)?;
    guide::fast_forward(git, &checkout, &base, || {
        git.run(
            &checkout,
            &[
                "merge",
                "--quiet",
                "--ff-only",
                "--no-autostash",
                "--no-verify-signatures",
                "--no-overwrite-ignore",
                "--",
                &base,
            ],
        )
        .map(drop)
        .map_err(|error| {
            git_error_context(error, || {
                blocked("fast-forward refused; check ignored files and Git state")
            })
        })
    })?;
    let updated = inspect()?;
    if updated.git_dir != initial.git_dir || updated.head != base {
        return Err(blocked("checkout changed during sync"));
    }
    synced(&updated.head)
}

fn workspace_paths(repo: &Path, checkout: &Path) -> io::Result<(PathBuf, PathBuf)> {
    if !repo.is_absolute() || !checkout.is_absolute() || !safe_path(repo) || !safe_path(checkout) {
        return Err(blocked("workspace paths must be absolute and valid"));
    }
    let (parent, name) = checkout
        .parent()
        .zip(checkout.file_name())
        .ok_or_else(invalid_checkout)?;
    #[cfg(windows)]
    windows::validate_absolute(checkout)?;
    let repo = canonical_directory(repo)?;
    let checkout = canonical_directory(parent)?.join(name);
    #[cfg(windows)]
    let checkout = if is_absent(&checkout) {
        checkout
    } else {
        canonical_directory(&checkout)?
    };
    Ok((repo, checkout))
}

fn require_checkout_location(
    git: Git<'_>,
    repo: &Path,
    checkout: &Path,
    baseline: &str,
    branch: &str,
) -> io::Result<()> {
    if branch == baseline || !managed_branch(branch) {
        return Err(blocked("invalid managed branch"));
    }
    #[cfg(unix)]
    let overlaps = checkout.starts_with(repo) || repo.starts_with(checkout);
    #[cfg(windows)]
    let overlaps = windows::checkout_overlaps(repo, checkout)?;
    if overlaps {
        return Err(blocked(
            "managed checkout must be outside the source repository",
        ));
    }
    require_plain_directory(git, checkout.parent().ok_or_else(invalid_checkout)?)
}

fn local_baseline(
    git: Git<'_>,
    repo: &Path,
    baseline: &str,
) -> io::Result<(PrimaryGitDir, String, String)> {
    let primary = primary_common_dir(git, repo)?;
    let reference = baseline_reference(git, repo, baseline)?;
    let base = direct_commit(git, repo, &reference)?;
    Ok((primary, reference, base))
}

struct PrimaryGitDir {
    path: PathBuf,
    #[cfg(windows)]
    _location: windows::GitLocation,
}

fn primary_common_dir(git: Git<'_>, repo: &Path) -> io::Result<PrimaryGitDir> {
    let not_primary = || {
        baseline_block(
            EnrollmentRejection::RepoNotPrimary,
            "source must be the primary Git checkout",
        )
    };
    #[cfg(windows)]
    let primary =
        windows::primary_git_dir(repo).map_err(|error| git_error_context(error, not_primary))?;
    let source = git_identity(git, repo).map_err(|error| git_error_context(error, not_primary))?;
    if source.top != repo || source.common != source.git_dir {
        return Err(not_primary());
    }
    #[cfg(windows)]
    if source.common != primary.path {
        return Err(not_primary());
    }
    if canonical_directory(&source.common)? != source.common {
        return Err(blocked("source Git directory is not canonical"));
    }
    Ok(PrimaryGitDir {
        path: source.common,
        #[cfg(windows)]
        _location: primary,
    })
}

fn baseline_reference(git: Git<'_>, path: &Path, baseline: &str) -> io::Result<String> {
    let reference = format!("refs/heads/{baseline}");
    let check = git.output(path, &["check-ref-format", &reference])?;
    match check.status.code() {
        Some(0) => Ok(reference),
        Some(1) => Err(baseline_block(
            EnrollmentRejection::BaselineInvalid,
            "invalid baseline branch",
        )),
        _ => Err(blocked("cannot validate baseline branch")),
    }
}

fn require_new_branch(git: Git<'_>, repo: &Path, reference: &str) -> io::Result<()> {
    let symbolic = git.output(
        repo,
        &["symbolic-ref", "--quiet", "--no-recurse", reference],
    )?;
    let direct = git.output(repo, &["show-ref", "--verify", "--quiet", reference])?;
    if symbolic.status.code() != Some(1) || direct.status.code() != Some(1) {
        return Err(blocked("managed branch must not already exist"));
    }
    Ok(())
}

fn blocked(reason: &str) -> io::Error {
    io::Error::other(format!("managed worktree operation blocked: {reason}"))
}

fn invalid_checkout() -> io::Error {
    blocked("path is not the registered linked checkout for the managed branch")
}

fn safe_path(path: &Path) -> bool {
    !path
        .as_os_str()
        .as_encoded_bytes()
        .iter()
        .any(|byte| matches!(byte, 0 | b'\r' | b'\n'))
}

#[cfg(unix)]
fn directory(path: &Path) -> io::Result<Metadata> {
    match fs::symlink_metadata(path) {
        Ok(info) if info.is_dir() => Ok(info),
        _ => Err(blocked(
            "workspace or Git directory is missing or is not a directory",
        )),
    }
}

#[cfg(unix)]
fn directory_identity(info: &Directory) -> (u64, u64) {
    (info.dev(), info.ino())
}

#[cfg(unix)]
fn safe_parent(info: &Metadata) -> bool {
    (info.uid() == 0 || info.uid() == unsafe { libc::geteuid() })
        && (info.mode() & 0o022 == 0 || info.mode() & 0o1000 != 0)
}

fn require_same_parent(git: Git<'_>, path: &Path, expected: &Directory) -> io::Result<()> {
    let current = directory(path)?;
    if directory_identity(&current) != directory_identity(expected) {
        return Err(blocked("checkout parent changed during creation"));
    }
    #[cfg(unix)]
    if !safe_parent(&current) {
        return Err(blocked("checkout parent changed during creation"));
    }
    #[cfg(windows)]
    let _private = windows::private_checkout_parent(path)?;
    require_plain_directory(git, path)
}

#[cfg(unix)]
fn open_snapshot_store(path: &Path) -> io::Result<SnapshotStore> {
    OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
        .open(path)
}

#[cfg(unix)]
fn snapshot_store_identity(store: &SnapshotStore) -> io::Result<(u64, u64)> {
    Ok(directory_identity(&store.metadata()?))
}

#[cfg(unix)]
fn snapshot_command(store: &SnapshotStore) -> io::Result<GitCommand> {
    let mut command = git_command(Path::new("/"))?;
    let store = store.as_raw_fd();
    unsafe {
        command.pre_exec(move || {
            if libc::fchdir(store) == 0 {
                Ok(())
            } else {
                Err(io::Error::last_os_error())
            }
        });
    }
    Ok(command)
}

#[cfg(unix)]
fn canonical_directory(path: &Path) -> io::Result<PathBuf> {
    let path = fs::canonicalize(path).map_err(|_| blocked("cannot resolve workspace directory"))?;
    if !safe_path(&path) {
        return Err(blocked("workspace path is invalid"));
    }
    directory(&path)?;
    Ok(path)
}

fn canonical_repo(repo: &Path) -> io::Result<PathBuf> {
    if !repo.is_absolute() || !safe_path(repo) {
        return Err(blocked("project path must be absolute and valid"));
    }
    canonical_directory(repo)
}

fn is_absent(path: &Path) -> bool {
    fs::symlink_metadata(path).is_err_and(|error| error.kind() == io::ErrorKind::NotFound)
}

fn require_plain_directory(git: Git<'_>, path: &Path) -> io::Result<()> {
    if path
        .ancestors()
        .any(|parent| !is_absent(&parent.join(".git")))
    {
        return Err(blocked(
            "plain workspace or checkout parent is inside a Git repository",
        ));
    }
    let output = git.output(path, &["rev-parse", "--git-dir"])?;
    if output.status.code() != Some(128)
        || !output.stderr.starts_with(b"fatal: not a git repository (")
    {
        return Err(blocked(
            "plain workspace or checkout parent is not known to be outside Git",
        ));
    }
    Ok(())
}

pub(crate) const MANAGED_SLUG_LIMIT: usize = 63;

fn managed_branch(branch: &str) -> bool {
    branch.strip_prefix("agent-social/").is_some_and(|slug| {
        !slug.is_empty()
            && slug.len() <= MANAGED_SLUG_LIMIT
            && slug.bytes().all(|byte| {
                byte.is_ascii_lowercase() || byte.is_ascii_digit() || matches!(byte, b'_' | b'-')
            })
            && (slug.as_bytes()[0].is_ascii_lowercase() || slug.as_bytes()[0].is_ascii_digit())
    })
}

fn valid_oid(oid: &str) -> bool {
    matches!(oid.len(), 40 | 64)
        && oid
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

struct GitIdentity {
    top: PathBuf,
    common: PathBuf,
    git_dir: PathBuf,
}

#[cfg(unix)]
fn git_absolute_path(bytes: &[u8]) -> io::Result<PathBuf> {
    let path = Path::new(OsStr::from_bytes(bytes));
    if path.is_absolute() && safe_path(path) {
        Ok(path.to_path_buf())
    } else {
        Err(invalid_checkout())
    }
}

#[cfg(unix)]
fn git_path_arg(path: &Path) -> io::Result<&Path> {
    Ok(path)
}

fn git_identity(git: Git<'_>, path: &Path) -> io::Result<GitIdentity> {
    let output = git.run(
        path,
        &[
            "rev-parse",
            "--path-format=absolute",
            "--show-toplevel",
            "--git-common-dir",
            "--git-dir",
        ],
    )?;
    let mut parts = one_line(&output).split(|byte| *byte == b'\n');
    let mut next_path = || git_absolute_path(parts.next().ok_or_else(invalid_checkout)?);
    let identity = GitIdentity {
        top: next_path()?,
        common: next_path()?,
        git_dir: next_path()?,
    };
    if parts.next().is_some() {
        return Err(invalid_checkout());
    }
    Ok(identity)
}

#[cfg(unix)]
fn regular_file(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|info| info.is_file())
}

fn require_index(git_dir: &Path) -> io::Result<()> {
    if regular_file(&git_dir.join("index")) {
        Ok(())
    } else {
        Err(blocked("managed checkout needs an existing regular index"))
    }
}

struct InspectedCheckout {
    git_dir: PathBuf,
    head: String,
    #[cfg(windows)]
    _linked: windows::GitLocation,
}

impl InspectedCheckout {
    fn matches(&self, other: &Self) -> bool {
        self.git_dir == other.git_dir && self.head == other.head
    }
}

fn inspect_checkout(
    git: Git<'_>,
    common: &Path,
    repo: &Path,
    checkout: &Path,
    branch_ref: &str,
    expected: &Directory,
) -> io::Result<InspectedCheckout> {
    let current = directory(checkout)?;
    #[cfg(unix)]
    let marker = checkout.join(".git");
    if directory_identity(&current) != directory_identity(expected) {
        return Err(invalid_checkout());
    }
    #[cfg(unix)]
    if !regular_file(&marker) {
        return Err(invalid_checkout());
    }
    #[cfg(windows)]
    let linked = windows::linked_checkout(checkout, common)?;
    let identity =
        git_identity(git, checkout).map_err(|error| git_error_context(error, invalid_checkout))?;
    let admin = common.join("worktrees");
    if identity.top != checkout
        || identity.common != common
        || identity.git_dir.parent() != Some(&admin)
    {
        return Err(invalid_checkout());
    }
    #[cfg(windows)]
    if identity.git_dir != linked.path {
        return Err(invalid_checkout());
    }
    let _admin_guard = directory(&admin)?;
    let _linked_guard = directory(&identity.git_dir)?;
    #[cfg(unix)]
    verify_backlink(&identity.git_dir, &marker)?;
    if one_line(
        &git.run(
            checkout,
            &["symbolic-ref", "--quiet", "--no-recurse", "HEAD"],
        )
        .map_err(|error| git_error_context(error, invalid_checkout))?,
    ) != branch_ref.as_bytes()
    {
        return Err(invalid_checkout());
    }
    let head = direct_commit(git, checkout, branch_ref)?;
    verify_registration(git, repo, checkout, branch_ref, Some(&head))?;
    for name in [
        "index.lock",
        "MERGE_HEAD",
        "CHERRY_PICK_HEAD",
        "REVERT_HEAD",
        "rebase-apply",
        "rebase-merge",
        "sequencer",
        "BISECT_START",
    ] {
        if !is_absent(&identity.git_dir.join(name)) {
            return Err(blocked("managed checkout has a pending Git operation"));
        }
    }
    Ok(InspectedCheckout {
        git_dir: identity.git_dir,
        head,
        #[cfg(windows)]
        _linked: linked,
    })
}

const LINK_LIMIT: u64 = 8192;

pub(crate) fn checkout_available(
    repo: &Path,
    baseline: &str,
    checkout: &Path,
    branch: &str,
) -> bool {
    if verify_checkout_links(repo, checkout).is_err() {
        return false;
    }
    let source = format!("refs/heads/{baseline}");
    let expected = format!("refs/heads/{branch}\n{source}");
    LOCAL_GIT
        .run(
            checkout,
            &[
                "rev-parse",
                "--symbolic-full-name",
                "--revs-only",
                "HEAD",
                &source,
                "--",
            ],
        )
        .is_ok_and(|output| one_line(&output) == expected.as_bytes())
}

pub(crate) fn verify_checkout_links(repo: &Path, checkout: &Path) -> io::Result<()> {
    let (repo, checkout) = workspace_paths(repo, checkout)?;
    #[cfg(windows)]
    {
        let _guard = windows::private_checkout(&checkout)?;
        let primary = windows::primary_git_dir(&repo)?;
        let linked = windows::linked_checkout(&checkout, &primary.path)?;
        require_index(&linked.path)
    }
    #[cfg(unix)]
    {
        let info = directory(&checkout)?;
        if !agent_social_local_ipc::private(&info) || info.mode() & 0o700 != 0o700 {
            return Err(invalid_checkout());
        }
        let marker = checkout.join(".git");
        let git_dir = gitfile_target(&checkout)?;
        let common = if regular_file(&repo.join(".git")) {
            gitfile_target(&repo)?
        } else {
            repo.join(".git")
        };
        if git_dir.parent() != Some(&common.join("worktrees")) {
            return Err(invalid_checkout());
        }
        verify_backlink(&git_dir, &marker)?;
        require_index(&git_dir)
    }
}

#[cfg(unix)]
fn gitfile_target(root: &Path) -> io::Result<PathBuf> {
    let data = read_git_link(&root.join(".git"))?;
    let target = one_line(&data)
        .strip_prefix(b"gitdir: ")
        .ok_or_else(invalid_checkout)?;
    canonical_directory(&root.join(OsStr::from_bytes(target)))
}

#[cfg(unix)]
fn read_git_link(path: &Path) -> io::Result<Vec<u8>> {
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
        .map_err(|_| invalid_checkout())?;
    if !file
        .metadata()
        .is_ok_and(|info| info.is_file() && info.len() <= LINK_LIMIT)
    {
        return Err(invalid_checkout());
    }
    let mut data = Vec::new();
    file.take(LINK_LIMIT + 1)
        .read_to_end(&mut data)
        .map_err(|_| invalid_checkout())?;
    if data.len() as u64 > LINK_LIMIT {
        return Err(invalid_checkout());
    }
    Ok(data)
}

#[cfg(unix)]
fn verify_backlink(git_dir: &Path, marker: &Path) -> io::Result<()> {
    let data = read_git_link(&git_dir.join("gitdir"))?;
    let target = Path::new(OsStr::from_bytes(one_line(&data)));
    if target.as_os_str().is_empty() || !safe_path(target) {
        return Err(invalid_checkout());
    }
    let target = git_dir.join(target);
    let mut cleaned = PathBuf::new();
    for component in target.components() {
        match component {
            Component::ParentDir => {
                cleaned.pop();
            }
            Component::CurDir => {}
            _ => cleaned.push(component),
        }
    }
    if cleaned != marker || fs::canonicalize(&target).map_err(|_| invalid_checkout())? != marker {
        return Err(invalid_checkout());
    }
    Ok(())
}

fn verify_registration(
    git: Git<'_>,
    repo: &Path,
    checkout: &Path,
    branch_ref: &str,
    head: Option<&str>,
) -> io::Result<()> {
    let output = git.run(repo, &["worktree", "list", "--porcelain", "-z"])?;
    #[cfg(unix)]
    let checkout = [b"worktree ", checkout.as_os_str().as_bytes()].concat();
    #[cfg(windows)]
    let checkout_dir = (!is_absent(checkout))
        .then(|| directory(checkout))
        .transpose()?;
    let branch = format!("branch {branch_ref}");
    let head = head.map(|oid| format!("HEAD {oid}"));
    let fields: Vec<_> = output.split(|byte| *byte == 0).collect();
    let mut found = false;
    for record in fields.split(|field| field.is_empty()) {
        #[cfg(unix)]
        let path_matches = record.first().copied() == Some(checkout.as_slice());
        #[cfg(windows)]
        let path_matches = record
            .first()
            .and_then(|field| field.strip_prefix(b"worktree "))
            .map(|path| windows::registration_matches(path, checkout, checkout_dir.as_ref()))
            .transpose()?
            .unwrap_or(false);
        let branch_matches = record.contains(&branch.as_bytes());
        if path_matches || branch_matches {
            let expected = head
                .as_ref()
                .ok_or_else(|| blocked("checkout path or branch is already registered"))?;
            if found
                || !path_matches
                || !branch_matches
                || !record.contains(&expected.as_bytes())
                || record
                    .iter()
                    .any(|field| *field == b"prunable" || field.starts_with(b"prunable "))
            {
                return Err(invalid_checkout());
            }
            found = true;
        }
    }
    (found || head.is_none())
        .then_some(())
        .ok_or_else(invalid_checkout)
}

const DIRECT_COMMIT_REQUIRED: &str = "branch must name an exact, direct local commit";

fn direct_commit(git: Git<'_>, path: &Path, reference: &str) -> io::Result<String> {
    let output = git.run(
        path,
        &[
            "for-each-ref",
            "--format=%(refname) %(objectname) %(objecttype) %(symref)",
            "--",
            reference,
        ],
    )?;
    let output =
        std::str::from_utf8(&output).map_err(|_| blocked("invalid Git reference output"))?;
    for line in output.lines() {
        let mut fields = line.trim_end_matches(' ').split(' ');
        if let (Some(name), Some(oid), Some("commit"), None) =
            (fields.next(), fields.next(), fields.next(), fields.next())
            && name == reference
            && valid_oid(oid)
        {
            return Ok(oid.to_owned());
        }
    }
    let kind = if output.is_empty() {
        io::ErrorKind::NotFound
    } else {
        io::ErrorKind::Other
    };
    Err(io::Error::new(
        kind,
        BaselineBlock(EnrollmentRejection::BaselineInvalid, DIRECT_COMMIT_REQUIRED),
    ))
}

fn ancestor(git: Git<'_>, path: &Path, ancestor: &str, head: &str) -> io::Result<bool> {
    match git
        .output(path, &["merge-base", "--is-ancestor", ancestor, head])?
        .status
        .code()
    {
        Some(0) => Ok(true),
        Some(1) => Ok(false),
        _ => Err(blocked("cannot verify Git ancestry")),
    }
}

fn require_clean_checkout(git: Git<'_>, path: &Path) -> io::Result<()> {
    let entries = git.run(path, &["ls-files", "-v", "--stage", "-z"])?;
    for entry in entries
        .split(|byte| *byte == 0)
        .filter(|entry| !entry.is_empty())
    {
        let stage = entry.splitn(4, |byte| *byte == b' ').nth(3);
        if !entry.starts_with(b"H ")
            || entry.starts_with(b"H 160000 ")
            || !stage.is_some_and(|field| field.starts_with(b"0\t"))
        {
            return Err(blocked(
                "managed checkout has hidden, conflicted, or submodule index entries",
            ));
        }
    }
    let status = git.run(
        path,
        &[
            "status",
            "--porcelain=v1",
            "-z",
            "--untracked-files=normal",
            "--ignore-submodules=none",
        ],
    )?;
    if !status.is_empty() && !guide::clean(path, &status) {
        return Err(blocked("managed checkout has tracked or untracked changes"));
    }
    Ok(())
}

fn guard_git(git: Git<'_>, path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    let prohibited =
        r"^(filter\.|extensions\.partialclone$|remote\..*\.promisor$|branch\..*\.mergeoptions$)";
    #[cfg(windows)]
    let prohibited = r"^(filter\.|extensions\.partialclone$|remote\..*\.promisor$|branch\..*\.mergeoptions$|hook\..*\.(command|event)$)";
    let output = git.output(
        path,
        &[
            "config",
            "--includes",
            "--name-only",
            "--get-regexp",
            prohibited,
        ],
    )?;
    if output.status.success() {
        #[cfg(windows)]
        let reason = "managed checkout does not support filters, configured hooks, partial clones, or branch merge options";
        #[cfg(unix)]
        let reason =
            "managed checkout does not support filters, partial clones, or branch merge options";
        return Err(baseline_block(EnrollmentRejection::RepoUnsupported, reason));
    }
    if output.status.code() != Some(1) {
        return Err(blocked("cannot check source Git configuration"));
    }
    Ok(())
}

fn guard_baseline(git: Git<'_>, path: &Path, base: &str) -> io::Result<()> {
    guard_git(git, path)?;
    guard_commit(git, path, base)
}

fn guard_commit(git: Git<'_>, path: &Path, base: &str) -> io::Result<()> {
    let modes = git.run(path, &["ls-tree", "-r", "--format=%(objectmode)", base])?;
    if modes
        .split(|byte| *byte == b'\n')
        .any(|mode| mode == b"160000")
    {
        return Err(baseline_block(
            EnrollmentRejection::RepoUnsupported,
            "managed checkout does not support submodules",
        ));
    }
    Ok(())
}

fn one_line(output: &[u8]) -> &[u8] {
    output.strip_suffix(b"\n").unwrap_or(output)
}

impl Git<'_> {
    fn check_cancelled(self) -> io::Result<()> {
        if self
            .cancelled
            .is_some_and(|flag| flag.load(Ordering::Acquire))
        {
            return Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "managed Git command cancelled",
            ));
        }
        Ok(())
    }

    fn run(self, path: &Path, args: &[&str]) -> io::Result<Vec<u8>> {
        self.check_cancelled()?;
        self.run_command(git_command(path)?.args(args))
    }

    fn run_command(self, command: &mut Command) -> io::Result<Vec<u8>> {
        self.run_bounded(command, GIT_STDOUT_LIMIT)
    }

    fn run_bounded(self, command: &mut Command, limit: usize) -> io::Result<Vec<u8>> {
        let output = self.capture_bounded(command, limit)?;
        if output.status.success() {
            Ok(output.stdout)
        } else {
            Err(blocked("system Git could not complete a local operation"))
        }
    }

    fn output(self, path: &Path, args: &[&str]) -> io::Result<Output> {
        self.check_cancelled()?;
        self.capture(git_command(path)?.args(args))
    }

    fn capture(self, command: &mut Command) -> io::Result<Output> {
        self.capture_bounded(command, GIT_STDOUT_LIMIT)
    }

    #[cfg(windows)]
    fn capture_bounded(self, command: &mut Command, stdout_limit: usize) -> io::Result<Output> {
        windows::capture_bounded(self, command, stdout_limit)
    }

    #[cfg(unix)]
    fn capture_bounded(self, command: &mut Command, stdout_limit: usize) -> io::Result<Output> {
        self.check_cancelled()?;
        let own_group = self.cancelled.is_some();
        if own_group {
            command.process_group(0);
        }
        let started = Instant::now();
        let child = command
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|_| blocked("system Git could not run"))?;
        let mut running = RunningGit {
            child,
            own_group,
            reaped: false,
        };
        let capture_error = || blocked("cannot capture local Git output");
        let mut stdout = running.child.stdout.take().ok_or_else(capture_error)?;
        let mut stderr = running.child.stderr.take().ok_or_else(capture_error)?;
        let mut pipes = [git_pipe(stdout.as_raw_fd())?, git_pipe(stderr.as_raw_fd())?];
        let mut output = Vec::new();
        let mut errors = Vec::new();
        loop {
            self.check_cancelled()?;
            let elapsed = started.elapsed();
            if elapsed >= self.timeout {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "managed Git command timed out",
                ));
            }
            if pipes.iter().all(|pipe| pipe.fd == -1) {
                match running.child.try_wait() {
                    Ok(Some(status)) => {
                        running.reaped = true;
                        return Ok(Output {
                            status,
                            stdout: output,
                            stderr: errors,
                        });
                    }
                    Ok(None) => {}
                    Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                    Err(error) => {
                        if error.raw_os_error() == Some(libc::ECHILD) {
                            running.reaped = true;
                        }
                        return Err(blocked("cannot wait for local Git"));
                    }
                }
            }
            let wait = (self.timeout - elapsed).as_millis().clamp(1, GIT_POLL_MS) as libc::c_int;
            if unsafe { libc::poll(pipes.as_mut_ptr(), pipes.len() as libc::nfds_t, wait) } < 0 {
                if io::Error::last_os_error().kind() == io::ErrorKind::Interrupted {
                    continue;
                }
                return Err(capture_error());
            }
            drain_git_pipe(&mut pipes[0], &mut stdout, &mut output, stdout_limit)?;
            drain_git_pipe(&mut pipes[1], &mut stderr, &mut errors, GIT_STDERR_LIMIT)?;
        }
    }
}

#[cfg(unix)]
struct RunningGit {
    child: Child,
    own_group: bool,
    reaped: bool,
}

#[cfg(unix)]
impl Drop for RunningGit {
    fn drop(&mut self) {
        if !self.reaped {
            let group = self.child.id() as libc::pid_t;
            if !self.own_group || unsafe { libc::killpg(group, libc::SIGKILL) } != 0 {
                let _ = self.child.kill();
            }
            while self
                .child
                .wait()
                .is_err_and(|error| error.kind() == io::ErrorKind::Interrupted)
            {}
        }
    }
}

#[cfg(unix)]
fn git_pipe(fd: RawFd) -> io::Result<libc::pollfd> {
    let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
    if flags < 0 || unsafe { libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) } < 0 {
        return Err(blocked("cannot configure local Git output"));
    }
    Ok(libc::pollfd {
        fd,
        events: libc::POLLIN,
        revents: 0,
    })
}

#[cfg(unix)]
fn drain_git_pipe(
    pipe: &mut libc::pollfd,
    reader: &mut impl Read,
    output: &mut Vec<u8>,
    limit: usize,
) -> io::Result<()> {
    if pipe.fd == -1 || pipe.revents == 0 {
        return Ok(());
    }
    let mut buffer = [0; 16 * 1024];
    match reader.read(&mut buffer) {
        Ok(0) => pipe.fd = -1,
        Ok(count) if count <= limit - output.len() => output.extend_from_slice(&buffer[..count]),
        Ok(_) => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "managed Git output limit exceeded",
            ));
        }
        Err(error)
            if matches!(
                error.kind(),
                io::ErrorKind::Interrupted | io::ErrorKind::WouldBlock
            ) => {}
        Err(_) => return Err(blocked("cannot read local Git output")),
    }
    Ok(())
}

fn git_error_context(error: io::Error, fallback: impl FnOnce() -> io::Error) -> io::Error {
    if matches!(
        error.kind(),
        io::ErrorKind::TimedOut | io::ErrorKind::Interrupted | io::ErrorKind::InvalidData
    ) {
        error
    } else {
        fallback()
    }
}

fn git_command(path: &Path) -> io::Result<GitCommand> {
    #[cfg(unix)]
    let mut command = Command::new("/usr/bin/git");
    #[cfg(unix)]
    command
        .current_dir(path)
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .args(["-c", "core.hooksPath=/dev/null"]);
    #[cfg(windows)]
    let mut command = windows::git_command(path)?;
    command
        .stdin(Stdio::null())
        .envs([
            ("LC_ALL", "C"),
            ("GIT_CONFIG_NOSYSTEM", "1"),
            ("GIT_CONFIG_GLOBAL", "/dev/null"),
            ("GIT_ATTR_NOSYSTEM", "1"),
            ("GIT_DISCOVERY_ACROSS_FILESYSTEM", "1"),
            ("GIT_NO_LAZY_FETCH", "1"),
            ("GIT_GRAFT_FILE", "/dev/null"),
            ("GIT_ALLOW_PROTOCOL", ""),
            ("GIT_TERMINAL_PROMPT", "0"),
        ])
        .args([
            "--no-pager",
            "--no-optional-locks",
            "--no-replace-objects",
            "-c",
            "core.attributesFile=/dev/null",
            "-c",
            "core.fsmonitor=false",
            "-c",
            "core.protectHFS=true",
            "-c",
            "core.protectNTFS=true",
            "-c",
            "core.fileMode=true",
            "-c",
            "core.ignoreStat=false",
            "-c",
            "core.untrackedCache=false",
            "-c",
            "core.sparseCheckout=false",
            "-c",
            "gc.auto=0",
            "-c",
            "maintenance.auto=false",
            "-c",
            "submodule.recurse=false",
            "-c",
            "protocol.allow=never",
            "-c",
            "worktree.useRelativePaths=false",
        ]);
    Ok(command)
}

#[cfg(all(unix, test))]
pub(crate) mod tests {
    use super::*;
    use std::os::unix::fs::{PermissionsExt, symlink};
    use tempfile::TempDir;

    const BASELINE: &str = "baseline";
    const BRANCH: &str = "agent-social/alpha";

    struct Fixture {
        _temp: TempDir,
        repo: PathBuf,
        checkout: PathBuf,
        first: String,
    }

    impl Fixture {
        fn new() -> Self {
            let temp = tempfile::tempdir().unwrap();
            let parent = fs::canonicalize(temp.path()).unwrap();
            let repo = parent.join("source");
            let checkout = parent.join("agent checkout");
            run(
                &parent,
                &[
                    "init",
                    "-q",
                    "--template=",
                    "-b",
                    BASELINE,
                    repo.to_str().unwrap(),
                ],
            );
            fs::write(repo.join(".gitignore"), "collision\n").unwrap();
            run(&repo, &["add", ".gitignore"]);
            let first = commit(&repo, "tracked", "first");
            run(
                &repo,
                &[
                    "worktree",
                    "add",
                    "-q",
                    "--no-track",
                    "-b",
                    BRANCH,
                    "--",
                    checkout.to_str().unwrap(),
                    &first,
                ],
            );
            Self {
                _temp: temp,
                repo,
                checkout,
                first,
            }
        }

        fn sync(&self, previous: &str) -> io::Result<String> {
            sync(&self.repo, BASELINE, &self.checkout, BRANCH, previous)
        }

        fn path(&self, name: &str) -> PathBuf {
            self.checkout.parent().unwrap().join(name)
        }

        fn git_dir(&self) -> PathBuf {
            PathBuf::from(run(&self.checkout, &["rev-parse", "--absolute-git-dir"]))
        }
    }

    fn run(path: &Path, args: &[&str]) -> String {
        let output = LOCAL_GIT
            .capture(
                git_command(path)
                    .unwrap()
                    .args([
                        "-c",
                        "user.name=Fixture",
                        "-c",
                        "user.email=fixture@example.invalid",
                    ])
                    .args(args),
            )
            .unwrap();
        assert!(
            output.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(one_line(&output.stdout).to_vec()).unwrap()
    }

    fn commit(path: &Path, file: &str, text: &str) -> String {
        fs::write(path.join(file), text).unwrap();
        run(path, &["add", "--force", "--", file]);
        run(path, &["commit", "-qm", "fixture"]);
        head(path)
    }

    fn head(path: &Path) -> String {
        run(path, &["rev-parse", "HEAD"])
    }

    #[cfg(target_os = "macos")]
    pub(crate) fn committed_snapshot(repo: &Path, checkout: &Path) -> GitSnapshot {
        run(repo, &["init", "-q", "--template=", "-b", BASELINE]);
        run(repo, &["add", "--force", "--", "."]);
        run(repo, &["commit", "-qm", "fixture"]);
        let base = prepare(repo, BASELINE, checkout, BRANCH).unwrap();
        sync_with_cancel(
            repo,
            BASELINE,
            checkout,
            BRANCH,
            &base,
            true,
            &AtomicBool::new(false),
        )
        .unwrap()
        .snapshot
        .unwrap()
    }

    fn refused(result: io::Result<String>, expected: &str) {
        let error = result.unwrap_err().to_string();
        assert!(
            error.contains(expected),
            "{error:?} does not contain {expected:?}"
        );
    }

    fn fixture_shell(script: &str) -> Command {
        let mut command = Command::new("/bin/sh");
        command.env_clear().args(["-c", script, "worker-git-test"]);
        command
    }

    fn wait_for_fixture_pid(path: &Path) -> libc::pid_t {
        let started = Instant::now();
        loop {
            if let Some(pid) = fs::read_to_string(path)
                .ok()
                .and_then(|contents| contents.strip_suffix('\n')?.parse().ok())
                .filter(|pid| *pid > 1)
            {
                return pid;
            }
            assert!(
                started.elapsed() < Duration::from_secs(2),
                "fixture did not start"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn assert_reaped(pid: libc::pid_t) {
        let mut status = 0;
        let result = unsafe { libc::waitpid(pid, &mut status, libc::WNOHANG) };
        let error = io::Error::last_os_error().raw_os_error();
        assert_eq!(result, -1, "Git child was not reaped");
        assert_eq!(error, Some(libc::ECHILD));
    }

    #[test]
    fn supervised_git_timeout_reaps_child_and_closes_descendant_pipe() {
        let temp = tempfile::tempdir().unwrap();
        let pid_file = temp.path().join("pid");
        let fifo = temp.path().join("descendant");
        let fifo_name = std::ffi::CString::new(fifo.as_os_str().as_bytes()).unwrap();
        assert_eq!(unsafe { libc::mkfifo(fifo_name.as_ptr(), 0o600) }, 0);
        let mut witness = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NONBLOCK)
            .open(&fifo)
            .unwrap();
        let cancelled = AtomicBool::new(false);
        let git = Git {
            timeout: Duration::from_millis(750),
            cancelled: Some(&cancelled),
        };
        let error = git
            .capture(
                fixture_shell(
                    r#"printf '%s\n' "$$" >"$1"
                       (exec 3>"$2"; printf x >&3; exec /bin/sleep 8) &"#,
                )
                .arg(&pid_file)
                .arg(&fifo),
            )
            .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::TimedOut);
        assert_reaped(wait_for_fixture_pid(&pid_file));

        let mut ready = [0];
        witness.read_exact(&mut ready).unwrap();
        assert_eq!(ready, *b"x");
        let started = Instant::now();
        loop {
            match witness.read(&mut ready) {
                Ok(0) => break,
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                    assert!(
                        started.elapsed() < Duration::from_secs(2),
                        "Git descendant was not killed with its process group"
                    );
                    std::thread::sleep(Duration::from_millis(5));
                }
                other => panic!("unexpected descendant pipe read: {other:?}"),
            }
        }
    }

    #[test]
    fn management_git_inherits_worker_group_and_reaps_on_timeout() {
        let temp = tempfile::tempdir().unwrap();
        let pid_file = temp.path().join("pid");
        let git = Git {
            timeout: Duration::from_secs(1),
            ..LOCAL_GIT
        };
        let (pid, group, result) = std::thread::scope(|scope| {
            let run = scope.spawn(|| {
                git.capture(
                    fixture_shell(r#"printf '%s\n' "$$" >"$1"; exec /bin/sleep 8"#).arg(&pid_file),
                )
            });
            let pid = wait_for_fixture_pid(&pid_file);
            (pid, unsafe { libc::getpgid(pid) }, run.join().unwrap())
        });
        assert_eq!(group, unsafe { libc::getpgrp() });
        assert_eq!(result.unwrap_err().kind(), io::ErrorKind::TimedOut);
        assert_reaped(pid);
    }

    #[test]
    fn cancellation_reaps_a_git_child_already_running() {
        let temp = tempfile::tempdir().unwrap();
        let pid_file = temp.path().join("pid");
        let cancelled = AtomicBool::new(false);
        let git = Git {
            timeout: Duration::from_secs(4),
            cancelled: Some(&cancelled),
        };
        let (pid, group, result) = std::thread::scope(|scope| {
            let run = scope.spawn(|| {
                git.capture(
                    fixture_shell(r#"printf '%s\n' "$$" >"$1"; exec /bin/sleep 8"#).arg(&pid_file),
                )
            });
            let pid = wait_for_fixture_pid(&pid_file);
            let group = unsafe { libc::getpgid(pid) };
            cancelled.store(true, Ordering::Release);
            (pid, group, run.join().unwrap())
        });
        assert_eq!(group, pid);
        assert_eq!(result.unwrap_err().kind(), io::ErrorKind::Interrupted);
        assert_reaped(pid);
    }

    #[test]
    fn sync_with_cancel_checks_the_flag_before_fast_forwarding() {
        let fixture = Fixture::new();
        let next = commit(&fixture.repo, "tracked", "next");
        let cancelled = AtomicBool::new(true);
        let sync_once = || {
            sync_with_cancel(
                &fixture.repo,
                BASELINE,
                &fixture.checkout,
                BRANCH,
                &fixture.first,
                true,
                &cancelled,
            )
        };
        assert_eq!(sync_once().unwrap_err().kind(), io::ErrorKind::Interrupted);
        assert_eq!(head(&fixture.checkout), fixture.first);
        cancelled.store(false, Ordering::Release);
        let synced = sync_once().unwrap();
        assert_eq!(synced.base, next);
        assert_eq!(head(&fixture.checkout), next);
        assert_eq!(
            synced
                .snapshot
                .unwrap()
                .read("tracked", 4, &cancelled)
                .as_deref(),
            Some(b"next".as_slice())
        );
    }

    #[test]
    fn snapshot_reads_bounded_literal_regular_blobs_at_pinned_head() {
        let fixture = Fixture::new();
        let checkout = &fixture.checkout;
        fs::create_dir(checkout.join("files")).unwrap();
        let literal = "files/notes[1].txt";
        let pinned = commit(checkout, literal, "pinned blob\r\n");
        let target = fixture.path("outside.txt");
        fs::write(&target, "outside").unwrap();
        symlink(&target, checkout.join("link")).unwrap();
        run(checkout, &["add", "link"]);
        run(
            checkout,
            &[
                "update-index",
                "--add",
                "--cacheinfo",
                &format!("160000,{pinned},gitlink"),
            ],
        );
        run(checkout, &["commit", "-qm", "other tree entries"]);
        let cancelled = AtomicBool::new(false);
        let snapshot = sync_with_cancel(
            &fixture.repo,
            BASELINE,
            checkout,
            BRANCH,
            &fixture.first,
            true,
            &cancelled,
        )
        .unwrap()
        .snapshot
        .unwrap();
        let expected = b"pinned blob\r\n";
        commit(checkout, literal, "branch moved");
        assert_eq!(
            snapshot
                .read(literal, expected.len(), &cancelled)
                .as_deref(),
            Some(expected.as_slice())
        );
        assert!(
            snapshot
                .read(literal, expected.len() - 1, &cancelled)
                .is_none()
        );
        for path in [
            "files",
            "files/notes*.txt",
            "files//notes[1].txt",
            "link",
            "gitlink",
        ] {
            assert!(snapshot.read(path, 128, &cancelled).is_none(), "{path}");
        }
        cancelled.store(true, Ordering::Release);
        assert!(snapshot.read(literal, 128, &cancelled).is_none());
    }

    #[test]
    fn current_baseline_reports_the_attached_primary_branch_without_writes() {
        let fixture = Fixture::new();
        let branch = "release/approved";
        run(&fixture.repo, &["switch", "-qc", branch]);
        fs::write(fixture.repo.join("tracked"), "dirty source").unwrap();
        fs::create_dir(fixture.repo.join("subdir")).unwrap();
        let index = fixture.repo.join(".git/index");
        let index_before = fs::read(&index).unwrap();
        assert_eq!(current_baseline(&fixture.repo).unwrap(), branch);
        refused(current_baseline(&fixture.checkout), "primary Git checkout");
        refused(
            current_baseline(&fixture.repo.join("subdir")),
            "primary Git checkout",
        );
        refused(
            current_baseline(Path::new("relative")),
            "absolute and valid",
        );
        assert_eq!(head(&fixture.repo), fixture.first);
        assert_eq!(fs::read(index).unwrap(), index_before);
        assert_eq!(
            fs::read_to_string(fixture.repo.join("tracked")).unwrap(),
            "dirty source"
        );
    }

    #[test]
    fn current_baseline_refuses_detached_symbolic_remote_and_unborn_heads() {
        let fixture = Fixture::new();
        run(&fixture.repo, &["switch", "--detach", "-q"]);
        refused(
            current_baseline(&fixture.repo),
            "attached to an exact local branch",
        );
        run(
            &fixture.repo,
            &["update-ref", "refs/remotes/origin/baseline", &fixture.first],
        );
        run(
            &fixture.repo,
            &["symbolic-ref", "HEAD", "refs/remotes/origin/baseline"],
        );
        refused(
            current_baseline(&fixture.repo),
            "attached to an exact local branch",
        );
        run(
            &fixture.repo,
            &["symbolic-ref", "refs/heads/alias", "refs/heads/baseline"],
        );
        run(&fixture.repo, &["symbolic-ref", "HEAD", "refs/heads/alias"]);
        refused(
            current_baseline(&fixture.repo),
            "exact, direct local commit",
        );
        run(
            &fixture.repo,
            &["symbolic-ref", "HEAD", "refs/heads/unborn"],
        );
        refused(
            current_baseline(&fixture.repo),
            "exact, direct local commit",
        );
    }

    #[test]
    fn verify_baseline_is_read_only_and_requires_the_exact_safe_primary_ref() {
        let fixture = Fixture::new();
        let branch = "release/approved";
        run(&fixture.repo, &["branch", branch]);
        fs::write(fixture.repo.join("tracked"), "dirty source").unwrap();
        let index = fixture.repo.join(".git/index");
        let index_before = fs::read(&index).unwrap();
        verify_baseline(&fixture.repo, branch).unwrap();
        assert!(verify_baseline(&fixture.repo, "release").is_err());
        assert!(verify_baseline(&fixture.checkout, branch).is_err());
        assert!(verify_baseline(Path::new("relative"), branch).is_err());
        for (key, value) in [
            ("filter.fixture.smudge", "/unused/fixture"),
            ("remote.origin.promisor", "true"),
        ] {
            run(&fixture.repo, &["config", key, value]);
            assert!(verify_baseline(&fixture.repo, branch).is_err());
            run(&fixture.repo, &["config", "--unset", key]);
        }
        assert_eq!(current_baseline(&fixture.repo).unwrap(), BASELINE);
        assert_eq!(fs::read(index).unwrap(), index_before);
        assert_eq!(
            fs::read_to_string(fixture.repo.join("tracked")).unwrap(),
            "dirty source"
        );
    }

    #[test]
    fn inspector_requires_the_registered_branch_and_an_existing_baseline() {
        let fixture = Fixture::new();
        fs::set_permissions(&fixture.checkout, fs::Permissions::from_mode(0o700)).unwrap();
        let available = || checkout_available(&fixture.repo, BASELINE, &fixture.checkout, BRANCH);
        assert!(available());
        run(&fixture.repo, &["pack-refs", "--all"]);
        assert!(available());
        run(&fixture.checkout, &["checkout", "-q", "--detach"]);
        assert!(!available());
        run(&fixture.checkout, &["checkout", "-q", BRANCH]);
        assert!(available());
        run(&fixture.repo, &["branch", "-m", BASELINE, "renamed"]);
        assert!(!available());
    }

    #[test]
    fn prepares_distinct_worktrees_from_exact_local_branches_without_copying_source_edits() {
        let fixture = Fixture::new();
        let other_base = "release/chosen";
        run(&fixture.repo, &["branch", other_base, &fixture.first]);
        let source_head = commit(&fixture.repo, "tracked", "latest baseline");
        fs::write(fixture.repo.join("tracked"), "staged text").unwrap();
        run(&fixture.repo, &["add", "tracked"]);
        fs::write(fixture.repo.join("tracked"), "unstaged text").unwrap();
        fs::write(fixture.repo.join("draft"), "untracked draft").unwrap();
        fs::write(fixture.repo.join("collision"), "ignored draft").unwrap();
        let source_index = fixture.repo.join(".git/index");
        let index_before = fs::read(&source_index).unwrap();
        let status_before = run(&fixture.repo, &["status", "--porcelain=v1", "-z"]);

        for (name, branch, baseline, expected, contents) in [
            (
                "agent beta",
                "agent-social/beta",
                other_base,
                &fixture.first,
                "first",
            ),
            (
                "agent gamma",
                "agent-social/gamma",
                BASELINE,
                &source_head,
                "latest baseline",
            ),
        ] {
            let checkout = fixture.path(name);
            assert_eq!(
                &prepare(&fixture.repo, baseline, &checkout, branch).unwrap(),
                expected
            );
            assert_eq!(&head(&checkout), expected);
            assert_eq!(run(&checkout, &["symbolic-ref", "--short", "HEAD"]), branch);
            assert_eq!(
                fs::read_to_string(checkout.join("tracked")).unwrap(),
                contents
            );
            assert!(!checkout.join("draft").exists() && !checkout.join("collision").exists());
            assert_eq!(
                &sync(&fixture.repo, baseline, &checkout, branch, expected).unwrap(),
                expected
            );
        }
        assert_ne!(
            run(
                &fixture.path("agent beta"),
                &["rev-parse", "--absolute-git-dir"]
            ),
            run(
                &fixture.path("agent gamma"),
                &["rev-parse", "--absolute-git-dir"]
            ),
        );
        assert_eq!(head(&fixture.repo), source_head);
        assert_eq!(
            run(&fixture.repo, &["symbolic-ref", "--short", "HEAD"]),
            BASELINE
        );
        assert_eq!(fs::read(&source_index).unwrap(), index_before);
        assert_eq!(
            run(&fixture.repo, &["status", "--porcelain=v1", "-z"]),
            status_before
        );
        assert_eq!(
            fs::read_to_string(fixture.repo.join("tracked")).unwrap(),
            "unstaged text"
        );
        assert_eq!(head(&fixture.checkout), fixture.first);
    }

    #[test]
    fn prepare_refuses_existing_paths_and_refs_without_adopting_them() {
        let fixture = Fixture::new();
        let new_path = fixture.path("new checkout");
        let occupied = fixture.path("occupied checkout");
        let alias = fixture.path("checkout symlink");
        let branch = "agent-social/beta";
        fs::create_dir(&occupied).unwrap();
        fs::write(occupied.join("draft"), "keep it").unwrap();
        symlink(&new_path, &alias).unwrap();
        for checkout in [&fixture.checkout, &occupied, &alias] {
            refused(
                prepare(&fixture.repo, BASELINE, checkout, branch),
                "path must not exist",
            );
        }
        refused(
            prepare(&fixture.repo, BASELINE, &new_path, BRANCH),
            "already registered",
        );
        run(&fixture.repo, &["branch", branch]);
        refused(
            prepare(&fixture.repo, BASELINE, &new_path, branch),
            "branch must not already exist",
        );
        assert_eq!(
            direct_commit(LOCAL_GIT, &fixture.repo, "refs/heads/agent-social/beta").unwrap(),
            fixture.first
        );
        let symbolic = "refs/heads/agent-social/dangling";
        run(
            &fixture.repo,
            &["symbolic-ref", symbolic, "refs/heads/missing"],
        );
        refused(
            prepare(&fixture.repo, BASELINE, &new_path, "agent-social/dangling"),
            "branch must not already exist",
        );
        assert_eq!(
            run(&fixture.repo, &["symbolic-ref", symbolic]),
            "refs/heads/missing"
        );
        assert!(alias.is_symlink());
        assert!(is_absent(&new_path));
        assert_eq!(
            fs::read_to_string(occupied.join("draft")).unwrap(),
            "keep it"
        );
    }

    #[test]
    fn prepare_refuses_unsafe_locations_and_nonlocal_or_indirect_refs() {
        let fixture = Fixture::new();
        let new_path = fixture.path("new checkout");
        let branch = "agent-social/beta";
        let nested = fixture.repo.join("checkout");
        refused(
            prepare(&fixture.repo, BASELINE, &nested, branch),
            "outside the source repository",
        );
        let alias = fixture.path("parent alias");
        symlink(&fixture.checkout, &alias).unwrap();
        refused(
            prepare(&fixture.repo, BASELINE, &alias.join("nested"), branch),
            "inside a Git repository",
        );
        refused(
            prepare(&fixture.checkout, BRANCH, &new_path, branch),
            "primary Git checkout",
        );
        refused(
            prepare(&fixture.repo, BASELINE, &new_path, "ordinary"),
            "invalid managed branch",
        );
        let unsafe_parent = fixture.path("shared location");
        fs::create_dir(&unsafe_parent).unwrap();
        fs::set_permissions(&unsafe_parent, fs::Permissions::from_mode(0o777)).unwrap();
        refused(
            prepare(
                &fixture.repo,
                BASELINE,
                &unsafe_parent.join("nested"),
                branch,
            ),
            "checkout parent must be owner-controlled",
        );
        run(&fixture.repo, &["tag", "just-a-tag"]);
        run(
            &fixture.repo,
            &[
                "update-ref",
                "refs/remotes/origin/remote-only",
                &fixture.first,
            ],
        );
        run(
            &fixture.repo,
            &["symbolic-ref", "refs/heads/alias", "refs/heads/baseline"],
        );
        for baseline in ["just-a-tag", "origin/remote-only", "alias", &fixture.first] {
            refused(
                prepare(&fixture.repo, baseline, &new_path, branch),
                "exact, direct local commit",
            );
        }
        assert!(
            is_absent(&new_path) && is_absent(&nested) && is_absent(&unsafe_parent.join("nested"))
        );
        require_new_branch(LOCAL_GIT, &fixture.repo, "refs/heads/agent-social/beta").unwrap();
        assert_eq!(head(&fixture.repo), fixture.first);
    }

    #[test]
    fn prepare_rejects_unsafe_git_settings_and_gitlinks_before_creating_anything() {
        let fixture = Fixture::new();
        let new_path = fixture.path("new checkout");
        let branch = "agent-social/beta";
        run(
            &fixture.repo,
            &["config", "filter.fixture.smudge", "/unused/fixture"],
        );
        refused(
            prepare(&fixture.repo, BASELINE, &new_path, branch),
            "does not support filters",
        );
        run(
            &fixture.repo,
            &["config", "--unset", "filter.fixture.smudge"],
        );
        run(
            &fixture.repo,
            &[
                "update-index",
                "--add",
                "--cacheinfo",
                &format!("160000,{},nested", fixture.first),
            ],
        );
        run(&fixture.repo, &["commit", "-qm", "fixture gitlink"]);
        let baseline_head = head(&fixture.repo);
        let index_before = fs::read(fixture.repo.join(".git/index")).unwrap();
        assert!(verify_baseline(&fixture.repo, BASELINE).is_err());
        refused(
            prepare(&fixture.repo, BASELINE, &new_path, branch),
            "does not support submodules",
        );
        assert!(is_absent(&new_path));
        require_new_branch(LOCAL_GIT, &fixture.repo, "refs/heads/agent-social/beta").unwrap();
        assert_eq!(head(&fixture.repo), baseline_head);
        assert_eq!(
            fs::read(fixture.repo.join(".git/index")).unwrap(),
            index_before
        );
    }

    #[test]
    fn prepare_refuses_to_reuse_a_stale_registration() {
        let fixture = Fixture::new();
        let moved = fixture.path("moved checkout");
        fs::rename(&fixture.checkout, &moved).unwrap();
        refused(
            prepare(
                &fixture.repo,
                BASELINE,
                &fixture.checkout,
                "agent-social/beta",
            ),
            "already registered",
        );
        assert!(is_absent(&fixture.checkout));
        assert_eq!(fs::read_to_string(moved.join("tracked")).unwrap(), "first");
        assert_eq!(head(&fixture.repo), fixture.first);
    }

    #[test]
    fn prepare_leaves_source_unchanged_when_git_rejects_the_new_ref() {
        let fixture = Fixture::new();
        let checkout = fixture.path("rejected checkout");
        let branch = "agent-social/beta";
        let child = "agent-social/beta/child";
        run(&fixture.repo, &["branch", child]);
        fs::write(fixture.repo.join("tracked"), "keep dirty source").unwrap();
        let source_index = fixture.repo.join(".git/index");
        let index_before = fs::read(&source_index).unwrap();
        let worktrees_before = run(&fixture.repo, &["worktree", "list", "--porcelain", "-z"]);
        refused(
            prepare(&fixture.repo, BASELINE, &checkout, branch),
            "could not register the new managed checkout",
        );
        assert!(is_absent(&checkout));
        assert_eq!(
            direct_commit(
                LOCAL_GIT,
                &fixture.repo,
                "refs/heads/agent-social/beta/child"
            )
            .unwrap(),
            fixture.first,
        );
        assert_eq!(head(&fixture.repo), fixture.first);
        assert_eq!(fs::read(&source_index).unwrap(), index_before);
        assert_eq!(
            fs::read_to_string(fixture.repo.join("tracked")).unwrap(),
            "keep dirty source"
        );
        assert_eq!(
            run(&fixture.repo, &["worktree", "list", "--porcelain", "-z"]),
            worktrees_before
        );
    }

    #[test]
    fn advances_from_committed_local_branch_without_touching_source_changes() {
        let fixture = Fixture::new();
        let next = commit(&fixture.repo, "tracked", "new committed text");
        fs::write(fixture.repo.join("tracked"), "uncommitted source edit").unwrap();
        assert_eq!(fixture.sync(&fixture.first).unwrap(), next);
        assert_eq!(head(&fixture.checkout), next);
        assert_eq!(
            fs::read_to_string(fixture.checkout.join("tracked")).unwrap(),
            "new committed text"
        );
        assert_eq!(
            fs::read_to_string(fixture.repo.join("tracked")).unwrap(),
            "uncommitted source edit"
        );
    }

    #[test]
    fn unchanged_baseline_preserves_dirty_files_and_agent_commits() {
        let fixture = Fixture::new();
        let agent_head = commit(&fixture.checkout, "agent", "agent commit");
        fs::write(fixture.checkout.join("tracked"), "dirty edit").unwrap();
        fs::write(fixture.checkout.join("draft"), "untracked draft").unwrap();
        assert_eq!(fixture.sync(&fixture.first).unwrap(), fixture.first);
        refused(fixture.sync(""), "tracked or untracked changes");
        assert_eq!(head(&fixture.checkout), agent_head);
        assert_eq!(
            fs::read_to_string(fixture.checkout.join("tracked")).unwrap(),
            "dirty edit"
        );
        assert_eq!(
            fs::read_to_string(fixture.checkout.join("draft")).unwrap(),
            "untracked draft"
        );
    }

    #[test]
    fn records_new_baseline_that_is_already_contained_in_agent_history() {
        let fixture = Fixture::new();
        let next = commit(&fixture.repo, "tracked", "second");
        run(&fixture.checkout, &["merge", "--ff-only", "--", &next]);
        let agent_head = commit(&fixture.checkout, "agent", "agent commit");
        assert_eq!(fixture.sync(&fixture.first).unwrap(), next);
        assert_eq!(head(&fixture.checkout), agent_head);
    }

    #[test]
    fn refuses_rewind_or_divergence_without_discarding_agent_history() {
        let fixture = Fixture::new();
        let next = commit(&fixture.repo, "tracked", "second");
        assert_eq!(fixture.sync(&fixture.first).unwrap(), next);
        let agent_head = commit(&fixture.checkout, "agent", "valuable agent work");
        run(
            &fixture.repo,
            &["update-ref", "refs/heads/baseline", &fixture.first],
        );
        refused(fixture.sync(&next), "moved backward or diverged");
        let divergent_base = commit(&fixture.repo, "tracked", "divergent");
        refused(fixture.sync(&fixture.first), "managed branch diverged");
        refused(
            fixture.sync(&divergent_base),
            "no longer contains its previous baseline",
        );
        assert_eq!(head(&fixture.checkout), agent_head);
        assert_eq!(
            fs::read_to_string(fixture.checkout.join("agent")).unwrap(),
            "valuable agent work"
        );
    }

    #[test]
    fn refuses_dirty_and_hidden_index_changes_before_advancing() {
        for mode in [
            "untracked",
            "unstaged",
            "staged",
            "--assume-unchanged",
            "--skip-worktree",
        ] {
            let fixture = Fixture::new();
            let next = commit(&fixture.repo, "tracked", "second");
            let file = if mode == "untracked" {
                "draft"
            } else {
                "tracked"
            };
            if mode.starts_with("--") {
                run(&fixture.checkout, &["update-index", mode, file]);
            }
            fs::write(fixture.checkout.join(file), "agent edit").unwrap();
            if mode == "staged" {
                run(&fixture.checkout, &["add", file]);
            }
            let expected = if mode.starts_with("--") {
                "hidden, conflicted"
            } else {
                "tracked or untracked changes"
            };
            refused(fixture.sync(&fixture.first), expected);
            assert_eq!(head(&fixture.checkout), fixture.first);
            assert_eq!(head(&fixture.repo), next);
            assert_eq!(
                fs::read_to_string(fixture.checkout.join(file)).unwrap(),
                "agent edit"
            );
        }
    }

    #[test]
    fn preserves_ignored_file_and_directory_collisions() {
        for use_directory in [false, true] {
            let fixture = Fixture::new();
            let ignored = fixture.checkout.join("collision");
            let ignored = if use_directory {
                fs::create_dir(&ignored).unwrap();
                ignored.join("local")
            } else {
                ignored
            };
            fs::write(&ignored, "valuable ignored file").unwrap();
            commit(&fixture.repo, "collision", "upstream file");
            refused(fixture.sync(&fixture.first), "fast-forward refused");
            assert_eq!(head(&fixture.checkout), fixture.first);
            assert_eq!(
                fs::read_to_string(&ignored).unwrap(),
                "valuable ignored file"
            );
        }
    }

    #[test]
    fn requires_primary_checkout_and_exact_direct_local_ref() {
        let fixture = Fixture::new();
        run(
            &fixture.repo,
            &[
                "update-ref",
                "refs/remotes/origin/remote-only",
                &fixture.first,
            ],
        );
        run(&fixture.repo, &["tag", "tag-only", &fixture.first]);
        run(
            &fixture.repo,
            &["symbolic-ref", "refs/heads/alias", "refs/heads/baseline"],
        );
        for name in [
            "remote-only",
            "tag-only",
            "alias",
            "BASELINE",
            &fixture.first,
        ] {
            refused(
                sync(&fixture.repo, name, &fixture.checkout, BRANCH, ""),
                "exact, direct local commit",
            );
        }
        let nested = fixture.repo.join("nested");
        fs::create_dir(&nested).unwrap();
        refused(
            sync(&nested, BASELINE, &fixture.checkout, BRANCH, ""),
            "primary Git checkout",
        );
        let foreign = fixture.path("foreign");
        fs::create_dir(&foreign).unwrap();
        refused(
            sync(&fixture.checkout, BASELINE, &foreign, BRANCH, ""),
            "primary Git checkout",
        );
        assert_eq!(head(&fixture.checkout), fixture.first);
    }

    #[test]
    fn refuses_wrong_checkout_detachment_symlinks_and_mismatched_backlinks() {
        let fixture = Fixture::new();
        refused(
            sync(
                &fixture.repo,
                BASELINE,
                &fixture.checkout,
                "agent-social/wrong",
                "",
            ),
            "registered linked checkout",
        );
        let forged = fixture.path("forged checkout");
        fs::create_dir(&forged).unwrap();
        fs::copy(fixture.checkout.join(".git"), forged.join(".git")).unwrap();
        refused(
            sync(&fixture.repo, BASELINE, &forged, BRANCH, ""),
            "registered linked checkout",
        );
        let alias = fixture.path("checkout alias");
        symlink(&fixture.checkout, &alias).unwrap();
        refused(
            sync(&fixture.repo, BASELINE, &alias, BRANCH, ""),
            "not a directory",
        );
        run(&fixture.checkout, &["switch", "--detach", "-q"]);
        refused(fixture.sync(&fixture.first), "registered linked checkout");
        assert_eq!(head(&fixture.checkout), fixture.first);
    }

    #[test]
    fn requires_existing_index_and_no_pending_git_operation_even_for_noop() {
        let fixture = Fixture::new();
        let git_dir = fixture.git_dir();
        let merge_head = git_dir.join("MERGE_HEAD");
        fs::write(&merge_head, format!("{}\n", fixture.first)).unwrap();
        refused(fixture.sync(&fixture.first), "pending Git operation");
        fs::remove_file(&merge_head).unwrap();
        let index = git_dir.join("index");
        let index_backup = git_dir.join("index.fixture");
        fs::rename(&index, &index_backup).unwrap();
        refused(fixture.sync(""), "existing regular index");
        symlink(&index_backup, &index).unwrap();
        refused(fixture.sync(&fixture.first), "existing regular index");
        let missing = fixture.path("not created");
        refused(
            sync(&fixture.repo, BASELINE, &missing, BRANCH, ""),
            "missing or is not a directory",
        );
        assert!(!missing.exists());
        assert_eq!(head(&fixture.checkout), fixture.first);
    }

    #[test]
    fn refuses_submodules_and_configuration_that_could_enable_external_actions() {
        let fixture = Fixture::new();
        let next = commit(&fixture.repo, "tracked", "second");
        for (key, value) in [
            ("filter.fixture.process", "/unused/path"),
            ("remote.origin.promisor", "true"),
            ("branch.agent-social/alpha.mergeoptions", "--autostash"),
        ] {
            run(&fixture.repo, &["config", key, value]);
            refused(fixture.sync(&fixture.first), "does not support filters");
            run(&fixture.repo, &["config", "--unset", key]);
            assert_eq!(head(&fixture.checkout), fixture.first);
        }
        run(
            &fixture.repo,
            &[
                "update-index",
                "--add",
                "--cacheinfo",
                &format!("160000,{next},submodule"),
            ],
        );
        run(&fixture.repo, &["commit", "-qm", "fixture submodule"]);
        refused(fixture.sync(&fixture.first), "does not support submodules");
        assert_eq!(head(&fixture.checkout), fixture.first);
        assert!(!fixture.checkout.join("submodule").exists());
    }

    #[test]
    fn git_does_not_run_repository_hooks_or_external_fsmonitor() {
        let fixture = Fixture::new();
        let hooks = fixture.repo.join(".git/hooks");
        fs::create_dir(&hooks).unwrap();
        for name in ["post-merge", "reference-transaction", "fsmonitor"] {
            let hook = hooks.join(name);
            fs::write(&hook, "#!/bin/sh\n: > ../external-git-ran\n").unwrap();
            fs::set_permissions(&hook, fs::Permissions::from_mode(0o700)).unwrap();
        }
        run(
            &fixture.repo,
            &[
                "config",
                "core.fsmonitor",
                hooks.join("fsmonitor").to_str().unwrap(),
            ],
        );
        let next = commit(&fixture.repo, "tracked", "second");
        assert_eq!(fixture.sync(&fixture.first).unwrap(), next);
        assert!(!fixture.path("external-git-ran").exists());
    }

    #[test]
    fn plain_workspace_does_not_create_or_join_a_git_repository() {
        let fixture = Fixture::new();
        let plain = fixture.path("plain workspace");
        fs::create_dir(&plain).unwrap();
        assert_eq!(sync(&plain, "", &plain, "", "").unwrap(), "");
        refused(
            sync(&plain, "", &fixture.checkout, "", ""),
            "registered directory",
        );
        refused(
            sync(&fixture.repo, "", &fixture.repo, "", ""),
            "inside a Git repository",
        );
        assert!(!plain.join(".git").exists());
    }
}
