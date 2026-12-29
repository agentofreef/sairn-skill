use super::{Failure, GITHUB_TITLE_LIMIT, Kind, private_text};
use chrono::{DateTime, Datelike, Utc};
use reqwest::{Client, Response, StatusCode, Url, header};
use serde::Serialize;
use serde_json::{Value, json};
use std::{cell::Cell, cmp::Reverse, collections::HashSet, time::Duration};
use tokio::time::Instant;

const LIMIT: usize = 5;
const PER_PAGE: usize = 20;
const MAX_PAGES: usize = 3;
const MAX_BYTES: usize = 1024 * 1024;
const PAIRED_PER_PAGE: usize = 30;

tokio::task_local! {
    static PAUSE_UNTIL: Cell<Option<Instant>>;
}

pub(crate) async fn with_public_budget<Output>(task: impl Future<Output = Output>) -> Output {
    PAUSE_UNTIL.scope(Cell::new(None), task).await
}

pub(super) fn pause_seconds() -> Option<u64> {
    let until = PAUSE_UNTIL.try_with(Cell::get).ok()??;
    let remaining = until.checked_duration_since(Instant::now())?;
    Some(remaining.as_secs() + u64::from(remaining.subsec_nanos() != 0))
}

fn pause(headers: &header::HeaderMap) {
    let seconds = |key: &str| headers.get(key)?.to_str().ok()?.parse::<u64>().ok();
    let reset = seconds("x-ratelimit-reset")
        .and_then(|stamp| stamp.checked_sub(Utc::now().timestamp() as u64));
    let delay = seconds("retry-after")
        .or(reset)
        .filter(|delay| *delay > 0)
        .unwrap_or(60);
    let until = Instant::now().checked_add(Duration::from_secs(delay.min(86400)));
    let _ = PAUSE_UNTIL.try_with(|deadline| deadline.set(deadline.get().max(until)));
}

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
    let [result] = read(repository, [kind], secrets).await;
    result
}

pub(super) async fn pulls(repository: &str, secrets: &[&str]) -> [Result<Value, Failure>; 2] {
    read(repository, [Kind::OpenPr, Kind::MergedPr], secrets).await
}

struct Ranking {
    kind: Kind,
    items: Vec<Item>,
    observed: bool,
    complete: bool,
}

impl Ranking {
    fn accept(&mut self, item: Item) {
        if !self.items.iter().any(|other| other.url == item.url) {
            self.items.push(item);
        }
    }

    fn finish_page(&mut self, more: bool, watermark: Option<DateTime<Utc>>) {
        self.items
            .sort_by_key(|item| Reverse((item.at, item.number)));
        self.items.truncate(LIMIT);
        self.complete = !more
            || (self.items.len() == LIMIT
                && match self.kind {
                    Kind::OpenPr if watermark.is_none() => true,
                    Kind::OpenPr | Kind::MergedPr => {
                        watermark.is_some_and(|bound| self.items[LIMIT - 1].at > bound)
                    }
                    Kind::Issue => true,
                    Kind::Commit | Kind::Release => false,
                });
    }

    fn evidence(self, error: Option<Failure>, secrets: &[&str]) -> Result<Value, Failure> {
        if let Some(reason) = error
            && (!matches!(self.kind, Kind::OpenPr | Kind::MergedPr)
                || !matches!(reason, Failure::Unavailable | Failure::RateLimited)
                || self.items.is_empty())
        {
            return Err(reason);
        }
        let mut items = self.items;
        for item in &mut items {
            if private_text(&item.title, secrets) || !super::safe_text(&item.title) {
                item.title = "[redacted]".to_owned();
            } else if let Some((end, _)) = item.title.char_indices().nth(GITHUB_TITLE_LIMIT) {
                item.title.truncate(item.title[..end].trim_end().len());
            }
        }
        let status = if self.complete { "ok" } else { "partial" };
        let mut result = json!({"private":false, "status":status, "items":items});
        if !self.complete
            && let Some(reason) = error
        {
            result["partial_reason"] = json!(reason);
        }
        Ok(result)
    }
}

async fn read<const COUNT: usize>(
    repository: &str,
    kinds: [Kind; COUNT],
    secrets: &[&str],
) -> [Result<Value, Failure>; COUNT] {
    let mut rankings = kinds.map(|kind| Ranking {
        kind,
        items: Vec::new(),
        observed: false,
        complete: false,
    });
    let error = collect(repository, &mut rankings).await.err();
    rankings.map(|ranking| ranking.evidence(error, secrets))
}

async fn collect(repository: &str, rankings: &mut [Ranking]) -> Result<(), Failure> {
    if !agent_social_runtime::valid_github_repository(repository) {
        return Err(Failure::Invalid);
    }
    let paired = rankings.len() == 2;
    let kind = rankings[0].kind;
    let pulls = matches!(kind, Kind::OpenPr | Kind::MergedPr);
    let client = Client::builder()
        .no_proxy()
        .https_only(!cfg!(test))
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never())
        .min_tls_version(reqwest::tls::Version::TLS_1_2)
        .user_agent("sairn-worker")
        .connect_timeout(Duration::from_secs(if pulls { 4 } else { 2 }))
        .build()
        .map_err(|_| Failure::Unavailable)?;
    let deadline = Instant::now() + Duration::from_secs(if pulls { 15 } else { 8 });
    let mut window = Window::default();
    for page in 1..=MAX_PAGES {
        let response =
            fetch_page(&client, repository, kind, paired, page, deadline, page == 1).await?;
        window.consume(repository, rankings, &response)?;
        if rankings.iter().all(|ranking| ranking.complete) {
            return Ok(());
        }
        if response.exhausted && (page < MAX_PAGES || paired) {
            return Err(Failure::RateLimited);
        }
    }
    if paired && let Some(missing) = rankings.iter_mut().find(|ranking| !ranking.observed) {
        let page = fetch_page(&client, repository, missing.kind, false, 1, deadline, false).await?;
        window.watermark = None;
        window.consume(repository, std::slice::from_mut(missing), &page)?;
    }
    Ok(())
}

#[derive(Default)]
struct Window {
    watermark: Option<DateTime<Utc>>,
    numbers: HashSet<u64>,
}

impl Window {
    fn consume(
        &mut self,
        repository: &str,
        rankings: &mut [Ranking],
        page: &Page,
    ) -> Result<(), Failure> {
        let paired = rankings.len() == 2;
        for row in &page.rows {
            let index = usize::from(paired && row["state"] == "closed");
            let ranking = &mut rankings[index];
            if paired || ranking.kind == Kind::MergedPr {
                let updated = timestamp(&row["updated_at"])?;
                if self.watermark.is_some_and(|previous| previous < updated) {
                    return Err(Failure::Invalid);
                }
                self.watermark = Some(updated);
            }
            if matches!(ranking.kind, Kind::OpenPr | Kind::MergedPr) {
                check_pull(repository, row, &mut self.numbers)?;
            }
            ranking.observed = true;
            if let Some(item) = summary(repository, ranking.kind, row)? {
                if self.watermark.is_some_and(|bound| item.at > bound) {
                    return Err(Failure::Invalid);
                }
                ranking.accept(item);
            }
        }
        for ranking in rankings {
            ranking.finish_page(page.more, self.watermark);
        }
        Ok(())
    }
}

fn check_pull(repository: &str, row: &Value, numbers: &mut HashSet<u64>) -> Result<(), Failure> {
    let repo = &row["base"]["repo"];
    if repo["private"] != false
        || !repo["full_name"]
            .as_str()
            .is_some_and(|name| name.eq_ignore_ascii_case(repository))
        || repo
            .get("visibility")
            .is_some_and(|visibility| visibility != "public")
        || row.get("merged_at").is_none()
        || !row["number"]
            .as_u64()
            .is_some_and(|number| number > 0 && numbers.insert(number))
    {
        return Err(Failure::Invalid);
    }
    Ok(())
}

struct Page {
    rows: Vec<Value>,
    more: bool,
    exhausted: bool,
}

async fn fetch_page(
    client: &Client,
    repository: &str,
    kind: Kind,
    paired: bool,
    page: usize,
    deadline: Instant,
    first_request: bool,
) -> Result<Page, Failure> {
    if pause_seconds().is_some() {
        return Err(Failure::RateLimited);
    }
    let endpoint = match kind {
        Kind::OpenPr if paired => "pulls?state=all&sort=updated&direction=desc&",
        Kind::OpenPr => "pulls?state=open&sort=created&direction=desc&",
        Kind::MergedPr => "pulls?state=closed&sort=updated&direction=desc&",
        Kind::Issue => "issues?state=open&sort=created&direction=desc&",
        Kind::Commit => "commits?",
        Kind::Release => "releases?",
    };
    let per_page = if paired { PAIRED_PER_PAGE } else { PER_PAGE };
    let url = format!(
        "https://api.github.com/repos/{repository}/{endpoint}per_page={per_page}&page={page}"
    );
    #[cfg(test)]
    let url = tests::loopback(&url)?;
    let page_timeout = Duration::from_secs(if matches!(kind, Kind::OpenPr | Kind::MergedPr) {
        9
    } else {
        4
    });
    let remaining = deadline
        .checked_duration_since(Instant::now())
        .ok_or(Failure::Unavailable)?;
    let response = client
        .get(url)
        .timeout(remaining.min(page_timeout))
        .header(header::ACCEPT, "application/vnd.github+json")
        .header("x-github-api-version", "2026-03-10")
        .send()
        .await
        .map_err(|_| Failure::Unavailable)?;
    if response.status() != StatusCode::OK {
        let headers = response.headers().clone();
        let failure = rejection(response).await;
        if failure == Failure::RateLimited {
            pause(&headers);
        }
        return Err(failure);
    }
    let exhausted = response
        .headers()
        .get("x-ratelimit-remaining")
        .is_some_and(|value| value == "0")
        || response.headers().contains_key(header::RETRY_AFTER);
    if exhausted {
        pause(response.headers());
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
    let too_large = if first_request {
        Failure::Invalid
    } else {
        Failure::Unavailable
    };
    let Value::Array(rows) = bounded_json(response, too_large).await? else {
        return Err(Failure::Invalid);
    };
    if page > 1 && rows.is_empty() {
        return Err(Failure::Unavailable);
    }
    if rows.len() > per_page || (rows.is_empty() && more) {
        return Err(Failure::Invalid);
    }
    Ok(Page {
        rows,
        more,
        exhausted,
    })
}

async fn bounded_json(mut response: Response, too_large: Failure) -> Result<Value, Failure> {
    if response
        .content_length()
        .is_some_and(|size| size > MAX_BYTES as u64)
    {
        return Err(too_large);
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| Failure::Unavailable)? {
        if chunk.len() > MAX_BYTES - bytes.len() {
            return Err(too_large);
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
                || bounded_json(response, Failure::Invalid)
                    .await
                    .is_ok_and(|body| {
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
