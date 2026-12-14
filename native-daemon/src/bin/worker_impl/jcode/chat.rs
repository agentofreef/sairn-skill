use crate::codex::TurnError;
#[cfg(target_os = "macos")]
pub(super) use crate::codex::darwin::{private_json, private_text};
use serde_json::Value;
use std::sync::Mutex;

#[derive(Default)]
pub(crate) struct Chat {
    phase: Mutex<Phase>,
    text_only: bool,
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

#[cfg(windows)]
pub(super) fn private_text(text: &str, secrets: &[&str]) -> bool {
    secrets.iter().any(|secret| text.contains(secret))
        || text.as_bytes().windows(48).any(|token| {
            token.starts_with(b"as_")
                && token[3].is_ascii_lowercase()
                && token[4] == b'_'
                && token[5..]
                    .iter()
                    .all(|byte| byte.is_ascii_alphanumeric() || b"_-".contains(byte))
        })
}

#[cfg(windows)]
pub(super) fn private_json(data: &Value, secrets: &[&str]) -> bool {
    match data {
        Value::String(text) => private_text(text, secrets),
        Value::Array(items) => items.iter().any(|item| private_json(item, secrets)),
        Value::Object(fields) => fields
            .iter()
            .any(|(key, item)| private_text(key, secrets) || private_json(item, secrets)),
        _ => false,
    }
}

fn no_call_fields(value: &Value) -> bool {
    ["tool_calls", "function_call", "audio", "tool_call_id"]
        .iter()
        .all(|key| value[key].is_null())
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
    #[cfg(any(windows, test))]
    pub(crate) fn text_only() -> Self {
        Self {
            text_only: true,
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
            || (self.text_only && !is_text_request(&body))
            || private_json(&body, secrets)
            || private_text(std::str::from_utf8(raw).ok()?, secrets)
        {
            return None;
        }
        let mut phase = self.phase.lock().ok()?;
        if *phase != Phase::Ready {
            return None;
        }
        *phase = Phase::Waiting;
        Some(raw.to_vec())
    }

    pub(crate) fn response(&self, raw: &[u8], secrets: &[&str]) -> Option<String> {
        let mut phase = self.phase.lock().ok()?;
        if *phase != Phase::Waiting {
            return None;
        }
        *phase = Phase::Failed;
        let (text, next) = validate_stream(raw, secrets, self.text_only, |_| Some(()))?;
        *phase = next;
        Some(text.to_owned())
    }
}

#[cfg(any(windows, test))]
pub(super) fn tool_stream(
    raw: &[u8],
    secrets: &[&str],
    capture: impl FnMut(&Value) -> Option<()>,
) -> Option<bool> {
    validate_stream(raw, secrets, false, capture).map(|(_, next)| next == Phase::Ready)
}

fn validate_stream<'raw>(
    raw: &'raw [u8],
    secrets: &[&str],
    text_only: bool,
    mut capture: impl FnMut(&Value) -> Option<()>,
) -> Option<(&'raw str, Phase)> {
    let raw = std::str::from_utf8(raw).ok()?;
    if !raw.ends_with('\n') || private_text(raw, secrets) {
        return None;
    }
    let mut finish = None;
    let mut done = false;
    let mut output = String::new();
    for line in raw
        .lines()
        .filter(|line| !line.is_empty() && !line.starts_with(':'))
    {
        if done {
            return None;
        }
        let line = line.strip_prefix("data:")?.trim_start();
        if line == "[DONE]" {
            done = true;
            continue;
        }
        let frame: Value = serde_json::from_str(line).ok()?;
        if private_json(&frame, secrets) || frame.get("error").is_some() {
            return None;
        }
        match frame["choices"].as_array()?.as_slice() {
            [] => (),
            [choice] if choice["index"].as_u64() == Some(0) && finish.is_none() => {
                let delta = &choice["delta"];
                if !choice["message"].is_null() || (text_only && !no_call_fields(delta)) {
                    return None;
                }
                capture(delta)?;
                for key in ["content", "reasoning_content"] {
                    if let Some(value) = delta[key].as_str() {
                        output.push_str(value);
                    }
                }
                if let Some(calls) = delta["tool_calls"].as_array() {
                    for call in calls {
                        if let Some(value) = call["function"]["arguments"].as_str() {
                            output.push_str(value);
                        }
                    }
                }
                if let Some(reason) = choice["finish_reason"].as_str() {
                    finish = Some(match reason {
                        "stop" => Phase::Complete,
                        "tool_calls" if !text_only => Phase::Ready,
                        _ => return None,
                    });
                }
            }
            _ => return None,
        }
    }
    if !done || private_text(&output, secrets) {
        return None;
    }
    Some((raw, finish?))
}
