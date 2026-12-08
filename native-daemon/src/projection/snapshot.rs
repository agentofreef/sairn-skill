use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};

use super::sync::Metadata;
use super::{
    Actor, Error, Failure, Kind, Profile, Projection, decode_cursor, encode_cursor,
    sequence_cursor, valid_id, verify_profile,
};

impl Projection {
    pub(crate) fn snapshot(
        &self,
        profile: &Profile,
        path: &str,
        query: Option<&str>,
    ) -> Result<Value, Failure> {
        verify_profile(profile)?;
        let state = self.state()?;
        if let Some(work) = state.profiles.get(&profile.key) {
            if work.credential_denied {
                return Err(Error::Unauthorized.into());
            }
            if work.pending_purge {
                return Err(Error::Denied.into());
            }
        }
        self.transaction(|db| snapshot(db, profile, path, &Query::new(query)))
            .map_err(Into::into)
    }
}

fn snapshot(db: &Connection, profile: &Profile, path: &str, query: &Query) -> Result<Value, Error> {
    let (grant, identity, preparations, denied, generation) = db.query_row(
        "SELECT credential_grant,identity,preparations,denied,projection_generation FROM profiles WHERE key=?",
        [&profile.key],
        |row| Ok((row.get::<_, Vec<u8>>(0)?, row.get::<_, Vec<u8>>(1)?, row.get::<_, Option<Vec<u8>>>(2)?,
            row.get::<_, bool>(3)?, row.get::<_, String>(4)?)),
    ).optional()?.ok_or(Error::Miss)?;
    if denied {
        return Err(Error::Unauthorized);
    }
    let actor = serde_json::from_slice::<Actor>(&grant)
        .ok()
        .and_then(|actor| actor.normalize(profile))
        .ok_or(Error::Unauthorized)?;
    actor.check_revoked(db, profile)?;
    let limit = query
        .get("limit")
        .parse::<i64>()
        .unwrap_or(50)
        .clamp(1, 100) as usize;
    match path {
        "/v1/agent/status" => return parse(&identity),
        "/v1/me" if actor.human() => return parse(&identity),
        "/v1/conversations/reply-preparations" if actor.human() => {
            return parse(&preparations.ok_or(Error::Miss)?);
        }
        "/local/v1/unread" if actor.human() => {
            collection_ready(db, profile, Kind::Topics)?;
            collection_ready(db, profile, Kind::Conversations)?;
            let count: f64 = db.query_row(
                "SELECT TOTAL(json_extract(CAST(body AS TEXT),'$.unread_count'))
                 FROM catalog WHERE profile=? AND kind IN ('topics','conversations')
                 AND body IS NOT NULL AND json_type(CAST(body AS TEXT),'$.unread_count')='integer'
                 AND json_extract(CAST(body AS TEXT),'$.unread_count')>0",
                [&profile.key],
                |row| row.get(0),
            )?;
            let count = count as u32;
            return Ok(json!({"unread": count > 0, "unread_count": count}));
        }
        "/v1/me" | "/v1/conversations/reply-preparations" | "/local/v1/unread" => {
            return Err(Error::Denied);
        }
        "/v1/mobile/changes" => {
            let kind = Kind::parse(query.get("kind"))
                .filter(|kind| *kind != Kind::Grants)
                .ok_or(Error::Denied)?;
            if !actor.human() || !query.get("topic").is_empty() {
                return Err(Error::Denied);
            }
            return changes(db, profile, kind, &generation, query.get("cursor"), limit);
        }
        _ => {}
    }
    if let Some(kind) = Kind::ALL.into_iter().find(|kind| path == kind.route()) {
        if !actor.can_list(kind) {
            return Err(Error::Denied);
        }
        return catalog(db, profile, &actor, kind, query.get("cursor"), limit);
    }
    let mut parts = path.strip_prefix("/v1/").ok_or(Error::Miss)?.split('/');
    let kind = match parts.next() {
        Some("topics") => Kind::Topics,
        Some("dm") => Kind::Conversations,
        _ => return Err(Error::Miss),
    };
    let id = parts
        .next()
        .filter(|id| valid_id(id, kind.prefix()))
        .ok_or(Error::Miss)?;
    let messages = match (parts.next(), parts.next()) {
        (Some("messages"), None) => true,
        (None, None) => false,
        _ => return Err(Error::Miss),
    };
    if (kind == Kind::Conversations && !actor.can_list(kind))
        || (kind == Kind::Topics
            && (actor.topic_id.as_deref().is_some_and(|bound| bound != id)
                || (!messages && !actor.allows("topic.read"))))
    {
        return Err(Error::Denied);
    }
    let body: Option<Vec<u8>> = db
        .query_row(
            "SELECT body FROM catalog WHERE profile=? AND kind=? AND id=?",
            params![profile.key, kind.name(), id],
            |row| row.get(0),
        )
        .optional()?
        .ok_or(Error::Miss)?;
    let body = body.ok_or(Error::Denied)?;
    let metadata: Metadata = serde_json::from_slice(&body).map_err(|_| Error::Cache)?;
    if metadata.id != id || !metadata.visible(kind) {
        return Err(Error::Denied);
    }
    if !messages {
        return parse(&body);
    }
    if !actor.allows("conversation.read") || !query.get("kind").is_empty() {
        return Err(Error::Denied);
    }
    history(db, profile, kind, id, query, limit)
}

struct Query(Vec<(String, String)>);

impl Query {
    fn new(raw: Option<&str>) -> Self {
        let mut url = reqwest::Url::parse("http://localhost/").expect("static query base");
        url.set_query(raw);
        Self(
            url.query_pairs()
                .map(|(key, value)| (key.into_owned(), value.into_owned()))
                .collect(),
        )
    }

    fn get(&self, name: &str) -> &str {
        self.0
            .iter()
            .find_map(|(key, value)| (key == name).then_some(value.as_str()))
            .unwrap_or_default()
    }
}

fn parse(body: &[u8]) -> Result<Value, Error> {
    serde_json::from_slice(body).map_err(|_| Error::Cache)
}

fn collection_ready(db: &Connection, profile: &Profile, kind: Kind) -> Result<(), Error> {
    db.query_row(
        "SELECT 1 FROM collections WHERE profile=? AND kind=?",
        params![profile.key, kind.name()],
        |_| Ok(()),
    )
    .optional()?
    .ok_or(Error::Miss)
}

fn catalog(
    db: &Connection,
    profile: &Profile,
    actor: &Actor,
    kind: Kind,
    cursor: &str,
    limit: usize,
) -> Result<Value, Error> {
    collection_ready(db, profile, kind)?;
    let stream = format!("catalog:{}", kind.name());
    let (rank, id) = if cursor.is_empty() {
        (0, String::new())
    } else {
        decode_cursor(cursor, &stream)
            .filter(|(_, id)| valid_id(id, kind.prefix()))
            .ok_or(Error::BadCursor)?
    };
    let mut select = db.prepare(
        "SELECT rank,id,CASE WHEN removal.revoked_at IS NOT NULL AND json_extract(CAST(body AS TEXT),'$.revoked_at') IS NULL
             THEN CAST(json_set(CAST(body AS TEXT),'$.revoked_at',removal.revoked_at) AS BLOB) ELSE body END
         FROM catalog LEFT JOIN roster_tombstones AS removal
             ON kind='grants' AND removal.api_base=?1 AND removal.owner_id=?2 AND removal.connection_id=catalog.id
         WHERE profile=?3 AND kind=?4 AND body IS NOT NULL AND coalesce(removal.detached,0)=0
             AND (?5='' OR (rank,id)<(?6,?5)) ORDER BY rank DESC,id DESC LIMIT ?7",
    )?;
    let mut rows = select.query(params![
        profile.base,
        actor.id,
        profile.key,
        kind.name(),
        id,
        rank,
        limit as i64 + 1
    ])?;
    let mut items = Vec::new();
    let mut last = (rank, id);
    while let Some(row) = rows.next()? {
        if items.len() == limit {
            return Ok(
                json!({"items": items, "has_more": true, "next_cursor": encode_cursor(&stream, last.0, &last.1)}),
            );
        }
        last = (row.get(0)?, row.get(1)?);
        items.push(parse(row.get_ref(2)?.as_blob().map_err(|_| Error::Cache)?)?);
    }
    Ok(json!({"items": items, "has_more": false}))
}

fn changes(
    db: &Connection,
    profile: &Profile,
    kind: Kind,
    generation: &str,
    cursor: &str,
    limit: usize,
) -> Result<Value, Error> {
    let stream = format!(
        "changes:{}:{}:{generation}",
        kind.name(),
        &profile.key[..16]
    );
    let mut since = if cursor.is_empty() {
        0
    } else {
        sequence_cursor(cursor, &stream).ok_or(Error::ExpiredCursor)?
    };
    collection_ready(db, profile, kind)?;
    let high: i64 = db.query_row(
        "SELECT COALESCE(MAX(revision),0) FROM catalog WHERE profile=? AND kind=?",
        params![profile.key, kind.name()],
        |row| row.get(0),
    )?;
    if since > high {
        return Err(Error::ExpiredCursor);
    }
    let mut items = Vec::new();
    if !cursor.is_empty() {
        let mut select = db.prepare("SELECT revision,id,body FROM catalog WHERE profile=? AND kind=? AND revision>? ORDER BY revision LIMIT ?")?;
        let mut rows = select.query(params![profile.key, kind.name(), since, limit as i64 + 1])?;
        while let Some(row) = rows.next()? {
            if items.len() == limit {
                return Ok(
                    json!({"items": items, "cursor": encode_cursor(&stream, since, ""), "has_more": true}),
                );
            }
            since = row.get(0)?;
            let id: String = row.get(1)?;
            let value = row
                .get::<_, Option<Vec<u8>>>(2)?
                .map_or(Ok(Value::Null), |body| parse(&body))?;
            items.push(json!({"id": id, "value": value}));
        }
    }
    Ok(json!({"items": items, "cursor": encode_cursor(&stream, high, ""), "has_more": false}))
}

fn history(
    db: &Connection,
    profile: &Profile,
    kind: Kind,
    id: &str,
    query: &Query,
    limit: usize,
) -> Result<Value, Error> {
    let (revision, checkpoint, previous): (i64, String, String) = db.query_row(
        "SELECT revision,cursor,previous_cursor FROM history WHERE profile=? AND kind=? AND id=?",
        params![profile.key, kind.name(), id], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
    ).optional()?.ok_or(Error::Miss)?;
    let after = query.get("cursor");
    let before = query.get("before");
    let (boundary, predicate, order) = match (after.is_empty(), before.is_empty()) {
        (false, true) => (
            sequence_cursor(after, id).ok_or(Error::BadCursor)?,
            " AND sequence>?5",
            "ASC",
        ),
        (true, false) => (
            sequence_cursor(before, id)
                .filter(|position| *position > 0)
                .ok_or(Error::BadCursor)?,
            " AND sequence<?5",
            "DESC",
        ),
        (true, true) => (0, "", "DESC"),
        (false, false) => return Err(Error::BadCursor),
    };
    let floor = if kind == Kind::Conversations {
        revision
    } else {
        0
    };
    let mut select = db.prepare(&format!(
        "SELECT sequence,body FROM messages WHERE profile=?1 AND kind=?2 AND room=?3 AND sequence>?4{predicate}
         ORDER BY sequence {order} LIMIT ?6",
    ))?;
    let mut rows = select.query(params![
        profile.key,
        kind.name(),
        id,
        floor,
        boundary,
        limit as i64 + 1
    ])?;
    let mut items = Vec::new();
    let mut oldest = i64::MAX;
    let mut newest = if after.is_empty() {
        floor
    } else {
        floor.max(boundary)
    };
    let mut more = false;
    while let Some(row) = rows.next()? {
        if items.len() == limit {
            more = true;
            break;
        }
        let sequence: i64 = row.get(0)?;
        oldest = oldest.min(sequence);
        newest = newest.max(sequence);
        items.push(parse(row.get_ref(1)?.as_blob().map_err(|_| Error::Cache)?)?);
    }
    if after.is_empty() {
        items.reverse();
    }
    let has_more = !after.is_empty() && more;
    let sync_cursor = if !has_more
        && before.is_empty()
        && sequence_cursor(&checkpoint, id).is_some_and(|tail| tail >= newest)
    {
        checkpoint
    } else {
        encode_cursor(id, newest, "")
    };
    let previous_cursor = if after.is_empty()
        && sequence_cursor(&previous, id).is_some_and(|position| {
            position > floor
                && (before.is_empty() || position < boundary)
                && (!more || position >= oldest)
        }) {
        Some(previous)
    } else if after.is_empty() && more {
        Some(encode_cursor(id, oldest, ""))
    } else {
        None
    };
    let mut result = json!({"items": items, "sync_cursor": sync_cursor, "has_more": has_more, "has_previous": previous_cursor.is_some()});
    if has_more {
        result["next_cursor"] = result["sync_cursor"].clone();
    }
    if let Some(cursor) = previous_cursor {
        result["previous_cursor"] = json!(cursor);
    }
    if revision != 0 {
        let key = if kind == Kind::Topics {
            "message_deletion_revision"
        } else {
            "cleared_through_sequence"
        };
        result[key] = json!(revision);
    }
    Ok(result)
}
