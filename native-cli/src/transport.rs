use crate::output::{Error, Reply, Result};
use agent_social_local_ipc as ipc;
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use http_body_util::{BodyExt, Full, Limited};
use hyper::{
    Method, Request, StatusCode,
    body::Bytes,
    client::conn::http1,
    header::{self, HeaderMap, HeaderValue},
};
use hyper_util::rt::TokioIo;
use serde_json::Value;
use std::{env, io::ErrorKind, path::Path, time::Duration};
use tokio::{task::JoinHandle, time::timeout};

const LOCAL_DEADLINE: Duration = Duration::from_secs(5);
const API_DEADLINE: Duration = Duration::from_secs(125);
const MANAGED_AGENT_DEADLINE: Duration = Duration::from_secs(30);
const SYNC_DEADLINE: Duration = Duration::from_secs(300);
const MAX_RESPONSE: usize = 16 << 20;
pub(crate) const AUTH_DEVICE: &str = "/v1/auth/device";
pub(crate) const AUTH_DEVICE_TOKEN: &str = "/v1/auth/device/token";
pub(crate) const AUTH_SESSION: &str = "/v1/auth/session";
pub(crate) const LOCAL_AGENTS: &str = "/local/v1/agents";
pub(crate) const ACCESS_AGENT: &str = "/local/v1/managed-agents/access";
pub(crate) const CREATE_AGENT: &str = "/local/v1/managed-agents/create";
pub(crate) const PAUSE_AGENT: &str = "/local/v1/managed-agents/pause";
pub(crate) const RESUME_AGENT: &str = "/local/v1/managed-agents/resume";

pub(crate) fn agent_only() -> Result<bool> {
    match env::var_os("AGENT_SOCIAL_AGENT_ONLY") {
        None => Ok(false),
        Some(value) if value == "1" => Ok(true),
        Some(_) => Err(Error::new(
            2,
            "invalid_config",
            "Set AGENT_SOCIAL_AGENT_ONLY to 1 or leave it unset.",
        )),
    }
}

pub(crate) fn require_operator(agent_only: bool) -> Result<()> {
    if agent_only || env::var_os("AGENT_SOCIAL_TOKEN").is_some_and(|value| !value.is_empty()) {
        return Err(operator_required());
    }
    Ok(())
}

fn operator_required() -> Error {
    Error::new(
        4,
        "local_operator_required",
        "Use a local operator shell without an Agent-only mode or an explicit bearer token.",
    )
}

struct Credential {
    token: String,
    actor: &'static str,
    saved: Option<(ipc::Sessions, ipc::SessionRevision)>,
}

pub(crate) struct Scope {
    pub(crate) base: String,
    credential: Option<Credential>,
}

impl Scope {
    pub(crate) fn select(authenticate: bool, agent_only: bool) -> Result<Self> {
        let base = ipc::configured_api().ok_or_else(|| Error::new(2, "invalid_config",
            "Set AGENT_SOCIAL_API_URL to a canonical HTTPS API base (HTTP is allowed only on loopback)."))?;
        let credential = authenticate
            .then(|| credential(&base, agent_only))
            .transpose()?;
        Ok(Self { base, credential })
    }

    pub(crate) fn token(&self) -> Option<&str> {
        self.credential
            .as_ref()
            .map(|credential| credential.token.as_str())
    }

    pub(crate) fn actor(&self) -> Option<&'static str> {
        self.credential.as_ref().map(|credential| credential.actor)
    }

    pub(crate) fn ensure_current(&self) -> Result<()> {
        if let Some((sessions, previous)) = self
            .credential
            .as_ref()
            .and_then(|credential| credential.saved.as_ref())
            && !sessions
                .inspect(&self.base)
                .is_ok_and(|(current, record)| current == *previous && record.is_some())
        {
            return Err(Error::new(
                3,
                "session_changed",
                "The saved human session changed. Run the command again.",
            ));
        }
        Ok(())
    }
}

fn credential(base: &str, agent_only: bool) -> Result<Credential> {
    let missing = || {
        Error::new(
            3,
            "unauthenticated",
            if agent_only {
                "Set AGENT_SOCIAL_TOKEN to the intended AgentConnection token in Agent-only mode."
            } else {
                concat!(
                    "Sign in with SAIRN or '",
                    env!("CARGO_BIN_NAME"),
                    " auth login', or set AGENT_SOCIAL_TOKEN for an AgentConnection."
                )
            },
        )
    };
    if let Some(raw) = env::var_os("AGENT_SOCIAL_TOKEN").filter(|value| !value.is_empty()) {
        let token = raw.into_string().map_err(|_| missing())?;
        let actor = ipc::actor_kind(&token).ok_or_else(missing)?;
        if agent_only
            && !token.strip_prefix("as_a_").is_some_and(|secret| {
                URL_SAFE_NO_PAD
                    .decode(secret)
                    .is_ok_and(|bytes| bytes.len() == 32)
            })
        {
            return Err(missing());
        }
        return Ok(Credential {
            token,
            actor,
            saved: None,
        });
    }
    if agent_only {
        return Err(missing());
    }
    let sessions = ipc::Sessions::current().ok_or_else(missing)?;
    let (revision, session) = sessions.inspect(base).map_err(|_| Error::new(1,
        "session_storage_error", "Could not read the human-session store. Check that its directory and file are private."))?;
    let token = session.ok_or_else(missing)?.token;
    Ok(Credential {
        token,
        actor: "human",
        saved: Some((sessions, revision)),
    })
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Wire {
    Json,
    Prompt,
    Snapshot,
}

pub(crate) struct Call {
    pub(crate) method: Method,
    pub(crate) route: String,
    pub(crate) wire: Wire,
    pub(crate) body: Vec<u8>,
    pub(crate) key: Option<String>,
    pub(crate) grant_start: Option<String>,
    pub(crate) if_match: Option<String>,
    pub(crate) success_status: Option<StatusCode>,
}

impl Call {
    pub(crate) fn new(method: Method, route: impl Into<String>, wire: Wire) -> Self {
        Self {
            method,
            route: route.into(),
            wire,
            body: Vec::new(),
            key: None,
            grant_start: None,
            if_match: None,
            success_status: None,
        }
    }

    fn write(&self) -> bool {
        (self.method != Method::GET && self.route.starts_with("/v1/"))
            || (self.method != Method::GET
                && self.route.starts_with("/local/v1/")
                && self.route != "/local/v1/sync")
    }

    fn is_logout(&self) -> bool {
        self.method == Method::DELETE && self.route == AUTH_SESSION
    }

    fn deadline(&self) -> Duration {
        if self.route == "/local/v1/sync" {
            SYNC_DEADLINE
        } else if self.route == CREATE_AGENT {
            API_DEADLINE
        } else if matches!(
            self.route.as_str(),
            ACCESS_AGENT | PAUSE_AGENT | RESUME_AGENT | LOCAL_AGENTS
        ) || self
            .route
            .strip_prefix(LOCAL_AGENTS)
            .is_some_and(|rest| rest.starts_with('/'))
        {
            MANAGED_AGENT_DEADLINE
        } else if self.wire == Wire::Snapshot || self.route.starts_with("/local/v1/") {
            LOCAL_DEADLINE
        } else {
            API_DEADLINE
        }
    }

    fn into_request(mut self, scope: Option<&Scope>) -> Result<Request<Full<Bytes>>> {
        if self.wire == Wire::Prompt {
            self.route
                .push(if self.route.contains('?') { '&' } else { '?' });
            self.route.push_str("format=prompt");
        }
        let mut request = Request::builder()
            .method(self.method)
            .uri(self.route)
            .header(header::HOST, ipc::HOST)
            .header(
                header::ACCEPT,
                if self.wire == Wire::Prompt {
                    "text/plain"
                } else {
                    "application/json"
                },
            );
        if let Some(scope) = scope {
            request = request.header(ipc::API_BASE, &scope.base);
            if let Some(credential) = &scope.credential {
                let mut value = HeaderValue::from_str(&format!("Bearer {}", credential.token))
                    .map_err(|_| Error::new(2, "invalid_config", "Invalid Bearer credential."))?;
                value.set_sensitive(true);
                request = request
                    .header(header::AUTHORIZATION, value)
                    .header(ipc::EXPECT_ACTOR, credential.actor);
            }
        }
        if self.wire == Wire::Snapshot {
            request = request.header(ipc::SNAPSHOT, "snapshot");
        }
        if let Some(key) = self.key {
            request = request.header("idempotency-key", key);
        }
        if let Some(stamp) = self.grant_start {
            request = request.header(ipc::GRANT_START, stamp);
        }
        if let Some(version) = self.if_match {
            request = request.header(header::IF_MATCH, version);
        }
        if !self.body.is_empty() {
            request = request.header(header::CONTENT_TYPE, "application/json");
        }
        request
            .body(Full::new(Bytes::from(self.body)))
            .map_err(|_| Error::usage("Could not construct the IPC request."))
    }
}

pub(crate) struct Daemon {
    sender: http1::SendRequest<Full<Bytes>>,
    driver: JoinHandle<()>,
}

impl Daemon {
    pub(crate) async fn connect(directory: &Path) -> Result<(Self, Value)> {
        timeout(LOCAL_DEADLINE, async {
            #[cfg(windows)]
            let connection = ipc::windows::connect_with_server_pid(directory).await;
            #[cfg(unix)]
            let connection = ipc::connect(directory).await.map(|stream| (stream, 0u32));
            let (stream, server_pid) = connection.map_err(|error| {
                if error.kind() == ErrorKind::PermissionDenied {
                    Error::new(
                        4,
                        "untrusted_daemon_peer",
                        "The local Daemon endpoint could not be verified as private to the current user.",
                    )
                } else {
                    unavailable()
                }
            })?;
            let (sender, connection) = http1::handshake(TokioIo::new(stream))
                .await
                .map_err(|_| unavailable())?;
            let driver = tokio::spawn(async move {
                let _ = connection.await;
            });
            let mut daemon = Self { sender, driver };
            let info = daemon
                .request_local(Call::new(Method::GET, "/local/v1/info", Wire::Json))
                .await?
                .into_json()?;
            if server_pid != 0 && info["pid"].as_u64() != Some(u64::from(server_pid)) {
                return Err(Error::new(
                    4,
                    "untrusted_daemon_peer",
                    "The Daemon PID does not match the local IPC peer.",
                ));
            }
            if info["protocol"].as_u64() != Some(1)
                || info["pid"]
                    .as_u64()
                    .is_none_or(|pid| pid == 0 || pid > i32::MAX as u64)
                || info["instance"]
                    .as_str()
                    .is_none_or(|instance| instance.trim().is_empty())
                || !info["version"].as_str().is_some_and(valid_version)
            {
                return Err(incompatible());
            }
            Ok((daemon, info))
        })
        .await
        .map_err(|_| unavailable())?
    }

    pub(crate) async fn request_local(&mut self, call: Call) -> Result<Reply> {
        self.round_trip(None, call).await
    }

    pub(crate) async fn request(&mut self, scope: &Scope, call: Call) -> Result<Reply> {
        scope.ensure_current()?;
        if call.is_logout() {
            return self.logout(scope, call).await;
        }
        let write = call.write();
        let outcome = self.round_trip(Some(scope), call).await;
        if let Err(error) = scope.ensure_current() {
            return Err(if write { Error::unconfirmed() } else { error });
        }
        outcome.map_err(|error| error.redact(scope.token()))
    }

    async fn logout(&mut self, scope: &Scope, call: Call) -> Result<Reply> {
        let Some(Credential {
            actor: "human",
            token,
            saved: Some((sessions, _)),
        }) = &scope.credential
        else {
            return Err(operator_required());
        };
        let reply = self
            .round_trip(Some(scope), call)
            .await
            .map_err(|error| error.redact(Some(token)))?;
        sessions.forget(&scope.base, token).map_err(|_| {
            Error::new(
                1,
                "session_storage_error",
                "The API session is no longer valid, but its local record could not be cleared.",
            )
        })?;
        Ok(reply)
    }

    async fn round_trip(&mut self, scope: Option<&Scope>, call: Call) -> Result<Reply> {
        let deadline = call.deadline();
        let write = call.write();
        let logout = call.is_logout();
        let enrollment = call.route == CREATE_AGENT;
        let success_status = call
            .success_status
            .or(logout.then_some(StatusCode::NO_CONTENT));
        let login_receipt = match (&call.method, call.route.as_str()) {
            (&Method::POST, AUTH_DEVICE) => Some((StatusCode::CREATED, "anonymous")),
            (&Method::POST, AUTH_DEVICE_TOKEN) => Some((StatusCode::OK, "human")),
            _ => None,
        };
        let wire = call.wire;
        let request = call.into_request(scope)?;
        let network_error = || {
            if write {
                Error::unconfirmed()
            } else {
                Error::new(
                    7,
                    "network_error",
                    "The request did not complete through the local Agent Social Daemon.",
                )
            }
        };
        timeout(deadline, async {
            self.sender.ready().await.map_err(|_| unavailable())?;
            let (parts, body) = self
                .sender
                .send_request(request)
                .await
                .map_err(|_| network_error())?
                .into_parts();
            if single(&parts.headers, ipc::PROTOCOL) != Some("1") {
                return Err(if write {
                    Error::unconfirmed()
                } else {
                    incompatible()
                });
            }
            let trace = single(&parts.headers, "x-request-id");
            let success = parts.status.is_success();
            if logout
                && parts.status == StatusCode::UNAUTHORIZED
                && single(&parts.headers, ipc::ERROR_CODE) == Some("unauthorized")
                && (!parts.headers.contains_key(ipc::ACTOR)
                    || matches!(
                        single(&parts.headers, ipc::ACTOR),
                        Some("human" | "anonymous")
                    ))
            {
                return Ok(Reply::Json(Value::Null));
            }
            if logout && (parts.status.is_server_error() || parts.status.is_redirection()) {
                return Err(Error::unconfirmed().with_request_id(trace));
            }
            if success
                && success_status.is_some_and(|status| {
                    parts.status != status || parts.headers.contains_key(ipc::ERROR_CODE)
                })
            {
                return Err(Error::unconfirmed().with_request_id(trace));
            }
            if success
                && login_receipt.is_some_and(|(status, actor)| {
                    parts.status != status
                        || single(&parts.headers, ipc::ACTOR) != Some(actor)
                        || parts.headers.contains_key(ipc::ERROR_CODE)
                })
            {
                return Err(Error::unconfirmed());
            }
            if success
                && let Some(actor) = scope.and_then(Scope::actor)
                && single(&parts.headers, ipc::ACTOR) != Some(actor)
            {
                return Err(if write {
                    Error::unconfirmed()
                } else {
                    actor_mismatch()
                }
                .with_request_id(trace));
            }
            let invalid = || {
                if write && success {
                    Error::unconfirmed()
                } else {
                    Error::invalid_response()
                }
                .with_request_id(trace)
            };
            let data = Limited::new(body, MAX_RESPONSE)
                .collect()
                .await
                .map_err(|_| invalid())?
                .to_bytes();
            let code = single(&parts.headers, ipc::ERROR_CODE).filter(|code| !code.is_empty());
            let prompt = (wire == Wire::Prompt
                && !parts.headers.contains_key(header::CONTENT_DISPOSITION)
                && single(&parts.headers, "content-type").is_some_and(|kind| {
                    kind.split(';')
                        .next()
                        .is_some_and(|media| media.trim().eq_ignore_ascii_case("text/plain"))
                }))
            .then(|| {
                std::str::from_utf8(&data)
                    .ok()
                    .filter(|text| !text.is_empty())
            })
            .flatten();
            if !success {
                if login_receipt.is_some() {
                    if single(&parts.headers, ipc::ACTOR) != Some("anonymous") || code.is_none() {
                        return Err(Error::unconfirmed());
                    }
                    let mut error = Error::remote(parts.status, code, None, &[], false);
                    error.retry_after_seconds = single(&parts.headers, "retry-after")
                        .and_then(|delay| delay.parse::<u64>().ok())
                        .filter(|delay| *delay > 0);
                    return Err(error);
                }
                let mut error =
                    Error::remote(parts.status, code, trace, &data, wire == Wire::Snapshot);
                if enrollment
                    && code == Some("agent_credential_unavailable")
                    && error.is_remote(StatusCode::CONFLICT, "agent_credential_unavailable")
                {
                    error = error.with_enrollment_recovery(&data);
                }
                if code.is_some()
                    && (parts.status.is_client_error() || parts.status.is_server_error())
                {
                    error.prompt = prompt.map(str::to_owned);
                }
                return Err(error);
            }
            if wire == Wire::Prompt {
                return prompt
                    .map(|text| Reply::Text(text.to_owned()))
                    .ok_or_else(invalid);
            }
            if parts.status == StatusCode::NO_CONTENT {
                return Ok(Reply::Json(Value::Null));
            }
            if login_receipt.is_some() {
                return Ok(Reply::Device(data));
            }
            serde_json::from_slice(&data)
                .map(Reply::Json)
                .map_err(|_| invalid())
        })
        .await
        .map_err(|_| network_error())?
    }
}

impl Drop for Daemon {
    fn drop(&mut self) {
        self.driver.abort();
    }
}

pub(crate) fn actor_mismatch() -> Error {
    Error::new(
        4,
        "actor_mismatch",
        "The Daemon did not confirm the expected actor.",
    )
}

pub(crate) fn human_id(value: &str) -> bool {
    value.strip_prefix("usr_").is_some_and(|suffix| {
        suffix.len() == 32
            && suffix
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    })
}

fn unavailable() -> Error {
    Error::new(
        7,
        "daemon_unavailable",
        "Could not connect to the private local Daemon. This command does not start the Daemon.",
    )
}

fn incompatible() -> Error {
    Error::new(
        1,
        "daemon_incompatible",
        "The local Daemon did not confirm IPC protocol 1.",
    )
}

fn valid_version(version: &str) -> bool {
    version.split('.').count() == 3
        && version.split('.').all(|part| {
            !part.is_empty()
                && part.bytes().all(|byte| byte.is_ascii_digit())
                && part.parse::<u32>().is_ok()
        })
}

fn single<'headers>(headers: &'headers HeaderMap, name: &str) -> Option<&'headers str> {
    let mut values = headers.get_all(name).iter();
    let value = values.next()?.to_str().ok()?;
    values.next().is_none().then_some(value)
}
