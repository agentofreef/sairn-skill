pub mod llm;
pub mod turn_evidence;

pub fn registration_response(
    response: &reqwest::Response,
) -> agent_social_local_ipc::RegistrationResponse {
    use agent_social_local_ipc as ipc;
    let single = |name: &str| {
        let mut values = response.headers().get_all(name).iter();
        let value = values.next()?.to_str().ok()?;
        values.next().is_none().then_some(value)
    };
    ipc::RegistrationResponse::new(
        response.status().as_u16(),
        single(ipc::ERROR_CODE),
        single(ipc::ERROR_REASON),
        single("x-request-id"),
    )
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum EnrollmentRejection {
    WorkspaceInvalid,
    WorkspaceConflict,
    RuntimeLocationUnsafe,
    WorktreeUnavailable,
    WorkspaceReadUnsupported,
    WorkspaceFullUnsupported,
    RepoNotPrimary,
    RepoUnsupported,
    BaselineInvalid,
    BaselineNoCommit,
    InvalidName,
    InvalidDescription,
    HarnessUnsupported,
    InvalidHarness,
    InvalidCodexEnvFile,
    IdConflict,
    NameMismatch,
    DescriptionMismatch,
    TopicMismatch,
    ProjectMismatch,
    BaselineMismatch,
    HarnessMismatch,
    AccessMismatch,
    LimitReached,
    CredentialUnavailable,
    GrantMismatch,
    AuthorizationDenied,
    TopicNotOpen,
    SubscriptionConflict,
}

pub fn explicit_workspace_full<'de, Reader: serde::Deserializer<'de>>(
    reader: Reader,
) -> Result<bool, Reader::Error> {
    if <bool as serde::Deserialize>::deserialize(reader)? {
        Ok(true)
    } else {
        Err(serde::de::Error::custom("omit workspaceFull unless true"))
    }
}

pub const JCODE_WORKSPACE: bool = cfg!(any(
    target_os = "macos",
    all(
        windows,
        target_pointer_width = "64",
        feature = "native-worker"
    )
));

pub fn check_enrollment_support(
    harness: &str,
    workspace_read: bool,
    workspace_full: bool,
) -> Result<&'static str, EnrollmentRejection> {
    if !matches!(harness, "" | "jcode" | "codex") || (cfg!(windows) && harness == "codex") {
        return Err(EnrollmentRejection::HarnessUnsupported);
    }
    if workspace_full {
        if !workspace_read || !JCODE_WORKSPACE || !matches!(harness, "" | "jcode") {
            return Err(EnrollmentRejection::WorkspaceFullUnsupported);
        }
        return Ok("workspace-full");
    }
    if cfg!(windows) && !JCODE_WORKSPACE && workspace_read {
        return Err(EnrollmentRejection::WorkspaceReadUnsupported);
    }
    Ok(if workspace_read {
        "workspace-read"
    } else {
        "read-only"
    })
}

#[test]
fn enrollment_access_requires_explicit_read_and_supported_jcode_for_full() {
    use EnrollmentRejection::*;
    for harness in ["", "jcode"] {
        assert_eq!(
            check_enrollment_support(harness, false, false),
            Ok("read-only")
        );
        assert_eq!(
            check_enrollment_support(harness, true, false),
            if cfg!(windows) && !JCODE_WORKSPACE {
                Err(WorkspaceReadUnsupported)
            } else {
                Ok("workspace-read")
            }
        );
        assert_eq!(
            check_enrollment_support(harness, false, true),
            Err(WorkspaceFullUnsupported)
        );
        assert_eq!(
            check_enrollment_support(harness, true, true),
            if JCODE_WORKSPACE {
                Ok("workspace-full")
            } else {
                Err(WorkspaceFullUnsupported)
            }
        );
    }
    assert!(check_enrollment_support("codex", true, true).is_err());
    assert!(check_enrollment_support("other", true, true).is_err());
}
