use std::collections::{HashMap, HashSet};

use axum::http::StatusCode;
use chrono::{DateTime, TimeDelta, Utc};
use rusqlite::{OptionalExtension, Transaction, params};
use serde::Deserialize;
use serde_json::Value;

use super::sync::{RECENT, Room, Sync, publish_dm_clear};
use super::{Error, Kind, PAGE_SIZE, Profile, ZERO_TIME, encode_cursor, sequence_cursor, valid_id};

const LEGACY_RECENT: &str = "/v1/me/recent-messages";
const BOOTSTRAP_LIMIT: usize = 1000;
const BOOTSTRAP_AGE: TimeDelta = TimeDelta::days(7);
const REVALIDATE_HISTORY: &str = "revalidate";

#[derive(Deserialize)]
pub(super) struct Recent {
    threads: Option<Vec<RecentThread>>,
    pub(super) checkpoints: Option<HashMap<String, Checkpoint>>,
}

#[derive(Deserialize)]
struct RecentThread {
    kind: String,
    id: String,
    conversation_id: String,
    #[serde(default)]
    history_revision: i64,
    sync_cursor: String,
    #[serde(default)]
    previous_cursor: String,
    items: Vec<Value>,
}

#[derive(Deserialize)]
pub(super) struct Checkpoint {
    pub(super) conversation_id: String,
    #[serde(default)]
    pub(super) history_revision: i64,
    pub(super) last_sequence: i64,
    sync_cursor: String,
    #[serde(default)]
    previous_cursor: String,
}

impl Checkpoint {
    pub(super) fn validate(&self, id: &str, kind: Kind) -> Result<(), Error> {
        if !valid_id(id, kind.prefix())
            || !valid_id(&self.conversation_id, "conv_")
            || (kind == Kind::Conversations && id != self.conversation_id)
            || self.history_revision < 0
            || self.last_sequence < floor(kind, self.history_revision)
            || sequence_cursor(&self.sync_cursor, id) != Some(self.last_sequence)
        {
            return Err(Error::InvalidResponse);
        }
        check_previous(
            id,
            &self.previous_cursor,
            floor(kind, self.history_revision),
            self.last_sequence.saturating_add(1),
        )
    }
}

#[derive(Deserialize)]
struct MessageMeta {
    message_id: String,
    conversation_id: String,
    sequence: i64,
    created_at: DateTime<Utc>,
}

struct Message {
    meta: MessageMeta,
    body: Value,
}

fn messages(items: Vec<Value>, conversation: &str, minimum: i64) -> Result<Vec<Message>, Error> {
    let mut result: Vec<Message> = Vec::with_capacity(items.len());
    let mut seen = HashSet::new();
    let mut last = minimum;
    for body in items {
        let meta = MessageMeta::deserialize(&body).map_err(|_| Error::InvalidResponse)?;
        if !valid_id(&meta.message_id, "msg_")
            || !valid_id(&meta.conversation_id, "conv_")
            || (!conversation.is_empty() && meta.conversation_id != conversation)
            || result
                .first()
                .is_some_and(|first| meta.conversation_id != first.meta.conversation_id)
            || meta.sequence <= last
            || meta.created_at.timestamp_micros() == ZERO_TIME
            || !seen.insert(meta.message_id.clone())
        {
            return Err(Error::InvalidResponse);
        }
        last = meta.sequence;
        result.push(Message { meta, body });
    }
    Ok(result)
}

#[derive(Default)]
struct Batch {
    revision: i64,
    cursor: String,
    previous: String,
    messages: Vec<Message>,
}

type RecentBatches = HashMap<String, (String, Batch)>;

impl Batch {
    fn trim(&mut self, id: &str, cutoff: DateTime<Utc>) -> bool {
        let mut trimmed = 0;
        self.messages.retain(|message| {
            if message.meta.created_at < cutoff {
                trimmed = message.meta.sequence;
                false
            } else {
                true
            }
        });
        if let Some(boundary) = trimmed.checked_add(1)
            && trimmed > 0
            && sequence_cursor(&self.previous, id).unwrap_or(0) <= trimmed
        {
            self.previous = encode_cursor(id, boundary, "");
        }
        trimmed != 0
    }
}

impl Sync<'_> {
    pub(super) async fn bootstrap(&self, rooms: &[Room]) -> Result<usize, Error> {
        let started = Utc::now();
        let (recent, legacy) = match self.get::<Recent>(RECENT, &[]).await {
            Err(error) if self.profile.actor == "human" && error.status(StatusCode::NOT_FOUND) => {
                (self.get(LEGACY_RECENT, &[]).await, true)
            }
            recent => (recent, false),
        };
        let (mut batches, mut checkpoints, budget) = match recent {
            Ok(envelope) => {
                let (batches, count) =
                    recent_batches(envelope.threads.ok_or(Error::InvalidResponse)?, started)?;
                if legacy {
                    (batches, HashMap::new(), BOOTSTRAP_LIMIT - count)
                } else {
                    (batches, envelope.checkpoints.unwrap_or_default(), 0)
                }
            }
            Err(error) if legacy && error.status(StatusCode::FORBIDDEN) => {
                return Err(Error::Denied);
            }
            Err(error)
                if error.status(StatusCode::NOT_FOUND) || error.status(StatusCode::FORBIDDEN) =>
            {
                (HashMap::new(), HashMap::new(), BOOTSTRAP_LIMIT)
            }
            Err(error) => return Err(error),
        };
        if budget > 0 {
            self.bounded_recent(rooms, started, &mut batches, budget)
                .await?;
        }

        let batches = rooms
            .iter()
            .map(|room| {
                let id = &room.meta.id;
                if let Some((conversation, batch)) = batches.remove(id) {
                    if !room.conversation().is_empty() && conversation != room.conversation() {
                        return Err(Error::InvalidResponse);
                    }
                    if batch.revision >= room.revision {
                        return Ok((room, batch));
                    }
                }
                let mut batch = Batch {
                    revision: room.revision,
                    ..Batch::default()
                };
                if let Some(checkpoint) = checkpoints.remove(id) {
                    checkpoint.validate(id, room.kind)?;
                    if (!room.conversation().is_empty()
                        && checkpoint.conversation_id != room.conversation())
                        || checkpoint.history_revision < room.revision
                    {
                        return Err(Error::InvalidResponse);
                    }
                    batch.revision = checkpoint.history_revision;
                    batch.cursor = checkpoint.sync_cursor;
                    batch.previous = checkpoint.previous_cursor;
                } else if let Some(last) = room.meta.last_sequence {
                    let floor = floor(room.kind, room.revision);
                    batch.cursor = encode_cursor(id, last.max(floor), "");
                    if last > floor
                        && let Some(previous) = last.checked_add(1)
                    {
                        batch.previous = encode_cursor(id, previous, "");
                    }
                }
                Ok((room, batch))
            })
            .collect::<Result<Vec<_>, _>>()?;
        self.apply(|tx| {
            let mut count = 0;
            for (room, batch) in batches {
                save_history(tx, self.profile, room, &batch)?;
                count += batch.messages.len();
            }
            tx.execute(
                "UPDATE profiles SET bootstrapped=? WHERE key=?",
                params![started.timestamp_micros(), self.profile.key],
            )?;
            Ok(count)
        })
    }

    async fn bounded_recent(
        &self,
        rooms: &[Room],
        started: DateTime<Utc>,
        batches: &mut RecentBatches,
        mut budget: usize,
    ) -> Result<(), Error> {
        let cutoff = started - BOOTSTRAP_AGE;
        for room in rooms {
            if budget == 0 {
                break;
            }
            if batches.contains_key(&room.meta.id)
                || (room.meta.last_sequence.is_some()
                    && room.meta.last_message_at.is_some_and(|time| time < cutoff))
            {
                continue;
            }
            let (mut batch, _) = self
                .history_page(room, Window::Latest, PAGE_SIZE.min(budget))
                .await?;
            budget -= batch.messages.len();
            let conversation = batch
                .messages
                .first()
                .map_or(room.conversation(), |message| &message.meta.conversation_id)
                .to_owned();
            if batch
                .messages
                .iter()
                .any(|message| message.meta.created_at > started + TimeDelta::minutes(1))
            {
                return Err(Error::InvalidResponse);
            }
            batch.trim(&room.meta.id, cutoff);
            batches.insert(room.meta.id.clone(), (conversation, batch));
        }
        Ok(())
    }

    pub(super) async fn room_history(
        &self,
        room: &Room,
        started: DateTime<Utc>,
    ) -> Result<usize, Error> {
        let id = &room.meta.id;
        let mut cursor = room.cursor.clone().unwrap_or_default();
        let mut revision = room.revision;
        let revalidate = room.previous == REVALIDATE_HISTORY;
        let mut previous = if revalidate {
            discarded_boundary(room.kind, id, &cursor, revision)?
        } else {
            room.previous.clone()
        };
        if !revalidate
            && let Some(last) = room.meta.last_sequence
            && sequence_cursor(&cursor, id) == Some(last.max(floor(room.kind, revision)))
        {
            return Ok(0);
        }
        let mut fetched = 0;
        let catch_up = room.cursor.as_deref() == Some("");
        loop {
            let reset = cursor.is_empty();
            let window = if reset {
                Window::Latest
            } else {
                Window::After(&cursor)
            };
            let (mut batch, more) = self.history_page(room, window, PAGE_SIZE).await?;
            if batch.revision < revision {
                return Err(Error::InvalidResponse);
            }
            if reset {
                let cutoff = if catch_up {
                    started
                } else {
                    Utc::now() - BOOTSTRAP_AGE
                };
                let mut trimmed = batch.trim(id, cutoff);
                if catch_up && !trimmed && !batch.previous.is_empty() && batch.revision > revision {
                    self.apply(|tx| {
                        save_history(
                            tx,
                            self.profile,
                            room,
                            &Batch {
                                revision: batch.revision,
                                ..Batch::default()
                            },
                        )
                    })?;
                }
                while catch_up && !trimmed && !batch.previous.is_empty() {
                    let (mut older, _) = self
                        .history_page(room, Window::Before(&batch.previous), PAGE_SIZE)
                        .await?;
                    if older.revision != batch.revision {
                        if older.revision > batch.revision {
                            self.apply(|tx| {
                                save_history(
                                    tx,
                                    self.profile,
                                    room,
                                    &Batch {
                                        revision: older.revision,
                                        ..Batch::default()
                                    },
                                )
                            })?;
                        }
                        return Err(Error::InvalidResponse);
                    }
                    trimmed = older.trim(id, cutoff);
                    older.messages.append(&mut batch.messages);
                    batch.messages = older.messages;
                    batch.previous = older.previous;
                }
            } else {
                if batch.revision > revision {
                    previous = discarded_boundary(room.kind, id, &cursor, batch.revision)?;
                }
                batch.previous.clone_from(&previous);
            }
            self.apply(|tx| save_history(tx, self.profile, room, &batch))?;
            fetched += batch.messages.len();
            if !more || reset {
                return Ok(fetched);
            }
            cursor = batch.cursor;
            revision = batch.revision;
        }
    }

    async fn history_page(
        &self,
        room: &Room,
        window: Window<'_>,
        limit: usize,
    ) -> Result<(Batch, bool), Error> {
        let id = &room.meta.id;
        let path = format!("{}/{id}/messages", room.kind.route());
        let limit_parameter = limit.to_string();
        let response: HistoryPage = self
            .get(&path, &[("limit", &limit_parameter), window.parameter()])
            .await
            .map_err(|error| self.history_error(room.kind, id, error))?;
        if response.items.len() > limit
            || response.message_deletion_revision < 0
            || response.cleared_through_sequence < 0
            || response.has_more
                && (response.items.is_empty() || response.next_cursor != response.sync_cursor)
            || response.has_previous && response.previous_cursor.is_empty()
        {
            return Err(Error::InvalidResponse);
        }
        let revision = if room.kind == Kind::Topics {
            response.message_deletion_revision
        } else {
            response.cleared_through_sequence
        };
        let floor = floor(room.kind, revision);
        let minimum = match window {
            Window::After(cursor) => sequence_cursor(cursor, id).ok_or(Error::Cache)?.max(floor),
            _ => floor,
        };
        let before = match window {
            Window::Before(cursor) => {
                Some(sequence_cursor(cursor, id).ok_or(Error::InvalidResponse)?)
            }
            _ => None,
        };
        let items = messages(response.items, room.conversation(), minimum)?;
        let end = validate_tail(id, &response.sync_cursor, &items, minimum)?;
        if before.is_some_and(|boundary| !items.is_empty() && end >= boundary) {
            return Err(Error::InvalidResponse);
        }
        let oldest = items
            .first()
            .map_or(end.saturating_add(1), |item| item.meta.sequence);
        check_previous(
            id,
            &response.previous_cursor,
            floor,
            before.map_or(oldest, |boundary| oldest.min(boundary - 1)),
        )?;
        Ok((
            Batch {
                revision,
                cursor: response.sync_cursor,
                previous: response.previous_cursor,
                messages: items,
            },
            response.has_more,
        ))
    }
}

fn recent_batches(
    threads: Vec<RecentThread>,
    started: DateTime<Utc>,
) -> Result<(RecentBatches, usize), Error> {
    let mut batches = HashMap::new();
    let mut count = 0;
    let cutoff = started - BOOTSTRAP_AGE;
    let slop = TimeDelta::minutes(1);
    for thread in threads {
        count += thread.items.len();
        let kind = match thread.kind.as_str() {
            "topic" => Kind::Topics,
            "dm" if thread.id == thread.conversation_id => Kind::Conversations,
            _ => return Err(Error::InvalidResponse),
        };
        if count > BOOTSTRAP_LIMIT
            || !valid_id(&thread.id, kind.prefix())
            || !valid_id(&thread.conversation_id, "conv_")
            || thread.history_revision < 0
            || batches.contains_key(&thread.id)
        {
            return Err(Error::InvalidResponse);
        }
        let floor = floor(kind, thread.history_revision);
        let items = messages(thread.items, &thread.conversation_id, floor)?;
        if items.iter().any(|item| {
            item.meta.created_at < cutoff - slop || item.meta.created_at > started + slop
        }) {
            return Err(Error::InvalidResponse);
        }
        let end = validate_tail(&thread.id, &thread.sync_cursor, &items, floor)?;
        check_previous(
            &thread.id,
            &thread.previous_cursor,
            floor,
            end.saturating_add(1),
        )?;
        let mut batch = Batch {
            revision: thread.history_revision,
            cursor: thread.sync_cursor,
            previous: thread.previous_cursor,
            messages: items,
        };
        batch.trim(&thread.id, cutoff);
        batches.insert(thread.id, (thread.conversation_id, batch));
    }
    Ok((batches, count))
}

#[derive(Clone, Copy)]
enum Window<'cursor> {
    Latest,
    After(&'cursor str),
    Before(&'cursor str),
}

impl<'cursor> Window<'cursor> {
    fn parameter(self) -> (&'static str, &'cursor str) {
        match self {
            Self::Latest => ("latest", "true"),
            Self::After(cursor) => ("cursor", cursor),
            Self::Before(cursor) => ("before", cursor),
        }
    }
}

#[derive(Deserialize)]
struct HistoryPage {
    items: Vec<Value>,
    sync_cursor: String,
    #[serde(default)]
    previous_cursor: String,
    #[serde(default)]
    next_cursor: String,
    #[serde(default)]
    has_more: bool,
    #[serde(default)]
    has_previous: bool,
    #[serde(default)]
    message_deletion_revision: i64,
    #[serde(default)]
    cleared_through_sequence: i64,
}

fn floor(kind: Kind, revision: i64) -> i64 {
    if kind == Kind::Conversations {
        revision
    } else {
        0
    }
}

fn discarded_boundary(kind: Kind, id: &str, cursor: &str, revision: i64) -> Result<String, Error> {
    if cursor.is_empty() {
        return Ok(String::new());
    }
    let covered = sequence_cursor(cursor, id).ok_or(Error::Cache)?;
    Ok(covered
        .checked_add(1)
        .filter(|_| covered > floor(kind, revision))
        .map_or_else(String::new, |before| encode_cursor(id, before, "")))
}

pub(super) fn discard_payloads(
    tx: &Transaction<'_>,
    profile_key: &str,
    kind: Kind,
    id: &str,
    new_revision: Option<i64>,
) -> Result<(), Error> {
    let prior: Option<(i64, String, String)> = tx
        .query_row(
            "SELECT revision,cursor,previous_cursor FROM history WHERE profile=?1 AND kind=?2 AND id=?3
         AND (?4 IS NULL OR revision<?4)",
            params![profile_key, kind.name(), id, new_revision],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .optional()?;
    if let Some((revision, cursor, previous)) = prior {
        let revision = new_revision.unwrap_or(revision);
        let previous = if new_revision.is_none() || previous == REVALIDATE_HISTORY {
            REVALIDATE_HISTORY.to_owned()
        } else {
            discarded_boundary(kind, id, &cursor, revision)?
        };
        tx.execute(
            "DELETE FROM history WHERE profile=? AND kind=? AND id=?",
            params![profile_key, kind.name(), id],
        )?;
        tx.execute(
            "INSERT INTO history(profile,kind,id,revision,cursor,previous_cursor) VALUES (?,?,?,?,?,?)",
            params![profile_key, kind.name(), id, revision, cursor, previous],
        )?;
    }
    Ok(())
}

fn validate_tail(id: &str, cursor: &str, items: &[Message], minimum: i64) -> Result<i64, Error> {
    let end = sequence_cursor(cursor, id).ok_or(Error::InvalidResponse)?;
    if end < minimum || items.last().is_some_and(|item| item.meta.sequence != end) {
        return Err(Error::InvalidResponse);
    }
    Ok(end)
}

fn check_previous(id: &str, cursor: &str, floor: i64, upper: i64) -> Result<(), Error> {
    if !cursor.is_empty()
        && !sequence_cursor(cursor, id)
            .is_some_and(|position| position > floor && position <= upper)
    {
        return Err(Error::InvalidResponse);
    }
    Ok(())
}

fn save_history(
    tx: &Transaction<'_>,
    profile: &Profile,
    room: &Room,
    batch: &Batch,
) -> Result<(), Error> {
    let id = &room.meta.id;
    let kind = room.kind.name();
    if room.kind == Kind::Conversations {
        publish_dm_clear(tx, profile, id, batch.revision)?;
    }
    let mut seen = HashSet::new();
    let mut last = floor(room.kind, batch.revision);
    if let Some(first) = batch.messages.first() {
        let conversation = &first.meta.conversation_id;
        for message in &batch.messages {
            if message.meta.conversation_id != *conversation
                || message.meta.sequence <= last
                || !seen.insert(&message.meta.message_id)
            {
                return Err(Error::InvalidResponse);
            }
            last = message.meta.sequence;
        }
        if room.conversation().is_empty() {
            let known: Option<String> = tx
                .query_row(
                    "SELECT json_extract(CAST(body AS TEXT),'$.conversation_id') FROM messages
                 WHERE profile=? AND kind=? AND room=? ORDER BY sequence DESC LIMIT 1",
                    params![profile.key, kind, id],
                    |row| row.get(0),
                )
                .optional()?;
            if known.as_ref().is_some_and(|known| known != conversation) {
                return Err(Error::InvalidResponse);
            }
        }
    }

    tx.execute(
        "DELETE FROM history WHERE profile=? AND kind=? AND id=? AND revision<>?",
        params![profile.key, kind, id, batch.revision],
    )?;
    tx.execute(
        "INSERT INTO history(profile,kind,id,revision,cursor,previous_cursor) VALUES (?,?,?,?,?,?)
         ON CONFLICT(profile,kind,id) DO UPDATE SET cursor=excluded.cursor,previous_cursor=excluded.previous_cursor",
        params![profile.key, kind, id, batch.revision, batch.cursor, batch.previous],
    )?;
    let mut insert = tx.prepare(
        "INSERT INTO messages(profile,kind,room,sequence,id,body) VALUES (?,?,?,?,?,?)
         ON CONFLICT(profile,kind,room,sequence) DO UPDATE SET id=excluded.id,body=excluded.body",
    )?;
    for message in &batch.messages {
        insert.execute(params![
            profile.key,
            kind,
            id,
            message.meta.sequence,
            message.meta.message_id,
            message.body.to_string().into_bytes()
        ])?;
    }
    Ok(())
}
