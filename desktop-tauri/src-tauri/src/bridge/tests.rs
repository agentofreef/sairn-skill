#[cfg(unix)]
use std::fs::{Permissions, set_permissions};
#[cfg(unix)]
use std::io::{BufRead, BufReader, Write};
#[cfg(unix)]
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
#[cfg(unix)]
use std::os::unix::net::{UnixListener, UnixStream};
#[cfg(unix)]
use std::thread::JoinHandle;

#[cfg(unix)]
use agent_social_local_ipc as ipc;

use super::*;

#[cfg(unix)]
const ORIGIN: &str = "https://sairn-test.invalid";
const USER: &str = "usr_0123456789abcdef0123456789abcdef";
const TOPIC: &str = "topic_0123456789abcdef0123456789abcdef";
const TOPIC_MESSAGE: &str = "msg_0123456789abcdef0123456789abcdef";
const TOPIC_KEY: &str = "0123456789abcdef0123456789abcdef";
#[cfg(unix)]
const AGENT: &str = "agtc_0123456789abcdef0123456789abcdef";

#[cfg(unix)]
fn fixture() -> tempfile::TempDir {
    tempfile::Builder::new()
        .prefix("sairn-")
        .permissions(Permissions::from_mode(0o700))
        .tempdir_in("/tmp")
        .unwrap()
}

#[cfg(unix)]
fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
}

fn request(value: Value) -> Request {
    serde_json::from_value(value).unwrap()
}

#[cfg(unix)]
fn save_user(path: &Path, token: &str) {
    let session =
        serde_json::from_value(json!({"token": token, "expires_at": "2099-01-01T00:00:00Z"}))
            .unwrap();
    ipc::Sessions::at(path.to_owned())
        .write(ORIGIN, &session)
        .unwrap();
}

#[cfg(unix)]
fn frames(reader: &mut impl BufRead) -> (String, Vec<u8>) {
    let mut headers = String::new();
    loop {
        let mut line = String::new();
        assert_ne!(reader.read_line(&mut line).unwrap(), 0);
        if line == "\r\n" {
            break;
        }
        headers.push_str(&line);
    }
    let size = headers
        .lines()
        .find_map(|line| line.strip_prefix("content-length: ")?.parse().ok())
        .unwrap_or(0);
    let mut body = vec![0; size];
    reader.read_exact(&mut body).unwrap();
    (headers, body)
}

#[cfg(unix)]
fn serve_once(
    path: &Path,
    handler: impl FnOnce(String, Vec<u8>) -> Option<Value> + Send + 'static,
) -> JoinHandle<()> {
    serve_reply(path, move |headers, body, stream| {
        if let Some(answer) = handler(headers, body) {
            reply_json(stream, answer);
        }
    })
}

#[cfg(unix)]
fn reply_json(stream: &mut UnixStream, answer: Value) {
    let answer = answer.to_string();
    write!(stream, "HTTP/1.1 200 OK\r\n{}: 1\r\n{}: human\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{answer}", ipc::PROTOCOL, ipc::ACTOR, answer.len()).unwrap();
}

#[cfg(unix)]
fn serve_reply(
    path: &Path,
    handler: impl FnOnce(String, Vec<u8>, &mut UnixStream) + Send + 'static,
) -> JoinHandle<()> {
    let listener = listen(path);
    std::thread::spawn(move || {
        let (mut stream, headers, body) = accept_request(&listener);
        handler(headers, body, &mut stream);
    })
}

#[cfg(unix)]
fn listen(path: &Path) -> UnixListener {
    let socket = path.join(ipc::SOCKET);
    let listener = UnixListener::bind(&socket).unwrap();
    set_permissions(socket, Permissions::from_mode(0o600)).unwrap();
    listener
}

#[cfg(unix)]
fn accept_request(listener: &UnixListener) -> (UnixStream, String, Vec<u8>) {
    let (mut stream, _) = listener.accept().unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    let mut reader = BufReader::new(stream.try_clone().unwrap());
    let (probe, _) = frames(&mut reader);
    assert!(probe.starts_with("GET /local/v1/info HTTP/1.1\r\n"));
    assert!(!probe.to_ascii_lowercase().contains("authorization:"));
    let info = r#"{"protocol":1,"version":"0.1.53","instance":"synthetic","pid":42}"#;
    write!(
        stream,
        "HTTP/1.1 200 OK\r\n{}: 1\r\ncontent-length: {}\r\n\r\n{info}",
        ipc::PROTOCOL,
        info.len()
    )
    .unwrap();
    let (headers, body) = frames(&mut reader);
    (stream, headers, body)
}

#[cfg(unix)]
#[test]
fn unix_snapshot_uses_the_pinned_human_and_exposes_only_the_rendered_profile() {
    let fixture = fixture();
    save_user(fixture.path(), "as_h_fixture_old");
    let fixture_server = serve_once(fixture.path(), |headers, _| {
        assert!(headers.starts_with("GET /v1/me HTTP/1.1\r\n"));
        assert!(headers.contains("authorization: Bearer as_h_fixture_old\r\n"));
        assert!(headers.contains("x-agent-social-local-read: snapshot\r\n"));
        Some(
            json!({"actor":{"id":USER,"type":"human","private":"unused"},"user":{"id":USER,"display_name":"Fixture","email":"not-rendered@invalid"},"token":"not-rendered"}),
        )
    });
    let runtime = runtime();
    let desktop = Desktop::with_client(Client::at(fixture.path(), ORIGIN));
    let session = runtime
        .block_on(desktop.handle(request(json!({"op":"session"}))))
        .unwrap();
    let profile =
        || request(json!({"op":"account","revision":session["revision"],"snapshot":true}));
    let account = runtime.block_on(desktop.handle(profile())).unwrap();
    assert_eq!(account["user"]["display_name"], "Fixture");
    assert!(account.get("token").is_none());
    assert!(account["user"].get("email").is_none());
    assert!(account["actor"].get("private").is_none());
    fixture_server.join().unwrap();
    save_user(fixture.path(), "as_h_fixture_replacement");
    assert_eq!(
        runtime
            .block_on(desktop.handle(profile()))
            .unwrap_err()
            .code,
        "session_changed"
    );
}

#[cfg(unix)]
#[test]
fn topic_deletion_needs_a_no_content_receipt() {
    for confirmed in [false, true] {
        let fixture = fixture();
        save_user(fixture.path(), "as_h_fixture_old");
        let desktop = Desktop::with_client(Client::at(fixture.path(), ORIGIN));
        let revision = desktop.session_revision().unwrap();
        let server = serve_reply(fixture.path(), move |headers, body, stream| {
            assert!(headers.starts_with(&format!("DELETE /v1/topics/{TOPIC} HTTP/1.1\r\n")));
            assert!(body.is_empty());
            if confirmed {
                write!(
                    stream,
                    "HTTP/1.1 204 No Content\r\n{}: 1\r\n{}: human\r\nconnection: close\r\n\r\n",
                    ipc::PROTOCOL,
                    ipc::ACTOR
                )
                .unwrap();
            } else {
                reply_json(stream, Value::Null);
            }
        });
        let change = request(
            json!({"op":"manage_social","action":"delete_topic","id":TOPIC,"revision":revision}),
        );
        let result = runtime().block_on(desktop.handle(change));
        if confirmed {
            assert_eq!(result.unwrap(), json!({"topic_id":TOPIC,"confirmed":true}));
        } else {
            assert_eq!(result.unwrap_err().code, "invalid_response");
        }
        server.join().unwrap();
    }
}

#[cfg(unix)]
#[test]
fn social_changes_pin_the_actor_and_reject_unknown_inputs() {
    let fixture = fixture();
    save_user(fixture.path(), "as_h_fixture_old");
    let desktop = Desktop::with_client(Client::at(fixture.path(), ORIGIN));
    let revision = desktop.session_revision().unwrap().unwrap();
    let runtime = runtime();
    for bad in [
        json!({"action":"delete_topic","id":"../me"}),
        json!({"action":"accept_friend","id":USER,"request_id":"freq_previous"}),
        json!({"action":"edit_topic","id":TOPIC,"fields":{"state":"deleted"}}),
        json!({"action":"remove_friend","id":USER,"snapshot":true}),
    ] {
        let mut value = bad;
        value["op"] = json!("manage_social");
        value["revision"] = json!(revision);
        assert_eq!(
            runtime
                .block_on(desktop.handle(request(value)))
                .unwrap_err()
                .code,
            "invalid_request"
        );
    }
    assert!(serde_json::from_value::<Request>(json!({"op":"manage_social","action":"edit_topic","id":TOPIC,"fields":{"github_writes":true}})).is_err());
    let server = serve_once(fixture.path(), |headers, body| {
        assert!(headers.starts_with(&format!("DELETE /v1/friends/{USER}/accepted HTTP/1.1\r\n")));
        assert!(headers.contains(&format!("{}: human\r\n", ipc::EXPECT_ACTOR)));
        assert!(body.is_empty());
        Some(json!({"user_id":USER,"friendship":"none"}))
    });
    let change = request(
        json!({"op":"manage_social","action":"remove_friend","id":USER,"revision":revision}),
    );
    assert_eq!(
        runtime.block_on(desktop.handle(change)).unwrap()["friendship"],
        "none"
    );
    server.join().unwrap();
}

#[cfg(unix)]
#[test]
fn artifact_vote_uses_the_pinned_human_and_a_separate_document_revision() {
    const ID: &str = "art_0123456789abcdef0123456789abcdef";
    let fixture = fixture();
    save_user(fixture.path(), "as_h_fixture_old");
    let desktop = Desktop::with_client(Client::at(fixture.path(), ORIGIN));
    let revision = desktop.session_revision().unwrap().unwrap();
    let runtime = runtime();
    let vote = |id: &str, choice: u8| {
        request(
            json!({"op":"artifact_vote","id":id,"choice":choice,"key":TOPIC_KEY,"document_revision":2,"revision":revision}),
        )
    };
    for invalid in [vote("../me", 1), vote(ID, 12)] {
        assert_eq!(
            runtime.block_on(desktop.handle(invalid)).unwrap_err().code,
            "invalid_request"
        );
    }
    let server = serve_once(fixture.path(), |headers, body| {
        assert!(headers.starts_with(&format!("POST /v1/artifacts/{ID}/actions HTTP/1.1\r\n")));
        assert!(headers.contains(&format!("idempotency-key: {TOPIC_KEY}\r\n")));
        assert!(headers.contains(&format!("{}: human\r\n", ipc::EXPECT_ACTOR)));
        assert_eq!(
            serde_json::from_slice::<Value>(&body).unwrap(),
            json!({"revision":2,"action":"vote","choice":0})
        );
        Some(json!({"id":ID,"revision":2,"action":"vote"}))
    });
    assert_eq!(
        runtime.block_on(desktop.handle(vote(ID, 0))).unwrap()["action"],
        "vote"
    );
    server.join().unwrap();
}

#[cfg(unix)]
#[test]
fn inbox_forwards_only_the_live_human_request_and_escapes_the_cursor() {
    let fixture = fixture();
    save_user(fixture.path(), "as_h_fixture_old");
    let desktop = Desktop::with_client(Client::at(fixture.path(), ORIGIN));
    let revision = desktop.session_revision().unwrap().unwrap();
    let runtime = runtime();
    for cursor in ["".to_owned(), "\n".to_owned(), "a".repeat(1025)] {
        assert_eq!(
            runtime
                .block_on(desktop.handle(request(
                    json!({"op":"inbox","revision":revision,"cursor":cursor})
                )))
                .unwrap_err()
                .code,
            "invalid_request"
        );
    }
    let fixture_server = serve_once(fixture.path(), |headers, body| {
        assert!(
            headers
                .starts_with("GET /v1/me/inbox?limit=25&cursor=a%2Bb%26limit%3D999 HTTP/1.1\r\n")
        );
        assert!(headers.contains("authorization: Bearer as_h_fixture_old\r\n"));
        assert!(headers.contains(&format!("{}: human\r\n", ipc::EXPECT_ACTOR)));
        assert!(headers.contains(&format!("{}: {ORIGIN}\r\n", ipc::API_BASE)));
        assert!(!headers.contains(ipc::SNAPSHOT));
        assert!(body.is_empty());
        Some(json!({"items": [], "pending_count": 0, "has_more": false}))
    });
    let inbox =
        request(json!({"op":"inbox","revision":revision,"snapshot":true,"cursor":"a+b&limit=999"}));
    assert!(!inbox.updates_tray());
    let result = runtime.block_on(desktop.handle(inbox)).unwrap();
    assert_eq!(result["pending_count"], 0);
    fixture_server.join().unwrap();
}

#[cfg(unix)]
#[test]
fn background_tray_reads_the_human_snapshot_and_discards_it_on_session_change() {
    let fixture = fixture();
    save_user(fixture.path(), "as_h_fixture_old");
    let fixture_server = serve_once(fixture.path(), |headers, body| {
        assert!(headers.starts_with("GET /local/v1/unread HTTP/1.1\r\n"));
        assert!(headers.contains("authorization: Bearer as_h_fixture_old\r\n"));
        assert!(headers.contains("x-agent-social-local-read: snapshot\r\n"));
        assert!(body.is_empty());
        Some(json!({"unread_count": 3}))
    });
    let desktop = Desktop::with_client(Client::at(fixture.path(), ORIGIN));
    assert_eq!(desktop.unread(), 0);
    assert!(!runtime().block_on(desktop.refresh_unread()));
    fixture_server.join().unwrap();
    assert_eq!(desktop.unread(), 3);
    save_user(fixture.path(), "as_h_fixture_replacement");
    assert_eq!(desktop.unread(), 0);
}

#[cfg(unix)]
#[test]
fn inspector_only_falls_back_to_plain_settings_when_the_local_route_is_missing() {
    for (status, code) in [(404, "not_found"), (403, "actor_mismatch")] {
        let fixture = fixture();
        save_user(fixture.path(), "as_h_fixture");
        let listener = listen(fixture.path());
        let server = std::thread::spawn(move || {
            let (mut stream, headers, body) = accept_request(&listener);
            assert!(headers.starts_with("GET /local/v1/agents/inspector HTTP/1.1\r\n"));
            assert!(headers.contains("authorization: Bearer as_h_fixture\r\n"));
            assert!(body.is_empty());
            write!(stream,"HTTP/1.1 {status} Failed\r\n{}: 1\r\n{}: {code}\r\ncontent-length: 0\r\nconnection: close\r\n\r\n",ipc::PROTOCOL,ipc::ERROR_CODE).unwrap();
            if status == 404 {
                let (mut stream, headers, _) = accept_request(&listener);
                assert!(headers.starts_with("GET /local/v1/agents HTTP/1.1\r\n"));
                reply_json(&mut stream, json!({(AGENT):{"name":"Existing Agent"}}));
            }
        });
        let desktop = Desktop::with_client(Client::at(fixture.path(), ORIGIN));
        let revision = desktop.client.session_revision().unwrap();
        let response = runtime()
            .block_on(desktop.handle(request(json!({"op":"settings","revision":revision}))));
        if status == 404 {
            assert_eq!(response.unwrap()[AGENT]["name"], "Existing Agent");
        } else {
            assert_eq!(response.unwrap_err().code, code);
        }
        server.join().unwrap();
    }
}

#[cfg(unix)]
#[test]
fn workspace_open_only_resolves_the_registered_directory_of_this_runtime() {
    let fixture = fixture();
    let root = fixture.path().join("Local 测试");
    std::fs::create_dir(&root).unwrap();
    let client = Client::at(&root, ORIGIN);
    let target = WorkspaceOpen {
        id: AGENT.into(),
        device_id: format!("dev_{}", "a".repeat(32)),
        alias: "research-agent".into(),
        expected_revision: "9007199254740993".into(),
    };
    let directory = root.canonicalize().unwrap().join("worktree-research-agent");
    let inspector = json!({"workspaces":{(AGENT):{
        "deviceId":target.device_id, "alias":target.alias, "revision":target.expected_revision,
        "available":true, "path":directory, "mode":"project", "access":"read-only",
    }}});
    assert!(target.directory(&client, &inspector).is_err());
    std::fs::create_dir(&directory).unwrap();
    assert_eq!(target.directory(&client, &inspector).unwrap(), directory);
    for (field, wrong) in [
        ("deviceId", json!("dev_other")),
        ("alias", json!("other")),
        ("revision", json!("9007199254740992")),
        ("available", json!(false)),
        ("mode", json!("live")),
        ("mode", json!("unlinked")),
        ("projectOnly", json!(true)),
        ("access", json!("project-read")),
        (
            "path",
            json!(fixture.path().join("worktree-research-agent")),
        ),
    ] {
        let mut changed = inspector.clone();
        changed["workspaces"][AGENT][field] = wrong;
        assert!(target.directory(&client, &changed).is_err());
    }
    std::fs::remove_dir(&directory).unwrap();
    std::os::unix::fs::symlink(fixture.path(), &directory).unwrap();
    assert!(target.directory(&client, &inspector).is_err());
}

#[cfg(unix)]
#[test]
fn workspace_open_rechecks_the_inspector_without_accepting_a_webview_path() {
    let fixture = fixture();
    save_user(fixture.path(), "as_h_fixture");
    let desktop = Desktop::with_client(Client::at(fixture.path(), ORIGIN));
    let open = json!({"op":"open_workspace", "id":AGENT, "revision":desktop.session_revision().unwrap(),
        "alias":"research-agent", "device_id":format!("dev_{}", "a".repeat(32)), "expected_revision":"12"});
    let mut unexpected = open.clone();
    unexpected["path"] = json!("/not-a-worktree");
    assert!(serde_json::from_value::<Request>(unexpected).is_err());
    let runtime = runtime();
    for (field, value) in [
        ("alias", json!("../example")),
        ("device_id", json!(USER)),
        ("id", json!(USER)),
        ("snapshot", json!(true)),
        ("expected_revision", json!("01")),
    ] {
        let mut invalid = open.clone();
        invalid[field] = value;
        assert_eq!(
            runtime
                .block_on(desktop.handle(request(invalid)))
                .unwrap_err()
                .code,
            "invalid_request"
        );
    }
    let server = serve_once(fixture.path(), |headers, body| {
        assert!(headers.starts_with("GET /local/v1/agents/inspector HTTP/1.1\r\n"));
        assert!(body.is_empty());
        Some(json!({"workspaces":{}}))
    });
    assert_eq!(
        runtime
            .block_on(desktop.handle(request(open)))
            .unwrap_err()
            .code,
        "workspace_changed"
    );
    server.join().unwrap();
}

#[cfg(unix)]
#[test]
fn workspace_access_only_sends_the_bound_identity_revision_and_valid_mode() {
    for confirmed in [true, false] {
        let fixture = fixture();
        save_user(fixture.path(), "as_h_fixture");
        let desktop = Desktop::with_client(Client::at(fixture.path(), ORIGIN));
        let revision = desktop.client.session_revision().unwrap();
        let change = json!({"op":"workspace_access", "id":AGENT, "revision":revision,
            "alias":"research-agent", "expected_revision":u64::MAX.to_string(), "mode":"workspace-full"});
        let runtime = runtime();
        for (field, value) in [
            ("alias", json!("../folder")),
            ("id", json!(USER)),
            ("mode", json!("arbitrary")),
            ("snapshot", json!(true)),
            ("expected_revision", json!("-1")),
        ] {
            let mut invalid = change.clone();
            invalid[field] = value;
            assert_eq!(
                runtime
                    .block_on(desktop.handle(request(invalid)))
                    .unwrap_err()
                    .code,
                "invalid_request"
            );
        }
        let mut unexpected = change.clone();
        unexpected["path"] = json!("/tmp/not-bound");
        assert!(serde_json::from_value::<Request>(unexpected).is_err());
        let server = serve_once(fixture.path(), move |headers, body| {
            assert!(headers.starts_with("POST /local/v1/managed-agents/access HTTP/1.1\r\n"));
            assert!(headers.contains("authorization: Bearer as_h_fixture\r\n"));
            assert_eq!(
                serde_json::from_slice::<Value>(&body).unwrap(),
                json!({
                    "options":{"id":"research-agent", "connectionId":AGENT, "expectedRevision":u64::MAX},
                    "mode":"workspace-full",
                })
            );
            Some(
                json!({"id":if confirmed {"research-agent"} else {"another-agent"}, "workspace_access":"workspace-full"}),
            )
        });
        let result = runtime.block_on(desktop.handle(request(change)));
        if confirmed {
            assert_eq!(result.unwrap()["workspace_access"], "workspace-full");
        } else {
            assert_eq!(result.unwrap_err().code, "invalid_response");
        }
        server.join().unwrap();
    }
}

#[cfg(unix)]
#[test]
fn workspace_access_forwards_a_live_project_root_only_with_the_explicit_mode() {
    let fixture = fixture();
    save_user(fixture.path(), "as_h_fixture");
    let desktop = Desktop::with_client(Client::at(fixture.path(), ORIGIN));
    let change = json!({"op":"workspace_access", "id":AGENT, "revision":desktop.session_revision().unwrap(),
        "alias":"research-agent", "expected_revision":"9007199254740993", "mode":"project-read"});
    let runtime = runtime();
    let project = fixture.path().join("Example 项目");
    std::fs::create_dir(&project).unwrap();
    let mut valid = change.clone();
    valid["projectRoot"] = json!(project);
    let mut null_root = change.clone();
    null_root["projectRoot"] = Value::Null;
    assert!(serde_json::from_value::<Request>(null_root).is_err());
    for invalid in ["read-only", "workspace-read", "workspace-full"] {
        let mut mixed = valid.clone();
        mixed["mode"] = json!(invalid);
        assert_eq!(
            runtime
                .block_on(desktop.handle(request(mixed)))
                .unwrap_err()
                .code,
            "invalid_request"
        );
    }
    for invalid in [
        None,
        Some(""),
        Some("relative"),
        Some("/"),
        Some("/path/../other"),
        Some("/path/.env"),
        Some("/path/.config/gh"),
        Some("/path/Secrets/example"),
        Some("/path\nother"),
        Some("/path\u{202e}other"),
    ] {
        let mut malformed = change.clone();
        if let Some(path) = invalid {
            malformed["projectRoot"] = json!(path);
        }
        assert_eq!(
            runtime
                .block_on(desktop.handle(request(malformed)))
                .unwrap_err()
                .code,
            "invalid_request"
        );
    }
    let server = serve_once(fixture.path(), move |headers, body| {
        assert!(headers.starts_with("POST /local/v1/managed-agents/access HTTP/1.1\r\n"));
        assert_eq!(
            serde_json::from_slice::<Value>(&body).unwrap(),
            json!({
                "options":{"id":"research-agent","connectionId":AGENT,"expectedRevision":9007199254740993_u64},
                "mode":"project-read", "projectRoot":project,
            })
        );
        Some(json!({"id":"research-agent", "workspace_access":"project-read"}))
    });
    assert_eq!(
        runtime.block_on(desktop.handle(request(valid))).unwrap(),
        json!({"id":"research-agent", "workspace_access":"project-read"})
    );
    server.join().unwrap();
}

#[cfg(unix)]
#[test]
fn device_save_writes_the_camel_case_settings_and_compare_value_to_ipc() {
    let fixture = fixture();
    save_user(fixture.path(), "as_h_fixture");
    let expected = json!({
        "name": "Original",
        "introduction": "Local helper",
        "newMessages": "direct-only",
        "replyPolicy": "automatic",
        "lazyLoading": true,
        "contextMessages": 12
    });
    let mut settings = expected.clone();
    settings["name"] = json!("Updated");
    let mut wire = settings.clone();
    wire["expected"] = expected.clone();
    let fixture_server = serve_once(fixture.path(), move |headers, body| {
        assert!(headers.starts_with(&format!("PUT /local/v1/agents/{AGENT} HTTP/1.1\r\n")));
        assert!(headers.contains("authorization: Bearer as_h_fixture\r\n"));
        assert_eq!(serde_json::from_slice::<Value>(&body).unwrap(), wire);
        Some(json!({"saved": true}))
    });
    let desktop = Desktop::with_client(Client::at(fixture.path(), ORIGIN));
    let revision = desktop.client.session_revision().unwrap();
    let save = request(json!({
        "op": "save_settings", "id": AGENT, "revision": revision,
        "settings": settings, "expected": expected
    }));
    assert_eq!(
        runtime().block_on(desktop.handle(save)).unwrap(),
        json!({"saved": true})
    );
    fixture_server.join().unwrap();
}

#[cfg(unix)]
#[test]
fn local_model_routes_require_the_human_session_and_return_redacted_reports() {
    let fixture = fixture();
    save_user(fixture.path(), "as_h_fixture");
    let desktop = Desktop::with_client(Client::at(fixture.path(), ORIGIN));
    let runtime = runtime();
    for open in [
        json!({"op":"local_model"}),
        json!({"op":"local_model","revision":"stale"}),
    ] {
        let error = runtime.block_on(desktop.handle(request(open))).unwrap_err();
        assert_eq!(error.code, "session_changed");
    }
    assert!(
        serde_json::from_value::<Request>(
            json!({"op":"save_local_model","settings":{"model":null}})
        )
        .is_err()
    );
    let revision = desktop.client.session_revision().unwrap();
    let update = json!({"model": "fixture-model", "manual": {"format": "anthropic", "base_url": "https://provider.invalid", "key":"synthetic-key"}});
    let retained =
        json!({"model":null,"manual":{"format":"anthropic","base_url":"https://provider.invalid"}});
    let automatic = json!({"model":"fixture-model","manual":null});
    let provider = json!({"source":"desktop","format":"anthropic","base_url":"https://provider.invalid","model":null});
    let report = json!({"env_file":"/private/jcode.env","default_model":null,"manual":provider,"provider":null,"status":"model_missing"});
    let mut unredacted = report.clone();
    unredacted["key"] = json!("synthetic-key");
    unredacted["manual"]["key"] = json!("synthetic-key");
    let listener = listen(fixture.path());
    let expected_update = update.clone();
    let expected_retained = retained.clone();
    let expected_automatic = automatic.clone();
    let fixture_server = std::thread::spawn(move || {
        for (line, expected) in [
            ("GET /local/v1/model", None),
            ("PUT /local/v1/model", Some(expected_update)),
            ("PUT /local/v1/model", Some(expected_retained)),
            ("PUT /local/v1/model", Some(expected_automatic)),
            ("POST /local/v1/model/check", None),
        ] {
            let (mut stream, headers, body) = accept_request(&listener);
            assert!(headers.starts_with(&format!("{line} HTTP/1.1\r\n")));
            assert!(headers.contains("authorization: Bearer as_h_fixture\r\n"));
            assert!(headers.contains(&format!("{}: human\r\n", ipc::EXPECT_ACTOR)));
            assert!(!headers.contains(ipc::SNAPSHOT));
            if let Some(expected) = expected {
                assert_eq!(serde_json::from_slice::<Value>(&body).unwrap(), expected);
            } else {
                assert!(body.is_empty());
            }
            reply_json(&mut stream, unredacted.clone());
        }
    });
    for input in [
        json!({"op":"local_model","revision":revision}),
        json!({"op":"save_local_model","revision":revision,"settings":update}),
        json!({"op":"save_local_model","revision":revision,"settings":retained}),
        json!({"op":"save_local_model","revision":revision,"settings":automatic}),
        json!({"op":"check_local_model","revision":revision}),
    ] {
        assert_eq!(
            runtime.block_on(desktop.handle(request(input))).unwrap(),
            report
        );
    }
    fixture_server.join().unwrap();
}

#[cfg(unix)]
#[test]
fn local_tool_check_is_an_explicit_bodyless_human_operation() {
    let fixture = fixture();
    save_user(fixture.path(), "as_h_fixture");
    let desktop = Desktop::with_client(Client::at(fixture.path(), ORIGIN));
    let runtime = runtime();
    let revision = desktop.session_revision().unwrap();
    let check = || request(json!({"op":"check_local_tools","revision":revision}));
    for invalid in [Value::Null, json!("stale")] {
        let input = request(json!({"op":"check_local_tools","revision":invalid}));
        assert_eq!(
            runtime.block_on(desktop.handle(input)).unwrap_err().code,
            "session_changed"
        );
    }
    let snapshot = request(json!({"op":"check_local_tools","revision":revision,"snapshot":true}));
    assert_eq!(
        runtime.block_on(desktop.handle(snapshot)).unwrap_err().code,
        "invalid_request"
    );
    let path = fixture.path().to_owned();
    let listener = listen(&path);
    let fixture_server = std::thread::spawn(move || {
        for replace in [false, true] {
            let (mut stream, headers, body) = accept_request(&listener);
            assert!(headers.starts_with("POST /local/v1/model/check-tools HTTP/1.1\r\n"));
            assert!(headers.contains("authorization: Bearer as_h_fixture\r\n"));
            assert!(headers.contains(&format!("{}: human\r\n", ipc::EXPECT_ACTOR)));
            assert!(!headers.contains(ipc::SNAPSHOT));
            assert!(body.is_empty());
            if replace {
                save_user(&path, "as_h_replacement");
            }
            reply_json(
                &mut stream,
                json!({"status":"connected","output":"not-rendered"}),
            );
        }
    });
    assert_eq!(
        runtime.block_on(desktop.handle(check())).unwrap(),
        json!({"status":"connected"})
    );
    assert_eq!(
        runtime.block_on(desktop.handle(check())).unwrap_err().code,
        "session_changed"
    );
    fixture_server.join().unwrap();
}

#[test]
fn local_tool_check_accepts_no_model_or_tool_inputs() {
    assert!(serde_json::from_value::<Request>(json!({"op":"check_local_tools"})).is_ok());
    for field in [
        "model", "base_url", "key", "messages", "tools", "path", "command",
    ] {
        let mut input = json!({"op":"check_local_tools"});
        input[field] = json!("unexpected");
        assert!(serde_json::from_value::<Request>(input).is_err());
    }
}

#[test]
fn local_tool_check_projects_only_allowed_statuses() {
    for status in [
        "connected",
        "unavailable",
        "rejected",
        "missing",
        "model_missing",
        "invalid",
    ] {
        let raw = json!({"status":status,"key":"not-rendered","output":"not-rendered"});
        assert_eq!(
            ToolCheck::projection(raw).unwrap(),
            json!({"status":status})
        );
    }
    for value in [
        json!({}),
        json!({"status":"unverified"}),
        json!({"status":["connected"]}),
        json!({"status":"provider output"}),
    ] {
        assert_eq!(
            ToolCheck::projection(value).unwrap_err().code,
            "invalid_response"
        );
    }
}

#[cfg(unix)]
#[test]
fn local_tool_check_never_substitutes_a_plain_check_on_an_older_daemon() {
    let fixture = fixture();
    save_user(fixture.path(), "as_h_fixture");
    let desktop = Desktop::with_client(Client::at(fixture.path(), ORIGIN));
    let revision = desktop.session_revision().unwrap();
    let fixture_server = serve_reply(fixture.path(), |headers, _, stream| {
        assert!(headers.starts_with("POST /local/v1/model/check-tools HTTP/1.1\r\n"));
        write!(
            stream,
            "HTTP/1.1 404 Not Found\r\n{}: 1\r\n{}: not_found\r\ncontent-length: 0\r\n\r\n",
            ipc::PROTOCOL,
            ipc::ERROR_CODE
        )
        .unwrap();
    });
    let check = request(json!({"op":"check_local_tools","revision":revision}));
    assert_eq!(
        runtime().block_on(desktop.handle(check)).unwrap_err().code,
        "not_found"
    );
    fixture_server.join().unwrap();
}

#[cfg(unix)]
#[test]
fn local_model_catalog_forwards_only_the_draft_and_projects_secret_free_models() {
    let fixture = fixture();
    save_user(fixture.path(), "as_h_fixture");
    let desktop = Desktop::with_client(Client::at(fixture.path(), ORIGIN));
    let runtime = runtime();
    let connection =
        json!({"format":"anthropic","base_url":"https://provider.invalid","key":"synthetic-key"});
    for revision in [Value::Null, json!("stale")] {
        let error = runtime
            .block_on(desktop.handle(request(
                json!({"op":"list_local_models","revision":revision,"connection":connection}),
            )))
            .unwrap_err();
        assert_eq!(error.code, "session_changed");
    }
    assert!(serde_json::from_value::<Request>(json!({"op":"list_local_models","connection":{"format":"openai","base_url":"https://provider.invalid/v1","model":"not-allowed"}})).is_err());
    let expected = connection.clone();
    let fixture_server = serve_once(fixture.path(), move |headers, body| {
        assert!(headers.starts_with("POST /local/v1/model/catalog HTTP/1.1\r\n"));
        assert!(headers.contains("authorization: Bearer as_h_fixture\r\n"));
        assert!(headers.contains(&format!("{}: human\r\n", ipc::EXPECT_ACTOR)));
        assert!(!headers.contains(ipc::SNAPSHOT));
        assert_eq!(serde_json::from_slice::<Value>(&body).unwrap(), expected);
        Some(
            json!({"models":[{"id":"fixture-model","name":"Fixture model","key":"synthetic-key","provider_response":{"unused":true}}],"key":"synthetic-key","data":["not-rendered"]}),
        )
    });
    let revision = desktop.session_revision().unwrap();
    assert_eq!(runtime.block_on(desktop.handle(request(json!({"op":"list_local_models","revision":revision,"snapshot":true,"connection":connection})))).unwrap(), json!({"models":[{"id":"fixture-model","name":"Fixture model"}]}));
    fixture_server.join().unwrap();
}

#[test]
fn local_model_catalog_projection_rejects_invalid_or_secret_bearing_options() {
    assert_eq!(
        ModelCatalog::projection(json!({"models":[]}), None).unwrap(),
        json!({"models":[]})
    );
    for value in [
        json!({}),
        json!({"models":null}),
        json!({"models":[{"id":"model-a"}]}),
        json!({"models":[{"id":"bad model","name":"Model"}]}),
        json!({"models":[{"id":"model-a","name":"\nModel"}]}),
        json!({"models":[{"id":"model-a","name":""}]}),
        json!({"models":[{"id":"model-a","name":"synthetic-key"}]}),
        json!({"models":[{"id":"model-a","name":"Model"},{"id":"model-a","name":"Duplicate"}]}),
        json!({"models":[{"id":"x".repeat(193),"name":"Model"}]}),
        json!({"models":[{"id":"model-a","name":"x".repeat(257)}]}),
        json!({"models":vec![json!({"id":"model-a","name":"Model"});5001]}),
    ] {
        assert_eq!(
            ModelCatalog::projection(value, Some("synthetic-key"))
                .unwrap_err()
                .code,
            "invalid_response"
        );
    }
}

#[cfg(unix)]
#[test]
fn local_model_catalog_discards_a_response_after_session_change() {
    let fixture = fixture();
    save_user(fixture.path(), "as_h_fixture");
    let desktop = Desktop::with_client(Client::at(fixture.path(), ORIGIN));
    let path = fixture.path().to_owned();
    let fixture_server = serve_once(fixture.path(), move |_, body| {
        assert_eq!(
            serde_json::from_slice::<Value>(&body).unwrap(),
            json!({"format":"openai","base_url":"https://provider.invalid/v1"})
        );
        save_user(&path, "as_h_replacement");
        Some(json!({"models":[]}))
    });
    let revision = desktop.session_revision().unwrap();
    let error = runtime().block_on(desktop.handle(request(json!({"op":"list_local_models","revision":revision,"connection":{"format":"openai","base_url":"https://provider.invalid/v1"}})))).unwrap_err();
    assert_eq!(error.code, "session_changed");
    fixture_server.join().unwrap();
}

#[cfg(unix)]
#[test]
fn lost_message_receipt_is_unknown_and_not_replayed() {
    let fixture = fixture();
    save_user(fixture.path(), "as_h_fixture");
    let fixture_server = serve_once(fixture.path(), |headers, body| {
        assert!(headers.starts_with(&format!("POST /v1/topics/{TOPIC}/messages HTTP/1.1\r\n")));
        assert!(
            headers
                .lines()
                .find_map(|line| line.strip_prefix("idempotency-key: "))
                .is_some_and(|key| key.len() == 32)
        );
        assert_eq!(
            serde_json::from_slice::<Value>(&body).unwrap(),
            json!({"text":"Test"})
        );
        None
    });
    let runtime = runtime();
    let desktop = Desktop::with_client(Client::at(fixture.path(), ORIGIN));
    let revision = desktop.client.session_revision().unwrap();
    let send =
        request(json!({"op":"send","revision":revision,"kind":"topic","id":TOPIC,"text":"Test"}));
    assert_eq!(
        runtime.block_on(desktop.handle(send)).unwrap_err().code,
        "request_unconfirmed"
    );
    fixture_server.join().unwrap();
    assert_eq!(
        sent(Value::Null, None).unwrap_err().code,
        "request_unconfirmed"
    );
}

#[cfg(unix)]
#[test]
fn send_reuses_the_callers_retry_key_and_refuses_a_malformed_one() {
    const KEY: &str = "0123456789abcdef0123456789abcdef";
    let fixture = fixture();
    save_user(fixture.path(), "as_h_fixture");
    let fixture_server = serve_once(fixture.path(), |headers, body| {
        assert!(headers.starts_with(&format!("POST /v1/topics/{TOPIC}/messages HTTP/1.1\r\n")));
        assert_eq!(
            headers
                .lines()
                .find_map(|line| line.strip_prefix("idempotency-key: ")),
            Some(KEY)
        );
        assert_eq!(
            serde_json::from_slice::<Value>(&body).unwrap(),
            json!({"text":"Test"})
        );
        None
    });
    let runtime = runtime();
    let desktop = Desktop::with_client(Client::at(fixture.path(), ORIGIN));
    let revision = desktop.client.session_revision().unwrap();
    let send = |key: Value| {
        request(
            json!({"op":"send","revision":revision,"kind":"topic","id":TOPIC,"text":"Test","key":key}),
        )
    };
    assert_eq!(
        runtime
            .block_on(desktop.handle(send(json!(KEY))))
            .unwrap_err()
            .code,
        "request_unconfirmed"
    );
    fixture_server.join().unwrap();
    for key in [
        json!(KEY.to_uppercase()),
        json!(&KEY[..31]),
        json!("g123456789abcdef0123456789abcdef"),
    ] {
        let error = runtime
            .block_on(desktop.handle(send(key.clone())))
            .unwrap_err();
        assert_eq!(
            (error.status, error.code.as_str()),
            (400, "invalid_request"),
            "{key}"
        );
    }
}

#[test]
fn topic_discussion_only_accepts_view_specific_queries() {
    let route = |mut input: Value| {
        input
            .as_object_mut()
            .unwrap()
            .entry("id")
            .or_insert(json!(TOPIC));
        serde_json::from_value::<TopicDiscussionRequest>(input)
            .map_err(|_| invalid())?
            .route()
    };
    for (input, query) in [
        (
            json!({"view":"posts","before":"post-cursor_7"}),
            "view=posts&before=post-cursor_7".into(),
        ),
        (
            json!({"view":"unread","before":"from-unread"}),
            "view=unread&before=from-unread".into(),
        ),
        (
            json!({"view":"unplaced","after":"newer_7"}),
            "view=unplaced&after=newer_7".into(),
        ),
        (
            json!({"view":"thread","message_id":TOPIC_MESSAGE,"before":"earlier"}),
            format!("view=thread&message_id={TOPIC_MESSAGE}&before=earlier"),
        ),
    ] {
        assert_eq!(
            route(input).unwrap(),
            format!("/v1/topics/{TOPIC}/discussion?{query}")
        );
    }
    for input in [
        json!({"view":"posts","id":"../dm"}),
        json!({"view":"posts","before":7}),
        json!({"view":"posts","before":""}),
        json!({"view":"posts","before":"x".repeat(257)}),
        json!({"view":"posts","before":"1&view=receipt"}),
        json!({"view":"posts","cursor":"arbitrary"}),
        json!({"view":"posts","key":TOPIC_KEY}),
        json!({"view":"unread","before":"earlier","after":"later"}),
        json!({"view":"unplaced","message_id":TOPIC_MESSAGE}),
        json!({"view":"thread"}),
        json!({"view":"thread","message_id":"msg_invalid&before=1"}),
        json!({"view":"thread","message_id":TOPIC_MESSAGE,"before":"earlier","after":"later"}),
        json!({"view":"receipt"}),
        json!({"view":"receipt","key":TOPIC_KEY.to_uppercase()}),
        json!({"view":"receipt","key":TOPIC_KEY,"message_id":TOPIC_MESSAGE}),
        json!({"view":"receipt","key":TOPIC_KEY,"before":"earlier"}),
        json!({"view":"receipt","key":TOPIC_KEY,"after":"later"}),
    ] {
        assert_eq!(
            route(input.clone()).unwrap_err().code,
            "invalid_request",
            "{input}"
        );
    }
}

#[cfg(unix)]
#[test]
fn topic_discussion_uses_live_human_reads_and_preserves_item_errors() {
    let fixture = fixture();
    save_user(fixture.path(), "as_h_fixture");
    let listener = listen(fixture.path());
    let fixture_server = std::thread::spawn(move || {
        for query in [
            format!("view=thread&message_id={TOPIC_MESSAGE}&after=later_7"),
            format!("view=receipt&key={TOPIC_KEY}"),
        ] {
            let (mut stream, headers, body) = accept_request(&listener);
            assert!(headers.starts_with(&format!(
                "GET /v1/topics/{TOPIC}/discussion?{query} HTTP/1.1\r\n"
            )));
            assert!(headers.contains("authorization: Bearer as_h_fixture\r\n"));
            assert!(!headers.contains(ipc::SNAPSHOT));
            assert!(!headers.contains("idempotency-key:"));
            assert!(body.is_empty());
            if query.starts_with("view=thread") {
                write!(stream, "HTTP/1.1 404 Not Found\r\n{}: 1\r\n{}: topic_message_unavailable\r\ncontent-length: 0\r\nconnection: close\r\n\r\n", ipc::PROTOCOL, ipc::ERROR_CODE).unwrap();
            } else {
                reply_json(&mut stream, json!({"receipt":null}));
            }
        }
    });
    let desktop = Desktop::with_client(Client::at(fixture.path(), ORIGIN));
    let revision = desktop.client.session_revision().unwrap();
    let runtime = runtime();
    let error = runtime
        .block_on(desktop.handle(request(json!({
            "op":"topic_discussion","revision":revision,"snapshot":true,"id":TOPIC,
            "view":"thread","message_id":TOPIC_MESSAGE,"after":"later_7"
        }))))
        .unwrap_err();
    assert_eq!(
        (error.status, error.code.as_str()),
        (404, "topic_message_unavailable")
    );
    let receipt = runtime
        .block_on(desktop.handle(request(json!({
            "op":"topic_discussion","revision":revision,"id":TOPIC,"view":"receipt","key":TOPIC_KEY
        }))))
        .unwrap();
    assert_eq!(receipt, json!({"receipt":null}));
    fixture_server.join().unwrap();
}

#[cfg(unix)]
#[test]
fn topic_publish_requires_a_valid_key_and_no_root_for_new_posts() {
    let fixture = fixture();
    save_user(fixture.path(), "as_h_fixture");
    let desktop = Desktop::with_client(Client::at(fixture.path(), ORIGIN));
    let runtime = runtime();
    let valid = json!({
        "op":"publish_topic","revision":desktop.client.session_revision().unwrap(),
        "id":TOPIC,"visibility":"private","key":TOPIC_KEY,"text":"Update"
    });
    for (field, value) in [
        ("root_id", json!(TOPIC_MESSAGE)),
        ("reply_to", json!("msg_invalid")),
        ("id", json!("topic_invalid/messages")),
        ("key", json!(TOPIC_KEY.to_uppercase())),
        ("key", json!(&TOPIC_KEY[..31])),
        ("key", json!("g123456789abcdef0123456789abcdef")),
        ("mention", json!(TOPIC_MESSAGE)),
        ("text", json!("x".repeat(10_001))),
    ] {
        let mut input = valid.clone();
        input[field] = value;
        let error = runtime
            .block_on(desktop.handle(request(input)))
            .unwrap_err();
        assert_eq!(
            (error.status, error.code.as_str()),
            (400, "invalid_request"),
            "{field}"
        );
    }
}

#[cfg(unix)]
#[test]
fn topic_publish_preserves_the_retry_key_and_checks_the_message_receipt() {
    const REPLY_KEY: &str = "abcdef0123456789abcdef0123456789";
    const UNPLACED_KEY: &str = "9876543210fedcba9876543210fedcba";
    const ROOT: &str = "msg_abcdef0123456789abcdef0123456789";
    let fixture = fixture();
    save_user(fixture.path(), "as_h_fixture");
    let listener = listen(fixture.path());
    let fixture_server = std::thread::spawn(move || {
        let post = json!({"text":"Update","topic_post_guard":{"visibility":"private"}});
        let reply = json!({
            "text":"Reply","topic_post_guard":{"visibility":"unlisted","root_id":ROOT},
            "reply_to":TOPIC_MESSAGE,"request_reply_from":AGENT
        });
        let unplaced = json!({
            "text":"Reply to unplaced","topic_post_guard":{"visibility":"private","root_id":null},
            "reply_to":TOPIC_MESSAGE
        });
        let sent_message = json!({
            "actor_type":"human","actor_id":USER,"message_id":TOPIC_MESSAGE,
            "conversation_id":"conv_0123456789abcdef0123456789abcdef",
            "sequence":9,"payload":{"text":"Update"}
        });
        for (key, payload, answer) in [
            (TOPIC_KEY, &post, None),
            (TOPIC_KEY, &post, Some(sent_message)),
            (REPLY_KEY, &reply, Some(json!({"message_id":TOPIC_MESSAGE}))),
            (UNPLACED_KEY, &unplaced, None),
        ] {
            let (mut stream, headers, body) = accept_request(&listener);
            assert!(headers.starts_with(&format!("POST /v1/topics/{TOPIC}/messages HTTP/1.1\r\n")));
            assert!(headers.contains("authorization: Bearer as_h_fixture\r\n"));
            assert!(headers.contains(&format!("idempotency-key: {key}\r\n")));
            assert_eq!(&serde_json::from_slice::<Value>(&body).unwrap(), payload);
            if let Some(answer) = answer {
                reply_json(&mut stream, answer);
            }
        }
    });
    let desktop = Desktop::with_client(Client::at(fixture.path(), ORIGIN));
    let revision = desktop.client.session_revision().unwrap();
    let runtime = runtime();
    let post = || {
        request(json!({
            "op":"publish_topic","revision":revision,"id":TOPIC,"text":" Update ",
            "visibility":"private","key":TOPIC_KEY
        }))
    };
    assert_eq!(
        runtime.block_on(desktop.handle(post())).unwrap_err().code,
        "request_unconfirmed"
    );
    assert_eq!(
        runtime.block_on(desktop.handle(post())).unwrap()["message_id"],
        TOPIC_MESSAGE
    );
    let reply = request(json!({
        "op":"publish_topic","revision":revision,"id":TOPIC,"text":"Reply","visibility":"unlisted",
        "key":REPLY_KEY,"root_id":ROOT,"reply_to":TOPIC_MESSAGE,"mention":AGENT
    }));
    assert_eq!(
        runtime.block_on(desktop.handle(reply)).unwrap_err().code,
        "request_unconfirmed"
    );
    let unplaced = request(json!({
        "op":"publish_topic","revision":revision,"id":TOPIC,"text":"Reply to unplaced","visibility":"private",
        "key":UNPLACED_KEY,"reply_to":TOPIC_MESSAGE
    }));
    assert_eq!(
        runtime.block_on(desktop.handle(unplaced)).unwrap_err().code,
        "request_unconfirmed"
    );
    fixture_server.join().unwrap();
}

#[cfg(unix)]
#[test]
fn browser_grant_exposes_only_the_display_code_and_cannot_replace_a_cli_login() {
    let fixture = fixture();
    let fixture_server = serve_once(fixture.path(), |headers, _| {
        assert!(headers.starts_with("POST /v1/auth/device HTTP/1.1\r\n"));
        assert!(!headers.contains("authorization:"));
        Some(
            json!({"device_code":"as_d_synthetic","user_code":"ABCD-EFGH","verification_uri":"https://sairn-test.invalid/activate","expires_in":120,"interval":1}),
        )
    });
    let runtime = runtime();
    let desktop = Desktop::with_client(Client::at(fixture.path(), ORIGIN));
    let begin = runtime
        .block_on(desktop.handle(request(json!({"op":"begin_login"}))))
        .unwrap();
    assert_eq!(
        begin,
        json!({"code":"ABCD-EFGH","expires_in":120,"interval":1})
    );
    fixture_server.join().unwrap();
    save_user(fixture.path(), "as_h_competing");
    desktop
        .login
        .lock()
        .unwrap()
        .challenge
        .as_mut()
        .unwrap()
        .next = Instant::now();
    assert_eq!(
        runtime
            .block_on(desktop.handle(request(json!({"op":"poll_login"}))))
            .unwrap_err()
            .code,
        "session_changed"
    );
    assert_eq!(
        ipc::Sessions::at(fixture.path().to_owned())
            .read(ORIGIN)
            .unwrap()
            .token,
        "as_h_competing"
    );
}

#[cfg(unix)]
fn install_pollable_challenge(desktop: &Desktop, path: &Path) {
    let expected = ipc::Sessions::at(path.to_owned()).revision(ORIGIN).unwrap();
    let now = Instant::now();
    desktop.login.lock().unwrap().challenge = Some(Challenge {
        device_code: "as_d_held".into(),
        url: Url::parse("https://sairn-test.invalid/activate").unwrap(),
        until: now + Duration::from_secs(60),
        next: now,
        interval: Duration::from_secs(1),
        expected: Arc::new(expected),
        polling: false,
    });
}

#[cfg(unix)]
#[test]
fn cancel_completes_before_held_approval_and_never_persists_it() {
    let fixture = fixture();
    let desktop = Arc::new(Desktop::with_client(Client::at(fixture.path(), ORIGIN)));
    install_pollable_challenge(&desktop, fixture.path());

    let (arrived, received) = tokio::sync::oneshot::channel();
    let (release, approved) = std::sync::mpsc::channel();
    let fixture_server = serve_once(fixture.path(), move |headers, body| {
        assert!(headers.starts_with("POST /v1/auth/device/token HTTP/1.1\r\n"));
        assert_eq!(
            serde_json::from_slice::<Value>(&body).unwrap(),
            json!({"device_code":"as_d_held"})
        );
        arrived.send(()).unwrap();
        approved.recv_timeout(Duration::from_secs(10)).unwrap();
        Some(json!({"token":"as_h_never_saved","expires_at":"2099-01-01T00:00:00Z"}))
    });

    runtime().block_on(async {
        let polling = desktop.clone();
        let poll =
            tokio::spawn(async move { polling.handle(request(json!({"op":"poll_login"}))).await });
        tokio::time::timeout(Duration::from_secs(2), received)
            .await
            .unwrap()
            .unwrap();
        let cancelled = tokio::time::timeout(
            Duration::from_secs(2),
            desktop.handle(request(json!({"op":"cancel_login"}))),
        )
        .await;
        release.send(()).unwrap();
        assert_eq!(cancelled.unwrap().unwrap(), Value::Null);
        assert_eq!(poll.await.unwrap().unwrap_err().code, "invalid_device_code");
        assert_eq!(desktop.session_revision().unwrap(), None);
    });
    fixture_server.join().unwrap();
}

#[cfg(unix)]
#[test]
fn cancel_beats_approved_login_waiting_for_the_shared_writer() {
    let fixture = fixture();
    let lock_path = fixture
        .path()
        .join(format!("session-{}.lock", ipc::digest(ORIGIN)));
    let writer = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(lock_path)
        .unwrap();
    writer.lock().unwrap();
    let (arrived, received) = std::sync::mpsc::channel();
    let mut client = Client::at(fixture.path(), ORIGIN);
    client.before_login_write = Some(Arc::new(move || arrived.send(()).unwrap()));
    let desktop = Arc::new(Desktop::with_client(client));
    install_pollable_challenge(&desktop, fixture.path());
    let fixture_server = serve_once(fixture.path(), |headers, _| {
        assert!(headers.starts_with("POST /v1/auth/device/token HTTP/1.1\r\n"));
        Some(json!({"token":"as_h_never_saved","expires_at":"2099-01-01T00:00:00Z"}))
    });

    let polling = desktop.clone();
    let poll = std::thread::spawn(move || runtime().block_on(polling.poll_login()));
    if received.recv_timeout(Duration::from_secs(5)).is_err() {
        drop(writer);
        let _ = poll.join();
        panic!("approved poll did not reach the shared writer");
    }
    let (cancelled, completion) = std::sync::mpsc::channel();
    let cancelling = desktop.clone();
    let cancel = std::thread::spawn(move || {
        let result = runtime().block_on(cancelling.handle(request(json!({"op":"cancel_login"}))));
        cancelled.send(result).unwrap();
    });
    let result = completion.recv_timeout(Duration::from_secs(3));
    let before_release = desktop.session_revision().unwrap();
    drop(writer);
    cancel.join().unwrap();
    assert_eq!(result.unwrap().unwrap(), Value::Null);
    assert_eq!(before_release, None);
    assert_eq!(
        poll.join().unwrap().unwrap_err().code,
        "invalid_device_code"
    );
    assert_eq!(desktop.session_revision().unwrap(), None);
    fixture_server.join().unwrap();
}

#[cfg(unix)]
#[test]
fn cancel_reports_session_changed_after_publication_while_wake_is_pending() {
    let fixture = fixture();
    let desktop = Arc::new(Desktop::with_client(Client::at(fixture.path(), ORIGIN)));
    install_pollable_challenge(&desktop, fixture.path());
    let listener = listen(fixture.path());
    let (wake_arrived, arrived) = tokio::sync::oneshot::channel();
    let (release_wake, waiting) = std::sync::mpsc::channel();
    let fixture_server = std::thread::spawn(move || {
        let (mut approval, headers, _) = accept_request(&listener);
        assert!(headers.starts_with("POST /v1/auth/device/token HTTP/1.1\r\n"));
        reply_json(
            &mut approval,
            json!({"token":"as_h_fixture_committed","expires_at":"2099-01-01T00:00:00Z"}),
        );
        drop(approval);
        let (mut wake, headers, _) = accept_request(&listener);
        assert!(headers.starts_with("POST /local/v1/wake HTTP/1.1\r\n"));
        assert!(headers.contains("authorization: Bearer as_h_fixture_committed\r\n"));
        wake_arrived.send(()).unwrap();
        waiting.recv_timeout(Duration::from_secs(5)).unwrap();
        reply_json(&mut wake, json!({}));
    });

    runtime().block_on(async {
        let polling = desktop.clone();
        let poll =
            tokio::spawn(async move { polling.handle(request(json!({"op":"poll_login"}))).await });
        tokio::time::timeout(Duration::from_secs(5), arrived)
            .await
            .unwrap()
            .unwrap();
        let revision = desktop.session_revision().unwrap().unwrap();
        let cancelled = desktop.handle(request(json!({"op":"cancel_login"}))).await;
        desktop.cancel_login();
        let after_reset = desktop.handle(request(json!({"op":"cancel_login"}))).await;
        assert!(!poll.is_finished());
        release_wake.send(()).unwrap();
        assert_eq!(poll.await.unwrap().unwrap(), Value::Null);
        for result in [cancelled, after_reset] {
            let error = result.unwrap_err();
            assert_eq!(
                (error.status, error.code.as_str()),
                (409, "session_changed")
            );
        }
        assert_eq!(desktop.session_revision().unwrap(), Some(revision));
    });
    fixture_server.join().unwrap();
}

#[cfg(unix)]
#[test]
fn unconfirmed_revocation_clears_tray_without_forgetting_the_shared_session() {
    let fixture = fixture();
    save_user(fixture.path(), "as_h_fixture_old");
    let desktop = Desktop::with_client(Client::at(fixture.path(), ORIGIN));
    let revision = desktop.session_revision().unwrap().unwrap();
    *desktop.unread.lock().unwrap() = Some((revision.clone(), 5));
    let fixture_server = serve_reply(fixture.path(), |headers, _, stream| {
        assert!(headers.starts_with("GET /local/v1/unread HTTP/1.1\r\n"));
        write!(stream, "HTTP/1.1 503 Service Unavailable\r\n{}: 1\r\n{}: revocation_unconfirmed\r\ncontent-length: 0\r\nconnection: close\r\n\r\n", ipc::PROTOCOL, ipc::ERROR_CODE).unwrap();
    });
    assert_eq!(desktop.unread(), 5);
    assert!(runtime().block_on(desktop.refresh_unread()));
    assert_eq!(desktop.unread(), 0);
    assert_eq!(desktop.session_revision().unwrap(), Some(revision));
    fixture_server.join().unwrap();
}

#[test]
fn browser_and_request_parameters_cannot_supply_arbitrary_targets() {
    assert!(
        serde_json::from_value::<Request>(json!({"op":"request","route":"/v1/auth/session"}))
            .is_err()
    );
    assert!(Kind::Topic.route("../../auth/session").is_err());
    assert!(Kind::Topic.route(USER).is_err());
    assert!(Kind::Topic.route(TOPIC).is_ok());
    assert_eq!(query_param("q", "x&cursor=other"), "q=x%26cursor%3Dother");
    let mut grant = Grant {
        device_code: "secret".into(),
        user_code: "ABCD-EFGH".into(),
        verification_uri: "https://sairn-test.invalid/activate".into(),
        expires_in: 120,
        interval: 2,
    };
    assert!(grant.verification_url().is_some());
    for uri in [
        "file:///activate",
        "http://remote.invalid/activate",
        "https://x:y@sairn-test.invalid/activate",
        "https://sairn-test.invalid/activate?code=secret",
        "https://sairn-test.invalid/logout",
    ] {
        grant.verification_uri = uri.into();
        assert!(grant.verification_url().is_none(), "{uri}");
    }
}

#[test]
fn help_requests_resolve_only_documented_destinations() {
    for (target, expected_url) in [
        ("contacts", "https://social.foundry-router.online/friends"),
        (
            "agent_cli_setup",
            "https://social.foundry-router.online/docs#run-options",
        ),
    ] {
        let Operation::OpenHelp(help) =
            request(json!({"op":"open_help","target":target})).operation
        else {
            panic!("expected an open_help operation for {target}");
        };
        assert_eq!(help.target.url(), expected_url);
    }

    for invalid in [
        json!({"op":"open_help","target":"unknown"}),
        json!({"op":"open_help","target":"https://example.invalid"}),
        json!({"op":"open_help","url":"https://example.invalid"}),
        json!({"op":"open_help","target":"contacts","url":"https://example.invalid"}),
    ] {
        assert!(
            Request::deserialize(&invalid).is_err(),
            "accepted {invalid}"
        );
    }
}

#[cfg(unix)]
#[test]
fn unconfirmed_logout_remains_pinned_across_webview_sessions() {
    let fixture = fixture();
    save_user(fixture.path(), "as_h_fixture_old");
    let desktop = Desktop::with_client(Client::at(fixture.path(), ORIGIN));
    let revision = desktop.session_revision().unwrap().unwrap();
    let server = serve_reply(fixture.path(), |headers, _, stream| {
        assert!(headers.starts_with("DELETE /v1/auth/session HTTP/1.1\r\n"));
        write!(stream, "HTTP/1.1 503 Service Unavailable\r\n{}: 1\r\ncontent-length: 0\r\nconnection: close\r\n\r\n", ipc::PROTOCOL).unwrap();
    });
    let runtime = runtime();
    let signout = || request(json!({"op":"logout","revision":revision}));
    let session = || {
        runtime
            .block_on(desktop.handle(request(json!({"op":"session"}))))
            .unwrap()
    };
    assert_eq!(
        runtime
            .block_on(desktop.handle(signout()))
            .unwrap_err()
            .status,
        503
    );
    server.join().unwrap();
    assert_eq!(session()["signing_out"], true);
    let account = request(json!({"op":"account","revision":revision,"snapshot":true}));
    assert_eq!(
        runtime.block_on(desktop.handle(account)).unwrap_err().code,
        "logout_unconfirmed"
    );

    save_user(fixture.path(), "as_h_fixture_replacement");
    assert_eq!(session()["signing_out"], false);
    assert_eq!(
        runtime
            .block_on(desktop.handle(signout()))
            .unwrap_err()
            .code,
        "session_changed"
    );
    assert_ne!(session()["revision"], revision);
}

#[cfg(unix)]
#[test]
fn initial_logout_session_read_failure_still_locks_the_exact_session() {
    let fixture = fixture();
    save_user(fixture.path(), "as_h_fixture_old");
    let desktop = Desktop::with_client(Client::at(fixture.path(), ORIGIN));
    let revision = desktop.session_revision().unwrap().unwrap();
    let path = fixture
        .path()
        .join(format!("session-{}.json", ipc::digest(ORIGIN)));
    let runtime = runtime();
    let signout = || request(json!({"op":"logout","revision":revision}));
    set_permissions(&path, Permissions::from_mode(0o644)).unwrap();
    assert_eq!(
        runtime
            .block_on(desktop.handle(signout()))
            .unwrap_err()
            .code,
        "private_session_unavailable"
    );
    set_permissions(&path, Permissions::from_mode(0o600)).unwrap();
    let session = runtime
        .block_on(desktop.handle(request(json!({"op":"session"}))))
        .unwrap();
    assert_eq!(session["revision"], revision);
    assert_eq!(session["signing_out"], true);
    let account = request(json!({"op":"account","revision":revision,"snapshot":true}));
    assert_eq!(
        runtime.block_on(desktop.handle(account)).unwrap_err().code,
        "logout_unconfirmed"
    );

    let server = serve_reply(fixture.path(), |headers, _, stream| {
        assert!(headers.starts_with("DELETE /v1/auth/session HTTP/1.1\r\n"));
        assert!(headers.contains("authorization: Bearer as_h_fixture_old\r\n"));
        write!(
            stream,
            "HTTP/1.1 204 No Content\r\n{}: 1\r\n{}: human\r\nconnection: close\r\n\r\n",
            ipc::PROTOCOL,
            ipc::ACTOR
        )
        .unwrap();
    });
    assert_eq!(
        runtime.block_on(desktop.handle(signout())).unwrap(),
        Value::Null
    );
    assert!(desktop.session_revision().unwrap().is_none());
    server.join().unwrap();
}
