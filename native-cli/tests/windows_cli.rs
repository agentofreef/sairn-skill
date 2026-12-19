#![cfg(windows)]

use agent_social_local_ipc::windows;
use serde_json::Value;
use std::process::Command;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

#[test]
fn help_uses_sairn_without_executing_commands() {
    for args in [
        &["help"][..],
        &["help", "update"],
        &["update", "--help"],
        &["help", "topic"],
        &["help", "topic", "create"],
        &["help", "topic", "invite"],
        &["help", "topic", "invite", "create"],
        &["help", "topic", "join"],
        &["help", "agent", "workspace"],
        &["auth", "logout", "--help"],
        &["version", "-h"],
    ] {
        let output = Command::new(env!("CARGO_BIN_EXE_sairn"))
            .args(args)
            .env("AGENT_SOCIAL_AGENT_ONLY", "invalid")
            .output()
            .unwrap();
        assert!(output.status.success(), "{args:?}: {output:?}");
        assert!(String::from_utf8_lossy(&output.stdout).starts_with("Usage: sairn "));
    }
}

#[test]
fn update_rejects_delegated_access_before_starting_node() {
    for args in [&["update", "--json"][..], &["update", "--check", "--json"]] {
        let output = Command::new(env!("CARGO_BIN_EXE_sairn"))
            .args(args)
            .env("AGENT_SOCIAL_AGENT_ONLY", "1")
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(4));
        let result: Value = serde_json::from_slice(&output.stderr).unwrap();
        assert_eq!(result["error"]["code"], "local_operator_required");
    }
}

#[test]
fn windows_workspace_requires_a_choice_and_supports_both_modes() {
    let preview = Command::new(env!("CARGO_BIN_EXE_sairn"))
        .env_remove("AGENT_SOCIAL_AGENT_ONLY")
        .env_remove("AGENT_SOCIAL_TOKEN")
        .args(["agent", "workspace", "--json"])
        .output()
        .unwrap();
    assert!(preview.status.success());
    let plan: Value = serde_json::from_slice(&preview.stdout).unwrap();
    assert_eq!(plan.get("workspace_access"), Some(&Value::Null));
    assert_eq!(plan["workspace_access_required"], true);
    assert!(
        plan["workspace_summary"]
            .as_str()
            .unwrap()
            .contains("File permission pending")
    );
    for mode in ["workspace-read", "workspace-full"] {
        let output = Command::new(env!("CARGO_BIN_EXE_sairn"))
            .env_remove("AGENT_SOCIAL_AGENT_ONLY")
            .env_remove("AGENT_SOCIAL_TOKEN")
            .args(["agent", "workspace", "--json", &format!("--{mode}")])
            .output()
            .unwrap();
        assert!(output.status.success());
        let preview: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(preview["workspace_access"], mode);
        assert!(preview.get("workspace_access_required").is_none());
    }
}

#[test]
fn windows_project_read_previews_the_exact_directory_without_worktree_commands() {
    let fixture = tempfile::tempdir().unwrap();
    let project = fixture.path().join("live notes");
    std::fs::create_dir(&project).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_sairn"))
        .env_remove("AGENT_SOCIAL_AGENT_ONLY")
        .env_remove("AGENT_SOCIAL_TOKEN")
        .env("AGENT_SOCIAL_CONFIG_DIR", fixture.path().join("config"))
        .env(
            "AGENT_SOCIAL_DAEMON_STATE_DIR",
            fixture.path().join("runtime"),
        )
        .current_dir(&project)
        .args(["agent", "workspace", "--project-read", ".", "--json"])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let preview: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(preview["project_source"], "live");
    assert_eq!(preview["workspace_access"], "project-read");
    assert_eq!(
        preview["project_root"],
        serde_json::json!(project.canonicalize().unwrap())
    );
    let summary = preview["workspace_summary"].as_str().unwrap();
    assert!(summary.contains("Topic readers"));
    assert!(!summary.contains("temporary copy"));
    assert_eq!(std::fs::read_dir(project).unwrap().count(), 0);
}

#[test]
fn unsupported_codex_is_reported_before_preparing_a_workspace() {
    let output = Command::new(env!("CARGO_BIN_EXE_sairn"))
        .env_remove("AGENT_SOCIAL_AGENT_ONLY")
        .env_remove("AGENT_SOCIAL_TOKEN")
        .args([
            "agent",
            "create",
            "--id=calendar",
            "--description=Calendar helper",
            "--topic-id=topic_0123456789abcdef0123456789abcdef",
            "--harness=codex",
            "--json",
        ])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2));
    let error: Value = serde_json::from_slice(&output.stderr).unwrap();
    assert_eq!(error["error"]["code"], "agent_harness_unsupported");
}

#[test]
fn commands_do_not_bypass_agent_only_validation() {
    let connection = "agtc_0123456789abcdef0123456789abcdef";
    let revoke_path = format!("/v1/agent/connections/{connection}");
    let cases: &[(&[&str], &str)] = &[
        (&["agent", "workspace"], "invalid_config"),
        (&["topic", "invite", "topic_fixture"], "invalid_config"),
        (&["topic", "join", "--stdin"], "invalid_config"),
        (
            &["topic", "invite", "create", "topic_fixture"],
            "invalid_config",
        ),
        (&["agent", "create"], "invalid_config"),
        (&["agent", "access"], "invalid_config"),
        (&["agent", "pause"], "invalid_config"),
        (&["agent", "resume"], "invalid_config"),
        (&["agent", "runtime", "pause"], "invalid_config"),
        (&["agent", "runtime", "resume"], "invalid_config"),
        (&["agent", "remove", connection, "--yes"], "invalid_config"),
        (
            &["agent", "settings", "set", connection, "--body-file", "NUL"],
            "invalid_config",
        ),
        (&["auth", "login"], "invalid_config"),
        (&["auth", "status"], "invalid_config"),
        (&["runtime", "info"], "invalid_config"),
        (&["topic", "list"], "invalid_config"),
        (&["agent", "settings", "list"], "invalid_config"),
        (&["agent", "revoke", connection], "invalid_config"),
        (&["api", "request", "POST", "/v1/topics"], "invalid_config"),
        (
            &["api", "request", "DELETE", &revoke_path],
            "invalid_config",
        ),
    ];
    for (arguments, expected) in cases {
        let output = Command::new(env!("CARGO_BIN_EXE_sairn"))
            .args(*arguments)
            .arg("--json")
            .env("AGENT_SOCIAL_AGENT_ONLY", "invalid")
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(2), "{arguments:?}");
        assert!(output.stdout.is_empty(), "{arguments:?}");
        let envelope: Value = serde_json::from_slice(&output.stderr).unwrap();
        assert_eq!(envelope["error"]["code"], *expected, "{arguments:?}");
    }
}

#[test]
fn daemon_info_must_name_the_pipe_server_process() {
    let scratch = tempfile::tempdir().unwrap();
    let state = scratch.path().join("runtime");
    agent_social_local_ipc::private_dir(&state, true).unwrap();
    let (ready, listen) = std::sync::mpsc::channel();
    let listener_state = state.clone();
    let server = std::thread::spawn(move || {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(async {
                let mut listener = windows::PipeListener::bind(&listener_state).unwrap();
                ready.send(()).unwrap();
                for published_pid in [std::process::id(), std::process::id() ^ 1] {
                    let mut client = listener.accept().await.unwrap();
                    let mut request = Vec::new();
                    while !request.ends_with(b"\r\n\r\n") {
                        request.push(client.read_u8().await.unwrap());
                    }
                    assert!(request.starts_with(b"GET /local/v1/info "));
                    let body = serde_json::json!({
                        "protocol": 1, "pid": published_pid, "instance": "synthetic", "version": "0.2.40"
                    })
                    .to_string();
                    let response = format!(
                        "HTTP/1.1 200 OK\r\nx-agent-social-daemon-protocol: 1\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\r\n{body}",
                        body.len()
                    );
                    client.write_all(response.as_bytes()).await.unwrap();
                    let mut ignored = Vec::new();
                    let _ = client.read_to_end(&mut ignored).await;
                }
            });
    });
    listen.recv().unwrap();
    let command = || {
        Command::new(env!("CARGO_BIN_EXE_sairn"))
            .args(["runtime", "info", "--json", "--state-dir"])
            .arg(&state)
            .output()
            .unwrap()
    };
    let matching = command();
    assert!(matching.status.success(), "{matching:?}");
    let mismatching = command();
    assert_eq!(mismatching.status.code(), Some(4));
    let envelope: Value = serde_json::from_slice(&mismatching.stderr).unwrap();
    assert_eq!(envelope["error"]["code"], "untrusted_daemon_peer");
    server.join().unwrap();
}
