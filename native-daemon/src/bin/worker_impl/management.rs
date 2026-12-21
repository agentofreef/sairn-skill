use super::{project::Binding, registry, state::State, worker_worktree};
use agent_social_runtime::EnrollmentRejection;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Deserializer};
use serde_json::{Value, json};
use std::{
    ffi::CString,
    io::ErrorKind,
    path::Path,
    thread,
    time::{Duration, Instant},
};

pub(crate) const BODY_LIMIT: usize = 16 << 10;
const WRITER_WAIT: Duration = Duration::from_secs(2);
const STOP_WAIT: Duration = Duration::from_secs(10);

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum SetError {
    State,
    Unconfirmed(agent_social_local_ipc::RegistrationCause),
    Registration(
        agent_social_local_ipc::RegistrationResponse,
        Option<agent_social_runtime::EnrollmentRejection>,
    ),
    Invalid,
    Enrollment(agent_social_runtime::EnrollmentRejection),
    Missing,
    Changed,
    SessionExpired,
    JcodeModelSettingsRequired,
    InvalidJcodeEnvFile,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Update {
    name: String,
    introduction: String,
    new_messages: String,
    reply_policy: String,
    lazy_loading: bool,
    context_messages: i64,
    #[serde(default, deserialize_with = "non_null_expected")]
    expected: Option<Value>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Expected {
    name: String,
    introduction: String,
    new_messages: String,
    reply_policy: String,
    lazy_loading: bool,
    context_messages: i64,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct AccessTarget {
    id: String,
    connection_id: String,
    expected_revision: u64,
    #[serde(default, deserialize_with = "agent_social_runtime::explicit_grant")]
    git_history: bool,
    #[serde(default, deserialize_with = "agent_social_runtime::non_null")]
    github_public: Option<String>,
    #[serde(default, deserialize_with = "agent_social_runtime::non_null")]
    github_linked: Option<String>,
}

fn non_null_expected<'de, D: Deserializer<'de>>(decoder: D) -> Result<Option<Value>, D::Error> {
    let fields = Expected::deserialize(decoder)?;
    Ok(Some(json!({
        "name": fields.name.trim(),
        "introduction": fields.introduction.trim(),
        "newMessages": fields.new_messages,
        "replyPolicy": fields.reply_policy,
        "lazyLoading": fields.lazy_loading,
        "contextMessages": fields.context_messages,
    })))
}

fn normalized(mut settings: Value) -> Result<Value, SetError> {
    for field in ["name", "introduction"] {
        let value = settings[field].as_str().ok_or(SetError::State)?;
        settings[field] = Value::String(value.trim().to_owned());
    }
    Ok(settings)
}

fn load(state: &State) -> Result<Vec<Value>, SetError> {
    let configs = match state
        .read(c"managed-agents.json")
        .map_err(|_| SetError::State)?
    {
        None => Vec::new(),
        Some(Value::Array(configs)) => configs,
        Some(_) => return Err(SetError::State),
    };
    registry::validate_configs(configs).map_err(|_| SetError::State)
}

fn index(configs: &[Value], base: &str, connection: &str) -> Option<usize> {
    configs.iter().position(|config| {
        config["connectionId"].as_str() == Some(connection)
            && config["apiOrigin"]
                .as_str()
                .and_then(registry::worker_base)
                .as_deref()
                == Some(base)
    })
}

fn managed_file(config: &Value, suffix: &str) -> Result<CString, SetError> {
    let alias = config["id"].as_str().ok_or(SetError::State)?;
    CString::new(format!("managed-{alias}.{suffix}.json")).map_err(|_| SetError::State)
}

fn next_revision(config: &mut Value) -> Result<(), SetError> {
    let revision = config["revision"].as_u64().unwrap_or_default();
    config["revision"] = json!(revision.checked_add(1).ok_or(SetError::State)?);
    Ok(())
}

pub(crate) fn capture_project(root: &Path, directory: &Path) -> Result<Binding, SetError> {
    Binding::capture(root, directory)
        .map_err(|_| SetError::Enrollment(EnrollmentRejection::WorkspaceInvalid))
}

pub(crate) fn verify_project(
    project: &Binding,
    directory: &Path,
    configs: &[Value],
) -> Result<(), SetError> {
    if !registry::project_excludes_agents(directory, &project.root, configs)
        .map_err(|_| SetError::State)?
    {
        return Err(SetError::Enrollment(EnrollmentRejection::WorkspaceConflict));
    }
    project
        .verify(directory)
        .map_err(|_| SetError::Enrollment(EnrollmentRejection::ProjectMismatch))
}

pub(crate) fn access(
    directory: &Path,
    base: &str,
    owner: &str,
    target: &str,
    mode: &str,
    project_root: Option<&Path>,
    publish_before: DateTime<Utc>,
) -> Result<Value, SetError> {
    if !agent_social_runtime::valid_access_request(mode, project_root) {
        return Err(SetError::Invalid);
    }
    let full = mode == "workspace-full";
    let read = full || mode == "workspace-read";
    let target: AccessTarget = serde_json::from_str(target).map_err(|_| SetError::Invalid)?;
    let repository = agent_social_local_ipc::RepositoryAccess {
        git_history: target.git_history,
        github_public: target.github_public.as_deref(),
        github_linked: target.github_linked.as_deref(),
    };
    if !registry::valid_alias(&target.id, 40)
        || !repository.valid_for(mode)
        || !registry::valid_id(&target.connection_id, "agtc_")
        || !registry::valid_id(owner, "usr_")
        || registry::worker_base(base).as_deref() != Some(base)
    {
        return Err(SetError::Invalid);
    }
    let state = State::open(directory).map_err(|_| SetError::State)?;
    let _status = state
        .lock(c"status.lock", WRITER_WAIT)
        .map_err(|_| SetError::State)?;
    let mut configs = load(&state)?;
    let position = configs
        .iter()
        .position(|config| {
            config["id"] == target.id
                && config["apiOrigin"] == base
                && config["senderId"] == owner
                && config["connectionId"] == target.connection_id
        })
        .ok_or(SetError::Missing)?;
    let config = &mut configs[position];
    if state
        .read(&managed_file(config, "retired")?)
        .map_err(|_| SetError::State)?
        .is_some()
        || !config["deviceId"]
            .as_str()
            .is_some_and(|id| registry::valid_id(id, "dev_"))
    {
        return Err(SetError::Missing);
    }
    if config["revision"].as_u64().unwrap_or_default() != target.expected_revision {
        return Err(SetError::Changed);
    }
    if !matches!(config["harness"].as_str(), Some("jcode" | "codex"))
        || (cfg!(windows)
            && read
            && (!agent_social_runtime::JCODE_WORKSPACE || config["harness"] != "jcode"))
        || config["workspaceAccess"] == "read-write"
        || ((full || project_root.is_some()) && config["harness"] != "jcode")
        || ((read || project_root.is_some() && config["projectOnly"] != true)
            && config["baseline"].as_str().is_none_or(str::is_empty))
    {
        return Err(SetError::Invalid);
    }
    let _turn = state
        .lock(&managed_file(config, "turn-lock")?, Duration::ZERO)
        .map_err(|_| SetError::State)?;
    let _reply = state.reply_lock(&target.id).map_err(|_| SetError::State)?;
    if publish_before <= Utc::now() {
        return Err(SetError::SessionExpired);
    }
    let project = project_root
        .map(|root| capture_project(root, directory))
        .transpose()?;
    let repository_changed = repository.replace_in(config);
    let verify_checkout = (read && (config["workspaceRead"] != true || repository.enabled()))
        || (full && config["workspaceFull"] != true);
    let binding = json!(project);
    let direct_repo = (config["projectOnly"] == true).then(|| match &project {
        Some(project) => json!(project.root),
        None => json!(registry::unlinked_workspace(directory, &target.id)),
    });
    let changed = repository_changed
        || read != (config["workspaceRead"] == true)
        || full != (config["workspaceFull"] == true)
        || config["liveProject"] != binding
        || direct_repo
            .as_ref()
            .is_some_and(|repo| repo != &config["repo"]);
    if changed {
        next_revision(config)?;
        config["workspaceRead"] = json!(read);
        if let Some(repo) = direct_repo {
            config["repo"] = repo;
        }
        if project.is_some() {
            config["liveProject"] = binding;
        } else {
            config
                .as_object_mut()
                .ok_or(SetError::State)?
                .remove("liveProject");
        }
        if full {
            config["workspaceFull"] = json!(true);
        } else {
            config
                .as_object_mut()
                .ok_or(SetError::State)?
                .remove("workspaceFull");
        }
        configs = registry::validate_configs(configs).map_err(|_| SetError::Invalid)?;
    }
    if let Some(project) = &project {
        verify_project(project, directory, &configs)?;
    } else if verify_checkout {
        let config = &configs[position];
        let repo = Path::new(config["repo"].as_str().ok_or(SetError::State)?);
        let checkout = directory.join(format!("worktree-{}", target.id));
        let unavailable = SetError::Enrollment(EnrollmentRejection::WorktreeUnavailable);
        if worker_worktree::verify_checkout_links(repo, &checkout).is_err() {
            return Err(unavailable);
        }
        worker_worktree::verify_enrollment_checkout(
            repo,
            config["baseline"].as_str().ok_or(SetError::State)?,
            &checkout,
            config["branch"].as_str().ok_or(SetError::State)?,
            worker_worktree::EnrollmentState::Registered,
        )
        .map_err(|_| unavailable)?;
    }
    if changed {
        if !state
            .write_before(c"managed-agents.json", &configs, Some(publish_before))
            .map_err(|_| SetError::State)?
        {
            return Err(SetError::SessionExpired);
        }
    } else {
        state.sync_directory().map_err(|_| SetError::State)?;
    }
    Ok(repository.receipt(&target.id, mode))
}

pub(crate) fn set(
    state: &State,
    base: &str,
    connection_id: &str,
    body: &[u8],
) -> Result<Value, SetError> {
    if body.len() > BODY_LIMIT {
        return Err(SetError::Invalid);
    }
    let update: Update = serde_json::from_slice(body).map_err(|_| SetError::Invalid)?;
    let settings = json!({
        "name": update.name.trim(),
        "introduction": update.introduction.trim(),
        "newMessages": update.new_messages,
        "replyPolicy": update.reply_policy,
        "lazyLoading": update.lazy_loading,
        "contextMessages": update.context_messages,
    });
    if !registry::valid_settings(&settings) {
        return Err(SetError::Invalid);
    }
    let _guard = state
        .lock(c"status.lock", WRITER_WAIT)
        .map_err(|_| SetError::State)?;
    let mut configs = load(state)?;
    let index = index(&configs, base, connection_id).ok_or(SetError::Missing)?;
    let config = &mut configs[index];
    if config["harness"] == "jcode" && update.context_messages != 0 {
        return Err(SetError::Invalid);
    }
    let retired = managed_file(config, "retired")?;
    if state.read(&retired).map_err(|_| SetError::State)?.is_some() {
        return Err(SetError::State);
    }
    let current = registry::settings(config).map_err(|_| SetError::State)?;
    if let Some(expected) = update.expected
        && normalized(current.clone())? != expected
    {
        return Err(SetError::Changed);
    }
    if current != settings {
        let _reply = state
            .reply_lock(config["id"].as_str().ok_or(SetError::State)?)
            .map_err(|_| SetError::State)?;
        next_revision(config)?;
        config["settings"] = settings.clone();
        state
            .write(c"managed-agents.json", &configs)
            .map_err(|_| SetError::State)?;
    }
    Ok(settings)
}

pub(crate) fn detach(state: &State, base: &str, connection: &str) -> Result<(), SetError> {
    detach_waiting(state, base, connection, STOP_WAIT)
}

fn detach_waiting(
    state: &State,
    base: &str,
    connection: &str,
    wait: Duration,
) -> Result<(), SetError> {
    let expected = {
        let _guard = state
            .lock(c"status.lock", WRITER_WAIT)
            .map_err(|_| SetError::State)?;
        let mut configs = load(state)?;
        let Some(index) = index(&configs, base, connection) else {
            return Ok(());
        };
        let config = &mut configs[index];
        if config["paused"].as_bool() == Some(true) {
            config.clone()
        } else {
            let _reply = state
                .reply_lock(config["id"].as_str().ok_or(SetError::State)?)
                .map_err(|_| SetError::State)?;
            next_revision(config)?;
            config["paused"] = json!(true);
            let expected = config.clone();
            state
                .write(c"managed-agents.json", &configs)
                .map_err(|_| SetError::State)?;
            expected
        }
    };
    let worker_lock = managed_file(&expected, "worker-lock")?;
    let turn_lock = managed_file(&expected, "turn-lock")?;
    let retired = managed_file(&expected, "retired")?;
    let start = Instant::now();
    loop {
        {
            let remaining = wait.saturating_sub(start.elapsed());
            let _guard = state
                .lock(c"status.lock", WRITER_WAIT.min(remaining))
                .map_err(|_| SetError::State)?;
            let mut configs = load(state)?;
            let index = index(&configs, base, connection).ok_or(SetError::Changed)?;
            if configs[index] != expected {
                return Err(SetError::Changed);
            }
            match state.lock(&worker_lock, Duration::ZERO).and_then(|worker| {
                state
                    .lock(&turn_lock, Duration::ZERO)
                    .map(|turn| (worker, turn))
            }) {
                Ok(_idle) => {
                    state.write(&retired, &true).map_err(|_| SetError::State)?;
                    configs.remove(index);
                    return state
                        .write(c"managed-agents.json", &configs)
                        .map_err(|_| SetError::State);
                }
                Err(error) if error.kind() == ErrorKind::WouldBlock && start.elapsed() < wait => (),
                Err(_) => return Err(SetError::State),
            }
        }
        thread::sleep(Duration::from_millis(25));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(unix)]
    use std::fs;

    const BASE: &str = "https://social.example.invalid";
    const CONNECTION: &str = "agtc_01010101010101010101010101010101";
    const OWNER: &str = "usr_03030303030303030303030303030303";

    fn fixture(state: &State) {
        let paths = std::env::temp_dir().join("test-worker-management");
        state
            .write(
                c"managed-agents.json",
                &json!([{
                    "id": "example",
                    "name": "Example Agent",
                    "repo": paths.join("repo"),
                    "apiOrigin": BASE,
                    "connectionId": CONNECTION,
                    "topicId": "topic_02020202020202020202020202020202",
                    "senderId": OWNER,
                    "credentialFile": paths.join("example.token"),
                    "claude": paths.join("fixture-claude"),
                    "claudeEnvFile": paths.join("example.env"),
                    "revision": 4,
                    "futureMetadata": {"mustPreserve": true}
                }]),
            )
            .unwrap();
    }

    #[cfg(unix)]
    fn worktree_binding(state: &State, harness: &str) -> Value {
        fixture(state);
        let mut record = load(state).unwrap().remove(0);
        let fields = record.as_object_mut().unwrap();
        fields.remove("claude");
        fields.remove("claudeEnvFile");
        fields.extend([
            ("harness".into(), json!(harness)),
            (harness.into(), json!("/bin/fixture-harness")),
            (format!("{harness}EnvFile"), json!("/private/example.env")),
            (
                "deviceId".into(),
                json!("dev_04040404040404040404040404040404"),
            ),
            ("baseline".into(), json!("main")),
            ("branch".into(), json!("agent-social/example-binding")),
            ("workspaceRead".into(), json!(true)),
        ]);
        state
            .write(c"managed-agents.json", &json!([record]))
            .unwrap();
        record
    }

    #[cfg(unix)]
    fn access_target(revision: u64) -> Value {
        json!({"id":"example","connectionId":CONNECTION,"expectedRevision":revision})
    }

    #[cfg(unix)]
    #[test]
    fn repository_access_replaces_revisioned_grants_and_confirms_runtime_status() {
        let directory = super::super::state::private_dir();
        let state = State::open(directory.path()).unwrap();
        let mut original = worktree_binding(&state, "jcode");
        let repo = super::super::state::private_dir();
        super::super::enroll::tests::committed_repo(repo.path());
        let checkout = directory.path().join("worktree-example");
        worker_worktree::prepare(
            repo.path(),
            "main",
            &checkout,
            "agent-social/example-binding",
        )
        .unwrap();
        original["repo"] = json!(repo.path());
        state
            .write(c"managed-agents.json", &json!([original]))
            .unwrap();
        let change = |revision, mode: &str, extras: Value| {
            let mut options = access_target(revision);
            options
                .as_object_mut()
                .unwrap()
                .extend(extras.as_object().unwrap().clone());
            let request = json!({"action":"access","options":options,"mode":mode,
                "publishBefore":Utc::now() + chrono::TimeDelta::minutes(1)});
            super::super::enroll::manage(
                directory.path(),
                BASE,
                OWNER,
                &serde_json::to_vec(&request).unwrap(),
            )
        };
        let check = |revision, extras: Value| {
            let saved = load(&state).unwrap().remove(0);
            let inventory = registry::roster(directory.path()).unwrap();
            let status = &inventory["runtime"]["agents"][0];
            assert_eq!(saved["revision"], revision);
            for field in ["gitHistory", "githubPublic", "githubLinked"] {
                assert_eq!(saved.get(field), extras.get(field), "{field}");
            }
            for field in ["gitHistory", "githubPublic"] {
                assert_eq!(status.get(field), extras.get(field), "{field}");
            }
            if let Some(repository) = extras["githubLinked"].as_str() {
                assert_eq!(status["githubLinked"], true);
                assert!(!inventory["runtime"].to_string().contains(repository));
            } else {
                assert!(status.get("githubLinked").is_none());
            }
            assert_eq!(saved["futureMetadata"], original["futureMetadata"]);
        };
        let public = json!({"gitHistory":true,"githubPublic":"Owner/Kit"});
        let linked = json!({"githubLinked":"Other/Repo"});
        check(4, json!({}));
        assert_eq!(
            change(4, "workspace-read", public.clone()).unwrap(),
            json!({"id":"example","workspace_access":"workspace-read","git_history":true,"github_public":"Owner/Kit"})
        );
        assert!(change(5, "workspace-read", public.clone()).is_ok());
        assert_eq!(
            change(4, "workspace-read", linked.clone()),
            Err(SetError::Changed)
        );
        for invalid in [
            json!({"gitHistory":false}),
            json!({"gitHistory":null}),
            json!({"gitHistory":"true"}),
            json!({"githubPublic":null}),
            json!({"githubLinked":""}),
            json!({"githubPublic":"Owner/../Kit"}),
            json!({"githubPublic":"Owner/Kit","githubLinked":"Owner/Kit"}),
        ] {
            assert_eq!(change(5, "workspace-read", invalid), Err(SetError::Invalid));
        }
        assert_eq!(
            change(5, "read-only", public.clone()),
            Err(SetError::Invalid)
        );
        check(5, public.clone());
        assert_eq!(
            change(5, "workspace-full", linked.clone()).unwrap(),
            json!({"id":"example","workspace_access":"workspace-full","github_linked":"Other/Repo"})
        );
        check(6, linked);
        assert!(change(6, "workspace-full", json!({})).is_ok());
        check(7, json!({}));
        assert!(change(7, "workspace-full", public.clone()).is_ok());
        check(8, public);
        assert!(change(8, "read-only", json!({})).is_ok());
        check(9, json!({}));
    }

    #[cfg(unix)]
    #[test]
    fn repository_access_rejects_codex_legacy_and_standalone_without_writes() {
        let directory = super::super::state::private_dir();
        let state = State::open(directory.path()).unwrap();
        let codex = worktree_binding(&state, "codex");
        let mut legacy = worktree_binding(&state, "jcode");
        let mut standalone = legacy.clone();
        let key = agent_social_local_ipc::standalone_repo_key(
            BASE,
            OWNER,
            standalone["topicId"].as_str().unwrap(),
            "example",
        );
        standalone["repo"] = json!(directory.path().join("agent-repositories").join(key));
        legacy["baseline"] = json!("");
        legacy["branch"] = json!("");
        for original in [codex, standalone, legacy] {
            state
                .write(c"managed-agents.json", &json!([original]))
                .unwrap();
            for (key, value) in [
                ("gitHistory", json!(true)),
                ("githubPublic", json!("Owner/Kit")),
                ("githubLinked", json!("Owner/Kit")),
            ] {
                let mut target = access_target(4);
                target[key] = value;
                assert_eq!(
                    access(
                        directory.path(),
                        BASE,
                        OWNER,
                        &target.to_string(),
                        "workspace-read",
                        None,
                        Utc::now() + chrono::TimeDelta::minutes(1)
                    ),
                    Err(SetError::Invalid)
                );
            }
            assert_eq!(load(&state).unwrap(), [original]);
        }
    }

    #[cfg(unix)]
    #[test]
    fn access_is_explicit_reversible_and_revisioned_without_replacing_the_binding() {
        let directory = super::super::state::private_dir();
        let state = State::open(directory.path()).unwrap();
        let mut expected = worktree_binding(&state, "jcode");
        let repo = super::super::state::private_dir();
        super::super::enroll::tests::committed_repo(repo.path());
        let checkout = directory.path().join("worktree-example");
        worker_worktree::prepare(
            repo.path(),
            "main",
            &checkout,
            "agent-social/example-binding",
        )
        .unwrap();
        expected["repo"] = json!(repo.path());
        state
            .write(c"managed-agents.json", &json!([expected]))
            .unwrap();
        fs::create_dir(directory.path().join("native-sessions-example")).unwrap();
        for filename in ["worktree-example/dirty", "native-sessions-example/keep"] {
            let file = directory.path().join(filename);
            fs::write(file, b"leave unchanged").unwrap();
        }
        let change = |mode, revision| {
            let request = json!({"action":"access","options":access_target(revision),"mode":mode,
                "publishBefore":Utc::now() + chrono::TimeDelta::minutes(1)});
            super::super::enroll::manage(
                directory.path(),
                BASE,
                OWNER,
                &serde_json::to_vec(&request).unwrap(),
            )
        };
        assert_eq!(
            change("workspace-read", 4).unwrap()["workspace_access"],
            "workspace-read"
        );
        assert_eq!(load(&state).unwrap(), [expected.clone()]);

        assert_eq!(
            change("workspace-full", 4),
            Ok(json!({"id":"example","workspace_access":"workspace-full"}))
        );
        expected["workspaceFull"] = json!(true);
        expected["revision"] = json!(5);
        assert_eq!(load(&state).unwrap(), [expected.clone()]);
        assert_eq!(change("read-only", 4), Err(SetError::Changed));
        assert!(change("workspace-full", 5).is_ok());
        assert_eq!(load(&state).unwrap(), [expected.clone()]);

        let marker = checkout.join(".git");
        let original = fs::read(&marker).unwrap();
        fs::write(&marker, "gitdir: missing").unwrap();
        assert_eq!(
            change("workspace-read", 5).unwrap()["workspace_access"],
            "workspace-read"
        );
        expected.as_object_mut().unwrap().remove("workspaceFull");
        expected["revision"] = json!(6);
        assert_eq!(load(&state).unwrap(), [expected.clone()]);
        assert_eq!(
            change("workspace-full", 6),
            Err(SetError::Enrollment(
                agent_social_runtime::EnrollmentRejection::WorktreeUnavailable
            ))
        );
        assert_eq!(load(&state).unwrap(), [expected.clone()]);
        assert_eq!(
            change("read-only", 6).unwrap()["workspace_access"],
            "read-only"
        );
        expected["workspaceRead"] = json!(false);
        expected["revision"] = json!(7);
        assert_eq!(load(&state).unwrap(), [expected]);
        fs::write(&marker, original).unwrap();
        for filename in ["worktree-example/dirty", "native-sessions-example/keep"] {
            assert_eq!(
                fs::read(directory.path().join(filename)).unwrap(),
                b"leave unchanged"
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn access_refuses_foreign_stale_retired_and_busy_bindings_and_full_codex() {
        let directory = super::super::state::private_dir();
        let state = State::open(directory.path()).unwrap();
        let args = access_target(4).to_string();
        let deadline = Utc::now() + chrono::TimeDelta::minutes(1);
        let change = |base, owner, target: &str| {
            access(
                directory.path(),
                base,
                owner,
                target,
                "workspace-full",
                None,
                deadline,
            )
        };
        let original = worktree_binding(&state, "codex");
        assert_eq!(change(BASE, OWNER, &args), Err(SetError::Invalid));
        assert_eq!(load(&state).unwrap(), [original]);

        let original = worktree_binding(&state, "jcode");
        assert_eq!(
            change("https://example.invalid", OWNER, &args),
            Err(SetError::Missing)
        );
        assert_eq!(
            change(BASE, "usr_05050505050505050505050505050505", &args),
            Err(SetError::Missing)
        );
        let mut stale = access_target(4);
        stale["connectionId"] = json!("agtc_05050505050505050505050505050505");
        assert_eq!(
            change(BASE, OWNER, &stale.to_string()),
            Err(SetError::Missing)
        );
        assert_eq!(
            access(
                directory.path(),
                BASE,
                OWNER,
                &args,
                "workspace-full",
                None,
                Utc::now()
            ),
            Err(SetError::SessionExpired)
        );
        for name in [
            c"managed-example.turn-lock.json",
            c"managed-example.reply-lock.json",
        ] {
            let _busy = state.lock(name, Duration::ZERO).unwrap();
            assert_eq!(change(BASE, OWNER, &args), Err(SetError::State));
        }
        state.write(c"managed-example.retired.json", &true).unwrap();
        assert_eq!(change(BASE, OWNER, &args), Err(SetError::Missing));
        assert_eq!(load(&state).unwrap(), [original]);
    }

    #[cfg(unix)]
    #[test]
    fn live_project_revoke_scrubs_a_stale_unlinked_repo_only_once() {
        let directory = super::super::state::private_dir();
        let state = State::open(directory.path()).unwrap();
        let mut unlinked = worktree_binding(&state, "jcode");
        let stale = directory.path().with_file_name("former-project");
        let placeholder = directory
            .path()
            .canonicalize()
            .unwrap()
            .join("worktree-example");
        unlinked["projectOnly"] = json!(true);
        unlinked["workspaceRead"] = json!(false);
        unlinked["baseline"] = json!("");
        unlinked["branch"] = json!("");
        unlinked["repo"] = json!(stale);
        state
            .write(c"managed-agents.json", &json!([unlinked]))
            .unwrap();
        let report = registry::roster_for(directory.path(), Some((BASE, OWNER))).unwrap();
        assert!(!report.to_string().contains("former-project"));
        assert_eq!(
            report["entries"][0]["workspace"]["path"],
            json!(placeholder)
        );
        let revoke = |revision| {
            access(
                directory.path(),
                BASE,
                OWNER,
                &access_target(revision).to_string(),
                "read-only",
                None,
                Utc::now() + chrono::TimeDelta::minutes(1),
            )
        };
        assert_eq!(revoke(3), Err(SetError::Changed));
        assert_eq!(load(&state).unwrap()[0], unlinked);
        revoke(4).unwrap();
        revoke(5).unwrap();
        unlinked["repo"] = json!(placeholder);
        unlinked["revision"] = json!(5);
        assert_eq!(load(&state).unwrap(), [unlinked]);
        assert!(!placeholder.exists());
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn live_project_overlay_revisions_pin_identity_and_do_not_restore_old_grants() {
        let directory = super::super::state::private_dir();
        let state = State::open(directory.path()).unwrap();
        let mut original = worktree_binding(&state, "jcode");
        original["workspaceFull"] = json!(true);
        state
            .write(c"managed-agents.json", &json!([original]))
            .unwrap();
        let temp = super::super::state::private_dir();
        let project = temp.path().canonicalize().unwrap().join("project");
        fs::create_dir(&project).unwrap();
        let change = |revision, mode, root: Option<&Path>| {
            let mut target = access_target(revision);
            if root.is_some() {
                target["gitHistory"] = json!(true);
                target["githubLinked"] = json!("Owner/Live");
            }
            access(
                directory.path(),
                BASE,
                OWNER,
                &target.to_string(),
                mode,
                root,
                Utc::now() + chrono::TimeDelta::minutes(1),
            )
        };
        let grant = |revision| change(revision, "project-read", Some(&project));
        let inspect = || {
            registry::roster_for(directory.path(), Some((BASE, OWNER))).unwrap()["entries"][0]
                ["workspace"]
                .clone()
        };
        let receipt = json!({"id":"example","workspace_access":"project-read","git_history":true,"github_linked":"Owner/Live"});
        assert_eq!(grant(4).unwrap(), receipt);
        let mut expected = original;
        expected["workspaceRead"] = json!(false);
        expected["gitHistory"] = json!(true);
        expected["githubLinked"] = json!("Owner/Live");
        expected.as_object_mut().unwrap().remove("workspaceFull");
        expected["liveProject"] = json!(Binding::capture(&project, directory.path()).unwrap());
        expected["revision"] = json!(5);
        assert_eq!(load(&state).unwrap(), [expected.clone()]);
        let workspace = inspect();
        assert_eq!(workspace["mode"], "live");
        assert_eq!(workspace["access"], "project-read");
        assert_eq!(workspace["path"], json!(project));
        assert_eq!(workspace["available"], true);
        assert!(workspace.get("projectOnly").is_none());
        let other = registry::roster_for(
            directory.path(),
            Some((BASE, "usr_05050505050505050505050505050505")),
        )
        .unwrap();
        assert!(other["entries"][0].get("workspace").is_none());
        let runtime = &other["runtime"];
        assert_eq!(runtime["agents"][0]["githubLinked"], true);
        assert!(!runtime.to_string().contains("Owner/Live"));
        assert!(!runtime.to_string().contains(project.to_str().unwrap()));
        assert_eq!(change(4, "read-only", None), Err(SetError::Changed));
        assert_eq!(grant(5).unwrap(), receipt);
        assert_eq!(load(&state).unwrap(), [expected.clone()]);

        fs::rename(&project, project.with_file_name("previous")).unwrap();
        fs::create_dir(&project).unwrap();
        assert_eq!(inspect()["available"], false);
        assert_eq!(grant(5).unwrap(), receipt);
        let replacement = Binding::capture(&project, directory.path()).unwrap();
        assert_ne!(
            expected["liveProject"]["identity"],
            json!(replacement.identity)
        );
        expected["liveProject"] = json!(replacement);
        expected["revision"] = json!(6);
        assert_eq!(load(&state).unwrap(), [expected.clone()]);
        fs::remove_dir(&project).unwrap();
        assert_eq!(
            change(6, "read-only", None).unwrap()["workspace_access"],
            "read-only"
        );
        expected.as_object_mut().unwrap().remove("liveProject");
        expected.as_object_mut().unwrap().remove("gitHistory");
        expected.as_object_mut().unwrap().remove("githubLinked");
        expected["revision"] = json!(7);
        assert_eq!(load(&state).unwrap(), [expected]);
        assert!(!directory.path().join("worktree-example").exists());
        let workspace = inspect();
        assert_eq!(workspace["mode"], "project");
        assert_eq!(workspace["access"], "read-only");
        assert!(workspace.get("projectOnly").is_none());
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn live_project_access_keeps_prior_grant_on_indirect_paths_and_other_agents_secrets() {
        let directory = super::super::state::private_dir();
        let state = State::open(directory.path()).unwrap();
        let temp = super::super::state::private_dir();
        let root = temp.path().canonicalize().unwrap();
        let previous = root.join("previous");
        let project = root.join("nested/project");
        fs::create_dir(&previous).unwrap();
        fs::create_dir_all(&project).unwrap();
        std::os::unix::fs::symlink(root.join("nested"), root.join("link")).unwrap();
        let mut original = worktree_binding(&state, "jcode");
        original["workspaceRead"] = json!(false);
        original["liveProject"] = json!(Binding::capture(&previous, directory.path()).unwrap());
        let mut other = worktree_binding(&state, "codex");
        other["id"] = json!("notes");
        other["branch"] = json!("agent-social/notes-binding");
        other["connectionId"] = json!("agtc_11111111111111111111111111111111");
        let change = |path: &Path| {
            access(
                directory.path(),
                BASE,
                OWNER,
                &access_target(4).to_string(),
                "project-read",
                Some(path),
                Utc::now() + chrono::TimeDelta::minutes(1),
            )
        };
        let records = vec![original.clone(), other.clone()];
        state.write(c"managed-agents.json", &records).unwrap();
        assert_eq!(
            change(&root.join("link/project")),
            Err(SetError::Enrollment(EnrollmentRejection::WorkspaceInvalid))
        );
        assert_eq!(load(&state).unwrap(), records);
        let private = project.join("settings");
        fs::write(&private, "OPENAI_API_KEY=fixture-key").unwrap();
        let launcher = root.join("launcher");
        std::os::unix::fs::symlink(&private, &launcher).unwrap();
        for (field, path) in [
            ("credentialFile", &private),
            ("codexEnvFile", &private),
            ("codex", &launcher),
        ] {
            let mut conflict = other.clone();
            conflict[field] = json!(path);
            let records = vec![original.clone(), conflict];
            state.write(c"managed-agents.json", &records).unwrap();
            assert_eq!(
                change(&project),
                Err(SetError::Enrollment(EnrollmentRejection::WorkspaceConflict)),
                "{field}"
            );
            assert_eq!(load(&state).unwrap(), records);
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn live_project_access_rejects_unsafe_roots_and_ambiguous_configs() {
        let directory = super::super::state::private_dir();
        let state = State::open(directory.path()).unwrap();
        let temp = super::super::state::private_dir();
        let root = temp.path().canonicalize().unwrap();
        let project = root.join("project");
        fs::create_dir(&project).unwrap();
        let secret = project.join("private");
        let launcher = root.join("launcher");
        let link = root.join("link");
        fs::write(&secret, b"fixture").unwrap();
        std::os::unix::fs::symlink(&secret, &launcher).unwrap();
        std::os::unix::fs::symlink(&project, &link).unwrap();
        let request = json!({"action":"access","options":access_target(4),"mode":"project-read",
            "projectRoot":project,"publishBefore":Utc::now() + chrono::TimeDelta::minutes(1)});
        let run = |body: &Value| {
            super::super::enroll::manage(directory.path(), BASE, OWNER, body.to_string().as_bytes())
        };
        let codex = worktree_binding(&state, "codex");
        assert_eq!(run(&request), Err(SetError::Invalid));
        assert_eq!(load(&state).unwrap(), [codex]);
        let original = worktree_binding(&state, "jcode");
        for (field, value) in [
            ("projectRoot", json!(link)),
            ("projectRoot", json!(directory.path())),
            ("projectRoot", Value::Null),
            ("projectRoot", json!("relative")),
            ("mode", json!("workspace-read")),
            ("mode", json!("read-only")),
            ("projectIdentity", json!([1, 2])),
        ] {
            let mut invalid = request.clone();
            invalid[field] = value;
            assert!(run(&invalid).is_err(), "{field}");
        }
        assert_eq!(
            load(&state).unwrap().as_slice(),
            std::slice::from_ref(&original)
        );
        for (field, path) in [
            ("credentialFile", &secret),
            ("jcodeEnvFile", &secret),
            ("jcode", &secret),
            ("jcode", &launcher),
        ] {
            let mut config = original.clone();
            config[field] = json!(path);
            state
                .write(c"managed-agents.json", &json!([config]))
                .unwrap();
            assert_eq!(
                run(&request),
                Err(SetError::Enrollment(EnrollmentRejection::WorkspaceConflict)),
                "{field}"
            );
            assert_eq!(load(&state).unwrap(), [config]);
        }
        let mut active = original;
        active["workspaceRead"] = json!(false);
        active["liveProject"] = json!(Binding::capture(&project, directory.path()).unwrap());
        for (field, value) in [
            ("workspaceRead", json!(true)),
            ("workspaceFull", json!(true)),
            ("workspaceAccess", json!("read-write")),
            ("projectOnly", json!(true)),
            ("liveProject", Value::Null),
            ("liveProject", json!({"root":"relative","identity":[1,2]})),
        ] {
            let mut config = active.clone();
            config[field] = value;
            assert!(registry::validate_configs(vec![config]).is_err(), "{field}");
        }
    }

    fn update() -> Value {
        json!({
            "name": "  新助手  ", "introduction": "  这是一个本机助手  ",
            "newMessages": "direct-only", "replyPolicy": "automatic", "lazyLoading": true,
            "contextMessages": 12,
            "expected": {"name":"Example Agent", "introduction":"", "newMessages":"topic-policy",
                "replyPolicy":"automatic", "lazyLoading":false, "contextMessages":0}
        })
    }

    #[test]
    fn a_reply_in_flight_fences_local_settings_and_detach() {
        let directory = super::super::state::private_dir();
        let state = State::open(directory.path()).unwrap();
        fixture(&state);
        let original = state.read(c"managed-agents.json").unwrap();
        let in_flight = state.reply_lock("example").unwrap();
        let body = serde_json::to_vec(&update()).unwrap();
        assert_eq!(set(&state, BASE, CONNECTION, &body), Err(SetError::State));
        assert_eq!(detach(&state, BASE, CONNECTION), Err(SetError::State));
        assert_eq!(state.read(c"managed-agents.json").unwrap(), original);
        drop(in_flight);
        assert!(set(&state, BASE, CONNECTION, &body).is_ok());
    }

    #[test]
    fn compares_expected_under_lock_without_losing_other_state() {
        let directory = super::super::state::private_dir();
        let state = State::open(directory.path()).unwrap();
        fixture(&state);
        let update = update();
        let payload = serde_json::to_vec(&update).unwrap();
        let saved = set(&state, BASE, CONNECTION, &payload).unwrap();
        assert_eq!(saved["name"], "新助手");
        let changed = state.read(c"managed-agents.json").unwrap().unwrap();
        assert_eq!(changed[0]["revision"], 5);
        assert_eq!(changed[0]["futureMetadata"]["mustPreserve"], true);
        assert_eq!(changed[0]["settings"], saved);
        assert_eq!(
            set(&state, BASE, CONNECTION, &payload),
            Err(SetError::Changed)
        );
        assert_eq!(
            state.read(c"managed-agents.json").unwrap().unwrap(),
            changed
        );
        assert_eq!(
            set(
                &state,
                "https://wrong.example.invalid",
                CONNECTION,
                &payload
            ),
            Err(SetError::Missing)
        );
    }

    #[test]
    fn jcode_rejects_unsupported_context_limits_without_changing_the_binding() {
        let directory = super::super::state::private_dir();
        let state = State::open(directory.path()).unwrap();
        fixture(&state);
        let mut config = state.read(c"managed-agents.json").unwrap().unwrap();
        let paths = std::env::temp_dir().join("test-worker-management");
        config[0]["harness"] = json!("jcode");
        config[0]["jcode"] = json!(paths.join("fixture-jcode"));
        config[0]["jcodeEnvFile"] = json!(paths.join("jcode.env"));
        config[0].as_object_mut().unwrap().remove("claude");
        config[0].as_object_mut().unwrap().remove("claudeEnvFile");
        state.write(c"managed-agents.json", &config).unwrap();
        let mut settings = update();
        let change = serde_json::to_vec(&settings).unwrap();
        assert_eq!(
            set(&state, BASE, CONNECTION, &change),
            Err(SetError::Invalid)
        );
        assert_eq!(state.read(c"managed-agents.json").unwrap().unwrap(), config);
        settings["contextMessages"] = json!(0);
        assert!(
            set(
                &state,
                BASE,
                CONNECTION,
                &serde_json::to_vec(&settings).unwrap()
            )
            .is_ok()
        );
    }

    #[test]
    fn malformed_expected_and_retired_aliases_do_not_write() {
        let directory = super::super::state::private_dir();
        let state = State::open(directory.path()).unwrap();
        fixture(&state);
        let before = state.read(c"managed-agents.json").unwrap().unwrap();
        let mut update = update();
        update["expected"] = Value::Null;
        let invalid = serde_json::to_vec(&update).unwrap();
        assert_eq!(
            set(&state, BASE, CONNECTION, &invalid),
            Err(SetError::Invalid)
        );
        update.as_object_mut().unwrap().remove("expected");
        state.write(c"managed-example.retired.json", &true).unwrap();
        let retired = serde_json::to_vec(&update).unwrap();
        assert_eq!(
            set(&state, BASE, CONNECTION, &retired),
            Err(SetError::State)
        );
        assert_eq!(state.read(c"managed-agents.json").unwrap().unwrap(), before);
    }

    #[test]
    fn detach_never_retires_a_running_turn_and_can_finish_after_restart() {
        let directory = super::super::state::private_dir();
        let state = State::open(directory.path()).unwrap();
        fixture(&state);
        state
            .write(c"managed-example.job.json", &json!({"write_started": true}))
            .unwrap();
        let turn = state
            .lock(c"managed-example.turn-lock.json", Duration::ZERO)
            .unwrap();
        assert_eq!(
            detach_waiting(&state, BASE, CONNECTION, Duration::ZERO),
            Err(SetError::State)
        );
        assert!(
            state
                .read(c"managed-example.retired.json")
                .unwrap()
                .is_none()
        );
        let pending = state.read(c"managed-agents.json").unwrap().unwrap();
        assert_eq!(pending[0]["paused"], true);
        assert_eq!(pending[0]["revision"], 5);
        drop(turn);
        assert_eq!(detach(&state, BASE, CONNECTION), Ok(()));
        assert_eq!(detach(&state, BASE, CONNECTION), Ok(()));
        assert_eq!(
            state.read(c"managed-example.retired.json").unwrap(),
            Some(json!(true))
        );
        assert_eq!(state.read(c"managed-agents.json").unwrap(), Some(json!([])));
        assert_eq!(
            state.read(c"managed-example.job.json").unwrap(),
            Some(json!({"write_started": true}))
        );
    }
}
