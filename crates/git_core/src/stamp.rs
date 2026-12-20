//! Cheap invalidation stamps.
//!
//! Before spawning Git for ref-driven reads (history, branches, ahead/behind),
//! compare a fingerprint of `.git/HEAD`, refs and config. Reading a few small
//! files is far cheaper than a subprocess, and a changed stamp simply means
//! "ask Git" again.
//!
//! Status reads do **not** rely on this: the working tree and the index can
//! change without any ref moving. The file watcher is the hint there.

use host::Host;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// Cap on ref files walked, mirroring the "bail out and just ask Git" policy for
/// pathological repositories.
const MAX_REF_FILES: usize = 512;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct FileStamp {
    len: u64,
    modified_ns: u128,
    content_hash: u64,
}

/// Fingerprint of the ref-facing part of a repository.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RefStamp {
    files: BTreeMap<PathBuf, FileStamp>,
    head: Vec<u8>,
}

impl RefStamp {
    /// Capture the stamp, or `None` when the layout is not cheaply readable
    /// (bare repo, reftable, unreadable refs). `None` always means "ask Git".
    pub fn capture(host: &dyn Host, root: &Path) -> Option<Self> {
        let git_dir = git_dir(host, root)?;
        let common_dir = common_dir(host, &git_dir).unwrap_or_else(|| git_dir.clone());
        if host.metadata(&common_dir.join("reftable")).is_ok() {
            return None;
        }

        let head_file = host.read_file(&git_dir.join("HEAD")).ok()?;
        let head = head_file.bytes;
        let mut files = BTreeMap::new();
        files.insert(git_dir.join("HEAD"), stamp_of(head_file.revision));

        for path in [
            common_dir.join("config"),
            common_dir.join("packed-refs"),
            git_dir.join("config.worktree"),
            git_dir.join("shallow"),
        ] {
            if let Ok(content) = host.read_file(&path) {
                files.insert(path, stamp_of(content.revision));
            }
        }

        let mut pending = vec![common_dir.join("refs")];
        if let Ok(entries) = host.read_dir(&git_dir.join("refs")) {
            pending.extend(
                entries
                    .into_iter()
                    .filter(|entry| entry.is_dir)
                    .map(|entry| entry.path),
            );
        }
        let mut walked = 0usize;
        while let Some(dir) = pending.pop() {
            let entries = host.read_dir(&dir).ok()?;
            for entry in entries {
                walked += 1;
                if walked > MAX_REF_FILES {
                    return None;
                }
                if entry.is_dir {
                    pending.push(entry.path);
                } else if let Ok(content) = host.read_file(&entry.path) {
                    files.insert(entry.path, stamp_of(content.revision));
                } else {
                    return None;
                }
            }
        }
        Some(Self { files, head })
    }

    /// True when nothing ref-facing changed since the stamp was captured.
    pub fn is_unchanged(&self, host: &dyn Host, root: &Path) -> bool {
        Self::capture(host, root).is_some_and(|fresh| &fresh == self)
    }
}

/// Git operation currently in progress (conflicts waiting for continue/abort).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Operation {
    Merge,
    Rebase,
    CherryPick,
    Revert,
}

impl Operation {
    /// Command name accepted by `git <name> --abort` / `--continue`.
    pub fn command(self) -> &'static str {
        match self {
            Self::Merge => "merge",
            Self::Rebase => "rebase",
            Self::CherryPick => "cherry-pick",
            Self::Revert => "revert",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Merge => "merge",
            Self::Rebase => "rebase",
            Self::CherryPick => "cherry-pick",
            Self::Revert => "revert",
        }
    }

    pub fn from_command(command: &str) -> Option<Self> {
        match command {
            "merge" => Some(Self::Merge),
            "rebase" => Some(Self::Rebase),
            "cherry-pick" => Some(Self::CherryPick),
            "revert" => Some(Self::Revert),
            _ => None,
        }
    }
}

/// Which operation is in progress, if any. Reads only `.git` marker files:
/// no subprocess, works for linked worktrees (markers live in the worktree git dir).
pub fn operation(host: &dyn Host, root: &Path) -> Option<Operation> {
    let git_dir = git_dir(host, root)?;
    let exists = |path: &Path| host.metadata(path).is_ok();
    if exists(&git_dir.join("rebase-merge")) || exists(&git_dir.join("rebase-apply")) {
        Some(Operation::Rebase)
    } else if exists(&git_dir.join("MERGE_HEAD")) {
        Some(Operation::Merge)
    } else if exists(&git_dir.join("CHERRY_PICK_HEAD")) {
        Some(Operation::CherryPick)
    } else if exists(&git_dir.join("REVERT_HEAD")) {
        Some(Operation::Revert)
    } else {
        None
    }
}

fn stamp_of(revision: host::FileRevision) -> FileStamp {
    FileStamp {
        len: revision.len,
        modified_ns: revision.modified_ns,
        content_hash: revision.content_hash,
    }
}

/// Resolve `.git` (directory, or a `gitdir: <path>` file for linked worktrees).
pub fn git_dir(host: &dyn Host, root: &Path) -> Option<PathBuf> {
    let dot_git = root.join(".git");
    let metadata = host.metadata(&dot_git).ok()?;
    if metadata.is_dir {
        return Some(dot_git);
    }
    let content = host.read_file(&dot_git).ok()?;
    let text = String::from_utf8_lossy(&content.bytes);
    let path = text.trim().strip_prefix("gitdir:")?.trim();
    let path = PathBuf::from(path);
    Some(if path.is_absolute() {
        path
    } else {
        root.join(path)
    })
}

/// Shared git dir for linked worktrees (`<git_dir>/commondir`).
pub fn common_dir(host: &dyn Host, git_dir: &Path) -> Option<PathBuf> {
    let content = host.read_file(&git_dir.join("commondir")).ok()?;
    let text = String::from_utf8_lossy(&content.bytes);
    let path = PathBuf::from(text.trim());
    Some(if path.is_absolute() {
        path
    } else {
        git_dir.join(path)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stamp_detects_ref_changes() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let git = |args: &[&str]| {
            std::process::Command::new("git")
                .current_dir(root)
                .args(args)
                .env("GIT_AUTHOR_NAME", "t")
                .env("GIT_AUTHOR_EMAIL", "t@example.com")
                .env("GIT_COMMITTER_NAME", "t")
                .env("GIT_COMMITTER_EMAIL", "t@example.com")
                .output()
        };
        if !git(&["init", "-q"])
            .map(|out| out.status.success())
            .unwrap_or(false)
        {
            return; // no git in this environment
        }
        std::fs::write(root.join("a.txt"), "one\n").unwrap();
        assert!(git(&["add", "-A"]).unwrap().status.success());
        assert!(git(&["commit", "-q", "-m", "init"])
            .unwrap()
            .status
            .success());

        let host = host::LocalHost::shared();
        let before = RefStamp::capture(host.as_ref(), root).expect("stamp on a plain checkout");
        assert!(before.is_unchanged(host.as_ref(), root));

        // A new branch writes a loose ref: the stamp must notice.
        assert!(git(&["branch", "other"]).unwrap().status.success());
        assert!(!before.is_unchanged(host.as_ref(), root));
    }
}
