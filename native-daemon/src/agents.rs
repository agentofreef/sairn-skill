#[cfg(any(
    unix,
    all(windows, target_pointer_width = "64", feature = "native-worker")
))]
mod enrollment;
mod revocation;
#[cfg(any(
    unix,
    all(windows, target_pointer_width = "64", feature = "native-worker")
))]
mod worker;

use crate::{Failure, Profile, projection::Projection};
use agent_social_local_ipc as ipc;
use agent_social_runtime::registration_response;
use axum::{
    body::Body,
    http::{HeaderMap, Method, Request, StatusCode},
};
use chrono::DateTime;
use revocation::{Confirmation, Confirmations};
pub(crate) use revocation::{persisted_proxy_revocation, proxy_revocation_id};
use rusqlite::{Connection, params};
use serde::Deserialize;
use serde_json::{Map, Value};
use std::{collections::HashSet, path::PathBuf, sync::MutexGuard};
#[cfg(all(test, unix, feature = "worker-candidate"))]
pub(crate) use worker::pause_before_management_reap;
#[cfg(any(
    unix,
    all(windows, target_pointer_width = "64", feature = "native-worker")
))]
use {
    axum::{body::to_bytes, http::header},
    serde::Serialize,
    std::{collections::HashMap, error::Error as _, io, sync::Mutex, time::Duration},
    tokio::time::{Instant, timeout, timeout_at},
    worker::{Child, Inventory, WorkerProgram},
};

const PATH: &str = "/local/v1/agents";
const INSPECTOR: &str = "/local/v1/agents/inspector";
#[cfg(any(
    unix,
    all(windows, target_pointer_width = "64", feature = "native-worker")
))]
const GRANTS: &str = "/v1/agent/connections";
const IDENTITY: &str = "/v1/agent/status";
#[cfg(any(
    unix,
    all(windows, target_pointer_width = "64", feature = "native-worker")
))]
const BODY_LIMIT: usize = 16 << 10;
#[cfg(any(
    unix,
    all(windows, target_pointer_width = "64", feature = "native-worker")
))]
const UPSTREAM_LIMIT: usize = 64 << 20;
#[cfg(any(
    unix,
    all(windows, target_pointer_width = "64", feature = "native-worker")
))]
const UPSTREAM_TIMEOUT: Duration = Duration::from_secs(6);
pub(crate) const MANAGED_PATH: &str = "/local/v1/managed-agents/";
pub(crate) const MANAGED_ENROLLMENT: bool = cfg!(any(
    unix,
    all(
        windows,
        target_pointer_width = "64",
        feature = "native-worker"
    )
));

type AgentKey = (String, String);

pub(crate) struct Agents {
    #[cfg(any(
        unix,
        all(windows, target_pointer_width = "64", feature = "native-worker")
    ))]
    worker: WorkerProgram,
    #[cfg(any(
        unix,
        all(windows, target_pointer_width = "64", feature = "native-worker")
    ))]
    processes: tokio::sync::Mutex<HashMap<AgentKey, Child>>,
    #[cfg(any(
        unix,
        all(windows, target_pointer_width = "64", feature = "native-worker")
    ))]
    inventory: Mutex<Option<Inventory>>,
    confirmed: Confirmations,
}

#[cfg(any(
    unix,
    all(windows, target_pointer_width = "64", feature = "native-worker")
))]
#[derive(Clone, Eq, Hash, PartialEq)]
struct Removal {
    base: String,
    owner: String,
    id: String,
}

impl Agents {
    pub(crate) fn new(directory: PathBuf) -> Self {
        #[cfg(all(
            windows,
            not(all(target_pointer_width = "64", feature = "native-worker"))
        ))]
        let _ = directory;
        Self {
            #[cfg(any(
                unix,
                all(windows, target_pointer_width = "64", feature = "native-worker")
            ))]
            worker: WorkerProgram::new(directory),
            #[cfg(any(
                unix,
                all(windows, target_pointer_width = "64", feature = "native-worker")
            ))]
            processes: Default::default(),
            #[cfg(any(
                unix,
                all(windows, target_pointer_width = "64", feature = "native-worker")
            ))]
            inventory: Default::default(),
            confirmed: Default::default(),
        }
    }

    #[cfg(all(test, unix, feature = "worker-candidate"))]
    pub(crate) fn with_test_worker(directory: PathBuf, executable: PathBuf) -> Self {
        let mut agents = Self::new(directory);
        agents.worker.executable = Some(executable);
        agents
    }

    #[cfg(any(
        unix,
        all(windows, target_pointer_width = "64", feature = "native-worker")
    ))]
    pub(crate) fn credentials(&self) -> Vec<Profile> {
        let Ok(inventory) = self.inventory.lock() else {
            return Vec::new();
        };
        let Some(inventory) = inventory.as_ref() else {
            return Vec::new();
        };
        let mut seen = HashSet::new();
        inventory
            .entries
            .iter()
            .filter(|entry| !self.confirmed_revoked(&entry.base, &entry.id))
            .filter_map(|entry| Profile::new(&entry.base, &entry.token))
            .filter(|profile| profile.actor == "agent" && seen.insert(profile.key.clone()))
            .collect()
    }

    #[cfg(any(
        unix,
        all(windows, target_pointer_width = "64", feature = "native-worker")
    ))]
    pub(crate) fn operator_snapshot(&self, path: &str, base: &str) -> Result<Value, Failure> {
        let inventory = self.inventory.lock().map_err(|_| runtime_unavailable())?;
        let inventory = inventory.as_ref().ok_or_else(runtime_unavailable)?;
        match path {
            "/local/v1/runtime" => inventory.runtime.clone().ok_or_else(runtime_unavailable),
            "/local/v1/bindings" => {
                let base = ipc::normalize_base(base);
                Ok(Value::Array(
                    inventory
                        .entries
                        .iter()
                        .filter(|entry| base.as_deref() == Some(entry.base.as_str()))
                        .filter_map(|entry| entry.binding.clone())
                        .collect(),
                ))
            }
            _ => Err(not_found()),
        }
    }

    #[cfg(all(
        windows,
        not(all(target_pointer_width = "64", feature = "native-worker"))
    ))]
    pub(crate) fn operator_snapshot(&self, _path: &str, _base: &str) -> Result<Value, Failure> {
        Err(runtime_unavailable())
    }

    pub(crate) fn confirmed_revoked(&self, base: &str, id: &str) -> bool {
        self.confirmed
            .any(|confirmation| confirmation.matches(base, id))
    }

    pub(crate) fn has_unrecorded_revocations(&self) -> bool {
        self.confirmed.pending()
    }

    pub(crate) fn record_proxy_revocation(
        &self,
        projection: &Projection,
        profile: &Profile,
        id: &str,
    ) -> Result<(), Failure> {
        if profile.actor != "human" {
            return Err(Failure::new(StatusCode::FORBIDDEN, "actor_mismatch"));
        }
        if !valid_id(id, "agtc_") {
            return Err(connection_missing());
        }
        let key = (profile.base.clone(), id.to_owned());
        let result = self
            .confirmed
            .record(projection, Confirmation::Revoked(key.clone()));
        #[cfg(any(
            unix,
            all(windows, target_pointer_width = "64", feature = "native-worker")
        ))]
        if let Ok(mut inventory) = self.inventory.lock()
            && let Some(inventory) = inventory.as_mut()
        {
            inventory.mark_revoked(&key.0, &key.1);
        }
        #[cfg(any(
            unix,
            all(windows, target_pointer_width = "64", feature = "native-worker")
        ))]
        if let Ok(mut processes) = self.processes.try_lock()
            && let Some(process) = processes.get_mut(&key)
        {
            process.stdin.take();
        }
        result
    }

    #[cfg(all(
        windows,
        not(all(target_pointer_width = "64", feature = "native-worker"))
    ))]
    pub(crate) fn retry_revocations(&self, projection: &Projection) -> Result<(), Failure> {
        self.confirmed.retry(projection)
    }

    #[cfg(any(
        unix,
        all(windows, target_pointer_width = "64", feature = "native-worker")
    ))]
    pub(crate) async fn reconcile(&self, projection: &Projection) -> Result<(), Failure> {
        let mut processes = self.processes.lock().await;
        let mut result = self.confirmed.retry(projection);
        let removals = removals(projection)?;
        let removed: HashSet<_> = removals
            .iter()
            .map(|(removal, _)| (removal.base.clone(), removal.id.clone()))
            .collect();
        let revoked = revocation::blocked(projection)?;
        let normal_revoked = |key: &AgentKey| {
            revoked.contains(key) || self.confirmed.any(|confirmation| matches!(confirmation, Confirmation::Revoked(confirmed) if confirmed == key))
        };
        for (key, process) in processes.iter_mut() {
            if removed.contains(key)
                || normal_revoked(key)
                || self.confirmed_revoked(&key.0, &key.1)
            {
                process.stdin.take();
            }
        }
        let report = self.worker.inventory(None).await;
        if let Ok(mut inventory) = report {
            processes.retain(|key, child| {
                if normal_revoked(key)
                    || !inventory
                        .entries
                        .iter()
                        .any(|entry| entry.runnable && entry.base == key.0 && entry.id == key.1)
                {
                    child.stdin.take();
                }
                !matches!(child.try_wait(), Ok(Some(_)))
            });
            let mut pending = Vec::new();
            for entry in &inventory.entries {
                let key = entry.key();
                if normal_revoked(&key) {
                    pending.push(key);
                    continue;
                }
                if entry.runnable
                    && !removed.contains(&key)
                    && !self.confirmed_revoked(&entry.base, &entry.id)
                    && !processes.contains_key(&key)
                    && let Ok(mut process) = self.worker.start(&entry.base, &entry.id)
                {
                    if self.confirmed_revoked(&key.0, &key.1) {
                        process.stdin.take();
                    }
                    processes.insert(key, process);
                }
            }
            for (base, id) in pending {
                inventory.mark_revoked(&base, &id);
            }
            for key in &removed {
                inventory.remove(&key.0, &key.1);
            }
            *self.inventory.lock().map_err(|_| runtime_unavailable())? = Some(inventory);
        } else {
            *self.inventory.lock().map_err(|_| runtime_unavailable())? = None;
            result = Err(runtime_unavailable());
        }
        for (removal, detached) in removals {
            if !detached && let Err(error) = self.detach(projection, &mut processes, &removal).await
            {
                result = Err(error);
            }
        }
        result
    }

    #[cfg(any(
        unix,
        all(windows, target_pointer_width = "64", feature = "native-worker")
    ))]
    pub(crate) async fn stop_workers(
        &self,
        force_at: Instant,
        deadline: Instant,
    ) -> io::Result<()> {
        let timed_out = |error| io::Error::new(io::ErrorKind::TimedOut, error);
        let mut processes = timeout_at(deadline, self.processes.lock())
            .await
            .map_err(timed_out)?;
        for child in processes.values_mut() {
            child.stdin.take();
        }
        let stopped = timeout_at(force_at, async {
            for child in processes.values_mut() {
                child.wait().await?;
            }
            Ok(())
        })
        .await
        .unwrap_or_else(|error| Err(timed_out(error)));
        if stopped.is_err() {
            for child in processes.values_mut() {
                let _ = child.start_kill();
            }
            timeout_at(deadline, async {
                let mut outcome = Ok(());
                for child in processes.values_mut() {
                    if let Err(error) = child.wait().await {
                        outcome = Err(error);
                    }
                }
                outcome
            })
            .await
            .map_err(timed_out)??;
        }
        stopped
    }

    pub(crate) async fn serve(
        &self,
        projection: &Projection,
        remote: &reqwest::Client,
        profile: &Profile,
        request: Request<Body>,
    ) -> Result<Value, Failure> {
        let operation = Operation::for_request(&request).ok_or_else(not_found)?;
        let expected = request.headers().get_all(ipc::EXPECT_ACTOR);
        if profile.actor != "human"
            || (request.headers().contains_key(ipc::EXPECT_ACTOR)
                && (expected.iter().count() != 1
                    || expected.iter().next().is_none_or(|value| value != "human")))
        {
            return Err(Failure::new(StatusCode::FORBIDDEN, "actor_mismatch"));
        }
        if let Operation::List { inspector } = operation {
            if inspector && single_header(request.headers(), ipc::EXPECT_ACTOR) != Some("human") {
                return Err(Failure::new(StatusCode::FORBIDDEN, "actor_mismatch"));
            }
            return self.settings(projection, profile, inspector).await;
        }
        #[cfg(all(
            windows,
            not(all(target_pointer_width = "64", feature = "native-worker"))
        ))]
        {
            let _ = remote;
            Err(management_unsupported())
        }
        #[cfg(any(
            unix,
            all(windows, target_pointer_width = "64", feature = "native-worker")
        ))]
        self.mutate(projection, remote, profile, request, operation)
            .await
    }

    #[cfg(all(
        windows,
        not(all(target_pointer_width = "64", feature = "native-worker"))
    ))]
    pub(crate) async fn manage(
        &self,
        _projection: &Projection,
        _remote: &reqwest::Client,
        profile: &Profile,
        request: Request<Body>,
    ) -> Result<Value, Failure> {
        managed_action(&request, profile)?;
        Err(management_unsupported())
    }

    #[cfg(any(
        unix,
        all(windows, target_pointer_width = "64", feature = "native-worker")
    ))]
    async fn mutate(
        &self,
        projection: &Projection,
        remote: &reqwest::Client,
        profile: &Profile,
        request: Request<Body>,
        operation: Operation,
    ) -> Result<Value, Failure> {
        let id = request.uri().path()[PATH.len() + 1..]
            .trim_end_matches("/hide")
            .to_owned();
        let body = if matches!(operation, Operation::Set) {
            Some(read_settings(request).await?)
        } else {
            None
        };
        let mut processes = self.processes.lock().await;
        let verified = timeout(UPSTREAM_TIMEOUT, async {
            let owner = live_owner(remote, profile).await?;
            match operation {
                Operation::Set | Operation::Hide => {
                    let grant = lookup_grant(remote, profile, &id)
                        .await?
                        .ok_or_else(connection_missing)?;
                    if operation == Operation::Set {
                        if grant.revoked_at.is_some() {
                            return Err(Failure::new(StatusCode::FORBIDDEN, "agent_grant_revoked"));
                        }
                        if grant
                            .expires_at
                            .is_some_and(|expires| expires <= chrono::Utc::now())
                        {
                            return Err(Failure::new(StatusCode::FORBIDDEN, "agent_grant_expired"));
                        }
                    } else if grant.revoked_at.is_none() {
                        return Err(Failure::new(StatusCode::CONFLICT, "agent_not_revoked"));
                    }
                }
                Operation::Remove => {
                    let response = upstream(
                        remote,
                        profile,
                        Method::DELETE,
                        &format!("{GRANTS}/{id}"),
                        None,
                    )
                    .await?;
                    if response.status() != StatusCode::NO_CONTENT {
                        return Err(unconfirmed());
                    }
                }
                Operation::List { .. } => unreachable!(),
            }
            Ok(Removal {
                base: profile.base.clone(),
                owner,
                id,
            })
        })
        .await
        .unwrap_or_else(|_| Err(unconfirmed()));
        let removal = match verified {
            Err(error) if error.status == StatusCode::UNAUTHORIZED => {
                let _ = projection.invalidate(profile, None);
                return Err(error);
            }
            result => result?,
        };
        match operation {
            Operation::Set => {
                if self.confirmed.any(|confirmation| matches!(confirmation, Confirmation::Removed(_)) && confirmation.matches(&removal.base, &removal.id))
                    || db(projection)?.query_row(
                        "SELECT EXISTS(SELECT 1 FROM roster_tombstones WHERE api_base=? AND connection_id=?)",
                        params![removal.base, removal.id],
                        |row| row.get::<_, bool>(0),
                    ).map_err(|_| cache_error())?
                {
                    return Err(connection_missing());
                }
                self.worker
                    .set(&removal.base, &removal.id, body.unwrap())
                    .await
            }
            Operation::Hide => {
                hide(projection, &removal)?;
                Ok(Value::Null)
            }
            Operation::Remove => {
                self.confirmed
                    .record(projection, Confirmation::Removed(removal.clone()))?;
                self.detach(projection, &mut processes, &removal).await?;
                Ok(Value::Null)
            }
            Operation::List { .. } => unreachable!(),
        }
    }

    pub(crate) fn decorate_roster(
        &self,
        projection: &Projection,
        profile: &Profile,
        owner: &str,
        body: &mut Value,
    ) -> Result<(), Failure> {
        if profile.actor != "human" || !valid_id(owner, "usr_") {
            return Err(unauthorized());
        }
        let items = body
            .get_mut("items")
            .and_then(Value::as_array_mut)
            .ok_or_else(unconfirmed)?;
        let connection = db(projection)?;
        let hidden = hidden_ids(&connection, &profile.base, owner)?;
        for item in items {
            let item = item.as_object_mut().ok_or_else(unconfirmed)?;
            item.remove("hidden");
            if item.get("revoked_at").is_none_or(Value::is_null)
                && let Some(id) = item.get("id").and_then(Value::as_str)
                && let Some(stamp) = revocation::persisted_stamp(&connection, &profile.base, id)
                    .map_err(|_| cache_error())?
            {
                item.insert("revoked_at".into(), Value::String(stamp));
            }
            if item
                .get("id")
                .and_then(Value::as_str)
                .is_some_and(|id| hidden.contains(id))
                && item
                    .get("revoked_at")
                    .and_then(Value::as_str)
                    .is_some_and(revocation_stamp)
            {
                item.insert("hidden".into(), Value::Bool(true));
            }
        }
        Ok(())
    }

    async fn settings(
        &self,
        projection: &Projection,
        profile: &Profile,
        inspector: bool,
    ) -> Result<Value, Failure> {
        let response = |settings: Map<String, Value>, workspaces: Map<String, Value>| {
            if inspector {
                serde_json::json!({"settings":settings, "workspaces":workspaces})
            } else {
                Value::Object(settings)
            }
        };
        let owner = cached_owner(projection, profile)?;
        if cached_grants(projection, profile, &owner)?.is_empty() {
            return Ok(response(Map::new(), Map::new()));
        }
        let unavailable = || {
            Failure::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                "agent_settings_unavailable",
            )
        };
        #[cfg(all(
            windows,
            not(all(target_pointer_width = "64", feature = "native-worker"))
        ))]
        return Err(unavailable());
        #[cfg(any(
            unix,
            all(windows, target_pointer_width = "64", feature = "native-worker")
        ))]
        {
            let inventory = self
                .worker
                .inventory(inspector.then_some((&profile.base, &owner)))
                .await
                .map_err(|_| unavailable())?;
            if cached_owner(projection, profile)? != owner {
                return Err(unauthorized());
            }
            let ids = cached_grants(projection, profile, &owner)?;
            let mut settings = Map::new();
            let mut workspaces = Map::new();
            for entry in inventory.entries {
                if entry.base != profile.base || !ids.contains(&entry.id) {
                    continue;
                }
                if inspector
                    && !self.enrollment_blocked(projection, &profile.base, &entry.id)?
                    && let Some(grant) = cached_workspace_grant(projection, profile, &entry.id)?
                    && let Some(workspace) = entry.inspector_workspace(&owner, &grant)
                {
                    workspaces.insert(entry.id.clone(), workspace);
                }
                if let Some(value) = entry.settings {
                    settings.insert(entry.id, value);
                }
            }
            Ok(response(settings, workspaces))
        }
    }

    #[cfg(any(
        unix,
        all(windows, target_pointer_width = "64", feature = "native-worker")
    ))]
    async fn detach(
        &self,
        projection: &Projection,
        processes: &mut HashMap<AgentKey, Child>,
        removal: &Removal,
    ) -> Result<(), Failure> {
        if let Some(process) = processes.get_mut(&(removal.base.clone(), removal.id.clone())) {
            process.stdin.take();
        }
        if let Some(inventory) = self.inventory.lock().map_err(|_| incomplete())?.as_mut() {
            inventory.remove(&removal.base, &removal.id);
        }
        self.worker
            .detach(&removal.base, &removal.id)
            .await
            .map_err(|_| incomplete())?;
        db(projection).map_err(|_| incomplete())?.execute(
            "UPDATE roster_tombstones SET detached=1 WHERE api_base=? AND owner_id=? AND connection_id=?",
            params![removal.base, removal.owner, removal.id],
        ).map_err(|_| incomplete())?;
        Ok(())
    }
}

fn managed_action<'request>(
    request: &'request Request<Body>,
    profile: &Profile,
) -> Result<&'request str, Failure> {
    let action = request
        .uri()
        .path()
        .strip_prefix(MANAGED_PATH)
        .filter(|action| {
            matches!(
                *action,
                "create" | "pause" | "resume" | "migrate" | "access"
            )
        })
        .filter(|_| request.method() == Method::POST && request.uri().query().is_none())
        .ok_or_else(not_found)?;
    if profile.actor != "human"
        || single_header(request.headers(), ipc::EXPECT_ACTOR) != Some("human")
        || request.headers().contains_key(ipc::SNAPSHOT)
    {
        return Err(Failure::new(StatusCode::FORBIDDEN, "actor_mismatch"));
    }
    if reqwest::Url::parse(&profile.base).is_ok_and(|url| url.path() != "/") {
        return Err(Failure::new(
            StatusCode::BAD_REQUEST,
            "agent_management_rejected",
        ));
    }
    Ok(action)
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum Operation {
    List { inspector: bool },
    Set,
    Hide,
    Remove,
}

impl Operation {
    fn for_request(request: &Request<Body>) -> Option<Self> {
        let path = request.uri().path();
        if request.uri().query().is_some() {
            return None;
        }
        if request.method() == Method::GET && matches!(path, PATH | INSPECTOR) {
            return Some(Self::List {
                inspector: path == INSPECTOR,
            });
        }
        if request.headers().contains_key(ipc::SNAPSHOT) {
            return None;
        }
        let id = path.strip_prefix(PATH)?.strip_prefix('/')?;
        match *request.method() {
            Method::PUT if valid_id(id, "agtc_") => Some(Self::Set),
            Method::DELETE if valid_id(id, "agtc_") => Some(Self::Remove),
            Method::POST
                if id
                    .strip_suffix("/hide")
                    .is_some_and(|id| valid_id(id, "agtc_")) =>
            {
                Some(Self::Hide)
            }
            _ => None,
        }
    }
}

#[cfg(any(
    unix,
    all(windows, target_pointer_width = "64", feature = "native-worker")
))]
#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Settings {
    name: String,
    introduction: String,
    new_messages: String,
    reply_policy: String,
    lazy_loading: bool,
    context_messages: i64,
}

#[cfg(any(
    unix,
    all(windows, target_pointer_width = "64", feature = "native-worker")
))]
#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct SettingsUpdate {
    name: String,
    introduction: String,
    new_messages: String,
    reply_policy: String,
    lazy_loading: bool,
    context_messages: i64,
    #[serde(
        default,
        deserialize_with = "deserialize_expected_settings",
        skip_serializing_if = "Option::is_none"
    )]
    expected: Option<Settings>,
}

#[cfg(any(
    unix,
    all(windows, target_pointer_width = "64", feature = "native-worker")
))]
fn deserialize_expected_settings<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<Settings>, D::Error> {
    struct ExpectedSettings;

    impl<'de> serde::de::Visitor<'de> for ExpectedSettings {
        type Value = Settings;

        fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            formatter.write_str("an expected settings object")
        }

        fn visit_map<M: serde::de::MapAccess<'de>>(self, map: M) -> Result<Settings, M::Error> {
            Settings::deserialize(serde::de::value::MapAccessDeserializer::new(map))
        }
    }

    deserializer.deserialize_map(ExpectedSettings).map(Some)
}

#[cfg(any(
    unix,
    all(windows, target_pointer_width = "64", feature = "native-worker")
))]
async fn read_settings(request: Request<Body>) -> Result<Vec<u8>, Failure> {
    let settings = read_agent_json::<SettingsUpdate>(request).await?;
    serde_json::to_vec(&settings).map_err(|_| cache_error())
}

#[cfg(any(
    unix,
    all(windows, target_pointer_width = "64", feature = "native-worker")
))]
async fn read_agent_json<T: serde::de::DeserializeOwned>(
    request: Request<Body>,
) -> Result<T, Failure> {
    let content_types = request.headers().get_all(header::CONTENT_TYPE);
    let json_type = content_types.iter().count() == 1
        && content_types
            .iter()
            .next()
            .and_then(|value| value.to_str().ok())
            .is_some_and(|value| {
                value
                    .split(';')
                    .next()
                    .unwrap_or_default()
                    .trim()
                    .eq_ignore_ascii_case("application/json")
            });
    if !json_type {
        return Err(Failure::new(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "invalid_content_type",
        ));
    }
    let invalid = || Failure::new(StatusCode::BAD_REQUEST, "invalid_json");
    let bytes = timeout(
        Duration::from_secs(3),
        to_bytes(request.into_body(), BODY_LIMIT),
    )
    .await
    .map_err(|_| invalid())?
    .map_err(|error| {
        if error
            .source()
            .is_some_and(|source| source.is::<http_body_util::LengthLimitError>())
        {
            Failure::new(StatusCode::PAYLOAD_TOO_LARGE, "body_too_large")
        } else {
            invalid()
        }
    })?;
    serde_json::from_slice(&bytes).map_err(|_| invalid())
}

#[derive(Deserialize)]
struct Identity {
    actor: IdentityActor,
}

#[derive(Deserialize)]
struct IdentityActor {
    #[serde(rename = "type")]
    kind: String,
    id: String,
    #[serde(default)]
    topic_id: String,
}

impl Identity {
    fn owner(self) -> Option<String> {
        (self.actor.kind == "human"
            && valid_id(&self.actor.id, "usr_")
            && self.actor.topic_id.is_empty())
        .then_some(self.actor.id)
    }
}

#[cfg(any(
    unix,
    all(windows, target_pointer_width = "64", feature = "native-worker")
))]
#[derive(Deserialize)]
struct Grant {
    id: String,
    revoked_at: Option<String>,
    expires_at: Option<DateTime<chrono::Utc>>,
    #[serde(default)]
    topic_id: String,
    #[serde(default)]
    scopes: Vec<String>,
    device: Option<GrantDevice>,
}

#[cfg(any(
    unix,
    all(windows, target_pointer_width = "64", feature = "native-worker")
))]
#[derive(Deserialize)]
struct GrantDevice {
    id: String,
}

#[cfg(any(
    unix,
    all(windows, target_pointer_width = "64", feature = "native-worker")
))]
#[derive(Deserialize)]
struct GrantPage {
    items: Vec<Grant>,
    has_more: bool,
    #[serde(default)]
    next_cursor: String,
}

#[cfg(any(
    unix,
    all(windows, target_pointer_width = "64", feature = "native-worker")
))]
async fn live_owner(remote: &reqwest::Client, profile: &Profile) -> Result<String, Failure> {
    let response = upstream(remote, profile, Method::GET, IDENTITY, None).await?;
    let diagnostic = registration_response(&response);
    let identity: Identity = upstream_json(response).await?;
    identity
        .owner()
        .ok_or_else(|| unconfirmed().with_response(diagnostic))
}

#[cfg(any(
    unix,
    all(windows, target_pointer_width = "64", feature = "native-worker")
))]
async fn lookup_grant(
    remote: &reqwest::Client,
    profile: &Profile,
    id: &str,
) -> Result<Option<Grant>, Failure> {
    let mut cursor = None;
    let mut seen = HashSet::new();
    let mut grant = None;
    loop {
        let response = upstream(remote, profile, Method::GET, GRANTS, cursor.as_deref()).await?;
        let page: GrantPage = upstream_json(response).await?;
        if page.items.len() > 100 || (page.has_more && page.items.is_empty()) {
            return Err(unconfirmed());
        }
        for row in page.items {
            if !valid_id(&row.id, "agtc_")
                || row
                    .revoked_at
                    .as_deref()
                    .is_some_and(|stamp| !revocation_stamp(stamp))
            {
                return Err(unconfirmed());
            }
            if row.id == id && grant.replace(row).is_some() {
                return Err(unconfirmed());
            }
        }
        if !page.has_more {
            return Ok(grant);
        }
        if page.next_cursor.is_empty()
            || page.next_cursor.len() > 1024
            || !seen.insert(page.next_cursor.clone())
        {
            return Err(unconfirmed());
        }
        cursor = Some(page.next_cursor);
    }
}

#[cfg(any(
    unix,
    all(windows, target_pointer_width = "64", feature = "native-worker")
))]
async fn upstream(
    remote: &reqwest::Client,
    profile: &Profile,
    method: Method,
    path: &str,
    cursor: Option<&str>,
) -> Result<reqwest::Response, Failure> {
    let mut request = remote
        .request(method, format!("{}{path}", profile.base))
        .bearer_auth(&profile.token)
        .header(ipc::EXPECT_ACTOR, "human")
        .header(header::ACCEPT, "application/json");
    if path == GRANTS {
        request = request.query(&[("limit", "100")]);
        if let Some(cursor) = cursor {
            request = request.query(&[("cursor", cursor)]);
        }
    }
    let response = request.send().await.map_err(upstream_failure)?;
    let status = response.status();
    let headers = response.headers();
    if status == StatusCode::UNAUTHORIZED
        && single_header(headers, ipc::ERROR_CODE) == Some("unauthorized")
    {
        return Err(unauthorized().with_response(registration_response(&response)));
    }
    if single_header(headers, ipc::ACTOR) != Some("human") {
        return Err(unconfirmed_actor(&response));
    }
    if status == StatusCode::NOT_FOUND
        && single_header(headers, ipc::ERROR_CODE) == Some("connection_not_found")
    {
        return Err(connection_missing().with_response(registration_response(&response)));
    }
    Ok(response)
}

#[cfg(any(
    unix,
    all(windows, target_pointer_width = "64", feature = "native-worker")
))]
async fn upstream_json<ValueType: serde::de::DeserializeOwned>(
    response: reqwest::Response,
) -> Result<ValueType, Failure> {
    if response.status() != StatusCode::OK {
        return Err(unconfirmed_status(&response));
    }
    read_upstream_json(response, UPSTREAM_LIMIT).await
}

async fn read_upstream_json<ValueType: serde::de::DeserializeOwned>(
    mut response: reqwest::Response,
    limit: usize,
) -> Result<ValueType, Failure> {
    let diagnostic = registration_response(&response);
    let mut bytes = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|error| upstream_failure(error).with_response(diagnostic))?
    {
        if chunk.len() > limit - bytes.len() {
            return Err(unconfirmed()
                .because(ipc::RegistrationCause::ResponseTooLarge)
                .with_response(diagnostic));
        }
        bytes.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&bytes).map_err(|error| {
        let failure = if error.is_data() {
            unconfirmed()
        } else {
            unconfirmed().because(ipc::RegistrationCause::InvalidJson)
        };
        failure.with_response(diagnostic)
    })
}

fn single_header<'headers>(headers: &'headers HeaderMap, name: &str) -> Option<&'headers str> {
    let mut values = headers.get_all(name).iter();
    let first = values.next()?.to_str().ok()?;
    values.next().is_none().then_some(first)
}

fn valid_id(id: &str, prefix: &str) -> bool {
    id.strip_prefix(prefix).is_some_and(|suffix| {
        suffix.len() == 32
            && suffix
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    })
}

fn revocation_stamp(stamp: &str) -> bool {
    DateTime::parse_from_rfc3339(stamp).is_ok()
}

fn cached_owner(projection: &Projection, profile: &Profile) -> Result<String, Failure> {
    let identity = projection.snapshot(profile, IDENTITY, None)?;
    serde_json::from_value::<Identity>(identity)
        .ok()
        .and_then(Identity::owner)
        .ok_or_else(unauthorized)
}

fn db(projection: &Projection) -> Result<MutexGuard<'_, Connection>, Failure> {
    projection.db.lock().map_err(|_| cache_error())
}

fn cached_grants(
    projection: &Projection,
    profile: &Profile,
    owner: &str,
) -> Result<HashSet<String>, Failure> {
    let connection = db(projection)?;
    let mut statement = connection.prepare(
        "SELECT id FROM catalog WHERE profile=? AND kind='grants' AND body IS NOT NULL
         AND NOT EXISTS(SELECT 1 FROM roster_tombstones WHERE api_base=? AND owner_id=? AND connection_id=catalog.id AND detached=1)",
    ).map_err(|_| cache_error())?;
    statement
        .query_map(params![profile.key, profile.base, owner], |row| row.get(0))
        .and_then(Iterator::collect)
        .map_err(|_| cache_error())
}

#[cfg(any(
    unix,
    all(windows, target_pointer_width = "64", feature = "native-worker")
))]
fn cached_workspace_grant(
    projection: &Projection,
    profile: &Profile,
    id: &str,
) -> Result<Option<Grant>, Failure> {
    use rusqlite::OptionalExtension;
    db(projection)?.query_row(
        "SELECT body FROM catalog WHERE profile=? AND kind='grants' AND id=? AND body IS NOT NULL",
        params![profile.key, id],
        |row| Ok(serde_json::from_slice(&row.get::<_,Vec<u8>>(0)?).ok()),
    ).optional().map(Option::flatten).map_err(|_| cache_error())
}

#[cfg(any(
    unix,
    all(windows, target_pointer_width = "64", feature = "native-worker")
))]
fn removals(projection: &Projection) -> Result<Vec<(Removal, bool)>, Failure> {
    let connection = db(projection)?;
    let mut statement = connection
        .prepare("SELECT api_base,owner_id,connection_id,detached FROM roster_tombstones")
        .map_err(|_| cache_error())?;
    statement
        .query_map([], |row| {
            Ok((
                Removal {
                    base: row.get(0)?,
                    owner: row.get(1)?,
                    id: row.get(2)?,
                },
                row.get(3)?,
            ))
        })
        .and_then(Iterator::collect)
        .map_err(|_| cache_error())
}

#[cfg(any(
    unix,
    all(windows, target_pointer_width = "64", feature = "native-worker")
))]
fn hide(projection: &Projection, removal: &Removal) -> Result<(), Failure> {
    let mut connection = db(projection)?;
    let transaction = connection.transaction().map_err(|_| cache_error())?;
    transaction.execute_batch(
        "CREATE TABLE IF NOT EXISTS roster_hidden (api_base TEXT NOT NULL, owner_id TEXT NOT NULL,
         connection_id TEXT NOT NULL, PRIMARY KEY(api_base, owner_id, connection_id)) STRICT;",
    ).map_err(|_| cache_error())?;
    transaction
        .execute(
            "INSERT INTO roster_hidden VALUES (?,?,?) ON CONFLICT DO NOTHING",
            params![removal.base, removal.owner, removal.id],
        )
        .map_err(|_| cache_error())?;
    transaction.commit().map_err(|_| cache_error())
}

fn hidden_ids(
    connection: &Connection,
    base: &str,
    owner: &str,
) -> Result<HashSet<String>, Failure> {
    let exists = connection.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='table' AND name='roster_hidden')",
        [], |row| row.get::<_, bool>(0),
    ).map_err(|_| cache_error())?;
    if !exists {
        return Ok(HashSet::new());
    }
    let mut statement = connection
        .prepare("SELECT connection_id FROM roster_hidden WHERE api_base=? AND owner_id=?")
        .map_err(|_| cache_error())?;
    statement
        .query_map(params![base, owner], |row| row.get(0))
        .and_then(Iterator::collect)
        .map_err(|_| cache_error())
}

fn not_found() -> Failure {
    Failure::new(StatusCode::NOT_FOUND, "not_found")
}
fn connection_missing() -> Failure {
    Failure::new(StatusCode::NOT_FOUND, "connection_not_found")
}
fn unauthorized() -> Failure {
    Failure::new(StatusCode::UNAUTHORIZED, "unauthorized")
}
fn cache_error() -> Failure {
    Failure::new(StatusCode::INTERNAL_SERVER_ERROR, "cache_error")
}
#[cfg(any(
    unix,
    all(windows, target_pointer_width = "64", feature = "native-worker")
))]
fn incomplete() -> Failure {
    Failure::new(
        StatusCode::INTERNAL_SERVER_ERROR,
        "agent_removal_incomplete",
    )
}
fn unconfirmed() -> Failure {
    Failure::new(StatusCode::BAD_GATEWAY, "agent_management_unconfirmed")
}

fn upstream_failure(error: reqwest::Error) -> Failure {
    unconfirmed().because(if error.is_timeout() {
        ipc::RegistrationCause::Timeout { check: None }
    } else {
        ipc::RegistrationCause::Transport { check: None }
    })
}

fn unconfirmed_status(response: &reqwest::Response) -> Failure {
    unconfirmed()
        .because(ipc::RegistrationCause::ApiResponse {
            upstream_status: response.status().as_u16(),
        })
        .with_response(registration_response(response))
}

fn unconfirmed_actor(response: &reqwest::Response) -> Failure {
    let status = response.status();
    if status.is_server_error() || status == StatusCode::TOO_MANY_REQUESTS {
        unconfirmed_status(response)
    } else {
        unconfirmed()
            .because(ipc::RegistrationCause::ActorMismatch)
            .with_response(registration_response(response))
    }
}
fn runtime_unavailable() -> Failure {
    Failure::new(StatusCode::SERVICE_UNAVAILABLE, "runtime_unavailable")
}

#[cfg(all(
    windows,
    not(all(target_pointer_width = "64", feature = "native-worker"))
))]
fn management_unsupported() -> Failure {
    Failure::new(StatusCode::NOT_IMPLEMENTED, "agent_management_unsupported")
}

#[cfg(all(test, unix))]
mod tests;
