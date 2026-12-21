use super::{Failure, GITHUB_TITLE_LIMIT, Kind, private_text};
use chrono::{DateTime, Datelike, Utc};
use reqwest::{Client, Response, StatusCode, Url, header};
use serde::Serialize;
use serde_json::{Value, json};
use std::{cmp::Reverse, time::Duration};

const LIMIT: usize = 5;
const PER_PAGE: usize = 20;
const MAX_PAGES: usize = 3;
const MAX_BYTES: usize = 1024 * 1024;

#[derive(Serialize)]
struct Item {
    title: String,
    url: String,
    at: DateTime<Utc>,
    #[serde(skip_serializing_if = "Option::is_none")]
    number: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    sha: Option<String>,
}

pub(super) async fn recent(
    repository: &str,
    kind: Kind,
    secrets: &[&str],
) -> Result<Value, Failure> {
    if !agent_social_runtime::valid_github_repository(repository) {
        return Err(Failure::Invalid);
    }
    let client = Client::builder()
        .no_proxy()
        .https_only(!cfg!(test))
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never())
        .min_tls_version(reqwest::tls::Version::TLS_1_2)
        .user_agent("sairn-worker")
        .connect_timeout(Duration::from_secs(2))
        .timeout(Duration::from_secs(4))
        .build()
        .map_err(|_| Failure::Unavailable)?;
    let (status, mut items) =
        tokio::time::timeout(Duration::from_secs(8), collect(&client, repository, kind))
            .await
            .map_err(|_| Failure::Unavailable)??;
    for item in &mut items {
        if private_text(&item.title, secrets) || !super::safe_text(&item.title) {
            item.title = "[redacted]".to_owned();
        } else if let Some((end, _)) = item.title.char_indices().nth(GITHUB_TITLE_LIMIT) {
            item.title.truncate(item.title[..end].trim_end().len());
        }
    }
    Ok(json!({"private":false, "status":status, "items":items}))
}

async fn collect(
    client: &Client,
    repository: &str,
    kind: Kind,
) -> Result<(&'static str, Vec<Item>), Failure> {
    let mut items = Vec::<Item>::new();
    let mut last_updated = None;
    let mut status = "partial";
    for page in 1..=MAX_PAGES {
        let (rows, more) = fetch_page(client, repository, kind, page).await?;
        for row in &rows {
            if matches!(kind, Kind::MergedPr) {
                let updated = timestamp(&row["updated_at"])?;
                if last_updated.is_some_and(|previous| previous < updated) {
                    return Err(Failure::Invalid);
                }
                last_updated = Some(updated);
            }
            let Some(item) = summary(repository, kind, row)? else {
                continue;
            };
            if last_updated.is_some_and(|updated| item.at > updated) {
                return Err(Failure::Invalid);
            }
            if !items.iter().any(|other| other.url == item.url) {
                items.push(item);
            }
        }
        items.sort_by_key(|item| Reverse(item.at));
        items.truncate(LIMIT);
        let cutoff = items.len() == LIMIT
            && match kind {
                Kind::OpenPr | Kind::Issue => true,
                Kind::MergedPr => {
                    last_updated.is_some_and(|latest_unseen| latest_unseen <= items[LIMIT - 1].at)
                }
                Kind::Commit | Kind::Release => false,
            };
        if !more || cutoff {
            status = "ok";
            break;
        }
    }
    Ok((status, items))
}

async fn fetch_page(
    client: &Client,
    repository: &str,
    kind: Kind,
    page: usize,
) -> Result<(Vec<Value>, bool), Failure> {
    let endpoint = match kind {
        Kind::OpenPr => "pulls?state=open&sort=created&direction=desc&",
        Kind::MergedPr => "pulls?state=closed&sort=updated&direction=desc&",
        Kind::Issue => "issues?state=open&sort=created&direction=desc&",
        Kind::Commit => "commits?",
        Kind::Release => "releases?",
    };
    let url = format!(
        "https://api.github.com/repos/{repository}/{endpoint}per_page={PER_PAGE}&page={page}"
    );
    #[cfg(test)]
    let url = tests::loopback(&url)?;
    let response = client
        .get(url)
        .header(header::ACCEPT, "application/vnd.github+json")
        .header("x-github-api-version", "2026-03-10")
        .send()
        .await
        .map_err(|_| Failure::Unavailable)?;
    if response.status() != StatusCode::OK {
        return Err(rejection(response).await);
    }
    let mut more = false;
    for link in response.headers().get_all(header::LINK) {
        let text = link.to_str().map_err(|_| Failure::Invalid)?;
        more |= text.split([';', ',']).any(|part| {
            part.split_once('=').is_some_and(|(name, value)| {
                name.trim().eq_ignore_ascii_case("rel")
                    && matches!(
                        value.trim().to_ascii_lowercase().as_str(),
                        "next" | "\"next\""
                    )
            })
        });
    }
    let Value::Array(rows) = bounded_json(response).await? else {
        return Err(Failure::Invalid);
    };
    if rows.len() > PER_PAGE || (rows.is_empty() && more) {
        return Err(Failure::Invalid);
    }
    Ok((rows, more))
}

async fn bounded_json(mut response: Response) -> Result<Value, Failure> {
    if response
        .content_length()
        .is_some_and(|size| size > MAX_BYTES as u64)
    {
        return Err(Failure::Invalid);
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| Failure::Unavailable)? {
        if chunk.len() > MAX_BYTES - bytes.len() {
            return Err(Failure::Invalid);
        }
        bytes.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&bytes).map_err(|_| Failure::Invalid)
}

async fn rejection(response: Response) -> Failure {
    match response.status() {
        StatusCode::TOO_MANY_REQUESTS => Failure::RateLimited,
        StatusCode::FORBIDDEN => {
            let headers = response.headers();
            if headers.contains_key(header::RETRY_AFTER)
                || headers
                    .get("x-ratelimit-remaining")
                    .is_some_and(|value| value == "0")
                || bounded_json(response).await.is_ok_and(|body| {
                    body["message"]
                        .as_str()
                        .is_some_and(|text| text.to_ascii_lowercase().contains("rate limit"))
                })
            {
                Failure::RateLimited
            } else {
                Failure::Denied
            }
        }
        StatusCode::UNAUTHORIZED | StatusCode::NOT_FOUND => Failure::Denied,
        StatusCode::BAD_REQUEST | StatusCode::UNPROCESSABLE_ENTITY => Failure::Invalid,
        _ => Failure::Unavailable,
    }
}

fn timestamp(value: &Value) -> Result<DateTime<Utc>, Failure> {
    DateTime::parse_from_rfc3339(value.as_str().ok_or(Failure::Invalid)?)
        .map(|date| date.to_utc())
        .ok()
        .filter(|date| (0..=9999).contains(&date.year()))
        .ok_or(Failure::Invalid)
}

fn summary(repository: &str, kind: Kind, row: &Value) -> Result<Option<Item>, Failure> {
    let web = format!("https://github.com/{repository}");
    let mut number = None;
    let mut sha = None;
    let (title, url, date) = match kind {
        Kind::OpenPr | Kind::MergedPr | Kind::Issue => {
            let merged = matches!(kind, Kind::MergedPr);
            let state = if merged { "closed" } else { "open" };
            if row["state"] != state {
                return Err(Failure::Invalid);
            }
            if merged && matches!(row.get("merged_at"), Some(Value::Null)) {
                return Ok(None);
            }
            if !merged && !row["merged_at"].is_null() {
                return Err(Failure::Invalid);
            }
            let resource = if matches!(kind, Kind::Issue) {
                if let Some(pull) = row.get("pull_request") {
                    return if pull.is_object() {
                        Ok(None)
                    } else {
                        Err(Failure::Invalid)
                    };
                }
                "issues"
            } else {
                "pull"
            };
            let id = row["number"]
                .as_u64()
                .filter(|id| *id > 0)
                .ok_or(Failure::Invalid)?;
            number = Some(id);
            let date = if merged { "merged_at" } else { "created_at" };
            (
                row["title"].as_str(),
                format!("{web}/{resource}/{id}"),
                &row[date],
            )
        }
        Kind::Commit => {
            let hash = row["sha"]
                .as_str()
                .filter(|hash| {
                    hash.len() == 40 && hash.bytes().all(|byte| byte.is_ascii_hexdigit())
                })
                .ok_or(Failure::Invalid)?
                .to_ascii_lowercase();
            let url = format!("{web}/commit/{hash}");
            sha = Some(hash);
            let commit = &row["commit"];
            (
                commit["message"].as_str(),
                url,
                &commit["committer"]["date"],
            )
        }
        Kind::Release => {
            if row["draft"].as_bool().ok_or(Failure::Invalid)? {
                return Ok(None);
            }
            let tag = row["tag_name"].as_str().ok_or(Failure::Invalid)?;
            if tag.len() > 255
                || tag.split('/').any(|part| matches!(part, "" | "." | ".."))
                || tag.contains(['\\', '?'])
                || tag.contains(char::is_control)
                || tag.contains(char::is_whitespace)
            {
                return Err(Failure::Invalid);
            }
            let mut url =
                Url::parse(&format!("{web}/releases/tag")).map_err(|_| Failure::Invalid)?;
            url.path_segments_mut()
                .map_err(|_| Failure::Invalid)?
                .extend(tag.split('/'));
            let name = match &row["name"] {
                Value::Null => tag,
                Value::String(name) if name.trim().is_empty() => tag,
                Value::String(name) => name,
                _ => return Err(Failure::Invalid),
            };
            (Some(name), url.to_string(), &row["published_at"])
        }
    };
    let title = title
        .ok_or(Failure::Invalid)?
        .split(['\n', '\r'])
        .next()
        .unwrap_or_default()
        .trim();
    if title.is_empty() || title.contains(char::is_control) {
        return Err(Failure::Invalid);
    }
    Ok(Some(Item {
        title: title.to_owned(),
        url,
        at: timestamp(date)?,
        number,
        sha,
    }))
}

#[cfg(test)]
#[path = "public/tests.rs"]
mod tests;
