use super::WorkspaceAccess;
use agent_social_runtime::llm::{
    FailureCode,
    tool_stream::{Completion, MAX_CALLS, ToolCall, decode, private_json},
};
use serde::Deserialize;
use serde_json::{Value, json};

const CORRECTION: &str = "The last read request had invalid parameters and was not run. Use only list_files or read_file with exactly one string parameter named path. Use a fresh call ID and do not repeat prior reads. You may also answer using existing results.";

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
    fn parse(call: &ToolCall) -> Result<Self, FailureCode> {
        if !matches!(
            call.name.as_str(),
            "list_files" | "read_file" | "write_file" | "run_cli"
        ) {
            return Err(FailureCode::ToolNameInvalid);
        }
        if !call.input.is_object() {
            return Err(FailureCode::ToolArgumentsInvalid);
        }
        serde_json::from_value(json!({"name":call.name,"arguments":call.input}))
            .map_err(|_| FailureCode::ToolArgumentsInvalid)
    }

    fn read_key(&self) -> Option<(bool, String)> {
        let path = match self {
            Self::ListFiles { path } | Self::ReadFile { path } => path,
            _ => return None,
        };
        Some((
            matches!(self, Self::ListFiles { .. }),
            path.replace('\\', "/").to_lowercase(),
        ))
    }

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
    reads: Vec<(bool, String)>,
    rejected_id: Option<String>,
}

pub(super) enum Step {
    Complete,
    Correct,
    Invoke(Vec<(String, Action)>),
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
            reads: Vec::new(),
            rejected_id: None,
        })
    }

    pub(super) fn request(&self, limit: usize) -> Option<Vec<u8>> {
        let raw = serde_json::to_vec(&self.body).ok()?;
        (raw.len() <= limit).then_some(raw)
    }

    pub(super) fn step(&mut self, data: &[u8], secrets: &[&str]) -> Result<Step, FailureCode> {
        let Completion::Calls { calls, message } = decode(data, secrets)? else {
            return Ok(Step::Complete);
        };
        if self.ids.len() + calls.len() > MAX_CALLS {
            return Err(FailureCode::ToolCallLimit);
        }
        if calls
            .iter()
            .any(|call| self.ids.contains(&call.id) || self.rejected_id.as_ref() == Some(&call.id))
        {
            return Err(FailureCode::ToolCallDuplicate);
        }
        let batch = calls.len() > 1;
        let corrected = self.rejected_id.is_some();
        let mut actions = Vec::with_capacity(calls.len());
        let mut reads = Vec::new();
        for call in calls {
            let action = match Action::parse(&call) {
                Err(FailureCode::ToolArgumentsInvalid)
                    if !batch
                        && !corrected
                        && self.access == WorkspaceAccess::Read
                        && self.reads.len() == self.ids.len()
                        && matches!(call.name.as_str(), "list_files" | "read_file") =>
                {
                    self.body["tools"]
                        .as_array_mut()
                        .ok_or(FailureCode::LocalStateInvalid)?
                        .retain(|tool| tool["function"]["name"] != "run_cli");
                    self.body["messages"]
                        .as_array_mut()
                        .ok_or(FailureCode::LocalStateInvalid)?
                        .push(json!({"role":"user","content":CORRECTION}));
                    self.rejected_id = Some(call.id);
                    return Ok(Step::Correct);
                }
                result => result?,
            };
            if !action.authorized(self.access) {
                return Err(FailureCode::WorkspaceAccessDenied);
            }
            if let Some(key) = action.read_key() {
                if corrected && (self.reads.contains(&key) || reads.contains(&key)) {
                    return Err(FailureCode::ToolCallDuplicate);
                }
                reads.push(key);
            } else if batch {
                return Err(FailureCode::ToolBatchUnsupported);
            } else if corrected {
                return Err(FailureCode::WorkspaceAccessDenied);
            }
            actions.push((call.id, action));
        }
        self.body["messages"]
            .as_array_mut()
            .ok_or(FailureCode::LocalStateInvalid)?
            .push(message);
        self.ids.extend(actions.iter().map(|(id, _)| id.clone()));
        self.reads.extend(reads);
        Ok(Step::Invoke(actions))
    }

    pub(super) fn result(&mut self, id: &str, value: Value, secrets: &[&str]) -> Option<()> {
        let text = if private_json(&value, secrets) {
            json!({"error":"Sensitive tool output withheld"}).to_string()
        } else {
            value.to_string()
        };
        self.body["messages"]
            .as_array_mut()?
            .push(json!({"role":"tool","tool_call_id":id,"content":text}));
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

    fn stream(deltas: &[Value]) -> String {
        let mut raw = String::new();
        for delta in deltas {
            let frame = json!({"choices":[{"index":0,"delta":delta,"finish_reason":null}]});
            raw.push_str(&format!("data: {frame}\n\n"));
        }
        raw + "data: {\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"tool_calls\"}]}\n\ndata: [DONE]\n\n"
    }

    fn call(index: usize, id: &str, name: &str, args: &str) -> Value {
        json!({"index":index,"id":id,"type":"function","function":{"name":name,"arguments":args}})
    }

    #[test]
    fn guide_accepts_interleaved_read_fragments_after_a_listing() {
        let mut exchange = Exchange::new(REQUEST, WorkspaceAccess::Read).unwrap();
        let listing = event("list_files", json!({"path":"."}));
        exchange.step(listing.as_bytes(), &[]).unwrap();
        exchange
            .result("call_1", json!(["README.md", "guide.md"]), &[])
            .unwrap();
        let batch = stream(&[
            json!({"role":"assistant","reasoning_content":"plan","tool_calls":[
                call(0,"read_1","read_file",r#"{"path":""#),
                call(1,"read_2","read_file",r#"{"pa"#)
            ]}),
            json!({"tool_calls":[{"index":1,"function":{"arguments":r#"th":"guide.md"}"#}}]}),
            json!({"tool_calls":[call(0,"read_1","read_file",r#"README.md"}"#)]}),
        ]);
        let Step::Invoke(actions) = exchange.step(batch.as_bytes(), &[]).unwrap() else {
            panic!("expected reads")
        };
        assert_eq!(exchange.ids, ["call_1", "read_1", "read_2"]);
        let assistant = exchange.body["messages"]
            .as_array()
            .unwrap()
            .last()
            .unwrap();
        assert_eq!(assistant["reasoning_content"], "plan");
        assert_eq!(
            assistant["tool_calls"][0]["function"]["arguments"],
            r#"{"path":"README.md"}"#
        );
        assert_eq!(
            assistant["tool_calls"][1]["function"]["arguments"],
            r#"{"path":"guide.md"}"#
        );
        for (id, action) in actions {
            let Action::ReadFile { path } = action else {
                panic!("not a read")
            };
            exchange.result(&id, json!(path), &[]).unwrap();
        }
        let messages = &exchange.body["messages"];
        assert_eq!(
            messages[5],
            json!({"role":"tool","tool_call_id":"read_2","content":"\"guide.md\""})
        );
        assert_eq!(
            messages[4],
            json!({"role":"tool","tool_call_id":"read_1","content":"\"README.md\""})
        );
    }

    #[test]
    fn repeated_metadata_does_not_duplicate_the_invocation() {
        let mut exchange = Exchange::new(REQUEST, WorkspaceAccess::Read).unwrap();
        let raw = stream(&[
            json!({"tool_calls":[call(0,"read_1","read_file",r#"{"path":""#)]}),
            json!({"tool_calls":[call(0,"read_1","read_file",r#"guide.md"}"#)]}),
        ]);
        assert!(matches!(
            exchange.step(raw.as_bytes(), &[]),
            Ok(Step::Invoke(_))
        ));
        assert_eq!(exchange.ids, ["read_1"]);
    }

    #[test]
    fn invalid_read_parameters_get_one_correction_without_dispatch() {
        let mut exchange = Exchange::new(REQUEST, WorkspaceAccess::Read).unwrap();
        let wrong = event("read_file", json!({"file":"never-echo-this"}));
        assert!(matches!(
            exchange.step(wrong.as_bytes(), &[]),
            Ok(Step::Correct)
        ));
        assert!(exchange.ids.is_empty());
        assert!(!exchange.body.to_string().contains("never-echo-this"));
        assert!(!exchange.body["tools"].to_string().contains("run_cli"));
        assert_eq!(exchange.body["messages"][1]["role"], "user");
        let reused = event("read_file", json!({"path":"README.md"}));
        assert_eq!(
            exchange.step(reused.as_bytes(), &[]).err(),
            Some(FailureCode::ToolCallDuplicate)
        );
        let wrong = wrong.replace("call_1", "fresh");
        assert_eq!(
            json!(exchange.step(wrong.as_bytes(), &[]).err()),
            "TOOL_ARGUMENTS_INVALID"
        );
        assert!(exchange.ids.is_empty());
    }

    #[test]
    fn correction_cannot_replay_a_read_or_open_a_command_path() {
        let mut exchange = Exchange::new(REQUEST, WorkspaceAccess::Read).unwrap();
        let initial = event("read_file", json!({"path":"Docs/README.md"}));
        exchange.step(initial.as_bytes(), &[]).unwrap();
        exchange
            .result("call_1", json!({"text":"kept"}), &[])
            .unwrap();
        let invalid = event("read_file", json!({"path":false})).replace("call_1", "bad_request");
        assert!(matches!(
            exchange.step(invalid.as_bytes(), &[]),
            Ok(Step::Correct)
        ));
        let history = exchange.body.clone();
        for (name, input, error) in [
            (
                "read_file",
                json!({"path":"docs\\readme.md"}),
                FailureCode::ToolCallDuplicate,
            ),
            (
                "run_cli",
                json!({"command":"echo no"}),
                FailureCode::WorkspaceAccessDenied,
            ),
            (
                "write_file",
                json!({"path":"a","content":"no"}),
                FailureCode::WorkspaceAccessDenied,
            ),
        ] {
            let next = event(name, input).replace("call_1", "fresh");
            assert_eq!(exchange.step(next.as_bytes(), &[]).err(), Some(error));
            assert_eq!(exchange.body, history);
            assert_eq!(exchange.ids, ["call_1"]);
        }
        let new_read = event("read_file", json!({"path":"guide.md"})).replace("call_1", "fresh");
        assert!(matches!(
            exchange.step(new_read.as_bytes(), &[]),
            Ok(Step::Invoke(_))
        ));
        assert_eq!(exchange.ids, ["call_1", "fresh"]);

        let mut after_command = Exchange::new(REQUEST, WorkspaceAccess::Read).unwrap();
        let command = event("run_cli", json!({"command":"echo fixture"}));
        after_command.step(command.as_bytes(), &[]).unwrap();
        after_command
            .result("call_1", json!({"exit_code":0}), &[])
            .unwrap();
        assert_eq!(
            after_command.step(invalid.as_bytes(), &[]).err(),
            Some(FailureCode::ToolArgumentsInvalid)
        );
    }

    #[test]
    fn fragments_cannot_mix_identities_or_hide_a_secret_in_a_second_read() {
        let start = call(0, "first", "read_file", r#"{"path":""#);
        let end = call(0, "first", "read_file", r#"a"}"#);
        for other in [
            call(0, "changed", "read_file", r#"a"}"#),
            call(0, "first", "write_file", r#"a"}"#),
            json!({"function":{"arguments":r#"a"}"#}}),
        ] {
            let mut exchange = Exchange::new(REQUEST, WorkspaceAccess::Read).unwrap();
            let raw = stream(&[json!({"tool_calls":[start]}), json!({"tool_calls":[other]})]);
            assert_eq!(
                exchange.step(raw.as_bytes(), &[]).err(),
                Some(FailureCode::ToolCallIdentityInvalid)
            );
            assert!(exchange.ids.is_empty());
        }
        let raw = stream(&[
            json!({"tool_calls":[start, call(1,"other","read_file",r#"{"path":"priv"#)]}),
            json!({"tool_calls":[end, call(1,"other","read_file",r#"ate-key"}"#)]}),
        ]);
        let mut exchange = Exchange::new(REQUEST, WorkspaceAccess::Read).unwrap();
        assert_eq!(
            exchange.step(raw.as_bytes(), &["private-key"]).err(),
            Some(FailureCode::ModelStreamInvalid)
        );
        assert!(exchange.rejected_id.is_none() && exchange.ids.is_empty());
    }

    #[test]
    fn batch_limits_count_every_call_before_dispatch() {
        let mut exchange = Exchange::new(REQUEST, WorkspaceAccess::Read).unwrap();
        let listing = event("list_files", json!({"path":"."}));
        exchange.step(listing.as_bytes(), &[]).unwrap();
        let mut calls = (0..MAX_CALLS)
            .map(|index| {
                call(
                    index,
                    &format!("read_{index}"),
                    "read_file",
                    &json!({"path":index.to_string()}).to_string(),
                )
            })
            .collect::<Vec<_>>();
        for invalid in [
            json!(calls),
            json!([call(usize::MAX, "outside", "read_file", "{}")]),
            json!([
                call(0, "big", "read_file", &"x".repeat(130 << 10)),
                call(1, "large", "read_file", &"y".repeat(130 << 10))
            ]),
        ] {
            let raw = stream(&[json!({"tool_calls":invalid})]);
            assert_eq!(
                exchange.step(raw.as_bytes(), &[]).err(),
                Some(FailureCode::ToolCallLimit)
            );
            assert_eq!(exchange.ids, ["call_1"]);
        }
        calls.pop();
        let raw = stream(&[json!({"tool_calls":calls})]);
        exchange.step(raw.as_bytes(), &[]).unwrap();
        assert_eq!(exchange.ids.len(), MAX_CALLS);
        assert_eq!(
            exchange.step(listing.as_bytes(), &[]).err(),
            Some(FailureCode::ToolCallLimit)
        );
    }

    #[test]
    fn rejects_ambiguous_or_unsafe_batches_before_any_action() {
        let first = call(0, "read_1", "read_file", r#"{"path":"a"}"#);
        for (other, expected) in [
            (
                call(1, "read_1", "read_file", r#"{"path":"b"}"#),
                "TOOL_CALL_DUPLICATE",
            ),
            (call(1, "other", "unknown", "{}"), "TOOL_NAME_INVALID"),
            (
                call(1, "other", "run_cli", r#"{"command":"echo no"}"#),
                "TOOL_BATCH_UNSUPPORTED",
            ),
            (
                call(1, "other", "write_file", r#"{"path":"b","content":"no"}"#),
                "TOOL_BATCH_UNSUPPORTED",
            ),
            (
                call(1, "other", "read_file", r#"{"wrong":"b"}"#),
                "TOOL_ARGUMENTS_INVALID",
            ),
            (
                call(2, "other", "read_file", r#"{"path":"b"}"#),
                "TOOL_CALL_IDENTITY_INVALID",
            ),
        ] {
            let mut exchange = Exchange::new(REQUEST, WorkspaceAccess::Full).unwrap();
            let batch = stream(&[json!({"tool_calls":[first, other]})]);
            assert_eq!(json!(exchange.step(batch.as_bytes(), &[]).err()), expected);
            assert!(exchange.ids.is_empty());
            assert_eq!(exchange.body["messages"].as_array().unwrap().len(), 1);
        }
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
            let Step::Invoke(actions) = full.step(raw.as_bytes(), &[]).unwrap() else {
                panic!("expected a tool")
            };
            match actions.as_slice() {
                [(_, Action::WriteFile { path, content })] => {
                    assert_eq!((path.as_str(), content.as_str()), ("a", "ok"))
                }
                [
                    (
                        _,
                        Action::RunCli {
                            command,
                            directory,
                            output,
                        },
                    ),
                ] => {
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
            matches!(list.step(event("list_files", json!({"path":"."})).as_bytes(), &[]), Ok(Step::Invoke(actions)) if matches!(actions.as_slice(), [(_, Action::ListFiles {path})] if path == "."))
        );
        let raw = event("read_file", json!({"path":"a"}));
        assert!(
            matches!(read.step(raw.as_bytes(), &[]), Ok(Step::Invoke(actions)) if matches!(actions.as_slice(), [(_, Action::ReadFile {path})] if path == "a"))
        );
        read.result(
            "call_1",
            json!({"text":"private-fixture"}),
            &["private-fixture"],
        )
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
                ToolArgumentsInvalid,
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
                ToolCallIdentityInvalid,
            ),
            (call.replace("call_1", "bad id"), ToolCallIdentityInvalid),
            (call.replace("list_files", "unknown"), ToolNameInvalid),
            (event("run_cli", json!({"other":"."})), ToolArgumentsInvalid),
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
            Some(ToolCallDuplicate)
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
