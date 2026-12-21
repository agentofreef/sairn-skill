use super::*;
use axum::{
    Json, Router,
    body::Body,
    http::{HeaderMap, Method, Uri},
    response::{IntoResponse, Response},
};
use std::{collections::VecDeque, net::SocketAddr, sync::Mutex};
use tokio::{net::TcpListener, sync::mpsc};

const REPO: &str = "example/test-repo";

tokio::task_local! {
    static SERVER: SocketAddr;
    static LIVE: ();
}

pub(super) fn loopback(url: &str) -> Result<String, Failure> {
    let path = url.strip_prefix("https://api.github.com/").unwrap();
    if LIVE.try_with(|_| ()).is_ok() {
        return Ok(url.to_owned());
    }
    SERVER
        .try_with(|address| format!("http://{address}/{path}"))
        .map_err(|_| Failure::Unavailable)
}

#[tokio::test]
#[ignore = "set SAIRN_TEST_PUBLIC_REPOSITORY to OWNER/REPO to query the public GitHub API"]
async fn public_repository_pr_smoke() {
    use crate::repository::{GitHub, safe_metadata};
    let repository = std::env::var("SAIRN_TEST_PUBLIC_REPOSITORY").unwrap();
    let source = GitHub::Public(&repository);
    LIVE.scope((), async {
        let (opened, merged) = tokio::join!(
            recent(&repository, Kind::OpenPr, &[]),
            recent(&repository, Kind::MergedPr, &[])
        );
        for (kind, result) in [(Kind::OpenPr, opened), (Kind::MergedPr, merged)] {
            let page = source.checked(kind, result.unwrap()).unwrap();
            assert!(safe_metadata(&page, &["fixture-only"]));
            let items = page["items"].as_array().unwrap();
            let dates = items.iter().map(|item| timestamp(&item["at"]).unwrap());
            assert!(dates.is_sorted_by(|previous, next| previous >= next));
            let numbers: Vec<_> = items
                .iter()
                .map(|item| item["number"].as_u64().unwrap())
                .collect();
            println!("{}: {} {numbers:?}", kind.wire(), page["status"]);
        }
    })
    .await;
}

async fn fixture(kind: Kind, pages: Vec<Response>) -> (Result<Value, Failure>, Vec<String>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let (send, mut received) = mpsc::unbounded_channel();
    let pages = std::sync::Arc::new(Mutex::new(VecDeque::from(pages)));
    let app = Router::new().fallback(move |method: Method, uri: Uri, headers: HeaderMap| {
        send.send((method, uri, headers)).unwrap();
        let response = pages.lock().unwrap().pop_front().unwrap();
        async move { response }
    });
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let result = SERVER
        .scope(address, recent(REPO, kind, &["fixture-secret"]))
        .await;
    server.abort();
    let mut paths = Vec::new();
    while let Ok((method, uri, headers)) = received.try_recv() {
        assert_eq!(method, Method::GET);
        assert_eq!(headers["accept"], "application/vnd.github+json");
        assert!(headers.contains_key("user-agent"));
        for name in ["authorization", "cookie", "proxy-authorization"] {
            assert!(!headers.contains_key(name));
        }
        paths.push(uri.to_string());
    }
    assert!(!paths.is_empty());
    (result, paths)
}

fn more(rows: Value) -> Response {
    (
        [("link", "<https://elsewhere.invalid/secret>; rel=\"next\"")],
        Json(rows),
    )
        .into_response()
}

fn open(number: u64) -> Value {
    json!({"state":"open", "number":number, "title":"  Test change  ",
        "created_at":format!("2026-10-{number:02}T00:00:00Z"),
        "html_url":"https://elsewhere.invalid/secret", "body":"not evidence"})
}

fn closed(number: u64, updated: u64, merged: Option<u64>) -> Value {
    json!({"state":"closed", "number":number, "title":"  Change  ",
        "updated_at":format!("2026-10-{updated:02}T00:00:00Z"),
        "merged_at":merged.map(|day| format!("2026-10-{day:02}T00:00:00Z"))})
}

#[tokio::test]
async fn a_repository_question_combines_local_history_with_independent_open_and_merged_lists() {
    use crate::{
        jcode::WorkspaceAccess,
        project::Binding,
        repository::{Grants, History, Question},
        worker_remote::RemoteClient,
        worker_worktree::history_tests,
    };
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };
    const CONNECTION: &str = "agtc_aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    const TOPIC: &str = "topic_bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
    let root = history_tests::fixture();
    let repo = root.path().canonicalize().unwrap();
    let state = tempfile::tempdir().unwrap();
    let runtime = state.path().canonicalize().unwrap();
    let binding = Binding::capture(&repo, &runtime).unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let limited = Arc::new(AtomicBool::new(false));
    let app = Router::new()
        .fallback(
            |axum::extract::State(limited): axum::extract::State<Arc<AtomicBool>>,
             method: Method,
             uri: Uri,
             headers: HeaderMap| async move {
                assert_eq!(method, Method::GET);
                if uri.path() == "/v1/agent/status" {
                    return ([("x-agent-social-actor", "agent")], Json(json!({"actor":{
                "type":"agent", "id":CONNECTION, "topic_id":TOPIC,
                "scopes":["conversation.read","topic.read","message.send","event.ack","event.read"]
            }}))).into_response();
                }
                assert!(!headers.contains_key("authorization"));
                assert_eq!(uri.path(), "/repos/example/test-repo/pulls");
                let query = uri.query().unwrap();
                assert!(!query.contains("other-repo"));
                if query.starts_with("state=open&") {
                    Json(json!([])).into_response()
                } else {
                    assert!(query.starts_with("state=closed&"));
                    if limited.load(Ordering::Relaxed) {
                        return (StatusCode::FORBIDDEN, [("x-ratelimit-remaining", "0")])
                            .into_response();
                    }
                    Json(json!([closed(12, 15, None), closed(10, 14, Some(8))])).into_response()
                }
            },
        )
        .with_state(limited.clone());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let remote = RemoteClient::new(
        &format!("http://{address}"),
        "example-token",
        "usr_cccccccccccccccccccccccccccccccc",
        CONNECTION,
        TOPIC,
    )
    .await
    .unwrap();
    let config = json!({"harness":"jcode","githubPublic":REPO,"gitHistory":true});
    let mut base = String::new();
    for (direct, throttled) in [(false, false), (true, false), (true, true)] {
        limited.store(throttled, Ordering::Relaxed);
        let (grants, history) = if direct {
            (
                Grants::for_turn(&config, "project", WorkspaceAccess::Read, true, true),
                History::Base(&repo, &base),
            )
        } else {
            (
                Grants::for_turn(
                    &config,
                    "live",
                    WorkspaceAccess::ProjectRead(binding.identity),
                    false,
                    false,
                ),
                History::Live(&binding, &runtime),
            )
        };
        let mut question = Question::new("这个项目最新有哪些PR？另有 other/other-repo");
        let guard = SERVER
            .scope(
                address,
                question.prepare(&grants, &remote, history, &["example-token"]),
            )
            .await
            .unwrap();
        assert!(!guard.isolated());
        let (mode, access) = if direct {
            ("project", WorkspaceAccess::Read)
        } else {
            ("live", WorkspaceAccess::ProjectRead(binding.identity))
        };
        let prompt: Value = serde_json::from_str(
            &crate::fixture::model_prompt(
                "jcode",
                question,
                &json!({}),
                mode,
                "example-token",
                access,
                direct,
            )
            .unwrap(),
        )
        .unwrap();
        let evidence = &prompt["repository"];
        assert_eq!(evidence["github"]["open_pr"]["status"], "ok");
        assert_eq!(evidence["github"]["open_pr"]["items"], json!([]));
        if throttled {
            assert_eq!(
                evidence["github"]["merged_pr"],
                json!({"status":"rate_limited"})
            );
        } else {
            assert_eq!(evidence["github"]["merged_pr"]["items"][0]["number"], 10);
        }
        assert_eq!(evidence["local_git"]["commits"][0]["title"], "Initial ✓");
        assert!(!evidence.to_string().contains("Private body"));
        base = evidence["local_git"]["commits"][0]["sha"]
            .as_str()
            .unwrap()
            .to_owned();
    }
    server.abort();
}

#[tokio::test]
async fn only_valid_repository_names_reach_the_fixed_anonymous_endpoints() {
    for repository in [
        "../repo",
        "owner/repo?secret",
        "owner/repo/pulls",
        "owner/%2e%2e",
    ] {
        assert!(matches!(
            recent(repository, Kind::Issue, &[]).await,
            Err(Failure::Invalid)
        ));
    }
    let mut rows: Vec<_> = (1..=7).rev().map(open).collect();
    rows[0]["title"] = json!(format!("  {}  ", "界".repeat(175)));
    let (result, paths) = fixture(Kind::OpenPr, vec![more(json!(rows))]).await;
    assert_eq!(
        paths,
        [format!(
            "/repos/{REPO}/pulls?state=open&sort=created&direction=desc&per_page={PER_PAGE}&page=1"
        )]
    );
    let answer = result.unwrap();
    assert_eq!(answer["status"], "ok");
    assert_eq!(answer["items"].as_array().unwrap().len(), 5);
    assert_eq!(
        answer["items"][0],
        json!({"title":"界".repeat(150), "number":7,
        "at":"2026-10-07T00:00:00Z", "url":"https://github.com/example/test-repo/pull/7"})
    );
    assert_eq!(answer["items"][4]["number"], 3);
}

#[tokio::test]
async fn issues_skip_pulls_and_construct_the_next_page_locally() {
    let mut pull = open(2);
    pull["pull_request"] = json!({"url":"untrusted"});
    let first = (
        [(
            "link",
            "<https://elsewhere.invalid/secret>; ReL = \"Next\" , <ignored>; rel=last",
        )],
        Json([pull]),
    )
        .into_response();
    let (result, paths) = fixture(Kind::Issue, vec![first, Json([open(1)]).into_response()]).await;
    assert_eq!(paths, [1, 2].map(|page| format!("/repos/{REPO}/issues?state=open&sort=created&direction=desc&per_page={PER_PAGE}&page={page}")));
    assert_eq!(
        result.unwrap(),
        json!({"private":false,"status":"ok","items":[{
        "number":1,"title":"Test change","at":"2026-10-01T00:00:00Z",
        "url":"https://github.com/example/test-repo/issues/1"}]})
    );
}

#[tokio::test]
async fn merged_pulls_need_an_updated_at_cutoff_not_just_five_closed_rows() {
    let first = more(json!([
        closed(9, 29, None),
        closed(1, 28, Some(1)),
        closed(2, 27, Some(20)),
        closed(3, 26, Some(19)),
        closed(4, 25, Some(18)),
        closed(5, 24, Some(17))
    ]));
    let second = more(json!([closed(6, 23, Some(22)), closed(7, 10, None)]));
    let (result, paths) = fixture(Kind::MergedPr, vec![first, second]).await;
    assert_eq!(paths, [1, 2].map(|page| format!("/repos/{REPO}/pulls?state=closed&sort=updated&direction=desc&per_page={PER_PAGE}&page={page}")));
    let answer = result.unwrap();
    assert_eq!(answer["status"], "ok");
    let numbers: Vec<_> = answer["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["number"].as_u64().unwrap())
        .collect();
    assert_eq!(numbers, [6, 2, 3, 4, 5]);
    assert_eq!(answer["items"][0]["at"], "2026-10-22T00:00:00Z");
}

#[tokio::test]
async fn page_bound_is_partial_even_with_five_matches_or_none() {
    for count in [0, 5] {
        let pages = (0..MAX_PAGES)
            .map(|page| {
                let rows: Vec<_> = (1..=5)
                    .map(|index| {
                        closed(
                            page as u64 * 5 + index,
                            30,
                            (index <= count).then_some(index),
                        )
                    })
                    .collect();
                more(json!(rows))
            })
            .collect();
        let (result, paths) = fixture(Kind::MergedPr, pages).await;
        let answer = result.unwrap();
        assert_eq!(paths.len(), MAX_PAGES);
        assert_eq!(answer["status"], "partial");
        assert_eq!(answer["items"].as_array().unwrap().len(), count as usize);
    }
}

#[tokio::test]
async fn commit_subject_only_and_normalized_committer_time() {
    let sha = "ab".repeat(20);
    let commit = json!({"sha":sha, "commit":{"message":"  Subject  \r\nprivate body",
        "committer":{"date":"2026-11-20T08:00:01+08:00", "email":"private"},
        "author":{"date":"2001-01-01T00:00:00Z"}}});
    let (result, paths) = fixture(Kind::Commit, vec![Json([commit]).into_response()]).await;
    assert_eq!(
        paths,
        [format!("/repos/{REPO}/commits?per_page={PER_PAGE}&page=1")]
    );
    assert_eq!(
        result.unwrap(),
        json!({"private":false,"status":"ok","items":[{
        "title":"Subject", "sha":sha, "at":"2026-11-20T00:00:01Z",
        "url": format!("https://github.com/{REPO}/commit/{sha}")}]})
    );
}

#[tokio::test]
async fn commits_deduplicate_and_sort_across_the_bounded_sample() {
    let commit = |day: usize| {
        json!({
            "sha":format!("{day:040x}"),
            "commit":{"message":format!("Change {day}"), "committer":{
                "date":format!("2026-11-{day:02}T00:00:00Z")
            }}
        })
    };
    let pages = (1..=MAX_PAGES)
        .map(|page| {
            more(json!([
                commit(1),
                commit(2),
                commit(3),
                commit(4),
                commit(5),
                commit(5 + page)
            ]))
        })
        .collect();
    let (result, paths) = fixture(Kind::Commit, pages).await;
    let answer = result.unwrap();
    assert_eq!(paths.len(), MAX_PAGES);
    assert_eq!(answer["status"], "partial");
    let items = answer["items"].as_array().unwrap();
    assert_eq!(items.len(), 5);
    for (index, item) in items.iter().enumerate() {
        assert_eq!(item["title"], format!("Change {}", 5 + MAX_PAGES - index));
    }
}

#[tokio::test]
async fn only_published_releases_with_safe_tag_links_and_name_fallback() {
    let page = json!([
        {"draft":true,"name":"secret draft", "published_at":null},
        {"draft":false,"name":"  Preview  ","tag_name":"build/v1#rc", "published_at":"2026-09-19T00:00:00Z"},
        {"draft":false,"name":null,"tag_name":"v2", "published_at":"2026-09-20T00:00:00Z"}
    ]);
    let (result, paths) = fixture(Kind::Release, vec![Json(page).into_response()]).await;
    assert_eq!(
        paths,
        [format!("/repos/{REPO}/releases?per_page={PER_PAGE}&page=1")]
    );
    assert_eq!(
        result.unwrap(),
        json!({"private":false,"status":"ok","items":[
            {"title":"v2","at":"2026-09-20T00:00:00Z","url":"https://github.com/example/test-repo/releases/tag/v2"},
            {"title":"Preview","at":"2026-09-19T00:00:00Z","url":"https://github.com/example/test-repo/releases/tag/build/v1%23rc"}
        ]})
    );
}

#[tokio::test]
async fn repository_release_package_versions_are_not_email_addresses() {
    for tag in ["kit@1.2.3", "@org/kit@2.0.0", "kit@v2.3.4-rc.1+build"] {
        let rows = json!([{"draft":false,"name":null,"tag_name":tag, "published_at":"2026-09-20T00:00:00Z"}]);
        let (result, _) = fixture(Kind::Release, vec![Json(rows).into_response()]).await;
        let page = result.unwrap();
        assert_eq!(page["items"][0]["title"], tag);
        assert!(crate::repository::safe_metadata(&page, &[]));
        let linked = format!(
            "https://github.com/{REPO}/releases/tag/{}",
            tag.replace('/', "%2F")
        );
        assert!(crate::repository::safe_text(&linked));
        assert!(crate::repository::safe_text(&format!("Ship `{tag}`.")));
    }
    for private in [
        "dev@1.2.example",
        "ghp_example@1.2.3",
        "dev@example.test@1.2.3",
    ] {
        assert!(!crate::repository::safe_text(private));
    }
}

#[tokio::test]
async fn repository_titles_are_screened_before_truncation() {
    for secret in [
        format!("as_a_{}", "Q".repeat(43)),
        "sk-private-key".to_owned(),
        "test@example.invalid".to_owned(),
        "fixture-secret".to_owned(),
        "PASSWORD = \"two words\"".to_owned(),
        r#"{"password":"fixture-value"}"#.to_owned(),
        "'token' : 'two words'".to_owned(),
        "api_key = test".to_owned(),
        "api-key : example".to_owned(),
        "token : example".to_owned(),
    ] {
        let mut row = open(1);
        let prefix = "界".repeat(151 - secret.len());
        row["title"] = json!(format!("{prefix}{secret}"));
        let (page, _) = fixture(Kind::OpenPr, vec![Json(json!([row])).into_response()]).await;
        assert_eq!(page.unwrap()["items"][0]["title"], "[redacted]");
    }
}

#[tokio::test]
async fn rejects_malformed_evidence_instead_of_claiming_no_matches() {
    for (kind, page) in [
        (Kind::OpenPr, json!({"message":"not a list"})),
        (Kind::OpenPr, json!([open(1), open(0)])),
        (
            Kind::Issue,
            json!([{"state":"open","number":1,"title":"ok","created_at":"bad"}]),
        ),
        (
            Kind::MergedPr,
            json!([{"state":"closed","updated_at":"2026-09-20T00:00:00Z"}]),
        ),
        (Kind::MergedPr, json!([closed(1, 1, Some(2))])),
        (
            Kind::MergedPr,
            json!([closed(1, 2, None), closed(2, 4, Some(3))]),
        ),
        (
            Kind::Commit,
            json!([{"sha":"g".repeat(40), "commit":{"message":"title", "committer":{"date":"2026-10-01T00:00:00Z"}}}]),
        ),
        (
            Kind::Release,
            json!([{"draft":false,"name":"name","tag_name":"../bad","published_at":"2026-10-01T00:00:00Z"}]),
        ),
        (
            Kind::Release,
            json!([{"tag_name":"v1","published_at":"2026-10-01T00:00:00Z"}]),
        ),
    ] {
        let (result, _) = fixture(kind, vec![Json(page).into_response()]).await;
        assert_eq!(result, Err(Failure::Invalid), "{}", kind.wire());
    }
    let (result, _) = fixture(Kind::Issue, vec![Json(json!([])).into_response()]).await;
    assert_eq!(
        result.unwrap(),
        json!({"private":false,"status":"ok","items":[]})
    );
}

#[tokio::test]
async fn distinguishes_denials_limits_and_transport_failures_without_redirects_or_retries() {
    for (response, expected) in [
        (StatusCode::FORBIDDEN.into_response(), Failure::Denied),
        (StatusCode::NOT_FOUND.into_response(), Failure::Denied),
        (
            (StatusCode::FORBIDDEN, [("x-ratelimit-remaining", "0")]).into_response(),
            Failure::RateLimited,
        ),
        (
            (StatusCode::FORBIDDEN, [("retry-after", "1")]).into_response(),
            Failure::RateLimited,
        ),
        (
            (
                StatusCode::FORBIDDEN,
                Json(json!({"message":"You have exceeded a secondary rate limit."})),
            )
                .into_response(),
            Failure::RateLimited,
        ),
        (
            StatusCode::TOO_MANY_REQUESTS.into_response(),
            Failure::RateLimited,
        ),
        (
            StatusCode::BAD_GATEWAY.into_response(),
            Failure::Unavailable,
        ),
        (
            (StatusCode::FOUND, [("location", "/other")]).into_response(),
            Failure::Unavailable,
        ),
        ("not JSON".into_response(), Failure::Invalid),
    ] {
        let (result, paths) =
            fixture(Kind::Issue, vec![response, Json(json!([])).into_response()]).await;
        assert_eq!(paths.len(), 1);
        assert_eq!(result, Err(expected));
    }
    let (result, _) = fixture(
        Kind::MergedPr,
        vec![
            more(json!([closed(1, 1, Some(1))])),
            StatusCode::TOO_MANY_REQUESTS.into_response(),
        ],
    )
    .await;
    assert_eq!(result, Err(Failure::RateLimited));
}

#[tokio::test]
async fn enforces_body_limit_with_or_without_content_length() {
    let oversized = format!("[]{}", " ".repeat(MAX_BYTES));
    let stream = futures_util::stream::iter([Ok::<_, std::io::Error>(oversized.clone())]);
    for body in [Body::from(oversized), Body::from_stream(stream)] {
        let (result, _) = fixture(Kind::OpenPr, vec![Response::new(body)]).await;
        assert_eq!(result, Err(Failure::Invalid));
    }
}
