use super::FailureCode::{
    self, ModelResponseInterrupted, ModelStreamInvalid, ToolArgumentsInvalid, ToolCallDuplicate,
    ToolCallIdentityInvalid, ToolCallInvalid, ToolCallLimit,
};
use serde_json::{Value, json};
use std::ops::Range;

pub const MAX_CALLS: usize = 12;
const MAX_ARGUMENTS: usize = 256 << 10;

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
    mut visit: impl FnMut(Range<usize>, &mut Value) -> Result<(), FailureCode>,
) -> Result<(&'raw str, bool), FailureCode> {
    let raw = std::str::from_utf8(raw).map_err(|_| ModelStreamInvalid)?;
    if !raw.ends_with('\n') {
        return Err(ModelResponseInterrupted);
    }
    if private_text(raw, secrets) {
        return Err(ModelStreamInvalid);
    }
    let mut finish = None;
    let mut done = false;
    let mut output = String::new();
    let mut offset = 0;
    for record in raw.split_terminator('\n') {
        let line = record.strip_suffix('\r').unwrap_or(record);
        let end = offset + line.len();
        offset += record.len() + 1;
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
        let mut frame =
            super::strict_json::parse(line.as_bytes()).map_err(|_| ModelStreamInvalid)?;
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
        visit(end - line.len()..end, &mut frame)?;
        let choice = &frame["choices"][0];
        let delta = &choice["delta"];
        if text_only && !no_call_fields(delta) {
            return Err(ToolCallInvalid);
        }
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
        if !choice["finish_reason"].is_null() {
            finish = Some(match choice["finish_reason"].as_str() {
                Some("stop") => false,
                Some("tool_calls") if !text_only => true,
                Some("tool_calls") => return Err(ToolCallInvalid),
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
    validate_stream(raw, secrets, text_only, |_, _| Ok(()))
}

fn assistant_delta(frame: &mut Value) -> Result<&mut Value, FailureCode> {
    let delta = &mut frame["choices"][0]["delta"];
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
    Ok(delta)
}

pub fn workspace_answer(data: Vec<u8>) -> Result<Vec<u8>, FailureCode> {
    let mut answer = Vec::new();
    let mut copied = 0;
    validate_stream(&data, &[], true, |payload, frame| {
        let delta = assistant_delta(frame)?;
        if delta["tool_calls"].as_array().is_some_and(Vec::is_empty) {
            delta
                .as_object_mut()
                .ok_or(ModelStreamInvalid)?
                .remove("tool_calls");
            answer.extend_from_slice(&data[copied..payload.start]);
            serde_json::to_writer(&mut answer, frame).map_err(|_| ModelStreamInvalid)?;
            copied = payload.end;
        }
        Ok(())
    })?;
    if copied == 0 {
        return Ok(data);
    }
    answer.extend_from_slice(&data[copied..]);
    Ok(answer)
}

pub enum Completion {
    Answer(String),
    Calls {
        calls: Vec<ToolCall>,
        message: Value,
    },
}

pub struct ToolCall {
    pub id: String,
    pub name: String,
    pub input: Value,
}

#[derive(Default)]
struct Fragments {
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

impl Fragments {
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

pub fn decode(data: &[u8], secrets: &[&str]) -> Result<Completion, FailureCode> {
    let mut content = String::new();
    let mut reasoning = String::new();
    let mut fragments = Vec::new();
    let mut remaining = MAX_ARGUMENTS;
    let (_, called) = validate_stream(data, secrets, false, |_, frame| {
        let delta = assistant_delta(frame)?;
        content.push_str(delta["content"].as_str().unwrap_or_default());
        reasoning.push_str(delta["reasoning_content"].as_str().unwrap_or_default());
        if delta["tool_calls"].is_null() {
            return Ok(());
        }
        let mut seen = [false; MAX_CALLS];
        for call in delta["tool_calls"].as_array().ok_or(ToolCallInvalid)? {
            let index = call["index"].as_u64().ok_or(ToolCallIdentityInvalid)?;
            if index >= MAX_CALLS as u64 {
                return Err(ToolCallLimit);
            }
            let index = index as usize;
            if seen[index] {
                return Err(ToolCallIdentityInvalid);
            }
            seen[index] = true;
            if fragments.len() <= index {
                fragments.resize_with(index + 1, Fragments::default);
            }
            fragments[index].append(call, &mut remaining)?;
        }
        Ok(())
    })?;
    if called == fragments.is_empty() {
        return Err(ToolCallInvalid);
    }
    if private_text(&content, secrets) || private_text(&reasoning, secrets) {
        return Err(ModelStreamInvalid);
    }
    if !called {
        return Ok(Completion::Answer(content));
    }
    let mut calls: Vec<ToolCall> = Vec::with_capacity(fragments.len());
    let mut wire = Vec::with_capacity(fragments.len());
    for Fragments {
        id,
        name,
        arguments,
    } in fragments
    {
        if !valid_id(&id) || name.is_empty() {
            return Err(ToolCallIdentityInvalid);
        }
        if calls.iter().any(|previous| previous.id == id) {
            return Err(ToolCallDuplicate);
        }
        let input =
            super::strict_json::parse(arguments.as_bytes()).map_err(|_| ToolArgumentsInvalid)?;
        if private_text(&arguments, secrets) || private_json(&input, secrets) {
            return Err(ModelStreamInvalid);
        }
        wire.push(
            json!({"id":id,"type":"function","function":{"name":name,"arguments":arguments}}),
        );
        calls.push(ToolCall { id, name, input });
    }
    let mut message = json!({"role":"assistant","content":content,"tool_calls":wire});
    if !reasoning.is_empty() {
        message["reasoning_content"] = json!(reasoning);
    }
    Ok(Completion::Calls { calls, message })
}

pub(super) fn probe_call(data: &[u8], key: &str) -> Option<String> {
    let Completion::Calls { calls, .. } = decode(data, &[key]).ok()? else {
        return None;
    };
    let [call] = calls.as_slice() else {
        return None;
    };
    (call.name == "list_files" && call.input == json!({"path":"."})).then(|| call.id.clone())
}

pub(super) fn probe_answer(data: &[u8], key: &str) -> Option<String> {
    match decode(data, &[key]).ok()? {
        Completion::Answer(text) => Some(text),
        _ => None,
    }
}
