use super::*;
use axum::{Json, Router, http::StatusCode};
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

fn chat_client(timeout: Duration) -> Client {
    Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never())
        .timeout(timeout)
        .build()
        .unwrap()
}

fn chat_provider(endpoint: Url) -> Provider {
    Provider::codex("fixture-private-key".into(), endpoint, "test-model".into())
}

#[test]
fn failure_codes_are_closed_and_stable() {
    for (code, name) in [
        (
            FailureCode::ModelConnectionFailed,
            "MODEL_CONNECTION_FAILED",
        ),
        (FailureCode::JcodeExecutionFailed, "JCODE_EXECUTION_FAILED"),
        (FailureCode::ToolCallInvalid, "TOOL_CALL_INVALID"),
        (FailureCode::Unknown, "UNKNOWN"),
    ] {
        assert_eq!(json!(code), name);
        assert_eq!(
            serde_json::from_value::<FailureCode>(json!(name)).unwrap(),
            code
        );
    }
    assert!(serde_json::from_value::<FailureCode>(json!("arbitrary text")).is_err());
}

#[tokio::test]
async fn detailed_chat_classifies_http_without_exposing_provider_details() {
    use FailureCode::*;
    let client = chat_client(Duration::from_secs(2));
    for (status, expected) in [
        (302, ModelServiceFailed),
        (400, ModelRequestRejected),
        (401, ModelRequestRejected),
        (403, ModelRequestRejected),
        (408, ModelTimeout),
        (429, ModelRateLimited),
        (503, ModelServiceFailed),
        (504, ModelTimeout),
    ] {
        let app = Router::new().fallback(move || async move {
            (
                StatusCode::from_u16(status).unwrap(),
                "private provider error",
            )
        });
        let (endpoint, server) = catalog_server(app).await;
        let provider = chat_provider(endpoint);
        let error = provider
            .complete_chat_detailed(&client, vec![], 512)
            .await
            .unwrap_err();
        assert_eq!(error.code, expected);
        assert_eq!(error.http_status, Some(status));
        assert!(!format!("{error:?}").contains("private"));
        let legacy = if (400..500).contains(&status) {
            Status::Rejected
        } else {
            Status::Unavailable
        };
        assert_eq!(error.status(), legacy);
        assert_eq!(
            provider.complete_chat(&client, vec![], 512).await,
            Err(legacy)
        );
        server.abort();
    }
}

#[tokio::test]
async fn detailed_chat_only_marks_a_failed_connection_as_unsent() {
    use FailureCode::*;
    let client = chat_client(Duration::from_secs(2));
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let provider = chat_provider(
        Url::parse(&format!("http://{}/chat", listener.local_addr().unwrap())).unwrap(),
    );
    for (response, code, http_status) in [
        ("", ModelResponseInterrupted, None),
        (
            "Content-Type: text/event-stream\r\nContent-Length: 12\r\n\r\nshort",
            ModelResponseInterrupted,
            Some(200),
        ),
        (
            "Content-Type: text/plain\r\n\r\nwrong",
            ModelStreamInvalid,
            Some(200),
        ),
        (
            "Content-Type: text/event-stream\r\nContent-Type: text/plain\r\n\r\nwrong",
            ModelStreamInvalid,
            Some(200),
        ),
        (
            "Content-Type: text/event-stream\r\nContent-Encoding: gzip\r\n\r\nwrong",
            ModelStreamInvalid,
            Some(200),
        ),
        (
            "Content-Type: text/event-stream\r\nContent-Length: 500\r\n\r\n",
            ModelStreamInvalid,
            Some(200),
        ),
        (
            "Content-Type: text/event-stream\r\n\r\nresponse over the limit",
            ModelStreamInvalid,
            Some(200),
        ),
    ] {
        let (result, ()) = tokio::join!(
            provider.complete_chat_detailed(&client, vec![], 16),
            async {
                let (mut socket, _) = listener.accept().await.unwrap();
                assert!(socket.read(&mut [0; 2048]).await.unwrap() > 0);
                if !response.is_empty() {
                    socket
                        .write_all(format!("HTTP/1.1 200 OK\r\n{response}").as_bytes())
                        .await
                        .unwrap();
                }
            }
        );
        assert_eq!(result, Err(ChatFailure { code, http_status }));
    }
    let short = chat_client(Duration::from_millis(75));
    let (result, socket) =
        tokio::join!(provider.complete_chat_detailed(&short, vec![], 16), async {
            let (mut socket, _) = listener.accept().await.unwrap();
            assert!(socket.read(&mut [0; 2048]).await.unwrap() > 0);
            socket
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\npartial")
                .await
                .unwrap();
            socket
        });
    drop(socket);
    assert_eq!(
        result,
        Err(ChatFailure {
            code: ModelTimeout,
            http_status: Some(200)
        })
    );
    let timeout = provider
        .complete_chat_detailed(&short, vec![], 16)
        .await
        .unwrap_err();
    assert_eq!(timeout.code, ModelTimeout);
    assert_eq!(timeout.http_status, None);
    drop(listener);
    let refusal_client = chat_client(Duration::from_secs(10));
    let refused = provider
        .complete_chat_detailed(&refusal_client, vec![], 16)
        .await
        .unwrap_err();
    assert_eq!(refused.code, ModelConnectionFailed);
    assert_eq!(refused.http_status, None);
}

fn call() -> Value {
    json!({"type":"message","role":"assistant","content":[
        {"type":"tool_use","id":"call_1","name":"list_files","input":{"path":"."}}
    ],"stop_reason":"tool_use"})
}

fn answer() -> Value {
    json!({"type":"message","role":"assistant","content":[
        {"type":"text","text":"sample.txt"}
    ],"stop_reason":"end_turn"})
}

fn sse(message: Value) -> String {
    anthropic::stream(message.to_string().as_bytes(), "test-model").unwrap()
}

#[test]
fn chat_preserves_raw_tool_frames_with_fragmented_arguments() {
    let first = json!({"choices":[{"index":0,"delta":{"tool_calls":[{
        "index":0,"id":"call.1","type":"function",
        "function":{"name":"read_file","arguments":r#"{"path":"sam"#}
    }]},"finish_reason":null}]});
    let last = json!({"choices":[{"index":0,"delta":{"tool_calls":[{
        "index":0,"function":{"arguments":r#"ple.txt"}"#}
    }]},"finish_reason":"tool_calls"}]});
    let raw = format!("data:  {first}\r\n\r\ndata:{last}\r\n\r\ndata: [DONE]\r\n\r\n");
    assert_eq!(
        tool_stream::chat(raw.as_bytes(), &[], false),
        Ok((raw.as_str(), true))
    );
    assert_eq!(
        tool_stream::chat(raw.as_bytes(), &["sample.txt"], false),
        Err(FailureCode::ModelStreamInvalid)
    );
}

#[test]
fn chat_requires_tool_finish_to_match_nonempty_call_deltas() {
    let calls = sse(call());
    let no_calls = sse(answer()).replace(
        r#""finish_reason":"stop""#,
        r#""finish_reason":"tool_calls""#,
    );
    assert_eq!(
        tool_stream::chat(calls.as_bytes(), &[], false),
        Ok((calls.as_str(), true))
    );
    for raw in [
        calls.replace(
            r#""finish_reason":"tool_calls""#,
            r#""finish_reason":"stop""#,
        ),
        no_calls.replace(r#""delta":{}"#, r#""delta":{"tool_calls":[]}"#),
        no_calls,
    ] {
        assert_eq!(
            tool_stream::chat(raw.as_bytes(), &[], false),
            Err(FailureCode::ToolCallInvalid)
        );
    }
}

#[test]
fn probe_answer_accepts_empty_tool_arrays_but_text_only_chat_rejects_them() {
    let first = json!({"choices":[{"index":0,"delta":{
        "role":"assistant","content":"sample.","reasoning_content":"checking"
    },"finish_reason":null}]});
    let stop = json!({"choices":[{"index":0,"delta":{"content":"txt"},"finish_reason":"stop"}]});
    let usage = r#"data: {"choices":[], "usage":{"total_tokens":19}}"#;
    let expected = format!(
        ": ping\r\n\r\ndata: {first}\r\n\r\ndata: {stop}\r\n\r\n{usage}\r\n\r\ndata: [DONE]\r\n\r\n"
    );
    let key = "fixture-private-key";
    for data in [
        expected.replace(r#""content":"txt""#, r#""content":"txt","tool_calls":[]"#),
        expected.replace(r#""delta":{"#, r#""delta":{"tool\u005fcalls": [ ],"#),
    ] {
        assert_eq!(
            tool_stream::probe_answer(data.as_bytes(), key).as_deref(),
            Some(TOOL_SAMPLE)
        );
        assert_eq!(
            tool_stream::chat(data.as_bytes(), &[key], true),
            Err(FailureCode::ToolCallInvalid)
        );
        assert_eq!(
            tool_stream::chat(data.as_bytes(), &[key], false),
            Ok((data.as_str(), false))
        );
    }
}

#[test]
fn probe_answer_rejects_calls_and_invalid_fields() {
    let text = sse(answer());
    let calls = sse(call());
    let with_delta = |delta: &str| text.replace(r#""delta":{}"#, &format!(r#""delta":{delta}"#));
    for data in [
        calls.replace(
            r#""finish_reason":"tool_calls""#,
            r#""finish_reason":"stop""#,
        ),
        calls,
        with_delta(r#"{"tool_calls":{}}"#),
        with_delta(r#"{"tool_calls":[{}],"tool\u005fcalls":[]}"#),
        with_delta(r#"{"tool_calls":[],"function_call":{}}"#),
        with_delta(r#"{"tool_calls":[],"audio":{}}"#),
        with_delta(r#"{"tool_calls":[],"tool_call_id":"call_1"}"#),
        with_delta(r#"{"tool_calls":[],"role":"user"}"#),
        with_delta(r#"{"tool_calls":[],"content":{}}"#),
        text.replace(
            r#""finish_reason":"stop""#,
            r#""finish_reason":"tool_calls""#,
        ),
    ] {
        assert!(tool_stream::probe_answer(data.as_bytes(), "fixture-private-key").is_none());
    }
}

async fn tool_exchange(
    format: Format,
    replies: Vec<String>,
    authorized: usize,
) -> (Status, Vec<Value>) {
    let requests = Arc::new(Mutex::new(Vec::new()));
    let capture = requests.clone();
    let app = Router::new().fallback(move |Json(body): Json<Value>| {
        let mut requests = capture.lock().unwrap();
        let reply = replies.get(requests.len()).cloned();
        requests.push(body);
        async move {
            let content_type = match format {
                Format::Openai => "text/event-stream",
                Format::Anthropic => "application/json",
            };
            let status = if reply.is_some() {
                StatusCode::OK
            } else {
                StatusCode::FORBIDDEN
            };
            (
                status,
                [(header::CONTENT_TYPE, content_type)],
                reply.unwrap_or_default(),
            )
        }
    });
    let (endpoint, server) = catalog_server(app).await;
    let mut provider = chat_provider(endpoint);
    provider.format = format;
    let client = chat_client(Duration::from_secs(2));
    let status = provider
        .check_tools_with(&client, Duration::from_secs(2), || {
            requests.lock().unwrap().len() < authorized
        })
        .await;
    server.abort();
    let requests = requests.lock().unwrap().clone();
    (status, requests)
}

#[tokio::test]
async fn tool_probe_deadline_cancels_a_stalled_exchange() {
    let app = Router::new().fallback(std::future::pending::<StatusCode>);
    let (endpoint, server) = catalog_server(app).await;
    let provider = chat_provider(endpoint);
    let client = chat_client(Duration::from_secs(5));
    let check = provider.check_tools_with(&client, Duration::from_millis(50), || true);
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(1), check)
            .await
            .unwrap(),
        Status::Unavailable
    );
    server.abort();
}

#[tokio::test]
async fn tool_probe_uses_only_two_fixed_bounded_synthetic_requests() {
    for format in [Format::Openai, Format::Anthropic] {
        let replies = match format {
            Format::Openai => vec![sse(call()), sse(answer())],
            Format::Anthropic => vec![call().to_string(), answer().to_string()],
        };
        let (status, requests) = tool_exchange(format, replies, 2).await;
        assert_eq!(status, Status::Connected);
        assert_eq!(requests.len(), 2);
        for body in &requests {
            assert_eq!(body["model"], "test-model");
            assert!(!body.to_string().contains("fixture-private-key"));
            assert_eq!(body["tools"].as_array().unwrap().len(), 1);
            let (tool, tokens) = match format {
                Format::Openai => (
                    &body["tools"][0]["function"],
                    &body["max_completion_tokens"],
                ),
                Format::Anthropic => (&body["tools"][0], &body["max_tokens"]),
            };
            assert_eq!(tool["name"], "list_files");
            assert!(matches!(tokens.as_u64(), Some(1..=256)));
        }
        let first = &requests[0];
        assert_eq!(first["messages"].as_array().unwrap().len(), 1);
        assert!(!first.to_string().contains("sample.txt"));
        let second = &requests[1]["messages"];
        assert_eq!(second.as_array().unwrap().len(), 3);
        assert_eq!(first["messages"][0], second[0]);
        let result = match format {
            Format::Openai => {
                assert_eq!(first["parallel_tool_calls"], false);
                assert_eq!(second[1]["tool_calls"][0]["id"], "call_1");
                assert_eq!(second[2]["tool_call_id"], "call_1");
                &second[2]["content"]
            }
            Format::Anthropic => {
                assert_eq!(first["tool_choice"]["disable_parallel_tool_use"], true);
                assert_eq!(second[1]["content"][0]["id"], "call_1");
                assert_eq!(second[2]["content"][0]["tool_use_id"], "call_1");
                &second[2]["content"][0]["content"][0]["text"]
            }
        };
        assert_eq!(result, r#"{"entries":["sample.txt"]}"#);
    }
}

#[tokio::test]
async fn tool_probe_rejects_duplicate_input_keys_before_sending_the_sample() {
    for (format, frame, duplicate) in [
        (
            Format::Openai,
            sse(call()),
            sse(call()).replace(r#"\"path\":\".\""#, r#"\"path\":\"..\",\"path\":\".\""#),
        ),
        (
            Format::Anthropic,
            call().to_string(),
            call()
                .to_string()
                .replace(r#""path":".""#, r#""path":"..","path":".""#),
        ),
    ] {
        assert_ne!(frame, duplicate);
        let (status, requests) = tool_exchange(format, vec![duplicate], 2).await;
        assert_eq!(requests.len(), 1);
        assert_eq!(status, Status::Unavailable);
    }
}

#[tokio::test]
async fn tool_probe_rejects_unsafe_calls_and_incomplete_or_wrong_final_answers() {
    let valid = sse(call());
    let text = sse(answer());
    let mut batch = call();
    batch["content"].as_array_mut().unwrap().push(json!({
        "type":"tool_use","id":"call_2","name":"list_files","input":{"path":"."}
    }));
    for invalid in [
        sse(batch),
        valid.replace("list_files", "run_cli"),
        valid.replace(r#"\".\""#, r#"\"..\""#),
        valid.replace("call_1", "fixture-private-key"),
        valid.replace("[DONE]", ""),
        valid.repeat(2),
        text.clone(),
        "x".repeat(LIMIT as usize + 1),
    ] {
        let (status, requests) = tool_exchange(Format::Openai, vec![invalid], 2).await;
        assert_eq!(status, Status::Unavailable);
        assert_eq!(requests.len(), 1);
    }
    for invalid in [
        valid.clone(),
        text.replace("sample.txt", "other"),
        text.replace("[DONE]", ""),
        text.replace("assistant", "user"),
        text.replace("\"content\":", "\"function_call\":{},\"content\":"),
        text.repeat(2),
    ] {
        let (status, requests) =
            tool_exchange(Format::Openai, vec![valid.clone(), invalid], 2).await;
        assert_eq!(status, Status::Unavailable);
        assert_eq!(requests.len(), 2);
    }
    for allowed in 0..=1 {
        let (status, requests) =
            tool_exchange(Format::Openai, vec![valid.clone(), text.clone()], allowed).await;
        assert_eq!(status, Status::Unavailable);
        assert_eq!(requests.len(), allowed);
    }
    let (status, requests) = tool_exchange(Format::Openai, vec![valid], 2).await;
    assert_eq!(status, Status::Rejected);
    assert_eq!(requests.len(), 2);
}
