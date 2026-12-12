use super::*;
use crate::worker_worktree::{
    EnrollmentState, LOCAL_GIT, current_baseline, prepare, sync_with_cancel,
    verify_enrollment_checkout,
};
use std::{
    io::Write,
    sync::atomic::{AtomicBool, Ordering},
};
use tempfile::TempDir;

const BASELINE: &str = "main";
const BRANCH: &str = "agent-social/windows-fixture";
const FIXTURE_TEST: &str = "worker_worktree::windows::tests::child_fixture";
const ROLE: &str = "SAIRN_WORKTREE_WINDOWS_TEST_ROLE";
const LOCK: &str = "SAIRN_WORKTREE_WINDOWS_TEST_LOCK";

fn run(repo: &Path, args: &[&str]) -> String {
    let mut command = policy_command(repo).unwrap();
    let output = LOCAL_GIT
        .capture(
            command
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
    String::from_utf8(output.stdout)
        .unwrap()
        .trim_end_matches(['\r', '\n'])
        .to_owned()
}

struct Fixture {
    _scratch: TempDir,
    repo: PathBuf,
    checkout: PathBuf,
    outside: PathBuf,
    first: String,
}

impl Fixture {
    fn new() -> Self {
        let scratch = tempfile::tempdir().unwrap();
        let repo = scratch.path().join("Source");
        let state = scratch.path().join("State");
        let outside = scratch.path().join("Outside");
        fs::create_dir(&repo).unwrap();
        fs::create_dir(&outside).unwrap();
        agent_social_local_ipc::private_dir(&state, true).unwrap();
        run(&repo, &["init", "-q", "--template=", "-b", BASELINE]);
        fs::write(repo.join(".gitignore"), "collision\n").unwrap();
        run(&repo, &["add", ".gitignore"]);
        let first = Self::commit(&repo, "source.txt", "first");
        Self {
            _scratch: scratch,
            repo,
            checkout: state.join("Worktree with 中文"),
            outside,
            first,
        }
    }

    fn prepare(&self) -> io::Result<String> {
        prepare(&self.repo, BASELINE, &self.checkout, BRANCH)
    }

    fn sync(
        &self,
        prior: &str,
        snapshot: bool,
    ) -> io::Result<crate::worker_worktree::SyncedCheckout> {
        sync_with_cancel(
            &self.repo,
            BASELINE,
            &self.checkout,
            BRANCH,
            prior,
            snapshot,
            &AtomicBool::new(false),
        )
    }

    fn admin(&self) -> PathBuf {
        git_absolute_path(run(&self.checkout, &["rev-parse", "--absolute-git-dir"]).as_bytes())
            .unwrap()
    }

    fn commit(repo: &Path, path: &str, bytes: &str) -> String {
        fs::write(repo.join(path), bytes).unwrap();
        run(repo, &["add", "--force", "--", path]);
        run(repo, &["commit", "-qm", "test fixture"]);
        run(repo, &["rev-parse", "HEAD"])
    }
}

#[test]
fn private_linked_checkout_fast_forwards_and_pins_committed_content() -> io::Result<()> {
    let fixture = Fixture::new();
    assert_eq!(current_baseline(&fixture.repo)?, BASELINE);
    assert_eq!(fixture.prepare()?, fixture.first);
    private_checkout(&fixture.checkout)?;
    verify_enrollment_checkout(
        &fixture.repo,
        BASELINE,
        &fixture.checkout,
        BRANCH,
        EnrollmentState::Pending,
    )?;
    let first = fixture.sync(&fixture.first, true)?.snapshot.unwrap();
    assert!(first.matches(
        &canonical_directory(&fixture.checkout)?,
        Some(directory(&fixture.checkout)?.identity())
    ));
    let second = Fixture::commit(&fixture.repo, "source.txt", "second");
    fs::write(fixture.repo.join("source.txt"), "uncommitted source")?;
    let updated = fixture.sync(&fixture.first, true)?;
    assert_eq!(updated.base, second);
    assert_eq!(fs::read(fixture.checkout.join("source.txt"))?, b"second");
    assert_eq!(
        fs::read(fixture.repo.join("source.txt"))?,
        b"uncommitted source"
    );
    let second = updated.snapshot.unwrap();
    let cancel = AtomicBool::new(false);
    assert_eq!(
        first.read("source.txt", 5, &cancel).as_deref(),
        Some(&b"first"[..])
    );
    assert_eq!(
        second.read("source.txt", 6, &cancel).as_deref(),
        Some(&b"second"[..])
    );
    assert!(second.read("source.txt", 5, &cancel).is_none());
    assert!(second.read("source.txt:stream", 128, &cancel).is_none());
    let renamed = fixture.outside.join("moved");
    assert!(fs::rename(&fixture.repo, &renamed).is_err());
    drop((first, second));
    fs::rename(&fixture.repo, &renamed)?;
    Ok(())
}

#[test]
fn sync_never_overwrites_dirty_or_ignored_files() -> io::Result<()> {
    let fixture = Fixture::new();
    fixture.prepare()?;
    let dirty = fixture.checkout.join("source.txt");
    fs::write(&dirty, "agent changes")?;
    assert_eq!(fixture.sync(&fixture.first, false)?.base, fixture.first);
    Fixture::commit(&fixture.repo, "collision", "upstream");
    assert!(fixture.sync(&fixture.first, false).is_err());
    assert_eq!(fs::read(&dirty)?, b"agent changes");
    fs::write(&dirty, "first")?;
    let collision = fixture.checkout.join("collision");
    fs::write(&collision, "agent ignored")?;
    assert!(fixture.sync(&fixture.first, false).is_err());
    assert_eq!(fs::read(collision)?, b"agent ignored");
    Ok(())
}

#[test]
fn checked_windows_paths_reject_ambiguous_and_reparse_targets() -> io::Result<()> {
    for text in [
        r"C:relative",
        r"\root-relative",
        r"\\host\share\file",
        r"\\.\C:\projects",
        r"\??\C:\projects",
        r"C:\projects\file:stream",
        r"C:\projects\alias.\child",
        r"C:\projects\alias \child",
        r"C:\projects\..\child",
        r"C:\projects\.\child",
        r"C:\projects\NUL.txt",
        r"C:\projects\LPT².txt",
        r"\\?\C:\projects/child",
    ] {
        assert!(
            validate_absolute(Path::new(text)).is_err(),
            "accepted {text:?}"
        );
    }
    let fixture = Fixture::new();
    let repo_alias = fixture.repo.with_file_name("sOuRcE");
    assert!(checkout_overlaps(
        &fixture.repo,
        &repo_alias.join("missing")
    )?);
    assert!(checkout_overlaps(&fixture.repo, &repo_alias)?);
    assert!(
        prepare(
            &fixture.repo,
            BASELINE,
            &fixture.outside.join("not-private"),
            BRANCH
        )
        .is_err()
    );
    let alias = fixture.outside.join("junction");
    let cmd = PathBuf::from(env::var_os("SystemRoot").unwrap())
        .join("System32")
        .join("cmd.exe");
    let output = Command::new(cmd)
        .args(["/d", "/c", "mklink", "/j"])
        .arg(&alias)
        .arg(&fixture.repo)
        .output()?;
    assert!(
        output.status.success(),
        "could not create test junction: {:?}",
        output
    );
    assert!(canonical_directory(&alias).is_err());
    assert!(canonical_directory(&alias.join(".git")).is_err());
    assert!(current_baseline(&alias).is_err());
    fs::remove_dir(alias)?;
    Ok(())
}

#[test]
fn refuses_stale_registration_and_wrong_backlink_or_index() -> io::Result<()> {
    let fixture = Fixture::new();
    fixture.prepare()?;
    let admin = fixture.admin();
    let backlink = admin.join("gitdir");
    let saved = fs::read(&backlink)?;
    fs::write(fixture.outside.join(".git"), b"a different file")?;
    fs::write(
        &backlink,
        format!("{}/.git\n", git_path_arg(&fixture.outside)?),
    )?;
    assert!(fixture.sync(&fixture.first, false).is_err());
    fs::write(&backlink, saved)?;
    let index = admin.join("index");
    let another_link = fixture.outside.join("index-alias");
    fs::hard_link(&index, &another_link)?;
    assert!(fixture.sync(&fixture.first, false).is_err());
    fs::remove_file(another_link)?;
    assert_eq!(fixture.sync(&fixture.first, false)?.base, fixture.first);
    fs::remove_dir_all(&fixture.checkout)?;
    assert!(
        prepare(
            &fixture.repo,
            BASELINE,
            &fixture.checkout,
            "agent-social/different"
        )
        .is_err()
    );
    assert!(!fixture.checkout.exists());
    Ok(())
}

#[test]
fn git_lookup_is_absolute_and_policy_ignores_external_configuration() -> io::Result<()> {
    let fixture = Fixture::new();
    let mut command = policy_command(&fixture.repo)?;
    assert!(Path::new(command.get_program()).is_absolute());
    assert!(
        command
            .get_program()
            .to_string_lossy()
            .ends_with(r"Git\bin\git.exe")
    );
    assert_ne!(command.get_current_dir(), Some(fixture.repo.as_path()));
    assert!(
        !command
            .get_envs()
            .any(|(key, _)| key == "HOME" || key == "USERPROFILE")
    );
    assert!(git_program([PathBuf::from("relative"), fixture.repo.join("missing")]).is_err());
    assert!(git_program([fixture.repo.join("missing")]).is_err());
    let output = LOCAL_GIT.capture(command.arg("--version"))?;
    assert!(output.status.success());

    run(
        &fixture.repo,
        &["config", "hook.custom.event", "reference-transaction"],
    );
    run(&fixture.repo, &["config", "hook.custom.command", "false"]);
    assert!(
        fixture
            .prepare()
            .unwrap_err()
            .to_string()
            .contains("configured hooks")
    );
    assert!(!fixture.checkout.exists());
    Ok(())
}

fn child_command(role: &str) -> io::Result<Command> {
    let mut command = Command::new(env::current_exe()?);
    command
        .args(["--exact", FIXTURE_TEST, "--nocapture"])
        .env(ROLE, role);
    Ok(command)
}

#[test]
fn child_fixture() -> io::Result<()> {
    match env::var(ROLE).as_deref() {
        Ok("stdin-eof") => assert_eq!(io::stdin().read(&mut [0])?, 0),
        Ok("stdout-flood") => io::stdout().write_all(&vec![b'x'; 128 * 1024])?,
        Ok("stderr-flood") => io::stderr().write_all(&vec![b'x'; GIT_STDERR_LIMIT + 1024])?,
        Ok("start-descendant") => {
            let _descendant = child_command("hold-pipes")?.spawn()?;
        }
        Ok("hold-pipes") => {
            let marker = PathBuf::from(env::var_os(LOCK).unwrap());
            let held = File::create(marker.with_extension("lock"))?;
            held.lock()?;
            fs::write(marker, b"started")?;
            thread::sleep(Duration::from_secs(20));
            drop(held);
        }
        _ => {}
    }
    Ok(())
}

#[test]
fn capture_bounds_both_streams_and_closes_stdin() -> io::Result<()> {
    assert!(
        LOCAL_GIT
            .capture(&mut child_command("stdin-eof")?)?
            .status
            .success()
    );
    for (role, limit) in [("stdout-flood", 8192), ("stderr-flood", 8192)] {
        assert_eq!(
            capture_bounded(LOCAL_GIT, &mut child_command(role)?, limit)
                .unwrap_err()
                .kind(),
            io::ErrorKind::InvalidData
        );
    }
    Ok(())
}

#[test]
fn capture_timeout_and_cancellation_kill_descendants_holding_pipes() -> io::Result<()> {
    let scratch = tempfile::tempdir()?;
    for cancel in [false, true] {
        let marker = scratch
            .path()
            .join(if cancel { "cancel" } else { "timeout" });
        let flag = AtomicBool::new(false);
        let started = Instant::now();
        let error = thread::scope(|scope| {
            if cancel {
                scope.spawn(|| {
                    while !marker.exists() && started.elapsed() < Duration::from_secs(2) {
                        thread::sleep(Duration::from_millis(5));
                    }
                    flag.store(true, Ordering::Release);
                });
            }
            let mut command = child_command("start-descendant").unwrap();
            command.env(LOCK, &marker);
            capture_bounded(
                Git {
                    timeout: Duration::from_secs(2),
                    cancelled: cancel.then_some(&flag),
                },
                &mut command,
                8192,
            )
            .unwrap_err()
        });
        assert_eq!(
            error.kind(),
            if cancel {
                io::ErrorKind::Interrupted
            } else {
                io::ErrorKind::TimedOut
            }
        );
        assert!(marker.exists(), "descendant never started");
        let lock = OpenOptions::new()
            .read(true)
            .write(true)
            .open(marker.with_extension("lock"))?;
        while lock.try_lock().is_err() {
            assert!(
                started.elapsed() < Duration::from_secs(6),
                "descendant survived capture cleanup"
            );
            thread::sleep(Duration::from_millis(5));
        }
    }
    Ok(())
}
