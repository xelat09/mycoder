//! GitHub CLI integration (remotes, pull requests).

use super::command::{ensure_command_success, run_git};
use anyhow::{Context as _, Result};
use host::{CommandOutput, CommandSpec, Host, LocalHost};
use serde::Deserialize;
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

// ── Pull-request review queue (P6 D1) ──

/// Which pull requests the review queue asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PrFilter {
    /// Pull requests asking for my review.
    ReviewRequested,
    /// Pull requests assigned to me.
    Assigned,
    /// Pull requests I opened.
    Authored,
}

impl PrFilter {
    /// The `gh pr list` selector for this filter.
    pub fn gh_args(self) -> [&'static str; 2] {
        match self {
            Self::ReviewRequested => ["--search", "review-requested:@me"],
            Self::Assigned => ["--assignee", "@me"],
            Self::Authored => ["--author", "@me"],
        }
    }
}

/// Aggregate state of a pull request's checks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CheckRollup {
    /// No checks reported.
    None,
    Pending,
    Passing,
    Failing,
}

/// One open pull request, as shown in the review queue.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PullRequest {
    pub number: u64,
    pub title: String,
    pub author: String,
    pub head: String,
    pub base: String,
    pub draft: bool,
    /// `APPROVED` / `CHANGES_REQUESTED` / `REVIEW_REQUIRED`, or empty.
    pub review_decision: String,
    pub checks: CheckRollup,
    pub url: String,
}

impl PullRequest {
    /// One-line metadata for the review prompt.
    pub fn summary(&self) -> String {
        let mut summary = format!(
            "#{} {} ({} → {})",
            self.number, self.title, self.head, self.base
        );
        if self.draft {
            summary.push_str(" [draft]");
        }
        if !self.review_decision.is_empty() {
            summary.push_str(&format!(" [{}]", self.review_decision.to_ascii_lowercase()));
        }
        summary
    }
}

/// `gh pr list` arguments for `filter`.
pub fn pr_list_args(filter: PrFilter) -> Vec<String> {
    let mut args: Vec<String> = [
        "pr",
        "list",
        "--json",
        "number,title,author,headRefName,baseRefName,isDraft,reviewDecision,statusCheckRollup,url",
        "--limit",
        "30",
    ]
    .iter()
    .map(|arg| arg.to_string())
    .collect();
    args.extend(filter.gh_args().iter().map(|arg| arg.to_string()));
    args
}

/// One `statusCheckRollup` entry: a check run (`conclusion`) or a commit status (`state`).
#[derive(Debug, Deserialize)]
struct GhCheck {
    conclusion: Option<String>,
    state: Option<String>,
}

/// One row of `gh pr list --json …` (only the fields [`pr_list_args`] asks for).
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct GhPullRequest {
    number: u64,
    #[serde(default)]
    title: String,
    author: Option<GhAuthor>,
    #[serde(default)]
    head_ref_name: String,
    #[serde(default)]
    base_ref_name: String,
    #[serde(default)]
    is_draft: bool,
    review_decision: Option<String>,
    status_check_rollup: Option<Vec<GhCheck>>,
    #[serde(default)]
    url: String,
}

#[derive(Debug, Deserialize)]
struct GhAuthor {
    #[serde(default)]
    login: String,
}

/// Classify `gh`'s `statusCheckRollup` entries.
fn check_rollup(checks: Option<&[GhCheck]>) -> CheckRollup {
    let Some(checks) = checks.filter(|checks| !checks.is_empty()) else {
        return CheckRollup::None;
    };
    let mut pending = false;
    for check in checks {
        let state = check
            .conclusion
            .as_deref()
            .or(check.state.as_deref())
            .unwrap_or("");
        match state {
            "SUCCESS" | "NEUTRAL" | "SKIPPED" => {}
            "FAILURE" | "ERROR" | "CANCELLED" | "TIMED_OUT" | "ACTION_REQUIRED"
            | "STARTUP_FAILURE" => {
                return CheckRollup::Failing;
            }
            // PENDING, QUEUED, IN_PROGRESS, EXPECTED or anything unknown: not settled yet.
            _ => pending = true,
        }
    }
    if pending {
        CheckRollup::Pending
    } else {
        CheckRollup::Passing
    }
}

/// Parse `gh pr list --json …` output.
pub fn parse_pr_list(json: &str) -> Result<Vec<PullRequest>> {
    let rows: Vec<GhPullRequest> =
        serde_json::from_str(json).context("gh pr list returned invalid JSON")?;
    Ok(rows
        .into_iter()
        .map(|row| PullRequest {
            number: row.number,
            title: row.title,
            author: row.author.map(|author| author.login).unwrap_or_default(),
            head: row.head_ref_name,
            base: row.base_ref_name,
            draft: row.is_draft,
            review_decision: row.review_decision.unwrap_or_default(),
            checks: check_rollup(row.status_check_rollup.as_deref()),
            url: row.url,
        })
        .collect())
}

/// List open pull requests for `filter`.
pub fn list_prs(dir: &Path, filter: PrFilter) -> Result<Vec<PullRequest>> {
    list_prs_on(&LocalHost, dir, filter)
}

pub fn list_prs_on(host: &dyn Host, dir: &Path, filter: PrFilter) -> Result<Vec<PullRequest>> {
    let output =
        run_gh(host, dir, pr_list_args(filter)).context("gh pr list failed (is gh installed?)")?;
    ensure_command_success(&output, "could not list pull requests")?;
    parse_pr_list(&String::from_utf8_lossy(&output.stdout))
}

#[cfg(test)]
mod tests;
