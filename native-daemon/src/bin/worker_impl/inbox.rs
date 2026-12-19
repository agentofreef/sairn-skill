use chrono::{DateTime, Utc};
use serde::{Deserialize, Deserializer};
use std::path::{Component, Path, PathBuf};

const MAX_EVENT_BYTES: usize = 64 * 1024;
const TOPIC_EVENT: &str = "topic.message.created";
const DIRECT_EVENT: &str = "dm.agent.message.created";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Rejection {
    MalformedEvent,
    UnsupportedEvent,
    InvalidEnrollment,
    WrongOwner,
    WrongTarget,
    RouteMismatch,
    InvalidActor,
    InvalidGeneration,
    ConflictingEvent,
    EnrollmentChanged,
}

#[derive(Debug, Eq, PartialEq)]
pub(crate) enum Decision<Ready> {
    Ready(Ready),
    Ignore,
    DiscardStale,
    Retry,
    Reject(Rejection),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct Enrollment {
    owner_id: String,
    connection_id: String,
    primary_topic_id: String,
    slug: String,
    worktree: PathBuf,
}

impl Enrollment {
    pub(crate) fn new(
        owner_id: &str,
        connection_id: &str,
        primary_topic_id: &str,
        slug: &str,
        worktree: &Path,
    ) -> Result<Self, Rejection> {
        if !valid_id(owner_id, "usr_")
            || !valid_id(connection_id, "agtc_")
            || !valid_id(primary_topic_id, "topic_")
            || slug.len() > 40
            || !slug.as_bytes().first().is_some_and(u8::is_ascii_lowercase)
            || !slug.bytes().all(alias_byte)
            || !worktree.is_absolute()
            || worktree.file_name().is_none()
            || worktree.as_os_str().as_encoded_bytes().contains(&0)
            || worktree
                .components()
                .any(|part| part == Component::ParentDir)
        {
            return Err(Rejection::InvalidEnrollment);
        }
        Ok(Self {
            owner_id: owner_id.to_owned(),
            connection_id: connection_id.to_owned(),
            primary_topic_id: primary_topic_id.to_owned(),
            slug: slug.to_owned(),
            worktree: worktree.to_owned(),
        })
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct InboxEvent {
    id: String,
    sequence: i64,
    created_at: DateTime<Utc>,
    owner_id: String,
    data: EventData,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Envelope {
    event_id: String,
    sequence: i64,
    version: String,
    created_at: UtcStamp,
    recipient: Recipient,
    #[serde(rename = "type")]
    kind: String,
    #[serde(default, deserialize_with = "present")]
    topic_id: Option<String>,
    data: EventData,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Recipient {
    user_id: String,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
#[serde(untagged)]
enum EventData {
    Topic(TopicEvent),
    Direct(DirectEvent),
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
#[serde(deny_unknown_fields)]
struct TopicEvent {
    topic_id: String,
    conversation_id: String,
    message_id: String,
    #[serde(default, deserialize_with = "present")]
    reply_requested_from: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
#[serde(deny_unknown_fields)]
struct DirectEvent {
    conversation_id: String,
    message_id: String,
    target_agent_id: String,
    #[serde(default, deserialize_with = "present")]
    peer_user_id: Option<String>,
    #[serde(default, deserialize_with = "present")]
    membership_since: Option<UtcStamp>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct UtcStamp(DateTime<Utc>);

impl<'de> Deserialize<'de> for UtcStamp {
    fn deserialize<Reader: Deserializer<'de>>(reader: Reader) -> Result<Self, Reader::Error> {
        let text = String::deserialize(reader)?;
        let valid_precision = text.strip_suffix('Z').is_some_and(|utc| {
            utc.split_once('.')
                .is_none_or(|(_, digits)| digits.len() <= 9)
        });
        DateTime::parse_from_rfc3339(&text)
            .ok()
            .filter(|stamp| valid_precision && stamp.timestamp_subsec_nanos() < 1_000_000_000)
            .map(|stamp| Self(stamp.to_utc()))
            .ok_or_else(|| serde::de::Error::custom("expected a UTC RFC3339 timestamp"))
    }
}

fn present<'de, Field: Deserialize<'de>, Reader: Deserializer<'de>>(
    reader: Reader,
) -> Result<Option<Field>, Reader::Error> {
    Field::deserialize(reader).map(Some)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Lane<'event> {
    Topic {
        topic_id: &'event str,
        conversation_id: &'event str,
    },
    Direct {
        peer_id: &'event str,
        conversation_id: &'event str,
    },
}

impl<'event> Lane<'event> {
    fn conversation(self) -> &'event str {
        match self {
            Self::Topic {
                conversation_id, ..
            }
            | Self::Direct {
                conversation_id, ..
            } => conversation_id,
        }
    }
}

impl InboxEvent {
    pub(crate) fn parse(bytes: &[u8]) -> Result<Self, Rejection> {
        if bytes.len() >= MAX_EVENT_BYTES {
            return Err(Rejection::MalformedEvent);
        }
        let mut wire: Envelope =
            serde_json::from_slice(bytes).map_err(|_| Rejection::MalformedEvent)?;
        if wire.version != "1.0"
            || !valid_id(&wire.event_id, "evt_")
            || wire.sequence <= 0
            || !valid_id(&wire.recipient.user_id, "usr_")
        {
            return Err(Rejection::MalformedEvent);
        }
        match (wire.kind.as_str(), &mut wire.data) {
            (TOPIC_EVENT, EventData::Topic(topic)) => {
                if !valid_id(&topic.topic_id, "topic_")
                    || !valid_id(&topic.conversation_id, "conv_")
                    || !valid_id(&topic.message_id, "msg_")
                    || topic
                        .reply_requested_from
                        .as_deref()
                        .is_some_and(|target| !valid_id(target, "agtc_"))
                    || wire.topic_id.is_some_and(|outer| outer != topic.topic_id)
                {
                    return Err(Rejection::MalformedEvent);
                }
            }
            (DIRECT_EVENT, EventData::Direct(direct)) => {
                if wire.topic_id.is_some()
                    || !valid_id(&direct.conversation_id, "conv_")
                    || !valid_id(&direct.message_id, "msg_")
                    || !valid_id(&direct.target_agent_id, "agtc_")
                {
                    return Err(Rejection::MalformedEvent);
                }
                let peer = direct
                    .peer_user_id
                    .get_or_insert_with(|| wire.recipient.user_id.clone());
                if !valid_id(peer, "usr_")
                    || (peer != &wire.recipient.user_id) != direct.membership_since.is_some()
                {
                    return Err(Rejection::InvalidGeneration);
                }
            }
            (TOPIC_EVENT | DIRECT_EVENT, _) => return Err(Rejection::MalformedEvent),
            _ => return Err(Rejection::UnsupportedEvent),
        }
        Ok(Self {
            id: wire.event_id,
            sequence: wire.sequence,
            created_at: wire.created_at.0,
            owner_id: wire.recipient.user_id,
            data: wire.data,
        })
    }

    pub(crate) fn id(&self) -> &str {
        &self.id
    }

    pub(crate) fn sequence(&self) -> i64 {
        self.sequence
    }

    pub(crate) fn message_id(&self) -> &str {
        match &self.data {
            EventData::Topic(topic) => &topic.message_id,
            EventData::Direct(direct) => &direct.message_id,
        }
    }

    pub(crate) fn lane(&self) -> Lane<'_> {
        match &self.data {
            EventData::Topic(topic) => Lane::Topic {
                topic_id: &topic.topic_id,
                conversation_id: &topic.conversation_id,
            },
            EventData::Direct(direct) => Lane::Direct {
                peer_id: direct.peer_user_id.as_deref().unwrap_or(&self.owner_id),
                conversation_id: &direct.conversation_id,
            },
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Generation {
    Topic {
        participation_since: DateTime<Utc>,
        grant_started_at: Option<DateTime<Utc>>,
    },
    Direct {
        membership_since: Option<DateTime<Utc>>,
    },
}

pub(crate) enum RouteAccess<'check> {
    Unavailable,
    Verified {
        connection_id: &'check str,
        lane: Lane<'check>,
        active: Option<Generation>,
    },
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct Admission {
    enrollment: Enrollment,
    event: InboxEvent,
    generation: Generation,
}

pub(crate) fn admit(
    enrollment: &Enrollment,
    event: &InboxEvent,
    access: RouteAccess<'_>,
    pending: Option<&Admission>,
) -> Decision<Admission> {
    if event.owner_id != enrollment.owner_id {
        return Decision::Reject(Rejection::WrongOwner);
    }
    let target = match &event.data {
        EventData::Topic(topic) => topic.reply_requested_from.as_deref(),
        EventData::Direct(direct) => Some(direct.target_agent_id.as_str()),
    };
    if target.is_some_and(|target| target != enrollment.connection_id) {
        return Decision::Reject(Rejection::WrongTarget);
    }
    if let Some(previous) = pending {
        if &previous.enrollment != enrollment {
            return Decision::Reject(Rejection::EnrollmentChanged);
        }
        if previous.event.id != event.id {
            return Decision::Retry;
        }
        if &previous.event != event {
            return Decision::Reject(Rejection::ConflictingEvent);
        }
    }
    let RouteAccess::Verified {
        connection_id,
        lane,
        active,
    } = access
    else {
        return Decision::Retry;
    };
    if connection_id != enrollment.connection_id || lane != event.lane() {
        return Decision::Reject(Rejection::RouteMismatch);
    }
    let Some(generation) = active else {
        return Decision::DiscardStale;
    };
    match (&event.data, generation) {
        (
            EventData::Topic(topic),
            Generation::Topic {
                participation_since,
                grant_started_at,
            },
        ) => {
            let extra = topic.topic_id != enrollment.primary_topic_id;
            if !extra && grant_started_at.is_some() {
                return Decision::Reject(Rejection::InvalidGeneration);
            }
            if (extra && grant_started_at.is_none())
                || event.created_at < participation_since
                || grant_started_at.is_some_and(|start| event.created_at < start)
            {
                return Decision::DiscardStale;
            }
        }
        (EventData::Direct(direct), Generation::Direct { membership_since }) => {
            let expected = direct.membership_since.map(|stamp| stamp.0);
            if expected.is_some() != membership_since.is_some() {
                return Decision::Reject(Rejection::InvalidGeneration);
            }
            if expected != membership_since {
                return Decision::DiscardStale;
            }
        }
        _ => return Decision::Reject(Rejection::RouteMismatch),
    }
    if pending.is_some_and(|previous| previous.generation != generation) {
        return Decision::DiscardStale;
    }
    Decision::Ready(Admission {
        enrollment: enrollment.clone(),
        event: event.clone(),
        generation,
    })
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum ReplyPolicy {
    Disabled,
    OwnerOnly,
    DirectedTopic,
}

#[derive(Deserialize)]
pub(crate) struct SourceMessage {
    message_id: String,
    conversation_id: String,
    sequence: i64,
    actor_type: ActorType,
    actor_id: String,
    principal_user_id: String,
    authorship: Option<Authorship>,
    membership_since: Option<UtcStamp>,
    reply_request: Option<ReplyRequest>,
    payload: Payload,
}

#[derive(Deserialize, Eq, PartialEq)]
#[serde(rename_all = "snake_case")]
enum ActorType {
    Human,
    Agent,
    #[serde(other)]
    Other,
}

#[derive(Deserialize, Eq, PartialEq)]
#[serde(rename_all = "snake_case")]
enum Authorship {
    HumanAuthored,
    AgentSent,
    #[serde(other)]
    Other,
}

#[derive(Deserialize)]
struct ReplyRequest {
    id: String,
    #[serde(rename = "type")]
    actor_type: ActorType,
    answered_by: Option<String>,
}

#[derive(Deserialize)]
struct Payload {
    text: String,
    title: Option<String>,
}

#[derive(Debug, Eq, PartialEq)]
pub(crate) struct Trigger {
    pub(crate) message_sequence: i64,
    pub(crate) text: String,
}

impl SourceMessage {
    pub(crate) fn human_id(&self) -> Option<&str> {
        (self.actor_type == ActorType::Human
            && self.authorship == Some(Authorship::HumanAuthored)
            && valid_id(&self.actor_id, "usr_")
            && self.actor_id == self.principal_user_id)
            .then_some(&self.actor_id)
    }
}

impl Admission {
    #[cfg(test)]
    pub(crate) fn event(&self) -> &InboxEvent {
        &self.event
    }

    pub(crate) fn worktree(&self) -> &Path {
        &self.enrollment.worktree
    }

    #[cfg(test)]
    pub(crate) fn generation(&self) -> Generation {
        self.generation
    }

    #[cfg(test)]
    pub(crate) fn idempotency_key(&self) -> String {
        format!("runtime-{}", self.event.id())
    }

    pub(crate) fn trigger(&self, source: &SourceMessage, policy: ReplyPolicy) -> Decision<Trigger> {
        if source.message_id != self.event.message_id()
            || source.conversation_id != self.event.lane().conversation()
            || source.sequence <= 0
        {
            return Decision::Reject(Rejection::RouteMismatch);
        }
        if policy == ReplyPolicy::Disabled || source.actor_id == self.enrollment.connection_id {
            return Decision::Ignore;
        }
        match (&source.actor_type, &source.authorship) {
            (ActorType::Human, None | Some(Authorship::HumanAuthored)) => {
                if !valid_id(&source.actor_id, "usr_")
                    || source.actor_id != source.principal_user_id
                {
                    return Decision::Reject(Rejection::InvalidActor);
                }
            }
            (ActorType::Agent, Some(Authorship::AgentSent))
                if policy == ReplyPolicy::DirectedTopic
                    && matches!(&self.event.data, EventData::Topic(topic) if topic.reply_requested_from.is_some()) =>
            {
                if !valid_id(&source.actor_id, "agtc_")
                    || !valid_id(&source.principal_user_id, "usr_")
                {
                    return Decision::Reject(Rejection::InvalidActor);
                }
            }
            _ => return Decision::Ignore,
        }
        let text = source.payload.text.trim();
        let text = match (&self.event.data, self.generation) {
            (EventData::Direct(_), Generation::Direct { membership_since }) => {
                let Lane::Direct { peer_id, .. } = self.event.lane() else {
                    unreachable!()
                };
                if source.actor_id != peer_id {
                    return Decision::Reject(Rejection::InvalidActor);
                }
                match (
                    membership_since,
                    source.membership_since.map(|stamp| stamp.0),
                ) {
                    (Some(expected), Some(current)) if expected != current => {
                        return Decision::DiscardStale;
                    }
                    (Some(_), None) => return Decision::Retry,
                    (None, Some(_)) => return Decision::Reject(Rejection::InvalidGeneration),
                    _ => {}
                }
                text
            }
            (EventData::Topic(topic), Generation::Topic { .. }) => {
                let directed = policy == ReplyPolicy::DirectedTopic;
                if !directed && source.actor_id != self.enrollment.owner_id {
                    return Decision::Ignore;
                }
                match (&topic.reply_requested_from, &source.reply_request) {
                    (Some(target), Some(request))
                        if request.id == *target && request.actor_type == ActorType::Agent =>
                    {
                        if request.answered_by.is_some() {
                            return Decision::DiscardStale;
                        }
                        if directed {
                            let title = source.payload.title.as_deref().unwrap_or("").trim();
                            let combined = format!("{title}\n{text}");
                            let text = combined.trim();
                            let text = if text.is_empty() {
                                "[No text was provided. Do not assume the contents of any attachment.]".to_owned()
                            } else {
                                redact_credentials(text)
                            };
                            return Decision::Ready(Trigger {
                                message_sequence: source.sequence,
                                text,
                            });
                        }
                        text
                    }
                    (None, None) if !directed => {
                        let command = ["/agent ", "/claude "].into_iter().find_map(|prefix| {
                            text.strip_prefix(prefix)?
                                .strip_prefix(self.enrollment.slug.as_str())?
                                .strip_prefix(' ')
                        });
                        let Some(command) = command else {
                            return Decision::Ignore;
                        };
                        command.trim()
                    }
                    _ => return Decision::Ignore,
                }
            }
            _ => unreachable!(),
        };
        if text.is_empty() || credential_starts(text).next().is_some() {
            return Decision::Ignore;
        }
        Decision::Ready(Trigger {
            message_sequence: source.sequence,
            text: text.to_owned(),
        })
    }
}

fn valid_id(value: &str, prefix: &str) -> bool {
    value.strip_prefix(prefix).is_some_and(|suffix| {
        suffix.len() == 32
            && suffix
                .bytes()
                .all(|digit| digit.is_ascii_digit() || (b'a'..=b'f').contains(&digit))
    })
}

fn alias_byte(byte: u8) -> bool {
    byte.is_ascii_lowercase() || byte.is_ascii_digit() || matches!(byte, b'-' | b'_')
}

const CREDENTIAL_LENGTH: usize = 48;

fn credential_starts(text: &str) -> impl Iterator<Item = usize> + '_ {
    text.match_indices("as_").filter_map(|(index, _)| {
        let marker = text.as_bytes().get(index..index + CREDENTIAL_LENGTH)?;
        (marker[3].is_ascii_lowercase()
            && marker[4] == b'_'
            && marker[5..]
                .iter()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(*byte, b'-' | b'_')))
        .then_some(index)
    })
}

fn redact_credentials(text: &str) -> String {
    let mut redacted = String::new();
    let mut end = 0;
    for start in credential_starts(text) {
        if start >= end {
            redacted.push_str(&text[end..start]);
            redacted.push_str("[credential omitted]");
            end = start + CREDENTIAL_LENGTH;
        }
    }
    redacted.push_str(&text[end..]);
    redacted
}

#[cfg(test)]
#[path = "inbox/tests.rs"]
mod tests;
