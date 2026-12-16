use super::WorkspaceAccess;
use agent_social_runtime::llm::{
    FailureCode,
    tool_stream::{Completion, decode, private_json},
};
use serde::Deserialize;
use serde_json::{Value, json};

const MAX_CALLS: usize = 12;

#[derive(Debug, Deserialize)]
#[serde(
    tag = "name",
    content = "arguments",
    rename_all = "snake_case",
    deny_unknown_fields
)]
pub(super) enum Action {
    ListFiles {
        path: String,
    },
    ReadFile {
        path: String,
    },
    WriteFile {
        path: String,
        content: String,
    },
    RunCli {
        command: String,
        directory: Option<String>,
        output: Option<String>,
    },
}

impl Action {
    pub(super) fn authorized(&self, access: WorkspaceAccess) -> bool {
        match self {
            Self::WriteFile { .. }
            | Self::RunCli {
                output: Some(_), ..
            } => access == WorkspaceAccess::Full,
            _ => access != WorkspaceAccess::None,
        }
    }
}

fn definitions(access: WorkspaceAccess) -> Value {
    let function = |name: &str, description: &str, properties: Value, required: &[&str]| {
        json!({
            "type":"function", "function":{"name":name, "description":description,
                "parameters":{"type":"object","properties":properties,"required":required,"additionalProperties":false}}
        })
    };
    let path = json!({"type":"string","description":"Relative path in the assigned workspace. Use . for root. No .git or parent traversal."});
    let mut cli = json!({"command":{"type":"string"},"directory":path});
    let mut tools = vec![
        function(
            "list_files",
            "List a directory in the assigned workspace.",
            json!({"path":path}),
            &["path"],
        ),
        function(
            "read_file",
            "Read a UTF-8 workspace file up to 128 KiB.",
            json!({"path":path}),
            &["path"],
        ),
    ];
    if access == WorkspaceAccess::Full {
        tools.push(function(
            "write_file",
            "Create or replace a UTF-8 file up to 128 KiB, only as requested by the owner.",
            json!({"path":path,"content":{"type":"string"}}),
            &["path", "content"],
        ));
        cli["output"] = json!({"type":"string","description":"One relative UTF-8 output file to save back to the selected directory on exit 0. Other changes are discarded."});
    }
    tools.push(function("run_cli", "Run a Windows cmd.exe command for up to 30s in a fresh, disposable copy of directory (default .; max 32 MiB, 4096 entries). System PATH only. No network capabilities, owner credentials or .git. Use relative paths and list_files instead of dir. Changes are discarded unless an output is explicitly permitted and selected.", cli, &["command"]));
    json!(tools)
}

pub(super) struct Exchange {
    body: Value,
    access: WorkspaceAccess,
    ids: Vec<String>,
}

pub(super) enum Step {
    Complete,
    Invoke(Action),
}

impl Exchange {
    pub(super) fn new(original: &[u8], access: WorkspaceAccess) -> Option<Self> {
        if access == WorkspaceAccess::None {
            return None;
        }
        let mut body: Value = serde_json::from_slice(original).ok()?;
        body["messages"].as_array()?;
        body["tools"] = definitions(access);
        body["tool_choice"] = json!("auto");
        body["parallel_tool_calls"] = json!(false);
        Some(Self {
            body,
            access,
            ids: Vec::new(),
        })
    }

    pub(super) fn request(&self, limit: usize) -> Option<Vec<u8>> {
        let raw = serde_json::to_vec(&self.body).ok()?;
        (raw.len() <= limit).then_some(raw)
    }

    pub(super) fn step(&mut self, data: &[u8], secrets: &[&str]) -> Result<Step, FailureCode> {
        let Completion::Call {
            id,
            name,
            input,
            message,
        } = decode(data, secrets)?
        else {
            return Ok(Step::Complete);
        };
        if self.ids.contains(&id) || self.ids.len() >= MAX_CALLS {
            return Err(FailureCode::ToolCallInvalid);
        }
        let action: Action = serde_json::from_value(json!({"name":name,"arguments":input}))
            .map_err(|_| FailureCode::ToolCallInvalid)?;
        if !action.authorized(self.access) {
            return Err(FailureCode::WorkspaceAccessDenied);
        }
        self.body["messages"]
            .as_array_mut()
            .ok_or(FailureCode::LocalStateInvalid)?
            .push(message);
        self.ids.push(id);
        Ok(Step::Invoke(action))
    }

    pub(super) fn result(&mut self, value: Value, secrets: &[&str]) -> Option<()> {
        let text = if private_json(&value, secrets) {
            json!({"error":"Sensitive tool output withheld"}).to_string()
        } else {
            value.to_string()
        };
        self.body["messages"]
            .as_array_mut()?
            .push(json!({"role":"tool","tool_call_id":self.ids.last()?,"content":text}));
        Some(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::jcode::Chat;

    const REQUEST: &[u8] =
        br#"{"model":"test","stream":true,"messages":[{"role":"user","content":"owner"}]}"#;

    fn event(name: &str, args: Value) -> String {
        let args = args.to_string();
        let first = json!({"index":0,"id":"call_1","type":"function","function":{"name":name,"arguments":&args[..1]}});
        let second = json!({"index":0,"function":{"arguments":&args[1..]}});
        let frame = |call, reason: Value| json!({"choices":[{"index":0,"delta":{"tool_calls":[call]},"finish_reason":reason}]});
        format!(
            "data: {}\n\ndata: {}\n\ndata: [DONE]\n\n",
            frame(first, Value::Null),
            frame(second, json!("tool_calls"))
        )
    }

    #[test]
    fn only_armed_owner_modes_offer_tools_and_save_outputs() {
        assert!(Exchange::new(REQUEST, WorkspaceAccess::None).is_none());
        let mut read = Exchange::new(REQUEST, WorkspaceAccess::Read).unwrap();
        assert!(!read.body["tools"].to_string().contains("write_file"));
        for (name, args) in [
            ("write_file", json!({"path":"a","content":"ok"})),
            ("run_cli", json!({"command":"echo ok > a","output":"a"})),
        ] {
            let raw = event(name, args);
            assert!(read.step(raw.as_bytes(), &[]).is_err());
            let mut full = Exchange::new(REQUEST, WorkspaceAccess::Full).unwrap();
            match full.step(raw.as_bytes(), &[]).unwrap() {
                Step::Invoke(Action::WriteFile { path, content }) => {
                    assert_eq!((path.as_str(), content.as_str()), ("a", "ok"))
                }
                Step::Invoke(Action::RunCli {
                    command,
                    directory,
                    output,
                }) => {
                    assert!(directory.is_none());
                    assert_eq!(
                        (command.as_str(), output.as_deref()),
                        ("echo ok > a", Some("a"))
                    );
                }
                _ => panic!("wrong action"),
            }
        }
        let mut list = Exchange::new(REQUEST, WorkspaceAccess::Read).unwrap();
        assert!(
            matches!(list.step(event("list_files", json!({"path":"."})).as_bytes(), &[]), Ok(Step::Invoke(Action::ListFiles {path})) if path == ".")
        );
        let raw = event("read_file", json!({"path":"a"}));
        assert!(
            matches!(read.step(raw.as_bytes(), &[]), Ok(Step::Invoke(Action::ReadFile {path})) if path == "a")
        );
        read.result(json!({"text":"private-fixture"}), &["private-fixture"])
            .unwrap();
        assert!(read.request(20).is_none());
        let next = String::from_utf8(read.request(8192).unwrap()).unwrap();
        assert!(!next.contains("private-fixture"));
        assert!(next.contains("withheld"));
        assert!(read.step(raw.as_bytes(), &[]).is_err());
        assert!(matches!(read.step(b"data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"answer\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n", &[]), Ok(Step::Complete)));
    }

    #[test]
    fn duplicate_fields_in_a_tool_frame_or_split_arguments_never_authorize_an_action() {
        use agent_social_runtime::llm::FailureCode::*;
        let call = event("list_files", json!({"path":"."}));
        for (invalid, code) in [
            (
                call.replace(
                    r#""name":"list_files""#,
                    r#""name":"write_file","name":"list_files""#,
                ),
                ModelStreamInvalid,
            ),
            (
                call.replace(
                    r#"\"path\":\".\""#,
                    r#"\"path\":\"..\",\"pa\\u0074h\":\".\""#,
                ),
                ToolCallInvalid,
            ),
        ] {
            assert_ne!(call, invalid);
            let mut exchange = Exchange::new(REQUEST, WorkspaceAccess::Read).unwrap();
            assert_eq!(exchange.step(invalid.as_bytes(), &[]).err(), Some(code));
            assert!(exchange.ids.is_empty());
        }
    }

    #[test]
    fn unfinished_calls_bad_fragments_and_denied_actions_have_distinct_outcomes() {
        use agent_social_runtime::llm::FailureCode::*;
        let call = event("list_files", json!({"path":"."}));
        let mut exchange = Exchange::new(REQUEST, WorkspaceAccess::Read).unwrap();
        for (invalid, code) in [
            (call.replace("data: [DONE]", ""), ModelResponseInterrupted),
            (call.repeat(2), ModelStreamInvalid),
            (
                call.replace("\"index\":0,\"type\"", "\"index\":1,\"type\""),
                ToolCallInvalid,
            ),
            (call.replace("call_1", "bad id"), ToolCallInvalid),
            (call.replace("list_files", "unknown"), ToolCallInvalid),
            (event("read_file", json!({"other":"."})), ToolCallInvalid),
            (
                event("write_file", json!({"path":"a","content":"b"})),
                WorkspaceAccessDenied,
            ),
        ] {
            assert_eq!(exchange.step(invalid.as_bytes(), &[]).err(), Some(code));
            assert!(exchange.ids.is_empty());
            assert_eq!(exchange.body["messages"].as_array().unwrap().len(), 1);
        }
        assert!(matches!(
            exchange.step(call.as_bytes(), &[]),
            Ok(Step::Invoke(_))
        ));
        assert_eq!(
            exchange.step(call.as_bytes(), &[]).err(),
            Some(ToolCallInvalid)
        );
        assert_eq!(exchange.ids.len(), 1);
    }

    #[test]
    fn incomplete_malformed_and_secret_streams_never_dispatch() {
        let raw = event("run_cli", json!({"command":"echo fixture"}));
        for invalid in [
            raw.replace("[DONE]", ""),
            raw.replace(
                "\"finish_reason\":\"tool_calls\"",
                "\"finish_reason\":\"stop\"",
            ),
            raw.replace("call_1", ""),
            raw.replace("run_cli", "shell"),
            raw.replace("fixture", "private-key"),
            raw.replace("\"delta\":{", "\"message\":{},\"delta\":{"),
            raw.replace("\"delta\":{", "\"delta\":{\"role\":\"user\","),
        ] {
            let mut full = Exchange::new(REQUEST, WorkspaceAccess::Full).unwrap();
            assert!(
                full.step(invalid.as_bytes(), &["private-key"]).is_err(),
                "{invalid}"
            );
        }
        let outer = Chat::text_only();
        outer.arm().unwrap();
        outer.request(REQUEST, "test", &[]).unwrap();
        assert!(outer.response(raw.as_bytes(), &[]).is_none());
        assert!(!outer.confirmed());
    }
}
