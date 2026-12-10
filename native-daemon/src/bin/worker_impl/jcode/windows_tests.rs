use super::*;
use crate::jcode::WorkspaceAccess;
const FIXTURE_KEY: &str = "fixture-only";
use axum::{
    Json, Router,
    http::{HeaderMap, header},
    routing::post,
};
use serde_json::json;
use std::{net::Ipv4Addr, sync::Mutex};

fn directory(path: PathBuf) -> PathBuf {
    ipc::private_dir(&path, true).unwrap();
    path
}

struct Layout {
    _root: tempfile::TempDir,
    runtime: PathBuf,
    repo: PathBuf,
    checkout: PathBuf,
    state: PathBuf,
    binary: PathBuf,
    provider: PathBuf,
}

impl Layout {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let absolute = directory(root.path().canonicalize().unwrap().join("fixture"));
        let config = directory(absolute.join("config"));
        let runtime = directory(absolute.join("state"));
        let repo = directory(config.join("project with spaces"));
        let checkout = directory(runtime.join("worktree-alias"));
        let scope = directory(runtime.join("native-sessions-alias"));
        let state = directory(scope.join("test-scope"));
        let binary = directory(absolute.join("bin")).join("jcode.exe");
        let provider = directory(config.join("secrets")).join("auth.env");
        Self {
            _root: root,
            runtime,
            repo,
            checkout,
            state,
            binary,
            provider,
        }
    }

    fn turn<'a>(&'a self, prompt: &'a str, previous: Option<&'a str>) -> Turn<'a> {
        Turn {
            executable: &self.binary,
            workspace: Some(&self.checkout),
            snapshot: None,
            state: &self.state,
            provider_file: &self.provider,
            previous,
            prompt,
        }
    }

    async fn run(&self, prompt: &str, previous: Option<&str>) -> Result<TurnResult, TurnError> {
        crate::jcode::run(
            self.turn(prompt, previous),
            WorkspaceAccess::None,
            &self.runtime,
            &self.repo,
            true,
        )
        .await
    }

    fn check_clean(&self) {
        assert!(fs::read_dir(&self.state).unwrap().all(|entry| {
            matches!(
                entry.unwrap().file_name().to_str(),
                Some("turn.lock" | "binding.json")
            )
        }));
    }
}

fn config(base: &str, token: &str) -> String {
    format!("OPENAI_TOKEN={token}\nOPENAI_BASE_URL={base}\nJCODE_MODEL=fixture-model\n")
}

#[test]
fn only_the_release_worker_accepts_a_production_origin() {
    assert!(crate::fixture::supports_base("https://sairn.example", true));
    assert!(!crate::fixture::supports_base(
        "https://sairn.example",
        false
    ));
    assert!(!crate::fixture::supports_base(
        "http://sairn.example:8080",
        true
    ));
}

#[test]
fn checkout_is_a_held_runtime_child_but_not_the_jcode_state_or_config() {
    let layout = Layout::new();
    let raw = config("http://127.0.0.1:8088/v1", FIXTURE_KEY);
    write_private(&layout.provider, raw.as_bytes()).unwrap();
    write_private(&layout.binary, b"not the pinned executable").unwrap();
    let boundary = Boundary::open(&layout.runtime, &layout.repo, Some(&layout.checkout)).unwrap();
    assert_eq!(
        boundary.provider(&layout.provider, true).unwrap().model,
        "fixture-model"
    );
    assert_eq!(
        verify_binary(&boundary.executable(&layout.binary).unwrap().file),
        Err(TurnError::JcodeStockRequired)
    );
    assert!(boundary.turn_state(&layout.state).is_ok());
    assert!(fs::rename(&layout.checkout, layout.runtime.join("renamed-checkout")).is_err());
    assert!(Boundary::open(&layout.runtime, &layout.checkout, None).is_err());
    assert!(Boundary::open(&layout.runtime, layout.runtime.parent().unwrap(), None).is_err());
    assert!(Boundary::open(&layout.runtime, &layout.repo, Some(&layout.runtime)).is_err());
    assert!(Boundary::open(&layout.runtime, &layout.repo, Some(&layout.repo)).is_err());
    for blocked in [&layout.runtime, &layout.repo, &layout.checkout] {
        assert!(boundary.turn_state(blocked).is_err());
        let auth = blocked.join("auth.env");
        let binary = blocked.join("jcode.exe");
        write_private(&auth, raw.as_bytes()).unwrap();
        write_private(&binary, b"not the pinned executable").unwrap();
        assert!(matches!(
            boundary.provider(&auth, true),
            Err(TurnError::InvalidProvider)
        ));
        assert!(matches!(
            boundary.executable(&binary),
            Err(TurnError::JcodeStockRequired)
        ));
    }
    let nested = directory(layout.checkout.join("nested state"));
    assert!(boundary.turn_state(&nested).is_err());
}

#[tokio::test]
async fn refuses_unpinned_binaries_unsafe_prompts_and_workspace_tools() {
    let layout = Layout::new();
    write_private(
        &layout.provider,
        config("https://models.example/v1", "fixture-key").as_bytes(),
    )
    .unwrap();
    write_private(&layout.binary, b"wrong executable").unwrap();
    assert_eq!(
        validate_setup(
            &layout.binary,
            &layout.provider,
            &layout.runtime,
            &layout.repo,
            false
        )
        .await,
        Err(TurnError::JcodeStockRequired)
    );
    assert_eq!(
        crate::jcode::run(
            layout.turn("synthetic", None),
            WorkspaceAccess::None,
            &layout.runtime,
            &layout.repo,
            false
        )
        .await,
        Err(TurnError::JcodeStockRequired)
    );
    for access in [WorkspaceAccess::Read, WorkspaceAccess::Full] {
        assert_eq!(
            crate::jcode::run(
                layout.turn("synthetic", None),
                access,
                &layout.runtime,
                &layout.repo,
                true
            )
            .await,
            Err(TurnError::ToolUnavailable)
        );
    }
    for prompt in [" \n\t", "private fixture-key", &"x".repeat(MAX_PROMPT + 1)] {
        assert_eq!(
            layout.run(prompt, None).await,
            Err(TurnError::InvalidPrompt)
        );
    }
    assert!(
        fs::read_dir(&layout.state)
            .unwrap()
            .all(|entry| { entry.unwrap().file_name() == "turn.lock" })
    );
}

#[test]
fn provider_requires_https_except_the_explicit_local_fixture() {
    let parse = |base, key, allow_loopback| {
        Provider::explicit(config(base, key).as_bytes(), allow_loopback).ok()
    };
    assert_eq!(
        parse("https://models.example/openai/v1/", "fixture-key", false)
            .unwrap()
            .endpoint
            .as_str(),
        "https://models.example/openai/v1/chat/completions"
    );
    let local = "http://127.0.0.1:8088/v1";
    assert!(parse(local, FIXTURE_KEY, true).is_some());
    assert!(parse(local, FIXTURE_KEY, false).is_none());
    assert!(parse(local, "other-key", true).is_none());
    for base in [
        "http://localhost:8088/v1",
        "http://127.1:8088/v1",
        "http://127.0.0.1:8088/v1/",
        "http://127.0.0.1:8088/v1?remote=1",
        "https://name@models.example/v1",
        "https://models.example/v1?token=secret",
        "https://models.example/v1/chat/completions",
    ] {
        assert!(parse(base, FIXTURE_KEY, true).is_none());
    }
    assert!(parse("https://models.example/v1", "key\tvalue", false).is_none());
}

#[test]
fn rotating_the_provider_credential_discards_the_session_without_crossing_worktrees() {
    let layout = Layout::new();
    let boundary = Boundary::open(&layout.runtime, &layout.repo, Some(&layout.checkout)).unwrap();
    let state = boundary.turn_state(&layout.state).unwrap();
    let _lock = state.lock_jcode_turn().unwrap();
    let provider = |key| {
        Provider::explicit(config("https://models.example/v1", key).as_bytes(), false).unwrap()
    };
    let original = provider("first-test-credential");
    let changed = provider("different-test-credential");
    let id = "session_20261208_000001_000001_test";
    let binding = Binding {
        scope: Scope::new(&boundary, &original),
        session: Some(SavedSession {
            snapshot: json!({"id":id}),
            journal: vec![],
            prompts: PromptRefs::default(),
        }),
    };
    binding.save(&state).unwrap();
    assert!(
        Binding::open(&state, Scope::new(&boundary, &original), Some(id))
            .unwrap()
            .session
            .is_some()
    );
    assert!(
        Binding::open(&state, Scope::new(&boundary, &changed), Some(id))
            .unwrap()
            .session
            .is_none()
    );
    let mut other_workspace = Scope::new(&boundary, &changed);
    other_workspace.workspace = None;
    assert!(matches!(
        Binding::open(&state, other_workspace, Some(id)),
        Err(TurnError::InvalidState)
    ));
    let raw = state.read(c"binding.json").unwrap().unwrap().to_string();
    assert!(!raw.contains(&original.key) && !raw.contains(&changed.key));
}

#[test]
fn jcode_turn_recovers_only_its_private_binding_temp() {
    let layout = Layout::new();
    let state = State::open(&layout.state).unwrap();
    let temporary = layout.state.join(".jcode-binding.tmp");
    let unrelated = layout.state.join(".worker-unrelated.tmp");
    write_private(&unrelated, b"unrelated record").unwrap();

    {
        let _lock = state.lock_jcode_turn().unwrap();
        state.write(c"binding.json", &"confirmed").unwrap();
        write_private(&temporary, b"interrupted binding").unwrap();
        assert_eq!(
            state
                .write(c"binding.json", &"uncommitted")
                .unwrap_err()
                .kind(),
            io::ErrorKind::AlreadyExists
        );
        assert_eq!(
            state.lock_jcode_turn().unwrap_err().kind(),
            io::ErrorKind::WouldBlock
        );
        assert!(temporary.is_file());
    }

    let lock = state.lock_jcode_turn().unwrap();
    assert!(!temporary.exists());
    assert!(unrelated.is_file());
    assert_eq!(state.read(c"binding.json").unwrap().unwrap(), "confirmed");
    drop(lock);

    fs::hard_link(&unrelated, &temporary).unwrap();
    assert_eq!(
        state.lock_jcode_turn().unwrap_err().kind(),
        io::ErrorKind::PermissionDenied
    );
    assert!(temporary.is_file() && unrelated.is_file());
}

#[test]
fn cleans_previous_scratch_and_does_not_adopt_an_untrusted_directory() {
    let layout = Layout::new();
    let state = State::open(&layout.state).unwrap();
    let _lock = state.lock(c"turn.lock", Duration::ZERO).unwrap();
    let previous = directory(layout.state.join(SCRATCH_NAME));
    write_private(&previous.join("leftover.json"), b"old turn").unwrap();
    let scratch = Scratch::new(&layout.state).unwrap();
    assert_eq!(fs::read_dir(&scratch.path).unwrap().count(), 0);
    scratch.close().unwrap();
    fs::create_dir(&previous).unwrap();
    assert!(matches!(
        Scratch::new(&layout.state),
        Err(TurnError::Isolation)
    ));
    assert!(previous.is_dir());
}

#[test]
fn reads_and_preserves_only_bounded_download_zone_marks() {
    let layout = Layout::new();
    let raw = b"[ZoneTransfer]\r\nZoneId=3\r\n";
    write_private(&layout.binary, b"synthetic executable").unwrap();
    assert!(read_zone_mark(&layout.binary).unwrap().is_none());
    write_zone_mark(&layout.binary, raw).unwrap();
    assert_eq!(
        read_zone_mark(&layout.binary).unwrap().as_deref(),
        Some(raw.as_slice())
    );
    assert!(write_zone_mark(&layout.binary, b"replacement").is_err());
}

#[test]
fn argv_contains_only_fixed_flags_the_session_id_and_an_opaque_reference() {
    let location = Path::new(r"C:\SAIRN private scratch");
    let secret_prompt = "a synthetic test prompt that must not be in argv";
    let prompt_id = PromptRefs::default().add(secret_prompt);
    let child = command(
        location,
        location,
        location,
        location,
        Some("session-1"),
        "127.0.0.1:4088",
        prompt_id,
    )
    .unwrap();
    let command = child.as_std();
    let arguments = command.get_args().collect::<Vec<_>>();
    assert_eq!(arguments.len(), 16);
    assert_eq!(
        arguments[10..15],
        ["--resume", "session-1", "run", "--json", "--"]
    );
    assert_eq!(arguments[15], OsStr::new(&reference(prompt_id)));
    assert!(
        arguments
            .iter()
            .all(|argument| !argument.to_string_lossy().contains(secret_prompt))
    );
    assert!(
        command
            .get_envs()
            .all(|(name, _)| { !name.to_string_lossy().contains("OPENAI") })
    );
}

#[tokio::test]
async fn local_traffic_must_belong_to_the_exact_process() {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let SocketAddr::V4(address) = listener.local_addr().unwrap() else {
        panic!("IPv4 required")
    };
    let _client = tokio::net::TcpStream::connect(address).await.unwrap();
    let (_server, SocketAddr::V4(peer)) = listener.accept().await.unwrap() else {
        panic!("IPv4 required")
    };
    assert!(relay::owns_connection(std::process::id(), peer, address));
    assert!(!relay::owns_connection(u32::MAX, peer, address));
}

fn event(delta: Value, reason: &str) -> String {
    let payload = json!({"id":"fixture", "object":"chat.completion.chunk", "model":"fixture-model", "choices":[{"index":0,"delta":delta,"finish_reason":reason}]});
    format!("data: {payload}\n\ndata: [DONE]\n\n")
}

#[test]
fn text_only_relay_never_admits_tool_definitions_or_finishes() {
    let chat = Chat::text_only();
    chat.arm().unwrap();
    let mut request = json!({"stream":true,"model":"fixture-model","messages":[{"role":"user","content":"synthetic"}]});
    request["tools"] = json!([{"type":"function","function":{"name":"shell"}}]);
    assert!(
        chat.request(&serde_json::to_vec(&request).unwrap(), "fixture-model", &[])
            .is_none()
    );
    request["tools"] = json!([]);
    assert!(
        chat.request(&serde_json::to_vec(&request).unwrap(), "fixture-model", &[])
            .is_some()
    );
    assert!(
        chat.response(event(json!({"tool_calls": []}), "stop").as_bytes(), &[])
            .is_none()
    );
    assert!(!chat.confirmed());
}

#[tokio::test]
#[ignore = "requires the pinned official executable in SAIRN_TEST_JCODE_WINDOWS"]
async fn upstream_jcode_runs_and_cold_resumes_text_only_with_a_managed_checkout() {
    let layout = Layout::new();
    let harness = std::env::var_os("SAIRN_TEST_JCODE_WINDOWS")
        .or_else(|| std::env::var_os("SAIRN_TEST_JCODE_ARM64"))
        .expect("set SAIRN_TEST_JCODE_WINDOWS");
    fs::copy(harness, &layout.binary).unwrap();
    const TOPIC: &str = "Synthetic Topic message: 主题\nsecond line";
    const DM: &str = "Synthetic peer DM: 私信\nwith \"quotes\"";
    const NEW_MODEL: &str = "Synthetic turn using a different model";
    write_private(
        &layout.checkout.join("AGENTS.md"),
        b"CHECKOUT_STARTUP_SENTINEL",
    )
    .unwrap();
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let base = format!("http://{}/v1", listener.local_addr().unwrap());
    write_private(&layout.provider, config(&base, FIXTURE_KEY).as_bytes()).unwrap();
    validate_setup(
        &layout.binary,
        &layout.provider,
        &layout.runtime,
        &layout.repo,
        true,
    )
    .await
    .unwrap();
    let requests = Arc::new(Mutex::new(Vec::<(HeaderMap, Value)>::new()));
    let recorder = requests.clone();
    let interrupted = Arc::new(tokio::sync::Notify::new());
    let in_flight = interrupted.clone();
    let provider = tokio::spawn(async move {
        let app = Router::new().route("/v1/chat/completions", post(move |headers: HeaderMap, Json(body): Json<Value>| {
            let recorder = recorder.clone();
            let in_flight = in_flight.clone();
            async move {
                let call = {
                    let mut records = recorder.lock().unwrap();
                    records.push((headers, body));
                    records.len()
                };
                let payload = match call {
                    1 => event(json!({"role":"assistant","content":"ARM64_REPLY_ONE"}), "stop"),
                    2 => event(json!({"role":"assistant","content":"ARM64_REPLY_TWO"}), "stop"),
                    3 => event(json!({"role":"assistant","content":"FRESH_MODEL_REPLY"}), "stop"),
                    4 => event(json!({"tool_calls":[{"index":0,"id":"blocked","type":"function","function":{"name":"shell","arguments":"{}"}}]}), "tool_calls"),
                    _ => {
                        in_flight.notify_one();
                        std::future::pending().await
                    }
                };
                ([(header::CONTENT_TYPE, "text/event-stream")], payload)
            }
        }));
        axum::serve(listener, app).await.unwrap();
    });
    let first = layout.run(TOPIC, None).await.unwrap_or_else(|error| {
        let calls = requests.lock().unwrap().len();
        panic!("upstream fresh turn failed after {calls} provider request(s): {error:?}")
    });
    assert_eq!(first.text.trim(), "ARM64_REPLY_ONE");
    layout.check_clean();
    let second = layout.run(DM, Some(&first.session)).await.unwrap();
    assert_eq!(second.text.trim(), "ARM64_REPLY_TWO");
    assert_eq!(first.session, second.session);
    layout.check_clean();
    fs::remove_file(&layout.provider).unwrap();
    write_private(
        &layout.provider,
        config(&base, FIXTURE_KEY)
            .replace("fixture-model", "next-model")
            .as_bytes(),
    )
    .unwrap();
    let fresh = layout.run(NEW_MODEL, Some(&second.session)).await.unwrap();
    assert_eq!(fresh.text.trim(), "FRESH_MODEL_REPLY");
    assert_ne!(fresh.session, second.session);
    layout.check_clean();
    assert!(layout.run(TOPIC, Some(&fresh.session)).await.is_err());
    assert_eq!(
        layout.run(DM, Some(&fresh.session)).await,
        Err(TurnError::InvalidSession)
    );
    layout.check_clean();
    {
        let turn = layout.run(TOPIC, None);
        tokio::pin!(turn);
        tokio::select! {
            arrived = timeout(Duration::from_secs(30), interrupted.notified()) => arrived.unwrap(),
            result = &mut turn => panic!("turn ended before it could be cancelled: {result:?}"),
        }
    }
    layout.check_clean();
    provider.abort();
    let requests = requests.lock().unwrap();
    assert_eq!(requests.len(), 5);
    for (index, (headers, request)) in requests.iter().enumerate() {
        assert_eq!(headers[header::AUTHORIZATION], "Bearer fixture-only");
        assert!(!headers.contains_key(header::PROXY_AUTHORIZATION));
        assert_eq!(
            request["model"],
            if index < 2 {
                "fixture-model"
            } else {
                "next-model"
            }
        );
        assert!(request["tools"].is_null() || request["tools"] == json!([]));
        assert!(!request.to_string().contains("sairn-prompt-ref-"));
        for forbidden in [
            "# Session Context",
            "CHECKOUT_STARTUP_SENTINEL",
            "INHERITED_FIXTURE_SENTINEL",
            "worktree-alias",
            "project with spaces",
        ] {
            assert!(!request.to_string().contains(forbidden));
        }
    }
    let resumed = requests[1].1["messages"].to_string();
    for text in ["ARM64_REPLY_ONE", TOPIC, DM] {
        let quoted = serde_json::to_string(text).unwrap();
        assert!(resumed.contains(&quoted[1..quoted.len() - 1]));
    }
    let restarted = requests[2].1["messages"].to_string();
    assert!(
        restarted.contains(NEW_MODEL)
            && !restarted.contains("ARM64_REPLY_ONE")
            && !restarted.contains("ARM64_REPLY_TWO")
    );
}
