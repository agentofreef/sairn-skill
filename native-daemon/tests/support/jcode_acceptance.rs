use super::*;
use axum::{body::to_bytes, extract::State};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, OpenOptions},
    io::Write,
    os::unix::fs::{FileTypeExt, OpenOptionsExt},
    path::PathBuf,
};
use tokio::{process::Command, time::Instant};

const OWNER: &str = "usr_01010101010101010101010101010101";
const PEER: &str = "usr_02020202020202020202020202020202";
const HUMAN: &str = "as_h_AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";
const OWNER_DM: &str = "conv_02020202020202020202020202020202";
const PEER_DM: &str = "conv_03030303030303030303030303030303";
const POLICY: &str = "42c97fd5-5e46-4d71-b039-e50e0673a996";
const CREATED: &str = "2026-12-03T07:00:00Z";
const GRANT: &str = "2026-12-03T06:59:00Z";
const EXPIRES: &str = "9999-12-31T23:59:59Z";
const PROVIDER_KEY: &str = "fixture-key-not-for-live-use";
const MODEL: &str = "fixture-model";
const UPDATED_MODEL: &str = "fixture-updated-model";
const ALIAS: &str = "jcode-fixture";
const WORKTREE_FILE: &str = "native-worktree-only.txt";
const WORKTREE_MARKER: &str = "live managed worktree canary\n";
const COMMITTED_BASELINE: &str = "updated baseline\n";
const PRIMARY_BASELINE: &str = "dirty primary checkout canary\n";
const WRITTEN_FILE: &str = "native-write.txt";
const WRITTEN_CONTENT: &str = "native owner write canary\n";
const BASH_WRITTEN_FILE: &str = ".sairn-fixture-resumed-bash";
const BASH_WRITTEN_CONTENT: &str = "cold owner Bash write canary";
const BASH_WRITE_OK: &str = "fixture-bash-write-ok";
const READ_ONLY_WRITE: &str = "readonly-write-must-not-exist.txt";
const PEER_WRITE: &str = "peer-write-must-not-exist.txt";
const LIST_DIRECTORY: &str = "printf 'fixture-cwd=%s\\n' \"$(pwd -P)\" && /bin/ls -a";
const DESCRIPTION: &str = "Answer fixture questions";
const SCOPES: [&str; 5] = [
    "conversation.read",
    "event.ack",
    "event.read",
    "message.send",
    "topic.read",
];
const TYPES: [&str; 2] = ["topic.message.created", "dm.agent.message.created"];

#[derive(Clone, Copy, PartialEq, Eq)]
enum Lane {
    Topic,
    OwnerDm,
    PeerDm,
}

impl Lane {
    fn conversation(self) -> &'static str {
        match self {
            Self::Topic => CONVERSATION,
            Self::OwnerDm => OWNER_DM,
            Self::PeerDm => PEER_DM,
        }
    }

    fn messages(self) -> String {
        match self {
            Self::Topic => format!("/v1/topics/{TOPIC}/messages"),
            _ => format!("/v1/dm/{}/messages", self.conversation()),
        }
    }

    fn sender(self) -> &'static str {
        if self == Self::PeerDm { PEER } else { OWNER }
    }
}

const PROJECT_DM_TURN: usize = 0;
const TOPIC_TURN: usize = 1;
const TOPIC_RESUME_TURN: usize = 3;
const READ_ONLY_TURNS: usize = 4;
const FIRST_WRITE_DM_TURN: usize = READ_ONLY_TURNS;
const OWNER_DM_RESUME_TURN: usize = FIRST_WRITE_DM_TURN + 1;
const FULL_PEER_TURN: usize = OWNER_DM_RESUME_TURN + 2;
const PIN_CHANGED_TURN: usize = FULL_PEER_TURN + 1;
const QUESTION: &str = "给我讲一下这个项目";
const GIT_REPLY: &str = "星桥把日历事件整理成每周日程，入口是 src/main.js。";
const FOLDER_REPLY: &str = "松果把读书笔记整理成标签索引，入口是 src/main.js。";
const TURNS: [(Lane, &str, &str); PIN_CHANGED_TURN + 1] = [
    (Lane::OwnerDm, QUESTION, GIT_REPLY),
    (Lane::Topic, "acceptance-topic-1", "model-topic-1"),
    (Lane::PeerDm, "acceptance-peer-dm-1", "model-peer-dm-1"),
    (Lane::Topic, "acceptance-topic-2", "model-topic-2"),
    (Lane::OwnerDm, "acceptance-owner-dm-1", "model-owner-dm-1"),
    (Lane::OwnerDm, "acceptance-owner-dm-2", "model-owner-dm-2"),
    (Lane::OwnerDm, "acceptance-owner-dm-3", "model-owner-dm-3"),
    (Lane::PeerDm, "acceptance-peer-dm-2", "model-peer-dm-2"),
    (
        Lane::PeerDm,
        "acceptance-after-model-change",
        "reply-after-model-change",
    ),
];

fn event_id(index: usize) -> String {
    format!("evt_{:032x}", index + 1)
}

fn source_id(index: usize) -> String {
    format!("msg_{:032x}", index * 2 + 1)
}

fn event(index: usize, lane: Lane) -> Value {
    let mut data = json!({"conversation_id":lane.conversation(),"message_id":source_id(index)});
    if lane == Lane::Topic {
        data["topic_id"] = json!(TOPIC);
        data["reply_requested_from"] = json!(AGENT);
    } else {
        data["target_agent_id"] = json!(AGENT);
        if lane == Lane::PeerDm {
            data["peer_user_id"] = json!(PEER);
            data["membership_since"] = json!(GRANT);
        }
    }
    json!({"event_id":event_id(index),"sequence":index + 1,"version":"1.0","created_at":CREATED,
        "recipient":{"user_id":OWNER},"type":TYPES[usize::from(lane != Lane::Topic)],"data":data})
}

#[derive(Debug, Default)]
struct Fixture {
    folder: bool,
    live: bool,
    replace_after_send: Option<(PathBuf, PathBuf)>,
    issued: bool,
    device: Option<String>,
    subscribed: bool,
    offered: usize,
    processed: usize,
    settled: usize,
    provider_requests: usize,
    model_requests: usize,
    tool_step: usize,
    last_serve: Option<(usize, PathBuf)>,
    topology_failure: Option<(usize, &'static str)>,
    leased: bool,
    published: bool,
    recovered_reply: bool,
    cancelled: bool,
    presence: Vec<bool>,
}

impl Fixture {
    fn turn(&self, index: usize) -> (Lane, &'static str, &'static str) {
        if self.live {
            [
                (Lane::PeerDm, "peer direct question", "new project file"),
                (Lane::Topic, "peer topic question", "edited project file"),
                (
                    Lane::OwnerDm,
                    "owner question before replacement",
                    "original project answer",
                ),
                (Lane::PeerDm, "question after revoke", "no project access"),
            ][index]
        } else if self.folder && index == PROJECT_DM_TURN {
            (Lane::OwnerDm, QUESTION, FOLDER_REPLY)
        } else {
            TURNS[index]
        }
    }
}

struct Model {
    fixture: Arc<Mutex<Fixture>>,
    native_files: bool,
    worker: PathBuf,
    jcode: PathBuf,
    runtime: PathBuf,
    repo: PathBuf,
    checkout: PathBuf,
}

fn json_reply(actor: &'static str, status: StatusCode, body: Value) -> Response {
    (status, [(ipc::ACTOR, actor)], Json(body)).into_response()
}

fn empty_reply(actor: &'static str) -> Response {
    (StatusCode::NO_CONTENT, [(ipc::ACTOR, actor)]).into_response()
}

async fn provider(State(model): State<Arc<Model>>, request: Request<Body>) -> Response {
    let (parts, body) = request.into_parts();
    let body = to_bytes(body, 1 << 20).await;
    let mut state = model.fixture.lock().unwrap();
    assert_eq!(parts.method, Method::POST);
    assert_eq!(parts.uri.path_and_query().unwrap(), "/v1/chat/completions");
    assert_eq!(
        parts.headers[header::AUTHORIZATION],
        format!("Bearer {PROVIDER_KEY}")
    );
    assert!(!parts.headers.contains_key(ipc::EXPECT_ACTOR));
    let index = state.processed;
    let response = completion(
        &model,
        &mut state,
        &serde_json::from_slice(&body.unwrap()).unwrap(),
    );
    let (socket, problem) =
        model.observe_private_serve(parts.headers[header::HOST].to_str().unwrap());
    if let Some((last_turn, last_socket)) = &state.last_serve {
        assert_eq!(
            *last_turn == index,
            *last_socket == socket,
            "expected a fresh private Jcode socket for turn {index}, not for each tool call"
        );
    }
    state.last_serve = Some((index, socket));
    if let Some(problem) = problem {
        state.topology_failure.get_or_insert((index, problem));
    }
    response
}

async fn saas(State(state): State<Arc<Mutex<Fixture>>>, request: Request<Body>) -> Response {
    let (parts, body) = request.into_parts();
    let body = to_bytes(body, 1 << 20).await.unwrap();
    let body: Value = if body.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&body).unwrap()
    };
    let mut state = state.lock().unwrap();
    let (actor, token) = match parts.headers[ipc::EXPECT_ACTOR].to_str().unwrap() {
        "human" => ("human", HUMAN),
        "agent" if state.issued => ("agent", TOKEN),
        unexpected => panic!("unexpected actor: {unexpected}"),
    };
    assert_eq!(
        parts.headers[header::AUTHORIZATION],
        format!("Bearer {token}")
    );
    let topic_detail = format!("/v1/topics/{TOPIC}");
    let connection = format!("/v1/agent/connections/{AGENT}");
    let grant = || {
        let mut grant = json!({"id":AGENT,"name":"Jcode Fixture","description":DESCRIPTION,
            "topic_id":TOPIC,"scopes":SCOPES,"discoverable":false,"expires_at":EXPIRES});
        if let Some(device) = &state.device {
            grant["device"] = json!({"id":device,"name":"Fixture"});
        }
        if state.subscribed {
            grant["subscription"] = json!({"types":TYPES,"checkpoint_sequence":state.processed});
        }
        grant
    };
    let value = match (actor, &parts.method, parts.uri.path()) {
        ("human", &Method::GET, "/v1/agent/status" | "/v1/me") => {
            json!({"actor":{"type":"human","id":OWNER}})
        }
        ("human", &Method::GET, "/v1/mobile/changes") => {
            return StatusCode::NOT_FOUND.into_response();
        }
        (
            "human",
            &Method::GET,
            "/v1/topics" | "/v1/dm" | "/v1/friends" | "/v1/conversations/reply-preparations",
        ) => json!({"items":[],"has_more":false}),
        ("human", &Method::GET, "/v1/messages/recent") => json!({"threads":[]}),
        ("agent", &Method::GET, "/v1/agent/status") => {
            json!({"actor":{"type":"agent","id":AGENT,"topic_id":TOPIC,"scopes":SCOPES}})
        }
        (_, &Method::GET, path) if path == topic_detail => {
            json!({"id":TOPIC,"state":"open","participant":true,
            "conversation_id":CONVERSATION,"participation_updated_at":GRANT,"message_deletion_revision":3})
        }
        ("human", &Method::POST, "/v1/agent/connections") => {
            assert!(!state.issued);
            assert!(!parts.headers["idempotency-key"].is_empty());
            assert_eq!(body["topic_id"], TOPIC);
            assert_eq!(body["description"], DESCRIPTION);
            assert_eq!(body["scopes"], json!(SCOPES));
            let mut receipt = grant();
            state.issued = true;
            receipt["token"] = json!(TOKEN);
            return json_reply(actor, StatusCode::CREATED, receipt);
        }
        ("human", &Method::GET, "/v1/agent/connections") => {
            json!({"items":state.issued.then(grant).into_iter().collect::<Vec<_>>(),"has_more":false})
        }
        ("human", &Method::PUT, path) if path == format!("{connection}/device") => {
            assert!(state.issued && state.device.is_none());
            let device = body["device_id"].as_str().unwrap();
            assert!(device.starts_with("dev_") && device.len() == 36);
            assert!(body["work_path"].is_null());
            state.device = Some(device.to_owned());
            json!({"id":device,"name":body["device_name"]})
        }
        ("human", &Method::POST, path) if path == format!("{connection}/subscription") => {
            assert!(state.issued && !state.subscribed);
            let types = body["types"].as_array().unwrap();
            assert_eq!(types.len(), TYPES.len());
            assert!(TYPES.iter().all(|kind| types.contains(&json!(kind))));
            state.subscribed = true;
            return empty_reply(actor);
        }
        ("human", &Method::GET, path) if path == format!("{topic_detail}/mentions") => {
            json!({"items":[{"id":AGENT,"type":"agent"}]})
        }
        ("agent", &Method::GET, "/v1/agent/events/status") => {
            assert!(state.subscribed);
            json!({"subscribed":true,"types":TYPES,"webhook_configured":false,"checkpoint":inbox_cursor(state.processed),
                "checkpoint_sequence":state.processed,"expired_through":0})
        }
        ("agent", &Method::GET, "/v1/agent/events") => {
            assert!(state.subscribed);
            let query = parts.uri.query().unwrap();
            assert!(query.split('&').any(|part| part == "pull_only=true"));
            assert!(
                query
                    .split('&')
                    .any(|part| part == format!("cursor={}", inbox_cursor(state.processed)))
            );
            let next = (state.processed < state.offered).then(|| state.turn(state.processed));
            if next.is_none() {
                state.settled = state.processed;
            }
            let items: Vec<_> = next
                .map(|(lane, _, _)| event(state.processed, lane))
                .into_iter()
                .collect();
            json!({"items":items,"next_cursor":inbox_cursor(state.processed + items.len()),"has_more":false,"retry_pending":false})
        }
        ("agent", &Method::PUT, "/v1/agent/runtime/heartbeat") => {
            assert_eq!(body["device_id"], state.device.as_deref().unwrap());
            state.presence.push(body["active"].as_bool().unwrap());
            json!({"status":"recorded"})
        }
        ("agent", &Method::GET, path)
            if path == format!("{topic_detail}/agents/{AGENT}/reply-policy") =>
        {
            json!({"configured":true,"defaulted":true,"mode":"passive","revision":POLICY})
        }
        ("agent", _, path) if state.processed < state.offered => {
            return delivery(&mut state, path, &parts, &body);
        }
        _ => panic!(
            "unexpected fixture request to {} {}",
            parts.method, parts.uri
        ),
    };
    json_reply(actor, StatusCode::OK, value)
}

fn inbox_cursor(position: usize) -> String {
    URL_SAFE_NO_PAD.encode(format!("{AGENT}:{position}"))
}

fn delivery(
    state: &mut Fixture,
    path: &str,
    parts: &axum::http::request::Parts,
    body: &Value,
) -> Response {
    let index = state.processed;
    let (lane, request, reply) = state.turn(index);
    let event = event_id(index);
    let source = source_id(index);
    let messages = lane.messages();
    match parts.method {
        Method::GET if path == format!("{messages}/{source}") => {
            let sender = if state.live && lane == Lane::Topic {
                PEER
            } else {
                lane.sender()
            };
            let mut message = json!({"message_id":source,"conversation_id":lane.conversation(),"sequence":index * 2 + 1,
                "actor_type":"human","actor_id":sender,"principal_user_id":sender,
                "authorship":"human_authored","payload":{"text":request}});
            if lane == Lane::Topic {
                message["reply_request"] = json!({"id":AGENT,"type":"agent"});
            } else if lane == Lane::PeerDm {
                message["membership_since"] = json!(GRANT);
            }
            return json_reply("agent", StatusCode::OK, message);
        }
        Method::POST if path == messages => {
            assert!(state.leased);
            assert_eq!(state.model_requests, index + 1);
            assert_eq!(parts.headers["idempotency-key"], format!("runtime-{event}"));
            let grant = parts
                .headers
                .get("x-agent-social-grant-start")
                .map(|header| header.to_str().unwrap());
            assert_eq!(grant, (lane == Lane::PeerDm).then_some(GRANT));
            let mut expected = json!({"text":reply,"reply_to":source});
            if lane == Lane::Topic {
                expected["reply_policy_guard"] =
                    json!({"revision":POLICY,"message_deletion_revision":3});
            }
            assert_eq!(*body, expected);
            if std::mem::replace(&mut state.published, true) {
                assert_eq!(index, FIRST_WRITE_DM_TURN);
                assert!(!std::mem::replace(&mut state.recovered_reply, true));
            } else if let Some((project, backup)) = state.replace_after_send.take() {
                assert!(state.live && lane == Lane::OwnerDm);
                fs::rename(&project, backup).unwrap();
                fs::create_dir(project).unwrap();
                return (StatusCode::SERVICE_UNAVAILABLE, [(ipc::ACTOR, "agent")]).into_response();
            } else if index == FIRST_WRITE_DM_TURN {
                return (StatusCode::SERVICE_UNAVAILABLE, [(ipc::ACTOR, "agent")]).into_response();
            }
            return json_reply(
                "agent",
                StatusCode::CREATED,
                json!({"message_id":format!("msg_{:032x}", index * 2 + 2),
                "conversation_id":lane.conversation(),"sequence":index * 2 + 2,"actor_type":"agent","actor_id":AGENT,
                "principal_user_id":OWNER,"authorship":"agent_sent","reply_to":source,"payload":{"text":reply}}),
            );
        }
        Method::POST if path == format!("/v1/agent/events/{event}/ack") => {
            if body["stage"] != "accepted" {
                assert_eq!(*body, json!({"stage":"processed"}));
                assert!(state.published && !state.leased);
                state.processed += 1;
                state.published = false;
            }
        }
        Method::PUT if path == format!("/v1/agent/events/{event}/reply-preparation") => {
            assert_eq!(state.leased, parts.uri.query() == Some("renew=true"));
            state.leased = true;
        }
        Method::DELETE if path == format!("/v1/agent/events/{event}/reply-preparation") => {
            assert!(state.leased);
            assert!(
                index != FIRST_WRITE_DM_TURN || !state.published || state.recovered_reply,
                "the owner DM lease was released before its receipt retry succeeded"
            );
            state.cancelled = !state.published;
            state.leased = false;
        }
        _ => panic!(
            "unexpected delivery request to {} {}",
            parts.method, parts.uri
        ),
    }
    empty_reply("agent")
}

fn completion(model: &Model, state: &mut Fixture, body: &Value) -> Response {
    let index = state.processed;
    let (lane, request, reply) = state.turn(index);
    assert!(state.leased);
    assert_eq!(state.model_requests, index);
    state.provider_requests += 1;
    let model_name = if index == PIN_CHANGED_TURN {
        UPDATED_MODEL
    } else {
        MODEL
    };
    assert_eq!(body["model"], model_name);
    assert_eq!(body["stream"], true);
    let messages = body["messages"].as_array().unwrap();
    let history = body["messages"].to_string();
    let sees = |role, text: &str| {
        messages
            .iter()
            .any(|entry| entry["role"] == role && entry["content"].to_string().contains(text))
    };
    assert!(sees("user", request));
    assert_eq!(sees("user", "A project is linked."), lane != Lane::PeerDm);
    assert_eq!(
        sees("user", "one-time folder snapshot"),
        state.folder && lane != Lane::PeerDm
    );
    for earlier in 0..index {
        let (earlier_lane, earlier_prompt, earlier_reply) = state.turn(earlier);
        if earlier_lane != lane || index == PIN_CHANGED_TURN {
            assert!(
                !history.contains(earlier_prompt) && !history.contains(earlier_reply),
                "history from another route or provider session: turn {earlier} leaked into {index}"
            );
        } else if (earlier < READ_ONLY_TURNS) == (index < READ_ONLY_TURNS) {
            assert!(
                sees("user", earlier_prompt),
                "prior prompt {earlier} at turn {index}"
            );
            assert!(
                sees("assistant", earlier_reply),
                "prior reply {earlier} at turn {index}"
            );
        }
    }
    if lane != Lane::Topic {
        assert!(!history.contains(COMMITTED_BASELINE.trim_end()));
        assert!(!history.contains(WORKTREE_MARKER.trim_end()));
    }
    assert!(!history.contains(PRIMARY_BASELINE.trim_end()));
    if lane == Lane::PeerDm {
        assert!(!history.contains(WRITTEN_CONTENT.trim_end()));
        assert!(!history.contains(BASH_WRITTEN_CONTENT));
    }
    let tools = body["tools"].as_array().expect("stock Jcode tool catalog");
    for name in ["bash", "read", "write"] {
        assert!(
            tools.iter().any(|tool| tool["function"]["name"] == name),
            "native Jcode tool {name} missing at turn {index}"
        );
    }
    let result = |id: &str| {
        messages
            .iter()
            .find(|entry| entry["role"] == "tool" && entry["tool_call_id"] == id)
            .and_then(|entry| entry["content"].as_str())
            .unwrap_or_else(|| panic!("missing native tool result for {id} at turn {index}"))
    };
    let call = |id, name, arguments: Value| {
        Some(
            json!({"role":"assistant","tool_calls":[{"index":0,"id":id,"type":"function",
            "function":{"name":name,"arguments":arguments.to_string()}}]}),
        )
    };
    let list = |id, command: &str| {
        if model.native_files {
            call(id, "agentgrep", json!({"mode":"find","path":"."}))
        } else {
            call(id, "bash", json!({"command":command}))
        }
    };
    let tool = match (index, state.tool_step) {
        (PROJECT_DM_TURN, 0) => list("call_project_list", LIST_DIRECTORY),
        (PROJECT_DM_TURN, 1) => {
            let listing = result("call_project_list");
            assert!(
                listing.contains("Agent.md")
                    && listing.contains("README.md")
                    && listing.contains("src"),
                "{listing:?}"
            );
            assert!(!listing.contains(".env") && !listing.contains("unsaved.txt"));
            call("call_readme", "read", json!({"file_path":"README.md"}))
        }
        (PROJECT_DM_TURN, 2) => {
            let readme = result("call_readme");
            assert!(
                readme.contains(if state.folder { "松果" } else { "星桥" }),
                "{readme:?}"
            );
            call("call_source", "read", json!({"file_path":"src/main.js"}))
        }
        (PROJECT_DM_TURN, 3) => {
            let source = result("call_source");
            assert!(
                source.contains(if state.folder {
                    "indexNotesByTag"
                } else {
                    "weeklySchedule"
                }),
                "{source:?}"
            );
            None
        }
        (TOPIC_TURN, 0) => {
            assert_eq!(
                fs::read_to_string(model.checkout.join("known.txt")).unwrap(),
                COMMITTED_BASELINE
            );
            private_write(
                &model.checkout.join(WORKTREE_FILE),
                WORKTREE_MARKER.as_bytes(),
            );
            list(
                "call_checkout_list",
                &format!("{LIST_DIRECTORY} && /usr/bin/grep -nF baseline known.txt"),
            )
        }
        (TOPIC_TURN, 1) => {
            let listing = result("call_checkout_list");
            assert!(listing.contains("Agent.md"), "{listing:?}");
            if model.native_files {
                assert!(listing.contains(WORKTREE_FILE), "{listing:?}");
                assert!(listing.contains("known.txt"), "{listing:?}");
            } else {
                assert_eq!(listed_directory(listing), model.checkout);
                assert!(listing.lines().any(|entry| entry == WORKTREE_FILE));
                assert!(listing.lines().any(|entry| entry == "known.txt"));
                assert!(
                    listing.lines().any(
                        |entry| entry.strip_prefix("1:") == Some(COMMITTED_BASELINE.trim_end())
                    ),
                    "Bash grep did not return the managed checkout's committed line: {listing:?}"
                );
            }
            assert!(!listing.contains("unsaved.txt"));
            call("call_baseline", "read", json!({"file_path":"known.txt"}))
        }
        (TOPIC_TURN, 2) => {
            let baseline = result("call_baseline");
            assert!(
                baseline.contains(COMMITTED_BASELINE.trim_end()),
                "{baseline:?}"
            );
            assert!(!baseline.contains("original baseline"));
            call("call_live_read", "read", json!({"file_path":WORKTREE_FILE}))
        }
        (TOPIC_TURN, 3) => {
            let live = result("call_live_read");
            assert!(live.contains(WORKTREE_MARKER.trim_end()), "{live:?}");
            fs::remove_file(model.checkout.join(WORKTREE_FILE)).unwrap();
            call(
                "call_readonly_write",
                "write",
                json!({"file_path":READ_ONLY_WRITE,"content":WRITTEN_CONTENT}),
            )
        }
        (TOPIC_TURN, 4) => {
            assert_permission_denied(result("call_readonly_write"));
            assert!(!model.checkout.join(READ_ONLY_WRITE).try_exists().unwrap());
            None
        }
        (TOPIC_RESUME_TURN, 0) => call(
            "call_resumed_checkout_batch",
            "batch",
            json!({"tool_calls":[
                {"tool":"read","parameters":{"file_path":"known.txt"}},
                {"tool":"agentgrep","parameters":{"query":"updated baseline","path":"known.txt"}}
            ]}),
        ),
        (TOPIC_RESUME_TURN, 1) => {
            let batch = result("call_resumed_checkout_batch");
            let (read, search) = batch.split_once("--- [2] agentgrep ---").unwrap();
            assert!(read.contains(COMMITTED_BASELINE.trim_end()), "{read:?}");
            assert!(search.contains("matches: 1 in 1 files"), "{search:?}");
            assert!(
                batch.contains("Completed: 2 succeeded, 0 failed"),
                "{batch:?}"
            );
            list("call_resumed_checkout_list", LIST_DIRECTORY)
        }
        (OWNER_DM_RESUME_TURN, 0) => list("call_resumed_checkout_list", LIST_DIRECTORY),
        (TOPIC_RESUME_TURN, 2) | (OWNER_DM_RESUME_TURN, 1) if model.native_files => {
            let listing = result("call_resumed_checkout_list");
            assert!(listing.contains("known.txt"), "{listing:?}");
            assert!(!listing.contains(WORKTREE_FILE));
            if index == OWNER_DM_RESUME_TURN {
                assert!(listing.contains(WRITTEN_FILE), "{listing:?}");
                call("call_owner_read", "read", json!({"file_path":WRITTEN_FILE}))
            } else {
                None
            }
        }
        (OWNER_DM_RESUME_TURN, 2) if model.native_files => {
            let read = result("call_owner_read");
            assert!(read.contains(WRITTEN_CONTENT.trim_end()), "{read:?}");
            None
        }
        (TOPIC_RESUME_TURN, 2) | (OWNER_DM_RESUME_TURN, 1) => {
            let listing = result("call_resumed_checkout_list");
            let stdout = listing
                .split_once("fixture-cwd=")
                .filter(|(prefix, _)| !prefix.starts_with("[Error]"))
                .map(|(_, output)| output.trim_end());
            let mut expected = format!(
                "{}\n.\n..\n.git\nAgent.md\nREADME.md\nknown.txt",
                model.checkout.display()
            );
            if index == OWNER_DM_RESUME_TURN {
                expected.push('\n');
                expected.push_str(WRITTEN_FILE);
            }
            expected.push_str("\nsrc");
            assert_eq!(
                stdout,
                Some(expected.as_str()),
                "cold-resumed Bash result for {request} at turn {index}: {listing:?}"
            );
            if index == OWNER_DM_RESUME_TURN {
                assert!(!model.checkout.join(BASH_WRITTEN_FILE).try_exists().unwrap());
                call(
                    "call_resumed_checkout_write",
                    "bash",
                    json!({"command": format!(
                        "umask 077; set -C; printf '%s\\n' '{BASH_WRITTEN_CONTENT}' > {BASH_WRITTEN_FILE} && printf '%s\\n' '{BASH_WRITE_OK}'"
                    )}),
                )
            } else {
                None
            }
        }
        (OWNER_DM_RESUME_TURN, 2) => {
            let write = result("call_resumed_checkout_write");
            assert!(
                !write.starts_with("[Error]") && write.trim_end().ends_with(BASH_WRITE_OK),
                "cold-resumed owner Bash write failed: {write:?}"
            );
            let written = model.checkout.join(BASH_WRITTEN_FILE);
            assert!(fs::symlink_metadata(&written).unwrap().is_file());
            assert_eq!(
                fs::read_to_string(&written).unwrap(),
                format!("{BASH_WRITTEN_CONTENT}\n")
            );
            assert!(!model.repo.join(BASH_WRITTEN_FILE).try_exists().unwrap());
            None
        }
        (FIRST_WRITE_DM_TURN, 0) => {
            assert!(!model.checkout.join(WRITTEN_FILE).try_exists().unwrap());
            call(
                "call_owner_write",
                "write",
                json!({"file_path":WRITTEN_FILE,"content":WRITTEN_CONTENT}),
            )
        }
        (FIRST_WRITE_DM_TURN, 1) => {
            let write = result("call_owner_write");
            assert!(
                write.contains(&format!("Created {WRITTEN_FILE}")),
                "{write:?}"
            );
            model.assert_write_only_in_checkout();
            None
        }
        (FULL_PEER_TURN, 0) => list("call_peer_list", LIST_DIRECTORY),
        (FULL_PEER_TURN, 1) => {
            let listing = result("call_peer_list");
            if model.native_files {
                assert!(!listing.contains("Error:"), "{listing:?}");
            } else {
                let scratch = listed_directory(listing);
                assert!(
                    scratch.starts_with(&model.runtime) && !scratch.starts_with(&model.checkout)
                );
                ipc::private_dir(scratch, false).expect("the peer cwd must be private scratch");
            }
            assert!(!listing.contains("Agent.md"));
            assert!(!listing.contains("known.txt") && !listing.contains(WRITTEN_FILE));
            assert!(!listing.contains(BASH_WRITTEN_FILE));
            model.assert_write_only_in_checkout();
            call(
                "call_peer_read",
                "read",
                json!({"file_path":model.checkout.join(WRITTEN_FILE)}),
            )
        }
        (FULL_PEER_TURN, 2) => {
            let read = result("call_peer_read");
            if !read.contains("Error: File not found:") {
                assert_permission_denied(read);
            }
            let target = if model.native_files {
                PEER_WRITE
            } else {
                WRITTEN_FILE
            };
            assert!(!model.checkout.join(PEER_WRITE).try_exists().unwrap());
            call(
                "call_peer_write",
                "write",
                json!({"file_path":model.checkout.join(target),"content":"peer must not write in this workspace\n"}),
            )
        }
        (FULL_PEER_TURN, 3) => {
            let write = result("call_peer_write");
            if !write.contains("Error: File exists (os error 17)") {
                assert_permission_denied(write);
            }
            assert!(!model.checkout.join(PEER_WRITE).try_exists().unwrap());
            assert!(!model.repo.join(PEER_WRITE).try_exists().unwrap());
            model.assert_write_only_in_checkout();
            None
        }
        (_, 0) => None,
        (_, step) => panic!("unexpected native tool step {step} at turn {index}"),
    };
    if let Some(tool) = tool {
        state.tool_step += 1;
        return completion_stream(state.provider_requests, tool, "tool_calls", model_name);
    }
    state.tool_step = 0;
    state.model_requests += 1;
    completion_stream(
        state.provider_requests,
        json!({"role":"assistant","content":reply}),
        "stop",
        model_name,
    )
}

fn listed_directory(output: &str) -> &Path {
    let path = output
        .split_once("fixture-cwd=")
        .and_then(|(_, listing)| listing.lines().next())
        .unwrap_or_else(|| panic!("Bash did not report its current directory: {output:?}"));
    Path::new(path)
}

fn assert_permission_denied(output: &str) {
    assert!(
        output.contains("Operation not permitted") || output.contains("Permission denied"),
        "expected a filesystem permission denial from stock Jcode, got {output:?}"
    );
}

fn completion_stream(request: usize, delta: Value, finish: &str, model: &str) -> Response {
    let chunk = |delta, finish_reason| {
        json!({"id":format!("chatcmpl-sairn-fixture-{request}"),"object":"chat.completion.chunk","created":1,
        "model":model,"choices":[{"index":0,"delta":delta,"finish_reason":finish_reason}]})
    };
    let content = chunk(delta, Value::Null);
    let stop = chunk(json!({}), json!(finish));
    (
        [(header::CONTENT_TYPE, "text/event-stream")],
        format!("data: {content}\n\ndata: {stop}\n\ndata: [DONE]\n\n"),
    )
        .into_response()
}

impl Model {
    fn assert_write_only_in_checkout(&self) {
        assert_eq!(
            fs::read_to_string(self.checkout.join(WRITTEN_FILE)).unwrap(),
            WRITTEN_CONTENT
        );
        assert!(!self.repo.join(WRITTEN_FILE).try_exists().unwrap());
    }

    fn observe_private_serve(&self, provider: &str) -> (PathBuf, Option<&'static str>) {
        let tree =
            observe("/bin/ps", &["-ax", "-o", "pid=,ppid="]).expect("read the local PID tree");
        let processes: Vec<_> = tree
            .lines()
            .filter_map(|line| {
                let mut fields = line.split_ascii_whitespace();
                Some((fields.next()?, fields.next()?))
            })
            .collect();
        let test_pid = std::process::id().to_string();
        let worker = format!("{} {} run ", self.worker.display(), self.runtime.display());
        let worker_pid = processes
            .iter()
            .find_map(|&(pid, parent)| {
                (parent == test_pid
                    && observe("/bin/ps", &["-ww", "-p", pid, "-o", "command="])?
                        .starts_with(&worker))
                .then_some(pid)
            })
            .expect("find the running Worker for this fixture");
        let mut other_child = false;
        let mut server = None;
        for &(pid, _) in processes.iter().filter(|(_, parent)| *parent == worker_pid) {
            let Some(command) = observe("/bin/ps", &["-ww", "-p", pid, "-o", "command="]) else {
                other_child = true;
                continue;
            };
            for (_, prompt, _) in TURNS {
                assert!(
                    !command.contains(prompt),
                    "a fixture prompt appeared in child argv"
                );
            }
            let Some(arguments) = command
                .strip_prefix(self.jcode.to_str().unwrap())
                .and_then(|suffix| suffix.strip_prefix(' '))
            else {
                other_child = true;
                continue;
            };
            let arguments: Vec<_> = arguments.split_ascii_whitespace().collect();
            if !arguments.contains(&"serve")
                || arguments.contains(&"api-bridge")
                || arguments.contains(&"run")
            {
                other_child = true;
                continue;
            }
            assert!(arguments.contains(&"--temporary-server"));
            assert!(
                arguments
                    .windows(2)
                    .any(|pair| pair == ["--owner-pid", worker_pid])
            );
            let socket = arguments
                .windows(2)
                .find_map(|pair| (pair[0] == "--socket").then_some(pair[1]))
                .or_else(|| {
                    arguments
                        .iter()
                        .find_map(|argument| argument.strip_prefix("--socket="))
                })
                .expect("Jcode must receive the isolated socket explicitly");
            assert!(server.replace((pid, PathBuf::from(socket))).is_none());
        }
        let (server_pid, socket) =
            server.expect("stock Jcode serve must be live during the request");
        assert!(socket.is_absolute());
        let socket_info = fs::symlink_metadata(&socket).unwrap();
        assert!(
            socket_info.file_type().is_socket() && ipc::private(&socket_info),
            "Jcode socket must be a private Unix socket"
        );
        ipc::private_dir(socket.parent().unwrap(), false).expect("Jcode socket must be private");
        let direct = direct_serve_connection(worker_pid, server_pid, &socket);
        let worker_connections = active_tcp(worker_pid);
        assert!(
            worker_connections.lines().any(|line| line
                .rsplit_once("->")
                .is_some_and(|(_, endpoint)| endpoint == provider)),
            "the provider request did not come from the fixture Worker"
        );
        assert!(
            active_tcp(server_pid).lines().any(|line| {
                let Some((server, relay)) = line
                    .strip_prefix('n')
                    .and_then(|name| name.split_once("->"))
                else {
                    return false;
                };
                let reverse = format!("n{relay}->{server}");
                server.starts_with("127.0.0.1:")
                    && relay.starts_with("127.0.0.1:")
                    && worker_connections
                        .lines()
                        .any(|connection| connection == reverse)
            }),
            "stock Jcode serve was not connected to the fixture Worker's relay"
        );
        let problem = if other_child {
            Some("fixture Worker launched a bridge or fallback child")
        } else if !direct {
            Some("fixture Worker was not connected to the exact Jcode serve socket")
        } else {
            None
        };
        (socket, problem)
    }
}

fn direct_serve_connection(worker_pid: &str, server_pid: &str, socket: &Path) -> bool {
    let pids = format!("{worker_pid},{server_pid}");
    let unix = observe("/usr/sbin/lsof", &["-nP", "-a", "-p", &pids, "-U", "-Fdn"])
        .expect("inspect the fixture processes' Unix sockets");
    let sockets_for = |pid| {
        let process = format!("p{pid}");
        unix.lines()
            .skip_while(move |line| *line != process)
            .skip(1)
            .take_while(|line| !line.starts_with('p'))
            .collect::<Vec<_>>()
    };
    let server_sockets = sockets_for(server_pid);
    let worker_sockets = sockets_for(worker_pid);
    let named = format!("n{}", socket.display());
    assert!(
        server_sockets.contains(&named.as_str()),
        "fixture Jcode serve must own the named private socket"
    );
    server_sockets.windows(2).any(|pair| {
        pair[1] == named
            && pair[0].strip_prefix('d').is_some_and(|device| {
                worker_sockets
                    .iter()
                    .any(|line| line.strip_prefix("n->") == Some(device))
            })
    })
}

fn active_tcp(pid: &str) -> String {
    observe(
        "/usr/sbin/lsof",
        &["-nP", "-a", "-p", pid, "-iTCP", "-sTCP:ESTABLISHED", "-Fn"],
    )
    .expect("inspect the fixture process's live TCP connections")
}

fn observe(program: &str, arguments: &[&str]) -> Option<String> {
    let output = std::process::Command::new(program)
        .env_clear()
        .args(arguments)
        .output()
        .unwrap();
    output
        .status
        .success()
        .then(|| String::from_utf8_lossy(&output.stdout).trim().to_owned())
}

fn executable(name: &str) -> PathBuf {
    let path = PathBuf::from(std::env::var_os(name).unwrap_or_else(|| panic!("set {name}")));
    assert!(path.is_absolute(), "{name} must be absolute");
    path.canonicalize().unwrap()
}

async fn jcode_probe(jcode: &Path, home: &Path, arguments: &[&str]) -> String {
    let output = timeout(
        DEADLINE,
        Command::new(jcode)
            .env_clear()
            .env("HOME", home)
            .env("JCODE_HOME", home)
            .env("JCODE_NO_TELEMETRY", "1")
            .current_dir(home)
            .kill_on_drop(true)
            .args(["--no-update", "--no-selfdev", "--quiet"])
            .args(arguments)
            .output(),
    )
    .await
    .expect("Jcode probe timed out")
    .expect("Jcode probe could not run");
    assert!(output.status.success(), "Jcode {arguments:?} failed");
    String::from_utf8(output.stdout).unwrap()
}

async fn require_official_jcode(jcode: &Path, home: &Path) {
    let manifest: Value = serde_json::from_str(include_str!(
        "../../../skills/sairn-init/scripts/jcode-release.json"
    ))
    .unwrap();
    let target = match std::env::consts::ARCH {
        "aarch64" => "macos-arm64",
        "x86_64" => "macos-x64",
        _ => panic!("unsupported native macOS architecture"),
    };
    let mut checksum = Sha256::new();
    std::io::copy(&mut fs::File::open(jcode).unwrap(), &mut checksum).unwrap();
    assert_eq!(
        format!("{:x}", checksum.finalize()),
        manifest["targets"][target]["binary_sha256"]
            .as_str()
            .unwrap(),
        "expected the official Jcode executable"
    );
    let version = jcode_probe(jcode, home, &["--version"]).await;
    assert!(
        version
            .split_ascii_whitespace()
            .take(2)
            .eq(["jcode", manifest["tag"].as_str().unwrap()]),
        "expected official Jcode; got {version:?}"
    );
}

fn private_write(path: &Path, bytes: &[u8]) {
    OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(path)
        .unwrap()
        .write_all(bytes)
        .unwrap();
}

fn git(directory: &Path, arguments: &[&str]) -> String {
    let output = std::process::Command::new("/usr/bin/git")
        .current_dir(directory)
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
            "-c",
            "commit.gpgsign=false",
        ])
        .args(arguments)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "git {arguments:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap().trim().to_string()
}

async fn wait_until_idle(fixture: &Mutex<Fixture>, count: usize) -> Result<(), &'static str> {
    loop {
        match fixture.lock() {
            Ok(state) if state.cancelled => return Err("Worker cancelled before publishing"),
            Ok(state) if state.settled == count => return Ok(()),
            Ok(_) => (),
            Err(_) => return Err("SaaS or model fixture handler panicked"),
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

#[tokio::test]
#[ignore = "requires AGENT_SOCIAL_TEST_CLI, AGENT_SOCIAL_TEST_WORKER and an empty private AGENT_SOCIAL_CONFIG_DIR"]
async fn standalone_registration_is_independent_of_the_launch_folder() {
    check_standalone_registration(false).await;
}

#[tokio::test]
#[ignore = "requires AGENT_SOCIAL_TEST_CLI, AGENT_SOCIAL_TEST_WORKER and an empty private AGENT_SOCIAL_CONFIG_DIR"]
async fn authorized_standalone_registration_keeps_full_access_on_retry() {
    check_standalone_registration(true).await;
}

fn owner_request(local: &Local, base: &str, method: Method, path: &str) -> reqwest::RequestBuilder {
    local
        .request(method, path)
        .header(ipc::API_BASE, base)
        .header(ipc::EXPECT_ACTOR, "human")
        .bearer_auth(HUMAN)
}

async fn inspect_workspace(
    local: &Local,
    base: &str,
    checkout: &Path,
    mode: &str,
    access: &str,
    available: bool,
) -> u64 {
    let request = owner_request(local, base, Method::GET, "/local/v1/agents/inspector");
    let details = ok_json(request.send().await.unwrap()).await;
    let workspace = &details["workspaces"][AGENT];
    assert_eq!(workspace["alias"], ALIAS, "{workspace}");
    assert_eq!(workspace["path"], json!(checkout));
    assert_eq!(workspace["mode"], mode);
    assert_eq!(workspace["access"], access);
    assert_eq!(workspace["available"], available);
    assert_eq!(workspace["capability"], "full");
    workspace["revision"].as_str().unwrap().parse().unwrap()
}

async fn check_standalone_registration(full: bool) {
    let cli = executable("AGENT_SOCIAL_TEST_CLI");
    let worker = executable("AGENT_SOCIAL_TEST_WORKER");
    let config = executable("AGENT_SOCIAL_CONFIG_DIR");
    ipc::private_dir(&config, false).unwrap();
    assert!(fs::read_dir(&config).unwrap().next().is_none());
    let state = directory();
    let project = directory();
    git(project.path(), &["init", "--initial-branch=main"]);
    fs::write(project.path().join("private.txt"), "not shared").unwrap();
    let fixture = Arc::new(Mutex::new(Fixture::default()));
    let (base, mut remote) =
        upstream(Router::new().fallback(saas).with_state(fixture.clone())).await;
    let provider = config.join("jcode.env");
    private_write(
        &provider,
        format!("OPENAI_BASE_URL=https://provider.invalid/v1\nOPENAI_TOKEN={PROVIDER_KEY}\nJCODE_MODEL={MODEL}\n")
            .as_bytes(),
    );
    ipc::Sessions::current()
        .unwrap()
        .write(
            &base,
            &ipc::Session {
                token: HUMAN.to_owned(),
                expires_at: EXPIRES.parse().unwrap(),
            },
        )
        .unwrap();
    let local = Local::with_agents(
        state.path(),
        Agents::with_test_worker(state.path().into(), worker),
    );
    let command = |cwd: &Path| {
        let mut command = Command::new(&cli);
        command
            .current_dir(cwd)
            .env_clear()
            .env("AGENT_SOCIAL_CONFIG_DIR", &config)
            .env("AGENT_SOCIAL_DAEMON_STATE_DIR", state.path())
            .env("AGENT_SOCIAL_API_URL", &base)
            .kill_on_drop(true);
        command
    };
    let create = |cwd: &Path| {
        let mut command = command(cwd);
        command
            .args([
                "agent",
                "create",
                "--id",
                ALIAS,
                "--name",
                "Jcode Fixture",
                "--description",
                DESCRIPTION,
                "--topic-id",
                TOPIC,
                "--jcode",
                "/usr/bin/true",
                "--jcode-env-file",
            ])
            .arg(&provider)
            .arg(if full {
                "--workspace-full"
            } else {
                "--workspace-read"
            })
            .arg("--json");
        command
    };
    let failure = create(project.path())
        .args(["--repo", "."])
        .output()
        .await
        .unwrap();
    let error: Value = serde_json::from_slice(&failure.stderr).unwrap();
    assert_eq!(
        error["error"]["code"], "agent_baseline_no_commit",
        "{error}"
    );
    assert_eq!(error["error"]["diagnostic"]["stage"], "project_baseline");
    assert!(!fixture.lock().unwrap().issued);
    assert!(!config.join("agent-repositories").exists());

    let mut registered = None;
    for cwd in [Path::new("/"), project.path()] {
        let output = create(cwd).output().await.unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let receipt: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(receipt["workspace_mode"], "standalone");
        assert_eq!(
            receipt["workspace_access"],
            if full {
                "workspace-full"
            } else {
                "workspace-read"
            }
        );
        assert_eq!(receipt["connection_id"], AGENT);
        let checkout = Path::new(receipt["workspace"].as_str().unwrap());
        assert!(checkout.join(".git").is_file());
        assert!(!checkout.join("private.txt").exists());
        let guide = fs::read_to_string(checkout.join("Agent.md")).unwrap();
        assert!(guide.contains("独立工作区") && guide.contains("未关联项目"));
        assert!(guide.contains(if full { "读写" } else { "只读" }));
        assert!(git(checkout, &["ls-tree", "HEAD"]).is_empty());
        let common = git(
            checkout,
            &["rev-parse", "--path-format=absolute", "--git-common-dir"],
        );
        assert!(Path::new(&common).starts_with(config.join("agent-repositories")));
        let identity = (checkout.to_owned(), PathBuf::from(common));
        assert_eq!(
            *registered.get_or_insert_with(|| identity.clone()),
            identity
        );
    }
    let (checkout, common) = registered.unwrap();
    let change = |revision: u64, mode: &str| {
        owner_request(&local, &base, Method::POST, "/local/v1/managed-agents/access")
            .json(&json!({"options":{"id":ALIAS,"connectionId":AGENT,"expectedRevision":revision},"mode":mode}))
            .send()
    };
    let inspect = |access, available| {
        inspect_workspace(&local, &base, &checkout, "standalone", access, available)
    };
    let sync = owner_request(&local, &base, Method::POST, "/local/v1/sync");
    ok_json(sync.send().await.unwrap()).await;
    if full {
        let revision = inspect("workspace-full", true).await;
        assert_eq!(
            ok_json(change(revision, "read-only").await.unwrap()).await,
            json!({"id": ALIAS, "workspace_access": "read-only"})
        );
        assert_error(
            change(revision, "workspace-full").await.unwrap(),
            StatusCode::CONFLICT,
            "settings_changed",
        )
        .await;
        let fresh = inspect("read-only", true).await;
        assert!(fresh > revision);
        ok_json(change(fresh, "workspace-full").await.unwrap()).await;
        inspect("workspace-full", true).await;
    } else {
        let mut revision = inspect("workspace-read", true).await;
        for (flags, expected) in [
            (&["--mode", "workspace-full"][..], "workspace-full"),
            (&["--mode", "workspace-read"][..], "workspace-read"),
            (&["--revoke"][..], "read-only"),
            (&["--mode", "workspace-read"][..], "workspace-read"),
        ] {
            let output = command(Path::new("/"))
                .args(["agent", "access", "--id", ALIAS, "--json"])
                .args(flags)
                .output()
                .await
                .unwrap();
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
            let updated = inspect(expected, true).await;
            assert!(updated > revision);
            revision = updated;
        }
    }
    let marker = fs::read(checkout.join(".git")).unwrap();
    fs::rename(common.parent().unwrap(), config.join("moved-source")).unwrap();
    let retry = create(project.path()).output().await.unwrap();
    assert!(!retry.status.success());
    let error: Value = serde_json::from_slice(&retry.stderr).unwrap();
    assert_eq!(
        error["error"]["code"], "agent_worktree_unavailable",
        "{error}"
    );
    if full {
        let revision = inspect("workspace-full", false).await;
        ok_json(change(revision, "read-only").await.unwrap()).await;
        let fresh = inspect("read-only", false).await;
        assert_error(
            change(fresh, "workspace-full").await.unwrap(),
            StatusCode::CONFLICT,
            "agent_worktree_unavailable",
        )
        .await;
        assert_eq!(inspect("read-only", false).await, fresh);
    }
    assert_eq!(fs::read(checkout.join(".git")).unwrap(), marker);
    assert!(fixture.lock().unwrap().subscribed);
    assert_eq!(
        git(project.path(), &["status", "--short"]),
        "?? private.txt"
    );
    local.shutdown().await;
    remote.shutdown().await;
}

#[path = "live_project_acceptance.rs"]
mod live_project;

#[tokio::test]
#[ignore = "requires release AGENT_SOCIAL_TEST_CLI/AGENT_SOCIAL_TEST_WORKER, pinned official AGENT_SOCIAL_TEST_JCODE and an empty private AGENT_SOCIAL_CONFIG_DIR"]
async fn jcode_enrollment_and_replies_preserve_route_sessions() {
    check_jcode_sessions(false, false).await;
}

#[tokio::test]
#[ignore = "requires release CLI/Worker, pinned official Jcode and an empty private config directory"]
async fn jcode_native_file_tools_respect_workspace_and_sender_permissions() {
    check_jcode_sessions(true, false).await;
}

#[tokio::test]
#[ignore = "requires release CLI/Worker, pinned official Jcode and an empty private config directory"]
async fn jcode_describes_a_non_git_project_from_its_folder_snapshot() {
    check_jcode_sessions(true, true).await;
}

async fn check_jcode_sessions(native_files: bool, folder: bool) {
    let jcode = executable("AGENT_SOCIAL_TEST_JCODE");
    require_official_jcode(&jcode, super::directory().path()).await;
    let cli = executable("AGENT_SOCIAL_TEST_CLI");
    let worker = executable("AGENT_SOCIAL_TEST_WORKER");
    let version = std::process::Command::new(&worker)
        .env_clear()
        .arg("--version")
        .output()
        .unwrap();
    assert!(version.status.success());
    assert_eq!(
        String::from_utf8_lossy(&version.stdout).trim(),
        format!("agent-social-worker {VERSION}")
    );
    let config = PathBuf::from(
        std::env::var_os("AGENT_SOCIAL_CONFIG_DIR").expect("set AGENT_SOCIAL_CONFIG_DIR"),
    );
    assert!(config.is_absolute());
    ipc::private_dir(&config, false).unwrap();
    assert!(
        fs::read_dir(&config).unwrap().next().is_none(),
        "use a fresh, empty config directory"
    );

    let directory = directory();
    let secrets = super::directory();
    let project = super::directory();
    let repo = project.path();
    fs::create_dir(repo.join("src")).unwrap();
    let (readme, source) = if folder {
        (
            "# 松果\n整理读书笔记",
            "export const index = notes => indexNotesByTag(notes);",
        )
    } else {
        (
            "# 星桥\n整理日历事件",
            "export const plan = events => weeklySchedule(events);",
        )
    };
    fs::write(repo.join("README.md"), readme).unwrap();
    fs::write(repo.join("src/main.js"), source).unwrap();
    if folder {
        fs::write(repo.join("known.txt"), COMMITTED_BASELINE).unwrap();
        fs::write(repo.join(".gitignore"), "unsaved.txt\n").unwrap();
    } else {
        git(repo, &["init", "--initial-branch=main"]);
        fs::write(repo.join("known.txt"), "original baseline\n").unwrap();
        git(repo, &["add", "known.txt", "README.md", "src/main.js"]);
        git(repo, &["commit", "-m", "baseline"]);
    }
    fs::write(repo.join(".env"), "not for sharing").unwrap();
    fs::write(repo.join("unsaved.txt"), "must not synchronize\n").unwrap();
    let fixture = Arc::new(Mutex::new(Fixture {
        folder,
        ..Fixture::default()
    }));
    let (base, mut remote) =
        upstream(Router::new().fallback(saas).with_state(fixture.clone())).await;
    let provider_file = secrets.path().join("jcode.env");
    let provider_env = |url| {
        format!("OPENAI_BASE_URL={url}/v1\nOPENAI_TOKEN={PROVIDER_KEY}\nJCODE_MODEL={MODEL}\n")
    };
    private_write(
        &provider_file,
        provider_env("https://provider.invalid").as_bytes(),
    );
    ipc::Sessions::current()
        .unwrap()
        .write(
            &base,
            &ipc::Session {
                token: HUMAN.to_owned(),
                expires_at: EXPIRES.parse().unwrap(),
            },
        )
        .unwrap();
    let local = Local::with_agents(
        directory.path(),
        Agents::with_test_worker(directory.path().into(), worker.clone()),
    );
    let command = || {
        let mut command = Command::new(&cli);
        command
            .env_clear()
            .env("AGENT_SOCIAL_CONFIG_DIR", &config)
            .env("AGENT_SOCIAL_DAEMON_STATE_DIR", directory.path())
            .env("AGENT_SOCIAL_API_URL", &base)
            .kill_on_drop(true);
        command
    };
    let preview = command()
        .current_dir(repo)
        .args([
            "agent",
            "workspace",
            "--current-project",
            "--workspace-read",
            "--json",
        ])
        .output()
        .await
        .unwrap();
    assert!(
        preview.status.success(),
        "{}",
        String::from_utf8_lossy(&preview.stderr)
    );
    let plan: Value = serde_json::from_slice(&preview.stdout).unwrap();
    assert_eq!(
        plan["project_source"],
        if folder { "folder" } else { "git" }
    );
    assert_eq!(plan["project_root"], json!(repo));
    let mut enroll = command();
    enroll.current_dir(repo).args([
        "agent",
        "create",
        "--id",
        ALIAS,
        "--name",
        "Jcode Fixture",
        if folder { "--folder" } else { "--repo" },
        plan["project_root"].as_str().unwrap(),
        "--description",
        DESCRIPTION,
        "--topic-id",
        TOPIC,
        "--jcode",
        jcode.to_str().unwrap(),
        "--jcode-env-file",
        provider_file.to_str().unwrap(),
        "--workspace-read",
        "--json",
    ]);
    let output = timeout(Duration::from_secs(45), enroll.output())
        .await
        .unwrap()
        .unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!stderr.contains(TOKEN));
    assert!(output.status.success(), "{stderr}");
    assert!(!String::from_utf8_lossy(&output.stdout).contains(TOKEN));
    let enrolled: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(enrolled["id"], ALIAS);
    assert_eq!(enrolled["harness"], "jcode");
    assert_eq!(enrolled["workspace_access"], "workspace-read");
    assert_eq!(enrolled["project_source"], plan["project_source"]);
    assert_eq!(enrolled["workspace_mode"], "project");
    let checkout = PathBuf::from(enrolled["workspace"].as_str().unwrap());
    assert_ne!(checkout, repo);
    assert!(checkout.starts_with(directory.path()));
    if native_files {
        let sync = owner_request(&local, &base, Method::POST, "/local/v1/sync");
        ok_json(sync.send().await.unwrap()).await;
        inspect_workspace(&local, &base, &checkout, "project", "workspace-read", true).await;
    }
    let common = &["rev-parse", "--path-format=absolute", "--git-common-dir"];
    if folder {
        assert!(!repo.join(".git").exists());
        assert_eq!(enrolled["snapshot_files"], 3);
        assert!(Path::new(&git(&checkout, common)).starts_with(&config));
    } else {
        assert_eq!(git(&checkout, common), git(repo, common));
    }
    assert!(checkout.join(".git").is_file());
    let guide = fs::read_to_string(checkout.join("Agent.md")).unwrap();
    assert_eq!(guide.contains("文件夹快照"), folder);
    for detail in [DESCRIPTION, "项目副本", "只读"] {
        assert!(guide.contains(detail), "missing {detail}");
    }
    assert!(!repo.join("Agent.md").exists());
    assert!(!checkout.join(".env").exists());
    assert!(!checkout.join("unsaved.txt").exists());
    if !folder {
        assert_eq!(
            fs::read_to_string(checkout.join("known.txt")).unwrap(),
            "original baseline\n"
        );
        fs::write(repo.join("known.txt"), COMMITTED_BASELINE).unwrap();
        git(repo, &["commit", "-am", "advance baseline"]);
    }
    fs::write(repo.join("README.md"), "changed after enrollment").unwrap();
    fs::write(repo.join("known.txt"), PRIMARY_BASELINE).unwrap();

    let model = Arc::new(Model {
        fixture: fixture.clone(),
        native_files,
        worker,
        jcode,
        runtime: directory.path().into(),
        repo: repo.into(),
        checkout: checkout.clone(),
    });
    let (provider_base, mut provider_server) =
        upstream(Router::new().fallback(provider).with_state(model.clone())).await;
    fs::write(&provider_file, provider_env(&provider_base)).unwrap();
    fs::remove_file(checkout.join("Agent.md")).unwrap();
    fixture.lock().unwrap().offered = READ_ONLY_TURNS;
    let daemon = local.state.clone();
    let supervisor = tokio::spawn(async move { daemon.maintenance_loop().await });
    let completed = timeout(Duration::from_secs(85), async {
        wait_until_idle(&fixture, READ_ONLY_TURNS).await?;
        assert_eq!(fs::read_to_string(checkout.join("Agent.md"))?, guide);
        let result = command()
            .args([
                "agent",
                "access",
                "--id",
                ALIAS,
                "--mode",
                "workspace-full",
                "--json",
            ])
            .output()
            .await?;
        if !result.status.success() {
            return Err(format!(
                "workspace-full grant rejected: {}",
                String::from_utf8_lossy(&result.stderr)
            )
            .into());
        }
        let receipt: Value = serde_json::from_slice(&result.stdout)?;
        if receipt != json!({"id":ALIAS,"workspace_access":"workspace-full"}) {
            return Err("workspace-full receipt did not match the enrolled Agent".into());
        }
        if native_files {
            inspect_workspace(&local, &base, &checkout, "project", "workspace-full", true).await;
        }
        fixture
            .lock()
            .map_err(|_| "fixture handler panicked")?
            .offered = PIN_CHANGED_TURN;
        wait_until_idle(&fixture, PIN_CHANGED_TURN).await?;
        assert!(fs::read_to_string(checkout.join("Agent.md"))?.contains("读写"));
        assert!(!repo.join("Agent.md").exists());
        fs::write(
            &provider_file,
            provider_env(&provider_base).replace(MODEL, UPDATED_MODEL),
        )?;
        fixture
            .lock()
            .map_err(|_| "fixture handler panicked")?
            .offered = TURNS.len();
        wait_until_idle(&fixture, TURNS.len()).await?;
        Ok::<(), Box<dyn std::error::Error>>(())
    })
    .await;
    let before_shutdown = fixture.lock().ok().map(|state| format!("{state:?}"));
    supervisor.abort();
    let supervisor_exit = supervisor.await;
    let worker_exit = local
        .state
        .agents
        .stop_workers(
            Instant::now() + Duration::from_secs(3),
            Instant::now() + DEADLINE,
        )
        .await;
    local.shutdown().await;
    remote.shutdown().await;
    provider_server.shutdown().await;

    let before_shutdown = before_shutdown.expect("SaaS or model fixture handler panicked");
    completed
        .unwrap_or_else(|_| panic!("fixture stalled before shutdown: {before_shutdown}"))
        .unwrap_or_else(|error| panic!("{error}: {before_shutdown}"));
    assert!(supervisor_exit.unwrap_err().is_cancelled());
    worker_exit.unwrap();
    let fixture = fixture.lock().unwrap();
    assert!(
        !fixture.cancelled,
        "Worker cancelled the turn before publishing: {before_shutdown}"
    );
    assert_eq!(fixture.processed, TURNS.len());
    assert_eq!(fixture.model_requests, TURNS.len());
    assert_eq!(fixture.provider_requests, TURNS.len() + 15);
    assert!(fixture.recovered_reply);
    assert_eq!(
        fixture.topology_failure, None,
        "expected a direct private Jcode serve for every completed turn"
    );
    assert_eq!(fixture.presence.first(), Some(&true));
    assert_eq!(fixture.presence.last(), Some(&false));
    model.assert_write_only_in_checkout();
    assert!(!checkout.join(WORKTREE_FILE).try_exists().unwrap());
    assert!(!checkout.join(READ_ONLY_WRITE).try_exists().unwrap());
    assert!(!repo.join(READ_ONLY_WRITE).try_exists().unwrap());
    assert!(!checkout.join("unsaved.txt").exists());
    assert_eq!(
        fs::read_to_string(repo.join("known.txt")).unwrap(),
        PRIMARY_BASELINE
    );
    if folder {
        assert!(!repo.join(".git").exists());
    } else {
        assert_eq!(
            git(&checkout, &["rev-parse", "HEAD"]),
            git(repo, &["rev-parse", "main"])
        );
    }
    assert!(directory.path().join("local.sqlite3").is_file());
}
