use std::future::Future;
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

use axum::body::Body;
use axum::http::{Method, Request, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::{Json, Router};
use chrono::{DateTime, TimeDelta, Utc};
use rusqlite::{Connection, params};
use serde_json::{Value, json};
use tokio::sync::Notify;

use super::{Digest, Failure, Profile, Projection, Sha256, encode_cursor};

mod authorization;
mod history_revisions;

const USER: &str = "usr_00000000000000000000000000000001";
const AGENT: &str = "agtc_00000000000000000000000000000001";
const TOPIC: &str = "topic_00000000000000000000000000000001";
const TOPIC_CONVERSATION: &str = "conv_00000000000000000000000000000001";
const DM: &str = "conv_00000000000000000000000000000002";
const OTHER_DM: &str = "conv_00000000000000000000000000000003";
const REVOKED_AT: &str = "2026-12-01T00:00:00Z";

fn profile(base: &str, actor: &'static str, token: &str) -> Profile {
    Profile {
        base: base.to_owned(),
        token: token.to_owned(),
        actor,
        key: format!("{:x}", Sha256::digest(format!("{base}\0{token}"))),
    }
}

fn token(actor: &str) -> &'static str {
    if actor == "human" {
        "as_h_AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA"
    } else {
        "as_a_AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA"
    }
}

fn client() -> reqwest::Client {
    reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .no_proxy()
        .build()
        .unwrap()
}

struct Upstream {
    profile: Profile,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for Upstream {
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn upstream<Handler, Output>(actor: &'static str, handler: Handler) -> Upstream
where
    Handler: Fn(Uri) -> Output + Clone + Send + Sync + 'static,
    Output: Future<Output = Response> + Send + 'static,
{
    let app = Router::new().fallback(move |request: Request<Body>| {
        assert_eq!(request.method(), Method::GET);
        assert_eq!(request.headers()["x-agent-social-expect-actor"], actor);
        assert_eq!(
            request.headers()["authorization"].to_str().unwrap(),
            format!("Bearer {}", token(actor))
        );
        handler(request.uri().clone())
    });
    let bind = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let profile = profile(
        &format!("http://{}", bind.local_addr().unwrap()),
        actor,
        token(actor),
    );
    let task = tokio::spawn(async move { axum::serve(bind, app).await.unwrap() });
    Upstream { profile, task }
}

fn ok(actor: &'static str, body: Value) -> Response {
    ([("x-agent-social-actor", actor)], Json(body)).into_response()
}

fn rejected(status: StatusCode, code: &'static str) -> Response {
    (status, [("x-agent-social-error-code", code)]).into_response()
}

fn open_memory() -> Projection {
    Projection::open(Connection::open_in_memory().unwrap(), client()).unwrap()
}

fn assert_failure(result: Result<impl Sized, Failure>, status: StatusCode, code: &str) {
    let failure = result.err().expect("expected a failure");
    assert_eq!((failure.status, failure.code), (status, code));
}

fn seed(projection: &Projection, profile: &Profile) {
    let id = if profile.actor == "human" {
        USER
    } else {
        AGENT
    };
    let grant = format!(r#"{{"type":"{}","id":"{id}"}}"#, profile.actor);
    let identity = format!(r#"{{"actor":{grant}}}"#);
    projection.db.lock().unwrap().execute(
        "INSERT INTO profiles(key,credential_grant,identity,projection_generation) VALUES (?,?,?,'legacy_generation')",
        params![profile.key, grant.as_bytes(), identity.as_bytes()],
    ).unwrap();
}

#[test]
fn unread_is_unavailable_on_a_cold_cache() {
    let projection = open_memory();
    let human = profile("https://example.test", "human", token("human"));
    let unread = || projection.snapshot(&human, "/local/v1/unread", None);
    assert_failure(unread(), StatusCode::NOT_FOUND, "cache_miss");
    seed(&projection, &human);
    assert_failure(unread(), StatusCode::NOT_FOUND, "cache_miss");
}

#[test]
fn unread_is_unavailable_when_only_one_collection_is_ready() {
    let human = profile("https://example.test", "human", token("human"));
    for (kind, id) in [("topics", TOPIC), ("conversations", DM)] {
        let projection = open_memory();
        seed(&projection, &human);
        {
            let db = projection.db.lock().unwrap();
            db.execute(
                "INSERT INTO collections(profile,kind,cursor) VALUES (?,?,'')",
                params![human.key, kind],
            )
            .unwrap();
            db.execute(
                "INSERT INTO catalog(profile,kind,id,rank,body) VALUES (?,?,?,0,?)",
                params![human.key, kind, id, r#"{"unread_count":2}"#.as_bytes()],
            )
            .unwrap();
        }
        assert_failure(
            projection.snapshot(&human, "/local/v1/unread", None),
            StatusCode::NOT_FOUND,
            "cache_miss",
        );
    }
}

#[test]
fn unread_counts_only_the_authorized_humans_topics_and_dms() {
    let projection = open_memory();
    let human = profile("https://example.test", "human", token("human"));
    let other = profile("https://other.test", "human", token("human"));
    let agent = profile("https://example.test", "agent", token("agent"));
    for profile in [&human, &other, &agent] {
        seed(&projection, profile);
    }
    projection.db.lock().unwrap().execute(
        "INSERT INTO collections(profile,kind,cursor) VALUES (?1,'topics',''),(?1,'conversations','')",
        [&human.key],
    ).unwrap();
    assert_eq!(
        projection
            .snapshot(&human, "/local/v1/unread", None)
            .unwrap(),
        json!({"unread":false,"unread_count":0})
    );
    for (profile, kind, id, count) in [
        (&human, "topics", TOPIC, 2),
        (&human, "conversations", DM, 3),
        (&human, "conversations", OTHER_DM, -1),
        (&human, "grants", AGENT, 9),
        (&other, "topics", TOPIC, 8),
    ] {
        projection
            .db
            .lock()
            .unwrap()
            .execute(
                "INSERT INTO catalog(profile,kind,id,rank,body) VALUES (?,?,?,?,?)",
                params![
                    profile.key,
                    kind,
                    id,
                    0,
                    json!({"unread_count":count}).to_string().as_bytes()
                ],
            )
            .unwrap();
    }
    assert_eq!(
        projection
            .snapshot(&human, "/local/v1/unread", None)
            .unwrap(),
        json!({"unread":true,"unread_count":5})
    );
    assert_failure(
        projection.snapshot(&agent, "/local/v1/unread", None),
        StatusCode::FORBIDDEN,
        "insufficient_scope",
    );
}

fn path(id: &str) -> String {
    let directory = if id.starts_with("topic_") {
        "topics"
    } else {
        "dm"
    };
    format!("/v1/{directory}/{id}/messages")
}

fn cursor(id: &str, sequence: i64) -> String {
    encode_cursor(id, sequence, "")
}

fn message(conversation: &str, sequence: i64, time: DateTime<Utc>) -> Value {
    json!({"message_id": format!("msg_{sequence:032x}"), "conversation_id": conversation,
        "sequence": sequence, "created_at": time, "payload": {"text": "synthetic"}})
}

fn topic() -> Value {
    json!({"id": TOPIC, "conversation_id": TOPIC_CONVERSATION, "participant": true, "participation_state":"active", "unread_count": 2})
}

fn list(items: Vec<Value>) -> Value {
    json!({"items": items, "has_more":false})
}

fn recent_thread(id: &str, conversation: &str, end: i64, items: Vec<Value>) -> Value {
    json!({"kind": if id == conversation { "dm" } else { "topic" }, "id": id, "conversation_id": conversation,
        "history_revision": 0, "items": items, "sync_cursor": cursor(id, end)})
}

fn history_page(id: &str, sequence: i64) -> Value {
    let conversation = if id == TOPIC { TOPIC_CONVERSATION } else { id };
    json!({"items": [message(conversation, sequence, Utc::now())], "sync_cursor": cursor(id, sequence), "has_more": false, "has_previous": false})
}

fn query(uri: &Uri) -> std::collections::HashMap<String, String> {
    reqwest::Url::parse(&format!("http://localhost{uri}"))
        .unwrap()
        .query_pairs()
        .into_owned()
        .collect()
}

#[test]
fn unknown_schema_is_left_untouched() {
    let directory = tempfile::tempdir().unwrap();
    for version in [0, 3, 4] {
        let file = directory.path().join(format!("schema-{version}.sqlite3"));
        let db = Connection::open(&file).unwrap();
        db.execute_batch("CREATE TABLE unknown(value TEXT); INSERT INTO unknown VALUES ('keep');")
            .unwrap();
        db.pragma_update(None, "user_version", version).unwrap();
        assert!(Projection::open(db, client()).is_err());
        let db = Connection::open(&file).unwrap();
        assert_eq!(
            db.pragma_query_value(None, "user_version", |row| row.get::<_, i32>(0))
                .unwrap(),
            version
        );
        assert_eq!(
            db.query_row("SELECT value FROM unknown", [], |row| row
                .get::<_, String>(0))
                .unwrap(),
            "keep"
        );
    }
}

#[test]
fn v3_restart_keeps_roster_markers_and_only_serves_clean_cache() {
    let directory = tempfile::tempdir().unwrap();
    let file = directory.path().join("local.sqlite3");
    let owner = profile(
        "https://fixture.invalid/deployment",
        "human",
        token("human"),
    );
    let agent = profile(&owner.base, "agent", token("agent"));
    let projection = Projection::open(Connection::open(&file).unwrap(), client()).unwrap();
    seed(&projection, &owner);
    seed(&projection, &agent);
    {
        let db = projection.db.lock().unwrap();
        assert_eq!(
            db.pragma_query_value(None, "user_version", |row| row.get::<_, i64>(0))
                .unwrap(),
            3
        );
        db.execute(
            "INSERT INTO roster_tombstones VALUES (?,?,?,?,0)",
            params![owner.base, USER, AGENT, REVOKED_AT],
        )
        .unwrap();
        db.execute(
            "INSERT INTO collections VALUES (?,'grants','')",
            [&owner.key],
        )
        .unwrap();
        db.execute(
            "INSERT INTO catalog(profile,kind,id,rank,body) VALUES (?,'grants',?,0,?)",
            params![
                owner.key,
                AGENT,
                json!({"id":AGENT, "revoked_at":null})
                    .to_string()
                    .into_bytes()
            ],
        )
        .unwrap();
    }
    projection.clean_shutdown().unwrap();
    drop(projection);
    let projection = Projection::open(Connection::open(&file).unwrap(), client()).unwrap();
    assert_eq!(
        projection.snapshot(&owner, "/v1/me", None).unwrap()["actor"]["id"],
        USER
    );
    assert_eq!(
        projection
            .snapshot(&owner, "/v1/agent/connections", None)
            .unwrap()["items"][0]["revoked_at"],
        REVOKED_AT
    );
    assert_failure(
        projection.snapshot(&agent, "/v1/agent/status", None),
        StatusCode::UNAUTHORIZED,
        "unauthorized",
    );
    let wrong_environment = profile("https://other.invalid", "human", token("human"));
    assert_failure(
        projection.snapshot(&wrong_environment, "/v1/me", None),
        StatusCode::NOT_FOUND,
        "cache_miss",
    );
    let wrong_actor = profile(&owner.base, "agent", token("human"));
    assert_failure(
        projection.snapshot(&wrong_actor, "/v1/agent/status", None),
        StatusCode::UNAUTHORIZED,
        "unauthorized",
    );

    drop(projection);
    let recovered = Projection::open(Connection::open(&file).unwrap(), client()).unwrap();
    assert_failure(
        recovered.snapshot(&owner, "/v1/me", None),
        StatusCode::UNAUTHORIZED,
        "unauthorized",
    );
    let stored: String = recovered.db.lock().unwrap().query_row("SELECT revoked_at FROM roster_tombstones WHERE api_base=? AND owner_id=? AND connection_id=?",
        params![owner.base, USER, AGENT], |row| row.get(0)).unwrap();
    assert_eq!(stored, REVOKED_AT);
}

#[test]
fn persisted_proxy_revocation_blocks_only_the_matching_origin() {
    let directory = tempfile::tempdir().unwrap();
    let file = directory.path().join("local.sqlite3");
    let revoked = profile("https://revoked.invalid", "agent", token("agent"));
    let other = profile("https://other.invalid", "agent", token("agent"));
    let projection = Projection::open(Connection::open(&file).unwrap(), client()).unwrap();
    seed(&projection, &revoked);
    seed(&projection, &other);
    {
        let db = projection.db.lock().unwrap();
        db.execute_batch(
            "CREATE TABLE roster_revocations (api_base TEXT NOT NULL, connection_id TEXT NOT NULL,
            revoked_at TEXT NOT NULL, PRIMARY KEY(api_base, connection_id)) STRICT;",
        )
        .unwrap();
        db.execute(
            "INSERT INTO roster_revocations VALUES (?,?,?)",
            params![revoked.base, AGENT, REVOKED_AT],
        )
        .unwrap();
    }
    projection.clean_shutdown().unwrap();
    drop(projection);
    let recovered = Projection::open(Connection::open(&file).unwrap(), client()).unwrap();
    assert_failure(
        recovered.snapshot(&revoked, "/v1/agent/status", None),
        StatusCode::UNAUTHORIZED,
        "unauthorized",
    );
    assert_eq!(
        recovered
            .snapshot(&other, "/v1/agent/status", None)
            .unwrap()["actor"]["id"],
        AGENT
    );
}

#[test]
fn sparse_history_preserves_paging_boundaries() {
    let projection = open_memory();
    let profile = profile("https://fixture.invalid", "human", token("human"));
    seed(&projection, &profile);
    {
        let db = projection.db.lock().unwrap();
        db.execute(
            "INSERT INTO catalog(profile,kind,id,rank,body) VALUES (?,'topics',?,0,?)",
            params![profile.key, TOPIC, topic().to_string().into_bytes()],
        )
        .unwrap();
        db.execute(
            "INSERT INTO history VALUES (?,'topics',?,0,?,?)",
            params![profile.key, TOPIC, cursor(TOPIC, 51), cursor(TOPIC, 52)],
        )
        .unwrap();
    }
    let route = path(TOPIC);
    let empty = projection.snapshot(&profile, &route, None).unwrap();
    assert_eq!(empty["items"], json!([]));
    assert_eq!(empty["sync_cursor"], cursor(TOPIC, 51));
    assert_eq!(empty["previous_cursor"], cursor(TOPIC, 52));
    {
        let db = projection.db.lock().unwrap();
        db.execute(
            "UPDATE history SET previous_cursor=? WHERE profile=?",
            params![cursor(TOPIC, 12), profile.key],
        )
        .unwrap();
        for sequence in [2, 5, 12, 18] {
            let body = message(TOPIC_CONVERSATION, sequence, Utc::now());
            db.execute(
                "INSERT INTO messages VALUES (?,'topics',?,?,?,?)",
                params![
                    profile.key,
                    TOPIC,
                    sequence,
                    body["message_id"].as_str().unwrap(),
                    body.to_string().into_bytes()
                ],
            )
            .unwrap();
        }
    }
    let latest = projection
        .snapshot(&profile, &route, Some("limit=1"))
        .unwrap();
    assert_eq!(latest["items"][0]["sequence"], 18);
    assert_eq!(latest["previous_cursor"], cursor(TOPIC, 18));
    let older = projection
        .snapshot(
            &profile,
            &route,
            Some(&format!("before={}", cursor(TOPIC, 18))),
        )
        .unwrap();
    assert_eq!(older["items"][0]["sequence"], 2);
    assert_eq!(older["sync_cursor"], cursor(TOPIC, 12));
    assert_eq!(older["previous_cursor"], cursor(TOPIC, 12));
    let first = projection
        .snapshot(
            &profile,
            &route,
            Some(&format!("cursor={}&limit=2", cursor(TOPIC, 0))),
        )
        .unwrap();
    assert_eq!(first["next_cursor"], cursor(TOPIC, 5));
    assert_eq!(first["sync_cursor"], first["next_cursor"]);
    let last = projection
        .snapshot(
            &profile,
            &route,
            Some(&format!("cursor={}&limit=2", cursor(TOPIC, 5))),
        )
        .unwrap();
    assert_eq!(last["items"][1]["sequence"], 18);
    assert_eq!(last["sync_cursor"], cursor(TOPIC, 51));
    assert_eq!(last["has_more"], false);
}

#[tokio::test]
async fn bootstrap_then_delta_pages_all_rooms_and_clears() {
    let phase = Arc::new(AtomicUsize::new(0));
    let upstream = upstream("human", {
        let phase = phase.clone();
        move |uri| {
            let phase = phase.load(Ordering::Relaxed);
            async move {
                let params = query(&uri);
                let change_kind = params.get("kind").map_or("", String::as_str);
                let after = params.get("cursor").map_or("", String::as_str);
                let body = match uri.path() {
                    "/v1/agent/status" => json!({"actor":{"type":"human","id":USER}}),
                    "/v1/mobile/changes" => {
                        let (watermark, items, more) = match (phase, change_kind, after) {
                            (0, "topics" | "conversations" | "friends", "") => ("baseline", vec![], false),
                            (1, "topics", "baseline") => ("first", vec![json!({"id":TOPIC,"value":topic()})], true),
                            (1, "topics", "first") => ("second", vec![], false),
                            (1, "conversations", "baseline") => ("second", vec![
                                json!({"id":DM,"value":{"id":DM,"last_sequence":2,"cleared_through_sequence":1}}),
                                json!({"id":OTHER_DM,"value":{"id":OTHER_DM,"last_sequence":6}}),
                            ], false),
                            (2, "topics", "second") => ("removed", vec![json!({"id":TOPIC,"value":null})], false),
                            (1 | 2, "friends", "baseline") | (2, "conversations", "second") => (after, vec![], false),
                            _ => panic!("unexpected changes query: {uri}"),
                        };
                        json!({"items":items, "cursor":watermark, "has_more":more})
                    }
                    "/v1/topics" if phase == 0 => {
                        assert_eq!(params["participating"], "true");
                        list(vec![topic()])
                    }
                    "/v1/dm" if phase == 0 => list(vec![json!({"id":DM,"last_sequence":1}), json!({"id":OTHER_DM,"last_sequence":5})]),
                    "/v1/friends" if phase == 0 => list(vec![]),
                    "/v1/agent/connections" | "/v1/conversations/reply-preparations" => list(vec![]),
                    "/v1/messages/recent" if phase == 0 => json!({"threads":[
                        recent_thread(TOPIC, TOPIC_CONVERSATION, 2, vec![
                            message(TOPIC_CONVERSATION, 1, Utc::now() - TimeDelta::days(7) - TimeDelta::seconds(15)),
                            message(TOPIC_CONVERSATION, 2, Utc::now()),
                        ]),
                        recent_thread(DM, DM, 1, vec![message(DM, 1, Utc::now())]),
                    ],"checkpoints":{OTHER_DM:{"conversation_id": OTHER_DM, "last_sequence":5, "sync_cursor":cursor(OTHER_DM,5)}}}),
                    route if phase == 1 && route == path(TOPIC) => {
                        if after == cursor(TOPIC, 2) {
                            let mut page = history_page(TOPIC, 3);
                            page["has_more"] = json!(true);
                            page["next_cursor"] = page["sync_cursor"].clone();
                            page
                        } else {
                            assert_eq!(after, cursor(TOPIC, 3));
                            history_page(TOPIC, 4)
                        }
                    }
                    route if phase == 1 && route == path(DM) => {
                        assert_eq!(after, cursor(DM, 1));
                        let mut page = history_page(DM, 2);
                        page["cleared_through_sequence"] = json!(1);
                        page
                    }
                    route if phase == 1 && route == path(OTHER_DM) => {
                        assert_eq!(after, cursor(OTHER_DM, 5));
                        history_page(OTHER_DM, 6)
                    }
                    _ => panic!("unexpected refresh: {uri}"),
                };
                ok("human", body)
            }
        }
    }).await;
    let projection = open_memory();
    let profile = &upstream.profile;
    assert_eq!(
        projection.synchronize(profile).await.unwrap()["messages_fetched"],
        2
    );
    let topic_page = projection.snapshot(profile, &path(TOPIC), None).unwrap();
    assert_eq!(topic_page["items"].as_array().unwrap().len(), 1);
    assert_eq!(topic_page["items"][0]["sequence"], 2);
    assert_eq!(topic_page["previous_cursor"], cursor(TOPIC, 2));
    assert_eq!(
        projection
            .snapshot(profile, "/local/v1/unread", None)
            .unwrap(),
        json!({"unread":true,"unread_count":2})
    );
    let watermark = projection
        .snapshot(profile, "/v1/mobile/changes", Some("kind=topics"))
        .unwrap();
    assert_eq!(watermark["items"], json!([]));

    phase.store(1, Ordering::Relaxed);
    let fetched = projection.synchronize(profile).await.unwrap();
    assert_eq!(
        (
            fetched["topics"].as_u64(),
            fetched["conversations"].as_u64(),
            fetched["messages_fetched"].as_u64()
        ),
        (Some(1), Some(2), Some(4))
    );
    let page = projection
        .snapshot(
            profile,
            &path(TOPIC),
            Some(&format!("cursor={}&limit=1", cursor(TOPIC, 2))),
        )
        .unwrap();
    assert_eq!(page["items"][0]["sequence"], 3);
    assert_eq!(page["next_cursor"], cursor(TOPIC, 3));
    assert_eq!(page["has_more"], true);
    let page = projection
        .snapshot(
            profile,
            &path(TOPIC),
            Some(&format!("before={}&limit=1", cursor(TOPIC, 4))),
        )
        .unwrap();
    assert_eq!(page["items"][0]["sequence"], 3);
    assert_eq!(page["previous_cursor"], cursor(TOPIC, 3));
    assert_failure(
        projection.snapshot(
            profile,
            &path(TOPIC),
            Some(&format!("cursor={}", cursor(DM, 1))),
        ),
        StatusCode::BAD_REQUEST,
        "invalid_cursor",
    );
    let dm_page = projection.snapshot(profile, &path(DM), None).unwrap();
    assert_eq!(dm_page["cleared_through_sequence"], 1);
    assert_eq!(dm_page["items"].as_array().unwrap().len(), 1);
    assert_eq!(dm_page["items"][0]["sequence"], 2);
    assert_eq!(
        projection.snapshot(profile, &path(OTHER_DM), None).unwrap()["items"][0]["sequence"],
        6
    );
    let first = projection
        .snapshot(profile, "/v1/dm", Some("limit=1"))
        .unwrap();
    assert!(first["has_more"].as_bool().unwrap());
    assert_eq!(
        projection
            .snapshot(
                profile,
                "/v1/dm",
                Some(&format!(
                    "cursor={}",
                    first["next_cursor"].as_str().unwrap()
                ))
            )
            .unwrap()["items"]
            .as_array()
            .unwrap()
            .len(),
        1
    );

    phase.store(2, Ordering::Relaxed);
    assert_eq!(
        projection.synchronize(profile).await.unwrap()["removed_threads"],
        1
    );
    assert_failure(
        projection.snapshot(profile, &path(TOPIC), None),
        StatusCode::FORBIDDEN,
        "insufficient_scope",
    );
    let delta = projection
        .snapshot(
            profile,
            "/v1/mobile/changes",
            Some(&format!(
                "kind=topics&cursor={}",
                watermark["cursor"].as_str().unwrap()
            )),
        )
        .unwrap();
    assert_eq!(delta["items"], json!([{"id":TOPIC,"value":null}]));
    assert_failure(
        projection.snapshot(
            profile,
            "/v1/mobile/changes",
            Some(&format!(
                "kind=conversations&cursor={}",
                watermark["cursor"].as_str().unwrap()
            )),
        ),
        StatusCode::GONE,
        "mobile_sync_expired",
    );
}

#[tokio::test]
async fn rejects_an_oversized_combined_seed_and_rolls_back_failed_history() {
    let phase = Arc::new(AtomicUsize::new(0));
    let upstream = upstream("human", {
        let phase = phase.clone();
        move |uri| {
            let phase = phase.load(Ordering::Relaxed);
            async move {
                let body = match uri.path() {
                    "/v1/agent/status" => json!({"actor":{"type":"human","id":USER}}),
                    "/v1/mobile/changes" => return StatusCode::NOT_FOUND.into_response(),
                    "/v1/topics" => list(vec![topic()]),
                    "/v1/dm" => list(vec![json!({"id":DM})]),
                    "/v1/friends" | "/v1/agent/connections" | "/v1/conversations/reply-preparations" => list(vec![]),
                    "/v1/messages/recent" => {
                        let count = if phase == 0 { 501 } else { 500 };
                        let rows = |id, end| (1..=end).map(|sequence| message(id, sequence, Utc::now())).collect();
                        json!({"threads":[recent_thread(TOPIC, TOPIC_CONVERSATION, count, rows(TOPIC_CONVERSATION, count)),
                            recent_thread(DM, DM, 500, rows(DM, 500))]})
                    }
                    _ => panic!("unexpected refresh: {uri}"),
                };
                ok("human", body)
            }
        }
    }).await;
    let projection = open_memory();
    let profile = &upstream.profile;
    assert_failure(
        projection.synchronize(profile).await,
        StatusCode::BAD_GATEWAY,
        "invalid_response",
    );
    assert_failure(
        projection.snapshot(profile, &path(TOPIC), None),
        StatusCode::NOT_FOUND,
        "cache_miss",
    );
    phase.store(1, Ordering::Relaxed);
    {
        let db = projection.db.lock().unwrap();
        db.execute_batch("CREATE TEMP TRIGGER fail_message_insert BEFORE INSERT ON messages WHEN NEW.sequence=500
            BEGIN SELECT RAISE(ABORT,'synthetic commit failure'); END;").unwrap();
    }
    assert_failure(
        projection.synchronize(profile).await,
        StatusCode::INTERNAL_SERVER_ERROR,
        "cache_error",
    );
    {
        let db = projection.db.lock().unwrap();
        assert_eq!(
            db.query_row(
                "SELECT COUNT(*) FROM messages WHERE profile=?",
                [&profile.key],
                |row| row.get::<_, i64>(0)
            )
            .unwrap(),
            0
        );
        assert_eq!(
            db.query_row(
                "SELECT COUNT(*) FROM history WHERE profile=?",
                [&profile.key],
                |row| row.get::<_, i64>(0)
            )
            .unwrap(),
            0
        );
    }
    assert_failure(
        projection.snapshot(profile, &path(TOPIC), None),
        StatusCode::FORBIDDEN,
        "insufficient_scope",
    );
    assert!(projection.clean_shutdown().is_err());
}

#[tokio::test]
async fn legacy_recent_shares_the_raw_budget_and_skips_returned_rooms() {
    const PUBLIC_TOPIC: &str = "topic_00000000000000000000000000000002";
    const PUBLIC_CONVERSATION: &str = "conv_00000000000000000000000000000004";

    let upstream = upstream("human", |uri| async move {
        let now = Utc::now();
        let body = match uri.path() {
            "/v1/agent/status" => json!({"actor":{"type":"human","id":USER}}),
            "/v1/mobile/changes" | "/v1/messages/recent" => return StatusCode::NOT_FOUND.into_response(),
            "/v1/topics" => {
                let mut private = topic();
                private["updated_at"] = json!(now);
                list(vec![private, json!({"id":PUBLIC_TOPIC, "conversation_id":PUBLIC_CONVERSATION,
                    "participant":true, "visibility":"public", "updated_at":now - TimeDelta::seconds(1)})])
            }
            "/v1/dm" => list(vec![json!({"id":DM, "updated_at":now}), json!({"id":OTHER_DM})]),
            "/v1/friends" | "/v1/agent/connections" | "/v1/conversations/reply-preparations" => list(vec![]),
            "/v1/me/recent-messages" => json!({"threads":[
                recent_thread(TOPIC, TOPIC_CONVERSATION, 1, vec![message(
                    TOPIC_CONVERSATION, 1, now - TimeDelta::days(7) - TimeDelta::seconds(30),
                )]),
                recent_thread(DM, DM, 998, (1..=998).map(|sequence| message(DM, sequence, now)).collect()),
            ]}),
            route if route == path(PUBLIC_TOPIC) => {
                let query = query(&uri);
                assert_eq!(query["latest"], "true");
                assert_eq!(query["limit"], "1");
                json!({"items":[message(PUBLIC_CONVERSATION, 1, now)], "sync_cursor":cursor(PUBLIC_TOPIC, 1)})
            }
            _ => panic!("unexpected refresh: {uri}"),
        };
        ok("human", body)
    }).await;
    let projection = open_memory();
    let profile = &upstream.profile;
    assert_eq!(
        projection.synchronize(profile).await.unwrap()["messages_fetched"],
        999
    );
    let public = projection
        .snapshot(profile, &path(PUBLIC_TOPIC), None)
        .unwrap();
    assert_eq!(public["items"][0]["conversation_id"], PUBLIC_CONVERSATION);
    let trimmed = projection.snapshot(profile, &path(TOPIC), None).unwrap();
    assert_eq!(trimmed["items"], json!([]));
    assert_eq!(trimmed["sync_cursor"], cursor(TOPIC, 1));
    assert_eq!(trimmed["previous_cursor"], cursor(TOPIC, 2));
}

#[tokio::test]
async fn legacy_recent_route_and_denial_preserve_authorized_fallback() {
    for (actor, canonical, legacy) in [
        ("agent", StatusCode::NOT_FOUND, None),
        ("human", StatusCode::FORBIDDEN, None),
        ("human", StatusCode::NOT_FOUND, Some(StatusCode::NOT_FOUND)),
        ("human", StatusCode::NOT_FOUND, Some(StatusCode::FORBIDDEN)),
        (
            "human",
            StatusCode::NOT_FOUND,
            Some(StatusCode::UNAUTHORIZED),
        ),
    ] {
        let upstream = upstream(actor, move |uri| async move {
            let body = match uri.path() {
                "/v1/agent/status" => json!({"actor":{"type":actor,
                    "id": if actor == "human" { USER } else { AGENT }, "scopes":["conversation.read"]}}),
                "/v1/mobile/changes" => return StatusCode::NOT_FOUND.into_response(),
                "/v1/topics" | "/v1/friends" | "/v1/agent/connections" | "/v1/conversations/reply-preparations" => list(vec![]),
                "/v1/dm" => list(vec![json!({"id":DM})]),
                "/v1/messages/recent" => return canonical.into_response(),
                "/v1/me/recent-messages" => return match legacy.expect("unexpected legacy probe") {
                    StatusCode::FORBIDDEN => rejected(StatusCode::FORBIDDEN, "forbidden"),
                    StatusCode::UNAUTHORIZED => rejected(StatusCode::UNAUTHORIZED, "unauthorized"),
                    status => status.into_response(),
                },
                route if route == path(DM) => {
                    assert!(legacy.is_none() || legacy == Some(StatusCode::NOT_FOUND));
                    assert_eq!(query(&uri)["latest"], "true");
                    history_page(DM, 1)
                }
                _ => panic!("unexpected refresh: {uri}"),
            };
            ok(actor, body)
        }).await;
        let projection = open_memory();
        let profile = &upstream.profile;
        let result = projection.synchronize(profile).await;
        match legacy {
            Some(StatusCode::FORBIDDEN) => {
                assert_failure(result, StatusCode::FORBIDDEN, "insufficient_scope");
                assert!(!projection.credential_denied(profile).unwrap());
            }
            Some(StatusCode::UNAUTHORIZED) => {
                assert_failure(result, StatusCode::UNAUTHORIZED, "unauthorized");
                assert!(projection.credential_denied(profile).unwrap());
            }
            _ => assert_eq!(result.unwrap()["messages_fetched"], 1),
        }
    }
}

#[tokio::test]
async fn an_inflight_recent_response_cannot_restore_invalidated_rooms_or_credentials() {
    for (room, status, code) in [
        (
            Some(("conversations", DM)),
            StatusCode::FORBIDDEN,
            "insufficient_scope",
        ),
        (None, StatusCode::UNAUTHORIZED, "unauthorized"),
    ] {
        let requested = Arc::new(Notify::new());
        let release = Arc::new(Notify::new());
        let upstream = upstream("human", {
            let requested = requested.clone();
            let release = release.clone();
            move |uri| {
                let requested = requested.clone();
                let release = release.clone();
                async move {
                    let body = match uri.path() {
                        "/v1/agent/status" => json!({"actor":{"type":"human","id":USER}}),
                        "/v1/mobile/changes" => return StatusCode::NOT_FOUND.into_response(),
                        "/v1/topics" | "/v1/friends" | "/v1/agent/connections" | "/v1/conversations/reply-preparations" => list(vec![]),
                        "/v1/dm" => list(vec![json!({"id":DM})]),
                        "/v1/messages/recent" => {
                            requested.notify_one();
                            release.notified().await;
                            json!({"threads":[recent_thread(DM, DM, 1, vec![message(DM, 1, Utc::now())])]})
                        }
                        _ => panic!("unexpected refresh: {uri}"),
                    };
                    ok("human", body)
                }
            }
        }).await;
        let projection = open_memory();
        let profile = &upstream.profile;
        let invalidate = async {
            requested.notified().await;
            projection.invalidate(profile, room).unwrap();
            assert_failure(projection.snapshot(profile, &path(DM), None), status, code);
            assert!(projection.clean_shutdown().is_err());
            release.notify_one();
        };
        let (sync, ()) = tokio::time::timeout(std::time::Duration::from_secs(5), async {
            tokio::join!(projection.synchronize(profile), invalidate)
        })
        .await
        .unwrap();
        assert_failure(sync, StatusCode::BAD_GATEWAY, "network_error");
        assert_failure(projection.snapshot(profile, &path(DM), None), status, code);
        projection.clean_shutdown().unwrap();
    }
}

#[tokio::test]
async fn scoped_agent_uses_checkpoints_and_loses_cache_on_revocation() {
    let phase = Arc::new(AtomicUsize::new(0));
    let upstream = upstream("agent", {
        let phase = phase.clone();
        move |uri| {
            let phase = phase.load(Ordering::Relaxed);
            async move {
                let params = query(&uri);
                let body = match uri.path() {
                    "/v1/agent/status" => json!({"actor":{"type":"agent","id":AGENT,"scopes":["conversation.read","conversation.read"],"topic_id":""}}),
                    "/v1/dm" => list(vec![]),
                    "/v1/messages/recent" if params.contains_key("checkpoints_only") => {
                        let sequence = phase as i64 + 1;
                        json!({"checkpoints": {TOPIC:{"conversation_id":TOPIC_CONVERSATION,"last_sequence":sequence,"sync_cursor":cursor(TOPIC,sequence)}}})
                    }
                    "/v1/messages/recent" if phase == 0 => json!({"threads":[recent_thread(TOPIC,TOPIC_CONVERSATION,1,vec![message(TOPIC_CONVERSATION,1,Utc::now())])]}),
                    route if phase == 1 && route == path(TOPIC) => {
                        assert_eq!(params["cursor"], cursor(TOPIC,1));
                        history_page(TOPIC,2)
                    }
                    _ => panic!("unexpected agent refresh: {uri}"),
                };
                ok("agent", body)
            }
        }
    }).await;
    let projection = open_memory();
    let profile = &upstream.profile;
    assert_eq!(
        projection.synchronize(profile).await.unwrap()["actor"]["scopes"],
        json!(["conversation.read"])
    );
    assert_failure(
        projection.snapshot(profile, "/v1/topics", None),
        StatusCode::FORBIDDEN,
        "insufficient_scope",
    );
    assert_failure(
        projection.snapshot(profile, &format!("/v1/topics/{TOPIC}"), None),
        StatusCode::FORBIDDEN,
        "insufficient_scope",
    );
    assert_failure(
        projection.snapshot(profile, "/v1/me", None),
        StatusCode::FORBIDDEN,
        "insufficient_scope",
    );
    phase.store(1, Ordering::Relaxed);
    assert_eq!(
        projection.synchronize(profile).await.unwrap()["messages_fetched"],
        1
    );
    assert_eq!(
        projection.snapshot(profile, &path(TOPIC), None).unwrap()["items"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    projection
        .db
        .lock()
        .unwrap()
        .execute(
            "INSERT INTO roster_tombstones VALUES (?,?,?,?,1)",
            params![profile.base, USER, AGENT, REVOKED_AT],
        )
        .unwrap();
    assert_failure(
        projection.snapshot(profile, &path(TOPIC), None),
        StatusCode::UNAUTHORIZED,
        "unauthorized",
    );
    assert_failure(
        projection.synchronize(profile).await,
        StatusCode::UNAUTHORIZED,
        "unauthorized",
    );
}

#[tokio::test]
async fn gateway_denial_preserves_warm_history_but_confirmed_denial_purges_it() {
    let phase = Arc::new(AtomicUsize::new(0));
    let upstream = upstream("human", {
        let phase = phase.clone();
        move |uri| {
            let phase = phase.load(Ordering::Relaxed);
            async move {
                let body = match uri.path() {
                    "/v1/agent/status" => json!({"actor":{"type":"human","id":USER}}),
                    "/v1/mobile/changes" => return StatusCode::NOT_FOUND.into_response(),
                    "/v1/topics"
                    | "/v1/friends"
                    | "/v1/agent/connections"
                    | "/v1/conversations/reply-preparations" => list(vec![]),
                    "/v1/dm" => list(vec![json!({"id":DM})]),
                    "/v1/messages/recent" if phase == 0 => {
                        json!({"threads":[recent_thread(DM,DM,1,vec![message(DM,1,Utc::now())])]})
                    }
                    route if route == path(DM) && phase == 1 => {
                        return StatusCode::FORBIDDEN.into_response();
                    }
                    route if route == path(DM) && phase == 2 => {
                        return rejected(StatusCode::FORBIDDEN, "forbidden");
                    }
                    _ => panic!("unexpected refresh: {uri}"),
                };
                ok("human", body)
            }
        }
    })
    .await;
    let projection = open_memory();
    let profile = &upstream.profile;
    projection.synchronize(profile).await.unwrap();
    phase.store(1, Ordering::Relaxed);
    assert_failure(
        projection.synchronize(profile).await,
        StatusCode::BAD_GATEWAY,
        "network_error",
    );
    assert_eq!(
        projection.snapshot(profile, &path(DM), None).unwrap()["items"][0]["sequence"],
        1
    );
    phase.store(2, Ordering::Relaxed);
    assert_failure(
        projection.synchronize(profile).await,
        StatusCode::BAD_GATEWAY,
        "network_error",
    );
    assert_failure(
        projection.snapshot(profile, &path(DM), None),
        StatusCode::FORBIDDEN,
        "insufficient_scope",
    );
}

#[tokio::test]
async fn failed_invalidation_denies_snapshots_until_a_verified_rebuild() {
    let identity_reads = Arc::new(AtomicUsize::new(0));
    let upstream = upstream("human", {
        let identity_reads = identity_reads.clone();
        move |uri| {
            let body = match uri.path() {
                "/v1/agent/status" => {
                    identity_reads.fetch_add(1, Ordering::Relaxed);
                    json!({"actor":{"type":"human","id":USER}})
                }
                "/v1/mobile/changes" => {
                    return std::future::ready(StatusCode::NOT_FOUND.into_response());
                }
                "/v1/topics"
                | "/v1/friends"
                | "/v1/agent/connections"
                | "/v1/conversations/reply-preparations" => list(vec![]),
                "/v1/dm" => list(vec![json!({"id":DM})]),
                "/v1/messages/recent" => {
                    json!({"threads":[recent_thread(DM,DM,1,vec![message(DM,1,Utc::now())])]})
                }
                _ => panic!("unexpected refresh: {uri}"),
            };
            std::future::ready(ok("human", body))
        }
    })
    .await;
    let projection = open_memory();
    let profile = &upstream.profile;
    let other = self::profile(
        &profile.base,
        "human",
        "as_h_BBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBB",
    );
    seed(&projection, &other);
    projection.synchronize(profile).await.unwrap();
    projection
        .db
        .lock()
        .unwrap()
        .execute_batch(
            "CREATE TEMP TRIGGER fail_purge BEFORE DELETE ON history
        BEGIN SELECT RAISE(ABORT,'synthetic purge failure'); END;",
        )
        .unwrap();

    assert_failure(
        projection.invalidate(profile, Some(("conversations", DM))),
        StatusCode::INTERNAL_SERVER_ERROR,
        "cache_error",
    );
    assert!(!projection.credential_denied(profile).unwrap());
    assert_failure(
        projection.snapshot(profile, "/v1/me", None),
        StatusCode::FORBIDDEN,
        "insufficient_scope",
    );
    assert_failure(
        projection.snapshot(profile, &path(DM), None),
        StatusCode::FORBIDDEN,
        "insufficient_scope",
    );
    assert_eq!(
        projection.snapshot(&other, "/v1/me", None).unwrap()["actor"]["id"],
        USER
    );
    assert!(projection.clean_shutdown().is_err());
    assert_failure(
        projection.synchronize(profile).await,
        StatusCode::INTERNAL_SERVER_ERROR,
        "cache_error",
    );
    assert_eq!(identity_reads.load(Ordering::Relaxed), 1);

    projection
        .db
        .lock()
        .unwrap()
        .execute_batch("DROP TRIGGER fail_purge")
        .unwrap();
    assert_eq!(
        projection.synchronize(profile).await.unwrap()["messages_fetched"],
        1
    );
    assert_eq!(identity_reads.load(Ordering::Relaxed), 2);
    assert_eq!(
        projection.snapshot(profile, &path(DM), None).unwrap()["items"][0]["sequence"],
        1
    );
    projection.clean_shutdown().unwrap();
}

#[tokio::test]
async fn permanent_credential_denial_survives_restart_without_gets() {
    let gets = Arc::new(AtomicUsize::new(0));
    let upstream = upstream("human", {
        let gets = gets.clone();
        move |uri| {
            gets.fetch_add(1, Ordering::Relaxed);
            let body = match uri.path() {
                "/v1/agent/status" => json!({"actor":{"type":"human","id":USER}}),
                "/v1/mobile/changes" => {
                    return std::future::ready(StatusCode::NOT_FOUND.into_response());
                }
                "/v1/topics"
                | "/v1/dm"
                | "/v1/friends"
                | "/v1/agent/connections"
                | "/v1/conversations/reply-preparations" => list(vec![]),
                "/v1/messages/recent" => json!({"threads":[]}),
                _ => panic!("unexpected refresh: {uri}"),
            };
            std::future::ready(ok("human", body))
        }
    })
    .await;
    let profile = &upstream.profile;
    let other = self::profile(
        &profile.base,
        "human",
        "as_h_BBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBB",
    );
    let directory = tempfile::tempdir().unwrap();
    for fail_delete in [false, true] {
        let file = directory
            .path()
            .join(format!("cache-{fail_delete}.sqlite3"));
        let open = || Projection::open(Connection::open(&file).unwrap(), client()).unwrap();
        let warm = open();
        seed(&warm, profile);
        drop(warm);

        let recovered = open();
        assert!(!recovered.credential_denied(profile).unwrap());
        assert_failure(
            recovered.snapshot(profile, "/v1/me", None),
            StatusCode::UNAUTHORIZED,
            "unauthorized",
        );
        recovered.synchronize(profile).await.unwrap();
        assert_eq!(
            recovered.snapshot(profile, "/v1/me", None).unwrap()["actor"]["id"],
            USER
        );
        let fetched = gets.load(Ordering::Relaxed);
        if fail_delete {
            recovered.db.lock().unwrap().execute_batch(
                "CREATE TEMP TRIGGER fail_delete BEFORE DELETE ON profiles BEGIN SELECT RAISE(ABORT,'synthetic delete failure'); END;",
            ).unwrap();
            assert_failure(
                recovered.invalidate(profile, None),
                StatusCode::INTERNAL_SERVER_ERROR,
                "cache_error",
            );
            assert!(recovered.clean_shutdown().is_err());
        } else {
            recovered.invalidate(profile, None).unwrap();
        }
        assert!(recovered.credential_denied(profile).unwrap());
        assert!(!recovered.credential_denied(&other).unwrap());
        assert_failure(
            recovered.snapshot(profile, "/v1/me", None),
            StatusCode::UNAUTHORIZED,
            "unauthorized",
        );
        assert!(recovered.synchronize(profile).await.is_err());
        if !fail_delete {
            recovered.clean_shutdown().unwrap();
        }
        drop(recovered);

        let reopened = open();
        assert!(reopened.credential_denied(profile).unwrap());
        reopened
            .invalidate(profile, Some(("conversations", DM)))
            .unwrap();
        assert_failure(
            reopened.snapshot(profile, "/v1/me", None),
            StatusCode::UNAUTHORIZED,
            "unauthorized",
        );
        assert_failure(
            reopened.synchronize(profile).await,
            StatusCode::UNAUTHORIZED,
            "unauthorized",
        );
        assert_eq!(gets.load(Ordering::Relaxed), fetched);
    }
}

#[test]
fn failed_denial_write_stays_closed_and_is_retried_before_clean_shutdown() {
    let directory = tempfile::tempdir().unwrap();
    let file = directory.path().join("cache.sqlite3");
    let open = || Projection::open(Connection::open(&file).unwrap(), client()).unwrap();
    let profile = profile("https://fixture.invalid", "human", token("human"));
    let projection = open();
    seed(&projection, &profile);
    projection
        .db
        .lock()
        .unwrap()
        .pragma_update(None, "query_only", true)
        .unwrap();

    assert_failure(
        projection.invalidate(&profile, None),
        StatusCode::INTERNAL_SERVER_ERROR,
        "cache_error",
    );
    assert!(projection.credential_denied(&profile).unwrap());
    assert_failure(
        projection.snapshot(&profile, "/v1/me", None),
        StatusCode::UNAUTHORIZED,
        "unauthorized",
    );
    assert!(projection.clean_shutdown().is_err());

    projection
        .db
        .lock()
        .unwrap()
        .pragma_update(None, "query_only", false)
        .unwrap();
    projection.clean_shutdown().unwrap();
    drop(projection);
    assert!(open().credential_denied(&profile).unwrap());
}

#[tokio::test]
async fn confirmed_unauthorized_sync_denies_the_digest_permanently() {
    let gets = Arc::new(AtomicUsize::new(0));
    let upstream = upstream("human", {
        let gets = gets.clone();
        move |uri| {
            assert_eq!(uri.path(), "/v1/agent/status");
            gets.fetch_add(1, Ordering::Relaxed);
            std::future::ready(rejected(StatusCode::UNAUTHORIZED, "unauthorized"))
        }
    })
    .await;
    let projection = open_memory();
    let profile = &upstream.profile;
    assert_failure(
        projection.synchronize(profile).await,
        StatusCode::UNAUTHORIZED,
        "unauthorized",
    );
    assert!(projection.credential_denied(profile).unwrap());
    assert_failure(
        projection.synchronize(profile).await,
        StatusCode::UNAUTHORIZED,
        "unauthorized",
    );
    assert_eq!(gets.load(Ordering::Relaxed), 1);
}
