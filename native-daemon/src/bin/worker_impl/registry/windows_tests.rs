use super::*;
use crate::state::{State as WorkerState, private_dir};
use ipc::windows::create_private_file;
use std::{fs, io::Write, process::Command};

const BASE: &str = "http://127.0.0.1:8875";
const TOKEN: &str = "as_a_AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";

fn agent(root: &Path, alias: &str, number: usize, credential: &Path) -> Value {
    json!({
        "id": alias, "name": alias, "apiOrigin": BASE,
        "connectionId": format!("agtc_{number:032x}"),
        "topicId": "topic_03030303030303030303030303030303",
        "senderId": "usr_01010101010101010101010101010101",
        "credentialFile": credential,
        "repo": root.join(alias), "baseline": "main", "branch": format!("agent-social/{alias}-head"),
        "harness": "jcode", "jcode": root.join("jcode.exe"), "jcodeEnvFile": root.join("provider.env"),
    })
}

fn write_token(path: &Path) {
    create_private_file(path)
        .unwrap()
        .write_all(TOKEN.as_bytes())
        .unwrap();
}

fn dos_alias(path: &Path) -> PathBuf {
    let dos = path.to_str().unwrap().strip_prefix(r"\\?\").unwrap();
    let (drive, suffix) = dos.split_at(1);
    PathBuf::from(format!("{}{suffix}", drive.to_ascii_lowercase()))
}

#[test]
fn roster_only_marks_supported_windows_records_runnable_without_hiding_configs() {
    let state = private_dir();
    let secrets = private_dir();
    let token = secrets.path().join("token");
    write_token(&token);
    let mut records: Vec<_> = [
        "text",
        "read",
        "full",
        "write",
        "codex",
        "live",
        "history",
        "no_baseline",
    ]
    .into_iter()
    .enumerate()
    .map(|(index, alias)| agent(secrets.path(), alias, index + 1, &token))
    .collect();
    records[1]["workspaceRead"] = json!(true);
    records[2]["workspaceRead"] = json!(true);
    records[2]["workspaceFull"] = json!(true);
    records[3]["workspaceAccess"] = json!("read-write");
    records[4]["harness"] = json!("codex");
    let codex = records[4].as_object_mut().unwrap();
    codex.remove("jcode");
    codex.remove("jcodeEnvFile");
    records[4]["codex"] = json!(secrets.path().join("codex.exe"));
    records[4]["codexEnvFile"] = json!(secrets.path().join("provider.env"));
    records[5]["apiOrigin"] = json!("https://social.invalid");
    records[6]["settings"] = json!({"name":"history", "newMessages":"topic-policy",
        "replyPolicy":"automatic", "contextMessages":1});
    records[7]["baseline"] = json!("");
    records[7]["branch"] = json!("");
    WorkerState::open(state.path())
        .unwrap()
        .write(c"managed-agents.json", &records)
        .unwrap();

    assert_eq!(configs(state.path()).unwrap(), records);
    let report = roster(state.path()).unwrap();
    assert!(report["runtime"].get("managedWorkspaceRead").is_none());
    assert_eq!(
        report["runtime"]["agents"].as_array().unwrap().len(),
        records.len()
    );
    let entries = report["entries"].as_array().unwrap();
    assert_eq!(entries.len(), records.len());
    for (index, entry) in entries.iter().enumerate() {
        let supported = matches!(index, 0 | 5)
            && cfg!(all(target_pointer_width = "64", feature = "native-worker"));
        assert_eq!(entry["runnable"].as_bool(), supported.then_some(true));
        assert_eq!(
            runnable(
                state.path(),
                entry["base"].as_str().unwrap(),
                entry["id"].as_str().unwrap()
            )
            .unwrap()
            .is_some(),
            supported
        );
    }
}

#[test]
fn credentials_reject_nested_state_aliases_and_hard_links() {
    let state = private_dir();
    let secrets = private_dir();
    let nested = state.path().join("nested");
    ipc::private_dir(&nested, true).unwrap();
    let outside = secrets.path().join("token");
    let inside = nested.join("token");
    write_token(&outside);
    write_token(&inside);
    let directory = State::open(state.path()).unwrap();
    let root = directory.credential_root();
    assert_eq!(credential(&outside, Some(root)).as_deref(), Some(TOKEN));
    assert!(credential(&inside, Some(root)).is_none());
    assert!(credential(&dos_alias(&inside), Some(root)).is_none());
    assert_eq!(credential(&inside, None).as_deref(), Some(TOKEN));
    let hard_link = outside.with_file_name("hard-link");
    fs::hard_link(&outside, &hard_link).unwrap();
    assert!(credential(&outside, Some(root)).is_none());
    assert!(credential(&hard_link, None).is_none());
}

#[test]
fn windows_directory_identity_accepts_disk_aliases_but_rejects_junctions() {
    let state = private_dir();
    let secrets = private_dir();
    let token = state.path().join("token");
    write_token(&token);
    let alias = dos_alias(state.path());
    assert!(same_workspace(state.path(), &alias));
    assert_eq!(State::open(&alias).unwrap().path, state.path());
    assert!(within_workspace(
        state.path(),
        &alias.join("not-yet-created")
    ));
    assert!(!same_workspace(state.path(), secrets.path()));

    let junction = secrets.path().join("junction");
    let result = Command::new("cmd.exe")
        .args(["/D", "/C", "mklink", "/J"])
        .arg(dos_alias(&junction))
        .arg(&alias)
        .output()
        .unwrap();
    assert!(result.status.success(), "{:?}", result);
    assert!(junction.join("token").is_file());
    assert!(credential(&junction.join("token"), None).is_none());
    assert!(matches!(State::open(&junction), Err(RegistryError::State)));
    assert!(!same_workspace(state.path(), &junction));
    fs::remove_dir(junction).unwrap();
}

#[test]
fn roster_view_matches_the_checkout_by_identity() {
    let state = private_dir();
    let secrets = private_dir();
    let writer = WorkerState::open(state.path()).unwrap();
    let registry = State::open(state.path()).unwrap();
    let workspace = state.path().join("worktree-text");
    ipc::private_dir(&workspace, true).unwrap();
    let raw = agent(secrets.path(), "text", 1, &secrets.path().join("token"));
    let config = decode_config(&raw).unwrap();
    let now = Utc::now();
    let mut view = json!({"id":"text", "repo":raw["repo"], "workspace":dos_alias(&workspace),
        "baseline":"main", "status":"ready", "online":true, "inboxReady":true, "lastSeen":now});
    let name = c"managed-text.view.json";
    let _worker = writer
        .lock(c"managed-text.worker-lock.json", Duration::ZERO)
        .unwrap();
    writer.write(name, &view).unwrap();
    let report = registry.view(&config, now);
    assert_eq!(report["online"], config.supported_by_worker());
    assert_eq!(report["repoName"], "text");

    view["workspace"] = json!(secrets.path());
    writer.write(name, &view).unwrap();
    let report = registry.view(&config, now);
    assert_eq!(report["status"], "configured");
    assert!(report.get("inboxReady").is_none());
}

#[test]
fn registry_shared_snapshot_lock_pins_the_file_and_excludes_writers() {
    let state = private_dir();
    let writer = WorkerState::open(state.path()).unwrap();
    let registry = State::open(state.path()).unwrap();
    assert!(registry.snapshot_guard().unwrap().is_none());
    let exclusive = writer.lock(c"status.lock", Duration::ZERO).unwrap();
    assert!(registry.lock_busy("status.lock").unwrap());
    drop(exclusive);
    let shared = registry.snapshot_guard().unwrap().unwrap();
    let other_shared = registry.snapshot_guard().unwrap().unwrap();
    assert_eq!(
        writer
            .lock(c"status.lock", Duration::ZERO)
            .unwrap_err()
            .kind(),
        io::ErrorKind::WouldBlock
    );
    assert!(
        fs::rename(
            state.path().join("status.lock"),
            state.path().join("moved.lock")
        )
        .is_err()
    );
    drop((shared, other_shared));
    assert!(writer.lock(c"status.lock", Duration::ZERO).is_ok());
}
