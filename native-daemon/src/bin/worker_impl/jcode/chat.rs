use crate::codex::TurnError;
#[cfg(any(windows, test))]
use crate::turn::TurnTrace;
#[cfg(any(windows, test))]
use agent_social_runtime::llm::ChatFailure;
pub(super) use agent_social_runtime::llm::tool_stream::{private_json, private_text};
use agent_social_runtime::llm::{
    FailureCode,
    tool_stream::{chat, no_call_fields},
};
use serde_json::Value;
use std::sync::Mutex;

pub(crate) fn private_project_data(data: &str, secrets: &[&str]) -> bool {
    private_text(data, secrets)
        || (data.contains('\\')
            && serde_json::from_str::<Value>(data).is_ok_and(|value| private_json(&value, secrets)))
}

#[derive(Default)]
pub(crate) struct Chat {
    phase: Mutex<Phase>,
    mode: Mode,
}

#[derive(Default, Eq, PartialEq)]
enum Mode {
    #[default]
    Native,
    TextOnly,
    #[cfg(target_os = "macos")]
    Project,
}

#[derive(Clone, Copy, Default, Eq, PartialEq)]
enum Phase {
    #[default]
    Unarmed,
    Ready,
    Waiting,
    Complete,
    Failed,
}

#[cfg(any(windows, test))]
pub(super) async fn send_chat<Attempt: Future<Output = Result<Vec<u8>, ChatFailure>>>(
    body: Vec<u8>,
    trace: &TurnTrace,
    mut send: impl FnMut(Vec<u8>) -> Attempt,
) -> Result<Vec<u8>, ChatFailure> {
    let retry = trace.can_retry_connection().then(|| body.clone());
    let result = match (send(body).await, retry) {
        (
            Err(ChatFailure {
                code: FailureCode::ModelConnectionFailed,
                http_status: None,
            }),
            Some(body),
        ) => {
            tokio::time::sleep(std::time::Duration::from_millis(250)).await;
            send(body).await
        }
        (result, _) => result,
    };
    if result.is_ok() {
        trace.model_responded();
    }
    result
}

#[cfg(test)]
#[tokio::test]
async fn a_correction_connection_failure_is_not_an_unsent_turn_even_without_tools() {
    use agent_social_runtime::llm::FailureCode::ModelConnectionFailed;
    use serde_json::json;
    use std::time::Duration;

    let trace = TurnTrace::default();
    let first = send_chat(vec![], &trace, |_| async { Ok(vec![1]) }).await;
    assert_eq!(first, Ok(vec![1]));
    let mut attempts = 0;
    let failure = send_chat(vec![2], &trace, |_| {
        attempts += 1;
        std::future::ready(Err(ChatFailure {
            code: ModelConnectionFailed,
            http_status: None,
        }))
    })
    .await
    .unwrap_err();
    assert_eq!(attempts, 1);
    trace.fail(failure.code, failure.http_status);
    let (record, notice) = trace.failed(Duration::ZERO, &TurnError::Execution, "jcode", true);
    let record = json!(record);
    assert_eq!(record["toolCount"], 0);
    assert_eq!(record["retrySafe"], false);
    assert_eq!(record["code"], "MODEL_CONNECTION_FAILED");
    assert!(notice.is_none());
}

#[cfg(test)]
#[tokio::test]
async fn retries_only_one_proven_unsent_attempt_before_tools() {
    use FailureCode::*;
    for (tools, code, http_status, expected) in [
        (0, ModelConnectionFailed, None, 2),
        (1, ModelConnectionFailed, None, 1),
        (0, ModelConnectionFailed, Some(200), 1),
        (0, ModelRequestRejected, Some(401), 1),
        (0, ModelServiceFailed, Some(503), 1),
        (0, ModelRateLimited, Some(429), 1),
        (0, ModelResponseInterrupted, None, 1),
        (0, ModelStreamInvalid, Some(200), 1),
        (0, ModelTimeout, None, 1),
    ] {
        let failure = ChatFailure { code, http_status };
        let mut count = 0;
        let trace = TurnTrace::default();
        for _ in 0..tools {
            trace.tool_started();
        }
        let result = send_chat(vec![1, 2], &trace, |body| {
            count += 1;
            assert_eq!(body, [1, 2]);
            std::future::ready(Err(failure))
        })
        .await;
        assert_eq!(result, Err(failure));
        assert_eq!(count, expected);
    }
    let mut attempts = [
        Err(ChatFailure {
            code: ModelConnectionFailed,
            http_status: None,
        }),
        Ok(vec![7]),
    ]
    .into_iter();
    let result = send_chat(vec![9], &TurnTrace::default(), |_| {
        std::future::ready(attempts.next().unwrap())
    })
    .await;
    assert_eq!(result, Ok(vec![7]));
}

fn is_text_request(body: &Value) -> bool {
    ["tools", "functions"].iter().all(|key| {
        let value = &body[key];
        value.is_null() || value.as_array().is_some_and(Vec::is_empty)
    }) && ["tool_choice", "function_call"].iter().all(|key| {
        let value = &body[key];
        value.is_null() || value == "none"
    }) && body["web_search_options"].is_null()
        && body["messages"].as_array().is_some_and(|messages| {
            messages.iter().all(|message| {
                matches!(
                    message["role"].as_str(),
                    Some("system" | "developer" | "user" | "assistant")
                ) && no_call_fields(message)
                    && (message["content"].is_string()
                        || message["content"].as_array().is_some_and(|parts| {
                            parts
                                .iter()
                                .all(|part| part["type"] == "text" && part["text"].is_string())
                        }))
            })
        })
}

impl Chat {
    pub(crate) fn text_only() -> Self {
        Self {
            mode: Mode::TextOnly,
            ..Self::default()
        }
    }

    #[cfg(target_os = "macos")]
    pub(crate) fn project() -> Self {
        Self {
            mode: Mode::Project,
            ..Self::default()
        }
    }

    pub(crate) fn arm(&self) -> Result<(), TurnError> {
        let mut phase = self.phase.lock().map_err(|_| TurnError::Execution)?;
        if *phase != Phase::Unarmed {
            return Err(TurnError::Execution);
        }
        *phase = Phase::Ready;
        Ok(())
    }

    pub(crate) fn confirmed(&self) -> bool {
        self.phase
            .lock()
            .is_ok_and(|phase| *phase == Phase::Complete)
    }

    pub(crate) fn request(&self, raw: &[u8], model: &str, secrets: &[&str]) -> Option<Vec<u8>> {
        let body: Value = serde_json::from_slice(raw).ok()?;
        if body["model"] != model
            || body["stream"] != true
            || body.get("n").is_some_and(|count| count.as_u64() != Some(1))
            || body["store"] == true
            || body["messages"].as_array()?.is_empty()
            || (self.mode == Mode::TextOnly && !is_text_request(&body))
            || private_json(&body, secrets)
            || private_text(std::str::from_utf8(raw).ok()?, secrets)
        {
            return None;
        }
        #[cfg(target_os = "macos")]
        if self.mode == Mode::Project {
            let names = crate::codex::project_tools::NAMES;
            let tools = body["tools"].as_array()?;
            if !body["functions"].is_null()
                || !body["function_call"].is_null()
                || !body["web_search_options"].is_null()
                || !(body["tool_choice"].is_null()
                    || matches!(
                        body["tool_choice"].as_str(),
                        Some("auto" | "none" | "required")
                    ))
                || tools.len() != names.len()
                || !names.iter().all(|name| {
                    tools
                        .iter()
                        .any(|tool| tool["type"] == "function" && tool["function"]["name"] == *name)
                })
            {
                return None;
            }
        }
        let mut phase = self.phase.lock().ok()?;
        if *phase != Phase::Ready {
            return None;
        }
        *phase = Phase::Waiting;
        Some(raw.to_vec())
    }

    #[cfg(test)]
    pub(crate) fn response(&self, raw: &[u8], secrets: &[&str]) -> Option<String> {
        self.response_detailed(raw, secrets).ok()
    }

    pub(crate) fn response_detailed(
        &self,
        raw: &[u8],
        secrets: &[&str],
    ) -> Result<String, FailureCode> {
        let mut phase = self
            .phase
            .lock()
            .map_err(|_| FailureCode::LocalStateInvalid)?;
        if *phase != Phase::Waiting {
            return Err(FailureCode::LocalStateInvalid);
        }
        *phase = Phase::Failed;
        let (text, called) = chat(raw, secrets, self.mode == Mode::TextOnly)?;
        *phase = if called {
            Phase::Ready
        } else {
            Phase::Complete
        };
        Ok(text.to_owned())
    }
}
