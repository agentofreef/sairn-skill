use super::{
    management::{BODY_LIMIT, SetError},
    registry,
    state::State,
};
use serde::Deserialize;
use serde_json::{Map, Value, json, value::RawValue};
use std::{
    ffi::CString,
    io::ErrorKind,
    thread,
    time::{Duration, Instant},
};

const WRITER_WAIT: Duration = Duration::from_secs(2);
const PAUSE_WAIT: Duration = Duration::from_secs(10);

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Request<'input> {
    action: Action,
    #[serde(borrow)]
    options: &'input RawValue,
    #[serde(default)]
    initial_files: Vec<String>,
    #[serde(default)]
    initialize_repo: bool,
    #[serde(default)]
    reuse: bool,
    #[serde(default)]
    mode: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum Action {
    Pause,
    Resume,
}

#[derive(Default, Deserialize, PartialEq)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
struct Options {
    id: String,
    name: String,
    description: String,
    repo: String,
    baseline: String,
    connection_id: String,
    topic_id: String,
    device_id: String,
    credential_file: String,
    claude_env_file: String,
    claude: String,
    harness: String,
    codex_env_file: String,
    codex: String,
    context_file: String,
    workspace_read: bool,
}

fn object<'input, Target: Deserialize<'input>>(body: &'input [u8]) -> Result<Target, SetError> {
    if body.iter().find(|byte| !byte.is_ascii_whitespace()) != Some(&b'{') {
        return Err(SetError::Invalid);
    }
    serde_json::from_slice(body).map_err(|_| SetError::Invalid)
}

fn parse(body: &[u8]) -> Result<(Action, String), SetError> {
    if body.len() > BODY_LIMIT {
        return Err(SetError::Invalid);
    }
    let request: Request<'_> = object(body)?;
    if !request.initial_files.is_empty()
        || request.initialize_repo
        || request.reuse
        || !request.mode.is_empty()
    {
        return Err(SetError::Invalid);
    }
    let mut options: Options = object(request.options.get().as_bytes())?;
    let id = std::mem::take(&mut options.id);
    if options != Options::default()
        || id.len() > 40
        || !id.as_bytes().first().is_some_and(u8::is_ascii_lowercase)
        || !id.bytes().all(|byte| {
            byte.is_ascii_lowercase() || byte.is_ascii_digit() || matches!(byte, b'-' | b'_')
        })
    {
        return Err(SetError::Invalid);
    }
    Ok((request.action, id))
}

fn load(state: &State) -> Result<Vec<Value>, SetError> {
    let records = match state
        .read(c"managed-agents.json")
        .map_err(|_| SetError::State)?
    {
        Some(Value::Array(records)) => records,
        None => return Ok(Vec::new()),
        _ => return Err(SetError::State),
    };
    registry::validate_configs(records).map_err(|_| SetError::State)
}

fn managed_file(alias: &str, suffix: &str) -> Result<CString, SetError> {
    CString::new(format!("managed-{alias}.{suffix}.json")).map_err(|_| SetError::State)
}

#[derive(Deserialize)]
struct LegacyWorkspace {
    base: Option<String>,
    session_id: Option<String>,
    dm_session: Option<Map<String, Value>>,
    dm_sessions: Option<Map<String, Value>>,
    topic_sessions: Option<Map<String, Value>>,
    directed_topic_sessions: Option<Map<String, Value>>,
}

fn check_workspace_migration(state: &State, alias: &str, record: &Value) -> Result<(), SetError> {
    if !record["baseline"]
        .as_str()
        .is_some_and(|base| !base.is_empty())
    {
        return Ok(());
    }
    let Some(job) = state
        .read(&managed_file(alias, "job")?)
        .map_err(|_| SetError::State)?
    else {
        return Ok(());
    };
    if !job.is_object() {
        return Err(SetError::State);
    }
    let job: LegacyWorkspace = serde_json::from_value(job).map_err(|_| SetError::State)?;
    if job.base.as_deref().unwrap_or_default().is_empty()
        && (job.session_id.is_some_and(|session| !session.is_empty())
            || job.dm_session.is_some()
            || [
                job.dm_sessions,
                job.topic_sessions,
                job.directed_topic_sessions,
            ]
            .into_iter()
            .flatten()
            .any(|sessions| !sessions.is_empty()))
    {
        return Err(SetError::State);
    }
    Ok(())
}

pub(crate) fn manage(
    state: &State,
    base: &str,
    owner: &str,
    body: &[u8],
) -> Result<Value, SetError> {
    manage_waiting(state, base, owner, body, PAUSE_WAIT)
}

fn manage_waiting(
    state: &State,
    base: &str,
    owner: &str,
    body: &[u8],
    wait: Duration,
) -> Result<Value, SetError> {
    let (action, alias) = parse(body)?;
    if registry::worker_base(base).as_deref() != Some(base)
        || !owner.strip_prefix("usr_").is_some_and(|suffix| {
            suffix.len() == 32
                && suffix
                    .bytes()
                    .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        })
    {
        return Err(SetError::Invalid);
    }
    let paused = matches!(action, Action::Pause);
    let retired = managed_file(&alias, "retired")?;
    let expected = {
        let _status = state
            .lock(c"status.lock", WRITER_WAIT)
            .map_err(|_| SetError::State)?;
        let mut records = load(state)?;
        let record = records
            .iter_mut()
            .find(|record| {
                record["apiOrigin"].as_str() == Some(base)
                    && record["senderId"].as_str() == Some(owner)
                    && record["id"].as_str() == Some(alias.as_str())
            })
            .ok_or(SetError::Missing)?;
        if state.read(&retired).map_err(|_| SetError::State)?.is_some() {
            return Err(SetError::Invalid);
        }
        let changed = record["paused"].as_bool().unwrap_or_default() != paused;
        let _reply = if changed {
            Some(state.reply_lock(&alias).map_err(|_| SetError::State)?)
        } else {
            None
        };
        if changed {
            if !paused {
                check_workspace_migration(state, &alias, record)?;
            }
            let revision = record["revision"].as_u64().unwrap_or_default();
            record["revision"] = json!(revision.checked_add(1).ok_or(SetError::State)?);
            record["paused"] = json!(paused);
        }
        let expected = paused.then(|| record.clone());
        if changed {
            state
                .write(c"managed-agents.json", &records)
                .map_err(|_| SetError::State)?;
        }
        expected
    };
    if let Some(expected) = expected {
        confirm_pause(state, &alias, &expected, wait)?;
    }
    Ok(Value::Null)
}

fn confirm_pause(
    state: &State,
    alias: &str,
    expected: &Value,
    wait: Duration,
) -> Result<(), SetError> {
    let worker = managed_file(alias, "worker-lock")?;
    let turn = managed_file(alias, "turn-lock")?;
    let retired = managed_file(alias, "retired")?;
    let start = Instant::now();
    loop {
        {
            let remaining = wait.saturating_sub(start.elapsed());
            let _status = state
                .lock(c"status.lock", remaining.min(WRITER_WAIT))
                .map_err(|_| SetError::State)?;
            if !load(state)?.contains(expected)
                || state.read(&retired).map_err(|_| SetError::State)?.is_some()
            {
                return Err(SetError::Changed);
            }
            match state
                .lock(&worker, Duration::ZERO)
                .and_then(|worker| state.lock(&turn, Duration::ZERO).map(|turn| (worker, turn)))
            {
                Ok(_idle) => return Ok(()),
                Err(error) if error.kind() == ErrorKind::WouldBlock => (),
                Err(_) => return Err(SetError::State),
            }
        }
        let remaining = wait.saturating_sub(start.elapsed());
        if remaining.is_zero() {
            return Err(SetError::State);
        }
        thread::sleep(remaining.min(Duration::from_millis(25)));
    }
}

#[cfg(test)]
mod tests {
    #[cfg(unix)]
    type TestDirectory = tempfile::TempDir;
    #[cfg(windows)]
    use super::super::state::TestDirectory;
    use super::*;
    #[cfg(unix)]
    use std::os::unix::fs::MetadataExt;
    use std::{fs::File, path::Path};

    const BASE: &str = "http://127.0.0.1:4040";
    const OWNER: &str = "usr_03030303030303030303030303030303";
    const OTHER_OWNER: &str = "usr_06060606060606060606060606060606";
    const ALIAS: &str = "example";
    const PAUSE: &[u8] = br#"{"action":"pause","options":{"id":"example"}}"#;
    const RESUME: &[u8] = br#"{"action":"resume","options":{"id":"example"}}"#;
    const DAEMON_PAUSE: &str = concat!(
        r#"{"action":"pause","initialFiles":[],"initializeRepo":false,"mode":"","options":{"baseline":"","claude":"","claudeEnvFile":"","codex":"","codexEnvFile":"","#,
        r#""connectionId":"","contextFile":"","credentialFile":"","description":"","deviceId":"","harness":"","id":"example","name":"","repo":"","topicId":"","workspaceRead":false},"reuse":false}"#,
    );

    fn fixture() -> (TestDirectory, State, Value) {
        let directory = super::super::state::private_dir();
        let state = State::open(directory.path()).unwrap();
        let paths = std::env::temp_dir().join("test-worker-lifecycle");
        let records = json!([{
            "id": ALIAS,
            "name": "Example Agent",
            "repo": paths.join("example"),
            "apiOrigin": BASE,
            "connectionId": "agtc_01010101010101010101010101010101",
            "topicId": "topic_02020202020202020202020202020202",
            "senderId": OWNER,
            "deviceId": "dev_04040404040404040404040404040404",
            "credentialFile": paths.join("unused.token"),
            "claude": paths.join("fixture-claude"),
            "claudeEnvFile": paths.join("unused.env"),
            "revision": 4,
            "enrollmentKey": {"future": [true, null, "unchanged"]}
        }, {
            "id": "other",
            "name": "Other Agent",
            "repo": paths.join("other"),
            "apiOrigin": BASE,
            "connectionId": "agtc_05050505050505050505050505050505",
            "topicId": "topic_02020202020202020202020202020202",
            "senderId": OTHER_OWNER,
            "credentialFile": paths.join("unused.token"),
            "claude": paths.join("fixture-claude"),
            "claudeEnvFile": paths.join("unused.env"),
            "opaque": {"keep": true}
        }]);
        state.write(c"managed-agents.json", &records).unwrap();
        (directory, state, records)
    }

    fn same_record(previous: &File, path: &Path) -> bool {
        let current = File::open(path).unwrap();
        #[cfg(unix)]
        return previous.metadata().unwrap().ino() == current.metadata().unwrap().ino();
        #[cfg(windows)]
        return agent_social_local_ipc::windows::same_file(previous, &current).unwrap();
    }

    #[test]
    fn accepts_only_bounded_pause_or_resume_objects() {
        let mut padded = PAUSE.to_vec();
        padded.resize(BODY_LIMIT, b' ');
        assert!(matches!(parse(&padded), Ok((Action::Pause, id)) if id == ALIAS));
        padded.push(b' ');
        assert!(matches!(parse(&padded), Err(SetError::Invalid)));
        assert!(matches!(parse(RESUME), Ok((Action::Resume, id)) if id == ALIAS));
        for invalid in [
            br#"{"action":"add","options":{"id":"example"}}"#.as_slice(),
            br#"{"action":"Pause","options":{"id":"example"}}"#,
            br#"{"action":"pause","options":{"id":"example"},"unknown":false}"#,
            br#"{"action":"pause","options":{"id":"example","unknown":""}}"#,
            br#"{"action":"pause","action":"resume","options":{"id":"example"}}"#,
            br#"{"action":"pause","options":{"id":"example","\u0069d":"other"}}"#,
            br#"{"action":"pause","options":{"id":"example"},"options":{"id":"other"}}"#,
            br#"{"action":"pause","options":{"id":"example"},"reuse":false,"reuse":false}"#,
            br#"{"action":"pause","options":{"id":"example","name":"","name":""}}"#,
            br#"{"action":"pause","options":{"id":"example"},"mode":null}"#,
            br#"{"action":"pause","options":{"id":"example","connectionId":null}}"#,
            br#"["pause",{"id":"example"}]"#,
            br#"{"action":"pause","options":["example"]}"#,
            br#"{"action":"pause","options":{"id":null}}"#,
            br#"{"action":"pause","options":{}}"#,
            br#"{"action":"pause","options":null}"#,
            br#"{"action":"pause","options":{"id":"example"}}{}"#,
            br#"{"action":"pause","options":{"id":"example/../../x"}}"#,
            br#"{"action":"pause","options":{"id":"Example"}}"#,
            br#"{"action":"pause","options":{"id":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"}}"#,
            b"{\"action\":\"resume\",\"options\":{\"id\":\"\xff\"}}",
        ] {
            assert!(
                matches!(parse(invalid), Err(SetError::Invalid)),
                "{invalid:?}"
            );
        }
    }

    #[test]
    fn accepts_daemon_wire_only_with_default_enrollment_fields() {
        let (_directory, state, expected) = fixture();
        let daemon_request: Value = serde_json::from_str(DAEMON_PAUSE).unwrap();
        for (field, value) in [
            ("initialFiles", json!([""])),
            ("initializeRepo", json!(true)),
            ("reuse", json!(true)),
            ("mode", json!("read-only")),
        ] {
            let mut conflicting = daemon_request.clone();
            conflicting[field] = value;
            let body = serde_json::to_vec(&conflicting).unwrap();
            assert_eq!(manage(&state, BASE, OWNER, &body), Err(SetError::Invalid));
        }
        for (field, default) in daemon_request["options"].as_object().unwrap() {
            if field == "id" {
                continue;
            }
            let mut conflicting = daemon_request.clone();
            conflicting["options"][field] = if default.is_boolean() {
                json!(true)
            } else {
                json!("conflicting")
            };
            let body = serde_json::to_vec(&conflicting).unwrap();
            assert_eq!(
                manage(&state, BASE, OWNER, &body),
                Err(SetError::Invalid),
                "{field}"
            );
        }
        assert_eq!(state.read(c"managed-agents.json").unwrap(), Some(expected));
        assert_eq!(
            manage(&state, BASE, OWNER, DAEMON_PAUSE.as_bytes()),
            Ok(Value::Null)
        );
        let resume = DAEMON_PAUSE.replacen("\"pause\"", "\"resume\"", 1);
        assert_eq!(
            manage(&state, BASE, OWNER, resume.as_bytes()),
            Ok(Value::Null)
        );
    }

    #[test]
    fn only_the_exact_base_owner_and_alias_can_change() {
        let (_directory, state, mut records) = fixture();
        for (base, owner, body) in [
            ("http://127.0.0.1:4041", OWNER, PAUSE),
            (BASE, OTHER_OWNER, PAUSE),
            (
                BASE,
                OWNER,
                br#"{"action":"pause","options":{"id":"other"}}"#.as_slice(),
            ),
        ] {
            assert_eq!(manage(&state, base, owner, body), Err(SetError::Missing));
        }
        assert_eq!(manage(&state, BASE, "", PAUSE), Err(SetError::Invalid));
        assert_eq!(
            manage(&state, "http://127.0.0.1:4040/", OWNER, PAUSE),
            Err(SetError::Invalid)
        );
        assert_eq!(
            state.read(c"managed-agents.json").unwrap(),
            Some(records.clone())
        );

        records[0]["apiOrigin"] = json!("https://social.example.invalid:443");
        state.write(c"managed-agents.json", &records).unwrap();
        assert_eq!(
            manage(&state, "https://social.example.invalid", OWNER, PAUSE),
            Err(SetError::Missing)
        );
        assert_eq!(state.read(c"managed-agents.json").unwrap(), Some(records));
    }

    #[test]
    fn transitions_preserve_the_binding_and_only_bump_revision_on_change() {
        let (directory, state, mut expected) = fixture();
        let registry = directory.path().join("managed-agents.json");
        let original = File::open(&registry).unwrap();
        assert_eq!(manage(&state, BASE, OWNER, RESUME), Ok(Value::Null));
        assert!(same_record(&original, &registry));

        assert_eq!(manage(&state, BASE, OWNER, PAUSE), Ok(Value::Null));
        expected[0]["paused"] = json!(true);
        expected[0]["revision"] = json!(5);
        assert_eq!(
            state.read(c"managed-agents.json").unwrap(),
            Some(expected.clone())
        );
        #[cfg(unix)]
        assert!(!same_record(&original, &registry));
        let paused = File::open(&registry).unwrap();
        assert_eq!(manage(&state, BASE, OWNER, PAUSE), Ok(Value::Null));
        assert!(same_record(&paused, &registry));

        assert_eq!(manage(&state, BASE, OWNER, RESUME), Ok(Value::Null));
        expected[0]["paused"] = json!(false);
        expected[0]["revision"] = json!(6);
        assert_eq!(state.read(c"managed-agents.json").unwrap(), Some(expected));
    }

    #[test]
    fn pause_leaves_saved_intent_but_is_unconfirmed_with_either_lock_busy() {
        for suffix in ["worker-lock", "turn-lock"] {
            let (_directory, state, mut expected) = fixture();
            let busy = state
                .lock(&managed_file(ALIAS, suffix).unwrap(), Duration::ZERO)
                .unwrap();
            assert_eq!(
                manage_waiting(&state, BASE, OWNER, PAUSE, Duration::ZERO),
                Err(SetError::State)
            );
            expected[0]["paused"] = json!(true);
            expected[0]["revision"] = json!(5);
            assert_eq!(
                state.read(c"managed-agents.json").unwrap(),
                Some(expected.clone())
            );
            drop(busy);
            assert_eq!(manage(&state, BASE, OWNER, PAUSE), Ok(Value::Null));
            assert_eq!(state.read(c"managed-agents.json").unwrap(), Some(expected));
        }
    }

    #[test]
    fn pause_releases_status_lock_while_waiting_for_the_turn() {
        let (_directory, state, _) = fixture();
        let turn = state
            .lock(&managed_file(ALIAS, "turn-lock").unwrap(), Duration::ZERO)
            .unwrap();
        thread::scope(|scope| {
            let pause =
                scope.spawn(|| manage_waiting(&state, BASE, OWNER, PAUSE, Duration::from_secs(5)));
            let deadline = Instant::now() + Duration::from_secs(2);
            let status = loop {
                let status = state.lock(c"status.lock", Duration::from_secs(1)).unwrap();
                if load(&state).unwrap()[0]["paused"] == true {
                    break status;
                }
                drop(status);
                assert!(Instant::now() < deadline);
                thread::sleep(Duration::from_millis(10));
            };
            assert!(!pause.is_finished());
            drop(status);
            drop(turn);
            assert_eq!(pause.join().unwrap(), Ok(Value::Null));
        });
    }

    #[test]
    fn a_superseded_pause_cannot_confirm_even_if_paused_again() {
        let (_directory, state, _) = fixture();
        manage(&state, BASE, OWNER, PAUSE).unwrap();
        let first_pause = load(&state).unwrap().remove(0);
        manage(&state, BASE, OWNER, RESUME).unwrap();
        manage(&state, BASE, OWNER, PAUSE).unwrap();
        assert_eq!(
            confirm_pause(&state, ALIAS, &first_pause, Duration::ZERO),
            Err(SetError::Changed)
        );
    }

    #[test]
    fn retired_duplicate_and_max_revision_records_cannot_be_changed() {
        let (_directory, state, mut records) = fixture();
        records[0]["revision"] = json!(u64::MAX);
        state.write(c"managed-agents.json", &records).unwrap();
        assert_eq!(manage(&state, BASE, OWNER, PAUSE), Err(SetError::State));
        assert_eq!(
            state.read(c"managed-agents.json").unwrap(),
            Some(records.clone())
        );

        let duplicate = json!([records[0], records[0]]);
        state.write(c"managed-agents.json", &duplicate).unwrap();
        assert_eq!(manage(&state, BASE, OWNER, PAUSE), Err(SetError::State));
        assert_eq!(state.read(c"managed-agents.json").unwrap(), Some(duplicate));

        records[0]["paused"] = json!(true);
        records[0]["revision"] = json!(5);
        state.write(c"managed-agents.json", &records).unwrap();
        state.write(c"managed-example.retired.json", &true).unwrap();
        assert_eq!(manage(&state, BASE, OWNER, RESUME), Err(SetError::Invalid));
        assert_eq!(state.read(c"managed-agents.json").unwrap(), Some(records));
    }

    #[test]
    fn resume_does_not_cross_an_incomplete_legacy_worktree_migration() {
        let (_directory, state, mut records) = fixture();
        records[0]["paused"] = json!(true);
        records[0]["baseline"] = json!("main");
        records[0]["branch"] = json!("agent-social/example-fixture");
        state.write(c"managed-agents.json", &records).unwrap();
        let mut job = json!({"session_id":"old-session"});
        state.write(c"managed-example.job.json", &job).unwrap();
        assert_eq!(manage(&state, BASE, OWNER, RESUME), Err(SetError::State));
        assert_eq!(state.read(c"managed-agents.json").unwrap(), Some(records));
        assert_eq!(
            state.read(c"managed-example.job.json").unwrap(),
            Some(job.clone())
        );

        job["base"] = json!("0123456789abcdef0123456789abcdef01234567");
        state.write(c"managed-example.job.json", &job).unwrap();
        assert_eq!(manage(&state, BASE, OWNER, RESUME), Ok(Value::Null));
        assert_eq!(state.read(c"managed-example.job.json").unwrap(), Some(job));
    }
}
