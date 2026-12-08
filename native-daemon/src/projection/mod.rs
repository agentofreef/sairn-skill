mod history;
mod snapshot;
mod store;
mod sync;

#[cfg(test)]
mod tests;

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard};

use axum::http::StatusCode;
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use rusqlite::{Connection, Transaction, params};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::{Failure, Profile};

pub(crate) struct Projection {
    pub(crate) db: Mutex<Connection>,
    remote: reqwest::Client,
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    profiles: HashMap<String, ProfileState>,
    closed: bool,
}

#[derive(Default)]
struct ProfileState {
    epoch: u64,
    session_epoch: u64,
    room_epochs: HashMap<String, u64>,
    pending_purge: bool,
    credential_denied: bool,
    turn: Arc<tokio::sync::Mutex<()>>,
}

#[derive(Debug)]
enum Error {
    Cache,
    Miss,
    Unauthorized,
    Denied,
    BadCursor,
    ExpiredCursor,
    InvalidRoom,
    InvalidResponse,
    Network,
    Stale,
    Rejected(StatusCode, Option<String>),
}

impl Error {
    fn rejected(&self, status: StatusCode, code: &str) -> bool {
        matches!(self, Self::Rejected(received, Some(value)) if *received == status && value == code)
    }

    fn status(&self, status: StatusCode) -> bool {
        matches!(self, Self::Rejected(received, _) if *received == status)
    }

    fn auth_lost(&self) -> bool {
        matches!(self, Self::Unauthorized)
            || self.rejected(StatusCode::UNAUTHORIZED, "unauthorized")
    }

    fn room_denied(&self) -> bool {
        self.rejected(StatusCode::FORBIDDEN, "forbidden")
            || self.rejected(StatusCode::NOT_FOUND, "not_found")
    }
}

impl From<rusqlite::Error> for Error {
    fn from(_: rusqlite::Error) -> Self {
        Self::Cache
    }
}

impl From<Error> for Failure {
    fn from(error: Error) -> Self {
        let (status, code) = match error {
            Error::Cache => (StatusCode::INTERNAL_SERVER_ERROR, "cache_error"),
            Error::Miss => (StatusCode::NOT_FOUND, "cache_miss"),
            Error::BadCursor => (StatusCode::BAD_REQUEST, "invalid_cursor"),
            Error::ExpiredCursor => (StatusCode::GONE, "mobile_sync_expired"),
            Error::InvalidRoom => (StatusCode::BAD_REQUEST, "invalid_room"),
            Error::InvalidResponse => (StatusCode::BAD_GATEWAY, "invalid_response"),
            error if error.auth_lost() => (StatusCode::UNAUTHORIZED, "unauthorized"),
            error
                if matches!(error, Error::Denied)
                    || error.rejected(StatusCode::FORBIDDEN, "insufficient_scope") =>
            {
                (StatusCode::FORBIDDEN, "insufficient_scope")
            }
            _ => (StatusCode::BAD_GATEWAY, "network_error"),
        };
        Failure::new(status, code)
    }
}

impl Projection {
    pub(crate) fn open(
        mut connection: Connection,
        remote: reqwest::Client,
    ) -> rusqlite::Result<Self> {
        store::open(&mut connection)?;
        Ok(Self {
            db: Mutex::new(connection),
            remote,
            state: Mutex::default(),
        })
    }

    pub(crate) fn clean_shutdown(&self) -> rusqlite::Result<()> {
        let mut state = self
            .state
            .lock()
            .map_err(|_| rusqlite::Error::InvalidQuery)?;
        if state
            .profiles
            .values()
            .any(|work| work.turn.try_lock().is_err())
        {
            return Err(rusqlite::Error::InvalidQuery);
        }
        for (key, work) in &mut state.profiles {
            if work.pending_purge && work.credential_denied {
                let _ = self.purge(key, work, None, false);
            }
        }
        if state.profiles.values().any(|work| work.pending_purge) {
            return Err(rusqlite::Error::InvalidQuery);
        }
        self.db
            .lock()
            .map_err(|_| rusqlite::Error::InvalidQuery)?
            .execute("DELETE FROM cache_session WHERE active=1", [])?;
        state.closed = true;
        Ok(())
    }

    pub(crate) fn credential_denied(&self, profile: &Profile) -> Result<bool, Failure> {
        verify_profile(profile)?;
        let state = self.state()?;
        Ok(self.is_credential_denied(&profile.key, state.profiles.get(&profile.key))?)
    }

    fn is_credential_denied(&self, key: &str, work: Option<&ProfileState>) -> Result<bool, Error> {
        if work.is_some_and(|work| work.credential_denied) {
            return Ok(true);
        }
        Ok(self.database()?.query_row(
            "SELECT EXISTS(SELECT 1 FROM profiles WHERE key=? AND denied=?)",
            params![key, store::PERMANENT_DENIAL],
            |row| row.get(0),
        )?)
    }

    pub(crate) fn invalidate(
        &self,
        profile: &Profile,
        room: Option<(&str, &str)>,
    ) -> Result<(), Failure> {
        verify_profile(profile)?;
        let room = room
            .map(|(kind, id)| {
                let kind = Kind::parse(kind)
                    .filter(|kind| kind.is_room())
                    .ok_or(Error::InvalidRoom)?;
                valid_id(id, kind.prefix())
                    .then_some((kind, id))
                    .ok_or(Error::InvalidRoom)
            })
            .transpose()?;
        Ok(self.invalidate_at(profile, None, room)?)
    }

    fn invalidate_at(
        &self,
        profile: &Profile,
        epoch: Option<u64>,
        room: Option<(Kind, &str)>,
    ) -> Result<(), Error> {
        let mut state = self.state()?;
        let work = state.profiles.entry(profile.key.clone()).or_default();
        if epoch.is_some_and(|epoch| {
            work.pending_purge
                || work.credential_denied
                || work.session_epoch > epoch
                || room.is_some_and(|(_, id)| {
                    work.room_epochs.get(id).is_some_and(|last| *last > epoch)
                })
        }) {
            return Err(Error::Stale);
        }
        work.credential_denied |= room.is_none();
        self.purge(&profile.key, work, room, epoch.is_none())
    }

    fn purge(
        &self,
        key: &str,
        work: &mut ProfileState,
        room: Option<(Kind, &str)>,
        keep_checkpoint: bool,
    ) -> Result<(), Error> {
        work.epoch += 1;
        let room = if work.pending_purge || work.credential_denied {
            None
        } else {
            room
        };
        if let Some((_, id)) = room {
            work.room_epochs.insert(id.to_owned(), work.epoch);
        } else {
            work.session_epoch = work.epoch;
            work.room_epochs.clear();
        }
        work.pending_purge = true;
        if work.credential_denied {
            store::persist_credential_denial(&*self.database()?, key)?;
        }
        self.transaction(|tx| {
            if let Some((kind, id)) = room {
                tx.execute("UPDATE collections SET cursor='' WHERE profile=? AND kind=?", params![key, kind.name()])?;
                tx.execute("UPDATE profiles SET preparations=NULL WHERE key=?", [key])?;
                tx.execute(
                    "INSERT OR REPLACE INTO catalog(profile,kind,id,rank,body)
                     SELECT key,?,?,?,NULL FROM profiles WHERE key=? AND denied=0 AND NOT EXISTS
                         (SELECT 1 FROM catalog WHERE profile=? AND kind=? AND id=? AND body IS NULL)",
                    params![kind.name(), id, ZERO_TIME, key, key, kind.name(), id],
                )?;
                if keep_checkpoint {
                    history::discard_payloads(tx, key, kind, id, None)?;
                } else {
                    tx.execute("DELETE FROM history WHERE profile=? AND kind=? AND id=?", params![key, kind.name(), id])?;
                }
            } else {
                let denial = if work.credential_denied { store::PERMANENT_DENIAL } else { store::RECOVERABLE_DENIAL };
                tx.execute("DELETE FROM profiles WHERE key=? AND (denied<>? OR ?)", params![key, store::PERMANENT_DENIAL, work.credential_denied])?;
                tx.execute(
                    "INSERT INTO profiles(key,credential_grant,identity,denied) VALUES (?,X'',X'',?) ON CONFLICT(key) DO NOTHING",
                    params![key, denial],
                )?;
            }
            Ok(())
        })?;
        work.pending_purge = false;
        Ok(())
    }

    fn state(&self) -> Result<MutexGuard<'_, State>, Error> {
        let state = self.state.lock().map_err(|_| Error::Cache)?;
        if state.closed {
            return Err(Error::Cache);
        }
        Ok(state)
    }

    fn database(&self) -> Result<MutexGuard<'_, Connection>, Error> {
        self.db.lock().map_err(|_| Error::Cache)
    }

    fn transaction<T>(
        &self,
        change: impl FnOnce(&Transaction<'_>) -> Result<T, Error>,
    ) -> Result<T, Error> {
        let mut db = self.database()?;
        let tx = db.transaction()?;
        let result = change(&tx)?;
        tx.commit()?;
        Ok(result)
    }
}

fn verify_profile(profile: &Profile) -> Result<(), Error> {
    let mut hash = Sha256::new();
    hash.update(profile.base.as_bytes());
    hash.update([0]);
    hash.update(profile.token.as_bytes());
    if matches!(profile.actor, "human" | "agent") && profile.key == format!("{:x}", hash.finalize())
    {
        Ok(())
    } else {
        Err(Error::Unauthorized)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Topics,
    Conversations,
    Friends,
    Grants,
}

impl Kind {
    const ALL: [Self; 4] = [
        Self::Topics,
        Self::Conversations,
        Self::Friends,
        Self::Grants,
    ];

    fn parse(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.name() == name)
    }

    fn fields(self) -> (&'static str, &'static str, &'static str) {
        match self {
            Self::Topics => ("topics", "topic_", "/v1/topics"),
            Self::Conversations => ("conversations", "conv_", "/v1/dm"),
            Self::Friends => ("friends", "usr_", "/v1/friends"),
            Self::Grants => ("grants", "agtc_", "/v1/agent/connections"),
        }
    }

    fn name(self) -> &'static str {
        self.fields().0
    }
    fn prefix(self) -> &'static str {
        self.fields().1
    }
    fn route(self) -> &'static str {
        self.fields().2
    }
    fn is_room(self) -> bool {
        matches!(self, Self::Topics | Self::Conversations)
    }
}

#[derive(Deserialize, Serialize, PartialEq, Eq)]
struct Actor {
    #[serde(rename = "type")]
    kind: String,
    id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    topic_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    scopes: Option<Vec<String>>,
}

impl Actor {
    fn normalize(mut self, profile: &Profile) -> Option<Self> {
        let prefix = if profile.actor == "human" {
            "usr_"
        } else {
            "agtc_"
        };
        self.topic_id = self.topic_id.filter(|id| !id.is_empty());
        if self.kind != profile.actor
            || !valid_id(&self.id, prefix)
            || self
                .topic_id
                .as_ref()
                .is_some_and(|id| self.human() || !valid_id(id, "topic_"))
        {
            return None;
        }
        if let Some(scopes) = self.scopes.as_mut() {
            scopes.sort_unstable();
            scopes.dedup();
            if scopes.is_empty() {
                self.scopes = None;
            }
        }
        Some(self)
    }

    fn human(&self) -> bool {
        self.kind == "human"
    }

    fn allows(&self, scope: &str) -> bool {
        self.human() || self.scopes.iter().flatten().any(|value| value == scope)
    }

    fn can_list(&self, kind: Kind) -> bool {
        match kind {
            Kind::Topics => self.topic_id.is_none() && self.allows("topic.search"),
            Kind::Conversations => {
                self.allows("conversation.read")
                    && (self.topic_id.is_none()
                        || ["message.send", "event.read", "event.ack"]
                            .into_iter()
                            .all(|scope| self.allows(scope)))
            }
            Kind::Friends | Kind::Grants => self.human(),
        }
    }

    fn check_revoked(&self, db: &Connection, profile: &Profile) -> Result<(), Error> {
        if !self.human()
            && (db.query_row(
                "SELECT EXISTS(SELECT 1 FROM roster_tombstones WHERE api_base=? AND connection_id=?)",
                params![profile.base, self.id],
                |row| row.get::<_, bool>(0),
            )? || crate::agents::persisted_proxy_revocation(db, &profile.base, &self.id)?)
        {
            return Err(Error::Unauthorized);
        }
        Ok(())
    }
}

const ZERO_TIME: i64 = -62_135_596_800_000_000;
const PAGE_SIZE: usize = 100;

fn valid_id(id: &str, prefix: &str) -> bool {
    id.strip_prefix(prefix).is_some_and(|suffix| {
        suffix.len() == 32
            && suffix
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    })
}

fn encode_cursor(stream: &str, position: i64, suffix: &str) -> String {
    if suffix.is_empty() {
        URL_SAFE_NO_PAD.encode(format!("{stream}|{position}"))
    } else {
        URL_SAFE_NO_PAD.encode(format!("{stream}|{position}|{suffix}"))
    }
}

fn decode_cursor(raw: &str, stream: &str) -> Option<(i64, String)> {
    let decoded = URL_SAFE_NO_PAD.decode(raw).ok()?;
    let (owner, rest) = std::str::from_utf8(&decoded).ok()?.split_once('|')?;
    if owner != stream {
        return None;
    }
    let (position, suffix) = rest.split_once('|').unwrap_or((rest, ""));
    Some((position.parse().ok()?, suffix.to_owned()))
}

fn sequence_cursor(raw: &str, stream: &str) -> Option<i64> {
    let (position, suffix) = decode_cursor(raw, stream)?;
    (position >= 0 && suffix.is_empty()).then_some(position)
}
