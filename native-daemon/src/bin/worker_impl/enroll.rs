use super::{
    codex, jcode,
    management::{self, SetError},
    registry,
    state::State,
    worker_remote::RemoteClient,
    worker_worktree,
};
use agent_social_local_ipc as ipc;
use chrono::{DateTime, Utc};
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
}

fn private_credential(path: &Path, repo: &Path, directory: &Path) -> Result<String, SetError> {
    if !path.is_absolute() {
        return Err(SetError::Invalid);
    }
    let parent = path.parent().ok_or(SetError::Invalid)?;
    let resolved = parent
        .canonicalize()
        .map_err(|_| SetError::Invalid)?
        .join(path.file_name().ok_or(SetError::Invalid)?);
    if [repo, directory]
        .into_iter()
        .any(|root| path.starts_with(root) || resolved.starts_with(root))
    {
        return Err(SetError::Invalid);
    }
    registry::credential(&resolved, None).ok_or(SetError::Invalid)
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
        if request.reuse
            || request.initialize_repo
            || !request.initial_files.is_empty()
            || (cfg!(windows) && request.mode != "read-only")
        {
            return Err(SetError::Invalid);
        }
        let state = State::open(directory).map_err(|_| SetError::State)?;
        return management::access(
            &state,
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
        || !options.claude.is_empty()
        || !options.claude_env_file.is_empty()
        || !options.context_file.is_empty()
        || !options.repo.is_absolute()
        || (cfg!(windows)
            && (options.workspace_read || !matches!(options.harness.as_str(), "" | "jcode")))
    {
        return Err(SetError::Invalid);
    }
    let alias = &options.id;
    let name = options.name.trim();
    let name = if name.is_empty() { alias } else { name };
    let introduction = options.description.trim();
    if !registry::valid_settings(
        &json!({"name":name, "introduction":introduction, "newMessages":"topic-policy",
            "replyPolicy":"automatic", "lazyLoading":false, "contextMessages":0}),
    ) {
        return Err(SetError::Invalid);
    }

    let state = State::open(directory).map_err(|_| SetError::State)?;
    let directory = directory.canonicalize().map_err(|_| SetError::State)?;
    let repo = options.repo.canonicalize().map_err(|_| SetError::Invalid)?;
    if !repo.is_dir() || directory.starts_with(&repo) || repo.starts_with(&directory) {
        return Err(SetError::Invalid);
    }
    let (harness, provider) = match options.harness.as_str() {
        "" | "jcode"
            if options.codex.as_os_str().is_empty()
                && options.codex_env_file.as_os_str().is_empty() =>
        {
            if !options.jcode.is_absolute() {
                return Err(SetError::Invalid);
            }
            // On macOS the launcher path is kept, not its target: Jcode's own installer links
            // ~/.local/bin/jcode to the current build, and the Worker resolves it on every turn.
            if cfg!(windows) {
                options.jcode = options
                    .jcode
                    .canonicalize()
                    .map_err(|_| SetError::Invalid)?;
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
                    _ => SetError::Invalid,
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
                .map_err(|_| SetError::Invalid)?;
            (
                "codex",
                json!({"codex":options.codex,"codexEnvFile":options.codex_env_file}),
            )
        }
        _ => return Err(SetError::Invalid),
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
                let client = RemoteClient::new(
                    base,
                    token.as_deref().ok_or(SetError::Invalid)?,
                    owner,
                    &options.connection_id,
                    &options.topic_id,
                )
                .await
                .map_err(|_| SetError::State)?;
                client
                    .check_enrollment_topic()
                    .await
                    .map_err(|_| SetError::State)?;
                if add && request.reuse {
                    client.checkpoint().await.map_err(|_| SetError::State)?;
                }
                Ok(())
            })?;
    }
    let _guard = state
        .lock(c"status.lock", Duration::from_secs(2))
        .map_err(|_| SetError::State)?;
    let configs = registry::configs(&directory).map_err(|_| SetError::State)?;
    let registered = configs.iter().find(|record| record["id"] == alias.as_str());
    let marker =
        CString::new(format!("managed-{alias}.enrollment.json")).map_err(|_| SetError::Invalid)?;
    let pending = if registered.is_none() {
        state
            .read(&marker)
            .map_err(|_| SetError::State)?
            .filter(|value| !value.is_null())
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
        return Err(SetError::Invalid);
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
        return Err(SetError::Invalid);
    }
    let checkout = directory.join(format!("worktree-{alias}"));
    let access = if options.workspace_read {
        "workspace-read"
    } else {
        "read-only"
    };
    if let Some(record) = existing {
        let baseline = record["baseline"]
            .as_str()
            .filter(|value| !value.is_empty())
            .ok_or(SetError::Invalid)?;
        if !request.reuse
            || record["id"] != alias.as_str()
            || record["apiOrigin"] != base
            || record["senderId"] != owner
            || record["topicId"] != options.topic_id
            || record["name"] != name
            || record["description"] != introduction
            || record["repo"] != json!(repo)
            || record["harness"] != harness
            || (!requested.is_empty() && requested != baseline)
            || provider
                .as_object()
                .is_none_or(|fields| fields.iter().any(|(key, value)| record[key] != *value))
            || record["workspaceRead"].as_bool().unwrap_or(false) != options.workspace_read
            || record["workspaceFull"] == true
            || !matches!(
                record["workspaceAccess"].as_str(),
                None | Some("" | "read-only")
            )
            || (exact
                && (record["connectionId"] != options.connection_id
                    || record["deviceId"] != options.device_id
                    || record["credentialFile"] != json!(options.credential_file)))
        {
            return Err(SetError::Invalid);
        }
        let present = private_checkout(&checkout)?;
        if registered.is_some() && !present {
            return Err(SetError::Invalid);
        }
        worker_worktree::verify_baseline(&repo, baseline).map_err(baseline_error)?;
        if let Some(deadline) = request.publish_before {
            if let Some(pending) = pending.as_ref() {
                complete_enrollment(
                    &state, &checkout, &marker, &configs, pending, true, deadline,
                )?;
            } else {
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
    if configs.len() >= registry::MAX_AGENTS
        || (exact
            && configs
                .iter()
                .any(|record| record["connectionId"] == options.connection_id))
        || !fs::symlink_metadata(&checkout).is_err_and(|error| error.kind() == ErrorKind::NotFound)
    {
        return Err(SetError::Invalid);
    }
    let baseline = if requested.is_empty() {
        worker_worktree::current_baseline(&repo).map_err(baseline_error)?
    } else {
        requested.to_owned()
    };
    worker_worktree::verify_baseline(&repo, &baseline).map_err(baseline_error)?;
    if let Some(deadline) = request.publish_before {
        let branch = format!("agent-social/{alias}-{}", Uuid::new_v4().simple());
        let mut record = json!({"id":alias, "name":name, "description":introduction, "repo":repo,
            "baseline":baseline, "branch":branch, "apiOrigin":base, "senderId":owner, "topicId":options.topic_id,
            "connectionId":options.connection_id, "deviceId":options.device_id, "credentialFile":options.credential_file,
            "harness":harness, "workspaceRead":options.workspace_read});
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

fn private_checkout(path: &Path) -> Result<bool, SetError> {
    match fs::symlink_metadata(path) {
        Ok(info) if info.is_dir() => {
            #[cfg(unix)]
            let private = ipc::private(&info);
            #[cfg(windows)]
            let private = ipc::windows::hold_private_dir(path).is_ok();
            private.then_some(true).ok_or(SetError::Invalid)
        }
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(false),
        _ => Err(SetError::Invalid),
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
        return Err(SetError::Invalid);
    }
    if !pending {
        state.write(marker, record).map_err(|_| SetError::State)?;
    }
    if present {
        worker_worktree::verify_enrollment_checkout(repo, baseline, checkout, branch)
            .map_err(|_| SetError::State)?;
    } else {
        worker_worktree::prepare(repo, baseline, checkout, branch).map_err(|_| SetError::State)?;
    }
    if !state
        .write_before(c"managed-agents.json", &configs, Some(deadline))
        .map_err(|_| SetError::State)?
    {
        return Err(SetError::SessionExpired);
    }
    let _ = state.write(marker, &Value::Null);
    Ok(())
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
        ErrorKind::TimedOut | ErrorKind::Interrupted | ErrorKind::InvalidData => SetError::State,
        _ => SetError::Invalid,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(target_os = "macos")]
    use std::os::unix::fs::{DirBuilderExt, PermissionsExt};

    #[cfg(target_os = "macos")]
    fn committed_repo(repo: &Path) {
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
    fn jcode_preflight_accepts_any_build_through_a_launcher_link() {
        let provider = "OPENAI_TOKEN=fixture-key\nOPENAI_BASE_URL=https://provider.invalid/v1";
        let result = preflight("jcode", Path::new("/usr/bin/true"), "https://social.invalid", provider);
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
        std::os::unix::fs::symlink(root.join("builds/stable/jcode"), root.join("bin/jcode")).unwrap();
        let result = preflight("jcode", &root.join("bin/jcode"), "https://social.invalid", provider);
        assert_eq!(result.unwrap()["baseline"], "main");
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
            Err(SetError::State)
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
        prepare["options"]["description"] = json!("Different job");
        assert_eq!(
            manage(&directory, origin, owner, prepare.to_string().as_bytes()),
            Err(SetError::Invalid)
        );
        prepare["options"]["description"] = json!("Answer questions");
        let plan = manage(&directory, origin, owner, prepare.to_string().as_bytes()).unwrap();
        assert_eq!(plan["connectionId"], connection);
        assert_eq!(plan["enrollmentPending"], true);
        let dirty = checkout.join("pending.txt");
        fs::write(&dirty, "uncommitted work").unwrap();
        assert_eq!(
            complete_enrollment(&state, &checkout, marker, &[], &record, true, authorized),
            Err(SetError::State)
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
    }

    #[test]
    fn baseline_validation_preserves_unconfirmed_git_errors() {
        for kind in [
            ErrorKind::TimedOut,
            ErrorKind::Interrupted,
            ErrorKind::InvalidData,
        ] {
            assert!(matches!(baseline_error(kind.into()), SetError::State));
        }
        assert!(matches!(
            baseline_error(std::io::Error::other("not a direct local ref")),
            SetError::Invalid
        ));
    }
}
