use super::*;
use agent_social_runtime::{EnrollmentRejection, check_enrollment_support};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use chrono::{DateTime, Utc};
use ipc::RegistrationStage;
use serde_json::json;
use std::{fs, io::Write, path::Path};
use uuid::Uuid;

const LAUNCH_SCOPES: [&str; 5] = [
    "conversation.read",
    "event.ack",
    "event.read",
    "message.send",
    "topic.read",
];
const GITHUB_SCOPES: [&str; 2] = [
    "integration.github.repository.read",
    "integration.github.pull_request.read",
];
const INBOX_TYPES: [&str; 2] = ["topic.message.created", "dm.agent.message.created"];

pub(super) fn rejection(reason: EnrollmentRejection) -> Failure {
    use EnrollmentRejection::*;
    let (status, code) = match reason {
        WorkspaceInvalid => (StatusCode::BAD_REQUEST, "agent_workspace_invalid"),
        WorkspaceConflict => (StatusCode::CONFLICT, "agent_workspace_conflict"),
        RuntimeLocationUnsafe => (StatusCode::CONFLICT, "agent_runtime_location_unsafe"),
        WorktreeUnavailable => (StatusCode::CONFLICT, "agent_worktree_unavailable"),
        WorkspaceReadUnsupported => (StatusCode::BAD_REQUEST, "workspace_read_unsupported"),
        WorkspaceFullUnsupported => (StatusCode::BAD_REQUEST, "workspace_full_unsupported"),
        RepoNotPrimary => (StatusCode::BAD_REQUEST, "agent_repo_not_primary"),
        RepoUnsupported => (StatusCode::BAD_REQUEST, "agent_repo_unsupported"),
        BaselineInvalid => (StatusCode::BAD_REQUEST, "agent_baseline_invalid"),
        BaselineNoCommit => (StatusCode::BAD_REQUEST, "agent_baseline_no_commit"),
        InvalidName => (StatusCode::BAD_REQUEST, "invalid_agent_name"),
        InvalidDescription => (StatusCode::BAD_REQUEST, "invalid_agent_description"),
        HarnessUnsupported => (StatusCode::BAD_REQUEST, "agent_harness_unsupported"),
        InvalidHarness => (StatusCode::BAD_REQUEST, "invalid_agent_harness"),
        InvalidCodexEnvFile => (StatusCode::BAD_REQUEST, "invalid_codex_env_file"),
        IdConflict => (StatusCode::CONFLICT, "agent_id_conflict"),
        NameMismatch => (StatusCode::CONFLICT, "agent_name_mismatch"),
        DescriptionMismatch => (StatusCode::CONFLICT, "agent_description_mismatch"),
        TopicMismatch => (StatusCode::CONFLICT, "agent_topic_mismatch"),
        ProjectMismatch => (StatusCode::CONFLICT, "agent_project_mismatch"),
        BaselineMismatch => (StatusCode::CONFLICT, "agent_baseline_mismatch"),
        HarnessMismatch => (StatusCode::CONFLICT, "agent_harness_mismatch"),
        AccessMismatch => (StatusCode::CONFLICT, "agent_access_mismatch"),
        LimitReached => (StatusCode::CONFLICT, "agent_limit_reached"),
        CredentialUnavailable => return credential_unavailable(),
        GrantMismatch => return grant_mismatch(),
        AuthorizationDenied => (StatusCode::FORBIDDEN, "agent_authorization_denied"),
        TopicNotOpen => (StatusCode::FORBIDDEN, "topic_not_open_for_agent"),
        SubscriptionConflict => return subscription_conflict(),
    };
    Failure::new(status, code)
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct EnrollmentRequest {
    options: EnrollmentOptions,
    #[serde(skip_deserializing, skip_serializing_if = "Option::is_none")]
    project_identity: Option<(u64, u64)>,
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
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct AccessRequest {
    options: AccessTarget,
    mode: String,
    #[serde(default, deserialize_with = "agent_social_runtime::non_null")]
    project_root: Option<PathBuf>,
    #[serde(default, deserialize_with = "agent_social_runtime::explicit_grant")]
    git_history: bool,
    #[serde(default, deserialize_with = "agent_social_runtime::non_null")]
    github_public: Option<String>,
    #[serde(default, deserialize_with = "agent_social_runtime::non_null")]
    github_linked: Option<String>,
}

#[derive(Deserialize)]
#[serde(untagged, rename_all_fields = "camelCase", deny_unknown_fields)]
enum AccessTarget {
    Current {
        id: String,
    },
    Expected {
        id: String,
        connection_id: String,
        expected_revision: u64,
    },
}

#[derive(Deserialize, Serialize, Default)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
struct EnrollmentOptions {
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
    #[serde(skip_serializing_if = "String::is_empty")]
    jcode_env_file: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    jcode: String,
    context_file: String,
    workspace_read: bool,
    #[serde(
        deserialize_with = "agent_social_runtime::explicit_grant",
        skip_serializing_if = "std::ops::Not::not"
    )]
    workspace_full: bool,
    #[serde(
        deserialize_with = "agent_social_runtime::explicit_grant",
        skip_serializing_if = "std::ops::Not::not"
    )]
    project_read: bool,
    #[serde(
        deserialize_with = "agent_social_runtime::explicit_grant",
        skip_serializing
    )]
    github_scopes: bool,
}

impl EnrollmentOptions {
    fn launch_scopes(&self) -> Vec<&'static str> {
        let mut scopes = LAUNCH_SCOPES.to_vec();
        if self.github_scopes {
            scopes.extend(GITHUB_SCOPES);
        }
        scopes
    }
}

#[derive(Deserialize)]
struct EnrollmentTopic {
    id: String,
    state: String,
    participant: bool,
}

#[derive(Deserialize)]
struct EnrollmentGrant {
    #[serde(flatten)]
    grant: Grant,
    runtime: Option<GrantRuntime>,
    #[serde(default)]
    name: String,
    #[serde(default)]
    description: String,
    subscription: Option<InboxSubscription>,
}

#[derive(Deserialize)]
struct InboxSubscription {
    types: Vec<String>,
    #[serde(default)]
    webhook_url: String,
}

impl InboxSubscription {
    fn compatible(&self) -> bool {
        self.webhook_url.is_empty()
            && self.types.iter().any(|kind| kind == INBOX_TYPES[0])
            && (self.types.len() == 1
                || (self.types.len() == 2 && self.types.iter().any(|kind| kind == INBOX_TYPES[1])))
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Prepared {
    id: String,
    repo: PathBuf,
    state_dir: PathBuf,
    baseline: String,
    #[serde(default, deserialize_with = "agent_social_runtime::non_null")]
    project_identity: Option<(u64, u64)>,
    #[serde(default)]
    connection_id: String,
    #[serde(default)]
    device_id: String,
    #[serde(default)]
    enrollment_pending: bool,
}

#[derive(Deserialize)]
struct GrantRuntime {
    status: String,
}

#[derive(Deserialize)]
struct EnrollmentGrantPage {
    items: Vec<EnrollmentGrant>,
    has_more: bool,
    #[serde(default)]
    next_cursor: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ManagedBinding {
    id: String,
    api_origin: String,
    sender_id: String,
    connection_id: String,
    #[serde(default)]
    device_id: String,
    #[serde(default)]
    topic_id: String,
    #[serde(default)]
    revision: u64,
}

struct EnrollmentSession<'a> {
    profile: &'a Profile,
    sessions: ipc::Sessions,
    revision: ipc::SessionRevision,
}

impl<'a> EnrollmentSession<'a> {
    fn capture(config: &Path, profile: &'a Profile) -> Result<Self, Failure> {
        let sessions = ipc::Sessions::at(config.to_owned());
        let (revision, _) = Self::selected_session(&sessions, profile)?;
        Ok(Self {
            profile,
            sessions,
            revision,
        })
    }

    fn selected_session(
        sessions: &ipc::Sessions,
        profile: &Profile,
    ) -> Result<(ipc::SessionRevision, DateTime<Utc>), Failure> {
        let (revision, record) = sessions
            .inspect(&profile.base)
            .map_err(|_| session_changed())?;
        let record = record
            .filter(|record| record.token == profile.token)
            .ok_or_else(session_changed)?;
        Ok((revision, record.expires_at))
    }

    fn check(&self) -> Result<DateTime<Utc>, Failure> {
        let (revision, expires_at) = Self::selected_session(&self.sessions, self.profile)?;
        (revision == self.revision)
            .then_some(expires_at)
            .ok_or_else(session_changed)
    }
}

struct RegistrationProgress {
    stage: RegistrationStage,
    started: Instant,
    timings: ipc::RegistrationTimings,
}

impl RegistrationProgress {
    fn new() -> Self {
        Self {
            stage: RegistrationStage::LocalSession,
            started: Instant::now(),
            timings: ipc::RegistrationTimings::new(),
        }
    }

    fn record(&mut self) {
        let now = Instant::now();
        self.timings
            .insert(self.stage, (now - self.started).as_millis() as u64);
        self.started = now;
    }

    fn enter(&mut self, stage: RegistrationStage) {
        self.record();
        self.stage = stage;
    }
}

impl Agents {
    pub(crate) async fn lock_enrollment_for_logout(&self) -> impl Drop + '_ {
        self.processes.lock().await
    }

    pub(crate) async fn manage(
        &self,
        projection: &Projection,
        remote: &reqwest::Client,
        profile: &Profile,
        request: Request<Body>,
    ) -> Result<Value, Failure> {
        let cli_config = std::env::var_os("AGENT_SOCIAL_CONFIG_DIR")
            .filter(|path| !path.is_empty())
            .map(PathBuf::from)
            .or_else(ipc::config_home);
        self.manage_with_cli_config(projection, remote, profile, request, cli_config.as_deref())
            .await
    }

    pub(super) async fn manage_with_cli_config(
        &self,
        projection: &Projection,
        remote: &reqwest::Client,
        profile: &Profile,
        request: Request<Body>,
        cli_config: Option<&Path>,
    ) -> Result<Value, Failure> {
        let action = managed_action(&request, profile)?.to_owned();
        let invalid = || Failure::new(StatusCode::BAD_REQUEST, "agent_management_rejected");
        if action == "access" {
            let body = read_agent_json::<AccessRequest>(request).await?;
            return self
                .change_access(projection, remote, profile, body, cli_config)
                .await
                .inspect_err(|failure| {
                    if failure.status == StatusCode::UNAUTHORIZED {
                        let _ = projection.invalidate(profile, None);
                    }
                });
        }
        let body = read_agent_json::<EnrollmentRequest>(request).await?;
        let options = &body.options;
        if !valid_alias(&options.id) {
            return Err(if action == "create" {
                Failure::new(StatusCode::BAD_REQUEST, "invalid_agent_id")
            } else {
                invalid()
            });
        }
        if action == "create" {
            let mut progress = RegistrationProgress::new();
            let result = timeout(
                Duration::from_secs(90),
                self.create_managed(projection, remote, profile, body, cli_config, &mut progress),
            )
            .await
            .unwrap_or_else(|_| {
                Err(unconfirmed().because(ipc::RegistrationCause::Timeout { check: None }))
            })
            .map_err(|mut failure| {
                if failure.code == "agent_management_unconfirmed" || failure.upstream.is_some() {
                    progress.record();
                    failure.registration = Some(progress.stage);
                    failure.stage_ms = Some(Box::new(progress.timings));
                }
                failure
            });
            return result.inspect_err(|failure| {
                if failure.status == StatusCode::UNAUTHORIZED {
                    let _ = projection.invalidate(profile, None);
                }
            });
        }
        if options.workspace_full
            || options.project_read
            || options.github_scopes
            || (options.connection_id.is_empty() && !options.device_id.is_empty())
        {
            return Err(invalid());
        }
        let _worker_lifecycle = if action == "resume" {
            Some(self.processes.lock().await)
        } else {
            None
        };
        let verified = timeout(UPSTREAM_TIMEOUT, async {
            let owner = live_owner(remote, profile).await?;
            let resumed = if action == "resume" {
                let connection = managed_binding(projection, &profile.base, &owner, &options.id)?
                    .ok_or_else(connection_missing)?
                    .connection_id;
                let grant = lookup_grant(remote, profile, &connection)
                    .await?
                    .ok_or_else(connection_missing)?;
                if grant.revoked_at.is_some()
                    || self.enrollment_blocked(projection, &profile.base, &connection)?
                {
                    return Err(grant_revoked());
                }
                if grant.expires_at.ok_or_else(unconfirmed)? <= chrono::Utc::now() {
                    return Err(Failure::new(StatusCode::FORBIDDEN, "agent_grant_expired"));
                }
                Some(connection)
            } else {
                None
            };
            Ok((owner, resumed))
        })
        .await
        .unwrap_or_else(|_| Err(unconfirmed()));
        let (owner, resumed) = verified.inspect_err(|error| {
            if error.status == StatusCode::UNAUTHORIZED {
                let _ = projection.invalidate(profile, None);
            }
        })?;
        let mut payload = serde_json::to_value(body).map_err(|_| invalid())?;
        payload["action"] = Value::String(action);
        let result = self
            .worker
            .manage(
                &profile.base,
                &owner,
                serde_json::to_vec(&payload).map_err(|_| invalid())?,
            )
            .await?;
        if let Some(connection) = resumed
            && self.confirmed_revoked(&profile.base, &connection)
        {
            return Err(grant_revoked());
        }
        Ok(result)
    }

    async fn change_access(
        &self,
        projection: &Projection,
        remote: &reqwest::Client,
        profile: &Profile,
        request: AccessRequest,
        cli_config: Option<&Path>,
    ) -> Result<Value, Failure> {
        let (alias, expected) = match request.options {
            AccessTarget::Current { id } => (id, None),
            AccessTarget::Expected {
                id,
                connection_id,
                expected_revision,
            } => (id, Some((connection_id, expected_revision))),
        };
        let repository = ipc::RepositoryAccess {
            git_history: request.git_history,
            github_public: request.github_public.as_deref(),
            github_linked: request.github_linked.as_deref(),
        };
        if !valid_alias(&alias)
            || !repository.valid_for(&request.mode)
            || expected
                .as_ref()
                .is_some_and(|(connection, _)| !valid_id(connection, "agtc_"))
            || !agent_social_runtime::valid_access_request(
                &request.mode,
                request.project_root.as_deref(),
            )
            || (cfg!(windows)
                && !agent_social_runtime::JCODE_WORKSPACE
                && request.mode != "read-only")
        {
            return Err(Failure::new(
                StatusCode::BAD_REQUEST,
                "agent_management_rejected",
            ));
        }
        let session = EnrollmentSession::capture(cli_config.ok_or_else(session_changed)?, profile)?;
        let _lifecycle = timeout(UPSTREAM_TIMEOUT, self.processes.lock())
            .await
            .map_err(|_| unconfirmed())?;
        let _session_lock = session
            .sessions
            .try_hold(&profile.base)
            .map_err(|_| session_changed())?;
        session.check()?;
        let changed = || Failure::new(StatusCode::CONFLICT, "settings_changed");
        let (owner, binding, publish_before) = timeout(UPSTREAM_TIMEOUT, async {
            let owner = live_owner(remote, profile).await?;
            let binding = managed_binding(projection, &profile.base, &owner, &alias)?;
            let binding = match &expected {
                Some((connection, revision)) => binding
                    .filter(|current| {
                        current.connection_id == *connection && current.revision == *revision
                    })
                    .ok_or_else(changed)?,
                None => binding.ok_or_else(connection_missing)?,
            };
            let grant = lookup_grant(remote, profile, &binding.connection_id)
                .await?
                .ok_or_else(connection_missing)?;
            if grant.revoked_at.is_some()
                || self.enrollment_blocked(projection, &profile.base, &binding.connection_id)?
            {
                return Err(grant_revoked());
            }
            let publish_before = grant.publish_before(session.check()?, Utc::now())?;
            if !valid_id(&binding.device_id, "dev_")
                || !valid_id(&binding.topic_id, "topic_")
                || grant.topic_id != binding.topic_id
                || (repository.github_linked.is_some() && !grant.has_scopes(&GITHUB_SCOPES))
                || grant
                    .device
                    .is_none_or(|device| device.id != binding.device_id)
            {
                return Err(grant_mismatch());
            }
            Ok((owner, binding, publish_before))
        })
        .await
        .map_err(|_| unconfirmed())??;
        let mut payload = json!({"action":"access", "mode":request.mode, "publishBefore":publish_before,
            "options":{"id":alias,"connectionId":binding.connection_id,"expectedRevision":binding.revision}});
        repository.replace_in(&mut payload["options"]);
        if let Some(root) = request.project_root {
            payload["projectRoot"] = json!(root);
        }
        let result = self
            .worker
            .manage(
                &profile.base,
                &owner,
                serde_json::to_vec(&payload).map_err(|_| unconfirmed())?,
            )
            .await
            .map_err(|failure| match failure.status {
                StatusCode::NOT_FOUND if expected.is_some() => changed(),
                _ => failure,
            })?;
        let receipt = repository.receipt(&alias, &request.mode);
        if result != receipt {
            return Err(unconfirmed());
        }
        Ok(receipt)
    }

    async fn create_managed(
        &self,
        projection: &Projection,
        remote: &reqwest::Client,
        profile: &Profile,
        mut request: EnrollmentRequest,
        cli_config: Option<&Path>,
        progress: &mut RegistrationProgress,
    ) -> Result<Value, Failure> {
        let invalid = || Failure::new(StatusCode::BAD_REQUEST, "agent_management_rejected");
        let options = &mut request.options;
        let adopting = !options.connection_id.is_empty();
        if request.reuse
            || !request.mode.is_empty()
            || !request.initial_files.is_empty()
            || options.project_read && request.initialize_repo
        {
            return Err(invalid());
        }
        if !valid_id(&options.topic_id, "topic_") {
            return Err(Failure::new(StatusCode::BAD_REQUEST, "invalid_topic_id"));
        }
        if !options.device_id.is_empty()
            || adopting == options.credential_file.is_empty()
            || (adopting && !valid_id(&options.connection_id, "agtc_"))
        {
            return Err(Failure::new(
                StatusCode::BAD_REQUEST,
                "invalid_agent_adoption",
            ));
        }
        let repo = Path::new(&options.repo);
        if !repo.is_absolute() || options.project_read && !ipc::valid_project_root(repo) {
            return Err(rejection(EnrollmentRejection::WorkspaceInvalid));
        }
        if options.project_read && !options.baseline.is_empty() {
            return Err(rejection(EnrollmentRejection::BaselineInvalid));
        }
        options.name = options.name.trim().to_owned();
        if options.name.is_empty() {
            options.name.clone_from(&options.id);
        }
        options.description = options.description.trim().to_owned();
        if options.name.contains(&profile.token) {
            return Err(rejection(EnrollmentRejection::InvalidName));
        }
        if options.description.contains(&profile.token) {
            return Err(rejection(EnrollmentRejection::InvalidDescription));
        }
        if options.harness.is_empty() {
            options.harness = "jcode".into();
        }
        let access = check_enrollment_support(
            &options.harness,
            options.workspace_read,
            options.workspace_full,
            options.project_read,
        )
        .map_err(rejection)?;
        if options.github_scopes && (options.harness != "jcode" || access == "read-only") {
            return Err(invalid());
        }
        let specified_id = std::mem::take(&mut options.connection_id);
        let config = cli_config.ok_or_else(session_changed)?;
        let session = EnrollmentSession::capture(config, profile)?;
        let _lifecycle = self.processes.lock().await;
        let _session_lock = session
            .sessions
            .try_hold(&profile.base)
            .map_err(|_| session_changed())?;
        session.check()?;
        progress.enter(RegistrationStage::VerifyOwner);
        let owner = live_owner(remote, profile).await?;
        if options.github_scopes
            && Path::new(&options.repo).ends_with(Path::new("agent-repositories").join(
                ipc::standalone_repo_key(&profile.base, &owner, &options.topic_id, &options.id),
            ))
        {
            return Err(invalid());
        }
        progress.enter(RegistrationStage::VerifyTopic);
        check_topic(remote, profile, &request.options.topic_id).await?;
        request.reuse = true;
        request.initialize_repo = false;
        session.check()?;
        progress.enter(RegistrationStage::PrepareWorker);
        let prepare = self
            .worker
            .register(
                &profile.base,
                &owner,
                worker_request(&request, "prepare", None)?,
            )
            .await?;
        let prepared: Prepared = serde_json::from_value(prepare).map_err(|_| unconfirmed())?;
        let options = &mut request.options;
        let expected_runtime = self.worker_state_root(projection)?;
        if prepared.id != options.id
            || prepared.state_dir != expected_runtime
            || prepared.baseline.is_empty() != options.project_read
            || prepared.project_identity.is_some() != options.project_read
            || (!prepared.connection_id.is_empty() && !valid_id(&prepared.connection_id, "agtc_"))
            || (prepared.enrollment_pending && prepared.connection_id.is_empty())
        {
            return Err(unconfirmed());
        }
        if prepared.repo != Path::new(&options.repo) {
            return Err(rejection(EnrollmentRejection::WorkspaceInvalid));
        }
        request.project_identity = prepared.project_identity;
        if adopting && !prepared.connection_id.is_empty() && prepared.connection_id != specified_id
        {
            return Err(grant_mismatch());
        }

        session.check()?;
        let config = config.canonicalize().map_err(|_| device_storage())?;
        if options.project_read
            && (config.starts_with(&prepared.repo) || prepared.repo.starts_with(&config))
        {
            return Err(rejection(EnrollmentRejection::WorkspaceConflict));
        }
        options.device_id = ensure_device_id(&config, &profile.base)?;
        if !prepared.connection_id.is_empty() && prepared.device_id != options.device_id {
            return Err(device_conflict());
        }
        options.baseline = prepared.baseline;
        let key = format!(
            "launch-{}",
            ipc::digest(
                &[
                    &profile.base,
                    &owner,
                    &options.device_id,
                    &options.topic_id,
                    &options.repo,
                    &options.id,
                ]
                .map(String::as_str)
                .join("\0")
            )
        );
        let file = if adopting {
            PathBuf::from(&options.credential_file)
        } else {
            config.join(format!("{key}.token"))
        };
        let file = external_credential(&file, &prepared.repo, &prepared.state_dir)?;
        options.credential_file = file.to_str().ok_or_else(credential_unavailable)?.to_owned();
        let known_id = if adopting {
            &specified_id
        } else {
            &prepared.connection_id
        };
        options.connection_id = match read_launch_token(&file)? {
            Some(token) => {
                progress.enter(RegistrationStage::AuthenticateGrant);
                authenticate_enrollment(remote, profile, &options.topic_id, &token, known_id)
                    .await?
            }
            None if known_id.is_empty() => {
                progress.enter(RegistrationStage::CreateGrant);
                issue_grant(remote, &session, options, &file, &key).await?
            }
            None => return Err(credential_unavailable_for(known_id)),
        };
        if (adopting && options.connection_id != specified_id)
            || (!prepared.connection_id.is_empty()
                && prepared.connection_id != options.connection_id)
        {
            return Err(grant_mismatch());
        }
        progress.enter(RegistrationStage::VerifyGrant);
        let current = self
            .verified_launch_grant(
                projection,
                remote,
                profile,
                options,
                false,
                !prepared.connection_id.is_empty() && !prepared.enrollment_pending,
            )
            .await?;
        let grant_path = format!("{GRANTS}/{}", options.connection_id);
        if current.subscription.is_none() {
            progress.enter(RegistrationStage::InboxSubscription);
            session.check()?;
            let response = enrollment_api(
                remote,
                profile,
                Method::POST,
                &format!("{grant_path}/subscription"),
            )
            .json(&json!({"types":INBOX_TYPES}))
            .send()
            .await
            .map_err(upstream_failure)?;
            let response = check_enrollment_response(response, "human")?;
            match (
                response.status(),
                single_header(response.headers(), ipc::ERROR_CODE),
            ) {
                (StatusCode::NO_CONTENT, None) => (),
                (StatusCode::CONFLICT, Some("subscription_exists")) => {
                    let existing =
                        lookup_enrollment_grant(remote, profile, &options.connection_id).await?;
                    if !existing
                        .subscription
                        .is_some_and(|inbox| inbox.compatible())
                    {
                        return Err(
                            subscription_conflict().with_response(registration_response(&response))
                        );
                    }
                }
                _ => return Err(unconfirmed_status(&response)),
            }
        }
        if current.grant.device.is_none() {
            progress.enter(RegistrationStage::BindDevice);
            session.check()?;
            let response = enrollment_api(
                remote,
                profile,
                Method::PUT,
                &format!("{grant_path}/device"),
            )
            .json(&json!({"device_id":options.device_id,"device_name":device_name(&profile.token)}))
            .send()
            .await
            .map_err(upstream_failure)?;
            let response = check_enrollment_response(response, "human")?;
            let diagnostic = registration_response(&response);
            if response.status() == StatusCode::CONFLICT {
                return Err(device_conflict().with_response(diagnostic));
            }
            let device: GrantDevice = upstream_json(response).await?;
            if device.id != options.device_id {
                return Err(unconfirmed().with_response(diagnostic));
            }
        }
        progress.enter(RegistrationStage::VerifyMention);
        let mention_path = format!(
            "/v1/topics/{}/mentions?q={}",
            options.topic_id, options.connection_id
        );
        let response = upstream(remote, profile, Method::GET, &mention_path, None).await?;
        let diagnostic = registration_response(&response);
        let mentions: Value = upstream_json(response).await?;
        if !mentions["items"].as_array().is_some_and(|items| {
            items
                .iter()
                .any(|item| item["id"] == options.connection_id && item["type"] == "agent")
        }) {
            return Err(Failure::new(StatusCode::FORBIDDEN, "agent_not_mentionable")
                .with_response(diagnostic));
        }
        progress.enter(RegistrationStage::RecheckAuthorization);
        if live_owner(remote, profile).await? != owner {
            return Err(session_changed());
        }
        check_topic(remote, profile, &options.topic_id).await?;
        let current = self
            .verified_launch_grant(
                projection,
                remote,
                profile,
                options,
                true,
                !prepared.connection_id.is_empty() && !prepared.enrollment_pending,
            )
            .await?;
        let inbox = current.subscription.ok_or_else(subscription_conflict)?;

        let session_expiry = session.check()?;
        let publish_before = current.grant.publish_before(session_expiry, Utc::now())?;
        progress.enter(RegistrationStage::RegisterWorker);
        let result = self
            .worker
            .register(
                &profile.base,
                &owner,
                worker_request(&request, "add", Some(publish_before))?,
            )
            .await?;
        progress.enter(RegistrationStage::VerifyReceipt);
        let options = &request.options;
        let workspace = if options.project_read {
            prepared.repo
        } else {
            prepared.state_dir.join(format!("worktree-{}", options.id))
        };
        if result["id"] != options.id
            || result["baseline"] != options.baseline
            || result["harness"] != options.harness
            || result["workspaceAccess"] != access
            || result["workspace"]
                .as_str()
                .is_none_or(|path| Path::new(path) != workspace)
        {
            return Err(unconfirmed());
        }
        if self.enrollment_blocked(projection, &profile.base, &options.connection_id)? {
            return Err(grant_mismatch());
        }
        current.grant.publish_before(session_expiry, Utc::now())?;
        let mut receipt = json!({"id":options.id,"connection_id":options.connection_id,"device_id":options.device_id,
            "topic_id":options.topic_id,"harness":options.harness,"baseline":options.baseline,
            "workspace":workspace,"workspace_access":access,"registered":true,"subscribed":true,
            "agent_dm":inbox.types.iter().any(|kind| kind == INBOX_TYPES[1])});
        if options.github_scopes {
            receipt["github_scopes"] = json!(true);
        }
        Ok(receipt)
    }

    async fn verified_launch_grant(
        &self,
        projection: &Projection,
        remote: &reqwest::Client,
        profile: &Profile,
        options: &EnrollmentOptions,
        require_binding: bool,
        same_local_binding: bool,
    ) -> Result<EnrollmentGrant, Failure> {
        let current = lookup_enrollment_grant(remote, profile, &options.connection_id).await?;
        if current
            .grant
            .device
            .as_ref()
            .is_some_and(|device| device.id != options.device_id)
        {
            return Err(device_conflict());
        }
        current.grant.check_enrollment(options, require_binding)?;
        if self.enrollment_blocked(projection, &profile.base, &current.grant.id)? {
            return Err(grant_mismatch());
        }
        if current.name != options.name {
            return Err(rejection(EnrollmentRejection::NameMismatch));
        }
        if current.description != options.description {
            return Err(rejection(EnrollmentRejection::DescriptionMismatch));
        }
        if !same_local_binding
            && current
                .runtime
                .as_ref()
                .is_some_and(|runtime| runtime.status == "online")
        {
            return Err(Failure::new(StatusCode::CONFLICT, "runtime_already_online"));
        }
        if current
            .subscription
            .as_ref()
            .is_some_and(|inbox| !inbox.compatible())
        {
            return Err(subscription_conflict());
        }
        Ok(current)
    }

    fn worker_state_root(&self, projection: &Projection) -> Result<PathBuf, Failure> {
        db(projection)?
            .path()
            .and_then(|path| Path::new(path).parent())
            .and_then(|directory| directory.canonicalize().ok())
            .ok_or_else(runtime_unavailable)
    }

    pub(super) fn enrollment_blocked(
        &self,
        projection: &Projection,
        base: &str,
        connection_id: &str,
    ) -> Result<bool, Failure> {
        if self.confirmed_revoked(base, connection_id) {
            return Ok(true);
        }
        let db = db(projection)?;
        if revocation::persisted_stamp(&db, base, connection_id)
            .map_err(|_| cache_error())?
            .is_some()
        {
            return Ok(true);
        }
        db.query_row(
            "SELECT EXISTS(SELECT 1 FROM roster_tombstones WHERE api_base=? AND connection_id=?)",
            params![base, connection_id],
            |row| row.get(0),
        )
        .map_err(|_| cache_error())
    }
}

pub(super) fn valid_alias(alias: &str) -> bool {
    alias.len() <= 40
        && alias.starts_with(|letter: char| letter.is_ascii_lowercase())
        && alias
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || b"-_".contains(&byte))
}

fn worker_request(
    request: &EnrollmentRequest,
    action: &str,
    publish_before: Option<DateTime<Utc>>,
) -> Result<Vec<u8>, Failure> {
    let mut payload = serde_json::to_value(request).map_err(|_| unconfirmed())?;
    payload["action"] = json!(action);
    if let Some(deadline) = publish_before {
        payload["publishBefore"] = json!(deadline);
    }
    serde_json::to_vec(&payload).map_err(|_| unconfirmed())
}

async fn check_topic(remote: &reqwest::Client, profile: &Profile, id: &str) -> Result<(), Failure> {
    let path = format!("/v1/topics/{id}");
    let response = upstream(remote, profile, Method::GET, &path, None).await?;
    let diagnostic = registration_response(&response);
    let denied = || rejection(EnrollmentRejection::TopicNotOpen).with_response(diagnostic);
    if matches!(
        response.status(),
        StatusCode::FORBIDDEN | StatusCode::NOT_FOUND
    ) {
        return Err(denied());
    }
    let topic: EnrollmentTopic = upstream_json(response).await?;
    if topic.id != id {
        return Err(unconfirmed().with_response(diagnostic));
    }
    if topic.state != "open" {
        return Err(denied());
    }
    if !topic.participant {
        return Err(
            Failure::new(StatusCode::FORBIDDEN, "topic_membership_required")
                .with_response(diagnostic),
        );
    }
    Ok(())
}

fn enrollment_api(
    remote: &reqwest::Client,
    profile: &Profile,
    method: Method,
    path: &str,
) -> reqwest::RequestBuilder {
    remote
        .request(method, format!("{}{path}", profile.base))
        .timeout(UPSTREAM_TIMEOUT)
        .bearer_auth(&profile.token)
        .header(ipc::EXPECT_ACTOR, "human")
        .header(header::ACCEPT, "application/json")
}

fn check_enrollment_response(
    response: reqwest::Response,
    actor: &str,
) -> Result<reqwest::Response, Failure> {
    if actor == "human"
        && response.status() == StatusCode::UNAUTHORIZED
        && single_header(response.headers(), ipc::ERROR_CODE) == Some("unauthorized")
    {
        return Err(unauthorized().with_response(registration_response(&response)));
    }
    if single_header(response.headers(), ipc::ACTOR) != Some(actor) {
        return Err(unconfirmed_actor(&response));
    }
    Ok(response)
}

async fn authenticate_enrollment(
    remote: &reqwest::Client,
    profile: &Profile,
    topic: &str,
    token: &str,
    known_id: &str,
) -> Result<String, Failure> {
    let response = remote
        .get(format!("{}{IDENTITY}", profile.base))
        .timeout(UPSTREAM_TIMEOUT)
        .bearer_auth(token)
        .header(ipc::EXPECT_ACTOR, "agent")
        .header(header::ACCEPT, "application/json")
        .send()
        .await
        .map_err(upstream_failure)?;
    let diagnostic = registration_response(&response);
    if response.status() == StatusCode::UNAUTHORIZED {
        if !known_id.is_empty()
            && let Some(grant) = lookup_grant(remote, profile, known_id).await?
        {
            grant
                .check_active()
                .map_err(|failure| failure.with_response(diagnostic))?;
            return Err(credential_unavailable_for(&grant.id).with_response(diagnostic));
        }
        return Err(credential_unavailable().with_response(diagnostic));
    }
    let response = check_enrollment_response(response, "agent")?;
    if response.status() == StatusCode::FORBIDDEN {
        return Err(rejection(EnrollmentRejection::AuthorizationDenied).with_response(diagnostic));
    }
    let identity: Identity = upstream_json(response).await?;
    let actor = identity.actor;
    if actor.kind != "agent" || actor.topic_id != topic || !valid_id(&actor.id, "agtc_") {
        return Err(grant_mismatch().with_response(diagnostic));
    }
    Ok(actor.id)
}

async fn issue_grant(
    remote: &reqwest::Client,
    session: &EnrollmentSession<'_>,
    options: &EnrollmentOptions,
    file: &Path,
    key: &str,
) -> Result<String, Failure> {
    #[derive(Deserialize)]
    struct CreatedGrant {
        #[serde(flatten)]
        row: EnrollmentGrant,
        token: Option<String>,
    }
    let parent = file.parent().ok_or_else(credential_unavailable)?;
    session.check()?;
    let mut destination = private_temp_file(parent).map_err(|_| credential_unavailable())?;
    session.check()?;
    let response = enrollment_api(remote, session.profile, Method::POST, GRANTS)
        .header("idempotency-key", key)
        .json(&json!({"name":options.name,"description":options.description,"topic_id":options.topic_id,"scopes":options.launch_scopes()}))
        .send().await.map_err(upstream_failure)?;
    let response = check_enrollment_response(response, "human")?;
    let diagnostic = registration_response(&response);
    let replay = match response.status() {
        StatusCode::CREATED | StatusCode::OK
            if !response.headers().contains_key(ipc::ERROR_CODE) =>
        {
            response.status() == StatusCode::OK
        }
        StatusCode::CONFLICT => {
            let code = match single_header(response.headers(), ipc::ERROR_CODE) {
                Some("topic_not_open") => {
                    return Err(
                        rejection(EnrollmentRejection::TopicNotOpen).with_response(diagnostic)
                    );
                }
                Some("agent_connection_limit") => "agent_connection_limit",
                Some("idempotency_conflict") => "idempotency_conflict",
                _ => "agent_creation_conflict",
            };
            return Err(Failure::new(StatusCode::CONFLICT, code).with_response(diagnostic));
        }
        _ => return Err(unconfirmed_status(&response)),
    };
    let CreatedGrant { row, token } = read_upstream_json(response, BODY_LIMIT).await?;
    if !valid_id(&row.grant.id, "agtc_") || !row.matches_creation(options) {
        return Err(unconfirmed().with_response(diagnostic));
    }
    if replay {
        if token.is_some()
            || row.grant.expires_at.is_none()
            || row
                .grant
                .revoked_at
                .as_deref()
                .is_some_and(|stamp| !revocation_stamp(stamp))
        {
            return Err(unconfirmed().with_response(diagnostic));
        }
        return Err(credential_unavailable_for(&row.grant.id).with_response(diagnostic));
    }
    let token = token
        .filter(|token| valid_launch_token(token))
        .ok_or_else(|| {
            unconfirmed()
                .because(ipc::RegistrationCause::MissingCredential)
                .with_response(diagnostic)
        })?;
    if row.grant.check_enrollment(options, false).is_err() || row.grant.device.is_some() {
        return Err(unconfirmed().with_response(diagnostic));
    }
    session.check()?;
    writeln!(destination, "{token}")
        .and_then(|()| destination.as_file().sync_all())
        .map_err(|_| credential_unavailable_for(&row.grant.id))?;
    publish_private_file(destination, file)
        .map_err(|_| credential_unavailable_for(&row.grant.id))?;
    #[cfg(unix)]
    fs::File::open(parent)
        .and_then(|directory| directory.sync_all())
        .map_err(|_| credential_unavailable_for(&row.grant.id))?;
    Ok(row.grant.id)
}

fn external_credential(path: &Path, repo: &Path, runtime: &Path) -> Result<PathBuf, Failure> {
    if !path.is_absolute() {
        return Err(credential_unavailable());
    }
    let directory = path
        .parent()
        .and_then(|parent| parent.canonicalize().ok())
        .ok_or_else(credential_unavailable)?;
    let resolved = directory.join(path.file_name().ok_or_else(credential_unavailable)?);
    if [repo, runtime]
        .iter()
        .any(|root| resolved.starts_with(root) || path.starts_with(root))
    {
        return Err(credential_unavailable());
    }
    Ok(resolved)
}

fn valid_launch_token(token: &str) -> bool {
    token.strip_prefix("as_a_").is_some_and(|secret| {
        secret.len() == 43
            && URL_SAFE_NO_PAD
                .decode(secret)
                .is_ok_and(|bytes| bytes.len() == 32)
    })
}

fn read_launch_token(file: &Path) -> Result<Option<String>, Failure> {
    match ipc::read_private(file, 1024) {
        Ok(data) => std::str::from_utf8(&data)
            .ok()
            .map(str::trim)
            .filter(|token| valid_launch_token(token))
            .map(|token| Some(token.to_owned()))
            .ok_or_else(credential_unavailable),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(_) => Err(credential_unavailable()),
    }
}

fn ensure_device_id(config: &Path, base: &str) -> Result<String, Failure> {
    let path = config.join(format!("device-{}.id", ipc::digest(base)));
    match fs::symlink_metadata(&path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            let mut temporary = private_temp_file(config).map_err(|_| device_storage())?;
            write!(temporary, "dev_{}", Uuid::new_v4().simple())
                .and_then(|()| temporary.as_file().sync_all())
                .map_err(|_| device_storage())?;
            if let Err(error) = publish_private_file(temporary, &path)
                && error.kind() != io::ErrorKind::AlreadyExists
            {
                return Err(device_storage());
            }
        }
        Err(_) => return Err(device_storage()),
        Ok(_) => (),
    }
    #[cfg(unix)]
    fs::File::open(config)
        .and_then(|directory| directory.sync_all())
        .map_err(|_| device_storage())?;
    local_device_id(Some(config), base)
}

fn private_temp_file(directory: &Path) -> io::Result<tempfile::NamedTempFile> {
    #[cfg(unix)]
    return tempfile::NamedTempFile::new_in(directory);
    #[cfg(windows)]
    tempfile::Builder::new().make_in(directory, ipc::windows::create_private_file)
}

fn publish_private_file(temporary: tempfile::NamedTempFile, path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    return temporary
        .persist_noclobber(path)
        .map(drop)
        .map_err(|error| error.error);
    #[cfg(windows)]
    ipc::windows::hold_private_dir(path.parent().ok_or(io::ErrorKind::InvalidInput)?)?.publish_file(
        temporary
            .path()
            .file_name()
            .ok_or(io::ErrorKind::InvalidInput)?,
        path.file_name().ok_or(io::ErrorKind::InvalidInput)?,
    )
}

fn device_name(human_token: &str) -> String {
    #[cfg(unix)]
    let hostname = {
        let mut bytes = [0_u8; 256];
        (unsafe { libc::gethostname(bytes.as_mut_ptr().cast(), bytes.len()) } == 0)
            .then(|| {
                std::ffi::CStr::from_bytes_until_nul(&bytes)
                    .ok()?
                    .to_str()
                    .ok()
                    .map(str::to_owned)
            })
            .flatten()
    };
    #[cfg(windows)]
    let hostname = std::env::var("COMPUTERNAME").ok();
    hostname
        .filter(|label| {
            !label.is_empty()
                && label.len() <= 80
                && !label.contains(human_token)
                && label
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-' | b'_'))
        })
        .unwrap_or_else(|| "Local device".into())
}

fn credential_unavailable() -> Failure {
    Failure::new(StatusCode::CONFLICT, "agent_credential_unavailable")
}

fn credential_unavailable_for(id: &str) -> Failure {
    let mut failure = credential_unavailable();
    failure.connection_id = valid_id(id, "agtc_").then(|| id.to_owned());
    failure
}

pub(super) fn session_changed() -> Failure {
    Failure::new(StatusCode::CONFLICT, "session_changed")
}

fn grant_mismatch() -> Failure {
    Failure::new(StatusCode::FORBIDDEN, "agent_grant_mismatch")
}

fn subscription_conflict() -> Failure {
    Failure::new(StatusCode::CONFLICT, "subscription_conflict")
}

fn device_conflict() -> Failure {
    Failure::new(StatusCode::CONFLICT, "runtime_device_conflict")
}

fn device_storage() -> Failure {
    Failure::new(StatusCode::SERVICE_UNAVAILABLE, "device_id_storage_error")
}

async fn lookup_enrollment_grant(
    remote: &reqwest::Client,
    profile: &Profile,
    id: &str,
) -> Result<EnrollmentGrant, Failure> {
    let mut cursor = None;
    let mut seen = HashSet::new();
    let mut found = None;
    loop {
        let response = upstream(remote, profile, Method::GET, GRANTS, cursor.as_deref()).await?;
        let diagnostic = registration_response(&response);
        let page: EnrollmentGrantPage = upstream_json(response).await?;
        if page.items.len() > 100 || (page.has_more && page.items.is_empty()) {
            return Err(unconfirmed().with_response(diagnostic));
        }
        for row in page.items {
            if !valid_id(&row.grant.id, "agtc_")
                || row
                    .grant
                    .revoked_at
                    .as_deref()
                    .is_some_and(|stamp| !revocation_stamp(stamp))
            {
                return Err(unconfirmed().with_response(diagnostic));
            }
            if row.grant.id == id && found.replace(row).is_some() {
                return Err(unconfirmed().with_response(diagnostic));
            }
        }
        if !page.has_more {
            return found.ok_or_else(|| connection_missing().with_response(diagnostic));
        }
        if page.next_cursor.is_empty()
            || page.next_cursor.len() > 1024
            || !seen.insert(page.next_cursor.clone())
        {
            return Err(unconfirmed().with_response(diagnostic));
        }
        cursor = Some(page.next_cursor);
    }
}

fn local_device_id(cli_config: Option<&Path>, base: &str) -> Result<String, Failure> {
    let directory = cli_config.ok_or_else(device_storage)?;
    ipc::private_dir(directory, false).map_err(|_| device_storage())?;
    let path = directory.join(format!("device-{}.id", ipc::digest(base)));
    let data = ipc::read_private(&path, 36).map_err(|_| device_storage())?;
    String::from_utf8(data)
        .ok()
        .filter(|device| valid_id(device, "dev_"))
        .ok_or_else(device_storage)
}

fn managed_binding(
    projection: &Projection,
    base: &str,
    owner: &str,
    alias: &str,
) -> Result<Option<ManagedBinding>, Failure> {
    let directory = db(projection)?
        .path()
        .map(Path::new)
        .filter(|path| path.is_absolute())
        .and_then(Path::parent)
        .ok_or_else(runtime_unavailable)?
        .to_owned();
    ipc::private_dir(&directory, false).map_err(|_| runtime_unavailable())?;
    let data = match ipc::read_private(&directory.join("managed-agents.json"), 1 << 20) {
        Ok(data) => data,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(runtime_unavailable()),
    };
    let bindings: Vec<ManagedBinding> =
        serde_json::from_slice(&data).map_err(|_| runtime_unavailable())?;
    if bindings.len() > 64 {
        return Err(runtime_unavailable());
    }
    let mut matching = bindings.into_iter().filter(|binding| binding.id == alias);
    let Some(binding) = matching.next() else {
        return Ok(None);
    };
    if matching.next().is_some() || !valid_id(&binding.connection_id, "agtc_") {
        return Err(runtime_unavailable());
    }
    Ok((binding.api_origin == base && binding.sender_id == owner).then_some(binding))
}

fn grant_revoked() -> Failure {
    Failure::new(StatusCode::FORBIDDEN, "agent_grant_revoked")
}

impl Grant {
    fn has_scopes(&self, scopes: &[&str]) -> bool {
        scopes
            .iter()
            .all(|scope| self.scopes.iter().any(|owned| owned == scope))
    }

    fn matches_scope(&self, options: &EnrollmentOptions) -> bool {
        let expected = options.launch_scopes();
        self.topic_id == options.topic_id
            && self.scopes.len() == expected.len()
            && self.has_scopes(&expected)
    }

    fn checked_expiry(&self, now: DateTime<Utc>) -> Result<DateTime<Utc>, Failure> {
        let expires_at = self.expires_at.ok_or_else(unconfirmed)?;
        if expires_at <= now {
            return Err(Failure::new(StatusCode::FORBIDDEN, "agent_grant_expired"));
        }
        Ok(expires_at)
    }

    fn publish_before(
        &self,
        session_expiry: DateTime<Utc>,
        now: DateTime<Utc>,
    ) -> Result<DateTime<Utc>, Failure> {
        if session_expiry <= now {
            return Err(session_changed());
        }
        Ok(session_expiry.min(self.checked_expiry(now)?))
    }

    fn check_active(&self) -> Result<(), Failure> {
        if self.revoked_at.is_some() {
            return Err(grant_revoked());
        }
        self.checked_expiry(Utc::now())?;
        Ok(())
    }

    fn check_enrollment(
        &self,
        options: &EnrollmentOptions,
        require_binding: bool,
    ) -> Result<(), Failure> {
        self.check_active()?;
        if !self.matches_scope(options)
            || !self
                .device
                .as_ref()
                .map_or(!require_binding, |device| device.id == options.device_id)
        {
            return Err(grant_mismatch());
        }
        Ok(())
    }
}

impl EnrollmentGrant {
    fn matches_creation(&self, options: &EnrollmentOptions) -> bool {
        self.name == options.name
            && self.description == options.description
            && self.grant.matches_scope(options)
    }
}

#[test]
fn enrollment_add_and_receipt_require_both_session_and_grant_to_be_live() {
    let request: EnrollmentRequest =
        serde_json::from_value(json!({"options":{"id":"calendar"}})).unwrap();
    let grant = |expires_at: Option<DateTime<Utc>>| {
        serde_json::from_value::<Grant>(json!({
            "id":"agtc_02020202020202020202020202020202","expires_at":expires_at
        }))
        .unwrap()
    };
    let early = DateTime::<Utc>::UNIX_EPOCH + chrono::TimeDelta::seconds(1);
    let late = early + chrono::TimeDelta::minutes(1);
    let tick = chrono::TimeDelta::nanoseconds(1);
    for (session_expiry, grant_expiry, status, code) in [
        (late, early, StatusCode::FORBIDDEN, "agent_grant_expired"),
        (early, late, StatusCode::CONFLICT, "session_changed"),
        (early, early, StatusCode::CONFLICT, "session_changed"),
    ] {
        let current = grant(Some(grant_expiry));
        let deadline = current
            .publish_before(session_expiry, early - tick)
            .unwrap();
        let add: Value =
            serde_json::from_slice(&worker_request(&request, "add", Some(deadline)).unwrap())
                .unwrap();
        assert_eq!(add["publishBefore"], json!(early));
        for received_at in [early, early + tick] {
            let failure = current
                .publish_before(session_expiry, received_at)
                .unwrap_err();
            assert_eq!((failure.status, failure.code), (status, code));
        }
    }
    let missing = grant(None).publish_before(late, early).unwrap_err();
    assert_eq!(missing.code, "agent_management_unconfirmed");
}

#[test]
fn enrollment_forwards_full_only_when_explicit_and_keeps_legacy_lifecycle_options() {
    let mut body = json!({"options":{"id":"calendar"}});
    for action in ["pause", "resume", "prepare", "add"] {
        let request: EnrollmentRequest = serde_json::from_value(body.clone()).unwrap();
        let deadline = (action == "add").then(Utc::now);
        let payload: Value =
            serde_json::from_slice(&worker_request(&request, action, deadline).unwrap()).unwrap();
        assert!(payload["options"].get("workspaceFull").is_none());
        assert!(payload["options"].get("projectRead").is_none());
        assert_eq!(payload["options"]["workspaceRead"], false);
    }
    body["options"]["workspaceRead"] = json!(true);
    let read: EnrollmentRequest = serde_json::from_value(body.clone()).unwrap();
    assert!(
        serde_json::to_value(read).unwrap()["options"]
            .get("workspaceFull")
            .is_none()
    );
    for invalid in [json!(false), json!(null), json!("true")] {
        body["options"]["workspaceFull"] = invalid;
        assert!(serde_json::from_value::<EnrollmentRequest>(body.clone()).is_err());
    }
    body["options"]["workspaceFull"] = json!(true);
    let full: EnrollmentRequest = serde_json::from_value(body).unwrap();
    for action in ["prepare", "add"] {
        let deadline = (action == "add").then(Utc::now);
        let payload: Value =
            serde_json::from_slice(&worker_request(&full, action, deadline).unwrap()).unwrap();
        assert_eq!(payload["options"]["workspaceRead"], true);
        assert_eq!(payload["options"]["workspaceFull"], true);
    }
}

#[test]
fn live_project_ipc_requires_explicit_grants_and_worker_supplied_identity() {
    let mut body = json!({"options":{"id":"calendar","workspaceRead":false}});
    for invalid in [json!(false), Value::Null, json!("true")] {
        body["options"]["projectRead"] = invalid;
        assert!(serde_json::from_value::<EnrollmentRequest>(body.clone()).is_err());
    }
    body["options"]["projectRead"] = json!(true);
    assert!(serde_json::from_value::<EnrollmentRequest>(body.clone()).is_ok());
    body["projectIdentity"] = json!([1, 2]);
    assert!(serde_json::from_value::<EnrollmentRequest>(body).is_err());
    for invalid in [
        json!({"options":{"id":"calendar"},"mode":"read-only","projectRoot":null}),
        json!({"options":{"id":"calendar","projectRoot":"/example"},"mode":"project-read"}),
        json!({"options":{"id":"calendar"},"mode":"project-read","projectIdentity":[1,2]}),
        json!({"options":{"id":"calendar"},"mode":"workspace-read","gitHistory":false}),
        json!({"options":{"id":"calendar"},"mode":"workspace-read","gitHistory":null}),
        json!({"options":{"id":"calendar"},"mode":"workspace-read","githubPublic":null}),
        json!({"options":{"id":"calendar"},"mode":"workspace-read","githubLinked":["Owner/Kit"]}),
        json!({"options":{"id":"calendar"},"mode":"workspace-read","githubScopes":true}),
    ] {
        assert!(serde_json::from_value::<AccessRequest>(invalid).is_err());
    }
}

#[cfg(all(test, windows, feature = "worker-candidate"))]
mod windows_tests;

#[cfg(all(test, unix, feature = "worker-candidate"))]
mod access_tests {
    use super::*;
    use axum::{Json, Router, response::IntoResponse};
    use std::{
        os::unix::fs::{OpenOptionsExt, PermissionsExt},
        sync::Arc,
    };

    #[test]
    fn access_target_requires_both_cas_fields_or_neither() {
        let connection = "agtc_02020202020202020202020202020202";
        for invalid in [
            json!({"id":"calendar","connectionId":connection}),
            json!({"id":"calendar","expectedRevision":0}),
            json!({"id":"calendar","connectionId":null,"expectedRevision":null}),
            json!({"id":"calendar","connectionId":connection,"expectedRevision":-1}),
            json!({"id":"calendar","connectionId":connection,"expectedRevision":"17"}),
            json!({"id":"calendar","connectionId":connection,"expectedRevision":0,"workspaceFull":true}),
        ] {
            assert!(serde_json::from_value::<AccessTarget>(invalid).is_err());
        }
        for revision in [0, u64::MAX] {
            let target =
                json!({"id":"calendar","connectionId":connection,"expectedRevision":revision});
            assert!(matches!(
                serde_json::from_value::<AccessTarget>(target),
                Ok(AccessTarget::Expected { expected_revision, .. }) if expected_revision == revision
            ));
        }
    }

    #[tokio::test]
    async fn access_checks_the_live_owner_and_binding_without_upstream_mutations() {
        check_access("workspace-full", None).await;
    }

    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn live_project_access_keeps_the_root_local_and_uses_the_same_cas() {
        check_access("project-read", Some("/private/fixture/project")).await;
    }

    async fn check_access(mode: &str, root: Option<&str>) {
        const ALIAS: &str = "tracedown";
        const OWNER: &str = "usr_01010101010101010101010101010101";
        const CONNECTION: &str = "agtc_02020202020202020202020202020202";
        const DEVICE: &str = "dev_03030303030303030303030303030303";
        const TOPIC: &str = "topic_04040404040404040404040404040404";
        const GRANT_EXPIRY: &str = "2098-01-01T00:00:00Z";
        let requests = Arc::new(Mutex::new(Vec::new()));
        let captured = Arc::clone(&requests);
        let router = Router::new().fallback(move |request: Request<Body>| {
            let captured = Arc::clone(&captured);
            async move {
                let path = request.uri().path();
                captured.lock().unwrap().push(request.method().clone());
                assert_eq!(single_header(request.headers(), ipc::EXPECT_ACTOR), Some("human"));
                let token = single_header(request.headers(), header::AUTHORIZATION.as_str());
                let value = match (request.method(), path) {
                    (&Method::GET, IDENTITY) => {
                        let owner = if token == Some("Bearer as_h_foreign") {
                            "usr_05050505050505050505050505050505"
                        } else { OWNER };
                        json!({"actor":{"type":"human","id":owner}})
                    }
                    (&Method::GET, GRANTS) => {
                        let expiry = if token == Some("Bearer as_h_expired") {
                            "2000-01-01T00:00:00Z"
                        } else { GRANT_EXPIRY };
                        let revoked = (token == Some("Bearer as_h_revoked")).then_some("2026-12-01T00:00:00Z");
                        let device = if token == Some("Bearer as_h_unbound") {json!(null)} else {json!({"id":DEVICE})};
                        let mut scopes = LAUNCH_SCOPES.to_vec();
                        match token {
                            Some("Bearer as_h_gh_repo") => scopes.push("integration.github.repository.read"),
                            Some("Bearer as_h_gh_pull") => scopes.push("integration.github.pull_request.read"),
                            Some("Bearer as_h_gh_both") => scopes.extend(["integration.github.pull_request.read", "integration.github.repository.read"]),
                            _ => (),
                        }
                        json!({"items":[{"id":CONNECTION,"topic_id":TOPIC,"device":device,"expires_at":expiry,"scopes":scopes,"revoked_at":revoked}],"has_more":false})
                    }
                    _ => return StatusCode::METHOD_NOT_ALLOWED.into_response(),
                };
                ([(ipc::ACTOR, "human")], Json(value)).into_response()
            }
        });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        let private = || {
            tempfile::Builder::new()
                .permissions(fs::Permissions::from_mode(0o700))
                .tempdir()
                .unwrap()
        };
        let runtime = private();
        let config = private();
        let manifest = json!([{"id":ALIAS,"apiOrigin":base,"senderId":OWNER,"connectionId":CONNECTION,
            "deviceId":DEVICE,"topicId":TOPIC,"revision":17}]);
        let file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(runtime.path().join("managed-agents.json"))
            .unwrap();
        serde_json::to_writer(file, &manifest).unwrap();
        let worker = runtime.path().join("worker-fixture");
        fs::write(
            &worker,
            concat!(
                "#!/bin/sh\n",
                "test \"$2\" = manage || exit 2\n",
                "test ! -e \"$1/retired\" || exit 3\n",
                "printf '%s %s' \"$3\" \"$4\" > \"$1/access-actor\"\n",
                "/bin/cat > \"$1/access-request\" || exit 1\n",
                "/bin/cat \"$1/access-result\"\n"
            ),
        )
        .unwrap();
        fs::set_permissions(&worker, fs::Permissions::from_mode(0o700)).unwrap();
        let agents = Agents::with_test_worker(runtime.path().to_owned(), worker);
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let projection = Projection::open(
            Connection::open(runtime.path().join("projection")).unwrap(),
            client.clone(),
        )
        .unwrap();
        let sessions = ipc::Sessions::at(config.path().to_owned());
        let legacy = json!({"id":ALIAS});
        let target = |connection: &str, revision: u64| {
            json!({
                "id":ALIAS,"connectionId":connection,"expectedRevision":revision
            })
        };
        let current = target(CONNECTION, 17);
        let other = "agtc_05050505050505050505050505050505";
        let stale = target(CONNECTION, 16);
        for (token, options, expected_error) in [
            (
                "as_h_owner",
                target("invalid", 17),
                Some("agent_management_rejected"),
            ),
            ("as_h_foreign", legacy.clone(), Some("connection_not_found")),
            ("as_h_locked", current.clone(), Some("session_changed")),
            ("as_h_foreign", current.clone(), Some("settings_changed")),
            ("as_h_owner", target(other, 17), Some("settings_changed")),
            ("as_h_owner", stale, Some("settings_changed")),
            ("as_h_expired", legacy.clone(), Some("agent_grant_expired")),
            ("as_h_revoked", legacy.clone(), Some("agent_grant_revoked")),
            ("as_h_unbound", legacy.clone(), Some("agent_grant_mismatch")),
            ("as_h_revoked", current.clone(), Some("agent_grant_revoked")),
            ("as_h_owner", legacy.clone(), None),
            ("as_h_owner", current.clone(), None),
            ("as_h_public", current.clone(), None),
            (
                "as_h_public_missing",
                current.clone(),
                Some("agent_management_unconfirmed"),
            ),
            (
                "as_h_gh_none",
                current.clone(),
                Some("agent_grant_mismatch"),
            ),
            (
                "as_h_gh_repo",
                current.clone(),
                Some("agent_grant_mismatch"),
            ),
            (
                "as_h_gh_pull",
                current.clone(),
                Some("agent_grant_mismatch"),
            ),
            ("as_h_gh_both", legacy.clone(), None),
            ("as_h_revoke", current.clone(), None),
            ("as_h_retired", legacy, Some("connection_not_found")),
            ("as_h_retired", current, Some("settings_changed")),
        ] {
            if token == "as_h_retired" {
                fs::write(runtime.path().join("retired"), []).unwrap();
            }
            sessions
                .write(
                    &base,
                    &ipc::Session {
                        token: token.into(),
                        expires_at: "2099-01-01T00:00:00Z".parse().unwrap(),
                    },
                )
                .unwrap();
            let profile = Profile::new(&base, token).unwrap();
            let _writer = (token == "as_h_locked").then(|| sessions.try_hold(&base).unwrap());
            let (mode, root) = if token == "as_h_revoke" {
                ("read-only", None)
            } else {
                (mode, root)
            };
            let mut body = json!({"options":options,"mode":mode});
            let mut receipt = json!({"id":ALIAS,"workspace_access":mode});
            let mut worker_options = target(CONNECTION, 17);
            if token.starts_with("as_h_gh_") {
                body["githubLinked"] = json!("Owner/Kit");
                worker_options["githubLinked"] = json!("Owner/Kit");
                receipt["github_linked"] = json!("Owner/Kit");
            } else if token.starts_with("as_h_public") {
                body["gitHistory"] = json!(true);
                body["githubPublic"] = json!("Owner/Kit");
                worker_options["gitHistory"] = json!(true);
                worker_options["githubPublic"] = json!("Owner/Kit");
                receipt["git_history"] = json!(true);
                if token != "as_h_public_missing" {
                    receipt["github_public"] = json!("Owner/Kit");
                }
            }
            fs::write(runtime.path().join("access-result"), receipt.to_string()).unwrap();
            if let Some(root) = root {
                body["projectRoot"] = json!(root);
            }
            let request = Request::post("/local/v1/managed-agents/access")
                .header(ipc::EXPECT_ACTOR, "human")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(body.to_string()))
                .unwrap();
            let result = agents
                .manage_with_cli_config(
                    &projection,
                    &client,
                    &profile,
                    request,
                    Some(config.path()),
                )
                .await;
            if let Some(expected) = expected_error {
                let failure = result.unwrap_err();
                assert_eq!(failure.code, expected, "{token}: {mode}");
                if expected == "settings_changed" {
                    assert_eq!(failure.status, StatusCode::CONFLICT);
                }
                if token == "as_h_public_missing" {
                    fs::remove_file(runtime.path().join("access-request")).unwrap();
                } else {
                    assert!(!runtime.path().join("access-request").exists());
                }
            } else {
                assert_eq!(result.unwrap(), receipt);
                let payload: Value = serde_json::from_slice(
                    &fs::read(runtime.path().join("access-request")).unwrap(),
                )
                .unwrap();
                let mut expected = json!({"action":"access","mode":mode,"options":worker_options,"publishBefore":GRANT_EXPIRY});
                if let Some(root) = root {
                    expected["projectRoot"] = json!(root);
                }
                assert_eq!(payload, expected);
                fs::remove_file(runtime.path().join("access-request")).unwrap();
            }
        }
        assert_eq!(
            fs::read_to_string(runtime.path().join("access-actor")).unwrap(),
            format!("{base} {OWNER}")
        );
        assert_eq!(*requests.lock().unwrap(), vec![Method::GET; 34]);
        server.abort();
    }
}
