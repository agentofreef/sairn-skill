use super::*;
use std::{sync::atomic::AtomicBool, time::Duration};

const IDENTITY: &str = "/v1/agent/status";
const PREPARATIONS: &str = "/v1/conversations/reply-preparations";

fn active_session(uri: Uri) -> Response {
    let body = match uri.path() {
        IDENTITY => json!({"actor":{"type":"human","id":USER,"name":"Verified Human"}}),
        "/v1/mobile/changes" => return StatusCode::NOT_FOUND.into_response(),
        "/v1/topics" | "/v1/friends" | "/v1/agent/connections" => list(vec![]),
        "/v1/dm" => list(vec![json!({"id":DM}), json!({"id":OTHER_DM})]),
        PREPARATIONS => json!({"items":[{"conversation_id":DM}]}),
        "/v1/messages/recent" => json!({"threads":[
            recent_thread(DM, DM, 1, vec![message(DM, 1, Utc::now())]),
            recent_thread(OTHER_DM, OTHER_DM, 1, vec![message(OTHER_DM, 1, Utc::now())]),
        ]}),
        _ => panic!("unexpected sync request: {uri}"),
    };
    ok("human", body)
}

fn assert_session_unavailable(projection: &Projection, profile: &Profile) {
    for path in [IDENTITY, "/v1/me", PREPARATIONS, &path(DM)] {
        assert_failure(
            projection.snapshot(profile, path, None),
            StatusCode::UNAUTHORIZED,
            "unauthorized",
        );
    }
}

#[tokio::test]
async fn delayed_room_denial_survives_unrelated_room_invalidation() {
    for (status, code) in [
        (StatusCode::FORBIDDEN, "forbidden"),
        (StatusCode::NOT_FOUND, "not_found"),
    ] {
        let requested = Arc::new(Notify::new());
        let release = Arc::new(Notify::new());
        let upstream = upstream("human", {
            let (requested, release) = (requested.clone(), release.clone());
            move |uri| {
                let (requested, release) = (requested.clone(), release.clone());
                async move {
                    if uri.path() == path(OTHER_DM) {
                        assert_eq!(query(&uri)["cursor"], cursor(OTHER_DM, 1));
                        requested.notify_one();
                        release.notified().await;
                        return rejected(status, code);
                    }
                    active_session(uri)
                }
            }
        })
        .await;
        let projection = open_memory();
        let profile = &upstream.profile;
        projection.synchronize(profile).await.unwrap();

        let invalidate = async {
            requested.notified().await;
            projection
                .invalidate(profile, Some(("conversations", DM)))
                .unwrap();
            assert_eq!(
                projection.snapshot(profile, &path(OTHER_DM), None).unwrap()["items"][0]["sequence"],
                1
            );
            release.notify_one();
        };
        let (result, ()) = tokio::time::timeout(Duration::from_secs(5), async {
            tokio::join!(projection.synchronize(profile), invalidate)
        })
        .await
        .unwrap();
        assert_failure(result, StatusCode::BAD_GATEWAY, "network_error");
        for route in [path(OTHER_DM), format!("/v1/dm/{OTHER_DM}")] {
            assert_failure(
                projection.snapshot(profile, &route, None),
                StatusCode::FORBIDDEN,
                "insufficient_scope",
            );
        }
        assert!(!projection.credential_denied(profile).unwrap());
    }
}

#[tokio::test]
async fn delayed_confirmed_reply_401_denies_the_session_after_room_invalidation_and_restart() {
    let requested = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let replies = Arc::new(AtomicUsize::new(0));
    let identities = Arc::new(AtomicUsize::new(0));
    let upstream = upstream("human", {
        let (requested, release, replies, identities) = (
            requested.clone(),
            release.clone(),
            replies.clone(),
            identities.clone(),
        );
        move |uri| {
            if uri.path() == IDENTITY {
                identities.fetch_add(1, Ordering::Relaxed);
            }
            let deny = uri.path() == PREPARATIONS && replies.fetch_add(1, Ordering::Relaxed) == 1;
            let (requested, release) = (requested.clone(), release.clone());
            async move {
                if deny {
                    requested.notify_one();
                    release.notified().await;
                    return rejected(StatusCode::UNAUTHORIZED, "unauthorized");
                }
                active_session(uri)
            }
        }
    })
    .await;
    let directory = tempfile::tempdir().unwrap();
    let file = directory.path().join("local.sqlite3");
    let open = || Projection::open(Connection::open(&file).unwrap(), client()).unwrap();
    let projection = open();
    let affected = &upstream.profile;
    let other = profile(
        &affected.base,
        "human",
        "as_h_BBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBB",
    );
    seed(&projection, &other);
    projection.synchronize(affected).await.unwrap();
    for room in [DM, OTHER_DM] {
        assert_eq!(
            projection.snapshot(affected, &path(room), None).unwrap()["items"][0]["sequence"],
            1
        );
    }
    assert_eq!(
        projection.snapshot(affected, PREPARATIONS, None).unwrap()["items"][0]["conversation_id"],
        DM
    );

    let invalidate = async {
        requested.notified().await;
        projection
            .invalidate(affected, Some(("conversations", OTHER_DM)))
            .unwrap();
        assert!(projection.snapshot(affected, &path(DM), None).is_ok());
        assert!(!projection.credential_denied(affected).unwrap());
        release.notify_one();
    };
    let (result, ()) = tokio::time::timeout(Duration::from_secs(5), async {
        tokio::join!(projection.synchronize(affected), invalidate)
    })
    .await
    .unwrap();
    assert_failure(result, StatusCode::UNAUTHORIZED, "unauthorized");
    assert!(projection.credential_denied(affected).unwrap());
    assert_session_unavailable(&projection, affected);
    {
        let db = projection.db.lock().unwrap();
        for table in ["collections", "catalog", "history", "messages"] {
            let retained: i64 = db
                .query_row(
                    &format!("SELECT count(*) FROM {table} WHERE profile=?"),
                    [&affected.key],
                    |row| row.get(0),
                )
                .unwrap();
            assert_eq!(retained, 0, "retained credential data in {table}");
        }
        assert!(
            db.query_row(
                "SELECT preparations IS NULL FROM profiles WHERE key=?",
                [&affected.key],
                |row| row.get::<_, bool>(0),
            )
            .unwrap()
        );
    }
    projection.clean_shutdown().unwrap();
    drop(projection);

    let projection = open();
    assert!(projection.credential_denied(affected).unwrap());
    assert_session_unavailable(&projection, affected);
    assert_failure(
        projection.synchronize(affected).await,
        StatusCode::UNAUTHORIZED,
        "unauthorized",
    );
    assert_eq!(identities.load(Ordering::Relaxed), 2);
    assert_eq!(
        projection.snapshot(&other, IDENTITY, None).unwrap()["actor"]["id"],
        USER
    );
}

#[tokio::test]
async fn v1_upgrade_requires_online_revalidation_even_after_clean_restart() {
    let online = Arc::new(AtomicBool::new(false));
    let upstream = upstream("human", {
        let online = online.clone();
        move |uri| {
            std::future::ready(if online.load(Ordering::Relaxed) {
                active_session(uri)
            } else {
                assert_eq!(uri.path(), IDENTITY);
                StatusCode::SERVICE_UNAVAILABLE.into_response()
            })
        }
    })
    .await;
    let profile = &upstream.profile;
    let directory = tempfile::tempdir().unwrap();
    let file = directory.path().join("local.sqlite3");
    let db = Connection::open(&file).unwrap();
    db.execute_batch(include_str!("sqlite-v1.sql")).unwrap();
    let actor = json!({"type":"human","id":USER,"name":"Legacy Human"});
    db.execute(
        "INSERT INTO profiles(key,credential_grant,identity,preparations,bootstrapped) VALUES (?,?,?,?,1)",
        params![profile.key, actor.to_string().as_bytes(), json!({"actor":actor}).to_string().as_bytes(),
            json!({"items":[{"conversation_id":OTHER_DM}]}).to_string().as_bytes()],
    ).unwrap();
    db.execute(
        "INSERT INTO catalog(profile,kind,id,rank,body) VALUES (?,'conversations',?,0,?)",
        params![profile.key, DM, json!({"id":DM}).to_string().as_bytes()],
    )
    .unwrap();
    db.execute(
        "INSERT INTO history VALUES (?,'conversations',?,0,?,'')",
        params![profile.key, DM, cursor(DM, 2)],
    )
    .unwrap();
    let mut old_message = message(DM, 2, Utc::now());
    old_message["payload"]["text"] = json!("legacy cache");
    db.execute(
        "INSERT INTO messages VALUES (?,'conversations',?,2,?,?)",
        params![
            profile.key,
            DM,
            old_message["message_id"].as_str().unwrap(),
            old_message.to_string().as_bytes()
        ],
    )
    .unwrap();

    let projection = Projection::open(db, client()).unwrap();
    assert_session_unavailable(&projection, profile);
    assert!(!projection.credential_denied(profile).unwrap());
    assert_failure(
        projection.synchronize(profile).await,
        StatusCode::BAD_GATEWAY,
        "network_error",
    );
    projection.clean_shutdown().unwrap();
    drop(projection);

    let projection = Projection::open(Connection::open(&file).unwrap(), client()).unwrap();
    assert_session_unavailable(&projection, profile);
    online.store(true, Ordering::Relaxed);
    projection.synchronize(profile).await.unwrap();
    assert_eq!(
        projection.snapshot(profile, IDENTITY, None).unwrap()["actor"]["name"],
        "Verified Human"
    );
    assert_eq!(
        projection.snapshot(profile, PREPARATIONS, None).unwrap()["items"],
        json!([{"conversation_id":DM}])
    );
    let history = projection.snapshot(profile, &path(DM), None).unwrap();
    assert_eq!(history["items"].as_array().unwrap().len(), 1);
    assert_eq!(history["items"][0]["payload"]["text"], "synthetic");
}
