use super::*;

mod chat;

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

fn catalog_draft(format: Format, base_url: &str, key: Option<&str>) -> Manual {
    Manual {
        format,
        base_url: base_url.into(),
        key: key.map(str::to_owned),
    }
}

#[test]
fn catalog_credentials_need_no_model_and_reuse_only_a_matching_saved_manual_key() {
    let directory = tempfile::tempdir().unwrap();
    let store = Store::at(directory.path().join("config"));
    store
        .write(
            SETTINGS,
            &Settings {
                model: None,
                manual: Some(Credentials {
                    format: Format::Openai,
                    base_url: "https://model.example/v1".into(),
                    key: "original-private-key".into(),
                }),
            },
        )
        .unwrap();
    store
        .write(
            HEALTH,
            &Health {
                fingerprint: "unchanged".into(),
                status: Status::Connected,
            },
        )
        .unwrap();
    let saved = ipc::read_private(&store.directory().join(SETTINGS), LIMIT).unwrap();
    let health = ipc::read_private(&store.directory().join(HEALTH), LIMIT).unwrap();
    for key in [None, Some("")] {
        let credentials = store
            .catalog_credentials(catalog_draft(
                Format::Openai,
                "  https://model.example/v1///  ",
                key,
            ))
            .unwrap();
        assert_eq!(credentials.key, "original-private-key");
        assert_eq!(
            credentials.catalog_endpoint().unwrap().as_str(),
            "https://model.example/v1/models"
        );
    }
    for (format, base) in [
        (Format::Anthropic, "https://model.example/v1"),
        (Format::Openai, "https://other.example/v1"),
        (Format::Openai, "https://model.example/v2"),
    ] {
        assert_eq!(
            store
                .catalog_credentials(catalog_draft(format, base, None))
                .err(),
            Some(Status::Missing)
        );
        assert_eq!(
            store
                .catalog_credentials(catalog_draft(format, base, Some("replacement-private-key")))
                .unwrap()
                .key,
            "replacement-private-key"
        );
    }
    assert_eq!(
        ipc::read_private(&store.directory().join(SETTINGS), LIMIT).unwrap(),
        saved
    );
    assert_eq!(
        ipc::read_private(&store.directory().join(HEALTH), LIMIT).unwrap(),
        health
    );
    store
        .save(Update {
            model: Some("selected-model".into()),
            manual: Some(catalog_draft(
                Format::Openai,
                " https://model.example/v1/ ",
                None,
            )),
        })
        .unwrap();
    assert_eq!(
        store.resolve_with(|_| None).unwrap().key,
        "original-private-key"
    );
}

#[test]
fn catalog_preserves_url_and_key_policy_without_environment_key_fallback() {
    let directory = tempfile::tempdir().unwrap();
    let store = Store::at(directory.path().join("config"));
    write_env_file(
        &store,
        "OPENAI_API_KEY=file-private-key\nOPENAI_BASE_URL=https://model.example/v1\n",
    );
    assert_eq!(
        store
            .catalog_credentials(catalog_draft(
                Format::Openai,
                "https://model.example/v1",
                None
            ))
            .err(),
        Some(Status::Missing)
    );
    for base in [
        "http://127.0.0.1:1234/v1",
        "https://user:pass@model.example/v1",
        "https://model.example/v1?key=bad",
        "https://model.example/v1#fragment",
        "https://model.example/../v1",
        "https://model.example/v1/models",
    ] {
        let result = store
            .catalog_credentials(catalog_draft(
                Format::Openai,
                base,
                Some("fixture-private-key"),
            ))
            .and_then(|credentials| credentials.catalog_endpoint());
        assert_eq!(result.err(), Some(Status::Invalid), "{base}");
    }
    for key in ["as_h_fixture", "as_a_fixture", "invalid key", ""] {
        assert!(
            store
                .catalog_credentials(catalog_draft(
                    Format::Openai,
                    "https://model.example/v1",
                    Some(key)
                ))
                .is_err()
        );
    }
    for (base, expected) in [
        ("https://model.example", "https://model.example/v1/models"),
        (
            "https://model.example/v1",
            "https://model.example/v1/models",
        ),
        (
            "https://model.example/gateway",
            "https://model.example/gateway/v1/models",
        ),
    ] {
        let credentials = store
            .catalog_credentials(catalog_draft(
                Format::Anthropic,
                base,
                Some("fixture-private-key"),
            ))
            .unwrap();
        assert_eq!(credentials.catalog_endpoint().unwrap().as_str(), expected);
    }
    assert!(!store.directory().join(SETTINGS).exists());
}

async fn catalog_server(app: axum::Router) -> (Url, tokio::task::JoinHandle<()>) {
    let listener = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
        .await
        .unwrap();
    let endpoint = Url::parse(&format!(
        "http://{}/v1/models",
        listener.local_addr().unwrap()
    ))
    .unwrap();
    let task = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    (endpoint, task)
}

async fn catalog_pages(
    format: Format,
    pages: Vec<(Option<String>, reqwest::StatusCode, Value)>,
) -> Result<Catalog, CatalogError> {
    use axum::{Json, Router, body::Body, http::Request, response::IntoResponse};
    use std::collections::VecDeque;
    use std::sync::{Arc, Mutex};
    let pages = Arc::new(Mutex::new(VecDeque::from(pages)));
    let app = Router::new().fallback(move |request: Request<Body>| {
        let (cursor, status, page) = pages
            .lock()
            .unwrap()
            .pop_front()
            .expect("unexpected catalog request");
        assert_eq!(request.method(), reqwest::Method::GET);
        assert_eq!(request.uri().path(), "/v1/models");
        let url = Url::parse(&format!("http://fixture{}", request.uri())).unwrap();
        let query = url.query_pairs().into_owned().collect::<Vec<_>>();
        assert_eq!(
            query,
            cursor
                .map(|cursor| vec![("after_id".to_owned(), cursor)])
                .unwrap_or_default()
        );
        assert_eq!(request.headers()[header::ACCEPT], "application/json");
        assert_eq!(request.headers()[header::ACCEPT_ENCODING], "identity");
        match format {
            Format::Openai => {
                assert_eq!(
                    request.headers()[header::AUTHORIZATION],
                    "Bearer fixture-private-key"
                );
                assert!(!request.headers().contains_key("x-api-key"));
            }
            Format::Anthropic => {
                assert_eq!(request.headers()["x-api-key"], "fixture-private-key");
                assert_eq!(request.headers()["anthropic-version"], "2023-06-01");
                assert!(!request.headers().contains_key(header::AUTHORIZATION));
            }
        }
        async move { (status, Json(page)).into_response() }
    });
    let (endpoint, server) = catalog_server(app).await;
    let credentials = Credentials {
        format,
        base_url: "https://model.example/v1".into(),
        key: "fixture-private-key".into(),
    };
    // Only the helper's explicit endpoint is a loopback fixture; production still requires HTTPS.
    let client = Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never())
        .timeout(Duration::from_secs(5))
        .build()
        .unwrap();
    let result = credentials
        .catalog_with(&client, endpoint, CATALOG_TIMEOUT)
        .await;
    server.abort();
    result
}

#[tokio::test]
async fn catalog_authentication_projection_deduplication_fallback_and_empty_results() {
    let ok = reqwest::StatusCode::OK;
    for format in [Format::Openai, Format::Anthropic] {
        let result = catalog_pages(format, vec![(None, ok, json!({"data":[{"id":"model-a","display_name":"Model A","secret":"not-returned"},{"id":"model-a","display_name":"Duplicate"},{"id":"model-b"},{"id":"model-c","display_name":"  "}],"has_more":false,"key":"not-returned"}))]).await.unwrap();
        assert_eq!(
            serde_json::to_value(result).unwrap(),
            json!({"models":[{"id":"model-a","name":"Model A"},{"id":"model-b","name":"model-b"},{"id":"model-c","name":"model-c"}]})
        );
        let empty = catalog_pages(
            format,
            vec![(None, ok, json!({"data":[],"has_more":false}))],
        )
        .await
        .unwrap();
        assert_eq!(serde_json::to_value(empty).unwrap(), json!({"models":[]}));
    }
}

#[tokio::test]
async fn catalog_anthropic_paginates_and_deduplicates_until_complete() {
    let ok = reqwest::StatusCode::OK;
    let result = catalog_pages(Format::Anthropic, vec![
        (None, ok, json!({"data":[{"id":"model-a","display_name":"Model A"}],"has_more":true,"last_id":"model-a","next":"https://not-followed.invalid"})),
        (Some("model-a".into()), ok, json!({"data":[{"id":"model-a"},{"id":"model-b","display_name":"Model B"}],"has_more":true,"last_id":"model-b"})),
        (Some("model-b".into()), ok, json!({"data":[],"has_more":false,"last_id":null})),
    ]).await.unwrap();
    assert_eq!(
        serde_json::to_value(result).unwrap(),
        json!({"models":[{"id":"model-a","name":"Model A"},{"id":"model-b","name":"Model B"}]})
    );
    assert!(
        catalog_pages(
            Format::Openai,
            vec![(
                None,
                ok,
                json!({"data":[],"has_more":true,"last_id":"model-a"})
            )]
        )
        .await
        .is_err()
    );
}

#[tokio::test]
async fn catalog_rejects_malformed_or_secret_bearing_data_and_incomplete_pagination() {
    let ok = reqwest::StatusCode::OK;
    for page in [
        json!({}),
        json!({"data":null}),
        json!({"data":{}}),
        json!({"data":[{}]}),
        json!({"data":[{"id":5}]}),
        json!({"data":[{"id":""}]}),
        json!({"data":[{"id":"bad model"}]}),
        json!({"data":[{"id":"a".repeat(193)}]}),
        json!({"data":[{"id":"fixture-private-key"}]}),
        json!({"data":[{"id":"as_h_fixture"}]}),
        json!({"data":[{"id":"model-a","display_name":"prefix fixture-private-key suffix"}]}),
        json!({"data":[{"id":"model-a","display_name":"Bearer as_h_fixture"}]}),
        json!({"data":[{"id":"model-a","display_name":"Line\nbreak"}]}),
        json!({"data":[{"id":"model-a","display_name":"a".repeat(257)}]}),
        json!({"data":[{"id":"model-a","display_name":5}]}),
    ] {
        assert!(
            catalog_pages(Format::Openai, vec![(None, ok, page.clone())])
                .await
                .is_err(),
            "{page}"
        );
    }
    for page in [
        json!({"data":[]}),
        json!({"data":[],"has_more":"false"}),
        json!({"data":[],"has_more":true,"last_id":"model-a"}),
        json!({"data":[{"id":"model-a"}],"has_more":true}),
        json!({"data":[{"id":"model-a"}],"has_more":true,"last_id":""}),
        json!({"data":[{"id":"model-a"}],"has_more":true,"last_id":"https://not-followed.invalid?key=bad"}),
        json!({"data":[{"id":"model-a"}],"has_more":true,"last_id":"not-the-last-id"}),
    ] {
        assert!(
            catalog_pages(Format::Anthropic, vec![(None, ok, page.clone())])
                .await
                .is_err(),
            "{page}"
        );
    }
    assert!(
        catalog_pages(
            Format::Anthropic,
            vec![
                (
                    None,
                    ok,
                    json!({"data":[{"id":"model-a"}],"has_more":true,"last_id":"model-a"})
                ),
                (
                    Some("model-a".into()),
                    ok,
                    json!({"data":[{"id":"model-a"}],"has_more":true,"last_id":"model-a"})
                ),
            ]
        )
        .await
        .is_err()
    );
}

#[tokio::test]
async fn catalog_never_returns_partial_success_after_provider_failure() {
    use reqwest::StatusCode;
    for (status, expected) in [
        (StatusCode::UNAUTHORIZED, CatalogError::Rejected),
        (StatusCode::FORBIDDEN, CatalogError::Rejected),
        (StatusCode::NOT_FOUND, CatalogError::Unsupported),
        (StatusCode::METHOD_NOT_ALLOWED, CatalogError::Unsupported),
        (StatusCode::INTERNAL_SERVER_ERROR, CatalogError::Unavailable),
    ] {
        let result = catalog_pages(
            Format::Anthropic,
            vec![
                (
                    None,
                    StatusCode::OK,
                    json!({"data":[{"id":"model-a"}],"has_more":true,"last_id":"model-a"}),
                ),
                (
                    Some("model-a".into()),
                    status,
                    json!({"error":{"message":"fixture-private-key must not be returned"}}),
                ),
            ],
        )
        .await;
        assert_eq!(result.err(), Some(expected));
    }
    assert!(
        catalog_pages(
            Format::Anthropic,
            vec![
                (
                    None,
                    StatusCode::OK,
                    json!({"data":[{"id":"model-a"}],"has_more":true,"last_id":"model-a"})
                ),
                (
                    Some("model-a".into()),
                    StatusCode::OK,
                    json!({"data":[{}],"has_more":false})
                ),
            ]
        )
        .await
        .is_err()
    );
}

#[tokio::test]
async fn catalog_bounds_models_pages_and_total_bytes_without_truncating() {
    let ok = reqwest::StatusCode::OK;
    let models = (0..=CATALOG_MODEL_LIMIT)
        .map(|index| json!({"id":format!("model-{index}")}))
        .collect::<Vec<_>>();
    assert_eq!(
        catalog_pages(Format::Openai, vec![(None, ok, json!({"data":models}))])
            .await
            .err(),
        Some(CatalogError::Limit)
    );
    let pages = (0..CATALOG_PAGE_COUNT).map(|index| (index.checked_sub(1).map(|previous| format!("model-{previous}")), ok,
        json!({"data":[{"id":format!("model-{index}")}],"has_more":true,"last_id":format!("model-{index}")}))).collect();
    assert_eq!(
        catalog_pages(Format::Anthropic, pages).await.err(),
        Some(CatalogError::Limit)
    );
    let pages = (0..(CATALOG_BYTE_LIMIT / (CATALOG_PAGE_LIMIT / 2) + 1)).map(|index| (index.checked_sub(1).map(|previous| format!("model-{previous}")), ok,
        json!({"data":[{"id":format!("model-{index}")}],"has_more":true,"last_id":format!("model-{index}"),"padding":"x".repeat(CATALOG_PAGE_LIMIT / 2)}))).collect();
    assert_eq!(
        catalog_pages(Format::Anthropic, pages).await.err(),
        Some(CatalogError::Limit)
    );
}

#[tokio::test]
async fn catalog_bounds_headers_streamed_bodies_and_deadlines_without_following_redirects() {
    use axum::{
        Router,
        body::Body,
        response::{IntoResponse, Response},
    };
    use reqwest::StatusCode;
    let credentials = Credentials {
        format: Format::Openai,
        base_url: "https://model.example/v1".into(),
        key: "fixture-private-key".into(),
    };
    let client = Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never())
        .build()
        .unwrap();
    for (app, expected) in [
        (
            Router::new().fallback(|| async {
                (
                    [(header::CONTENT_TYPE, "text/html")],
                    "<html>not a catalog</html>",
                )
                    .into_response()
            }),
            CatalogError::Malformed,
        ),
        (
            Router::new().fallback(|| async {
                ([(header::CONTENT_TYPE, "application/json")], "not json").into_response()
            }),
            CatalogError::Malformed,
        ),
        (
            Router::new().fallback(|| async {
                (
                    [
                        (header::CONTENT_TYPE, "application/json"),
                        (header::CONTENT_ENCODING, "gzip"),
                    ],
                    "{}",
                )
                    .into_response()
            }),
            CatalogError::Malformed,
        ),
        (
            Router::new().fallback(|| async {
                (StatusCode::FOUND, [(header::LOCATION, "/must-not-follow")]).into_response()
            }),
            CatalogError::Unsupported,
        ),
        (
            Router::new().fallback(|| async {
                (
                    [(header::CONTENT_TYPE, "application/json")],
                    "x".repeat(CATALOG_PAGE_LIMIT + 1),
                )
                    .into_response()
            }),
            CatalogError::Limit,
        ),
        (
            Router::new().fallback(|| async {
                let stream = futures_util::stream::iter(
                    (0..17).map(|_| Ok::<_, std::io::Error>(vec![b'x'; 64 * 1024])),
                );
                Response::builder()
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from_stream(stream))
                    .unwrap()
            }),
            CatalogError::Limit,
        ),
    ] {
        let (endpoint, server) = catalog_server(app).await;
        assert_eq!(
            credentials
                .catalog_with(&client, endpoint, CATALOG_TIMEOUT)
                .await
                .err(),
            Some(expected)
        );
        server.abort();
    }
    let app = Router::new().fallback(|| async {
        let stream = futures_util::stream::once(async {
            std::future::pending::<()>().await;
            Ok::<_, std::io::Error>("never")
        });
        Response::builder()
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from_stream(stream))
            .unwrap()
    });
    let (endpoint, server) = catalog_server(app).await;
    assert_eq!(
        credentials
            .catalog_with(&client, endpoint, Duration::from_millis(30))
            .await
            .err(),
        Some(CatalogError::Timeout)
    );
    server.abort();
    let production_client = provider_client().unwrap();
    let endpoint = Url::parse("http://127.0.0.1:9/v1/models").unwrap();
    assert!(
        credentials
            .catalog_with(&production_client, endpoint, CATALOG_TIMEOUT)
            .await
            .is_err()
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
