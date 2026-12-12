pub mod llm;

#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum EnrollmentRejection {
    WorkspaceInvalid,
    WorkspaceConflict,
    RuntimeLocationUnsafe,
    WorktreeUnavailable,
    WorkspaceReadUnsupported,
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

pub fn check_enrollment_support(
    harness: &str,
    workspace_read: bool,
) -> Result<(), EnrollmentRejection> {
    if !matches!(harness, "" | "jcode" | "codex") || (cfg!(windows) && harness == "codex") {
        return Err(EnrollmentRejection::HarnessUnsupported);
    }
    if cfg!(windows) && workspace_read {
        return Err(EnrollmentRejection::WorkspaceReadUnsupported);
    }
    Ok(())
}
