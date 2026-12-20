//! `git status` reading and parsing.
//!
//! One `git status --porcelain=v2 --branch -z` call yields the branch, its
//! upstream and ahead/behind counts, the dirty flag and every staged / unstaged /
//! untracked / conflicted path. The UI used to run three separate status-like
//! commands per refresh; this is the single replacement.

use crate::command::{self, run, run_cancellable};
use crate::types::{BranchState, StatusKind, WorkingChange, WorkingSnapshot};
use anyhow::Result;
use host::Host;
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

/// What to do with untracked directories.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Untracked {
    /// List every untracked file (`--untracked-files=all`), matching the explorer.
    All,
    /// One entry per untracked directory (`--untracked-files=normal`), cheaper on huge trees.
    Normal,
    /// Ignore untracked files entirely.
    No,
}

impl Untracked {
    fn flag(self) -> &'static str {
        match self {
            Self::All => "--untracked-files=all",
            Self::Normal => "--untracked-files=normal",
            Self::No => "--untracked-files=no",
        }
    }
}

/// Read the working-tree snapshot of the repository containing `dir`.
pub fn read(host: &dyn Host, dir: &Path) -> Result<WorkingSnapshot> {
    let root = repository_root(host, dir).unwrap_or_else(|| dir.to_path_buf());
    read_at(host, &root, Untracked::All)
}

/// Read the snapshot inside an already-resolved repository root.
pub fn read_at(host: &dyn Host, root: &Path, untracked: Untracked) -> Result<WorkingSnapshot> {
    let output = run(
        host,
        root,
        &[
            "--no-optional-locks",
            "status",
            "--porcelain=v2",
            "--branch",
            untracked.flag(),
            "-z",
        ],
    )?;
    command::ensure_success(&output, "git status failed")?;
    Ok(parse(&output.stdout, root))
}

/// Cancellable variant for superseded UI reads.
pub fn read_at_cancellable(
    host: &dyn Host,
    root: &Path,
    untracked: Untracked,
    cancel: &AtomicBool,
) -> Result<Option<WorkingSnapshot>> {
    let Some(output) = run_cancellable(
        host,
        root,
        &[
            "--no-optional-locks",
            "status",
            "--porcelain=v2",
            "--branch",
            untracked.flag(),
            "-z",
        ],
        cancel,
    )?
    else {
        return Ok(None);
    };
    command::ensure_success(&output, "git status failed")?;
    Ok(Some(parse(&output.stdout, root)))
}

/// Repository root (`git rev-parse --show-toplevel`). `None` outside a repo.
pub fn repository_root(host: &dyn Host, dir: &Path) -> Option<PathBuf> {
    let output = run(host, dir, &["rev-parse", "--show-toplevel"]).ok()?;
    if !output.success() {
        return None;
    }
    let path = String::from_utf8_lossy(&output.stdout).trim().to_string();
    (!path.is_empty()).then(|| PathBuf::from(path))
}

/// Parse porcelain v2 output (NUL terminated). Pure function, unit tested.
pub fn parse(bytes: &[u8], root: &Path) -> WorkingSnapshot {
    let mut snapshot = WorkingSnapshot::default();
    let mut fields = bytes.split(|byte| *byte == 0).peekable();

    while let Some(field) = fields.next() {
        if field.is_empty() {
            continue;
        }
        match field[0] {
            b'#' => parse_header(field, &mut snapshot.branch),
            b'1' => {
                if let Some(change) = parse_ordinary(field, root, 9) {
                    snapshot.changes.push(change);
                }
            }
            b'2' => {
                // Rename/copy: `<fields> <Xscore> <path>` then a second NUL chunk with the source path.
                let orig = fields.next().map(|path| root.join(path_from_bytes(path)));
                if let Some(mut change) = parse_ordinary(field, root, 10) {
                    change.orig_path = orig;
                    snapshot.changes.push(change);
                }
            }
            b'u' => {
                if let Some(change) = parse_unmerged(field, root) {
                    snapshot.changes.push(change);
                }
            }
            b'?' => {
                let path = root.join(path_from_bytes(&field[2..]));
                snapshot.changes.push(WorkingChange {
                    path,
                    staged: None,
                    unstaged: Some(StatusKind::Untracked),
                    orig_path: None,
                });
            }
            // `!` ignored entries are not requested, and unknown record types are skipped.
            _ => {}
        }
    }
    snapshot
}

fn parse_header(field: &[u8], branch: &mut BranchState) {
    let text = String::from_utf8_lossy(&field[2..]);
    let mut parts = text.splitn(2, ' ');
    let key = parts.next().unwrap_or_default();
    let value = parts.next().unwrap_or_default().trim();
    match key {
        "branch.oid" => match value {
            "(initial)" => branch.unborn = true,
            value if !value.is_empty() => branch.oid = Some(value.to_string()),
            _ => {}
        },
        "branch.head" => match value {
            "(detached)" => branch.head = None,
            value if !value.is_empty() => branch.head = Some(value.to_string()),
            _ => {}
        },
        "branch.upstream" => {
            branch.upstream = (!value.is_empty()).then(|| value.to_string());
        }
        "branch.ab" => {
            for part in value.split_whitespace() {
                if let Some(count) = part.strip_prefix('+') {
                    branch.ahead = count.parse().unwrap_or(0);
                } else if let Some(count) = part.strip_prefix('-') {
                    branch.behind = count.parse().unwrap_or(0);
                }
            }
        }
        _ => {}
    }
}

/// `1 <XY> <sub> <mH> <mI> <mW> <hH> <hI> <path>` (9 fields before the path);
/// `2` adds a rename score (`10` fields before the path).
fn parse_ordinary(field: &[u8], root: &Path, field_count: usize) -> Option<WorkingChange> {
    let mut parts = field.splitn(field_count, |byte| *byte == b' ');
    parts.next()?; // record type
    let xy = parts.next()?;
    for _ in 0..field_count - 3 {
        parts.next()?;
    }
    let path = parts.next()?;
    let (x, y) = (
        xy.first().copied().unwrap_or(b'.'),
        xy.get(1).copied().unwrap_or(b'.'),
    );
    let (staged, unstaged) = classify(x, y);
    if staged.is_none() && unstaged.is_none() {
        return None;
    }
    Some(WorkingChange {
        path: root.join(path_from_bytes(path)),
        staged,
        unstaged,
        orig_path: None,
    })
}

/// `u <XY> <sub> <m1> <m2> <m3> <mW> <h1> <h2> <h3> <path>`
fn parse_unmerged(field: &[u8], root: &Path) -> Option<WorkingChange> {
    let path = field.splitn(11, |byte| *byte == b' ').nth(10)?;
    Some(WorkingChange {
        path: root.join(path_from_bytes(path)),
        staged: Some(StatusKind::Conflicted),
        unstaged: Some(StatusKind::Conflicted),
        orig_path: None,
    })
}

/// Split porcelain XY into index / worktree statuses.
pub fn classify(x: u8, y: u8) -> (Option<StatusKind>, Option<StatusKind>) {
    if x == b'?' && y == b'?' {
        return (None, Some(StatusKind::Untracked));
    }
    if x == b'!' || y == b'!' {
        return (None, None);
    }
    if x == b'U' || y == b'U' || (x == b'A' && y == b'A') || (x == b'D' && y == b'D') {
        return (Some(StatusKind::Conflicted), Some(StatusKind::Conflicted));
    }
    (kind(x), kind(y))
}

fn kind(byte: u8) -> Option<StatusKind> {
    match byte {
        b'.' | b' ' => None,
        b'A' => Some(StatusKind::Added),
        b'D' => Some(StatusKind::Deleted),
        b'?' => Some(StatusKind::Untracked),
        b'U' => Some(StatusKind::Conflicted),
        // M / R / C / T all read as a modification in the UI.
        _ => Some(StatusKind::Modified),
    }
}

#[cfg(unix)]
fn path_from_bytes(bytes: &[u8]) -> PathBuf {
    use std::os::unix::ffi::OsStrExt as _;
    PathBuf::from(OsStr::from_bytes(bytes))
}

#[cfg(not(unix))]
fn path_from_bytes(bytes: &[u8]) -> PathBuf {
    PathBuf::from(String::from_utf8_lossy(bytes).into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse_str(text: &str) -> WorkingSnapshot {
        parse(text.as_bytes(), Path::new("/repo"))
    }

    #[test]
    fn reads_branch_upstream_and_counts() {
        let snapshot = parse_str(
            "# branch.oid 0123456789abcdef\0# branch.head main\0\
             # branch.upstream origin/main\0# branch.ab +2 -3\0",
        );
        assert_eq!(snapshot.branch.head.as_deref(), Some("main"));
        assert_eq!(snapshot.branch.oid.as_deref(), Some("0123456789abcdef"));
        assert_eq!(snapshot.branch.upstream.as_deref(), Some("origin/main"));
        assert_eq!((snapshot.branch.ahead, snapshot.branch.behind), (2, 3));
        assert!(!snapshot.branch.unborn);
        assert!(!snapshot.dirty());
    }

    #[test]
    fn detached_and_unborn_head() {
        let detached = parse_str("# branch.oid abc\0# branch.head (detached)\0");
        assert_eq!(detached.branch.head, None);
        let unborn = parse_str("# branch.oid (initial)\0# branch.head main\0");
        assert!(unborn.branch.unborn);
        assert_eq!(unborn.branch.oid, None);
    }

    #[test]
    fn ordinary_entries_keep_both_sides() {
        // "1 MM N... 100644 100644 100644 hash hash src/lib.rs"
        let snapshot = parse_str(
            "1 MM N... 100644 100644 100644 aaaaaaa bbbbbbb src/lib.rs\0\
             1 .M N... 100644 100644 100644 aaaaaaa aaaaaaa README.md\0\
             1 A. N... 000000 100644 100644 0000000 aaaaaaa new.txt\0",
        );
        assert_eq!(snapshot.changes.len(), 3);
        assert_eq!(snapshot.changes[0].path, PathBuf::from("/repo/src/lib.rs"));
        assert_eq!(snapshot.changes[0].staged, Some(StatusKind::Modified));
        assert_eq!(snapshot.changes[0].unstaged, Some(StatusKind::Modified));
        assert_eq!(snapshot.changes[1].staged, None);
        assert_eq!(snapshot.changes[1].unstaged, Some(StatusKind::Modified));
        assert_eq!(snapshot.changes[2].staged, Some(StatusKind::Added));
        assert_eq!(snapshot.changes[2].unstaged, None);
        assert_eq!(snapshot.staged_count(), 2);
        assert_eq!(snapshot.unstaged_count(), 2);
    }

    #[test]
    fn rename_entry_consumes_the_second_path_chunk() {
        // "2 R. N... 100644 100644 100644 hash hash R100 new_name\0old_name\0"
        let snapshot = parse_str(
            "2 R. N... 100644 100644 100644 aaaaaaa bbbbbbb R100 src/new.rs\0src/old.rs\0\
             ? scratch.txt\0",
        );
        assert_eq!(snapshot.changes.len(), 2);
        assert_eq!(snapshot.changes[0].path, PathBuf::from("/repo/src/new.rs"));
        assert_eq!(
            snapshot.changes[0].orig_path.as_deref(),
            Some(Path::new("/repo/src/old.rs"))
        );
        assert_eq!(snapshot.changes[1].unstaged, Some(StatusKind::Untracked));
    }

    #[test]
    fn unmerged_entries_are_conflicts() {
        // "u UU N... 100644 100644 100644 100644 h1 h2 h3 conflict.txt"
        let snapshot =
            parse_str("u UU N... 100644 100644 100644 100644 aaa bbb ccc conflict.txt\0");
        assert_eq!(snapshot.changes.len(), 1);
        assert_eq!(snapshot.changes[0].staged, Some(StatusKind::Conflicted));
        assert_eq!(snapshot.changes[0].unstaged, Some(StatusKind::Conflicted));
    }

    #[test]
    fn ignored_entries_are_skipped() {
        let snapshot = parse_str("! target/\0");
        assert!(snapshot.changes.is_empty());
    }

    /// End-to-end read against a real repository (skipped when git is missing).
    #[test]
    fn reads_a_real_repository() {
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
        std::fs::write(root.join("a.txt"), "two\n").unwrap();
        std::fs::write(root.join("new.txt"), "new\n").unwrap();

        let host = host::LocalHost::shared();
        let snapshot = read_at(host.as_ref(), root, Untracked::All).unwrap();
        assert!(snapshot.branch.head.is_some(), "branch is read");
        assert!(snapshot.branch.oid.is_some(), "HEAD oid is read");
        assert!(
            snapshot
                .changes
                .iter()
                .any(|change| change.path.ends_with("a.txt")
                    && change.unstaged == Some(StatusKind::Modified)),
            "modified file: {:?}",
            snapshot.changes
        );
        assert!(
            snapshot
                .changes
                .iter()
                .any(|change| change.path.ends_with("new.txt")
                    && change.unstaged == Some(StatusKind::Untracked)),
            "untracked file: {:?}",
            snapshot.changes
        );
    }
}
