use serde_json::{Value, json};

fn text_blocks(content: &Value) -> Option<Vec<Value>> {
    if content.is_null() {
        return Some(Vec::new());
    }
    if let Some(text) = content.as_str() {
        return Some(if text.is_empty() {
            Vec::new()
        } else {
            vec![json!({"type":"text","text":text})]
        });
    }
    content
        .as_array()?
        .iter()
        .map(|part| {
            (part["type"] == "text").then_some(())?;
            Some(json!({"type":"text","text":part["text"].as_str()?}))
        })
        .collect()
}

pub fn request(raw: &[u8]) -> Option<Vec<u8>> {
    let chat: Value = serde_json::from_slice(raw).ok()?;
    let mut system = Vec::new();
    let mut messages: Vec<Value> = Vec::new();
    let mut has_tools = false;
    for message in chat["messages"].as_array()? {
        let role = message["role"].as_str()?;
        let mut content = text_blocks(&message["content"])?;
        let role = match role {
            "system" | "developer" => {
                system.extend(content);
                continue;
            }
            "user" => "user",
            "assistant" => {
                if let Some(calls) = message.get("tool_calls").filter(|calls| !calls.is_null()) {
                    for call in calls.as_array()? {
                        if call["type"] != "function" {
                            return None;
                        }
                        let input: Value =
                            serde_json::from_str(call["function"]["arguments"].as_str()?).ok()?;
                        input.as_object()?;
                        content.push(json!({"type":"tool_use","id":call["id"].as_str()?,"name":call["function"]["name"].as_str()?,"input":input}));
                        has_tools = true;
                    }
                }
                "assistant"
            }
            "tool" => {
                content = vec![
                    json!({"type":"tool_result","tool_use_id":message["tool_call_id"].as_str()?,"content":content}),
                ];
                has_tools = true;
                "user"
            }
            _ => return None,
        };
        if !content.is_empty() {
            if let Some(last) = messages.last_mut().filter(|last| last["role"] == role) {
                last["content"].as_array_mut()?.extend(content);
            } else {
                messages.push(json!({"role":role,"content":content}));
            }
        }
    }
    if messages.is_empty() {
        return None;
    }
    let limit = chat["max_completion_tokens"]
        .as_u64()
        .or_else(|| chat["max_tokens"].as_u64())
        .unwrap_or(4096)
        .clamp(1, 8192);
    let mut body = json!({"model":chat["model"].as_str()?,"messages":messages,"max_tokens":limit,"stream":false});
    if !system.is_empty() {
        body["system"] = json!(system);
    }
    if let Some(tools) = chat.get("tools").filter(|tools| !tools.is_null()) {
        let tools: Vec<_> = tools
            .as_array()?
            .iter()
            .map(|tool| {
                (tool["type"] == "function").then_some(())?;
                let function = &tool["function"];
                let schema = function["parameters"].as_object()?;
                let mut tool = json!({"name":function["name"].as_str()?,"input_schema":schema});
                if let Some(description) = function["description"].as_str() {
                    tool["description"] = json!(description);
                }
                Some(tool)
            })
            .collect::<Option<_>>()?;
        if !tools.is_empty() {
            let choice = match &chat["tool_choice"] {
                Value::Null => json!({"type":"auto"}),
                Value::String(choice) if choice == "auto" => json!({"type":"auto"}),
                Value::String(choice) if choice == "required" => json!({"type":"any"}),
                Value::String(choice) if choice == "none" => json!({"type":"none"}),
                choice if choice["type"] == "function" => {
                    json!({"type":"tool","name":choice["function"]["name"].as_str()?})
                }
                _ => return None,
            };
            body["tools"] = json!(tools);
            body["tool_choice"] = choice;
            if chat["parallel_tool_calls"] == false && body["tool_choice"]["type"] != "none" {
                body["tool_choice"]["disable_parallel_tool_use"] = json!(true);
            }
        }
    }
    if has_tools && body["tools"].is_null() {
        return None;
    }
    serde_json::to_vec(&body).ok()
}

pub fn stream(raw: &[u8], model: &str) -> Option<String> {
    let message: Value = serde_json::from_slice(raw).ok()?;
    if message["type"] != "message"
        || message["role"] != "assistant"
        || message.get("error").is_some()
    {
        return None;
    }
    let mut text = String::new();
    let mut tools = Vec::new();
    for block in message["content"].as_array()? {
        match block["type"].as_str()? {
            "text" => text.push_str(block["text"].as_str()?),
            "tool_use" => {
                let arguments = serde_json::to_string(block["input"].as_object()?).ok()?;
                tools.push(
                    json!({"index":tools.len(),"id":block["id"].as_str()?,"type":"function",
                    "function":{"name":block["name"].as_str()?,"arguments":arguments}}),
                );
            }
            _ => return None,
        }
    }
    let finish = match message["stop_reason"].as_str()? {
        "tool_use" if !tools.is_empty() => "tool_calls",
        "end_turn" | "stop_sequence" if !text.is_empty() && tools.is_empty() => "stop",
        "max_tokens" if !text.is_empty() && tools.is_empty() => "length",
        _ => return None,
    };
    let mut delta = json!({"role":"assistant"});
    if !text.is_empty() {
        delta["content"] = json!(text);
    }
    if !tools.is_empty() {
        delta["tool_calls"] = json!(tools);
    }
    let frame = |delta: Value, finish: Value| {
        json!({"id":"sairn-model-reply","object":"chat.completion.chunk","model":model,
        "choices":[{"index":0,"delta":delta,"finish_reason":finish}]})
    };
    Some(format!(
        "data: {}\n\ndata: {}\n\ndata: [DONE]\n\n",
        frame(delta, Value::Null),
        frame(json!({}), json!(finish))
    ))
}
