use super::{WorkerProgram, manage_output, management_child_exited_unreaped};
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
    missing) exit 3 ;;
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
    let command = worker(directory.path())
        .command(&["manage", BASE, "timeout"])
        .unwrap();
    let (result, ()) = tokio::join!(
        manage_output(command, b"null", Duration::from_secs(2)),
        expect_descendant_pipe(&mut pipe, Some(b'x')),
    );
    assert_eq!(result.unwrap_err().kind(), io::ErrorKind::TimedOut);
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
}
