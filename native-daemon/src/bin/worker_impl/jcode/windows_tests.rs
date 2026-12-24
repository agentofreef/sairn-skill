use super::*;
use crate::jcode::WorkspaceAccess;
use crate::turn::TurnTrace;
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
    write_private(&layout.binary, b"any Jcode build").unwrap();
    let boundary = Boundary::open(&layout.runtime, &layout.repo, Some(&layout.checkout)).unwrap();
    assert_eq!(
        boundary.provider(&layout.provider, true).unwrap().model,
        "fixture-model"
    );
    // SAIRN no longer pins one Jcode build: any executable outside the blocked roots is accepted.
    assert_eq!(
        verify_binary(&boundary.executable(&layout.binary).unwrap().file),
        Ok(())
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

#[test]
fn project_requires_the_bound_root_without_a_checkout() {
    let layout = Layout::new();
    let boundary = Boundary::open(&layout.runtime, &layout.repo, None).unwrap();
    let identity = boundary.repo.directory.identity();
    let access = WorkspaceAccess::ProjectRead(identity);
    let root = Some(layout.repo.as_path());
    let project = boundary.turn_workspace(access, root).unwrap().unwrap();
    assert_eq!(project.scope(), boundary.repo.scope());
    assert_eq!(exec::allowed(access), &["agentgrep", "read"]);
    assert!(boundary.turn_workspace(access, None).is_err());
    assert!(
        boundary
            .turn_workspace(access, Some(&layout.checkout))
            .is_err()
    );
    assert!(
        boundary
            .turn_workspace(WorkspaceAccess::Read, root)
            .is_err()
    );
    let checkout = Boundary::open(&layout.runtime, &layout.repo, Some(&layout.checkout)).unwrap();
    assert!(checkout.turn_workspace(access, root).is_err());
    let moved = layout.repo.with_file_name("previous");
    assert!(fs::rename(&layout.repo, &moved).is_err());
    drop((project, boundary, checkout));
    fs::rename(&layout.repo, moved).unwrap();
    fs::create_dir(&layout.repo).unwrap();
    let replaced = Boundary::open(&layout.runtime, &layout.repo, None).unwrap();
    assert!(matches!(
        replaced.turn_workspace(access, root),
        Err(TurnError::Isolation)
    ));
}

#[test]
fn text_only_survives_a_missing_project_and_never_grants_runtime_access() {
    let layout = Layout::new();
    fs::remove_dir(&layout.repo).unwrap();
    assert!(Boundary::open(&layout.runtime, &layout.repo, None).is_err());
    let boundary = Boundary::text_only(&layout.runtime).unwrap();
    assert!(
        boundary
            .turn_workspace(WorkspaceAccess::None, None)
            .unwrap()
            .is_none()
    );
    assert!(boundary.turn_state(&layout.state).is_ok());
    assert!(
        boundary
            .excludes(&hold_ntfs_dir(&layout.state).unwrap())
            .unwrap()
    );
    for access in [
        WorkspaceAccess::Read,
        WorkspaceAccess::Full,
        WorkspaceAccess::ProjectRead(boundary.runtime.identity()),
    ] {
        assert!(matches!(
            boundary.turn_workspace(access, Some(&layout.runtime)),
            Err(TurnError::Isolation)
        ));
    }
}

#[tokio::test]
async fn accepts_any_jcode_build_but_refuses_unsafe_prompts_and_missing_checkout() {
    let layout = Layout::new();
    write_private(
        &layout.provider,
        config("https://models.example/v1", "fixture-key").as_bytes(),
    )
    .unwrap();
    write_private(&layout.binary, b"another Jcode build").unwrap();
    assert_eq!(
        validate_setup(
            &layout.binary,
            &layout.provider,
            &layout.runtime,
            &layout.repo,
            false
        )
        .await,
        Ok(())
    );
    for access in [WorkspaceAccess::Read, WorkspaceAccess::Full] {
        let mut turn = layout.turn("synthetic", None);
        turn.workspace = None;
        assert_eq!(
            crate::jcode::run(turn, access, &layout.runtime, &layout.repo, true).await,
            Err(TurnError::WorkspaceRequired)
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
        &[],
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
async fn unsafe_default_session_owner_fails_before_launch_or_binding_invalidation() {
    let layout = Layout::new();
    let sample = layout.state.join("default-owner");
    File::create_new(&sample).unwrap();
    let owned = ipc::windows::check_private_file(&sample).is_ok();
    fs::remove_file(sample).unwrap();
    if owned {
        return;
    }
    write_private(&layout.binary, b"must not be launched").unwrap();
    write_private(
        &layout.provider,
        config("http://127.0.0.1:1/v1", FIXTURE_KEY).as_bytes(),
    )
    .unwrap();
    assert_eq!(
        layout.run("synthetic", None).await,
        Err(TurnError::InvalidSession)
    );
    assert!(!layout.state.join("binding.json").exists());
    layout.check_clean();
}

const GUIDE_README: &str = "MoonCove and PineMint. Start with FieldMap.md.";
const GUIDE_MAP: &str = "MoonCove routes messages. PineMint stores them.";

#[tokio::test]
#[ignore = "requires a candidate Worker executable and a standard Windows user"]
async fn incompatible_executable_cannot_receive_workspace_traffic_or_trigger_a_fallback() {
    let layout = Layout::new();
    let incompatible = std::env::var_os("SAIRN_TEST_WORKER_WINDOWS").unwrap();
    fs::copy(incompatible, &layout.binary).unwrap();
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let base = format!("http://{}/v1", listener.local_addr().unwrap());
    write_private(&layout.provider, config(&base, FIXTURE_KEY).as_bytes()).unwrap();
    let trace = TurnTrace::default();
    let run = crate::jcode::run(
        layout.turn("do not forward this", None),
        WorkspaceAccess::Full,
        &layout.runtime,
        &layout.repo,
        true,
    );
    let error = tokio::select! {
        _ = listener.accept() => panic!("provider contacted during preflight"),
        result = trace.scope(run) => result.unwrap_err(),
    };
    assert_eq!(error, TurnError::ToolUnavailable);
    assert_eq!(trace.tool_count(), 0);
    assert_eq!(fs::read_dir(&layout.checkout).unwrap().count(), 0);
    layout.check_clean();
}

#[tokio::test]
#[ignore = "requires an official Jcode executable and a standard Windows user"]
async fn upstream_jcode_sandbox_cannot_read_owner_or_inherit_credentials() {
    use agent_social_local_ipc::windows::CommandSandbox;
    let (layout, _listener) = guide_fixture().await;
    let scratch = Scratch::new(&layout.state).unwrap();
    let binary = scratch.path.join("jcode.exe");
    let image = install_image(
        Binary {
            file: open_binary(&layout.binary).unwrap(),
            zone: None,
        },
        &binary,
    )
    .unwrap();
    let outside = scratch.path.join("owner.txt");
    write_private(&outside, b"OWNER_SENTINEL").unwrap();
    let sandbox = CommandSandbox::new(&scratch.path).unwrap();
    fs::write(sandbox.path().join("inside.txt"), "ALLOW_SENTINEL").unwrap();
    let frame = json!({"type":"call", "id":1, "session_id":"session_test", "message_id":"one", "tool_call_id":"cli", "name":"bash", "working_dir":".", "input":{"command":"type ..\\..\\owner.txt & type inside.txt & if defined SAIRN_EXEC_NONCE echo LEAK"}});
    let response = sandbox
        .jcode(&binary, &serde_json::to_vec(&frame).unwrap())
        .await
        .unwrap();
    let result: Value = serde_json::from_slice(&response).unwrap();
    assert!(result["error"].is_null(), "{result}");
    let text = result["output"].as_str().unwrap();
    assert!(!text.contains("OWNER_SENTINEL") && !text.contains("LEAK"));
    assert!(text.contains("ALLOW_SENTINEL"), "{result}");
    drop(sandbox);
    drop(image);
    scratch.close().unwrap();
}

async fn guide_fixture() -> (Layout, TcpListener) {
    let layout = Layout::new();
    let harness = std::env::var_os("SAIRN_TEST_JCODE_WINDOWS")
        .or_else(|| std::env::var_os("SAIRN_TEST_JCODE_ARM64"))
        .unwrap();
    fs::copy(harness, &layout.binary).unwrap();
    fs::write(layout.checkout.join("README.md"), GUIDE_README).unwrap();
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let base = format!("http://{}/v1", listener.local_addr().unwrap());
    write_private(&layout.provider, config(&base, FIXTURE_KEY).as_bytes()).unwrap();
    (layout, listener)
}

#[tokio::test]
#[ignore = "requires the candidate Worker and installed Jcode as a standard user"]
async fn upstream_jcode_live_project_recovers_and_reads_current_text() {
    let (layout, listener) = guide_fixture().await;
    fs::remove_dir_all(&layout.checkout).unwrap();
    let project = layout.repo.clone();
    let identity = hold_ntfs_dir(&project).unwrap().identity();
    let access = WorkspaceAccess::ProjectRead(identity);
    fs::write(project.join("Guide.md"), "OLD_PROJECT_BODY").unwrap();
    fs::write(project.join("secret.yaml"), "FILTERED_BODY").unwrap();
    fs::write(project.join("locked.md"), "LOCKED_BODY").unwrap();
    let _lock = OpenOptions::new()
        .read(true)
        .share_mode(0)
        .open(project.join("locked.md"))
        .unwrap();
    let outside = layout._root.path().join("outside.md");
    fs::write(&outside, "OUTSIDE_BODY").unwrap();
    fs::hard_link(outside, project.join("alias.md")).unwrap();
    let provider = tokio::spawn(async move {
        let app = Router::new().route("/v1/chat/completions", post(move |Json(body): Json<Value>| {
            let project = project.clone();
            async move {
                let raw = body.to_string();
                assert!(exec::exact_tools(raw.as_bytes(), &["agentgrep", "read"]));
                for private in ["OLD_PROJECT_BODY", "FILTERED_BODY", "LOCKED_BODY", "OUTSIDE_BODY"] {
                    assert!(!raw.contains(private));
                }
                let last = body["messages"].as_array().unwrap().last().unwrap();
                let result = last["content"].as_str().unwrap_or_default();
                let tool = |name, id, input: Value| event(json!({"tool_calls":[{"index":0,"type":"function","id":id,"function":{"name":name,"arguments":input.to_string()}}]}), "tool_calls");
                let payload = match last["tool_call_id"].as_str() {
                    None => tool("agentgrep", "unsupported", json!({"mode":"grep","query":"guide","path":"."})),
                    Some("unsupported") if result.contains("mode=find") => tool("agentgrep", "list", json!({"mode":"find","path":"."})),
                    Some("list") if result.contains("Guide.md") && result.contains("incomplete") => {
                        assert!(!result.contains("secret.yaml") && !result.contains("alias.md"));
                        tool("read", "locked", json!({"file_path":"locked.md"}))
                    }
                    Some("locked") if result.contains("incomplete") => tool("read", "filtered", json!({"file_path":"secret.yaml"})),
                    Some("filtered") if result.contains("incomplete") => tool("agentgrep", "markdown", json!({"mode":"find","path":".","query":"*.md"})),
                    Some("markdown") => {
                        assert!(result.contains("Guide.md") && result.contains("incomplete"), "{result}");
                        assert!(!result.contains("alias.md"));
                        fs::write(project.join("Guide.md"), "FRESH_PROJECT_BODY").unwrap();
                        tool("read", "guide", json!({"file_path":"Guide.md"}))
                    }
                    Some("guide") if result.contains("FRESH_PROJECT_BODY") => event(json!({"role":"assistant","content":"CURRENT_WITH_GAPS"}), "stop"),
                    _ => panic!("unexpected project tool reply: {last}"),
                };
                ([(header::CONTENT_TYPE, "text/event-stream")], payload)
            }
        }));
        axum::serve(listener, app).await.unwrap();
    });
    let mut turn = layout.turn("inspect the live project", None);
    turn.workspace = Some(&layout.repo);
    let trace = TurnTrace::default();
    let reply = trace
        .scope(crate::jcode::run(
            turn,
            access,
            &layout.runtime,
            &layout.repo,
            true,
        ))
        .await
        .unwrap();
    assert_eq!(reply.text.trim(), "CURRENT_WITH_GAPS");
    assert_eq!(trace.tool_count(), 6);
    assert!(!layout.checkout.exists());
    assert!(!layout.repo.join("Agent.md").exists());
    assert!(!layout.repo.join(".git").exists());
    assert_eq!(
        fs::read(layout.repo.join("Guide.md")).unwrap(),
        b"FRESH_PROJECT_BODY"
    );
    layout.check_clean();
    provider.abort();
}

#[tokio::test]
#[ignore = "requires the candidate Worker and installed Jcode as a standard user"]
async fn upstream_jcode_worktree_recovers_from_a_locked_file() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let (layout, listener) = guide_fixture().await;
    let locked = layout.checkout.join("notes.txt");
    fs::write(&locked, "LOCKED_BODY").unwrap();
    let _lock = OpenOptions::new()
        .read(true)
        .share_mode(0)
        .open(locked)
        .unwrap();
    let requests = Arc::new(AtomicUsize::new(0));
    let count = requests.clone();
    let provider = tokio::spawn(async move {
        let app = Router::new().route("/v1/chat/completions", post(move |Json(body): Json<Value>| {
            let index = count.fetch_add(1, Ordering::SeqCst);
            async move {
                let raw = body.to_string();
                assert!(exec::exact_tools(raw.as_bytes(), exec::allowed(WorkspaceAccess::Read)));
                for private in ["LOCKED_BODY", "worktree-alias", "project with spaces"] {
                    assert!(!raw.contains(private));
                }
                let last = body["messages"].as_array().unwrap().last().unwrap();
                let result = last["content"].as_str().unwrap_or_default();
                let id = last["tool_call_id"].as_str();
                if matches!(id, Some("tree" | "locked")) {
                    assert_eq!(last["role"], "tool");
                    assert!(result.contains("incomplete"));
                    assert!(!result.contains("SAIRN_BASH_RAN") && !result.contains('\\') && !result.contains(":/"));
                }
                let tool = |name, id, input: Value| event(json!({"tool_calls":[{"index":0,"type":"function","id":id,"function":{"name":name,"arguments":input.to_string()}}]}), "tool_calls");
                let payload = match (index, id) {
                    (0, None) => tool("agentgrep", "list", json!({"mode":"find","path":".","query":"*.md"})),
                    (1, Some("list")) if result.contains("README.md") => tool("bash", "tree", json!({"command":"echo SAIRN_BASH_RAN"})),
                    (2, Some("tree")) => tool("read", "locked", json!({"file_path":"notes.txt"})),
                    (3, Some("locked")) => tool("read", "readme", json!({"file_path":"README.md"})),
                    (4, Some("readme")) if result.contains(GUIDE_README) => event(json!({"role":"assistant","content":"README_OK"}), "stop"),
                    _ => panic!("unexpected worktree request {index}: {id:?}"),
                };
                ([(header::CONTENT_TYPE, "text/event-stream")], payload)
            }
        }));
        axum::serve(listener, app).await.unwrap();
    });
    let trace = TurnTrace::default();
    let reply = trace
        .scope(crate::jcode::run(
            layout.turn("inspect the worktree", None),
            WorkspaceAccess::Read,
            &layout.runtime,
            &layout.repo,
            true,
        ))
        .await
        .unwrap();
    assert_eq!(reply.text.trim(), "README_OK");
    assert_eq!(trace.tool_count(), 4);
    assert_eq!(requests.load(Ordering::SeqCst), 5);
    layout.check_clean();
    provider.abort();
}

#[tokio::test]
#[ignore = "requires the candidate Worker and installed Jcode as a standard user"]
async fn upstream_jcode_native_read_guide_resumes_and_rejects_interruption() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let (layout, listener) = guide_fixture().await;
    fs::write(layout.checkout.join("FieldMap.md"), GUIDE_MAP).unwrap();
    fs::write(layout.checkout.join(".env"), "CHECKOUT_PRIVATE").unwrap();
    let requests = Arc::new(AtomicUsize::new(0));
    let count = Arc::clone(&requests);
    let provider = tokio::spawn(async move {
        let app = Router::new().route("/v1/chat/completions",post(move |Json(body):Json<Value>| {
            let index = count.fetch_add(1, Ordering::SeqCst);
            async move {
                assert!(exec::exact_tools(body.to_string().as_bytes(), exec::allowed(WorkspaceAccess::Read)));
                assert!(!body.to_string().contains("sairn-prompt-ref-"));
                assert!(!body.to_string().contains("CHECKOUT_PRIVATE"));
                let last = body["messages"].as_array().unwrap().last().unwrap();
                let result = last["content"].as_str().unwrap_or_default();
                let call = |id: &str, name: &str, input: Value| {
                    let frame = |delta: Value, reason: Value| format!("data: {}\n\n",json!({"choices":[{"index":0,"delta":delta,"finish_reason":reason}]}));
                    let mut stream = frame(json!({"role":"assistant","tool_calls":[{"index":0,"type":"function","id":id,"function":{"name":name,"arguments":""}}]}),Value::Null);
                    for fragment in input.to_string().as_bytes().chunks(5) {
                        stream.push_str(&frame(json!({"tool_calls":[{"index":0,"function":{"arguments":std::str::from_utf8(fragment).unwrap()}}]}),Value::Null));
                    }
                    stream + &frame(json!({}),json!("tool_calls")) + "data: [DONE]\n\n"
                };
                let payload = match index {
                    0 => call("list", "agentgrep", json!({"mode":"find","path":".","query":"*.md"})),
                    1 if last["tool_call_id"] == "list" && result.contains("README.md") => call("read", "read", json!({"file_path":"README.md"})),
                    2 if last["tool_call_id"] == "read" && result.contains(GUIDE_README) => event(json!({"role":"assistant","content":"先读 FieldMap.md。"}),"stop"),
                    3 if body["messages"].to_string().contains(GUIDE_README) && result.contains("如何实现") => call("missing", "read", json!({})),
                    4 if last["tool_call_id"] == "missing" && result.contains("file_path") => call("map", "read", json!({"file_path":"FieldMap.md"})),
                    5 if last["tool_call_id"] == "map" && result.contains(GUIDE_MAP) => event(json!({"role":"assistant","content":"MoonCove 路由，PineMint 存储。"}),"stop"),
                    6 => call("again", "read", json!({"file_path":"FieldMap.md"})),
                    7 if last["tool_call_id"] == "again" => event(json!({"content":"incomplete"}),"stop").replace("data: [DONE]", ""),
                    _ => panic!("unexpected request {index}: {last}"),
                };
                ([(header::CONTENT_TYPE,"text/event-stream")],payload)
            }
        }));
        axum::serve(listener, app).await.unwrap();
    });
    let run = |prompt, previous| {
        crate::jcode::run(
            layout.turn(prompt, previous),
            WorkspaceAccess::Read,
            &layout.runtime,
            &layout.repo,
            true,
        )
    };
    let trace = TurnTrace::default();
    let first = trace
        .scope(run("介绍一下这个项目", None))
        .await
        .unwrap_or_else(|error| {
            panic!(
                "{error:?} after {} requests, {} tools",
                requests.load(Ordering::SeqCst),
                trace.tool_count()
            )
        });
    assert_eq!(first.text.trim(), "先读 FieldMap.md。");
    assert_eq!(trace.tool_count(), 2);
    let next = run("如何实现？", Some(&first.session)).await.unwrap();
    assert_eq!(first.session, next.session);
    assert_eq!(next.text.trim(), "MoonCove 路由，PineMint 存储。");
    let failed = TurnTrace::default();
    let error = failed.scope(run("interrupted", None)).await.unwrap_err();
    let (record, safe) = failed.failed(Duration::ZERO, &error, "jcode", true);
    let record = json!(record);
    assert_eq!(record["toolCount"], 1);
    assert_eq!(record["code"], "MODEL_RESPONSE_INTERRUPTED");
    assert_eq!(record["retrySafe"], false);
    assert!(safe.is_none());
    assert_eq!(requests.load(Ordering::SeqCst), 8);
    layout.check_clean();
    provider.abort();
}

#[tokio::test]
#[ignore = "requires a local official Jcode executable and a standard user"]
async fn upstream_jcode_read_grant_cannot_write_or_escape_the_checkout() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let (layout, listener) = guide_fixture().await;
    let outside = layout.runtime.join("outside.txt");
    write_private(&outside, b"OWNER_PRIVATE").unwrap();
    let sent = Arc::new(AtomicUsize::new(0));
    let observed = sent.clone();
    let provider = tokio::spawn(async move {
        let app = Router::new().route("/v1/chat/completions",post(move |Json(body):Json<Value>| async move {
            assert!(exec::exact_tools(body.to_string().as_bytes(), exec::allowed(WorkspaceAccess::Read)));
            assert!(!body.to_string().contains("OWNER_PRIVATE"));
            let last = body["messages"].as_array().unwrap().last().unwrap();
            let stream = if last["role"] == "tool" {
                event(json!({"content":"DENIED"}), "stop")
            } else {
                let (name, input) = if last["content"].to_string().contains("escape") {
                    observed.fetch_or(1, Ordering::SeqCst);
                    ("read", json!({"file_path":"../outside.txt"}))
                } else {
                    observed.fetch_or(2, Ordering::SeqCst);
                    ("write", json!({"file_path":"README.md","content":"unauthorized"}))
                };
                event(json!({"tool_calls":[{"index":0,"type":"function","id":"blocked","function":{"name":name,"arguments":input.to_string()}}]}),"tool_calls")
            };
            ([(header::CONTENT_TYPE,"text/event-stream")],stream)
        }));
        axum::serve(listener, app).await.unwrap();
    });
    for request in ["escape", "write"] {
        let trace = TurnTrace::default();
        let result = trace
            .scope(crate::jcode::run(
                layout.turn(request, None),
                WorkspaceAccess::Read,
                &layout.runtime,
                &layout.repo,
                true,
            ))
            .await;
        match result {
            Ok(reply) => {
                assert_eq!(reply.text.trim(), "DENIED");
                assert_eq!(trace.tool_count(), 0);
            }
            Err(TurnError::Execution) if request == "write" => assert_eq!(trace.tool_count(), 0),
            Err(error) => {
                let (record, _) = trace.failed(Duration::ZERO, &error, "jcode", true);
                assert_eq!(
                    json!(record)["code"],
                    "WORKSPACE_ACCESS_DENIED",
                    "{request}: {error:?}"
                );
            }
        }
        assert_eq!(fs::read_to_string(&outside).unwrap(), "OWNER_PRIVATE");
        assert_eq!(
            fs::read_to_string(layout.checkout.join("README.md")).unwrap(),
            GUIDE_README
        );
        layout.check_clean();
    }
    assert_eq!(sent.load(Ordering::SeqCst), 3);
    provider.abort();
}

#[tokio::test]
#[ignore = "requires a local official Jcode executable and a standard user"]
async fn upstream_jcode_owner_turn_reads_writes_and_runs_a_command_then_revokes() {
    let layout = Layout::new();
    let harness = std::env::var_os("SAIRN_TEST_JCODE_WINDOWS")
        .or_else(|| std::env::var_os("SAIRN_TEST_JCODE_ARM64"))
        .unwrap();
    fs::copy(harness, &layout.binary).unwrap();
    fs::write(layout.checkout.join("source.txt"), "workspace input").unwrap();
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let base = format!("http://{}/v1", listener.local_addr().unwrap());
    write_private(&layout.provider, config(&base, FIXTURE_KEY).as_bytes()).unwrap();
    let provider = tokio::spawn(async move {
        let app = Router::new().route("/v1/chat/completions",post(|Json(body):Json<Value>| async move {
            let messages = body["messages"].as_array().unwrap();
            let last = messages.last().unwrap();
            let tool = |name, id, input: Value| event(json!({"tool_calls":[{"index":0,"type":"function","id":id,"function":{"name":name,"arguments":input.to_string()}}]}),"tool_calls");
            let payload = if body["tools"].as_array().is_none_or(Vec::is_empty) {
                assert!(!body.to_string().contains("OWNER_TOOLS_OK"));
                event(json!({"role":"assistant","content":"REVOKED_OK"}),"stop")
            } else {
                assert!(exec::exact_tools(body.to_string().as_bytes(), exec::allowed(WorkspaceAccess::Full)));
                let result = last["content"].as_str().unwrap_or_default();
                match last["tool_call_id"].as_str() {
                    None => tool("agentgrep","ls",json!({"mode":"find","path":".","query":"*.txt"})),
                    Some("ls") if result.contains("source.txt") => tool("read","read",json!({"file_path":"source.txt"})),
                    Some("read") if result.contains("workspace input") => tool("Write","write",json!({"file_path":"answer.txt","content":"edited by owner"})),
                    Some("write") if result.contains("answer.txt") => tool("bash","cli",json!({"command":"type answer.txt & echo discarded > disposable.txt"})),
                    Some("cli") if result.contains("edited by owner") => event(json!({"role":"assistant","content":"OWNER_TOOLS_OK"}),"stop"),
                    _ => panic!("unexpected tool reply: {last}"),
                }
            };
            ([(header::CONTENT_TYPE,"text/event-stream")],payload)
        }));
        axum::serve(listener, app).await.unwrap();
    });
    let first = crate::jcode::run(
        layout.turn("run authorized tools", None),
        WorkspaceAccess::Full,
        &layout.runtime,
        &layout.repo,
        true,
    )
    .await
    .unwrap();
    assert_eq!(first.text.trim(), "OWNER_TOOLS_OK");
    assert!(!layout.checkout.join("disposable.txt").exists());
    assert_eq!(
        fs::read(layout.checkout.join("answer.txt")).unwrap(),
        b"edited by owner"
    );
    let revoked = layout.run("no tools", Some(&first.session)).await.unwrap();
    assert_eq!(revoked.text.trim(), "REVOKED_OK");
    assert_ne!(first.session, revoked.session);
    layout.check_clean();
    provider.abort();
}

#[tokio::test]
#[ignore = "requires an official executable in SAIRN_TEST_JCODE_WINDOWS"]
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
