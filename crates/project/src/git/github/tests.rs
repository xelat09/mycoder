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
