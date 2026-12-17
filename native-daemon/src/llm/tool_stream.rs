use super::FailureCode::{
    self, ModelResponseInterrupted, ModelStreamInvalid, ToolArgumentsInvalid,
    ToolCallIdentityInvalid, ToolCallInvalid, ToolCallLimit,
};
use serde_json::{Value, json};

const MAX_PROBE_ARGUMENTS: usize = 256 << 10;

pub fn private_text(text: &str, secrets: &[&str]) -> bool {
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

pub fn private_json(data: &Value, secrets: &[&str]) -> bool {
    match data {
        Value::String(text) => private_text(text, secrets),
        Value::Array(items) => items.iter().any(|item| private_json(item, secrets)),
        Value::Object(fields) => fields
            .iter()
            .any(|(key, item)| private_text(key, secrets) || private_json(item, secrets)),
        _ => false,
    }
}

pub fn valid_id(value: &str) -> bool {
    value.len() <= 128
        && value
            .as_bytes()
            .first()
            .is_some_and(u8::is_ascii_alphanumeric)
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"_-".contains(&byte))
}

pub fn no_call_fields(value: &Value) -> bool {
    ["tool_calls", "function_call", "audio", "tool_call_id"]
        .iter()
        .all(|key| value[key].is_null())
}

fn validate_stream<'raw>(
    raw: &'raw [u8],
    secrets: &[&str],
    text_only: bool,
    mut visit: impl FnMut(&Value) -> Result<(), FailureCode>,
) -> Result<(&'raw str, bool), FailureCode> {
    let raw = std::str::from_utf8(raw).map_err(|_| ModelStreamInvalid)?;
    if !raw.ends_with('\n') {
        return Err(ModelResponseInterrupted);
    }
    if private_text(raw, secrets) {
        return Err(ModelStreamInvalid);
    }
    let mut finish = None;
    let mut saw_tool_calls = false;
    let mut done = false;
    let mut output = String::new();
    for record in raw.split_terminator('\n') {
        let line = record.strip_suffix('\r').unwrap_or(record);
        if line.is_empty() || line.starts_with(':') {
            continue;
        }
        if done {
            return Err(ModelStreamInvalid);
        }
        let line = line
            .strip_prefix("data:")
            .ok_or(ModelStreamInvalid)?
            .trim_start();
        if line == "[DONE]" {
            done = true;
            continue;
        }
        let frame = super::strict_json::parse(line.as_bytes()).map_err(|_| ModelStreamInvalid)?;
        if private_json(&frame, secrets) || frame.get("error").is_some() {
            return Err(ModelStreamInvalid);
        }
        let choice = match frame["choices"]
            .as_array()
            .ok_or(ModelStreamInvalid)?
            .as_slice()
        {
            [] => continue,
            [choice] if choice["index"].as_u64() == Some(0) && finish.is_none() => choice,
            _ => return Err(ModelStreamInvalid),
        };
        if !choice["message"].is_null() || !choice["delta"].is_object() {
            return Err(ModelStreamInvalid);
        }
        let delta = &choice["delta"];
        visit(delta)?;
        if text_only && !no_call_fields(delta) {
            return Err(ToolCallInvalid);
        }
        for key in ["content", "reasoning_content"] {
            if let Some(value) = delta[key].as_str() {
                output.push_str(value);
            }
        }
        if let Some(calls) = delta["tool_calls"].as_array() {
            saw_tool_calls |= !calls.is_empty();
            for call in calls {
                if let Some(value) = call["function"]["arguments"].as_str() {
                    output.push_str(value);
                }
            }
        }
        if !choice["finish_reason"].is_null() {
            finish = Some(match choice["finish_reason"].as_str() {
                Some("stop") if !saw_tool_calls => false,
                Some("tool_calls") if !text_only && saw_tool_calls => true,
                Some("stop" | "tool_calls") => return Err(ToolCallInvalid),
                Some("length") => return Err(ModelResponseInterrupted),
                _ => return Err(ModelStreamInvalid),
            });
        }
    }
    if !done {
        return Err(ModelResponseInterrupted);
    }
    if private_text(&output, secrets) {
        return Err(ModelStreamInvalid);
    }
    Ok((raw, finish.ok_or(ModelResponseInterrupted)?))
}

pub fn chat<'raw>(
    raw: &'raw [u8],
    secrets: &[&str],
    text_only: bool,
) -> Result<(&'raw str, bool), FailureCode> {
    validate_stream(raw, secrets, text_only, |_| Ok(()))
}

fn validate_assistant_delta(delta: &Value) -> Result<(), FailureCode> {
    if !delta["function_call"].is_null()
        || !delta["audio"].is_null()
        || !delta["tool_call_id"].is_null()
        || (!delta["role"].is_null() && delta["role"] != "assistant")
        || ["content", "reasoning_content"]
            .iter()
            .any(|field| !delta[field].is_null() && !delta[field].is_string())
    {
        return Err(ModelStreamInvalid);
    }
    Ok(())
}

#[derive(Default)]
struct ProbeFragments {
    id: String,
    name: String,
    arguments: String,
}

fn merge_identity(field: &mut String, value: &Value) -> Result<(), FailureCode> {
    if value.is_null() {
        return Ok(());
    }
    let text = value.as_str().ok_or(ToolCallIdentityInvalid)?;
    if field.is_empty() {
        field.push_str(text);
    } else if !text.is_empty() && field != text {
        return Err(ToolCallIdentityInvalid);
    }
    Ok(())
}

impl ProbeFragments {
    fn append(&mut self, call: &Value, remaining: &mut usize) -> Result<(), FailureCode> {
        let function = &call["function"];
        if (!call["type"].is_null() && call["type"] != "function")
            || !(function.is_object() || function.is_null() && call["id"].is_string())
        {
            return Err(ToolCallInvalid);
        }
        merge_identity(&mut self.id, &call["id"])?;
        merge_identity(&mut self.name, &function["name"])?;
        if !function["arguments"].is_null() {
            let fragment = function["arguments"].as_str().ok_or(ToolArgumentsInvalid)?;
            *remaining = remaining.checked_sub(fragment.len()).ok_or(ToolCallLimit)?;
            self.arguments.push_str(fragment);
        }
        Ok(())
    }
}

fn probe_response(data: &[u8], key: &str, expect_call: bool) -> Option<String> {
    let mut content = String::new();
    let mut reasoning = String::new();
    let mut sample = ProbeFragments::default();
    let mut remaining = MAX_PROBE_ARGUMENTS;
    let (_, called) = validate_stream(data, &[key], false, |delta| {
        validate_assistant_delta(delta)?;
        content.push_str(delta["content"].as_str().unwrap_or_default());
        reasoning.push_str(delta["reasoning_content"].as_str().unwrap_or_default());
        if delta["tool_calls"].is_null() {
            return Ok(());
        }
        match delta["tool_calls"]
            .as_array()
            .ok_or(ToolCallInvalid)?
            .as_slice()
        {
            [] => Ok(()),
            [call] if expect_call && call["index"].as_u64() == Some(0) => {
                sample.append(call, &mut remaining)
            }
            _ => Err(ToolCallInvalid),
        }
    })
    .ok()?;
    if called != expect_call || private_text(&content, &[key]) || private_text(&reasoning, &[key]) {
        return None;
    }
    if !called {
        return Some(content);
    }
    let input = super::strict_json::parse(sample.arguments.as_bytes()).ok()?;
    (valid_id(&sample.id)
        && sample.name == "list_files"
        && input == json!({"path":"."})
        && !private_text(&sample.arguments, &[key])
        && !private_json(&input, &[key]))
    .then_some(sample.id)
}

pub(super) fn probe_call(data: &[u8], key: &str) -> Option<String> {
    probe_response(data, key, true)
}

pub(super) fn probe_answer(data: &[u8], key: &str) -> Option<String> {
    probe_response(data, key, false)
}
