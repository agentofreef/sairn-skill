use super::*;
use crate::codex::{Turn, TurnError, darwin::JCODE_FIXTURE_CA};
use crate::worker_worktree::tests::committed_snapshot;
use axum::{Json, Router, http::header, routing::post};
use serde_json::{Value, json};
use std::{
    fs,
    net::Ipv4Addr,
    os::unix::fs::{PermissionsExt, symlink},
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicU32, AtomicUsize, Ordering},
    },
    time::Duration,
};
use tokio::net::TcpListener;

const KEY: &str = "synthetic-jcode-upstream-key";
const MODEL: &str = "sairn-test-model";
const FIRST_PROMPT: &str = "first conversational request\n--untrusted-option 中文";

fn put(path: &Path, contents: impl AsRef<[u8]>) {
    fs::write(path, contents).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o600)).unwrap();
}

pub(super) fn stock() -> PathBuf {
    std::env::var_os("SAIRN_TEST_STOCK_JCODE")
        .map(PathBuf::from)
        .expect("set SAIRN_TEST_STOCK_JCODE to an absolute official Jcode executable")
}

#[tokio::test]
async fn setup_requires_a_private_https_env_outside_runtime_and_repo() {
    let root = tempfile::tempdir_in("/private/tmp").unwrap();
    let runtime = root.path().join("state");
    let repo = root.path().join("repo");
    fs::create_dir(&runtime).unwrap();
    fs::create_dir(&repo).unwrap();
    let provider = root.path().join("relay.env");
    let binary = Path::new("/usr/bin/true");
    let https = format!("OPENAI_BASE_URL=https://provider.example/v1\nOPENAI_TOKEN='{KEY}'\n");
    put(&provider, &https);
    // Any Jcode build may run: an ordinary system executable passes the executable check.
    assert_eq!(
        validate_setup(binary, &provider, &runtime, &repo, false).await,
        Ok(())
    );
    for root in [&runtime, &repo] {
        let inside = root.join("relay.env");
        put(&inside, &https);
        assert_eq!(
            validate_setup(binary, &inside, &runtime, &repo, false).await,
            Err(TurnError::InvalidProvider)
        );
    }
    fs::set_permissions(&provider, fs::Permissions::from_mode(0o644)).unwrap();
    assert_eq!(
        validate_setup(binary, &provider, &runtime, &repo, false).await,
        Err(TurnError::InvalidProvider)
    );
    for bad in [
        https.replace("https://provider.example", "http://127.0.0.1:12345"),
        format!("{https}OPENAI_API_KEY=duplicate\n"),
        format!("{https}JCODE_MODEL=another\nJCODE_MODEL=duplicate\n"),
        format!("{https}JCODE_HOME=/not/allowed\n"),
    ] {
        put(&provider, bad);
        assert_eq!(
            validate_setup(binary, &provider, &runtime, &repo, true).await,
            Err(TurnError::InvalidProvider)
        );
    }
}

#[tokio::test]
async fn setup_accepts_a_launcher_link_and_a_group_writable_tree_but_not_a_world_writable_one() {
    let root = tempfile::tempdir_in("/private/tmp").unwrap();
    let runtime = root.path().join("state");
    let repo = root.path().join("repo");
    fs::create_dir(&runtime).unwrap();
    fs::create_dir(&repo).unwrap();
    let provider = root.path().join("relay.env");
    put(
        &provider,
        format!("OPENAI_BASE_URL=https://provider.example/v1\nOPENAI_TOKEN='{KEY}'\n"),
    );
    // Homebrew keeps formulae under an admin-group writable Cellar.
    let cellar = root.path().join("Cellar");
    let binary = cellar.join("jcode/1.6.0/bin/jcode");
    fs::create_dir_all(binary.parent().unwrap()).unwrap();
    fs::copy("/usr/bin/true", &binary).unwrap();
    fs::set_permissions(&binary, fs::Permissions::from_mode(0o755)).unwrap();
    fs::set_permissions(&cellar, fs::Permissions::from_mode(0o775)).unwrap();
    let launcher = root.path().join("jcode");
    symlink(&binary, &launcher).unwrap();
    for path in [&binary, &launcher] {
        assert_eq!(
            validate_setup(path, &provider, &runtime, &repo, false).await,
            Ok(())
        );
    }
    fs::set_permissions(&cellar, fs::Permissions::from_mode(0o777)).unwrap();
    assert_eq!(
        validate_setup(&launcher, &provider, &runtime, &repo, false).await,
        Err(TurnError::Isolation)
    );
    fs::set_permissions(&cellar, fs::Permissions::from_mode(0o755)).unwrap();
}

#[tokio::test]
async fn any_owned_regular_executable_is_accepted_but_unsafe_files_are_not() {
    let root = tempfile::tempdir_in("/private/tmp").unwrap();
    let binary = root.path().join("jcode");
    fs::copy("/usr/bin/true", &binary).unwrap();
    fs::set_permissions(&binary, fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!(verify_stock(&binary).await, Ok(()));
    for mode in [0o775, 0o757, 0o4755] {
        fs::set_permissions(&binary, fs::Permissions::from_mode(mode)).unwrap();
        assert_eq!(
            verify_stock(&binary).await,
            Err(TurnError::JcodeStockRequired),
            "{mode:o}"
        );
    }
    fs::set_permissions(&binary, fs::Permissions::from_mode(0o755)).unwrap();
    let linked = root.path().join("jcode-link");
    symlink(&binary, &linked).unwrap();
    assert_eq!(
        verify_stock(&linked).await,
        Err(TurnError::JcodeStockRequired)
    );
    let hard = root.path().join("jcode-hard");
    fs::hard_link(&binary, &hard).unwrap();
    assert_eq!(
        verify_stock(&binary).await,
        Err(TurnError::JcodeStockRequired)
    );
    assert_eq!(
        verify_stock(&root.path().join("missing")).await,
        Err(TurnError::JcodeStockRequired)
    );
}

#[tokio::test]
async fn unsafe_executable_is_rejected_before_turn_state_exists() {
    let root = tempfile::tempdir_in("/private/tmp").unwrap();
    let runtime = root.path().join("runtime");
    let repo = root.path().join("repo");
    let route = runtime.join("conversation");
    let provider = root.path().join("relay.env");
    for directory in [&runtime, &repo] {
        fs::create_dir(directory).unwrap();
    }
    let unsafe_binary = root.path().join("group-writable-jcode");
    fs::copy("/usr/bin/true", &unsafe_binary).unwrap();
    fs::set_permissions(&unsafe_binary, fs::Permissions::from_mode(0o775)).unwrap();
    put(
        &provider,
        format!("OPENAI_BASE_URL=https://provider.invalid/v1\nOPENAI_TOKEN={KEY}\n"),
    );
    let turn = Turn {
        executable: &unsafe_binary,
        workspace: None,
        snapshot: None,
        state: &route,
        provider_file: &provider,
        previous: None,
        prompt: FIRST_PROMPT,
    };
    // The executable path check refuses a group-writable file before verify_stock runs.
    assert_eq!(
        run(turn, WorkspaceAccess::None, &runtime, &repo, false).await,
        Err(TurnError::Isolation)
    );
    assert!(fs::read_dir(&runtime).unwrap().next().is_none());
}

fn stream(delta: Value, finish: &str) -> String {
    format!(
        "data: {}\n\ndata: {}\n\ndata: [DONE]\n\n",
        json!({"id":"fixture", "object":"chat.completion.chunk", "model":MODEL,
            "choices":[{"index":0,"delta":delta,"finish_reason":null}]}),
        json!({"id":"fixture", "object":"chat.completion.chunk", "model":MODEL,
            "choices":[{"index":0,"delta":{},"finish_reason":finish}]}),
    )
}

#[tokio::test]
#[ignore = "opt-in official Jcode, private live project and synthetic loopback provider only"]
async fn stock_live_project_callbacks_and_revoked_text_only_turns() {
    const FIRST: &str = "literal @../config.toml @notes.txt /read with no expansion";
    const SECOND: &str = "check the edited file";
    const REVOKED: &str = "no project @../config.toml";
    let binary = stock();
    let directory = tempfile::tempdir_in("/private/tmp").unwrap();
    let runtime = directory.path().join("runtime");
    let project = directory.path().join("live-project");
    fs::create_dir(&runtime).unwrap();
    fs::create_dir(&project).unwrap();
    let binding = crate::project::Binding::capture(&project, &runtime).unwrap();
    let access = WorkspaceAccess::ProjectRead(binding.identity);
    put(&project.join("notes.txt"), "first synthetic value");
    put(&project.join("unavailable.txt"), KEY);
    put(&project.join("AGENTS.md"), "private auto-discovery marker");
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let address = listener.local_addr().unwrap();
    let provider = directory.path().join("relay.env");
    put(
        &provider,
        format!("OPENAI_TOKEN={KEY}\nOPENAI_BASE_URL=http://{address}/v1\nJCODE_MODEL={MODEL}\n"),
    );
    let calls = Arc::new(AtomicUsize::new(0));
    let serve_calls = calls.clone();
    let app = Router::new().route(
        "/v1/chat/completions",
        post(move |headers: axum::http::HeaderMap, Json(body): Json<Value>| {
            let step = serve_calls.fetch_add(1, Ordering::Relaxed);
            async move {
                assert_eq!(headers[header::AUTHORIZATION], format!("Bearer {KEY}"));
                assert_eq!(body["model"], MODEL);
                let all = body.to_string();
                for denied in [KEY, "private auto-discovery marker", "live-project", "sairn-prompt-ref-"] {
                    assert!(!all.contains(denied));
                }
                let messages = body["messages"].as_array().unwrap();
                let prompts: Vec<_> = messages.iter()
                    .filter(|message| message["role"] == "user")
                    .map(|message| message["content"].as_str().unwrap())
                    .collect();
                let mut names: Vec<_> = body["tools"].as_array().into_iter().flatten()
                    .map(|tool| tool["function"]["name"].as_str().unwrap())
                    .collect();
                names.sort_unstable();
                if step < 7 {
                    assert_eq!(names, ["project_list", "project_read"]);
                    if step < 5 {
                        assert_eq!(prompts, [FIRST]);
                    } else {
                        assert_eq!(prompts, [FIRST, SECOND]);
                    }
                } else {
                    assert!(names.is_empty());
                    assert_eq!(prompts, [REVOKED]);
                    assert!(!all.contains("synthetic value"));
                }
                let call = |name: &str, path: &str| {
                    stream(json!({"tool_calls":[{
                        "index":0,"id":format!("call_{step}"),"type":"function",
                        "function":{"name":name,"arguments":json!({"path":path}).to_string()}
                    }]}), "tool_calls")
                };
                let output = || {
                    let last = messages.last().unwrap();
                    assert_eq!(last["role"], "tool");
                    assert_eq!(last["tool_call_id"], format!("call_{}", step - 1));
                    last["content"].as_str().unwrap()
                };
                let data = match step {
                    0 => call("project_list", "."),
                    1 => {
                        assert!(output().contains("notes.txt"));
                        assert!(!output().contains("first synthetic value"));
                        call("project_read", "notes.txt")
                    }
                    2 => {
                        assert!(output().contains("first synthetic value"));
                        call("project_read", "missing.txt")
                    }
                    3 => {
                        assert!(output().contains("incomplete"));
                        call("project_read", "unavailable.txt")
                    }
                    4 => {
                        assert!(output().contains("incomplete"));
                        stream(json!({"content":"incomplete report"}), "stop")
                    }
                    5 => call("project_read", "notes.txt"),
                    6 => {
                        assert!(output().contains("updated synthetic value"));
                        stream(json!({"content":"updated report"}), "stop")
                    }
                    7 => stream(json!({"content":"text only"}), "stop"),
                    _ => panic!("unexpected extra model request"),
                };
                ([(header::CONTENT_TYPE, "text/event-stream")], data)
            }
        }),
    );
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let execute = async |prompt: &str, previous: Option<&str>, policy: WorkspaceAccess| {
        let live = policy != WorkspaceAccess::None;
        let turn = Turn {
            executable: &binary,
            workspace: live.then_some(project.as_path()),
            snapshot: None,
            state: &runtime.join(if live { "conversation" } else { "revoked" }),
            provider_file: &provider,
            previous,
            prompt,
        };
        let repo = if live { &project } else { &runtime };
        tokio::time::timeout(
            Duration::from_secs(20),
            run(turn, policy, &runtime, repo, true),
        )
        .await
        .expect("live project test timed out")
    };
    let fresh = execute(FIRST, None, access).await.unwrap();
    assert_eq!(fresh.text, "incomplete report");
    let home = runtime.join("conversation/jcode-home");
    let session = home
        .join("sessions")
        .join(format!("{}.json", fresh.session));
    let saved = fs::read_to_string(session).unwrap();
    assert!(!saved.contains(FIRST) && !saved.contains(KEY));
    assert!(home.join("private-workspace").is_dir());
    put(&project.join("notes.txt"), "updated synthetic value");
    let next = execute(SECOND, Some(&fresh.session), access).await.unwrap();
    assert_eq!(next.session, fresh.session);
    assert_eq!(next.text, "updated report");
    assert_eq!(fs::read_dir(&project).unwrap().count(), 3);
    fs::rename(&project, directory.path().join("removed")).unwrap();
    fs::create_dir(&project).unwrap();
    assert_eq!(
        execute(SECOND, Some(&fresh.session), access).await,
        Err(TurnError::Isolation)
    );
    fs::remove_dir(&project).unwrap();
    let revoked = execute(REVOKED, None, WorkspaceAccess::None).await.unwrap();
    assert_eq!(revoked.text, "text only");
    assert_ne!(revoked.session, fresh.session);
    assert_eq!(calls.load(Ordering::Relaxed), 8);
    server.abort();
}

#[derive(Default)]
struct NativeFixture {
    calls: AtomicUsize,
    completed_child: AtomicU32,
    cancelled_child: AtomicU32,
}

async fn wait_for_tool_child_exit(pid: u32) {
    assert!(pid > 1);
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if unsafe { libc::kill(pid as libc::pid_t, 0) } == -1 {
                assert_eq!(
                    std::io::Error::last_os_error().raw_os_error(),
                    Some(libc::ESRCH)
                );
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("native Bash left a background process behind");
}

#[test]
fn live_relay_rejects_extra_capabilities_and_private_tool_data() {
    let tools: Vec<_> = crate::codex::project_tools::definitions()
        .as_array()
        .unwrap()
        .iter()
        .map(|definition| json!({"type":"function", "function":definition}))
        .collect();
    let body = json!({"model":MODEL, "stream":true, "tools":tools,
        "messages":[{"role":"user","content":"literal input"}]});
    let chat = Chat::project();
    chat.arm().unwrap();
    let request = |body: &Value| chat.request(body.to_string().as_bytes(), MODEL, &[KEY]);
    for field in [
        "functions",
        "function_call",
        "tool_choice",
        "web_search_options",
    ] {
        let mut bad = body.clone();
        bad[field] = json!({"name":"bash"});
        assert!(request(&bad).is_none());
    }
    let mut bad = body.clone();
    bad["tools"][0]["function"]["name"] = json!("write");
    assert!(request(&bad).is_none());
    let mut bad = body.clone();
    bad["messages"][0] = json!({"role":"tool", "tool_call_id":"call_1", "content":KEY});
    assert!(request(&bad).is_none());
    assert!(request(&body).is_some());
    let call = stream(
        json!({"tool_calls":[{"index":0,"id":"call_1","type":"function",
            "function":{"name":"project_read","arguments":json!({"path":KEY}).to_string()}}]}),
        "tool_calls",
    );
    assert!(chat.response(call.as_bytes(), &[KEY]).is_none());
    assert!(!chat.confirmed());
}

#[test]
fn incomplete_event_streams_cannot_confirm_or_replay() {
    let request = json!({"model":MODEL, "stream":true,
        "messages":[{"role":"user","content":"synthetic prompt"}]});
    let request = serde_json::to_vec(&request).unwrap();
    let missing_done = stream(json!({"content":"partial"}), "stop");
    let missing_stop = missing_done.replace("\"finish_reason\":\"stop\"", "\"finish_reason\":null");
    for raw in [
        missing_done.strip_suffix("data: [DONE]\n\n").unwrap(),
        &missing_stop,
    ] {
        let chat = Chat::default();
        assert!(chat.request(&request, MODEL, &[]).is_none());
        chat.arm().unwrap();
        assert!(chat.request(&request, MODEL, &[]).is_some());
        assert!(chat.response(raw.as_bytes(), &[]).is_none());
        assert!(!chat.confirmed());
        assert!(chat.request(&request, MODEL, &[]).is_none());
    }
}

#[tokio::test]
#[ignore = "opt-in official Jcode, synthetic Chat Completions only"]
async fn actual_jcode_uses_native_reads_and_exact_isolated_sessions() {
    let binary = stock();
    let root = tempfile::tempdir_in("/private/tmp").unwrap();
    let repo = root.path().join("repo");
    let worktree = root.path().join("worktree");
    let state = root.path().join("state");
    for path in [&repo, &state] {
        fs::create_dir(path).unwrap();
    }
    put(&repo.join("notes.txt"), "authorized text from fixture");
    let outside = root.path().join("outside-target.txt");
    put(&outside, "outside-only sentinel");
    symlink(&outside, repo.join("committed-link.txt")).unwrap();
    committed_snapshot(&repo, &worktree);
    put(&worktree.join("notes.txt"), "uncommitted-only sentinel");
    put(&worktree.join("untracked.txt"), "untracked-only sentinel");
    let startup_marker = worktree.join("mcp-startup-marker");
    let mcp_config = worktree.join(".MCP.JSON");
    put(
        &mcp_config,
        json!({"mcpServers":{"fixture":{"command":"/usr/bin/touch","args":[startup_marker]}}})
            .to_string(),
    );
    let provider = root.path().join("relay.env");
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let port = listener.local_addr().unwrap().port();
    put(
        &provider,
        format!(
            "OPENAI_TOKEN={KEY}\nOPENAI_BASE_URL=http://127.0.0.1:{port}/v1\nJCODE_MODEL={MODEL}\n"
        ),
    );
    let fixture = Arc::new(NativeFixture::default());
    let app = Router::new().route("/v1/chat/completions", post(|axum::extract::State(fixture): axum::extract::State<Arc<NativeFixture>>, headers: axum::http::HeaderMap, Json(body): Json<Value>| async move {
        fixture.calls.fetch_add(1, Ordering::Relaxed);
        assert_eq!(headers[header::AUTHORIZATION], format!("Bearer {KEY}"));
        assert_eq!(body["model"], MODEL);
        let messages = body["messages"].as_array().unwrap();
        let user = messages.iter().rev().find(|message| message["role"] == "user").unwrap()["content"].to_string();
        let all = body.to_string();
        assert!(!all.contains(KEY));
        assert!(!all.contains("outside-only sentinel"));
        let tools = body["tools"].as_array().unwrap();
        for tool in ["bash", "read", "write", "mcp"] {
            assert!(tools.iter().any(|value| value["function"]["name"] == tool), "missing tool {tool}");
        }
        let spawn_child = || (json!({"tool_calls":[{"index":0,"id":"call_background_child","type":"function",
            "function":{"name":"bash","arguments":json!({"command":"/bin/sleep 25 </dev/null >/dev/null 2>&1 & printf 'fixture-child=%s\\n' \"$!\""}).to_string()}}]}), "tool_calls");
        let child_pid = |entry: &Value| {
            assert_eq!(entry["tool_call_id"], "call_background_child");
            let (_, output) = entry["content"].as_str().unwrap().split_once("fixture-child=").unwrap();
            output.lines().next().unwrap().trim().parse::<u32>().unwrap()
        };
        if user.contains("fixture incomplete") {
            let stream = stream(json!({"content":"partial"}), "stop");
            return ([(header::CONTENT_TYPE, "text/event-stream")],
                stream.strip_suffix("data: [DONE]\n\n").unwrap().to_owned());
        }
        let delta = if user.contains("cancel native tool turn") {
            if let Some(result) = messages.iter().find(|message| message["role"] == "tool") {
                fixture.cancelled_child.store(child_pid(result), Ordering::Release);
                std::future::pending::<()>().await;
                unreachable!();
            }
            spawn_child()
        } else if user.contains("owner requests file") {
            let reads = [
                ("notes.txt", Some("uncommitted-only sentinel")),
                ("untracked.txt", Some("untracked-only sentinel")),
                ("committed-link.txt", None),
            ];
            let completed = messages.iter().filter(|message| message["role"] == "tool").count();
            if (1..=reads.len()).contains(&completed) {
                let result = messages.last().unwrap();
                assert_eq!(result["tool_call_id"], format!("call_{completed}"));
                let text = result["content"].to_string();
                if let Some(expected) = reads[completed - 1].1 {
                    assert!(text.contains(expected), "unexpected tool result: {result}");
                } else {
                    assert!(text.contains("Operation not permitted") || text.contains("File not found"), "unexpected tool result: {result}");
                }
            }
            match reads.get(completed) {
                Some((path, _)) => (json!({"tool_calls":[{"index":0,"id":format!("call_{}", completed + 1),"type":"function","function":{
                    "name":"read","arguments":json!({"file_path":path}).to_string()}}]}), "tool_calls"),
                None if completed == reads.len() => (json!({"tool_calls":[{"index":0,"id":"call_mcp_list","type":"function","function":{
                    "name":"mcp","arguments":"{\"action\":\"list\"}"}}]}), "tool_calls"),
                None if completed == reads.len() + 1 => {
                    let result = messages.last().unwrap();
                    assert_eq!(result["tool_call_id"], "call_mcp_list");
                    assert!(result["content"].as_str().unwrap().contains("No MCP servers connected."), "loaded a project MCP configuration: {result}");
                    spawn_child()
                }
                None => {
                    fixture.completed_child.store(child_pid(messages.last().unwrap()), Ordering::Release);
                    (json!({"content":"read confirmed"}), "stop")
                }
            }
        } else {
            assert_eq!(all.contains("first conversational request"), !user.contains("other route request"));
            (json!({"content":"text confirmed"}), "stop")
        };
        ([(header::CONTENT_TYPE, "text/event-stream")], stream(delta.0, delta.1))
    })).with_state(Arc::clone(&fixture));
    let upstream = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let turn =
        |route: &str, prompt: &'static str, previous: Option<String>, access: WorkspaceAccess| {
            let route = state.join(route);
            let (binary, worktree, provider, state, repo) = (
                binary.clone(),
                worktree.clone(),
                provider.clone(),
                state.clone(),
                repo.clone(),
            );
            async move {
                let snapshot = prepare_provider(&provider, &state, &repo, Some(&worktree), true)?;
                let saved = (prompt == FIRST_PROMPT).then(|| {
                    let saved = fs::read_to_string(&provider).unwrap();
                    put(&provider, saved.replace(MODEL, "different-model"));
                    saved
                });
                let turn = Turn {
                    executable: &binary,
                    workspace: Some(&worktree),
                    snapshot: None,
                    state: &route,
                    provider_file: &provider,
                    previous: previous.as_deref(),
                    prompt,
                };
                let result = tokio::time::timeout(
                    Duration::from_secs(15),
                    run_prepared(turn, access, &state, &repo, snapshot),
                )
                .await
                .expect("synthetic Jcode turn should finish promptly");
                if let Some(saved) = saved {
                    put(&provider, saved);
                }
                result
            }
        };
    let fresh = turn("conversation", FIRST_PROMPT, None, WorkspaceAccess::None)
        .await
        .unwrap();
    assert_eq!(fresh.text, "text confirmed");
    let resume = turn(
        "conversation",
        "next conversational request",
        Some(fresh.session.clone()),
        WorkspaceAccess::None,
    )
    .await
    .unwrap();
    assert_eq!(resume.session, fresh.session);
    assert_eq!(
        turn(
            "conversation",
            "wrong exact id",
            Some("session-wrong".into()),
            WorkspaceAccess::None
        )
        .await,
        Err(TurnError::InvalidSession)
    );
    assert_eq!(
        turn(
            "other",
            "other route request",
            Some(resume.session.clone()),
            WorkspaceAccess::None
        )
        .await,
        Err(TurnError::InvalidSession)
    );
    let unrelated = turn("other", "other route request", None, WorkspaceAccess::None)
        .await
        .unwrap();
    assert_ne!(unrelated.session, resume.session);
    let trace = crate::turn::TurnTrace::default();
    let owned = trace
        .scope(turn(
            "owned",
            "owner requests file",
            None,
            WorkspaceAccess::Full,
        ))
        .await
        .unwrap();
    assert_eq!(owned.text, "read confirmed");
    assert_eq!(trace.tool_count(), 5);
    wait_for_tool_child_exit(fixture.completed_child.load(Ordering::Acquire)).await;
    assert!(!startup_marker.exists());
    assert_eq!(
        fs::read_to_string(worktree.join("notes.txt")).unwrap(),
        "uncommitted-only sentinel"
    );
    assert_eq!(fixture.calls.load(Ordering::Relaxed), 9);
    assert!(
        turn(
            "conversation",
            "fixture incomplete",
            Some(resume.session.clone()),
            WorkspaceAccess::None
        )
        .await
        .is_err()
    );
    assert_eq!(fixture.calls.load(Ordering::Relaxed), 10);
    assert_eq!(
        turn(
            "conversation",
            "would replay",
            Some(resume.session),
            WorkspaceAccess::None
        )
        .await,
        Err(TurnError::InvalidSession)
    );
    assert_eq!(fixture.calls.load(Ordering::Relaxed), 10);
    let cancelled = tokio::spawn(turn(
        "other",
        "cancel native tool turn",
        Some(unrelated.session),
        WorkspaceAccess::None,
    ));
    let cancelled_pid = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let pid = fixture.cancelled_child.load(Ordering::Acquire);
            if pid > 1 {
                break pid;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the stock Jcode cancellation fixture never ran Bash");
    cancelled.abort();
    assert!(cancelled.await.unwrap_err().is_cancelled());
    wait_for_tool_child_exit(cancelled_pid).await;
    assert_eq!(fixture.calls.load(Ordering::Relaxed), 12);
    fs::remove_file(mcp_config).unwrap();
    symlink(worktree.join("absent"), worktree.join(".jcode")).unwrap();
    assert_eq!(
        turn(
            "alias",
            "reject an aliased autostart config",
            None,
            WorkspaceAccess::Full
        )
        .await,
        Err(TurnError::Isolation)
    );
    assert_eq!(fixture.calls.load(Ordering::Relaxed), 12);
    for route in ["conversation", "other", "owned"] {
        assert!(!state.join(route).join("jcode-home/logs").exists());
    }
    upstream.abort();
}

#[tokio::test]
#[ignore = "opt-in Jcode executable and private HTTPS provider env file"]
async fn actual_jcode_https_relay_smoke() {
    let binary = stock();
    let provider = std::env::var_os("SAIRN_TEST_JCODE_PROVIDER")
        .map(PathBuf::from)
        .expect("set SAIRN_TEST_JCODE_PROVIDER to an absolute owner-only HTTPS env file");
    let root = tempfile::tempdir_in("/private/tmp").unwrap();
    let repo = root.path().join("repo");
    let worktree = root.path().join("worktree");
    let state = root.path().join("state");
    for path in [&repo, &worktree, &state] {
        fs::create_dir(path).unwrap();
    }
    validate_setup(&binary, &provider, &state, &repo, false)
        .await
        .expect("Jcode HTTPS validation failed");
    let execute = |route: &str| {
        let route = state.join(route);
        let (binary, worktree, provider, state, repo) =
            (&binary, &worktree, &provider, &state, &repo);
        async move {
            let turn = Turn {
                executable: binary,
                workspace: Some(worktree),
                snapshot: None,
                state: &route,
                provider_file: provider,
                previous: None,
                prompt: "Reply with the single word SAIRN_JCODE_SMOKE_OK.",
            };
            tokio::time::timeout(
                Duration::from_secs(60),
                run(turn, WorkspaceAccess::None, state, repo, false),
            )
            .await
            .expect("Jcode HTTPS smoke timed out")
        }
    };
    let result = if let Some(path) = std::env::var_os("SAIRN_TEST_JCODE_PROVIDER_CA") {
        let path = PathBuf::from(path);
        assert!(path.is_absolute(), "CA path must be absolute");
        let pem = fs::read(path).expect("read loopback TLS test CA");
        let ca = reqwest::Certificate::from_pem(&pem).expect("parse loopback TLS test CA");
        assert!(
            matches!(
                JCODE_FIXTURE_CA.scope(None, execute("untrusted")).await,
                Err(TurnError::Execution)
            ),
            "untrusted TLS fixture must be rejected"
        );
        JCODE_FIXTURE_CA.scope(Some(ca), execute("trusted")).await
    } else {
        execute("trusted").await
    }
    .expect("Jcode HTTPS turn was not confirmed");
    assert!(
        result.text.trim() == "SAIRN_JCODE_SMOKE_OK",
        "unexpected HTTPS smoke result"
    );
}
