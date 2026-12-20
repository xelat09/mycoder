//! Branches, worktrees and branch synchronization.

use super::command::{run_git, run_git_with_env};
use super::status::parse_status_branch;
use anyhow::Result;
use host::{Host, LocalHost};
use std::path::{Path, PathBuf};

// ── Branch / worktree (M8: full cross-branch support) ──

/// Current branch name (`git rev-parse --abbrev-ref HEAD`). `None` for detached HEAD or outside a repo.
pub fn git_current_branch(dir: &Path) -> Option<String> {
    git_current_branch_on(&LocalHost, dir)
}

pub fn git_current_branch_on(host: &dyn Host, dir: &Path) -> Option<String> {
    let output = run_git(host, dir, ["rev-parse", "--abbrev-ref", "HEAD"]).ok()?;
    if !output.success() {
        return None;
    }
    let name = String::from_utf8_lossy(&output.stdout).trim().to_string();
    (!name.is_empty() && name != "HEAD").then_some(name)
}

/// Git directory shared by linked worktrees. Fleet's Repository ID uses this instead of the worktree root
/// so TaskSpaces created from the same repository are reliably grouped.
pub fn git_common_dir_on(host: &dyn Host, dir: &Path) -> Option<PathBuf> {
    let output = run_git(
        host,
        dir,
        ["rev-parse", "--path-format=absolute", "--git-common-dir"],
    )
    .ok()
    .or_else(|| run_git(host, dir, ["rev-parse", "--git-common-dir"]).ok())?;
    if !output.success() {
        return None;
    }
    let value = String::from_utf8_lossy(&output.stdout).trim().to_string();
    if value.is_empty() {
        return None;
    }
    let path = PathBuf::from(value);
    Some(if path.is_absolute() {
        path
    } else {
        dir.join(path)
    })
}

/// Whether `root` is a linked worktree (created with `git worktree add`). The main worktree has
/// the same git dir as the common git dir; a linked one differs (`.git/worktrees/<name>`). `false` outside a repo.
/// Both are resolved by git with `--path-format=absolute`, so they can be compared directly. Locally,
/// normalize symlink differences (e.g., macOS `/var` → `/private/var`) before comparing (don't normalize remote
/// paths).
pub fn is_linked_worktree_on(host: &dyn Host, root: &Path) -> bool {
    let Some(common) = git_common_dir_on(host, root) else {
        return false;
    };
    let Ok(output) = run_git(
        host,
        root,
        ["rev-parse", "--path-format=absolute", "--git-dir"],
    ) else {
        return false;
    };
    if !output.success() {
        return false;
    }
    let git_dir = PathBuf::from(String::from_utf8_lossy(&output.stdout).trim());
    if git_dir.as_os_str().is_empty() || git_dir == common {
        return false;
    }
    let canonical = |path: &Path| paths::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    canonical(&git_dir) != canonical(&common)
}

/// Root of the main worktree (the integration target, derived from a linked worktree). The parent of the common git dir =
/// `<repo>` for `<repo>/.git`. `None` for bare repos (common git dir isn't `.git`) or outside a repo.
pub fn main_worktree_root_on(host: &dyn Host, dir: &Path) -> Option<PathBuf> {
    let common = git_common_dir_on(host, dir)?;
    if common.file_name()? != ".git" {
        return None;
    }
    common.parent().map(Path::to_path_buf)
}

/// Shared implementation so UI / CLI / MCP generate the same TaskSpace ID.
pub fn stable_worktree_id_on(host: &dyn Host, root: &Path) -> String {
    let identity = format!("{}\0{}", host.id(), root.display());
    let hash = identity.bytes().fold(0xcbf29ce484222325u64, |hash, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x100000001b3)
    });
    format!("space-{hash:016x}")
}

pub fn repository_id_on(host: &dyn Host, root: &Path) -> String {
    git_repository_id_on(host, root).unwrap_or_else(|| format!("{}:{}", host.id(), root.display()))
}

/// Inside a git repo, its repository ID (same value as [`repository_id_on`]). `None` outside a repo
/// (doesn't return a root substitute = for rereads that only want a value verified as git).
pub fn git_repository_id_on(host: &dyn Host, root: &Path) -> Option<String> {
    let repository_root = git_common_dir_on(host, root)?;
    Some(format!("{}:{}", host.id(), repository_root.display()))
}

/// Current HEAD commit. Used to keep the base at Task creation separate from the head at review time.
pub fn git_head_oid_on(host: &dyn Host, dir: &Path) -> Option<String> {
    let output = run_git(host, dir, ["rev-parse", "HEAD"]).ok()?;
    if !output.success() {
        return None;
    }
    let oid = String::from_utf8_lossy(&output.stdout).trim().to_string();
    (!oid.is_empty()).then_some(oid)
}

/// List of local branch names (current branch first). Empty outside a repo.
pub fn git_branches(dir: &Path) -> Vec<String> {
    git_branches_on(&LocalHost, dir)
}

pub fn git_branches_on(host: &dyn Host, dir: &Path) -> Vec<String> {
    let output = run_git(host, dir, ["branch", "--format=%(refname:short)"]);
    let Ok(output) = output else {
        return Vec::new();
    };
    if !output.success() {
        return Vec::new();
    }
    let mut branches: Vec<String> = String::from_utf8_lossy(&output.stdout)
        .lines()
        .map(|line| line.trim().to_string())
        .filter(|line| !line.is_empty())
        .collect();
    if let Some(current) = git_current_branch_on(host, dir) {
        // Move the current branch to the front (false = 0 sorts first).
        branches.sort_by_key(|branch| *branch != current);
    }
    branches
}

/// One worktree entry (worktree path + checked-out branch).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitWorktree {
    pub path: PathBuf,
    pub branch: Option<String>,
}

/// List of worktrees (`git worktree list --porcelain`). Empty outside a repo.
pub fn git_worktrees(dir: &Path) -> Vec<GitWorktree> {
    git_worktrees_on(&LocalHost, dir)
}

pub fn git_worktrees_on(host: &dyn Host, dir: &Path) -> Vec<GitWorktree> {
    git_core::worktrees::list(host, dir)
        .unwrap_or_default()
        .into_iter()
        .map(|entry| GitWorktree {
            path: entry.path,
            branch: entry.branch,
        })
        .collect()
}

/// Switch branches in place (`git switch`). May fail if the worktree is dirty.
pub fn switch_branch(dir: &Path, branch: &str) -> Result<()> {
    switch_branch_on(&LocalHost, dir, branch)
}

pub fn switch_branch_on(host: &dyn Host, dir: &Path, branch: &str) -> Result<()> {
    git_core::ops::switch_branch_automatic(host, dir, branch)
}

/// Result of [`sync_current_branch_on`]. Callers (and Tasks) toast only on FastForwarded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BranchSyncOutcome {
    /// Fast-forwarded to upstream (with the number of commits pulled in).
    FastForwarded { branch: String, commits: u64 },
    /// Fetched, but already up to date.
    UpToDate,
    /// Out of scope for sync, or a state that can't be advanced safely (reason is a fixed string for logs/debugging):
    /// detached / no upstream / fetch failure (including offline) / dirty / diverged.
    Skipped(&'static str),
}

/// Keep the base fresh before cutting a worktree (2026-08-30, inspired by Orca's automatic default-branch sync):
/// Fast-forward the checked-out branch to upstream: ①fetch ②check clean ③ff-only, in that order,
/// **silently give up at any stage** (don't block worktree creation when offline or in a fork state).
/// No automatic merge/rebase = fast-forward only. If dirty, stop before fetch (don't touch the worktree).
pub fn sync_current_branch_on(host: &dyn Host, dir: &Path) -> BranchSyncOutcome {
    // Detached HEAD (mid-rebase, tag checkout, etc.) is out of scope.
    let branch = match run_git(host, dir, ["rev-parse", "--abbrev-ref", "HEAD"]) {
        Ok(output) if output.success() => {
            String::from_utf8_lossy(&output.stdout).trim().to_string()
        }
        _ => return BranchSyncOutcome::Skipped("head"),
    };
    if branch.is_empty() || branch == "HEAD" {
        return BranchSyncOutcome::Skipped("detached");
    }
    // Fetch (GIT_TERMINAL_PROMPT=0 so it won't hang on credential prompts). No remote also fails here.
    let fetched = run_git_with_env(
        host,
        dir,
        ["fetch", "--quiet"],
        &[("GIT_TERMINAL_PROMPT", "0")],
    );
    match fetched {
        Ok(output) if output.success() => {}
        _ => return BranchSyncOutcome::Skipped("fetch"),
    }
    // Check upstream + ahead/behind + dirty in one call (`## main...origin/main [behind 2]`).
    let status_output = match run_git(host, dir, ["status", "--porcelain", "--branch"]) {
        Ok(output) if output.success() => String::from_utf8_lossy(&output.stdout).to_string(),
        _ => return BranchSyncOutcome::Skipped("status"),
    };
    if !status_output
        .lines()
        .next()
        .is_some_and(|first| first.contains("..."))
    {
        return BranchSyncOutcome::Skipped("no-upstream");
    }
    let status = parse_status_branch(&status_output);
    if status.dirty {
        return BranchSyncOutcome::Skipped("dirty");
    }
    if status.behind == 0 {
        return BranchSyncOutcome::UpToDate;
    }
    if status.ahead > 0 {
        return BranchSyncOutcome::Skipped("diverged");
    }
    let merged = run_git(host, dir, ["merge", "--ff-only", "--quiet", "@{upstream}"]);
    match merged {
        Ok(output) if output.success() => BranchSyncOutcome::FastForwarded {
            branch,
            commits: status.behind as u64,
        },
        _ => BranchSyncOutcome::Skipped("ff"),
    }
}

#[cfg(test)]
mod tests;
