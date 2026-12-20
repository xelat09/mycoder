//! Write operations: staging, commits, sync, branches, worktrees, stashes and
//! in-progress operations.
//!
//! All of them go through [`command`] so hardening / hook policy stays in one
//! place, and all report Git's own stderr on failure.

use crate::command::{self, run, run_network, run_user_action, GitTrigger};
use anyhow::{Context as _, Result};
use host::Host;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

fn finish_with(
    host: &dyn Host,
    root: &Path,
    parts: Vec<String>,
    trigger: GitTrigger,
) -> Result<()> {
    let refs: Vec<&str> = parts.iter().map(String::as_str).collect();
    let output = match trigger {
        GitTrigger::Automatic => run(host, root, &refs)?,
        GitTrigger::UserAction => run_user_action(host, root, &refs)?,
    };
    command::ensure_success(&output, "git command failed")
}

fn finish(host: &dyn Host, root: &Path, parts: Vec<String>, user_action: bool) -> Result<()> {
    let trigger = if user_action {
        GitTrigger::UserAction
    } else {
        GitTrigger::Automatic
    };
    finish_with(host, root, parts, trigger)
}

fn finish_network(host: &dyn Host, root: &Path, parts: Vec<String>) -> Result<()> {
    let refs: Vec<&str> = parts.iter().map(String::as_str).collect();
    let output = run_network(host, root, &refs)?;
    command::ensure_success(&output, "git command failed")
}

fn with_paths(mut parts: Vec<String>, paths: &[PathBuf]) -> Vec<String> {
    parts.push("--".to_string());
    parts.extend(paths.iter().map(|path| path.to_string_lossy().into_owned()));
    parts
}

// ── index ──

pub fn stage(host: &dyn Host, root: &Path, paths: &[PathBuf]) -> Result<()> {
    finish(host, root, with_paths(vec!["add".into()], paths), false)
}

pub fn stage_all(host: &dyn Host, root: &Path) -> Result<()> {
    finish(host, root, vec!["add".into(), "-A".into()], false)
}

pub fn unstage(host: &dyn Host, root: &Path, paths: &[PathBuf]) -> Result<()> {
    finish(
        host,
        root,
        with_paths(vec!["restore".into(), "--staged".into()], paths),
        false,
    )
}

pub fn unstage_all(host: &dyn Host, root: &Path) -> Result<()> {
    finish(
        host,
        root,
        vec!["restore".into(), "--staged".into(), ".".into()],
        false,
    )
}

/// Throw away worktree changes. Untracked files are removed with `git clean`
/// (the `Host` boundary has no delete operation).
pub fn discard(host: &dyn Host, root: &Path, path: &Path, untracked: bool) -> Result<()> {
    if untracked {
        finish(
            host,
            root,
            with_paths(
                vec!["clean".into(), "-f".into(), "-d".into()],
                &[path.to_path_buf()],
            ),
            false,
        )
    } else {
        finish(
            host,
            root,
            with_paths(vec!["restore".into()], &[path.to_path_buf()]),
            false,
        )
    }
}

/// Apply a patch (hunk / partial staging) to the index only.
pub fn apply_to_index(host: &dyn Host, root: &Path, patch: &[u8]) -> Result<()> {
    apply_patch_to_index(host, root, patch, false)
}

/// Reverse-apply a patch to the index (unstage a hunk that is already staged).
pub fn apply_to_index_reverse(host: &dyn Host, root: &Path, patch: &[u8]) -> Result<()> {
    apply_patch_to_index(host, root, patch, true)
}

fn apply_patch_to_index(host: &dyn Host, root: &Path, patch: &[u8], reverse: bool) -> Result<()> {
    // `git apply --cached` needs stdin, which the Host command API does not carry.
    // Write the patch to a temp file under the repo's git dir and apply it from there.
    let git_dir = crate::stamp::git_dir(host, root).unwrap_or_else(|| root.to_path_buf());
    let path = git_dir.join(format!("mycoder-hunk-{}.patch", std::process::id()));
    host.write_file(&path, patch, host::WriteCondition::Any)?;
    let mut parts = vec!["apply".to_string(), "--cached".to_string()];
    if reverse {
        parts.push("--reverse".to_string());
    }
    parts.push(path.to_string_lossy().into_owned());
    let result = finish(host, root, parts, false);
    let _ = host.run_command(
        &host::CommandSpec::new("rm", root).args(["-f", path.to_string_lossy().as_ref()]),
    );
    result
}

// ── commits ──

pub fn commit(host: &dyn Host, root: &Path, message: &str, amend: bool) -> Result<()> {
    let mut parts = vec!["commit".to_string()];
    if amend {
        parts.push("--amend".to_string());
    }
    parts.extend(["-m".to_string(), message.to_string()]);
    finish(host, root, parts, true)
}

// ── sync ──

pub fn fetch(host: &dyn Host, root: &Path) -> Result<()> {
    finish_network(host, root, vec!["fetch".into()])
}

pub fn pull(host: &dyn Host, root: &Path) -> Result<()> {
    finish_network(host, root, vec!["pull".into()])
}

/// How `git pull` integrates upstream commits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PullStrategy {
    FastForwardOnly,
    Merge,
    Rebase,
}

impl PullStrategy {
    pub fn parse(value: &str) -> Self {
        match value {
            "ff" | "ff-only" => Self::FastForwardOnly,
            "rebase" => Self::Rebase,
            _ => Self::Merge,
        }
    }
}

pub fn pull_with(host: &dyn Host, root: &Path, strategy: PullStrategy) -> Result<()> {
    let mut parts = vec!["pull".to_string()];
    match strategy {
        PullStrategy::FastForwardOnly => parts.push("--ff-only".into()),
        PullStrategy::Merge => parts.push("--no-rebase".into()),
        PullStrategy::Rebase => {
            parts.extend(["--rebase".to_string(), "--autostash".to_string()]);
        }
    }
    finish_network(host, root, parts)
}

pub fn push(host: &dyn Host, root: &Path) -> Result<()> {
    finish_network(host, root, vec!["push".into()])
}

/// Safe force push: refuses when the remote moved since the last fetch.
pub fn push_force_with_lease(host: &dyn Host, root: &Path) -> Result<()> {
    finish_network(host, root, vec!["push".into(), "--force-with-lease".into()])
}

/// Streaming variants: the caller can read Git's progress from `live` while
/// the command runs (fetch / pull / push are the slow network ones).
fn finish_live(
    host: &dyn Host,
    root: &Path,
    parts: Vec<String>,
    cancel: &AtomicBool,
    live: &host::LiveOutput,
) -> Result<()> {
    let refs: Vec<&str> = parts.iter().map(String::as_str).collect();
    let output = crate::command::run_streaming(host, root, &refs, cancel, live)?;
    anyhow::ensure!(!output.cancelled, "git {} was cancelled", refs.join(" "));
    anyhow::ensure!(
        output.status_code == Some(0),
        "git {} failed",
        refs.join(" ")
    );
    Ok(())
}

pub fn fetch_live(
    host: &dyn Host,
    root: &Path,
    cancel: &AtomicBool,
    live: &host::LiveOutput,
) -> Result<()> {
    finish_live(host, root, vec!["fetch".into()], cancel, live)
}

pub fn pull_live(
    host: &dyn Host,
    root: &Path,
    strategy: Option<PullStrategy>,
    cancel: &AtomicBool,
    live: &host::LiveOutput,
) -> Result<()> {
    let mut parts = vec!["pull".to_string()];
    match strategy {
        Some(PullStrategy::FastForwardOnly) => parts.push("--ff-only".into()),
        Some(PullStrategy::Merge) => parts.push("--no-rebase".into()),
        Some(PullStrategy::Rebase) => {
            parts.extend(["--rebase".to_string(), "--autostash".to_string()]);
        }
        None => {}
    }
    finish_live(host, root, parts, cancel, live)
}

pub fn push_live(
    host: &dyn Host,
    root: &Path,
    force_with_lease: bool,
    cancel: &AtomicBool,
    live: &host::LiveOutput,
) -> Result<()> {
    let mut parts = vec!["push".to_string()];
    if force_with_lease {
        parts.push("--force-with-lease".into());
    }
    finish_live(host, root, parts, cancel, live)
}

/// Push the current branch's upstream ref up to `oid` (fast-forward only: Git
/// rejects it when the remote moved past the commit).
pub fn push_up_to(host: &dyn Host, root: &Path, oid: &str) -> Result<()> {
    anyhow::ensure!(
        (7..=64).contains(&oid.len()) && oid.chars().all(|ch| ch.is_ascii_hexdigit()),
        "invalid commit id"
    );
    let upstream = run(host, root, &["rev-parse", "--symbolic-full-name", "@{u}"])?;
    anyhow::ensure!(upstream.success(), "this branch has no upstream");
    let upstream = String::from_utf8_lossy(&upstream.stdout).trim().to_string();
    let rest = upstream
        .strip_prefix("refs/remotes/")
        .ok_or_else(|| anyhow::anyhow!("unexpected upstream: {upstream}"))?;
    let (remote, branch) = rest
        .split_once('/')
        .ok_or_else(|| anyhow::anyhow!("unexpected upstream: {upstream}"))?;
    finish_network(
        host,
        root,
        vec![
            "push".into(),
            remote.to_string(),
            format!("{oid}:refs/heads/{branch}"),
        ],
    )
}

pub fn push_set_upstream(host: &dyn Host, root: &Path) -> Result<()> {
    finish_network(
        host,
        root,
        vec!["push".into(), "-u".into(), "origin".into(), "HEAD".into()],
    )
}

/// Switch branches without running repository hooks (background / automatic work).
pub fn switch_branch_automatic(host: &dyn Host, root: &Path, name: &str) -> Result<()> {
    finish_with(
        host,
        root,
        vec!["switch".into(), name.to_string()],
        GitTrigger::Automatic,
    )
}

/// Create a branch and switch to it without running repository hooks.
pub fn create_and_switch_branch_automatic(host: &dyn Host, root: &Path, name: &str) -> Result<()> {
    finish_with(
        host,
        root,
        vec!["switch".into(), "-c".into(), name.to_string()],
        GitTrigger::Automatic,
    )
}

/// Pull fast-forward only without running repository hooks.
pub fn pull_ff_only_automatic(host: &dyn Host, root: &Path) -> Result<()> {
    finish_with(
        host,
        root,
        vec!["pull".into(), "--ff-only".into()],
        GitTrigger::Automatic,
    )
}

/// Push the current branch; when it has no upstream, retry with `origin <branch>`.
pub fn push_or_set_upstream(host: &dyn Host, root: &Path) -> Result<()> {
    let output = run_user_action(host, root, &["push"])?;
    if output.success() {
        return Ok(());
    }
    let stderr = String::from_utf8_lossy(&output.stderr);
    if stderr.contains("has no upstream") || stderr.contains("--set-upstream") {
        let head = run(host, root, &["rev-parse", "--abbrev-ref", "HEAD"])?;
        let branch = String::from_utf8_lossy(&head.stdout).trim().to_string();
        anyhow::ensure!(
            head.success() && !branch.is_empty() && branch != "HEAD",
            "push: can't get the current branch (detached HEAD?)"
        );
        return finish_with(
            host,
            root,
            vec![
                "push".into(),
                "--set-upstream".into(),
                "origin".into(),
                branch,
            ],
            GitTrigger::UserAction,
        );
    }
    command::ensure_success(&output, "push failed")
}

// ── branches ──

pub fn create_branch(host: &dyn Host, root: &Path, name: &str) -> Result<()> {
    finish(host, root, vec!["branch".into(), name.to_string()], false)
}

pub fn switch_branch(host: &dyn Host, root: &Path, name: &str) -> Result<()> {
    finish(host, root, vec!["switch".into(), name.to_string()], true)
}

/// Create a branch and check it out in one step (`git switch -c`).
pub fn create_and_switch_branch(host: &dyn Host, root: &Path, name: &str) -> Result<()> {
    finish(
        host,
        root,
        vec!["switch".into(), "-c".into(), name.to_string()],
        true,
    )
}

pub fn delete_branch(host: &dyn Host, root: &Path, name: &str, force: bool) -> Result<()> {
    finish(
        host,
        root,
        vec![
            "branch".into(),
            if force { "-D" } else { "-d" }.into(),
            name.to_string(),
        ],
        false,
    )
}

/// Check out a tag's commit (detached HEAD).
pub fn checkout_tag(host: &dyn Host, root: &Path, tag: &str) -> Result<()> {
    finish(
        host,
        root,
        vec!["switch".into(), "--detach".into(), tag.to_string()],
        true,
    )
}

pub fn delete_tag(host: &dyn Host, root: &Path, tag: &str) -> Result<()> {
    finish(
        host,
        root,
        vec!["tag".into(), "-d".into(), tag.to_string()],
        false,
    )
}

/// Lightweight tag at a commit.
pub fn create_tag(host: &dyn Host, root: &Path, name: &str, oid: &str) -> Result<()> {
    anyhow::ensure!(
        !name.is_empty() && !name.starts_with('-') && !name.chars().any(char::is_whitespace),
        "invalid tag name"
    );
    anyhow::ensure!(
        (7..=64).contains(&oid.len()) && oid.chars().all(|ch| ch.is_ascii_hexdigit()),
        "invalid commit id"
    );
    finish(
        host,
        root,
        vec!["tag".into(), name.to_string(), oid.to_string()],
        false,
    )
}

/// Push one tag to the upstream remote (or `origin`).
pub fn push_tag(host: &dyn Host, root: &Path, tag: &str) -> Result<()> {
    anyhow::ensure!(!tag.is_empty() && !tag.starts_with('-'), "invalid tag name");
    let remote = upstream_remote(host, root).unwrap_or_else(|| "origin".to_string());
    finish_network(host, root, vec!["push".into(), remote, tag.to_string()])
}

/// Remote of the current branch's upstream, when there is one.
fn upstream_remote(host: &dyn Host, root: &Path) -> Option<String> {
    let output = run(host, root, &["rev-parse", "--symbolic-full-name", "@{u}"]).ok()?;
    if !output.success() {
        return None;
    }
    let upstream = String::from_utf8_lossy(&output.stdout).trim().to_string();
    let rest = upstream.strip_prefix("refs/remotes/")?;
    rest.split('/').next().map(str::to_string)
}

/// Resolve a conflicted file by taking one side (`git checkout --ours|--theirs`).
/// The caller stages the file afterwards.
pub fn checkout_side(host: &dyn Host, root: &Path, path: &Path, ours: bool) -> Result<()> {
    finish(
        host,
        root,
        vec![
            "checkout".into(),
            if ours { "--ours" } else { "--theirs" }.into(),
            "--".into(),
            path.to_string_lossy().into_owned(),
        ],
        false,
    )
}

pub fn merge(host: &dyn Host, root: &Path, name: &str) -> Result<()> {
    finish(host, root, vec!["merge".into(), name.to_string()], true)
}

pub fn rebase(host: &dyn Host, root: &Path, onto: &str) -> Result<()> {
    finish(
        host,
        root,
        vec!["rebase".into(), "--autostash".into(), onto.to_string()],
        true,
    )
}

/// Interactive rebase driven by a todo list `(action, oid)` in oldest-first
/// order. The todo is written to the git dir and fed to Git through a
/// `sequence.editor` that copies it over the generated one; `GIT_EDITOR=true`
/// (set by the command layer) accepts the default combined messages.
pub fn interactive_rebase(
    host: &dyn Host,
    root: &Path,
    upstream: &str,
    todo: &[(String, String)],
) -> Result<()> {
    anyhow::ensure!(
        !upstream.is_empty() && !upstream.starts_with('-'),
        "invalid upstream"
    );
    let git_dir = crate::stamp::git_dir(host, root).context("not a git repository")?;
    let mut text = String::new();
    for (action, oid) in todo {
        anyhow::ensure!(
            ["pick", "squash", "fixup", "drop"].contains(&action.as_str()),
            "unknown rebase action: {action}"
        );
        anyhow::ensure!(
            (7..=64).contains(&oid.len()) && oid.chars().all(|ch| ch.is_ascii_hexdigit()),
            "invalid commit id"
        );
        text.push_str(action);
        text.push(' ');
        text.push_str(oid);
        text.push('\n');
    }
    let path = git_dir.join("mycoder-rebase-todo");
    host.write_file(&path, text.as_bytes(), host::WriteCondition::Any)?;
    let sequence = format!("sequence.editor=cp {}", path.display());
    finish(
        host,
        root,
        vec![
            "-c".into(),
            sequence,
            "rebase".into(),
            "-i".into(),
            upstream.to_string(),
        ],
        true,
    )
}

pub fn cherry_pick(host: &dyn Host, root: &Path, oid: &str) -> Result<()> {
    finish(
        host,
        root,
        vec!["cherry-pick".into(), oid.to_string()],
        true,
    )
}

/// Revert one commit without opening the editor (`--no-edit`).
pub fn revert(host: &dyn Host, root: &Path, oid: &str) -> Result<()> {
    finish(
        host,
        root,
        vec!["revert".into(), "--no-edit".into(), oid.to_string()],
        true,
    )
}

/// Where HEAD (and the index / worktree) move on reset.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResetMode {
    Soft,
    Mixed,
    Hard,
}

impl ResetMode {
    pub fn flag(self) -> &'static str {
        match self {
            Self::Soft => "--soft",
            Self::Mixed => "--mixed",
            Self::Hard => "--hard",
        }
    }

    pub fn parse(value: &str) -> Self {
        match value {
            "soft" => Self::Soft,
            "hard" => Self::Hard,
            _ => Self::Mixed,
        }
    }
}

pub fn reset(host: &dyn Host, root: &Path, oid: &str, mode: ResetMode) -> Result<()> {
    anyhow::ensure!(!oid.is_empty() && !oid.starts_with('-'), "invalid revision");
    finish(
        host,
        root,
        vec!["reset".into(), mode.flag().into(), oid.to_string()],
        true,
    )
}

/// Abort whichever operation is in progress (merge / rebase / cherry-pick / revert).
pub fn abort_operation(host: &dyn Host, root: &Path, operation: &str) -> Result<()> {
    finish(
        host,
        root,
        vec![operation.to_string(), "--abort".to_string()],
        true,
    )
}

/// Continue after resolving conflicts (merge needs a commit, the rest `--continue`).
pub fn continue_operation(host: &dyn Host, root: &Path, operation: &str) -> Result<()> {
    if operation == "merge" {
        finish(host, root, vec!["commit".into(), "--no-edit".into()], true)
    } else {
        finish(
            host,
            root,
            vec![operation.to_string(), "--continue".into()],
            true,
        )
    }
}

// ── worktrees ──

pub fn worktree_add(
    host: &dyn Host,
    root: &Path,
    target: &Path,
    branch: &str,
    create: bool,
) -> Result<()> {
    let mut parts = vec![
        "worktree".to_string(),
        "add".to_string(),
        target.to_string_lossy().into_owned(),
    ];
    if create {
        parts.extend(["-b".to_string(), branch.to_string()]);
    } else {
        parts.push(branch.to_string());
    }
    finish(host, root, parts, false)
}

pub fn worktree_remove(host: &dyn Host, root: &Path, target: &Path, force: bool) -> Result<()> {
    let mut parts = vec!["worktree".to_string(), "remove".to_string()];
    if force {
        parts.push("--force".to_string());
    }
    parts.push(target.to_string_lossy().into_owned());
    finish(host, root, parts, false)
}

// ── stash ──

pub fn stash_push(host: &dyn Host, root: &Path, message: Option<&str>) -> Result<()> {
    let mut parts = vec!["stash".to_string(), "push".to_string(), "-u".to_string()];
    if let Some(message) = message.filter(|message| !message.trim().is_empty()) {
        parts.extend(["-m".to_string(), message.to_string()]);
    }
    finish(host, root, parts, false)
}

pub fn stash_apply(host: &dyn Host, root: &Path, selector: &str) -> Result<()> {
    finish(
        host,
        root,
        vec!["stash".into(), "apply".into(), selector.into()],
        false,
    )
}

pub fn stash_pop(host: &dyn Host, root: &Path, selector: &str) -> Result<()> {
    finish(
        host,
        root,
        vec!["stash".into(), "pop".into(), selector.into()],
        false,
    )
}

pub fn stash_drop(host: &dyn Host, root: &Path, selector: &str) -> Result<()> {
    finish(
        host,
        root,
        vec!["stash".into(), "drop".into(), selector.into()],
        false,
    )
}

#[cfg(test)]
mod tests;
