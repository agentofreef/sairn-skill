use super::*;
use axum::body::to_bytes;
use axum::http::StatusCode;
use serde_json::{Value, json};

const HISTORY: &str = "/v1/topics/topic_nsh_fixture/messages?latest=true&limit=50";
const SHORT_HISTORY: &str = "/v1/topics/topic_nsh_fixture/messages?latest=true&limit=2";

fn request(path: &str, token: &str, actor: &str) -> Request<Body> {
    Request::get(path)
        .header("host", "agent-social.local")
        .header("authorization", format!("Bearer {token}"))
        .header("x-agent-social-api-base", "https://nsh-fixture.invalid")
        .header("x-agent-social-expect-actor", actor)
        .header("x-agent-social-local-read", "snapshot")
        .body(Body::empty())
        .unwrap()
}

async fn body(response: Response) -> Value {
    assert_eq!(response.headers()["x-agent-social-daemon-protocol"], "1");
    assert_eq!(response.headers()["cache-control"], "no-store");
    let body = to_bytes(response.into_body(), 16_384).await.unwrap();
    serde_json::from_slice(&body).unwrap()
}

#[tokio::test(flavor = "current_thread")]
async fn agent_and_human_read_the_same_database_snapshot() {
    let directory = tempfile::tempdir().unwrap();
    let database = super::open_database(directory.path()).unwrap();
    let expected = json!({"items":[{"message_id":"msg_replaced","sequence":12}]});
    database
        .execute(
            "UPDATE topic_snapshot SET body = ?1",
            [expected.to_string()],
        )
        .unwrap();
    let human = route(
        &database,
        "fixture-instance",
        request(HISTORY, "nsh-fixture-human", "human"),
    );
    assert_eq!(human.status(), StatusCode::OK);
    assert_eq!(human.headers()["x-agent-social-actor"], "human");
    let agent = route(
        &database,
        "fixture-instance",
        request(SHORT_HISTORY, super::AGENT_TOKEN, "agent"),
    );
    assert_eq!(agent.status(), StatusCode::OK);
    assert_eq!(agent.headers()["x-agent-social-actor"], "agent");
    assert_eq!(body(human).await, expected);
    assert_eq!(body(agent).await, expected);
}

#[tokio::test(flavor = "current_thread")]
async fn history_requires_matching_credential_actor_origin_and_snapshot_mode() {
    let database = Connection::open_in_memory().unwrap();
    let wrong_token = request(HISTORY, "wrong", "human");
    let wrong_actor = request(HISTORY, super::AGENT_TOKEN, "human");
    let mut wrong_base = request(HISTORY, "nsh-fixture-human", "human");
    wrong_base.headers_mut().insert(
        "x-agent-social-api-base",
        "https://other.invalid".parse().unwrap(),
    );
    for rejected in [wrong_token, wrong_actor, wrong_base] {
        let response = route(&database, "fixture-instance", rejected);
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
        assert_eq!(
            response.headers()["x-agent-social-error-code"],
            "unauthorized"
        );
        assert_eq!(body(response).await["error"]["code"], "unauthorized");
    }
    let mut online = request(HISTORY, "nsh-fixture-human", "human");
    online.headers_mut().remove("x-agent-social-local-read");
    let response = route(&database, "fixture-instance", online);
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        response.headers()["x-agent-social-error-code"],
        "snapshot_required"
    );
    assert_eq!(body(response).await["error"]["code"], "snapshot_required");
}
