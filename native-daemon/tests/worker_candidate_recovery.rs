#![cfg(all(unix, feature = "worker-candidate"))]

use axum::{
    Json, Router,
    body::{Body, to_bytes},
    http::{Method, Request, StatusCode, header},
    response::{IntoResponse, Response},
};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, Permissions},
    os::unix::fs::PermissionsExt,
    path::Path,
    process::{Output, Stdio},
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{net::TcpListener, process::Command, time::timeout};

const OWNER: &str = "usr_01010101010101010101010101010101";
const AGENT: &str = "agtc_02020202020202020202020202020202";
const TOPIC: &str = "topic_03030303030303030303030303030303";
const CONVERSATION: &str = "conv_04040404040404040404040404040404";
const EVENT: &str = "evt_05050505050505050505050505050505";
const SOURCE: &str = "msg_06060606060606060606060606060606";
const REPLY: &str = "msg_07070707070707070707070707070707";
const DEVICE: &str = "dev_08080808080808080808080808080808";
const POLICY: &str = "42c97fd5-5e46-4d71-b039-e50e0673a996";
const PARTICIPATION: &str = "2026-12-03T06:59:00Z";
const ORDINARY_EVENT: &str = "evt_09090909090909090909090909090909";
const FOLLOWUP_EVENT: &str = "evt_10101010101010101010101010101010";
const FOLLOWUP_MESSAGE: &str = "msg_11111111111111111111111111111111";
const SESSION: &str = "99f7d7f2-0f22-4e75-93c8-c4ad24af7007";
const RESPONDED: &str = "Persisted reply from the interrupted turn";
const JOURNAL: &str = "managed-example.native-job.json";
const VIEW: &str = "managed-example.view.json";

#[derive(PartialEq)]
enum Recovery {
    Direct,
    Started,
    DirectedTopic,
    LegacyPolicy,
    DirectedWorkspaceFailure,
    Supervised,
}

#[derive(Default)]
struct Observation {
    sends: usize,
    stored: Option<Value>,
    processed: usize,
    launches: usize,
    pulls: usize,
    later_acks: i64,
    later_dm_read: bool,
    presence: Vec<bool>,
}

impl Observation {
    fn checkpoint(&self) -> i64 {
        i64::from(self.processed > 0) + self.later_acks
    }
}

fn fingerprint(value: &Value) -> String {
    format!("{:x}", Sha256::digest(value.to_string()))
}

fn private_write(path: &Path, body: impl AsRef<[u8]>) {
    fs::write(path, body).unwrap();
    fs::set_permissions(path, Permissions::from_mode(0o600)).unwrap();
}

fn payload(status: StatusCode, body: Value) -> Response {
    (status, [("x-agent-social-actor", "agent")], Json(body)).into_response()
}

fn empty(status: StatusCode) -> Response {
    (status, [("x-agent-social-actor", "agent")]).into_response()
}

fn start_worker(state: &Path, base: &str, command: &str) -> tokio::process::Child {
    Command::new(env!("CARGO_BIN_EXE_agent-social-worker-candidate"))
        .arg(state)
        .args([command, base, AGENT])
        .env_clear()
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap()
}

async fn run_worker(state: &Path, base: &str) -> Output {
    let mut worker = start_worker(state, base, "rehearse");
    let parent = worker.stdin.take().unwrap();
    let output = timeout(Duration::from_secs(12), worker.wait_with_output())
        .await
        .unwrap()
        .unwrap();
    drop(parent);
    output
}

#[tokio::test]
async fn lost_reply_and_ack_receipts_recover_without_replaying_the_turn() {
    recover_turn(Recovery::Direct).await;
}

#[tokio::test]
async fn previously_started_turn_reports_unconfirmed_without_running_a_harness() {
    recover_turn(Recovery::Started).await;
}

#[tokio::test]
async fn directed_topic_recovers_a_lost_receipt_after_the_source_shows_answered() {
    recover_turn(Recovery::DirectedTopic).await;
}

#[tokio::test]
async fn directed_request_without_a_server_revision_is_not_acknowledged() {
    recover_turn(Recovery::LegacyPolicy).await;
}

#[tokio::test]
async fn new_directed_agent_request_reports_workspace_failure_and_recovers_lost_receipts() {
    recover_turn(Recovery::DirectedWorkspaceFailure).await;
}

#[tokio::test]
async fn one_supervised_process_recovers_polls_and_withdraws_presence_on_pipe_close() {
    recover_turn(Recovery::Supervised).await;
}

#[tokio::test]
async fn closing_control_pipe_clears_an_active_preparation_with_an_unconfirmed_receipt() {
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let root = tempfile::tempdir_in("/private/tmp").unwrap();
    let state = root.path().join("state");
    let repo = root.path().join("source");
    fs::create_dir(&state).unwrap();
    fs::set_permissions(&state, Permissions::from_mode(0o700)).unwrap();
    fs::create_dir(&repo).unwrap();
    let git = |args: &[&str]| {
        let status = std::process::Command::new("/usr/bin/git")
            .current_dir(&repo)
            .env_clear()
            .envs([
                ("GIT_CONFIG_NOSYSTEM", "1"),
                ("GIT_CONFIG_GLOBAL", "/dev/null"),
            ])
            .args([
                "-c",
                "user.name=Fixture",
                "-c",
                "user.email=fixture@example.invalid",
            ])
            .args(args)
            .status()
            .unwrap();
        assert!(status.success(), "git {args:?}");
    };
    let branch = "agent-social/example-a";
    git(&["init", "-q", "--template=", "-b", "main"]);
    git(&["commit", "-q", "--allow-empty", "-m", "Fixture baseline"]);
    git(&[
        "worktree",
        "add",
        "-q",
        "--no-track",
        "-b",
        branch,
        state.join("worktree-example").to_str().unwrap(),
        "HEAD",
    ]);
    let credentials = root.path().join("agent-token");
    let token = format!("as_a_{}", "A".repeat(43));
    private_write(&credentials, &token);
    private_write(
        &state.join("managed-agents.json"),
        json!([{
            "id":"example", "name":"Example", "repo":repo, "baseline":"main", "branch":branch,
            "apiOrigin":base, "connectionId":AGENT, "topicId":TOPIC, "senderId":OWNER,
            "credentialFile":credentials, "harness":"codex", "codex":"/usr/bin/false",
            "codexEnvFile":"/private/test/must-not-read", "deviceId":DEVICE,
        }])
        .to_string(),
    );

    let preparation = Arc::new(tokio::sync::Notify::new());
    let observed = Arc::new(Mutex::new(Vec::new()));
    let server = Router::new().fallback({
        let preparation = preparation.clone();
        let observed = observed.clone();
        move |request: Request<Body>| {
            let preparation = preparation.clone();
            let observed = observed.clone();
            let token = token.clone();
            async move {
                assert_eq!(request.headers()[header::AUTHORIZATION], format!("Bearer {token}"));
                let path = request.uri().path().to_owned();
                match (request.method().as_str(), path.as_str()) {
                    ("GET", "/v1/agent/status") => payload(StatusCode::OK, json!({"actor":{"type":"agent", "id":AGENT,
                        "topic_id":TOPIC, "scopes":["topic.read", "conversation.read", "message.send", "event.read", "event.ack"]}})),
                    ("GET", "/v1/agent/events/status") => payload(StatusCode::OK, json!({"subscribed":true,"types":["topic.message.created","dm.agent.message.created"],
                        "checkpoint":URL_SAFE_NO_PAD.encode(format!("{AGENT}:0")), "checkpoint_sequence":0,"expired_through":0,"webhook_configured":false})),
                    ("GET", "/v1/agent/events") => payload(StatusCode::OK, json!({"items":[{
                        "event_id":EVENT, "sequence":1, "version":"1.0", "created_at":"2026-12-03T07:00:00Z",
                        "recipient":{"user_id":OWNER}, "type":"dm.agent.message.created",
                        "data":{"conversation_id":CONVERSATION,"message_id":SOURCE,"target_agent_id":AGENT},
                    }],"has_more":false,"retry_pending":false,"next_cursor":URL_SAFE_NO_PAD.encode(format!("{AGENT}:1"))})),
                    ("GET", path) if path == format!("/v1/dm/{CONVERSATION}/messages/{SOURCE}") => payload(StatusCode::OK, json!({
                        "message_id":SOURCE,"conversation_id":CONVERSATION,"sequence":5,"actor_type":"human",
                        "actor_id":OWNER,"principal_user_id":OWNER,"authorship":"human_authored","payload":{"text":"Fixture request"}})),
                    ("PUT", "/v1/agent/runtime/heartbeat") => {
                        let body: Value = serde_json::from_slice(&to_bytes(request.into_body(), 4096).await.unwrap()).unwrap();
                        observed.lock().unwrap().push(if body["active"] == true { "online" } else { "offline" });
                        payload(StatusCode::OK, json!({"status":"recorded"}))
                    }
                    ("POST", path) if path == format!("/v1/agent/events/{EVENT}/ack") => {
                        let body: Value = serde_json::from_slice(&to_bytes(request.into_body(), 4096).await.unwrap()).unwrap();
                        assert_eq!(body, json!({"stage":"accepted"}));
                        observed.lock().unwrap().push("accepted");
                        empty(StatusCode::NO_CONTENT)
                    }
                    ("PUT", path) if path == format!("/v1/agent/events/{EVENT}/reply-preparation") => {
                        assert!(request.uri().query().is_none());
                        observed.lock().unwrap().push("lease-started");
                        preparation.notify_one();
                        std::future::pending().await
                    }
                    ("DELETE", path) if path == format!("/v1/agent/events/{EVENT}/reply-preparation") => {
                        observed.lock().unwrap().push("lease-cancelled");
                        empty(StatusCode::NO_CONTENT)
                    }
                    _ => {
                        observed.lock().unwrap().push("unexpected request");
                        empty(StatusCode::NOT_FOUND)
                    }
                }
            }
        }
    });
    let server = tokio::spawn(async { axum::serve(listener, server).await.unwrap() });
    let mut worker = start_worker(&state, &base, "run");
    let control = worker.stdin.take().unwrap();
    timeout(Duration::from_secs(8), preparation.notified())
        .await
        .unwrap();
    assert!(worker.try_wait().unwrap().is_none());
    drop(control);
    let output = timeout(Duration::from_secs(3), worker.wait_with_output())
        .await
        .unwrap()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let observed = observed.lock().unwrap();
    assert_eq!(&observed[..3], ["online", "accepted", "lease-started"]);
    assert_eq!(observed.len(), 5);
    assert!(observed[3..].contains(&"lease-cancelled") && observed[3..].contains(&"offline"));
    assert!(!state.join(JOURNAL).exists());
    server.abort();
}

async fn recover_turn(recovery: Recovery) {
    let interrupted = recovery == Recovery::Started;
    let failed_workspace = recovery == Recovery::DirectedWorkspaceFailure;
    let legacy_policy = recovery == Recovery::LegacyPolicy;
    let fresh_request = failed_workspace || legacy_policy;
    let topic = recovery == Recovery::DirectedTopic || fresh_request;
    let supervised = recovery == Recovery::Supervised;
    let expected = if failed_workspace {
        "我收到了请求，但无法安全访问所需的工作区或工具。请 Agent 所有者检查本机环境和授权。"
    } else if interrupted {
        "本机授权任务未能确认完成，可能已经产生部分改动。请在工作区检查；这条请求不会自动重跑。"
    } else {
        RESPONDED
    };
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let root = tempfile::Builder::new()
        .permissions(Permissions::from_mode(0o700))
        .tempdir()
        .unwrap();
    let state = root.path().join("state");
    let credentials = root.path().join("agent-token");
    fs::create_dir(&state).unwrap();
    fs::set_permissions(&state, Permissions::from_mode(0o700)).unwrap();
    let token = format!("as_a_{}", "A".repeat(43));
    private_write(&credentials, &token);
    let mut config = json!({
        "id":"example", "name":"Example", "repo":"/private/test/must-not-run", "baseline":"main",
        "branch":"agent-social/example-a", "apiOrigin":base, "connectionId":AGENT, "topicId":TOPIC,
        "senderId":OWNER, "credentialFile":credentials, "harness":"codex", "codex":"/usr/bin/false",
        "codexEnvFile":"/private/test/must-not-read",
    });
    if supervised {
        config["deviceId"] = json!(DEVICE);
    }
    private_write(
        &state.join("managed-agents.json"),
        json!([config]).to_string(),
    );
    let binding = fingerprint(&json!([base, AGENT, OWNER, TOPIC]));
    let (route, guard) = if topic {
        let stamp = chrono::DateTime::parse_from_rfc3339(PARTICIPATION)
            .unwrap()
            .with_timezone(&chrono::Utc);
        (
            json!(["topic", TOPIC, CONVERSATION, stamp, null]),
            json!([POLICY, 3]),
        )
    } else {
        (json!(["agent_dm", OWNER, CONVERSATION, null]), Value::Null)
    };
    let scope = fingerprint(&json!([
        binding,
        route,
        fingerprint(&config),
        guard,
        true,
        false
    ]));
    let mut event = json!({
        "event_id":EVENT, "sequence":1, "version":"1.0", "created_at":"2026-12-03T07:00:00Z",
        "recipient":{"user_id":OWNER}, "type":"dm.agent.message.created",
        "data":{"conversation_id":CONVERSATION,"message_id":SOURCE,"target_agent_id":AGENT},
    });
    if topic {
        event["type"] = json!("topic.message.created");
        event["data"] = json!({"topic_id":TOPIC,"conversation_id":CONVERSATION,
            "message_id":SOURCE,"reply_requested_from":AGENT});
    }
    let stage = if interrupted {
        json!({"type":"started"})
    } else {
        json!({"type":"ready", "text":RESPONDED, "session":SESSION})
    };
    let saved = json!({"binding":binding, "base":"", "completed":0, "sessions":{},
        "pending":{"event":event, "sequence":1, "scope":scope, "stage":stage}});
    if !fresh_request {
        private_write(&state.join(JOURNAL), saved.to_string());
    }

    let observed = Arc::new(Mutex::new(Observation::default()));
    let server = Router::new().fallback({
        let observed = observed.clone();
        move |request: Request<Body>| {
            let observed = observed.clone();
            let token = token.clone();
            let event = event.clone();
            async move {
                assert_eq!(request.headers()[header::AUTHORIZATION], format!("Bearer {token}"));
                assert_eq!(request.headers()["x-agent-social-expect-actor"], "agent");
                let path = request.uri().path().to_owned();
                let method = request.method().clone();
                if method == Method::GET && path == "/v1/agent/status" {
                    return payload(StatusCode::OK, json!({"actor":{"type":"agent", "id":AGENT,"topic_id":TOPIC,
                        "scopes":["topic.read", "conversation.read", "message.send", "event.read", "event.ack"]}}));
                }
                if method == Method::GET && path == "/v1/agent/events/status" {
                    let sequence = observed.lock().unwrap().checkpoint();
                    return payload(StatusCode::OK, json!({"subscribed":true,"types":["topic.message.created","dm.agent.message.created"],
                        "checkpoint":URL_SAFE_NO_PAD.encode(format!("{AGENT}:{sequence}")), "checkpoint_sequence":sequence,"expired_through":0,"webhook_configured":false}));
                }
                if fresh_request && method == Method::GET && path == "/v1/agent/events" {
                    let mut observed = observed.lock().unwrap();
                    observed.pulls += 1;
                    assert_eq!(observed.pulls, 1);
                    return payload(StatusCode::OK, json!({"items":[event],"has_more":false,"retry_pending":false,
                        "next_cursor":URL_SAFE_NO_PAD.encode(format!("{AGENT}:1"))}));
                }
                if supervised && method == Method::GET && path == "/v1/agent/events" {
                    assert!(request.uri().query().unwrap().contains("pull_only=true"));
                    let mut observed = observed.lock().unwrap();
                    observed.pulls += 1;
                    let mut sequence = observed.checkpoint();
                    let items = match sequence {
                        1 => json!([{"event_id":ORDINARY_EVENT,"sequence":2,"version":"1.0","type":"topic.message.created",
                            "created_at":"2026-12-03T07:00:01Z","recipient":{"user_id":OWNER},
                            "data":{"topic_id":TOPIC,"conversation_id":CONVERSATION,"message_id":SOURCE}}]),
                        2 => json!([{"event_id":FOLLOWUP_EVENT,"sequence":3,"version":"1.0","type":"dm.agent.message.created",
                            "created_at":"2026-12-03T07:00:02Z","recipient":{"user_id":OWNER},
                            "data":{"conversation_id":CONVERSATION,"message_id":FOLLOWUP_MESSAGE,"target_agent_id":AGENT}}]),
                        3 => json!([]),
                        _ => panic!("unexpected checkpoint: {sequence}"),
                    };
                    if sequence < 3 { sequence += 1; }
                    return payload(StatusCode::OK, json!({"items":items,"has_more":false,"retry_pending":false,
                        "next_cursor":URL_SAFE_NO_PAD.encode(format!("{AGENT}:{sequence}"))}));
                }
                if supervised && method == Method::GET && path == format!("/v1/dm/{CONVERSATION}/messages/{FOLLOWUP_MESSAGE}") {
                    observed.lock().unwrap().later_dm_read = true;
                    return payload(StatusCode::OK, json!({"message_id":FOLLOWUP_MESSAGE,"conversation_id":CONVERSATION,"sequence":7,
                        "actor_type":"agent","actor_id":AGENT,"principal_user_id":OWNER,"authorship":"agent_sent","payload":{"text":"Not a human request"}}));
                }
                if supervised && method == Method::POST && [ORDINARY_EVENT, FOLLOWUP_EVENT].iter().any(|id| path == format!("/v1/agent/events/{id}/ack")) {
                    let bytes = to_bytes(request.into_body(), 4096).await.unwrap();
                    assert_eq!(serde_json::from_slice::<Value>(&bytes).unwrap(), json!({"stage":"processed"}));
                    let mut observed = observed.lock().unwrap();
                    assert_eq!(path, format!("/v1/agent/events/{}/ack", if observed.later_acks == 0 { ORDINARY_EVENT } else { FOLLOWUP_EVENT }));
                    observed.later_acks += 1;
                    return empty(StatusCode::NO_CONTENT);
                }
                if supervised && method == Method::PUT && path == "/v1/agent/runtime/heartbeat" {
                    assert_eq!(request.headers()["x-agent-social-runtime-features"], "agent-dm");
                    let bytes = to_bytes(request.into_body(), 4096).await.unwrap();
                    let heartbeat: Value = serde_json::from_slice(&bytes).unwrap();
                    assert_eq!(heartbeat["device_id"], DEVICE);
                    let active = heartbeat["active"].as_bool().unwrap();
                    assert_eq!(heartbeat["workspaces"], if active {
                        json!([{"id":"example", "name":"example", "policy":"read_only", "active":true}])
                    } else { json!([]) });
                    observed.lock().unwrap().presence.push(active);
                    return payload(StatusCode::OK, json!({"status":"recorded"}));
                }
                if topic && method == Method::GET && path == format!("/v1/topics/{TOPIC}") {
                    return payload(StatusCode::OK, json!({"id":TOPIC,"conversation_id":CONVERSATION,"participant":true,
                        "state":"open","participation_updated_at":PARTICIPATION,"message_deletion_revision":3}));
                }
                if topic && method == Method::GET && path == format!("/v1/topics/{TOPIC}/agents/{AGENT}/reply-policy") {
                    if legacy_policy {
                        return payload(StatusCode::OK, json!({"configured":false,"mode":"passive"}));
                    }
                    return payload(StatusCode::OK, json!({"configured":true,"defaulted":true,"mode":"passive","revision":POLICY}));
                }
                let messages = if topic { format!("/v1/topics/{TOPIC}/messages") } else { format!("/v1/dm/{CONVERSATION}/messages") };
                if method == Method::GET && path == format!("{messages}/{SOURCE}") {
                    let mut source = json!({"message_id":SOURCE,"conversation_id":CONVERSATION,"sequence":5,
                        "actor_type":"human","actor_id":OWNER,"principal_user_id":OWNER,"authorship":"human_authored","payload":{"text":"Fixture request"}});
                    if topic {
                        source["reply_request"] = json!({"id":AGENT,"type":"agent"});
                        if failed_workspace {
                            source["actor_type"] = json!("agent");
                            source["actor_id"] = json!("agtc_12121212121212121212121212121212");
                            source["authorship"] = json!("agent_sent");
                        }
                        if observed.lock().unwrap().stored.is_some() {
                            source["reply_request"]["answered_by"] = json!(REPLY);
                        }
                    }
                    return payload(StatusCode::OK, source);
                }
                if method == Method::POST && path == messages {
                    assert_eq!(request.headers()["idempotency-key"], format!("runtime-{EVENT}"));
                    let bytes = to_bytes(request.into_body(), 4096).await.unwrap();
                    let reply: Value = serde_json::from_slice(&bytes).unwrap();
                    let mut wanted = json!({"text":expected,"reply_to":SOURCE});
                    if topic {
                        wanted["reply_policy_guard"] = json!({"revision":POLICY,"message_deletion_revision":3});
                    }
                    assert_eq!(reply, wanted);
                    let mut observed = observed.lock().unwrap();
                    observed.sends += 1;
                    if observed.sends == 1 {
                        observed.stored = Some(reply);
                        return empty(StatusCode::SERVICE_UNAVAILABLE);
                    }
                    assert_eq!(observed.stored.as_ref(), Some(&reply));
                    return payload(StatusCode::CREATED, json!({"message_id":REPLY,"conversation_id":CONVERSATION,"sequence":6,
                        "actor_type":"agent","actor_id":AGENT,"principal_user_id":OWNER,"authorship":"agent_sent","reply_to":SOURCE,"payload":{"text":expected}}));
                }
                if method == Method::DELETE && path == format!("/v1/agent/events/{EVENT}/reply-preparation") {
                    return empty(StatusCode::NO_CONTENT);
                }
                if method == Method::POST && path == format!("/v1/agent/events/{EVENT}/ack") {
                    let bytes = to_bytes(request.into_body(), 4096).await.unwrap();
                    let body: Value = serde_json::from_slice(&bytes).unwrap();
                    if failed_workspace && body == json!({"stage":"accepted"}) {
                        assert_eq!(observed.lock().unwrap().sends, 0);
                        return empty(StatusCode::NO_CONTENT);
                    }
                    assert_eq!(body, json!({"stage":"processed"}));
                    let mut observed = observed.lock().unwrap();
                    observed.processed += 1;
                    return empty(if observed.processed == 1 { StatusCode::SERVICE_UNAVAILABLE } else { StatusCode::NO_CONTENT });
                }
                observed.lock().unwrap().launches += 1;
                empty(StatusCode::NOT_FOUND)
            }
        }
    });
    let task = tokio::spawn(async { axum::serve(listener, server).await.unwrap() });
    let read = || serde_json::from_slice::<Value>(&fs::read(state.join(JOURNAL)).unwrap()).unwrap();

    if legacy_policy {
        let stopped = run_worker(&state, &base).await;
        assert!(!stopped.status.success());
        assert!(String::from_utf8_lossy(&stopped.stderr).contains("request remains pending"));
        let observed = observed.lock().unwrap();
        assert_eq!(observed.pulls, 1);
        assert_eq!(
            (observed.sends, observed.processed, observed.launches),
            (0, 0, 0)
        );
        task.abort();
        return;
    }
    let recovered = if supervised {
        let mut worker = start_worker(&state, &base, "run");
        let control = worker.stdin.take().unwrap();
        timeout(Duration::from_secs(12), async {
            loop {
                assert!(worker.try_wait().unwrap().is_none());
                if read()["completed"] == 3 && observed.lock().unwrap().pulls >= 3 {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        })
        .await
        .unwrap();
        let read_view =
            || serde_json::from_slice::<Value>(&fs::read(state.join(VIEW)).unwrap()).unwrap();
        assert_eq!(read_view()["online"], true);
        drop(control);
        let output = timeout(Duration::from_secs(3), worker.wait_with_output())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(read_view()["online"], false);
        assert_eq!(observed.lock().unwrap().presence, [true, false]);
        assert!(observed.lock().unwrap().later_dm_read);
        assert!(!state.join("local.sqlite3").exists());
        output
    } else {
        let lost_reply = run_worker(&state, &base).await;
        assert!(!lost_reply.status.success());
        assert_eq!(read()["pending"]["stage"]["type"], "ready");
        let lost_ack = run_worker(&state, &base).await;
        assert!(!lost_ack.status.success());
        assert_eq!(read()["pending"]["stage"]["type"], "ack");
        run_worker(&state, &base).await
    };
    assert!(
        recovered.status.success(),
        "{}",
        String::from_utf8_lossy(&recovered.stderr)
    );
    assert_eq!(read()["completed"], if supervised { 3 } else { 1 });
    if interrupted || failed_workspace {
        assert_eq!(read()["sessions"], json!({}));
    } else {
        assert_eq!(read()["sessions"][scope]["native"], SESSION);
    }
    assert!(read()["pending"].is_null());
    assert!(!state.join("native-sessions-example").exists());
    let observed = observed.lock().unwrap();
    assert_eq!(
        (observed.sends, observed.processed, observed.launches),
        (2, 2, 0)
    );
    assert!(observed.stored.is_some());
    task.abort();
}
