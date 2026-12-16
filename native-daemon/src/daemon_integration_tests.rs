use std::fs::Permissions;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use agent_social_runtime::llm;
use axum::body::Body;
use axum::http::{HeaderValue, Method, Request, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::serve::Listener;
use axum::{Json, Router};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use futures_util::FutureExt;
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::net::TcpListener;
use tokio::sync::{Notify, oneshot};
use tokio::task::JoinHandle;
use tokio::time::timeout;

use super::{Daemon, MODEL_CHECK, Profile, SocketFile, database, ipc, route};
use crate::{VERSION, agents::Agents, projection::Projection};

#[cfg(all(target_os = "macos", feature = "worker-candidate"))]
#[path = "../tests/support/jcode_acceptance.rs"]
mod jcode_acceptance;

const DEADLINE: Duration = Duration::from_secs(5);
const TOKEN: &str = "as_a_AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";
const OTHER_TOKEN: &str = "as_a_BBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBB";
const AGENT: &str = "agtc_00000000000000000000000000000001";
const TOPIC: &str = "topic_00000000000000000000000000000001";
const CONVERSATION: &str = "conv_00000000000000000000000000000001";
const HISTORY: &str = "/v1/topics/topic_00000000000000000000000000000001/messages";
const TEXT: &str = "only in the authorized test snapshot";

struct Server {
    stop: Option<oneshot::Sender<()>>,
    task: JoinHandle<()>,
}

impl Server {
    fn start(listener: impl Listener<Addr: std::fmt::Debug>, app: Router) -> Self {
        let (stop, wait) = oneshot::channel();
        let task = tokio::spawn(async move {
            axum::serve(listener, app)
                .with_graceful_shutdown(async {
                    let _ = wait.await;
                })
                .await
                .unwrap();
        });
        Self {
            stop: Some(stop),
            task,
        }
    }

    async fn shutdown(&mut self) {
        self.stop.take().unwrap().send(()).unwrap();
        timeout(DEADLINE, &mut self.task).await.unwrap().unwrap();
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.task.abort();
    }
}

struct Local {
    server: Server,
    _socket: SocketFile,
    state: Arc<Daemon>,
    client: reqwest::Client,
}

impl Local {
    fn start(directory: &Path) -> Self {
        Self::with_agents(directory, Agents::new(directory.to_owned()))
    }

    fn with_agents(directory: &Path, agents: Agents) -> Self {
        Self::with_router(directory, agents, |state| {
            Router::new().fallback(route).with_state(state)
        })
    }

    fn with_router(
        directory: &Path,
        agents: Agents,
        router: impl FnOnce(Arc<Daemon>) -> Router,
    ) -> Self {
        ipc::private_dir(directory, false).unwrap();
        let (socket, listener) = SocketFile::bind(directory).unwrap();
        let remote = http().build().unwrap();
        let state = Arc::new(Daemon {
            projection: Projection::open(database(directory).unwrap(), remote.clone()).unwrap(),
            agents,
            remote,
            info: json!({"version":VERSION, "protocol":1, "instance":"integration-fixture", "pid":std::process::id(), "managed_enrollment":true}),
            wake: Notify::new(),
            scheduled: Mutex::default(),
        });
        let server = Server::start(listener, router(state.clone()));
        let client = http()
            .unix_socket(ipc::private_socket(directory).unwrap())
            .build()
            .unwrap();
        Self {
            server,
            _socket: socket,
            state,
            client,
        }
    }

    fn request(&self, method: Method, path: &str) -> reqwest::RequestBuilder {
        self.client
            .request(method, format!("http://{}{path}", ipc::HOST))
            .header(header::HOST, ipc::HOST)
    }

    fn api(&self, method: Method, path: &str, base: &str) -> reqwest::RequestBuilder {
        self.request(method, path)
            .header(ipc::API_BASE, base)
            .header(ipc::EXPECT_ACTOR, "agent")
    }

    async fn snapshot(&self, base: &str, token: &str) -> reqwest::Response {
        self.api(Method::GET, HISTORY, base)
            .bearer_auth(token)
            .header(ipc::SNAPSHOT, "snapshot")
            .send()
            .await
            .unwrap()
    }

    async fn sync(&self, base: &str) -> reqwest::Response {
        self.api(Method::POST, "/local/v1/sync", base)
            .bearer_auth(TOKEN)
            .send()
            .await
            .unwrap()
    }

    async fn shutdown(mut self) {
        self.server.shutdown().await;
        self.state.projection.clean_shutdown().unwrap();
    }
}

fn http() -> reqwest::ClientBuilder {
    reqwest::Client::builder()
        .connect_timeout(DEADLINE)
        .timeout(DEADLINE)
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never())
        .no_proxy()
}

fn directory() -> TempDir {
    tempfile::Builder::new()
        .prefix("as-it-")
        .permissions(Permissions::from_mode(0o700))
        .tempdir_in(std::fs::canonicalize("/tmp").unwrap())
        .unwrap()
}

async fn upstream(app: Router) -> (String, Server) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    (base, Server::start(listener, app))
}

fn cursor(sequence: u64) -> String {
    URL_SAFE_NO_PAD.encode(format!("{TOPIC}|{sequence}"))
}

fn message(sequence: u64) -> Value {
    json!({"message_id":format!("msg_{sequence:032x}"), "conversation_id":CONVERSATION,
           "sequence":sequence, "created_at":chrono::Utc::now(), "payload":{"text":TEXT}})
}

fn api_failure(status: StatusCode, code: &'static str) -> Response {
    (
        status,
        [(ipc::ERROR_CODE, code)],
        Json(json!({"error":{"code":code}})),
    )
        .into_response()
}

async fn fixture(request: Request<Body>) -> Response {
    assert_eq!(request.method(), Method::GET);
    assert_eq!(
        request.headers()[header::AUTHORIZATION],
        format!("Bearer {TOKEN}")
    );
    assert_eq!(request.headers()[ipc::EXPECT_ACTOR], "agent");
    let value = match request.uri().path() {
        "/v1/agent/status" => json!({"actor":{"type":"agent", "id":AGENT, "topic_id":TOPIC,
            "scopes":["conversation.read"]}}),
        "/v1/messages/recent" => json!({"threads":[{"kind":"topic", "id":TOPIC,
            "conversation_id":CONVERSATION, "history_revision":0, "items":[message(1)],
            "sync_cursor":cursor(1)}]}),
        path => panic!("unexpected fixture request to {path}"),
    };
    ([(ipc::ACTOR, "agent")], Json(value)).into_response()
}

fn assert_envelope(response: &reqwest::Response) {
    assert_eq!(response.headers()[ipc::PROTOCOL], "1");
    assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
}

async fn ok_json(response: reqwest::Response) -> Value {
    assert_envelope(&response);
    let status = response.status();
    let value = response.json::<Value>().await.unwrap();
    assert_eq!(status, StatusCode::OK, "{value}");
    value
}

async fn assert_error(response: reqwest::Response, status: StatusCode, code: &str) {
    assert_envelope(&response);
    assert_eq!(response.status(), status);
    assert_eq!(response.headers()[ipc::ERROR_CODE], code);
    assert_eq!(
        response.json::<Value>().await.unwrap()["error"]["code"],
        code
    );
}

const MODEL_HUMAN: &str = "as_h_model_settings_fixture";
const MODEL_ORIGIN: &str = "http://127.0.0.1:9";
const TOOL_CHECK: &str = "/local/v1/model/check-tools";
const MODEL_KEY: &str = "model-settings-fixture-secret";

async fn isolated_model_config(test: &str) -> Option<PathBuf> {
    const ISOLATED_CONFIG: &str = "AGENT_SOCIAL_TEST_MODEL_CONFIG";
    if let Some(config) = std::env::var_os(ISOLATED_CONFIG) {
        assert_eq!(
            std::env::var_os("AGENT_SOCIAL_CONFIG_DIR").as_deref(),
            Some(config.as_os_str())
        );
        return Some(config.into());
    }
    let config = directory();
    let output = timeout(
        DEADLINE * 3,
        tokio::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", &format!("daemon::integration_tests::{test}")])
            .env_clear()
            .env("HOME", config.path())
            .env(ISOLATED_CONFIG, config.path())
            .env("AGENT_SOCIAL_CONFIG_DIR", config.path())
            .kill_on_drop(true)
            .output(),
    )
    .await
    .unwrap()
    .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success() && stdout.contains("1 passed;"),
        "{stdout}\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    None
}

fn save_model_session(directory: &Path, base: &str) -> ipc::Sessions {
    let sessions = ipc::Sessions::at(directory.to_owned());
    sessions
        .write(
            base,
            &ipc::Session {
                token: MODEL_HUMAN.into(),
                expires_at: "2099-01-01T00:00:00Z".parse().unwrap(),
            },
        )
        .unwrap();
    sessions
}

fn human_model_request(
    local: &Local,
    base: &str,
    method: Method,
    path: &str,
) -> reqwest::RequestBuilder {
    local
        .request(method, path)
        .header(ipc::API_BASE, base)
        .header(ipc::EXPECT_ACTOR, "human")
        .bearer_auth(MODEL_HUMAN)
}

#[tokio::test]
async fn local_model_owner_and_human_auth() {
    let Some(config) = isolated_model_config("local_model_owner_and_human_auth").await else {
        return;
    };
    let directory = directory();
    let local = Local::start(directory.path());
    let calls = Arc::new(AtomicUsize::new(0));
    let (base, mut remote) = upstream(Router::new().fallback({
        let calls = calls.clone();
        move || {
            calls.fetch_add(1, Ordering::SeqCst);
            async { StatusCode::SERVICE_UNAVAILABLE }
        }
    }))
    .await;
    let put = json!({"model":"fixture-model", "manual":{
        "format":"openai", "base_url":"https://model.invalid/v1", "key":MODEL_KEY
    }});
    let status = local.request(Method::GET, llm::ROUTE).send().await.unwrap();
    assert!(!status.headers().contains_key(ipc::ACTOR));
    let status = ok_json(status).await;
    assert_eq!(status["env_file"], json!(config.join("jcode.env")));
    assert_eq!(status["status"], "missing");
    assert!(status["default_model"].is_null());

    for (method, path) in [
        (Method::GET, llm::ROUTE),
        (Method::PUT, llm::ROUTE),
        (Method::POST, MODEL_CHECK),
        (Method::POST, TOOL_CHECK),
    ] {
        if method != Method::GET {
            assert_error(
                local.request(method.clone(), path).send().await.unwrap(),
                StatusCode::UNAUTHORIZED,
                "unauthorized",
            )
            .await;
        }
        assert_error(
            local
                .api(method, path, &base)
                .bearer_auth(TOKEN)
                .send()
                .await
                .unwrap(),
            StatusCode::FORBIDDEN,
            "actor_mismatch",
        )
        .await;
    }

    let human = |method, path| human_model_request(&local, &base, method, path);
    let save = || human(Method::PUT, llm::ROUTE).json(&put);
    assert_error(
        human(Method::POST, TOOL_CHECK).send().await.unwrap(),
        StatusCode::CONFLICT,
        "session_changed",
    )
    .await;
    assert_error(
        save().send().await.unwrap(),
        StatusCode::CONFLICT,
        "session_changed",
    )
    .await;
    let sessions = save_model_session(&config, &base);
    let tools = human(Method::POST, TOOL_CHECK).send().await.unwrap();
    assert_eq!(tools.headers()[ipc::ACTOR], "human");
    assert_eq!(ok_json(tools).await, json!({"status":"missing"}));
    assert_eq!(
        ok_json(human(Method::POST, MODEL_CHECK).send().await.unwrap()).await,
        status
    );
    assert_error(
        human_model_request(&local, MODEL_ORIGIN, Method::PUT, llm::ROUTE)
            .json(&put)
            .send()
            .await
            .unwrap(),
        StatusCode::CONFLICT,
        "session_changed",
    )
    .await;
    let response = save().send().await.unwrap();
    assert_eq!(response.headers()[ipc::ACTOR], "human");
    let saved = ok_json(response).await;
    assert_eq!(saved["status"], "unverified");
    assert_eq!(saved["provider"]["model"], "fixture-model");
    assert_eq!(saved["manual"]["base_url"], "https://model.invalid/v1");
    assert!(!saved.to_string().contains(MODEL_KEY));

    let status = human(Method::GET, llm::ROUTE).send().await.unwrap();
    assert_eq!(status.headers()[ipc::ACTOR], "human");
    assert_eq!(ok_json(status).await, saved);
    sessions.forget(&base, MODEL_HUMAN).unwrap();
    assert_error(
        human(Method::POST, MODEL_CHECK).send().await.unwrap(),
        StatusCode::CONFLICT,
        "session_changed",
    )
    .await;
    assert_eq!(
        ok_json(local.request(Method::GET, llm::ROUTE).send().await.unwrap()).await,
        saved
    );
    assert!(local.state.scheduled.lock().unwrap().is_empty());
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    local.shutdown().await;
    remote.shutdown().await;
}

#[tokio::test]
async fn local_model_validates_request_bodies() {
    let Some(config) = isolated_model_config("local_model_validates_request_bodies").await else {
        return;
    };
    let directory = directory();
    let local = Local::start(directory.path());
    save_model_session(&config, MODEL_ORIGIN);
    let human = |method, path| human_model_request(&local, MODEL_ORIGIN, method, path);
    let put = || human(Method::PUT, llm::ROUTE);
    let saved = ok_json(
        put()
            .json(&json!({"model":"kept-model", "manual":null}))
            .send()
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(saved["default_model"], "kept-model");
    let oversized =
        futures_util::stream::iter([Ok::<_, std::io::Error>(vec![b' '; llm::LIMIT as usize + 1])]);
    for (request, status, code) in [
        (
            put().body("{}"),
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "invalid_content_type",
        ),
        (
            put()
                .header(header::CONTENT_TYPE, "application/json")
                .header(header::CONTENT_TYPE, "text/plain")
                .body("{}"),
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "invalid_content_type",
        ),
        (
            put()
                .header(header::CONTENT_TYPE, "application/json")
                .body(reqwest::Body::wrap_stream(oversized)),
            StatusCode::PAYLOAD_TOO_LARGE,
            "body_too_large",
        ),
        (
            put().json(&json!({})),
            StatusCode::BAD_REQUEST,
            "invalid_json",
        ),
        (
            put().json(&json!({"model":null, "manual":null, "unexpected":MODEL_KEY})),
            StatusCode::BAD_REQUEST,
            "invalid_json",
        ),
        (
            put().json(&json!({"model":"contains whitespace", "manual":null})),
            StatusCode::BAD_REQUEST,
            "invalid_model_settings",
        ),
        (
            human(Method::POST, MODEL_CHECK).body(MODEL_KEY),
            StatusCode::BAD_REQUEST,
            "invalid_request",
        ),
        (
            human(Method::POST, TOOL_CHECK).json(&json!({"model":"custom","path":"."})),
            StatusCode::BAD_REQUEST,
            "invalid_request",
        ),
        (
            human(Method::POST, "/local/v1/model/check-tools?url=custom"),
            StatusCode::BAD_REQUEST,
            "invalid_request",
        ),
        (
            human(Method::POST, TOOL_CHECK).header(ipc::SNAPSHOT, "snapshot"),
            StatusCode::BAD_REQUEST,
            "invalid_request",
        ),
        (
            human(Method::GET, TOOL_CHECK),
            StatusCode::NOT_FOUND,
            "not_found",
        ),
        (
            local
                .request(Method::GET, llm::ROUTE)
                .header(ipc::EXPECT_ACTOR, "human"),
            StatusCode::FORBIDDEN,
            "actor_mismatch",
        ),
    ] {
        assert_error(request.send().await.unwrap(), status, code).await;
    }
    assert_eq!(
        ok_json(local.request(Method::GET, llm::ROUTE).send().await.unwrap()).await,
        saved
    );
    local.shutdown().await;
}

#[tokio::test]
async fn local_model_catalog_is_authenticated_read_only_and_body_bounded() {
    let Some(config) =
        isolated_model_config("local_model_catalog_is_authenticated_read_only_and_body_bounded")
            .await
    else {
        return;
    };
    let directory = directory();
    let local = Local::start(directory.path());
    let path = "/local/v1/model/catalog";
    let draft = json!({"format":"openai","base_url":"https://model.invalid/v1"});
    let post = || human_model_request(&local, MODEL_ORIGIN, Method::POST, path);
    assert_error(
        local
            .request(Method::POST, path)
            .json(&draft)
            .send()
            .await
            .unwrap(),
        StatusCode::UNAUTHORIZED,
        "unauthorized",
    )
    .await;
    assert_error(
        local
            .api(Method::POST, path, MODEL_ORIGIN)
            .bearer_auth(TOKEN)
            .json(&draft)
            .send()
            .await
            .unwrap(),
        StatusCode::FORBIDDEN,
        "actor_mismatch",
    )
    .await;
    assert_error(
        post().json(&draft).send().await.unwrap(),
        StatusCode::CONFLICT,
        "session_changed",
    )
    .await;
    let sessions = save_model_session(&config, MODEL_ORIGIN);
    let saved = ok_json(
        human_model_request(&local, MODEL_ORIGIN, Method::PUT, llm::ROUTE)
            .json(&json!({"model":"kept-model","manual":null}))
            .send()
            .await
            .unwrap(),
    )
    .await;
    let settings = std::fs::read(config.join("llm-settings.json")).unwrap();
    assert_error(
        post().json(&draft).send().await.unwrap(),
        StatusCode::BAD_REQUEST,
        "model_catalog_key_required",
    )
    .await;
    for (request, status, code) in [
        (post().body("{}"), StatusCode::UNSUPPORTED_MEDIA_TYPE, "invalid_content_type"),
        (post().json(&json!({})), StatusCode::BAD_REQUEST, "invalid_json"),
        (post().json(&json!({"format":"openai","base_url":"https://model.invalid/v1","model":"not-allowed","key":MODEL_KEY})), StatusCode::BAD_REQUEST, "invalid_json"),
        (post().header(header::CONTENT_TYPE, "application/json").body(vec![b' '; llm::LIMIT as usize + 1]), StatusCode::PAYLOAD_TOO_LARGE, "body_too_large"),
        (human_model_request(&local, MODEL_ORIGIN, Method::POST, "/local/v1/model/catalog?next=bad").json(&draft), StatusCode::BAD_REQUEST, "invalid_request"),
    ] {
        assert_error(request.send().await.unwrap(), status, code).await;
    }
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let connection = json!({"format":"anthropic","base_url":format!("https://{}", listener.local_addr().unwrap()),"key":MODEL_KEY});
    let (response, ()) = timeout(DEADLINE, async {
        tokio::join!(post().json(&connection).send(), async {
            let socket = listener.accept().await.unwrap();
            // Catalog discovery must not keep the session lock or mutate inference health.
            assert!(sessions.try_hold(MODEL_ORIGIN).is_ok());
            assert!(!config.join("llm-health.json").exists());
            drop(socket);
        })
    })
    .await
    .unwrap();
    assert_error(
        response.unwrap(),
        StatusCode::BAD_GATEWAY,
        "model_catalog_unavailable",
    )
    .await;
    assert_eq!(
        std::fs::read(config.join("llm-settings.json")).unwrap(),
        settings
    );
    assert!(!config.join("llm-health.json").exists());
    assert_eq!(
        ok_json(local.request(Method::GET, llm::ROUTE).send().await.unwrap()).await,
        saved
    );

    let (response, ()) = timeout(DEADLINE, async {
        tokio::join!(post().json(&connection).send(), async {
            let socket = listener.accept().await.unwrap();
            sessions.forget(MODEL_ORIGIN, MODEL_HUMAN).unwrap();
            drop(socket);
        })
    })
    .await
    .unwrap();
    assert_error(response.unwrap(), StatusCode::CONFLICT, "session_changed").await;
    assert!(local.state.scheduled.lock().unwrap().is_empty());
    local.shutdown().await;
}

#[tokio::test]
async fn local_model_tool_check_is_ephemeral_and_discards_stale_results() {
    let Some(config) =
        isolated_model_config("local_model_tool_check_is_ephemeral_and_discards_stale_results")
            .await
    else {
        return;
    };
    let directory = directory();
    let local = Local::start(directory.path());
    let sessions = save_model_session(&config, MODEL_ORIGIN);
    let human = |method, path| human_model_request(&local, MODEL_ORIGIN, method, path);
    let probe = || human(Method::POST, TOOL_CHECK).send();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let provider_base = format!("https://{}/v1", listener.local_addr().unwrap());
    let env_file = config.join("jcode.env");
    std::fs::write(
        &env_file,
        format!("ANTHROPIC_API_KEY={MODEL_KEY}\nANTHROPIC_BASE_URL={provider_base}\n"),
    )
    .unwrap();
    std::fs::set_permissions(&env_file, Permissions::from_mode(0o600)).unwrap();
    assert_eq!(
        ok_json(probe().await.unwrap()).await,
        json!({"status":"model_missing"})
    );
    std::fs::write(&env_file, "invalid").unwrap();
    assert_eq!(
        ok_json(probe().await.unwrap()).await,
        json!({"status":"invalid"})
    );
    std::fs::remove_file(env_file).unwrap();
    let save = |model| {
        human(Method::PUT, llm::ROUTE).json(&json!({"model":model,"manual":{
            "format":"openai","base_url":provider_base,"key":MODEL_KEY
        }}))
    };
    let saved = ok_json(save("first").send().await.unwrap()).await;
    assert_eq!(saved["status"], "unverified");
    assert!(listener.accept().now_or_never().is_none());
    let (response, ()) = timeout(DEADLINE, async {
        tokio::join!(probe(), async {
            let socket = listener.accept().await.unwrap();
            assert!(sessions.try_hold(MODEL_ORIGIN).is_ok());
            drop(socket);
        })
    })
    .await
    .unwrap();
    assert_eq!(
        ok_json(response.unwrap()).await,
        json!({"status":"unavailable"})
    );
    assert_eq!(
        ok_json(human(Method::GET, llm::ROUTE).send().await.unwrap()).await,
        saved
    );
    assert!(!config.join("llm-health.json").exists());

    for code in ["model_settings_changed", "session_changed"] {
        let (response, ()) = timeout(DEADLINE, async {
            tokio::join!(probe(), async {
                let socket = listener.accept().await.unwrap();
                if code == "model_settings_changed" {
                    ok_json(save("second").send().await.unwrap()).await;
                } else {
                    sessions.forget(MODEL_ORIGIN, MODEL_HUMAN).unwrap();
                }
                drop(socket);
            })
        })
        .await
        .unwrap();
        assert_error(response.unwrap(), StatusCode::CONFLICT, code).await;
    }
    assert!(!config.join("llm-health.json").exists());
    assert!(local.state.scheduled.lock().unwrap().is_empty());
    local.shutdown().await;
}

#[tokio::test]
async fn local_model_health_is_fingerprinted() {
    let Some(config) = isolated_model_config("local_model_health_is_fingerprinted").await else {
        return;
    };
    let directory = directory();
    let local = Local::start(directory.path());
    let sessions = save_model_session(&config, MODEL_ORIGIN);
    let human = |method, path| human_model_request(&local, MODEL_ORIGIN, method, path);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let provider_base = format!("https://{}/v1", listener.local_addr().unwrap());
    let save = |model, key| {
        human(Method::PUT, llm::ROUTE).json(&json!({"model":model, "manual":{
            "format":"openai", "base_url":provider_base, "key":key
        }}))
    };
    let saved = ok_json(save("first", Some(MODEL_KEY)).send().await.unwrap()).await;
    assert_eq!(saved["status"], "unverified");
    assert!(listener.accept().now_or_never().is_none());

    let (response, ()) = timeout(DEADLINE, async {
        tokio::join!(human(Method::POST, MODEL_CHECK).send(), async {
            let socket = listener.accept().await.unwrap();
            assert!(sessions.try_hold(MODEL_ORIGIN).is_ok());
            drop(socket);
        })
    })
    .await
    .unwrap();
    let checked = ok_json(response.unwrap()).await;
    assert_eq!(checked["status"], "unavailable");
    assert_eq!(checked["provider"]["model"], "first");
    assert!(!checked.to_string().contains(MODEL_KEY));
    assert_eq!(
        ok_json(human(Method::GET, llm::ROUTE).send().await.unwrap()).await,
        checked
    );

    let (response, changed) = timeout(DEADLINE, async {
        tokio::join!(human(Method::POST, MODEL_CHECK).send(), async {
            let socket = listener.accept().await.unwrap();
            let changed = ok_json(save("second", None).send().await.unwrap()).await;
            drop(socket);
            changed
        })
    })
    .await
    .unwrap();
    assert_error(
        response.unwrap(),
        StatusCode::CONFLICT,
        "model_settings_changed",
    )
    .await;
    assert_eq!(changed["status"], "unverified");
    assert_eq!(changed["provider"]["model"], "second");
    assert_eq!(
        ok_json(human(Method::GET, llm::ROUTE).send().await.unwrap()).await,
        changed
    );

    std::fs::write(config.join("llm-settings.json"), b"invalid").unwrap();
    let invalid = ok_json(human(Method::POST, MODEL_CHECK).send().await.unwrap()).await;
    assert_eq!(invalid["status"], "invalid");
    assert!(invalid["provider"].is_null());
    assert!(listener.accept().now_or_never().is_none());
    local.shutdown().await;
}

#[tokio::test]
async fn tracking_a_due_profile_does_not_keep_the_sync_loop_awake() {
    let directory = directory();
    let local = Local::start(directory.path());
    let state = &local.state;
    let profile = Profile::new("http://127.0.0.1:1234", TOKEN).unwrap();

    state.schedule(&profile, false);
    assert_eq!(state.wake.notified().now_or_never(), Some(()));
    state.schedule(&profile, false);
    assert_eq!(state.wake.notified().now_or_never(), None);

    state.wake_scheduled(&profile.key);
    assert_eq!(state.wake.notified().now_or_never(), Some(()));
    state.schedule(&profile, true);
    assert_eq!(state.wake.notified().now_or_never(), Some(()));
    assert_eq!(state.wake.notified().now_or_never(), None);
    local.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn shutdown_drains_scheduled_sync_before_marking_projection_clean() {
    let pending = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let (base, mut remote) = upstream(Router::new().fallback({
        let pending = pending.clone();
        let release = release.clone();
        move |request: Request<Body>| {
            let pending = pending.clone();
            let release = release.clone();
            async move {
                match request.uri().path() {
                    "/v1/messages/recent" => {
                        pending.notify_one();
                        release.notified().await;
                    }
                    "/v1/realtime/token" => return StatusCode::SERVICE_UNAVAILABLE.into_response(),
                    _ => {}
                }
                fixture(request).await
            }
        }
    }))
    .await;
    let directory = directory();
    let local = Local::start(directory.path());
    local
        .state
        .schedule(&Profile::new(&base, TOKEN).unwrap(), true);
    let (stop, wait) = oneshot::channel();
    let background = tokio::spawn(local.state.clone().sync_loop(None, wait));
    timeout(DEADLINE, pending.notified()).await.unwrap();
    assert!(local.state.projection.clean_shutdown().is_err());

    stop.send(()).unwrap();
    timeout(DEADLINE, background).await.unwrap().unwrap();
    local.shutdown().await;
    release.notify_one();
    remote.shutdown().await;
}

async fn assert_history(response: reqwest::Response) {
    assert_eq!(response.headers()[ipc::ACTOR], "agent");
    let value = ok_json(response).await;
    let items = value["items"].as_array().unwrap();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0]["payload"]["text"], TEXT);
    assert_eq!(value["sync_cursor"], cursor(1));
}

#[tokio::test]
async fn explicit_snapshot_is_profile_scoped_and_survives_clean_offline_restart() {
    let directory = directory();
    let (base, mut remote) = upstream(Router::new().fallback(fixture)).await;
    let local = Local::start(directory.path());
    let info = ok_json(
        local
            .request(Method::GET, "/local/v1/info")
            .send()
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(info["protocol"], 1);
    assert_eq!(info["version"], VERSION);
    assert_eq!(info["instance"], "integration-fixture");
    assert_eq!(info["pid"], std::process::id());
    ok_json(local.sync(&base).await).await;
    assert_history(local.snapshot(&format!("{base}/"), TOKEN).await).await;
    let different_origin = base.replacen("127.0.0.1", "localhost", 1);
    for (origin, token) in [(&base, OTHER_TOKEN), (&different_origin, TOKEN)] {
        assert_error(
            local.snapshot(origin, token).await,
            StatusCode::NOT_FOUND,
            "cache_miss",
        )
        .await;
    }
    remote.shutdown().await;
    local.shutdown().await;

    let reopened = Local::start(directory.path());
    let online = reopened
        .api(Method::GET, HISTORY, &base)
        .bearer_auth(TOKEN)
        .send()
        .await
        .unwrap();
    assert_error(online, StatusCode::BAD_GATEWAY, "network_error").await;
    assert_history(reopened.snapshot(&base, TOKEN).await).await;
    reopened.shutdown().await;
}

#[tokio::test]
async fn confirmed_revocation_survives_restart_and_fences_a_late_history_page() {
    let pending = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let app = Router::new().fallback({
        let pending = pending.clone();
        let release = release.clone();
        move |request: Request<Body>| {
            let pending = pending.clone();
            let release = release.clone();
            async move {
                match request.uri().path() {
                    HISTORY => {
                        assert!(request.uri().query().unwrap_or_default().contains(&format!("cursor={}", cursor(1))));
                        pending.notify_one();
                        release.notified().await;
                        ([(ipc::ACTOR, "agent")], Json(json!({"items":[message(2)], "sync_cursor":cursor(2), "has_more":false}))).into_response()
                    }
                    "/v1/me" => api_failure(StatusCode::UNAUTHORIZED, "unauthorized"),
                    _ => fixture(request).await,
                }
            }
        }
    });
    let directory = directory();
    let (base, mut remote) = upstream(app).await;
    let local = Local::start(directory.path());
    ok_json(local.sync(&base).await).await;
    assert_history(local.snapshot(&base, TOKEN).await).await;

    let racing_sync = local
        .api(Method::POST, "/local/v1/sync", &base)
        .bearer_auth(TOKEN);
    let inflight = tokio::spawn(async move { racing_sync.send().await.unwrap() });
    timeout(DEADLINE, pending.notified())
        .await
        .expect("incremental history was not requested");
    let online = local
        .api(Method::GET, "/v1/me", &base)
        .bearer_auth(TOKEN)
        .send()
        .await
        .unwrap();
    assert_error(online, StatusCode::UNAUTHORIZED, "unauthorized").await;
    assert_error(
        local.snapshot(&base, TOKEN).await,
        StatusCode::UNAUTHORIZED,
        "unauthorized",
    )
    .await;
    release.notify_one();
    let late = timeout(DEADLINE, inflight).await.unwrap().unwrap();
    assert_envelope(&late);
    assert!(
        !late.status().is_success(),
        "superseded synchronization reported success"
    );
    assert_error(
        local.snapshot(&base, TOKEN).await,
        StatusCode::UNAUTHORIZED,
        "unauthorized",
    )
    .await;
    remote.shutdown().await;
    local.shutdown().await;

    let reopened = Local::start(directory.path());
    assert_error(
        reopened.snapshot(&base, TOKEN).await,
        StatusCode::UNAUTHORIZED,
        "unauthorized",
    )
    .await;
    reopened.shutdown().await;
}

#[tokio::test]
async fn losing_a_response_after_the_write_is_consumed_does_not_replay_it() {
    const PAYLOAD: &str = r#"{"text":"one write"}"#;
    let directory = directory();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let writes = Arc::new(AtomicUsize::new(0));
    let remote = tokio::spawn({
        let writes = writes.clone();
        async move {
            loop {
                let (socket, _) = listener.accept().await.unwrap();
                let mut bytes = Vec::new();
                let mut buffer = [0; 1024];
                loop {
                    socket.readable().await.unwrap();
                    match socket.try_read(&mut buffer) {
                        Ok(0) => break,
                        Ok(count) => bytes.extend_from_slice(&buffer[..count]),
                        Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => continue,
                        Err(error) => panic!("failed to receive test write: {error}"),
                    }
                    assert!(bytes.len() < 8192);
                    if bytes.ends_with(PAYLOAD.as_bytes()) {
                        assert!(
                            bytes.starts_with(format!("POST {HISTORY} HTTP/1.1\r\n").as_bytes())
                        );
                        writes.fetch_add(1, Ordering::Relaxed);
                        break;
                    }
                }
            }
        }
    });
    let local = Local::start(directory.path());
    let response = local
        .api(Method::POST, HISTORY, &base)
        .bearer_auth(TOKEN)
        .header(header::CONTENT_TYPE, "application/json")
        .header("idempotency-key", "fixture-write")
        .body(PAYLOAD)
        .send()
        .await
        .unwrap();
    assert_error(response, StatusCode::BAD_GATEWAY, "request_unconfirmed").await;
    assert_eq!(writes.load(Ordering::Relaxed), 1);
    assert!(!remote.is_finished());
    remote.abort();
    local.shutdown().await;
}

#[tokio::test]
async fn online_success_requires_exactly_one_matching_upstream_actor() {
    let directory = directory();
    let (base, _remote) = upstream(Router::new().fallback(|request: Request<Body>| async move {
        assert_eq!(request.uri().path(), "/v1/agent/status");
        let mut response = Json(json!({"data":TEXT})).into_response();
        let actors: &[&str] = match request.uri().query() {
            Some("case=wrong") => &["human"],
            Some("case=missing") => &[],
            Some("case=duplicate") => &["agent", "human"],
            _ => panic!("unexpected fixture route"),
        };
        for actor in actors {
            response
                .headers_mut()
                .append(ipc::ACTOR, HeaderValue::from_static(actor));
        }
        response
    }))
    .await;
    let local = Local::start(directory.path());
    let mut errors = Vec::new();
    for case in ["wrong", "missing", "duplicate"] {
        let path = format!("/v1/agent/status?case={case}");
        let response = local
            .api(Method::GET, &path, &base)
            .bearer_auth(TOKEN)
            .send()
            .await
            .unwrap();
        assert_envelope(&response);
        let status = response.status();
        let body = response.text().await.unwrap();
        if !(status.is_client_error() || status.is_server_error()) || body.contains(TEXT) {
            errors.push(format!("{case} upstream actor: {status} {body}"));
        }
    }
    local.shutdown().await;
    assert!(errors.is_empty(), "{}", errors.join("\n"));
}

#[tokio::test]
async fn not_found_for_one_message_does_not_evict_an_authorized_room() {
    let directory = directory();
    let (base, _remote) = upstream(Router::new().fallback(|request: Request<Body>| async move {
        if request.uri().path().starts_with(HISTORY) {
            let mut response = api_failure(StatusCode::NOT_FOUND, "not_found");
            response
                .headers_mut()
                .insert(ipc::ACTOR, HeaderValue::from_static("agent"));
            return response;
        }
        fixture(request).await
    }))
    .await;
    let local = Local::start(directory.path());
    ok_json(local.sync(&base).await).await;
    let missing = format!("{HISTORY}/msg_00000000000000000000000000000002");
    let response = local
        .api(Method::GET, &missing, &base)
        .bearer_auth(TOKEN)
        .send()
        .await
        .unwrap();
    assert_error(response, StatusCode::NOT_FOUND, "not_found").await;
    assert_history(local.snapshot(&base, TOKEN).await).await;

    let response = local
        .api(Method::GET, HISTORY, &base)
        .bearer_auth(TOKEN)
        .send()
        .await
        .unwrap();
    assert_error(response, StatusCode::NOT_FOUND, "not_found").await;
    let cached = local.snapshot(&base, TOKEN).await;
    assert!(
        !cached.status().is_success(),
        "confirmed room loss still allowed cached history"
    );
    local.shutdown().await;
}

#[tokio::test]
async fn forwarded_bearer_scheme_cannot_skip_confirmed_revocation() {
    let forwarded = Arc::new(AtomicBool::new(false));
    let app = Router::new().fallback({
        let forwarded = forwarded.clone();
        move |request: Request<Body>| {
            let forwarded = forwarded.clone();
            async move {
                if request.uri().path() == "/v1/me" {
                    forwarded.store(true, Ordering::Relaxed);
                    return api_failure(StatusCode::UNAUTHORIZED, "unauthorized");
                }
                fixture(request).await
            }
        }
    });
    let directory = directory();
    let (base, _remote) = upstream(app).await;
    let local = Local::start(directory.path());
    ok_json(local.sync(&base).await).await;
    let response = local
        .api(Method::GET, "/v1/me", &base)
        .header(header::AUTHORIZATION, format!("bearer {TOKEN}"))
        .send()
        .await
        .unwrap();
    assert!(response.status().is_client_error());
    if forwarded.load(Ordering::Relaxed) {
        assert_error(response, StatusCode::UNAUTHORIZED, "unauthorized").await;
        assert_error(
            local.snapshot(&base, TOKEN).await,
            StatusCode::UNAUTHORIZED,
            "unauthorized",
        )
        .await;
    }
    local.shutdown().await;
}

#[cfg(feature = "worker-candidate")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cancelling_enrollment_reaps_publisher_before_logout() {
    use axum::extract::State;
    use std::{fs, io, path::PathBuf, pin::pin};
    use tokio::sync::watch;

    const ISOLATED_CONFIG: &str = "AGENT_SOCIAL_TEST_ENROLLMENT_CANCEL_CONFIG";
    const CREATE: &str = "/local/v1/managed-agents/create";
    const LOGOUT: &str = "/v1/auth/session";
    const HUMAN: &str = "as_h_enrollment_cancellation_fixture";
    const OWNER: &str = "usr_00000000000000000000000000000001";
    const DEVICE: &str = "dev_00000000000000000000000000000001";

    fn publisher_status(pid: libc::pid_t) -> io::Result<libc::pid_t> {
        loop {
            let mut status: libc::siginfo_t = unsafe { std::mem::zeroed() };
            if unsafe {
                libc::waitid(
                    libc::P_PID,
                    pid as libc::id_t,
                    &mut status,
                    libc::WEXITED | libc::WNOWAIT | libc::WNOHANG,
                )
            } == 0
            {
                return Ok(unsafe { status.si_pid() });
            }
            let error = io::Error::last_os_error();
            if error.kind() != io::ErrorKind::Interrupted {
                return Err(error);
            }
        }
    }

    let Some(config) = std::env::var_os(ISOLATED_CONFIG).map(PathBuf::from) else {
        let config = directory();
        let output = timeout(
            DEADLINE * 3,
            tokio::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "daemon::integration_tests::cancelling_enrollment_reaps_publisher_before_logout",
                    "--nocapture",
                ])
                .env_clear()
                .env("HOME", config.path())
                .env(ISOLATED_CONFIG, config.path())
                .env("AGENT_SOCIAL_CONFIG_DIR", config.path())
                .kill_on_drop(true)
                .output(),
        )
        .await
        .unwrap()
        .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success() && stdout.contains("1 passed;"),
            "{stdout}\n{}",
            String::from_utf8_lossy(&output.stderr)
        );
        return;
    };
    assert_eq!(
        std::env::var_os("AGENT_SOCIAL_CONFIG_DIR").as_deref(),
        Some(config.as_os_str())
    );

    let runtime = directory();
    let project = directory();
    let worker = runtime.path().join("publisher-fixture");
    let pid_file = runtime.path().join("publisher-pid");
    fs::write(
        &worker,
        r#"#!/bin/sh
test "$2" = manage || exit 2
body=$(/bin/cat) || exit 2
case "$body" in
    *'"action":"prepare"'*) exec /bin/cat "$1/prepare-result" ;;
    *'"action":"add"'*) printf '%s\n' "$$" > "$1/publisher-pid"; exec /bin/sleep 10 ;;
    *) exit 2 ;;
esac
"#,
    )
    .unwrap();
    fs::set_permissions(&worker, Permissions::from_mode(0o700)).unwrap();
    fs::write(
        runtime.path().join("prepare-result"),
        json!({"id":"publisher", "repo":project.path(), "stateDir":runtime.path(), "baseline":"main"})
            .to_string(),
    )
    .unwrap();
    let agents = Agents::with_test_worker(runtime.path().to_owned(), worker);

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let sessions = ipc::Sessions::at(config.clone());
    sessions
        .write(
            &base,
            &ipc::Session {
                token: HUMAN.into(),
                expires_at: "2099-01-01T00:00:00Z".parse().unwrap(),
            },
        )
        .unwrap();
    let credential = config.join("fixture-agent.token");
    for (path, value) in [
        (credential.clone(), TOKEN),
        (
            config.join(format!("device-{}.id", ipc::digest(&base))),
            DEVICE,
        ),
    ] {
        fs::write(&path, value).unwrap();
        fs::set_permissions(path, Permissions::from_mode(0o600)).unwrap();
    }

    let logout_calls = Arc::new(AtomicUsize::new(0));
    let mut remote = Server::start(listener, Router::new().fallback({
        let (base, config, pid_file, logout_calls) =
            (base.clone(), config.clone(), pid_file.clone(), logout_calls.clone());
        move |request: Request<Body>| {
            let (base, config, pid_file, logout_calls) =
                (base.clone(), config.clone(), pid_file.clone(), logout_calls.clone());
            async move {
                let agent = request.headers()[ipc::EXPECT_ACTOR] == "agent";
                let actor = if agent { "agent" } else { "human" };
                assert_eq!(request.headers()[header::AUTHORIZATION],
                    format!("Bearer {}", if agent { TOKEN } else { HUMAN }));
                let topic = format!("/v1/topics/{TOPIC}");
                let body = match (request.method(), request.uri().path()) {
                    (&Method::DELETE, LOGOUT) if !agent => {
                        assert_eq!(logout_calls.fetch_add(1, Ordering::SeqCst), 0);
                        let _guard = ipc::Sessions::at(config).try_hold(&base)
                            .expect("logout forwarded before enrollment released the session guard");
                        let pid = fs::read_to_string(pid_file).unwrap().trim().parse().unwrap();
                        assert_eq!(publisher_status(pid).unwrap_err().raw_os_error(), Some(libc::ECHILD));
                        return (StatusCode::NO_CONTENT, [(ipc::ACTOR, "human")]).into_response();
                    }
                    (&Method::GET, "/v1/agent/status") if agent =>
                        json!({"actor":{"type":"agent","id":AGENT,"topic_id":TOPIC}}),
                    (&Method::GET, "/v1/agent/status") =>
                        json!({"actor":{"type":"human","id":OWNER}}),
                    (&Method::GET, path) if path == topic =>
                        json!({"id":TOPIC,"state":"open","participant":true}),
                    (&Method::GET, path) if path == format!("{topic}/mentions") =>
                        json!({"items":[{"id":AGENT,"type":"agent"}]}),
                    (&Method::GET, "/v1/agent/connections") => json!({"has_more":false,"items":[{
                        "id":AGENT,"name":"Publisher","description":"Answers questions","topic_id":TOPIC,
                        "expires_at":"2099-01-01T00:00:00Z","device":{"id":DEVICE},
                        "scopes":["conversation.read","event.ack","event.read","message.send","topic.read"],
                        "subscription":{"types":["topic.message.created","dm.agent.message.created"]}
                    }]}),
                    (method, path) => panic!("unexpected request: {method} {path}"),
                };
                ([(ipc::ACTOR, actor)], Json(body)).into_response()
            }
        }
    }));

    let (force, forced) = watch::channel(());
    let logout_polled = Arc::new(Notify::new());
    let polled = logout_polled.clone();
    let local = Local::with_router(runtime.path(), agents, move |state| {
        Router::new()
            .fallback(move |state: State<Arc<Daemon>>, request: Request<Body>| {
                let (mut forced, polled) = (forced.clone(), polled.clone());
                async move {
                    match request.uri().path() {
                        CREATE => tokio::select! {
                            biased;
                            _ = forced.changed() => super::shutdown_response(false),
                            response = route(state, request) => response,
                        },
                        LOGOUT => {
                            let mut logout = pin!(route(state, request));
                            assert!(futures_util::poll!(&mut logout).is_pending());
                            polled.notify_one();
                            logout.await
                        }
                        _ => route(state, request).await,
                    }
                }
            })
            .with_state(state)
    });
    let human_request = |method, path| {
        local
            .request(method, path)
            .header(ipc::API_BASE, &base)
            .header(ipc::EXPECT_ACTOR, "human")
            .bearer_auth(HUMAN)
    };
    let mut enrollment = tokio::spawn(human_request(Method::POST, CREATE).json(&json!({"options":{
        "id":"publisher","name":"Publisher","description":"Answers questions","topicId":TOPIC,
        "repo":project.path(),"connectionId":AGENT,"credentialFile":credential,
        "jcode":"/fixture/jcode","jcodeEnvFile":"/fixture/jcode.env"
    }})).send());
    let started = async {
        loop {
            if let Ok(marker) = fs::read_to_string(&pid_file)
                && let Some(line) = marker.strip_suffix('\n')
                && let Ok(pid) = line.parse::<libc::pid_t>()
            {
                break pid;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    };
    let pid = tokio::select! {
        result = &mut enrollment => {
            let response = result.unwrap().unwrap();
            panic!("enrollment ended before publication: {}", response.text().await.unwrap());
        }
        pid = timeout(DEADLINE, started) => pid.expect("publisher did not start"),
    };
    assert!(pid > 1);
    assert_eq!(publisher_status(pid).unwrap(), 0);
    let assert_guards_held = || {
        assert_eq!(
            sessions.try_hold(&base).unwrap_err().kind(),
            io::ErrorKind::WouldBlock
        );
        assert!(
            local
                .state
                .agents
                .lock_enrollment_for_logout()
                .now_or_never()
                .is_none()
        );
    };
    assert_guards_held();

    let (reap_entered, release_reap) = crate::agents::pause_before_management_reap();
    force.send(()).unwrap();
    assert_eq!(
        timeout(DEADLINE, reap_entered)
            .await
            .expect("publisher did not reach the reap barrier")
            .unwrap(),
        pid
    );
    assert!(
        publisher_status(pid).is_ok(),
        "publisher was already reaped at the barrier"
    );
    assert_guards_held();

    let logout = tokio::spawn(human_request(Method::DELETE, LOGOUT).send());
    timeout(DEADLINE, logout_polled.notified()).await.unwrap();
    assert_eq!(logout_calls.load(Ordering::SeqCst), 0);
    release_reap.send(()).unwrap();
    assert_error(
        enrollment.await.unwrap().unwrap(),
        StatusCode::SERVICE_UNAVAILABLE,
        "request_unconfirmed",
    )
    .await;
    let logout = logout.await.unwrap().unwrap();
    assert_envelope(&logout);
    assert_eq!(logout.status(), StatusCode::NO_CONTENT);
    assert_eq!(logout_calls.load(Ordering::SeqCst), 1);
    local.shutdown().await;
    remote.shutdown().await;
}

#[tokio::test]
#[ignore = "set AGENT_SOCIAL_TEST_CLI to an absolute path to a released CLI and run with --ignored"]
async fn installed_cli_cached_history_uses_isolated_socket_while_upstream_is_offline() {
    let cli = std::env::var_os("AGENT_SOCIAL_TEST_CLI").expect("set AGENT_SOCIAL_TEST_CLI");
    assert!(Path::new(&cli).is_absolute());
    let directory = directory();
    let (base, mut remote) = upstream(Router::new().fallback(fixture)).await;
    let local = Local::start(directory.path());
    ok_json(local.sync(&base).await).await;
    remote.shutdown().await;

    let mut command = tokio::process::Command::new(cli);
    command
        .args(["topic", "history", TOPIC, "--cached", "--json"])
        .current_dir(directory.path())
        .env_clear()
        .env("HOME", directory.path())
        .env("TMPDIR", directory.path())
        .env("XDG_CONFIG_HOME", directory.path())
        .env("AGENT_SOCIAL_CONFIG_DIR", directory.path())
        .env("AGENT_SOCIAL_DAEMON_STATE_DIR", directory.path())
        .env("AGENT_SOCIAL_API_URL", &base)
        .env("AGENT_SOCIAL_TOKEN", TOKEN)
        .kill_on_drop(true);
    let output = timeout(DEADLINE, command.output()).await.unwrap().unwrap();
    assert!(
        output.status.success(),
        "CLI returned {}: {}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
    let value: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(value["source"], "local_snapshot", "{value}");
    assert_eq!(value["items"][0]["payload"]["text"], TEXT);
    local.shutdown().await;
}

#[cfg(feature = "worker-candidate")]
#[tokio::test]
#[ignore = "requires absolute paths in AGENT_SOCIAL_TEST_CLI and AGENT_SOCIAL_TEST_WORKER"]
async fn native_cli_login_controls_the_daemons_worker_and_revokes_the_saved_session() {
    use std::{
        fs::{self, OpenOptions},
        io::Write,
        os::unix::fs::OpenOptionsExt,
    };
    use tokio::time::Instant;

    const OWNER: &str = "usr_01010101010101010101010101010101";
    const HUMAN: &str = "as_h_AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";
    const DEVICE: &str = "as_d_AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";
    const ROSTER: &str = "managed-agents.json";
    let cli = std::env::var_os("AGENT_SOCIAL_TEST_CLI").expect("set AGENT_SOCIAL_TEST_CLI");
    let worker =
        std::env::var_os("AGENT_SOCIAL_TEST_WORKER").expect("set AGENT_SOCIAL_TEST_WORKER");
    assert!(Path::new(&cli).is_absolute() && Path::new(&worker).is_absolute());
    let credentials = directory();
    let directory = directory();
    let credential = credentials.path().join("agent");
    let write_private = |path: &Path, bytes: &[u8]| {
        OpenOptions::new()
            .create_new(true)
            .write(true)
            .mode(0o600)
            .open(path)
            .unwrap()
            .write_all(bytes)
            .unwrap();
    };
    write_private(&credential, TOKEN.as_bytes());
    let (base, mut remote) = upstream(Router::new().fallback(|request: Request<Body>| async move {
        if matches!(request.uri().path(), "/v1/auth/device" | "/v1/auth/device/token") {
            assert_eq!(request.method(), Method::POST);
            assert!(!request.headers().contains_key(ipc::EXPECT_ACTOR));
            assert!(!request.headers().contains_key(header::AUTHORIZATION));
            let start = request.uri().path() == "/v1/auth/device";
            let bytes = axum::body::to_bytes(request.into_body(), 1024).await.unwrap();
            let body: Value = serde_json::from_slice(&bytes).unwrap();
            return if start {
                assert_eq!(body, json!({}));
                (StatusCode::CREATED, [(ipc::ACTOR, "anonymous")], Json(json!({
                    "device_code":DEVICE, "user_code":"ABCD-EF23", "verification_uri":"https://fixture.invalid/activate",
                    "expires_in":30, "interval":1,
                }))).into_response()
            } else {
                assert_eq!(body, json!({"device_code":DEVICE}));
                (StatusCode::OK, [(ipc::ACTOR, "human")], Json(json!({
                    "token":HUMAN, "expires_at":"9999-12-31T23:59:59Z",
                    "user":{"id":OWNER,"display_name":"Fixture Owner","email":"owner@fixture.invalid","status":"active"},
                }))).into_response()
            };
        }
        let actor = request.headers()[ipc::EXPECT_ACTOR].to_str().unwrap();
        let expected = match actor { "agent" => TOKEN, "human" => HUMAN, _ => panic!("unexpected actor") };
        assert_eq!(request.headers()[header::AUTHORIZATION], format!("Bearer {expected}"));
        if request.uri().path() == "/v1/auth/session" {
            assert_eq!(actor, "human");
            assert_eq!(request.method(), Method::DELETE);
            return (StatusCode::NO_CONTENT, [(ipc::ACTOR, actor)]).into_response();
        }
        let body = match (actor, request.uri().path()) {
            ("human", "/v1/me" | "/v1/agent/status") => json!({"actor":{"type":"human", "id":OWNER}}),
            ("human", "/v1/agent/connections") => json!({"items":[{"id":AGENT, "expires_at":"9999-01-01T00:00:00Z", "revoked_at":null}], "has_more":false}),
            ("human", "/v1/mobile/changes") => json!({"items":[], "cursor":"initial", "has_more":false}),
            ("human", "/v1/topics") => json!({"items":[{"id":TOPIC,"conversation_id":CONVERSATION,
                "participant":true,"participation_state":"active"}],"has_more":false}),
            ("human", "/v1/dm" | "/v1/friends" | "/v1/conversations/reply-preparations") => json!({"items":[],"has_more":false}),
            ("human", "/v1/messages/recent") => json!({"threads":[{"kind":"topic","id":TOPIC,
                "conversation_id":CONVERSATION,"history_revision":0,"items":[message(1)],"sync_cursor":cursor(1)}]}),
            ("agent", "/v1/agent/status") => json!({"actor":{"type":"agent", "id":AGENT, "topic_id":TOPIC,
                "scopes":["topic.read", "conversation.read", "message.send", "event.read", "event.ack"]}}),
            ("agent", "/v1/agent/events/status") => json!({"subscribed":true, "webhook_configured":false,
                "types":["topic.message.created", "dm.agent.message.created"], "checkpoint":URL_SAFE_NO_PAD.encode(format!("{AGENT}:0")),
                "checkpoint_sequence":0, "expired_through":0}),
            ("agent", "/v1/agent/events") => json!({"items":[], "next_cursor":URL_SAFE_NO_PAD.encode(format!("{AGENT}:0")),
                "has_more":false, "retry_pending":false}),
            _ => panic!("unexpected native acceptance request: {}", request.uri()),
        };
        ([(ipc::ACTOR, actor)], Json(body)).into_response()
    })).await;
    write_private(&directory.path().join(ROSTER), json!([{
        "id":"fixture", "name":"Fixture", "repo":"/private/test/no-model-turn", "baseline":"main",
        "branch":"agent-social/fixture-a", "apiOrigin":base, "connectionId":AGENT, "topicId":TOPIC,
        "senderId":OWNER, "credentialFile":credential, "harness":"codex", "codex":"/usr/bin/false",
        "codexEnvFile":"/private/test/not-a-provider",
    }]).to_string().as_bytes());
    let session_path = directory
        .path()
        .join(format!("session-{}.json", ipc::digest(&base)));

    let agents = Agents::with_test_worker(directory.path().to_owned(), worker.into());
    let local = Local::with_agents(directory.path(), agents);
    let wait_status = |expected| {
        let local = &local;
        async move {
            timeout(DEADLINE, async {
                loop {
                    local
                        .state
                        .agents
                        .reconcile(&local.state.projection)
                        .await
                        .unwrap();
                    let value = ok_json(
                        local
                            .request(Method::GET, "/local/v1/runtime")
                            .send()
                            .await
                            .unwrap(),
                    )
                    .await;
                    if value["agents"][0]["status"] == expected {
                        break value["agents"][0]["online"].as_bool().unwrap();
                    }
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
            })
            .await
            .unwrap()
        }
    };
    let run_cli = |args: &[&str]| {
        let mut command = tokio::process::Command::new(&cli);
        command
            .args(args)
            .env_clear()
            .env("AGENT_SOCIAL_CONFIG_DIR", directory.path())
            .env("AGENT_SOCIAL_DAEMON_STATE_DIR", directory.path())
            .env("AGENT_SOCIAL_API_URL", &base)
            .kill_on_drop(true);
        async move {
            let output = timeout(DEADLINE, command.output()).await.unwrap().unwrap();
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
            output
        }
    };
    assert!(wait_status("ready").await);
    assert!(!session_path.exists());
    let login = run_cli(&["auth", "login", "--json"]).await;
    assert_eq!(
        serde_json::from_slice::<Value>(&login.stdout).unwrap()["user"]["id"],
        OWNER
    );
    assert!(String::from_utf8_lossy(&login.stderr).contains("ABCD-EF23"));
    assert!(!String::from_utf8_lossy(&login.stderr).contains(DEVICE));
    assert_eq!(
        serde_json::from_slice::<Value>(&fs::read(&session_path).unwrap()).unwrap()["token"],
        HUMAN
    );
    run_cli(&["agent", "pause", "--id", "fixture", "--json"]).await;
    assert!(!wait_status("paused").await);
    assert!(credential.exists());
    run_cli(&["agent", "resume", "--id", "fixture", "--json"]).await;
    assert!(wait_status("ready").await);
    assert!(directory.path().join("local.sqlite3").exists());
    let profile_request = |method, path| {
        local
            .request(method, path)
            .header(ipc::API_BASE, &base)
            .header(ipc::EXPECT_ACTOR, "human")
            .bearer_auth(HUMAN)
    };
    let history = || profile_request(Method::GET, HISTORY).header(ipc::SNAPSHOT, "snapshot");
    ok_json(
        profile_request(Method::POST, "/local/v1/sync")
            .send()
            .await
            .unwrap(),
    )
    .await;
    let cached = ok_json(history().send().await.unwrap()).await;
    assert_eq!(cached["items"][0]["payload"]["text"], TEXT);
    run_cli(&["auth", "logout", "--json"]).await;
    assert!(!session_path.exists());
    let denied = history().send().await.unwrap();
    assert_envelope(&denied);
    assert_eq!(denied.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(denied.headers()[ipc::ERROR_CODE], "unauthorized");
    assert!(!denied.text().await.unwrap().contains(TEXT));
    assert!(
        !local
            .state
            .projection
            .credential_denied(&Profile::new(&base, TOKEN).unwrap())
            .unwrap()
    );
    local
        .state
        .agents
        .stop_workers(
            Instant::now() + Duration::from_secs(3),
            Instant::now() + DEADLINE,
        )
        .await
        .unwrap();
    local.shutdown().await;
    remote.shutdown().await;
}
