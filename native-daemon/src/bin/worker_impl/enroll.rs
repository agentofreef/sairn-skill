use super::{
    codex, jcode,
    management::{self, SetError, SetError::Enrollment},
    registry,
    state::State,
    worker_remote::{RemoteClient, RemoteError},
    worker_worktree::{self, EnrollmentState},
};
use agent_social_local_ipc as ipc;
use agent_social_runtime::{EnrollmentRejection as Rejection, check_enrollment_support};
use chrono::{DateTime, Utc};
use ipc::RegistrationCause;
use serde::Deserialize;
use serde_json::{Value, json, value::RawValue};
use std::{
    ffi::{CStr, CString},
    fs,
    io::ErrorKind,
    path::{Path, PathBuf},
    time::Duration,
};
use uuid::Uuid;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Request {
    action: String,
    options: Box<RawValue>,
    publish_before: Option<DateTime<Utc>>,
    #[serde(default)]
    initial_files: Vec<String>,
    #[serde(default)]
    initialize_repo: bool,
    #[serde(default)]
    reuse: bool,
    #[serde(default)]
    mode: String,
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
struct Options {
    id: String,
    name: String,
    description: String,
    repo: PathBuf,
    baseline: String,
    connection_id: String,
    topic_id: String,
    device_id: String,
    credential_file: PathBuf,
    harness: String,
    codex: PathBuf,
    codex_env_file: PathBuf,
    jcode: PathBuf,
    jcode_env_file: PathBuf,
    claude: String,
    claude_env_file: String,
    context_file: String,
    workspace_read: bool,
    #[serde(deserialize_with = "agent_social_runtime::explicit_workspace_full")]
    workspace_full: bool,
}

fn private_credential(path: &Path, repo: &Path, directory: &Path) -> Result<String, SetError> {
    let unavailable = || Enrollment(Rejection::CredentialUnavailable);
    if !path.is_absolute() {
        return Err(unavailable());
    }
    let parent = path.parent().ok_or_else(unavailable)?;
    let resolved = parent
        .canonicalize()
        .map_err(|_| unavailable())?
        .join(path.file_name().ok_or_else(unavailable)?);
    if [repo, directory]
        .into_iter()
        .any(|root| path.starts_with(root) || resolved.starts_with(root))
    {
        return Err(unavailable());
    }
    registry::credential(&resolved, None).ok_or_else(unavailable)
}

fn remote_error(error: RemoteError) -> SetError {
    match error {
        RemoteError::Registration(diagnostic, rejection) => {
            SetError::Registration(diagnostic, rejection)
        }
        RemoteError::RegistrationTimeout => SetError::Unconfirmed(RegistrationCause::Timeout),
        RemoteError::Unauthorized => Enrollment(Rejection::AuthorizationDenied),
        RemoteError::RouteUnavailable => Enrollment(Rejection::TopicNotOpen),
        RemoteError::InboxMismatch => Enrollment(Rejection::SubscriptionConflict),
        RemoteError::Transport => SetError::Unconfirmed(RegistrationCause::Transport),
        RemoteError::Rejected(status) => SetError::Unconfirmed(RegistrationCause::ApiResponse {
            upstream_status: status.as_u16(),
        }),
        _ => SetError::Unconfirmed(RegistrationCause::InvalidReceipt),
    }
}

pub(crate) fn manage(
    directory: &Path,
    base: &str,
    owner: &str,
    body: &[u8],
) -> Result<Value, SetError> {
    let request: Request = serde_json::from_slice(body).map_err(|_| SetError::Invalid)?;
    let add = request.action == "add";
    if (add || request.action == "access") != request.publish_before.is_some() {
        return Err(SetError::Invalid);
    }
    if request
        .publish_before
        .is_some_and(|deadline| deadline <= Utc::now())
    {
        return Err(SetError::SessionExpired);
    }
    if !request.options.get().starts_with('{') {
        return Err(SetError::Invalid);
    }
    if request.action == "access" {
        if request.reuse || request.initialize_repo || !request.initial_files.is_empty() {
            return Err(SetError::Invalid);
        }
        return management::access(
            directory,
            base,
            owner,
            request.options.get(),
            &request.mode,
            request.publish_before.ok_or(SetError::Invalid)?,
        );
    }
    let mut options: Options =
        serde_json::from_str(request.options.get()).map_err(|_| SetError::Invalid)?;
    let exact = !options.connection_id.is_empty();
    if !(add || request.action == "prepare")
        || !request.mode.is_empty()
        || !request.initial_files.is_empty()
        || request.initialize_repo
        || (add && (options.baseline.is_empty() || !exact))
        || !registry::valid_id(owner, "usr_")
        || !registry::valid_alias(&options.id, 40)
        || !registry::valid_id(&options.topic_id, "topic_")
        || (exact
            && (!registry::valid_id(&options.connection_id, "agtc_")
                || !registry::valid_id(&options.device_id, "dev_")))
        || (!exact && !options.device_id.is_empty())
    {
        return Err(SetError::Invalid);
    }
    let access = check_enrollment_support(
        &options.harness,
        options.workspace_read,
        options.workspace_full,
    )
    .map_err(Enrollment)?;
    if !options.claude.is_empty()
        || !options.claude_env_file.is_empty()
        || !options.context_file.is_empty()
    {
        return Err(Enrollment(Rejection::InvalidHarness));
    }
    let alias = &options.id;
    let name = options.name.trim();
    let name = if name.is_empty() { alias } else { name };
    let introduction = options.description.trim();
    if !registry::valid_name(name) {
        return Err(Enrollment(Rejection::InvalidName));
    }
    if !registry::valid_introduction(introduction) {
        return Err(Enrollment(Rejection::InvalidDescription));
    }
    if !options.repo.is_absolute() {
        return Err(Enrollment(Rejection::WorkspaceInvalid));
    }

    let state = State::open(directory).map_err(|_| SetError::State)?;
    let directory = directory.canonicalize().map_err(|_| SetError::State)?;
    let repo = options
        .repo
        .canonicalize()
        .map_err(|_| Enrollment(Rejection::WorkspaceInvalid))?;
    if !repo.is_dir() {
        return Err(Enrollment(Rejection::WorkspaceInvalid));
    }
    if directory.starts_with(&repo) || repo.starts_with(&directory) {
        return Err(Enrollment(Rejection::WorkspaceConflict));
    }
    worker_worktree::verify_checkout_parent(&directory)
        .map_err(|_| Enrollment(Rejection::RuntimeLocationUnsafe))?;
    let (harness, provider) = match options.harness.as_str() {
        "" | "jcode"
            if options.codex.as_os_str().is_empty()
                && options.codex_env_file.as_os_str().is_empty() =>
        {
            if !options.jcode.is_absolute() {
                return Err(Enrollment(Rejection::InvalidHarness));
            }
            // On macOS the launcher path is kept, not its target: Jcode's own installer links
            // ~/.local/bin/jcode to the current build, and the Worker resolves it on every turn.
            if cfg!(windows) {
                options.jcode = options
                    .jcode
                    .canonicalize()
                    .map_err(|_| Enrollment(Rejection::InvalidHarness))?;
            }
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .map_err(|_| SetError::State)?
                .block_on(jcode::validate_setup(
                    &options.jcode,
                    &options.jcode_env_file,
                    &directory,
                    &repo,
                    super::fixture::loopback(base),
                ))
                .map_err(|error| match error {
                    codex::TurnError::ModelSettings | codex::TurnError::InvalidProvider => {
                        if options.jcode_env_file.as_os_str().is_empty() {
                            SetError::JcodeModelSettingsRequired
                        } else {
                            SetError::InvalidJcodeEnvFile
                        }
                    }
                    #[cfg(not(target_os = "macos"))]
                    codex::TurnError::Unsupported => Enrollment(Rejection::HarnessUnsupported),
                    codex::TurnError::TimedOut => SetError::Unconfirmed(RegistrationCause::Timeout),
                    _ => Enrollment(Rejection::InvalidHarness),
                })?;
            (
                "jcode",
                json!({"jcode":options.jcode,"jcodeEnvFile":options.jcode_env_file}),
            )
        }
        "codex"
            if options.jcode.as_os_str().is_empty()
                && options.jcode_env_file.as_os_str().is_empty() =>
        {
            codex::validate_setup(&options.codex, &options.codex_env_file, &directory, &repo)
                .map_err(|error| match error {
                    codex::TurnError::InvalidProvider => Enrollment(Rejection::InvalidCodexEnvFile),
                    #[cfg(not(target_os = "macos"))]
                    codex::TurnError::Unsupported => Enrollment(Rejection::HarnessUnsupported),
                    codex::TurnError::TimedOut => SetError::Unconfirmed(RegistrationCause::Timeout),
                    _ => Enrollment(Rejection::InvalidHarness),
                })?;
            (
                "codex",
                json!({"codex":options.codex,"codexEnvFile":options.codex_env_file}),
            )
        }
        _ => return Err(Enrollment(Rejection::InvalidHarness)),
    };
    let token = if exact || !options.credential_file.as_os_str().is_empty() {
        Some(private_credential(
            &options.credential_file,
            &repo,
            &directory,
        )?)
    } else {
        None
    };
    if exact {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|_| SetError::State)?
            .block_on(async {
                let client = RemoteClient::for_enrollment(
                    base,
                    token.as_deref().ok_or(SetError::Invalid)?,
                    owner,
                    &options.connection_id,
                    &options.topic_id,
                )
                .await
                .map_err(|error| match error {
                    RemoteError::IdentityMismatch => Enrollment(Rejection::GrantMismatch),
                    _ => remote_error(error),
                })?;
                client
                    .check_enrollment_topic()
                    .await
                    .map_err(remote_error)?;
                if add && request.reuse {
                    client.checkpoint().await.map_err(remote_error)?;
                }
                Ok(())
            })?;
    }
    let _guard = state
        .lock(c"status.lock", Duration::from_secs(2))
        .map_err(|_| SetError::Unconfirmed(RegistrationCause::RegistryBusy))?;
    let configs = registry::configs(&directory).map_err(|_| SetError::State)?;
    let registered = configs.iter().find(|record| record["id"] == alias.as_str());
    let marker =
        CString::new(format!("managed-{alias}.enrollment.json")).map_err(|_| SetError::Invalid)?;
    let pending = if registered.is_none() {
        pending_enrollment(&state, &marker, alias)?
    } else {
        None
    };
    let existing = registered.or(pending.as_ref());
    let reserved_connection = existing
        .and_then(|record| record["connectionId"].as_str())
        .unwrap_or(&options.connection_id);
    if !registry::new_binding(&directory, alias, reserved_connection)
        .map_err(|_| SetError::State)?
    {
        return Err(Enrollment(Rejection::IdConflict));
    }
    if let Some(token) = &token
        && &private_credential(&options.credential_file, &repo, &directory)? != token
    {
        return Err(SetError::State);
    }

    let requested = options
        .baseline
        .strip_prefix("refs/heads/")
        .unwrap_or(&options.baseline);
    if !options.baseline.is_empty() && requested.is_empty() {
        return Err(Enrollment(Rejection::BaselineInvalid));
    }
    let checkout = directory.join(format!("worktree-{alias}"));
    if let Some(record) = existing {
        if !request.reuse
            || record["id"] != alias.as_str()
            || record["apiOrigin"] != base
            || record["senderId"] != owner
        {
            return Err(Enrollment(Rejection::IdConflict));
        }
        if record["name"] != name {
            return Err(Enrollment(Rejection::NameMismatch));
        }
        if record["topicId"] != options.topic_id {
            return Err(Enrollment(Rejection::TopicMismatch));
        }
        if record["description"] != introduction {
            return Err(Enrollment(Rejection::DescriptionMismatch));
        }
        if record["repo"] != json!(repo) {
            return Err(Enrollment(Rejection::ProjectMismatch));
        }
        let baseline = record["baseline"]
            .as_str()
            .filter(|value| registry::valid_baseline(value))
            .ok_or(Enrollment(Rejection::BaselineInvalid))?;
        if !requested.is_empty() && requested != baseline {
            return Err(Enrollment(Rejection::BaselineMismatch));
        }
        if record["harness"] != harness
            || provider
                .as_object()
                .is_none_or(|fields| fields.iter().any(|(key, value)| record[key] != *value))
        {
            return Err(Enrollment(Rejection::HarnessMismatch));
        }
        if record["workspaceRead"].as_bool().unwrap_or(false) != options.workspace_read
            || (record["workspaceFull"] == true) != options.workspace_full
            || !matches!(
                record["workspaceAccess"].as_str(),
                None | Some("" | "read-only")
            )
        {
            return Err(Enrollment(Rejection::AccessMismatch));
        }
        if exact
            && (record["connectionId"] != options.connection_id
                || record["deviceId"] != options.device_id
                || record["credentialFile"] != json!(options.credential_file))
        {
            return Err(Enrollment(Rejection::GrantMismatch));
        }
        worker_worktree::verify_baseline(&repo, baseline).map_err(baseline_error)?;
        let present = private_checkout(&checkout)?;
        if registered.is_some() {
            let unavailable = || Enrollment(Rejection::WorktreeUnavailable);
            if !present {
                return Err(unavailable());
            }
            worker_worktree::verify_enrollment_checkout(
                &repo,
                baseline,
                &checkout,
                record["branch"].as_str().ok_or_else(unavailable)?,
                EnrollmentState::Registered,
            )
            .map_err(|_| unavailable())?;
        }
        if let Some(deadline) = request.publish_before {
            if let Some(pending) = pending.as_ref() {
                complete_enrollment(
                    &state, &checkout, &marker, &configs, pending, true, deadline,
                )?;
            } else {
                let _turn = state
                    .turn_lock(alias)
                    .map_err(|_| SetError::Unconfirmed(RegistrationCause::RegistryBusy))?;
                ensure_guide(&checkout, record)?;
                confirm_existing_enrollment(&state, &marker)?;
            }
            return Ok(configured(
                alias, name, &repo, &checkout, baseline, harness, access,
            ));
        }
        if let Some(pending) = pending.as_ref() {
            registry::validate_configs(vec![pending.clone()]).map_err(|_| SetError::Invalid)?;
        }
        return Ok(
            json!({"id":alias,"repo":repo,"baseline":baseline,"stateDir":directory,
            "connectionId":record["connectionId"],"deviceId":record["deviceId"],
            "enrollmentPending":pending.is_some()}),
        );
    }
    if configs.len() >= registry::MAX_AGENTS {
        return Err(Enrollment(Rejection::LimitReached));
    }
    if exact
        && configs
            .iter()
            .any(|record| record["connectionId"] == options.connection_id)
    {
        return Err(Enrollment(Rejection::IdConflict));
    }
    if private_checkout(&checkout)? {
        return Err(Enrollment(Rejection::WorkspaceConflict));
    }
    let baseline = if requested.is_empty() {
        worker_worktree::current_baseline(&repo).map_err(baseline_error)?
    } else {
        requested.to_owned()
    };
    if !registry::valid_baseline(&baseline) {
        return Err(Enrollment(Rejection::BaselineInvalid));
    }
    worker_worktree::verify_baseline(&repo, &baseline).map_err(baseline_error)?;
    if let Some(deadline) = request.publish_before {
        let branch = registry::enrollment_branch(alias, &Uuid::new_v4().simple().to_string());
        let mut record = json!({"id":alias, "name":name, "description":introduction, "repo":repo,
            "baseline":baseline, "branch":branch, "apiOrigin":base, "senderId":owner, "topicId":options.topic_id,
            "connectionId":options.connection_id, "deviceId":options.device_id, "credentialFile":options.credential_file,
            "harness":harness, "workspaceRead":options.workspace_read});
        if options.workspace_full {
            record["workspaceFull"] = json!(true);
        }
        record
            .as_object_mut()
            .unwrap()
            .extend(provider.as_object().unwrap().clone());
        complete_enrollment(
            &state, &checkout, &marker, &configs, &record, false, deadline,
        )?;
        return Ok(configured(
            alias, name, &repo, &checkout, &baseline, harness, access,
        ));
    }
    Ok(json!({"id":alias, "repo":repo, "baseline":baseline, "stateDir":directory}))
}

fn pending_enrollment(
    state: &State,
    marker: &CStr,
    alias: &str,
) -> Result<Option<Value>, SetError> {
    let mut pending = state
        .read(marker)
        .map_err(|_| SetError::State)?
        .filter(|value| !value.is_null());
    if let Some(record) = pending.as_mut()
        && let Some(nonce) = record["branch"]
            .as_str()
            .and_then(|branch| branch.strip_prefix(&format!("agent-social/{alias}-")))
        && registry::valid_id(nonce, "")
    {
        record["branch"] = json!(registry::enrollment_branch(alias, nonce));
    }
    Ok(pending)
}

fn private_checkout(path: &Path) -> Result<bool, SetError> {
    match fs::symlink_metadata(path) {
        Ok(info) if info.is_dir() => {
            #[cfg(unix)]
            let private = ipc::private(&info);
            #[cfg(windows)]
            let private = ipc::windows::hold_private_dir(path).is_ok();
            private
                .then_some(true)
                .ok_or(Enrollment(Rejection::WorkspaceConflict))
        }
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(false),
        Err(_) => Err(Enrollment(Rejection::WorkspaceInvalid)),
        Ok(_) => Err(Enrollment(Rejection::WorkspaceConflict)),
    }
}

fn complete_enrollment(
    state: &State,
    checkout: &Path,
    marker: &CStr,
    configs: &[Value],
    record: &Value,
    pending: bool,
    deadline: DateTime<Utc>,
) -> Result<(), SetError> {
    let mut configs = configs.to_vec();
    configs.push(record.clone());
    let configs = registry::validate_configs(configs).map_err(|_| SetError::Invalid)?;
    let repo = Path::new(record["repo"].as_str().ok_or(SetError::Invalid)?);
    let baseline = record["baseline"].as_str().ok_or(SetError::Invalid)?;
    let branch = record["branch"].as_str().ok_or(SetError::Invalid)?;
    let present = private_checkout(checkout)?;
    if present && !pending {
        return Err(Enrollment(Rejection::WorkspaceConflict));
    }
    if !pending {
        state.write(marker, record).map_err(|_| SetError::State)?;
    }
    if present {
        worker_worktree::verify_enrollment_checkout(
            repo,
            baseline,
            checkout,
            branch,
            EnrollmentState::Pending,
        )
        .map_err(|_| SetError::Unconfirmed(RegistrationCause::GitWorktreeVerify))?;
    } else {
        worker_worktree::prepare(repo, baseline, checkout, branch)
            .map_err(|_| SetError::Unconfirmed(RegistrationCause::GitWorktreeCreate))?;
    }
    ensure_guide(checkout, record)?;
    if !state
        .write_before(c"managed-agents.json", &configs, Some(deadline))
        .map_err(|_| SetError::State)?
    {
        return Err(SetError::SessionExpired);
    }
    let _ = state.write(marker, &Value::Null);
    Ok(())
}

fn ensure_guide(checkout: &Path, record: &Value) -> Result<(), SetError> {
    let profile = registry::workspace_profile(record).map_err(|_| SetError::Invalid)?;
    worker_worktree::guide::ensure(checkout, &profile)
        .map_err(|_| SetError::Unconfirmed(RegistrationCause::WorkspaceGuide))
}

fn confirm_existing_enrollment(state: &State, marker: &CStr) -> Result<(), SetError> {
    state.sync_directory().map_err(|_| SetError::State)?;
    let _ = state.write(marker, &Value::Null);
    Ok(())
}

fn configured(
    id: &str,
    name: &str,
    repo: &Path,
    checkout: &Path,
    baseline: &str,
    harness: &str,
    access: &str,
) -> Value {
    json!({"id":id,"name":name,"repo":repo,"workspace":checkout,"baseline":baseline,
        "status":"configured","online":false,"harness":harness,"workspaceAccess":access})
}

fn baseline_error(error: std::io::Error) -> SetError {
    match error.kind() {
        ErrorKind::TimedOut => SetError::Unconfirmed(RegistrationCause::Timeout),
        ErrorKind::Interrupted | ErrorKind::InvalidData => {
            SetError::Unconfirmed(RegistrationCause::GitWorktree)
        }
        _ => worker_worktree::baseline_rejection(&error).map_or(SetError::Invalid, Enrollment),
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    #[cfg(target_os = "macos")]
    use std::os::unix::fs::{DirBuilderExt, PermissionsExt};

    #[cfg(unix)]
    pub(crate) fn committed_repo(repo: &Path) {
        for args in [
            &["init", "-q", "--template=", "-b", "main"][..],
            &[
                "-c",
                "core.hooksPath=/dev/null",
                "-c",
                "user.name=Fixture",
                "-c",
                "user.email=fixture@example.invalid",
                "commit",
                "-q",
                "--allow-empty",
                "--no-gpg-sign",
                "-m",
                "Baseline",
            ][..],
        ] {
            assert!(
                std::process::Command::new("/usr/bin/git")
                    .env_clear()
                    .current_dir(repo)
                    .args(args)
                    .status()
                    .unwrap()
                    .success()
            );
        }
    }

    #[cfg(target_os = "macos")]
    fn preflight(
        harness: &str,
        executable: &Path,
        origin: &str,
        provider: &str,
    ) -> Result<Value, SetError> {
        let temp = tempfile::Builder::new()
            .permissions(fs::Permissions::from_mode(0o700))
            .tempdir()
            .unwrap();
        let root = temp.path().canonicalize().unwrap();
        let directory = root.join("runtime");
        let repo = root.join("project");
        for folder in [&directory, &repo] {
            fs::DirBuilder::new().mode(0o700).create(folder).unwrap();
        }
        committed_repo(&repo);
        let provider_file = root.join("provider.env");
        fs::write(&provider_file, provider).unwrap();
        fs::set_permissions(&provider_file, fs::Permissions::from_mode(0o600)).unwrap();
        let mut options = json!({"id":"calendar","description":"Answer questions",
            "repo":repo,"topicId":"topic_0123456789abcdef0123456789abcdef",
            "workspaceRead":true,"harness":harness});
        options[harness] = json!(executable);
        options[format!("{harness}EnvFile")] = json!(provider_file);
        let result = manage(
            &directory,
            origin,
            "usr_0123456789abcdef0123456789abcdef",
            &serde_json::to_vec(&json!({"action":"prepare","options":options})).unwrap(),
        );
        assert!(!directory.join("managed-agents.json").exists());
        result
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn codex_preflight_accepts_explicit_workspace_read() {
        let result = preflight(
            "codex",
            Path::new("/usr/bin/true"),
            "https://social.invalid",
            "OPENAI_API_KEY=fixture-key\nOPENAI_BASE_URL=https://provider.invalid/v1\nOPENAI_MODEL=fixture",
        )
        .unwrap();
        assert_eq!(result["baseline"], "main");
    }

    #[cfg(target_os = "macos")]
    #[test]
    #[ignore = "opt-in official Jcode 1.4.0 executable; no provider connection"]
    fn jcode_preflight_requires_https_even_with_a_loopback_saas_origin() {
        let executable = std::env::var_os("SAIRN_TEST_STOCK_JCODE")
            .map(PathBuf::from)
            .expect("set SAIRN_TEST_STOCK_JCODE to the official executable");
        assert!(
            preflight(
                "jcode",
                &executable,
                "http://127.0.0.1:8080",
                "OPENAI_TOKEN=fixture-key\nOPENAI_BASE_URL=https://provider.invalid/v1",
            )
            .is_ok()
        );
        for origin in ["https://social.invalid", "http://127.0.0.1:8080"] {
            let result = preflight(
                "jcode",
                &executable,
                origin,
                "OPENAI_TOKEN=fixture-key\nOPENAI_BASE_URL=http://127.0.0.1:8081/v1",
            );
            assert_eq!(result, Err(SetError::InvalidJcodeEnvFile));
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn jcode_preflight_reports_invalid_explicit_provider() {
        assert_eq!(
            preflight(
                "jcode",
                Path::new("/usr/bin/true"),
                "https://social.invalid",
                "JCODE_MODEL=fixture\n",
            ),
            Err(SetError::InvalidJcodeEnvFile)
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn preflight_distinguishes_project_branch_and_workspace_failures_without_writes() {
        let temp = super::super::state::private_dir();
        let root = temp.path().canonicalize().unwrap();
        let directory = root.join("runtime");
        let repo = root.join("project");
        fs::DirBuilder::new()
            .mode(0o700)
            .create(&directory)
            .unwrap();
        let provider = root.join("provider.env");
        fs::write(&provider, "OPENAI_API_KEY=fixture-key\nOPENAI_BASE_URL=https://provider.invalid/v1\nOPENAI_MODEL=fixture").unwrap();
        fs::set_permissions(&provider, fs::Permissions::from_mode(0o600)).unwrap();
        let prepare = |project: &Path, baseline: &str| {
            let request = json!({"action":"prepare","options":{
                "id":"calendar","repo":project,"baseline":baseline,
                "topicId":"topic_0123456789abcdef0123456789abcdef",
                "harness":"codex","codex":"/usr/bin/true","codexEnvFile":provider}});
            manage(
                &directory,
                "https://social.invalid",
                "usr_0123456789abcdef0123456789abcdef",
                request.to_string().as_bytes(),
            )
        };
        assert_eq!(
            prepare(&repo, ""),
            Err(Enrollment(Rejection::WorkspaceInvalid))
        );
        assert_eq!(
            prepare(&root, ""),
            Err(Enrollment(Rejection::WorkspaceConflict))
        );
        fs::DirBuilder::new().mode(0o700).create(&repo).unwrap();
        assert_eq!(
            prepare(&repo, ""),
            Err(Enrollment(Rejection::RepoNotPrimary))
        );
        assert!(!repo.join(".git").exists());
        assert!(
            std::process::Command::new("/usr/bin/git")
                .env_clear()
                .current_dir(&repo)
                .args(["init", "-q", "--template=", "-b", "main"])
                .status()
                .unwrap()
                .success()
        );
        for baseline in ["", "main", "refs/heads/main"] {
            assert_eq!(
                prepare(&repo, baseline),
                Err(Enrollment(Rejection::BaselineNoCommit))
            );
        }
        for baseline in ["missing", "bad..name", "refs/heads/"] {
            assert_eq!(
                prepare(&repo, baseline),
                Err(Enrollment(Rejection::BaselineInvalid))
            );
        }
        let checkout = directory.join("worktree-calendar");
        fs::write(&checkout, b"keep").unwrap();
        assert_eq!(
            prepare(&repo, ""),
            Err(Enrollment(Rejection::WorkspaceConflict))
        );
        assert_eq!(fs::read(checkout).unwrap(), b"keep");
        fs::create_dir(root.join(".git")).unwrap();
        assert_eq!(
            prepare(&repo, ""),
            Err(Enrollment(Rejection::RuntimeLocationUnsafe))
        );
        assert!(!directory.join("managed-agents.json").exists());
        assert!(!directory.join("managed-calendar.enrollment.json").exists());
    }

    #[test]
    fn enrollment_reports_only_definite_remote_rejections() {
        for (error, expected) in [
            (RemoteError::Unauthorized, Rejection::AuthorizationDenied),
            (RemoteError::RouteUnavailable, Rejection::TopicNotOpen),
            (RemoteError::InboxMismatch, Rejection::SubscriptionConflict),
        ] {
            assert_eq!(remote_error(error), Enrollment(expected));
        }
        assert_eq!(
            remote_error(RemoteError::Transport),
            SetError::Unconfirmed(RegistrationCause::Transport)
        );
        for error in [
            RemoteError::InvalidResponse,
            RemoteError::UnconfirmedWrite,
            RemoteError::IdentityMismatch,
        ] {
            assert_eq!(
                remote_error(error),
                SetError::Unconfirmed(RegistrationCause::InvalidReceipt)
            );
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn preflight_requires_registrable_explicit_and_current_branches() {
        let temp = super::super::state::private_dir();
        let root = temp.path().canonicalize().unwrap();
        let directory = root.join("runtime");
        let repo = root.join("project");
        for folder in [&directory, &repo] {
            fs::DirBuilder::new().mode(0o700).create(folder).unwrap();
        }
        committed_repo(&repo);
        let provider = root.join("provider.env");
        fs::write(&provider, "OPENAI_API_KEY=fixture-key\nOPENAI_BASE_URL=https://provider.invalid/v1\nOPENAI_MODEL=fixture").unwrap();
        fs::set_permissions(&provider, fs::Permissions::from_mode(0o600)).unwrap();
        let prepare = |baseline: &str| {
            let request = json!({"action":"prepare","options":{
                "id":"calendar","repo":repo,"baseline":baseline,
                "topicId":"topic_0123456789abcdef0123456789abcdef",
                "harness":"codex","codex":"/usr/bin/true","codexEnvFile":provider}});
            manage(
                &directory,
                "https://social.invalid",
                "usr_0123456789abcdef0123456789abcdef",
                request.to_string().as_bytes(),
            )
        };
        let limit = format!("topic/{}", "x".repeat(249));
        for branch in [
            limit.clone(),
            format!("{limit}x"),
            "topic/hidden\u{200b}ref".into(),
        ] {
            assert!(
                std::process::Command::new("/usr/bin/git")
                    .env_clear()
                    .current_dir(&repo)
                    .args(["checkout", "-qb", &branch])
                    .status()
                    .unwrap()
                    .success()
            );
            for requested in [
                String::new(),
                branch.clone(),
                format!("refs/heads/{branch}"),
            ] {
                if branch == limit {
                    assert_eq!(prepare(&requested).unwrap()["baseline"], branch);
                } else {
                    assert_eq!(
                        prepare(&requested),
                        Err(Enrollment(Rejection::BaselineInvalid))
                    );
                }
            }
        }
        assert!(!directory.join("managed-agents.json").exists());
        assert!(!directory.join("managed-calendar.enrollment.json").exists());
        assert!(!directory.join("worktree-calendar").exists());
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn long_alias_retries_an_oversized_pending_branch_with_the_original_nonce() {
        let temp = super::super::state::private_dir();
        let root = temp.path().canonicalize().unwrap();
        let directory = root.join("runtime");
        let repo = root.join("project");
        for folder in [&directory, &repo] {
            fs::DirBuilder::new().mode(0o700).create(folder).unwrap();
        }
        committed_repo(&repo);
        let state = State::open(&directory).unwrap();
        let alias = "a".repeat(40);
        let checkout = directory.join(format!("worktree-{alias}"));
        let marker = CString::new(format!("managed-{alias}.enrollment.json")).unwrap();
        let nonce = "a123c56789ab4def8123456789abcdef";
        let record = json!({"id":alias,"name":alias,"repo":repo,"baseline":"main",
            "branch":format!("agent-social/{alias}-{nonce}"),"apiOrigin":"https://social.invalid",
            "senderId":"usr_0123456789abcdef0123456789abcdef","topicId":"topic_0123456789abcdef0123456789abcdef",
            "connectionId":"agtc_0123456789abcdef0123456789abcdef","credentialFile":root.join("agent.token"),
            "harness":"codex","codex":"/usr/bin/true","codexEnvFile":root.join("provider.env")});
        state.write(&marker, &record).unwrap();
        let pending = pending_enrollment(&state, &marker, &alias)
            .unwrap()
            .unwrap();
        let branch = registry::enrollment_branch(&alias, nonce);
        assert_eq!(pending["branch"], branch);
        assert!(branch.ends_with(nonce));
        assert_eq!(state.read(&marker).unwrap(), Some(record));
        assert_eq!(
            complete_enrollment(
                &state,
                &checkout,
                &marker,
                &[],
                &pending,
                true,
                DateTime::<Utc>::UNIX_EPOCH
            ),
            Err(SetError::SessionExpired)
        );
        assert!(checkout.join(".git").is_file());
        let retry = pending_enrollment(&state, &marker, &alias)
            .unwrap()
            .unwrap();
        assert_eq!(retry, pending);
        let authorized = "9999-12-31T23:59:59Z".parse().unwrap();
        complete_enrollment(&state, &checkout, &marker, &[], &retry, true, authorized).unwrap();
        assert_eq!(registry::configs(&directory).unwrap(), vec![pending]);
        assert_eq!(state.read(&marker).unwrap(), Some(Value::Null));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn jcode_preflight_accepts_any_build_through_a_launcher_link() {
        let provider = "OPENAI_TOKEN=fixture-key\nOPENAI_BASE_URL=https://provider.invalid/v1";
        let result = preflight(
            "jcode",
            Path::new("/usr/bin/true"),
            "https://social.invalid",
            provider,
        );
        assert_eq!(result.unwrap()["baseline"], "main");
        // Jcode's own installer: ~/.local/bin/jcode -> builds/stable/jcode -> builds/versions/<v>/jcode.
        let jcode = tempfile::tempdir().unwrap();
        let root = jcode.path().canonicalize().unwrap();
        let versions = root.join("builds/versions/1.6.0");
        fs::create_dir_all(&versions).unwrap();
        fs::create_dir_all(root.join("bin")).unwrap();
        fs::copy("/usr/bin/true", versions.join("jcode")).unwrap();
        fs::set_permissions(versions.join("jcode"), fs::Permissions::from_mode(0o755)).unwrap();
        std::os::unix::fs::symlink(&versions, root.join("builds/stable")).unwrap();
        std::os::unix::fs::symlink(root.join("builds/stable/jcode"), root.join("bin/jcode"))
            .unwrap();
        let result = preflight(
            "jcode",
            &root.join("bin/jcode"),
            "https://social.invalid",
            provider,
        );
        assert_eq!(result.unwrap()["baseline"], "main");
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn jcode_full_enrollment_preserves_exact_access_on_pending_and_registered_retries() {
        use axum::{Json, Router, extract::Request};
        use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};

        const OWNER: &str = "usr_0123456789abcdef0123456789abcdef";
        const TOPIC: &str = "topic_0123456789abcdef0123456789abcdef";
        const CONNECTION: &str = "agtc_0123456789abcdef0123456789abcdef";
        let router = Router::new().fallback(|request: Request| async move {
            assert_eq!(request.method(), "GET");
            let value = match request.uri().path() {
                "/v1/agent/status" => json!({"actor":{"type":"agent","id":CONNECTION,"topic_id":TOPIC,
                    "scopes":["topic.read","conversation.read","message.send","event.read","event.ack"]}}),
                path if path == format!("/v1/topics/{TOPIC}") => json!({"id":TOPIC,"state":"open","participant":true}),
                "/v1/agent/events/status" => json!({"subscribed":true,"types":["topic.message.created"],
                    "checkpoint":URL_SAFE_NO_PAD.encode(format!("{CONNECTION}:0")),
                    "checkpoint_sequence":0,"expired_through":0,"webhook_configured":false}),
                path => panic!("unexpected enrollment route: {path}"),
            };
            ([(ipc::ACTOR, "agent")], Json(value))
        });
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let listener = runtime
            .block_on(tokio::net::TcpListener::bind("127.0.0.1:0"))
            .unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let server = runtime.spawn(async move { axum::serve(listener, router).await.unwrap() });
        let temp = super::super::state::private_dir();
        let root = temp.path().canonicalize().unwrap();
        let directory = root.join("runtime");
        let repo = root.join("project");
        for folder in [&directory, &repo] {
            fs::DirBuilder::new().mode(0o700).create(folder).unwrap();
        }
        committed_repo(&repo);
        let provider = root.join("provider.env");
        let token = root.join("agent.token");
        fs::write(
            &provider,
            "OPENAI_TOKEN=fixture-key\nOPENAI_BASE_URL=https://provider.invalid/v1",
        )
        .unwrap();
        fs::write(&token, format!("as_a_{}", URL_SAFE_NO_PAD.encode([0; 32]))).unwrap();
        for file in [&provider, &token] {
            fs::set_permissions(file, fs::Permissions::from_mode(0o600)).unwrap();
        }
        let deadline = Utc::now() + chrono::TimeDelta::minutes(1);
        let run = |action: &str, harness: &str, read: bool, full: bool| {
            let mut body = json!({"action":action,"reuse":true,"options":{
                "id":"calendar","description":"Answer questions","topicId":TOPIC,"repo":repo,
                "harness":harness,"jcode":"/usr/bin/true","jcodeEnvFile":provider,"workspaceRead":read}});
            if full {
                body["options"]["workspaceFull"] = json!(true);
            }
            if action == "add" {
                body["publishBefore"] = json!(deadline);
                body["options"]["baseline"] = json!("main");
                body["options"]["connectionId"] = json!(CONNECTION);
                body["options"]["deviceId"] = json!("dev_0123456789abcdef0123456789abcdef");
                body["options"]["credentialFile"] = json!(token);
            }
            manage(&directory, &base, OWNER, body.to_string().as_bytes())
        };
        for action in ["prepare", "add"] {
            for (harness, read) in [("jcode", false), ("codex", true)] {
                assert_eq!(
                    run(action, harness, read, true),
                    Err(Enrollment(Rejection::WorkspaceFullUnsupported))
                );
            }
        }
        let full = |action| run(action, "jcode", true, true);
        assert_eq!(full("prepare").unwrap()["baseline"], "main");
        assert!(registry::configs(&directory).unwrap().is_empty());
        let receipt = full("add").unwrap();
        assert_eq!(receipt["workspaceAccess"], "workspace-full");
        let guide = directory.join("worktree-calendar/Agent.md");
        let document = fs::read_to_string(&guide).unwrap();
        for detail in ["calendar", "Answer questions", "项目副本", "读写"] {
            assert!(document.contains(detail), "missing {detail}");
        }
        assert!(!document.contains(root.to_str().unwrap()));
        assert!(!repo.join("Agent.md").exists());
        assert_eq!(
            receipt["workspace"],
            json!(directory.join("worktree-calendar"))
        );
        let configs = registry::configs(&directory).unwrap();
        assert_eq!(configs[0]["workspaceRead"], true);
        assert_eq!(configs[0]["workspaceFull"], true);
        assert!(configs[0].get("workspaceAccess").is_none());
        assert!(configs[0].get("writeGrant").is_none());
        let state = State::open(&directory).unwrap();
        state
            .write(c"managed-calendar.enrollment.json", &configs[0])
            .unwrap();
        state.write(c"managed-agents.json", &json!([])).unwrap();
        for pending in [true, false] {
            for action in ["prepare", "add"] {
                for read in [true, false] {
                    assert_eq!(
                        run(action, "jcode", read, false),
                        Err(Enrollment(Rejection::AccessMismatch))
                    );
                }
            }
            assert_eq!(full("prepare").unwrap()["enrollmentPending"], pending);
            assert_eq!(full("add").unwrap(), receipt);
            assert_eq!(registry::configs(&directory).unwrap(), configs);
        }
        let backfill = || {
            let local = crate::local::Local::claim(&directory, &base, CONNECTION).unwrap();
            local.backfill_guide().unwrap();
            fs::read_to_string(&guide).unwrap()
        };
        fs::remove_file(&guide).unwrap();
        fs::create_dir(&guide).unwrap();
        assert_eq!(
            full("add"),
            Err(SetError::Unconfirmed(RegistrationCause::WorkspaceGuide))
        );
        assert!(guide.is_dir());
        assert_eq!(registry::configs(&directory).unwrap(), configs);
        fs::remove_dir(&guide).unwrap();
        assert_eq!(backfill(), document);
        let target = json!({"id":"calendar","connectionId":CONNECTION,"expectedRevision":0});
        management::access(
            &directory,
            &base,
            OWNER,
            &target.to_string(),
            "workspace-read",
            deadline,
        )
        .unwrap();
        let downgraded = registry::configs(&directory).unwrap();
        assert!(backfill().contains("只读"));
        fs::write(&guide, "owner notes").unwrap();
        assert_eq!(backfill(), "owner notes");
        assert!(downgraded[0].get("workspaceFull").is_none());
        for action in ["prepare", "add"] {
            assert_eq!(full(action), Err(Enrollment(Rejection::AccessMismatch)));
        }
        assert_eq!(registry::configs(&directory).unwrap(), downgraded);
        server.abort();
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn interrupted_enrollment_resumes_its_own_worktree_without_removing_unknown_files() {
        let temp = super::super::state::private_dir();
        let root = temp.path().canonicalize().unwrap();
        let directory = root.join("runtime");
        let repo = root.join("project");
        for folder in [&directory, &repo] {
            fs::DirBuilder::new().mode(0o700).create(folder).unwrap();
        }
        let provider = root.join("provider.env");
        fs::write(&provider, "OPENAI_API_KEY=fixture-key\nOPENAI_BASE_URL=https://provider.invalid/v1\nOPENAI_MODEL=fixture").unwrap();
        fs::set_permissions(&provider, fs::Permissions::from_mode(0o600)).unwrap();
        let state = State::open(&directory).unwrap();
        let checkout = directory.join("worktree-calendar");
        let marker = c"managed-calendar.enrollment.json";
        let origin = "https://social.invalid";
        let owner = "usr_0123456789abcdef0123456789abcdef";
        let topic = "topic_0123456789abcdef0123456789abcdef";
        let connection = "agtc_0123456789abcdef0123456789abcdef";
        let branch = "agent-social/calendar-a123c56789abcdef0123456789abcdef";
        let authorized = "9999-12-31T23:59:59Z".parse().unwrap();
        let record = json!({"id":"calendar","name":"calendar","description":"Answer questions",
            "repo":repo,"apiOrigin":origin,"senderId":owner,"topicId":topic,"harness":"codex",
            "codex":"/usr/bin/true","codexEnvFile":provider,"workspaceRead":true,"baseline":"main",
            "branch":branch,"connectionId":connection,"deviceId":"dev_0123456789abcdef0123456789abcdef",
            "credentialFile":root.join("agent.token")});
        committed_repo(&repo);
        state.write(marker, &record).unwrap();
        assert!(registry::configs(&directory).unwrap().is_empty());

        fs::DirBuilder::new().mode(0o700).create(&checkout).unwrap();
        let unknown = checkout.join("keep.txt");
        fs::write(&unknown, "unknown workspace").unwrap();
        assert_eq!(
            complete_enrollment(&state, &checkout, marker, &[], &record, true, authorized),
            Err(SetError::Unconfirmed(RegistrationCause::GitWorktreeVerify))
        );
        assert_eq!(fs::read_to_string(&unknown).unwrap(), "unknown workspace");
        assert!(registry::configs(&directory).unwrap().is_empty());
        fs::remove_file(&unknown).unwrap();
        fs::remove_dir(&checkout).unwrap();

        worker_worktree::prepare(&repo, "main", &checkout, branch).unwrap();
        let git_marker = fs::read(checkout.join(".git")).unwrap();
        let mut prepare = json!({"action":"prepare","reuse":true,"options":{
            "id":"calendar","description":"Answer questions","repo":repo,"topicId":topic,"workspaceRead":true,
            "harness":"codex","codex":"/usr/bin/true","codexEnvFile":provider}});
        for (field, value, reason) in [
            ("name", json!("Different name"), Rejection::NameMismatch),
            ("name", json!("x".repeat(81)), Rejection::InvalidName),
            ("description", json!("123"), Rejection::InvalidDescription),
            ("harness", json!("other"), Rejection::HarnessUnsupported),
            ("codex", json!("relative"), Rejection::InvalidHarness),
            (
                "topicId",
                json!("topic_1123456789abcdef0123456789abcdef"),
                Rejection::TopicMismatch,
            ),
            (
                "repo",
                json!(root.join("project/.git")),
                Rejection::ProjectMismatch,
            ),
            ("baseline", json!("other"), Rejection::BaselineMismatch),
            ("workspaceRead", json!(false), Rejection::AccessMismatch),
        ] {
            let mut changed = prepare.clone();
            changed["options"][field] = value;
            assert_eq!(
                manage(&directory, origin, owner, changed.to_string().as_bytes()),
                Err(Enrollment(reason))
            );
        }
        assert_eq!(state.read(marker).unwrap().as_ref(), Some(&record));
        prepare["options"]["description"] = json!("Different job");
        assert_eq!(
            manage(&directory, origin, owner, prepare.to_string().as_bytes()),
            Err(Enrollment(Rejection::DescriptionMismatch))
        );
        prepare["options"]["description"] = json!("Answer questions");
        let plan = manage(&directory, origin, owner, prepare.to_string().as_bytes()).unwrap();
        assert_eq!(plan["connectionId"], connection);
        assert_eq!(plan["enrollmentPending"], true);
        let dirty = checkout.join("pending.txt");
        fs::write(&dirty, "uncommitted work").unwrap();
        assert_eq!(
            complete_enrollment(&state, &checkout, marker, &[], &record, true, authorized),
            Err(SetError::Unconfirmed(RegistrationCause::GitWorktreeVerify))
        );
        assert_eq!(fs::read_to_string(&dirty).unwrap(), "uncommitted work");
        assert!(registry::configs(&directory).unwrap().is_empty());
        fs::remove_file(&dirty).unwrap();
        assert_eq!(
            complete_enrollment(
                &state,
                &checkout,
                marker,
                &[],
                &record,
                true,
                DateTime::<Utc>::UNIX_EPOCH,
            ),
            Err(SetError::SessionExpired)
        );
        assert_eq!(state.read(marker).unwrap().as_ref(), Some(&record));
        assert!(registry::configs(&directory).unwrap().is_empty());
        super::super::state::DIRECTORY_SYNC_ERROR.set(Some(ErrorKind::TimedOut));
        assert_eq!(
            complete_enrollment(&state, &checkout, marker, &[], &record, true, authorized),
            Err(SetError::State)
        );
        assert_eq!(fs::read(checkout.join(".git")).unwrap(), git_marker);
        assert_eq!(registry::configs(&directory).unwrap(), vec![record.clone()]);
        assert_eq!(state.read(marker).unwrap().as_ref(), Some(&record));
        super::super::state::DIRECTORY_SYNC_ERROR.set(Some(ErrorKind::TimedOut));
        assert_eq!(
            confirm_existing_enrollment(&state, marker),
            Err(SetError::State)
        );
        assert_eq!(state.read(marker).unwrap().as_ref(), Some(&record));
        confirm_existing_enrollment(&state, marker).unwrap();
        assert_eq!(fs::read(checkout.join(".git")).unwrap(), git_marker);
        assert_eq!(registry::configs(&directory).unwrap(), vec![record]);
        assert_eq!(state.read(marker).unwrap(), Some(Value::Null));
        prepare["options"]["name"] = json!("New name");
        assert_eq!(
            manage(&directory, origin, owner, prepare.to_string().as_bytes()),
            Err(Enrollment(Rejection::NameMismatch))
        );
        assert_eq!(
            manage(
                &directory,
                origin,
                "usr_11111111111111111111111111111111",
                prepare.to_string().as_bytes()
            ),
            Err(Enrollment(Rejection::IdConflict))
        );
    }

    #[test]
    fn baseline_validation_preserves_unconfirmed_git_errors() {
        for kind in [
            ErrorKind::TimedOut,
            ErrorKind::Interrupted,
            ErrorKind::InvalidData,
        ] {
            assert!(matches!(
                baseline_error(kind.into()),
                SetError::Unconfirmed(_)
            ));
        }
        assert!(matches!(
            baseline_error(std::io::Error::other("not a direct local ref")),
            SetError::Invalid
        ));
    }
}
