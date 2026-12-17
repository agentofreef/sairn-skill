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

#[test]
#[ignore = "requires a standard user without elevated directory access"]
fn batch_checks_listing_permission_not_just_traversal() {
    use crate::jcode::workspace_tools::Action;
    use agent_social_runtime::llm::FailureCode::WorkspaceAccessDenied;

    let layout = Layout::new();
    let workspace = tools::Workspace {
        root: Arc::new(CheckedWorkspace::open(&layout.checkout).unwrap()),
        access: WorkspaceAccess::Read,
        scratch: layout.state.clone(),
    };
    fs::write(layout.checkout.join("guide.txt"), "fixture").unwrap();
    let restricted = layout.checkout.join("no-list");
    fs::create_dir(&restricted).unwrap();
    assert!(
        std::process::Command::new("icacls.exe")
            .current_dir(&layout.checkout)
            .args(["no-list", "/deny", "*S-1-1-0:(RD)"])
            .output()
            .unwrap()
            .status
            .success()
    );
    assert!(hold_ntfs_dir(&restricted).is_ok());
    assert_eq!(
        restricted.read_dir().unwrap_err().kind(),
        io::ErrorKind::PermissionDenied
    );
    let result = workspace.check_batch(&[
        (
            "first".into(),
            Action::ReadFile {
                path: "guide.txt".into(),
            },
        ),
        (
            "second".into(),
            Action::ListFiles {
                path: "no-list".into(),
            },
        ),
    ]);
    fs::remove_dir(restricted).unwrap();
    assert_eq!(result, Err(WorkspaceAccessDenied));
}

#[tokio::test]
async fn workspace_commands_only_save_named_outputs_for_full_and_reject_path_escapes() {
    use crate::jcode::workspace_tools::Action;
    use agent_social_runtime::llm::FailureCode::WorkspaceAccessDenied;
    let layout = Layout::new();
    let mut workspace = tools::Workspace {
        root: Arc::new(CheckedWorkspace::open(&layout.checkout).unwrap()),
        access: WorkspaceAccess::Read,
        scratch: layout.state.clone(),
    };
    fs::write(layout.checkout.join("source.txt"), "readable").unwrap();
    fs::write(layout.checkout.join(".git"), "private git metadata").unwrap();
    let run = |out: bool| Action::RunCli {
        command: "type source.txt > result.txt && type result.txt".into(),
        directory: None,
        output: out.then(|| "result.txt".to_owned()),
    };
    let save = |path: &str| Action::WriteFile {
        path: path.into(),
        content: "new text".into(),
    };
    assert_eq!(
        workspace.invoke(save("source.txt"), &[]).await,
        Err(WorkspaceAccessDenied)
    );
    assert_eq!(
        workspace.invoke(run(true), &[]).await,
        Err(WorkspaceAccessDenied)
    );
    let result = workspace.invoke(run(false), &[]).await.unwrap();
    assert_eq!(result["exit_code"], 0, "{result}");
    assert_eq!(result["output"], "readable");
    assert!(!layout.checkout.join("result.txt").exists());
    fs::write(layout.checkout.join("ignored.txt"), "do-not-copy").unwrap();
    fs::write(layout.checkout.join("private.env"), "fixture").unwrap();
    let listing = workspace
        .invoke(Action::ListFiles { path: ".".into() }, &[])
        .await
        .unwrap();
    assert_eq!(listing["entries"], json!(["ignored.txt", "source.txt"]));
    let result = workspace
        .invoke(
            Action::RunCli {
                command: "for %F in (*) do @echo %F".into(),
                directory: None,
                output: None,
            },
            &["do-not-copy"],
        )
        .await
        .unwrap();
    assert_eq!(result["exit_code"], 0, "{result}");
    let visible = result["output"].as_str().unwrap();
    assert!(visible.contains("source.txt"), "{result}");
    for omitted in [".git", "ignored.txt", "private.env"] {
        assert!(!visible.contains(omitted));
    }
    workspace.access = WorkspaceAccess::Full;
    let failed = workspace
        .invoke(
            Action::RunCli {
                command: "echo not-saved > result.txt & exit /b 9".into(),
                directory: None,
                output: Some("result.txt".into()),
            },
            &[],
        )
        .await
        .unwrap();
    assert_eq!(failed["exit_code"], 9);
    assert!(!layout.checkout.join("result.txt").exists());
    let result = workspace.invoke(run(true), &[]).await.unwrap();
    assert_eq!(result["saved"], "result.txt", "{result}");
    assert_eq!(
        fs::read(layout.checkout.join("result.txt")).unwrap(),
        b"readable"
    );
    assert_eq!(
        workspace
            .invoke(save("folder/文件.txt"), &[])
            .await
            .unwrap()["bytes"],
        8
    );
    assert_eq!(
        workspace.invoke(save("source.txt"), &[]).await.unwrap()["bytes"],
        8
    );
    let outside = layout.repo.join("owner.txt");
    fs::write(&outside, "sensitive").unwrap();
    fs::hard_link(&outside, layout.checkout.join("linked.txt")).unwrap();
    let junction = layout.checkout.join("junction");
    let dos = |path: &Path| {
        path.to_str()
            .unwrap()
            .trim_start_matches(r"\\?\")
            .to_owned()
    };
    assert!(
        std::process::Command::new("cmd.exe")
            .args(["/d", "/c", "mklink", "/j"])
            .arg(dos(&junction))
            .arg(dos(&layout.repo))
            .output()
            .unwrap()
            .status
            .success()
    );
    for path in [
        "../escape",
        r"a\..\escape",
        r"C:\escape",
        r"\\host\share\file",
        ".git",
        ".GiT/config",
        "GIT~1",
        ".env",
        "NUL.txt",
        "source.txt:stream",
        "linked.txt",
        "junction/owner.txt",
    ] {
        let read = || Action::ReadFile { path: path.into() };
        let batch = [
            ("list".into(), Action::ListFiles { path: ".".into() }),
            ("read".into(), read()),
        ];
        assert_eq!(
            workspace.check_batch(&batch),
            Err(WorkspaceAccessDenied),
            "{path}"
        );
        assert_eq!(
            workspace.invoke(save(path), &[]).await,
            Err(WorkspaceAccessDenied),
            "{path}"
        );
        assert_eq!(
            workspace.invoke(read(), &[]).await,
            Err(WorkspaceAccessDenied),
            "{path}"
        );
    }
    assert_eq!(fs::read(&outside).unwrap(), b"sensitive");
    fs::remove_dir(junction).unwrap();
    workspace.access = WorkspaceAccess::None;
    assert_eq!(
        workspace.invoke(run(false), &[]).await,
        Err(WorkspaceAccessDenied)
    );
    layout.check_clean();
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
#[ignore = "requires local Jcode, synthetic read-only guide and loopback model only"]
async fn upstream_jcode_read_only_guide_confirms_and_reports_failed_follow_up() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let (layout, listener) = guide_fixture().await;
    let requests = Arc::new(AtomicUsize::new(0));
    let count = Arc::clone(&requests);
    let provider = tokio::spawn(async move {
        let app = Router::new().route("/v1/chat/completions",post(move |Json(body):Json<Value>| {
            let index = count.fetch_add(1, Ordering::SeqCst);
            async move {
                assert_eq!(body["parallel_tool_calls"], false);
                assert!(!body["tools"].to_string().contains("write_file"));
                let last = body["messages"].as_array().unwrap().last().unwrap();
                let result = last["content"].as_str().unwrap();
                let call = |id: &str, name: &str, path: &str| {
                    let frame = |delta: Value, reason: Value| format!("data: {}\n\n",json!({"choices":[{"index":0,"delta":delta,"finish_reason":reason}]}));
                    let mut stream = frame(json!({"tool_calls":[{"index":0,"type":"function","id":id,"function":{"name":name,"arguments":""}}]}),Value::Null);
                    for fragment in ["{\"", "path", "\":\"", path, "\"}"] {
                        stream.push_str(&frame(json!({"tool_calls":[{"index":0,"function":{"arguments":fragment}}]}),Value::Null));
                    }
                    stream + &frame(json!({}),json!("tool_calls")) + "data: [DONE]\n\n"
                };
                let payload = match index {
                    0 | 3 => call("call_ls", "list_files", "."),
                    1 if last["tool_call_id"] == "call_ls" && result.contains("README.md") => call("call_read", "read_file", "README.md"),
                    2 if last["tool_call_id"] == "call_read" && result.contains("MoonCove and PineMint") => event(json!({"role":"assistant","content":"MoonCove 和 PineMint，先读 FieldMap.md。"}),"stop"),
                    4 if last["tool_call_id"] == "call_ls" => event(json!({"content":"incomplete"}),"stop").replace("data: [DONE]", ""),
                    _ => panic!("unexpected request {index}"),
                };
                ([(header::CONTENT_TYPE,"text/event-stream")],payload)
            }
        }));
        axum::serve(listener, app).await.unwrap();
    });
    let run = || {
        crate::jcode::run(
            layout.turn("示例项目有哪些组件？先读哪份文档？", None),
            WorkspaceAccess::Read,
            &layout.runtime,
            &layout.repo,
            true,
        )
    };
    let trace = TurnTrace::default();
    let first = trace.scope(run()).await.unwrap();
    assert_eq!(
        first.text.trim(),
        "MoonCove 和 PineMint，先读 FieldMap.md。"
    );
    assert_eq!(trace.tool_count(), 2);
    let failed = TurnTrace::default();
    let error = failed.scope(run()).await.unwrap_err();
    let (record, safe) = failed.failed(Duration::ZERO, &error, "jcode", true);
    let record = json!(record);
    assert_eq!(record["toolCount"], 1);
    assert_eq!(record["code"], "MODEL_RESPONSE_INTERRUPTED");
    assert_eq!(record["httpStatus"], 200);
    assert_eq!(record["retrySafe"], false);
    assert!(safe.is_none());
    assert_eq!(requests.load(Ordering::SeqCst), 5);
    layout.check_clean();
    provider.abort();
}

fn read_part(index: usize, id: &str, arguments: &str) -> Value {
    json!({"index":index,"type":"function","id":id,"function":{"name":"read_file","arguments":arguments}})
}

fn read_stream(frames: &[Value]) -> String {
    let mut stream = String::new();
    for calls in frames {
        let frame =
            json!({"choices":[{"index":0,"delta":{"tool_calls":calls},"finish_reason":null}]});
        stream.push_str(&format!("data: {frame}\n\n"));
    }
    stream + &event(json!({}), "tool_calls")
}

fn assert_guide_tools(messages: &[Value], name: &str, expected: &[(&str, &str, Value)]) {
    let parse = |text: &Value| serde_json::from_str::<Value>(text.as_str().unwrap()).unwrap();
    assert_eq!(messages.len(), expected.len() + 1);
    assert_eq!(messages[0]["role"], "assistant");
    let calls = messages[0]["tool_calls"].as_array().unwrap();
    assert_eq!(calls.len(), expected.len());
    for (index, (id, path, output)) in expected.iter().enumerate() {
        let call = &calls[index];
        assert_eq!(call["id"], *id);
        assert_eq!(call["type"], "function");
        assert_eq!(call["function"]["name"], name);
        assert_eq!(parse(&call["function"]["arguments"]), json!({"path":path}));
        let result = &messages[index + 1];
        assert_eq!(result["role"], "tool");
        assert_eq!(result["tool_call_id"], *id);
        assert_eq!(parse(&result["content"]), *output);
    }
}

async fn guide_after_list(
    access: WorkspaceAccess,
    mut replies: Vec<String>,
) -> (Result<TurnResult, TurnError>, TurnTrace, Vec<Vec<Value>>) {
    let (layout, listener) = guide_fixture().await;
    fs::write(layout.checkout.join("FieldMap.md"), GUIDE_MAP).unwrap();
    let list = json!({"index":0,"type":"function","id":"list","function":{
        "name":"list_files","arguments":json!({"path":"."}).to_string()
    }});
    replies.insert(0, event(json!({"tool_calls":[list]}), "tool_calls"));
    let expected = replies.len();
    let requests = Arc::new(Mutex::new(Vec::new()));
    let recorder = requests.clone();
    let app = Router::new().route(
        "/v1/chat/completions",
        post(move |Json(body): Json<Value>| {
            let mut records = recorder.lock().unwrap();
            let reply = replies.get(records.len()).cloned().unwrap_or_default();
            records.push(body);
            async move { ([(header::CONTENT_TYPE, "text/event-stream")], reply) }
        }),
    );
    let provider = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let trace = TurnTrace::default();
    let result = trace
        .scope(crate::jcode::run(
            layout.turn("阅读项目文档，用中文介绍组件。", None),
            access,
            &layout.runtime,
            &layout.repo,
            true,
        ))
        .await;
    provider.abort();
    layout.check_clean();
    let requests = requests.lock().unwrap();
    assert_eq!(requests.len(), expected, "guide turn: {result:?}");
    for request in requests.iter() {
        assert_eq!(request["parallel_tool_calls"], false);
        assert_eq!(
            request["tools"].to_string().contains("write_file"),
            access == WorkspaceAccess::Full
        );
        assert!(!request.to_string().contains("discard_fixture"));
    }
    let additions: Vec<_> = requests
        .windows(2)
        .map(|pair| {
            let before = pair[0]["messages"].as_array().unwrap();
            let after = pair[1]["messages"].as_array().unwrap();
            after
                .strip_prefix(before.as_slice())
                .expect("history changed")
                .to_vec()
        })
        .collect();
    let listing = json!({"entries":["FieldMap.md","README.md"]});
    assert_guide_tools(&additions[0], "list_files", &[("list", ".", listing)]);
    (result, trace, additions)
}

#[tokio::test]
#[ignore = "requires local Jcode, synthetic read-only guide and loopback model only"]
async fn upstream_jcode_read_only_guide_reassembles_repeated_metadata_in_index_order() {
    let rejected = read_stream(&[json!([
        read_part(0, "read_ok", r#"{"path":"README.md"}"#),
        read_part(1, "read_denied", r#"{"path":".GiT/config"}"#)
    ])]);
    let (failed, trace, _) = guide_after_list(WorkspaceAccess::Read, vec![rejected]).await;
    let (record, notice) = trace.failed(Duration::ZERO, &failed.unwrap_err(), "jcode", true);
    let record = json!(record);
    assert_eq!(record["code"], "WORKSPACE_ACCESS_DENIED");
    assert_eq!(record["toolCount"], 1);
    assert_eq!(record["retrySafe"], false);
    assert!(notice.is_none());

    let start = read_part(0, "read_z", r#"{"path":"READ"#);
    let end = read_part(0, "read_z", r#"ME.md"}"#);
    let single = read_stream(&[json!([start]), json!([end])]);
    let batch = read_stream(&[
        json!([start, read_part(1, "read_a", r#"{"path":"Field"#)]),
        json!([read_part(1, "read_a", r#"Map.md"}"#)]),
        json!([end]),
    ]);
    let readme = ("read_z", "README.md", json!({"text":GUIDE_README}));
    let field_map = ("read_a", "FieldMap.md", json!({"text":GUIDE_MAP}));
    for (stream, calls, answer) in [
        (single, vec![readme.clone()], "先读 FieldMap.md。"),
        (
            batch,
            vec![readme, field_map],
            "MoonCove 路由消息，PineMint 存储消息。",
        ),
    ] {
        let stop = event(
            json!({"role":"assistant","content":answer,"tool_calls":[]}),
            "stop",
        );
        let (result, trace, additions) =
            guide_after_list(WorkspaceAccess::Read, vec![stream, stop]).await;
        assert_guide_tools(&additions[1], "read_file", &calls);
        assert_eq!(usize::from(trace.tool_count()), 1 + calls.len());
        assert_eq!(result.unwrap().text.trim(), answer);
    }
}

#[tokio::test]
#[ignore = "requires local Jcode, synthetic read-only guide and loopback model only"]
async fn upstream_jcode_read_only_guide_corrects_schema_once_without_replaying_tools() {
    let read = |id: &str, input: Value| {
        let call = read_part(0, id, &input.to_string());
        event(json!({"tool_calls":[call]}), "tool_calls")
    };
    let missing = read("discard_fixture_missing", json!({}));
    let extra = read(
        "discard_fixture_extra",
        json!({"path":"discard_fixture.md","discard_fixture_field":"discard_fixture_value"}),
    );
    let corrected = read("corrected", json!({"path":"README.md"}));
    let answer = "项目包含 MoonCove 和 PineMint。";
    let stop = event(json!({"role":"assistant","content":answer}), "stop");
    let (result, trace, additions) = guide_after_list(
        WorkspaceAccess::Read,
        vec![missing.clone(), corrected, stop],
    )
    .await;
    let guidance = &additions[1];
    assert_eq!(guidance.len(), 1);
    let text = guidance[0]["content"].as_str().unwrap();
    assert!(!text.trim().is_empty());
    assert_eq!(guidance[0], json!({"role":"user","content":text}));
    assert_guide_tools(
        &additions[2],
        "read_file",
        &[("corrected", "README.md", json!({"text":GUIDE_README}))],
    );
    assert_eq!(trace.tool_count(), 2);
    assert_eq!(result.unwrap().text.trim(), answer);

    let (failed, trace, repeated) =
        guide_after_list(WorkspaceAccess::Read, vec![extra, missing.clone()]).await;
    assert_eq!(&repeated[1], guidance);
    let (record, safe) = trace.failed(Duration::ZERO, &failed.unwrap_err(), "jcode", true);
    let record = json!(record);
    assert_eq!(record["code"], "TOOL_ARGUMENTS_INVALID");
    assert_eq!(record["toolCount"], 1);
    assert_eq!(record["retrySafe"], false);
    assert!(safe.is_none());

    let (full, trace, _) = guide_after_list(WorkspaceAccess::Full, vec![missing]).await;
    assert!(full.is_err());
    assert_eq!(trace.tool_count(), 1);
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
                assert!(body["tools"].to_string().contains("run_cli"));
                let result = last["content"].as_str().unwrap_or_default();
                match last["tool_call_id"].as_str() {
                    None => tool("list_files","ls",json!({"path":"."})),
                    Some("ls") if result.contains("source.txt") => tool("read_file","read",json!({"path":"source.txt"})),
                    Some("read") if result.contains("workspace input") => tool("write_file","write",json!({"path":"answer.txt","content":"edited by owner"})),
                    Some("write") if result.contains("saved") => tool("run_cli","cli",json!({"command":"type answer.txt"})),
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
