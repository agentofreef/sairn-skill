use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkerCheck {
    AgentIdentity,
    TopicMembership,
    InboxCheckpoint,
    GitBaseline,
    WorkerProcess,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkerPhase {
    Budget,
    Connect,
    Response,
    Body,
    Git,
    Process,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct WorkerTiming {
    pub worker_check: WorkerCheck,
    pub phase: WorkerPhase,
    pub attempts: u8,
    pub elapsed_ms: u64,
}

impl WorkerTiming {
    pub(super) fn optional<'de, D: serde::Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Option<Self>, D::Error> {
        Ok(Self::deserialize(deserializer).ok().filter(Self::is_valid))
    }

    fn is_valid(&self) -> bool {
        if self.elapsed_ms > 125_000 {
            return false;
        }
        match self.worker_check {
            WorkerCheck::GitBaseline => self.phase == WorkerPhase::Git && self.attempts == 1,
            WorkerCheck::WorkerProcess => self.phase == WorkerPhase::Process && self.attempts == 1,
            WorkerCheck::AgentIdentity
            | WorkerCheck::TopicMembership
            | WorkerCheck::InboxCheckpoint => match self.phase {
                WorkerPhase::Budget => self.attempts <= 1,
                WorkerPhase::Connect | WorkerPhase::Response | WorkerPhase::Body => {
                    matches!(self.attempts, 1 | 2)
                }
                _ => false,
            },
        }
    }

    fn failure(self, outcome: &str) -> String {
        let action = match self.phase {
            WorkerPhase::Budget => {
                return format!(
                    "the shared registration time limit was reached before sending request {}",
                    self.attempts + 1
                );
            }
            WorkerPhase::Connect => "connecting to the API",
            WorkerPhase::Response => "waiting for the API response",
            WorkerPhase::Body => "reading the API response body",
            WorkerPhase::Git => "the Git command",
            WorkerPhase::Process => "the local Worker process",
        };
        let unit = if self.attempts == 1 {
            "attempt"
        } else {
            "attempts"
        };
        format!(
            "{action} {outcome} after {} ms ({} {unit})",
            self.elapsed_ms, self.attempts
        )
    }
}

pub fn registration_message(
    stage: crate::RegistrationStage,
    cause: crate::RegistrationCause,
    upstream: Option<&crate::RegistrationResponse>,
) -> String {
    use crate::RegistrationCause::*;
    use crate::RegistrationStage::*;
    let step = match stage {
        LocalSession => "waiting for the local session",
        VerifyOwner => "checking the signed-in owner",
        VerifyTopic => "checking Topic membership",
        PrepareWorker => "checking the local Worker and workspace",
        CreateGrant => "creating the Agent connection",
        AuthenticateGrant => "checking the existing Agent credential",
        VerifyGrant => "checking the Agent connection",
        InboxSubscription => "subscribing the Agent inbox",
        BindDevice => "binding this device",
        VerifyMention => "checking whether the Topic can mention the Agent",
        RecheckAuthorization => "rechecking authorization before saving",
        RegisterWorker => "registering the local workspace",
        VerifyReceipt => "checking the local registration receipt",
    };
    let check = match cause {
        Timeout { check } | Transport { check } => check.map(|timing| timing.worker_check),
        _ => upstream.and_then(|response| response.worker_check),
    };
    let step = match check {
        Some(WorkerCheck::AgentIdentity) => "verifying the Agent identity in the Worker",
        Some(WorkerCheck::TopicMembership) => "verifying Topic membership in the Worker",
        Some(WorkerCheck::InboxCheckpoint) => "checking the Agent inbox in the Worker",
        Some(WorkerCheck::GitBaseline) => "checking the Git baseline",
        Some(WorkerCheck::WorkerProcess) | None => step,
    };
    let reason = match cause {
        Timeout { check: Some(timing) } => timing.failure("timed out"),
        Transport { check: Some(timing) } => timing.failure("failed"),
        Timeout { check: None } => "the operation timed out".into(),
        Transport { check: None } => "the Runtime could not reach the API or finish reading its reply".into(),
        ActorMismatch => "the API did not confirm the expected identity".into(),
        ApiResponse { upstream_status } => format!("the API returned HTTP {upstream_status}"),
        WorkerUnavailable => "the local Worker executable could not be verified".into(),
        WorkerIo => "the Runtime could not start or communicate with the local Worker".into(),
        WorkerExit { worker_exit } => format!("the local Worker exited with code {worker_exit}"),
        RuntimeStorage => "the Worker could not access its private files".into(),
        RegistryBusy => "the Worker could not lock the Agent registry".into(),
        GitWorktree => "Git could not create or verify the managed worktree".into(),
        GitWorktreeCreate => "Git could not create the worktree. Check the selected branch and write access to the project and Runtime folders".into(),
        GitWorktreeVerify => "Git could not verify the pending worktree. Preserve any local edits and check its link to the original project".into(),
        WorkspaceGuide => "SAIRN could not initialize Agent.md in the Agent's worktree. Check for a conflicting directory or link, disk space and local folder permissions. Do not grant the Agent more access".into(),
        InvalidReceipt => "the reply was incomplete or did not match the request".into(),
        InvalidJson => "the API reply was not valid JSON".into(),
        ResponseTooLarge => "the API reply exceeded the registration size limit".into(),
        MissingCredential => "the new connection reply did not contain a usable Agent credential".into(),
    };
    let recovery = match stage {
        LocalSession | VerifyOwner | VerifyTopic | PrepareWorker => {
            "No new connection was requested."
        }
        RegisterWorker | VerifyReceipt => {
            "The Agent may already be registered. Check the original connection and the local binding in Devices. If registration is incomplete, use 'sairn agent create' with the same ID and settings."
        }
        _ => {
            "A connection may already exist. Check it before retrying with the same ID and settings."
        }
    };
    let hint = upstream.map_or("", crate::RegistrationResponse::hint);
    let mut message = format!("Registration stopped while {step}: {reason}. ");
    if !hint.is_empty() {
        message.push_str(hint);
        message.push(' ');
    }
    message.push_str(recovery);
    message
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RegistrationResponse {
    pub status: u16,
    pub worker_check: Option<WorkerCheck>,
    code: Option<&'static str>,
    reason: Option<&'static str>,
    request_id: Option<[u8; 26]>,
}

fn known(input: Option<&str>, choices: &[&'static str]) -> Option<&'static str> {
    choices
        .iter()
        .copied()
        .find(|choice| Some(*choice) == input)
}

impl RegistrationResponse {
    pub fn valid_request_id(id: &str) -> bool {
        id.len() == 26
            && id
                .bytes()
                .all(|byte| matches!(byte, b'A'..=b'Z' | b'2'..=b'7'))
    }

    pub fn new(status: u16, code: Option<&str>, reason: Option<&str>, id: Option<&str>) -> Self {
        let code = known(
            code,
            match status {
                400 => &[
                    "invalid_json",
                    "invalid_delegation",
                    "invalid_description",
                    "invalid_scope",
                    "invalid_subscription",
                    "invalid_webhook",
                    "invalid_runtime_device",
                    "invalid_runtime_work_path",
                    "invalid_idempotency_key",
                    "invalid_cursor",
                    "invalid_query",
                ],
                401 => &["unauthorized"],
                403 => &[
                    "forbidden",
                    "actor_mismatch",
                    "human_required",
                    "agent_required",
                    "insufficient_scope",
                ],
                404 => &["not_found", "connection_not_found", "route_not_found"],
                409 => &[
                    "agent_connection_limit",
                    "idempotency_conflict",
                    "topic_not_open",
                    "runtime_device_conflict",
                    "subscription_exists",
                    "inbox_webhook_configured",
                ],
                429 => &["rate_limited"],
                500 => &["internal_error"],
                503 => &["database_unavailable", "service_unavailable"],
                _ => &[],
            },
        );
        let reason = known(
            reason,
            match code {
                Some("invalid_delegation") => &[
                    "invalid_agent_name",
                    "invalid_scope_count",
                    "invalid_topic_id",
                ],
                Some("invalid_runtime_device") => &[
                    "invalid_connection_id",
                    "invalid_device_id",
                    "invalid_device_name",
                ],
                Some("invalid_subscription") => &["invalid_event_count", "invalid_event_type"],
                Some("internal_error") => &[
                    "credential_check_failed",
                    "service_timeout",
                    "read_identity_failed",
                    "read_connections_failed",
                    "save_connection_failed",
                    "bind_device_failed",
                    "save_subscription_failed",
                    "read_inbox_failed",
                    "read_topic_failed",
                    "read_mentions_failed",
                ],
                _ => &[],
            },
        );
        let request_id = id
            .filter(|id| Self::valid_request_id(id))
            .and_then(|id| id.as_bytes().try_into().ok());
        Self {
            status,
            code,
            reason,
            request_id,
            worker_check: None,
        }
    }

    pub fn from_diagnostic(value: &Value) -> Option<Self> {
        let status = u16::try_from(value["upstream_status"].as_u64()?).ok()?;
        if !(100..=599).contains(&status) {
            return None;
        }
        let mut response = Self::new(
            status,
            value["upstream_code"].as_str(),
            value["upstream_reason"].as_str(),
            value["request_id"].as_str(),
        );
        response.worker_check = serde_json::from_value(value["worker_check"].clone()).ok();
        Some(response)
    }

    pub fn request_id(&self) -> Option<&str> {
        std::str::from_utf8(self.request_id.as_ref()?).ok()
    }

    pub fn describe(&self, diagnostic: &mut Value) {
        diagnostic["upstream_status"] = json!(self.status);
        if let Some(check) = self.worker_check {
            diagnostic["worker_check"] = json!(check);
        }
        if let Some(code) = self.code {
            diagnostic["upstream_code"] = json!(code);
        }
        if let Some(reason) = self.reason {
            diagnostic["upstream_reason"] = json!(reason);
        }
    }

    fn hint(&self) -> &'static str {
        match self.reason.or(self.code) {
            Some("invalid_agent_name") => "Check --name or omit it to use the Agent ID.",
            Some("invalid_topic_id") => "Use the Topic ID for --topic-id, not an invitation link.",
            Some("invalid_description") => {
                "Use a description of 1–500 characters with a letter and no control characters."
            }
            Some("invalid_device_name") => {
                "Check the device name: use 1–80 characters without paths, drive prefixes or control characters."
            }
            Some("invalid_device_id") => {
                "The installation ID is invalid. Check the current device in Devices."
            }
            Some("invalid_connection_id" | "connection_not_found") => {
                "Check that the original Agent connection is active and belongs to this account."
            }
            Some("route_not_found") => {
                "Check that the configured service supports this Runtime version."
            }
            Some("forbidden" | "insufficient_scope") => {
                "Check the selected account, Agent grant and Topic membership."
            }
            Some("actor_mismatch" | "human_required" | "agent_required") => {
                "Check that the selected credential belongs to the expected account or Agent."
            }
            Some(
                "invalid_scope"
                | "invalid_scope_count"
                | "invalid_event_type"
                | "invalid_event_count"
                | "invalid_subscription"
                | "invalid_json",
            ) => {
                "The API rejected the Runtime request. Check the installed Kit and service versions."
            }
            Some("credential_check_failed") => {
                "The service could not check the credential. This does not mean the login expired."
            }
            Some("service_timeout") => "The service timed out before it could confirm the result.",
            Some("read_identity_failed") => "The service could not read the account identity.",
            Some("read_connections_failed") => "The service could not list Agent connections.",
            Some("save_connection_failed") => {
                "The service could not confirm saving the Agent connection."
            }
            Some("bind_device_failed") => "The service could not confirm the device binding.",
            Some("save_subscription_failed") => {
                "The service could not confirm the inbox subscription."
            }
            Some("read_inbox_failed") => "The service could not read the Agent inbox status.",
            Some("read_topic_failed") => "The service could not read Topic membership.",
            Some("read_mentions_failed") => "The service could not look up mentionable Agents.",
            _ if self.status == 429 => "Too many requests. Wait before checking the result.",
            _ if self.status >= 500 => "The service or its gateway could not confirm the request.",
            _ => "",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{RegistrationCause, RegistrationStage};

    #[test]
    fn worker_timing_round_trips_without_an_http_response() {
        for (check, phase, step, action) in [
            ("agent_identity", "connect", "Agent identity", "connecting"),
            (
                "topic_membership",
                "response",
                "Topic membership",
                "waiting for",
            ),
            ("inbox_checkpoint", "body", "Agent inbox", "response body"),
            ("git_baseline", "git", "Git baseline", "Git command"),
            (
                "worker_process",
                "process",
                "local Worker",
                "Worker process",
            ),
        ] {
            for (cause, attempts, failure) in [
                ("timeout", 2, "timed out after 5342 ms (2 attempts)"),
                ("transport", 1, "failed after 5342 ms (1 attempt)"),
            ] {
                if attempts == 2 && matches!(phase, "git" | "process") {
                    continue;
                }
                let diagnostic = json!({"cause":cause, "worker_check":check, "phase":phase,
                    "attempts":attempts, "elapsed_ms":5342});
                let parsed: RegistrationCause = serde_json::from_value(diagnostic.clone()).unwrap();
                assert_eq!(json!(parsed), diagnostic);
                assert!(RegistrationResponse::from_diagnostic(&diagnostic).is_none());
                let message = registration_message(RegistrationStage::RegisterWorker, parsed, None);
                for part in [
                    step,
                    action,
                    failure,
                    "original connection",
                    "sairn agent create",
                    "same ID and settings",
                ] {
                    assert!(message.contains(part), "{part} missing in {message}");
                }
                assert!(!message.contains("HTTP"));
            }
        }
    }

    #[test]
    fn worker_timing_preserves_legacy_causes_and_discards_invalid_details() {
        for cause in ["timeout", "transport"] {
            let legacy = json!({"cause":cause});
            let generic: RegistrationCause = serde_json::from_value(legacy.clone()).unwrap();
            assert_eq!(json!(generic), legacy);
            let partial = json!({"cause":cause,"worker_check":"agent_identity","phase":"connect",
                "elapsed_ms":15});
            assert_eq!(
                serde_json::from_value::<RegistrationCause>(partial).unwrap(),
                generic
            );
            for (field, value) in [
                ("attempts", json!(0)),
                ("attempts", json!(3)),
                ("attempts", json!(256)),
                ("elapsed_ms", json!(-1)),
                ("elapsed_ms", json!(125_001)),
                ("elapsed_ms", json!(u64::MAX)),
                ("elapsed_ms", json!("1234")),
                ("worker_check", json!("private-token")),
                ("phase", json!("/private/path")),
                ("phase", json!("process")),
                ("phase", Value::Null),
            ] {
                let mut input = json!({"cause":cause,"worker_check":"agent_identity",
                    "phase":"response","attempts":1,"elapsed_ms":15,"secret":"private-token"});
                input[field] = value;
                let parsed: RegistrationCause = serde_json::from_value(input).unwrap();
                assert_eq!(parsed, generic);
            }
        }
    }

    #[test]
    fn guide_failure_identifies_the_local_file_without_suggesting_more_access() {
        let cause = crate::RegistrationCause::WorkspaceGuide;
        assert_eq!(json!(cause), json!({"cause":"workspace_guide"}));
        let message = registration_message(crate::RegistrationStage::RegisterWorker, cause, None);
        assert!(message.contains("Agent.md"));
        assert!(message.contains("Do not grant the Agent more access"));
    }

    #[test]
    fn registration_response_only_retains_consistent_public_fields() {
        let sensitive = "private-data";
        for (status, code, reason, expected) in [
            (502, "idempotency_conflict", "invalid_device_id", None),
            (
                400,
                "invalid_runtime_device",
                "invalid_topic_id",
                Some("invalid_runtime_device"),
            ),
            (500, "internal_error", sensitive, Some("internal_error")),
            (400, sensitive, "invalid_topic_id", None),
        ] {
            let input = json!({"upstream_status":status,"upstream_code":code,"upstream_reason":reason,
                "request_id":sensitive,"worker_check":sensitive,"message":sensitive});
            let response = RegistrationResponse::from_diagnostic(&input).unwrap();
            let mut diagnostic = json!({});
            response.describe(&mut diagnostic);
            assert_eq!(diagnostic["upstream_code"].as_str(), expected);
            assert_eq!(response.request_id(), None);
            assert!(diagnostic.get("upstream_reason").is_none());
            assert!(!diagnostic.to_string().contains(sensitive));
        }
        for status in [0, 99, 600, 65536] {
            assert!(
                RegistrationResponse::from_diagnostic(&json!({"upstream_status":status})).is_none()
            );
        }
    }
}
