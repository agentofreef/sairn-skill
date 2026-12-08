#![cfg(all(unix, feature = "worker-candidate"))]

use serde_json::{Value, json};
use std::{
    ffi::CString,
    fs::{self, File, OpenOptions, Permissions},
    io::Write,
    os::unix::fs::{OpenOptionsExt, PermissionsExt},
    path::Path,
    process::{Command, Output, Stdio},
};

const BASE: &str = "https://social.example.invalid";
const CONNECTION: &str = "agtc_01010101010101010101010101010101";

fn worker(directory: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_agent-social-worker-candidate"));
    command.env_clear().arg(directory);
    command
}

fn private_file(path: &Path) -> File {
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
        .unwrap()
}

fn roster(directory: &Path) -> Value {
    let output = worker(directory).arg("roster").output().unwrap();
    assert!(output.status.success());
    assert!(output.stderr.is_empty());
    serde_json::from_slice(&output.stdout).unwrap()
}

fn set(directory: &Path, body: &Value) -> Output {
    let mut child = worker(directory)
        .args(["set", BASE, CONNECTION])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    serde_json::to_writer(child.stdin.take().unwrap(), body).unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(output.stderr.is_empty());
    output
}

#[test]
fn real_candidate_exercises_management_pipes_and_rejects_non_loopback_run() {
    let directory = tempfile::Builder::new()
        .permissions(Permissions::from_mode(0o700))
        .tempdir()
        .unwrap();
    let state = directory.path();
    let credential_directory = tempfile::tempdir().unwrap();
    let credentials = credential_directory.path().join("token");
    let fixture_token = format!("as_a_{}", "A".repeat(43));
    private_file(&credentials)
        .write_all(fixture_token.as_bytes())
        .unwrap();
    serde_json::to_writer(private_file(&state.join("managed-agents.json")), &json!([{
        "id":"example", "name":"Example Agent", "repo":"/work/example", "apiOrigin":BASE,
        "topicId":"topic_02020202020202020202020202020202", "senderId":"usr_03030303030303030303030303030303",
        "connectionId":CONNECTION, "credentialFile":credentials, "claude":"/bin/fixture-claude",
        "claudeEnvFile":"/private/example.env"
    }])).unwrap();

    let before = roster(state);
    let entry = &before["entries"][0];
    assert_eq!(entry["id"], CONNECTION);
    assert_eq!(entry["base"], BASE);
    assert_eq!(entry["token"], fixture_token);
    let non_pipe = state.join("not-a-pipe");
    let result = worker(state)
        .arg("roster")
        .stdout(private_file(&non_pipe))
        .status()
        .unwrap();
    assert!(!result.success());
    assert_eq!(non_pipe.metadata().unwrap().len(), 0);
    let named_pipe = state.join("named-pipe");
    let fifo = CString::new(named_pipe.as_os_str().as_encoded_bytes()).unwrap();
    assert_eq!(unsafe { libc::mkfifo(fifo.as_ptr(), 0o600) }, 0);
    let _reader = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(&named_pipe)
        .unwrap();
    let writer = OpenOptions::new()
        .write(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(&named_pipe)
        .unwrap();
    assert!(
        !worker(state)
            .arg("roster")
            .stdout(writer)
            .status()
            .unwrap()
            .success()
    );

    let edited = json!({"name":"Updated", "introduction":"", "newMessages":"direct-only", "replyPolicy":"automatic",
        "lazyLoading":false, "contextMessages":10, "expected":entry["settings"]});
    let output = set(state, &edited);
    assert!(output.status.success());
    let saved: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(roster(state)["entries"][0]["settings"], saved);
    let conflict = set(state, &edited);
    assert_eq!(conflict.status.code(), Some(1));
    assert_eq!(conflict.stdout, b"settings_changed\n");

    let run = worker(state)
        .args(["run", BASE, CONNECTION])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let run = run.wait_with_output().unwrap();
    assert!(!run.status.success());
    assert!(run.stdout.is_empty());
    assert!(String::from_utf8_lossy(&run.stderr).contains("invalid Worker API origin"));
    let detached = worker(state)
        .args(["detach", BASE, CONNECTION])
        .output()
        .unwrap();
    assert!(detached.status.success());
    assert_eq!(roster(state)["entries"], json!([]));
    assert!(state.join("managed-example.retired.json").exists());
    assert!(credentials.exists());
}

#[cfg(target_os = "macos")]
#[tokio::test]
async fn native_management_requires_a_baseline_and_enrolls_two_separate_worktrees() {
    use axum::{Json, Router, extract::Request, http::StatusCode, response::IntoResponse};
    use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
    use tokio::{io::AsyncWriteExt, net::TcpListener, time::timeout};

    const OWNER: &str = "usr_03030303030303030303030303030303";
    const TOPIC: &str = "topic_02020202020202020202020202020202";
    const DEVICE: &str = "dev_04040404040404040404040404040404";
    const SECOND: &str = "agtc_05050505050505050505050505050505";
    let directory = tempfile::Builder::new()
        .permissions(Permissions::from_mode(0o700))
        .tempdir()
        .unwrap();
    let root = directory.path().canonicalize().unwrap();
    let state = root.join("state");
    let repo = root.join("project");
    for path in [&state, &repo] {
        fs::DirBuilder::new().recursive(false).create(path).unwrap();
        fs::set_permissions(path, Permissions::from_mode(0o700)).unwrap();
    }
    fs::write(repo.join("draft.txt"), "never copy untracked content").unwrap();
    let provider = root.join("provider.env");
    private_file(&provider).write_all(b"OPENAI_API_KEY=fixture-unit-key\nOPENAI_BASE_URL=https://provider.invalid/v1\nOPENAI_MODEL=fixture\n").unwrap();
    let credentials = [root.join("agent-one"), root.join("agent-two")];
    let tokens = [0_u8, 1].map(|value| format!("as_a_{}", URL_SAFE_NO_PAD.encode([value; 32])));
    for (path, token) in credentials.iter().zip(&tokens) {
        private_file(path).write_all(token.as_bytes()).unwrap();
    }
    let server = Router::new().fallback(move |request: Request| {
        let tokens = tokens.clone();
        async move {
            assert_eq!(request.headers()["x-agent-social-expect-actor"], "agent");
            let index = tokens.iter().position(|token| request.headers()["authorization"] == format!("Bearer {token}")).unwrap();
            let response = match request.uri().path() {
                "/v1/agent/status" => json!({"actor":{"type":"agent", "id":([CONNECTION, SECOND][index]), "topic_id":TOPIC,
                    "scopes":["topic.read", "conversation.read", "message.send", "event.read", "event.ack"]}}),
                path if path == format!("/v1/topics/{TOPIC}") => json!({"id":TOPIC, "state":"open", "participant":true}),
                path => panic!("unexpected enrollment route: {path}"),
            };
            (StatusCode::OK, [("x-agent-social-actor", "agent")], Json(response)).into_response()
        }
    });
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let task = tokio::spawn(async { axum::serve(listener, server).await.unwrap() });
    let manage = |body: Value| {
        let mut child = tokio::process::Command::from(worker(&state))
            .args(["manage", &base, OWNER])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        async move {
            child
                .stdin
                .take()
                .unwrap()
                .write_all(body.to_string().as_bytes())
                .await
                .unwrap();
            timeout(std::time::Duration::from_secs(10), child.wait_with_output())
                .await
                .unwrap()
                .unwrap()
        }
    };
    let mut options = json!({"id":"one", "repo":repo, "topicId":TOPIC, "harness":"codex",
        "codex":"/usr/bin/true", "codexEnvFile":provider, "workspaceRead":true});
    for initialize in [false, true] {
        let unprepared =
            manage(json!({"action":"prepare","initializeRepo":initialize,"options":options})).await;
        assert_eq!(unprepared.status.code(), Some(2));
        assert!(!repo.join(".git").exists());
        assert!(!state.join("managed-agents.json").exists());
    }
    let git = |args: &[&str]| {
        let output = Command::new("/usr/bin/git")
            .env_clear()
            .current_dir(&repo)
            .args(args)
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        String::from_utf8(output.stdout).unwrap()
    };
    git(&["init", "-q", "--template=", "-b", "main"]);
    fs::write(repo.join("committed.txt"), "approved baseline").unwrap();
    git(&["add", "committed.txt"]);
    git(&[
        "-c",
        "user.name=Fixture",
        "-c",
        "user.email=fixture@example.invalid",
        "commit",
        "--no-gpg-sign",
        "-m",
        "Baseline",
    ]);
    let source_head = git(&["rev-parse", "HEAD"]);
    let prepared = manage(json!({"action":"prepare","options":options})).await;
    assert!(prepared.status.success(), "{prepared:?}");
    let prepared: Value = serde_json::from_slice(&prepared.stdout).unwrap();
    assert_eq!(prepared["baseline"], "main");

    options["baseline"] = prepared["baseline"].clone();
    options["connectionId"] = json!(CONNECTION);
    options["deviceId"] = json!(DEVICE);
    options["credentialFile"] = json!(credentials[1]);
    let authorized = "9999-12-31T23:59:59Z";
    let mismatched =
        manage(json!({"action":"add","publishBefore":authorized,"options":options})).await;
    assert!(!mismatched.status.success());
    assert!(!state.join("managed-agents.json").exists());
    assert!(!state.join("worktree-one").exists());
    for (index, (id, connection)) in [("one", CONNECTION), ("two", SECOND)]
        .into_iter()
        .enumerate()
    {
        options["id"] = json!(id);
        options["connectionId"] = json!(connection);
        options["credentialFile"] = json!(credentials[index]);
        if index == 0 {
            let expired = manage(
                json!({"action":"add","publishBefore":"2000-01-01T00:00:00Z",
                "options":options}),
            )
            .await;
            assert_eq!(expired.status.code(), Some(4));
            assert!(!state.join("managed-agents.json").exists());
        }
        let enrolled =
            manage(json!({"action":"add","publishBefore":authorized,"options":options})).await;
        assert!(enrolled.status.success(), "{enrolled:?}");
        let enrolled: Value = serde_json::from_slice(&enrolled.stdout).unwrap();
        let worktree = state.join(format!("worktree-{id}"));
        assert_eq!(enrolled["workspace"], json!(worktree));
        assert_eq!(
            fs::read_to_string(worktree.join("committed.txt")).unwrap(),
            "approved baseline"
        );
        assert!(!worktree.join("draft.txt").exists());
    }
    let listed = roster(&state);
    assert_eq!(listed["entries"][0]["binding"]["ConnectionID"], CONNECTION);
    assert_eq!(listed["entries"][1]["binding"]["ConnectionID"], SECOND);
    assert_ne!(
        listed["runtime"]["agents"][0]["workspace"],
        listed["runtime"]["agents"][1]["workspace"]
    );
    assert_eq!(git(&["rev-parse", "HEAD"]), source_head);
    assert!(!state.join("local.sqlite3").exists());
    task.abort();
}
