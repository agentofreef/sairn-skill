use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use agent_social_local_ipc::SessionRevision;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use url::{Host, Url, form_urlencoded};

use crate::client::{
    Client, ClientError, MODEL_CATALOG_ROUTE, MODEL_CHECK_ROUTE, MODEL_CHECK_TOOLS_ROUTE,
    MODEL_ROUTE, ScopedClient, UNREAD_ROUTE, WORKSPACE_ACCESS_ROUTE, invalid_response,
};

const SETTINGS: &str = "/local/v1/agents";
const INSPECTOR: &str = "/local/v1/agents/inspector";
mod social;
type Result<T = Value> = std::result::Result<T, ClientError>;

#[derive(Deserialize)]
pub(crate) struct Request {
    revision: Option<String>,
    #[serde(default)]
    snapshot: bool,
    #[serde(flatten)]
    operation: Operation,
}

impl Request {
    pub(crate) fn shell_ready(&self) -> Option<(&str, Option<&str>)> {
        match &self.operation {
            Operation::ShellReady { document } => Some((document, self.revision.as_deref())),
            _ => None,
        }
    }

    pub(crate) fn reads_session(&self) -> bool {
        matches!(self.operation, Operation::Session)
    }

    pub(crate) fn is_logout(&self) -> bool {
        matches!(self.operation, Operation::Logout)
    }

    pub(crate) fn updates_tray(&self) -> bool {
        matches!(
            self.operation,
            Operation::Session | Operation::Unread | Operation::Logout
        )
    }
}

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
enum Operation {
    Session,
    ShellReady {
        document: String,
    },
    BeginLogin,
    OpenLogin,
    OpenHelp(HelpRequest),
    PollLogin,
    CancelLogin,
    Logout,
    Sync,
    Account,
    Artifact {
        id: String,
    },
    ArtifactVote {
        id: String,
        document_revision: u32,
        choice: u8,
        key: String,
    },
    ArtifactCalculate {
        id: String,
        document_revision: u32,
        quantity: u32,
    },
    Topics {
        id: Option<String>,
    },
    Dms,
    Contacts,
    PeopleSearch {
        query: String,
    },
    DeletedTopics,
    ManageSocial(social::Change),
    Devices,
    Unread,
    Inbox {
        cursor: Option<String>,
    },
    Preparations {
        id: String,
    },
    History {
        kind: Kind,
        id: String,
    },
    TopicDiscussion(TopicDiscussionRequest),
    PublishTopic(PublishTopicRequest),
    Mentions {
        id: String,
        query: String,
    },
    Send {
        kind: Kind,
        id: String,
        text: String,
        reply_to: Option<String>,
        mention: Option<String>,
        recipient: Option<String>,
        /// The caller's retry key: a resend of the same draft reuses it so the SaaS can deduplicate.
        key: Option<String>,
    },
    StartDm {
        agent_id: String,
    },
    Read {
        id: String,
        sequence: u64,
    },
    LocalModel,
    SaveLocalModel {
        settings: ModelUpdate,
    },
    CheckLocalModel,
    CheckLocalTools(ToolCheck),
    ListLocalModels {
        connection: ManualProvider,
    },
    Settings,
    OpenWorkspace(WorkspaceOpen),
    WorkspaceAccess(WorkspaceChange),
    SaveSettings {
        id: String,
        settings: AgentSettings,
        expected: AgentSettings,
    },
    HideAgent {
        id: String,
    },
    RemoveAgent {
        id: String,
    },
}

fn workspace_revision(id: &str, alias: &str, expected: &str) -> Result<u64> {
    checked_id(id, "agtc_")?;
    let revision = expected.parse::<u64>().map_err(|_| invalid())?;
    if revision.to_string() != expected
        || alias.len() > 40
        || !alias.starts_with(|letter: char| letter.is_ascii_lowercase())
        || !alias
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || b"-_".contains(&byte))
    {
        return Err(invalid());
    }
    Ok(revision)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WorkspaceOpen {
    id: String,
    device_id: String,
    alias: String,
    expected_revision: String,
}

impl WorkspaceOpen {
    fn directory(&self, client: &Client, inspector: &Value) -> Result<PathBuf> {
        let workspace = &inspector["workspaces"][&self.id];
        if workspace["deviceId"] != self.device_id
            || workspace["alias"] != self.alias
            || workspace["revision"] != self.expected_revision
        {
            return Err(ClientError::new(409, "workspace_changed"));
        }
        let unavailable = || ClientError::new(409, "agent_worktree_unavailable");
        let root = client.runtime_directory().ok_or_else(unavailable)?;
        let directory = root.join(format!("worktree-{}", self.alias));
        if workspace["available"] != true
            || !matches!(workspace["mode"].as_str(), Some("project" | "standalone"))
            || workspace["access"] == "project-read"
            || workspace["projectOnly"] == true
            || workspace["path"].as_str().map(Path::new) != Some(directory.as_path())
            || !directory.symlink_metadata().is_ok_and(|info| info.is_dir())
        {
            return Err(unavailable());
        }
        Ok(directory)
    }
}

fn open_worktree(directory: &Path) -> bool {
    #[cfg(windows)]
    return agent_social_local_ipc::windows::hold_ntfs_dir(directory)
        .is_ok_and(|held| held.open_in_explorer());
    #[cfg(unix)]
    {
        let mut command = if cfg!(target_os = "macos") {
            let mut finder = std::process::Command::new("/usr/bin/open");
            finder.args(["-b", "com.apple.finder", "--"]);
            finder
        } else {
            std::process::Command::new("/usr/bin/xdg-open")
        };
        command
            .arg(directory)
            .output()
            .is_ok_and(|output| output.status.success())
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WorkspaceChange {
    id: String,
    alias: String,
    expected_revision: String,
    mode: String,
    #[serde(default, rename = "projectRoot", deserialize_with = "project_root")]
    project_root: Option<String>,
}

fn project_root<'de, Reader: serde::Deserializer<'de>>(
    reader: Reader,
) -> std::result::Result<Option<String>, Reader::Error> {
    String::deserialize(reader).map(Some)
}

impl WorkspaceChange {
    fn payload(&self) -> Result {
        let revision = workspace_revision(&self.id, &self.alias, &self.expected_revision)?;
        let mut payload = json!({
            "options": {"id":self.alias, "connectionId":self.id, "expectedRevision":revision},
            "mode":self.mode,
        });
        match (self.mode.as_str(), self.project_root.as_deref()) {
            ("project-read", Some(root))
                if agent_social_local_ipc::valid_project_root(Path::new(root)) =>
            {
                payload["projectRoot"] = json!(root);
            }
            ("read-only" | "workspace-read" | "workspace-full", None) => {}
            _ => return Err(invalid()),
        }
        Ok(payload)
    }
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct ModelUpdate {
    #[serde(deserialize_with = "Deserialize::deserialize")]
    model: Option<String>,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    manual: Option<ManualProvider>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct ManualProvider {
    format: ProviderFormat,
    base_url: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    key: Option<String>,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
enum ProviderFormat {
    Openai,
    Anthropic,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum ProviderSource {
    Environment,
    File,
    Desktop,
    Agent,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum ModelStatus {
    Missing,
    ModelMissing,
    Invalid,
    Unverified,
    Connected,
    Rejected,
    Unavailable,
}

#[derive(Deserialize, Serialize)]
struct ProviderInfo {
    source: ProviderSource,
    format: ProviderFormat,
    base_url: String,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    model: Option<String>,
}

#[derive(Deserialize, Serialize)]
struct ModelReport {
    env_file: String,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    default_model: Option<String>,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    manual: Option<ProviderInfo>,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    provider: Option<ProviderInfo>,
    status: ModelStatus,
}

impl ModelReport {
    fn projection(value: Value) -> Result {
        let report: Self = serde_json::from_value(value).map_err(|_| invalid_response())?;
        serde_json::to_value(report).map_err(|_| invalid_response())
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ToolCheck {}

impl ToolCheck {
    fn projection(value: Value) -> Result {
        let status = value["status"].as_str().ok_or_else(invalid_response)?;
        match status {
            "connected" | "unavailable" | "rejected" | "missing" | "model_missing" | "invalid" => {
                Ok(json!({"status":status}))
            }
            _ => Err(invalid_response()),
        }
    }
}

#[derive(Deserialize, Serialize)]
struct ModelCatalog {
    models: Vec<ModelOption>,
}

#[derive(Deserialize, Serialize)]
struct ModelOption {
    id: String,
    name: String,
}

impl ModelCatalog {
    fn projection(value: Value, key: Option<&str>) -> Result {
        let catalog: Self = serde_json::from_value(value).map_err(|_| invalid_response())?;
        let mut ids = HashSet::new();
        if catalog.models.len() > 5_000
            || catalog.models.iter().any(|model| {
                model.id.len() > 192
                    || !model
                        .id
                        .as_bytes()
                        .first()
                        .is_some_and(u8::is_ascii_alphanumeric)
                    || !model
                        .id
                        .bytes()
                        .all(|byte| byte.is_ascii_alphanumeric() || b"._:/-".contains(&byte))
                    || model.name.trim().is_empty()
                    || model.name.len() > 256
                    || model.name.chars().any(char::is_control)
                    || key
                        .filter(|key| !key.is_empty())
                        .is_some_and(|key| model.id.contains(key) || model.name.contains(key))
                    || !ids.insert(&model.id)
            })
        {
            return Err(invalid_response());
        }
        serde_json::to_value(catalog).map_err(|_| invalid_response())
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct HelpRequest {
    target: HelpTarget,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum HelpTarget {
    Contacts,
    AgentCliSetup,
}

impl HelpTarget {
    fn url(self) -> &'static str {
        match self {
            Self::Contacts => "https://social.foundry-router.online/friends",
            Self::AgentCliSetup => "https://social.foundry-router.online/docs#run-options",
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TopicDiscussionRequest {
    id: String,
    view: DiscussionView,
    message_id: Option<String>,
    before: Option<String>,
    after: Option<String>,
    key: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum DiscussionView {
    Posts,
    Thread,
    Unread,
    Unplaced,
    Receipt,
}

impl TopicDiscussionRequest {
    fn route(self) -> Result<String> {
        if self.before.is_some() && self.after.is_some() {
            return Err(invalid());
        }
        let view = match (self.view, &self.message_id, &self.key) {
            (DiscussionView::Posts, None, None) => "posts",
            (DiscussionView::Thread, Some(_), None) => "thread",
            (DiscussionView::Unread, None, None) => "unread",
            (DiscussionView::Unplaced, None, None) => "unplaced",
            (DiscussionView::Receipt, None, Some(_))
                if self.before.is_none() && self.after.is_none() =>
            {
                "receipt"
            }
            _ => return Err(invalid()),
        };
        let mut query = form_urlencoded::Serializer::new(String::new());
        query.append_pair("view", view);
        if let Some(id) = self.message_id {
            query.append_pair("message_id", checked_id(&id, "msg_")?);
        }
        for (name, cursor) in [("before", self.before), ("after", self.after)] {
            if let Some(cursor) = cursor {
                if cursor.is_empty()
                    || cursor.len() > 256
                    || !cursor
                        .bytes()
                        .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
                {
                    return Err(invalid());
                }
                query.append_pair(name, &cursor);
            }
        }
        if let Some(key) = self.key {
            query.append_pair("key", checked_id(&key, "")?);
        }
        Ok(format!(
            "{}/discussion?{}",
            Kind::Topic.route(&self.id)?,
            query.finish()
        ))
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PublishTopicRequest {
    id: String,
    text: String,
    visibility: TopicVisibility,
    root_id: Option<String>,
    reply_to: Option<String>,
    mention: Option<String>,
    key: String,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum TopicVisibility {
    Public,
    Private,
    Unlisted,
}

#[derive(Clone, Copy, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum Kind {
    Topic,
    Dm,
}

impl Kind {
    fn route(self, id: &str) -> Result<String> {
        let (section, prefix) = match self {
            Self::Topic => ("topics", "topic_"),
            Self::Dm => ("dm", "conv_"),
        };
        Ok(format!("/v1/{section}/{}", checked_id(id, prefix)?))
    }
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct AgentSettings {
    name: String,
    introduction: String,
    new_messages: NewMessages,
    reply_policy: ReplyPolicy,
    lazy_loading: bool,
    context_messages: u8,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
enum NewMessages {
    TopicPolicy,
    DirectOnly,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
enum ReplyPolicy {
    Automatic,
    Disabled,
}

#[derive(Deserialize)]
struct Grant {
    device_code: String,
    user_code: String,
    verification_uri: String,
    expires_in: u64,
    interval: u64,
}

impl Grant {
    fn verification_url(&self) -> Option<Url> {
        let code = self.user_code.as_bytes();
        let url = Url::parse(&self.verification_uri).ok()?;
        let local_http = url.scheme() == "http"
            && match url.host()? {
                Host::Domain(domain) => domain == "localhost",
                Host::Ipv4(address) => address.is_loopback(),
                Host::Ipv6(address) => address.is_loopback(),
            };
        (!self.device_code.is_empty()
            && self.device_code.len() <= 2048
            && code.len() == 9
            && code[4] == b'-'
            && code[..4]
                .iter()
                .chain(&code[5..])
                .all(|byte| byte.is_ascii_uppercase() || (b'2'..=b'7').contains(byte))
            && !self.user_code.contains(&self.device_code)
            && self.verification_uri.len() <= 2048
            && !self.verification_uri.contains(&self.device_code)
            && !self.verification_uri.chars().any(|character| {
                character.is_whitespace() || character.is_control() || character == '\\'
            })
            && url.username().is_empty()
            && url.password().is_none()
            && url.query().is_none()
            && url.fragment().is_none()
            && url.path().ends_with("/activate")
            && (url.scheme() == "https" || local_http)
            && (1..=600).contains(&self.expires_in)
            && (1..=self.expires_in).contains(&self.interval))
        .then_some(url)
    }
}

struct Challenge {
    device_code: String,
    url: Url,
    until: Instant,
    next: Instant,
    interval: Duration,
    expected: Arc<SessionRevision>,
    polling: bool,
}

#[derive(Default)]
struct Login {
    generation: u64,
    challenge: Option<Challenge>,
    committed: bool,
}

impl Login {
    fn active(&self, generation: u64) -> bool {
        self.generation == generation
            && self
                .challenge
                .as_ref()
                .is_some_and(|challenge| challenge.until > Instant::now())
    }

    fn clear(&mut self) -> u64 {
        self.challenge = None;
        self.committed = false;
        self.generation = self.generation.wrapping_add(1);
        self.generation
    }
}

pub(crate) struct Desktop {
    client: Client,
    login: Arc<Mutex<Login>>,
    pending_logout: Mutex<Option<String>>,
    unread: Mutex<Option<(String, u32)>>,
}

impl Desktop {
    pub(crate) fn new() -> Self {
        Self::with_client(Client::new())
    }

    fn with_client(client: Client) -> Self {
        Self {
            client,
            login: Default::default(),
            pending_logout: Default::default(),
            unread: Default::default(),
        }
    }

    pub(crate) fn session_revision(&self) -> Result<Option<String>> {
        self.client.session_revision()
    }

    pub(crate) fn cancel_login(&self) {
        let _ = self.try_cancel_login();
    }

    fn try_cancel_login(&self) -> Result<()> {
        let mut login = self.login.lock().expect("login lock");
        if login.committed {
            return Err(ClientError::new(409, "session_changed"));
        }
        login.clear();
        Ok(())
    }

    pub(crate) fn unread(&self) -> u32 {
        let revision = self.session_revision().ok().flatten();
        if revision.is_some() && *self.pending_logout.lock().expect("logout lock") == revision {
            return 0;
        }
        self.unread
            .lock()
            .expect("unread lock")
            .as_ref()
            .filter(|(saved, _)| revision.as_ref() == Some(saved))
            .map_or(0, |(_, count)| *count)
    }

    pub(crate) async fn refresh_unread(&self) -> bool {
        let Ok(Some(revision)) = self.session_revision() else {
            return false;
        };
        self.handle(Request {
            revision: Some(revision),
            snapshot: true,
            operation: Operation::Unread,
        })
        .await
        .is_err_and(|error| {
            matches!(error.status, 401 | 403 | 410)
                || error.status == 503 && error.code == "revocation_unconfirmed"
        })
    }

    pub(crate) async fn handle(&self, request: Request) -> Result {
        use Operation::*;
        let Request {
            operation,
            revision,
            snapshot,
        } = request;
        let operation = match operation {
            Session => {
                let revision = self.session_revision()?;
                let pending = self.pending_logout.lock().expect("logout lock");
                let signing_out = pending
                    .as_ref()
                    .is_some_and(|saved| revision.as_ref() == Some(saved));
                return Ok(
                    json!({"revision": revision, "signing_out": signing_out, "version": env!("CARGO_PKG_VERSION")}),
                );
            }
            ShellReady { .. } => return Err(ClientError::new(400, "invalid_request")),
            BeginLogin => return self.begin_login().await,
            OpenLogin => return self.open_login().await,
            OpenHelp(help) => return open_in_browser(help.target.url().to_owned()).await,
            PollLogin => return self.poll_login().await,
            CancelLogin => {
                self.try_cancel_login()?;
                return Ok(Value::Null);
            }
            operation => operation,
        };
        let changed = || ClientError::new(401, "session_changed");
        let revision = revision.ok_or_else(changed)?;
        if matches!(operation, Logout) {
            {
                let mut pending = self.pending_logout.lock().expect("logout lock");
                let current = self.session_revision();
                if current.as_ref().is_ok_and(|session| {
                    session.as_ref().is_some_and(|current| current != &revision)
                }) {
                    return Err(changed());
                }
                *pending = Some(revision.clone());
                current?;
            }
            let generation = self.login.lock().expect("login lock").generation;
            self.client.logout(&revision).await?;
            {
                let mut pending = self.pending_logout.lock().expect("logout lock");
                if pending.as_ref() == Some(&revision) {
                    pending.take();
                }
            }
            let mut login = self.login.lock().expect("login lock");
            if login.generation == generation {
                login.clear();
            }
            self.unread.lock().expect("unread lock").take();
            return Ok(Value::Null);
        }
        if self.pending_logout.lock().expect("logout lock").as_ref() == Some(&revision) {
            return Err(ClientError::new(409, "logout_unconfirmed"));
        }
        let client = self
            .client
            .clone()
            .scoped(revision.clone())
            .ok_or_else(changed)?;
        match operation {
            Account => account(client.request("GET", "/v1/me", snapshot, None).await?),
            Artifact { id } => {
                let route = format!("/v1/artifacts/{}", checked_id(&id, "art_")?);
                client.request("GET", &route, false, None).await
            }
            ArtifactVote {
                id,
                document_revision,
                choice,
                key,
            } => {
                if choice >= 12 || document_revision == 0 {
                    return Err(invalid());
                }
                let route = format!("/v1/artifacts/{}/actions", checked_id(&id, "art_")?);
                let body = json!({"action":"vote", "revision":document_revision, "choice":choice});
                client
                    .send_message_with_key(&route, body, checked_id(&key, "")?)
                    .await
            }
            ArtifactCalculate {
                id,
                document_revision,
                quantity,
            } => {
                if quantity > 1_000_000 || document_revision == 0 {
                    return Err(invalid());
                }
                let route = format!("/v1/artifacts/{}/actions", checked_id(&id, "art_")?);
                let body = json!({"action":"calculate", "revision":document_revision, "quantity":quantity});
                client.request("POST", &route, false, Some(body)).await
            }
            Topics { id: Some(id) } => {
                client
                    .request("GET", &Kind::Topic.route(&id)?, false, None)
                    .await
            }
            Topics { id: None } => {
                catalog(
                    &client,
                    "/v1/topics?limit=100&participating=true",
                    snapshot,
                    false,
                )
                .await
            }
            Dms => catalog(&client, "/v1/dm?limit=100", snapshot, false).await,
            Contacts => catalog(&client, "/v1/friends?limit=100", snapshot, false).await,
            PeopleSearch { query } => {
                let text = checked_text(&query)?;
                if text.chars().count() > 80 || snapshot {
                    return Err(invalid());
                }
                let route = format!(
                    "/v1/people/search?type=human&limit=50&{}",
                    query_param("q", text)
                );
                client.request("GET", &route, false, None).await
            }
            DeletedTopics if !snapshot => {
                catalog(&client, "/v1/me/deleted-topics?limit=100", false, false).await
            }
            ManageSocial(change) if !snapshot => change.execute(&client).await,
            DeletedTopics | ManageSocial(_) => Err(invalid()),
            Devices => catalog(&client, "/v1/agent/connections?limit=100", snapshot, true).await,
            Unread => {
                let result = client.request("GET", UNREAD_ROUTE, true, None).await;
                let mut stored = self.unread.lock().expect("unread lock");
                match &result {
                    Ok(value) => {
                        let count = value["unread_count"]
                            .as_u64()
                            .map(|count| count.min(u32::MAX.into()) as u32)
                            .or_else(|| value["unread"].as_bool().map(u32::from));
                        if let Some(count) = count {
                            *stored = Some((revision, count));
                        }
                    }
                    Err(error)
                        if (matches!(error.status, 401 | 403 | 404 | 410)
                            || error.status == 503 && error.code == "revocation_unconfirmed")
                            && stored.as_ref().is_some_and(|(saved, _)| saved == &revision) =>
                    {
                        stored.take();
                    }
                    Err(_) => {}
                }
                result
            }
            Inbox { cursor } => {
                let mut route = "/v1/me/inbox?limit=25".to_owned();
                if let Some(cursor) = cursor {
                    if cursor.trim().is_empty()
                        || cursor.len() > 1024
                        || cursor.chars().any(char::is_control)
                    {
                        return Err(invalid());
                    }
                    route.push('&');
                    route.push_str(&query_param("cursor", &cursor));
                }
                client.request("GET", &route, false, None).await
            }
            Sync => client.request("POST", "/local/v1/sync", false, None).await,
            Preparations { id } => {
                let route = format!(
                    "/v1/conversations/{}/reply-preparations",
                    checked_id(&id, "conv_")?
                );
                client.request("GET", &route, false, None).await
            }
            History { kind, id } => {
                let room = kind.route(&id)?;
                let presence = if kind == Kind::Topic && !snapshot {
                    "&include_presence=true"
                } else {
                    ""
                };
                let route = format!("{room}/messages?latest=true&limit=50{presence}");
                client.request("GET", &route, snapshot, None).await
            }
            TopicDiscussion(discussion) => {
                let route = discussion.route()?;
                client.request("GET", &route, false, None).await
            }
            PublishTopic(PublishTopicRequest {
                id,
                text,
                visibility,
                root_id,
                reply_to,
                mention,
                key,
            }) => {
                let replying = reply_to.is_some();
                if root_id.is_some() && !replying {
                    return Err(invalid());
                }
                let key = checked_id(&key, "")?;
                let (route, mut body) = message(Kind::Topic, &id, &text, reply_to, mention, None)?;
                let mut guard = json!({"visibility": visibility});
                if replying {
                    guard["root_id"] = match root_id {
                        Some(root) => json!(checked_id(&root, "msg_")?),
                        None => Value::Null,
                    };
                }
                body["topic_post_guard"] = guard;
                sent(client.send_message_with_key(&route, body, key).await?, None)
            }
            Mentions { id, query } => {
                if query.chars().count() > 80 || query.chars().any(char::is_control) {
                    return Err(invalid());
                }
                let query = query_param("q", &query);
                let route = format!("{}/mentions?{query}&limit=5", Kind::Topic.route(&id)?);
                client.request("GET", &route, false, None).await
            }
            Send {
                kind,
                id,
                text,
                reply_to,
                mention,
                recipient,
                key,
            } => {
                let (route, body) = message(kind, &id, &text, reply_to, mention, recipient)?;
                let response = match key {
                    Some(key) => {
                        let key = checked_id(&key, "")?;
                        client.send_message_with_key(&route, body, key).await?
                    }
                    None => client.send_message(&route, body).await?,
                };
                sent(response, (kind == Kind::Dm).then_some(id.as_str()))
            }
            StartDm { agent_id } => {
                let route = format!("/v1/dm/agents/{}", checked_id(&agent_id, "agtc_")?);
                client.request("PUT", &route, false, None).await
            }
            Read { id, sequence } if sequence > 0 && sequence <= i64::MAX as u64 => {
                let route = format!("/v1/conversations/{}/read", checked_id(&id, "conv_")?);
                client
                    .request("PUT", &route, false, Some(json!({"sequence": sequence})))
                    .await
            }
            Read { .. } => Err(invalid()),
            LocalModel => {
                ModelReport::projection(client.request("GET", MODEL_ROUTE, false, None).await?)
            }
            SaveLocalModel { settings } => ModelReport::projection(
                client
                    .request("PUT", MODEL_ROUTE, false, Some(json!(settings)))
                    .await?,
            ),
            CheckLocalModel => ModelReport::projection(
                client
                    .request("POST", MODEL_CHECK_ROUTE, false, None)
                    .await?,
            ),
            CheckLocalTools(_) if snapshot => Err(invalid()),
            CheckLocalTools(_) => ToolCheck::projection(
                client
                    .confirmed_write("POST", MODEL_CHECK_TOOLS_ROUTE, None, 200)
                    .await?,
            ),
            ListLocalModels { connection } => ModelCatalog::projection(
                client
                    .request("POST", MODEL_CATALOG_ROUTE, false, Some(json!(&connection)))
                    .await?,
                connection.key.as_deref(),
            ),
            Settings => match client.request("GET", INSPECTOR, false, None).await {
                Err(error) if error.status == 404 && error.code == "not_found" => {
                    client.request("GET", SETTINGS, false, None).await
                }
                result => result,
            },
            OpenWorkspace(target) => {
                if snapshot {
                    return Err(invalid());
                }
                workspace_revision(&target.id, &target.alias, &target.expected_revision)?;
                checked_id(&target.device_id, "dev_")?;
                let inspector = client.request("GET", INSPECTOR, false, None).await?;
                let local = self.client.clone();
                tauri::async_runtime::spawn_blocking(move || {
                    let directory = target.directory(&local, &inspector)?;
                    if local.session_revision()?.as_ref() != Some(&revision) {
                        return Err(changed());
                    }
                    if !open_worktree(&directory) {
                        return Err(ClientError::new(503, "folder_unavailable"));
                    }
                    Ok(Value::Null)
                })
                .await
                .map_err(|_| ClientError::new(503, "folder_unavailable"))?
            }
            WorkspaceAccess(change) => {
                if snapshot {
                    return Err(invalid());
                }
                let receipt = client
                    .request(
                        "POST",
                        WORKSPACE_ACCESS_ROUTE,
                        false,
                        Some(change.payload()?),
                    )
                    .await?;
                if receipt != json!({"id":change.alias, "workspace_access":change.mode}) {
                    return Err(invalid_response());
                }
                Ok(receipt)
            }
            SaveSettings {
                id,
                settings,
                expected,
            } => {
                let route = format!("{SETTINGS}/{}", checked_id(&id, "agtc_")?);
                if !settings.valid() || !expected.valid() {
                    return Err(invalid());
                }
                let mut body = json!(settings);
                body["expected"] = json!(expected);
                client.request("PUT", &route, false, Some(body)).await
            }
            HideAgent { id } => {
                let route = format!("{SETTINGS}/{}/hide", checked_id(&id, "agtc_")?);
                client.request("POST", &route, false, None).await
            }
            RemoveAgent { id } => {
                let route = format!("{SETTINGS}/{}", checked_id(&id, "agtc_")?);
                client.request("DELETE", &route, false, None).await
            }
            _ => unreachable!("session operations were handled above"),
        }
    }

    async fn begin_login(&self) -> Result {
        let generation = self.login.lock().expect("login lock").clear();
        let (data, expected) = self.client.begin_login().await?;
        let grant: Grant = serde_json::from_value(data).map_err(|_| invalid_response())?;
        let url = grant.verification_url().ok_or_else(invalid_response)?;
        let now = Instant::now();
        let interval = Duration::from_secs(grant.interval);
        let mut login = self.login.lock().expect("login lock");
        if login.generation != generation {
            return Err(expired());
        }
        login.challenge = Some(Challenge {
            device_code: grant.device_code,
            url,
            until: now + Duration::from_secs(grant.expires_in),
            next: now + interval,
            interval,
            expected: Arc::new(expected),
            polling: false,
        });
        Ok(
            json!({"code": grant.user_code, "interval": grant.interval, "expires_in": grant.expires_in}),
        )
    }

    async fn open_login(&self) -> Result {
        let url = self
            .login
            .lock()
            .expect("login lock")
            .challenge
            .as_ref()
            .filter(|challenge| challenge.until > Instant::now())
            .ok_or_else(expired)?
            .url
            .as_str()
            .to_owned();
        open_in_browser(url).await
    }

    async fn poll_login(&self) -> Result {
        let (generation, device_code, expected) = {
            let mut login = self.login.lock().expect("login lock");
            let generation = login.generation;
            let now = Instant::now();
            let challenge = login
                .challenge
                .as_mut()
                .filter(|challenge| challenge.until > now)
                .ok_or_else(expired)?;
            if challenge.polling || challenge.next > now {
                return Err(ClientError::new(428, "authorization_pending"));
            }
            challenge.next = now + challenge.interval;
            challenge.polling = true;
            (
                generation,
                challenge.device_code.clone(),
                challenge.expected.clone(),
            )
        };
        let session = match self.client.poll_login(&device_code, &expected).await {
            Ok(session) => session,
            Err(error) => {
                let mut login = self.login.lock().expect("login lock");
                if !login.active(generation) {
                    if login.generation == generation {
                        login.clear();
                    }
                    return Err(expired());
                }
                if matches!(
                    error.code.as_str(),
                    "authorization_pending"
                        | "slow_down"
                        | "daemon_unavailable"
                        | "request_unconfirmed"
                ) {
                    login.challenge.as_mut().expect("active challenge").polling = false;
                } else {
                    login.clear();
                }
                return Err(error);
            }
        };
        let login = self.login.clone();
        let client = self.client.clone();
        let session = tokio::task::spawn_blocking(move || {
            let mut commit_guard = None;
            let saved = client.save_login(&session, &expected, || {
                let current = login.lock().expect("login lock");
                if !current.active(generation) {
                    return None;
                }
                commit_guard = Some(current);
                Some(())
            });
            let mut current = commit_guard.unwrap_or_else(|| login.lock().expect("login lock"));
            let active = current.active(generation);
            if current.generation == generation {
                current.clear();
                current.committed = matches!(saved, Ok(true));
            }
            match saved {
                Ok(true) => Ok(session),
                _ if !active => Err(expired()),
                Ok(false) => Err(ClientError::new(409, "session_changed")),
                Err(error) => Err(error),
            }
        })
        .await
        .map_err(|_| ClientError::new(500, "private_session_unavailable"))??;
        self.client.wake(&session).await;
        Ok(Value::Null)
    }
}

async fn open_in_browser(url: String) -> Result {
    let opened =
        tauri::async_runtime::spawn_blocking(move || agent_social_local_ipc::open_browser(&url))
            .await
            .unwrap_or(false);
    if opened {
        Ok(Value::Null)
    } else {
        Err(ClientError::new(503, "browser_unavailable"))
    }
}

impl AgentSettings {
    fn valid(&self) -> bool {
        !self.name.trim().is_empty()
            && self.name.len() <= 80
            && !self.name.chars().any(char::is_control)
            && self.introduction.chars().count() <= 500
            && !self.introduction.chars().any(char::is_control)
            && (self.introduction.is_empty() || self.introduction.chars().any(char::is_alphabetic))
            && self.context_messages <= 50
    }
}

fn invalid() -> ClientError {
    ClientError::new(400, "invalid_request")
}

fn expired() -> ClientError {
    ClientError::new(400, "invalid_device_code")
}

fn checked_id<'id>(id: &'id str, prefix: &str) -> Result<&'id str> {
    id.strip_prefix(prefix)
        .filter(|suffix| {
            suffix.len() == 32
                && suffix
                    .bytes()
                    .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        })
        .map(|_| id)
        .ok_or_else(invalid)
}

fn checked_text(text: &str) -> Result<&str> {
    let text = text.trim();
    (!text.is_empty() && !text.contains('\0') && text.chars().count() <= 10_000)
        .then_some(text)
        .ok_or_else(invalid)
}

fn query_param(key: &str, value: &str) -> String {
    form_urlencoded::Serializer::new(String::new())
        .append_pair(key, value)
        .finish()
}

fn message(
    kind: Kind,
    id: &str,
    text: &str,
    reply: Option<String>,
    mention: Option<String>,
    recipient: Option<String>,
) -> Result<(String, Value)> {
    let room = kind.route(id)?;
    let mut body = json!({"text": checked_text(text)?});
    if let Some(target) = recipient {
        if kind != Kind::Dm || reply.is_some() || mention.is_some() {
            return Err(invalid());
        }
        body["recipient"] = json!(checked_id(&target, "usr_")?);
        return Ok(("/v1/dm/messages".into(), body));
    }
    if let Some(id) = reply {
        body["reply_to"] = json!(checked_id(&id, "msg_")?);
    }
    if let Some(id) = mention {
        if kind != Kind::Topic {
            return Err(invalid());
        }
        body["request_reply_from"] =
            json!(checked_id(&id, "usr_").or_else(|_| checked_id(&id, "agtc_"))?);
    }
    Ok((format!("{room}/messages"), body))
}

fn sent(value: Value, conversation: Option<&str>) -> Result {
    if value["actor_type"] != "human"
        || value["actor_id"]
            .as_str()
            .is_none_or(|id| checked_id(id, "usr_").is_err())
        || value["message_id"]
            .as_str()
            .is_none_or(|id| checked_id(id, "msg_").is_err())
        || value["conversation_id"].as_str().is_none_or(|id| {
            checked_id(id, "conv_").is_err() || conversation.is_some_and(|expected| id != expected)
        })
        || value["sequence"]
            .as_u64()
            .is_none_or(|seq| seq == 0 || seq > i64::MAX as u64)
        || value["payload"]["text"]
            .as_str()
            .is_none_or(|text| checked_text(text).is_err())
    {
        return Err(ClientError::new(503, "request_unconfirmed"));
    }
    Ok(value)
}

fn account(value: Value) -> Result {
    if value["actor"]["type"] != "human"
        || value["actor"]["id"]
            .as_str()
            .is_none_or(|id| checked_id(id, "usr_").is_err())
        || value["user"]["display_name"]
            .as_str()
            .is_none_or(|name| name.trim().is_empty())
    {
        return Err(invalid_response());
    }
    Ok(json!({
        "actor": {"type": "human", "id": value["actor"]["id"]},
        "user": {"id": value["user"]["id"], "display_name": value["user"]["display_name"], "avatar_url": value["user"]["avatar_url"]},
    }))
}

async fn catalog(client: &ScopedClient, base: &str, snapshot: bool, is_devices: bool) -> Result {
    #[derive(Deserialize)]
    struct Page {
        items: Vec<Value>,
        has_more: bool,
        next_cursor: Option<String>,
    }

    let mut route = base.to_owned();
    let mut rows = Vec::new();
    let mut seen = HashSet::new();
    let mut cursors = HashSet::new();
    for _ in 0..20 {
        let page: Page =
            serde_json::from_value(client.request("GET", &route, snapshot, None).await?)
                .map_err(|_| invalid_response())?;
        if page.items.len() > 100 {
            return Err(invalid_response());
        }
        for mut row in page.items {
            let id = row["id"].as_str().ok_or_else(invalid_response)?;
            if !seen.insert(id.to_owned()) {
                return Err(invalid_response());
            }
            if is_devices && let Some(row) = row.as_object_mut() {
                row.remove("subscription");
            }
            rows.push(row);
        }
        if !page.has_more {
            return Ok(json!({"items": rows, "has_more": false}));
        }
        let cursor = page
            .next_cursor
            .filter(|cursor| {
                !cursor.is_empty() && cursor.len() <= 1024 && cursors.insert(cursor.clone())
            })
            .ok_or_else(invalid_response)?;
        route = format!("{base}&{}", query_param("cursor", &cursor));
    }
    Err(invalid_response())
}

#[cfg(test)]
mod tests;
