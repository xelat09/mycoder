//! Working-tree and commit diffs.

use crate::command::{self, run, stdout_text};
use anyhow::Result;
use host::Host;
use std::path::Path;

/// Diff of one working-tree file. `staged` compares HEAD with the index,
/// otherwise the index with the worktree.
pub fn working_file(host: &dyn Host, root: &Path, path: &Path, staged: bool) -> Result<String> {
    working_file_with_context(host, root, path, staged, 8)
}

/// Same as [`working_file`] with an explicit amount of context lines (the
/// viewer's "more context" action re-reads with a larger value).
pub fn working_file_with_context(
    host: &dyn Host,
    root: &Path,
    path: &Path,
    staged: bool,
    context: usize,
) -> Result<String> {
    let path = path.to_string_lossy();
    let unified = format!("--unified={}", context.clamp(0, 200));
    let mut args = vec![
        "--no-optional-locks".to_string(),
        "diff".to_string(),
        unified,
        "--no-color".to_string(),
        "--no-ext-diff".to_string(),
    ];
    if staged {
        args.push("--cached".to_string());
    }
    args.extend(["--".to_string(), path.to_string()]);
    let refs: Vec<&str> = args.iter().map(String::as_str).collect();
    let output = run(host, root, &refs)?;
    command::ensure_success(&output, "git diff failed")?;
    Ok(stdout_text(&output))
}

/// Whole working tree against HEAD (what a commit would record).
pub fn working_patch(host: &dyn Host, root: &Path) -> Result<String> {
    let output = run(
        host,
        root,
        &[
            "--no-optional-locks",
            "diff",
            "--unified=8",
            "HEAD",
            "--no-color",
            "--no-ext-diff",
        ],
    )?;
    command::ensure_success(&output, "git diff failed")?;
    Ok(stdout_text(&output))
}

/// Contents of an untracked file (there is no Git diff for it).
pub fn untracked_file(host: &dyn Host, path: &Path) -> Result<String> {
    let content = host.read_file(path)?;
    Ok(String::from_utf8_lossy(&content.bytes).into_owned())
}

/// Diff between two revisions for one path (used by the review tab and the
/// commit detail view).
pub fn between(
    host: &dyn Host,
    root: &Path,
    from: &str,
    to: &str,
    path: Option<&Path>,
) -> Result<String> {
    let mut args = vec![
        "--no-optional-locks",
        "diff",
        "--unified=8",
        "--no-color",
        "--no-ext-diff",
        from,
        to,
    ];
    let path = path.map(|path| path.to_string_lossy().into_owned());
    if let Some(path) = &path {
        args.extend(["--", path.as_str()]);
    }
    let output = run(host, root, &args)?;
    command::ensure_success(&output, "git diff failed")?;
    Ok(stdout_text(&output))
}

/// Raw contents of `path` at `rev` (`HEAD`, `:0` for the index, `oid^`, ...).
/// Binary-safe: returns stdout bytes, not text. `None` when the path is absent.
pub fn file_at(host: &dyn Host, root: &Path, rev: &str, path: &Path) -> Result<Option<Vec<u8>>> {
    if rev.is_empty() || rev.starts_with('-') {
        return Ok(None);
    }
    let relative = path.strip_prefix(root).unwrap_or(path);
    let spec = format!("{rev}:./{}", relative.to_string_lossy());
    let output = run(host, root, &["--no-optional-locks", "show", spec.as_str()])?;
    Ok(output.success().then_some(output.stdout))
}

/// One stage of a conflicted file: `1` base, `2` ours, `3` theirs, `0` the
/// index. Unlike [`file_at`], the path is repo-relative (that is what Git's
/// `:<stage>:<path>` syntax expects).
pub fn conflict_side(
    host: &dyn Host,
    root: &Path,
    path: &Path,
    stage: u8,
) -> Result<Option<Vec<u8>>> {
    let relative = path.strip_prefix(root).unwrap_or(path);
    let spec = format!(":{stage}:{}", relative.to_string_lossy());
    let output = run(host, root, &["--no-optional-locks", "show", spec.as_str()])?;
    Ok(output.success().then_some(output.stdout))
}

/// Combined patch of several commits in one Git process (`git show --patch`).
/// Used by the multi-commit selection: it is an aggregate of the selected
/// commits, not a true net diff between two endpoints.
pub fn commits_patch(host: &dyn Host, root: &Path, oids: &[String]) -> Result<String> {
    // Never forward arbitrary text as a revision (option injection / refs).
    let valid: Vec<&str> = oids
        .iter()
        .map(String::as_str)
        .filter(|oid| (7..=64).contains(&oid.len()) && oid.chars().all(|ch| ch.is_ascii_hexdigit()))
        .collect();
    if valid.is_empty() {
        return Ok(String::new());
    }
    let mut args = vec![
        "--no-optional-locks",
        "show",
        "--format=",
        "--patch",
        "--no-color",
        "--no-ext-diff",
    ];
    args.extend(valid);
    args.push("--");
    let output = run(host, root, &args)?;
    command::ensure_success(&output, "git show failed")?;
    Ok(stdout_text(&output))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn context_size_changes_the_patch() {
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
                .map(|output| output.status.success())
                .unwrap_or(false)
        };
        if !git(&["init", "-q"]) {
            return; // no git in this environment
        }
        let text: String = (1..=30).map(|i| format!("line {i}\n")).collect();
        std::fs::write(root.join("a.txt"), &text).unwrap();
        assert!(git(&["add", "-A"]) && git(&["commit", "-qm", "init"]));
        std::fs::write(
            root.join("a.txt"),
            text.replace("line 15\n", "line 15 changed\n"),
        )
        .unwrap();

        let host = host::LocalHost::shared();
        let path = root.join("a.txt");
        let small = working_file_with_context(host.as_ref(), root, &path, false, 2).unwrap();
        let large = working_file_with_context(host.as_ref(), root, &path, false, 8).unwrap();
        assert!(large.lines().count() > small.lines().count());
        assert!(large.contains("line 8") && !small.contains("line 8"));
    }
}
