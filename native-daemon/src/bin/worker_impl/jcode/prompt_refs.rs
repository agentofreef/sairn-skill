use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(transparent)]
pub(super) struct PromptRefs(Vec<Entry>);

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Entry {
    id: Uuid,
    text: String,
}

pub(super) fn reference(id: Uuid) -> String {
    format!("sairn-prompt-ref-{}", id.simple())
}

fn upstream_session_context(message: &Value) -> bool {
    if message["role"] != "user" || !message.as_object().is_some_and(|fields| fields.len() == 2) {
        return false;
    }
    let Some(context) = message["content"].as_str().and_then(|text| {
        text.strip_prefix("<system-reminder>\n# Session Context\n")?
            .strip_suffix("\n</system-reminder>")
    }) else {
        return false;
    };
    let mut lines = context.lines();
    ["Date: ", "Time: ", "Timezone: "]
        .iter()
        .all(|prefix| lines.next().is_some_and(|line| line.starts_with(prefix)))
        && lines.next() == Some("OS: windows")
        && ["Architecture: ", "Jcode version: "]
            .iter()
            .all(|prefix| lines.next().is_some_and(|line| line.starts_with(prefix)))
        && !context.contains(['<', '>'])
        && !context.contains("sairn-prompt-ref-")
}

fn forwarded_reference(text: &str) -> &str {
    text.strip_prefix('[')
        .and_then(|text| text.split_once("] "))
        .filter(|(timestamp, _)| chrono::DateTime::parse_from_rfc3339(timestamp).is_ok())
        .map_or(text, |(_, reference)| reference)
}

impl PromptRefs {
    pub(super) fn add(&mut self, text: &str) -> Uuid {
        let id = Uuid::new_v4();
        self.0.push(Entry {
            id,
            text: text.to_owned(),
        });
        id
    }

    pub(super) fn resolve(&self, raw: &[u8], limit: usize) -> Option<Vec<u8>> {
        if raw.len() > limit || self.0.is_empty() {
            return None;
        }
        let mut body: Value = serde_json::from_slice(raw).ok()?;
        let mut entries = self.0.iter();
        let messages = body.get_mut("messages")?.as_array_mut()?;
        if let Some(index) = messages
            .iter()
            .position(|message| !matches!(message["role"].as_str(), Some("system" | "developer")))
            && upstream_session_context(&messages[index])
        {
            messages.remove(index);
        }
        for message in messages.iter_mut().filter(|item| item["role"] == "user") {
            let entry = entries.next()?;
            let token = reference(entry.id);
            let content = message.get_mut("content")?;
            let content = match content {
                Value::Array(parts) => {
                    let [part] = parts.as_mut_slice() else {
                        return None;
                    };
                    if part["type"] != "text" {
                        return None;
                    }
                    part.get_mut("text")?
                }
                other => other,
            };
            if forwarded_reference(content.as_str()?) != token {
                return None;
            }
            *content = Value::String(entry.text.clone());
        }
        if entries.next().is_some() {
            return None;
        }
        let output = serde_json::to_vec(&body).ok()?;
        (output.len() <= limit).then_some(output)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn requires_all_user_references_in_order() {
        let mut refs = PromptRefs::default();
        let first = reference(refs.add("private first prompt\nwith context"));
        let next = reference(refs.add("private follow-up"));
        let mut wire = json!({"messages": [
            {"role": "system", "content": "configured instructions"},
            {"role": "user", "content": first},
            {"role": "assistant", "content": "first response"},
            {"role": "user", "content": [{"type": "text", "text": next}]},
        ]});
        let resolve = |request: &Value| refs.resolve(request.to_string().as_bytes(), 4096);
        let body: Value = serde_json::from_slice(&resolve(&wire).unwrap()).unwrap();
        assert_eq!(body["messages"][0], wire["messages"][0]);
        assert_eq!(
            body["messages"][1]["content"],
            "private first prompt\nwith context"
        );
        assert_eq!(body["messages"][2], wire["messages"][2]);
        assert_eq!(
            body["messages"][3]["content"][0]["text"],
            "private follow-up"
        );
        let messages = wire["messages"].as_array_mut().unwrap();
        messages.swap(1, 3);
        let mut missing = wire.clone();
        missing["messages"].as_array_mut().unwrap().pop();
        assert!(resolve(&wire).is_none());
        assert!(resolve(&missing).is_none());
    }

    #[test]
    fn rejects_wrapped_or_oversized_requests() {
        let mut refs = PromptRefs::default();
        let token = reference(refs.add(&"long text ".repeat(256)));
        let body = json!({"messages":[{"role":"user","content":token}]}).to_string();
        assert!(refs.resolve(body.as_bytes(), 1024).is_none());
        let body =
            json!({"messages":[{"role":"user","content":format!("extra: {token}")}]}).to_string();
        assert!(refs.resolve(body.as_bytes(), 4096).is_none());
    }

    #[test]
    fn removes_only_the_leading_upstream_context_and_reference_timestamp() {
        let mut refs = PromptRefs::default();
        let token = reference(refs.add("authorized text"));
        let startup_text = "<system-reminder>\n# Session Context\nDate: 2026-12-10\nTime: 15:18:49\nTimezone: +08:00\nOS: windows\nArchitecture: aarch64\nJcode version: v1.5.0\nWorking directory: C:\\private\\fixture\n</system-reminder>";
        let startup = json!({"role":"user", "content":startup_text});
        let resolve = |request: &Value| refs.resolve(request.to_string().as_bytes(), 4096);
        let mut input = json!({"messages":[
            {"role":"system", "content":"system instruction"},
            startup,
            {"role":"user", "content": format!("[2026-12-10T07:18:49.714Z] {token}")},
        ]});
        let output: Value = serde_json::from_slice(&resolve(&input).unwrap()).unwrap();
        assert_eq!(output["messages"].as_array().unwrap().len(), 2);
        assert_eq!(output["messages"][1]["content"], "authorized text");

        let mut repeated = input.clone();
        repeated["messages"].as_array_mut().unwrap().push(startup);
        assert!(resolve(&repeated).is_none());
        let mut tool = input.clone();
        tool["messages"][1]["tool_calls"] = json!([]);
        assert!(resolve(&tool).is_none());
        input["messages"][2]["content"] = json!(format!("[not-a-time] {token}"));
        assert!(resolve(&input).is_none());
    }
}
