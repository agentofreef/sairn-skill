use super::FailureCode::{self, ModelResponseInterrupted, ModelStreamInvalid, ToolCallInvalid};
use serde_json::{Value, json};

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
    mut capture: impl FnMut(&Value) -> Result<(), FailureCode>,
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
    for line in raw
        .lines()
        .filter(|line| !line.is_empty() && !line.starts_with(':'))
    {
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
        let delta = &choice["delta"];
        if !choice["message"].is_null() || !delta.is_object() {
            return Err(ModelStreamInvalid);
        }
        if text_only && !no_call_fields(delta) {
            return Err(ToolCallInvalid);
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
    validate_stream(raw, secrets, text_only, |_| Ok(()))
}

pub enum Completion {
    Answer(String),
    Call {
        id: String,
        name: String,
        input: Value,
        message: Value,
    },
}

pub fn decode(data: &[u8], secrets: &[&str]) -> Result<Completion, FailureCode> {
    let mut content = String::new();
    let mut reasoning = String::new();
    let mut identity = None;
    let mut arguments = String::new();
    let (_, called) = validate_stream(data, secrets, false, |delta| {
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
        content.push_str(delta["content"].as_str().unwrap_or_default());
        reasoning.push_str(delta["reasoning_content"].as_str().unwrap_or_default());
        if delta["tool_calls"].is_null() {
            return Ok(());
        }
        let [call] = delta["tool_calls"]
            .as_array()
            .ok_or(ToolCallInvalid)?
            .as_slice()
        else {
            return Err(ToolCallInvalid);
        };
        let function = &call["function"];
        if call["index"] != 0
            || (!call["type"].is_null() && call["type"] != "function")
            || !function.is_object()
        {
            return Err(ToolCallInvalid);
        }
        if identity.is_none() {
            let id = call["id"]
                .as_str()
                .filter(|id| valid_id(id))
                .ok_or(ToolCallInvalid)?;
            let name = function["name"].as_str().ok_or(ToolCallInvalid)?;
            identity = Some((id.to_owned(), name.to_owned()));
        } else if !call["id"].is_null() || !function["name"].is_null() {
            return Err(ToolCallInvalid);
        }
        if !function["arguments"].is_null() {
            arguments.push_str(function["arguments"].as_str().ok_or(ToolCallInvalid)?);
        }
        if arguments.len() > MAX_ARGUMENTS {
            return Err(ToolCallInvalid);
        }
        Ok(())
    })?;
    if called != identity.is_some() {
        return Err(ToolCallInvalid);
    }
    if private_text(&content, secrets) || private_text(&reasoning, secrets) {
        return Err(ModelStreamInvalid);
    }
    let Some((id, name)) = identity else {
        return Ok(Completion::Answer(content));
    };
    let input = super::strict_json::parse(arguments.as_bytes()).map_err(|_| ToolCallInvalid)?;
    if private_json(&input, secrets) {
        return Err(ToolCallInvalid);
    }
    let mut message = json!({"role":"assistant","content":content,"tool_calls":[{
        "id":id,"type":"function","function":{"name":name,"arguments":arguments}
    }]});
    if !reasoning.is_empty() {
        message["reasoning_content"] = json!(reasoning);
    }
    Ok(Completion::Call {
        id,
        name,
        input,
        message,
    })
}

pub(super) fn probe_call(data: &[u8], key: &str) -> Option<String> {
    match decode(data, &[key]).ok()? {
        Completion::Call {
            id, name, input, ..
        } if name == "list_files" && input == json!({"path":"."}) => Some(id),
        _ => None,
    }
}

pub(super) fn probe_answer(data: &[u8], key: &str) -> Option<String> {
    match decode(data, &[key]).ok()? {
        Completion::Answer(text) => Some(text),
        _ => None,
    }
}
