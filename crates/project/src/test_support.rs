//! Helpers shared by the crate's module tests.

use std::path::{Path, PathBuf};

pub(crate) fn scratch(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("mycoder_project_{}_{}", tag, std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    dir
}

/// Temporary repo for tests (`None` = skip when git is missing). Hooks are placed in `hooks/`
/// (pointed to by repo-local `core.hooksPath` = independent of the user's global config).
pub(crate) fn hook_repo(tag: &str) -> Option<PathBuf> {
    let root = scratch(tag);
    std::fs::create_dir_all(root.join("hooks")).ok()?;
    let git = |args: &[&str]| {
        child_process::command("git")
            .current_dir(&root)
            .args(args)
            .output()
            .ok()
            .filter(|output| output.status.success())
    };
    git(&["init", "-q"])?;
    for (key, value) in [
        ("user.email", "t@example.com"),
        ("user.name", "tester"),
        ("core.autocrlf", "false"),
        ("commit.gpgsign", "false"),
        ("core.hooksPath", "hooks"),
    ] {
        git(&["config", key, value])?;
    }
    Some(root)
}

/// Write an executable hook (unix only; Windows Git runs sh but handles permissions differently).
#[cfg(unix)]
pub(crate) fn write_hook(root: &Path, name: &str, body: &str) {
    use std::os::unix::fs::PermissionsExt as _;
    let path = root.join("hooks").join(name);
    std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

// Only the hook-running tests (`#[cfg(unix)]`) use this; don't make it unused under Windows `-D warnings`.
#[cfg(unix)]
pub(crate) fn commit_count(root: &Path) -> usize {
    let output = child_process::command("git")
        .current_dir(root)
        .args(["rev-list", "--count", "HEAD"])
        .output()
        .unwrap();
    String::from_utf8_lossy(&output.stdout)
        .trim()
        .parse()
        .unwrap_or(0)
}
