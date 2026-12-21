use super::{repository::ReadGuard, state::State};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{collections::BTreeMap, ffi::CString, io};

const MAX_SESSIONS: usize = 128;
const MAX_REPLY_CHARS: usize = 9500;
pub(crate) const UNCONFIRMED: &str =
    "本机授权任务未能确认完成，可能已经产生部分改动。请在工作区检查；这条请求不会自动重跑。";

pub(crate) struct Journal {
    name: CString,
    pub(crate) data: Record,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Record {
    binding: String,
    pub(crate) base: String,
    pub(crate) completed: i64,
    pub(crate) pending: Option<Pending>,
    sessions: BTreeMap<String, Session>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Pending {
    pub(crate) event: Value,
    pub(crate) sequence: i64,
    scope: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    model_session: Option<ModelSession>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) repository: Option<ReadGuard>,
    pub(crate) stage: Stage,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "type", deny_unknown_fields)]
pub(crate) enum Stage {
    Started,
    Ready {
        text: String,
        session: Option<String>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        requires_project: bool,
    },
    Ack {
        session: Option<String>,
    },
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Session {
    native: String,
    confirmed: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    model_session: Option<ModelSession>,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ModelSession {
    provider: String,
    pub(crate) state: String,
}

impl ModelSession {
    fn valid(&self) -> bool {
        digest(&self.provider) && digest(&self.state)
    }
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct LegacyJob {
    base: String,
    completed: i64,
    pending: Option<Value>,
    reply: String,
    write_started: bool,
    topic_sync: Option<LegacyTopic>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct LegacyTopic {
    candidates: Vec<String>,
    reply: String,
}

fn file(alias: &str, suffix: &str) -> io::Result<CString> {
    if alias.is_empty()
        || alias.len() > 40
        || !alias.as_bytes()[0].is_ascii_lowercase()
        || !alias.bytes().all(|byte| {
            byte.is_ascii_lowercase() || byte.is_ascii_digit() || matches!(byte, b'-' | b'_')
        })
    {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    Ok(CString::new(format!("managed-{alias}.{suffix}.json")).unwrap())
}

fn digest(value: &str) -> bool {
    value.len() == 64 && lowercase_hex(value)
}

fn lowercase_hex(value: &str) -> bool {
    value
        .bytes()
        .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

fn baseline(value: &str) -> bool {
    value.is_empty() || matches!(value.len(), 40 | 64) && lowercase_hex(value)
}

fn valid_session(value: &str) -> bool {
    crate::jcode::session_id(value) && value != "00000000-0000-0000-0000-000000000000"
}

impl Journal {
    pub(crate) fn load(state: &State, alias: &str, binding: &str) -> io::Result<Self> {
        if !digest(binding) {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let name = file(alias, "native-job")?;
        let legacy: LegacyJob = match state.read(&file(alias, "job")?)? {
            Some(record) if record.is_object() => {
                serde_json::from_value(record).map_err(io::Error::other)?
            }
            Some(_) => return Err(io::ErrorKind::InvalidData.into()),
            None => LegacyJob::default(),
        };
        if legacy.pending.is_some()
            || !legacy.reply.is_empty()
            || legacy.write_started
            || legacy
                .topic_sync
                .as_ref()
                .is_some_and(|topic| !topic.candidates.is_empty() || !topic.reply.is_empty())
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "legacy Worker has a pending or unconfirmed turn",
            ));
        }
        if !baseline(&legacy.base) || legacy.completed < 0 {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let data = match state.read(&name)? {
            Some(record) => serde_json::from_value(record).map_err(io::Error::other)?,
            None => Record {
                binding: binding.to_owned(),
                base: legacy.base,
                completed: legacy.completed,
                ..Record::default()
            },
        };
        data.validate(binding, legacy.completed)?;
        Ok(Self { name, data })
    }
}

impl Record {
    fn validate(&self, binding: &str, minimum_completed: i64) -> io::Result<()> {
        let invalid = self.binding != binding
            || !baseline(&self.base)
            || self.completed < minimum_completed
            || self.sessions.len() > MAX_SESSIONS
            || self.sessions.iter().any(|(scope, session)| {
                !digest(scope)
                    || !valid_session(&session.native)
                    || session
                        .model_session
                        .as_ref()
                        .is_some_and(|model| !model.valid())
                    || !(1..=self.completed).contains(&session.confirmed)
            })
            || self.pending.as_ref().is_some_and(|pending| {
                !digest(&pending.scope)
                    || pending
                        .model_session
                        .as_ref()
                        .is_some_and(|model| !model.valid())
                    || pending.sequence <= self.completed
                    || pending.event["sequence"].as_i64() != Some(pending.sequence)
                    || match &pending.stage {
                        Stage::Ready { text, session, .. } => {
                            text.trim().is_empty()
                                || text.contains('\0')
                                || text.chars().count() > MAX_REPLY_CHARS
                                || session
                                    .as_deref()
                                    .is_some_and(|value| !valid_session(value))
                        }
                        Stage::Ack { session } => session
                            .as_deref()
                            .is_some_and(|value| !valid_session(value)),
                        Stage::Started => false,
                    }
            });
        if invalid {
            return Err(io::ErrorKind::InvalidData.into());
        }
        Ok(())
    }

    pub(crate) fn turn_binding(&self, identity: &str, config_binding: &str) -> Option<String> {
        self.validate(identity, 0).ok()?;
        let sequence = match &self.pending {
            Some(pending) if matches!(pending.stage, Stage::Started) => return None,
            Some(pending) => pending.sequence,
            None if self.completed > 0 => self.completed,
            None => return None,
        };
        Some(agent_social_local_ipc::digest(&format!(
            "{config_binding}\0{sequence}"
        )))
    }
}

impl Journal {
    pub(crate) fn save(&self, state: &State) -> io::Result<()> {
        state.write(&self.name, &self.data)
    }

    pub(crate) fn start(
        &mut self,
        event: Value,
        scope: String,
        model_session: Option<ModelSession>,
    ) -> io::Result<()> {
        let sequence = event["sequence"]
            .as_i64()
            .filter(|sequence| *sequence > self.data.completed)
            .ok_or(io::ErrorKind::InvalidData)?;
        if self.data.pending.is_some() || !digest(&scope) {
            return Err(io::ErrorKind::InvalidData.into());
        }
        self.data.pending = Some(Pending {
            event,
            sequence,
            scope,
            model_session,
            repository: None,
            stage: Stage::Started,
        });
        Ok(())
    }

    pub(crate) fn in_scope(&self, scope: &str) -> bool {
        self.data
            .pending
            .as_ref()
            .is_some_and(|pending| pending.scope == scope)
    }

    pub(crate) fn model_session(&self, scope: &str, provider: &str, sequence: i64) -> ModelSession {
        self.data
            .sessions
            .get(scope)
            .and_then(|session| session.model_session.as_ref())
            .filter(|session| session.provider == provider)
            .cloned()
            .unwrap_or_else(|| ModelSession {
                provider: provider.to_owned(),
                state: agent_social_local_ipc::digest(&format!("{scope}\0{provider}\0{sequence}")),
            })
    }

    pub(crate) fn previous(
        &self,
        scope: &str,
        model_session: Option<&ModelSession>,
    ) -> Option<&str> {
        self.data
            .sessions
            .get(scope)
            .filter(|session| session.model_session.as_ref() == model_session)
            .map(|session| session.native.as_str())
    }

    pub(crate) fn ready(
        &mut self,
        text: &str,
        session: Option<String>,
        requires_project: bool,
    ) -> io::Result<()> {
        let pending = self
            .data
            .pending
            .as_mut()
            .ok_or(io::ErrorKind::InvalidData)?;
        if !matches!(pending.stage, Stage::Started) || text.trim().is_empty() || text.contains('\0')
        {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let (text, session) = if text.chars().take(MAX_REPLY_CHARS + 1).count() > MAX_REPLY_CHARS {
            let clipped: String = text.chars().take(MAX_REPLY_CHARS - 1).collect();
            (format!("{clipped}…"), None)
        } else {
            (
                text.to_owned(),
                session.filter(|value| {
                    valid_session(value)
                        && !pending.repository.as_ref().is_some_and(ReadGuard::isolated)
                }),
            )
        };
        pending.stage = Stage::Ready {
            text,
            session,
            requires_project,
        };
        Ok(())
    }

    pub(crate) fn ack_only(&mut self, confirmed_reply: bool) -> io::Result<()> {
        let pending = self
            .data
            .pending
            .as_mut()
            .ok_or(io::ErrorKind::InvalidData)?;
        let session = match &mut pending.stage {
            Stage::Ready { session, .. } | Stage::Ack { session } if confirmed_reply => {
                session.take()
            }
            _ => None,
        };
        if session.is_none() {
            self.data.sessions.remove(&pending.scope);
        }
        pending.repository = None;
        pending.stage = Stage::Ack { session };
        Ok(())
    }

    pub(crate) fn complete(&mut self) -> io::Result<()> {
        if !self
            .data
            .pending
            .as_ref()
            .is_some_and(|pending| matches!(pending.stage, Stage::Ack { .. }))
        {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let pending = self.data.pending.take().unwrap();
        self.data.completed = pending.sequence;
        if let Stage::Ack {
            session: Some(native),
        } = pending.stage
        {
            if self.data.sessions.len() == MAX_SESSIONS
                && !self.data.sessions.contains_key(&pending.scope)
            {
                let oldest = self
                    .data
                    .sessions
                    .iter()
                    .min_by_key(|(_, session)| session.confirmed)
                    .map(|(scope, _)| scope.clone())
                    .unwrap();
                self.data.sessions.remove(&oldest);
            }
            self.data.sessions.insert(
                pending.scope,
                Session {
                    native,
                    confirmed: pending.sequence,
                    model_session: pending.model_session,
                },
            );
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn linked_repository_replies_keep_the_read_check_but_do_not_resume_the_model() {
        let directory = super::super::state::private_dir();
        let state = State::open(directory.path()).unwrap();
        let binding = "a".repeat(64);
        let scope = "b".repeat(64);
        let mut journal = Journal::load(&state, "example", &binding).unwrap();
        let model = journal.model_session(&scope, &"c".repeat(64), 1);
        journal
            .start(json!({"sequence":1}), scope.clone(), Some(model.clone()))
            .unwrap();
        journal.data.pending.as_mut().unwrap().repository = Some(
            serde_json::from_value(json!({
                "linked":["merged_pr"],"request":"d".repeat(64)
            }))
            .unwrap(),
        );
        journal
            .ready(
                "private result",
                Some("session-1766050421-a43b83c2".to_owned()),
                false,
            )
            .unwrap();
        journal.save(&state).unwrap();
        let mut journal = Journal::load(&state, "example", &binding).unwrap();
        assert!(
            journal
                .data
                .pending
                .as_ref()
                .unwrap()
                .repository
                .as_ref()
                .unwrap()
                .isolated()
        );
        journal.ack_only(true).unwrap();
        journal.complete().unwrap();
        assert!(journal.previous(&scope, Some(&model)).is_none());
    }

    #[test]
    fn restart_retains_ambiguous_turn_and_only_commits_confirmed_sessions() {
        let directory = super::super::state::private_dir();
        let state = State::open(directory.path()).unwrap();
        let binding = &"a".repeat(64);
        let topic = &"b".repeat(64);
        let peer = &"c".repeat(64);
        let mut journal = Journal::load(&state, "example", binding).unwrap();
        journal
            .start(json!({"sequence":1}), topic.clone(), None)
            .unwrap();
        journal.save(&state).unwrap();
        let mut journal = Journal::load(&state, "example", binding).unwrap();
        assert!(matches!(
            journal.data.pending.as_ref().unwrap().stage,
            Stage::Started
        ));
        assert!(
            journal
                .start(json!({"sequence":2}), peer.clone(), None)
                .is_err()
        );
        journal.ready(UNCONFIRMED, None, false).unwrap();
        journal.ack_only(true).unwrap();
        journal.complete().unwrap();
        assert_eq!(journal.previous(topic, None), None);
        let session = "session-1766050421-a43b83c2";
        journal
            .start(json!({"sequence":2}), peer.clone(), None)
            .unwrap();
        assert!(journal.in_scope(peer) && !journal.in_scope(topic));
        journal
            .ready("result", Some(session.to_owned()), false)
            .unwrap();
        journal.save(&state).unwrap();
        let mut journal = Journal::load(&state, "example", binding).unwrap();
        assert!(matches!(
            journal.data.pending.as_ref().unwrap().stage,
            Stage::Ready { .. }
        ));
        assert_eq!(journal.previous(peer, None), None);
        journal.ack_only(true).unwrap();
        journal.save(&state).unwrap();
        let mut journal = Journal::load(&state, "example", binding).unwrap();
        assert!(matches!(
            journal.data.pending.as_ref().unwrap().stage,
            Stage::Ack { .. }
        ));
        assert_eq!(journal.previous(peer, None), None);
        journal.complete().unwrap();
        journal.save(&state).unwrap();
        let journal = Journal::load(&state, "example", binding).unwrap();
        assert_eq!(journal.previous(peer, None), Some(session));
        assert_eq!(journal.previous(topic, None), None);
        assert!(Journal::load(&state, "example", peer).is_err());
    }

    #[test]
    fn changing_the_provider_keeps_pending_delivery_and_rotates_native_state() {
        let directory = super::super::state::private_dir();
        let state = State::open(directory.path()).unwrap();
        let binding = "a".repeat(64);
        let route = "b".repeat(64);
        let first = "c".repeat(64);
        let second = "d".repeat(64);
        let mut journal = Journal::load(&state, "example", &binding).unwrap();
        let first_state = journal.model_session(&route, &first, 1);
        let native = "session-1766050421-a43b83c2";
        journal
            .start(
                json!({"sequence":1}),
                route.clone(),
                Some(first_state.clone()),
            )
            .unwrap();
        journal
            .ready("ready before model change", Some(native.to_owned()), false)
            .unwrap();
        journal.save(&state).unwrap();

        let mut journal = Journal::load(&state, "example", &binding).unwrap();
        assert!(journal.in_scope(&route));
        assert!(matches!(&journal.data.pending.as_ref().unwrap().stage,
            Stage::Ready { text, .. } if text == "ready before model change"));
        journal.ack_only(true).unwrap();
        journal.complete().unwrap();
        assert!(journal.model_session(&route, &first, 2) == first_state);
        assert_eq!(journal.previous(&route, Some(&first_state)), Some(native));

        let next_state = journal.model_session(&route, &second, 2);
        assert_ne!(next_state.state, first_state.state);
        assert_eq!(journal.previous(&route, Some(&next_state)), None);
        journal
            .start(json!({"sequence":2}), route.clone(), Some(next_state))
            .unwrap();
        journal.save(&state).unwrap();
        let mut journal = Journal::load(&state, "example", &binding).unwrap();
        assert!(journal.in_scope(&route));
        assert!(matches!(
            journal.data.pending.as_ref().unwrap().stage,
            Stage::Started
        ));
        journal.ready(UNCONFIRMED, None, false).unwrap();
        journal.ack_only(true).unwrap();
        journal.complete().unwrap();
        assert_ne!(
            journal.model_session(&route, &first, 3).state,
            first_state.state
        );
    }

    #[test]
    fn legacy_codex_uuid_remains_readable_and_malformed_session_is_rejected() {
        let directory = super::super::state::private_dir();
        let state = State::open(directory.path()).unwrap();
        let binding = "a".repeat(64);
        let scope = "b".repeat(64);
        let file = c"managed-example.native-job.json";
        let uuid = "01834567-89ab-4abc-8abc-123456789abc";
        let mut saved = json!({"binding":binding,"base":"","completed":1,"pending":null,
            "sessions":{(&scope):{"native":uuid,"confirmed":1}}});
        state.write(file, &saved).unwrap();
        assert_eq!(
            Journal::load(&state, "example", &binding)
                .unwrap()
                .previous(&scope, None),
            Some(uuid)
        );
        for invalid in ["", "../another", "00000000-0000-0000-0000-000000000000"] {
            saved["sessions"][&scope]["native"] = json!(invalid);
            state.write(file, &saved).unwrap();
            assert!(Journal::load(&state, "example", &binding).is_err());
        }
    }

    #[test]
    fn unresolved_legacy_job_blocks_native_worker_without_writes() {
        let directory = super::super::state::private_dir();
        let state = State::open(directory.path()).unwrap();
        let legacy = json!({"pending":{"sequence":1},"write_started":true});
        state.write(c"managed-example.job.json", &legacy).unwrap();
        assert!(Journal::load(&state, "example", &"a".repeat(64)).is_err());
        assert_eq!(
            state.read(c"managed-example.job.json").unwrap(),
            Some(legacy)
        );
        assert!(
            state
                .read(c"managed-example.native-job.json")
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn malformed_legacy_checkpoint_is_not_reset() {
        let directory = super::super::state::private_dir();
        let state = State::open(directory.path()).unwrap();
        for invalid in [
            json!({"base":false}),
            json!({"base":"not-a-commit"}),
            json!({"completed":"10"}),
            json!({"completed":-1}),
        ] {
            state.write(c"managed-example.job.json", &invalid).unwrap();
            assert!(Journal::load(&state, "example", &"a".repeat(64)).is_err());
            assert!(
                state
                    .read(c"managed-example.native-job.json")
                    .unwrap()
                    .is_none()
            );
        }
    }
}
