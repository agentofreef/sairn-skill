use super::*;

async fn respond(State(fixture): State<Arc<Mutex<Fixture>>>, request: Request<Body>) -> Response {
    assert_eq!(request.uri().path(), "/v1/chat/completions");
    assert_eq!(
        request.headers()[header::AUTHORIZATION],
        format!("Bearer {PROVIDER_KEY}")
    );
    let bytes = to_bytes(request.into_body(), 1 << 20).await.unwrap();
    let body: Value = serde_json::from_slice(&bytes).unwrap();
    let mut state = fixture.lock().unwrap();
    state.provider_requests += 1;
    let index = state.processed;
    let (_, prompt, reply) = state.turn(index);
    let history = body["messages"].to_string();
    assert!(history.contains(prompt));
    for earlier in 0..index {
        let (_, previous, answer) = state.turn(earlier);
        assert!(!history.contains(previous) && !history.contains(answer));
    }
    for private in [
        PROVIDER_KEY,
        TOKEN,
        "not authorized for sharing",
        "/private/tmp/as-it-",
    ] {
        assert!(!history.contains(private));
    }
    if index < 3 {
        assert!(history.contains("project-read"));
        let tools = body["tools"].as_array().unwrap();
        assert_eq!(tools.len(), 2);
        for allowed in ["project_list", "project_read"] {
            assert!(tools.iter().any(|tool| tool["function"]["name"] == allowed));
        }
        if state.tool_step == 0 {
            assert!(!history.contains(reply));
            state.tool_step = 1;
            let delta = json!({"tool_calls":[{"index":0,"id":format!("read_{index}"),"type":"function",
                "function":{"name":"project_read","arguments":json!({"path":"src/current.txt"}).to_string()}}]});
            return completion_stream(state.provider_requests, delta, "tool_calls", MODEL);
        }
        let result = body["messages"].as_array().unwrap().last().unwrap();
        assert_eq!(result["role"], "tool");
        assert!(result["content"].as_str().unwrap().contains(reply));
    } else {
        assert!(!history.contains("project-read"));
        assert!(body["tools"].is_null() || body["tools"] == json!([]));
    }
    state.tool_step = 0;
    state.model_requests += 1;
    completion_stream(
        state.provider_requests,
        json!({"content":reply}),
        "stop",
        MODEL,
    )
}

#[tokio::test]
#[ignore = "requires test CLI, native Worker, official Jcode and a fresh private AGENT_SOCIAL_CONFIG_DIR"]
async fn peer_dm_and_topic_read_current_files_until_owner_revokes() {
    let cli = executable("AGENT_SOCIAL_TEST_CLI");
    let worker = executable("AGENT_SOCIAL_TEST_WORKER");
    let jcode = executable("AGENT_SOCIAL_TEST_JCODE");
    let config = executable("AGENT_SOCIAL_CONFIG_DIR");
    ipc::private_dir(&config, false).unwrap();
    assert!(fs::read_dir(&config).unwrap().next().is_none());
    let runtime = directory();
    let secrets = directory();
    let project = directory();
    require_official_jcode(&jcode, directory().path()).await;
    let fixture = Arc::new(Mutex::new(Fixture {
        live: true,
        ..Fixture::default()
    }));
    let (base, mut api) = upstream(Router::new().fallback(saas).with_state(fixture.clone())).await;
    let (url, mut model) =
        upstream(Router::new().fallback(respond).with_state(fixture.clone())).await;
    let provider = secrets.path().join("fixture.env");
    let settings = |host: &str| {
        format!("OPENAI_BASE_URL={host}/v1\nOPENAI_TOKEN={PROVIDER_KEY}\nJCODE_MODEL={MODEL}\n")
    };
    private_write(&provider, settings("https://provider.invalid").as_bytes());
    ipc::Sessions::current()
        .unwrap()
        .write(
            &base,
            &ipc::Session {
                token: HUMAN.to_owned(),
                expires_at: EXPIRES.parse().unwrap(),
            },
        )
        .unwrap();
    let local = Local::with_agents(
        runtime.path(),
        Agents::with_test_worker(runtime.path().into(), worker),
    );
    let command = || {
        let mut command = Command::new(&cli);
        command
            .env_clear()
            .env("AGENT_SOCIAL_CONFIG_DIR", &config)
            .env("AGENT_SOCIAL_DAEMON_STATE_DIR", runtime.path())
            .env("AGENT_SOCIAL_API_URL", &base)
            .kill_on_drop(true);
        command
    };
    let created = command()
        .args([
            "agent",
            "create",
            "--id",
            ALIAS,
            "--name",
            "Jcode Fixture",
            "--description",
            DESCRIPTION,
            "--topic-id",
            TOPIC,
            "--project-read",
        ])
        .arg(project.path())
        .arg("--jcode")
        .arg(&jcode)
        .arg("--jcode-env-file")
        .arg(&provider)
        .arg("--json")
        .output()
        .await
        .unwrap();
    assert!(
        created.status.success(),
        "{}",
        String::from_utf8_lossy(&created.stderr)
    );
    let receipt: Value = serde_json::from_slice(&created.stdout).unwrap();
    assert_eq!(receipt["workspace_access"], "project-read");
    assert_eq!(receipt["workspace"], json!(project.path()));
    assert!(fs::read_dir(project.path()).unwrap().next().is_none());
    let sync = owner_request(&local, &base, Method::POST, "/local/v1/sync");
    ok_json(sync.send().await.unwrap()).await;
    let revision =
        inspect_workspace(&local, &base, project.path(), "live", "project-read", true).await;
    let checkout = runtime.path().join(format!("worktree-{ALIAS}"));
    assert!(!checkout.exists());
    fs::write(&provider, settings(&url)).unwrap();
    fs::create_dir(project.path().join("src")).unwrap();
    fs::write(project.path().join(".env"), "not authorized for sharing").unwrap();
    let daemon = local.state.clone();
    let supervisor = tokio::spawn(async move { daemon.maintenance_loop().await });
    let completed = timeout(Duration::from_secs(70), async {
        for index in 0..4 {
            if index < 3 {
                let text = fixture.lock().unwrap().turn(index).2;
                fs::write(project.path().join("src/current.txt"), text).unwrap();
                assert_eq!(fs::read_dir(project.path()).unwrap().count(), 2);
                if index == 2 {
                    fixture.lock().unwrap().replace_after_send =
                        Some((project.path().to_owned(), secrets.path().join("offline")));
                }
            } else {
                assert!(fixture.lock().unwrap().replace_after_send.is_none());
                assert!(secrets.path().join("offline/src/current.txt").is_file());
                fs::remove_dir(project.path()).unwrap();
                let revoked = command()
                    .args(["agent", "access", "--id", ALIAS, "--revoke", "--json"])
                    .output()
                    .await
                    .unwrap();
                assert!(
                    revoked.status.success(),
                    "{}",
                    String::from_utf8_lossy(&revoked.stderr)
                );
                assert!(
                    inspect_workspace(&local, &base, &checkout, "unlinked", "read-only", false)
                        .await
                        > revision
                );
            }
            fixture.lock().unwrap().offered = index + 1;
            wait_until_idle(&fixture, index + 1).await?;
        }
        Ok::<_, &'static str>(())
    })
    .await;
    supervisor.abort();
    let _ = supervisor.await;
    local
        .state
        .agents
        .stop_workers(
            Instant::now() + Duration::from_secs(3),
            Instant::now() + DEADLINE,
        )
        .await
        .unwrap();
    local.shutdown().await;
    api.shutdown().await;
    model.shutdown().await;
    assert!(matches!(completed, Ok(Ok(()))), "{completed:?} {fixture:?}");
    assert_eq!(fixture.lock().unwrap().provider_requests, 7);
    assert!(!checkout.exists());
}
