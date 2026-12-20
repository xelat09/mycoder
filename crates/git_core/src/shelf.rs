//! Patch shelf: standalone patches under `<git-common-dir>/mycoder-shelf/`.
//!
//! Unlike the stash it never touches `refs/stash` or the index: a shelf entry is
//! just a `.patch` file that can be previewed, applied (optionally kept) or deleted.

use crate::command::{self, run};
use crate::stamp::{common_dir, git_dir};
use anyhow::{bail, ensure, Context as _, Result};
use host::Host;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

/// One shelved patch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShelfEntry {
    /// File stem (the identity used by the UI).
    pub name: String,
    pub path: PathBuf,
    pub bytes: u64,
    pub modified_ns: u128,
}

/// Directory holding shelf patches for this repository.
pub fn shelf_dir(host: &dyn Host, root: &Path) -> Result<PathBuf> {
    let git_dir = git_dir(host, root).context("not a git repository")?;
    let common = common_dir(host, &git_dir).unwrap_or(git_dir);
    Ok(common.join("mycoder-shelf"))
}

/// Every shelf entry, newest first.
pub fn list(host: &dyn Host, root: &Path) -> Result<Vec<ShelfEntry>> {
    let dir = shelf_dir(host, root)?;
    let Ok(entries) = host.read_dir(&dir) else {
        return Ok(Vec::new()); // no shelf yet
    };
    let mut shelf = Vec::new();
    for entry in entries {
        if entry.is_dir
            || entry
                .path
                .extension()
                .is_none_or(|extension| extension != "patch")
        {
            continue;
        }
        let Ok(metadata) = host.metadata(&entry.path) else {
            continue;
        };
        let name = entry
            .path
            .file_stem()
            .map(|stem| stem.to_string_lossy().to_string())
            .unwrap_or_default();
        if name.is_empty() {
            continue;
        }
        shelf.push(ShelfEntry {
            name,
            path: entry.path,
            bytes: metadata.len,
            modified_ns: metadata.modified_ns,
        });
    }
    shelf.sort_by_key(|entry| std::cmp::Reverse(entry.modified_ns));
    Ok(shelf)
}

/// Keep only a safe file stem: no separators, no traversal.
fn safe_name(name: &str) -> String {
    let cleaned: String = name
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' {
                ch
            } else {
                '-'
            }
        })
        .collect();
    let cleaned = cleaned.trim_matches('-');
    if cleaned.is_empty() {
        "shelf".to_string()
    } else {
        cleaned.chars().take(60).collect()
    }
}

/// Save `patch` as a shelf entry and return its name. Never overwrites: a
/// second entry with the same name gets a timestamp suffix.
pub fn save(host: &dyn Host, root: &Path, name: &str, patch: &str) -> Result<String> {
    ensure!(!patch.trim().is_empty(), "there is nothing to shelve");
    let dir = shelf_dir(host, root)?;
    let base = safe_name(name);
    let mut name = base.clone();
    let mut path = dir.join(format!("{name}.patch"));
    if host.metadata(&path).is_ok() {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.as_secs())
            .unwrap_or(0);
        name = format!("{base}-{stamp}");
        path = dir.join(format!("{name}.patch"));
    }
    host.write_file(&path, patch.as_bytes(), host::WriteCondition::Any)?;
    Ok(name)
}

/// Read a shelf entry's patch.
pub fn read(host: &dyn Host, root: &Path, name: &str) -> Result<String> {
    let path = entry_path(host, root, name)?;
    let content = host.read_file(&path)?;
    Ok(String::from_utf8_lossy(&content.bytes).into_owned())
}

fn entry_path(host: &dyn Host, root: &Path, name: &str) -> Result<PathBuf> {
    let entry = list(host, root)?
        .into_iter()
        .find(|entry| entry.name == name);
    match entry {
        Some(entry) => Ok(entry.path),
        None => bail!("shelf entry not found: {name}"),
    }
}

/// Apply a shelf patch to the working tree; `keep` leaves the entry in place.
pub fn apply(host: &dyn Host, root: &Path, name: &str, keep: bool) -> Result<()> {
    let path = entry_path(host, root, name)?;
    let output = run(
        host,
        root,
        &[
            "apply",
            "--whitespace=nowarn",
            path.to_string_lossy().as_ref(),
        ],
    )?;
    command::ensure_success(&output, "git apply failed")?;
    if !keep {
        remove(host, root, &path)?;
    }
    Ok(())
}

/// Delete a shelf entry.
pub fn delete(host: &dyn Host, root: &Path, name: &str) -> Result<()> {
    let path = entry_path(host, root, name)?;
    remove(host, root, &path)
}

/// The Host boundary has no delete operation, so remove through the shell
/// (the same policy as the temporary patch file in `ops`).
fn remove(host: &dyn Host, root: &Path, path: &Path) -> Result<()> {
    let output = host.run_command(
        &host::CommandSpec::new("rm", root).args(["-f", path.to_string_lossy().as_ref()]),
    )?;
    command::ensure_success(&output, "removing the shelf patch failed")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_sanitized() {
        assert_eq!(safe_name("fix: login/flow"), "fix--login-flow");
        assert_eq!(safe_name("../../etc/passwd"), "etc-passwd");
        assert_eq!(safe_name(""), "shelf");
        assert_eq!(safe_name("a".repeat(100).as_str()).len(), 60);
    }

    #[test]
    fn saves_lists_reads_and_deletes() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let git = |args: &[&str]| {
            std::process::Command::new("git")
                .current_dir(root)
                .args(args)
                .output()
                .map(|output| output.status.success())
                .unwrap_or(false)
        };
        if !git(&["init", "-q"]) {
            return; // no git in this environment
        }
        let host = host::LocalHost::shared();
        let patch =
            "diff --git a/a.txt b/a.txt\n--- a/a.txt\n+++ b/a.txt\n@@ -1 +1 @@\n-one\n+two\n";
        let name = save(host.as_ref(), root, "wip: a", patch).unwrap();
        assert_eq!(name, "wip--a");
        let entries = list(host.as_ref(), root).unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(read(host.as_ref(), root, &name).unwrap(), patch);
        // A second save with the same name keeps both.
        let second = save(host.as_ref(), root, "wip: a", patch).unwrap();
        assert_ne!(second, name);
        assert_eq!(list(host.as_ref(), root).unwrap().len(), 2);
        delete(host.as_ref(), root, &name).unwrap();
        assert_eq!(list(host.as_ref(), root).unwrap().len(), 1);
    }
}
