use crate::codex::TurnError;
use agent_social_runtime::{
    llm::FailureCode,
    turn_evidence::{LastTurn, public_model},
};
use std::{
    sync::{Arc, Mutex, MutexGuard},
    time::Duration,
};

tokio::task_local! {
    static CURRENT: TurnTrace;
}

#[derive(Default)]
struct Observation {
    failure: Option<(FailureCode, Option<u16>)>,
    ambiguous: bool,
    model_responded: bool,
    tool_count: u16,
    model: Option<&'static str>,
}

#[derive(Clone, Default)]
pub(crate) struct TurnTrace(Arc<Mutex<Observation>>);

impl TurnTrace {
    pub(crate) async fn scope<Invocation: Future>(&self, invoke: Invocation) -> Invocation::Output {
        CURRENT.scope(self.clone(), invoke).await
    }

    pub(crate) fn current() -> Self {
        CURRENT.try_with(Clone::clone).unwrap_or_default()
    }

    fn observation(&self) -> MutexGuard<'_, Observation> {
        self.0.lock().unwrap_or_else(|error| error.into_inner())
    }

    pub(crate) fn fail(&self, code: FailureCode, http_status: Option<u16>) {
        let mut observation = self.observation();
        if let Some(previous) = observation.failure {
            observation.ambiguous |= previous != (code, http_status);
            if previous.0 != FailureCode::Unknown {
                return;
            }
        }
        observation.failure = Some((code, http_status));
    }

    #[cfg_attr(not(windows), allow(dead_code))]
    pub(crate) fn tool_started(&self) {
        let mut observation = self.observation();
        observation.tool_count = observation.tool_count.saturating_add(1);
    }

    #[cfg(any(windows, test))]
    pub(crate) fn can_retry_connection(&self) -> bool {
        let observed = self.observation();
        !observed.model_responded && observed.tool_count == 0
    }

    #[cfg(any(windows, test))]
    pub(crate) fn model_responded(&self) {
        self.observation().model_responded = true;
    }

    #[cfg(test)]
    pub(crate) fn tool_count(&self) -> u16 {
        self.observation().tool_count
    }

    pub(crate) fn model(&self, model: &str) {
        self.observation().model = public_model(model);
    }

    pub(crate) fn success(&self, elapsed: Duration) -> LastTurn {
        let observed = self.observation();
        LastTurn::new(elapsed, observed.tool_count, observed.model, None, false)
    }

    pub(crate) fn interrupted() -> LastTurn {
        LastTurn::new(
            Duration::ZERO,
            0,
            None,
            Some((FailureCode::Unknown, None)),
            false,
        )
    }

    pub(crate) fn failed(
        &self,
        elapsed: Duration,
        reason: &TurnError,
        harness: &str,
        windows: bool,
    ) -> (LastTurn, Option<FailureCode>) {
        use FailureCode::*;
        let observed = self.observation();
        let failure = observed
            .failure
            .filter(|(code, _)| *code != Unknown)
            .unwrap_or_else(|| (fallback_code(reason, harness), None));
        let before_tools = windows
            && harness == "jcode"
            && *reason == TurnError::Execution
            && !observed.ambiguous
            && observed.tool_count == 0
            && match failure {
                (ModelConnectionFailed, None) => !observed.model_responded,
                (
                    ModelRequestRejected
                    | ModelRateLimited
                    | ModelResponseInterrupted
                    | ModelStreamInvalid
                    | ModelServiceFailed
                    | ModelTimeout,
                    _,
                ) => true,
                (code, _) => code.is_tool_call(),
            };
        let record = LastTurn::new(
            elapsed,
            observed.tool_count,
            observed.model,
            Some(failure),
            before_tools,
        );
        (record, before_tools.then_some(failure.0))
    }
}

fn fallback_code(reason: &TurnError, harness: &str) -> FailureCode {
    use FailureCode::*;
    match reason {
        TurnError::InvalidProvider
        | TurnError::ModelSettings
        | TurnError::InvalidPrompt
        | TurnError::InvalidState
        | TurnError::Busy => LocalStateInvalid,
        TurnError::WorkspaceRequired | TurnError::ToolUnavailable => WorkspaceAccessDenied,
        TurnError::InvalidSession => SessionConfirmationFailed,
        TurnError::TimedOut => Unknown,
        TurnError::JcodeStockRequired => JcodeExecutionFailed,
        TurnError::Execution | TurnError::Isolation | TurnError::Relay if harness == "jcode" => {
            JcodeExecutionFailed
        }
        _ => Unknown,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[tokio::test]
    async fn trace_is_scoped_to_invocation_and_shared_only_by_explicit_clones() {
        let trace = TurnTrace::default();
        trace
            .scope(async {
                let relay = TurnTrace::current();
                relay.model("gpt-6.2-sol");
                tokio::spawn(async move {
                    TurnTrace::current().tool_started();
                    assert_eq!(relay.tool_count(), 0);
                    relay.tool_started();
                    relay.fail(FailureCode::ModelResponseInterrupted, Some(200));
                })
                .await
                .unwrap();
                assert_eq!(TurnTrace::current().tool_count(), 1);
            })
            .await;
        assert_eq!(TurnTrace::current().tool_count(), 0);
        let (record, safe) = trace.failed(Duration::ZERO, &TurnError::Execution, "jcode", true);
        assert!(safe.is_none());
        let wire = json!(record);
        assert_eq!(wire["toolCount"], 1);
        assert_eq!(wire["stage"], "stream");
        assert_eq!(wire["code"], "MODEL_RESPONSE_INTERRUPTED");
        assert_eq!(wire["httpStatus"], 200);
        assert_eq!(wire["retrySafe"], false);
        assert_eq!(wire["model"], "gpt-6.2-sol");
        let success = json!(trace.success(Duration::from_millis(3)));
        assert_eq!(success["outcome"], "success");
        assert_eq!(success["stage"], "complete");
        assert!(success.get("code").is_none() && success.get("httpStatus").is_none());
        assert_ne!(wire["id"], success["id"]);
    }

    #[test]
    fn only_an_unsent_windows_relay_failure_before_tools_is_retry_safe() {
        use FailureCode::*;
        let trace = TurnTrace::default();
        trace.fail(ModelConnectionFailed, None);
        let fail = |reason, windows| trace.failed(Duration::ZERO, &reason, "jcode", windows);
        let (record, safe) = fail(TurnError::Execution, true);
        assert_eq!(safe, Some(ModelConnectionFailed));
        assert_eq!(json!(record)["retrySafe"], true);
        for (record, safe) in [
            fail(TurnError::Execution, false),
            fail(TurnError::TimedOut, true),
            fail(TurnError::InvalidSession, true),
        ] {
            assert!(safe.is_none());
            assert_eq!(json!(record)["retrySafe"], false);
        }
        trace.tool_started();
        let (record, safe) = fail(TurnError::Execution, true);
        assert!(safe.is_none());
        assert_eq!(json!(record)["retrySafe"], false);
        let ambiguous = TurnTrace::default();
        ambiguous.fail(ModelConnectionFailed, None);
        ambiguous.fail(ModelTimeout, Some(504));
        let (record, safe) = ambiguous.failed(Duration::ZERO, &TurnError::Execution, "jcode", true);
        assert!(safe.is_none());
        assert_eq!(json!(record)["retrySafe"], false);
    }

    #[test]
    fn fallback_codes_and_model_redaction_do_not_inspect_error_strings() {
        use FailureCode::*;
        for (reason, code) in [
            (TurnError::WorkspaceRequired, WorkspaceAccessDenied),
            (TurnError::InvalidSession, SessionConfirmationFailed),
            (TurnError::ModelSettings, LocalStateInvalid),
            (TurnError::InvalidState, LocalStateInvalid),
            (TurnError::TimedOut, Unknown),
            (TurnError::Execution, JcodeExecutionFailed),
        ] {
            let trace = TurnTrace::default();
            let (record, safe) = trace.failed(Duration::ZERO, &reason, "jcode", true);
            assert!(safe.is_none());
            assert_eq!(json!(record)["code"], json!(code));
        }
        for model in [
            "as_a_secret",
            "sk-private",
            "gpt-4o\nbody",
            "path/to/model",
            "private-text",
        ] {
            let trace = TurnTrace::default();
            trace.model(model);
            trace.fail(Unknown, Some(u16::MAX));
            let (record, safe) =
                trace.failed(Duration::ZERO, &TurnError::Execution, "codex", false);
            let wire = json!(record);
            assert!(safe.is_none());
            assert!(wire.get("model").is_none() && wire.get("httpStatus").is_none());
            assert_eq!(wire["stage"], "unknown");
        }
    }

    #[test]
    fn unknown_relay_errors_do_not_mask_a_session_confirmation_failure() {
        let trace = TurnTrace::default();
        trace.fail(FailureCode::Unknown, None);
        let (record, safe) =
            trace.failed(Duration::ZERO, &TurnError::InvalidSession, "jcode", true);
        assert!(safe.is_none());
        assert_eq!(json!(record)["stage"], "session");
        assert_eq!(json!(record)["retrySafe"], false);
    }

    #[test]
    fn model_timeout_requires_explicit_evidence_and_never_implies_an_unsent_turn() {
        let trace = TurnTrace::default();
        for windows in [true, false] {
            let (record, safe) =
                trace.failed(Duration::ZERO, &TurnError::TimedOut, "jcode", windows);
            assert_eq!(json!(record)["stage"], "unknown");
            assert_eq!(json!(record)["retrySafe"], false);
            assert!(safe.is_none());
        }
        trace.fail(FailureCode::ModelTimeout, None);
        let (record, safe) = trace.failed(Duration::ZERO, &TurnError::TimedOut, "jcode", true);
        assert_eq!(json!(record)["code"], "MODEL_TIMEOUT");
        assert_eq!(json!(record)["retrySafe"], false);
        assert!(safe.is_none());
    }
}
