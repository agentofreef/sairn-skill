use super::*;
use axum::{Json, Router, response::IntoResponse};
use ipc::windows::create_private_file;
use std::{process::Command, sync::Arc};

const OWNER: &str = "usr_01010101010101010101010101010101";
const CONNECTION: &str = "agtc_02020202020202020202020202020202";
const TOPIC: &str = "topic_03030303030303030303030303030303";
const TOKEN: &str = "as_a_AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";

#[derive(Default)]
struct Provisioning {
    grant: Value,
    mentions: usize,
}

fn api(state: Arc<Mutex<Provisioning>>) -> Router {
    Router::new().fallback(move |request: Request<Body>| {
        let state = state.clone();
        async move {
            let (parts, body) = request.into_parts();
            let actor = if parts.headers[header::AUTHORIZATION] == format!("Bearer {TOKEN}") {
                "agent"
            } else {
                assert_eq!(parts.headers[header::AUTHORIZATION], "Bearer as_h_owner");
                "human"
            };
            assert_eq!(parts.headers[ipc::EXPECT_ACTOR], actor);
            let bytes = to_bytes(body, BODY_LIMIT).await.unwrap();
            let mut state = state.lock().unwrap();
            let topic = format!("/v1/topics/{TOPIC}");
            let grant = format!("{GRANTS}/{CONNECTION}");
            let reply = match (parts.method, parts.uri.path()) {
                (Method::GET, IDENTITY) if actor == "agent" => Json(json!({"actor":{
                    "type":"agent","id":CONNECTION,"topic_id":TOPIC,"scopes":LAUNCH_SCOPES
                }}))
                .into_response(),
                (Method::GET, IDENTITY) => {
                    Json(json!({"actor":{"type":"human","id":OWNER}})).into_response()
                }
                (Method::GET, path) if path == topic => {
                    Json(json!({"id":TOPIC,"state":"open","participant":true})).into_response()
                }
                (Method::POST, GRANTS) => {
                    assert!(state.grant.is_null(), "duplicate grant");
                    state.grant = serde_json::from_slice(&bytes).unwrap();
                    state.grant["id"] = json!(CONNECTION);
                    state.grant["expires_at"] = json!("2099-01-01T00:00:00Z");
                    let mut issued = state.grant.clone();
                    issued["token"] = json!(TOKEN);
                    (StatusCode::CREATED, Json(issued)).into_response()
                }
                (Method::GET, GRANTS) => {
                    Json(json!({"items":[state.grant],"has_more":false})).into_response()
                }
                (Method::POST, path) if path == format!("{grant}/subscription") => {
                    assert!(state.grant["subscription"].is_null());
                    state.grant["subscription"] = serde_json::from_slice(&bytes).unwrap();
                    StatusCode::NO_CONTENT.into_response()
                }
                (Method::PUT, path) if path == format!("{grant}/device") => {
                    assert!(state.grant["device"].is_null());
                    let data: Value = serde_json::from_slice(&bytes).unwrap();
                    state.grant["device"] = json!({"id":data["device_id"]});
                    Json(state.grant["device"].clone()).into_response()
                }
                (Method::GET, path) if path == format!("{topic}/mentions") => {
                    state.mentions += 1;
                    if state.mentions == 1 {
                        return StatusCode::BAD_GATEWAY.into_response();
                    }
                    Json(json!({"items":[{"id":CONNECTION,"type":"agent"}]})).into_response()
                }
                (Method::GET, "/v1/agent/events/status") => Json(json!({
                    "subscribed":true,"types":INBOX_TYPES,"webhook_configured":false,
                    "checkpoint_sequence":0,"expired_through":0,
                    "checkpoint":URL_SAFE_NO_PAD.encode(format!("{CONNECTION}:0"))
                }))
                .into_response(),
                _ => panic!("unexpected registration route"),
            };
            ([(ipc::ACTOR, actor)], reply).into_response()
        }
    })
}

#[tokio::test]
#[ignore = "requires SAIRN_TEST_WORKER_WINDOWS pointing to a built worker candidate and Git for Windows"]
async fn windows_registration_recovers_after_502_without_reissuing_the_grant() {
    let fixture = tempfile::tempdir().unwrap();
    let root = fixture.path().canonicalize().unwrap();
    let state = root.join("runtime");
    let config = root.join("config");
    let repo = root.join("项目 with spaces");
    for directory in [&state, &config, &repo] {
        ipc::private_dir(directory, true).unwrap();
    }
    for args in [
        &["init", "--template=", "-b", "main"][..],
        &[
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=user@example.invalid",
            "commit",
            "--allow-empty",
            "--no-gpg-sign",
            "-m",
            "Baseline",
        ],
    ] {
        assert!(
            Command::new("git.exe")
                .current_dir(&repo)
                .env("GIT_CONFIG_GLOBAL", "NUL")
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .args(["-c", "core.hooksPath=NUL"])
                .args(args)
                .output()
                .unwrap()
                .status
                .success()
        );
    }
    let worker = config.join("worker.exe");
    let binary = config.join("jcode.exe");
    let provider = config.join("provider.env");
    let candidate = std::env::var_os("SAIRN_TEST_WORKER_WINDOWS").unwrap();
    io::copy(
        &mut fs::File::open(candidate).unwrap(),
        &mut create_private_file(&worker).unwrap(),
    )
    .unwrap();
    create_private_file(&binary)
        .unwrap()
        .write_all(b"fixture only")
        .unwrap();
    create_private_file(&provider).unwrap().write_all(b"OPENAI_TOKEN=fixture-only\nOPENAI_BASE_URL=https://models.example/v1\nJCODE_MODEL=test\n").unwrap();
    let mut agents = Agents::new(state.clone());
    agents.worker.executable = Some(worker);
    let provisioned = Arc::new(Mutex::new(Provisioning::default()));
    let router = api(provisioned.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let profile = Profile::new(&base, "as_h_owner").unwrap();
    ipc::Sessions::at(config.clone())
        .write(
            &base,
            &ipc::Session {
                token: profile.token.clone(),
                expires_at: "2098-01-01T00:00:00Z".parse().unwrap(),
            },
        )
        .unwrap();
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let projection = Projection::open(
        Connection::open(state.join("fixture.sqlite")).unwrap(),
        client.clone(),
    )
    .unwrap();
    let create = || {
        let body = json!({"options":{"id":"sample","description":"读书助手","topicId":TOPIC,
            "repo":repo,"harness":"jcode","jcode":binary,"jcodeEnvFile":provider,"workspaceRead":true}});
        let request = Request::post(format!("{MANAGED_PATH}create"))
            .header(header::CONTENT_TYPE, "application/json")
            .header(ipc::EXPECT_ACTOR, "human")
            .body(Body::from(body.to_string()))
            .unwrap();
        agents.manage_with_cli_config(&projection, &client, &profile, request, Some(&config))
    };
    let failure = create().await.unwrap_err();
    assert_eq!(failure.code, "agent_management_unconfirmed", "{failure:?}");
    assert_eq!(
        failure.registration,
        Some(RegistrationStage::VerifyMention),
        "{failure:?}"
    );
    assert_eq!(
        failure.cause,
        ipc::RegistrationCause::ApiResponse {
            upstream_status: 502
        }
    );
    assert_eq!(provisioned.lock().unwrap().mentions, 1);
    assert!(!state.join("managed-agents.json").exists());
    let receipt = create().await.unwrap();
    assert_eq!(receipt["connection_id"], CONNECTION);
    assert_eq!(receipt["workspace_access"], "workspace-read");
    assert_eq!(receipt["workspace"], json!(state.join("worktree-sample")));
    assert_eq!(create().await.unwrap(), receipt);
    server.abort();
}
