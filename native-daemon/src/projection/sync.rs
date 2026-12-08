use std::collections::{BTreeMap, HashSet};
use std::time::Duration;

use axum::http::{HeaderMap, StatusCode};
use chrono::{DateTime, Utc};
use rusqlite::{Connection, OptionalExtension, Transaction, params};
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::{Value, json};

use super::history;
use super::{
    Actor, Error, Failure, Kind, PAGE_SIZE, Profile, Projection, ZERO_TIME, valid_id,
    verify_profile,
};

const MAX_JSON: usize = 64 << 20;
pub(super) const RECENT: &str = "/v1/messages/recent";

impl Projection {
    pub(crate) async fn synchronize(&self, profile: &Profile) -> Result<Value, Failure> {
        verify_profile(profile)?;
        let (turn, queued_epoch) = {
            let mut state = self.state()?;
            let work = state.profiles.entry(profile.key.clone()).or_default();
            (work.turn.clone(), work.epoch)
        };
        let _turn = turn.lock().await;
        let epoch = {
            let mut state = self.state()?;
            let work = state.profiles.get_mut(&profile.key).ok_or(Error::Stale)?;
            if work.epoch != queued_epoch {
                return Err(Error::Stale.into());
            }
            if work.pending_purge {
                self.purge(&profile.key, work, None, false)?;
            }
            if self.is_credential_denied(&profile.key, Some(work))? {
                return Err(Error::Unauthorized.into());
            }
            work.room_epochs.clear();
            work.epoch
        };
        let result = self.refresh(profile, epoch).await;
        if result.as_ref().is_err_and(Error::auth_lost) {
            match self.invalidate_at(profile, None, None) {
                Ok(()) | Err(Error::Cache) => {}
                Err(error) => return Err(error.into()),
            }
        }
        result.map_err(Into::into)
    }

    async fn refresh(&self, profile: &Profile, epoch: u64) -> Result<Value, Error> {
        let identity: Value = self.remote_json(profile, "/v1/agent/status", &[]).await?;
        let actor = identity
            .get("actor")
            .and_then(|value| Actor::deserialize(value).ok())
            .and_then(|actor| actor.normalize(profile))
            .ok_or(Error::InvalidResponse)?;
        let sync = Sync {
            projection: self,
            profile,
            actor,
            epoch,
        };
        let started = sync.apply(|tx| {
            let prior = tx.query_row(
                "SELECT credential_grant,bootstrapped,denied FROM profiles WHERE key=?", [&profile.key],
                |row| Ok((row.get::<_, Vec<u8>>(0)?, row.get::<_, i64>(1)?, row.get::<_, bool>(2)?)),
            ).optional()?;
            let identity = identity.to_string().into_bytes();
            if let Some((grant, started, false)) = prior
                && serde_json::from_slice::<Actor>(&grant).ok().and_then(|actor| actor.normalize(profile)).as_ref() == Some(&sync.actor)
            {
                tx.execute("UPDATE profiles SET identity=? WHERE key=?", params![identity, profile.key])?;
                return Ok(started);
            }
            tx.execute("DELETE FROM profiles WHERE key=?", [&profile.key])?;
            let grant = serde_json::to_vec(&sync.actor).map_err(|_| Error::Cache)?;
            tx.execute(
                "INSERT INTO profiles(key,credential_grant,identity,projection_generation) VALUES (?,?,?,lower(hex(randomblob(16))))",
                params![profile.key, grant, identity],
            )?;
            Ok(0)
        })?;
        if !sync.actor.allows("conversation.read") {
            return Err(Error::Denied);
        }

        let mut removed = 0;
        for kind in Kind::ALL {
            if sync.actor.can_list(kind) || (kind == Kind::Topics && sync.actor.topic_id.is_some())
            {
                removed += sync.directory(kind).await?;
            }
        }
        if !sync.actor.human()
            && sync.actor.topic_id.is_none()
            && !sync.actor.can_list(Kind::Topics)
        {
            removed += sync.agent_topics().await?;
        }
        if sync.actor.human() {
            match sync
                .get::<Value>("/v1/conversations/reply-preparations", &[])
                .await
            {
                Ok(body) if body.get("items").is_some_and(Value::is_array) => sync.apply(|tx| {
                    tx.execute(
                        "UPDATE profiles SET preparations=? WHERE key=?",
                        params![body.to_string().into_bytes(), profile.key],
                    )?;
                    Ok(())
                })?,
                Err(error) if error.status(StatusCode::UNAUTHORIZED) => return Err(error),
                _ => {}
            }
        }

        let rooms = sync.rooms()?;
        let topics = rooms
            .iter()
            .filter(|room| room.kind == Kind::Topics)
            .count();
        let fetched = if started == 0 {
            sync.bootstrap(&rooms).await?
        } else {
            let started = DateTime::from_timestamp_micros(started).ok_or(Error::Cache)?;
            let mut failure = None;
            let mut fetched = 0;
            for room in &rooms {
                match sync.room_history(room, started).await {
                    Ok(count) => fetched += count,
                    Err(error)
                        if error.auth_lost() || matches!(error, Error::Stale | Error::Cache) =>
                    {
                        return Err(error);
                    }
                    Err(error) => {
                        failure.get_or_insert(error);
                    }
                }
            }
            if let Some(error) = failure {
                return Err(error);
            }
            fetched
        };
        sync.read(|_| {
            Ok(json!({
                "actor": sync.actor,
                "conversations": rooms.len() - topics,
                "topics": topics,
                "messages_fetched": fetched,
                "removed_threads": removed,
                "synced_at": Utc::now(),
            }))
        })
    }

    async fn remote_json<T: DeserializeOwned>(
        &self,
        profile: &Profile,
        path: &str,
        query: &[(&str, &str)],
    ) -> Result<T, Error> {
        let request = self
            .remote
            .get(format!("{}{path}", profile.base))
            .query(query)
            .bearer_auth(&profile.token)
            .header("x-agent-social-expect-actor", profile.actor)
            .header("accept", "application/json")
            .timeout(Duration::from_secs(12))
            .build()
            .map_err(|_| Error::Network)?;
        let url = request.url().clone();
        let mut response = self
            .remote
            .execute(request)
            .await
            .map_err(|_| Error::Network)?;
        if response.url() != &url {
            return Err(Error::InvalidResponse);
        }
        if response.status() != StatusCode::OK {
            return Err(Error::Rejected(
                response.status(),
                single_header(response.headers(), "x-agent-social-error-code").map(str::to_owned),
            ));
        }
        if single_header(response.headers(), "x-agent-social-actor") != Some(profile.actor)
            || response
                .content_length()
                .is_some_and(|size| size > MAX_JSON as u64)
        {
            return Err(Error::InvalidResponse);
        }
        let mut body = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(|_| Error::InvalidResponse)? {
            if chunk.len() > MAX_JSON - body.len() {
                return Err(Error::InvalidResponse);
            }
            body.extend_from_slice(&chunk);
        }
        serde_json::from_slice(&body).map_err(|_| Error::InvalidResponse)
    }
}

fn single_header<'headers>(headers: &'headers HeaderMap, name: &str) -> Option<&'headers str> {
    let mut values = headers.get_all(name).iter();
    let value = values.next()?.to_str().ok()?;
    values.next().is_none().then_some(value)
}

pub(super) struct Sync<'work> {
    projection: &'work Projection,
    pub(super) profile: &'work Profile,
    actor: Actor,
    epoch: u64,
}

impl Sync<'_> {
    pub(super) async fn get<T: DeserializeOwned>(
        &self,
        path: &str,
        query: &[(&str, &str)],
    ) -> Result<T, Error> {
        self.check(self.projection.state()?.profiles.get(&self.profile.key))?;
        self.projection.remote_json(self.profile, path, query).await
    }

    fn check(&self, work: Option<&super::ProfileState>) -> Result<(), Error> {
        if work.is_some_and(|work| work.epoch == self.epoch && !work.pending_purge) {
            Ok(())
        } else {
            Err(Error::Stale)
        }
    }

    fn read<T>(&self, read: impl FnOnce(&Connection) -> Result<T, Error>) -> Result<T, Error> {
        let state = self.projection.state()?;
        self.check(state.profiles.get(&self.profile.key))?;
        let db = self.projection.database()?;
        self.actor.check_revoked(&db, self.profile)?;
        read(&db)
    }

    pub(super) fn apply<T>(
        &self,
        change: impl FnOnce(&Transaction<'_>) -> Result<T, Error>,
    ) -> Result<T, Error> {
        let mut state = self.projection.state()?;
        let work = state.profiles.get_mut(&self.profile.key);
        self.check(work.as_deref())?;
        let result = self.projection.transaction(|tx| {
            self.actor.check_revoked(tx, self.profile)?;
            change(tx)
        });
        if matches!(result, Err(Error::Cache))
            && let Some(work) = work
        {
            work.pending_purge = true;
        }
        result
    }

    pub(super) fn history_error(&self, kind: Kind, id: &str, error: Error) -> Error {
        if !error.room_denied() {
            return error;
        }
        match self
            .projection
            .invalidate_at(self.profile, Some(self.epoch), Some((kind, id)))
        {
            Ok(()) => Error::Stale,
            Err(purge) => purge,
        }
    }

    async fn directory(&self, kind: Kind) -> Result<usize, Error> {
        if kind == Kind::Topics
            && let Some(id) = self.actor.topic_id.as_deref()
        {
            return self.bound_topic(id).await;
        }
        let changes = self.actor.human() && kind != Kind::Grants;
        if changes {
            let mut cursor: String = self.read(|db| {
                Ok(db
                    .query_row(
                        "SELECT cursor FROM collections WHERE profile=? AND kind=?",
                        params![self.profile.key, kind.name()],
                        |row| row.get(0),
                    )
                    .optional()?
                    .unwrap_or_default())
            })?;
            let mut removed = 0;
            let mut seen = HashSet::new();
            while !cursor.is_empty() {
                seen.insert(cursor.clone());
                let page = match self.changes(kind, &cursor).await {
                    Ok(page) => page,
                    Err(error)
                        if error.rejected(StatusCode::GONE, "mobile_sync_expired")
                            || error.status(StatusCode::NOT_FOUND) =>
                    {
                        break;
                    }
                    Err(error) => return Err(error),
                };
                if page.cursor != cursor && seen.contains(&page.cursor) {
                    return Err(Error::InvalidResponse);
                }
                let items = page
                    .items
                    .into_iter()
                    .map(|item| CatalogItem::new(kind, item.id, item.value))
                    .collect::<Result<Vec<_>, _>>()?;
                removed += self.apply(|tx| {
                    let mut removed = 0;
                    for item in items {
                        removed += usize::from(put_catalog(tx, self.profile, kind, item)?);
                    }
                    save_collection(tx, self.profile, kind, &page.cursor)?;
                    Ok(removed)
                })?;
                if !page.has_more {
                    return Ok(removed);
                }
                cursor = page.cursor;
            }
            let watermark = match self.changes(kind, "").await {
                Ok(page) => page.cursor,
                Err(error) if error.status(StatusCode::NOT_FOUND) => String::new(),
                Err(error) => return Err(error),
            };
            let items = self.baseline(kind).await?;
            return Ok(removed + self.replace_directory(kind, &watermark, items)?);
        }
        let items = self.baseline(kind).await?;
        self.replace_directory(kind, "", items)
    }

    async fn bound_topic(&self, id: &str) -> Result<usize, Error> {
        let path = format!("/v1/topics/{id}");
        let body = if self.actor.allows("topic.read") {
            let detail = match self.get::<Value>(&path, &[]).await {
                Err(error) if error.rejected(StatusCode::FORBIDDEN, "forbidden") => {
                    match self
                        .get::<Value>(
                            &format!("{path}/messages"),
                            &[("latest", "true"), ("limit", "1")],
                        )
                        .await
                    {
                        Ok(_) => return Ok(0),
                        Err(error) => Err(error),
                    }
                }
                other => other,
            };
            match detail {
                Ok(body) if body.get("participant").is_some_and(Value::is_boolean) => body,
                Ok(_) => return Err(Error::InvalidResponse),
                Err(error) if error.room_denied() => {
                    let denied = self.read(|db| Ok(db.query_row(
                        "SELECT EXISTS(SELECT 1 FROM catalog WHERE profile=?1 AND kind='topics' AND id=?2 AND body IS NULL
                         AND NOT EXISTS (SELECT 1 FROM history WHERE profile=?1 AND kind='topics' AND id=?2))",
                        params![self.profile.key, id], |row| row.get::<_, bool>(0),
                    )?));
                    match denied {
                        Ok(true) => return Ok(0),
                        Ok(false) | Err(Error::Stale) => {}
                        Err(error) => return Err(error),
                    }
                    return Err(self.history_error(Kind::Topics, id, error));
                }
                Err(error) => return Err(error),
            }
        } else {
            json!({"id": id, "participant": true})
        };
        let item = CatalogItem::new(Kind::Topics, id.to_owned(), body)?;
        self.replace_directory(Kind::Topics, "", [(id.to_owned(), item)].into())
    }

    async fn agent_topics(&self) -> Result<usize, Error> {
        let envelope: history::Recent =
            match self.get(RECENT, &[("checkpoints_only", "true")]).await {
                Ok(envelope) => envelope,
                Err(error)
                    if error.status(StatusCode::FORBIDDEN)
                        || error.status(StatusCode::NOT_FOUND) =>
                {
                    return Ok(0);
                }
                Err(error) => return Err(error),
            };
        let mut items = BTreeMap::new();
        for (id, checkpoint) in envelope.checkpoints.ok_or(Error::InvalidResponse)? {
            if valid_id(&id, Kind::Conversations.prefix()) {
                continue;
            }
            checkpoint.validate(&id, Kind::Topics)?;
            let body = json!({"id": id, "conversation_id": checkpoint.conversation_id, "participant": true,
                "last_sequence": checkpoint.last_sequence, "message_deletion_revision": checkpoint.history_revision});
            items.insert(id.clone(), CatalogItem::new(Kind::Topics, id, body)?);
        }
        self.replace_directory(Kind::Topics, "", items)
    }

    async fn changes(&self, kind: Kind, cursor: &str) -> Result<ChangesPage, Error> {
        let limit = PAGE_SIZE.to_string();
        let mut query = vec![("limit", limit.as_str()), ("kind", kind.name())];
        if !cursor.is_empty() {
            query.push(("cursor", cursor));
        }
        let page: ChangesPage = self.get("/v1/mobile/changes", &query).await?;
        if page.items.len() > PAGE_SIZE
            || page.cursor.is_empty()
            || ((cursor.is_empty() || page.cursor == cursor) && !page.items.is_empty())
            || (page.has_more && page.items.is_empty())
        {
            return Err(Error::InvalidResponse);
        }
        Ok(page)
    }

    async fn baseline(&self, kind: Kind) -> Result<BTreeMap<String, CatalogItem>, Error> {
        let mut cursor = String::new();
        let mut seen = HashSet::new();
        let mut items = BTreeMap::new();
        let limit = PAGE_SIZE.to_string();
        loop {
            let mut query = vec![("limit", limit.as_str())];
            if kind == Kind::Topics {
                query.push(("participating", "true"));
            }
            if !cursor.is_empty() {
                query.push(("cursor", cursor.as_str()));
            }
            let page: DirectoryPage = self.get(kind.route(), &query).await?;
            if page.items.len() > PAGE_SIZE
                || (page.has_more
                    && (page.items.is_empty()
                        || page.next_cursor.is_empty()
                        || !seen.insert(page.next_cursor.clone())))
            {
                return Err(Error::InvalidResponse);
            }
            for body in page.items {
                let id = body
                    .get("id")
                    .and_then(Value::as_str)
                    .ok_or(Error::InvalidResponse)?
                    .to_owned();
                let item = CatalogItem::new(kind, id.clone(), body)?;
                if item.body.is_some() {
                    items.insert(id, item);
                }
            }
            if !page.has_more {
                return Ok(items);
            }
            cursor = page.next_cursor;
        }
    }

    fn replace_directory(
        &self,
        kind: Kind,
        cursor: &str,
        items: BTreeMap<String, CatalogItem>,
    ) -> Result<usize, Error> {
        self.apply(|tx| {
            let mut select = tx.prepare(
                "SELECT c.id FROM catalog c WHERE c.profile=? AND c.kind=? AND (c.body IS NOT NULL
                 OR EXISTS(SELECT 1 FROM history h WHERE (h.profile,h.kind,h.id)=(c.profile,c.kind,c.id)))",
            )?;
            let mut removed = 0;
            let missing = select
                .query_map(params![self.profile.key, kind.name()], |row| {
                    row.get::<_, String>(0)
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            for id in missing.into_iter().filter(|id| !items.contains_key(id)) {
                removed += usize::from(put_catalog(
                    tx,
                    self.profile,
                    kind,
                    CatalogItem::removed(id),
                )?);
            }
            for item in items.into_values() {
                removed += usize::from(put_catalog(tx, self.profile, kind, item)?);
            }
            save_collection(tx, self.profile, kind, cursor)?;
            Ok(removed)
        })
    }

    fn rooms(&self) -> Result<Vec<Room>, Error> {
        self.read(|db| {
            let mut select = db.prepare(
                "SELECT c.kind,c.id,c.body,h.cursor,COALESCE(h.previous_cursor,''),COALESCE(h.revision,0)
                 FROM catalog c LEFT JOIN history h ON (h.profile,h.kind,h.id)=(c.profile,c.kind,c.id)
                 WHERE c.profile=? AND c.kind IN ('topics','conversations') AND c.body IS NOT NULL
                 ORDER BY c.rank DESC,c.id DESC",
            )?;
            let mut rows = select.query([&self.profile.key])?;
            let mut rooms = Vec::new();
            while let Some(row) = rows.next()? {
                let kind_name: String = row.get(0)?;
                let kind = Kind::parse(&kind_name).ok_or(Error::Cache)?;
                let id: String = row.get(1)?;
                let meta: Metadata = serde_json::from_slice(&row.get::<_, Vec<u8>>(2)?).map_err(|_| Error::Cache)?;
                if !meta.visible(kind) || meta.id != id || !valid_id(&id, kind.prefix()) {
                    return Err(Error::Cache);
                }
                if kind == Kind::Topics && self.actor.topic_id.as_ref().is_some_and(|bound| bound != &id)
                    || kind == Kind::Conversations && !self.actor.can_list(kind)
                {
                    continue;
                }
                let revision = meta.revision(kind).max(row.get(5)?);
                rooms.push(Room { kind, meta, revision, cursor: row.get(3)?, previous: row.get(4)? });
            }
            Ok(rooms)
        })
    }
}

#[derive(Deserialize)]
struct DirectoryPage {
    items: Vec<Value>,
    has_more: bool,
    #[serde(default)]
    next_cursor: String,
}

#[derive(Deserialize)]
struct ChangesPage {
    items: Vec<RemoteItem>,
    cursor: String,
    #[serde(default)]
    has_more: bool,
}

#[derive(Deserialize)]
struct RemoteItem {
    id: String,
    value: Value,
}

#[derive(Default, Deserialize)]
#[serde(default)]
pub(super) struct Metadata {
    pub(super) id: String,
    conversation_id: String,
    participant: bool,
    participation_state: String,
    pub(super) last_message_at: Option<DateTime<Utc>>,
    updated_at: Option<DateTime<Utc>>,
    pub(super) last_sequence: Option<i64>,
    message_deletion_revision: i64,
    cleared_through_sequence: i64,
}

impl Metadata {
    pub(super) fn visible(&self, kind: Kind) -> bool {
        kind != Kind::Topics
            || (self.participant && matches!(self.participation_state.as_str(), "" | "active"))
    }

    fn revision(&self, kind: Kind) -> i64 {
        if kind == Kind::Topics {
            self.message_deletion_revision
        } else {
            self.cleared_through_sequence
        }
    }
}

struct CatalogItem {
    id: String,
    body: Option<Value>,
    meta: Metadata,
}

impl CatalogItem {
    fn removed(id: String) -> Self {
        Self {
            id,
            body: None,
            meta: Metadata::default(),
        }
    }

    fn new(kind: Kind, id: String, body: Value) -> Result<Self, Error> {
        if !valid_id(&id, kind.prefix()) {
            return Err(Error::InvalidResponse);
        }
        if body.is_null() {
            return Ok(Self::removed(id));
        }
        let meta = Metadata::deserialize(&body).map_err(|_| Error::InvalidResponse)?;
        if meta.id != id
            || meta.last_sequence.is_some_and(|sequence| sequence < 0)
            || meta.message_deletion_revision < 0
            || meta.cleared_through_sequence < 0
            || (kind == Kind::Topics
                && !meta.conversation_id.is_empty()
                && !valid_id(&meta.conversation_id, "conv_"))
        {
            return Err(Error::InvalidResponse);
        }
        let body = meta.visible(kind).then_some(body);
        Ok(Self { id, body, meta })
    }
}

fn put_catalog(
    tx: &Transaction<'_>,
    profile: &Profile,
    kind: Kind,
    mut item: CatalogItem,
) -> Result<bool, Error> {
    let rank = item
        .meta
        .last_message_at
        .max(item.meta.updated_at)
        .map_or(ZERO_TIME, |time| time.timestamp_micros());
    let mut revision = item.meta.revision(kind);
    if kind == Kind::Conversations
        && let Some(body) = &mut item.body
    {
        let known_floor: i64 = tx.query_row(
            "SELECT MAX(
                COALESCE((SELECT revision FROM history WHERE profile=?1 AND kind='conversations' AND id=?2),0),
                COALESCE((SELECT json_extract(CAST(body AS TEXT),'$.cleared_through_sequence') FROM catalog
                    WHERE profile=?1 AND kind='conversations' AND id=?2),0))",
            params![profile.key, item.id],
            |row| row.get(0),
        )?;
        revision = revision.max(known_floor);
        apply_dm_clear(body, revision);
    }
    let body = item.body.map(|body| body.to_string().into_bytes());
    let changed = write_catalog(tx, profile, kind, &item.id, rank, body.as_deref())?;
    if !kind.is_room() {
        return Ok(false);
    }
    if body.is_none() {
        tx.execute(
            "DELETE FROM history WHERE profile=? AND kind=? AND id=?",
            params![profile.key, kind.name(), item.id],
        )?;
    } else {
        history::discard_payloads(tx, &profile.key, kind, &item.id, Some(revision))?;
    }
    if changed != 0 && body.is_none() {
        tx.execute(
            "UPDATE profiles SET preparations=NULL WHERE key=?",
            [&profile.key],
        )?;
    }
    Ok(changed != 0 && body.is_none())
}

fn write_catalog(
    tx: &Transaction<'_>,
    profile: &Profile,
    kind: Kind,
    id: &str,
    rank: i64,
    body: Option<&[u8]>,
) -> rusqlite::Result<usize> {
    tx.execute(
        "INSERT OR REPLACE INTO catalog(profile,kind,id,rank,body)
         SELECT ?1,?2,?3,?4,?5 WHERE NOT EXISTS (SELECT 1 FROM catalog WHERE profile=?1 AND kind=?2 AND id=?3 AND body IS ?5)",
        params![profile.key, kind.name(), id, rank, body],
    )
}

fn apply_dm_clear(body: &mut Value, floor: i64) {
    if floor == 0 {
        return;
    }
    body["cleared_through_sequence"] = json!(floor);
    if !body
        .get("last_sequence")
        .and_then(Value::as_i64)
        .is_some_and(|last| last > floor)
    {
        body["last_message"] = Value::Null;
        body["unread_count"] = json!(0);
    }
}

pub(super) fn publish_dm_clear(
    tx: &Transaction<'_>,
    profile: &Profile,
    id: &str,
    floor: i64,
) -> Result<(), Error> {
    if floor == 0 {
        return Ok(());
    }
    let prior: Option<(i64, Vec<u8>)> = tx.query_row(
        "SELECT rank,body FROM catalog WHERE profile=? AND kind='conversations' AND id=? AND body IS NOT NULL
         AND COALESCE(json_extract(CAST(body AS TEXT),'$.cleared_through_sequence'),0)<?",
        params![profile.key, id, floor],
        |row| Ok((row.get(0)?, row.get(1)?)),
    ).optional()?;
    if let Some((rank, bytes)) = prior {
        let mut body: Value = serde_json::from_slice(&bytes).map_err(|_| Error::Cache)?;
        apply_dm_clear(&mut body, floor);
        write_catalog(
            tx,
            profile,
            Kind::Conversations,
            id,
            rank,
            Some(body.to_string().as_bytes()),
        )?;
    }
    Ok(())
}

fn save_collection(
    tx: &Transaction<'_>,
    profile: &Profile,
    kind: Kind,
    cursor: &str,
) -> rusqlite::Result<usize> {
    tx.execute("INSERT INTO collections(profile,kind,cursor) VALUES (?,?,?) ON CONFLICT(profile,kind) DO UPDATE SET cursor=excluded.cursor",
        params![profile.key, kind.name(), cursor])
}

pub(super) struct Room {
    pub(super) kind: Kind,
    pub(super) meta: Metadata,
    pub(super) revision: i64,
    pub(super) cursor: Option<String>,
    pub(super) previous: String,
}

impl Room {
    pub(super) fn conversation(&self) -> &str {
        if self.kind == Kind::Conversations {
            &self.meta.id
        } else {
            &self.meta.conversation_id
        }
    }
}
