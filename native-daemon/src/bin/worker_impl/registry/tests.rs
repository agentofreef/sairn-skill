use super::*;
use std::{
    io::Write,
    os::unix::fs::{PermissionsExt, symlink},
    sync::{Arc, Condvar, Mutex},
};
use tempfile::TempDir;

const TEST_TOKEN: &str = "as_a_AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";

struct Fixture {
    home: TempDir,
    state: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let home = TempDir::new().unwrap();
        let state = home.path().join("state");
        fs::create_dir(&state).unwrap();
        fs::set_permissions(&state, fs::Permissions::from_mode(0o700)).unwrap();
        Self { home, state }
    }

    fn agent(&self, alias: &str, digit: char) -> Value {
        json!({
            "id": alias, "name": format!("Agent {alias}"), "description": "辅助开发",
            "apiOrigin": "https://Example.test:443", "repo": self.home.path().join(alias),
            "connectionId": id("agtc_", digit), "topicId": id("topic_", '1'), "senderId": id("usr_", '2'),
            "credentialFile": self.home.path().join("token"), "claudeEnvFile": self.home.path().join("claude-env"),
            "claude": "/opt/example/claude",
        })
    }

    fn record(&self, name: &str, value: Value) {
        write(&self.state.join(name), &serde_json::to_vec(&value).unwrap());
    }

    fn lock_exclusive(&self, name: &str) -> File {
        let lock = write(&self.state.join(name), b"");
        assert_eq!(
            unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) },
            0
        );
        lock
    }
}

fn id(prefix: &str, digit: char) -> String {
    format!("{prefix}{}", digit.to_string().repeat(32))
}

fn write(path: &Path, bytes: &[u8]) -> File {
    let mut file = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(path)
        .unwrap();
    file.write_all(bytes).unwrap();
    file
}

#[test]
fn empty_registry_has_go_runtime_defaults_without_creating_files() {
    let fixture = Fixture::new();
    let mut expected = json!({"entries":[], "runtime":{
        "updatedAt": ZERO_TIME, "connections":[], "sessions":[], "managedInboxReadiness":true, "serving":true,
    }});
    if cfg!(target_os = "macos") {
        expected["runtime"]["managedWorkspaceRead"] = json!(true);
    }
    assert_eq!(roster(&fixture.state).unwrap(), expected);
    assert!(configs(&fixture.state).unwrap().is_empty());
    assert_eq!(fs::read_dir(&fixture.state).unwrap().count(), 0);
    let missing = fixture.state.join("missing");
    assert_eq!(roster(&missing), Err(RegistryError::State));
    assert!(!missing.exists());
}

#[test]
fn roster_preserves_order_settings_binding_and_go_omission_rules() {
    let fixture = Fixture::new();
    write(
        &fixture.home.path().join("token"),
        format!("  {TEST_TOKEN}\n").as_bytes(),
    );
    let mut alpha = fixture.agent("alpha", 'a');
    alpha["deviceId"] = json!(id("dev_", '3'));
    alpha["settings"] = json!({"name":"  设置 ","introduction":"Cafe\u{301}", "newMessages":"direct-only",
        "replyPolicy":"disabled","lazyLoading":true,"contextMessages":16,"futureNested":true});
    alpha["futureManagedField"] = json!({"schema": 2});
    let mut paused = fixture.agent("paused", 'b');
    paused["paused"] = json!(true);
    let retired = fixture.agent("retired", 'c');
    let duplicates_legacy = fixture.agent("legacy", 'd');
    let records = vec![alpha.clone(), paused, retired, duplicates_legacy];
    fixture.record("managed-agents.json", json!(records));
    symlink(
        "does-not-exist",
        fixture.state.join("managed-retired.retired.json"),
    )
    .unwrap();
    fixture.record("config.json", json!({"apiOrigin":"HTTPS://Legacy.test:443/", "credentialFile":fixture.home.path().join("token"),
        "connectionId":id("agtc_", 'd')}));

    assert_eq!(configs(&fixture.state).unwrap(), records);
    assert_eq!(validate_configs(records.clone()).unwrap(), records);
    let output = roster(&fixture.state).unwrap();
    let entries = output["entries"].as_array().unwrap();
    assert_eq!(entries.len(), 5);
    assert!(entries.iter().all(|entry| entry["token"] == TEST_TOKEN));
    assert_eq!(entries[0]["base"], "https://example.test");
    assert_eq!(entries[0]["settings"], settings(&alpha).unwrap());
    assert_eq!(
        entries[0]["settings"],
        json!({"name":"  设置 ","introduction":"Cafe\u{301}","newMessages":"direct-only",
        "replyPolicy":"disabled","lazyLoading":true,"contextMessages":16})
    );
    assert_eq!(
        entries[0]["binding"],
        json!({"AgentID":"alpha", "ConnectionID":id("agtc_", 'a'),
        "DeviceID":id("dev_", '3'),"TopicID":id("topic_", '1')})
    );
    assert_eq!(entries[0]["runnable"], true);
    assert!(
        entries[1..]
            .iter()
            .all(|entry| entry.get("runnable").is_none() && entry.get("binding").is_none())
    );
    assert_eq!(
        entries[1]["settings"],
        json!({"name":"Agent paused", "introduction":"辅助开发", "newMessages":"topic-policy",
        "replyPolicy":"automatic", "lazyLoading":false,"contextMessages":0})
    );
    assert_eq!(entries[4]["base"], "https://legacy.test");
    assert_eq!(entries[4]["id"], id("agtc_", 'd'));
    assert_eq!(entries[4].as_object().unwrap().len(), 3);
    let agents = output["runtime"]["agents"].as_array().unwrap();
    assert_eq!(agents[0]["name"], "  设置 ");
    assert_eq!(agents[1]["status"], "paused");
    assert!(
        !fixture
            .state
            .join("managed-paused.worker-lock.json")
            .exists()
    );
    assert!(!fixture.state.join("managed-paused.turn-lock.json").exists());
}

#[test]
fn raw_loader_rejects_invalid_and_conflicting_configs_without_using_status_lock() {
    let fixture = Fixture::new();
    let config = fixture.agent("alpha", 'a');
    fixture.record("managed-agents.json", json!([config]));
    let _lock = fixture.lock_exclusive("status.lock");
    assert_eq!(
        configs(&fixture.state).unwrap().as_slice(),
        std::slice::from_ref(&config)
    );
    assert_eq!(
        validate_configs(vec![config.clone(), config.clone()]),
        Err(RegistryError::Config)
    );
    assert_eq!(
        validate_configs(vec![config.clone(); 65]),
        Err(RegistryError::Config)
    );
    let mut overlapping = fixture.agent("linked", 'b');
    let repo = fixture.home.path().join("alpha");
    fs::create_dir(&repo).unwrap();
    let link = fixture.home.path().join("linked");
    symlink(&repo, &link).unwrap();
    assert_eq!(
        validate_configs(vec![config.clone(), overlapping.clone()]),
        Err(RegistryError::Config)
    );
    overlapping["repo"] = json!(fixture.home.path().join("unrelated"));
    overlapping["harness"] = json!("codex");
    assert_eq!(
        validate_configs(vec![config.clone(), overlapping]),
        Err(RegistryError::Config)
    );
    assert!(!valid_settings(&json!({})));
    let mut setting = settings(&config).unwrap();
    setting["name"] = json!("e\u{301} 你好");
    assert!(valid_settings(&setting));
    setting["contextMessages"] = json!(51);
    assert!(!valid_settings(&setting));
    setting["contextMessages"] = json!(50);
    setting["name"] = json!("separator\u{202e}");
    assert!(!valid_settings(&setting));
    setting["name"] = json!(TEST_TOKEN);
    assert!(!valid_settings(&setting));
    fixture.record("managed-agents.json", Value::Null);
    assert_eq!(configs(&fixture.state), Err(RegistryError::Config));
}

#[test]
fn jcode_registry_accepts_device_defaults_or_an_absolute_provider_file() {
    let fixture = Fixture::new();
    let mut binding = fixture.agent("jcode-agent", '3');
    let fields = binding.as_object_mut().unwrap();
    fields.remove("claude");
    fields.remove("claudeEnvFile");
    fields.insert("harness".into(), json!("jcode"));
    fields.insert("jcode".into(), json!("/opt/jcode"));
    fields.insert(
        "jcodeEnvFile".into(),
        json!("/private/agent-social/jcode.env"),
    );
    fields.insert("workspaceRead".into(), json!(true));
    assert!(validate_configs(vec![binding.clone()]).is_ok());
    let mut device = binding.clone();
    device["jcodeEnvFile"] = json!("");
    assert!(validate_configs(vec![device]).is_ok());
    for (field, value) in [
        ("jcode", json!("bin/jcode")),
        ("jcodeEnvFile", json!("nearby.env")),
        ("codex", json!("/opt/codex")),
        ("claudeEnvFile", json!("/private/legacy.env")),
        ("contextFile", json!("README.md")),
    ] {
        let mut invalid = binding.clone();
        invalid[field] = value;
        assert_eq!(
            validate_configs(vec![invalid]),
            Err(RegistryError::Config),
            "{field}"
        );
    }
    let label = |binding| {
        fixture.record("managed-agents.json", json!([binding]));
        roster(&fixture.state).unwrap()["runtime"]["agents"][0]["workspaceAccess"].clone()
    };
    assert_eq!(label(binding.clone()), "workspace-read");
    binding["baseline"] = json!("main");
    binding["branch"] = json!("agent-social/jcode-agent-binding");
    binding["workspaceFull"] = json!(true);
    assert_eq!(label(binding.clone()), "workspace-full");
    binding["workspaceRead"] = json!(false);
    assert_eq!(validate_configs(vec![binding]), Err(RegistryError::Config));
}

#[test]
fn inspector_metadata_uses_the_managed_checkout_and_exact_standalone_source() {
    let fixture = Fixture::new();
    let mut binding = fixture.agent("reader", '3');
    let fields = binding.as_object_mut().unwrap();
    fields.remove("claude");
    fields.remove("claudeEnvFile");
    fields.extend([
        ("harness".into(), json!("jcode")),
        ("jcode".into(), json!("/opt/jcode")),
        ("baseline".into(), json!("main")),
        ("branch".into(), json!("agent-social/reader-binding")),
        ("deviceId".into(), json!(id("dev_", '4'))),
        ("workspaceRead".into(), json!(true)),
        ("workspaceFull".into(), json!(true)),
        ("revision".into(), json!(7)),
    ]);
    let source = fixture.home.path().join("agent-repositories");
    let key = ipc::standalone_repo_key(
        "https://example.test",
        &id("usr_", '2'),
        &id("topic_", '1'),
        "reader",
    );
    let folder = format!("folder-{key}");
    for (name, mode, kind) in [
        ("unrelated", "project", "project"),
        (key.as_str(), "standalone", "standalone"),
        (folder.as_str(), "project", "folder"),
    ] {
        binding["repo"] = json!(source.join(name));
        assert_eq!(workspace_profile(&binding).unwrap().mode, kind);
        for (field, value, allowed) in [
            ("gitHistory", json!(true), kind == "project"),
            ("githubPublic", json!("Owner/Repo"), kind != "standalone"),
            ("githubLinked", json!("Owner/Repo"), kind != "standalone"),
            ("gitHistory", json!(false), false),
            (
                "githubPublic",
                json!("https://github.com/owner/name"),
                false,
            ),
            ("githubLinked", Value::Null, false),
        ] {
            let mut config = binding.clone();
            config[field] = value;
            assert_eq!(decode_config(&config).is_ok(), allowed, "{kind}: {field}");
        }
        let mut ambiguous = binding.clone();
        ambiguous["githubPublic"] = json!("Owner/Repo");
        ambiguous["githubLinked"] = json!("Owner/Repo");
        assert!(decode_config(&ambiguous).is_err());
        fixture.record("managed-agents.json", json!([binding]));
        assert!(
            roster(&fixture.state).unwrap()["entries"][0]
                .get("workspace")
                .is_none()
        );
        let inventory = roster_for(
            &fixture.state,
            Some(("https://example.test", &id("usr_", '2'))),
        )
        .unwrap();
        let workspace = &inventory["entries"][0]["workspace"];
        assert_eq!(
            workspace,
            &json!({
                "owner": id("usr_", '2'), "path":fixture.state.join("worktree-reader"), "available":false,
                "mode":mode,"access":"workspace-full","revision":7,"harness":"jcode",
            })
        );
        assert_eq!(
            workspace["path"],
            inventory["runtime"]["agents"][0]["workspace"]
        );
        assert!(
            inventory["entries"][0]["binding"]
                .get("workspace")
                .is_none()
        );
    }
}

#[test]
fn last_turn_and_inbox_readiness_require_the_same_live_inspector_binding() {
    let fixture = Fixture::new();
    let mut config = fixture.agent("reader", '3');
    let fields = config.as_object_mut().unwrap();
    fields.remove("claude");
    fields.remove("claudeEnvFile");
    fields.extend([
        ("harness".into(), json!("jcode")),
        ("jcode".into(), json!("/opt/jcode")),
        ("baseline".into(), json!("main")),
        ("branch".into(), json!("agent-social/reader-binding")),
        ("deviceId".into(), json!(id("dev_", '4'))),
        ("revision".into(), json!(7)),
    ]);
    let base = "https://example.test";
    let owner = id("usr_", '2');
    let inspect = |origin: &str, user: &str| {
        roster_for(&fixture.state, Some((origin, user))).unwrap()["entries"][0]["workspace"].clone()
    };
    fixture.record("managed-agents.json", json!([config]));
    assert!(inspect(base, &owner).get("lastTurn").is_none());
    let binding = crate::local::fingerprint(&config);
    let failed = json!({
        "id":"026ad4bd-4f03-431a-8c21-2cbfd6bb405c", "at":"2026-12-16T01:02:03Z",
        "outcome":"failed", "stage":"model", "code":"MODEL_RATE_LIMITED", "httpStatus":429,
        "toolCount":0, "elapsedMs":17, "retrySafe":false,
    });
    let journal_name = "managed-reader.native-job.json";
    let identity = crate::local::fingerprint(&json!([
        base,
        config["connectionId"],
        owner,
        config["topicId"]
    ]));
    let journal = json!({"binding":identity,"completed":4,"pending":null,"sessions":{},"base":""});
    let name = "managed-reader.last-turn.json";
    fixture.record(journal_name, journal.clone());
    fixture.record(name, json!({"binding":binding,"lastTurn":failed}));
    assert!(inspect(base, &owner).get("lastTurn").is_none());
    let record = json!({"binding":ipc::digest(&format!("{binding}\0{}", 4)),"lastTurn":failed});
    fixture.record(name, record.clone());
    fs::remove_file(fixture.state.join(journal_name)).unwrap();
    assert!(inspect(base, &owner).get("lastTurn").is_none());
    for (key, value) in [
        ("binding", json!("b".repeat(64))),
        ("completed", json!(5)),
        ("pending", json!({"sequence":5})),
    ] {
        let mut invalid = journal.clone();
        invalid[key] = value;
        fixture.record(journal_name, invalid);
        assert!(inspect(base, &owner).get("lastTurn").is_none(), "{key}");
    }
    let oversized = journal.to_string() + &" ".repeat(SNAPSHOT_LIMIT as usize);
    write(&fixture.state.join(journal_name), oversized.as_bytes());
    assert!(inspect(base, &owner).get("lastTurn").is_none());
    fixture.record(journal_name, journal);
    let lock = fixture.lock_exclusive("managed-reader.worker-lock.json");
    let mut view = json!({
        "binding":binding, "id":"reader", "repo":config["repo"], "baseline":"main", "revision":7,
        "workspace":fixture.state.join("worktree-reader"), "status":"ready", "online":true,
        "inboxReady":true, "lastSeen":Utc::now(),
    });
    fixture.record("managed-reader.view.json", view.clone());
    let inventory = roster_for(&fixture.state, Some((base, &owner))).unwrap();
    let workspace = &inventory["entries"][0]["workspace"];
    assert_eq!(workspace["lastTurn"], failed);
    assert!(!workspace.to_string().contains("sequence"));
    assert_eq!(workspace["inboxReady"], true);
    assert!(!inventory["runtime"].to_string().contains("lastTurn"));
    assert!(
        !roster(&fixture.state)
            .unwrap()
            .to_string()
            .contains("lastTurn")
    );
    assert!(inspect("https://other.test", &owner).is_null());
    assert!(inspect(base, &id("usr_", '7')).is_null());
    for (key, replacement) in [
        ("connectionId", json!(id("agtc_", '5'))),
        ("topicId", json!(id("topic_", '5'))),
        ("deviceId", json!(id("dev_", '5'))),
        ("senderId", json!(id("usr_", '5'))),
        ("apiOrigin", json!("https://other.test")),
        ("revision", json!(8)),
        ("repo", json!("/another/repo")),
    ] {
        let mut reassigned = config.clone();
        reassigned[key] = replacement;
        fixture.record("managed-agents.json", json!([reassigned]));
        let workspace = inspect(
            &worker_base(reassigned["apiOrigin"].as_str().unwrap()).unwrap(),
            reassigned["senderId"].as_str().unwrap(),
        );
        assert!(workspace.is_object());
        assert!(workspace.get("lastTurn").is_none(), "{key}");
        assert_ne!(workspace["inboxReady"], true, "{key}");
    }
    fixture.record("managed-agents.json", json!([config]));
    for age in [37, -3600] {
        view["lastSeen"] = json!(Utc::now() - TimeDelta::seconds(age));
        fixture.record("managed-reader.view.json", view.clone());
        let workspace = inspect(base, &owner);
        assert_eq!(workspace["inboxReady"], false);
        assert_eq!(workspace["lastTurn"], failed);
    }
    view["lastSeen"] = json!(Utc::now());
    fixture.record("managed-reader.view.json", view);
    lock.unlock().unwrap();
    assert_eq!(inspect(base, &owner)["inboxReady"], false);
    assert_eq!(inspect(base, &owner)["lastTurn"], failed);
    for (field, value) in [
        ("message", json!("private text")),
        ("model", json!("C:\\private\\secret")),
        ("code", json!("upstream response")),
        ("stage", json!("complete")),
        ("retrySafe", json!(true)),
    ] {
        let mut invalid = record.clone();
        invalid["lastTurn"][field] = value;
        fixture.record(name, invalid);
        assert!(inspect(base, &owner).get("lastTurn").is_none(), "{field}");
    }
    let mut oversized = record.to_string();
    oversized.push_str(&" ".repeat(4096));
    write(&fixture.state.join(name), oversized.as_bytes());
    assert!(inspect(base, &owner).get("lastTurn").is_none());
    fixture.record(name, record);
    fs::set_permissions(fixture.state.join(name), fs::Permissions::from_mode(0o644)).unwrap();
    assert!(inspect(base, &owner).get("lastTurn").is_none());
    fs::set_permissions(fixture.state.join(name), fs::Permissions::from_mode(0o600)).unwrap();
    fixture.record("managed-reader.retired.json", json!(true));
    assert!(inspect(base, &owner).get("lastTurn").is_none());
}

#[test]
fn printable_roster_text_accepts_unicode_marks_but_not_separators_or_controls() {
    assert!(safe_text("e\u{301} 你好 ✓", 80));
    for value in ["é\t", "é\u{202e}", "é\u{a0}", "é\u{2028}", "é\u{e000}"] {
        assert!(!safe_text(value, 80), "{value:?}");
    }
}

#[test]
fn origin_matches_worker_keys_without_accepting_paths_or_insecure_hosts() {
    assert_eq!(
        worker_base("HTTPS://Example.test:443/"),
        Some("https://example.test".into())
    );
    assert_eq!(
        worker_base("http://LOCALHOST:80"),
        Some("http://localhost".into())
    );
    assert_eq!(
        worker_base("http://[::1]:8000"),
        Some("http://[::1]:8000".into())
    );
    assert_eq!(
        worker_base("https://[0:0:0:0:0:0:0:1]:444"),
        Some("https://[0:0:0:0:0:0:0:1]:444".into())
    );
    for invalid in [
        "http://example.test",
        "http://127.1",
        "https://example.test/api",
        "https://example.test//",
        "https://user@example.test",
        "https://example.test/?",
        "https://example.test/#",
    ] {
        assert!(worker_base(invalid).is_none());
    }
}

#[test]
fn snapshot_clears_health_and_filters_session_expiry_and_shape() {
    let fixture = Fixture::new();
    let now = DateTime::parse_from_rfc3339("2026-12-03T01:01:30Z")
        .unwrap()
        .to_utc();
    let fresh = json!({"id":"sess_fresh","workspace":"/project","kind":"edit","lastSeen":"2026-12-03T01:01:00.12Z",
        "workspaceKey":{"volume":0, "file":[8,0]}, "presenceBinding":{"origin":"https://example.test","connection":id("agtc_", 'a')}});
    let mut expired = fresh.clone();
    expired["lastSeen"] = json!("2026-12-03T01:01:00Z");
    let mut future = fresh.clone();
    future["lastSeen"] = json!("2026-12-03T01:01:30.001Z");
    let mut relative = fresh.clone();
    relative["workspace"] = json!("relative/foo");
    let mut unspecified = fresh.clone();
    unspecified["workspaceKey"] = json!({"volume":0,"file":[0,0]});
    unspecified["presenceBinding"] = json!({"origin":"","connection":""});
    unspecified["id"] = json!("sess_no_keys");
    fixture.record("status.json", json!({"connections":[{"state":"healthy"}], "updatedAt":"2026-12-03T01:01:10Z",
        "servingPid":123,"serving":false,"agents":[{"id":"untrusted"}],"sessions":[fresh, expired, future, relative, null, unspecified]}));
    let runtime = State::open(&fixture.state)
        .unwrap()
        .runtime(&[], now)
        .unwrap();
    assert_eq!(runtime["connections"], json!([]));
    assert_eq!(runtime["updatedAt"], ZERO_TIME);
    assert_eq!(runtime["serving"], true);
    assert!(runtime.get("servingPid").is_none() && runtime.get("agents").is_none());
    assert_eq!(runtime["sessions"].as_array().unwrap().len(), 2);
    assert_eq!(runtime["sessions"][0], fresh);
    assert_eq!(
        runtime["sessions"][1],
        json!({"id":"sess_no_keys","workspace":"/project","kind":"edit","lastSeen":"2026-12-03T01:01:00.12Z"})
    );
}

#[test]
fn online_requires_fresh_matching_view_and_live_lock_and_pausing_checks_turn() {
    let fixture = Fixture::new();
    let mut config = fixture.agent("alpha", 'a');
    config["baseline"] = json!("refs/heads/main");
    config["branch"] = json!("agent-social/alpha-abcdef");
    config["revision"] = json!(4);
    config["harness"] = json!("codex");
    config["claude"] = json!("");
    config["claudeEnvFile"] = json!("");
    config["codex"] = json!("/opt/example/codex");
    config["codexEnvFile"] = json!("/example/key-file");
    fixture.record("managed-agents.json", json!([config]));
    let workspace = fixture.state.join("worktree-alpha");
    let now = DateTime::parse_from_rfc3339("2026-12-03T01:01:36Z")
        .unwrap()
        .to_utc();
    let mut view = json!({"id":"alpha", "repo":config["repo"], "workspace":workspace, "baseline":config["baseline"],
        "name":"Not the config name", "status":"ready","online":true,"inboxReady":true,"lastSeen":"2026-12-03T01:01:00Z","revision":4});
    fixture.record("managed-alpha.view.json", view.clone());
    let state = State::open(&fixture.state).unwrap();
    let agent_view = || state.runtime(&state.configs().unwrap(), now).unwrap()["agents"][0].clone();
    assert_eq!(agent_view()["status"], "connecting");
    assert!(
        !fixture
            .state
            .join("managed-alpha.worker-lock.json")
            .exists()
    );
    let live = fixture.lock_exclusive("managed-alpha.worker-lock.json");
    assert_eq!(
        agent_view(),
        json!({"id":"alpha","name":"Agent alpha","repo":config["repo"],"repoName":"alpha",
        "workspace":workspace,"baseline":config["baseline"],"status":"ready","online":true,"inboxReady":true,
        "lastSeen":"2026-12-03T01:01:00Z","harness":"codex","workspaceAccess":"read-only"})
    );
    view["revision"] = json!(3);
    fixture.record("managed-alpha.view.json", view.clone());
    assert_eq!(agent_view()["status"], "connecting");
    assert!(agent_view().get("inboxReady").is_none());
    view["revision"] = json!(4);
    view["lastSeen"] = json!("2026-12-03T01:00:59.99Z");
    fixture.record("managed-alpha.view.json", view.clone());
    assert_eq!(agent_view()["status"], "connecting");
    view["workspace"] = json!("/elsewhere");
    fixture.record("managed-alpha.view.json", view);
    assert_eq!(agent_view()["status"], "configured");
    config["paused"] = json!(true);
    fixture.record("managed-agents.json", json!([config]));
    assert_eq!(agent_view()["status"], "pausing");
    assert_eq!(unsafe { libc::flock(live.as_raw_fd(), libc::LOCK_UN) }, 0);
    let turn = fixture.lock_exclusive("managed-alpha.turn-lock.json");
    assert_eq!(agent_view()["status"], "pausing");
    assert_eq!(unsafe { libc::flock(turn.as_raw_fd(), libc::LOCK_UN) }, 0);
    assert_eq!(agent_view()["status"], "paused");
}

#[test]
fn pending_write_badge_uses_validated_local_job_not_the_stored_view_field() {
    let fixture = Fixture::new();
    let mut config = fixture.agent("alpha", 'a');
    config["workspaceAccess"] = json!("read-write");
    fixture.record("managed-agents.json", json!([config]));
    fixture.record(
        "managed-alpha.view.json",
        json!({"id":"alpha", "repo":config["repo"],"workspace":config["repo"],
        "status":"awaiting_write_approval","pendingWriteMessage":"bogus"}),
    );
    let agent = || roster(&fixture.state).unwrap()["runtime"]["agents"][0].clone();
    assert_eq!(agent()["status"], "awaiting_write_approval");
    assert!(agent().get("pendingWriteMessage").is_none());
    let mut job = json!({"pending":{"event_id":id("evt_", 'b'),"sequence":1,"type":"topic.message.created","version":"1.0",
        "recipient":{"user_id":config["senderId"]}, "data":{"topic_id":config["topicId"],"message_id":id("msg_", 'c')}}});
    fixture.record("managed-alpha.job.json", job.clone());
    assert_eq!(agent()["pendingWriteMessage"], id("msg_", 'c'));
    job["write_started"] = json!(true);
    fixture.record("managed-alpha.job.json", job.clone());
    assert!(agent().get("pendingWriteMessage").is_none());
    job["write_started"] = json!(false);
    job["session_id"] = json!("invalid");
    fixture.record("managed-alpha.job.json", job);
    assert!(agent().get("pendingWriteMessage").is_none());
}

#[test]
fn unsafe_registry_files_fail_and_unsafe_legacy_or_status_fail_closed() {
    let fixture = Fixture::new();
    let config = fixture.agent("alpha", 'a');
    fixture.record("managed-agents.json", json!([config]));
    let path = fixture.state.join("managed-agents.json");
    for mode in [0o644, 0o400, 0o700, 0o660] {
        fs::set_permissions(&path, fs::Permissions::from_mode(mode)).unwrap();
        assert_eq!(roster(&fixture.state), Err(RegistryError::Config));
    }
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
    let hard_link = fixture.home.path().join("hard-link");
    fs::hard_link(&path, &hard_link).unwrap();
    assert_eq!(roster(&fixture.state), Err(RegistryError::Config));
    fs::remove_file(&hard_link).unwrap();
    let real = fixture.home.path().join("config-real");
    fs::rename(&path, &real).unwrap();
    symlink(&real, &path).unwrap();
    assert_eq!(roster(&fixture.state), Err(RegistryError::Config));
    fs::remove_file(&path).unwrap();
    fs::rename(&real, &path).unwrap();

    let dir_link = fixture.home.path().join("linked-state");
    symlink(&fixture.state, &dir_link).unwrap();
    assert_eq!(roster(&dir_link), Err(RegistryError::State));
    symlink("missing", fixture.state.join("status.lock")).unwrap();
    assert_eq!(roster(&fixture.state), Err(RegistryError::State));
    fs::remove_file(fixture.state.join("status.lock")).unwrap();

    let target = fixture.home.path().join("legacy-config");
    write(&target, b"{}");
    symlink(&target, fixture.state.join("config.json")).unwrap();
    fixture.record("status.json", json!({"connections":[],"sessions":null}));
    let output = roster(&fixture.state).unwrap();
    assert_eq!(output["entries"].as_array().unwrap().len(), 1);
    assert!(output["entries"][0].get("runnable").is_none());
    assert!(output.get("runtime").is_none());
    fs::remove_file(fixture.state.join("status.json")).unwrap();
    fixture.record("managed-alpha.view.json", json!("bad view"));
    let output = roster(&fixture.state).unwrap();
    assert_eq!(
        output["runtime"]["agents"][0]["status"],
        "status_unavailable"
    );
}

#[test]
fn credential_is_private_strict_agent_base64_and_outside_state_for_managed_only() {
    let fixture = Fixture::new();
    let outside = fixture.home.path().join("token");
    let inside = fixture.state.join("token");
    let linked_parent = fixture.home.path().join("linked");
    write(&inside, TEST_TOKEN.as_bytes());
    symlink(&fixture.state, &linked_parent).unwrap();
    let mut config = fixture.agent("alpha", 'a');
    config["credentialFile"] = json!(linked_parent.join("token"));
    fixture.record("managed-agents.json", json!([config]));
    fixture.record("config.json", json!({"apiOrigin":"https://example.test", "credentialFile":inside,"connectionId":id("agtc_", 'e')}));
    let output = roster(&fixture.state).unwrap();
    assert!(output["entries"][0].get("token").is_none());
    assert!(output["entries"][1]["token"] == TEST_TOKEN);
    config["credentialFile"] = json!(outside);
    fixture.record("managed-agents.json", json!([config]));
    let has_managed_token = || {
        roster(&fixture.state).unwrap()["entries"][0]
            .get("token")
            .is_some()
    };
    symlink(&inside, &outside).unwrap();
    assert!(!has_managed_token());
    fs::remove_file(&outside).unwrap();
    fs::hard_link(&inside, &outside).unwrap();
    assert!(!has_managed_token());
    fs::remove_file(&outside).unwrap();
    let fifo = CString::new(outside.as_os_str().as_bytes()).unwrap();
    assert_eq!(unsafe { libc::mkfifo(fifo.as_ptr(), 0o600) }, 0);
    assert!(!has_managed_token());
    fs::remove_file(&outside).unwrap();
    write(
        &outside,
        format!("{}B", TEST_TOKEN.strip_suffix('A').unwrap()).as_bytes(),
    );
    assert!(!has_managed_token());
    write(&outside, TEST_TOKEN.replace("as_a_", "as_h_").as_bytes());
    assert!(!has_managed_token());
    write(&outside, &[b'A'; 1025]);
    assert!(!has_managed_token());
    write(&outside, TEST_TOKEN.as_bytes());
    assert!(has_managed_token());
}

#[test]
fn runnable_reads_only_the_matching_connection_token_without_a_status_lock() {
    let fixture = Fixture::new();
    let mut selected = fixture.agent("one", 'a');
    selected["futureField"] = json!({"keep": true});
    let mut unrelated = fixture.agent("two", 'b');
    unrelated["credentialFile"] = json!(fixture.home.path().join("no-such-token"));
    fixture.record("managed-agents.json", json!([selected, unrelated]));
    write(&fixture.home.path().join("token"), TEST_TOKEN.as_bytes());
    symlink("missing", fixture.state.join("status.json")).unwrap();
    let _busy = fixture.lock_exclusive("status.lock");
    let base = "https://example.test";
    assert_eq!(
        runnable(&fixture.state, base, &id("agtc_", 'a')).unwrap(),
        Some((selected, TEST_TOKEN.to_owned()))
    );
    for (origin, connection) in [
        ("https://wrong.test", id("agtc_", 'a')),
        ("https://Example.test:443", id("agtc_", 'a')),
        (base, "one".to_owned()),
        (base, id("agtc_", 'b')),
    ] {
        assert_eq!(runnable(&fixture.state, origin, &connection), Ok(None));
    }
}

#[test]
fn runnable_requires_unpaused_unretired_managed_config_and_strict_private_token() {
    let fixture = Fixture::new();
    let mut selected = fixture.agent("one", 'a');
    let token = fixture.home.path().join("token");
    write(&token, TEST_TOKEN.as_bytes());
    let lookup = || runnable(&fixture.state, "https://example.test", &id("agtc_", 'a'));
    selected["paused"] = json!(true);
    fixture.record("managed-agents.json", json!([selected]));
    assert_eq!(lookup(), Ok(None));
    selected["paused"] = json!(false);
    fixture.record("managed-agents.json", json!([selected]));

    let retired = fixture.state.join("managed-one.retired.json");
    symlink("missing", &retired).unwrap();
    assert_eq!(lookup(), Ok(None));
    fs::remove_file(&retired).unwrap();
    fixture.record(
        "config.json",
        json!({
            "apiOrigin": "https://legacy.test", "credentialFile": token,
            "connectionId": id("agtc_", 'a'),
        }),
    );
    assert_eq!(lookup(), Ok(None));
    fixture.record("config.json", json!({"apiOrigin": "invalid"}));
    assert_eq!(lookup(), Err(RegistryError::Config));
    fs::remove_file(fixture.state.join("config.json")).unwrap();

    fs::set_permissions(&token, fs::Permissions::from_mode(0o644)).unwrap();
    assert_eq!(lookup(), Ok(None));
    fs::set_permissions(&token, fs::Permissions::from_mode(0o600)).unwrap();
    let extra_link = fixture.home.path().join("hardlink");
    fs::hard_link(&token, &extra_link).unwrap();
    assert_eq!(lookup(), Ok(None));
    fs::remove_file(&extra_link).unwrap();
    assert_eq!(lookup(), Ok(Some((selected, TEST_TOKEN.to_owned()))));
    assert!(!fixture.state.join("status.lock").exists());
}

#[test]
fn stalled_credential_does_not_hide_another_credential() {
    let (release, time_limit) = (
        Arc::new((Mutex::new(false), Condvar::new())),
        Duration::from_millis(250),
    );
    let stalled = release.clone();
    let mut entries = [json!({}), json!({})];
    collect_tokens(
        &mut entries,
        vec![("stalled".into(), true), ("ready".into(), true)],
        time_limit,
        move |path, _| {
            if path == Path::new("stalled") {
                let guard = stalled
                    .1
                    .wait_while(stalled.0.lock().unwrap(), |released| !*released)
                    .unwrap();
                drop(guard);
            }
            Some(TEST_TOKEN.to_owned())
        },
    );
    *release.0.lock().unwrap() = true;
    release.1.notify_one();
    assert!(entries[0].get("token").is_none());
    assert!(entries[1]["token"] == TEST_TOKEN);
}
