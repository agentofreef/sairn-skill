use super::super::{Kind, PAGE_SIZE, sequence_cursor};
use super::*;

fn directory(uri: &Uri, kind: Kind, item: Value) -> Response {
    let body = match uri.path() {
        "/v1/agent/status" => json!({"actor":{"type":"human","id":USER}}),
        "/v1/mobile/changes" => return StatusCode::NOT_FOUND.into_response(),
        route if route == kind.route() => list(vec![item]),
        "/v1/topics"
        | "/v1/dm"
        | "/v1/friends"
        | "/v1/agent/connections"
        | "/v1/conversations/reply-preparations" => list(vec![]),
        _ => panic!("unexpected sync request: {uri}"),
    };
    ok("human", body)
}

async fn clear_evicts_preview(invalidated: bool) {
    let clear_through = if invalidated { 1 } else { 2 };
    let phase = Arc::new(AtomicUsize::new(0));
    let upstream = upstream("human", {
        let phase = phase.clone();
        move |uri| {
            let phase = phase.load(Ordering::Relaxed);
            async move {
                match uri.path() {
                    "/v1/messages/recent" if phase == 0 => ok("human", json!({"threads":[
                        recent_thread(DM, DM, 1, vec![message(DM, 1, Utc::now())]),
                    ]})),
                    route if phase == 1 && route == path(DM) => {
                        assert_eq!(query(&uri)["cursor"], cursor(DM, 1));
                        ok("human", json!({"items":[], "sync_cursor":cursor(DM, clear_through), "cleared_through_sequence":clear_through}))
                    }
                    _ => directory(&uri, Kind::Conversations, json!({
                        "id":DM, "last_sequence":if phase == 0 { 1 } else { clear_through },
                        "last_message":{"text":"cleared text"},
                    })),
                }
            }
        }
    })
    .await;
    let projection = open_memory();
    let profile = &upstream.profile;
    let detail = format!("/v1/dm/{DM}");
    projection.synchronize(profile).await.unwrap();
    assert_eq!(
        projection.snapshot(profile, &detail, None).unwrap()["last_message"]["text"],
        "cleared text"
    );
    let watermark = projection
        .snapshot(profile, "/v1/mobile/changes", Some("kind=conversations"))
        .unwrap();
    if invalidated {
        projection
            .invalidate(profile, Some(("conversations", DM)))
            .unwrap();
        assert_failure(
            projection.snapshot(profile, &detail, None),
            StatusCode::FORBIDDEN,
            "insufficient_scope",
        );
    }

    for refresh in [1, 2] {
        phase.store(refresh, Ordering::Relaxed);
        projection.synchronize(profile).await.unwrap();
        let dm = projection.snapshot(profile, &detail, None).unwrap();
        assert_eq!(dm["cleared_through_sequence"], clear_through);
        assert_eq!(dm["last_message"], Value::Null);
        assert_eq!(
            projection.snapshot(profile, "/v1/dm", None).unwrap()["items"],
            json!([dm])
        );
        let history = projection.snapshot(profile, &path(DM), None).unwrap();
        assert_eq!(history["items"], json!([]));
        assert_eq!(history["cleared_through_sequence"], clear_through);
        let delta = projection
            .snapshot(
                profile,
                "/v1/mobile/changes",
                Some(&format!(
                    "kind=conversations&cursor={}",
                    watermark["cursor"].as_str().unwrap()
                )),
            )
            .unwrap();
        assert_eq!(delta["items"], json!([{"id":DM,"value":dm}]));
    }
}

#[tokio::test]
async fn history_clear_evicts_dm_preview_and_fences_lagging_directory() {
    clear_evicts_preview(false).await;
}

#[tokio::test]
async fn proxy_invalidation_rechecks_history_even_at_equal_tail() {
    clear_evicts_preview(true).await;
}

async fn revision_preserves_backlog(kind: Kind, revision_in_directory: bool, invalidated: bool) {
    let (id, conversation, field, revision, floor) = match kind {
        Kind::Topics => (TOPIC, TOPIC_CONVERSATION, "message_deletion_revision", 1, 0),
        Kind::Conversations => (DM, DM, "cleared_through_sequence", 7, 7),
        _ => unreachable!(),
    };
    let covered = 5;
    let tail = 112;
    let first_end = covered.max(floor) + PAGE_SIZE as i64;
    let phase = Arc::new(AtomicUsize::new(0));
    let upstream = upstream("human", {
        let phase = phase.clone();
        move |uri| {
            let phase = phase.load(Ordering::Relaxed);
            async move {
                let now = Utc::now();
                match uri.path() {
                    "/v1/messages/recent" if phase == 0 => ok("human", json!({"threads":[
                        recent_thread(id, conversation, covered, (1..=covered).map(|seq| message(conversation, seq, now)).collect()),
                    ]})),
                    route if phase > 0 && route == path(id) => {
                        let params = query(&uri);
                        assert!(!params.contains_key("latest"), "must not jump to the latest page");
                        let after = sequence_cursor(&params["cursor"], id).unwrap();
                        if phase == 1 && after == first_end {
                            return StatusCode::BAD_GATEWAY.into_response();
                        }
                        assert_eq!(after, if phase == 1 { covered } else { first_end });
                        let end = if phase == 1 { first_end } else { tail };
                        let items: Vec<_> = (after.max(floor) + 1..=end)
                            .map(|seq| message(conversation, seq, now))
                            .collect();
                        ok("human", json!({
                            "items":items, "sync_cursor":cursor(id, end),
                            "has_more":end < tail, "next_cursor":cursor(id, end),
                            field:revision,
                        }))
                    }
                    _ => directory(&uri, kind, json!({
                        "id":id, "conversation_id":conversation, "participant":true,
                        "last_sequence":if phase == 0 { covered } else { tail },
                        field:if phase > 0 && revision_in_directory { revision } else { 0 },
                    })),
                }
            }
        }
    })
    .await;
    let projection = open_memory();
    let profile = &upstream.profile;
    projection.synchronize(profile).await.unwrap();
    if invalidated {
        projection
            .invalidate(profile, Some((kind.name(), id)))
            .unwrap();
        assert_failure(
            projection.snapshot(profile, &path(id), None),
            StatusCode::FORBIDDEN,
            "insufficient_scope",
        );
    }
    phase.store(1, Ordering::Relaxed);
    assert_failure(
        projection.synchronize(profile).await,
        StatusCode::BAD_GATEWAY,
        "network_error",
    );
    let first = projection
        .snapshot(profile, &path(id), Some("limit=100"))
        .unwrap();
    assert_eq!(first["sync_cursor"], cursor(id, first_end));
    assert_eq!(first[field], revision);
    assert_eq!(first["items"][0]["sequence"], covered.max(floor) + 1);
    assert_eq!(first["items"].as_array().unwrap().len(), PAGE_SIZE);
    if kind == Kind::Topics {
        assert_eq!(first["previous_cursor"], cursor(id, covered + 1));
    } else {
        assert_eq!(first["has_previous"], false);
    }

    phase.store(2, Ordering::Relaxed);
    assert_eq!(
        projection.synchronize(profile).await.unwrap()["messages_fetched"],
        tail - first_end
    );
    let latest = projection.snapshot(profile, &path(id), None).unwrap();
    assert_eq!(latest["sync_cursor"], cursor(id, tail));
    let older = projection
        .snapshot(
            profile,
            &path(id),
            Some(&format!(
                "before={}&limit=100",
                latest["previous_cursor"].as_str().unwrap()
            )),
        )
        .unwrap();
    let actual = [older, latest]
        .iter()
        .flat_map(|page| page["items"].as_array().unwrap())
        .map(|item| item["sequence"].as_i64().unwrap())
        .collect::<Vec<_>>();
    assert_eq!(actual, (covered.max(floor) + 1..=tail).collect::<Vec<_>>());
}

#[tokio::test]
async fn directory_revision_resumes_topic_backlog() {
    revision_preserves_backlog(Kind::Topics, true, false).await;
}

#[tokio::test]
async fn history_revision_resumes_dm_backlog_above_clear_floor() {
    revision_preserves_backlog(Kind::Conversations, false, false).await;
}

#[tokio::test]
async fn proxy_invalidation_preserves_covered_history_position() {
    revision_preserves_backlog(Kind::Topics, true, true).await;
}
