use super::*;
use serde_json::{Value, json};

const OWNER: &str = "usr_aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const PEER: &str = "usr_bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
const OTHER: &str = "usr_cccccccccccccccccccccccccccccccc";
const AGENT: &str = "agtc_aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const SIBLING: &str = "agtc_bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
const PRIMARY: &str = "topic_aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const EXTRA: &str = "topic_bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
const THREAD: &str = "conv_aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const OTHER_THREAD: &str = "conv_bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
const MESSAGE: &str = "msg_aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const OTHER_MESSAGE: &str = "msg_bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
const EVENT: &str = "evt_aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const NEXT_EVENT: &str = "evt_bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
const JOINED: &str = "2026-12-01T10:00:00Z";
const GRANTED: &str = "2026-12-01T10:02:00.123400Z";
const CREATED: &str = "2026-12-01T10:03:00Z";
const ROTATED: &str = "2026-12-01T10:04:00Z";

fn time(value: &str) -> DateTime<Utc> {
    DateTime::parse_from_rfc3339(value).unwrap().to_utc()
}

fn enrollment() -> Enrollment {
    Enrollment::new(
        OWNER,
        AGENT,
        PRIMARY,
        "fixture-agent",
        &std::env::temp_dir().join("fixture-worktree"),
    )
    .unwrap()
}

fn wire(kind: &str, data: Value) -> Value {
    json!({
        "event_id": EVENT, "sequence": 42, "type": kind, "version": "1.0",
        "created_at": CREATED, "recipient": {"user_id": OWNER}, "data": data,
    })
}

fn topic(topic_id: &str) -> Value {
    wire(
        TOPIC_EVENT,
        json!({"topic_id": topic_id, "conversation_id": THREAD, "message_id": MESSAGE}),
    )
}

fn dm() -> Value {
    wire(
        DIRECT_EVENT,
        json!({"conversation_id": THREAD, "message_id": MESSAGE, "target_agent_id": AGENT}),
    )
}

fn external_dm(generation: &str) -> Value {
    let mut event = dm();
    event["data"]["peer_user_id"] = json!(PEER);
    event["data"]["membership_since"] = json!(generation);
    event
}

fn parse(value: Value) -> Result<InboxEvent, Rejection> {
    InboxEvent::parse(&serde_json::to_vec(&value).unwrap())
}

fn topic_generation(participation: &str, grant: Option<&str>) -> Generation {
    Generation::Topic {
        participation_since: time(participation),
        grant_started_at: grant.map(time),
    }
}

fn dm_generation(grant: Option<&str>) -> Generation {
    Generation::Direct {
        membership_since: grant.map(time),
    }
}

fn access(event: &InboxEvent, active: Option<Generation>) -> RouteAccess<'_> {
    RouteAccess::Verified {
        connection_id: AGENT,
        lane: event.lane(),
        active,
    }
}

fn ready<Result>(decision: Decision<Result>) -> Result {
    let Decision::Ready(value) = decision else {
        panic!("expected admission or trigger")
    };
    value
}

fn source(actor: &str, text: &str) -> Value {
    json!({
        "message_id": MESSAGE, "conversation_id": THREAD, "sequence": 3, "actor_type": "human",
        "authorship": "human_authored", "actor_id": actor, "principal_user_id": actor,
        "payload": {"text": text},
    })
}

fn trigger(admission: &Admission, message: Value, policy: ReplyPolicy) -> Decision<Trigger> {
    admission.trigger(&serde_json::from_value(message).unwrap(), policy)
}

#[test]
fn accepts_only_schema_shaped_durable_envelopes() {
    let mut document = topic(PRIMARY);
    document["topic_id"] = json!(PRIMARY);
    let event = parse(document.clone()).unwrap();
    assert_eq!(
        (event.id(), event.sequence(), event.message_id()),
        (EVENT, 42, MESSAGE)
    );
    assert_eq!(
        event.lane(),
        Lane::Topic {
            topic_id: PRIMARY,
            conversation_id: THREAD
        }
    );

    for (field, value) in [
        ("event_id", json!("evt_../escape")),
        ("sequence", json!(0)),
        ("version", json!("1.1")),
        ("created_at", json!("2026-12-01T10:03:00+00:00")),
        ("topic_id", json!(EXTRA)),
        ("topic_id", Value::Null),
    ] {
        let mut invalid = document.clone();
        invalid[field] = value;
        assert_eq!(parse(invalid), Err(Rejection::MalformedEvent), "{field}");
    }
    document["type"] = json!("inbox.wake");
    assert_eq!(parse(document), Err(Rejection::UnsupportedEvent));
    let mut unrelated = dm();
    unrelated["type"] = json!("dm.message.created");
    assert!(parse(unrelated).is_err());
    let mut missing_route = topic(PRIMARY);
    missing_route["data"]
        .as_object_mut()
        .unwrap()
        .remove("conversation_id");
    assert_eq!(parse(missing_route), Err(Rejection::MalformedEvent));
    let mut mixed_route = dm();
    mixed_route["data"]["topic_id"] = json!(PRIMARY);
    assert_eq!(parse(mixed_route), Err(Rejection::MalformedEvent));
    let duplicate = topic(PRIMARY).to_string().replace(
        "\"message_id\":",
        &format!("\"message_id\":\"{OTHER_MESSAGE}\",\"message_id\":"),
    );
    assert_eq!(
        InboxEvent::parse(duplicate.as_bytes()),
        Err(Rejection::MalformedEvent)
    );
    let mut padded = topic(PRIMARY).to_string().into_bytes();
    padded.resize(MAX_EVENT_BYTES, b' ');
    assert_eq!(InboxEvent::parse(&padded), Err(Rejection::MalformedEvent));
}

#[test]
fn only_legacy_or_explicit_owner_dm_may_omit_generation() {
    let enrollment = enrollment();
    let legacy = parse(dm()).unwrap();
    let mut document = dm();
    document["data"]["peer_user_id"] = json!(OWNER);
    assert_eq!(parse(document.clone()), Ok(legacy.clone()));
    let decision = admit(
        &enrollment,
        &legacy,
        access(&legacy, Some(dm_generation(None))),
        None,
    );
    let admission = ready(decision);
    assert_eq!(
        admission.event().lane(),
        Lane::Direct {
            peer_id: OWNER,
            conversation_id: THREAD
        }
    );
    assert_eq!(
        ready(trigger(
            &admission,
            source(OWNER, "  owner request  "),
            ReplyPolicy::OwnerOnly
        ))
        .text,
        "owner request"
    );

    document["data"]["membership_since"] = json!(GRANTED);
    assert_eq!(parse(document), Err(Rejection::InvalidGeneration));
    let mut document = dm();
    document["data"]["membership_since"] = json!(GRANTED);
    assert_eq!(parse(document), Err(Rejection::InvalidGeneration));
    let mut document = dm();
    document["data"]["peer_user_id"] = json!(PEER);
    assert_eq!(parse(document), Err(Rejection::InvalidGeneration));
}

#[test]
fn forged_or_crossed_routes_never_turn_into_discard_even_when_inactive() {
    let enrollment = enrollment();
    let mut wrong_owner = dm();
    wrong_owner["recipient"]["user_id"] = json!(OTHER);
    let mut wrong_target = dm();
    wrong_target["data"]["target_agent_id"] = json!(SIBLING);
    let mut wrong_mention = topic(PRIMARY);
    wrong_mention["data"]["reply_requested_from"] = json!(SIBLING);
    for (document, reason) in [
        (wrong_owner, Rejection::WrongOwner),
        (wrong_target, Rejection::WrongTarget),
        (wrong_mention, Rejection::WrongTarget),
    ] {
        assert_eq!(
            admit(
                &enrollment,
                &parse(document).unwrap(),
                RouteAccess::Unavailable,
                None
            ),
            Decision::Reject(reason)
        );
    }
    let event = parse(external_dm(GRANTED)).unwrap();
    assert_eq!(
        admit(&enrollment, &event, RouteAccess::Unavailable, None),
        Decision::Retry
    );
    for (connection_id, lane) in [
        (SIBLING, event.lane()),
        (
            AGENT,
            Lane::Direct {
                peer_id: OTHER,
                conversation_id: THREAD,
            },
        ),
        (
            AGENT,
            Lane::Direct {
                peer_id: PEER,
                conversation_id: OTHER_THREAD,
            },
        ),
        (
            AGENT,
            Lane::Topic {
                topic_id: PRIMARY,
                conversation_id: THREAD,
            },
        ),
    ] {
        let other = RouteAccess::Verified {
            connection_id,
            lane,
            active: None,
        };
        assert_eq!(
            admit(&enrollment, &event, other, None),
            Decision::Reject(Rejection::RouteMismatch)
        );
    }
    assert_eq!(
        admit(&enrollment, &event, access(&event, None), None),
        Decision::DiscardStale
    );
}

#[test]
fn external_dm_rechecks_immutable_generation_against_exact_source() {
    let enrollment = enrollment();
    assert_eq!(
        parse(external_dm("2026-12-01T10:02:00.1234000001Z")),
        Err(Rejection::MalformedEvent)
    );
    let event = parse(external_dm(GRANTED)).unwrap();
    let equivalent = dm_generation(Some("2026-12-01T10:02:00.1234Z"));
    let admission = ready(admit(
        &enrollment,
        &event,
        access(&event, Some(equivalent)),
        None,
    ));
    assert_eq!(admission.generation(), equivalent);
    let mut exact = source(PEER, "  peer request  ");
    assert_eq!(
        trigger(&admission, exact.clone(), ReplyPolicy::OwnerOnly),
        Decision::Retry
    );
    exact["membership_since"] = json!(GRANTED);
    assert_eq!(
        ready(trigger(&admission, exact.clone(), ReplyPolicy::OwnerOnly)),
        Trigger {
            message_sequence: 3,
            text: "peer request".into()
        }
    );

    let mut crossed = exact.clone();
    crossed["actor_id"] = json!(OTHER);
    crossed["principal_user_id"] = json!(OTHER);
    assert_eq!(
        trigger(&admission, crossed, ReplyPolicy::OwnerOnly),
        Decision::Reject(Rejection::InvalidActor)
    );
    exact["membership_since"] = json!(ROTATED);
    assert_eq!(
        trigger(&admission, exact, ReplyPolicy::OwnerOnly),
        Decision::DiscardStale
    );
    for current in [ROTATED, "2026-12-01T10:02:00.123400001Z"] {
        let rotated = access(&event, Some(dm_generation(Some(current))));
        assert_eq!(
            admit(&enrollment, &event, rotated, Some(&admission)),
            Decision::DiscardStale
        );
    }

    let mut next = external_dm(ROTATED);
    next["event_id"] = json!(NEXT_EVENT);
    let next = parse(next).unwrap();
    let fresh = ready(admit(
        &enrollment,
        &next,
        access(&next, Some(dm_generation(Some(ROTATED)))),
        None,
    ));
    assert_eq!(fresh.event().lane(), admission.event().lane());
    assert_ne!(fresh.generation(), admission.generation());
    assert_ne!(fresh.idempotency_key(), admission.idempotency_key());
}

#[test]
fn topic_checks_exact_topic_and_pins_both_participation_and_extra_grant() {
    let enrollment = enrollment();
    let event = parse(topic(EXTRA)).unwrap();
    let wrong_topic = RouteAccess::Verified {
        connection_id: AGENT,
        lane: Lane::Topic {
            topic_id: PRIMARY,
            conversation_id: THREAD,
        },
        active: None,
    };
    assert_eq!(
        admit(&enrollment, &event, wrong_topic, None),
        Decision::Reject(Rejection::RouteMismatch)
    );
    let generation = topic_generation(JOINED, Some(CREATED));
    let admission = ready(admit(
        &enrollment,
        &event,
        access(&event, Some(generation)),
        None,
    ));
    assert_eq!(admission.generation(), generation);
    for generation in [
        topic_generation(JOINED, None),
        topic_generation(JOINED, Some(ROTATED)),
        topic_generation(ROTATED, Some(GRANTED)),
    ] {
        assert_eq!(
            admit(&enrollment, &event, access(&event, Some(generation)), None),
            Decision::DiscardStale
        );
    }
    let changed_before_event = access(&event, Some(topic_generation(GRANTED, Some(CREATED))));
    assert!(matches!(
        admit(
            &enrollment,
            &event,
            access(&event, Some(topic_generation(GRANTED, Some(CREATED)))),
            None
        ),
        Decision::Ready(_)
    ));
    assert_eq!(
        admit(&enrollment, &event, changed_before_event, Some(&admission)),
        Decision::DiscardStale
    );
}

#[test]
fn only_exact_source_and_authoritative_request_can_trigger() {
    let enrollment = enrollment();
    let mut tagged = topic(PRIMARY);
    tagged["data"]["reply_requested_from"] = json!(AGENT);
    let event = parse(tagged).unwrap();
    let admission = ready(admit(
        &enrollment,
        &event,
        access(&event, Some(topic_generation(JOINED, None))),
        None,
    ));
    let mut exact = source(PEER, "question");
    exact["reply_request"] = json!({"type": "agent", "id": AGENT, "name": "Fixture"});
    exact["payload"]["title"] = json!("Subject");
    assert_eq!(
        trigger(&admission, exact.clone(), ReplyPolicy::OwnerOnly),
        Decision::Ignore
    );
    assert_eq!(
        ready(trigger(
            &admission,
            exact.clone(),
            ReplyPolicy::DirectedTopic
        ))
        .text,
        "Subject\nquestion"
    );
    assert_eq!(
        trigger(&admission, exact.clone(), ReplyPolicy::Disabled),
        Decision::Ignore
    );
    let mut answered = exact.clone();
    answered["reply_request"]["answered_by"] = json!(OTHER_MESSAGE);
    assert_eq!(
        trigger(&admission, answered, ReplyPolicy::DirectedTopic),
        Decision::DiscardStale
    );
    let mut mismatched = exact.clone();
    mismatched["reply_request"]["id"] = json!(SIBLING);
    assert_eq!(
        trigger(&admission, mismatched, ReplyPolicy::DirectedTopic),
        Decision::Ignore
    );
    for (field, invalid) in [
        ("message_id", json!(OTHER_MESSAGE)),
        ("conversation_id", json!(OTHER_THREAD)),
        ("sequence", json!(0)),
    ] {
        let mut forged = exact.clone();
        forged[field] = invalid;
        assert_eq!(
            trigger(&admission, forged, ReplyPolicy::DirectedTopic),
            Decision::Reject(Rejection::RouteMismatch)
        );
    }
    let mut invalid_principal = exact.clone();
    invalid_principal["principal_user_id"] = json!(OTHER);
    assert_eq!(
        trigger(&admission, invalid_principal, ReplyPolicy::DirectedTopic),
        Decision::Reject(Rejection::InvalidActor)
    );
    for actor in [AGENT, SIBLING] {
        let mut automated = exact.clone();
        automated["actor_id"] = json!(actor);
        automated["actor_type"] = json!("agent");
        assert_eq!(
            trigger(&admission, automated.clone(), ReplyPolicy::DirectedTopic),
            Decision::Ignore
        );
        automated["authorship"] = json!("agent_sent");
        assert_eq!(
            trigger(&admission, automated.clone(), ReplyPolicy::OwnerOnly),
            Decision::Ignore
        );
        let result = trigger(&admission, automated.clone(), ReplyPolicy::DirectedTopic);
        if actor == AGENT {
            assert_eq!(result, Decision::Ignore);
        } else {
            assert_eq!(ready(result).text, "Subject\nquestion");
            automated["reply_request"]["answered_by"] = json!(OTHER_MESSAGE);
            assert_eq!(
                trigger(&admission, automated.clone(), ReplyPolicy::DirectedTopic),
                Decision::DiscardStale
            );
            automated["reply_request"] = Value::Null;
            assert_eq!(
                trigger(&admission, automated, ReplyPolicy::DirectedTopic),
                Decision::Ignore
            );
        }
    }
    exact["authorship"] = json!("system_generated");
    assert_eq!(
        trigger(&admission, exact, ReplyPolicy::DirectedTopic),
        Decision::Ignore
    );
}

#[test]
fn only_exact_owner_command_triggers_in_default_topic_policy() {
    let enrollment = enrollment();
    let event = parse(topic(PRIMARY)).unwrap();
    let admission = ready(admit(
        &enrollment,
        &event,
        access(&event, Some(topic_generation(JOINED, None))),
        None,
    ));
    for command in [
        "/agent fixture-agent  hello  ",
        "/claude fixture-agent hello",
    ] {
        assert_eq!(
            ready(trigger(
                &admission,
                source(OWNER, command),
                ReplyPolicy::OwnerOnly
            ))
            .text,
            "hello"
        );
    }
    for (actor, command) in [
        (PEER, "/agent fixture-agent hello"),
        (OWNER, "quote /agent fixture-agent hello"),
        (OWNER, "/agent fixture-agent-extra hello"),
        (OWNER, "/agent fixture-agent"),
    ] {
        assert_eq!(
            trigger(&admission, source(actor, command), ReplyPolicy::OwnerOnly),
            Decision::Ignore
        );
    }
    assert_eq!(
        trigger(
            &admission,
            source(OWNER, "/agent fixture-agent hello"),
            ReplyPolicy::DirectedTopic
        ),
        Decision::Ignore
    );
    let marker = format!("as_{}_{}", 'a', "f".repeat(43));
    assert_eq!(
        trigger(
            &admission,
            source(OWNER, &format!("/agent fixture-agent {marker}")),
            ReplyPolicy::OwnerOnly
        ),
        Decision::Ignore
    );
    assert_eq!(
        redact_credentials(&format!("前{marker}后")),
        "前[credential omitted]后"
    );
}

#[test]
fn replay_keeps_idempotency_key_and_rejects_drift_without_using_sequence_as_identity() {
    let enrollment = enrollment();
    let wire = external_dm(GRANTED);
    let event = parse(wire.clone()).unwrap();
    let generation = Some(dm_generation(Some(GRANTED)));
    let first = ready(admit(&enrollment, &event, access(&event, generation), None));
    assert_eq!(
        first.worktree(),
        std::env::temp_dir().join("fixture-worktree")
    );
    assert_eq!(first.idempotency_key(), format!("runtime-{EVENT}"));
    let mut replay = wire.clone();
    replay["data"]["membership_since"] = json!("2026-12-01T10:02:00.1234Z");
    let replay = parse(replay).unwrap();
    assert_eq!(
        ready(admit(
            &enrollment,
            &replay,
            access(&replay, generation),
            Some(&first)
        )),
        first
    );
    let mut drift = wire.clone();
    drift["data"]["message_id"] = json!(OTHER_MESSAGE);
    let drift = parse(drift).unwrap();
    assert_eq!(
        admit(
            &enrollment,
            &drift,
            access(&drift, generation),
            Some(&first)
        ),
        Decision::Reject(Rejection::ConflictingEvent)
    );
    let moved = Enrollment::new(
        OWNER,
        AGENT,
        PRIMARY,
        "fixture-agent",
        &std::env::temp_dir().join("different-worktree"),
    )
    .unwrap();
    assert_eq!(
        admit(&moved, &event, access(&event, generation), Some(&first)),
        Decision::Reject(Rejection::EnrollmentChanged)
    );

    let mut older = wire;
    older["event_id"] = json!(NEXT_EVENT);
    older["sequence"] = json!(40);
    let older = parse(older).unwrap();
    assert_eq!(
        admit(
            &enrollment,
            &older,
            access(&older, generation),
            Some(&first)
        ),
        Decision::Retry
    );
    let older = ready(admit(&enrollment, &older, access(&older, generation), None));
    assert!(older.event().sequence() < first.event().sequence());
    assert_ne!(older.idempotency_key(), first.idempotency_key());
}
