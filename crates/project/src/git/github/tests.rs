use super::*;

#[test]
fn parse_github_slug_handles_https_and_ssh() {
    assert_eq!(
        parse_github_slug("https://github.com/owner/repo.git").as_deref(),
        Some("owner/repo")
    );
    assert_eq!(
        parse_github_slug("git@github.com:iKora128/mycoder.git").as_deref(),
        Some("iKora128/mycoder")
    );
    assert_eq!(
        parse_github_slug("https://github.com/owner/repo").as_deref(),
        Some("owner/repo")
    );
    assert_eq!(
        parse_github_slug("ssh://git@github.com/owner/repo.git").as_deref(),
        Some("owner/repo")
    );
    // Non-GitHub hosts or wrong segment counts → None
    assert_eq!(parse_github_slug("https://gitlab.com/owner/repo.git"), None);
    assert_eq!(
        parse_github_slug("git@github.com:owner/repo/extra.git"),
        None
    );
    assert_eq!(parse_github_slug("git@github.com:owner"), None);
}

/// GitHub Enterprise Server hosts (any host name containing "github") are detected too, so the
/// PR buttons appear for `github.acme.com` remotes. `gh` itself resolves the host from the remote.
#[test]
fn parse_github_slug_accepts_enterprise_hosts() {
    assert_eq!(
        parse_github_slug("https://github.acme.com/owner/repo.git").as_deref(),
        Some("owner/repo")
    );
    assert_eq!(
        parse_github_slug("git@ghe.acme.com:owner/repo.git").as_deref(),
        Some("owner/repo")
    );
    assert_eq!(
        parse_github_slug("ssh://git@GitHub.Acme.com/owner/repo.git").as_deref(),
        Some("owner/repo")
    );
    // A port in an https URL must not swallow the path (colon before slash rule).
    assert_eq!(
        parse_github_slug("https://github.acme.com:8443/owner/repo.git").as_deref(),
        Some("owner/repo")
    );
    // Other forges stay rejected even with a user / port present.
    assert_eq!(
        parse_github_slug("git@gitlab.acme.com:owner/repo.git"),
        None
    );
    assert_eq!(
        parse_github_slug("https://bitbucket.acme.com:8443/owner/repo.git"),
        None
    );
}

// ── Pull-request review queue ──

#[test]
fn pr_list_args_select_each_filter() {
    let review = pr_list_args(PrFilter::ReviewRequested);
    assert!(review
        .windows(2)
        .any(|pair| pair == ["--search", "review-requested:@me"]));
    let assigned = pr_list_args(PrFilter::Assigned);
    assert!(assigned
        .windows(2)
        .any(|pair| pair == ["--assignee", "@me"]));
    let authored = pr_list_args(PrFilter::Authored);
    assert!(authored.windows(2).any(|pair| pair == ["--author", "@me"]));
    // The JSON field list and limit are always there.
    for args in [review, assigned, authored] {
        assert!(args.contains(&"--json".to_string()));
        assert!(args.contains(&"--limit".to_string()));
    }
}

#[test]
fn parse_pr_list_reads_fields_and_classifies_checks() {
    let json = r#"[
      {
        "number": 7, "title": "Fix login", "author": {"login": "ada"},
        "headRefName": "fix-login", "baseRefName": "main", "isDraft": true,
        "reviewDecision": "REVIEW_REQUIRED",
        "statusCheckRollup": [{"conclusion": "SUCCESS"}, {"state": "PENDING"}],
        "url": "https://github.com/o/r/pull/7"
      },
      {
        "number": 8, "title": "Bump deps", "author": {"login": "bob"},
        "headRefName": "deps", "baseRefName": "main", "isDraft": false,
        "reviewDecision": "", "statusCheckRollup": [{"conclusion": "FAILURE"}],
        "url": "https://github.com/o/r/pull/8"
      },
      {
        "number": 9, "title": "Docs", "author": {"login": "cy"},
        "headRefName": "docs", "baseRefName": "main", "isDraft": false,
        "reviewDecision": "APPROVED", "statusCheckRollup": [],
        "url": "https://github.com/o/r/pull/9"
      }
    ]"#;
    let prs = parse_pr_list(json).expect("valid gh JSON");
    assert_eq!(prs.len(), 3);
    assert_eq!(prs[0].number, 7);
    assert_eq!(prs[0].author, "ada");
    assert!(prs[0].draft);
    assert_eq!(prs[0].checks, CheckRollup::Pending);
    assert_eq!(prs[1].checks, CheckRollup::Failing);
    assert_eq!(prs[2].checks, CheckRollup::None);
    assert_eq!(prs[2].review_decision, "APPROVED");
    assert!(prs[0].summary().contains("#7 Fix login"));
    assert!(prs[0].summary().contains("[draft]"));
}

#[test]
fn parse_pr_list_rejects_invalid_json() {
    assert!(parse_pr_list("not json").is_err());
}
