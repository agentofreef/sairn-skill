use crate::output::{Error, Reply, Result};
use agent_social_local_ipc as ipc;
use serde::{Deserialize, Serialize};
use std::{
    env,
    path::{Component, PathBuf},
};

#[derive(Deserialize, Serialize)]
struct Report {
    env_file: PathBuf,
    default_model: Option<String>,
    manual: Option<ProviderInfo>,
    provider: Option<ProviderInfo>,
    status: Status,
}

#[derive(Deserialize, Serialize)]
struct ProviderInfo {
    source: String,
    format: String,
    base_url: String,
    model: Option<String>,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum Status {
    Missing,
    ModelMissing,
    Invalid,
    Unverified,
    Connected,
    Rejected,
    Unavailable,
}

pub(super) fn public_report(response: Reply) -> Result<Reply> {
    let report: Report =
        serde_json::from_value(response.into_json()?).map_err(|_| Error::invalid_response())?;
    if !report.env_file.is_absolute()
        || [report.manual.as_ref(), report.provider.as_ref()]
            .into_iter()
            .flatten()
            .any(|info| {
                !matches!(
                    info.source.as_str(),
                    "environment" | "file" | "desktop" | "agent"
                ) || !matches!(info.format.as_str(), "openai" | "anthropic")
                    || ipc::normalize_base(&info.base_url).is_none()
            })
    {
        return Err(Error::invalid_response());
    }
    serde_json::to_value(report)
        .map(Reply::Json)
        .map_err(|_| Error::invalid_response())
}

pub(super) fn unchecked(error: Error) -> Error {
    let fallback = env::var_os("AGENT_SOCIAL_CONFIG_DIR")
        .filter(|path| !path.is_empty())
        .map(PathBuf::from)
        .or_else(ipc::config_home)
        .filter(|path| {
            path.is_absolute() && !path.components().any(|part| part == Component::ParentDir)
        })
        .map_or_else(
            || "Set AGENT_SOCIAL_CONFIG_DIR to an absolute private directory for jcode.env.".into(),
            |path| {
                format!(
                    "Private fallback for this shell: {}",
                    path.join("jcode.env").display()
                )
            },
        );
    Error::new(
        error.exit,
        "model_status_unchecked",
        format!(
            "Model configuration status could not be checked. Runtime installation is separate. {fallback}"
        ),
    )
    .redact(None)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn rejects_base_urls_that_could_expose_credentials() {
        let env_file = env::current_dir().unwrap().join("jcode.env");
        for base_url in [
            "https://user:secret@provider.example/v1",
            "https://provider.example/v1?key=secret",
        ] {
            let report = json!({"env_file": env_file, "default_model": null, "manual": null,
                "provider": {"source": "environment", "format": "openai", "base_url": base_url,
                    "model": "example-model"}, "status": "unverified"});
            assert!(public_report(Reply::Json(report)).is_err());
        }
    }
}
