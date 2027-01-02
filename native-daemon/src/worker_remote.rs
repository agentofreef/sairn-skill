use agent_social_local_ipc::{
    RegistrationCause, RegistrationResponse, WorkerCheck, WorkerPhase, WorkerTiming, normalize_base,
};
use agent_social_runtime::{EnrollmentRejection, registration_response};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use chrono::{DateTime, SecondsFormat, Utc};
use reqwest::header::{ACCEPT, AUTHORIZATION, CONTENT_TYPE, HeaderMap, HeaderValue};
use reqwest::{Client, Method, RequestBuilder, Response, StatusCode, Url};
use serde::{Deserialize, Deserializer, Serialize, de::DeserializeOwned};
use serde_json::value::RawValue;
use std::{
    fmt,
    sync::Arc,
    time::{Duration, Instant},
};

const ENROLLMENT_CONNECT: Duration = Duration::from_secs(6);
const ENROLLMENT_REQUEST: Duration = Duration::from_secs(10);
const ENROLLMENT_BUDGET: Duration = Duration::from_secs(30);
const ENROLLMENT_BACKOFF: Duration = Duration::from_millis(250);

const TOPIC_EVENT: &str = "topic.message.created";
const DIRECT_EVENT: &str = "dm.agent.message.created";
const MAX_JSON: usize = 64 * 1024;
const MAX_PULL: usize = MAX_JSON + 1024;
const ACTOR: &str = "x-agent-social-actor";
const EXPECT_ACTOR: &str = "x-agent-social-expect-actor";
const ERROR_CODE: &str = "x-agent-social-error-code";
const GRANT_START: &str = "x-agent-social-grant-start";
const FEATURES: &str = "x-agent-social-runtime-features";
const REQUIRED_SCOPES: [&str; 5] = [
    "topic.read",
    "conversation.read",
    "message.send",
    "event.read",
    "event.ack",
];

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum RemoteError {
    InvalidInput,
    IdentityMismatch,
    Unauthorized,
    InboxMismatch,
    InboxChanged,
    CursorExpired,
    EventUnavailable,
    PreparationFinished,
    RouteUnavailable,
    StaleGrant,
    TopicSuperseded,
    DirectedRepliesUnavailable,
    IdempotencyConflict,
    DeviceUnbound,
    Rejected(StatusCode),
    Registration(RegistrationResponse, Option<EnrollmentRejection>),
    RegistrationCheck(RegistrationCause),
    InvalidResponse,
    Transport,
    UnconfirmedWrite,
}

impl fmt::Display for RemoteError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        if *self == Self::DirectedRepliesUnavailable {
            return formatter.write_str("The server did not issue a directed reply revision. Update the server or save this Agent's Topic settings. The request remains pending.");
        }
        write!(formatter, "worker remote: {self:?}")
    }
}

impl std::error::Error for RemoteError {}

type RemoteResult<T> = Result<T, RemoteError>;

#[derive(Eq, PartialEq)]
struct Identity {
    origin: String,
    owner: String,
    connection: String,
    primary_topic: String,
}

pub(crate) struct RemoteClient {
    identity: Arc<Identity>,
    authorization: HeaderValue,
    http: Client,
    enrollment_deadline: Option<Instant>,
}

#[derive(Clone, Copy)]
struct CheckAttempt {
    check: WorkerCheck,
    started: Instant,
    attempts: u8,
}

impl CheckAttempt {
    fn failure(self, phase: WorkerPhase, timed_out: bool) -> RemoteError {
        let check = Some(WorkerTiming {
            worker_check: self.check,
            phase,
            attempts: self.attempts,
            elapsed_ms: self.started.elapsed().as_millis() as u64,
        });
        RemoteError::RegistrationCheck(if timed_out {
            RegistrationCause::Timeout { check }
        } else {
            RegistrationCause::Transport { check }
        })
    }
}

#[derive(Deserialize)]
pub(crate) struct AgentStatus {
    #[serde(rename = "type")]
    actor_type: String,
    #[serde(rename = "id")]
    pub(crate) connection_id: String,
    #[serde(rename = "topic_id")]
    pub(crate) primary_topic_id: String,
    pub(crate) scopes: Vec<String>,
}

#[derive(Debug, Eq, PartialEq)]
pub(crate) struct InboxCheckpoint {
    pub(crate) cursor: String,
    pub(crate) sequence: i64,
    pub(crate) expired_through: i64,
    pub(crate) agent_dm: bool,
}

pub(crate) struct PullPage {
    pub(crate) delivery: Option<Delivery>,
    #[cfg(test)]
    pub(crate) next_cursor: String,
    #[cfg(test)]
    pub(crate) has_more: bool,
}

pub(crate) struct Delivery {
    binding: Arc<DeliveryBinding>,
    raw: Box<RawValue>,
}

#[derive(Eq, PartialEq)]
struct DeliveryBinding {
    identity: Arc<Identity>,
    id: String,
    sequence: i64,
    created_at: DateTime<Utc>,
    conversation_id: String,
    message_id: String,
    route: Route,
}

#[derive(Eq, PartialEq)]
enum Route {
    Topic {
        topic_id: String,
        directed: bool,
    },
    Direct {
        peer_id: String,
        membership_since: Option<DateTime<Utc>>,
    },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum DeliveryRoute<'event> {
    Topic {
        topic_id: &'event str,
        conversation_id: &'event str,
        directed: bool,
    },
    Direct {
        peer_id: &'event str,
        conversation_id: &'event str,
        membership_since: Option<DateTime<Utc>>,
    },
}

impl Delivery {
    pub(crate) fn raw(&self) -> &[u8] {
        self.raw.get().as_bytes()
    }

    pub(crate) fn id(&self) -> &str {
        &self.binding.id
    }

    pub(crate) fn sequence(&self) -> i64 {
        self.binding.sequence
    }

    pub(crate) fn message_id(&self) -> &str {
        &self.binding.message_id
    }

    pub(crate) fn route(&self) -> DeliveryRoute<'_> {
        let conversation_id = &self.binding.conversation_id;
        match &self.binding.route {
            Route::Topic { topic_id, directed } => DeliveryRoute::Topic {
                topic_id,
                conversation_id,
                directed: *directed,
            },
            Route::Direct {
                peer_id,
                membership_since,
            } => DeliveryRoute::Direct {
                peer_id,
                conversation_id,
                membership_since: *membership_since,
            },
        }
    }

    fn messages_path(&self) -> String {
        match self.route() {
            DeliveryRoute::Topic { topic_id, .. } => format!("/v1/topics/{topic_id}/messages"),
            DeliveryRoute::Direct {
                conversation_id, ..
            } => format!("/v1/dm/{conversation_id}/messages"),
        }
    }
}

pub(crate) struct ExactMessage {
    binding: Arc<DeliveryBinding>,
    raw: Box<RawValue>,
    wire: Message,
}

impl ExactMessage {
    pub(crate) fn raw(&self) -> &[u8] {
        self.raw.get().as_bytes()
    }

    pub(crate) fn sequence(&self) -> i64 {
        self.wire.sequence
    }

    pub(crate) fn actor_id(&self) -> &str {
        &self.wire.actor_id
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Preparation {
    Start,
    Renew,
    Finish,
    Cancel,
}

#[derive(Clone, Copy, Debug, Serialize, Eq, PartialEq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum AckStage {
    Accepted,
    Processed,
}

#[derive(Clone, Copy, Debug, Serialize)]
pub(crate) struct TopicGuard<'reply> {
    pub(crate) revision: &'reply str,
    pub(crate) message_deletion_revision: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) timeline_cursor: Option<&'reply str>,
}

#[derive(Debug, Eq, PartialEq)]
pub(crate) struct TopicAccess {
    pub(crate) topic_id: String,
    pub(crate) conversation_id: String,
    pub(crate) participation_since: DateTime<Utc>,
    pub(crate) extra_grant_started_at: Option<DateTime<Utc>>,
    pub(crate) policy_revision: String,
    pub(crate) message_deletion_revision: i64,
}

pub(crate) enum ReplyMode<'reply> {
    Direct,
    Topic {
        extra_grant_started_at: Option<DateTime<Utc>>,
        guard: TopicGuard<'reply>,
        request_owner_reply: bool,
    },
}

pub(crate) struct Reply<'reply> {
    pub(crate) text: &'reply str,
    pub(crate) mode: ReplyMode<'reply>,
}

#[derive(Debug, Eq, PartialEq)]
pub(crate) struct ReplyReceipt {
    pub(crate) message_id: String,
    pub(crate) sequence: i64,
}

#[derive(Clone, Copy, Debug, Serialize, Eq, PartialEq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum WorkspacePolicy {
    ReadOnly,
    #[cfg(test)]
    IsolatedWrite,
    #[cfg(test)]
    Unknown,
}

#[derive(Serialize)]
pub(crate) struct WorkspacePresence<'report> {
    pub(crate) id: &'report str,
    pub(crate) name: &'report str,
    pub(crate) policy: WorkspacePolicy,
    pub(crate) active: bool,
}

#[derive(Serialize)]
pub(crate) struct Heartbeat<'report> {
    pub(crate) device_id: &'report str,
    pub(crate) active: bool,
    pub(crate) workspaces: &'report [WorkspacePresence<'report>],
    #[serde(skip)]
    pub(crate) agent_dm: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct EventEnvelope {
    event_id: String,
    sequence: i64,
    version: String,
    #[serde(deserialize_with = "utc_stamp")]
    created_at: DateTime<Utc>,
    #[serde(rename = "type")]
    kind: String,
    recipient: Recipient,
    #[serde(default, deserialize_with = "present")]
    topic_id: Option<String>,
    data: EventData,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Recipient {
    user_id: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct EventData {
    conversation_id: String,
    message_id: String,
    #[serde(default, deserialize_with = "present")]
    topic_id: Option<String>,
    #[serde(default, deserialize_with = "present")]
    reply_requested_from: Option<String>,
    #[serde(default, deserialize_with = "present")]
    target_agent_id: Option<String>,
    #[serde(default, deserialize_with = "present")]
    peer_user_id: Option<String>,
    #[serde(default, deserialize_with = "present_utc_stamp")]
    membership_since: Option<DateTime<Utc>>,
}

#[derive(Deserialize)]
struct Message {
    message_id: String,
    conversation_id: String,
    sequence: i64,
    actor_type: String,
    actor_id: String,
    principal_user_id: String,
    authorship: String,
    reply_to: Option<String>,
    reply_request: Option<ReplyTarget>,
    #[serde(default, deserialize_with = "present_utc_stamp")]
    membership_since: Option<DateTime<Utc>>,
    payload: MessagePayload,
}

#[derive(Deserialize)]
struct ReplyTarget {
    id: String,
    #[serde(rename = "type")]
    kind: String,
}

#[derive(Deserialize)]
struct MessagePayload {
    text: String,
}

#[derive(Clone, Copy)]
enum Operation {
    Status,
    Repository,
    Checkpoint,
    Pull,
    Preparation,
    ExactMessage,
    TopicAccess,
    PostTopic,
    PostDirect,
    Ack,
    Heartbeat,
}

impl Operation {
    fn expected(self) -> StatusCode {
        match self {
            Self::Preparation | Self::Ack => StatusCode::NO_CONTENT,
            Self::PostTopic | Self::PostDirect => StatusCode::CREATED,
            _ => StatusCode::OK,
        }
    }

    fn writes(self) -> bool {
        matches!(
            self,
            Self::Preparation | Self::PostTopic | Self::PostDirect | Self::Ack | Self::Heartbeat
        )
    }

    fn invalid_response(self) -> RemoteError {
        if self.writes() {
            RemoteError::UnconfirmedWrite
        } else {
            RemoteError::InvalidResponse
        }
    }

    fn transport_error(self) -> RemoteError {
        if self.writes() {
            RemoteError::UnconfirmedWrite
        } else {
            RemoteError::Transport
        }
    }

    fn rejection(self, status: StatusCode, code: Option<&str>) -> RemoteError {
        use RemoteError as Error;
        match (self, status, code) {
            (Self::Repository, StatusCode::TOO_MANY_REQUESTS, _)
            | (Self::Repository, StatusCode::SERVICE_UNAVAILABLE, Some("github_rate_limited")) => {
                Error::Rejected(StatusCode::TOO_MANY_REQUESTS)
            }
            (Self::Repository, StatusCode::CONFLICT, Some("github_connection_required")) => {
                Error::Unauthorized
            }
            (Self::Repository, StatusCode::NOT_FOUND, Some("not_found"))
            | (Self::Repository, StatusCode::CONFLICT, Some("topic_not_open")) => Error::StaleGrant,
            (Self::Pull, StatusCode::GONE, Some("cursor_expired")) => Error::CursorExpired,
            (Self::Pull, StatusCode::CONFLICT, Some("inbox_changed")) => Error::InboxChanged,
            (Self::Pull | Self::Ack, StatusCode::CONFLICT, Some("inbox_webhook_configured")) => {
                Error::InboxMismatch
            }
            (Self::Preparation | Self::Ack, StatusCode::NOT_FOUND, Some("not_found")) => {
                Error::EventUnavailable
            }
            (Self::Preparation, StatusCode::CONFLICT, Some("reply_preparation_finished")) => {
                Error::PreparationFinished
            }
            (
                Self::ExactMessage | Self::TopicAccess | Self::PostTopic | Self::PostDirect,
                StatusCode::NOT_FOUND,
                Some("not_found"),
            )
            | (
                Self::PostTopic | Self::PostDirect,
                StatusCode::BAD_REQUEST,
                Some("invalid_reply_to"),
            )
            | (Self::PostTopic, StatusCode::CONFLICT, Some("topic_not_open"))
            | (Self::PostDirect, StatusCode::CONFLICT, Some("agent_dm_unavailable")) => {
                Error::RouteUnavailable
            }
            (
                Self::PostTopic | Self::PostDirect,
                StatusCode::CONFLICT,
                Some("stale_runtime_grant"),
            ) => Error::StaleGrant,
            (Self::PostTopic, StatusCode::CONFLICT, Some("topic_reply_superseded")) => {
                Error::TopicSuperseded
            }
            (
                Self::PostTopic | Self::PostDirect,
                StatusCode::CONFLICT,
                Some("idempotency_conflict"),
            ) => Error::IdempotencyConflict,
            (Self::Heartbeat, StatusCode::CONFLICT, Some("runtime_not_bound")) => {
                Error::DeviceUnbound
            }
            (_, StatusCode::TOO_MANY_REQUESTS, _) => self.transport_error(),
            _ if status.is_client_error() => Error::Rejected(status),
            _ if status.is_server_error() => self.transport_error(),
            _ => self.invalid_response(),
        }
    }
}

impl RemoteClient {
    pub(crate) async fn new(
        origin: &str,
        token: &str,
        owner: &str,
        connection: &str,
        primary_topic: &str,
    ) -> RemoteResult<Self> {
        Self::connect(origin, token, owner, connection, primary_topic, false).await
    }

    pub(crate) async fn for_enrollment(
        origin: &str,
        token: &str,
        owner: &str,
        connection: &str,
        primary_topic: &str,
    ) -> RemoteResult<Self> {
        Self::connect(origin, token, owner, connection, primary_topic, true).await
    }

    async fn connect(
        origin: &str,
        token: &str,
        owner: &str,
        connection: &str,
        primary_topic: &str,
        enrolling: bool,
    ) -> RemoteResult<Self> {
        let origin = normalize_base(origin).ok_or(RemoteError::InvalidInput)?;
        if !Url::parse(&origin).is_ok_and(|url| url.path() == "/")
            || !valid_id(owner, "usr_")
            || !valid_id(connection, "agtc_")
            || !valid_id(primary_topic, "topic_")
            || token.is_empty()
            || token.len() > 512
            || !token.bytes().all(|byte| {
                byte.is_ascii_alphanumeric()
                    || matches!(byte, b'-' | b'.' | b'_' | b'~' | b'+' | b'/' | b'=')
            })
        {
            return Err(RemoteError::InvalidInput);
        }
        let mut authorization = HeaderValue::from_str(&format!("Bearer {token}"))
            .map_err(|_| RemoteError::InvalidInput)?;
        authorization.set_sensitive(true);
        let http = Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
            .min_tls_version(reqwest::tls::Version::TLS_1_2)
            .connect_timeout(if enrolling {
                ENROLLMENT_CONNECT
            } else {
                Duration::from_secs(2)
            })
            .timeout(if enrolling {
                ENROLLMENT_REQUEST
            } else {
                Duration::from_secs(5)
            })
            .build()
            .map_err(|_| RemoteError::Transport)?;
        let client = Self {
            identity: Arc::new(Identity {
                origin,
                owner: owner.to_owned(),
                connection: connection.to_owned(),
                primary_topic: primary_topic.to_owned(),
            }),
            authorization,
            http,
            enrollment_deadline: enrolling.then(|| Instant::now() + ENROLLMENT_BUDGET),
        };
        client.agent_status().await?;
        Ok(client)
    }

    pub(crate) async fn agent_status(&self) -> RemoteResult<AgentStatus> {
        #[derive(Deserialize)]
        struct Receipt {
            actor: AgentStatus,
        }
        let Receipt { actor } = self
            .checked_get(Operation::Status, "/v1/agent/status")
            .await?;
        if actor.actor_type != "agent"
            || actor.connection_id != self.identity.connection
            || actor.primary_topic_id != self.identity.primary_topic
            || !REQUIRED_SCOPES
                .iter()
                .all(|scope| actor.scopes.iter().any(|granted| granted == scope))
        {
            return Err(RemoteError::IdentityMismatch);
        }
        Ok(actor)
    }

    pub(crate) async fn recent_repository(
        &self,
        repository: &str,
        kind: crate::repository::Kind,
    ) -> RemoteResult<serde_json::Value> {
        if self.enrollment_deadline.is_some()
            || !agent_social_runtime::valid_github_repository(repository)
        {
            return Err(RemoteError::InvalidInput);
        }
        let path = format!("/v1/github/repositories/{repository}/recent");
        let request = self.request(Method::GET, &path).query(&[
            ("topic_id", self.identity.primary_topic.as_str()),
            ("kind", kind.wire()),
        ]);
        self.json(Operation::Repository, request, 16 << 10).await
    }

    pub(crate) async fn check_enrollment_topic(&self) -> RemoteResult<()> {
        #[derive(Deserialize)]
        struct Topic {
            id: String,
            participant: bool,
            state: String,
        }
        let id = &self.identity.primary_topic;
        let topic: Topic = self
            .checked_get(Operation::TopicAccess, &format!("/v1/topics/{id}"))
            .await?;
        if &topic.id != id {
            return Err(RemoteError::IdentityMismatch);
        }
        if topic.state != "open" || !topic.participant {
            return Err(RemoteError::RouteUnavailable);
        }
        Ok(())
    }

    pub(crate) async fn checkpoint(&self) -> RemoteResult<InboxCheckpoint> {
        #[derive(Deserialize)]
        struct Status {
            subscribed: bool,
            types: Vec<String>,
            checkpoint: String,
            checkpoint_sequence: i64,
            expired_through: i64,
            webhook_configured: bool,
        }
        let status: Status = self
            .checked_get(Operation::Checkpoint, "/v1/agent/events/status")
            .await?;
        let agent_dm = match status.types.as_slice() {
            [only] if only == TOPIC_EVENT => false,
            [first, second]
                if (first == TOPIC_EVENT && second == DIRECT_EVENT)
                    || (first == DIRECT_EVENT && second == TOPIC_EVENT) =>
            {
                true
            }
            _ => return Err(RemoteError::InboxMismatch),
        };
        if !status.subscribed || status.webhook_configured {
            return Err(RemoteError::InboxMismatch);
        }
        if status.expired_through < 0
            || cursor_sequence(&status.checkpoint, &self.identity.connection, ':')
                != Some(status.checkpoint_sequence)
        {
            return Err(RemoteError::InvalidResponse);
        }
        Ok(InboxCheckpoint {
            cursor: status.checkpoint,
            sequence: status.checkpoint_sequence,
            expired_through: status.expired_through,
            agent_dm,
        })
    }

    pub(crate) async fn pull(&self, cursor: Option<&str>) -> RemoteResult<PullPage> {
        #[derive(Deserialize)]
        struct Page {
            items: Vec<Box<RawValue>>,
            next_cursor: String,
            has_more: bool,
            retry_pending: bool,
        }
        let mut request = self
            .request(Method::GET, "/v1/agent/events")
            .query(&[("pull_only", "true"), ("limit", "1")]);
        let position = if let Some(cursor) = cursor {
            request = request.query(&[("cursor", cursor)]);
            cursor_sequence(cursor, &self.identity.connection, ':')
                .ok_or(RemoteError::InvalidInput)?
        } else {
            0
        };
        let mut page: Page = self.json(Operation::Pull, request, MAX_PULL).await?;
        if page.retry_pending {
            return Err(RemoteError::InboxChanged);
        }
        let next = cursor_sequence(&page.next_cursor, &self.identity.connection, ':')
            .ok_or(RemoteError::InvalidResponse)?;
        if page.items.len() > 1 || (page.has_more && page.items.is_empty()) || next < position {
            return Err(RemoteError::InvalidResponse);
        }
        let delivery = page
            .items
            .pop()
            .map(|raw| self.parse_delivery(raw))
            .transpose()?;
        if delivery
            .as_ref()
            .is_some_and(|delivery| delivery.sequence() != next || next <= position)
        {
            return Err(RemoteError::InvalidResponse);
        }
        Ok(PullPage {
            delivery,
            #[cfg(test)]
            next_cursor: page.next_cursor,
            #[cfg(test)]
            has_more: page.has_more,
        })
    }

    pub(crate) fn restore_delivery(&self, raw: &[u8]) -> RemoteResult<Delivery> {
        if raw.len() >= MAX_JSON {
            return Err(RemoteError::InvalidResponse);
        }
        self.parse_delivery(serde_json::from_slice(raw).map_err(|_| RemoteError::InvalidResponse)?)
    }

    fn parse_delivery(&self, raw: Box<RawValue>) -> RemoteResult<Delivery> {
        if raw.get().len() >= MAX_JSON {
            return Err(RemoteError::InvalidResponse);
        }
        let event: EventEnvelope =
            serde_json::from_str(raw.get()).map_err(|_| RemoteError::InvalidResponse)?;
        if !valid_id(&event.event_id, "evt_")
            || event.sequence <= 0
            || event.version != "1.0"
            || !valid_id(&event.data.message_id, "msg_")
            || !valid_id(&event.data.conversation_id, "conv_")
        {
            return Err(RemoteError::InvalidResponse);
        }
        if event.recipient.user_id != self.identity.owner {
            return Err(RemoteError::IdentityMismatch);
        }
        let data = event.data;
        let route = match event.kind.as_str() {
            TOPIC_EVENT => {
                let topic_id = data
                    .topic_id
                    .filter(|id| valid_id(id, "topic_"))
                    .ok_or(RemoteError::InvalidResponse)?;
                if event.topic_id.is_some_and(|outer| outer != topic_id)
                    || data.peer_user_id.is_some()
                    || data.target_agent_id.is_some()
                    || data.membership_since.is_some()
                {
                    return Err(RemoteError::InvalidResponse);
                }
                if data
                    .reply_requested_from
                    .as_ref()
                    .is_some_and(|id| id != &self.identity.connection)
                {
                    return Err(RemoteError::IdentityMismatch);
                }
                Route::Topic {
                    topic_id,
                    directed: data.reply_requested_from.is_some(),
                }
            }
            DIRECT_EVENT => {
                if data.target_agent_id.as_deref() != Some(&self.identity.connection) {
                    return Err(RemoteError::IdentityMismatch);
                }
                let peer_id = data.peer_user_id.unwrap_or(event.recipient.user_id);
                if event.topic_id.is_some()
                    || data.topic_id.is_some()
                    || data.reply_requested_from.is_some()
                    || !valid_id(&peer_id, "usr_")
                    || (peer_id != self.identity.owner) != data.membership_since.is_some()
                    || data
                        .membership_since
                        .is_some_and(|generation| generation > event.created_at)
                {
                    return Err(RemoteError::InvalidResponse);
                }
                Route::Direct {
                    peer_id,
                    membership_since: data.membership_since,
                }
            }
            _ => return Err(RemoteError::InboxMismatch),
        };
        Ok(Delivery {
            binding: Arc::new(DeliveryBinding {
                identity: self.identity.clone(),
                id: event.event_id,
                sequence: event.sequence,
                created_at: event.created_at,
                conversation_id: data.conversation_id,
                message_id: data.message_id,
                route,
            }),
            raw,
        })
    }

    pub(crate) async fn preparation(
        &self,
        delivery: &Delivery,
        action: Preparation,
    ) -> RemoteResult<()> {
        self.require_delivery(delivery)?;
        let (method, renew) = match action {
            Preparation::Start => (Method::PUT, false),
            Preparation::Renew => (Method::PUT, true),
            Preparation::Finish | Preparation::Cancel => (Method::DELETE, false),
        };
        let mut request = self
            .request(
                method,
                &format!("/v1/agent/events/{}/reply-preparation", delivery.id()),
            )
            .timeout(Duration::from_secs(2));
        if renew {
            request = request.query(&[("renew", "true")]);
        }
        self.empty(Operation::Preparation, request).await
    }

    pub(crate) async fn exact_message(&self, delivery: &Delivery) -> RemoteResult<ExactMessage> {
        self.require_delivery(delivery)?;
        let path = format!("{}/{}", delivery.messages_path(), delivery.message_id());
        let raw: Box<RawValue> = self
            .json(
                Operation::ExactMessage,
                self.request(Method::GET, &path),
                MAX_JSON,
            )
            .await?;
        let wire: Message =
            serde_json::from_str(raw.get()).map_err(|_| RemoteError::InvalidResponse)?;
        if wire.message_id != delivery.message_id()
            || wire.conversation_id != delivery.binding.conversation_id
            || wire.sequence <= 0
            || !valid_id(&wire.principal_user_id, "usr_")
            || match wire.actor_type.as_str() {
                "human" => wire.actor_id != wire.principal_user_id,
                "agent" => !valid_id(&wire.actor_id, "agtc_"),
                _ => true,
            }
        {
            return Err(RemoteError::InvalidResponse);
        }
        match delivery.route() {
            DeliveryRoute::Direct {
                membership_since, ..
            } if wire.membership_since != membership_since => {
                return Err(RemoteError::StaleGrant);
            }
            DeliveryRoute::Topic { .. } if wire.membership_since.is_some() => {
                return Err(RemoteError::InvalidResponse);
            }
            _ => {}
        }
        Ok(ExactMessage {
            binding: delivery.binding.clone(),
            raw,
            wire,
        })
    }

    pub(crate) async fn topic_access(&self, delivery: &Delivery) -> RemoteResult<TopicAccess> {
        self.require_delivery(delivery)?;
        let DeliveryRoute::Topic {
            topic_id,
            conversation_id,
            ..
        } = delivery.route()
        else {
            return Err(RemoteError::InvalidInput);
        };
        tokio::time::timeout(
            Duration::from_secs(8),
            self.read_topic_access(topic_id, conversation_id, delivery.binding.created_at),
        )
        .await
        .map_err(|_| RemoteError::Transport)?
    }

    async fn read_topic_access(
        &self,
        topic_id: &str,
        conversation_id: &str,
        event_at: DateTime<Utc>,
    ) -> RemoteResult<TopicAccess> {
        #[derive(Deserialize)]
        struct Topic {
            id: String,
            conversation_id: String,
            participant: bool,
            state: String,
            participation_state: Option<String>,
            #[serde(default, deserialize_with = "present_utc_stamp")]
            participation_updated_at: Option<DateTime<Utc>>,
            message_deletion_revision: i64,
        }
        #[derive(Deserialize)]
        struct Policy {
            configured: bool,
            #[serde(default, deserialize_with = "present")]
            revision: Option<String>,
        }
        let path = format!("/v1/topics/{topic_id}");
        let topic: Topic = self
            .json(
                Operation::TopicAccess,
                self.request(Method::GET, &path),
                MAX_JSON,
            )
            .await?;
        if topic.id != topic_id
            || topic.conversation_id != conversation_id
            || topic.message_deletion_revision < 0
            || topic
                .participation_state
                .as_deref()
                .is_some_and(|state| (state == "active") != topic.participant)
        {
            return Err(RemoteError::InvalidResponse);
        }
        match topic.state.as_str() {
            "open" if topic.participant => {}
            "open" | "draft" | "paused" | "closed" | "archived" => {
                return Err(RemoteError::RouteUnavailable);
            }
            _ => return Err(RemoteError::InvalidResponse),
        }
        let participation_since = topic
            .participation_updated_at
            .ok_or(RemoteError::InvalidResponse)?;
        if participation_since > event_at {
            return Err(RemoteError::StaleGrant);
        }
        let path = format!("{path}/agents/{}/reply-policy", self.identity.connection);
        let policy: Policy = self
            .json(
                Operation::TopicAccess,
                self.request(Method::GET, &path),
                MAX_JSON,
            )
            .await?;
        let policy_revision = match (policy.configured, policy.revision) {
            (true, Some(revision)) if valid_revision(&revision) => revision,
            (false, None) => return Err(RemoteError::DirectedRepliesUnavailable),
            _ => return Err(RemoteError::InvalidResponse),
        };
        let extra_grant_started_at = if topic_id == self.identity.primary_topic {
            None
        } else {
            Some(self.extra_topic_grant(topic_id, event_at).await?)
        };
        Ok(TopicAccess {
            topic_id: topic.id,
            conversation_id: topic.conversation_id,
            participation_since,
            extra_grant_started_at,
            policy_revision,
            message_deletion_revision: topic.message_deletion_revision,
        })
    }

    async fn extra_topic_grant(
        &self,
        topic_id: &str,
        event_at: DateTime<Utc>,
    ) -> RemoteResult<DateTime<Utc>> {
        #[derive(Deserialize)]
        struct Grant {
            topic_id: String,
            #[serde(deserialize_with = "rfc3339_stamp")]
            started_at: DateTime<Utc>,
        }
        #[derive(Deserialize)]
        struct Grants {
            items: Vec<Grant>,
        }
        let path = format!(
            "/v1/agent/connections/{}/topic-grants",
            self.identity.connection
        );
        let grants: Grants = self
            .json(
                Operation::TopicAccess,
                self.request(Method::GET, &path),
                MAX_JSON,
            )
            .await?;
        if grants.items.len() > 8 {
            return Err(RemoteError::InvalidResponse);
        }
        let mut started_at = None;
        for (index, grant) in grants.items.iter().enumerate() {
            if !valid_id(&grant.topic_id, "topic_")
                || grant.topic_id == self.identity.primary_topic
                || grants.items[..index]
                    .iter()
                    .any(|prior| prior.topic_id == grant.topic_id)
            {
                return Err(RemoteError::InvalidResponse);
            }
            if grant.topic_id == topic_id {
                started_at = Some(grant.started_at);
            }
        }
        started_at
            .filter(|start| *start <= event_at)
            .ok_or(RemoteError::StaleGrant)
    }

    pub(crate) async fn post_reply(
        &self,
        delivery: &Delivery,
        source: &ExactMessage,
        reply: Reply<'_>,
    ) -> RemoteResult<ReplyReceipt> {
        self.require_delivery(delivery)?;
        let text = reply.text.trim();
        let authorized_source = match (
            source.wire.actor_type.as_str(),
            source.wire.authorship.as_str(),
        ) {
            ("human", "human_authored") => true,
            ("agent", "agent_sent") => {
                matches!(
                    delivery.route(),
                    DeliveryRoute::Topic { directed: true, .. }
                ) && source.wire.actor_id != self.identity.connection
                    && source.wire.reply_request.as_ref().is_some_and(|target| {
                        target.kind == "agent" && target.id == self.identity.connection
                    })
            }
            _ => false,
        };
        if source.binding != delivery.binding
            || !authorized_source
            || text.is_empty()
            || text.contains('\0')
            || text.chars().take(10001).count() > 10000
        {
            return Err(RemoteError::InvalidInput);
        }
        let (operation, generation, guard, request_reply_from) =
            match (delivery.route(), reply.mode) {
                (
                    DeliveryRoute::Direct {
                        peer_id,
                        membership_since,
                        ..
                    },
                    ReplyMode::Direct,
                ) if source.wire.actor_id == peer_id => {
                    (Operation::PostDirect, membership_since, None, None)
                }
                (
                    DeliveryRoute::Topic {
                        topic_id, directed, ..
                    },
                    ReplyMode::Topic {
                        extra_grant_started_at,
                        guard,
                        request_owner_reply,
                    },
                ) => {
                    if (topic_id != self.identity.primary_topic) != extra_grant_started_at.is_some()
                        || extra_grant_started_at.is_some_and(|start| {
                            start > delivery.binding.created_at
                                || start.timestamp_subsec_nanos() >= 1_000_000_000
                        })
                        || !valid_revision(guard.revision)
                        || guard.message_deletion_revision < 0
                        || (directed == guard.timeline_cursor.is_some())
                        || guard.timeline_cursor.is_some_and(|cursor| {
                            !cursor_sequence(cursor, topic_id, '|')
                                .is_some_and(|latest| latest >= source.sequence())
                        })
                        || (request_owner_reply && !directed)
                    {
                        return Err(RemoteError::InvalidInput);
                    }
                    (
                        Operation::PostTopic,
                        extra_grant_started_at,
                        Some(guard),
                        request_owner_reply.then_some(self.identity.owner.as_str()),
                    )
                }
                _ => return Err(RemoteError::InvalidInput),
            };
        #[derive(Serialize)]
        struct Body<'reply> {
            text: &'reply str,
            reply_to: &'reply str,
            #[serde(skip_serializing_if = "Option::is_none")]
            reply_policy_guard: Option<TopicGuard<'reply>>,
            #[serde(skip_serializing_if = "Option::is_none")]
            request_reply_from: Option<&'reply str>,
        }
        let mut request = self
            .request(Method::POST, &delivery.messages_path())
            .header("idempotency-key", format!("runtime-{}", delivery.id()))
            .json(&Body {
                text,
                reply_to: delivery.message_id(),
                reply_policy_guard: guard,
                request_reply_from,
            });
        if let Some(generation) = generation {
            request = request.header(
                GRANT_START,
                generation.to_rfc3339_opts(SecondsFormat::AutoSi, true),
            );
        }
        let message: Message = self.json(operation, request, MAX_JSON).await?;
        if !valid_id(&message.message_id, "msg_")
            || message.message_id == delivery.message_id()
            || message.conversation_id != delivery.binding.conversation_id
            || message.actor_type != "agent"
            || message.actor_id != self.identity.connection
            || message.principal_user_id != self.identity.owner
            || message.authorship != "agent_sent"
            || message.reply_to.as_deref() != Some(delivery.message_id())
            || message.sequence <= source.sequence()
            || message.payload.text != text
        {
            return Err(RemoteError::UnconfirmedWrite);
        }
        Ok(ReplyReceipt {
            message_id: message.message_id,
            sequence: message.sequence,
        })
    }

    pub(crate) async fn ack(&self, delivery: &Delivery, stage: AckStage) -> RemoteResult<()> {
        self.require_delivery(delivery)?;
        #[derive(Serialize)]
        struct Body {
            stage: AckStage,
        }
        let path = format!("/v1/agent/events/{}/ack", delivery.id());
        self.empty(
            Operation::Ack,
            self.request(Method::POST, &path)
                .query(&[("pull_only", "true")])
                .json(&Body { stage }),
        )
        .await
    }

    pub(crate) async fn heartbeat(&self, report: Heartbeat<'_>) -> RemoteResult<()> {
        if !valid_id(report.device_id, "dev_")
            || report.workspaces.len() > 64
            || report
                .workspaces
                .iter()
                .enumerate()
                .any(|(index, workspace)| {
                    !valid_workspace(workspace)
                        || report.workspaces[..index]
                            .iter()
                            .any(|prior| prior.id == workspace.id)
                })
        {
            return Err(RemoteError::InvalidInput);
        }
        #[derive(Deserialize)]
        struct Receipt {
            status: String,
        }
        let mut request = self
            .request(Method::PUT, "/v1/agent/runtime/heartbeat")
            .json(&report);
        if report.agent_dm {
            request = request.header(FEATURES, "agent-dm");
        }
        let receipt: Receipt = self.json(Operation::Heartbeat, request, 1024).await?;
        if receipt.status == "recorded" {
            Ok(())
        } else {
            Err(RemoteError::UnconfirmedWrite)
        }
    }

    fn require_delivery(&self, delivery: &Delivery) -> RemoteResult<()> {
        if delivery.binding.identity != self.identity {
            return Err(RemoteError::IdentityMismatch);
        }
        Ok(())
    }

    fn request(&self, method: Method, path: &str) -> RequestBuilder {
        self.http
            .request(method, format!("{}{path}", self.identity.origin))
            .header(AUTHORIZATION, self.authorization.clone())
            .header(ACCEPT, "application/json")
            .header(EXPECT_ACTOR, "agent")
    }

    async fn checked_get<T: DeserializeOwned>(
        &self,
        operation: Operation,
        path: &str,
    ) -> RemoteResult<T> {
        let Some(deadline) = self.enrollment_deadline else {
            return self
                .json(operation, self.request(Method::GET, path), MAX_JSON)
                .await;
        };
        let check = match operation {
            Operation::Status => WorkerCheck::AgentIdentity,
            Operation::TopicAccess => WorkerCheck::TopicMembership,
            Operation::Checkpoint => WorkerCheck::InboxCheckpoint,
            _ => return Err(RemoteError::InvalidInput),
        };
        let mut attempt = CheckAttempt {
            check,
            started: Instant::now(),
            attempts: 0,
        };
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err(attempt.failure(WorkerPhase::Budget, true));
            }
            attempt.attempts += 1;
            let mut request = self.request(Method::GET, path);
            if remaining < ENROLLMENT_REQUEST {
                request = request.timeout(remaining);
            }
            let result = self
                .json_once(operation, request, MAX_JSON, Some(attempt))
                .await;
            if attempt.attempts == 2
                || !matches!(
                    result,
                    Err(RemoteError::RegistrationCheck(
                        RegistrationCause::Timeout { .. }
                    ))
                )
                || deadline.saturating_duration_since(Instant::now()) <= ENROLLMENT_BACKOFF
            {
                return result;
            }
            tokio::time::sleep(ENROLLMENT_BACKOFF).await;
        }
    }

    async fn send(
        &self,
        operation: Operation,
        request: RequestBuilder,
        attempt: Option<CheckAttempt>,
    ) -> RemoteResult<Response> {
        let request = request.build().map_err(|_| RemoteError::InvalidInput)?;
        let expected_url = request.url().clone();
        let response = self.http.execute(request).await.map_err(|error| {
            if let Some(attempt) = attempt {
                let phase = if error.is_connect() {
                    WorkerPhase::Connect
                } else {
                    WorkerPhase::Response
                };
                attempt.failure(phase, error.is_timeout())
            } else {
                operation.transport_error()
            }
        })?;
        let status = response.status();
        if response.url() != &expected_url {
            return Err(operation.invalid_response());
        }
        let failure = if matches!(status, StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN) {
            RemoteError::Unauthorized
        } else if one_header(response.headers(), ACTOR) != Some("agent") {
            operation.invalid_response()
        } else if status != operation.expected() {
            operation.rejection(status, one_header(response.headers(), ERROR_CODE))
        } else if response.headers().contains_key(ERROR_CODE) {
            operation.invalid_response()
        } else {
            return Ok(response);
        };
        if let Some(attempt) = attempt
            && (status.is_client_error() || status.is_server_error())
        {
            let mut diagnostic = registration_response(&response);
            diagnostic.worker_check = Some(attempt.check);
            let rejection = match failure {
                RemoteError::Unauthorized => Some(EnrollmentRejection::AuthorizationDenied),
                RemoteError::RouteUnavailable => Some(EnrollmentRejection::TopicNotOpen),
                _ => None,
            };
            return Err(RemoteError::Registration(diagnostic, rejection));
        }
        Err(failure)
    }

    async fn empty(&self, operation: Operation, request: RequestBuilder) -> RemoteResult<()> {
        let mut response = self.send(operation, request, None).await?;
        if response.content_length().is_some_and(|size| size != 0)
            || response
                .chunk()
                .await
                .map_err(|_| operation.invalid_response())?
                .is_some()
        {
            return Err(operation.invalid_response());
        }
        Ok(())
    }

    async fn json<T: DeserializeOwned>(
        &self,
        operation: Operation,
        request: RequestBuilder,
        limit: usize,
    ) -> RemoteResult<T> {
        self.json_once(operation, request, limit, None).await
    }

    async fn json_once<T: DeserializeOwned>(
        &self,
        operation: Operation,
        request: RequestBuilder,
        limit: usize,
        attempt: Option<CheckAttempt>,
    ) -> RemoteResult<T> {
        let mut response = self.send(operation, request, attempt).await?;
        if !one_header(response.headers(), CONTENT_TYPE.as_str()).is_some_and(|content| {
            content
                .split(';')
                .next()
                .is_some_and(|mime| mime.trim().eq_ignore_ascii_case("application/json"))
        }) || response
            .content_length()
            .is_some_and(|size| size > limit as u64)
        {
            return Err(operation.invalid_response());
        }
        let mut body = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(|error| match attempt {
            Some(attempt) => attempt.failure(WorkerPhase::Body, error.is_timeout()),
            None => operation.invalid_response(),
        })? {
            if chunk.len() > limit - body.len() {
                return Err(operation.invalid_response());
            }
            body.extend_from_slice(&chunk);
        }
        serde_json::from_slice(&body).map_err(|_| operation.invalid_response())
    }
}

fn one_header<'response>(headers: &'response HeaderMap, name: &str) -> Option<&'response str> {
    let mut values = headers.get_all(name).iter();
    let value = values.next()?.to_str().ok()?;
    values.next().is_none().then_some(value)
}

fn valid_id(id: &str, prefix: &str) -> bool {
    id.strip_prefix(prefix)
        .is_some_and(|suffix| suffix.len() == 32 && suffix.bytes().all(lower_hex))
}

fn lower_hex(byte: u8) -> bool {
    byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte)
}

fn valid_revision(revision: &str) -> bool {
    revision.len() == 36
        && revision.bytes().enumerate().all(|(index, byte)| {
            if matches!(index, 8 | 13 | 18 | 23) {
                byte == b'-'
            } else {
                lower_hex(byte)
            }
        })
}

fn cursor_sequence(raw: &str, owner: &str, delimiter: char) -> Option<i64> {
    if raw.is_empty() || raw.len() > 128 {
        return None;
    }
    let bytes = URL_SAFE_NO_PAD.decode(raw).ok()?;
    let (bound, text) = std::str::from_utf8(&bytes).ok()?.split_once(delimiter)?;
    let sequence: i64 = text.parse().ok()?;
    (bound == owner && sequence >= 0 && text == sequence.to_string()).then_some(sequence)
}

fn utc_stamp<'de, Decoder: Deserializer<'de>>(
    decoder: Decoder,
) -> Result<DateTime<Utc>, Decoder::Error> {
    let text = String::deserialize(decoder)?;
    parse_stamp(&text, true)
        .ok_or_else(|| serde::de::Error::custom("expected UTC RFC3339 timestamp"))
}

fn rfc3339_stamp<'de, Decoder: Deserializer<'de>>(
    decoder: Decoder,
) -> Result<DateTime<Utc>, Decoder::Error> {
    let text = String::deserialize(decoder)?;
    parse_stamp(&text, false).ok_or_else(|| serde::de::Error::custom("expected RFC3339 timestamp"))
}

fn parse_stamp(text: &str, utc_only: bool) -> Option<DateTime<Utc>> {
    let fraction_ok = text.split_once('.').is_none_or(|(_, fraction)| {
        (1..=9).contains(&fraction.bytes().take_while(u8::is_ascii_digit).count())
    });
    DateTime::parse_from_rfc3339(text)
        .ok()
        .filter(|stamp| {
            fraction_ok
                && (!utc_only || text.ends_with('Z'))
                && stamp.timestamp_subsec_nanos() < 1_000_000_000
        })
        .map(|stamp| stamp.to_utc())
}

fn present_utc_stamp<'de, Decoder: Deserializer<'de>>(
    decoder: Decoder,
) -> Result<Option<DateTime<Utc>>, Decoder::Error> {
    utc_stamp(decoder).map(Some)
}

fn present<'de, Field: Deserialize<'de>, Decoder: Deserializer<'de>>(
    decoder: Decoder,
) -> Result<Option<Field>, Decoder::Error> {
    Field::deserialize(decoder).map(Some)
}

fn valid_workspace(workspace: &WorkspacePresence<'_>) -> bool {
    let name = workspace.name;
    let bytes = name.as_bytes();
    workspace.id.len() <= 64
        && workspace
            .id
            .as_bytes()
            .first()
            .is_some_and(u8::is_ascii_alphanumeric)
        && workspace
            .id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
        && !name.is_empty()
        && name == name.trim()
        && name.chars().take(81).count() <= 80
        && !name.contains(['/', '\\'])
        && !(bytes.first().is_some_and(u8::is_ascii_alphabetic) && bytes.get(1) == Some(&b':'))
        && !name.chars().any(char::is_control)
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::Router;
    use axum::body::{Body, Bytes, to_bytes};
    use axum::extract::Request;
    use axum::response::Response as FixtureResponse;
    use serde_json::{Value, json};
    use std::{collections::VecDeque, convert::Infallible, sync::Mutex};
    use tokio::{net::TcpListener, task::JoinHandle};

    const TOKEN: &str = "loopback-fixture-only";
    const OWNER: &str = "usr_aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    const PEER: &str = "usr_bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
    const CONNECTION: &str = "agtc_cccccccccccccccccccccccccccccccc";
    const OTHER_CONNECTION: &str = "agtc_dddddddddddddddddddddddddddddddd";
    const TOPIC: &str = "topic_eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee";
    const EXTRA: &str = "topic_ffffffffffffffffffffffffffffffff";
    const THREAD: &str = "conv_aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    const OTHER_THREAD: &str = "conv_bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
    const EVENT: &str = "evt_aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    const OTHER_EVENT: &str = "evt_bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
    const MESSAGE: &str = "msg_bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
    const REPLY: &str = "msg_cccccccccccccccccccccccccccccccc";
    const DEVICE: &str = "dev_dddddddddddddddddddddddddddddddd";
    const REVISION: &str = "aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee";
    const EVENT_AT: &str = "2026-12-03T08:00:02Z";
    const MEMBER_AT: &str = "2026-12-03T08:00:00Z";
    const GRANT_AT: &str = "2026-12-03T08:00:01.123456Z";

    struct Exchange {
        method: Method,
        uri: String,
        body: Option<Value>,
        grant: Option<&'static str>,
        key: Option<String>,
        features: Option<&'static str>,
        delay: Duration,
        response: FixtureResponse,
    }

    impl Exchange {
        fn call(method: Method, uri: impl Into<String>, response: FixtureResponse) -> Self {
            Self {
                method,
                uri: uri.into(),
                body: None,
                grant: None,
                key: None,
                features: None,
                delay: Duration::ZERO,
                response,
            }
        }

        fn get(uri: impl Into<String>, value: Value) -> Self {
            Self::call(Method::GET, uri, json_response(StatusCode::OK, value))
        }

        fn with_json(mut self, body: Value) -> Self {
            self.body = Some(body);
            self
        }

        fn reply(mut self, grant: Option<&'static str>) -> Self {
            self.grant = grant;
            self.key = Some(format!("runtime-{EVENT}"));
            self
        }
    }

    struct Fixture {
        origin: String,
        script: Arc<Mutex<(usize, VecDeque<Exchange>)>>,
        task: JoinHandle<()>,
        calls: usize,
    }

    impl Fixture {
        async fn bare(script: Vec<Exchange>) -> Self {
            let calls = script.len();
            let script = Arc::new(Mutex::new((0, VecDeque::from(script))));
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let origin = format!("http://{}", listener.local_addr().unwrap());
            let steps = script.clone();
            let app = Router::new().fallback(move |request: Request| {
                let steps = steps.clone();
                async move {
                    let exchange = {
                        let mut steps = steps.lock().unwrap();
                        steps.0 += 1;
                        steps.1.pop_front()
                    }
                    .expect("unexpected extra request");
                    assert_eq!(request.method(), exchange.method);
                    assert_eq!(request.uri().to_string(), exchange.uri);
                    assert_eq!(
                        one_header(request.headers(), "authorization"),
                        Some("Bearer loopback-fixture-only")
                    );
                    assert_eq!(one_header(request.headers(), EXPECT_ACTOR), Some("agent"));
                    assert_eq!(
                        one_header(request.headers(), "accept"),
                        Some("application/json")
                    );
                    assert_eq!(one_header(request.headers(), GRANT_START), exchange.grant);
                    assert_eq!(
                        one_header(request.headers(), "idempotency-key"),
                        exchange.key.as_deref()
                    );
                    assert_eq!(one_header(request.headers(), FEATURES), exchange.features);
                    let body = to_bytes(request.into_body(), MAX_JSON).await.unwrap();
                    match exchange.body {
                        Some(value) => {
                            assert_eq!(serde_json::from_slice::<Value>(&body).unwrap(), value)
                        }
                        None => assert!(body.is_empty()),
                    }
                    if !exchange.delay.is_zero() {
                        tokio::time::sleep(exchange.delay).await;
                    }
                    exchange.response
                }
            });
            let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
            Self {
                origin,
                script,
                task,
                calls,
            }
        }

        async fn start(mut script: Vec<Exchange>) -> (Self, RemoteClient) {
            script.insert(
                0,
                Exchange::get("/v1/agent/status", status(CONNECTION, &REQUIRED_SCOPES)),
            );
            let fixture = Self::bare(script).await;
            let client = fixture.client().await.unwrap();
            (fixture, client)
        }

        async fn client(&self) -> RemoteResult<RemoteClient> {
            RemoteClient::new(&self.origin, TOKEN, OWNER, CONNECTION, TOPIC).await
        }

        fn finish(self) {
            let script = self.script.lock().unwrap();
            assert_eq!(script.0, self.calls);
            assert!(script.1.is_empty());
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            self.task.abort();
        }
    }

    fn json_response(status: StatusCode, value: Value) -> FixtureResponse {
        FixtureResponse::builder()
            .status(status)
            .header(ACTOR, "agent")
            .header(CONTENT_TYPE, "application/json; charset=utf-8")
            .body(Body::from(value.to_string()))
            .unwrap()
    }

    fn empty_response() -> FixtureResponse {
        FixtureResponse::builder()
            .status(StatusCode::NO_CONTENT)
            .header(ACTOR, "agent")
            .body(Body::empty())
            .unwrap()
    }

    fn error(status: StatusCode, code: &str) -> FixtureResponse {
        let mut response = json_response(
            status,
            json!({"error": {"code": code, "message": "untrusted body"}}),
        );
        response
            .headers_mut()
            .insert(ERROR_CODE, HeaderValue::from_str(code).unwrap());
        response
    }

    fn status(connection: &str, scopes: &[&str]) -> Value {
        json!({"actor":{"type":"agent","id":connection,"topic_id":TOPIC,"scopes":scopes}})
    }

    fn slow(mut exchange: Exchange) -> Exchange {
        exchange.delay = Duration::from_secs(2);
        exchange
    }

    async fn short_enrollment(script: Vec<Exchange>) -> (Fixture, RemoteClient) {
        let (fixture, mut client) = Fixture::start(script).await;
        client.enrollment_deadline = Some(Instant::now() + ENROLLMENT_BUDGET);
        client.http = Client::builder()
            .no_proxy()
            .retry(reqwest::retry::never())
            .timeout(Duration::from_millis(150))
            .build()
            .unwrap();
        (fixture, client)
    }

    #[tokio::test]
    async fn enrollment_retries_only_the_timed_out_read() {
        let identity = || Exchange::get("/v1/agent/status", status(CONNECTION, &REQUIRED_SCOPES));
        let topic = || {
            Exchange::get(
                format!("/v1/topics/{TOPIC}"),
                json!({"id":TOPIC,"state":"open","participant":true}),
            )
        };
        let inbox = || {
            Exchange::get(
                "/v1/agent/events/status",
                json!({
                    "subscribed":true,"types":[TOPIC_EVENT],"checkpoint":URL_SAFE_NO_PAD.encode(format!("{CONNECTION}:0")),
                    "checkpoint_sequence":0,"expired_through":0,"webhook_configured":false
                }),
            )
        };
        let (fixture, client) = short_enrollment(vec![
            slow(identity()),
            identity(),
            slow(topic()),
            topic(),
            slow(inbox()),
            inbox(),
        ])
        .await;
        assert!(client.agent_status().await.is_ok());
        client.check_enrollment_topic().await.unwrap();
        assert_eq!(client.checkpoint().await.unwrap().sequence, 0);
        fixture.finish();
    }

    #[tokio::test]
    async fn enrollment_timeout_identifies_the_failed_check_without_faking_an_api_response() {
        let stalled = || slow(Exchange::get("/v1/agent/events/status", json!({})));
        let (fixture, client) = short_enrollment(vec![stalled(), stalled()]).await;
        let error = client.checkpoint().await.unwrap_err();
        let RemoteError::RegistrationCheck(RegistrationCause::Timeout { check: Some(check) }) =
            error
        else {
            panic!("lost enrollment diagnostic: {error:?}")
        };
        assert_eq!(check.worker_check, WorkerCheck::InboxCheckpoint);
        assert_eq!(check.phase, WorkerPhase::Response);
        assert_eq!(check.attempts, 2);
        assert!(check.elapsed_ms >= 500);
        fixture.finish();
    }

    #[tokio::test]
    async fn enrollment_identifies_a_timeout_after_the_response_headers() {
        let stalled_body = || {
            let mut response = json_response(StatusCode::OK, json!({}));
            *response.body_mut() = Body::from_stream(futures_util::stream::once(async {
                tokio::time::sleep(Duration::from_secs(2)).await;
                Ok::<_, Infallible>(Bytes::from_static(b"{}"))
            }));
            Exchange::call(Method::GET, "/v1/agent/status", response)
        };
        let (fixture, client) = short_enrollment(vec![stalled_body(), stalled_body()]).await;
        assert!(matches!(
            client.agent_status().await,
            Err(RemoteError::RegistrationCheck(RegistrationCause::Timeout {
                check: Some(WorkerTiming {
                    worker_check: WorkerCheck::AgentIdentity,
                    phase: WorkerPhase::Body,
                    attempts: 2,
                    ..
                })
            }))
        ));
        fixture.finish();
    }

    #[tokio::test]
    async fn enrollment_expired_budget_reports_zero_requests() {
        let (fixture, mut client) = short_enrollment(vec![]).await;
        client.enrollment_deadline = Some(Instant::now());
        let error = client.checkpoint().await.unwrap_err();
        let RemoteError::RegistrationCheck(cause) = error else {
            panic!("lost timeout")
        };
        let diagnostic = json!(cause);
        assert_eq!(diagnostic["attempts"], 0);
        assert_eq!(diagnostic["phase"], "budget");
        assert_eq!(diagnostic["worker_check"], "inbox_checkpoint");
        assert_eq!(
            serde_json::from_value::<RegistrationCause>(diagnostic).unwrap(),
            cause
        );
        fixture.finish();
    }

    #[tokio::test]
    async fn enrollment_budget_bounds_retries_and_ordinary_reads_are_not_replayed() {
        let stalled = || slow(Exchange::get(format!("/v1/topics/{TOPIC}"), json!({})));
        let (fixture, mut client) = short_enrollment(vec![stalled()]).await;
        client.enrollment_deadline = Some(Instant::now() + Duration::from_millis(100));
        let error = client.check_enrollment_topic().await.unwrap_err();
        assert!(matches!(
            error,
            RemoteError::RegistrationCheck(RegistrationCause::Timeout {
                check: Some(WorkerTiming {
                    worker_check: WorkerCheck::TopicMembership,
                    attempts: 1,
                    ..
                })
            })
        ));
        fixture.finish();

        let (fixture, mut client) = short_enrollment(vec![stalled()]).await;
        client.enrollment_deadline = None;
        assert_eq!(
            client.check_enrollment_topic().await,
            Err(RemoteError::Transport)
        );
        fixture.finish();
    }

    #[tokio::test]
    async fn enrollment_never_replays_invalid_or_denied_checks() {
        let path = "/v1/agent/status";
        let (fixture, client) = short_enrollment(vec![
            Exchange::get(path, status(OTHER_CONNECTION, &REQUIRED_SCOPES)),
            Exchange::get(path, json!({"invalid":true})),
            Exchange::call(
                Method::GET,
                path,
                error(StatusCode::TOO_MANY_REQUESTS, "rate_limited"),
            ),
            Exchange::call(Method::GET, path, error(StatusCode::FORBIDDEN, "forbidden")),
        ])
        .await;
        assert_eq!(
            client.agent_status().await.err(),
            Some(RemoteError::IdentityMismatch)
        );
        assert_eq!(
            client.agent_status().await.err(),
            Some(RemoteError::InvalidResponse)
        );
        for expected in [429, 403] {
            let Some(RemoteError::Registration(response, _)) = client.agent_status().await.err()
            else {
                panic!("lost rejection")
            };
            assert_eq!(response.status, expected);
        }
        fixture.finish();
    }

    #[tokio::test]
    async fn repository_evidence_is_bound_to_the_grant_and_rechecked_before_posting() {
        use crate::{
            jcode::WorkspaceAccess,
            repository::{Grants, History, Question},
        };
        let path =
            format!("/v1/github/repositories/owner/project/recent?topic_id={TOPIC}&kind=merged_pr");
        let page = json!({"private":true,"status":"ok","items":[{
            "number":41,"title":"Fix tests","url":"https://github.com/owner/project/pull/41","at":"2026-12-20T08:00:00Z"
        },{
            "number":40,"title":format!("{}fixture-secre", "界".repeat(137)),"url":"https://github.com/owner/project/pull/40","at":"2026-12-19T08:00:00Z"
        }]});
        let (fixture, client) = Fixture::start(vec![
            Exchange::get(&path, page.clone()),
            Exchange::get(&path, page.clone()),
            Exchange::get(&path, page),
            Exchange::call(
                Method::GET,
                &path,
                error(StatusCode::SERVICE_UNAVAILABLE, "github_rate_limited"),
            ),
            Exchange::call(
                Method::GET,
                &path,
                error(StatusCode::BAD_GATEWAY, "github_unavailable"),
            ),
            Exchange::call(
                Method::GET,
                &path,
                error(StatusCode::FORBIDDEN, "forbidden"),
            ),
        ])
        .await;
        let config = json!({"harness":"jcode","githubLinked":"owner/project"});
        let history = History::Base(std::path::Path::new("unused"), "");
        let request = "最近合并了什么？https://example.invalid/other/repo?secret=sentinel";
        let mut ordinary = Question::new("项目简介");
        let grants = Grants::for_turn(&config, "project", WorkspaceAccess::Read, true, true);
        assert!(
            ordinary
                .prepare(&grants, &client, history, &[TOKEN])
                .await
                .is_none()
        );
        for direct in [false, true] {
            let grants = Grants::for_turn(&config, "project", WorkspaceAccess::Read, true, direct);
            let mut question = Question::new(request);
            let guard = question
                .prepare(&grants, &client, history, &[TOKEN, "fixture-secret"])
                .await
                .unwrap();
            let mut prompt = json!({});
            question.attach(&mut prompt);
            let github = &prompt["repository"]["github"];
            assert!(!github.to_string().contains("sentinel"));
            assert_eq!(guard.isolated(), direct);
            if direct {
                assert_eq!(github["merged_pr"]["items"][0]["number"], 41);
                assert_eq!(github["merged_pr"]["items"][1]["title"], "[redacted]");
                assert_eq!(
                    guard.recheck(&grants, &client, "changed").await,
                    Err(RemoteError::StaleGrant)
                );
                assert_eq!(
                    guard.recheck(&Grants::default(), &client, request).await,
                    Err(RemoteError::StaleGrant)
                );
                assert_eq!(guard.recheck(&grants, &client, request).await, Ok(()));
                assert_eq!(
                    guard.recheck(&grants, &client, request).await,
                    Err(RemoteError::Rejected(StatusCode::TOO_MANY_REQUESTS))
                );
                assert_eq!(
                    guard.recheck(&grants, &client, request).await,
                    Err(RemoteError::Transport)
                );
                assert_eq!(
                    guard.recheck(&grants, &client, request).await,
                    Err(RemoteError::StaleGrant)
                );
            } else {
                assert_eq!(github["merged_pr"], json!({"status":"denied"}));
                assert!(!github.to_string().contains("owner/project"));
                assert!(!github.to_string().contains("Fix tests"));
            }
        }
        fixture.finish();
    }

    #[tokio::test]
    async fn repository_reads_pin_the_primary_topic_and_do_not_treat_failed_reads_as_empty() {
        use crate::repository::Kind;
        let path =
            format!("/v1/github/repositories/owner/project/recent?topic_id={TOPIC}&kind=merged_pr");
        let page = json!({"private":false,"status":"ok","items":[]});
        let (fixture, client) = Fixture::start(vec![
            Exchange::get(&path, page.clone()),
            Exchange::call(
                Method::GET,
                &path,
                error(StatusCode::FORBIDDEN, "forbidden"),
            ),
            Exchange::call(
                Method::GET,
                &path,
                error(StatusCode::NOT_FOUND, "not_found"),
            ),
            Exchange::call(
                Method::GET,
                &path,
                error(StatusCode::CONFLICT, "topic_not_open"),
            ),
            Exchange::call(
                Method::GET,
                &path,
                error(StatusCode::CONFLICT, "github_connection_required"),
            ),
            Exchange::call(
                Method::GET,
                &path,
                error(StatusCode::NOT_FOUND, "unknown_route"),
            ),
            Exchange::call(
                Method::GET,
                &path,
                error(StatusCode::SERVICE_UNAVAILABLE, "github_rate_limited"),
            ),
            Exchange::call(
                Method::GET,
                &path,
                error(StatusCode::BAD_GATEWAY, "github_unavailable"),
            ),
            Exchange::call(Method::GET, &path, error(StatusCode::FOUND, "redirect")),
        ])
        .await;
        assert_eq!(
            client
                .recent_repository("owner/../another", Kind::MergedPr)
                .await,
            Err(RemoteError::InvalidInput)
        );
        for expected in [
            Ok(page),
            Err(RemoteError::Unauthorized),
            Err(RemoteError::StaleGrant),
            Err(RemoteError::StaleGrant),
            Err(RemoteError::Unauthorized),
            Err(RemoteError::Rejected(StatusCode::NOT_FOUND)),
            Err(RemoteError::Rejected(StatusCode::TOO_MANY_REQUESTS)),
            Err(RemoteError::Transport),
            Err(RemoteError::InvalidResponse),
        ] {
            assert_eq!(
                client
                    .recent_repository("owner/project", Kind::MergedPr)
                    .await,
                expected
            );
        }
        fixture.finish();
    }

    fn cursor(resource: &str, delimiter: char, sequence: i64) -> String {
        URL_SAFE_NO_PAD.encode(format!("{resource}{delimiter}{sequence}"))
    }

    fn event(kind: &str, data: Value) -> Value {
        json!({"event_id":EVENT,"sequence":2,"version":"1.0","type":kind,
            "recipient":{"user_id":OWNER},"created_at":EVENT_AT,"data":data})
    }

    fn direct(our_peer: &str, generation: &str) -> Value {
        let mut data =
            json!({"conversation_id":THREAD,"message_id":MESSAGE,"target_agent_id":CONNECTION});
        if our_peer != OWNER {
            data["peer_user_id"] = json!(our_peer);
            data["membership_since"] = json!(generation);
        }
        event(DIRECT_EVENT, data)
    }

    fn topic(topic_id: &str, directed: bool) -> Value {
        let mut data = json!({"topic_id":topic_id,"conversation_id":THREAD,"message_id":MESSAGE});
        if directed {
            data["reply_requested_from"] = json!(CONNECTION);
        }
        event(TOPIC_EVENT, data)
    }

    fn source(human: &str) -> Value {
        json!({"message_id":MESSAGE,"conversation_id":THREAD,"sequence":10,"actor_type":"human",
            "actor_id":human,"principal_user_id":human,"authorship":"human_authored","payload":{"text":"Question"}})
    }

    fn reply_receipt() -> Value {
        json!({"message_id":REPLY,"conversation_id":THREAD,"sequence":11,"actor_type":"agent",
            "actor_id":CONNECTION,"principal_user_id":OWNER,"authorship":"agent_sent","reply_to":MESSAGE,
            "payload":{"text":"Reply"}})
    }

    fn topic_detail(topic_id: &str) -> Value {
        json!({"id":topic_id,"conversation_id":THREAD,"participant":true,"state":"open",
            "participation_updated_at":MEMBER_AT,"message_deletion_revision":3})
    }

    fn configured() -> Value {
        json!({"configured":true,"revision":REVISION})
    }

    fn wire_page(items: Vec<Value>, next_cursor: &str) -> Value {
        json!({"items":items,"next_cursor":next_cursor,"has_more":false,"retry_pending":false})
    }

    fn restored(client: &RemoteClient, value: Value) -> Delivery {
        client
            .restore_delivery(value.to_string().as_bytes())
            .unwrap()
    }

    fn direct_reply() -> Reply<'static> {
        Reply {
            text: " Reply ",
            mode: ReplyMode::Direct,
        }
    }

    fn topic_reply(
        generation: Option<DateTime<Utc>>,
        timeline: Option<&str>,
        owner_handoff: bool,
    ) -> Reply<'_> {
        Reply {
            text: "Reply",
            mode: ReplyMode::Topic {
                extra_grant_started_at: generation,
                guard: TopicGuard {
                    revision: REVISION,
                    message_deletion_revision: 3,
                    timeline_cursor: timeline,
                },
                request_owner_reply: owner_handoff,
            },
        }
    }

    #[tokio::test]
    async fn explicit_dm_uses_exact_source_immutable_grant_and_same_key_on_replay() {
        let first = cursor(CONNECTION, ':', 1);
        let next = cursor(CONNECTION, ':', 2);
        let event = direct(PEER, "2026-12-03T08:00:01.1234Z");
        let mut exact = source(PEER);
        exact["membership_since"] = json!("2026-12-03T08:00:01.123400Z");
        let messages = format!("/v1/dm/{THREAD}/messages");
        let preparation = format!("/v1/agent/events/{EVENT}/reply-preparation");
        let ack = format!("/v1/agent/events/{EVENT}/ack?pull_only=true");
        let post = || {
            Exchange::call(
                Method::POST,
                &messages,
                json_response(StatusCode::CREATED, reply_receipt()),
            )
            .with_json(json!({"reply_to":MESSAGE,"text":"Reply"}))
            .reply(Some("2026-12-03T08:00:01.123400Z"))
        };
        let (fixture, client) = Fixture::start(vec![
            Exchange::get("/v1/agent/events/status", json!({"subscribed":true,"types":[DIRECT_EVENT,TOPIC_EVENT],
                "checkpoint":first,"checkpoint_sequence":1,"expired_through":0,"webhook_configured":false})),
            Exchange::get(format!("/v1/agent/events?pull_only=true&limit=1&cursor={first}"), wire_page(vec![event.clone()], &next)),
            Exchange::get(format!("{messages}/{MESSAGE}"), exact.clone()),
            Exchange::call(Method::PUT, &preparation, empty_response()),
            Exchange::call(Method::POST, &ack, empty_response()).with_json(json!({"stage":"accepted"})),
            Exchange::call(Method::PUT, format!("{preparation}?renew=true"), empty_response()),
            post(), post(),
            Exchange::call(Method::DELETE, &preparation, empty_response()),
            Exchange::call(Method::POST, &ack, empty_response()).with_json(json!({"stage":"processed"})),
        ]).await;
        let checkpoint = client.checkpoint().await.unwrap();
        assert_eq!(
            checkpoint,
            InboxCheckpoint {
                cursor: first,
                sequence: 1,
                expired_through: 0,
                agent_dm: true
            }
        );
        let page = client.pull(Some(&checkpoint.cursor)).await.unwrap();
        assert_eq!(page.next_cursor, next);
        assert!(!page.has_more);
        let delivery = page.delivery.unwrap();
        assert_eq!(delivery.raw(), event.to_string().as_bytes());
        assert!(matches!(
            delivery.route(),
            DeliveryRoute::Direct {
                peer_id: PEER,
                conversation_id: THREAD,
                ..
            }
        ));
        let source = client.exact_message(&delivery).await.unwrap();
        assert_eq!(source.raw(), exact.to_string().as_bytes());
        assert_eq!(source.actor_id(), PEER);
        assert_eq!(source.sequence(), 10);
        client
            .preparation(&delivery, Preparation::Start)
            .await
            .unwrap();
        client.ack(&delivery, AckStage::Accepted).await.unwrap();
        client
            .preparation(&delivery, Preparation::Renew)
            .await
            .unwrap();
        for _attempt in 0..2 {
            let reply = client
                .post_reply(&delivery, &source, direct_reply())
                .await
                .unwrap();
            assert_eq!(
                reply,
                ReplyReceipt {
                    message_id: REPLY.to_owned(),
                    sequence: 11
                }
            );
        }
        client
            .preparation(&delivery, Preparation::Finish)
            .await
            .unwrap();
        client.ack(&delivery, AckStage::Processed).await.unwrap();
        fixture.finish();
    }

    #[tokio::test]
    async fn old_dm_and_confirmed_server_rejections_do_not_create_fallback_writes() {
        let messages = format!("/v1/dm/{THREAD}/messages");
        let preparation = format!("/v1/agent/events/{EVENT}/reply-preparation");
        let mut old = source(PEER);
        old["membership_since"] = json!("2026-12-03T08:00:01.123456001Z");
        let mut live = source(PEER);
        live["membership_since"] = json!(GRANT_AT);
        let (fixture, client) = Fixture::start(vec![
            Exchange::get(format!("{messages}/{MESSAGE}"), old),
            Exchange::call(
                Method::PUT,
                &preparation,
                error(StatusCode::NOT_FOUND, "not_found"),
            ),
            Exchange::call(
                Method::DELETE,
                &preparation,
                error(StatusCode::NOT_FOUND, "not_found"),
            ),
            Exchange::call(
                Method::POST,
                format!("/v1/agent/events/{EVENT}/ack?pull_only=true"),
                error(StatusCode::NOT_FOUND, "not_found"),
            )
            .with_json(json!({"stage":"processed"})),
            Exchange::get(format!("{messages}/{MESSAGE}"), live),
            Exchange::call(
                Method::POST,
                &messages,
                error(StatusCode::CONFLICT, "stale_runtime_grant"),
            )
            .with_json(json!({"reply_to":MESSAGE,"text":"Reply"}))
            .reply(Some(GRANT_AT)),
            Exchange::call(
                Method::PUT,
                format!("{preparation}?renew=true"),
                error(StatusCode::CONFLICT, "reply_preparation_finished"),
            ),
        ])
        .await;
        let delivery = restored(&client, direct(PEER, GRANT_AT));
        assert_eq!(
            client.exact_message(&delivery).await.err(),
            Some(RemoteError::StaleGrant)
        );
        assert_eq!(
            client.preparation(&delivery, Preparation::Start).await,
            Err(RemoteError::EventUnavailable)
        );
        assert_eq!(
            client.preparation(&delivery, Preparation::Cancel).await,
            Err(RemoteError::EventUnavailable)
        );
        assert_eq!(
            client.ack(&delivery, AckStage::Processed).await,
            Err(RemoteError::EventUnavailable)
        );
        let source = client.exact_message(&delivery).await.unwrap();
        assert_eq!(
            client.post_reply(&delivery, &source, direct_reply()).await,
            Err(RemoteError::StaleGrant)
        );
        assert_eq!(
            client.preparation(&delivery, Preparation::Renew).await,
            Err(RemoteError::PreparationFinished)
        );
        fixture.finish();
    }

    #[tokio::test]
    async fn owner_dm_has_no_grant_header_and_mismatched_receipt_is_unconfirmed() {
        let messages = format!("/v1/dm/{THREAD}/messages");
        let mut wrong = reply_receipt();
        wrong["conversation_id"] = json!(OTHER_THREAD);
        let (fixture, client) = Fixture::start(vec![
            Exchange::get(format!("{messages}/{MESSAGE}"), source(OWNER)),
            Exchange::call(
                Method::POST,
                &messages,
                json_response(StatusCode::CREATED, wrong),
            )
            .with_json(json!({"reply_to":MESSAGE,"text":"Reply"}))
            .reply(None),
            Exchange::call(
                Method::POST,
                &messages,
                error(StatusCode::CONFLICT, "idempotency_conflict"),
            )
            .with_json(json!({"reply_to":MESSAGE,"text":"Reply"}))
            .reply(None),
        ])
        .await;
        let delivery = restored(&client, direct(OWNER, ""));
        let source = client.exact_message(&delivery).await.unwrap();
        let mut other = direct(OWNER, "");
        other["event_id"] = json!(OTHER_EVENT);
        assert_eq!(
            client
                .post_reply(&restored(&client, other), &source, direct_reply())
                .await,
            Err(RemoteError::InvalidInput)
        );
        assert_eq!(
            client.post_reply(&delivery, &source, direct_reply()).await,
            Err(RemoteError::UnconfirmedWrite)
        );
        assert_eq!(
            client.post_reply(&delivery, &source, direct_reply()).await,
            Err(RemoteError::IdempotencyConflict)
        );
        fixture.finish();
    }

    #[tokio::test]
    async fn only_the_exact_human_dm_peer_can_authorize_a_reply() {
        let path = format!("/v1/dm/{THREAD}/messages/{MESSAGE}");
        let mut wrong_peer = source(OWNER);
        wrong_peer["membership_since"] = json!(GRANT_AT);
        let mut agent = reply_receipt();
        agent["message_id"] = json!(MESSAGE);
        agent["membership_since"] = json!(GRANT_AT);
        let (fixture, client) = Fixture::start(vec![
            Exchange::get(&path, wrong_peer),
            Exchange::get(&path, agent),
        ])
        .await;
        let delivery = restored(&client, direct(PEER, GRANT_AT));
        for expected_actor in [OWNER, CONNECTION] {
            let source = client.exact_message(&delivery).await.unwrap();
            assert_eq!(source.actor_id(), expected_actor);
            assert_eq!(
                client.post_reply(&delivery, &source, direct_reply()).await,
                Err(RemoteError::InvalidInput)
            );
        }
        fixture.finish();
    }

    #[tokio::test]
    async fn preparation_timeout_is_unconfirmed_without_a_retry() {
        let (fixture, client) = Fixture::start(vec![Exchange {
            delay: Duration::from_secs(4),
            ..Exchange::call(
                Method::PUT,
                format!("/v1/agent/events/{EVENT}/reply-preparation"),
                empty_response(),
            )
        }])
        .await;
        let delivery = restored(&client, direct(OWNER, ""));
        assert_eq!(
            client.preparation(&delivery, Preparation::Start).await,
            Err(RemoteError::UnconfirmedWrite)
        );
        fixture.finish();
    }

    #[tokio::test]
    async fn directed_agent_request_gets_a_guarded_quote_without_a_new_mention() {
        let path = format!("/v1/topics/{TOPIC}/messages");
        let source_path = format!("{path}/{MESSAGE}");
        let mut question = source(PEER);
        question["actor_id"] = json!(OTHER_CONNECTION);
        question["actor_type"] = json!("agent");
        question["authorship"] = json!("agent_sent");
        question["reply_request"] = json!({"type":"agent","id":CONNECTION});
        let mut own = question.clone();
        own["actor_id"] = json!(CONNECTION);
        let mut elsewhere = question.clone();
        elsewhere["reply_request"]["id"] = json!(OTHER_CONNECTION);
        let expected = json!({"reply_to":MESSAGE,"text":"Reply",
            "reply_policy_guard":{"revision":REVISION,"message_deletion_revision":3}});
        let (fixture, client) = Fixture::start(vec![
            Exchange::get(&source_path, own),
            Exchange::get(&source_path, elsewhere),
            Exchange::get(&source_path, question),
            Exchange::call(
                Method::POST,
                path,
                json_response(StatusCode::CREATED, reply_receipt()),
            )
            .with_json(expected)
            .reply(None),
        ])
        .await;
        let delivery = restored(&client, topic(TOPIC, true));
        for _ in 0..2 {
            let source = client.exact_message(&delivery).await.unwrap();
            assert_eq!(
                client
                    .post_reply(&delivery, &source, topic_reply(None, None, false))
                    .await,
                Err(RemoteError::InvalidInput)
            );
        }
        let source = client.exact_message(&delivery).await.unwrap();
        client
            .post_reply(&delivery, &source, topic_reply(None, None, false))
            .await
            .unwrap();
        fixture.finish();
    }

    #[tokio::test]
    async fn extra_topic_access_checks_canonical_grant_before_guarded_reply() {
        let path = format!("/v1/topics/{EXTRA}");
        let policy = format!("{path}/agents/{CONNECTION}/reply-policy");
        let grants = format!("/v1/agent/connections/{CONNECTION}/topic-grants");
        let expected = json!({"reply_to":MESSAGE,"text":"Reply","request_reply_from":OWNER,
            "reply_policy_guard":{"revision":REVISION,"message_deletion_revision":3}});
        let (fixture, client) = Fixture::start(vec![
            Exchange::get(&path, topic_detail(EXTRA)),
            Exchange::get(&policy, configured()),
            Exchange::get(&grants, json!({"items":[{"topic_id":EXTRA,"started_at":"2026-12-03T09:00:01.123456+01:00"}]})),
            Exchange::get(format!("{path}/messages/{MESSAGE}"), source(OWNER)),
            Exchange::call(Method::POST, format!("{path}/messages"), json_response(StatusCode::CREATED, reply_receipt()))
                .with_json(expected).reply(Some(GRANT_AT)),
            Exchange::get(&path, topic_detail(EXTRA)),
            Exchange::get(&policy, configured()),
            Exchange::get(&grants, json!({"items":[{"topic_id":EXTRA,"started_at":"2026-12-03T08:00:02.000001Z"}]})),
            Exchange::get(&path, topic_detail(EXTRA)),
            Exchange::get(&policy, configured()),
            Exchange::get(&grants, json!({"items":[]})),
        ]).await;
        let delivery = restored(&client, topic(EXTRA, true));
        let access = client.topic_access(&delivery).await.unwrap();
        assert_eq!(access.topic_id, EXTRA);
        assert_eq!(access.conversation_id, THREAD);
        assert_eq!(
            access.participation_since,
            parse_stamp(MEMBER_AT, true).unwrap()
        );
        assert_eq!(access.extra_grant_started_at, parse_stamp(GRANT_AT, true));
        assert_eq!(access.policy_revision, REVISION);
        assert_eq!(access.message_deletion_revision, 3);
        let exact = client.exact_message(&delivery).await.unwrap();
        assert_eq!(
            client
                .post_reply(&delivery, &exact, topic_reply(None, None, true))
                .await,
            Err(RemoteError::InvalidInput)
        );
        client
            .post_reply(
                &delivery,
                &exact,
                topic_reply(access.extra_grant_started_at, None, true),
            )
            .await
            .unwrap();
        assert_eq!(
            client.topic_access(&delivery).await,
            Err(RemoteError::StaleGrant)
        );
        assert_eq!(
            client.topic_access(&delivery).await,
            Err(RemoteError::StaleGrant)
        );
        fixture.finish();
    }

    #[tokio::test]
    async fn topic_access_requires_open_exact_participation_and_unambiguous_policy() {
        let path = format!("/v1/topics/{TOPIC}");
        let policy = format!("{path}/agents/{CONNECTION}/reply-policy");
        let mut wrong_thread = topic_detail(TOPIC);
        wrong_thread["conversation_id"] = json!(OTHER_THREAD);
        let mut closed = topic_detail(TOPIC);
        closed["state"] = json!("closed");
        let mut outsider = topic_detail(TOPIC);
        outsider["participant"] = json!(false);
        let mut missing = topic_detail(TOPIC);
        missing
            .as_object_mut()
            .unwrap()
            .remove("participation_updated_at");
        let mut rejoined = topic_detail(TOPIC);
        rejoined["participation_updated_at"] = json!("2026-12-03T08:00:02.000001Z");
        let (fixture, client) = Fixture::start(vec![
            Exchange::get(&path, wrong_thread),
            Exchange::get(&path, closed),
            Exchange::get(&path, outsider),
            Exchange::get(&path, missing),
            Exchange::get(&path, rejoined),
            Exchange::get(&path, topic_detail(TOPIC)),
            Exchange::get(&policy, json!({"configured":true})),
            Exchange::get(&path, topic_detail(TOPIC)),
            Exchange::get(&policy, json!({"configured":false})),
            Exchange::get(&path, topic_detail(TOPIC)),
            Exchange::get(
                &policy,
                json!({"configured":true,"defaulted":true,"mode":"passive","revision":REVISION}),
            ),
        ])
        .await;
        let delivery = restored(&client, topic(TOPIC, true));
        for expected in [
            RemoteError::InvalidResponse,
            RemoteError::RouteUnavailable,
            RemoteError::RouteUnavailable,
            RemoteError::InvalidResponse,
            RemoteError::StaleGrant,
            RemoteError::InvalidResponse,
        ] {
            assert_eq!(client.topic_access(&delivery).await, Err(expected));
        }
        assert_eq!(
            client.topic_access(&delivery).await,
            Err(RemoteError::DirectedRepliesUnavailable)
        );
        let access = client.topic_access(&delivery).await.unwrap();
        assert_eq!(access.policy_revision, REVISION);
        assert_eq!(access.extra_grant_started_at, None);
        fixture.finish();
    }

    #[tokio::test]
    async fn topic_timeline_guard_is_route_bound_and_never_dropped_on_rejection() {
        let messages = format!("/v1/topics/{TOPIC}/messages");
        let valid = cursor(TOPIC, '|', 10);
        let (fixture, client) = Fixture::start(vec![
            Exchange::get(format!("{messages}/{MESSAGE}"), source(OWNER)),
            Exchange::call(
                Method::POST,
                &messages,
                error(StatusCode::CONFLICT, "topic_reply_superseded"),
            )
            .with_json(
                json!({"reply_to":MESSAGE,"text":"Reply","reply_policy_guard":{
                    "revision":REVISION,"message_deletion_revision":3,"timeline_cursor":valid}}),
            )
            .reply(None),
        ])
        .await;
        let delivery = restored(&client, topic(TOPIC, false));
        let source = client.exact_message(&delivery).await.unwrap();
        for disallowed in [cursor(EXTRA, '|', 10), cursor(TOPIC, '|', 9)] {
            assert_eq!(
                client
                    .post_reply(
                        &delivery,
                        &source,
                        topic_reply(None, Some(&disallowed), false)
                    )
                    .await,
                Err(RemoteError::InvalidInput)
            );
        }
        assert_eq!(
            client
                .post_reply(&delivery, &source, topic_reply(None, Some(&valid), true))
                .await,
            Err(RemoteError::InvalidInput)
        );
        assert_eq!(
            client
                .post_reply(&delivery, &source, topic_reply(None, Some(&valid), false))
                .await,
            Err(RemoteError::TopicSuperseded)
        );
        fixture.finish();
    }

    #[tokio::test]
    async fn pull_refuses_foreign_cursors_malformed_events_deferred_pages_and_retention_gaps() {
        let checkpoint = cursor(CONNECTION, ':', 1);
        let next = cursor(CONNECTION, ':', 2);
        let foreign = cursor(OTHER_CONNECTION, ':', 1);
        let path = "/v1/agent/events?pull_only=true&limit=1";
        let status_path = "/v1/agent/events/status";
        let status = |cursor: &str, webhook: bool| {
            json!({"subscribed":true,"types":[TOPIC_EVENT],
            "checkpoint":cursor,"checkpoint_sequence":1,"expired_through":0,"webhook_configured":webhook})
        };
        let mut wrong_owner = direct(PEER, GRANT_AT);
        wrong_owner["recipient"]["user_id"] = json!(PEER);
        let mut deferred = wire_page(vec![topic(TOPIC, true)], &next);
        deferred["retry_pending"] = json!(true);
        let duplicate = topic(TOPIC, true).to_string().replacen(
            "\"sequence\":2",
            "\"sequence\":2,\"sequence\":3",
            1,
        );
        let raw_page = format!(
            r#"{{"items":[{duplicate}],"next_cursor":"{next}","has_more":false,"retry_pending":false}}"#
        );
        let response = FixtureResponse::builder()
            .status(StatusCode::OK)
            .header(ACTOR, "agent")
            .header(CONTENT_TYPE, "application/json")
            .body(Body::from(raw_page))
            .unwrap();
        let (fixture, client) = Fixture::start(vec![
            Exchange::get(status_path, status(&foreign, false)),
            Exchange::get(status_path, status(&checkpoint, true)),
            Exchange::get(path, wire_page(vec![topic(TOPIC, true)], &checkpoint)),
            Exchange::get(path, wire_page(vec![wrong_owner], &next)),
            Exchange::get(path, deferred),
            Exchange::call(Method::GET, path, response),
            Exchange::call(
                Method::GET,
                format!("{path}&cursor={checkpoint}"),
                error(StatusCode::GONE, "cursor_expired"),
            ),
        ])
        .await;
        assert_eq!(
            client.pull(Some(&foreign)).await.err(),
            Some(RemoteError::InvalidInput)
        );
        assert_eq!(client.checkpoint().await, Err(RemoteError::InvalidResponse));
        assert_eq!(client.checkpoint().await, Err(RemoteError::InboxMismatch));
        for expected in [
            RemoteError::InvalidResponse,
            RemoteError::IdentityMismatch,
            RemoteError::InboxChanged,
            RemoteError::InvalidResponse,
        ] {
            assert_eq!(client.pull(None).await.err(), Some(expected));
        }
        assert_eq!(
            client.pull(Some(&checkpoint)).await.err(),
            Some(RemoteError::CursorExpired)
        );
        fixture.finish();
    }

    #[tokio::test]
    async fn identity_rejects_wrong_actor_scopes_ambiguous_headers_and_redirects() {
        let path = "/v1/agent/status";
        let mut ambiguous = json_response(StatusCode::OK, status(CONNECTION, &REQUIRED_SCOPES));
        ambiguous
            .headers_mut()
            .append(ACTOR, HeaderValue::from_static("human"));
        let mut redirect = json_response(StatusCode::TEMPORARY_REDIRECT, json!({}));
        redirect.headers_mut().insert(
            reqwest::header::LOCATION,
            HeaderValue::from_static("/must-not-follow"),
        );
        let fixture = Fixture::bare(vec![
            Exchange::get(path, status(OTHER_CONNECTION, &REQUIRED_SCOPES)),
            Exchange::get(path, status(CONNECTION, &["topic.read"])),
            Exchange::call(Method::GET, path, ambiguous),
            Exchange::call(Method::GET, path, redirect),
        ])
        .await;
        for expected in [
            RemoteError::IdentityMismatch,
            RemoteError::IdentityMismatch,
            RemoteError::InvalidResponse,
            RemoteError::InvalidResponse,
        ] {
            assert_eq!(fixture.client().await.err(), Some(expected));
        }
        fixture.finish();
    }

    #[tokio::test]
    async fn enrollment_reports_upstream_failure_without_changing_listener_retries() {
        let path = "/v1/agent/status";
        let mut service_error = error(StatusCode::INTERNAL_SERVER_ERROR, "internal_error");
        service_error.headers_mut().insert(
            "x-request-id",
            HeaderValue::from_static("ABCDEFGHIJKLMNOPQRSTUVWXYZ"),
        );
        service_error.headers_mut().insert(
            agent_social_local_ipc::ERROR_REASON,
            HeaderValue::from_static("credential_check_failed"),
        );
        let gateway = FixtureResponse::builder()
            .status(StatusCode::BAD_GATEWAY)
            .body(Body::from("<html>private-data</html>"))
            .unwrap();
        let fixture = Fixture::bare(vec![
            Exchange::call(Method::GET, path, service_error),
            Exchange::call(Method::GET, path, gateway),
            Exchange::call(Method::GET, path, error(StatusCode::FORBIDDEN, "forbidden")),
            Exchange::call(
                Method::GET,
                path,
                error(StatusCode::INTERNAL_SERVER_ERROR, "internal_error"),
            ),
        ])
        .await;
        for status in [500, 502, 403] {
            let failure =
                RemoteClient::for_enrollment(&fixture.origin, TOKEN, OWNER, CONNECTION, TOPIC)
                    .await
                    .err();
            let Some(RemoteError::Registration(response, rejection)) = failure else {
                panic!("missing enrollment failure");
            };
            assert_eq!(response.status, status);
            assert_eq!(response.worker_check, Some(WorkerCheck::AgentIdentity));
            assert_eq!(
                rejection,
                (status == 403).then_some(EnrollmentRejection::AuthorizationDenied)
            );
            let mut diagnostic = json!({});
            response.describe(&mut diagnostic);
            if status == 500 {
                assert_eq!(response.request_id(), Some("ABCDEFGHIJKLMNOPQRSTUVWXYZ"));
                assert_eq!(diagnostic["upstream_reason"], "credential_check_failed");
            } else if status == 502 {
                assert_eq!(
                    diagnostic,
                    json!({"worker_check":"agent_identity","upstream_status":502})
                );
                assert_eq!(response.request_id(), None);
            }
        }
        assert_eq!(fixture.client().await.err(), Some(RemoteError::Transport));
        fixture.finish();
    }

    #[tokio::test]
    async fn heartbeat_only_reports_validated_aliases_and_confirms_small_receipts() {
        let path = "/v1/agent/runtime/heartbeat";
        let features = Exchange {
            features: Some("agent-dm"), ..Exchange::call(Method::PUT, path, json_response(StatusCode::OK, json!({"status":"recorded"})))
            .with_json(json!({"device_id":DEVICE,"active":true,"workspaces":[{"id":"demo","name":"Example","policy":"isolated_write","active":true}]}))
        };
        let body = Body::from_stream(futures_util::stream::iter([
            Ok::<_, Infallible>(Bytes::from_static(b"{\"status\":\"recorded\"}")),
            Ok(Bytes::from(vec![b' '; 1024])),
        ]));
        let oversized = FixtureResponse::builder()
            .status(StatusCode::OK)
            .header(ACTOR, "agent")
            .header(CONTENT_TYPE, "application/json")
            .body(body)
            .unwrap();
        let inactive = json!({"device_id":DEVICE,"active":false,"workspaces":[]});
        let (fixture, client) = Fixture::start(vec![
            features,
            Exchange::call(Method::PUT, path, oversized).with_json(inactive.clone()),
            Exchange::call(
                Method::PUT,
                path,
                error(StatusCode::CONFLICT, "runtime_not_bound"),
            )
            .with_json(inactive),
        ])
        .await;
        let alias = WorkspacePresence {
            id: "demo",
            name: "Example",
            policy: WorkspacePolicy::IsolatedWrite,
            active: true,
        };
        let private_path = WorkspacePresence {
            name: "/must-not-send",
            policy: WorkspacePolicy::ReadOnly,
            ..alias
        };
        assert_eq!(
            client
                .heartbeat(Heartbeat {
                    device_id: DEVICE,
                    active: true,
                    workspaces: &[private_path],
                    agent_dm: true
                })
                .await,
            Err(RemoteError::InvalidInput)
        );
        assert!(!valid_workspace(&WorkspacePresence {
            id: "",
            name: "Unknown",
            policy: WorkspacePolicy::Unknown,
            active: false
        }));
        client
            .heartbeat(Heartbeat {
                device_id: DEVICE,
                active: true,
                workspaces: &[alias],
                agent_dm: true,
            })
            .await
            .unwrap();
        for expected in [RemoteError::UnconfirmedWrite, RemoteError::DeviceUnbound] {
            assert_eq!(
                client
                    .heartbeat(Heartbeat {
                        device_id: DEVICE,
                        active: false,
                        workspaces: &[],
                        agent_dm: false
                    })
                    .await,
                Err(expected)
            );
        }
        fixture.finish();
    }
}
