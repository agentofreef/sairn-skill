use super::*;

#[test]
fn linked_outages_only_replace_an_unsent_reply_and_never_relax_a_revocation() {
    let request = digest("最近合并了什么？");
    let mut guard = ReadGuard {
        request: request.clone(),
        linked: vec![Kind::MergedPr],
    };
    let limited = RemoteError::Rejected(StatusCode::TOO_MANY_REQUESTS);
    for error in [RemoteError::Transport, limited, RemoteError::StaleGrant] {
        assert!(guard.fallback(error, false, true).is_none());
    }
    assert!(
        guard
            .fallback(RemoteError::StaleGrant, true, true)
            .is_none()
    );
    assert!(guard.isolated());
    assert!(
        guard
            .fallback(limited, true, true)
            .unwrap()
            .contains("限流")
    );
    assert!(!guard.isolated());
    assert_eq!(guard.request, request);
    assert!(guard.fallback(RemoteError::Transport, true, true).is_none());
}

#[test]
fn captures_requested_categories_without_matching_words_like_project() {
    for request in [
        "这个项目最新有哪些PR？",
        "Show PRs",
        "pull requests",
        "最近的合并请求",
    ] {
        assert_eq!(Question::new(request).kinds, [Kind::OpenPr, Kind::MergedPr]);
    }
    assert_eq!(Question::new("已合并的呢").kinds, [Kind::MergedPr]);
    assert_eq!(
        Question::new("issues、commits 和 releases").kinds,
        [Kind::Issue, Kind::Commit, Kind::Release]
    );
    assert_eq!(Question::new("git log").kinds, [Kind::Commit]);
    assert_eq!(Question::new("最近有哪些提交").kinds, [Kind::Commit]);
    for request in [
        "Project overview",
        "介绍项目",
        "review this expression",
        "hello",
    ] {
        assert!(Question::new(request).kinds.is_empty());
    }
}

#[test]
fn checked_pages_do_not_accept_other_resources_or_private_data() {
    let source = GitHub::Public("example/repo");
    let page = |item| json!({"private":false, "status":"ok", "items":[item]});
    let mut item = json!({"title":"v1.2", "url":"https://github.com/Example/Repo/releases/tag/v1.2", "at":"2026-12-20T12:00:00Z"});
    assert!(source.checked(Kind::Release, page(item.clone())).is_ok());
    for tag in [
        "../outside",
        "test?token=private",
        "test#fragment",
        "%2E%2E/escape",
        "",
    ] {
        item["url"] = json!(format!(
            "https://github.com/example/repo/releases/tag/{tag}"
        ));
        assert_eq!(
            source.checked(Kind::Release, page(item.clone())),
            Err(Failure::Invalid)
        );
    }
    let sha = "a".repeat(40);
    item["url"] = json!(format!("https://github.com/example/repo/commit/{sha}"));
    item["sha"] = json!(sha);
    assert!(source.checked(Kind::Commit, page(item.clone())).is_ok());
    assert_eq!(
        source.checked(Kind::Issue, page(item.clone())),
        Err(Failure::Invalid)
    );
    for sensitive in [
        "ghp_example",
        "github_pat_foo",
        "provider-key",
        "agent-key",
        "example@private.test",
        "set sk-test-key",
        "api_key:secret",
        "password:secret",
    ] {
        item["title"] = json!(sensitive);
        assert!(!safe_metadata(
            &page(item.clone()),
            &["provider-key", "agent-key"]
        ));
    }
    item["title"] = json!("Fix task-runner for @maintainers");
    assert!(safe_metadata(&page(item), &["provider-key", "agent-key"]));
}

#[test]
fn question_grants_never_come_from_text_or_unapproved_lanes() {
    use WorkspaceAccess::*;
    let public = json!({"harness":"jcode","githubPublic":"example/repo","gitHistory":true});
    let linked = json!({"harness":"jcode","githubLinked":"example/private","gitHistory":true});
    for direct in [false, true] {
        for access in [Read, Full] {
            let owner = Grants::for_turn(&public, "project", access, true, direct);
            assert!(owner.history);
            assert_eq!(owner.github, Some(GitHub::Public("example/repo")));
            assert_eq!(
                Grants::for_turn(&public, "project", access, false, direct),
                Grants::default()
            );
            assert_eq!(
                Grants::for_turn(&public, "standalone", access, true, direct),
                Grants::default()
            );
        }
        let live = ProjectRead((5, 8));
        assert!(Grants::for_turn(&public, "live", live, false, direct).history);
        assert!(
            Grants::for_turn(&public, "live", live, false, direct)
                .github
                .is_some()
        );
        assert!(
            Grants::for_turn(&linked, "live", live, false, direct)
                .github
                .is_none()
        );
        assert_eq!(
            Grants::for_turn(&linked, "live", live, true, direct).github,
            Some(GitHub::Linked("example/private", direct))
        );
        assert_eq!(
            Grants::for_turn(&linked, "live", None, true, direct),
            Grants::default()
        );
        assert_eq!(
            Grants::for_turn(
                &json!({"harness":"codex","gitHistory":true}),
                "project",
                Read,
                true,
                direct
            ),
            Grants::default()
        );
        assert_eq!(
            Grants::for_turn(&json!({"harness":"jcode"}), "project", Read, true, direct),
            Grants::default()
        );
    }
}

#[test]
fn a_merged_pr_does_not_disappear_when_open_is_empty() {
    let page = json!({"status":"ok", "private":false,"items":[{
        "number":17,"title":"Fix type checks","at":"2026-12-19T12:34:56Z",
        "url":"https://github.com/example/repo/pull/17"
    }]});
    let mut open = page.clone();
    open["items"] = json!([]);
    let source = GitHub::Public("example/repo");
    let open = source.checked(Kind::OpenPr, open).unwrap();
    let merged = source.checked(Kind::MergedPr, page.clone()).unwrap();
    assert_eq!(open["items"], json!([]));
    assert_eq!(merged["items"][0]["number"], 17);
    let mut private = page.clone();
    private["private"] = json!(true);
    assert_eq!(
        source.checked(Kind::MergedPr, private.clone()),
        Err(Failure::Denied)
    );
    assert_eq!(
        GitHub::Linked("example/repo", false).checked(Kind::MergedPr, private.clone()),
        Err(Failure::Denied)
    );
    assert!(
        GitHub::Linked("example/repo", true)
            .checked(Kind::MergedPr, private)
            .is_ok()
    );
    for (field, replacement) in [
        ("url", json!("https://github.com/other/repo/pull/17")),
        ("number", json!(12)),
        ("title", json!("")),
        ("title", json!("   ")),
        ("at", json!("tomorrow")),
        ("body", json!("private")),
    ] {
        let mut invalid = page.clone();
        invalid["items"][0][field] = replacement;
        assert_eq!(
            source.checked(Kind::MergedPr, invalid),
            Err(Failure::Invalid)
        );
    }
    assert_eq!(
        source.checked(Kind::OpenPr, json!({"status":"ok","items":[]})),
        Err(Failure::Invalid)
    );
    let mut partial = page;
    partial["status"] = json!("partial");
    partial["items"] = json!([]);
    assert_eq!(
        source.checked(Kind::MergedPr, partial).unwrap()["status"],
        "partial"
    );
}
