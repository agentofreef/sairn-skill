use crate::llm::FailureCode;
use chrono::{DateTime, Datelike, Utc};
use serde::{Deserialize, Serialize};
use std::time::Duration;
use uuid::Uuid;

#[derive(Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "lowercase")]
enum Outcome {
    Success,
    Failed,
}

#[derive(Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "lowercase")]
enum Stage {
    Model,
    Stream,
    Tool,
    Workspace,
    Execution,
    Session,
    Unknown,
    Complete,
}

fn stage(code: FailureCode) -> Stage {
    use FailureCode::*;
    match code {
        ModelConnectionFailed
        | ModelRequestRejected
        | ModelRateLimited
        | ModelServiceFailed
        | ModelTimeout => Stage::Model,
        ModelResponseInterrupted | ModelStreamInvalid => Stage::Stream,
        ToolCallInvalid
        | ToolCallIdentityInvalid
        | ToolCallDuplicate
        | ToolCallLimit
        | ToolArgumentsInvalid
        | ToolNameInvalid
        | ToolBatchUnsupported => Stage::Tool,
        WorkspaceAccessDenied => Stage::Workspace,
        JcodeExecutionFailed | LocalStateInvalid => Stage::Execution,
        SessionConfirmationFailed => Stage::Session,
        Unknown => Stage::Unknown,
    }
}

pub fn public_model(model: &str) -> Option<&'static str> {
    [
        "gpt-6.2-sol",
        "gpt-4o",
        "gpt-4o-mini",
        "gpt-5",
        "gpt-5-mini",
        "deepseek-chat",
    ]
    .into_iter()
    .find(|known| *known == model)
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct LastTurn {
    id: Uuid,
    at: DateTime<Utc>,
    outcome: Outcome,
    stage: Stage,
    #[serde(skip_serializing_if = "Option::is_none")]
    code: Option<FailureCode>,
    #[serde(skip_serializing_if = "Option::is_none")]
    http_status: Option<u16>,
    tool_count: u16,
    elapsed_ms: u32,
    retry_safe: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    model: Option<String>,
}

impl LastTurn {
    pub fn workspace_denied(&self) -> bool {
        self.code == Some(FailureCode::WorkspaceAccessDenied)
    }

    pub fn tool_error_after_start(&self) -> bool {
        self.stage == Stage::Tool && self.tool_count > 0
    }

    pub fn new(
        elapsed: Duration,
        tool_count: u16,
        model: Option<&str>,
        failure: Option<(FailureCode, Option<u16>)>,
        confirmed_before_tools: bool,
    ) -> Self {
        let code = failure.map(|(code, _)| code);
        Self {
            id: Uuid::new_v4(),
            at: Utc::now(),
            outcome: if failure.is_some() {
                Outcome::Failed
            } else {
                Outcome::Success
            },
            stage: code.map_or(Stage::Complete, stage),
            code,
            http_status: failure
                .and_then(|(_, status)| status)
                .filter(|status| (100..=599).contains(status)),
            tool_count,
            elapsed_ms: u32::try_from(elapsed.as_millis()).unwrap_or(u32::MAX),
            retry_safe: confirmed_before_tools
                && tool_count == 0
                && failure == Some((FailureCode::ModelConnectionFailed, None)),
            model: model.and_then(public_model).map(str::to_owned),
        }
    }

    pub fn valid(&self) -> bool {
        self.id.get_version_num() == 4
            && self.id.get_variant() == uuid::Variant::RFC4122
            && (1..=9999).contains(&self.at.year())
            && self
                .model
                .as_deref()
                .is_none_or(|model| public_model(model).is_some())
            && self
                .http_status
                .is_none_or(|status| (100..=599).contains(&status))
            && (!self.retry_safe
                || (self.code == Some(FailureCode::ModelConnectionFailed)
                    && self.http_status.is_none()
                    && self.tool_count == 0))
            && match self.code {
                Some(code) => self.outcome == Outcome::Failed && self.stage == stage(code),
                None => {
                    self.outcome == Outcome::Success
                        && self.stage == Stage::Complete
                        && self.http_status.is_none()
                }
            }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn stages_and_retry_safety_are_closed_over_the_failure_codes() {
        use FailureCode::*;
        for (code, stage) in [
            (ModelConnectionFailed, "model"),
            (ModelRequestRejected, "model"),
            (ModelRateLimited, "model"),
            (ModelResponseInterrupted, "stream"),
            (ModelStreamInvalid, "stream"),
            (ModelServiceFailed, "model"),
            (ModelTimeout, "model"),
            (ToolCallInvalid, "tool"),
            (ToolCallIdentityInvalid, "tool"),
            (ToolCallDuplicate, "tool"),
            (ToolCallLimit, "tool"),
            (ToolArgumentsInvalid, "tool"),
            (ToolNameInvalid, "tool"),
            (ToolBatchUnsupported, "tool"),
            (WorkspaceAccessDenied, "workspace"),
            (JcodeExecutionFailed, "execution"),
            (SessionConfirmationFailed, "session"),
            (LocalStateInvalid, "execution"),
            (Unknown, "unknown"),
        ] {
            let turn = LastTurn::new(Duration::from_millis(42), 0, None, Some((code, None)), true);
            assert!(turn.valid());
            let wire = json!(turn);
            assert_eq!(wire["stage"], stage);
            assert_eq!(code.is_tool_call(), stage == "tool");
            assert_eq!(wire["outcome"], "failed");
            assert_eq!(wire["code"], json!(code));
            assert_eq!(wire["elapsedMs"], 42);
            assert_eq!(wire["retrySafe"], code == ModelConnectionFailed);
            assert!(wire.get("model").is_none() && wire.get("httpStatus").is_none());
            assert!(wire["at"].as_str().unwrap().ends_with('Z'));
            assert_eq!(
                Uuid::parse_str(wire["id"].as_str().unwrap())
                    .unwrap()
                    .get_version_num(),
                4
            );
        }
        for (tools, status) in [(1, None), (0, Some(200)), (0, Some(u16::MAX))] {
            let turn = LastTurn::new(
                Duration::ZERO,
                tools,
                None,
                Some((ModelConnectionFailed, status)),
                true,
            );
            assert!(turn.valid());
            assert_eq!(json!(turn)["retrySafe"], false);
        }
    }
}
