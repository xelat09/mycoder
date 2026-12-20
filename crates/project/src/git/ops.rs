//! Git write operations used by the explorer and commit panel.

use super::command::{ensure_command_success, git_fail_message, run_git, run_git_user_action};
use super::status::{classify_status, StatusKind};
use anyhow::{Context as _, Result};
use host::{Host, LocalHost};
use std::path::Path;

/// Create a worktree for an existing branch (`git worktree add <path> <branch>`).
pub fn add_worktree(dir: &Path, path: &Path, branch: &str) -> Result<()> {
    add_worktree_on(&LocalHost, dir, path, branch)
}

pub fn add_worktree_on(host: &dyn Host, dir: &Path, path: &Path, branch: &str) -> Result<()> {
    git_core::ops::worktree_add(host, dir, path, branch, false)
}

/// Remove a worktree (`git worktree remove [--force] <path>`). If dirty, non-force git refuses = safe side.
/// git refuses to remove the main worktree (callers should instead detach it from the rail).
pub fn remove_worktree(dir: &Path, path: &Path, force: bool) -> Result<()> {
    remove_worktree_on(&LocalHost, dir, path, force)
}

pub fn remove_worktree_on(host: &dyn Host, dir: &Path, path: &Path, force: bool) -> Result<()> {
    git_core::ops::worktree_remove(host, dir, path, force)
}

/// Stage changes (`git add -- <path>`).
pub fn stage_path(dir: &Path, path: &Path) -> Result<()> {
    stage_path_on(&LocalHost, dir, path)
}

pub fn stage_path_on(host: &dyn Host, dir: &Path, path: &Path) -> Result<()> {
    git_core::ops::stage(host, dir, &[path.to_path_buf()])
}

/// Stage all changes (`git add -A`).
pub fn stage_all(dir: &Path) -> Result<()> {
    stage_all_on(&LocalHost, dir)
}

pub fn stage_all_on(host: &dyn Host, dir: &Path) -> Result<()> {
    git_core::ops::stage_all(host, dir)
}

/// Result of the explorer's "Discard Changes" (D16).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiscardOutcome {
    /// Restored to HEAD's contents (both index and worktree).
    Restored,
    /// The file became unmanaged by git (untracked or added while absent from HEAD). git has no content to
    /// restore, so **the caller must clean up the file** (move it to Trash = a reversible form).
    Untracked,
}

/// Discard one file's changes and restore HEAD's state (`git restore --source=HEAD --staged --worktree`).
/// For a file absent from HEAD (untracked or intent-to-add), just remove it from the index and return [`DiscardOutcome::Untracked`]
/// Don't discard conflicted files (a human decides which content to keep).
pub fn discard_path_on(host: &dyn Host, dir: &Path, path: &Path) -> Result<DiscardOutcome> {
    let path_arg = path.to_string_lossy().into_owned();
    let output = run_git(
        host,
        dir,
        [
            "--no-optional-locks",
            "status",
            "--porcelain=v1",
            "--untracked-files=all",
            "--no-renames",
            "-z",
            "--",
            path_arg.as_str(),
        ],
    )
    .context("git status failed")?;
    anyhow::ensure!(
        output.success(),
        "can't read changes: {}",
        git_fail_message(&output)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    let Some(entry) = stdout
        .split('\0')
        .find(|entry| entry.len() >= 4 && &entry[2..3] == " ")
    else {
        anyhow::bail!("no changes: {}", path.display());
    };
    let (index, worktree) = (entry.as_bytes()[0], entry.as_bytes()[1]);
    match classify_status(index, worktree) {
        StatusKind::Untracked => return Ok(DiscardOutcome::Untracked),
        StatusKind::Conflicted => {
            anyhow::bail!("don't discard a conflicted file: {}", path.display())
        }
        _ => {}
    }
    if index == b'A' {
        let output = run_git(
            host,
            dir,
            ["rm", "--cached", "--quiet", "--", path_arg.as_str()],
        )
        .context("git rm --cached failed")?;
        anyhow::ensure!(
            output.success(),
            "can't remove from the index: {}",
            git_fail_message(&output)
        );
        return Ok(DiscardOutcome::Untracked);
    }
    let output = run_git(
        host,
        dir,
        [
            "restore",
            "--source=HEAD",
            "--staged",
            "--worktree",
            "--",
            path_arg.as_str(),
        ],
    )
    .context("git restore failed")?;
    anyhow::ensure!(
        output.success(),
        "can't discard changes: {}",
        git_fail_message(&output)
    );
    Ok(DiscardOutcome::Restored)
}

/// Unstage (`git restore --staged -- <path>`).
pub fn unstage_path(dir: &Path, path: &Path) -> Result<()> {
    unstage_path_on(&LocalHost, dir, path)
}

pub fn unstage_path_on(host: &dyn Host, dir: &Path, path: &Path) -> Result<()> {
    git_core::ops::unstage(host, dir, &[path.to_path_buf()])
}

/// Commit staged changes (`git commit -m <message>`). Fails on an empty message or no staged changes.
/// An explicit user action, so **hooks run** (if pre-commit / commit-msg blocks it, their output is in
/// [`CommandFailed`]).
pub fn commit(dir: &Path, message: &str) -> Result<()> {
    commit_on(&LocalHost, dir, message)
}

pub fn commit_on(host: &dyn Host, dir: &Path, message: &str) -> Result<()> {
    anyhow::ensure!(!message.trim().is_empty(), "commit message is empty");
    git_core::ops::commit(host, dir, message, false)
}

/// Fold staged changes (or just a reword, with nothing staged) into the last commit
/// (`git commit --amend`). With a message it replaces the last commit's message; `None` keeps it
/// (`--no-edit`). An explicit user action, so **hooks run** (output in [`CommandFailed`]).
pub fn amend(dir: &Path, message: Option<&str>) -> Result<()> {
    amend_on(&LocalHost, dir, message)
}

pub fn amend_on(host: &dyn Host, dir: &Path, message: Option<&str>) -> Result<()> {
    let output = match message {
        Some(message) => {
            anyhow::ensure!(!message.trim().is_empty(), "commit message is empty");
            run_git_user_action(host, dir, ["commit", "--amend", "-m", message])
        }
        None => run_git_user_action(host, dir, ["commit", "--amend", "--no-edit"]),
    }
    .context("git commit --amend failed")?;
    ensure_command_success(&output, "amend failed")
}

/// Create and switch to a new branch (`git switch -c <name>`). Fails if the name exists.
pub fn create_branch(dir: &Path, name: &str) -> Result<()> {
    create_branch_on(&LocalHost, dir, name)
}

pub fn create_branch_on(host: &dyn Host, dir: &Path, name: &str) -> Result<()> {
    anyhow::ensure!(!name.trim().is_empty(), "branch name is empty");
    git_core::ops::create_and_switch_branch_automatic(host, dir, name)
}

/// Delete a branch (`git branch -d`; `-D` with `force`). git refuses to delete the current branch.
pub fn delete_branch(dir: &Path, name: &str, force: bool) -> Result<()> {
    delete_branch_on(&LocalHost, dir, name, force)
}

pub fn delete_branch_on(host: &dyn Host, dir: &Path, name: &str, force: bool) -> Result<()> {
    git_core::ops::delete_branch(host, dir, name, force)
}

/// Push the current branch (`git push`). If no upstream is set, retry with `-u origin <branch>`
/// (the usual first-push flow). Return an error if there's no remote.
/// An explicit user action, so **hooks run** (if pre-push blocks it, its output is in [`CommandFailed`]).
pub fn push(dir: &Path) -> Result<()> {
    push_on(&LocalHost, dir)
}

pub fn push_on(host: &dyn Host, dir: &Path) -> Result<()> {
    git_core::ops::push_or_set_upstream(host, dir)
}

/// Pull from upstream (`git pull --ff-only`). Fail if it can't fast-forward (safe side; no merge).
pub fn pull(dir: &Path) -> Result<()> {
    pull_on(&LocalHost, dir)
}

pub fn pull_on(host: &dyn Host, dir: &Path) -> Result<()> {
    git_core::ops::pull_ff_only_automatic(host, dir)
}

#[cfg(test)]
mod tests;
