#[cfg(unix)]
use {
    axum::body::Body,
    axum::http::{HeaderValue, Method, Request, StatusCode},
    axum::response::{IntoResponse, Response},
    axum::{Json, Router},
    rusqlite::{Connection, OpenFlags},
    serde_json::{Value, json},
    std::fs::{OpenOptions, Permissions, set_permissions},
    std::os::unix::fs::{OpenOptionsExt, PermissionsExt},
    std::path::Path,
    std::sync::{Arc, Mutex},
    tokio::net::UnixListener,
    tokio::signal::unix::{SignalKind, signal},
};

mod agents;
mod daemon;
mod projection;
mod realtime;

pub(crate) use daemon::{Failure, Profile};

const VERSION: &str = env!("CARGO_PKG_VERSION");
#[cfg(unix)]
const BASE: &str = "https://nsh-fixture.invalid";
#[cfg(unix)]
const TOPIC: &str = "topic_nsh_fixture";
#[cfg(unix)]
const HUMAN_TOKEN: &str = "nsh-fixture-human";
#[cfg(unix)]
const AGENT_TOKEN: &str = "as_a_AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";

#[cfg(unix)]
fn open_database(directory: &Path) -> Result<Connection, Box<dyn std::error::Error>> {
    let path = directory.join("local.sqlite3");
    OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(&path)?;
    let mut database = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
    let transaction = database.transaction()?;
    transaction.execute_batch(
        "CREATE TABLE topic_snapshot (body TEXT NOT NULL CHECK (json_valid(body))); ",
    )?;
    let snapshot = json!({
        "items": [{
            "message_id": "msg_nsh_fixture",
            "sequence": 1,
            "actor_type": "human",
            "actor_name": "SAIRN Fixture",
            "kind": "text",
            "payload": { "text": "**Shared snapshot from Rust**\n\nInline math: $a^2 + b^2 = c^2$.\n\n$$\n\\int_0^1 x^2\\,dx = \\frac{1}{3}\n$$" }
        }],
        "has_more": false,
        "has_previous": false
    });
    transaction.execute(
        "INSERT INTO topic_snapshot VALUES (?1)",
        [snapshot.to_string()],
    )?;
    transaction.commit()?;
    Ok(database)
}

#[cfg(unix)]
fn route(database: &Connection, instance: &str, request: Request<Body>) -> Response {
    let header = |name| {
        request
            .headers()
            .get(name)
            .and_then(|value| value.to_str().ok())
    };
    if request.method() != Method::GET
        || header("host") != Some("agent-social.local")
        || request.uri().authority().is_some()
        || header("transfer-encoding").is_some()
        || !matches!(header("content-length"), None | Some("0"))
    {
        return failure(StatusCode::BAD_REQUEST, "invalid_request");
    }
    if request
        .uri()
        .path_and_query()
        .is_some_and(|path| path.as_str() == "/local/v1/info")
    {
        return reply(
            StatusCode::OK,
            json!({"version": VERSION, "protocol": 1, "instance": instance, "pid": std::process::id()}),
        );
    }
    if header("x-agent-social-local-read") != Some("snapshot") {
        return failure(StatusCode::BAD_REQUEST, "snapshot_required");
    }
    let token = header("authorization").and_then(|value| value.strip_prefix("Bearer "));
    let (actor, identity) = match (header("x-agent-social-expect-actor"), token) {
        (Some("human"), Some(HUMAN_TOKEN)) => {
            ("human", json!({"type":"human", "id":"usr_nsh_fixture"}))
        }
        (Some("agent"), Some(AGENT_TOKEN)) => (
            "agent",
            json!({"type":"agent", "id":"agtc_nsh_fixture", "topic_id":TOPIC, "scopes":["conversation.read"]}),
        ),
        _ => return failure(StatusCode::UNAUTHORIZED, "unauthorized"),
    };
    if header("x-agent-social-api-base") != Some(BASE) {
        return failure(StatusCode::UNAUTHORIZED, "unauthorized");
    }

    let mut response = match (request.uri().path(), request.uri().query()) {
        ("/v1/agent/status", None) => reply(StatusCode::OK, json!({"actor":identity})),
        ("/v1/topics/topic_nsh_fixture/messages", Some(query))
            if query
                .strip_prefix("latest=true&limit=")
                .and_then(|limit| limit.parse::<u16>().ok())
                .is_some_and(|limit| (1..=100).contains(&limit)) =>
        {
            let body = database.query_row("SELECT body FROM topic_snapshot", [], |row| {
                row.get::<_, String>(0)
            });
            match body.ok().and_then(|body| serde_json::from_str(&body).ok()) {
                Some(snapshot) => reply(StatusCode::OK, snapshot),
                None => failure(StatusCode::INTERNAL_SERVER_ERROR, "cache_error"),
            }
        }
        _ => failure(StatusCode::NOT_FOUND, "not_found"),
    };
    if response.status().is_success() {
        response
            .headers_mut()
            .insert("x-agent-social-actor", HeaderValue::from_static(actor));
    }
    response
}

#[cfg(unix)]
fn reply(status: StatusCode, body: Value) -> Response {
    (
        status,
        [
            ("x-agent-social-daemon-protocol", "1"),
            ("cache-control", "no-store"),
        ],
        Json(body),
    )
        .into_response()
}

#[cfg(unix)]
fn failure(status: StatusCode, code: &'static str) -> Response {
    let mut response = reply(
        status,
        json!({"error": {"code":code, "message":"The requested fixture snapshot is unavailable."}}),
    );
    response
        .headers_mut()
        .insert("x-agent-social-error-code", HeaderValue::from_static(code));
    response
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    match std::env::args().skip(1).collect::<Vec<_>>().as_slice() {
        [argument] if argument == "--version" => {
            println!("agent-social-runtime {VERSION}");
            Ok(())
        }
        [argument] if argument == "serve" => {
            daemon::serve(agent_social_local_ipc::state_dir().ok_or("no Daemon state directory")?)
        }
        [command, flag, directory] if command == "serve" && flag == "--state-dir" => {
            daemon::serve(directory.into())
        }
        #[cfg(unix)]
        [argument] if argument == "--fixture" => fixture(),
        _ => Err(if cfg!(unix) {
            "usage: agent-social-runtime serve [--state-dir absolute-path] | --fixture | --version"
        } else {
            "usage: agent-social-runtime serve [--state-dir absolute-path] | --version"
        }
        .into()),
    }
}

#[cfg(unix)]
#[tokio::main]
async fn fixture() -> Result<(), Box<dyn std::error::Error>> {
    let mut interrupt = signal(SignalKind::interrupt())?;
    let mut terminate = signal(SignalKind::terminate())?;
    let directory = tempfile::Builder::new()
        .prefix("as-nsh-")
        .permissions(Permissions::from_mode(0o700))
        .tempdir_in("/tmp")?;
    let database = Arc::new(Mutex::new(open_database(directory.path())?));
    let socket = directory.path().join("daemon.sock");
    let listener = UnixListener::bind(&socket)?;
    set_permissions(socket, Permissions::from_mode(0o600))?;
    let instance = directory
        .path()
        .file_name()
        .unwrap()
        .to_string_lossy()
        .into_owned();
    let app = Router::new().fallback(move |request: Request<Body>| async move {
        match database.lock() {
            Ok(database) => route(&database, &instance, request),
            Err(_) => failure(StatusCode::INTERNAL_SERVER_ERROR, "cache_error"),
        }
    });
    println!("{}", directory.path().display());
    let (stop, wait) = tokio::sync::oneshot::channel();
    let server = tokio::spawn(async move {
        axum::serve(daemon::PrivateListener(listener), app)
            .with_graceful_shutdown(async move {
                let _ = wait.await;
            })
            .await
    });
    tokio::select! {
        _ = interrupt.recv() => {},
        _ = terminate.recv() => {},
    }
    let _ = stop.send(());
    let _ = tokio::time::timeout(std::time::Duration::from_secs(3), server).await;
    Ok(())
}

#[cfg(all(test, unix))]
mod tests;
