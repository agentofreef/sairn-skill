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
    assert_eq!(
        report["runtime"]["managedWorkspaceRead"].as_bool(),
        agent_social_runtime::JCODE_WORKSPACE.then_some(true)
    );
    assert_eq!(
        report["runtime"]["agents"].as_array().unwrap().len(),
        records.len()
    );
    let entries = report["entries"].as_array().unwrap();
    assert_eq!(entries.len(), records.len());
    for (index, entry) in entries.iter().enumerate() {
        let supported = matches!(index, 0 | 1 | 2 | 5)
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

fn committed_project(repo: &Path) {
    fs::create_dir(repo).unwrap();
    for args in [
        &["init", "--template=", "-b", "main"][..],
        &[
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture@example.invalid",
            "commit",
            "--allow-empty",
            "--no-gpg-sign",
            "-m",
            "Baseline",
        ],
    ] {
        assert!(
            Command::new("git.exe")
                .current_dir(repo)
                .env("GIT_CONFIG_GLOBAL", "NUL")
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .args(["-c", "core.hooksPath=NUL"])
                .args(args)
                .output()
                .unwrap()
                .status
                .success()
        );
    }
}

#[tokio::test]
async fn windows_registration_prepares_then_saves_one_binding_for_an_authorized_owner() {
    use axum::{Json, Router, routing::get};
    use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
    const OWNER: &str = "usr_01010101010101010101010101010101";
    const CONNECTION: &str = "agtc_02020202020202020202020202020202";
    const TOPIC: &str = "topic_03030303030303030303030303030303";
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        let reply = |value| ([(ipc::ACTOR, "agent")], Json(value));
        let router = Router::new()
            .route("/v1/agent/status",get(move || async move {reply(json!({"actor":{"type":"agent","id":CONNECTION,"topic_id":TOPIC,"scopes":["topic.read","conversation.read","message.send","event.read","event.ack"]}}))}))
            .route(&format!("/v1/topics/{TOPIC}"),get(move || async move {reply(json!({"id":TOPIC,"state":"open","participant":true}))}))
            .route("/v1/agent/events/status",get(move || async move {reply(json!({"subscribed":true,"types":["topic.message.created","dm.agent.message.created"],"webhook_configured":false,"checkpoint_sequence":0,"expired_through":0,"checkpoint":URL_SAFE_NO_PAD.encode(format!("{CONNECTION}:0"))}))}));
        axum::serve(listener, router).await.unwrap();
    });
    tokio::task::spawn_blocking(move || {
        let state = private_dir();
        let external = private_dir();
        let root = external.path().canonicalize().unwrap();
        let repo = root.join("项目 with spaces");
        committed_project(&repo);
        let provider = root.join("config.env");
        let binary = root.join("jcode.exe");
        create_private_file(&provider).unwrap().write_all(b"OPENAI_TOKEN=fixture-only\nOPENAI_BASE_URL=https://models.example/v1\nJCODE_MODEL=test\n").unwrap();
        create_private_file(&binary).unwrap().write_all(b"synthetic enrollment only").unwrap();
        let mut options = json!({"id":"sample","description":"读书助手","topicId":TOPIC,"repo":repo,"harness":"jcode","jcode":binary,"jcodeEnvFile":provider,"workspaceRead":true,"workspaceFull":true});
        let invoke = |body: Value| crate::enroll::manage(state.path(), &origin, OWNER, body.to_string().as_bytes()).unwrap();
        let prepared = invoke(json!({"action":"prepare","reuse":true,"options":options}));
        assert_eq!(prepared["stateDir"],json!(state.path().canonicalize().unwrap()));
        assert_eq!(prepared["repo"],json!(repo));
        assert_eq!(prepared["baseline"],"main");
        assert!(configs(state.path()).unwrap().is_empty());
        let token = root.join("fixture.token");
        write_token(&token);
        options["credentialFile"] = json!(token);
        options["connectionId"] = json!(CONNECTION);
        options["deviceId"] = json!("dev_04040404040404040404040404040404");
        options["baseline"] = prepared["baseline"].clone();
        let request = json!({"action":"add","reuse":true,"options":options,"publishBefore":chrono::Utc::now()+chrono::Duration::minutes(1)});
        let receipt = invoke(request.clone());
        assert_eq!(receipt["workspaceAccess"],"workspace-full");
        assert_eq!(receipt["workspace"], json!(state.path().canonicalize().unwrap().join("worktree-sample")));
        assert_eq!(invoke(request),receipt);
        assert_eq!(configs(state.path()).unwrap().len(),1);
    }).await.unwrap();
    server.abort();
}

#[test]
fn existing_windows_agent_can_grant_downgrade_and_revoke_in_place() {
    let state = private_dir();
    let external = private_dir();
    let token = external.path().join("token");
    write_token(&token);
    let mut record = agent(external.path(), "legacy", 1, &token);
    record["workspaceRead"] = json!(false);
    record["workspaceAccess"] = json!("read-only");
    record["deviceId"] = json!("dev_04040404040404040404040404040404");
    let repo = external.path().join("legacy");
    committed_project(&repo);
    let checkout = state.path().join("worktree-legacy");
    crate::worker_worktree::prepare(&repo, "main", &checkout, record["branch"].as_str().unwrap())
        .unwrap();
    fs::write(checkout.join("draft.txt"), "original draft").unwrap();
    WorkerState::open(state.path())
        .unwrap()
        .write(c"managed-agents.json", &json!([record]))
        .unwrap();
    let current = || configs(state.path()).unwrap().remove(0);
    assert_eq!(decode_config(&current()).unwrap().access(), "read-only");
    let change = |mode, revision, owner: &str| {
        let request = json!({"action":"access","mode":mode,"publishBefore":Utc::now()+TimeDelta::minutes(1),
            "options":{"id":"legacy","connectionId":record["connectionId"],"expectedRevision":revision}});
        crate::enroll::manage(
            state.path(),
            BASE,
            owner,
            &serde_json::to_vec(&request).unwrap(),
        )
    };
    let owner = record["senderId"].as_str().unwrap();
    assert!(change("workspace-full", 0, "usr_02020202020202020202020202020202").is_err());
    assert_eq!(current(), record);
    for (revision, mode) in [
        "workspace-read",
        "workspace-full",
        "workspace-read",
        "read-only",
    ]
    .iter()
    .copied()
    .enumerate()
    {
        assert_eq!(
            change(mode, revision, owner).unwrap()["workspace_access"],
            mode
        );
        assert!(change("workspace-full", revision, owner).is_err());
        let saved = current();
        assert_eq!(decode_config(&saved).unwrap().access(), mode);
        assert_eq!(saved["revision"], revision + 1);
        for key in [
            "repo",
            "branch",
            "id",
            "credentialFile",
            "connectionId",
            "topicId",
            "senderId",
            "deviceId",
        ] {
            assert_eq!(saved[key], record[key]);
        }
        assert_eq!(
            fs::read(checkout.join("draft.txt")).unwrap(),
            b"original draft"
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
