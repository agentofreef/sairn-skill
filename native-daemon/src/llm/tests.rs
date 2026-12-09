use super::*;

fn write_env_file(store: &Store, raw: &str) {
    ipc::private_dir(store.directory(), true).unwrap();
    #[cfg(unix)]
    let mut file = tempfile::NamedTempFile::new_in(store.directory()).unwrap();
    #[cfg(windows)]
    let mut file = tempfile::Builder::new()
        .make_in(store.directory(), ipc::windows::create_private_file)
        .unwrap();
    file.write_all(raw.as_bytes()).unwrap();
    file.persist(store.env_file()).unwrap();
}

#[test]
fn saved_jcode_model_wins_without_copying_the_environment_key() {
    let directory = tempfile::tempdir().unwrap();
    let store = Store::at(directory.path().join("config"));
    write_env_file(
        &store,
        "OPENAI_API_KEY=file-private-key\nOPENAI_BASE_URL=https://file.example/v1\nOPENAI_MODEL=file-model\n",
    );
    let environment = |name: &str| match name {
        "OPENAI_API_KEY" => Some("fixture-private-key".to_owned()),
        "OPENAI_MODEL" => Some("environment-model".to_owned()),
        _ => None,
    };
    assert_eq!(
        store.resolve_with(environment).unwrap().model,
        "environment-model"
    );
    assert_eq!(store.resolve_with(|_| None).unwrap().model, "file-model");
    store
        .save(Update {
            model: Some("chosen-model".into()),
            manual: None,
        })
        .unwrap();
    let resolved = store.resolve_with(environment).unwrap();
    assert_eq!(resolved.model, "chosen-model");
    assert_eq!(store.resolve_with(|_| None).unwrap().model, "chosen-model");
    let (report, active) = store.report_with(environment);
    let reported = report.provider.unwrap();
    let active = active.unwrap();
    assert_eq!(reported.source, Source::Environment);
    assert_eq!(reported.model.as_deref(), Some(active.model.as_str()));
    assert_eq!(active.fingerprint(), resolved.fingerprint());
    assert_eq!(active.directory.as_deref(), Some(store.directory()));
    assert!(
        !std::fs::read_to_string(store.directory().join(SETTINGS))
            .unwrap()
            .contains("fixture-private-key")
    );
}

#[test]
fn manual_model_is_required_without_changing_saved_credentials_on_failure() {
    let directory = tempfile::tempdir().unwrap();
    let store = Store::at(directory.path().join("config"));
    write_env_file(
        &store,
        "OPENAI_API_KEY=file-private-key\nOPENAI_BASE_URL=https://file.example/v1\nOPENAI_MODEL=file-model\n",
    );
    let base_url = "https://model.example/v1";
    let environment = |name: &str| match name {
        "OPENAI_API_KEY" => Some("environment-private-key".into()),
        "JCODE_MODEL" => Some("environment-model".into()),
        _ => None,
    };
    for model in [None, Some("  ".into())] {
        store
            .write(
                SETTINGS,
                &Settings {
                    model,
                    manual: Some(Credentials {
                        format: Format::Openai,
                        base_url: base_url.into(),
                        key: "original-private-key".into(),
                    }),
                },
            )
            .unwrap();
        let (report, active) = store.report_with(environment);
        assert_eq!(report.status, Status::ModelMissing);
        assert!(report.default_model.is_none() && report.manual.is_some() && active.is_none());
        let provider = report.provider.unwrap();
        assert_eq!(provider.source, Source::Desktop);
        assert!(provider.model.is_none());
        assert_eq!(
            store.resolve_with(environment).err(),
            Some(Status::ModelMissing)
        );
        assert_eq!(
            store.resolve_with(|_| None).err(),
            Some(Status::ModelMissing)
        );
    }

    let manual = |key: Option<&str>, model: Option<&str>| Update {
        model: model.map(str::to_owned),
        manual: Some(Manual {
            format: Format::Openai,
            base_url: base_url.into(),
            key: key.map(str::to_owned),
        }),
    };
    store.save(manual(None, Some("chosen-model"))).unwrap();
    let provider = store.resolve_with(environment).unwrap();
    assert_eq!(provider.model, "chosen-model");
    let path = store.directory().join(SETTINGS);
    let saved = ipc::read_private(&path, LIMIT).unwrap();
    for update in [
        manual(Some("replacement-private-key"), None),
        manual(None, Some("  ")),
    ] {
        assert_eq!(store.save(update), Err(Status::ModelMissing));
    }
    assert!(ipc::read_private(&path, LIMIT).unwrap() == saved);
}

#[test]
fn rejects_sairn_bearers_in_local_model_settings_and_explicit_pins() {
    for (format, name, key) in [
        (Format::Openai, "OPENAI_API_KEY", "as_h_fixture"),
        (Format::Openai, "OPENAI_TOKEN", "as_a_fixture="),
        (Format::Anthropic, "ANTHROPIC_API_KEY", "as_a_fixture"),
    ] {
        let directory = tempfile::tempdir().unwrap();
        let store = Store::at(directory.path().join("config"));
        let base_url = "https://model.example/v1";
        assert_eq!(
            store.save(Update {
                model: Some("chosen-model".into()),
                manual: Some(Manual {
                    format,
                    base_url: base_url.into(),
                    key: Some(key.into()),
                }),
            }),
            Err(Status::Invalid)
        );
        assert!(!store.directory().join(SETTINGS).exists());
        let base = match format {
            Format::Openai => "OPENAI_BASE_URL",
            Format::Anthropic => "ANTHROPIC_BASE_URL",
        };
        let environment = |variable: &str| match variable {
            variable if variable == name => Some(key.into()),
            variable if variable == base => Some(base_url.into()),
            _ => None,
        };
        assert_eq!(store.resolve_with(environment).err(), Some(Status::Invalid));
        let raw = format!("{name}={key}\n{base}={base_url}\n");
        write_env_file(&store, &raw);
        assert_eq!(store.resolve_with(|_| None).err(), Some(Status::Invalid));
        assert_eq!(
            Provider::explicit(raw.as_bytes(), false).err(),
            Some(Status::Invalid)
        );

        store
            .write(
                SETTINGS,
                &Settings {
                    model: Some("chosen-model".into()),
                    manual: Some(Credentials {
                        format,
                        base_url: base_url.into(),
                        key: key.into(),
                    }),
                },
            )
            .unwrap();
        let (report, active) = store.report_with(|_| None);
        assert_eq!(report.status, Status::Invalid);
        assert!(report.manual.is_none() && report.provider.is_none() && active.is_none());
    }
}

#[test]
fn anthropic_uses_messages_and_keeps_credentials_out_of_status() {
    let directory = tempfile::tempdir().unwrap();
    let store = Store::at(directory.path().join("config"));
    store
        .save(Update {
            model: Some("claude-example".into()),
            manual: Some(Manual {
                format: Format::Anthropic,
                base_url: "https://model.example/v1".into(),
                key: Some("fixture-private-key".into()),
            }),
        })
        .unwrap();
    let provider = store.resolve_with(|_| None).unwrap();
    assert_eq!(
        provider.endpoint.as_str(),
        "https://model.example/v1/messages"
    );
    let request = provider.request(&Client::new()).build().unwrap();
    assert_eq!(request.headers()["x-api-key"], "fixture-private-key");
    assert!(!request.headers().contains_key(header::AUTHORIZATION));
    assert!(
        !serde_json::to_string(&store.report())
            .unwrap()
            .contains("fixture-private-key")
    );
    assert_eq!(
        store.save(Update {
            model: None,
            manual: Some(Manual {
                format: Format::Anthropic,
                base_url: "https://another.example".into(),
                key: None,
            })
        }),
        Err(Status::Missing)
    );
}

#[test]
fn anthropic_translates_tool_round_trip_without_changing_model() {
    let chat = json!({"model":"chosen-model","stream":true,"messages":[
        {"role":"system","content":"Instructions"}, {"role":"user","content":"Read"},
        {"role":"assistant","tool_calls":[{"id":"toolu_1","type":"function","function":{"name":"read","arguments":"{\"name\":\"README\"}"}}]},
        {"role":"tool","tool_call_id":"toolu_1","content":"Result"}],
        "tools":[{"type":"function","function":{"name":"read","parameters":{"type":"object"}}}]});
    let request = anthropic::request(&serde_json::to_vec(&chat).unwrap()).unwrap();
    let request: Value = serde_json::from_slice(&request).unwrap();
    assert_eq!(request["model"], "chosen-model");
    assert_eq!(request["system"][0]["text"], "Instructions");
    assert_eq!(
        request["messages"][1]["content"][0]["input"]["name"],
        "README"
    );
    assert_eq!(
        request["messages"][2]["content"][0]["tool_use_id"],
        "toolu_1"
    );
    let response = br#"{"type":"message","role":"assistant","content":[{"type":"tool_use","id":"toolu_2","name":"read","input":{"name":"README"}}],"stop_reason":"tool_use"}"#;
    let stream = anthropic::stream(response, "chosen-model").unwrap();
    assert!(stream.contains("\"finish_reason\":\"tool_calls\""));
    assert!(stream.contains("toolu_2"));
    assert!(stream.ends_with("data: [DONE]\n\n"));
    assert!(anthropic::stream(br#"{"type":"error","error":{}}"#, "chosen-model").is_none());
}

#[test]
fn status_shows_detected_provider_without_model_and_never_echoes_pasted_keys() {
    let directory = tempfile::tempdir().unwrap();
    let store = Store::at(directory.path().join("config"));
    let environment = |name: &str| {
        (name == "OPENAI_API_KEY").then(|| "synthetic-key-that-must-not-be-returned".into())
    };
    let (report, _) = store.report_with(environment);
    assert_eq!(report.status, Status::ModelMissing);
    assert_eq!(report.provider.unwrap().source, Source::Environment);
    store
        .write(
            SETTINGS,
            &Settings {
                model: environment("OPENAI_API_KEY"),
                manual: None,
            },
        )
        .unwrap();
    let (report, _) = store.report_with(environment);
    assert_eq!(report.status, Status::Invalid);
    assert!(
        !serde_json::to_string(&report)
            .unwrap()
            .contains("synthetic-key-that-must-not-be-returned")
    );
    assert_eq!(
        store.save(Update {
            model: Some("sk-proj-accidentally-pasted-key".into()),
            manual: None
        }),
        Err(Status::Invalid)
    );
}

#[test]
fn probe_requires_a_completed_text_stream() {
    let response = br#"{"type":"message","role":"assistant","content":[{"type":"text","text":"OK"}],"stop_reason":"end_turn"}"#;
    let stream = anthropic::stream(response, "model").unwrap();
    assert!(complete_text_stream(stream.as_bytes()));
    assert!(!complete_text_stream(
        stream.trim_end_matches("data: [DONE]\n\n").as_bytes()
    ));
    assert!(!complete_text_stream(
        stream.replace("\"stop\"", "\"tool_calls\"").as_bytes()
    ));
}

#[tokio::test]
async fn anthropic_relay_sends_selected_model_and_keeps_key_in_the_header() {
    use axum::{Json, Router, http::HeaderMap, routing::post};
    let listener = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
        .await
        .unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        axum::serve(listener, Router::new().route("/v1/messages", post(|headers: HeaderMap, Json(body): Json<Value>| async move {
            assert_eq!(headers["x-api-key"], "fixture-private-key");
            assert_eq!(headers["anthropic-version"], "2023-06-01");
            assert_eq!(body["model"], "selected-model");
            assert_eq!(body["stream"], false);
            assert!(!body.to_string().contains("fixture-private-key"));
            Json(json!({"type":"message","role":"assistant","content":[{"type":"text","text":"OK"}],"stop_reason":"end_turn"}))
        }))).await.unwrap();
    });
    let mut provider = Provider::explicit(
        b"ANTHROPIC_API_KEY=fixture-private-key\nJCODE_MODEL=selected-model\n",
        false,
    )
    .unwrap();
    provider.endpoint = Url::parse(&format!("http://{address}/v1/messages")).unwrap();
    let body = json!({"model":provider.model,"stream":true,"messages":[{"role":"user","content":"Synthetic test"}]}).to_string().into_bytes();
    let client = Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(5))
        .build()
        .unwrap();
    let reply = provider
        .complete_chat(&client, body, LIMIT as usize)
        .await
        .unwrap();
    assert!(complete_text_stream(&reply));
    server.abort();
}
