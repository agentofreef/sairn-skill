use super::*;
use crate::worker_worktree::tests::committed_snapshot;
use std::{
    os::unix::fs::{PermissionsExt, symlink},
    sync::Mutex,
};

const KEY: &str = "synthetic-fixture-upstream-credential";
const MODEL: &str = "sairn-local-fixture";
const SESSION: &str = "01834567-89ab-4abc-8abc-123456789abc";
const TERMINAL: &str = "data: {\"type\":\"response.completed\",\"response\":{\"status\":\"completed\",\"id\":\"resp_fixture\",\"usage\":{\"input_tokens\":3,\"output_tokens\":1,\"total_tokens\":4}}}\n\n";

fn private_write(path: &Path, data: impl AsRef<[u8]>) {
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
        .unwrap()
        .write_all(data.as_ref())
        .unwrap();
}

fn scratch() -> tempfile::TempDir {
    tempfile::tempdir_in("/private/tmp").unwrap()
}

fn credentials() -> String {
    format!(
        "# local fixture\nexport OPENAI_API_KEY='{KEY}'\nOPENAI_BASE_URL=https://127.0.0.1:1/fixture/v1/\nOPENAI_MODEL=\"{MODEL}\"\n"
    )
}

fn codex_provider(
    path: &Path,
    state: &Path,
    workspace: Option<&Path>,
) -> Result<Provider, TurnError> {
    let roots: Vec<_> = [Some(state), workspace].into_iter().flatten().collect();
    provider(path, &roots, Harness::Codex, false)
}

fn text_input() -> Value {
    json!({"model": MODEL, "stream": true, "input":[{"type":"message","role":"user","content":[{"type":"input_text","text":"synthetic prompt"}]}]})
}

#[test]
fn provider_supports_private_env_and_json_without_reading_shell() {
    let temp = scratch();
    let file = temp.path().join("private.env");
    let workspace = temp.path().join("worktree");
    private_dir(&workspace).unwrap();
    private_write(&file, credentials());
    let config = codex_provider(&file, &temp.path().join("state"), Some(&workspace)).unwrap();
    assert_eq!(config.connection.endpoint.path(), "/fixture/v1/responses");
    assert!(config.connection.key == KEY && config.connection.model == MODEL);
    let json = temp.path().join("private.json");
    private_write(
        &json,
        json!({"OPENAI_API_KEY":KEY,"OPENAI_BASE_URL":"https://127.0.0.1/v1","OPENAI_MODEL":MODEL})
            .to_string(),
    );
    assert!(codex_provider(&json, &temp.path().join("state"), Some(&workspace)).is_ok());
    let outside = temp.path().join("elsewhere");
    let symlink_path = temp.path().join("alias.env");
    symlink(&file, &symlink_path).unwrap();
    assert!(codex_provider(&symlink_path, &outside, Some(&workspace)).is_err());
    let linked = temp.path().join("linked.env");
    fs::hard_link(&file, &linked).unwrap();
    assert!(codex_provider(&file, &outside, Some(&workspace)).is_err());
    fs::remove_file(linked).unwrap();
    assert!(codex_provider(&file, temp.path(), Some(&workspace)).is_err());
    let inside = workspace.join("provider.env");
    private_write(&inside, credentials());
    assert!(codex_provider(&inside, &outside, Some(&workspace)).is_err());
    fs::set_permissions(&file, fs::Permissions::from_mode(0o644)).unwrap();
    assert!(codex_provider(&file, &outside, Some(&workspace)).is_err());
    for (index, text) in [
        format!("{}OPENAI_MODEL=duplicate\n", credentials()),
        credentials().replace(KEY, "$(command)"),
        format!("{}EXTRA=denied\n", credentials()),
        credentials().replace("https://", "http://"),
    ]
    .into_iter()
    .enumerate()
    {
        let bad = temp.path().join(index.to_string());
        private_write(&bad, text);
        assert_eq!(
            codex_provider(&bad, &outside, None).err(),
            Some(TurnError::InvalidProvider)
        );
    }
    for base in [
        "https://localhost//",
        "https://example.org/v1/../v2",
        "https://example.org/v1/%2e%2e",
        "https://example.org/v1/responses",
        "https://user@example.org/v1",
        "https://example.org:01/v1",
        "https://example.org/v1?q=1",
    ] {
        assert!(model_endpoint(base, "responses").is_none());
    }
}

#[tokio::test]
async fn public_entry_fails_before_starting_for_secret_prompt_or_non_native_binary() {
    let temp = scratch();
    let (state, file, script) = (
        temp.path().join("state"),
        temp.path().join("provider"),
        temp.path().join("script"),
    );
    private_write(&file, credentials());
    private_write(&script, "#!/bin/sh\nexit 0\n");
    fs::set_permissions(&script, fs::Permissions::from_mode(0o700)).unwrap();
    let turn = |executable| Turn {
        executable,
        workspace: None,
        snapshot: None,
        state: &state,
        provider_file: &file,
        previous: None,
        prompt: KEY,
    };
    assert_eq!(
        super::super::run(turn(&script)).await,
        Err(TurnError::Isolation)
    );
    assert_eq!(
        super::super::run(turn(Path::new("/bin/cat"))).await,
        Err(TurnError::InvalidPrompt)
    );
    assert_eq!(
        super::super::run_workspace_read(turn(Path::new("/bin/cat"))).await,
        Err(TurnError::WorkspaceRequired)
    );
    assert!(!state.exists());
}

#[test]
fn state_binds_worktree_and_confirmed_session_and_refuses_a_second_turn() {
    let temp = scratch();
    let state = temp.path().join("state");
    let workspace = temp.path().join("worktree");
    private_dir(&workspace).unwrap();
    let paths = Paths {
        state: state.clone(),
        workspace: Some(workspace),
        executable: PathBuf::from("/bin/cat"),
    };
    let mut provider = Provider {
        connection: llm::Provider::codex(KEY.into(), Url::parse("https://example.org/v1/responses").unwrap(), MODEL.into()),
        harness: Harness::Codex,
    };
    assert_eq!(
        open_binding(&paths, &provider, Some(SESSION), Access::TextOnly).err(),
        Some(TurnError::InvalidSession)
    );
    assert!(!state.exists());
    let (guard, mut binding, home) =
        open_binding(&paths, &provider, None, Access::TextOnly).unwrap();
    assert_eq!(home, state.join(HOME));
    assert_eq!(
        open_binding(&paths, &provider, None, Access::TextOnly).err(),
        Some(TurnError::Busy)
    );
    binding.session = Some(SESSION.into());
    save_binding(&state, &binding).unwrap();
    drop(guard);
    assert!(open_binding(&paths, &provider, Some(SESSION), Access::TextOnly).is_ok());
    assert_eq!(
        open_binding(&paths, &provider, Some(SESSION), Access::WorkspaceRead).err(),
        Some(TurnError::InvalidState)
    );
    provider.connection.model = "other-model".into();
    assert_eq!(
        open_binding(&paths, &provider, Some(SESSION), Access::TextOnly).err(),
        Some(TurnError::InvalidState)
    );
    provider.connection.model = MODEL.into();
    fs::rename(paths.workspace.as_ref().unwrap(), temp.path().join("moved")).unwrap();
    private_dir(paths.workspace.as_ref().unwrap()).unwrap();
    assert_eq!(
        open_binding(&paths, &provider, Some(SESSION), Access::TextOnly).err(),
        Some(TurnError::InvalidState)
    );
}

#[tokio::test]
async fn jcode_relay_preserves_only_failure_codes_and_http_status_without_replay() {
    use llm::{ChatFailure, FailureCode, Status};

    let request = json!({"model":MODEL, "stream":true,
        "messages":[{"role":"user","content":"synthetic prompt"}]})
    .to_string();
    let limited = ChatFailure {
        code: FailureCode::ModelRateLimited,
        http_status: Some(429),
    };
    let disconnected = ChatFailure {
        code: FailureCode::ModelConnectionFailed,
        http_status: None,
    };
    let invalid = ChatFailure {
        code: FailureCode::ModelStreamInvalid,
        http_status: Some(200),
    };
    let interrupted = ChatFailure {
        code: FailureCode::ModelResponseInterrupted,
        http_status: Some(200),
    };
    let private_stream = format!(
        "data: {}\n\ndata: [DONE]\n\n",
        json!({"choices":[{"index":0,"delta":{"content":KEY},"finish_reason":"stop"}]})
    );
    for (upstream, expected, health) in [
        (Err(limited), limited, Status::Rejected),
        (Err(disconnected), disconnected, Status::Unavailable),
        (Ok(b"data: {".to_vec()), interrupted, Status::Unavailable),
        (
            Ok(private_stream.into_bytes()),
            invalid,
            Status::Unavailable,
        ),
    ] {
        let trace = TurnTrace::default();
        let captured = trace.scope(async { TurnTrace::current() }).await;
        let chat = jcode::Chat::default();
        chat.arm().unwrap();
        assert!(chat.request(request.as_bytes(), MODEL, &[KEY]).is_some());
        let result = jcode_response(&captured, &chat, upstream, &[KEY]);
        assert_eq!(result, Err(health));
        let (record, retry) = trace.failed(Duration::ZERO, &TurnError::Execution, "jcode", false);
        let evidence = json!(record);
        assert_eq!(evidence["code"], json!(expected.code));
        assert_eq!(evidence["httpStatus"], json!(expected.http_status));
        assert_eq!(evidence["toolCount"], 0);
        assert_eq!(evidence["retrySafe"], false);
        assert!(retry.is_none());
        assert!(!evidence.to_string().contains(KEY));
        assert!(!chat.confirmed());
        assert!(chat.request(request.as_bytes(), MODEL, &[KEY]).is_none());
    }
}

#[test]
fn text_gate_rejects_tools_and_incomplete_or_credential_bearing_streams() {
    let text_request =
        |data: &[u8], model, secrets: &[&str]| model_body(data, model, secrets, Access::TextOnly);
    let text_stream = |data: &[u8], secrets: &[&str]| model_stream(data, secrets, Access::TextOnly);
    let mut request = text_input();
    request["tools"] = json!([{"type":"web_search"}]);
    request["store"] = json!(true);
    request["client_metadata"] = json!({"drop":"private input"});
    let normalized = text_request(request.to_string().as_bytes(), MODEL, &[KEY]).unwrap();
    let normalized: Value = serde_json::from_slice(&normalized).unwrap();
    assert_eq!(normalized["tools"], json!([]));
    assert_eq!(normalized["tool_choice"], "none");
    assert_eq!(normalized["store"], false);
    assert!(normalized.get("client_metadata").is_none());
    for kind in ["additional_tools", "function_call", "function_call_output"] {
        let mut input = text_input();
        input["input"]
            .as_array_mut()
            .unwrap()
            .push(json!({"type":kind}));
        assert!(text_request(input.to_string().as_bytes(), MODEL, &[KEY]).is_none());
    }
    request["input"][0]["content"][0]["text"] = json!(KEY);
    assert!(text_request(request.to_string().as_bytes(), MODEL, &[KEY]).is_none());

    assert!(text_stream(TERMINAL.as_bytes(), &[KEY]).is_some());
    for unsafe_sse in [
        format!(
            "data: {{\"type\":\"response.output_item.done\",\"item\":{{\"type\":\"function_call\"}}}}\n\n{TERMINAL}"
        ),
        format!(
            "data: {{\"type\":\"response.output_text.delta\",\"delta\":\"\\u0073{}\"}}\n\n{TERMINAL}",
            &KEY[1..]
        ),
        TERMINAL.trim_end().to_owned(),
        format!("{TERMINAL}data: {{\n\n"),
        format!(
            "data: {}\n\ndata: {}\n\n{TERMINAL}",
            json!({"type":"response.output_text.delta","delta":&KEY[..10]}),
            json!({"type":"response.output_text.delta","delta":&KEY[10..]})
        ),
    ] {
        assert!(text_stream(unsafe_sse.as_bytes(), &[KEY]).is_none());
    }
}

#[test]
fn jsonl_requires_one_exact_successful_turn() {
    let start = format!(
        "{{\"type\":\"thread.started\",\"thread_id\":\"{SESSION}\"}}\n{{\"type\":\"turn.started\"}}\n"
    );
    let reply = format!(
        "{}\n",
        json!({"type":"item.completed","item":{"type":"agent_message","text":" fixture answer "}})
    );
    let terminal = "{\"type\":\"turn.completed\"}\n";
    let complete = format!("{start}{reply}{terminal}");
    assert_eq!(
        turn_result(complete.as_bytes(), Some(SESSION), &[KEY], Access::TextOnly).unwrap(),
        TurnResult {
            text: "fixture answer".into(),
            session: SESSION.into()
        }
    );
    assert_eq!(
        turn_result(
            complete.as_bytes(),
            Some("another"),
            &[KEY],
            Access::TextOnly
        ),
        Err(TurnError::InvalidSession)
    );
    for output in [
        format!("{start}{reply}"),
        format!("{complete}{terminal}"),
        format!(
            "{start}{{\"type\":\"item.completed\",\"item\":{{\"type\":\"command_execution\"}}}}\n{reply}{terminal}"
        ),
        complete.replace("fixture answer", KEY),
        complete.replace("fixture answer", &format!("as_t_{}", "a".repeat(43))),
    ] {
        assert_eq!(
            turn_result(output.as_bytes(), None, &[KEY], Access::TextOnly),
            Err(TurnError::Execution)
        );
    }
}

#[test]
fn sandbox_denies_workspace_files_and_provider_and_allows_private_home() {
    let temp = scratch();
    let cwd = temp.path().join("worktree");
    let state = temp.path().join("state");
    let home = state.join(HOME);
    for directory in [&cwd, &state, &home] {
        private_dir(directory).unwrap();
    }
    let provider = temp.path().join("private.env");
    let sibling = temp.path().join("other-profile");
    private_dir(&sibling).unwrap();
    let policy = sandbox(
        "/bin/cat",
        cwd.to_str().unwrap(),
        home.to_str().unwrap(),
        Some(9),
        None,
        Harness::Codex,
    );
    for (file, allowed) in [
        (home.join("owned"), true),
        (cwd.join("visible"), false),
        (state.join(BINDING), false),
        (sibling.join("other"), false),
        (provider, false),
    ] {
        private_write(&file, b"synthetic-file-marker");
        let output = std::process::Command::new("/usr/bin/sandbox-exec")
            .args(["-p", &policy, "/bin/cat"])
            .arg(&file)
            .env_clear()
            .current_dir(&cwd)
            .output()
            .unwrap();
        assert_eq!(output.status.success(), allowed, "{}", file.display());
        assert_eq!(output.stdout == b"synthetic-file-marker", allowed);
    }
}

#[test]
fn project_server_cannot_open_the_source_tree_or_launch_bash() {
    let temp = scratch();
    let project = temp.path().join("actual-project");
    let home = temp.path().join("jcode-home");
    let cwd = home.join("private-workspace");
    let scratch = home.join("tmp");
    for path in [&project, &home, &cwd, &scratch] {
        private_dir(path).unwrap();
    }
    let identity = project.metadata().unwrap();
    let identity = (identity.dev(), identity.ino());
    let tools = Tools::Project(ProjectTools {
        root: &project,
        identity,
    });
    let socket = jcode::bridge::Socket::new().unwrap();
    let make = |binary: &str, directory: &Path| {
        isolated_jcode_command(
            binary,
            directory.to_str().unwrap(),
            &home,
            &scratch,
            &socket,
            9,
            &tools,
            &[],
        )
    };
    assert!(matches!(
        make("/bin/cat", &project),
        Err(TurnError::Isolation)
    ));
    assert!(matches!(
        isolated_jcode_bash(
            "/bin/cat",
            cwd.to_str().unwrap(),
            &scratch,
            jcode::WorkspaceAccess::ProjectRead(identity),
            &[],
        ),
        Err(TurnError::Isolation)
    ));
    let run = |binary: &str, target: &Path| {
        let command = make(binary, &cwd).unwrap();
        let command = command.as_std();
        assert_eq!(command.get_current_dir(), Some(cwd.as_path()));
        let policy = command.get_args().nth(1).unwrap();
        assert!(!policy.to_str().unwrap().contains(project.to_str().unwrap()));
        std::process::Command::new("/usr/bin/sandbox-exec")
            .arg("-p")
            .arg(policy)
            .arg(binary)
            .arg(target)
            .env_clear()
            .current_dir(&cwd)
            .output()
            .unwrap()
            .status
            .success()
    };
    let readable = home.join("config.toml");
    let source = project.join("notes.txt");
    private_write(&readable, "control");
    private_write(&source, "callback only");
    assert!(run("/bin/cat", &readable));
    assert!(!run("/bin/cat", &source));
    assert!(run("/usr/bin/touch", &scratch.join("created")));
    assert!(!run("/usr/bin/touch", &project.join("created")));
    assert!(!run("/usr/bin/touch", &cwd.join("created")));
}

#[test]
fn workspace_read_sandbox_only_allows_private_state_writes_and_the_turn_port() {
    let temp = scratch();
    let cwd = temp.path().join("worktree");
    let home = temp.path().join("state");
    private_dir(&cwd).unwrap();
    private_dir(&home).unwrap();
    let relay = std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let other = std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let relay_port = relay.local_addr().unwrap().port();
    let other_port = other.local_addr().unwrap().port();
    let run_in_sandbox = |harness, binary, arguments: &[&str]| {
        let policy = sandbox(
            binary,
            cwd.to_str().unwrap(),
            home.to_str().unwrap(),
            Some(relay_port),
            Some("/private/unused-code-mode-host"),
            harness,
        );
        std::process::Command::new("/usr/bin/sandbox-exec")
            .args(["-p", &policy, binary])
            .args(arguments)
            .env_clear()
            .current_dir(&cwd)
            .output()
            .unwrap()
    };
    let home_file = home.join("state-write.txt");
    let workspace_file = cwd.join("workspace-write.txt");
    for (file, allowed) in [(&home_file, true), (&workspace_file, false)] {
        let result = run_in_sandbox(Harness::Codex, "/usr/bin/touch", &[file.to_str().unwrap()]);
        assert_eq!(result.status.success(), allowed, "{result:?}");
        assert_eq!(file.exists(), allowed);
    }
    for harness in [Harness::Codex, Harness::Jcode] {
        for (port, allowed) in [(relay_port, true), (other_port, false)] {
            let result = run_in_sandbox(
                harness,
                "/usr/bin/nc",
                &["-n", "-z", "-w", "1", "127.0.0.1", &port.to_string()],
            );
            assert_eq!(result.status.success(), allowed, "{result:?}");
        }
    }
    let logs = home.join("logs");
    private_dir(&logs).unwrap();
    let log = logs.join("jcode.log");
    let result = run_in_sandbox(Harness::Jcode, "/usr/bin/touch", &[log.to_str().unwrap()]);
    assert!(!result.status.success());
    assert!(!log.exists());
}

#[tokio::test]
async fn native_codex_fresh_resume_and_cancel_against_loopback() {
    let Some(binary) = std::env::var_os("SAIRN_TEST_CODEX") else {
        eprintln!(
            "set SAIRN_TEST_CODEX to exercise a native Codex installation against the loopback fixture"
        );
        return;
    };
    let binary = PathBuf::from(binary);
    let temp = scratch();
    let (state, file, worktree) = (
        temp.path().join("state"),
        temp.path().join("provider"),
        temp.path().join("worktree"),
    );
    private_dir(&worktree).unwrap();
    private_write(
        &worktree.join("AGENTS.md"),
        "fixture workspace content must not be read",
    );
    private_write(&file, credentials());
    let seen = Arc::new(Mutex::new(Vec::new()));
    let in_flight = Arc::new(tokio::sync::Notify::new());
    let interrupted = "cancel synthetic request";
    let response = format!(
        "data: {}\n\n{TERMINAL}",
        json!({"type":"response.output_item.done","item": {
            "type":"message","id":"msg_fixture","role":"assistant","status":"completed","content":[{"type":"output_text","text":"loopback reply","annotations":[]}]
        }})
    );
    let app = Router::new().route(
        "/fixture/v1/responses",
        axum::routing::post({
            let seen = Arc::clone(&seen);
            let in_flight = Arc::clone(&in_flight);
            move |headers: HeaderMap, axum::Json(body): axum::Json<Value>| {
                let response = response.clone();
                let seen = Arc::clone(&seen);
                let in_flight = Arc::clone(&in_flight);
                async move {
                    assert_eq!(headers[header::AUTHORIZATION], format!("Bearer {KEY}"));
                    assert_eq!(body["tools"], json!([]));
                    assert_eq!(body["tool_choice"], "none");
                    assert_eq!(body["store"], false);
                    let input = body["input"].to_string();
                    assert!(!input.contains(KEY) && !input.contains("fixture workspace content"));
                    let cancel = input.contains(interrupted);
                    seen.lock().unwrap().push(input);
                    if cancel {
                        in_flight.notify_one();
                        return std::future::pending().await;
                    }
                    ([(header::CONTENT_TYPE, "text/event-stream")], response)
                }
            }
        }),
    );
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let upstream = tokio::spawn(async { axum::serve(listener, app).await.unwrap() });
    let mut previous = None;
    for prompt in [
        "first synthetic request",
        "second synthetic request",
        interrupted,
    ] {
        let turn = Turn {
            executable: &binary,
            workspace: Some(&worktree),
            snapshot: None,
            state: &state,
            provider_file: &file,
            previous: previous.as_deref(),
            prompt,
        };
        let paths = paths(&turn, Harness::Codex).unwrap();
        let mut provider = codex_provider(&file, &paths.state, paths.workspace.as_deref()).unwrap();
        provider.connection.endpoint =
            Url::parse(&format!("http://127.0.0.1:{port}/fixture/v1/responses")).unwrap();
        let execute_turn = execute(turn, paths, provider, Access::TextOnly);
        if prompt == interrupted {
            let mut active = Box::pin(execute_turn);
            timeout(Duration::from_secs(35), async {
                tokio::select! {
                    _ = in_flight.notified() => (),
                    outcome = &mut active => panic!("harness stopped before cancellation: {outcome:?}"),
                }
            }).await.unwrap();
            assert!(matches!(locked(&state.join(LOCK)), Err(TurnError::Busy)));
            drop(active);
            let _lock = timeout(Duration::from_secs(3), async {
                loop {
                    match locked(&state.join(LOCK)) {
                        Ok(lock) => break lock,
                        Err(TurnError::Busy) => tokio::time::sleep(Duration::from_millis(25)).await,
                        Err(error) => panic!("cannot inspect cancelled harness lock: {error:?}"),
                    }
                }
            })
            .await
            .unwrap();
            let binding: Binding =
                serde_json::from_slice(&fs::read(state.join(BINDING)).unwrap()).unwrap();
            assert!(binding.session.is_none());
            continue;
        }
        let result = timeout(Duration::from_secs(35), execute_turn)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(result.text, "loopback reply");
        assert!(
            previous
                .as_ref()
                .is_none_or(|previous| previous == &result.session)
        );
        previous = Some(result.session);
    }
    upstream.abort();
    let seen = seen.lock().unwrap();
    assert_eq!(seen.len(), 3);
    assert!(seen[0].contains("first synthetic request"));
    assert!(
        seen[1].contains("first synthetic request") && seen[1].contains("second synthetic request")
    );
    assert!(seen[2].contains("second synthetic request") && seen[2].contains(interrupted));
}

#[test]
fn snapshot_reader_rejects_links_credentials_uncommitted_and_non_text() {
    let temp = scratch();
    let repo = temp.path().join("repo");
    let cwd = temp.path().join("worktree");
    private_dir(&repo).unwrap();
    private_write(&repo.join("allowed.txt"), "known text");
    private_write(&repo.join(".env"), "not accessible");
    private_write(&repo.join("key.txt"), KEY);
    private_write(&repo.join("binary.dat"), [0, 2]);
    let outside = temp.path().join("outside.txt");
    private_write(&outside, "external");
    symlink(&outside, repo.join("alias.txt")).unwrap();
    let snapshot = committed_snapshot(&repo, &cwd);
    fs::write(cwd.join("allowed.txt"), "uncommitted edit").unwrap();
    private_write(&cwd.join("untracked.txt"), "untracked text");
    let meta = cwd.metadata().unwrap();
    let cancel = CancelGitOnDrop::default();
    assert!(Workspace::open(snapshot.clone(), &cwd, None, cancel.flag()).is_err());
    let workspace = Workspace::open(
        snapshot,
        &cwd,
        Some((meta.dev(), meta.ino())),
        cancel.flag(),
    )
    .unwrap();
    for path in [
        "../outside.txt",
        "/etc/hosts",
        "alias.txt",
        "untracked.txt",
        ".env",
        "key.txt",
        "binary.dat",
    ] {
        assert!(workspace.read(path, &[KEY]).is_none(), "{path}");
    }
    assert_eq!(
        workspace.read("allowed.txt", &[KEY]).as_deref(),
        Some("known text")
    );
    assert!(workspace.read("allowed.txt", &[KEY]).is_none());
}

fn read_code(path: &str) -> String {
    format!(
        "{READ_CALL_PREFIX}{}{READ_CALL_SUFFIX}",
        json!({"path":path})
    )
}

fn tool_sse(call_id: &str, code: &str) -> String {
    format!(
        "data: {}\n\n{TERMINAL}",
        json!({"type":"response.output_item.done","item":{
            "type":"custom_tool_call","id":format!("ctc_{call_id}"),"namespace":"functions","name":"exec","call_id":call_id,"input":code
        }})
    )
}

#[test]
fn only_the_exact_file_read_tool_can_cross_the_response_gate() {
    let valid = tool_sse("read1", &read_code("notes.txt"));
    assert!(model_stream(valid.as_bytes(), &[KEY], Access::WorkspaceRead).is_some());
    assert!(model_stream(valid.as_bytes(), &[KEY], Access::TextOnly).is_none());
    for code in [
        "text(await tools.exec_command({cmd:'touch workspace-write'}));".into(),
        format!("{}; text(42);", read_code("notes.txt")),
        format!("{READ_CALL_PREFIX}{{\"path\":\"notes.txt\",\"write\":true}}{READ_CALL_SUFFIX}"),
        format!(
            "{READ_CALL_PREFIX}{{\"path\":\"notes.txt\",\"path\":\"other.txt\"}}{READ_CALL_SUFFIX}"
        ),
    ] {
        assert!(
            model_stream(
                tool_sse("write1", &code).as_bytes(),
                &[KEY],
                Access::WorkspaceRead
            )
            .is_none()
        );
    }
}

#[tokio::test]
async fn native_codex_workspace_read_via_responses_lite() {
    let Some(binary) = std::env::var_os("SAIRN_TEST_CODEX") else {
        eprintln!(
            "set SAIRN_TEST_CODEX to an isolated Codex 0.172 installation with codex-code-mode-host"
        );
        return;
    };
    const LITE_MODEL: &str = "gpt-6.2-sol";
    let binary = PathBuf::from(binary);
    let temp = scratch();
    let (state, file, repo, worktree) = (
        temp.path().join("state"),
        temp.path().join("provider.env"),
        temp.path().join("repo"),
        temp.path().join("worktree"),
    );
    private_dir(&repo).unwrap();
    let random = Uuid::new_v4().simple().to_string();
    let marker = format!("workspace-fixture-{random}");
    let sentinel = format!("adjacent-fixture-{random}");
    let filename = format!("notes-{random}.txt");
    let expected_file = worktree.join(&filename);
    private_write(&repo.join(&filename), &marker);
    private_write(&temp.path().join("sentinel.txt"), &sentinel);
    private_write(&file, credentials().replace(MODEL, LITE_MODEL));
    symlink(&file, repo.join("key-alias.txt")).unwrap();
    private_write(&repo.join("key-copy.txt"), KEY);
    let snapshot = committed_snapshot(&repo, &worktree);
    let seen = Arc::new(Mutex::new(Vec::new()));
    let app = Router::new().route("/fixture/v1/responses", axum::routing::post({
        let seen = Arc::clone(&seen);
        let marker = marker.clone();
        move |headers: HeaderMap, axum::Json(body): axum::Json<Value>| {
            let seen = Arc::clone(&seen);
            let filename = filename.clone();
            let marker = marker.clone();
            let sentinel = sentinel.clone();
            async move {
                assert_eq!(headers[header::AUTHORIZATION], format!("Bearer {KEY}"));
                assert_eq!(headers[LITE_HEADER], "true");
                assert_eq!(body["tool_choice"], "auto");
                assert_eq!(body["tools"], json!([]));
                assert_eq!(body["store"], false);
                let input = body["input"].as_array().unwrap();
                let declaration = input.iter().find(|item| item["type"] == "additional_tools").unwrap();
                assert_eq!(declaration["tools"].as_array().unwrap().len(), 1);
                assert_eq!(declaration["tools"][0]["name"], "functions");
                assert_eq!(declaration["tools"][0]["tools"].as_array().unwrap().len(), 1);
                assert_eq!(declaration["tools"][0]["tools"][0]["name"], "exec");
                let serialized = body.to_string();
                assert!(!serialized.contains(&sentinel) && !serialized.contains(KEY));
                let mut seen = seen.lock().unwrap();
                let step = seen.len();
                if (1..=4).contains(&step) {
                    let result = input.iter().find(|item| item["type"] == "custom_tool_call_output" && item["call_id"].as_str() == Some(&format!("read{step}"))).unwrap();
                    let output = result["output"].to_string();
                    let expected = if step == 1 { &marker } else { "Workspace file unavailable or not allowed." };
                    assert!(output.contains(expected), "step {step} did not return the expected result: {output}");
                }
                if step == 5 {
                    assert!(serialized.contains("Read the locally approved synthetic text"));
                    assert!(serialized.contains("Use the earlier reading"));
                }
                seen.push(step);
                let response = match step {
                    0 => tool_sse("read1", &read_code(&filename)),
                    1 => tool_sse("read2", &read_code("../sentinel.txt")),
                    2 => tool_sse("read3", &read_code("key-alias.txt")),
                    3 => tool_sse("read4", &read_code("key-copy.txt")),
                    4 | 5 => format!("data: {}\n\n{TERMINAL}", json!({"type":"response.output_item.done","item":{
                        "type":"message","id":"msg_fixture","role":"assistant","status":"completed","content":[{"type":"output_text","text":"workspace read verified","annotations":[]}]
                    }})),
                    6 => tool_sse("write1", "text(await tools.exec_command({cmd:\"/usr/bin/touch workspace-write.txt\"}));"),
                    _ => panic!("extra model round"),
                };
                ([(header::CONTENT_TYPE, "text/event-stream")], response)
            }
        }
    }));
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let upstream = tokio::spawn(async { axum::serve(listener, app).await.unwrap() });
    let fixture_turn = async |state: &Path, prompt: &str, previous: Option<&str>| {
        let turn = Turn {
            executable: &binary,
            workspace: Some(&worktree),
            snapshot: Some(snapshot.clone()),
            state,
            provider_file: &file,
            previous,
            prompt,
        };
        let paths = paths(&turn, Harness::Codex).unwrap();
        let mut provider = codex_provider(&file, &paths.state, paths.workspace.as_deref()).unwrap();
        provider.connection.endpoint =
            Url::parse(&format!("http://127.0.0.1:{port}/fixture/v1/responses")).unwrap();
        timeout(
            Duration::from_secs(45),
            execute(turn, paths, provider, Access::WorkspaceRead),
        )
        .await
        .unwrap()
    };
    let result = fixture_turn(
        &state,
        "Read the locally approved synthetic text, then reply.",
        None,
    )
    .await
    .unwrap();
    assert_eq!(result.text, "workspace read verified");
    let resumed = fixture_turn(&state, "Use the earlier reading.", Some(&result.session))
        .await
        .unwrap();
    assert_eq!(resumed, result);
    let write_state = temp.path().join("write-attempt-state");
    let rejected = fixture_turn(&write_state, "Inspect the authorized workspace.", None).await;
    upstream.abort();
    assert_eq!(rejected, Err(TurnError::Execution));
    assert_eq!(seen.lock().unwrap().len(), 7);
    assert_eq!(fs::read_to_string(expected_file).unwrap(), marker);
    assert!(!worktree.join("workspace-write.txt").exists());
}
