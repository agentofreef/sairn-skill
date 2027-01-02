use agent_social_local_ipc::{
    RegistrationCause, RegistrationResponse, RegistrationStage, RegistrationTimings,
    registration_message,
};
use hyper::{StatusCode, body::Bytes};
use serde::{Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use std::{ffi::OsString, io::Write};

pub(crate) type Result<T> = std::result::Result<T, Error>;

#[derive(Clone, Copy)]
pub(crate) struct Style {
    pub(crate) json: bool,
    pub(crate) prompt: bool,
}

impl Style {
    pub(crate) fn from_args(arguments: &[OsString]) -> Self {
        let flags = || arguments.iter().take_while(|argument| *argument != "--");
        Self {
            json: flags().any(|argument| argument == "--json"),
            prompt: flags().any(|argument| argument == "--prompt"),
        }
    }
}

pub(crate) enum Reply {
    Json(Value),
    Text(String),
    Device(Bytes),
}

impl Reply {
    pub(crate) fn into_json(self) -> Result<Value> {
        match self {
            Self::Json(value) => Ok(value),
            _ => Err(Error::invalid_response()),
        }
    }

    pub(crate) fn into_device<T: DeserializeOwned>(self) -> Result<T> {
        match self {
            Self::Device(bytes) => {
                serde_json::from_slice(&bytes).map_err(|_| Error::invalid_response())
            }
            _ => Err(Error::invalid_response()),
        }
    }

    pub(crate) fn redact(&mut self, token: Option<&str>) {
        match self {
            Self::Json(value) => public_value(value, token),
            Self::Text(text) => *text = safe_text(text, token, true),
            Self::Device(_) => (),
        }
    }

    pub(crate) fn write(self, style: Style, mut stdout: impl Write) -> Result<()> {
        let failed = || Error::new(1, "output_error", "Could not write command output.");
        let written = match self {
            Self::Json(value) if style.json => {
                serde_json::to_writer(&mut stdout, &value).map_err(|_| failed())?;
                writeln!(stdout)
            }
            Self::Json(Value::Null) => writeln!(stdout, "OK"),
            Self::Json(Value::Object(fields)) => {
                for (key, value) in fields {
                    let text = match value {
                        Value::String(text) => safe_text(&text, None, false),
                        value => serde_json::to_string_pretty(&value).map_err(|_| failed())?,
                    };
                    writeln!(stdout, "{}: {text}", safe_text(&key, None, false))
                        .map_err(|_| failed())?;
                }
                Ok(())
            }
            Self::Json(value) => {
                let formatted = serde_json::to_string_pretty(&value).map_err(|_| failed())?;
                writeln!(stdout, "{formatted}")
            }
            Self::Text(text) => stdout.write_all(text.as_bytes()),
            Self::Device(_) => return Err(Error::invalid_response()),
        };
        written.and_then(|()| stdout.flush()).map_err(|_| failed())
    }
}

#[derive(Debug, Serialize)]
pub(crate) struct Error {
    #[serde(skip)]
    pub(crate) exit: u8,
    code: String,
    message: String,
    #[serde(flatten)]
    details: Option<Box<ErrorDetails>>,
    #[serde(skip)]
    pub(crate) prompt: Option<String>,
    #[serde(skip)]
    status: Option<StatusCode>,
    #[serde(skip)]
    pub(crate) retry_after_seconds: Option<u64>,
}

#[derive(Debug, Default, Serialize)]
struct ErrorDetails {
    #[serde(skip)]
    service_response: Option<RegistrationResponse>,
    #[serde(skip_serializing_if = "Option::is_none")]
    request_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    connection_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    idempotency_key: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    diagnostic: Option<Value>,
}

impl Error {
    pub(crate) fn new(exit: u8, code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            exit,
            code: code.into(),
            message: message.into(),
            details: None,
            prompt: None,
            status: None,
            retry_after_seconds: None,
        }
    }

    pub(crate) fn usage(message: &str) -> Self {
        Self::new(2, "invalid_usage", message)
    }

    pub(crate) fn invalid_response() -> Self {
        Self::new(
            1,
            "invalid_response",
            "The Daemon returned an invalid response.",
        )
    }

    pub(crate) fn unconfirmed() -> Self {
        Self::new(
            7,
            "request_unconfirmed",
            "The API write could not be confirmed. Check its result before retrying.",
        )
    }

    pub(crate) fn remote(
        status: StatusCode,
        header_code: Option<&str>,
        header_id: Option<&str>,
        body: &[u8],
        snapshot: bool,
    ) -> Self {
        let envelope = serde_json::from_slice::<Value>(body).unwrap_or_default();
        let details = &envelope["error"];
        let code = header_code
            .filter(|_| snapshot)
            .or_else(|| some_text(&details["code"]))
            .or(header_code)
            .unwrap_or("http_error");
        let exit = match code {
            "approval_required" | "confirmation_required" => 8,
            "cursor_expired" => 9,
            _ => match status.as_u16() {
                400 | 422 => 2,
                401 => 3,
                403 => 4,
                404 => 5,
                409 | 412 => 6,
                429 | 500..=599 => 7,
                _ => 1,
            },
        };
        let message = some_text(&details["message"]).map_or_else(
            || format!("The Daemon returned HTTP {}.", status.as_u16()),
            str::to_owned,
        );
        let mut error = Self::new(exit, code, message)
            .with_request_id(some_text(&details["request_id"]).or(header_id));
        if !snapshot && let Some(reason) = some_text(&details["reason"]) {
            let response = RegistrationResponse::new(
                status.as_u16(),
                Some(code),
                Some(reason),
                some_text(&details["request_id"]).or(header_id),
            );
            error
                .details
                .get_or_insert_with(Box::default)
                .service_response = Some(response);
        }
        error.status = Some(status);
        error
    }

    pub(crate) fn is_remote(&self, status: StatusCode, code: &str) -> bool {
        self.status == Some(status) && self.code == code
    }

    pub(crate) fn with_request_id(mut self, request_id: Option<&str>) -> Self {
        if let Some(id) = request_id.filter(|id| !id.is_empty()) {
            self.details.get_or_insert_with(Box::default).request_id = Some(id.to_owned());
        }
        self
    }

    pub(crate) fn registration_request(
        mut self,
        project: bool,
        workspace_full: bool,
        version: Option<&str>,
    ) -> Self {
        if workspace_full
            && self.is_remote(StatusCode::BAD_REQUEST, "invalid_json")
            && let Some(version) = version
            && version
                .split('.')
                .filter_map(|part| part.parse::<u32>().ok())
                .lt([0, 2, 66])
        {
            self.code = "workspace_full_unsupported".into();
            self.message = format!(
                "Daemon {version} does not recognize --workspace-full during registration (invalid_json). Update the SAIRN Agent Kit and verify Daemon 0.2.66 or later with 'sairn runtime info --json' before retrying with the same flag."
            );
        }
        self.registration("registration", project, version)
    }

    pub(crate) fn registration(
        mut self,
        stage: &'static str,
        project: bool,
        version: Option<&str>,
    ) -> Self {
        let stage = match self.code.as_str() {
            "workspace_read_unsupported" | "workspace_full_unsupported" => "workspace_selection",
            "agent_baseline_no_commit" | "agent_baseline_invalid" => "project_baseline",
            "agent_workspace_invalid"
            | "agent_workspace_conflict"
            | "agent_runtime_location_unsafe"
            | "agent_worktree_unavailable"
            | "agent_repo_not_primary"
            | "agent_repo_unsupported" => "prepare_workspace",
            "topic_not_open_for_agent" | "topic_membership_required" | "agent_not_mentionable" => {
                "topic_access"
            }
            "agent_id_conflict"
            | "agent_name_mismatch"
            | "agent_description_mismatch"
            | "agent_topic_mismatch"
            | "agent_project_mismatch"
            | "agent_baseline_mismatch"
            | "agent_harness_mismatch"
            | "agent_access_mismatch"
            | "agent_limit_reached" => "local_registration",
            "jcode_model_settings_required"
            | "invalid_jcode_env_file"
            | "invalid_codex_env_file" => "model_configuration",
            "agent_harness_unsupported" | "invalid_agent_harness" => "agent_configuration",
            "subscription_conflict" => "inbox_subscription",
            "agent_connection_limit" | "idempotency_conflict" | "agent_creation_conflict" => {
                "create_grant"
            }
            "agent_credential_unavailable"
            | "agent_grant_mismatch"
            | "agent_grant_expired"
            | "agent_grant_revoked"
            | "agent_authorization_denied" => "agent_authorization",
            _ => stage,
        };
        let mut diagnostic = json!({
            "command": "agent create",
            "stage": stage,
            "workspace_mode": if project {"project"} else {"standalone"},
            "cli_version": env!("CARGO_PKG_VERSION"),
            "platform": std::env::consts::OS,
        });
        if stage == "verify_owner"
            && let Some(details) = self.details.as_mut()
            && let Some(response) = details.service_response.take()
        {
            let cause = RegistrationCause::ApiResponse {
                upstream_status: response.status,
            };
            diagnostic["cause"] = json!("api_response");
            response.describe(&mut diagnostic);
            details.request_id = details
                .request_id
                .take()
                .filter(|id| RegistrationResponse::valid_request_id(id));
            self.message =
                registration_message(RegistrationStage::VerifyOwner, cause, Some(&response));
        }
        if let Some(Value::Object(context)) = self
            .details
            .as_mut()
            .and_then(|details| details.diagnostic.take())
        {
            diagnostic.as_object_mut().unwrap().extend(context);
        }
        if let Some(version) = version {
            diagnostic["daemon_version"] = json!(version);
        }
        if let Some(status) = self.status {
            diagnostic["status"] = json!(status.as_u16());
        }
        if self.code == "agent_management_rejected" {
            self.message = "The Runtime declined this registration without identifying the field. Check the workspace preview and existing Agent ID. Include the diagnostic from --json if reporting this problem.".into();
        }
        self.details.get_or_insert_with(Box::default).diagnostic = Some(diagnostic);
        self
    }

    pub(crate) fn with_enrollment_recovery(mut self, body: &[u8]) -> Self {
        let receipt = serde_json::from_slice::<Value>(body).unwrap_or_default();
        let unconfirmed = self.is_remote(StatusCode::BAD_GATEWAY, "agent_management_unconfirmed");
        let context = &receipt["error"]["registration"];
        if (unconfirmed || context.is_object())
            && let Some(details) = self.details.as_mut()
        {
            details.request_id = details
                .request_id
                .take()
                .filter(|id| RegistrationResponse::valid_request_id(id));
        }
        if let Ok(stage) = serde_json::from_value::<RegistrationStage>(context["stage"].clone())
            && let Ok(cause) = serde_json::from_value::<RegistrationCause>(context.clone())
            && !matches!(cause, RegistrationCause::ApiResponse { upstream_status } if !(100..=599).contains(&upstream_status))
        {
            let mut diagnostic = json!(cause);
            diagnostic["stage"] = json!(stage);
            if let Ok(timings) =
                serde_json::from_value::<RegistrationTimings>(context["stage_ms"].clone())
                && timings.keys().next_back() == Some(&stage)
                && timings.values().copied().fold(0_u64, u64::saturating_add) <= 125_000
            {
                diagnostic["stage_ms"] = json!(timings);
            }
            let upstream = match (stage, cause) {
                (
                    RegistrationStage::PrepareWorker | RegistrationStage::RegisterWorker,
                    RegistrationCause::Timeout { .. } | RegistrationCause::Transport { .. },
                ) => None,
                _ => RegistrationResponse::from_diagnostic(context),
            };
            if let Some(response) = upstream {
                response.describe(&mut diagnostic);
            }
            if unconfirmed {
                self.message = registration_message(stage, cause, upstream.as_ref());
            }
            self.details.get_or_insert_with(Box::default).diagnostic = Some(diagnostic);
        } else if unconfirmed {
            self.message = "The Runtime could not confirm registration and did not report the failed step. Check Devices and existing connections before retrying with the same ID and settings.".into();
        }
        if self.is_remote(StatusCode::CONFLICT, "agent_credential_unavailable")
            && let Some(id) = receipt["error"]["connection_id"]
                .as_str()
                .filter(|id| crate::commands::prefixed_id(id, "agtc_"))
        {
            self.details.get_or_insert_with(Box::default).connection_id = Some(id.to_owned());
        }
        self
    }

    pub(crate) fn with_topic_recovery(mut self, generated: Option<String>) -> Self {
        if self.exit == 7 && generated.is_some() {
            self.details
                .get_or_insert_with(Box::default)
                .idempotency_key = generated;
        }
        self
    }

    pub(crate) fn redact(mut self, token: Option<&str>) -> Self {
        self.code = safe_text(&self.code, token, false);
        self.message = safe_text(&self.message, token, false);
        if let Some(id) = self
            .details
            .as_mut()
            .and_then(|details| details.request_id.as_mut())
        {
            *id = safe_text(id, token, false);
        }
        self.prompt = self.prompt.map(|prompt| safe_text(&prompt, token, true));
        self
    }

    pub(crate) fn write(&self, style: Style, mut stderr: impl Write) {
        if style.json {
            let _ = writeln!(stderr, "{}", json!({"error": self}));
        } else if let Some(prompt) = &self.prompt {
            let _ = writeln!(stderr, "{}", prompt.trim_end_matches('\n'));
        } else {
            let details = self.details.as_deref();
            let trace = details
                .and_then(|details| details.request_id.as_deref())
                .map(|id| format!(" (request ID: {id})"));
            let upstream = details
                .and_then(|details| details.diagnostic.as_ref())
                .and_then(|diagnostic| {
                    let code = diagnostic["upstream_code"].as_str()?;
                    Some(match diagnostic["upstream_reason"].as_str() {
                        Some(reason) => format!(" (API: {code}/{reason})"),
                        None => format!(" (API: {code})"),
                    })
                });
            let connection = details
                .and_then(|details| details.connection_id.as_deref())
                .map(|id| format!(" (Agent connection: {id})"));
            let key = details
                .and_then(|details| details.idempotency_key.as_deref())
                .map(|key| format!(" (same request only: --idempotency-key={key})"));
            let _ = writeln!(
                stderr,
                "{}: {}{}{}{}{}",
                self.code,
                self.message,
                upstream.as_deref().unwrap_or(""),
                connection.as_deref().unwrap_or(""),
                key.as_deref().unwrap_or(""),
                trace.as_deref().unwrap_or("")
            );
        }
    }
}

pub(crate) fn some_text(value: &Value) -> Option<&str> {
    value.as_str().filter(|value| !value.is_empty())
}

fn redact_text(value: &str, token: Option<&str>) -> String {
    match token {
        Some(token) => value.replace(token, "[redacted]"),
        None => value.to_owned(),
    }
}

fn safe_text(value: &str, token: Option<&str>, multiline: bool) -> String {
    redact_text(value, token)
        .chars()
        .map(|character| {
            if character.is_control() && !(multiline && matches!(character, '\n' | '\t')) {
                ' '
            } else {
                character
            }
        })
        .collect()
}

fn public_value(value: &mut Value, token: Option<&str>) {
    match value {
        Value::Object(fields) => fields.retain(|key, value| {
            if token.is_some_and(|token| key.contains(token))
                || matches!(
                    key.to_ascii_lowercase().as_str(),
                    "authorization"
                        | "token"
                        | "access_token"
                        | "refresh_token"
                        | "device_code"
                        | "client_secret"
                        | "webhook_secret"
                        | "signing_secret"
                        | "password"
                        | "api_key"
                )
            {
                false
            } else {
                public_value(value, token);
                true
            }
        }),
        Value::Array(items) => items.iter_mut().for_each(|item| public_value(item, token)),
        Value::String(text) => *text = redact_text(text, token),
        _ => {}
    }
}
