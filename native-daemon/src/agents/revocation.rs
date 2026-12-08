use super::{AgentKey, Failure, Projection, cache_error, db, valid_id};
#[cfg(any(
    unix,
    all(windows, target_pointer_width = "64", feature = "native-worker")
))]
use super::{Removal, incomplete};
use axum::http::StatusCode;
use chrono::Utc;
use rusqlite::{Connection, OptionalExtension, params};
#[cfg(any(
    unix,
    all(windows, target_pointer_width = "64", feature = "native-worker")
))]
use std::collections::HashSet;
use std::{borrow::Cow, collections::HashMap, sync::Mutex};

#[derive(Clone, Eq, Hash, PartialEq)]
pub(super) enum Confirmation {
    Revoked(AgentKey),
    #[cfg(any(
        unix,
        all(windows, target_pointer_width = "64", feature = "native-worker")
    ))]
    Removed(Removal),
}

impl Confirmation {
    pub(super) fn matches(&self, base: &str, id: &str) -> bool {
        match self {
            Self::Revoked((origin, connection)) => origin == base && connection == id,
            #[cfg(any(
                unix,
                all(windows, target_pointer_width = "64", feature = "native-worker")
            ))]
            Self::Removed(removal) => removal.base == base && removal.id == id,
        }
    }

    fn failure(&self) -> Failure {
        match self {
            Self::Revoked(_) => Failure::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                "agent_revocation_incomplete",
            ),
            #[cfg(any(
                unix,
                all(windows, target_pointer_width = "64", feature = "native-worker")
            ))]
            Self::Removed(_) => incomplete(),
        }
    }
}

#[derive(Default)]
pub(super) struct Confirmations(Mutex<HashMap<Confirmation, Option<String>>>);

impl Confirmations {
    pub(super) fn any(&self, predicate: impl FnMut(&Confirmation) -> bool) -> bool {
        self.0
            .lock()
            .map_or(true, |confirmed| confirmed.keys().any(predicate))
    }

    pub(super) fn pending(&self) -> bool {
        self.0
            .lock()
            .map_or(true, |confirmed| confirmed.values().any(Option::is_some))
    }

    pub(super) fn record(
        &self,
        projection: &Projection,
        confirmation: Confirmation,
    ) -> Result<(), Failure> {
        let stamp = self
            .0
            .lock()
            .map_err(|_| confirmation.failure())?
            .entry(confirmation.clone())
            .or_insert_with(|| Some(Utc::now().to_rfc3339()))
            .clone();
        if let Some(stamp) = stamp {
            self.persist(projection, confirmation, &stamp)?;
        }
        Ok(())
    }

    pub(super) fn retry(&self, projection: &Projection) -> Result<(), Failure> {
        let pending: Vec<_> = self
            .0
            .lock()
            .map_err(|_| cache_error())?
            .iter()
            .filter_map(|(confirmation, stamp)| {
                Some((confirmation.clone(), stamp.as_ref()?.clone()))
            })
            .collect();
        let mut result = Ok(());
        for (confirmation, stamp) in pending {
            if let Err(error) = self.persist(projection, confirmation, &stamp) {
                result = Err(error);
            }
        }
        result
    }

    fn persist(
        &self,
        projection: &Projection,
        confirmation: Confirmation,
        stamp: &str,
    ) -> Result<(), Failure> {
        let mut connection = db(projection).map_err(|_| confirmation.failure())?;
        let transaction = connection
            .transaction()
            .map_err(|_| confirmation.failure())?;
        match &confirmation {
            Confirmation::Revoked((base, id)) => {
                transaction
                    .execute_batch(
                        "CREATE TABLE IF NOT EXISTS roster_revocations (api_base TEXT NOT NULL,
                     connection_id TEXT NOT NULL, revoked_at TEXT NOT NULL,
                     PRIMARY KEY(api_base, connection_id)) STRICT;",
                    )
                    .map_err(|_| confirmation.failure())?;
                transaction.execute(
                    "INSERT INTO roster_revocations VALUES (?,?,?) ON CONFLICT DO NOTHING",
                    params![base, id, stamp],
                )
            }
            #[cfg(any(
                unix,
                all(windows, target_pointer_width = "64", feature = "native-worker")
            ))]
            Confirmation::Removed(removal) => transaction.execute(
                "INSERT INTO roster_tombstones(api_base,owner_id,connection_id,revoked_at)
                 VALUES (?,?,?,?) ON CONFLICT DO NOTHING",
                params![removal.base, removal.owner, removal.id, stamp],
            ),
        }
        .map_err(|_| confirmation.failure())?;
        transaction.commit().map_err(|_| confirmation.failure())?;
        self.0
            .lock()
            .map_err(|_| confirmation.failure())?
            .insert(confirmation, None);
        Ok(())
    }
}

fn table_exists(connection: &Connection) -> rusqlite::Result<bool> {
    connection.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='table' AND name='roster_revocations')",
        [], |row| row.get(0),
    )
}

pub(crate) fn proxy_revocation_id(path: &str) -> Option<Cow<'_, str>> {
    let mut parts = path.strip_prefix('/')?.split('/');
    for expected in ["v1", "agent", "connections"] {
        if unescape_segment(parts.next()?)? != expected {
            return None;
        }
    }
    let id = unescape_segment(parts.next()?)?;
    (parts.next().is_none() && valid_id(&id, "agtc_")).then_some(id)
}

fn unescape_segment(segment: &str) -> Option<Cow<'_, str>> {
    if !segment.contains('%') {
        return Some(Cow::Borrowed(segment));
    }
    let mut bytes = segment.bytes();
    let mut decoded = Vec::with_capacity(segment.len());
    while let Some(byte) = bytes.next() {
        decoded.push(if byte == b'%' {
            let first = char::from(bytes.next()?).to_digit(16)?;
            let second = char::from(bytes.next()?).to_digit(16)?;
            (first * 16 + second) as u8
        } else {
            byte
        });
    }
    String::from_utf8(decoded).ok().map(Cow::Owned)
}

pub(crate) fn persisted_proxy_revocation(
    connection: &Connection,
    base: &str,
    id: &str,
) -> rusqlite::Result<bool> {
    Ok(persisted_stamp(connection, base, id)?.is_some())
}

pub(super) fn persisted_stamp(
    connection: &Connection,
    base: &str,
    id: &str,
) -> rusqlite::Result<Option<String>> {
    if !table_exists(connection)? {
        return Ok(None);
    }
    connection
        .query_row(
            "SELECT revoked_at FROM roster_revocations WHERE api_base=? AND connection_id=?",
            params![base, id],
            |row| row.get(0),
        )
        .optional()
}

#[cfg(any(
    unix,
    all(windows, target_pointer_width = "64", feature = "native-worker")
))]
pub(super) fn blocked(projection: &Projection) -> Result<HashSet<AgentKey>, Failure> {
    let connection = db(projection)?;
    if !table_exists(&connection).map_err(|_| cache_error())? {
        return Ok(HashSet::new());
    }
    let mut statement = connection
        .prepare("SELECT api_base,connection_id FROM roster_revocations")
        .map_err(|_| cache_error())?;
    statement
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
        .and_then(Iterator::collect)
        .map_err(|_| cache_error())
}
