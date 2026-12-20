//! GitHub CLI integration (remotes, PR pages).

use super::command::{ensure_command_success, run_git};
use anyhow::{Context as _, Result};
use host::{CommandOutput, CommandSpec, Host, LocalHost};
use std::path::Path;

// ── GitHub integration (M8: via `gh` CLI, run on the same host as git = same flow for remote repos) ──

/// Run `gh` in `dir` (via the host, like git).
fn run_gh<I, S>(host: &dyn Host, dir: &Path, args: I) -> Result<CommandOutput>
where
    I: IntoIterator<Item = S>,
    S: Into<String>,
{
    host.run_command(&CommandSpec::new("gh", dir).args(args))
}

/// Return `owner/repo` if the origin remote is GitHub (used to decide whether to show the PR button). `None` otherwise.
pub fn github_slug(dir: &Path) -> Option<String> {
    github_slug_on(&LocalHost, dir)
}

pub fn github_slug_on(host: &dyn Host, dir: &Path) -> Option<String> {
    let output = run_git(host, dir, ["remote", "get-url", "origin"]).ok()?;
    if !output.success() {
        return None;
    }
    parse_github_slug(String::from_utf8_lossy(&output.stdout).trim())
}

/// Extract `owner/repo` from a GitHub remote URL. Accepts **github.com and GitHub Enterprise Server**
/// hosts — any host whose name contains "github" (e.g. `github.acme.com`) or a `ghe.` domain segment
/// (e.g. `ghe.acme.com`) — in https, http, ssh, git and scp (`git@host:owner/repo.git`) forms. Other
/// forges (GitLab, Bitbucket, ...) return None — the PR actions shell out to `gh`, which only speaks
/// GitHub. Pure function for tests.
fn parse_github_slug(url: &str) -> Option<String> {
    let stripped = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))
        .or_else(|| url.strip_prefix("ssh://"))
        .or_else(|| url.strip_prefix("git://"));
    let had_scheme = stripped.is_some();
    let rest = stripped.unwrap_or(url);
    // Separator: the scp form has `user@host:owner/repo` (colon before any slash); a URL's colon is
    // only ever a port, so there the slash always separates (the port is stripped from the host below).
    let (host, path) = match rest.split_once(':') {
        Some((before, after)) if !had_scheme && !before.contains('/') => (before, after),
        _ => rest.split_once('/')?,
    };
    let host = host.rsplit('@').next().unwrap_or(host); // strip a `git@` / `ssh://git@` user
    let host = host.split(':').next().unwrap_or(host); // strip a `:port`
    let host = host.to_ascii_lowercase();
    // github.com / github.acme.com / git.ghe.acme.com — but not a host that merely embeds "ghe" ("meghen.com").
    if !host.contains("github") && !host.contains("ghe.") {
        return None;
    }
    let slug = path.trim_end_matches('/').trim_end_matches(".git");
    let mut parts = slug.split('/');
    let owner = parts.next().filter(|part| !part.is_empty())?;
    let repo = parts.next().filter(|part| !part.is_empty())?;
    // Accept exactly two segments for owner/repo (reject extras).
    parts.next().is_none().then(|| format!("{owner}/{repo}"))
}

/// Open the PR creation page in a browser for the current branch (`gh pr create --web`).
/// Review and create in the browser = safe side (no in-app input needed).
pub fn create_pr(dir: &Path) -> Result<()> {
    create_pr_on(&LocalHost, dir)
}

pub fn create_pr_on(host: &dyn Host, dir: &Path) -> Result<()> {
    let output = run_gh(host, dir, ["pr", "create", "--web"])
        .context("gh pr create failed (is gh installed?)")?;
    ensure_command_success(&output, "PR creation failed")
}

/// Open the current branch's PR in a browser (or the repo's top page if none).
pub fn open_pr_web(dir: &Path) -> Result<()> {
    open_pr_web_on(&LocalHost, dir)
}

pub fn open_pr_web_on(host: &dyn Host, dir: &Path) -> Result<()> {
    // First the current branch's PR; if none, the repo top page.
    if run_gh(host, dir, ["pr", "view", "--web"])
        .map(|output| output.success())
        .unwrap_or(false)
    {
        return Ok(());
    }
    let output = run_gh(host, dir, ["repo", "view", "--web"])
        .context("gh repo view failed (is gh installed?)")?;
    ensure_command_success(&output, "can't open the repository")
}

#[cfg(test)]
mod tests;
