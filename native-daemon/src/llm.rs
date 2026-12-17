use agent_social_local_ipc as ipc;
use reqwest::{Client, RequestBuilder, Url, header};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use std::{
    collections::HashSet,
    io::{self, Write},
    net::{Ipv4Addr, Ipv6Addr},
    path::{Component, Path, PathBuf},
    time::Duration,
};

pub mod anthropic;
mod strict_json;
pub mod tool_stream;

pub const ROUTE: &str = "/local/v1/model";
pub const ENVIRONMENT: &[&str] = &[
    "OPENAI_API_KEY",
    "OPENAI_TOKEN",
    "OPENAI_BASE_URL",
    "OPENAI_MODEL",
    "JCODE_MODEL",
    "ANTHROPIC_API_KEY",
    "ANTHROPIC_BASE_URL",
    "ANTHROPIC_MODEL",
];
pub const LIMIT: u64 = 16 * 1024;
const SETTINGS: &str = "llm-settings.json";
const ENV_FILE: &str = "jcode.env";
const HEALTH: &str = "llm-health.json";
const LEGACY_MODEL: &str = "gpt-6.2-sol";
const KEY_NAMES: [&str; 3] = ["OPENAI_API_KEY", "OPENAI_TOKEN", "ANTHROPIC_API_KEY"];
const CATALOG_TIMEOUT: Duration = Duration::from_secs(20);
const CATALOG_PAGE_COUNT: usize = 50;
const CATALOG_MODEL_LIMIT: usize = 5_000;
const CATALOG_PAGE_LIMIT: usize = 1024 * 1024;
const CATALOG_BYTE_LIMIT: usize = 4 * CATALOG_PAGE_LIMIT;
const TOOL_CHECK_TIMEOUT: Duration = Duration::from_secs(20);
const TOOL_SAMPLE: &str = "sample.txt";

#[derive(Debug, Serialize)]
pub struct Catalog {
    models: Vec<CatalogModel>,
}

#[derive(Debug, Serialize)]
struct CatalogModel {
    id: String,
    name: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CatalogError {
    KeyRequired,
    InvalidConnection,
    Rejected,
    Unsupported,
    Malformed,
    Limit,
    Timeout,
    Unavailable,
}

#[derive(Deserialize)]
struct CatalogPage {
    data: Vec<CatalogEntry>,
    has_more: Option<bool>,
    last_id: Option<String>,
}

#[derive(Deserialize)]
struct CatalogEntry {
    id: String,
    display_name: Option<String>,
}

#[derive(Clone, Copy, Deserialize, Serialize, PartialEq, Eq, Debug)]
#[serde(rename_all = "lowercase")]
pub enum Format {
    Openai,
    Anthropic,
}

#[derive(Clone, Copy, Serialize, PartialEq, Eq, Debug)]
#[serde(rename_all = "snake_case")]
pub enum Source {
    Environment,
    File,
    Desktop,
}

#[derive(Clone, Copy, Deserialize, Serialize, PartialEq, Eq, Debug)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Missing,
    ModelMissing,
    Invalid,
    Unverified,
    Connected,
    Rejected,
    Unavailable,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum FailureCode {
    ModelConnectionFailed,
    ModelRequestRejected,
    ModelRateLimited,
    ModelResponseInterrupted,
    ModelStreamInvalid,
    ModelServiceFailed,
    ModelTimeout,
    ToolCallInvalid,
    ToolCallIdentityInvalid,
    ToolCallDuplicate,
    ToolCallLimit,
    ToolArgumentsInvalid,
    ToolNameInvalid,
    ToolBatchUnsupported,
    WorkspaceAccessDenied,
    JcodeExecutionFailed,
    SessionConfirmationFailed,
    LocalStateInvalid,
    Unknown,
}

impl FailureCode {
    pub fn is_tool_call(self) -> bool {
        matches!(
            self,
            Self::ToolCallInvalid
                | Self::ToolCallIdentityInvalid
                | Self::ToolCallDuplicate
                | Self::ToolCallLimit
                | Self::ToolArgumentsInvalid
                | Self::ToolNameInvalid
                | Self::ToolBatchUnsupported
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ChatFailure {
    pub code: FailureCode,
    pub http_status: Option<u16>,
}

impl ChatFailure {
    pub fn status(&self) -> Status {
        match self.http_status {
            Some(400..=499) => Status::Rejected,
            _ => Status::Unavailable,
        }
    }

    fn transport(error: reqwest::Error, http_status: Option<u16>) -> Self {
        let code = if error.is_timeout() {
            FailureCode::ModelTimeout
        } else if http_status.is_none() && error.is_connect() {
            FailureCode::ModelConnectionFailed
        } else if error.is_builder() {
            FailureCode::LocalStateInvalid
        } else {
            FailureCode::ModelResponseInterrupted
        };
        Self { code, http_status }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Update {
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub model: Option<String>,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub manual: Option<Manual>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Manual {
    pub format: Format,
    pub base_url: String,
    pub key: Option<String>,
}

#[derive(Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Settings {
    model: Option<String>,
    manual: Option<Credentials>,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Credentials {
    format: Format,
    base_url: String,
    key: String,
}

#[derive(Serialize)]
pub struct Report {
    env_file: PathBuf,
    default_model: Option<String>,
    manual: Option<ProviderInfo>,
    provider: Option<ProviderInfo>,
    pub status: Status,
}

#[derive(Serialize)]
struct ProviderInfo {
    source: Source,
    format: Format,
    base_url: String,
    model: Option<String>,
}

#[derive(Clone)]
pub struct Provider {
    pub key: String,
    pub endpoint: Url,
    pub model: String,
    pub format: Format,
    directory: Option<PathBuf>,
}

#[derive(Deserialize, Serialize)]
struct Health {
    fingerprint: String,
    status: Status,
}

pub struct Store(PathBuf);

impl Store {
    pub fn current() -> Option<Self> {
        let directory = std::env::var_os("AGENT_SOCIAL_CONFIG_DIR")
            .filter(|path| !path.is_empty())
            .map(PathBuf::from)
            .or_else(ipc::config_home)?;
        (directory.is_absolute()
            && !directory
                .components()
                .any(|part| part == Component::ParentDir))
        .then_some(Self(directory))
    }

    pub fn at(directory: PathBuf) -> Self {
        Self(directory)
    }

    pub fn directory(&self) -> &Path {
        &self.0
    }

    pub fn env_file(&self) -> PathBuf {
        self.0.join(ENV_FILE)
    }

    fn read<T: DeserializeOwned>(&self, name: &str) -> Result<Option<T>, Status> {
        match ipc::private_dir(&self.0, false)
            .and_then(|()| ipc::read_private(&self.0.join(name), LIMIT))
        {
            Ok(raw) => serde_json::from_slice(&raw)
                .map(Some)
                .map_err(|_| Status::Invalid),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(_) => Err(Status::Invalid),
        }
    }

    fn write(&self, name: &str, value: &impl Serialize) -> Result<(), Status> {
        match ipc::private_dir(&self.0, false) {
            Ok(()) => (),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                ipc::private_dir(&self.0, true).map_err(|_| Status::Invalid)?;
            }
            Err(_) => return Err(Status::Invalid),
        }
        #[cfg(windows)]
        let _directory = ipc::windows::hold_private_dir(&self.0).map_err(|_| Status::Invalid)?;
        #[cfg(windows)]
        let _directory = ipc::windows::hold_private_dir(&self.0).map_err(|_| Status::Invalid)?;
        let path = self.0.join(name);
        match path.symlink_metadata() {
            Ok(_) => {
                ipc::read_private(&path, LIMIT).map_err(|_| Status::Invalid)?;
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => (),
            Err(_) => return Err(Status::Invalid),
        }
        #[cfg(unix)]
        let temp = tempfile::NamedTempFile::new_in(&self.0);
        #[cfg(windows)]
        let temp = tempfile::Builder::new().make_in(&self.0, ipc::windows::create_private_file);
        let mut temp = temp.map_err(|_| Status::Invalid)?;
        let raw = serde_json::to_vec(value).map_err(|_| Status::Invalid)?;
        if raw.len() as u64 > LIMIT {
            return Err(Status::Invalid);
        }
        temp.write_all(&raw).map_err(|_| Status::Invalid)?;
        temp.as_file().sync_all().map_err(|_| Status::Invalid)?;
        temp.persist(path).map_err(|_| Status::Invalid)?;
        Ok(())
    }

    fn settings(&self) -> Result<Settings, Status> {
        let mut settings: Settings = self.read(SETTINGS)?.unwrap_or_default();
        settings.model = settings.model.filter(|model| !model.trim().is_empty());
        Ok(settings)
    }

    pub fn save(&self, update: Update) -> Result<(), Status> {
        let saved = self.settings()?;
        let model = update
            .model
            .map(|value| value.trim().to_owned())
            .filter(|value| !value.is_empty());
        if model.as_deref().is_some_and(|model| !valid_model(model)) {
            return Err(Status::Invalid);
        }
        let manual = update
            .manual
            .map(|manual| manual.credentials(saved.manual.as_ref()))
            .transpose()?;
        let file = self
            .file_provider()
            .ok()
            .map(|(credentials, _)| credentials);
        let keys = [manual.as_ref(), saved.manual.as_ref(), file.as_ref()];
        let contains_key = |value: &str| {
            keys.iter()
                .flatten()
                .any(|credentials| value.contains(&credentials.key))
        };
        if model
            .as_deref()
            .into_iter()
            .chain(manual.as_ref().map(|manual| manual.base_url.as_str()))
            .any(|value| !safe_metadata(value, &environment) || contains_key(value))
        {
            return Err(Status::Invalid);
        }
        if manual.is_some() && model.is_none() {
            return Err(Status::ModelMissing);
        }
        self.write(SETTINGS, &Settings { model, manual })
    }

    fn catalog_credentials(&self, connection: Manual) -> Result<Credentials, Status> {
        let saved = self.settings()?;
        let credentials = connection.credentials(saved.manual.as_ref())?;
        if !safe_metadata(&credentials.base_url, &environment) {
            return Err(Status::Invalid);
        }
        Ok(credentials)
    }

    pub async fn catalog(&self, connection: Manual) -> Result<Catalog, CatalogError> {
        let credentials = self.catalog_credentials(connection).map_err(|status| {
            if status == Status::Missing {
                CatalogError::KeyRequired
            } else {
                CatalogError::InvalidConnection
            }
        })?;
        let endpoint = credentials
            .catalog_endpoint()
            .map_err(|_| CatalogError::InvalidConnection)?;
        let client = provider_client().map_err(|_| CatalogError::Unavailable)?;
        credentials
            .catalog_with(&client, endpoint, CATALOG_TIMEOUT)
            .await
    }

    pub fn resolve(&self) -> Result<Provider, Status> {
        self.resolve_with(environment)
    }

    fn resolve_with(&self, get: impl Fn(&str) -> Option<String>) -> Result<Provider, Status> {
        let saved = self.settings()?;
        let (credentials, _, model) = self.select(&saved, &get)?;
        self.provider(credentials, model)
    }

    fn provider(
        &self,
        credentials: Credentials,
        model: Option<String>,
    ) -> Result<Provider, Status> {
        let mut provider = credentials.provider(model, false)?;
        provider.directory = Some(self.0.clone());
        Ok(provider)
    }

    fn file_provider(&self) -> Result<(Credentials, Option<String>), Status> {
        let raw = ipc::private_dir(&self.0, false)
            .and_then(|()| ipc::read_private(&self.env_file(), LIMIT))
            .map_err(|error| {
                if error.kind() == io::ErrorKind::NotFound {
                    Status::Missing
                } else {
                    Status::Invalid
                }
            })?;
        dotenv(&raw)
    }

    fn select(
        &self,
        settings: &Settings,
        get: &impl Fn(&str) -> Option<String>,
    ) -> Result<(Credentials, Source, Option<String>), Status> {
        let (credentials, source, file_model) = if let Some(manual) = &settings.manual {
            (manual.clone(), Source::Desktop, None)
        } else if let Some(credentials) = environment_credentials(get, false)? {
            (credentials, Source::Environment, None)
        } else {
            let (credentials, model) = self.file_provider()?;
            (credentials, Source::File, model)
        };
        credentials.endpoint(false)?;
        let model = settings.model.clone().or_else(|| match source {
            Source::Desktop => None,
            Source::Environment => environment_model(credentials.format, get),
            Source::File => file_model
                .or_else(|| environment_model(credentials.format, get))
                .or_else(|| {
                    (credentials.format == Format::Openai).then(|| LEGACY_MODEL.to_owned())
                }),
        });
        if !safe_metadata(&credentials.base_url, get)
            || model.as_deref().is_some_and(|model| {
                !valid_model(model)
                    || !safe_metadata(model, get)
                    || model.contains(&credentials.key)
            })
        {
            return Err(Status::Invalid);
        }
        Ok((credentials, source, model))
    }

    pub fn report(&self) -> Report {
        self.report_with_provider().0
    }

    pub fn report_with_provider(&self) -> (Report, Option<Provider>) {
        self.report_with(environment)
    }

    fn report_with(&self, get: impl Fn(&str) -> Option<String>) -> (Report, Option<Provider>) {
        let mut report = Report {
            env_file: self.env_file(),
            default_model: None,
            manual: None,
            provider: None,
            status: Status::Invalid,
        };
        let mut active = None;
        if let Ok(saved) = self.settings() {
            report.manual = saved
                .manual
                .as_ref()
                .filter(|manual| {
                    manual.endpoint(false).is_ok() && safe_metadata(&manual.base_url, &get)
                })
                .map(|manual| ProviderInfo {
                    source: Source::Desktop,
                    format: manual.format,
                    base_url: manual.base_url.clone(),
                    model: None,
                });
            match self.select(&saved, &get) {
                Ok((credentials, source, model)) => {
                    report.default_model = saved.model;
                    report.provider = Some(ProviderInfo {
                        source,
                        format: credentials.format,
                        base_url: credentials.base_url.clone(),
                        model: model.clone(),
                    });
                    match self.provider(credentials, model) {
                        Ok(provider) => {
                            report.status = self
                                .read::<Health>(HEALTH)
                                .ok()
                                .flatten()
                                .filter(|health| health.fingerprint == provider.fingerprint())
                                .map_or(Status::Unverified, |health| health.status);
                            active = Some(provider);
                        }
                        Err(status) => report.status = status,
                    }
                }
                Err(status) => {
                    if status == Status::Missing {
                        report.default_model = saved
                            .model
                            .filter(|model| valid_model(model) && safe_metadata(model, &get));
                    }
                    report.status = status;
                }
            }
        }
        (report, active)
    }
}

fn environment(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|value| !value.is_empty())
}

fn environment_model(format: Format, get: &impl Fn(&str) -> Option<String>) -> Option<String> {
    get("JCODE_MODEL")
        .or_else(|| {
            get(match format {
                Format::Openai => "OPENAI_MODEL",
                Format::Anthropic => "ANTHROPIC_MODEL",
            })
        })
        .filter(|value| !value.is_empty())
}

fn environment_credentials(
    get: &impl Fn(&str) -> Option<String>,
    file: bool,
) -> Result<Option<Credentials>, Status> {
    let openai = get("OPENAI_API_KEY");
    let token = get("OPENAI_TOKEN");
    let anthropic = get("ANTHROPIC_API_KEY");
    if file
        && (openai.is_some() && token.is_some()
            || anthropic.is_some() && (openai.is_some() || token.is_some()))
    {
        return Err(Status::Invalid);
    }
    let (format, key, base_url) = if let Some(key) = openai.as_ref().or(token.as_ref()) {
        let base = get("OPENAI_BASE_URL")
            .or_else(|| (!file && openai.is_some()).then(|| "https://api.openai.com/v1".into()));
        (Format::Openai, key.clone(), base.ok_or(Status::Invalid)?)
    } else if let Some(key) = anthropic {
        (
            Format::Anthropic,
            key,
            get("ANTHROPIC_BASE_URL").unwrap_or_else(|| "https://api.anthropic.com".into()),
        )
    } else {
        return Ok(None);
    };
    Ok(Some(Credentials {
        format,
        key,
        base_url,
    }))
}

fn dotenv(raw: &[u8]) -> Result<(Credentials, Option<String>), Status> {
    let text = std::str::from_utf8(raw).map_err(|_| Status::Invalid)?;
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut entries = std::collections::HashMap::new();
    for line in text
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
    {
        let (name, value) = line
            .strip_prefix("export ")
            .unwrap_or(line)
            .split_once('=')
            .ok_or(Status::Invalid)?;
        let name = name.trim();
        let value = value.trim();
        let value = if let Some(mark) = value
            .chars()
            .next()
            .filter(|mark| matches!(mark, '\'' | '"'))
        {
            value
                .strip_prefix(mark)
                .and_then(|value| value.strip_suffix(mark))
                .ok_or(Status::Invalid)?
        } else {
            value
        };
        if !ENVIRONMENT.contains(&name) || entries.insert(name, value).is_some() {
            return Err(Status::Invalid);
        }
    }
    let get = |key: &str| entries.get(key).map(|value| (*value).to_owned());
    let credentials = environment_credentials(&get, true)?.ok_or(Status::Missing)?;
    let model = environment_model(credentials.format, &get);
    Ok((credentials, model))
}

fn valid_model(model: &str) -> bool {
    model.len() <= 192
        && model
            .as_bytes()
            .first()
            .is_some_and(u8::is_ascii_alphanumeric)
        && model
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"._:/-".contains(&byte))
}

fn safe_metadata(value: &str, get: &impl Fn(&str) -> Option<String>) -> bool {
    !value.split(['/', ':']).any(|part| {
        part.starts_with("as_h_")
            || part.starts_with("as_a_")
            || part.starts_with("sk-") && part.len() >= 20
    }) && !KEY_NAMES
        .iter()
        .filter_map(|name| get(name))
        .any(|key| !key.is_empty() && value.contains(&key))
}

impl Manual {
    fn credentials(self, saved: Option<&Credentials>) -> Result<Credentials, Status> {
        let base_url = self.base_url.trim().trim_end_matches('/').to_owned();
        let key = self
            .key
            .filter(|key| !key.is_empty())
            .or_else(|| {
                saved
                    .filter(|saved| saved.format == self.format && saved.base_url == base_url)
                    .map(|saved| saved.key.clone())
            })
            .ok_or(Status::Missing)?;
        let credentials = Credentials {
            format: self.format,
            base_url,
            key,
        };
        credentials.endpoint(false)?;
        Ok(credentials)
    }
}

impl Credentials {
    fn endpoint(&self, allow_fixture: bool) -> Result<Url, Status> {
        let core = self.key.trim_end_matches('=');
        if core.is_empty()
            || self.key.len() > 4096
            || ipc::actor_kind(core).is_some()
            || !core
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"._~+/-".contains(&byte))
            || self.base_url.contains(&self.key)
        {
            return Err(Status::Invalid);
        }
        let operation = match self.format {
            Format::Openai => "chat/completions",
            Format::Anthropic if self.base_url.trim_end_matches('/').ends_with("/v1") => "messages",
            Format::Anthropic => "v1/messages",
        };
        model_endpoint(&self.base_url, operation)
            .or_else(|| {
                if !allow_fixture
                    || self.format != Format::Openai
                    || cfg!(windows) && self.key != "fixture-only"
                {
                    return None;
                }
                let port = self
                    .base_url
                    .strip_prefix("http://127.0.0.1:")?
                    .strip_suffix("/v1")?;
                let number = port.parse::<u16>().ok()?;
                (number != 0 && number.to_string() == port).then_some(())?;
                Url::parse(&format!("{}/chat/completions", self.base_url)).ok()
            })
            .ok_or(Status::Invalid)
    }

    fn catalog_endpoint(&self) -> Result<Url, Status> {
        self.endpoint(false)?;
        let operation = match self.format {
            Format::Anthropic if !self.base_url.ends_with("/v1") => "v1/models",
            _ => "models",
        };
        model_endpoint(&self.base_url, operation).ok_or(Status::Invalid)
    }

    async fn catalog_with(
        &self,
        client: &Client,
        endpoint: Url,
        deadline: Duration,
    ) -> Result<Catalog, CatalogError> {
        tokio::time::timeout(deadline, async {
            let mut models = Vec::new();
            let mut ids = HashSet::new();
            let mut cursors = HashSet::new();
            let mut cursor = None;
            let mut total_bytes = 0;
            let mut total_models = 0;
            for _ in 0..CATALOG_PAGE_COUNT {
                let mut request =
                    provider_auth(client.get(endpoint.clone()), self.format, &self.key)
                        .header(header::ACCEPT, "application/json")
                        .header(header::ACCEPT_ENCODING, "identity");
                if let Some(cursor) = cursor.as_deref() {
                    request = request.query(&[("after_id", cursor)]);
                }
                let mut response = request
                    .send()
                    .await
                    .map_err(|_| CatalogError::Unavailable)?;
                let status = response.status();
                if matches!(
                    status,
                    reqwest::StatusCode::UNAUTHORIZED | reqwest::StatusCode::FORBIDDEN
                ) {
                    return Err(CatalogError::Rejected);
                }
                if status.is_redirection()
                    || matches!(
                        status,
                        reqwest::StatusCode::NOT_FOUND | reqwest::StatusCode::METHOD_NOT_ALLOWED
                    )
                {
                    return Err(CatalogError::Unsupported);
                }
                if status != reqwest::StatusCode::OK {
                    return Err(CatalogError::Unavailable);
                }
                if !response
                    .headers()
                    .get(header::CONTENT_TYPE)
                    .and_then(|value| value.to_str().ok())
                    .and_then(|value| value.split(';').next())
                    .is_some_and(|value| value.trim().eq_ignore_ascii_case("application/json"))
                    || response.headers().contains_key(header::CONTENT_ENCODING)
                {
                    return Err(CatalogError::Malformed);
                }
                let limit = CATALOG_PAGE_LIMIT.min(CATALOG_BYTE_LIMIT - total_bytes);
                if response
                    .content_length()
                    .is_some_and(|length| length > limit as u64)
                {
                    return Err(CatalogError::Limit);
                }
                let mut data = Vec::new();
                while let Some(chunk) = response
                    .chunk()
                    .await
                    .map_err(|_| CatalogError::Unavailable)?
                {
                    if chunk.len() > limit - data.len() {
                        return Err(CatalogError::Limit);
                    }
                    data.extend_from_slice(&chunk);
                }
                total_bytes += data.len();
                let page: CatalogPage =
                    serde_json::from_slice(&data).map_err(|_| CatalogError::Malformed)?;
                total_models += page.data.len();
                if total_models > CATALOG_MODEL_LIMIT {
                    return Err(CatalogError::Limit);
                }
                let has_more = match self.format {
                    Format::Anthropic => page.has_more.ok_or(CatalogError::Malformed)?,
                    Format::Openai if page.has_more == Some(true) => {
                        return Err(CatalogError::Unsupported);
                    }
                    Format::Openai => false,
                };
                if has_more {
                    let next = page
                        .last_id
                        .filter(|id| page.data.last().is_some_and(|entry| entry.id == *id))
                        .filter(|id| valid_model(id) && catalog_metadata(id, &self.key))
                        .ok_or(CatalogError::Malformed)?;
                    if !cursors.insert(next.clone()) {
                        return Err(CatalogError::Malformed);
                    }
                    cursor = Some(next);
                }
                for entry in page.data {
                    let name = entry
                        .display_name
                        .as_deref()
                        .map(str::trim)
                        .filter(|name| !name.is_empty())
                        .unwrap_or(&entry.id);
                    if !valid_model(&entry.id)
                        || !catalog_metadata(&entry.id, &self.key)
                        || name.len() > 256
                        || name.chars().any(char::is_control)
                        || !catalog_metadata(name, &self.key)
                    {
                        return Err(CatalogError::Malformed);
                    }
                    if ids.insert(entry.id.clone()) {
                        let name = name.to_owned();
                        models.push(CatalogModel { id: entry.id, name });
                    }
                }
                if !has_more {
                    return Ok(Catalog { models });
                }
            }
            Err(CatalogError::Limit)
        })
        .await
        .unwrap_or(Err(CatalogError::Timeout))
    }

    fn provider(self, model: Option<String>, allow_fixture: bool) -> Result<Provider, Status> {
        let endpoint = self.endpoint(allow_fixture)?;
        let model = model.ok_or(Status::ModelMissing)?;
        if !valid_model(&model) || model.contains(&self.key) || !safe_metadata(&model, &|_| None) {
            return Err(Status::Invalid);
        }
        Ok(Provider {
            key: self.key,
            endpoint,
            model,
            format: self.format,
            directory: None,
        })
    }
}

impl Provider {
    pub fn codex(key: String, endpoint: Url, model: String) -> Self {
        Self {
            key,
            endpoint,
            model,
            format: Format::Openai,
            directory: None,
        }
    }

    pub fn explicit(raw: &[u8], allow_fixture: bool) -> Result<Self, Status> {
        let (credentials, model) = dotenv(raw)?;
        let model = model
            .or_else(|| (credentials.format == Format::Openai).then(|| LEGACY_MODEL.to_owned()));
        credentials.provider(model, allow_fixture)
    }

    pub fn request(&self, client: &Client) -> RequestBuilder {
        provider_auth(client.post(self.endpoint.clone()), self.format, &self.key)
    }

    pub async fn complete_chat(
        &self,
        client: &Client,
        body: Vec<u8>,
        limit: usize,
    ) -> Result<Vec<u8>, Status> {
        self.complete_chat_detailed(client, body, limit)
            .await
            .map_err(|failure| failure.status())
    }

    pub async fn complete_chat_detailed(
        &self,
        client: &Client,
        body: Vec<u8>,
        limit: usize,
    ) -> Result<Vec<u8>, ChatFailure> {
        let (body, accept) = match self.format {
            Format::Openai => (body, "text/event-stream"),
            Format::Anthropic => (
                anthropic::request(&body).ok_or(ChatFailure {
                    code: FailureCode::LocalStateInvalid,
                    http_status: None,
                })?,
                "application/json",
            ),
        };
        let mut response = self
            .request(client)
            .header(header::CONTENT_TYPE, "application/json")
            .header(header::ACCEPT, accept)
            .header(header::ACCEPT_ENCODING, "identity")
            .body(body)
            .send()
            .await
            .map_err(|error| ChatFailure::transport(error, None))?;
        let status = response.status().as_u16();
        let http_status = (100..=599).contains(&status).then_some(status);
        if status != 200 {
            let code = match status {
                408 | 504 => FailureCode::ModelTimeout,
                429 => FailureCode::ModelRateLimited,
                400..=499 => FailureCode::ModelRequestRejected,
                _ => FailureCode::ModelServiceFailed,
            };
            return Err(ChatFailure { code, http_status });
        }
        let invalid = ChatFailure {
            code: FailureCode::ModelStreamInvalid,
            http_status,
        };
        let mut content_types = response.headers().get_all(header::CONTENT_TYPE).iter();
        if !content_types
            .next()
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.split(';').next())
            .is_some_and(|value| value.trim().eq_ignore_ascii_case(accept))
            || content_types.next().is_some()
            || response.headers().contains_key(header::CONTENT_ENCODING)
            || response
                .content_length()
                .is_some_and(|length| length > limit as u64)
        {
            return Err(invalid);
        }
        let mut data = Vec::new();
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|error| ChatFailure::transport(error, http_status))?
        {
            if chunk.len() > limit - data.len() {
                return Err(invalid);
            }
            data.extend_from_slice(&chunk);
        }
        match self.format {
            Format::Openai if data.is_empty() => Err(invalid),
            Format::Openai => Ok(data),
            Format::Anthropic => anthropic::stream(&data, &self.model)
                .map(String::into_bytes)
                .filter(|bytes| bytes.len() <= limit)
                .ok_or(invalid),
        }
    }

    pub fn fingerprint(&self) -> String {
        ipc::digest(&format!(
            "{:?}\0{}\0{}\0{}",
            self.format, self.endpoint, self.model, self.key
        ))
    }

    pub fn record(&self, status: Status) {
        if let Some(directory) = &self.directory {
            let store = Store::at(directory.clone());
            let fingerprint = self.fingerprint();
            if store
                .resolve()
                .is_ok_and(|active| active.fingerprint() == fingerprint)
            {
                let _ = store.write(
                    HEALTH,
                    &Health {
                        fingerprint,
                        status,
                    },
                );
            }
        }
    }

    pub async fn check(&self) -> Status {
        let status = self.probe().await;
        self.record(status);
        status
    }

    pub async fn check_tools(&self, current: impl Fn() -> bool) -> Status {
        let Ok(client) = provider_client() else {
            return Status::Unavailable;
        };
        self.check_tools_with(&client, TOOL_CHECK_TIMEOUT, current)
            .await
    }

    async fn check_tools_with(
        &self,
        client: &Client,
        deadline: Duration,
        current: impl Fn() -> bool,
    ) -> Status {
        tokio::time::timeout(deadline, async {
            if !current() {
                return Status::Unavailable;
            }
            let call = self.tool_probe_body(None);
            let data = match self.complete_chat(client, call, LIMIT as usize).await {
                Ok(data) => data,
                Err(status) => return status,
            };
            let Some(id) = tool_stream::probe_call(&data, &self.key) else {
                return Status::Unavailable;
            };
            if !current() {
                return Status::Unavailable;
            }
            let follow_up = self.tool_probe_body(Some(&id));
            match self.complete_chat(client, follow_up, LIMIT as usize).await {
                Ok(data)
                    if tool_stream::probe_answer(&data, &self.key)
                        .is_some_and(|text| text.trim() == TOOL_SAMPLE) =>
                {
                    Status::Connected
                }
                Ok(_) => Status::Unavailable,
                Err(status) => status,
            }
        })
        .await
        .unwrap_or(Status::Unavailable)
    }

    fn tool_probe_body(&self, call_id: Option<&str>) -> Vec<u8> {
        let mut messages = vec![json!({
            "role":"user",
            "content":"Call list_files once with path . then reply with only the single file name returned."
        })];
        let choice = if let Some(id) = call_id {
            messages.push(json!({"role":"assistant","tool_calls":[{
                "id":id,"type":"function","function":{"name":"list_files","arguments":r#"{"path":"."}"#}
            }]}));
            messages.push(json!({"role":"tool","tool_call_id":id,
                "content":json!({"entries":[TOOL_SAMPLE]}).to_string()}));
            json!("none")
        } else {
            json!({"type":"function","function":{"name":"list_files"}})
        };
        json!({
            "model":self.model,"messages":messages,"stream":true,"max_completion_tokens":256,
            "tool_choice":choice,"parallel_tool_calls":false,
            "tools":[{"type":"function","function":{
                "name":"list_files","description":"List the synthetic sample directory.",
                "parameters":{"type":"object","properties":{"path":{"type":"string","enum":["."]}},
                    "required":["path"],"additionalProperties":false}
            }}]
        })
        .to_string()
        .into_bytes()
    }

    async fn probe(&self) -> Status {
        let Ok(client) = provider_client() else {
            return Status::Unavailable;
        };
        let body =
            json!({"model": self.model, "messages": [{"role":"user","content":"Reply with OK."}],
            "stream":true,"max_completion_tokens":256})
            .to_string()
            .into_bytes();
        match self.complete_chat(&client, body, LIMIT as usize).await {
            Ok(data) if complete_text_stream(&data) => Status::Connected,
            Ok(_) => Status::Unavailable,
            Err(status) => status,
        }
    }
}

fn provider_client() -> Result<Client, reqwest::Error> {
    Client::builder()
        .https_only(true)
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never())
        .connect_timeout(Duration::from_secs(4))
        .timeout(Duration::from_secs(10))
        .build()
}

fn provider_auth(request: RequestBuilder, format: Format, key: &str) -> RequestBuilder {
    match format {
        Format::Openai => request.bearer_auth(key),
        Format::Anthropic => {
            let mut key = header::HeaderValue::from_str(key).expect("validated provider key");
            key.set_sensitive(true);
            request
                .header("x-api-key", key)
                .header("anthropic-version", "2023-06-01")
        }
    }
}

fn catalog_metadata(value: &str, key: &str) -> bool {
    !value.contains(key)
        && value
            .split_whitespace()
            .all(|part| safe_metadata(part, &environment))
}

fn complete_text_stream(raw: &[u8]) -> bool {
    let Ok(stream) = std::str::from_utf8(raw) else {
        return false;
    };
    let mut frames = stream
        .lines()
        .filter(|line| !line.is_empty() && !line.starts_with(':'));
    let mut text = false;
    let mut stop = false;
    while let Some(line) = frames.next() {
        let Some(data) = line.strip_prefix("data:").map(str::trim_start) else {
            return false;
        };
        if data == "[DONE]" {
            return stop && text && frames.next().is_none();
        }
        let Ok(frame) = serde_json::from_str::<Value>(data) else {
            return false;
        };
        match frame["choices"].as_array().map(Vec::as_slice) {
            Some([]) if frame.get("error").is_none() => (),
            Some([choice]) if frame.get("error").is_none() && choice["index"] == 0 && !stop => {
                text |= choice["delta"]["content"]
                    .as_str()
                    .is_some_and(|value| !value.trim().is_empty());
                stop = choice["finish_reason"] == "stop";
                if !choice["finish_reason"].is_null() && !stop
                    || !choice["delta"]["tool_calls"].is_null()
                {
                    return false;
                }
            }
            _ => return false,
        }
    }
    false
}

pub fn model_endpoint(base: &str, operation: &str) -> Option<Url> {
    if base.len() > 512 || !base.is_ascii() {
        return None;
    }
    let base = base.strip_prefix("https://")?;
    let (authority, path) = base.split_once('/').unwrap_or((base, ""));
    if path.starts_with('/') {
        return None;
    }
    let path = path.strip_suffix('/').unwrap_or(path);
    let (host, port) = if let Some(ipv6) = authority.strip_prefix('[') {
        let (host, rest) = ipv6.split_once(']')?;
        host.parse::<Ipv6Addr>().ok()?;
        (
            host,
            if rest.is_empty() {
                None
            } else {
                Some(rest.strip_prefix(':')?)
            },
        )
    } else {
        let (host, port) = authority
            .split_once(':')
            .map_or((authority, None), |(host, port)| (host, Some(port)));
        if host.parse::<Ipv4Addr>().is_err()
            && !host.split('.').all(|label| {
                !label.is_empty()
                    && label.len() <= 63
                    && !label.starts_with('-')
                    && !label.ends_with('-')
                    && label
                        .bytes()
                        .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
            })
        {
            return None;
        }
        (host, port)
    };
    if let Some(port) = port {
        let number: u16 = port.parse().ok()?;
        if number == 0 || number.to_string() != port {
            return None;
        }
    }
    if !path.is_empty()
        && (path.split('/').any(|segment| {
            segment.is_empty()
                || matches!(segment, "." | "..")
                || !segment
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || b"._~-".contains(&byte))
        }) || path == operation
            || path
                .strip_suffix(operation)
                .is_some_and(|prefix| prefix.ends_with('/')))
    {
        return None;
    }
    let url = Url::parse(&format!(
        "https://{authority}/{}{operation}",
        if path.is_empty() {
            String::new()
        } else {
            format!("{path}/")
        }
    ))
    .ok()?;
    if !authority.starts_with('[') && !url.host_str()?.eq_ignore_ascii_case(host) {
        return None;
    }
    Some(url)
}

#[cfg(test)]
mod tests;
