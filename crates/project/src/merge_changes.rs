//! Local changes in the integration target and how they overlap an incoming merge.

use crate::git::command::{git_fail_message, run_git};
use crate::git::status::{parse_name_status, StatusKind};
use anyhow::{Context as _, Result};
use host::Host;
use std::collections::BTreeSet;
use std::path::Path;

/// An integration refused because of local changes in the target (2026-10-03). [`integrate_branch_on`] returns an error carrying this;
/// the UI detects it with `downcast_ref` and shows its own wording naming the files (this crate doesn't know
/// i18n).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlockingLocalChanges {
    pub reason: BlockingReason,
    /// Files that caused the refusal (paths relative to the repo root, git's spelling, name order).
    pub paths: Vec<String>,
}

/// Reason an integration was refused due to local changes in the target.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BlockingReason {
    /// There are staged changes. Refuse regardless of overlap: aborting a failed integration (`git merge --abort`
    /// = `reset --merge`) can't always restore staged changes. git's merge (ort) also
    /// refuses to start unless the index matches HEAD.
    Staged,
    /// Local changes to files the integration touches, or an untracked file at a path the integration would add.
    Overlapping,
}

/// Number of files listed in [`BlockingLocalChanges`]'s message (shown in CLI, MCP, and the ledger); the rest are counted.
const BLOCKING_PATHS_SHOWN: usize = 10;

impl std::fmt::Display for BlockingLocalChanges {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let headline = match self.reason {
            BlockingReason::Staged => {
                "can't integrate because the target has staged changes (commit or unstage them)"
            }
            BlockingReason::Overlapping => {
                "can't integrate because local changes in the target overlap the integration (commit or set them aside)"
            }
        };
        let shown: Vec<&str> = self
            .paths
            .iter()
            .take(BLOCKING_PATHS_SHOWN)
            .map(String::as_str)
            .collect();
        write!(formatter, "{headline}: {}", shown.join(", "))?;
        let rest = self.paths.len().saturating_sub(BLOCKING_PATHS_SHOWN);
        if rest > 0 {
            write!(formatter, ", and {rest} more files")?;
        }
        Ok(())
    }
}

impl std::error::Error for BlockingLocalChanges {}

/// Local changes in the integration target (`git status`; paths relative to the repo root, git's spelling).
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(crate) struct LocalChanges {
    /// Staged changes (index differs from HEAD; includes in-progress conflicts and `git add -N`).
    pub(crate) staged: Vec<String>,
    /// Worktree-only changes to tracked files (modified, deleted, or type-changed).
    pub(crate) unstaged: Vec<String>,
    /// Untracked files (`--untracked-files=all` lists individual files, not folders).
    pub(crate) untracked: Vec<String>,
}

impl LocalChanges {
    pub(crate) fn is_empty(&self) -> bool {
        self.staged.is_empty() && self.unstaged.is_empty() && self.untracked.is_empty()
    }
}

/// Read local changes in the integration target. Error if unreadable (err on the side of blocking the integration; [`git_status_on`]
/// returns empty = no changes when unreadable, so it isn't used for this decision).
pub(crate) fn local_changes_on(host: &dyn Host, dir: &Path) -> Result<LocalChanges> {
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
        ],
    )
    .context("git status failed")?;
    anyhow::ensure!(
        output.success(),
        "can't read changes in the integration target: {}",
        git_fail_message(&output)
    );
    Ok(parse_local_changes(&String::from_utf8_lossy(
        &output.stdout,
    )))
}

/// Split `git status --porcelain=v1 -z --no-renames` into [`LocalChanges`]. In XY, X = index, Y = worktree.
pub(crate) fn parse_local_changes(stdout: &str) -> LocalChanges {
    let mut changes = LocalChanges::default();
    for entry in stdout.split('\0') {
        // Layout: XY + ' ' + path (`-z` doesn't quote paths).
        let bytes = entry.as_bytes();
        if bytes.len() < 4 || bytes[2] != b' ' {
            continue;
        }
        let path = entry[3..].to_string();
        match (bytes[0], bytes[1]) {
            (b'?', b'?') => changes.untracked.push(path),
            (b'!', b'!') => {}
            // `git add -N` (an intent-to-add marker with no content) shows as ` A`. The index differs from HEAD and git's merge refuses too.
            (b' ', b'A') => changes.staged.push(path),
            (b' ', _) => changes.unstaged.push(path),
            _ => changes.staged.push(path),
        }
    }
    changes
}

/// Paths touched by the integration (2026-10-03): the diff from the merge-base of the target's HEAD and `branch` to `branch`. With multiple
/// merge-bases (criss-cross), take the union. Merge writes only inside this set to the worktree (it won't write files where the target already
/// has the same change, so it's slightly wider than git's own line).
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(crate) struct IntegrationTouches {
    /// All paths the integration changes, deletes, or adds.
    paths: BTreeSet<String>,
    /// Of those, paths added by `branch` (only these are checked for overlap with untracked files).
    added: BTreeSet<String>,
}

pub(crate) fn integration_touches_on(
    host: &dyn Host,
    integration_dir: &Path,
    branch: &str,
) -> Result<IntegrationTouches> {
    let output = run_git(
        host,
        integration_dir,
        ["merge-base", "--all", "HEAD", branch],
    )
    .context("git merge-base failed")?;
    let stdout = String::from_utf8_lossy(&output.stdout).to_string();
    let bases: Vec<&str> = stdout.split_whitespace().collect();
    anyhow::ensure!(
        output.success() && !bases.is_empty(),
        "can't determine the paths touched by the integration (no merge-base between the target and {branch}): {}",
        git_fail_message(&output)
    );
    let mut touches = IntegrationTouches::default();
    for base in bases {
        let output = run_git(
            host,
            integration_dir,
            [
                "--no-optional-locks",
                "diff",
                "--name-status",
                "--no-renames",
                "-z",
                base,
                branch,
                "--",
            ],
        )
        .context("git diff failed")?;
        anyhow::ensure!(
            output.success(),
            "can't determine the paths touched by the integration: {}",
            git_fail_message(&output)
        );
        for (kind, path) in parse_name_status(&String::from_utf8_lossy(&output.stdout)) {
            if kind == StatusKind::Added {
                touches.added.insert(path.clone());
            }
            touches.paths.insert(path);
        }
    }
    Ok(touches)
}

/// Local changes overlapping the integration (name order): worktree-only changes to files the integration touches, plus untracked files
/// colliding with paths the integration adds. Draw the same line as where git's merge refuses with "would be overwritten".
pub(crate) fn overlapping_local_changes(
    local: &LocalChanges,
    touches: &IntegrationTouches,
) -> Vec<String> {
    let unstaged = local
        .unstaged
        .iter()
        .filter(|path| touches.paths.contains(path.as_str()));
    let untracked = local
        .untracked
        .iter()
        .filter(|path| untracked_collides(path, &touches.added));
    unstaged
        .chain(untracked)
        .cloned()
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect()
}

/// Whether an untracked file `path` collides with a path added by the integration: same path, adding `path/…` (creating a folder at
/// the file's location), or adding a file where a parent folder of `path` sits. git's merge refuses the latter two too.
/// Even with `--untracked-files=all`, nested git repos appear as folders (`dir/`), so compare them as folders
/// (an overlap if the integration adds a file inside; git would write silently if names don't collide, but we don't write into someone
/// else's repository).
fn untracked_collides(path: &str, added: &BTreeSet<String>) -> bool {
    let path = path.trim_end_matches('/');
    if added.contains(path) {
        return true;
    }
    let folder = format!("{path}/");
    if added
        .range(folder.clone()..)
        .next()
        .is_some_and(|next| next.starts_with(&folder))
    {
        return true;
    }
    path.match_indices('/')
        .any(|(index, _)| added.contains(&path[..index]))
}

#[cfg(test)]
mod tests;
