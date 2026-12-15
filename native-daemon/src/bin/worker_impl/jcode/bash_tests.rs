use super::*;
use std::os::unix::fs::symlink;

fn shell(cwd: &std::path::Path, access: WorkspaceAccess) -> Shell<'_> {
    Shell {
        binary: "/private/tmp/test-jcode",
        cwd: cwd.to_str().unwrap(),
        access,
    }
}

#[tokio::test]
async fn bash_respects_the_bound_workspace_and_has_no_provider_environment() {
    let root = tempfile::tempdir_in("/private/tmp").unwrap();
    let workspace = root.path().join("checkout");
    fs::create_dir(&workspace).unwrap();
    fs::create_dir(workspace.join(".git")).unwrap();
    fs::write(workspace.join("known"), "sandboxed").unwrap();
    fs::write(root.path().join("private"), "outside").unwrap();
    symlink(root.path().join("private"), workspace.join("link")).unwrap();
    let read = shell(&workspace, WorkspaceAccess::Read);
    let full = shell(&workspace, WorkspaceAccess::Full);
    let (status, output) = read
        .run(
            "test -z \"${JCODE_HOME}${JCODE_SOCKET}${OPENAI_TOKEN}\" && /bin/cat known",
            &[],
        )
        .await
        .unwrap();
    assert!(status.success());
    assert_eq!(output, "sandboxed");
    for (runner, command) in [
        (&read, "printf data > created"),
        (&full, "printf data > .git/config"),
        (&full, "printf data > ../private"),
        (&full, "/bin/cat link"),
        (&full, "/bin/cat ../private"),
    ] {
        let (status, output) = runner.run(command, &[]).await.unwrap();
        assert!(!status.success(), "{command}");
        assert!(!output.contains("outside"));
    }
    assert!(!workspace.join("created").exists());
    assert!(!workspace.join(".git/config").exists());
    assert_eq!(fs::read(root.path().join("private")).unwrap(), b"outside");
    assert!(
        full.run("printf data > created", &[])
            .await
            .unwrap()
            .0
            .success()
    );
    assert_eq!(fs::read(workspace.join("created")).unwrap(), b"data");
    assert!(matches!(
        shell(&workspace, WorkspaceAccess::None)
            .run("true", &[])
            .await,
        Err(TurnError::Isolation)
    ));
}

#[tokio::test]
async fn bash_rejects_overrides_and_bounds_timeout_and_output() {
    let root = tempfile::tempdir_in("/private/tmp").unwrap();
    let runner = shell(root.path(), WorkspaceAccess::Full);
    for input in [
        json!({"command":"touch created", "cwd":"/"}),
        json!({"command":"touch created", "run_in_background":true}),
        json!({"command":"touch created", "timeout":0}),
        json!({"command":"touch created", "timeout":MAX_MS+1}),
        json!({"command":"/usr/bin/yes"}),
    ] {
        let reply = runner.result("sdk-1", &input, &[]).await.unwrap();
        assert_eq!(reply["call_id"], "sdk-1");
        assert!(reply["error"].is_string());
    }
    assert!(!root.path().join("created").exists());
    let input = json!({"command":"/bin/sleep 20 & echo $! > child; wait", "timeout":700});
    let reply = runner.result("sdk-2", &input, &[]).await.unwrap();
    assert!(reply["error"].as_str().unwrap().contains("timed out"));
    let child = fs::read_to_string(root.path().join("child")).unwrap();
    let pid = child.trim().parse::<libc::pid_t>().unwrap();
    assert!(pid > 1);
    assert_eq!(unsafe { libc::kill(pid, 0) }, -1);
    assert_eq!(
        std::io::Error::last_os_error().raw_os_error(),
        Some(libc::ESRCH)
    );
}
