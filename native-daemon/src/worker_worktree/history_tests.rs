use super::{LOCAL_GIT, git_command, one_line};
use serde_json::json;
use std::{fs, io, path::Path, sync::atomic::AtomicBool};
use tempfile::TempDir;

fn recent_history(
    repo: &Path,
    revision: Option<&str>,
    cancelled: &AtomicBool,
) -> io::Result<serde_json::Value> {
    super::recent_history(repo, revision, cancelled, &["fixture-secret"])
}

fn run(repo: &Path, args: &[&str]) -> String {
    let mut command = git_command(repo).unwrap();
    command
        .env("GIT_COMMITTER_DATE", "2026-12-20T08:00:00+08:00")
        .args([
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=test@example.invalid",
        ])
        .args(args);
    let bytes = LOCAL_GIT.run_command(&mut command).unwrap();
    std::str::from_utf8(one_line(&bytes)).unwrap().to_owned()
}

pub(crate) fn fixture() -> TempDir {
    let temp = tempfile::tempdir().unwrap();
    let repo = temp.path();
    run(repo, &["init", "-q", "--template=", "-b", "main"]);
    run(
        repo,
        &[
            "commit",
            "--allow-empty",
            "-qm",
            "Initial ✓",
            "-m",
            "Private body",
        ],
    );
    temp
}

#[test]
fn samples_synced_commit_or_live_head_and_limits_merges_independently() {
    let temp = fixture();
    let repo = temp.path();
    let base = run(repo, &["rev-parse", "HEAD"]);
    let tree = run(repo, &["rev-parse", "HEAD^{tree}"]);
    let mut tip = run(repo, &["commit-tree", &tree, "-p", &base, "-m", "Next"]);
    for number in 1..=6 {
        tip = run(
            repo,
            &[
                "commit-tree",
                &tree,
                "-p",
                &tip,
                "-p",
                &base,
                "-m",
                &format!("Merge #{number}"),
            ],
        );
    }
    let last_merge = tip;
    let head = run(
        repo,
        &["commit-tree", &tree, "-p", &last_merge, "-m", "Live"],
    );
    run(repo, &["update-ref", "HEAD", &head]);
    run(
        repo,
        &[
            "config",
            "remote.origin.url",
            "https://unpublished.invalid/hidden",
        ],
    );
    run(repo, &["notes", "add", "-m", "Private note", &base]);
    fs::write(repo.join("draft.txt"), "not committed").unwrap();
    run(repo, &["add", "draft.txt"]);
    let index = fs::read(repo.join(".git/index")).unwrap();
    let cancel = AtomicBool::new(false);
    assert_eq!(
        recent_history(repo, Some(&base), &cancel).unwrap(),
        json!({"commits":[{"sha":base,"at":"2026-12-20T00:00:00Z","title":"Initial ✓"}],"merges":[],"shallow":false})
    );
    let live = recent_history(repo, None, &cancel).unwrap();
    assert_eq!(live["commits"].as_array().unwrap().len(), 5);
    assert_eq!(live["commits"][0]["sha"], head);
    assert_eq!(live["commits"][0]["title"], "Live");
    assert_eq!(live["merges"].as_array().unwrap().len(), 5);
    assert_eq!(live["merges"][0]["sha"], last_merge);
    assert_eq!(live["merges"][4]["title"], "Merge #2");
    assert_eq!(fs::read(repo.join(".git/index")).unwrap(), index);
    assert_eq!(run(repo, &["rev-parse", "HEAD"]), head);
    fs::write(repo.join(".git/shallow"), format!("{head}\n")).unwrap();
    let shallow = recent_history(repo, None, &cancel).unwrap();
    assert_eq!(shallow["shallow"], true);
    assert_eq!(shallow["commits"].as_array().unwrap().len(), 1);
    assert_eq!(shallow["merges"], json!([]));
}

#[test]
fn rejects_revision_expressions_missing_objects_non_commits_and_cancellation() {
    let temp = fixture();
    let repo = temp.path();
    let head = run(repo, &["rev-parse", "HEAD"]);
    let tree = run(repo, &["rev-parse", "HEAD^{tree}"]);
    run(repo, &["tag", "-a", "v1", "-m", "Tag"]);
    let tag = run(repo, &["rev-parse", "v1"]);
    for revision in [
        "",
        "HEAD",
        "--all",
        "HEAD~1",
        &head[..9],
        &"f".repeat(40),
        &tree,
        &tag,
    ] {
        assert!(
            recent_history(repo, Some(revision), &AtomicBool::new(false)).is_err(),
            "{revision}"
        );
    }
    assert_eq!(
        recent_history(repo, None, &AtomicBool::new(true))
            .unwrap_err()
            .kind(),
        io::ErrorKind::Interrupted
    );
}

#[test]
fn reads_packed_refs_and_objects_but_not_redirected_packs() {
    let temp = fixture();
    let repo = temp.path();
    let cancel = AtomicBool::new(false);
    let expected = recent_history(repo, None, &cancel).unwrap();
    run(repo, &["pack-refs", "--all"]);
    run(repo, &["repack", "-adq"]);
    assert_eq!(recent_history(repo, None, &cancel).unwrap(), expected);
    #[cfg(unix)]
    {
        let pack = fs::read_dir(repo.join(".git/objects/pack"))
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .find(|file| file.extension().is_some_and(|ext| ext == "pack"))
            .unwrap();
        let moved = repo.join("moved");
        fs::rename(&pack, &moved).unwrap();
        std::os::unix::fs::symlink(&moved, pack).unwrap();
        assert!(recent_history(repo, None, &cancel).is_err());
    }
}

#[test]
fn refuses_parent_discovery_linked_checkouts_and_redirected_git_storage() {
    let temp = fixture();
    let repo = temp.path();
    let refused =
        |path: &Path| assert!(recent_history(path, None, &AtomicBool::new(false)).is_err());
    let child = repo.join("child");
    fs::create_dir(&child).unwrap();
    refused(&child);
    fs::write(child.join(".git"), "gitdir: ../.git\n").unwrap();
    refused(&child);
    run(
        repo,
        &["worktree", "add", "-q", "--detach", "linked", "HEAD"],
    );
    refused(&repo.join("linked"));
    for relative in [
        "commondir",
        "objects/info/alternates",
        "objects/info/http-alternates",
    ] {
        let path = repo.join(".git").join(relative);
        fs::write(&path, ".\n").unwrap();
        refused(repo);
        fs::remove_file(path).unwrap();
    }
    for (key, value) in [
        ("remote.origin.promisor", "true"),
        ("include.path", "../external.config"),
        ("core.worktree", ".."),
        ("core.bare", "true"),
    ] {
        run(repo, &["config", key, value]);
        refused(repo);
        run(repo, &["config", "--unset", key]);
    }
}

#[cfg(unix)]
#[test]
fn refuses_symlinked_git_directory_objects_and_metadata() {
    use std::os::unix::fs::symlink;
    let temp = fixture();
    let repo = temp.path();
    let oid = run(repo, &["rev-parse", "HEAD"]);
    for relative in [
        ".git",
        ".git/objects",
        ".git/objects/info",
        ".git/config",
        ".git/HEAD",
        ".git/refs/heads",
        ".git/refs/heads/main",
        &format!(".git/objects/{}", &oid[..2]),
        &format!(".git/objects/{}/{}", &oid[..2], &oid[2..]),
    ] {
        let path = repo.join(relative);
        let moved = repo.join("moved");
        fs::rename(&path, &moved).unwrap();
        symlink(&moved, &path).unwrap();
        assert!(
            recent_history(repo, None, &AtomicBool::new(false)).is_err(),
            "{relative}"
        );
        fs::remove_file(&path).unwrap();
        fs::rename(&moved, path).unwrap();
    }
}

#[cfg(unix)]
#[test]
fn never_runs_signature_or_filesystem_helpers() {
    use std::os::unix::fs::PermissionsExt;
    let temp = fixture();
    let repo = temp.path();
    let raw = run(repo, &["cat-file", "commit", "HEAD"]).replace(
        "\n\nInitial",
        "\ngpgsig -----BEGIN PGP SIGNATURE-----\n \n ZmFrZQ==\n -----END PGP SIGNATURE-----\n\nInitial",
    );
    fs::write(repo.join("signed"), raw).unwrap();
    let commit = run(repo, &["hash-object", "-t", "commit", "-w", "signed"]);
    run(repo, &["update-ref", "HEAD", &commit]);
    let spy = repo.join("helper");
    fs::write(&spy, "#!/bin/sh\n: > \"$0.ran\"\nexit 1\n").unwrap();
    fs::set_permissions(&spy, fs::Permissions::from_mode(0o700)).unwrap();
    for key in ["gpg.program", "core.fsmonitor", "diff.external"] {
        run(repo, &["config", key, spy.to_str().unwrap()]);
    }
    run(repo, &["config", "log.showSignature", "true"]);
    let evidence = recent_history(repo, None, &AtomicBool::new(false)).unwrap();
    assert_eq!(evidence["commits"][0]["sha"], commit);
    assert!(!repo.join("helper.ran").exists());
}

#[test]
fn refuses_oversized_output_rather_than_returning_partial_history() {
    let temp = fixture();
    let repo = temp.path();
    fs::write(repo.join("message"), "x".repeat(64 * 1024)).unwrap();
    run(repo, &["commit", "--allow-empty", "-qF", "message"]);
    let error = recent_history(repo, None, &AtomicBool::new(false)).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::InvalidData);
}

#[test]
fn masks_spaced_assignments_and_configured_secrets_before_clipping_history() {
    let temp = fixture();
    let repo = temp.path();
    for subject in [
        "PASSWORD = \"two words\"",
        "api-key = test",
        "token : example",
        &format!("{}fixture-secret", "界".repeat(147)),
    ] {
        run(repo, &["commit", "--allow-empty", "-qm", subject]);
    }
    let evidence = recent_history(repo, None, &AtomicBool::new(false)).unwrap();
    for entry in &evidence["commits"].as_array().unwrap()[..4] {
        assert_eq!(entry["title"], "[redacted]");
    }
    assert_eq!(evidence["commits"][4]["title"], "Initial ✓");
}

#[test]
fn bounds_untrusted_subjects_and_omits_private_data() {
    let temp = fixture();
    let repo = temp.path();
    let token = format!("as_a_{}", "Q".repeat(43));
    for subject in [
        "contact me@example.invalid about /private/file",
        &token,
        "ghp_syntheticToken",
        "token: synthetic-secret",
        &"文".repeat(1200),
    ] {
        run(repo, &["commit", "--allow-empty", "-qm", subject]);
    }
    let evidence = recent_history(repo, None, &AtomicBool::new(false)).unwrap();
    let rendered = evidence.to_string();
    for private in [
        "me@example.invalid",
        "/private/file",
        &token,
        "ghp_syntheticToken",
        "synthetic-secret",
    ] {
        assert!(!rendered.contains(private));
    }
    let title = evidence["commits"][0]["title"].as_str().unwrap();
    assert!(title.starts_with('文') && title.chars().count() <= 200);
}
