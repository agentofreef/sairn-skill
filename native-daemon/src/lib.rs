pub mod llm;
pub mod turn_evidence;

pub use agent_social_local_ipc::valid_github_repository;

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

pub fn explicit_grant<'de, Reader: serde::Deserializer<'de>>(
    reader: Reader,
) -> Result<bool, Reader::Error> {
    if <bool as serde::Deserialize>::deserialize(reader)? {
        Ok(true)
    } else {
        Err(serde::de::Error::custom("omit the grant unless true"))
    }
}

pub fn non_null<'de, Reader: serde::Deserializer<'de>, Field: serde::Deserialize<'de>>(
    reader: Reader,
) -> Result<Option<Field>, Reader::Error> {
    Field::deserialize(reader).map(Some)
}

pub fn valid_access_request(mode: &str, project_root: Option<&std::path::Path>) -> bool {
    match mode {
        "project-read" => {
            JCODE_WORKSPACE && project_root.is_some_and(agent_social_local_ipc::valid_project_root)
        }
        "read-only" | "workspace-read" | "workspace-full" => project_root.is_none(),
        _ => false,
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

#[test]
fn github_repository_requires_one_literal_ascii_owner_and_name() {
    for valid in ["Octo-Cat/Kit_1.0", "o/.github", "1/a-b"] {
        assert!(valid_github_repository(valid), "{valid}");
    }
    assert!(valid_github_repository(&format!(
        "{}/{}",
        "a".repeat(39),
        "b".repeat(100)
    )));
    for invalid in [
        "",
        "owner",
        "/repo",
        "owner/",
        "/owner/repo",
        "a/b/",
        "a/b/c",
        " a/b",
        "a/b ",
        "a/b\n",
        "a/..",
        "a/.",
        "../repo",
        "a/.git",
        "a/b.Git",
        "a/b\\c",
        "a/b?foo",
        "a/b#ref",
        "a/b%2Fc",
        "a/%2e%2e",
        "a/b@main",
        "a/b:tag",
        "a/b,c",
        "a/猫",
        "а/b",
        "-a/b",
        "a-/b",
        "a--b/c",
        "a_b/c",
        "git@github.com:a/b",
        "https://github.com/a/b",
        &format!("{}/b", "a".repeat(40)),
        &format!("a/{}", "b".repeat(101)),
    ] {
        assert!(!valid_github_repository(invalid), "{invalid:?}");
    }
}

pub fn check_enrollment_support(
    harness: &str,
    workspace_read: bool,
    workspace_full: bool,
    project_read: bool,
) -> Result<&'static str, EnrollmentRejection> {
    if !matches!(harness, "" | "jcode" | "codex") || (cfg!(windows) && harness == "codex") {
        return Err(EnrollmentRejection::HarnessUnsupported);
    }
    if project_read {
        if !JCODE_WORKSPACE || !matches!(harness, "" | "jcode") {
            return Err(EnrollmentRejection::HarnessUnsupported);
        }
        if workspace_read || workspace_full {
            return Err(EnrollmentRejection::AccessMismatch);
        }
        return Ok("project-read");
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
            check_enrollment_support(harness, false, false, false),
            Ok("read-only")
        );
        assert_eq!(
            check_enrollment_support(harness, true, false, false),
            if cfg!(windows) && !JCODE_WORKSPACE {
                Err(WorkspaceReadUnsupported)
            } else {
                Ok("workspace-read")
            }
        );
        assert_eq!(
            check_enrollment_support(harness, false, true, false),
            Err(WorkspaceFullUnsupported)
        );
        assert_eq!(
            check_enrollment_support(harness, true, true, false),
            if JCODE_WORKSPACE {
                Ok("workspace-full")
            } else {
                Err(WorkspaceFullUnsupported)
            }
        );
    }
    assert!(check_enrollment_support("codex", true, true, false).is_err());
    assert!(check_enrollment_support("other", true, true, false).is_err());
}

#[test]
fn live_projects_require_jcode_and_exclude_worktree_grants() {
    for harness in ["", "jcode"] {
        assert_eq!(
            check_enrollment_support(harness, false, false, true),
            if JCODE_WORKSPACE {
                Ok("project-read")
            } else {
                Err(EnrollmentRejection::HarnessUnsupported)
            }
        );
        for (read, full) in [(true, false), (false, true), (true, true)] {
            assert!(check_enrollment_support(harness, read, full, true).is_err());
        }
    }
    assert!(check_enrollment_support("codex", false, false, true).is_err());
    let absolute = std::env::temp_dir();
    for mode in ["read-only", "workspace-read", "workspace-full"] {
        assert!(!valid_access_request(mode, Some(&absolute)));
    }
    assert!(!valid_access_request("project-read", None));
    assert!(!valid_access_request(
        "project-read",
        Some(&absolute.join(".ssh/project"))
    ));
    assert!(!valid_access_request(
        "project-read",
        Some(std::path::Path::new("relative"))
    ));
}
