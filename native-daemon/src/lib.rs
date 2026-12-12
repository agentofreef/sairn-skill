pub mod llm;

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

pub fn check_enrollment_support(
    harness: &str,
    workspace_read: bool,
    workspace_full: bool,
) -> Result<&'static str, EnrollmentRejection> {
    if !matches!(harness, "" | "jcode" | "codex") || (cfg!(windows) && harness == "codex") {
        return Err(EnrollmentRejection::HarnessUnsupported);
    }
    if workspace_full {
        if !workspace_read || !cfg!(target_os = "macos") || !matches!(harness, "" | "jcode") {
            return Err(EnrollmentRejection::WorkspaceFullUnsupported);
        }
        return Ok("workspace-full");
    }
    if cfg!(windows) && workspace_read {
        return Err(EnrollmentRejection::WorkspaceReadUnsupported);
    }
    Ok(if workspace_read {
        "workspace-read"
    } else {
        "read-only"
    })
}

#[test]
fn enrollment_access_requires_explicit_read_and_macos_jcode_for_full() {
    use EnrollmentRejection::*;
    for harness in ["", "jcode"] {
        assert_eq!(
            check_enrollment_support(harness, false, false),
            Ok("read-only")
        );
        assert_eq!(
            check_enrollment_support(harness, true, false),
            if cfg!(windows) {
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
            if cfg!(target_os = "macos") {
                Ok("workspace-full")
            } else {
                Err(WorkspaceFullUnsupported)
            }
        );
    }
    assert!(check_enrollment_support("codex", true, true).is_err());
    assert!(check_enrollment_support("other", true, true).is_err());
}
