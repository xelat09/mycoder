//! Worktree listing (`git worktree list --porcelain`).

use crate::command::{ensure_success, run, run_user_action, stdout_text};
use crate::types::WorktreeEntry;
use anyhow::Result;
use host::Host;
use std::path::{Path, PathBuf};

pub fn list(host: &dyn Host, dir: &Path) -> Result<Vec<WorktreeEntry>> {
    let output = run(host, dir, &["worktree", "list", "--porcelain"])?;
    if !output.success() {
        return Ok(Vec::new());
    }
    Ok(parse(&stdout_text(&output)))
}

pub fn parse(text: &str) -> Vec<WorktreeEntry> {
    let mut entries = Vec::new();
    let mut current: Option<WorktreeEntry> = None;
    for line in text.lines() {
        if let Some(path) = line.strip_prefix("worktree ") {
            if let Some(entry) = current.take() {
                entries.push(entry);
            }
            current = Some(WorktreeEntry {
                path: PathBuf::from(path),
                head: None,
                branch: None,
                bare: false,
                detached: false,
                prunable: None,
            });
            continue;
        }
        let Some(entry) = current.as_mut() else {
            continue;
        };
        if let Some(head) = line.strip_prefix("HEAD ") {
            entry.head = Some(head.to_string());
        } else if let Some(branch) = line.strip_prefix("branch ") {
            entry.branch = Some(branch.trim_start_matches("refs/heads/").to_string());
        } else if line == "bare" {
            entry.bare = true;
        } else if line == "detached" {
            entry.detached = true;
        } else if let Some(reason) = line.strip_prefix("prunable") {
            entry.prunable = Some(reason.trim().to_string());
        }
    }
    if let Some(entry) = current {
        entries.push(entry);
    }
    entries
}

/// Divergence between one worktree and the main worktree, for the sync preview.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WorktreeSyncPreview {
    pub target: PathBuf,
    pub main: PathBuf,
    pub main_branch: String,
    /// Commits the target has that main lacks.
    pub ahead: usize,
    /// Commits main has that the target lacks.
    pub behind: usize,
    /// Incoming commits (short, summary), newest first.
    pub incoming: Vec<(String, String)>,
}

/// Read the sync preview: target vs the main worktree's checked-out branch.
pub fn sync_preview(host: &dyn Host, target: &Path, main: &Path) -> Result<WorktreeSyncPreview> {
    let branch_output = run(host, main, &["rev-parse", "--abbrev-ref", "HEAD"])?;
    anyhow::ensure!(
        branch_output.success(),
        "could not read the main worktree branch"
    );
    let main_branch = String::from_utf8_lossy(&branch_output.stdout)
        .trim()
        .to_string();
    anyhow::ensure!(
        !main_branch.is_empty() && main_branch != "HEAD",
        "the main worktree has a detached HEAD"
    );
    let count = |range: String| -> usize {
        run(host, target, &["rev-list", "--count", range.as_str()])
            .ok()
            .filter(|output| output.success())
            .and_then(|output| String::from_utf8_lossy(&output.stdout).trim().parse().ok())
            .unwrap_or(0)
    };
    let ahead = count(format!("{main_branch}..HEAD"));
    let behind = count(format!("HEAD..{main_branch}"));
    let incoming = run(
        host,
        target,
        &[
            "log",
            "--format=%h%x1f%s",
            "--max-count=30",
            &format!("HEAD..{main_branch}"),
        ],
    )
    .ok()
    .filter(|output| output.success())
    .map(|output| {
        stdout_text(&output)
            .lines()
            .filter_map(|line| {
                let (short, summary) = line.split_once('\u{1f}')?;
                Some((short.to_string(), summary.to_string()))
            })
            .collect()
    })
    .unwrap_or_default();
    Ok(WorktreeSyncPreview {
        target: target.to_path_buf(),
        main: main.to_path_buf(),
        main_branch,
        ahead,
        behind,
        incoming,
    })
}

/// Integrate the main worktree's branch into the target worktree.
/// `ff` = fast-forward only, `rebase` = rebase with autostash, `merge` = merge.
pub fn sync_apply(host: &dyn Host, target: &Path, main_branch: &str, strategy: &str) -> Result<()> {
    anyhow::ensure!(
        !main_branch.is_empty() && !main_branch.starts_with('-'),
        "invalid branch"
    );
    let args: Vec<&str> = match strategy {
        "ff" => vec!["merge", "--ff-only", main_branch],
        "rebase" => vec!["rebase", "--autostash", main_branch],
        _ => vec!["merge", main_branch],
    };
    let output = run_user_action(host, target, &args)?;
    ensure_success(&output, "worktree sync failed")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_porcelain_blocks() {
        let entries = parse(
            "worktree /repo\nHEAD abc\nbranch refs/heads/main\n\n\
             worktree /repo-feature\nHEAD def\nbranch refs/heads/feature\n\n\
             worktree /repo-detached\nHEAD 123\ndetached\n\n\
             worktree /gone\nHEAD 456\nbranch refs/heads/old\nprunable gitdir file points to non-existent location\n",
        );
        assert_eq!(entries.len(), 4);
        assert_eq!(entries[0].path, PathBuf::from("/repo"));
        assert_eq!(entries[0].branch.as_deref(), Some("main"));
        assert!(entries[2].detached);
        assert!(entries[3].prunable.is_some());
    }
}
