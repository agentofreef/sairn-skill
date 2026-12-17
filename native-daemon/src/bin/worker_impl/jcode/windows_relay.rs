use super::{PromptRefs, Provider, tools::Workspace};
use crate::{
    codex::TurnError,
    jcode::{
        Chat,
        chat::send_chat,
        workspace_tools::{Exchange, Step},
    },
    turn::TurnTrace,
};
use agent_social_runtime::llm::{FailureCode, Status, tool_stream::workspace_answer};
use axum::{
    Json, Router,
    body::to_bytes,
    extract::{ConnectInfo, Request, State},
    http::{HeaderMap, Method, StatusCode, header},
    response::{IntoResponse, Response},
};
use serde_json::json;
use std::{
    ffi::c_void,
    net::{Ipv4Addr, SocketAddr, SocketAddrV4},
    sync::Arc,
    time::Duration,
};
use tokio::sync::watch;

const MAX_REQUEST: usize = 4 << 20;
const MAX_RESPONSE: usize = 8 << 20;
const TABLE_CAP: usize = 1 << 20;
const AF_INET: u32 = 2;
const TCP_TABLE_OWNER_PID_CONNECTIONS: u32 = 4;
const TCP_ESTABLISHED: u32 = 5;
const ERROR_INSUFFICIENT_BUFFER: u32 = 122;

#[link(name = "iphlpapi")]
unsafe extern "system" {
    fn GetExtendedTcpTable(
        table: *mut c_void,
        size: *mut u32,
        order: i32,
        family: u32,
        class: u32,
        reserved: u32,
    ) -> u32;
}

pub(super) fn owns_connection(pid: u32, peer: SocketAddrV4, relay: SocketAddrV4) -> bool {
    if pid == 0 || peer.ip() != &Ipv4Addr::LOCALHOST || relay.ip() != &Ipv4Addr::LOCALHOST {
        return false;
    }
    let mut table = vec![0u32; 1024];
    for _ in 0..3 {
        let mut size = std::mem::size_of_val(table.as_slice()) as u32;
        let status = unsafe {
            GetExtendedTcpTable(
                table.as_mut_ptr().cast(),
                &mut size,
                0,
                AF_INET,
                TCP_TABLE_OWNER_PID_CONNECTIONS,
                0,
            )
        };
        let bytes = size as usize;
        if status == ERROR_INSUFFICIENT_BUFFER
            && bytes > std::mem::size_of_val(table.as_slice())
            && bytes <= TABLE_CAP
        {
            table.resize(bytes.div_ceil(size_of::<u32>()), 0);
            continue;
        }
        if status != 0
            || bytes < size_of::<u32>()
            || bytes > std::mem::size_of_val(table.as_slice())
        {
            return false;
        }
        let rows = &table[1..bytes / size_of::<u32>()];
        let count = table[0] as usize;
        if count > rows.len() / 6 {
            return false;
        }
        let local_ip = u32::from_ne_bytes(peer.ip().octets());
        let remote_ip = u32::from_ne_bytes(relay.ip().octets());
        return rows.chunks_exact(6).take(count).any(|row| {
            row[0] == TCP_ESTABLISHED
                && row[1] == local_ip
                && row[2] as u16 == peer.port().to_be()
                && row[3] == remote_ip
                && row[4] as u16 == relay.port().to_be()
                && row[5] == pid
        });
    }
    false
}

pub(super) struct Relay<'a> {
    pub(super) address: SocketAddrV4,
    pub(super) capability: &'a str,
    pub(super) pid: u32,
    pub(super) chat: Arc<Chat>,
    pub(super) prompts: Arc<PromptRefs>,
    pub(super) tools: Option<Workspace>,
    pub(super) provider: Provider,
    pub(super) cancel: watch::Receiver<()>,
}

struct Route {
    trace: TurnTrace,
    completions: String,
    models: String,
    authority: String,
    address: SocketAddrV4,
    pid: u32,
    chat: Arc<Chat>,
    prompts: Arc<PromptRefs>,
    tools: Option<Workspace>,
    provider: Provider,
    client: reqwest::Client,
    cancel: watch::Receiver<()>,
}

impl Relay<'_> {
    pub(super) fn router(self) -> Result<Router, TurnError> {
        let trace = TurnTrace::current();
        trace.model(&self.provider.model);
        let client = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
            .min_tls_version(reqwest::tls::Version::TLS_1_2)
            .connect_timeout(Duration::from_secs(5))
            .build()
            .map_err(|_| TurnError::Relay)?;
        Ok(Router::new().fallback(dispatch).with_state(Arc::new(Route {
            trace,
            completions: format!("/{}/v1/chat/completions", self.capability),
            models: format!("/{}/v1/models", self.capability),
            authority: self.address.to_string(),
            address: self.address,
            pid: self.pid,
            chat: self.chat,
            prompts: self.prompts,
            tools: self.tools,
            provider: self.provider,
            client,
            cancel: self.cancel,
        })))
    }
}

fn header_value(headers: &HeaderMap, name: header::HeaderName) -> Option<&str> {
    let mut values = headers.get_all(name).iter();
    let value = values.next()?.to_str().ok()?;
    values.next().is_none().then_some(value)
}

fn media_type(headers: &HeaderMap, expected: &str) -> bool {
    header_value(headers, header::CONTENT_TYPE).is_some_and(|value| {
        value
            .split(';')
            .next()
            .is_some_and(|mime| mime.trim().eq_ignore_ascii_case(expected))
    })
}

async fn dispatch(
    State(route): State<Arc<Route>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    request: Request,
) -> Response {
    let is_models = request.uri().path() == route.models && request.method() == Method::GET;
    let is_completion =
        request.uri().path() == route.completions && request.method() == Method::POST;
    if (!is_models && !is_completion)
        || request.uri().scheme().is_some()
        || request.uri().authority().is_some()
        || request.uri().query().is_some()
        || header_value(request.headers(), header::HOST) != Some(route.authority.as_str())
        || ["authorization", "proxy-authorization", "api-key", "cookie"]
            .iter()
            .any(|name| request.headers().contains_key(*name))
        || !matches!(peer, SocketAddr::V4(peer) if owns_connection(route.pid, peer, route.address))
    {
        return StatusCode::FORBIDDEN.into_response();
    }
    let mut cancel = route.cancel.clone();
    tokio::select! {
        biased;
        _ = cancel.changed() => StatusCode::SERVICE_UNAVAILABLE.into_response(),
        response = async {
            if is_models {
                return Json(json!({"object":"list", "data":[{"id":route.provider.model, "object":"model"}]})).into_response();
            }
            match complete(&route, request).await {
                Ok(text) => ([(header::CONTENT_TYPE, "text/event-stream")], text).into_response(),
                Err(status) => status.into_response(),
            }
        } => response,
    }
}

impl Route {
    async fn upstream(&self, body: Vec<u8>) -> Result<Vec<u8>, StatusCode> {
        send_chat(body, &self.trace, |body| {
            self.provider
                .complete_chat_detailed(&self.client, body, MAX_RESPONSE)
        })
        .await
        .map_err(|failure| {
            self.trace.fail(failure.code, failure.http_status);
            self.provider.record(failure.status());
            StatusCode::BAD_GATEWAY
        })
    }

    fn invalid_response(&self, code: FailureCode) -> StatusCode {
        self.trace.fail(code, Some(StatusCode::OK.as_u16()));
        if !matches!(
            code,
            FailureCode::WorkspaceAccessDenied | FailureCode::LocalStateInvalid
        ) {
            self.provider.record(Status::Unavailable);
        }
        StatusCode::BAD_GATEWAY
    }
}

async fn complete(route: &Route, request: Request) -> Result<String, StatusCode> {
    if !media_type(request.headers(), "application/json")
        || request.headers().contains_key(header::CONTENT_ENCODING)
    {
        return Err(StatusCode::BAD_REQUEST);
    }
    let raw = to_bytes(request.into_body(), MAX_REQUEST)
        .await
        .map_err(|_| StatusCode::BAD_REQUEST)?;
    let raw = route
        .prompts
        .resolve(&raw, MAX_REQUEST)
        .ok_or(StatusCode::FORBIDDEN)?;
    let secrets = [route.provider.key.as_str()];
    let request = route
        .chat
        .request(&raw, &route.provider.model, &secrets)
        .ok_or(StatusCode::FORBIDDEN)?;
    let data = if let Some(workspace) = &route.tools {
        let mut exchange =
            Exchange::new(&request, workspace.access).ok_or(StatusCode::FORBIDDEN)?;
        loop {
            let body = exchange
                .request(MAX_REQUEST)
                .ok_or(StatusCode::PAYLOAD_TOO_LARGE)?;
            let data = route.upstream(body).await?;
            match exchange
                .step(&data, &secrets)
                .map_err(|code| route.invalid_response(code))?
            {
                Step::Complete => {
                    break workspace_answer(data).map_err(|code| route.invalid_response(code))?;
                }
                Step::Correct => continue,
                Step::Invoke(actions) => {
                    workspace
                        .check_batch(&actions)
                        .map_err(|code| route.invalid_response(code))?;
                    for (id, action) in actions {
                        route.trace.tool_started();
                        let result = workspace
                            .invoke(action, &secrets)
                            .await
                            .map_err(|code| route.invalid_response(code))?;
                        exchange
                            .result(&id, result, &secrets)
                            .ok_or(StatusCode::BAD_GATEWAY)?;
                    }
                }
            }
        }
    } else {
        route.upstream(request).await?
    };
    let stream = route
        .chat
        .response_detailed(&data, &secrets)
        .map_err(|code| route.invalid_response(code))?;
    route.provider.record(Status::Connected);
    Ok(stream)
}
