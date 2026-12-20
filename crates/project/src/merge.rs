//! Merging a Task branch into the integration target, with preview and conflict reporting.

use crate::git::branch::git_head_oid_on;
use crate::git::command::{git_fail_message, run_git};
use crate::merge_changes::{
    integration_touches_on, local_changes_on, overlapping_local_changes, BlockingLocalChanges,
    BlockingReason,
};
use anyhow::{Context as _, Result};
use host::Host;
use std::path::Path;

/// Whether a Task branch can be merged into IntegrationSpace. Uses `git merge-tree`, so it doesn't touch the index / worktree
/// at all and can be called safely from Conflict Radar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MergePreview {
    pub clean: bool,
    pub detail: String,
}

pub fn preview_merge_on(
    host: &dyn Host,
    integration_dir: &Path,
    branch: &str,
) -> Result<MergePreview> {
    let output = run_git(
        host,
        integration_dir,
        ["merge-tree", "--write-tree", "HEAD", branch],
    )
    .context("merge preview failed")?;
    let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
    let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
    Ok(MergePreview {
        clean: output.success(),
        detail: if stderr.is_empty() { stdout } else { stderr },
    })
}

/// Number of HEAD commits not in `base` (`git rev-list --count base..HEAD`).
/// Used in the worktree-delete confirmation to show "how many commits would be **lost everywhere** if deleted".
/// If `base` can't be resolved (e.g., an unpushed orphan branch), return None rather than 0 to distinguish "can't count".
pub fn git_unmerged_count_on(host: &dyn Host, dir: &Path, base: &str) -> Option<usize> {
    let output = run_git(host, dir, ["rev-list", "--count", &format!("{base}..HEAD")]).ok()?;
    if !output.success() {
        return None;
    }
    String::from_utf8_lossy(&output.stdout).trim().parse().ok()
}

/// A conflict found during the merge preview (O19). [`integrate_branch_on`] returns an error carrying this; the UI
/// detects it with `downcast_ref` and offers "Fix the conflicts" (asks the Task's agent).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MergeConflicts {
    /// Conflicted files (paths relative to the repo root, in git's spelling).
    pub paths: Vec<String>,
    /// Git output (result of the merge preview; shown in the UI and a toast).
    pub detail: String,
}

impl std::fmt::Display for MergeConflicts {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            formatter,
            "can't integrate due to conflicts: {}",
            self.detail
        )
    }
}

impl std::error::Error for MergeConflicts {}

/// Files that would conflict if `branch` were integrated into the target (`integration_dir`'s HEAD) (O19). No writes
/// (`git merge-tree --write-tree`). Empty if it can't be determined.
pub fn merge_conflict_paths_on(
    host: &dyn Host,
    integration_dir: &Path,
    branch: &str,
) -> Vec<String> {
    match run_git(
        host,
        integration_dir,
        [
            "merge-tree",
            "--write-tree",
            "--name-only",
            "--no-messages",
            "HEAD",
            branch,
        ],
    ) {
        Ok(output) => merge_tree_conflicts(&String::from_utf8_lossy(&output.stdout)),
        Err(_) => Vec::new(),
    }
}

/// Read conflicted files from the output of `git merge-tree --write-tree --name-only`: the first line is the tree OID,
/// followed by conflicted files until a blank line (each file once). With no conflicts, only the OID line.
fn merge_tree_conflicts(stdout: &str) -> Vec<String> {
    stdout
        .lines()
        .skip(1)
        .take_while(|line| !line.trim().is_empty())
        .map(str::to_string)
        .collect()
}

/// Abort a started merge (`git merge --abort`). If we refused before git started (no `MERGE_HEAD`),
/// there's nothing to undo, so do nothing.
fn abort_started_merge_on(host: &dyn Host, dir: &Path) -> Result<()> {
    let merging = run_git(host, dir, ["rev-parse", "-q", "--verify", "MERGE_HEAD"])
        .context("git rev-parse failed")?;
    if !merging.success() {
        return Ok(());
    }
    let output = run_git(host, dir, ["merge", "--abort"]).context("git merge --abort failed")?;
    anyhow::ensure!(output.success(), "{}", git_fail_message(&output));
    Ok(())
}

/// Integrate an explicitly merge-ready Task into IntegrationSpace. Even if the target has local changes,
/// integrate if they don't overlap files the integration touches, leaving local changes intact (git's merge doesn't write files the
/// integration doesn't touch; no stash; 2026-10-03). Refuse when there are staged changes, when the preview
/// ([`preview_merge_on`]) finds conflicts, or local changes overlap (untracked files only when the integration adds a file at the same
/// path). If the merge itself fails, abort the started merge and roll back.
/// On conflict, the error carries [`MergeConflicts`] (only when conflicted files are known); when refused due to local changes, it carries
/// [`BlockingLocalChanges`].
pub fn integrate_branch_on(
    host: &dyn Host,
    integration_dir: &Path,
    branch: &str,
) -> Result<String> {
    let local = local_changes_on(host, integration_dir)?;
    if !local.staged.is_empty() {
        return Err(anyhow::Error::new(BlockingLocalChanges {
            reason: BlockingReason::Staged,
            paths: local.staged,
        }));
    }
    let preview = preview_merge_on(host, integration_dir, branch)?;
    if !preview.clean {
        let paths = merge_conflict_paths_on(host, integration_dir, branch);
        anyhow::ensure!(
            !paths.is_empty(),
            "can't integrate due to conflicts: {}",
            preview.detail
        );
        return Err(anyhow::Error::new(MergeConflicts {
            paths,
            detail: preview.detail,
        }));
    }
    if !local.is_empty() {
        let touches = integration_touches_on(host, integration_dir, branch)?;
        let paths = overlapping_local_changes(&local, &touches);
        if !paths.is_empty() {
            return Err(anyhow::Error::new(BlockingLocalChanges {
                reason: BlockingReason::Overlapping,
                paths,
            }));
        }
    }
    let message = format!("Integrate {branch}");
    let output = run_git(
        host,
        integration_dir,
        ["merge", "--no-ff", branch, "-m", message.as_str()],
    )
    .context("git merge failed")?;
    if !output.success() {
        let detail = git_fail_message(&output);
        abort_started_merge_on(host, integration_dir).with_context(|| {
            format!("integration failed and aborting the merge also failed: {detail}")
        })?;
        anyhow::bail!("aborted the merge because integration failed: {detail}");
    }
    git_head_oid_on(host, integration_dir).context("can't get HEAD after integration")
}

#[cfg(test)]
mod tests;
