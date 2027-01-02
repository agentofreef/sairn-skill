use super::{WorkerProgram, management_child_exited_unreaped};
use std::{
    ffi::CString,
    fs::{self, File, OpenOptions},
    io::{self, Read},
    os::unix::{
        ffi::OsStrExt,
        fs::{OpenOptionsExt, PermissionsExt},
    },
    path::Path,
    time::Duration,
};
use tokio::time::{sleep, timeout};

const BASE: &str = "https://example.invalid";
const FIXTURE: &str = r#"#!/bin/sh
[ "$2" = manage ] || exit 1
body=$(/bin/cat) || exit 1
case "$4" in
    timeout|cancel)
        printf '%s\n' "$$" >"$1/management-pid"
        (
            exec 3>"$1/descendant"
            printf x >&3
            exec /bin/sleep 8
        ) &
        [ "$4" = timeout ] && exit 0
        wait
        ;;
    success) printf '%s' "$body" ;;
    rejected) exit 2 ;;
    diagnostic) printf '%s' "$body"; printf '/private/stderr as_a_secret' >&2; exit 2 ;;
    unconfirmed) printf '%s' "$body"; exit 1 ;;
    missing) exit 3 ;;
    changed) exit 7 ;;
    *) exit 1 ;;
esac
"#;

fn worker(directory: &Path) -> WorkerProgram {
    let executable = directory.join("worker-fixture");
    fs::write(&executable, FIXTURE).unwrap();
    fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();
    WorkerProgram {
        directory: directory.to_path_buf(),
        executable: Some(executable),
    }
}

fn descendant_pipe(directory: &Path) -> File {
    let path = directory.join("descendant");
    let c_path = CString::new(path.as_os_str().as_bytes()).unwrap();
    assert_eq!(unsafe { libc::mkfifo(c_path.as_ptr(), 0o600) }, 0);
    OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(path)
        .unwrap()
}

async fn expect_descendant_pipe(pipe: &mut File, expected: Option<u8>) {
    timeout(Duration::from_secs(2), async {
        let mut marker = [0];
        loop {
            match pipe.read(&mut marker) {
                Ok(1) => {
                    assert_eq!(expected, Some(marker[0]));
                    return;
                }
                Ok(0) if expected.is_none() => return,
                Ok(0) => {}
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => {}
                result => panic!("unexpected descendant pipe result: {result:?}"),
            }
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap_or_else(|_| {
        if expected.is_some() {
            panic!("fixture descendant did not start");
        }
        panic!("management left a live descendant");
    });
}

fn assert_management_reaped(directory: &Path) {
    let pid = fs::read_to_string(directory.join("management-pid"))
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    assert_eq!(
        management_child_exited_unreaped(pid, libc::WNOHANG)
            .unwrap_err()
            .raw_os_error(),
        Some(libc::ECHILD)
    );
}

#[tokio::test]
async fn management_timeout_kills_descendant_after_helper_exit() {
    let directory = tempfile::tempdir().unwrap();
    let mut pipe = descendant_pipe(directory.path());
    let worker = worker(directory.path());
    let (result, ()) = tokio::join!(
        worker.manage_with_timeout(BASE, "timeout", b"null".to_vec(), Duration::from_secs(2)),
        expect_descendant_pipe(&mut pipe, Some(b'x')),
    );
    let failure = result.unwrap_err();
    assert_eq!(failure.code, "agent_management_unconfirmed");
    let diagnostic = serde_json::to_value(failure.cause).unwrap();
    assert_eq!(diagnostic["cause"], "timeout");
    assert_eq!(diagnostic["worker_check"], "worker_process");
    assert_eq!(diagnostic["phase"], "process");
    assert_eq!(diagnostic["attempts"], 1);
    assert!(diagnostic["elapsed_ms"].as_u64().unwrap() >= 2000);
    assert_management_reaped(directory.path());
    expect_descendant_pipe(&mut pipe, None).await;
}

#[tokio::test]
async fn cancelling_management_kills_descendant() {
    let directory = tempfile::tempdir().unwrap();
    let worker = worker(directory.path());
    let mut pipe = descendant_pipe(directory.path());
    let mut management = Box::pin(worker.manage(BASE, "cancel", b"null".to_vec()));
    tokio::select! {
        result = &mut management => panic!("management completed before cancellation: {result:?}"),
        () = expect_descendant_pipe(&mut pipe, Some(b'x')) => {}
    }
    drop(management);
    assert_management_reaped(directory.path());
    expect_descendant_pipe(&mut pipe, None).await;
}

#[tokio::test]
async fn management_preserves_output_and_exit_codes() {
    let directory = tempfile::tempdir().unwrap();
    let worker = worker(directory.path());
    assert_eq!(
        worker
            .manage(BASE, "success", br#"{"ok":true}"#.to_vec())
            .await
            .unwrap(),
        serde_json::json!({"ok": true})
    );
    for (mode, code) in [
        ("rejected", "agent_management_rejected"),
        ("missing", super::super::connection_missing().code),
        ("failed", "agent_management_unconfirmed"),
    ] {
        assert_eq!(
            worker
                .manage(BASE, mode, b"null".to_vec())
                .await
                .unwrap_err()
                .code,
            code
        );
    }
    let conflict = worker
        .manage(BASE, "changed", b"null".to_vec())
        .await
        .unwrap_err();
    assert_eq!(conflict.status, axum::http::StatusCode::CONFLICT);
    assert_eq!(conflict.code, "settings_changed");
}

#[tokio::test]
async fn only_known_worker_rejections_produce_specific_ipc_diagnostics() {
    use agent_social_runtime::EnrollmentRejection::*;
    use axum::{body::to_bytes, http::StatusCode, response::IntoResponse};

    let directory = tempfile::tempdir().unwrap();
    let worker = worker(directory.path());
    for (reason, status, code, hint) in [
        (BaselineInvalid, 400, "agent_baseline_invalid", "--baseline"),
        (
            BaselineNoCommit,
            400,
            "agent_baseline_no_commit",
            "initial commit",
        ),
        (WorkspaceInvalid, 400, "agent_workspace_invalid", "--repo"),
        (
            RuntimeLocationUnsafe,
            409,
            "agent_runtime_location_unsafe",
            "outside Git",
        ),
        (
            WorktreeUnavailable,
            409,
            "agent_worktree_unavailable",
            "worktree registration",
        ),
        (
            WorkspaceConflict,
            409,
            "agent_workspace_conflict",
            "existing Agent",
        ),
        (
            RepoNotPrimary,
            400,
            "agent_repo_not_primary",
            "repository root",
        ),
        (
            RepoUnsupported,
            400,
            "agent_repo_unsupported",
            "full checkout",
        ),
        (InvalidName, 400, "invalid_agent_name", "--name"),
        (InvalidDescription, 400, "invalid_agent_description", "500"),
        (InvalidHarness, 400, "invalid_agent_harness", "executable"),
        (
            HarnessUnsupported,
            400,
            "agent_harness_unsupported",
            "jcode",
        ),
        (
            WorkspaceReadUnsupported,
            400,
            "workspace_read_unsupported",
            "--workspace-read",
        ),
        (
            WorkspaceFullUnsupported,
            400,
            "workspace_full_unsupported",
            "--workspace-full",
        ),
        (
            InvalidCodexEnvFile,
            400,
            "invalid_codex_env_file",
            "--codex-env-file",
        ),
        (NameMismatch, 409, "agent_name_mismatch", "--name"),
        (
            DescriptionMismatch,
            409,
            "agent_description_mismatch",
            "--description",
        ),
        (TopicMismatch, 409, "agent_topic_mismatch", "--topic-id"),
        (ProjectMismatch, 409, "agent_project_mismatch", "--repo"),
        (
            BaselineMismatch,
            409,
            "agent_baseline_mismatch",
            "--baseline",
        ),
        (HarnessMismatch, 409, "agent_harness_mismatch", "--harness"),
        (AccessMismatch, 409, "agent_access_mismatch", "permissions"),
        (IdConflict, 409, "agent_id_conflict", "unused ID"),
        (LimitReached, 409, "agent_limit_reached", "registrations"),
        (GrantMismatch, 403, "agent_grant_mismatch", "permissions"),
        (
            CredentialUnavailable,
            409,
            "agent_credential_unavailable",
            "token file",
        ),
        (
            AuthorizationDenied,
            403,
            "agent_authorization_denied",
            "credential",
        ),
        (
            SubscriptionConflict,
            409,
            "subscription_conflict",
            "webhook",
        ),
        (TopicNotOpen, 403, "topic_not_open_for_agent", "membership"),
    ] {
        let failure = worker
            .manage(BASE, "diagnostic", serde_json::to_vec(&reason).unwrap())
            .await
            .unwrap_err();
        let response = failure.into_response();
        assert_eq!(response.status().as_u16(), status);
        assert_eq!(response.headers()[super::ipc::ERROR_CODE], code);
        let data = to_bytes(response.into_body(), 1024).await.unwrap();
        let body: serde_json::Value = serde_json::from_slice(&data).unwrap();
        assert_eq!(body["error"]["code"], code);
        assert!(body["error"]["message"].as_str().unwrap().contains(hint));
        assert!(body["error"].get("connection_id").is_none());
        assert!(!body.to_string().contains("/private/"));
        assert!(!body.to_string().contains("as_a_secret"));
    }
    for forged in [
        r#""unauthorized""#,
        r#""baseline_invalid" /private/secret"#,
        r#"{"code":"baseline_invalid","message":"as_a_secret"}"#,
    ] {
        let failure = worker
            .manage(BASE, "diagnostic", forged.as_bytes().to_vec())
            .await
            .unwrap_err();
        assert_eq!(failure.status, StatusCode::BAD_REQUEST);
        assert_eq!(failure.code, "agent_management_rejected");
        let data = to_bytes(failure.into_response().into_body(), 1024)
            .await
            .unwrap();
        let text = std::str::from_utf8(&data).unwrap();
        assert!(text.contains("without a specific reason") && text.contains("versions"));
        assert!(!text.contains("secret"));
    }
    let uncertain = worker
        .manage(
            BASE,
            "unconfirmed",
            serde_json::to_vec(&BaselineInvalid).unwrap(),
        )
        .await
        .unwrap_err();
    assert_eq!(uncertain.code, "agent_management_unconfirmed");
}
