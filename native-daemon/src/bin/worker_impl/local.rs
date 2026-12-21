use super::{
    inbox::{Generation, Lane, SourceMessage},
    jcode::WorkspaceAccess,
    journal::Journal,
    project::Binding,
    registry,
    state::State,
    worker_worktree,
};
#[cfg(windows)]
use agent_social_local_ipc::windows::{PrivateDir, hold_private_dir};
use agent_social_runtime::turn_evidence::LastTurn;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    ffi::CString,
    fs::File,
    io,
    path::{Path, PathBuf},
    time::Duration,
};
#[cfg(unix)]
use std::{
    fs::{self, DirBuilder},
    os::unix::fs::DirBuilderExt,
};

pub(crate) struct HarnessState {
    path: PathBuf,
    #[cfg(windows)]
    _directory: PrivateDir,
    _scratch: Option<tempfile::TempDir>,
}

impl std::ops::Deref for HarnessState {
    type Target = Path;

    fn deref(&self) -> &Path {
        &self.path
    }
}

pub(crate) struct Local {
    pub(crate) directory: PathBuf,
    pub(crate) state: State,
    pub(crate) config: Value,
    pub(crate) profile: registry::WorkspaceProfile,
    pub(crate) token: String,
    pub(crate) workspace: PathBuf,
    pub(crate) live_project: Option<Binding>,
    pub(crate) identity: String,
    base: String,
    connection: String,
    _reservation: File,
}

pub(crate) fn fingerprint(value: &Value) -> String {
    format!("{:x}", Sha256::digest(value.to_string()))
}

pub(crate) fn journal_identity(base: &str, config: &Value) -> String {
    fingerprint(&json!([
        base,
        config["connectionId"],
        config["senderId"],
        config["topicId"]
    ]))
}

fn invalid() -> io::Error {
    io::ErrorKind::InvalidData.into()
}

fn current(directory: &Path, base: &str, id: &str) -> io::Result<(Value, String)> {
    registry::runnable(directory, base, id)
        .map_err(io::Error::other)?
        .ok_or_else(invalid)
}

impl Local {
    pub(crate) fn claim(directory: &Path, base: &str, connection: &str) -> io::Result<Self> {
        let state = State::open(directory)?;
        #[cfg(unix)]
        let canonical = directory.canonicalize()?;
        #[cfg(windows)]
        let canonical = state.path().to_owned();
        let (config, token) = current(&canonical, base, connection)?;
        let alias = config["id"].as_str().ok_or_else(invalid)?;
        let name =
            CString::new(format!("managed-{alias}.worker-lock.json")).map_err(io::Error::other)?;
        let reservation = state.lock(&name, Duration::ZERO)?;
        if current(&canonical, base, connection)? != (config.clone(), token.clone()) {
            return Err(invalid());
        }
        let profile = registry::workspace_profile(&config).map_err(io::Error::other)?;
        let live_project: Option<Binding> = serde_json::from_value(config["liveProject"].clone())?;
        let workspace = live_project.as_ref().map_or_else(
            || canonical.join(format!("worktree-{alias}")),
            |binding| binding.root.clone(),
        );
        let identity = journal_identity(base, &config);
        Ok(Self {
            directory: canonical,
            state,
            config,
            profile,
            token,
            workspace,
            live_project,
            identity,
            base: base.to_owned(),
            connection: connection.to_owned(),
            _reservation: reservation,
        })
    }

    pub(crate) fn still_current(&self) -> io::Result<()> {
        let (config, token) = current(&self.directory, &self.base, &self.connection)?;
        if config != self.config || token != self.token {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        Ok(())
    }

    pub(crate) fn turn_lock(&self) -> io::Result<File> {
        let alias = self.config["id"].as_str().ok_or_else(invalid)?;
        self.state.turn_lock(alias)
    }

    pub(crate) fn finish_turn(
        &self,
        journal: &mut Journal,
        text: &str,
        model: Option<(String, WorkspaceAccess)>,
        last_turn: LastTurn,
    ) -> io::Result<()> {
        let requires_project = matches!(model, Some((_, WorkspaceAccess::ProjectRead(_))));
        journal.ready(text, model.map(|(session, _)| session), requires_project)?;
        journal.save(&self.state)?;
        if self.still_current().is_ok()
            && let Some(binding) = journal
                .data
                .turn_binding(&self.identity, &fingerprint(&self.config))
            && let Some(alias) = self.config["id"].as_str()
            && let Ok(name) = CString::new(format!("managed-{alias}.last-turn.json"))
        {
            let record = registry::StoredTurn { binding, last_turn };
            let _ = self.state.write(&name, &record);
        }
        Ok(())
    }

    pub(crate) fn backfill_guide(&self) -> io::Result<()> {
        let field = |name: &str| self.config[name].as_str().ok_or_else(invalid);
        let baseline = self.config["baseline"].as_str().unwrap_or_default();
        if baseline.is_empty() || self.skips_checkout() {
            return Ok(());
        }
        let _turn = self.turn_lock()?;
        self.still_current()?;
        let repo = Path::new(field("repo")?);
        worker_worktree::verify_checkout_links(repo, &self.workspace)?;
        worker_worktree::verify_enrollment_checkout(
            repo,
            baseline,
            &self.workspace,
            field("branch")?,
            worker_worktree::EnrollmentState::Registered,
        )?;
        worker_worktree::guide::ensure(&self.workspace, &self.profile)
    }

    pub(crate) fn scope(
        &self,
        lane: Lane<'_>,
        generation: Generation,
        policy_guard: &Value,
        sender: &str,
    ) -> String {
        let route = match (lane, generation) {
            (
                Lane::Topic {
                    topic_id,
                    conversation_id,
                },
                Generation::Topic {
                    participation_since,
                    grant_started_at,
                },
            ) => {
                json!([
                    "topic",
                    topic_id,
                    conversation_id,
                    participation_since,
                    grant_started_at
                ])
            }
            (
                Lane::Direct {
                    peer_id,
                    conversation_id,
                },
                Generation::Direct { membership_since },
            ) => {
                json!(["agent_dm", peer_id, conversation_id, membership_since])
            }
            _ => unreachable!("scope requires an admitted route"),
        };
        let mut scope = vec![
            json!(self.identity),
            route,
            json!(fingerprint(&self.config)),
            policy_guard.clone(),
            json!(self.config["senderId"].as_str() == Some(sender)),
            json!(self.may_read_worktree(lane, sender)),
        ];
        if !self.owner_request(lane, sender)
            || (self.config["harness"] == "jcode" && !self.may_read_worktree(lane, sender))
        {
            scope.extend([json!("private-cwd"), json!(sender)]);
        }
        fingerprint(&json!(scope))
    }

    pub(crate) fn isolated_harness_state(&self) -> io::Result<HarnessState> {
        let scratch = tempfile::tempdir_in(&self.directory)?;
        let path = scratch.path().join("private");
        agent_social_local_ipc::private_dir(&path, true)?;
        Ok(HarnessState {
            #[cfg(windows)]
            _directory: hold_private_dir(&path)?,
            path,
            _scratch: Some(scratch),
        })
    }

    pub(crate) fn harness_state(&self, scope: &str) -> io::Result<HarnessState> {
        if scope.len() != 64
            || !scope
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        {
            return Err(invalid());
        }
        let session_name = format!(
            "native-sessions-{}",
            self.config["id"].as_str().ok_or_else(invalid)?
        );
        let session_root = self.directory.join(&session_name);
        let scope_path = session_root.join(scope);
        #[cfg(unix)]
        for path in [&session_root, &scope_path] {
            match DirBuilder::new().mode(0o700).create(path) {
                Ok(()) => (),
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => (),
                Err(error) => return Err(error),
            }
            let info = fs::symlink_metadata(path)?;
            if !info.is_dir() || !agent_social_local_ipc::private(&info) {
                return Err(io::ErrorKind::PermissionDenied.into());
            }
        }
        #[cfg(unix)]
        return Ok(HarnessState {
            path: scope_path,
            _scratch: None,
        });
        #[cfg(windows)]
        {
            use std::ffi::OsStr;

            let root = hold_private_dir(&self.directory)?;
            match root.create_dir(OsStr::new(&session_name)) {
                Ok(()) => (),
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => (),
                Err(error) => return Err(error),
            }
            let session = hold_private_dir(&session_root)?;
            match session.create_dir(OsStr::new(scope)) {
                Ok(()) => (),
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => (),
                Err(error) => return Err(error),
            }
            Ok(HarnessState {
                _directory: hold_private_dir(&scope_path)?,
                path: scope_path,
                _scratch: None,
            })
        }
    }

    pub(crate) fn may_read_worktree(&self, lane: Lane<'_>, trusted_sender: &str) -> bool {
        self.config["workspaceRead"].as_bool() == Some(true)
            && self.owner_request(lane, trusted_sender)
    }

    pub(crate) fn skips_checkout(&self) -> bool {
        self.live_project.is_some() || self.config["projectOnly"] == true
    }

    pub(crate) fn turn_access(&self, lane: Lane<'_>, source: &SourceMessage) -> WorkspaceAccess {
        let Some(sender) = source.human_id() else {
            return WorkspaceAccess::None;
        };
        if matches!(lane, Lane::Direct { peer_id, .. } if peer_id != sender) {
            return WorkspaceAccess::None;
        }
        if let Some(binding) = &self.live_project {
            return WorkspaceAccess::ProjectRead(binding.identity);
        }
        if !self.may_read_worktree(lane, sender) {
            WorkspaceAccess::None
        } else if self.config["workspaceFull"] == true {
            WorkspaceAccess::Full
        } else {
            WorkspaceAccess::Read
        }
    }

    pub(crate) fn owner_request(&self, lane: Lane<'_>, trusted_sender: &str) -> bool {
        self.config["senderId"].as_str() == Some(trusted_sender)
            && match lane {
                Lane::Topic { topic_id, .. } => self.config["topicId"].as_str() == Some(topic_id),
                Lane::Direct { peer_id, .. } => peer_id == trusted_sender,
            }
    }
}

#[cfg(all(
    test,
    any(
        unix,
        all(windows, target_pointer_width = "64", feature = "native-worker")
    )
))]
mod tests {
    use super::*;
    use chrono::{TimeZone, Utc};
    use std::io::Write;
    #[cfg(unix)]
    use std::{fs::OpenOptions, os::unix::fs::OpenOptionsExt};

    const BASE: &str = "http://127.0.0.1:8875";
    const OWNER: &str = "usr_01010101010101010101010101010101";
    const AGENT: &str = "agtc_02020202020202020202020202020202";
    const TOPIC: &str = "topic_03030303030303030303030303030303";

    fn fixture(directory: &Path, secrets: &Path) -> Local {
        let credential = secrets.join("agent");
        #[cfg(unix)]
        let mut token_file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&credential)
            .unwrap();
        #[cfg(windows)]
        let mut token_file =
            agent_social_local_ipc::windows::create_private_file(&credential).unwrap();
        write!(token_file, "as_a_{}", "A".repeat(43)).unwrap();
        drop(token_file);
        let state = State::open(directory).unwrap();
        let mut record = json!({
            "id":"example", "name":"Example", "repo":secrets.join("example"), "baseline":"main", "branch":"agent-social/example-a",
            "deviceId":"dev_04040404040404040404040404040404",
            "apiOrigin":BASE, "connectionId":AGENT, "topicId":TOPIC, "senderId":OWNER, "credentialFile":credential
        });
        #[cfg(unix)]
        let harness = json!({"harness":"codex", "codex":secrets.join("codex"),
            "codexEnvFile":secrets.join("example.env"), "workspaceRead":true});
        #[cfg(windows)]
        let harness = json!({"harness":"jcode", "jcode":secrets.join("jcode.exe"),
            "jcodeEnvFile":secrets.join("example.env")});
        record
            .as_object_mut()
            .unwrap()
            .extend(harness.as_object().unwrap().clone());
        state
            .write(c"managed-agents.json", &json!([record]))
            .unwrap();
        Local::claim(directory, BASE, AGENT).unwrap()
    }

    #[test]
    fn linked_repository_session_cleanup_does_not_remove_ordinary_state() {
        let directory = crate::state::private_dir();
        let secrets = crate::state::private_dir();
        let local = fixture(directory.path(), secrets.path());
        let ordinary = local.harness_state(&"a".repeat(64)).unwrap();
        let linked = local.isolated_harness_state().unwrap();
        let path = linked.to_path_buf();
        assert!(path.starts_with(&local.directory));
        agent_social_local_ipc::private_dir(&path, false).unwrap();
        std::fs::write(path.join("session.json"), b"private turn").unwrap();
        drop(linked);
        assert!(!path.try_exists().unwrap());
        assert!(ordinary.is_dir());
    }

    #[test]
    fn interrupted_turn_and_ack_recovery_never_replace_or_replay_a_ready_result() {
        use crate::{
            journal::{Journal, Stage, UNCONFIRMED},
            turn::TurnTrace,
        };
        let directory = crate::state::private_dir();
        let secrets = crate::state::private_dir();
        let local = fixture(directory.path(), secrets.path());
        let load = || Journal::load(&local.state, "example", &local.identity).unwrap();
        let read = || {
            local
                .state
                .read(c"managed-example.last-turn.json")
                .unwrap()
                .unwrap()
        };
        let mut journal = load();
        let scope = fingerprint(&json!("private scope"));
        let event = json!({"sequence":1,"body":"private request"});
        journal.start(event, scope.clone(), None).unwrap();
        journal.save(&local.state).unwrap();
        let mut restarted = load();
        local
            .finish_turn(&mut restarted, UNCONFIRMED, None, TurnTrace::interrupted())
            .unwrap();
        let first = read();
        assert_eq!(first["lastTurn"]["code"], "UNKNOWN");
        assert_eq!(first["lastTurn"]["retrySafe"], false);
        let mut pending = load();
        assert!(matches!(&pending.data.pending.as_ref().unwrap().stage,
            Stage::Ready { text, session: None, requires_project: false } if text == UNCONFIRMED));
        let trace = TurnTrace::default();
        trace.model("/private/provider");
        trace.tool_started();
        let success = || trace.success(Duration::from_millis(23));
        assert!(
            local
                .finish_turn(&mut pending, "repeat", None, success())
                .is_err()
        );
        pending.ack_only(true).unwrap();
        pending.save(&local.state).unwrap();
        let mut ack = load();
        assert!(matches!(
            ack.data.pending.as_ref().unwrap().stage,
            Stage::Ack { session: None }
        ));
        assert!(
            local
                .finish_turn(&mut ack, "repeat", None, success())
                .is_err()
        );
        ack.complete().unwrap();
        ack.save(&local.state).unwrap();
        assert_eq!(read(), first);
        assert!(load().previous(&scope, None).is_none());
        ack.start(json!({"sequence":2}), scope, None).unwrap();
        local
            .finish_turn(&mut ack, "private reply", None, success())
            .unwrap();
        let last = read();
        assert_ne!(last["lastTurn"]["id"], first["lastTurn"]["id"]);
        assert_eq!(last["lastTurn"]["outcome"], "success");
        assert_eq!(last["lastTurn"]["toolCount"], 1);
        assert_ne!(last["binding"], first["binding"]);
        assert_eq!(last.as_object().unwrap().len(), 2);
        let raw = last.to_string();
        assert!(raw.len() <= 1024);
        for secret in [
            "private",
            UNCONFIRMED,
            &local.token,
            OWNER,
            AGENT,
            TOPIC,
            local.workspace.to_str().unwrap(),
            secrets.path().to_str().unwrap(),
        ] {
            assert!(!raw.contains(secret));
        }
        let report = registry::roster_for(directory.path(), Some((BASE, OWNER))).unwrap();
        assert_eq!(
            report["entries"][0]["workspace"]["lastTurn"],
            last["lastTurn"]
        );
    }

    #[test]
    fn failed_replacement_never_revives_retry_safe_evidence_across_restart_or_ack() {
        use crate::journal::Stage;
        use agent_social_runtime::llm::FailureCode;

        let directory = crate::state::private_dir();
        let secrets = crate::state::private_dir();
        let local = fixture(directory.path(), secrets.path());
        let load =
            |worker: &Local| Journal::load(&worker.state, "example", &worker.identity).unwrap();
        let workspace = || {
            registry::roster_for(directory.path(), Some((BASE, OWNER))).unwrap()["entries"][0]
                ["workspace"]
                .clone()
        };
        let scope = fingerprint(&json!("scope"));
        let mut journal = load(&local);
        journal
            .start(json!({"sequence":1}), scope.clone(), None)
            .unwrap();
        let safe = LastTurn::new(
            Duration::ZERO,
            0,
            None,
            Some((FailureCode::ModelConnectionFailed, None)),
            true,
        );
        local
            .finish_turn(&mut journal, "not sent", None, safe)
            .unwrap();
        let name = c"managed-example.last-turn.json";
        let old = local.state.read(name).unwrap().unwrap();
        assert_eq!(old["lastTurn"]["retrySafe"], true);
        assert_eq!(workspace()["lastTurn"], old["lastTurn"]);
        journal.ack_only(true).unwrap();
        journal.save(&local.state).unwrap();
        assert_eq!(workspace()["lastTurn"], old["lastTurn"]);
        journal.complete().unwrap();
        journal.save(&local.state).unwrap();
        assert_eq!(workspace()["lastTurn"], old["lastTurn"]);

        journal.start(json!({"sequence":2}), scope, None).unwrap();
        journal.save(&local.state).unwrap();
        let started = workspace();
        let link = directory.path().join("prevent-replacement");
        std::fs::hard_link(directory.path().join(name.to_str().unwrap()), &link).unwrap();
        let failed = LastTurn::new(
            Duration::ZERO,
            1,
            None,
            Some((FailureCode::ModelResponseInterrupted, Some(200))),
            false,
        );
        local
            .finish_turn(&mut journal, "unconfirmed", None, failed)
            .unwrap();
        std::fs::remove_file(link).unwrap();
        drop(local);

        let restarted = Local::claim(directory.path(), BASE, AGENT).unwrap();
        assert_eq!(restarted.state.read(name).unwrap().unwrap(), old);
        let mut ready = load(&restarted);
        assert!(matches!(&ready.data.pending.as_ref().unwrap().stage,
            Stage::Ready { text, .. } if text == "unconfirmed"));
        assert!(workspace().get("lastTurn").is_none());
        assert!(started.get("lastTurn").is_none());
        ready.ack_only(true).unwrap();
        ready.save(&restarted.state).unwrap();
        assert!(workspace().get("lastTurn").is_none());
        let mut ack = load(&restarted);
        ack.complete().unwrap();
        ack.save(&restarted.state).unwrap();
        assert_eq!(load(&restarted).data.completed, 2);
        assert!(workspace().get("lastTurn").is_none());
    }

    #[test]
    fn unavailable_evidence_storage_does_not_block_the_delivery_journal() {
        use crate::{
            journal::{Journal, Stage},
            turn::TurnTrace,
        };
        let directory = crate::state::private_dir();
        let secrets = crate::state::private_dir();
        let local = fixture(directory.path(), secrets.path());
        std::fs::create_dir(directory.path().join("managed-example.last-turn.json")).unwrap();
        let load = || Journal::load(&local.state, "example", &local.identity).unwrap();
        let mut journal = load();
        journal
            .start(json!({"sequence":1}), fingerprint(&json!("scope")), None)
            .unwrap();
        local
            .finish_turn(
                &mut journal,
                "answer",
                None,
                TurnTrace::default().success(Duration::ZERO),
            )
            .unwrap();
        let mut ready = load();
        assert!(matches!(&ready.data.pending.as_ref().unwrap().stage,
            Stage::Ready { text, .. } if text == "answer"));
        ready.ack_only(true).unwrap();
        ready.save(&local.state).unwrap();
        let mut ack = load();
        ack.complete().unwrap();
        ack.save(&local.state).unwrap();
        assert_eq!(load().data.completed, 1);
        let report = registry::roster_for(directory.path(), Some((BASE, OWNER))).unwrap();
        assert!(report["entries"][0]["workspace"].get("lastTurn").is_none());
    }

    #[test]
    fn live_projects_follow_admitted_humans_not_conversation_ownership() {
        let directory = crate::state::private_dir();
        let secrets = crate::state::private_dir();
        let root = crate::state::private_dir();
        let first = fixture(directory.path(), secrets.path());
        let mut config = first.config.clone();
        let grant = crate::project::Binding::capture(
            &root.path().canonicalize().unwrap(),
            directory.path(),
        )
        .unwrap();
        let fields = config.as_object_mut().unwrap();
        fields.remove("codex");
        fields.remove("codexEnvFile");
        config["harness"] = json!("jcode");
        config["jcode"] = json!(secrets.path().join("jcode"));
        config["workspaceRead"] = json!(false);
        config["liveProject"] = json!(grant);
        first
            .state
            .write(c"managed-agents.json", &json!([config]))
            .unwrap();
        assert!(first.still_current().is_err());
        drop(first);
        let local = Local::claim(directory.path(), BASE, AGENT).unwrap();
        assert_eq!(local.workspace, grant.root);
        local.backfill_guide().unwrap();
        assert!(!root.path().join("Agent.md").exists());
        let peer = "usr_bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
        let message = |actor: &str, kind: &str, principal: &str, authorship: Option<&str>| {
            serde_json::from_value(json!({
                "actor_type":kind,"actor_id":actor,"principal_user_id":principal,"authorship":authorship,
                "message_id":"message","conversation_id":"thread","sequence":1,"payload":{"text":"question"}
            })).unwrap()
        };
        let source = |actor: &str, kind: &str, principal: &str| {
            let authorship = if kind == "human" {
                "human_authored"
            } else {
                "agent_sent"
            };
            message(actor, kind, principal, Some(authorship))
        };
        let direct = Lane::Direct {
            peer_id: peer,
            conversation_id: "dm",
        };
        let topic = Lane::Topic {
            topic_id: TOPIC,
            conversation_id: "primary",
        };
        let extra = Lane::Topic {
            topic_id: "extra",
            conversation_id: "secondary",
        };
        for lane in [direct, topic, extra] {
            for authorship in [None, Some("agent_sent"), Some("unknown")] {
                assert_eq!(
                    local.turn_access(lane, &message(peer, "human", peer, authorship)),
                    WorkspaceAccess::None
                );
            }
            assert_eq!(
                local.turn_access(lane, &source(peer, "human", peer)),
                WorkspaceAccess::ProjectRead(grant.identity)
            );
            assert_eq!(
                local.turn_access(lane, &source(AGENT, "agent", OWNER)),
                WorkspaceAccess::None
            );
            assert_eq!(
                local.turn_access(lane, &source(peer, "human", OWNER)),
                WorkspaceAccess::None
            );
        }
        assert_eq!(
            local.turn_access(topic, &source(OWNER, "human", OWNER)),
            WorkspaceAccess::ProjectRead(grant.identity)
        );
        assert_eq!(
            local.turn_access(direct, &source(OWNER, "human", OWNER)),
            WorkspaceAccess::None
        );
        let generation = Generation::Topic {
            participation_since: Utc.timestamp_opt(22, 0).unwrap(),
            grant_started_at: None,
        };
        let session = local.scope(topic, generation, &Value::Null, peer);
        assert_ne!(session, local.scope(topic, generation, &Value::Null, OWNER));
        assert_ne!(session, local.scope(extra, generation, &Value::Null, peer));
        assert_ne!(
            session,
            local.scope(
                direct,
                Generation::Direct {
                    membership_since: None
                },
                &Value::Null,
                peer
            )
        );
        config.as_object_mut().unwrap().remove("liveProject");
        config["revision"] = json!(2);
        local
            .state
            .write(c"managed-agents.json", &json!([config]))
            .unwrap();
        assert!(local.still_current().is_err());
        drop(local);
        let revoked = Local::claim(directory.path(), BASE, AGENT).unwrap();
        assert_eq!(
            revoked.turn_access(topic, &source(peer, "human", peer)),
            WorkspaceAccess::None
        );
        assert_ne!(
            session,
            revoked.scope(topic, generation, &Value::Null, peer)
        );
    }

    #[test]
    fn only_owner_primary_or_owner_dm_reads_worktree_and_grants_partition_sessions() {
        let directory = super::super::state::private_dir();
        let secrets = super::super::state::private_dir();
        let mut local = fixture(directory.path(), secrets.path());
        assert!(Local::claim(directory.path(), BASE, AGENT).is_err());
        assert!(local.still_current().is_ok());
        assert!(local.turn_lock().is_ok());
        let primary = Lane::Topic {
            topic_id: TOPIC,
            conversation_id: "one",
        };
        let extra = Lane::Topic {
            topic_id: "extra",
            conversation_id: "two",
        };
        let dm = Lane::Direct {
            peer_id: OWNER,
            conversation_id: "one",
        };
        let external = Lane::Direct {
            peer_id: "other",
            conversation_id: "three",
        };
        assert_eq!(local.may_read_worktree(primary, OWNER), cfg!(unix));
        assert_eq!(local.may_read_worktree(dm, OWNER), cfg!(unix));
        assert!(!local.may_read_worktree(primary, "other"));
        assert!(!local.may_read_worktree(extra, OWNER));
        assert!(!local.may_read_worktree(external, "other"));
        let generation = |seconds| Generation::Topic {
            participation_since: Utc.timestamp_opt(seconds, 0).unwrap(),
            grant_started_at: None,
        };
        let scope = local.scope(primary, generation(10), &Value::Null, OWNER);
        assert_eq!(
            scope,
            local.scope(primary, generation(10), &Value::Null, OWNER)
        );
        assert_ne!(
            scope,
            local.scope(extra, generation(10), &Value::Null, OWNER)
        );
        assert_ne!(
            scope,
            local.scope(primary, generation(30), &Value::Null, OWNER)
        );
        assert_ne!(
            scope,
            local.scope(primary, generation(10), &Value::Null, "other")
        );
        assert_ne!(
            local.scope(primary, generation(10), &Value::Null, "guest-one"),
            local.scope(primary, generation(10), &Value::Null, "guest-two")
        );
        local.config["harness"] = json!("jcode");
        assert_ne!(
            local.scope(primary, generation(10), &Value::Null, "guest-one"),
            local.scope(primary, generation(10), &Value::Null, "guest-two")
        );
        assert_ne!(
            scope,
            local.scope(
                dm,
                Generation::Direct {
                    membership_since: None
                },
                &Value::Null,
                OWNER
            )
        );
        let harness_state = local.harness_state(&scope).unwrap();
        assert!(harness_state.is_dir());
        #[cfg(windows)]
        {
            let renamed = harness_state.with_extension("moved");
            assert!(std::fs::rename(&*harness_state, &renamed).is_err());
            drop(harness_state);
        }
        assert!(local.harness_state("../other").is_err());
        drop(local);
        assert!(Local::claim(directory.path(), BASE, AGENT).is_ok());
    }
}
