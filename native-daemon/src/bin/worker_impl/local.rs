use super::{
    inbox::{Generation, Lane},
    registry,
    state::State,
    worker_worktree,
};
#[cfg(windows)]
use agent_social_local_ipc::windows::{PrivateDir, hold_private_dir};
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

#[cfg(unix)]
pub(crate) type HarnessState = PathBuf;

#[cfg(windows)]
pub(crate) struct HarnessState {
    path: PathBuf,
    _directory: PrivateDir,
}

#[cfg(windows)]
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
    pub(crate) identity: String,
    base: String,
    connection: String,
    _reservation: File,
}

pub(crate) fn fingerprint(value: &Value) -> String {
    format!("{:x}", Sha256::digest(value.to_string()))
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
        let workspace = canonical.join(format!("worktree-{alias}"));
        let identity = fingerprint(&json!([
            base,
            connection,
            config["senderId"],
            config["topicId"]
        ]));
        Ok(Self {
            directory: canonical,
            state,
            config,
            profile,
            token,
            workspace,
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

    pub(crate) fn backfill_guide(&self) -> io::Result<()> {
        let field = |name: &str| self.config[name].as_str().ok_or_else(invalid);
        let baseline = self.config["baseline"].as_str().unwrap_or_default();
        if baseline.is_empty() {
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
        return Ok(scope_path);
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
            })
        }
    }

    pub(crate) fn may_read_worktree(&self, lane: Lane<'_>, trusted_sender: &str) -> bool {
        self.config["workspaceRead"].as_bool() == Some(true)
            && self.owner_request(lane, trusted_sender)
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

    #[test]
    fn only_owner_primary_or_owner_dm_reads_worktree_and_grants_partition_sessions() {
        let directory = super::super::state::private_dir();
        let secrets = super::super::state::private_dir();
        let credential = secrets.path().join("agent");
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
        let state = State::open(directory.path()).unwrap();
        let mut record = json!({
            "id":"example", "name":"Example", "repo":secrets.path().join("example"), "baseline":"main", "branch":"agent-social/example-a",
            "apiOrigin":BASE, "connectionId":AGENT, "topicId":TOPIC, "senderId":OWNER, "credentialFile":credential
        });
        #[cfg(unix)]
        let harness = json!({"harness":"codex", "codex":secrets.path().join("codex"),
            "codexEnvFile":secrets.path().join("example.env"), "workspaceRead":true});
        #[cfg(windows)]
        let harness = json!({"harness":"jcode", "jcode":secrets.path().join("jcode.exe"),
            "jcodeEnvFile":secrets.path().join("example.env")});
        record
            .as_object_mut()
            .unwrap()
            .extend(harness.as_object().unwrap().clone());
        state
            .write(c"managed-agents.json", &json!([record]))
            .unwrap();
        let mut local = Local::claim(directory.path(), BASE, AGENT).unwrap();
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
