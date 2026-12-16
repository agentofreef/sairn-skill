use agent_social_local_ipc as ipc;
use http_body_util::{BodyExt, Full, Limited};
use hyper::body::{Bytes, Incoming};
use hyper::client::conn::http1;
use hyper::http::{HeaderMap, Method, Request, header};
use hyper_util::rt::TokioIo;
use serde::Serialize;
use serde_json::{Value, json};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

const MAX_RESPONSE: usize = 16 << 20;
const MIN_RUNTIME: (u32, u32, u32) = (0, 1, 37);
const MIN_UNREAD_RUNTIME: (u32, u32, u32) = (0, 1, 40);
pub(crate) const MODEL_ROUTE: &str = "/local/v1/model";
pub(crate) const MODEL_CHECK_ROUTE: &str = "/local/v1/model/check";
pub(crate) const MODEL_CHECK_TOOLS_ROUTE: &str = "/local/v1/model/check-tools";
pub(crate) const MODEL_CATALOG_ROUTE: &str = "/local/v1/model/catalog";
pub(crate) const UNREAD_ROUTE: &str = "/local/v1/unread";
pub(crate) const WORKSPACE_ACCESS_ROUTE: &str = "/local/v1/managed-agents/access";
pub(crate) const UNREAD_RUNTIME_UNSUPPORTED: &str = "unread_runtime_unsupported";

#[derive(Debug, Serialize)]
pub(crate) struct ClientError {
    pub(crate) status: u16,
    pub(crate) code: String,
}

impl ClientError {
    pub(crate) fn new(status: u16, code: &str) -> Self {
        Self {
            status,
            code: code.to_owned(),
        }
    }
}

type Result<T> = std::result::Result<T, ClientError>;

#[derive(Clone)]
pub(crate) struct Client {
    directory: Option<PathBuf>,
    base: Option<String>,
    sessions: Option<Arc<ipc::Sessions>>,
    #[cfg(all(test, unix))]
    pub(crate) before_login_write: Option<Arc<dyn Fn() + Send + Sync>>,
}

pub(crate) struct ScopedClient {
    client: Client,
    revision: String,
    token: String,
}

fn revision_for(base: &str, session: &ipc::Session) -> String {
    ipc::digest(&format!(
        "{base}\0{}\0{}",
        session.token, session.expires_at
    ))
}

impl Client {
    pub(crate) fn new() -> Self {
        Self {
            directory: ipc::state_dir(),
            base: ipc::configured_api(),
            sessions: if std::env::var_os("AGENT_SOCIAL_AGENT_ONLY").is_some()
                || std::env::var_os("AGENT_SOCIAL_TOKEN").is_some_and(|token| !token.is_empty())
            {
                None
            } else {
                ipc::Sessions::current().map(Arc::new)
            },
            #[cfg(all(test, unix))]
            before_login_write: None,
        }
    }

    #[cfg(all(test, unix))]
    pub(crate) fn at(directory: &Path, base: &str) -> Self {
        Self {
            directory: Some(directory.to_owned()),
            base: Some(base.into()),
            sessions: Some(Arc::new(ipc::Sessions::at(directory.to_owned()))),
            before_login_write: None,
        }
    }

    fn base(&self) -> Result<&str> {
        self.base
            .as_deref()
            .ok_or_else(|| ClientError::new(400, "invalid_config"))
    }

    pub(crate) fn runtime_directory(&self) -> Option<PathBuf> {
        self.directory.as_ref()?.canonicalize().ok()
    }

    fn session(&self) -> Option<ipc::Session> {
        self.sessions.as_ref()?.read(self.base.as_deref()?)
    }

    pub(crate) fn session_revision(&self) -> Result<Option<String>> {
        let base = self.base()?;
        let (_, session) = self.inspect_session(base)?;
        Ok(session.map(|session| revision_for(base, &session)))
    }

    fn inspect_session(&self, base: &str) -> Result<(ipc::SessionRevision, Option<ipc::Session>)> {
        let unavailable = || ClientError::new(500, "private_session_unavailable");
        self.sessions
            .as_ref()
            .ok_or_else(unavailable)?
            .inspect(base)
            .map_err(|_| unavailable())
    }

    fn revision(&self) -> Option<String> {
        Some(revision_for(self.base.as_deref()?, &self.session()?))
    }

    pub(crate) fn scoped(self, revision: String) -> Option<ScopedClient> {
        let session = self.session()?;
        if revision_for(self.base.as_deref()?, &session) != revision {
            return None;
        }
        Some(ScopedClient {
            client: self,
            revision,
            token: session.token,
        })
    }

    pub(crate) async fn begin_login(&self) -> Result<(Value, ipc::SessionRevision)> {
        let base = self.base()?;
        let (revision, existing) = self.inspect_session(base)?;
        if let Some(existing) = existing {
            match self
                .send("GET", "/v1/me", false, None, Some(&existing.token), None)
                .await
            {
                Err(error) if error.status == 401 && error.code == "unauthorized" => {}
                Ok(_) => return Err(ClientError::new(409, "session_changed")),
                Err(error) => return Err(error),
            }
        }
        let (_, grant) = self
            .send(
                "POST",
                "/v1/auth/device",
                false,
                Some(json!({})),
                None,
                None,
            )
            .await?;
        Ok((grant, revision))
    }

    pub(crate) async fn poll_login(
        &self,
        device_code: &str,
        expected: &ipc::SessionRevision,
    ) -> Result<ipc::Session> {
        let sessions = self
            .sessions
            .as_ref()
            .ok_or_else(|| ClientError::new(403, "human_login_unavailable"))?;
        let base = self.base()?;
        let unavailable = |_| ClientError::new(500, "private_session_unavailable");
        if &sessions.revision(base).map_err(unavailable)? != expected {
            return Err(ClientError::new(409, "session_changed"));
        }
        let (_, result) = self
            .send(
                "POST",
                "/v1/auth/device/token",
                false,
                Some(json!({"device_code": device_code})),
                None,
                None,
            )
            .await?;
        serde_json::from_value(result).map_err(|_| invalid_response())
    }

    pub(crate) fn save_login<Guard>(
        &self,
        session: &ipc::Session,
        expected: &ipc::SessionRevision,
        commit: impl FnOnce() -> Option<Guard>,
    ) -> Result<bool> {
        let sessions = self
            .sessions
            .as_ref()
            .ok_or_else(|| ClientError::new(403, "human_login_unavailable"))?;
        #[cfg(all(test, unix))]
        if let Some(observer) = &self.before_login_write {
            observer();
        }
        sessions
            .write_if_revision_guarded(self.base()?, session, expected, commit)
            .map_err(|_| ClientError::new(500, "private_session_unavailable"))
    }

    pub(crate) async fn wake(&self, session: &ipc::Session) {
        let _ = self
            .send(
                "POST",
                "/local/v1/wake",
                false,
                None,
                Some(&session.token),
                None,
            )
            .await;
    }

    pub(crate) async fn logout(&self, expected: &str) -> Result<()> {
        let Some(sessions) = &self.sessions else {
            return Ok(());
        };
        let base = self.base()?;
        let (_, session) = self.inspect_session(base)?;
        let Some(session) = session else {
            return Ok(());
        };
        if revision_for(base, &session) != expected {
            return Err(ClientError::new(401, "session_changed"));
        }
        let result = self
            .send(
                "DELETE",
                "/v1/auth/session",
                false,
                None,
                Some(&session.token),
                None,
            )
            .await;
        match result {
            Ok(_) => {}
            Err(ClientError { status: 401, code }) if code == "unauthorized" => {}
            Err(error) => return Err(error),
        }
        sessions
            .forget(base, &session.token)
            .map_err(|_| ClientError::new(500, "private_session_unavailable"))
    }

    async fn send(
        &self,
        method: &str,
        route: &str,
        snapshot: bool,
        body: Option<Value>,
        token: Option<&str>,
        key: Option<&str>,
    ) -> Result<(u16, Value)> {
        let directory = self.directory.as_deref().ok_or_else(offline)?;
        let method = Method::from_bytes(method.as_bytes())
            .map_err(|_| ClientError::new(400, "invalid_request"))?;
        if !(route.starts_with("/v1/") || route.starts_with("/local/v1/")) {
            return Err(ClientError::new(400, "invalid_request"));
        }
        let base = self.base()?;
        tokio::time::timeout(request_timeout(&method, route), async {
            let (mut transport, _connection) = connect(directory, route).await?;
            let mut request = Request::builder()
                .method(method.clone())
                .uri(route)
                .header(header::HOST, ipc::HOST)
                .header(header::CONNECTION, "close")
                .header(header::ACCEPT, "application/json")
                .header(ipc::API_BASE, base);
            if let Some(token) = token {
                request = request
                    .header(header::AUTHORIZATION, format!("Bearer {token}"))
                    .header(ipc::EXPECT_ACTOR, "human");
            }
            if snapshot {
                request = request.header(ipc::SNAPSHOT, "snapshot");
            }
            if let Some(key) = key {
                request = request.header("idempotency-key", key);
            }
            if body.is_some() {
                request = request.header(header::CONTENT_TYPE, "application/json");
            }
            let bytes = body
                .map(|body| Bytes::from(body.to_string()))
                .unwrap_or_default();
            let request = request
                .body(Full::new(bytes))
                .map_err(|_| ClientError::new(400, "invalid_request"))?;
            transport.ready().await.map_err(|_| offline())?;
            let response = transport
                .send_request(request)
                .await
                .map_err(|_| io_error(&method))?;
            let (parts, body) = response.into_parts();
            if !is_header(&parts.headers, ipc::PROTOCOL, "1") {
                if key.is_some() {
                    return Err(io_error(&method));
                }
                return Err(ClientError::new(502, "daemon_protocol_mismatch"));
            }
            if !parts.status.is_success() {
                let mut codes = parts.headers.get_all(ipc::ERROR_CODE).iter();
                let code = codes
                    .next()
                    .and_then(|value| value.to_str().ok())
                    .filter(|code| {
                        code.len() <= 80
                            && code.bytes().all(|byte| {
                                byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_'
                            })
                            && codes.next().is_none()
                    })
                    .unwrap_or("request_failed");
                return Err(ClientError::new(parts.status.as_u16(), code));
            }
            if token.is_some() && !is_header(&parts.headers, ipc::ACTOR, "human") {
                if key.is_some() {
                    return Err(io_error(&method));
                }
                return Err(ClientError::new(502, "actor_mismatch"));
            }
            if parts.status.as_u16() == 204 {
                return Ok((204, Value::Null));
            }
            let value = decode(body).await.map_err(|error| {
                if key.is_some() {
                    io_error(&method)
                } else {
                    error
                }
            })?;
            Ok((parts.status.as_u16(), value))
        })
        .await
        .unwrap_or_else(|_| Err(io_error(&method)))
    }
}

impl ScopedClient {
    pub(crate) async fn request(
        &self,
        method: &str,
        route: &str,
        snapshot: bool,
        body: Option<Value>,
    ) -> Result<Value> {
        self.authenticated(method, route, snapshot, body, None)
            .await
            .map(|(_, value)| value)
    }

    pub(crate) async fn confirmed_write(
        &self,
        method: &str,
        route: &str,
        body: Option<Value>,
        expected: u16,
    ) -> Result<Value> {
        let (status, value) = self.authenticated(method, route, false, body, None).await?;
        if status != expected {
            return Err(invalid_response());
        }
        Ok(value)
    }

    pub(crate) async fn send_message(&self, route: &str, body: Value) -> Result<Value> {
        let mut nonce = [0; 16];
        getrandom::fill(&mut nonce)
            .map_err(|_| ClientError::new(500, "message_key_unavailable"))?;
        let key = format!("{:032x}", u128::from_be_bytes(nonce));
        self.send_message_with_key(route, body, &key).await
    }

    pub(crate) async fn send_message_with_key(
        &self,
        route: &str,
        body: Value,
        key: &str,
    ) -> Result<Value> {
        self.authenticated("POST", route, false, Some(body), Some(key))
            .await
            .map(|(_, value)| value)
    }

    async fn authenticated(
        &self,
        method: &str,
        route: &str,
        snapshot: bool,
        body: Option<Value>,
        key: Option<&str>,
    ) -> Result<(u16, Value)> {
        let current = || self.client.revision().as_deref() == Some(self.revision.as_str());
        if !current() {
            return Err(ClientError::new(401, "session_changed"));
        }
        let outcome = self
            .client
            .send(method, route, snapshot, body, Some(&self.token), key)
            .await;
        if !current() {
            return Err(ClientError::new(401, "session_changed"));
        }
        outcome
    }
}

fn request_timeout(method: &Method, route: &str) -> Duration {
    Duration::from_secs(match (method, route) {
        (&Method::POST, "/local/v1/sync" | WORKSPACE_ACCESS_ROUTE) => 30,
        // Three seconds to read the draft, twenty for all provider pages, plus IPC overhead.
        (&Method::POST, MODEL_CATALOG_ROUTE | MODEL_CHECK_TOOLS_ROUTE) => 26,
        (&Method::POST, MODEL_CHECK_ROUTE) => 16,
        _ => 5,
    })
}

pub(crate) fn invalid_response() -> ClientError {
    ClientError::new(502, "invalid_response")
}

struct ConnectionTask(tokio::task::JoinHandle<()>);

impl Drop for ConnectionTask {
    fn drop(&mut self) {
        self.0.abort();
    }
}

async fn connect(
    directory: &Path,
    route: &str,
) -> Result<(http1::SendRequest<Full<Bytes>>, ConnectionTask)> {
    #[cfg(windows)]
    let connection = ipc::windows::connect_with_server_pid(directory).await;
    #[cfg(unix)]
    let connection = ipc::connect(directory).await.map(|stream| (stream, 0u32));
    let (stream, server_pid) = connection.map_err(|error| match error.kind() {
        ErrorKind::PermissionDenied => ClientError::new(403, "untrusted_daemon_peer"),
        _ => offline(),
    })?;
    let (mut transport, connection) = http1::handshake(TokioIo::new(stream))
        .await
        .map_err(|_| offline())?;
    let connection = ConnectionTask(tokio::spawn(async move {
        let _ = connection.await;
    }));
    let probe = Request::get("/local/v1/info")
        .header(header::HOST, ipc::HOST)
        .body(Full::new(Bytes::new()))
        .map_err(|_| offline())?;
    let response = transport.send_request(probe).await.map_err(|_| offline())?;
    if !response.status().is_success() || !is_header(response.headers(), ipc::PROTOCOL, "1") {
        return Err(ClientError::new(502, "daemon_protocol_mismatch"));
    }
    let info = decode(response.into_body()).await?;
    if server_pid != 0 && info["pid"].as_u64() != Some(u64::from(server_pid)) {
        return Err(ClientError::new(403, "untrusted_daemon_peer"));
    }
    if info["protocol"] != 1
        || info["pid"]
            .as_u64()
            .is_none_or(|pid| pid == 0 || pid > i32::MAX as u64)
        || info["instance"].as_str().is_none_or(str::is_empty)
    {
        return Err(ClientError::new(502, "daemon_protocol_mismatch"));
    }
    let Some(version) = info["version"]
        .as_str()
        .and_then(runtime_version)
        .filter(|version| *version >= MIN_RUNTIME)
    else {
        return Err(ClientError::new(502, "daemon_update_required"));
    };
    if route == UNREAD_ROUTE && version < MIN_UNREAD_RUNTIME {
        return Err(ClientError::new(503, UNREAD_RUNTIME_UNSUPPORTED));
    }
    Ok((transport, connection))
}

fn runtime_version(version: &str) -> Option<(u32, u32, u32)> {
    let mut parts = version.split('.');
    let mut next = || parts.next().and_then(|part| part.parse::<u32>().ok());
    let version = (next()?, next()?, next()?);
    parts.next().is_none().then_some(version)
}

fn offline() -> ClientError {
    ClientError::new(503, "daemon_unavailable")
}

fn io_error(method: &Method) -> ClientError {
    if matches!(*method, Method::GET | Method::HEAD) {
        offline()
    } else {
        ClientError::new(503, "request_unconfirmed")
    }
}

fn is_header(headers: &HeaderMap, name: &str, expected: &str) -> bool {
    let mut values = headers.get_all(name).iter();
    values.next().is_some_and(|value| value == expected) && values.next().is_none()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_post_sync_uses_the_30_second_ipc_timeout() {
        assert_eq!(
            request_timeout(&Method::POST, "/local/v1/sync"),
            Duration::from_secs(30)
        );
        assert_eq!(
            request_timeout(&Method::GET, "/local/v1/sync"),
            Duration::from_secs(5)
        );
        assert_eq!(
            request_timeout(&Method::POST, "/local/v1/wake"),
            Duration::from_secs(5)
        );
    }

    #[test]
    fn catalog_ipc_timeout_allows_body_read_and_the_complete_provider_deadline() {
        assert_eq!(
            request_timeout(&Method::POST, "/local/v1/model/catalog"),
            Duration::from_secs(26)
        );
        assert_eq!(
            request_timeout(&Method::POST, MODEL_CHECK_ROUTE),
            Duration::from_secs(16)
        );
        assert_eq!(
            request_timeout(&Method::POST, "/local/v1/model/check-tools"),
            Duration::from_secs(26)
        );
        assert_eq!(
            request_timeout(&Method::GET, MODEL_ROUTE),
            Duration::from_secs(5)
        );
    }
}

async fn decode(body: Incoming) -> Result<Value> {
    let data = Limited::new(body, MAX_RESPONSE)
        .collect()
        .await
        .map_err(|_| invalid_response())?
        .to_bytes();
    serde_json::from_slice(&data).map_err(|_| invalid_response())
}
