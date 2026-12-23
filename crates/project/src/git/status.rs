//! Working-tree status, changes and diff file counts.

use super::command::{git_fail_message, git_repo_root_on, run_git};
use anyhow::{Context as _, Result};
use host::{Host, LocalHost};
use std::path::{Path, PathBuf};

pub use git_core::StatusKind;

/// Read the working-tree status of the repo containing `dir`. Returned paths are **absolute**.
/// Empty if git is missing, it's not a repo, or the call fails (just no colors = the safe side).
pub fn git_status(dir: &Path) -> Vec<(PathBuf, StatusKind)> {
    git_status_on(&LocalHost, dir)
}

pub fn git_status_on(host: &dyn Host, dir: &Path) -> Vec<(PathBuf, StatusKind)> {
    let Some((repo, stdout)) = status_output_on(host, dir) else {
        return Vec::new();
    };
    stdout
        .split('\0')
        .filter_map(|entry| {
            let (index, worktree, path) = status_entry(entry)?;
            Some((repo.join(path), classify_status(index, worktree)))
        })
        .collect()
}

/// Repo root and raw `git status --porcelain=v1 -z` output for `dir`. `None` outside a repo or when
/// git fails (callers show no colors = the safe side).
fn status_output_on(host: &dyn Host, dir: &Path) -> Option<(PathBuf, String)> {
    let repo = git_repo_root_on(host, dir)?;
    let output = run_git(
        host,
        &repo,
        [
            "--no-optional-locks",
            "status",
            "--porcelain=v1",
            "--untracked-files=all",
            "--no-renames",
            "-z",
        ],
    )
    .ok()?;
    output
        .success()
        .then(|| (repo, String::from_utf8_lossy(&output.stdout).into_owned()))
}

/// Index / worktree letters and path of one `--porcelain=v1 -z` entry. `None` for a malformed entry
/// or an untracked directory (its files are listed individually).
fn status_entry(entry: &str) -> Option<(u8, u8, &str)> {
    // Layout: XY + ' ' + path (`-z` doesn't quote paths).
    let bytes = entry.as_bytes();
    if bytes.len() < 4 || bytes[2] != b' ' {
        return None;
    }
    let path = &entry[3..];
    if path.ends_with('/') {
        return None;
    }
    Some((bytes[0], bytes[1], path))
}

/// Fold porcelain XY (X=index, Y=worktree) into five categories. Order matters:
/// check Untracked / Conflicted first, then A/D/M. <https://git-scm.com/docs/git-status>
pub(crate) fn classify_status(x: u8, y: u8) -> StatusKind {
    match (x, y) {
        (b'?', b'?') => StatusKind::Untracked,
        (b'U', _) | (_, b'U') | (b'A', b'A') | (b'D', b'D') => StatusKind::Conflicted,
        _ if x == b'A' || y == b'A' => StatusKind::Added,
        _ if x == b'D' || y == b'D' => StatusKind::Deleted,
        _ => StatusKind::Modified,
    }
}

/// At-a-glance worktree info (⌘O dashboard, M12-12).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct WorktreeStatus {
    /// Commits ahead of upstream.
    pub ahead: usize,
    /// Commits behind upstream.
    pub behind: usize,
    /// Whether there are uncommitted changes.
    pub dirty: bool,
}

/// Get a worktree's ahead/behind and dirty status in one command (`git status --short --branch`).
pub fn worktree_status_on(host: &dyn Host, dir: &Path) -> Result<WorktreeStatus> {
    // Go through run_git to apply `.git/config` hardening (disable fsmonitor/hooks/ext).
    let output =
        run_git(host, dir, ["status", "--short", "--branch"]).context("can't run git status")?;
    anyhow::ensure!(
        output.success(),
        "git status failed: {}",
        git_fail_message(&output)
    );
    let stdout = String::from_utf8_lossy(&output.stdout).to_string();
    Ok(parse_status_branch(&stdout))
}

/// Parse the output of `git status --short --branch` (pure, split out for tests).
/// First line `## main...origin/main [ahead 1, behind 2]` + number of remaining lines = dirty.
pub(crate) fn parse_status_branch(stdout: &str) -> WorktreeStatus {
    let mut status = WorktreeStatus::default();
    let mut lines = stdout.lines();
    if let Some(first) = lines.next() {
        if let Some(bracket) = first.find('[') {
            let inside = first[bracket + 1..].trim_end_matches(']');
            for part in inside.split(',') {
                let part = part.trim();
                if let Some(count) = part.strip_prefix("ahead ") {
                    status.ahead = count.trim().parse().unwrap_or(0);
                } else if let Some(count) = part.strip_prefix("behind ") {
                    status.behind = count.trim().parse().unwrap_or(0);
                }
            }
        }
    }
    status.dirty = lines.any(|line| !line.trim().is_empty());
    status
}

/// One change for the commit panel (staged / unstaged kept separate; the same file can appear in both).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkingChange {
    pub path: PathBuf,
    /// Index-side (staged) status. `None` if unchanged.
    pub staged: Option<StatusKind>,
    /// Worktree-side (unstaged) status. `None` if unchanged.
    pub unstaged: Option<StatusKind>,
}

/// Read working-tree changes split into staged / unstaged (for the commit panel). Returned paths are **absolute**.
/// `git_status` folds XY into one status for coloring; this keeps index and worktree separate.
pub fn git_changes(dir: &Path) -> Vec<WorkingChange> {
    git_changes_on(&LocalHost, dir)
}

/// One file changed from `base` to the working tree (for a Task's "Changes" pane and `+N −M`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffFile {
    /// **Absolute** path (same approach as `git_changes`, so the opener doesn't need to know the worktree).
    pub path: PathBuf,
    pub kind: StatusKind,
    /// Lines added / deleted. Binary files are 0/0 (git returns `-`).
    pub added: usize,
    pub deleted: usize,
}

/// List of files changed from `base` to the working tree (`git diff --numstat` + `--name-status`).
/// Includes both committed and uncommitted changes = "what this Task changed since base". Untracked files don't appear in git's
/// diff, so they're excluded (callers add `git_status`'s Untracked). `None` if it can't be read.
pub fn git_diff_files_on(host: &dyn Host, dir: &Path, base: &str) -> Option<Vec<DiffFile>> {
    let repo = git_repo_root_on(host, dir)?;
    let run = |format: &str| {
        run_git(
            host,
            &repo,
            [
                "--no-optional-locks",
                "diff",
                format,
                "--no-renames",
                "-z",
                base,
            ],
        )
        .ok()
        .filter(|output| output.success())
        .map(|output| String::from_utf8_lossy(&output.stdout).to_string())
    };
    let counts = parse_numstat(&run("--numstat")?);
    let kinds = parse_name_status(&run("--name-status")?);
    Some(
        kinds
            .into_iter()
            .map(|(kind, path)| {
                let (added, deleted) = counts
                    .iter()
                    .find(|(_, _, candidate)| candidate == &path)
                    .map_or((0, 0), |(added, deleted, _)| (*added, *deleted));
                DiffFile {
                    path: repo.join(&path),
                    kind,
                    added,
                    deleted,
                }
            })
            .collect(),
    )
}

/// `--numstat -z`: repeated `<added>\t<deleted>\t<path>\0`. Binaries are `-\t-\t<path>` (held as 0/0).
fn parse_numstat(text: &str) -> Vec<(usize, usize, String)> {
    git_core::history::parse_numstat(text.as_bytes())
        .into_iter()
        .map(|(added, deleted, path)| (added, deleted, path.to_string_lossy().into_owned()))
        .collect()
}

/// `--name-status -z`: repeated `<letter>\0<path>\0` (with `--no-renames`, one item = two fields).
pub(crate) fn parse_name_status(text: &str) -> Vec<(StatusKind, String)> {
    git_core::history::parse_name_status(text.as_bytes())
        .into_iter()
        .map(|(kind, path)| (kind, path.to_string_lossy().into_owned()))
        .collect()
}

pub fn git_changes_on(host: &dyn Host, dir: &Path) -> Vec<WorkingChange> {
    let Some((repo, stdout)) = status_output_on(host, dir) else {
        return Vec::new();
    };
    stdout
        .split('\0')
        .filter_map(|entry| {
            let (index, worktree, path) = status_entry(entry)?;
            let staged = index_status(index);
            let unstaged = worktree_status(worktree);
            if staged.is_none() && unstaged.is_none() {
                return None;
            }
            Some(WorkingChange {
                path: repo.join(path),
                staged,
                unstaged,
            })
        })
        .collect()
}

/// Map one index-side character to `StatusKind` (' ' and '?' mean "no index change" → `None`).
fn index_status(x: u8) -> Option<StatusKind> {
    match x {
        b' ' | b'?' => None,
        b'A' => Some(StatusKind::Added),
        b'D' => Some(StatusKind::Deleted),
        b'U' => Some(StatusKind::Conflicted),
        _ => Some(StatusKind::Modified),
    }
}

/// Map one worktree-side character to `StatusKind` (' ' → `None`, '?' → Untracked).
fn worktree_status(y: u8) -> Option<StatusKind> {
    match y {
        b' ' => None,
        b'?' => Some(StatusKind::Untracked),
        b'A' => Some(StatusKind::Added),
        b'D' => Some(StatusKind::Deleted),
        b'U' => Some(StatusKind::Conflicted),
        _ => Some(StatusKind::Modified),
    }
}

#[cfg(test)]
mod tests;
