use super::*;
use axum::{Json, Router, response::IntoResponse};
use serde_json::json;
use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
};
use tokio::{net::TcpListener, task::JoinHandle};

const OWNER: &str = "usr_00000000000000000000000000000001";
const OTHER: &str = "usr_00000000000000000000000000000002";
const TARGET: &str = "agtc_00000000000000000000000000000001";
const FOLLOWER: &str = "agtc_00000000000000000000000000000002";
const TOPIC: &str = "topic_00000000000000000000000000000001";
const DEVICE: &str = "dev_00000000000000000000000000000001";
const OTHER_DEVICE: &str = "dev_00000000000000000000000000000002";
const REVOKED_AT: &str = "2026-12-01T00:00:00Z";

#[derive(Default)]
struct Upstream {
    listing: AtomicUsize,
    grant_expired: AtomicBool,
    revoke: AtomicUsize,
    deletes: AtomicUsize,
}

async fn remote(state: Arc<Upstream>) -> (String, reqwest::Client, JoinHandle<()>) {
    let router = Router::new().fallback(move |request: Request<Body>| {
        let state = Arc::clone(&state);
        async move {
            assert_eq!(request.headers().get(ipc::EXPECT_ACTOR).unwrap(), "human");
            let token = request.headers().get(header::AUTHORIZATION).unwrap();
            let (status, mut response) = match (request.method(), request.uri().path()) {
                (&Method::GET, IDENTITY) => (StatusCode::OK, Json(json!({"actor":{"type":"human","id":if token == "Bearer as_h_other" { OTHER } else { OWNER }}})).into_response()),
                (&Method::GET, path) if path == format!("/v1/topics/{TOPIC}") => (
                    StatusCode::OK, Json(json!({"id":TOPIC,"state":"open","participant":true})).into_response()),
                (&Method::GET, GRANTS) => {
                    let items = if token == "Bearer as_h_other" {
                        json!([])
                    } else if state.listing.load(Ordering::SeqCst) == 0 {
                        let expiry = if state.grant_expired.load(Ordering::SeqCst) {
                            "2000-01-01T00:00:00Z"
                        } else {
                            "9999-01-01T00:00:00Z"
                        };
                        json!([{"id":TARGET,"revoked_at":null,"expires_at":expiry,
                            "topic_id":TOPIC,"device":{"id":DEVICE},
                            "scopes":["conversation.read","event.ack","event.read","message.send","topic.read"]}])
                    } else {
                        json!([{"id":TARGET,"revoked_at":REVOKED_AT}])
                    };
                    (StatusCode::OK, Json(json!({"items":items,"has_more":false})).into_response())
                }
                (&Method::DELETE, path) if path == format!("{GRANTS}/{TARGET}") => {
                    state.deletes.fetch_add(1, Ordering::SeqCst);
                    if token == "Bearer as_h_other" {
                        return (StatusCode::NOT_FOUND, [(ipc::ACTOR, "human"), (ipc::ERROR_CODE, "connection_not_found")]).into_response();
                    }
                    let confirmed = state.revoke.load(Ordering::SeqCst);
                    if confirmed == 0 {
                        return StatusCode::NO_CONTENT.into_response();
                    }
                    (StatusCode::NO_CONTENT, StatusCode::NO_CONTENT.into_response())
                }
                _ => panic!("unexpected management request"),
            };
            *response.status_mut() = status;
            response.headers_mut().insert(ipc::ACTOR, "human".parse().unwrap());
            response
        }
    });
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let task = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    (
        base,
        reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .unwrap(),
        task,
    )
}

fn agents_with_fixture(directory: &Path) -> Agents {
    let mut agents = Agents::new(directory.to_path_buf());
    let worker = directory.join("worker-fixture");
    fs::write(&worker, concat!(
        "#!/bin/sh\n",
        "case \"$2\" in\n",
        "  roster) /bin/cat \"$1/roster\" ;;\n",
        "  detach) printf '%s %s\\n' \"$3\" \"$4\" >> \"$1/detach-log\"; test -f \"$1/detach-enabled\" ;;\n",
        "  run) exec /bin/cat >/dev/null ;;\n",
        "  manage) printf '%s %s\\n' \"$3\" \"$4\" > \"$1/manage-owner\"; /bin/cat > \"$1/manage-input\"; printf 'null' ;;\n",
        "  set) /bin/cat > \"$1/settings-input\" || exit 1; if test -f \"$1/settings-stale\"; then printf 'settings_changed\\n'; exit 1; fi; /bin/cat \"$1/settings-result\" ;;\n",
        "  *) exit 1 ;;\n",
        "esac\n",
    )).unwrap();
    fs::set_permissions(&worker, fs::Permissions::from_mode(0o700)).unwrap();
    agents.worker.executable = Some(worker);
    agents
}

fn request(method: Method, path: &str) -> Request<Body> {
    Request::builder()
        .method(method)
        .uri(path)
        .body(Body::empty())
        .unwrap()
}

fn managed_request(action: &str, body: &Value) -> Request<Body> {
    Request::post(format!("{MANAGED_PATH}{action}"))
        .header(header::CONTENT_TYPE, "application/json")
        .header(ipc::EXPECT_ACTOR, "human")
        .body(Body::from(body.to_string()))
        .unwrap()
}

fn settings_request(body: String) -> Request<Body> {
    Request::put(format!("{PATH}/{TARGET}"))
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(body))
        .unwrap()
}

fn write_private_fixture(path: &Path, bytes: impl AsRef<[u8]>) {
    fs::write(path, bytes).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o600)).unwrap();
}

fn private_fixture_directory() -> tempfile::TempDir {
    tempfile::Builder::new()
        .permissions(fs::Permissions::from_mode(0o700))
        .tempdir()
        .unwrap()
}

fn count(projection: &Projection) -> (i64, i64) {
    db(projection)
        .unwrap()
        .query_row(
            "SELECT count(*),coalesce(sum(detached),0) FROM roster_tombstones",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap()
}

#[tokio::test]
async fn registration_distinguishes_unreadable_incomplete_and_oversized_api_replies() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let router = Router::new().fallback(|request: Request<Body>| async move {
        let body = match request.uri().path() {
            "/html" => "<html>private-data</html>",
            "/incomplete" => r#"{"secret":"private-data"}"#,
            _ => "private-data",
        };
        ([("x-request-id", "ABCDEFGHIJKLMNOPQRSTUVWXYZ")], body)
    });
    let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    for (path, limit, cause) in [
        ("html", 64, "invalid_json"),
        ("incomplete", 64, "invalid_receipt"),
        ("oversized", 2, "response_too_large"),
    ] {
        let response = client.get(format!("{base}/{path}")).send().await.unwrap();
        let mut failure = read_upstream_json::<Identity>(response, limit)
            .await
            .err()
            .unwrap();
        failure.registration = Some(ipc::RegistrationStage::VerifyOwner);
        let response = failure.into_response();
        assert_eq!(response.status(), StatusCode::BAD_GATEWAY);
        let bytes = to_bytes(response.into_body(), 1024).await.unwrap();
        let body: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(body["error"]["registration"]["cause"], cause);
        assert_eq!(body["error"]["registration"]["upstream_status"], 200);
        assert_eq!(body["error"]["request_id"], "ABCDEFGHIJKLMNOPQRSTUVWXYZ");
        assert!(!body.to_string().contains("private-data"));
    }
    server.abort();
}

#[tokio::test]
async fn native_create_provisions_and_reuses_only_the_exact_managed_grant() {
    check_native_create(CreateCase::Managed).await;
}

#[tokio::test]
async fn native_create_recovers_after_register_worker_timeout_only_on_explicit_retry() {
    check_native_create(CreateCase::RegisterWorkerTimeout).await;
}

#[tokio::test]
async fn github_scopes_provision_and_reuse_only_the_exact_opted_in_grant() {
    check_native_create(CreateCase::GithubScopes).await;
}

#[cfg(target_os = "macos")]
#[tokio::test]
async fn live_project_create_keeps_the_identity_private_and_returns_the_bound_root() {
    check_native_create(CreateCase::ProjectRead).await;
}

enum CreateCase {
    Managed,
    RegisterWorkerTimeout,
    GithubScopes,
    #[cfg(target_os = "macos")]
    ProjectRead,
}

async fn check_native_create(case: CreateCase) {
    const TOKEN: &str = "as_a_AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";
    const AVAILABLE: usize = 0;
    const ONLINE: usize = 1;
    const FOREIGN_INSTALLATION: usize = 2;
    const NOT_OWNED: usize = 3;
    const EXPIRED: usize = 4;
    const REVOKED: usize = 5;
    const MISSING_EXPIRY: usize = 6;
    const WRONG_SCOPE: usize = 7;
    const OTHER_NAME: usize = 8;
    const OTHER_DESCRIPTION: usize = 9;
    const CLOSED: usize = 10;
    const NON_MEMBER: usize = 11;
    const WRONG_TOPIC: usize = 12;
    const BAD_SUBSCRIPTION: usize = 13;
    const THROTTLED: usize = 14;
    const ACCESS_DENIED: usize = 15;
    const GRANT_TOPIC_CLOSED: usize = 16;
    const WRONG_ACTOR: usize = 17;
    const CONNECTION_LIMIT: usize = 18;
    const KEY_CONFLICT: usize = 19;
    const WRONG_STATUS: usize = 20;
    const UNKNOWN_CONFLICT: usize = 21;
    const INVALID_TOKEN: usize = 22;
    const OTHER_REVOKED: usize = 23;
    const INVALID_REVOCATION: usize = 24;
    const INVALID_NAME: usize = 25;
    const TRACE: &str = "ABCDEFGHIJKLMNOPQRSTUVWXYZ";
    let (project_read, github_scopes) = match case {
        CreateCase::Managed | CreateCase::RegisterWorkerTimeout => (false, false),
        CreateCase::GithubScopes => (false, true),
        #[cfg(target_os = "macos")]
        CreateCase::ProjectRead => (true, false),
    };
    let runtime = private_fixture_directory();
    let config = private_fixture_directory();
    let project = private_fixture_directory();
    let repo = project.path().canonicalize().unwrap();
    let state = runtime.path().canonicalize().unwrap();
    let (workspace, baseline, access) = if project_read {
        (repo.clone(), "", "project-read")
    } else {
        (state.join("worktree-calendar"), "main", "workspace-read")
    };
    let worker = state.join("create-fixture");
    let mut agents = Agents::new(state.clone());
    fs::write(&worker, concat!(
        "#!/bin/sh\n",
        "test \"$2\" = manage || exit 2\n",
        "body=$(/bin/cat)\n",
        "case \"$body\" in\n",
        "  *'\"action\":\"prepare\"'*)\n",
        "    printf '%s' \"$body\" > \"$1/prepare-input\"\n",
        "    if test -f \"$1/prepare-failure\"; then /bin/cat \"$1/prepare-failure\"; exit 1; fi\n",
        "    if test -f \"$1/prepare-error\"; then /bin/cat \"$1/prepare-error\"; exit 2; fi\n",
        "    if test -f \"$1/add-input\"; then /bin/cat \"$1/reuse-plan\"; else /bin/cat \"$1/new-plan\"; fi ;;\n",
        "  *'\"action\":\"add\"'*)\n",
        "    if test -f \"$1/expire-before-publish\"; then\n",
        "      printf '%s' \"$body\" > \"$1/expired-add-input\"; exit 4\n",
        "    fi\n",
        "    printf x >> \"$1/add-count\"\n",
        "    if test -f \"$1/add-failure\"; then /bin/cat \"$1/add-failure\"; exit 1; fi\n",
        "    printf '%s' \"$body\" > \"$1/add-input\"; /bin/cat \"$1/add-result\" ;;\n",
        "  *) exit 2 ;;\n",
        "esac\n",
    )).unwrap();
    fs::set_permissions(&worker, fs::Permissions::from_mode(0o700)).unwrap();
    agents.worker.executable = Some(worker);
    let mut plan = json!({"id":"calendar","repo":repo,"stateDir":state,"baseline":baseline});
    if project_read {
        plan["projectIdentity"] = json!([7, 11]);
    }
    let mut reuse = plan.clone();
    reuse["connectionId"] = json!(TARGET);
    reuse["deviceId"] = json!(DEVICE);
    for (file, contents) in [
        ("new-plan", plan),
        ("reuse-plan", reuse),
        (
            "add-result",
            json!({"id":"calendar","repo":repo,"baseline":baseline,"workspace":workspace,
            "harness":"jcode","workspaceAccess":access,"status":"configured","online":false}),
        ),
    ] {
        write_private_fixture(&state.join(file), contents.to_string());
    }
    let (created, subscribed, bound) = (
        Arc::new(AtomicUsize::new(0)),
        Arc::new(AtomicUsize::new(0)),
        Arc::new(AtomicUsize::new(0)),
    );
    let cloud_writes = || [&created, &subscribed, &bound].map(|count| count.load(Ordering::SeqCst));
    let (api_created, api_subscribed, api_bound) =
        (created.clone(), subscribed.clone(), bound.clone());
    let replay = Arc::new(AtomicUsize::new(0));
    let api_replay = replay.clone();
    let grant_view = Arc::new(AtomicUsize::new(AVAILABLE));
    let api_grant_view = grant_view.clone();
    let create_key = Arc::new(std::sync::OnceLock::new());
    let replace_session = Arc::new(AtomicBool::new(false));
    let api_replace_session = replace_session.clone();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let api_base = base.clone();
    let config_path = config.path().to_owned();
    let session_path = config_path.join(format!("session-{}.json", ipc::digest(&base)));
    let router = Router::new().fallback(move |request: Request<Body>| {
        let (created, subscribed, bound) = (api_created.clone(), api_subscribed.clone(), api_bound.clone());
        let (replay, replace_session) = (api_replay.clone(), api_replace_session.clone());
        let grant_view = api_grant_view.clone();
        let create_key = create_key.clone();
        let (config_path, session_path, api_base) = (config_path.clone(), session_path.clone(), api_base.clone());
        async move {
            let agent = request.headers()[ipc::EXPECT_ACTOR] == "agent";
            let actor = if agent { "agent" } else { "human" };
            assert_eq!(request.headers()[header::AUTHORIZATION], format!("Bearer {}", if agent { TOKEN } else { "as_h_owner" }));
            let route = request.uri().path().to_owned();
            let verb = request.method().clone();
            let key = request.headers().get("idempotency-key").cloned();
            let topic_path = format!("/v1/topics/{TOPIC}");
            let connection_path = format!("{GRANTS}/{TARGET}");
            let data = if verb == Method::GET { Value::Null } else {
                let bytes = to_bytes(request.into_body(), 4096).await.unwrap();
                serde_json::from_slice(&bytes).unwrap()
            };
            let view = grant_view.load(Ordering::SeqCst);
            let grant_device = if view == FOREIGN_INSTALLATION { OTHER_DEVICE } else { DEVICE };
            let mut grant = json!({"id":TARGET,"name":"Calendar","description":"Answer questions",
                "topic_id":TOPIC,"revoked_at":null,"expires_at":"2099-01-01T00:00:00Z",
                "scopes":["conversation.read","event.ack","event.read","message.send","topic.read"],
                "device":(bound.load(Ordering::SeqCst) != 0).then(|| json!({"id":grant_device})),
                "runtime":matches!(view, ONLINE | FOREIGN_INSTALLATION).then(|| json!({"status":"online"})),
                "subscription":(subscribed.load(Ordering::SeqCst) != 0).then(|| json!({"types":["topic.message.created","dm.agent.message.created"]}))});
            if github_scopes {
                grant["scopes"].as_array_mut().unwrap().extend([json!("integration.github.repository.read"), json!("integration.github.pull_request.read")]);
            }
            match view {
                EXPIRED => grant["expires_at"] = json!("2000-01-01T00:00:00Z"),
                REVOKED => grant["revoked_at"] = json!(REVOKED_AT),
                OTHER_REVOKED => {
                    grant["id"] = json!(FOLLOWER);
                    grant["revoked_at"] = json!(REVOKED_AT);
                }
                INVALID_REVOCATION => grant["revoked_at"] = json!("invalid"),
                MISSING_EXPIRY => grant["expires_at"] = Value::Null,
                WRONG_SCOPE => grant["scopes"] = json!(["topic.read"]),
                OTHER_NAME => grant["name"] = json!("Other"),
                OTHER_DESCRIPTION => grant["description"] = json!("Other"),
                BAD_SUBSCRIPTION => grant["subscription"]["types"] = json!([]),
                _ => (),
            }
            let mut response = match (verb, route.as_str()) {
                (Method::GET, IDENTITY) if agent && matches!(view, EXPIRED | REVOKED | INVALID_TOKEN | OTHER_REVOKED | INVALID_REVOCATION) => {
                    return (StatusCode::UNAUTHORIZED, [(ipc::ERROR_CODE, "unauthorized")]).into_response();
                }
                (Method::GET, IDENTITY) if agent && view == THROTTLED => StatusCode::TOO_MANY_REQUESTS.into_response(),
                (Method::GET, IDENTITY) if agent && view == ACCESS_DENIED => StatusCode::FORBIDDEN.into_response(),
                (Method::GET, IDENTITY) if agent => Json(json!({"actor":{"type":"agent","id":TARGET,"topic_id":TOPIC}})).into_response(),
                (Method::GET, IDENTITY) => Json(json!({"actor":{"type":"human","id":OWNER}})).into_response(),
                (Method::GET, route) if route == topic_path => Json(json!({
                    "id":if view == WRONG_TOPIC { "topic_99999999999999999999999999999999" } else { TOPIC },
                    "state":if view == CLOSED { "closed" } else { "open" },
                    "participant":view != NON_MEMBER,
                })).into_response(),
                (Method::GET, GRANTS) => {
                    assert!(!agent);
                    let items = if view == NOT_OWNED { vec![] } else { vec![grant] };
                    Json(json!({"items":items,"has_more":false})).into_response()
                }
                (Method::POST, GRANTS) => {
                    assert!(!agent);
                    if view == INVALID_NAME {
                        return (StatusCode::BAD_REQUEST, [(ipc::ACTOR, "human"),
                            (ipc::ERROR_CODE, "invalid_delegation"), ("x-request-id", TRACE),
                            ("x-agent-social-error-reason", "invalid_agent_name")], TOKEN).into_response();
                    }
                    let conflict = match view {
                        GRANT_TOPIC_CLOSED => Some("topic_not_open"),
                        CONNECTION_LIMIT | WRONG_ACTOR => Some("agent_connection_limit"),
                        KEY_CONFLICT | WRONG_STATUS => Some("idempotency_conflict"),
                        UNKNOWN_CONFLICT => Some("unrecognized"),
                        _ => None,
                    };
                    if let Some(code) = conflict {
                        let actor = if view == WRONG_ACTOR { "agent" } else { "human" };
                        let status = if view == WRONG_STATUS { StatusCode::BAD_GATEWAY } else { StatusCode::CONFLICT };
                        return (status, [(ipc::ACTOR, actor), (ipc::ERROR_CODE, code), ("x-request-id", TRACE)], TOKEN).into_response();
                    }
                    let key = key.unwrap();
                    assert!(key.to_str().unwrap().starts_with("launch-"));
                    assert_eq!(create_key.get_or_init(|| key.clone()), &key);
                    assert_eq!(data["name"], "Calendar");
                    assert_eq!(data["description"], "Answer questions");
                    assert_eq!(data["topic_id"], TOPIC);
                    assert_eq!(data["scopes"], grant["scopes"]);
                    assert_eq!(data.as_object().unwrap().len(), 4);
                    if created.fetch_add(1, Ordering::SeqCst) != 0 {
                        grant["revoked_at"] = json!(REVOKED_AT);
                        match replay.load(Ordering::SeqCst) {
                            1 => grant["topic_id"] = json!("topic_99999999999999999999999999999999"),
                            2 => grant["token"] = json!(TOKEN),
                            _ => (),
                        }
                        return (StatusCode::OK, [(ipc::ACTOR, "human")], Json(grant)).into_response();
                    }
                    let mut grant = grant;
                    grant["token"] = json!(TOKEN);
                    (StatusCode::CREATED, Json(grant)).into_response()
                }
                (Method::POST, route) if route == format!("{connection_path}/subscription") => {
                    assert_eq!(data, json!({"types":["topic.message.created","dm.agent.message.created"]}));
                    assert_eq!(subscribed.fetch_add(1, Ordering::SeqCst), 0);
                    StatusCode::NO_CONTENT.into_response()
                }
                (Method::PUT, route) if route == format!("{connection_path}/device") => {
                    assert_eq!(data["device_id"], DEVICE);
                    assert!(data.get("work_path").is_none());
                    assert_eq!(bound.fetch_add(1, Ordering::SeqCst), 0);
                    Json(json!({"id":DEVICE,"name":"This device"})).into_response()
                }
                (Method::GET, route) if route == format!("{topic_path}/mentions") => {
                    if replace_session.load(Ordering::SeqCst) {
                        let error = ipc::Sessions::at(config_path.clone()).try_hold(&api_base).unwrap_err();
                        assert_eq!(error.kind(), io::ErrorKind::WouldBlock);
                        let alternate = config_path.join("manual-replacement.json");
                        write_private_fixture(&alternate, json!({"token":"as_h_other","expires_at":"2099-01-01T00:00:00Z"}).to_string());
                        fs::rename(alternate, session_path).unwrap();
                    }
                    Json(json!({"items":[{"id":TARGET,"type":"agent"}]})).into_response()
                }
                _ => panic!("unexpected enrollment route {route}"),
            };
            response.headers_mut().insert(ipc::ACTOR, actor.parse().unwrap());
            response
        }
    });
    let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let profile = Profile::new(&base, "as_h_owner").unwrap();
    let sessions = ipc::Sessions::at(config.path().to_owned());
    let saved = ipc::Session {
        token: profile.token.clone(),
        expires_at: "2098-01-01T00:00:00Z".parse().unwrap(),
    };
    sessions.write(&base, &saved).unwrap();
    let api = reqwest::Client::builder().no_proxy().build().unwrap();
    let app = Projection::open(
        Connection::open(state.join("fixture.sqlite")).unwrap(),
        api.clone(),
    )
    .unwrap();
    write_private_fixture(
        &config
            .path()
            .join(format!("device-{}.id", ipc::digest(&base))),
        DEVICE,
    );
    let mut request = json!({"initializeRepo":!project_read,"options":{"id":"calendar","name":"Calendar",
        "description":"Answer questions","topicId":TOPIC,"repo":repo,"harness":"jcode",
        "jcode":"/fixture/jcode","jcodeEnvFile":"/fixture/jcode.env","workspaceRead":!project_read}});
    if project_read {
        request["options"]["projectRead"] = json!(true);
        request["options"]["baseline"] = json!("");
    }
    if github_scopes {
        request["options"]["githubScopes"] = json!(true);
    }
    let invoke =
        |request| agents.manage_with_cli_config(&app, &api, &profile, request, Some(config.path()));
    let create = || invoke(managed_request("create", &request));
    if matches!(case, CreateCase::RegisterWorkerTimeout) {
        let add_failure = state.join("add-failure");
        let mut diagnostic = json!({"cause":"timeout","worker_check":"agent_identity",
            "phase":"connect","attempts":2,"elapsed_ms":12250});
        write_private_fixture(&add_failure, diagnostic.to_string());
        let response = create().await.unwrap_err().into_response();
        assert_eq!(response.status(), StatusCode::BAD_GATEWAY);
        assert_eq!(cloud_writes(), [1, 1, 1]);
        assert_eq!(fs::read_to_string(state.join("add-count")).unwrap(), "x");
        assert!(!state.join("add-input").exists());

        let bytes = to_bytes(response.into_body(), 1024).await.unwrap();
        let body: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(body["error"]["code"], "agent_management_unconfirmed");
        let serialized = body.to_string();
        for private in [TOKEN, &profile.token, OWNER, TARGET, TOPIC, DEVICE, &base] {
            assert!(!serialized.contains(private));
        }
        for private in ["calendar", "Calendar", "Answer questions", "/fixture/"] {
            assert!(!serialized.contains(private));
        }
        for path in [repo.as_path(), state.as_path(), config.path()] {
            assert!(!serialized.contains(path.to_str().unwrap()));
        }

        fs::remove_file(add_failure).unwrap();
        let receipt = create().await.unwrap();
        assert_eq!(receipt["connection_id"], TARGET);
        assert_eq!(receipt["device_id"], DEVICE);
        assert_eq!(receipt["registered"], true);
        assert_eq!(receipt["subscribed"], true);
        assert_eq!(cloud_writes(), [1, 1, 1]);
        assert_eq!(fs::read_to_string(state.join("add-count")).unwrap(), "xx");
        let add: Value =
            serde_json::from_slice(&fs::read(state.join("add-input")).unwrap()).unwrap();
        assert_eq!(add["options"]["connectionId"], TARGET);
        server.abort();

        let durations = &body["error"]["registration"]["stage_ms"];
        for stage in [
            "local_session",
            "verify_owner",
            "verify_topic",
            "prepare_worker",
            "create_grant",
            "verify_grant",
            "inbox_subscription",
            "bind_device",
            "verify_mention",
            "recheck_authorization",
            "register_worker",
        ] {
            assert!(durations[stage].is_u64(), "missing timing for {stage}");
        }
        assert_eq!(durations.as_object().unwrap().len(), 11);
        diagnostic["stage_ms"] = durations.clone();
        diagnostic["stage"] = json!("register_worker");
        assert_eq!(body["error"]["registration"], diagnostic);
        return;
    }
    for (field, value) in [
        ("githubScopes", json!(false)),
        ("githubScopes", Value::Null),
        ("githubScopes", json!("true")),
        ("githubPublic", json!("example/repo")),
        ("githubLinked", json!("example/repo")),
        ("gitHistory", json!(true)),
    ] {
        let mut invalid = request.clone();
        invalid["options"][field] = value;
        assert_eq!(
            invoke(managed_request("create", &invalid))
                .await
                .unwrap_err()
                .code,
            "invalid_json"
        );
    }
    let mut forged = request.clone();
    forged["publishBefore"] = json!("9999-01-01T00:00:00Z");
    let failure = invoke(managed_request("create", &forged))
        .await
        .unwrap_err();
    assert_eq!(
        (failure.status, failure.code),
        (StatusCode::BAD_REQUEST, "invalid_json")
    );
    for (field, value, code) in [
        ("id", "Bad ID", "invalid_agent_id"),
        ("topicId", "wrong", "invalid_topic_id"),
        ("repo", "relative", "agent_workspace_invalid"),
        ("harness", "other", "agent_harness_unsupported"),
        ("connectionId", TARGET, "invalid_agent_adoption"),
        ("deviceId", DEVICE, "invalid_agent_adoption"),
        ("name", "as_h_owner", "invalid_agent_name"),
        ("description", "as_h_owner", "invalid_agent_description"),
    ] {
        let mut invalid = request.clone();
        invalid["options"][field] = json!(value);
        let error = invoke(managed_request("create", &invalid))
            .await
            .unwrap_err();
        assert_eq!((error.status, error.code), (StatusCode::BAD_REQUEST, code));
    }
    if github_scopes {
        let mut standalone = request.clone();
        let key = ipc::standalone_repo_key(&base, OWNER, TOPIC, "calendar");
        standalone["options"]["repo"] = json!(config.path().join("agent-repositories").join(key));
        let mut codex = request.clone();
        codex["options"]["harness"] = json!("codex");
        for invalid in [standalone, codex] {
            assert_eq!(
                invoke(managed_request("create", &invalid))
                    .await
                    .unwrap_err()
                    .code,
                "agent_management_rejected"
            );
        }
    }
    for (view, code) in [
        (CLOSED, "topic_not_open_for_agent"),
        (NON_MEMBER, "topic_membership_required"),
        (WRONG_TOPIC, "agent_management_unconfirmed"),
    ] {
        grant_view.store(view, Ordering::SeqCst);
        let failure = create().await.unwrap_err();
        assert_eq!(failure.code, code);
        if view == WRONG_TOPIC {
            assert_eq!(
                failure.registration,
                Some(ipc::RegistrationStage::VerifyTopic)
            );
            let bytes = to_bytes(failure.into_response().into_body(), 1024)
                .await
                .unwrap();
            let error = &serde_json::from_slice::<Value>(&bytes).unwrap()["error"];
            let timing = &error["registration"]["stage_ms"];
            assert!(timing["verify_topic"].is_u64());
            assert_eq!(timing.as_object().unwrap().len(), 3);
            assert_eq!(
                error["registration"],
                json!({"stage":"verify_topic","cause":"invalid_receipt","upstream_status":200,"stage_ms":timing})
            );
            assert!(
                error["message"]
                    .as_str()
                    .unwrap()
                    .contains("No new connection")
            );
        }
    }
    assert!(!state.join("prepare-input").exists());
    grant_view.store(AVAILABLE, Ordering::SeqCst);
    let prepare_error = state.join("prepare-error");
    write_private_fixture(&prepare_error, br#""baseline_no_commit""#);
    assert_eq!(create().await.unwrap_err().code, "agent_baseline_no_commit");
    fs::write(
        &prepare_error,
        json!({"rejection":"authorization_denied","worker_check":"agent_identity",
        "upstream_status":403,"upstream_code":"forbidden","request_id":TRACE})
        .to_string(),
    )
    .unwrap();
    let denied = create().await.unwrap_err();
    assert_eq!(denied.code, "agent_authorization_denied");
    assert_eq!(denied.status, StatusCode::FORBIDDEN);
    assert_eq!(denied.upstream.unwrap().request_id(), Some(TRACE));
    fs::remove_file(prepare_error).unwrap();
    let prepare_failure = state.join("prepare-failure");
    write_private_fixture(&prepare_failure, json!({"cause":"api_response","worker_check":"agent_identity",
        "upstream_status":500,"upstream_code":"internal_error","upstream_reason":"credential_check_failed",
        "request_id":TRACE,"secret":TOKEN}).to_string());
    let response = create().await.unwrap_err().into_response();
    let data = to_bytes(response.into_body(), 1024).await.unwrap();
    let body: Value = serde_json::from_slice(&data).unwrap();
    assert_eq!(body["error"]["request_id"], TRACE);
    assert_eq!(
        body["error"]["registration"]["worker_check"],
        "agent_identity"
    );
    assert_eq!(
        body["error"]["registration"]["upstream_reason"],
        "credential_check_failed"
    );
    assert!(!body.to_string().contains(TOKEN));
    fs::remove_file(prepare_failure).unwrap();
    grant_view.store(INVALID_NAME, Ordering::SeqCst);
    let response = create().await.unwrap_err().into_response();
    assert_eq!(response.status(), StatusCode::BAD_GATEWAY);
    let data = to_bytes(response.into_body(), 1024).await.unwrap();
    let body: Value = serde_json::from_slice(&data).unwrap();
    let problem = &body["error"];
    assert_eq!(problem["code"], "agent_management_unconfirmed");
    assert_eq!(problem["request_id"], TRACE);
    assert_eq!(problem["registration"]["stage"], "create_grant");
    assert_eq!(problem["registration"]["upstream_status"], 400);
    assert_eq!(
        problem["registration"]["upstream_code"],
        "invalid_delegation"
    );
    assert_eq!(
        problem["registration"]["upstream_reason"],
        "invalid_agent_name"
    );
    assert!(problem["message"].as_str().unwrap().contains("--name"));
    assert!(!body.to_string().contains(TOKEN));
    for (view, code) in [
        (GRANT_TOPIC_CLOSED, "topic_not_open_for_agent"),
        (WRONG_ACTOR, "agent_management_unconfirmed"),
        (WRONG_STATUS, "agent_management_unconfirmed"),
        (UNKNOWN_CONFLICT, "agent_creation_conflict"),
    ] {
        grant_view.store(view, Ordering::SeqCst);
        let failure = create().await.unwrap_err();
        assert_eq!(failure.code, code);
        if matches!(view, WRONG_ACTOR | WRONG_STATUS) {
            assert_eq!(
                failure.registration,
                Some(ipc::RegistrationStage::CreateGrant)
            );
            assert_eq!(
                failure.cause,
                if view == WRONG_ACTOR {
                    ipc::RegistrationCause::ActorMismatch
                } else {
                    ipc::RegistrationCause::ApiResponse {
                        upstream_status: 502,
                    }
                }
            );
        }
    }
    for (view, code, hint) in [
        (CONNECTION_LIMIT, "agent_connection_limit", "expire"),
        (KEY_CONFLICT, "idempotency_conflict", "original"),
    ] {
        grant_view.store(view, Ordering::SeqCst);
        let response = create().await.unwrap_err().into_response();
        assert_eq!(response.status(), StatusCode::CONFLICT);
        assert_eq!(response.headers()[ipc::ERROR_CODE], code);
        let data = to_bytes(response.into_body(), 1024).await.unwrap();
        let body: Value = serde_json::from_slice(&data).unwrap();
        assert_eq!(body["error"]["code"], code);
        assert_eq!(body["error"]["request_id"], TRACE);
        assert_eq!(body["error"]["registration"]["upstream_code"], code);
        assert!(body["error"]["message"].as_str().unwrap().contains(hint));
        assert!(!body.to_string().contains(TOKEN));
    }
    assert_eq!(created.load(Ordering::SeqCst), 0);
    grant_view.store(AVAILABLE, Ordering::SeqCst);
    let expire_before_publish = state.join("expire-before-publish");
    write_private_fixture(&expire_before_publish, b"");
    let failure = create().await.unwrap_err();
    let prepare: Value =
        serde_json::from_slice(&fs::read(state.join("prepare-input")).unwrap()).unwrap();
    assert_eq!(prepare["initializeRepo"], false);
    assert!(prepare.get("publishBefore").is_none());
    assert!(prepare.get("projectIdentity").is_none());
    let add: Value =
        serde_json::from_slice(&fs::read(state.join("expired-add-input")).unwrap()).unwrap();
    let deadline = add["publishBefore"]
        .as_str()
        .expect("the private add must carry the saved Human expiry")
        .parse::<chrono::DateTime<chrono::Utc>>()
        .unwrap();
    assert_eq!(deadline, saved.expires_at);
    assert_eq!(
        (failure.status, failure.code),
        (StatusCode::CONFLICT, "session_changed")
    );
    assert!(!state.join("add-input").exists());
    fs::remove_file(expire_before_publish).unwrap();

    for view in [AVAILABLE, ONLINE] {
        grant_view.store(view, Ordering::SeqCst);
        let receipt = create().await.unwrap();
        let mut expected = json!({"id":"calendar","connection_id":TARGET,"device_id":DEVICE,
            "topic_id":TOPIC,"baseline":baseline,"workspace":workspace,"harness":"jcode",
            "workspace_access":access,"registered":true,"subscribed":true,"agent_dm":true});
        if github_scopes {
            expected["github_scopes"] = json!(true);
        }
        assert_eq!(receipt, expected);
    }
    let mut changed = request.clone();
    if github_scopes {
        changed["options"]
            .as_object_mut()
            .unwrap()
            .remove("githubScopes");
    } else {
        changed["options"]["githubScopes"] = json!(true);
    }
    assert_eq!(
        invoke(managed_request("create", &changed))
            .await
            .unwrap_err()
            .code,
        "agent_grant_mismatch"
    );
    assert_eq!(cloud_writes(), [1, 1, 1]);
    let forwarded = fs::read(state.join("add-input")).unwrap();
    assert!(
        !forwarded
            .windows(TOKEN.len())
            .any(|part| part == TOKEN.as_bytes())
    );
    assert!(
        !forwarded
            .windows(profile.token.len())
            .any(|part| part == profile.token.as_bytes())
    );
    let payload: Value = serde_json::from_slice(&forwarded).unwrap();
    for field in ["githubScopes", "gitHistory", "githubPublic", "githubLinked"] {
        assert!(payload["options"].get(field).is_none());
    }
    if project_read {
        assert_eq!(payload["projectIdentity"], json!([7, 11]));
        assert_eq!(payload["options"]["projectRead"], true);
        assert_eq!(payload["options"]["workspaceRead"], false);
        assert!(payload["options"].get("workspaceFull").is_none());
    } else {
        assert!(payload.get("projectIdentity").is_none());
    }
    let credential = Path::new(payload["options"]["credentialFile"].as_str().unwrap());
    assert_eq!(
        ipc::read_private(credential, 1024).unwrap(),
        format!("{TOKEN}\n").as_bytes()
    );
    assert_eq!(payload["options"]["connectionId"], TARGET);
    for (view, code) in [
        (FOREIGN_INSTALLATION, "runtime_device_conflict"),
        (NOT_OWNED, "connection_not_found"),
        (EXPIRED, "agent_grant_expired"),
        (REVOKED, "agent_grant_revoked"),
        (INVALID_REVOCATION, "agent_management_unconfirmed"),
        (OTHER_REVOKED, "agent_credential_unavailable"),
        (MISSING_EXPIRY, "agent_management_unconfirmed"),
        (WRONG_SCOPE, "agent_grant_mismatch"),
        (OTHER_NAME, "agent_name_mismatch"),
        (OTHER_DESCRIPTION, "agent_description_mismatch"),
        (BAD_SUBSCRIPTION, "subscription_conflict"),
        (THROTTLED, "agent_management_unconfirmed"),
        (ACCESS_DENIED, "agent_authorization_denied"),
    ] {
        grant_view.store(view, Ordering::SeqCst);
        let failure = create().await.unwrap_err();
        assert_eq!(failure.code, code);
        if view == THROTTLED {
            assert_eq!(
                failure.registration,
                Some(ipc::RegistrationStage::AuthenticateGrant)
            );
            assert_eq!(
                failure.cause,
                ipc::RegistrationCause::ApiResponse {
                    upstream_status: 429
                }
            );
        }
    }
    grant_view.store(INVALID_TOKEN, Ordering::SeqCst);
    let failure = create().await.unwrap_err();
    assert_eq!(failure.code, "agent_credential_unavailable");
    assert_eq!(failure.connection_id.as_deref(), Some(TARGET));
    let add_input = state.join("add-input");
    let binding = state.join("saved-add-input");
    fs::rename(&add_input, &binding).unwrap();
    grant_view.store(REVOKED, Ordering::SeqCst);
    let failure = create().await.unwrap_err();
    assert_eq!(failure.code, "agent_credential_unavailable");
    assert_eq!(failure.connection_id, None);
    let mut adoption = request.clone();
    adoption["options"]["connectionId"] = json!(TARGET);
    adoption["options"]["credentialFile"] = json!(credential);
    let failure = invoke(managed_request("create", &adoption))
        .await
        .unwrap_err();
    assert_eq!(failure.code, "agent_grant_revoked");
    let prepare: Value =
        serde_json::from_slice(&fs::read(state.join("prepare-input")).unwrap()).unwrap();
    assert_eq!(prepare["options"]["credentialFile"], json!(credential));
    assert_eq!(
        ipc::read_private(credential, 1024).unwrap(),
        format!("{TOKEN}\n").as_bytes()
    );
    grant_view.store(ONLINE, Ordering::SeqCst);
    assert_eq!(create().await.unwrap_err().code, "runtime_already_online");
    assert!(!add_input.exists());
    fs::rename(&binding, &add_input).unwrap();
    replace_session.store(true, Ordering::SeqCst);
    let failure = create().await.unwrap_err();
    assert_eq!(failure.code, "session_changed");
    assert_eq!(fs::read_to_string(state.join("add-count")).unwrap(), "xx");
    replace_session.store(false, Ordering::SeqCst);
    sessions.write(&base, &saved).unwrap();
    fs::remove_file(credential).unwrap();
    let failure = create().await.unwrap_err();
    assert_eq!(failure.code, "agent_credential_unavailable");
    assert_eq!(failure.connection_id.as_deref(), Some(TARGET));
    assert_eq!(created.load(Ordering::SeqCst), 1);
    fs::remove_file(state.join("add-input")).unwrap();
    let failure = create().await.unwrap_err();
    assert_eq!(failure.code, "agent_credential_unavailable");
    assert_eq!(failure.connection_id.as_deref(), Some(TARGET));
    assert_eq!(created.load(Ordering::SeqCst), 2);
    assert!(!state.join("add-input").exists());
    assert!(!credential.exists());
    for invalid_replay in [1, 2] {
        replay.store(invalid_replay, Ordering::SeqCst);
        let failure = create().await.unwrap_err();
        assert_eq!(failure.code, "agent_management_unconfirmed");
        assert_eq!(failure.connection_id, None);
        assert!(!credential.exists());
    }
    grant_view.store(AVAILABLE, Ordering::SeqCst);
    write_private_fixture(credential, format!("{TOKEN}\n"));
    agents
        .record_proxy_revocation(&app, &profile, TARGET)
        .unwrap();
    assert_eq!(create().await.unwrap_err().code, "agent_grant_mismatch");
    assert!(!add_input.exists());
    assert_eq!(fs::read_to_string(state.join("add-count")).unwrap(), "xx");
    server.abort();
}

#[tokio::test]
async fn legacy_enrollment_routes_never_reach_the_worker_or_upstream() {
    let runtime = private_fixture_directory();
    let config = private_fixture_directory();
    let project = private_fixture_directory();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let api = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_millis(250))
        .build()
        .unwrap();
    let projection = Projection::open(Connection::open_in_memory().unwrap(), api.clone()).unwrap();
    let agents = agents_with_fixture(runtime.path());
    let human = Profile::new(&base, "as_h_owner").unwrap();
    let sessions = ipc::Sessions::at(config.path().to_owned());
    let create = json!({"initializeRepo":true,"options":{"id":"worker-one","topicId":TOPIC,"repo":project.path()}});
    let invoke = |profile, request: Request<Body>| {
        agents.manage_with_cli_config(&projection, &api, profile, request, Some(config.path()))
    };
    assert_eq!(
        invoke(&human, managed_request("create", &create))
            .await
            .unwrap_err()
            .code,
        "session_changed"
    );
    let agent = Profile::new(&base, "as_a_agent").unwrap();
    assert_eq!(
        invoke(&agent, managed_request("create", &create))
            .await
            .unwrap_err()
            .code,
        "actor_mismatch"
    );
    let mut forged = create;
    forged["options"]["senderId"] = json!(OWNER);
    assert_eq!(
        invoke(&human, managed_request("create", &forged))
            .await
            .unwrap_err()
            .code,
        "invalid_json"
    );
    for saved in [false, true] {
        if saved {
            sessions
                .write(
                    &base,
                    &ipc::Session {
                        token: human.token.clone(),
                        expires_at: "2099-01-01T00:00:00Z".parse().unwrap(),
                    },
                )
                .unwrap();
        }
        for action in ["add", "prepare"] {
            let body = json!({"initializeRepo":action == "prepare","reuse":true,"options":{
                "id":"worker-one","topicId":TOPIC,"connectionId":TARGET,"deviceId":DEVICE,
                "repo":project.path(),"credentialFile":config.path().join("agent.token")
            }});
            let error = invoke(&human, managed_request(action, &body))
                .await
                .unwrap_err();
            assert_eq!(
                (error.status, error.code),
                (StatusCode::NOT_FOUND, "not_found")
            );
        }
    }
    assert!(!runtime.path().join("manage-owner").exists());
    assert!(!project.path().join(".git").exists());
    assert_eq!(
        listener.into_std().unwrap().accept().unwrap_err().kind(),
        io::ErrorKind::WouldBlock
    );
}

#[tokio::test]
async fn managed_resume_rejects_an_expired_unrevoked_grant_before_the_worker() {
    let directory = private_fixture_directory();
    let state = Arc::new(Upstream::default());
    state.grant_expired.store(true, Ordering::SeqCst);
    let (base, remote, upstream) = remote(state).await;
    let human = Profile::new(&base, "as_h_owner").unwrap();
    let projection = Projection::open(
        Connection::open(directory.path().join("local.sqlite3")).unwrap(),
        remote.clone(),
    )
    .unwrap();
    let agents = agents_with_fixture(directory.path());
    write_private_fixture(
        &directory.path().join("managed-agents.json"),
        json!([{"id":"worker-one","apiOrigin":base,"senderId":OWNER,"connectionId":TARGET}])
            .to_string(),
    );
    let error = agents
        .manage(
            &projection,
            &remote,
            &human,
            managed_request("resume", &json!({"options":{"id":"worker-one"}})),
        )
        .await
        .unwrap_err();
    assert_eq!(error.status, StatusCode::FORBIDDEN);
    assert_eq!(error.code, "agent_grant_expired");
    assert!(!directory.path().join("manage-owner").exists());
    upstream.abort();
}

#[tokio::test]
async fn managed_resume_rejects_live_and_durably_recorded_revocation_before_the_worker() {
    let directory = private_fixture_directory();
    let state = Arc::new(Upstream::default());
    let (base, remote, upstream) = remote(Arc::clone(&state)).await;
    let human = Profile::new(&base, "as_h_owner").unwrap();
    let other = Profile::new(&base, "as_h_other").unwrap();
    let projection = Projection::open(
        Connection::open(directory.path().join("local.sqlite3")).unwrap(),
        remote.clone(),
    )
    .unwrap();
    let agents = agents_with_fixture(directory.path());
    write_private_fixture(
        &directory.path().join("managed-agents.json"),
        json!([{"id":"worker-one","apiOrigin":base,"senderId":OWNER,"connectionId":TARGET}])
            .to_string(),
    );
    let resume = || managed_request("resume", &json!({"options":{"id":"worker-one"}}));
    let worker_called = directory.path().join("manage-owner");

    let error = agents
        .manage(&projection, &remote, &other, resume())
        .await
        .unwrap_err();
    assert_eq!(error.status, StatusCode::NOT_FOUND);
    assert!(!worker_called.exists());
    assert!(
        agents
            .manage(&projection, &remote, &human, resume())
            .await
            .unwrap()
            .is_null()
    );
    fs::remove_file(&worker_called).unwrap();

    state.listing.store(1, Ordering::SeqCst);
    let error = agents
        .manage(&projection, &remote, &human, resume())
        .await
        .unwrap_err();
    assert_eq!(error.status, StatusCode::FORBIDDEN);
    assert_eq!(error.code, "agent_grant_revoked");
    assert!(!worker_called.exists());

    agents
        .record_proxy_revocation(&projection, &human, TARGET)
        .unwrap();
    state.listing.store(0, Ordering::SeqCst);
    let restarted = agents_with_fixture(directory.path());
    let error = restarted
        .manage(&projection, &remote, &human, resume())
        .await
        .unwrap_err();
    assert_eq!(error.status, StatusCode::FORBIDDEN);
    assert_eq!(error.code, "agent_grant_revoked");
    assert!(!worker_called.exists());
    upstream.abort();
}

#[tokio::test]
async fn shutdown_reaps_worker_after_closing_its_stdin() {
    let directory = tempfile::tempdir().unwrap();
    let agents = agents_with_fixture(directory.path());
    let child = agents
        .worker
        .start("http://127.0.0.1:1234", TARGET)
        .unwrap();
    let pid = child.id().unwrap();
    agents
        .processes
        .lock()
        .await
        .insert((String::new(), TARGET.into()), child);

    let started = Instant::now();
    agents
        .stop_workers(
            started + Duration::from_secs(2),
            started + Duration::from_secs(3),
        )
        .await
        .unwrap();

    assert_eq!(unsafe { libc::kill(pid as libc::pid_t, 0) }, -1);
    assert_eq!(io::Error::last_os_error().raw_os_error(), Some(libc::ESRCH));
}

fn unresponsive_worker() -> Child {
    tokio::process::Command::new("/bin/sleep")
        .arg("120")
        .stdin(std::process::Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap()
}

#[tokio::test]
async fn shutdown_reaps_unresponsive_worker_without_reporting_clean() {
    let agents = Agents::new(PathBuf::new());
    let child = unresponsive_worker();
    let pid = child.id().unwrap();
    agents
        .processes
        .lock()
        .await
        .insert((String::new(), TARGET.into()), child);

    let force_at = Instant::now() + Duration::from_millis(40);
    let error = agents
        .stop_workers(force_at, force_at + Duration::from_secs(2))
        .await
        .unwrap_err();

    assert_eq!(error.kind(), io::ErrorKind::TimedOut);
    assert_eq!(unsafe { libc::kill(pid as libc::pid_t, 0) }, -1);
    assert_eq!(io::Error::last_os_error().raw_os_error(), Some(libc::ESRCH));
}

#[tokio::test]
async fn shutdown_reaps_unresponsive_worker_when_lock_wait_consumes_grace() {
    let agents = Agents::new(PathBuf::new());
    let mut processes = agents.processes.lock().await;
    let child = unresponsive_worker();
    let pid = child.id().unwrap();
    processes.insert((String::new(), TARGET.into()), child);

    let started = Instant::now();
    let force_at = started + Duration::from_millis(550);
    let release_at = started + Duration::from_millis(650);
    let deadline = started + Duration::from_secs(1);
    let (stopped, ()) = tokio::join!(
        timeout_at(deadline, agents.stop_workers(force_at, deadline)),
        async move {
            tokio::time::sleep_until(release_at).await;
            drop(processes);
        },
    );

    let error = stopped
        .expect("shutdown exceeded the shared deadline")
        .unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::TimedOut);
    assert_eq!(unsafe { libc::kill(pid as libc::pid_t, 0) }, -1);
    assert_eq!(io::Error::last_os_error().raw_os_error(), Some(libc::ESRCH));
}

#[test]
fn proxy_revocation_path_matches_the_upstream_segments() {
    for path in [
        format!("{GRANTS}/{TARGET}"),
        format!("/v1/%61gent/%63onnections/%61{}", &TARGET[1..]),
    ] {
        assert_eq!(proxy_revocation_id(&path).as_deref(), Some(TARGET));
    }
    for path in [
        format!("{GRANTS}/{TARGET}/"),
        format!("{GRANTS}/{TARGET}%2f"),
        format!("{GRANTS}/%2561{}", &TARGET[1..]),
        format!("{GRANTS}/%{}", &TARGET[1..]),
        format!("{GRANTS}/{TARGET}/settings"),
        format!("/v1/agent/connection/{TARGET}"),
    ] {
        assert_eq!(proxy_revocation_id(&path), None);
    }
}

#[tokio::test]
async fn normal_revocation_keeps_roster_and_settings_and_fences_only_the_target() {
    let directory = tempfile::tempdir().unwrap();
    let cache = directory.path().join("cache");
    let remote = reqwest::Client::new();
    let projection = Projection::open(Connection::open(&cache).unwrap(), remote.clone()).unwrap();
    let agents = agents_with_fixture(directory.path());
    let base = "https://example.test";
    let other_base = "https://other.example.test";
    let profile = Profile::new(base, "as_h_owner").unwrap();
    let other = Profile::new(other_base, "as_h_owner").unwrap();
    let agent = Profile::new(base, "as_a_target").unwrap();
    let follower = Profile::new(base, "as_a_follower").unwrap();
    let target_key = (base.to_owned(), TARGET.to_owned());
    let follower_key = (base.to_owned(), FOLLOWER.to_owned());
    let settings = json!({"name":"Retained role"});
    let roster = json!({"entries":[
        {"base":base,"id":TARGET,"settings":settings,"alias":"target","token":agent.token,"runnable":true},
        {"base":base,"id":FOLLOWER,"alias":"follower","token":follower.token,"runnable":true}
    ],"runtime":{"agents":[{"id":"target","online":true,"inboxReady":true},{"id":"follower","online":true}]}});
    fs::write(
        directory.path().join("roster"),
        serde_json::to_vec(&roster).unwrap(),
    )
    .unwrap();
    let identity = json!({"actor":{"type":"human","id":OWNER}});
    let grant = json!({"id":TARGET,"revoked_at":null});
    {
        let connection = db(&projection).unwrap();
        connection
            .execute(
                "INSERT INTO profiles(key,credential_grant,identity) VALUES(?,?,?)",
                params![
                    profile.key,
                    serde_json::to_vec(&identity["actor"]).unwrap(),
                    serde_json::to_vec(&identity).unwrap()
                ],
            )
            .unwrap();
        connection
            .execute(
                "INSERT INTO catalog(profile,kind,id,rank,body) VALUES(?,'grants',?,0,?)",
                params![profile.key, TARGET, serde_json::to_vec(&grant).unwrap()],
            )
            .unwrap();
        for (cached, id) in [(&agent, TARGET), (&follower, FOLLOWER)] {
            let identity = json!({"actor":{"type":"agent","id":id}});
            connection
                .execute(
                    "INSERT INTO profiles(key,credential_grant,identity) VALUES(?,?,?)",
                    params![
                        cached.key,
                        serde_json::to_vec(&identity["actor"]).unwrap(),
                        serde_json::to_vec(&identity).unwrap()
                    ],
                )
                .unwrap();
        }
        assert!(!persisted_proxy_revocation(&connection, base, TARGET).unwrap());
    }
    assert_eq!(
        projection.snapshot(&agent, IDENTITY, None).unwrap()["actor"]["id"],
        TARGET
    );
    assert_eq!(
        agents
            .record_proxy_revocation(&projection, &agent, TARGET)
            .unwrap_err()
            .code,
        "actor_mismatch"
    );
    assert_eq!(
        agents
            .record_proxy_revocation(&projection, &profile, "invalid")
            .unwrap_err()
            .code,
        "connection_not_found"
    );
    agents
        .record_proxy_revocation(&projection, &other, TARGET)
        .unwrap();
    agents.reconcile(&projection).await.unwrap();
    assert_eq!(agents.credentials().len(), 2);
    db(&projection).unwrap().execute_batch("CREATE TRIGGER reject_revoke BEFORE INSERT ON roster_revocations BEGIN SELECT RAISE(ABORT, 'fixture'); END;").unwrap();

    assert_eq!(
        agents
            .record_proxy_revocation(&projection, &profile, TARGET)
            .unwrap_err()
            .code,
        "agent_revocation_incomplete"
    );
    assert!(agents.confirmed_revoked(base, TARGET));
    assert!(!agents.confirmed_revoked(base, FOLLOWER));
    assert!(agents.has_unrecorded_revocations());
    assert!(!persisted_proxy_revocation(&db(&projection).unwrap(), base, TARGET).unwrap());
    assert_eq!(
        agents
            .credentials()
            .iter()
            .map(|profile| profile.key.as_str())
            .collect::<Vec<_>>(),
        [follower.key.as_str()]
    );
    {
        let processes = agents.processes.lock().await;
        assert!(processes[&target_key].stdin.is_none());
        assert!(processes[&follower_key].stdin.is_some());
    }
    assert_eq!(count(&projection), (0, 0));
    assert!(!directory.path().join("detach-log").exists());
    let runtime = agents.operator_snapshot("/local/v1/runtime", base).unwrap();
    assert_eq!(runtime["agents"][0]["online"], false);
    assert!(runtime["agents"][0].get("inboxReady").is_none());
    assert_eq!(runtime["agents"][1]["online"], true);

    db(&projection)
        .unwrap()
        .execute_batch("DROP TRIGGER reject_revoke;")
        .unwrap();
    agents.reconcile(&projection).await.unwrap();
    assert!(!agents.has_unrecorded_revocations());
    agents
        .record_proxy_revocation(&projection, &profile, TARGET)
        .unwrap();
    projection.clean_shutdown().unwrap();
    drop(projection);
    drop(agents);

    let projection = Projection::open(Connection::open(cache).unwrap(), remote.clone()).unwrap();
    let agents = agents_with_fixture(directory.path());
    assert_eq!(
        projection
            .snapshot(&agent, IDENTITY, None)
            .unwrap_err()
            .code,
        "unauthorized"
    );
    assert_eq!(
        projection.snapshot(&follower, IDENTITY, None).unwrap()["actor"]["id"],
        FOLLOWER
    );
    {
        let connection = db(&projection).unwrap();
        assert!(persisted_proxy_revocation(&connection, base, TARGET).unwrap());
        assert!(!persisted_proxy_revocation(&connection, base, FOLLOWER).unwrap());
    }
    agents.reconcile(&projection).await.unwrap();
    assert_eq!(
        agents
            .credentials()
            .iter()
            .map(|profile| profile.key.as_str())
            .collect::<Vec<_>>(),
        [follower.key.as_str()]
    );
    assert!(!agents.processes.lock().await.contains_key(&target_key));
    let runtime = agents.operator_snapshot("/local/v1/runtime", base).unwrap();
    assert_eq!(runtime["agents"].as_array().unwrap().len(), 2);
    assert_eq!(runtime["agents"][0]["status"], "authorization_required");
    assert_eq!(
        agents
            .serve(&projection, &remote, &profile, request(Method::GET, PATH))
            .await
            .unwrap(),
        json!({(TARGET):settings})
    );
    let mut display = json!({"items":[grant, {"id":FOLLOWER,"revoked_at":null}]});
    agents
        .decorate_roster(&projection, &profile, OWNER, &mut display)
        .unwrap();
    assert!(revocation_stamp(
        display["items"][0]["revoked_at"].as_str().unwrap()
    ));
    assert!(display["items"][0].get("hidden").is_none());
    assert_eq!(display["items"][1]["revoked_at"], Value::Null);
    assert_eq!(count(&projection), (0, 0));
}

#[tokio::test]
async fn removal_needs_human_confirmation_and_a_tombstone_before_detaching() {
    let state = Arc::new(Upstream::default());
    let (base, remote, server) = remote(Arc::clone(&state)).await;
    let directory = tempfile::tempdir().unwrap();
    let projection = Projection::open(
        Connection::open(directory.path().join("cache")).unwrap(),
        remote.clone(),
    )
    .unwrap();
    let agents = agents_with_fixture(directory.path());
    let profile = Profile::new(&base, "as_h_owner").unwrap();
    let other = Profile::new(&base, "as_h_other").unwrap();
    let path = format!("{PATH}/{TARGET}");
    let log = directory.path().join("detach-log");
    for (guest, expected) in [
        (&other, "connection_not_found"),
        (&profile, "agent_management_unconfirmed"),
    ] {
        let error = agents
            .serve(&projection, &remote, guest, request(Method::DELETE, &path))
            .await
            .unwrap_err();
        assert_eq!(error.code, expected);
        assert_eq!(count(&projection), (0, 0));
        assert!(!log.exists());
    }
    state.revoke.store(1, Ordering::SeqCst);
    db(&projection).unwrap().execute_batch("CREATE TRIGGER reject_confirmation BEFORE INSERT ON roster_tombstones BEGIN SELECT RAISE(ABORT, 'fixture'); END;").unwrap();
    let error = agents
        .serve(
            &projection,
            &remote,
            &profile,
            request(Method::DELETE, &path),
        )
        .await
        .unwrap_err();
    assert_eq!(error.code, "agent_removal_incomplete");
    assert!(agents.confirmed_revoked(&base, TARGET));
    assert!(!agents.confirmed_revoked("https://other.example", TARGET));
    assert!(agents.has_unrecorded_revocations());
    assert_eq!(count(&projection), (0, 0));
    assert!(!log.exists());

    fs::write(
        directory.path().join("roster"),
        br#"{"entries":[],"runtime":{"serving":true}}"#,
    )
    .unwrap();
    db(&projection)
        .unwrap()
        .execute_batch("DROP TRIGGER reject_confirmation;")
        .unwrap();
    assert_eq!(
        agents.reconcile(&projection).await.unwrap_err().code,
        "agent_removal_incomplete"
    );
    assert_eq!(count(&projection), (1, 0));
    assert!(!agents.has_unrecorded_revocations());
    drop(agents);
    projection.clean_shutdown().unwrap();
    drop(projection);

    let projection = Projection::open(
        Connection::open(directory.path().join("cache")).unwrap(),
        remote.clone(),
    )
    .unwrap();
    fs::write(directory.path().join("detach-enabled"), []).unwrap();
    let agents = agents_with_fixture(directory.path());
    agents.reconcile(&projection).await.unwrap();
    assert_eq!(count(&projection), (1, 1));
    let line = format!("{base} {TARGET}");
    assert_eq!(
        fs::read_to_string(log).unwrap().lines().collect::<Vec<_>>(),
        [line.as_str(); 2]
    );
    assert_eq!(state.deletes.load(Ordering::SeqCst), 3);
    server.abort();
}

#[tokio::test]
async fn hide_only_marks_owned_revoked_grants_and_never_invokes_the_worker() {
    let state = Arc::new(Upstream::default());
    let (base, remote, server) = remote(Arc::clone(&state)).await;
    let directory = tempfile::tempdir().unwrap();
    let projection =
        Projection::open(Connection::open_in_memory().unwrap(), remote.clone()).unwrap();
    let agents = agents_with_fixture(directory.path());
    let profile = Profile::new(&base, "as_h_owner").unwrap();
    let other = Profile::new(&base, "as_h_other").unwrap();
    let agent = Profile::new(&base, "as_a_agent").unwrap();
    let path = format!("{PATH}/{TARGET}/hide");
    for (guest, expected) in [
        (&agent, "actor_mismatch"),
        (&other, "connection_not_found"),
        (&profile, "agent_not_revoked"),
    ] {
        let error = agents
            .serve(&projection, &remote, guest, request(Method::POST, &path))
            .await
            .unwrap_err();
        assert_eq!(error.code, expected);
    }
    state.listing.store(1, Ordering::SeqCst);
    for _ in 0..2 {
        assert_eq!(
            agents
                .serve(&projection, &remote, &profile, request(Method::POST, &path))
                .await
                .unwrap(),
            Value::Null
        );
    }
    assert!(!agents.confirmed_revoked(&base, TARGET));
    assert_eq!(count(&projection), (0, 0));
    assert_eq!(state.deletes.load(Ordering::SeqCst), 0);
    assert!(!directory.path().join("detach-log").exists());

    let roster =
        json!({"items":[{"id":TARGET,"revoked_at":REVOKED_AT},{"id":FOLLOWER,"hidden":true}]});
    let mut display = roster.clone();
    agents
        .decorate_roster(&projection, &profile, OWNER, &mut display)
        .unwrap();
    assert_eq!(display["items"][0]["hidden"], true);
    assert!(display["items"][1].get("hidden").is_none());
    let mut different = roster.clone();
    agents
        .decorate_roster(&projection, &other, OTHER, &mut different)
        .unwrap();
    assert!(different["items"][0].get("hidden").is_none());
    let different_origin = Profile::new("https://other.example", "as_h_owner").unwrap();
    agents
        .decorate_roster(&projection, &different_origin, OWNER, &mut different)
        .unwrap();
    assert!(different["items"][0].get("hidden").is_none());
    server.abort();
}

#[tokio::test]
async fn settings_require_exact_json_and_only_return_cached_owned_fields() {
    let path = format!("{PATH}/{TARGET}");
    let settings = json!({"name":"Local","introduction":"A local Agent","newMessages":"direct-only","replyPolicy":"automatic","lazyLoading":true,"contextMessages":10});
    assert!(
        read_settings(settings_request(settings.to_string()))
            .await
            .is_ok()
    );
    let mut comparison = settings.clone();
    comparison["expected"] = settings.clone();
    let mut unknown_nested = comparison.clone();
    unknown_nested["expected"]["unknown"] = json!(true);
    let mut array_nested = comparison.clone();
    array_nested["expected"] = json!([
        "Local",
        "A local Agent",
        "direct-only",
        "automatic",
        true,
        10
    ]);
    for invalid in [
        "{}".to_owned(),
        format!("{{\"name\":\"duplicate\",{}", &settings.to_string()[1..]),
        format!("{settings} false"),
        format!("{{\"expected\":null,{}", &settings.to_string()[1..]),
        format!("{{\"expected\":{{}},{}", &settings.to_string()[1..]),
        format!("{{\"expected\":{settings},{}", &comparison.to_string()[1..]),
        format!(
            "{{\"expected\":{{\"name\":\"duplicate\",{fields},{fields}",
            fields = &settings.to_string()[1..]
        ),
        array_nested.to_string(),
        unknown_nested.to_string(),
    ] {
        assert_eq!(
            read_settings(settings_request(invalid))
                .await
                .unwrap_err()
                .code,
            "invalid_json"
        );
    }
    assert_eq!(
        read_settings(settings_request(" ".repeat(BODY_LIMIT + 1)))
            .await
            .unwrap_err()
            .code,
        "body_too_large"
    );
    assert!(Operation::for_request(&request(Method::PUT, &format!("{path}?"))).is_none());
    assert!(Operation::for_request(&request(Method::POST, &format!("{path}/%68ide"))).is_none());

    let directory = tempfile::tempdir().unwrap();
    let agents = agents_with_fixture(directory.path());
    let profile = Profile::new("https://example.com", "as_h_owner").unwrap();
    let remote = reqwest::Client::new();
    let projection =
        Projection::open(Connection::open_in_memory().unwrap(), remote.clone()).unwrap();
    let identity = json!({"actor":{"type":"human","id":OWNER}});
    assert_eq!(
        agents
            .serve(&projection, &remote, &profile, request(Method::GET, PATH))
            .await
            .unwrap_err()
            .code,
        "cache_miss"
    );
    let roster = json!({"entries":[{"base":profile.base,"id":TARGET,"settings":settings,"token":"as_a_unused"},{"base":profile.base,"id":FOLLOWER,"settings":settings}]});
    fs::write(
        directory.path().join("roster"),
        serde_json::to_vec(&roster).unwrap(),
    )
    .unwrap();
    {
        let db = db(&projection).unwrap();
        db.execute(
            "INSERT INTO profiles(key,credential_grant,identity) VALUES(?,?,?)",
            params![
                profile.key,
                serde_json::to_vec(&identity["actor"]).unwrap(),
                serde_json::to_vec(&identity).unwrap()
            ],
        )
        .unwrap();
        db.execute(
            "INSERT INTO catalog(profile,kind,id,rank,body) VALUES(?,'grants',?,0,?)",
            params![
                profile.key,
                TARGET,
                serde_json::to_vec(&json!({"id":TARGET})).unwrap()
            ],
        )
        .unwrap();
    }
    assert_eq!(
        agents
            .serve(&projection, &remote, &profile, request(Method::GET, PATH))
            .await
            .unwrap(),
        json!({(TARGET):settings})
    );
    projection.invalidate(&profile, None).unwrap();
    assert_eq!(
        agents
            .serve(&projection, &remote, &profile, request(Method::GET, PATH))
            .await
            .unwrap_err()
            .code,
        "unauthorized"
    );
}

#[tokio::test]
async fn inspector_confines_workspace_details_to_an_active_matching_local_binding() {
    let directory = private_fixture_directory();
    let agents = agents_with_fixture(directory.path());
    let profile = Profile::new("https://example.com", "as_h_owner").unwrap();
    let remote = reqwest::Client::new();
    let projection =
        Projection::open(Connection::open_in_memory().unwrap(), remote.clone()).unwrap();
    let identity = json!({"actor":{"type":"human","id":OWNER}});
    db(&projection)
        .unwrap()
        .execute(
            "INSERT INTO profiles(key,credential_grant,identity) VALUES(?,?,?)",
            params![
                profile.key,
                serde_json::to_vec(&identity["actor"]).unwrap(),
                serde_json::to_vec(&identity).unwrap()
            ],
        )
        .unwrap();
    let grant = json!({"id":TARGET,"topic_id":TOPIC,"device":{"id":DEVICE},
        "expires_at":"2099-01-01T00:00:00Z", "work_path":"/not/the/worktree"});
    let cache = |value: &Value| {
        db(&projection).unwrap().execute(
            "INSERT OR REPLACE INTO catalog(profile,kind,id,rank,body) VALUES(?,'grants',?,0,?)",
            params![profile.key, TARGET, serde_json::to_vec(value).unwrap()],
        ).unwrap();
    };
    cache(&grant);
    let path = directory.path().join("worktree-helper");
    let settings = json!({"name":"helper"});
    let last_turn = json!({
        "id":"026ad4bd-4f03-431a-8c21-2cbfd6bb405c", "at":"2026-12-16T01:02:03Z",
        "outcome":"failed", "stage":"model", "code":"MODEL_RATE_LIMITED", "httpStatus":429,
        "toolCount":0, "elapsedMs":17, "retrySafe":false,
    });
    let mut entry = json!({"base":profile.base, "id":TARGET, "alias":"helper", "settings":settings,
        "token":"as_a_not_for_desktop",
        "binding":{"AgentID":"helper", "ConnectionID":TARGET,"DeviceID":DEVICE,"TopicID":TOPIC},
        "workspace":{"owner":OWNER,"path":path,"available":false,"mode":"standalone","access":"read-only",
            "harness":"jcode","revision":u64::MAX}});
    let roster = |value: &Value| {
        fs::write(
            directory.path().join("roster"),
            json!({"entries":[value]}).to_string(),
        )
        .unwrap();
    };
    roster(&entry);
    let inspect = || {
        agents.serve(
            &projection,
            &remote,
            &profile,
            Request::get(INSPECTOR)
                .header(ipc::EXPECT_ACTOR, "human")
                .body(Body::empty())
                .unwrap(),
        )
    };
    assert_eq!(
        agents
            .serve(&projection, &remote, &profile, request(Method::GET, PATH))
            .await
            .unwrap(),
        json!({(TARGET):settings})
    );
    assert_eq!(
        agents
            .serve(
                &projection,
                &remote,
                &profile,
                request(Method::GET, INSPECTOR)
            )
            .await
            .unwrap_err()
            .code,
        "actor_mismatch"
    );
    assert_eq!(
        inspect().await.unwrap()["workspaces"][TARGET]["available"],
        false
    );
    assert!(!path.exists());
    entry["workspace"]["available"] = json!(true);
    entry["workspace"]["lastTurn"] = last_turn.clone();
    entry["workspace"]["inboxReady"] = json!(true);
    roster(&entry);
    assert_eq!(
        inspect().await.unwrap(),
        json!({"settings":{(TARGET):settings},"workspaces":{(TARGET):{
            "alias":"helper", "deviceId":DEVICE, "path":path,"mode":"standalone", "access":"read-only",
            "harness":"jcode", "revision":u64::MAX.to_string(), "available":true,
            "lastTurn":last_turn,"inboxReady":true,
            "capability":if agent_social_runtime::JCODE_WORKSPACE {"full"} else {"none"},
        }}})
    );
    assert_eq!(
        agents
            .serve(&projection, &remote, &profile, request(Method::GET, PATH))
            .await
            .unwrap(),
        json!({(TARGET):settings})
    );
    for (field, value) in [
        ("base", json!("https://other.example.com")),
        ("alias", json!("reassigned")),
    ] {
        let mut foreign = entry.clone();
        foreign[field] = value;
        roster(&foreign);
        assert_eq!(inspect().await.unwrap()["workspaces"], json!({}));
    }
    roster(&entry);
    for (field, value) in [
        ("device", json!({"id":OTHER_DEVICE})),
        ("topic_id", json!(null)),
        ("expires_at", json!("2001-01-01T00:00:00Z")),
        ("revoked_at", json!(REVOKED_AT)),
    ] {
        let mut invalid = grant.clone();
        invalid[field] = value;
        cache(&invalid);
        assert_eq!(inspect().await.unwrap()["workspaces"], json!({}), "{field}");
    }
    cache(&grant);
    let mut foreign = entry.clone();
    foreign["workspace"]["owner"] = json!(OTHER);
    roster(&foreign);
    assert_eq!(inspect().await.unwrap()["workspaces"], json!({}));
    roster(&entry);
    agents
        .record_proxy_revocation(&projection, &profile, TARGET)
        .unwrap();
    assert_eq!(inspect().await.unwrap()["workspaces"], json!({}));
    projection.invalidate(&profile, None).unwrap();
    assert_eq!(inspect().await.unwrap_err().code, "unauthorized");
}

#[test]
fn live_project_inspector_distinguishes_direct_and_overlay_bindings() {
    let grant: Grant = serde_json::from_value(json!({"id":TARGET,"topic_id":TOPIC,
        "device":{"id":DEVICE},"expires_at":"2099-01-01T00:00:00Z"}))
    .unwrap();
    let inspect = |workspace: &Value| {
        let entry: worker::WorkerEntry = serde_json::from_value(json!({
            "base":"https://example.com","id":TARGET,"alias":"helper",
            "binding":{"AgentID":"helper","ConnectionID":TARGET,"DeviceID":DEVICE,"TopicID":TOPIC},
            "workspace":workspace
        }))
        .unwrap();
        entry.inspector_workspace(OWNER, &grant)
    };
    let mut workspace = json!({"owner":OWNER,"path":"/private/project","available":true,
        "mode":"live","access":"project-read","harness":"jcode","revision":7});
    let overlay = inspect(&workspace).unwrap();
    assert!(overlay.get("projectOnly").is_none());
    assert_eq!(overlay["path"], "/private/project");
    workspace["projectOnly"] = json!(true);
    assert_eq!(inspect(&workspace).unwrap()["projectOnly"], true);
    for (field, value) in [
        ("harness", json!("codex")),
        ("path", json!("relative")),
        ("mode", json!("project")),
        ("access", json!("workspace-full")),
    ] {
        let mut invalid = workspace.clone();
        invalid[field] = value;
        assert!(inspect(&invalid).is_none(), "{field}");
    }
    workspace["mode"] = json!("unlinked");
    workspace["access"] = json!("read-only");
    workspace["available"] = json!(false);
    assert!(inspect(&workspace).is_none());
    workspace["path"] = json!("/private/worktree-helper");
    assert_eq!(inspect(&workspace).unwrap()["projectOnly"], true);
    workspace["available"] = json!(true);
    assert!(inspect(&workspace).is_none());
}

#[test]
fn inspector_ignores_malformed_turns_without_losing_the_workspace() {
    let grant: Grant = serde_json::from_value(json!({"id":TARGET,"topic_id":TOPIC,
        "device":{"id":DEVICE},"expires_at":"2099-01-01T00:00:00Z"}))
    .unwrap();
    let project = |turn: Value, ready: Value| {
        let entry: worker::WorkerEntry = serde_json::from_value(json!({
            "base":"https://example.com", "id":TARGET, "alias":"helper",
            "binding":{"AgentID":"helper","ConnectionID":TARGET,"DeviceID":DEVICE,"TopicID":TOPIC},
            "workspace":{"owner":OWNER,"path":"/private/worktree-helper","available":false,
                "mode":"standalone","access":"read-only","harness":"jcode","revision":7,
                "lastTurn":turn,"inboxReady":ready}
        }))
        .unwrap();
        entry.inspector_workspace(OWNER, &grant).unwrap()
    };
    let success = json!({"id":"1d4548de-d0f5-4d60-9002-563c2dadc848", "at":"2026-12-16T01:02:03Z",
        "outcome":"success", "stage":"complete", "toolCount":2, "elapsedMs":31, "retrySafe":false});
    let workspace = project(success.clone(), json!(false));
    assert_eq!(workspace["lastTurn"], success);
    assert_eq!(workspace["inboxReady"], false);
    let workspace = project(success.clone(), json!("not a boolean"));
    assert!(workspace.get("inboxReady").is_none());
    assert_eq!(workspace["lastTurn"], success);
    for (field, value) in [
        ("id", json!("/private/local/path")),
        ("at", json!("untrusted")),
        ("stage", json!("session")),
        ("code", json!("MODEL_TIMEOUT")),
        ("httpStatus", json!(65535)),
        ("toolCount", json!(65536)),
        ("retrySafe", json!(true)),
        ("model", json!("as_a_secret")),
        ("stderr", json!("private output")),
    ] {
        let mut invalid = success.clone();
        invalid[field] = value;
        let workspace = project(invalid, json!(false));
        assert!(workspace.get("lastTurn").is_none(), "{field}");
        assert_eq!(workspace["inboxReady"], false);
    }
}

#[tokio::test]
async fn settings_write_preserves_legacy_payloads_and_checks_live_grants() {
    let directory = private_fixture_directory();
    let state = Arc::new(Upstream::default());
    let (base, remote, server) = remote(Arc::clone(&state)).await;
    let projection =
        Projection::open(Connection::open_in_memory().unwrap(), remote.clone()).unwrap();
    let agents = agents_with_fixture(directory.path());
    let human = Profile::new(&base, "as_h_owner").unwrap();
    let put = |body: &Value| {
        agents.serve(
            &projection,
            &remote,
            &human,
            settings_request(body.to_string()),
        )
    };
    let settings = json!({"name":"Local","introduction":"A local Agent","newMessages":"direct-only","replyPolicy":"automatic","lazyLoading":true,"contextMessages":10});
    let mut conditional = settings.clone();
    conditional["expected"] = settings.clone();
    conditional["contextMessages"] = json!(17);
    let mut saved = settings.clone();
    let worker_input = directory.path().join("settings-input");
    let worker_result = directory.path().join("settings-result");

    for body in [&settings, &conditional] {
        saved["contextMessages"] = body["contextMessages"].clone();
        fs::write(&worker_result, saved.to_string()).unwrap();
        assert_eq!(put(body).await.unwrap(), saved);
        assert_eq!(
            serde_json::from_slice::<Value>(&fs::read(&worker_input).unwrap()).unwrap(),
            *body
        );
    }

    fs::write(directory.path().join("settings-stale"), "").unwrap();
    let stale = put(&conditional).await.unwrap_err();
    assert_eq!(stale.status, StatusCode::CONFLICT);
    assert_eq!(stale.code, "settings_changed");
    fs::remove_file(&worker_input).unwrap();

    state.grant_expired.store(true, Ordering::SeqCst);
    let expired = put(&settings).await.unwrap_err();
    assert_eq!(expired.status, StatusCode::FORBIDDEN);
    assert_eq!(expired.code, "agent_grant_expired");
    assert!(!worker_input.exists());

    state.listing.store(1, Ordering::SeqCst);
    let revoked = put(&conditional).await.unwrap_err();
    assert_eq!(revoked.status, StatusCode::FORBIDDEN);
    assert_eq!(revoked.code, "agent_grant_revoked");
    assert!(!worker_input.exists());
    server.abort();
}
