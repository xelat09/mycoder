//! Write operations: staging, commits, sync, branches, worktrees, stashes and
//! in-progress operations.
//!
//! All of them go through [`command`] so hardening / hook policy stays in one
//! place, and all report Git's own stderr on failure.

use crate::command::{self, run, run_network, run_user_action};
use anyhow::{Context as _, Result};
use host::Host;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

fn finish(host: &dyn Host, root: &Path, parts: Vec<String>, user_action: bool) -> Result<()> {
    let refs: Vec<&str> = parts.iter().map(String::as_str).collect();
    let output = if user_action {
        run_user_action(host, root, &refs)?
    } else {
        run(host, root, &refs)?
    };
    command::ensure_success(&output, "git command failed")
}

fn finish_network(host: &dyn Host, root: &Path, parts: Vec<String>) -> Result<()> {
    let refs: Vec<&str> = parts.iter().map(String::as_str).collect();
    let output = run_network(host, root, &refs)?;
    command::ensure_success(&output, "git command failed")
}

fn with_paths(mut parts: Vec<String>, paths: &[PathBuf]) -> Vec<String> {
    parts.push("--".to_string());
    parts.extend(paths.iter().map(|path| path.to_string_lossy().into_owned()));
    parts
}

// ── index ──

pub fn stage(host: &dyn Host, root: &Path, paths: &[PathBuf]) -> Result<()> {
    finish(host, root, with_paths(vec!["add".into()], paths), false)
}

pub fn stage_all(host: &dyn Host, root: &Path) -> Result<()> {
    finish(host, root, vec!["add".into(), "-A".into()], false)
}

pub fn unstage(host: &dyn Host, root: &Path, paths: &[PathBuf]) -> Result<()> {
    finish(
        host,
        root,
        with_paths(vec!["restore".into(), "--staged".into()], paths),
        false,
    )
}

pub fn unstage_all(host: &dyn Host, root: &Path) -> Result<()> {
    finish(
        host,
        root,
        vec!["restore".into(), "--staged".into(), ".".into()],
        false,
    )
}

/// Throw away worktree changes. Untracked files are removed with `git clean`
/// (the `Host` boundary has no delete operation).
pub fn discard(host: &dyn Host, root: &Path, path: &Path, untracked: bool) -> Result<()> {
    if untracked {
        finish(
            host,
            root,
            with_paths(
                vec!["clean".into(), "-f".into(), "-d".into()],
                &[path.to_path_buf()],
            ),
            false,
        )
    } else {
        finish(
            host,
            root,
            with_paths(vec!["restore".into()], &[path.to_path_buf()]),
            false,
        )
    }
}

/// Apply a patch (hunk / partial staging) to the index only.
pub fn apply_to_index(host: &dyn Host, root: &Path, patch: &[u8]) -> Result<()> {
    apply_patch_to_index(host, root, patch, false)
}

/// Reverse-apply a patch to the index (unstage a hunk that is already staged).
pub fn apply_to_index_reverse(host: &dyn Host, root: &Path, patch: &[u8]) -> Result<()> {
    apply_patch_to_index(host, root, patch, true)
}

fn apply_patch_to_index(host: &dyn Host, root: &Path, patch: &[u8], reverse: bool) -> Result<()> {
    // `git apply --cached` needs stdin, which the Host command API does not carry.
    // Write the patch to a temp file under the repo's git dir and apply it from there.
    let git_dir = crate::stamp::git_dir(host, root).unwrap_or_else(|| root.to_path_buf());
    let path = git_dir.join(format!("mycoder-hunk-{}.patch", std::process::id()));
    host.write_file(&path, patch, host::WriteCondition::Any)?;
    let mut parts = vec!["apply".to_string(), "--cached".to_string()];
    if reverse {
        parts.push("--reverse".to_string());
    }
    parts.push(path.to_string_lossy().into_owned());
    let result = finish(host, root, parts, false);
    let _ = host.run_command(
        &host::CommandSpec::new("rm", root).args(["-f", path.to_string_lossy().as_ref()]),
    );
    result
}

// ── commits ──

pub fn commit(host: &dyn Host, root: &Path, message: &str, amend: bool) -> Result<()> {
    let mut parts = vec!["commit".to_string()];
    if amend {
        parts.push("--amend".to_string());
    }
    parts.extend(["-m".to_string(), message.to_string()]);
    finish(host, root, parts, true)
}

// ── sync ──

pub fn fetch(host: &dyn Host, root: &Path) -> Result<()> {
    finish_network(host, root, vec!["fetch".into()])
}

pub fn pull(host: &dyn Host, root: &Path) -> Result<()> {
    finish_network(host, root, vec!["pull".into()])
}

/// How `git pull` integrates upstream commits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PullStrategy {
    FastForwardOnly,
    Merge,
    Rebase,
}

impl PullStrategy {
    pub fn parse(value: &str) -> Self {
        match value {
            "ff" | "ff-only" => Self::FastForwardOnly,
            "rebase" => Self::Rebase,
            _ => Self::Merge,
        }
    }
}

pub fn pull_with(host: &dyn Host, root: &Path, strategy: PullStrategy) -> Result<()> {
    let mut parts = vec!["pull".to_string()];
    match strategy {
        PullStrategy::FastForwardOnly => parts.push("--ff-only".into()),
        PullStrategy::Merge => parts.push("--no-rebase".into()),
        PullStrategy::Rebase => {
            parts.extend(["--rebase".to_string(), "--autostash".to_string()]);
        }
    }
    finish_network(host, root, parts)
}

pub fn push(host: &dyn Host, root: &Path) -> Result<()> {
    finish_network(host, root, vec!["push".into()])
}

/// Safe force push: refuses when the remote moved since the last fetch.
pub fn push_force_with_lease(host: &dyn Host, root: &Path) -> Result<()> {
    finish_network(host, root, vec!["push".into(), "--force-with-lease".into()])
}

/// Streaming variants: the caller can read Git's progress from `live` while
/// the command runs (fetch / pull / push are the slow network ones).
fn finish_live(
    host: &dyn Host,
    root: &Path,
    parts: Vec<String>,
    cancel: &AtomicBool,
    live: &host::LiveOutput,
) -> Result<()> {
    let refs: Vec<&str> = parts.iter().map(String::as_str).collect();
    let output = crate::command::run_streaming(host, root, &refs, cancel, live)?;
    anyhow::ensure!(!output.cancelled, "git {} was cancelled", refs.join(" "));
    anyhow::ensure!(
        output.status_code == Some(0),
        "git {} failed",
        refs.join(" ")
    );
    Ok(())
}

pub fn fetch_live(
    host: &dyn Host,
    root: &Path,
    cancel: &AtomicBool,
    live: &host::LiveOutput,
) -> Result<()> {
    finish_live(host, root, vec!["fetch".into()], cancel, live)
}

pub fn pull_live(
    host: &dyn Host,
    root: &Path,
    strategy: Option<PullStrategy>,
    cancel: &AtomicBool,
    live: &host::LiveOutput,
) -> Result<()> {
    let mut parts = vec!["pull".to_string()];
    match strategy {
        Some(PullStrategy::FastForwardOnly) => parts.push("--ff-only".into()),
        Some(PullStrategy::Merge) => parts.push("--no-rebase".into()),
        Some(PullStrategy::Rebase) => {
            parts.extend(["--rebase".to_string(), "--autostash".to_string()]);
        }
        None => {}
    }
    finish_live(host, root, parts, cancel, live)
}

pub fn push_live(
    host: &dyn Host,
    root: &Path,
    force_with_lease: bool,
    cancel: &AtomicBool,
    live: &host::LiveOutput,
) -> Result<()> {
    let mut parts = vec!["push".to_string()];
    if force_with_lease {
        parts.push("--force-with-lease".into());
    }
    finish_live(host, root, parts, cancel, live)
}

/// Push the current branch's upstream ref up to `oid` (fast-forward only: Git
/// rejects it when the remote moved past the commit).
pub fn push_up_to(host: &dyn Host, root: &Path, oid: &str) -> Result<()> {
    anyhow::ensure!(
        (7..=64).contains(&oid.len()) && oid.chars().all(|ch| ch.is_ascii_hexdigit()),
        "invalid commit id"
    );
    let upstream = run(host, root, &["rev-parse", "--symbolic-full-name", "@{u}"])?;
    anyhow::ensure!(upstream.success(), "this branch has no upstream");
    let upstream = String::from_utf8_lossy(&upstream.stdout).trim().to_string();
    let rest = upstream
        .strip_prefix("refs/remotes/")
        .ok_or_else(|| anyhow::anyhow!("unexpected upstream: {upstream}"))?;
    let (remote, branch) = rest
        .split_once('/')
        .ok_or_else(|| anyhow::anyhow!("unexpected upstream: {upstream}"))?;
    finish_network(
        host,
        root,
        vec![
            "push".into(),
            remote.to_string(),
            format!("{oid}:refs/heads/{branch}"),
        ],
    )
}

pub fn push_set_upstream(host: &dyn Host, root: &Path) -> Result<()> {
    finish_network(
        host,
        root,
        vec!["push".into(), "-u".into(), "origin".into(), "HEAD".into()],
    )
}

// ── branches ──

pub fn create_branch(host: &dyn Host, root: &Path, name: &str) -> Result<()> {
    finish(host, root, vec!["branch".into(), name.to_string()], false)
}

pub fn switch_branch(host: &dyn Host, root: &Path, name: &str) -> Result<()> {
    finish(host, root, vec!["switch".into(), name.to_string()], true)
}

/// Create a branch and check it out in one step (`git switch -c`).
pub fn create_and_switch_branch(host: &dyn Host, root: &Path, name: &str) -> Result<()> {
    finish(
        host,
        root,
        vec!["switch".into(), "-c".into(), name.to_string()],
        true,
    )
}

pub fn delete_branch(host: &dyn Host, root: &Path, name: &str, force: bool) -> Result<()> {
    finish(
        host,
        root,
        vec![
            "branch".into(),
            if force { "-D" } else { "-d" }.into(),
            name.to_string(),
        ],
        false,
    )
}

/// Check out a tag's commit (detached HEAD).
pub fn checkout_tag(host: &dyn Host, root: &Path, tag: &str) -> Result<()> {
    finish(
        host,
        root,
        vec!["switch".into(), "--detach".into(), tag.to_string()],
        true,
    )
}

pub fn delete_tag(host: &dyn Host, root: &Path, tag: &str) -> Result<()> {
    finish(
        host,
        root,
        vec!["tag".into(), "-d".into(), tag.to_string()],
        false,
    )
}

/// Lightweight tag at a commit.
pub fn create_tag(host: &dyn Host, root: &Path, name: &str, oid: &str) -> Result<()> {
    anyhow::ensure!(
        !name.is_empty() && !name.starts_with('-') && !name.chars().any(char::is_whitespace),
        "invalid tag name"
    );
    anyhow::ensure!(
        (7..=64).contains(&oid.len()) && oid.chars().all(|ch| ch.is_ascii_hexdigit()),
        "invalid commit id"
    );
    finish(
        host,
        root,
        vec!["tag".into(), name.to_string(), oid.to_string()],
        false,
    )
}

/// Push one tag to the upstream remote (or `origin`).
pub fn push_tag(host: &dyn Host, root: &Path, tag: &str) -> Result<()> {
    anyhow::ensure!(!tag.is_empty() && !tag.starts_with('-'), "invalid tag name");
    let remote = upstream_remote(host, root).unwrap_or_else(|| "origin".to_string());
    finish_network(host, root, vec!["push".into(), remote, tag.to_string()])
}

/// Remote of the current branch's upstream, when there is one.
fn upstream_remote(host: &dyn Host, root: &Path) -> Option<String> {
    let output = run(host, root, &["rev-parse", "--symbolic-full-name", "@{u}"]).ok()?;
    if !output.success() {
        return None;
    }
    let upstream = String::from_utf8_lossy(&output.stdout).trim().to_string();
    let rest = upstream.strip_prefix("refs/remotes/")?;
    rest.split('/').next().map(str::to_string)
}

/// Resolve a conflicted file by taking one side (`git checkout --ours|--theirs`).
/// The caller stages the file afterwards.
pub fn checkout_side(host: &dyn Host, root: &Path, path: &Path, ours: bool) -> Result<()> {
    finish(
        host,
        root,
        vec![
            "checkout".into(),
            if ours { "--ours" } else { "--theirs" }.into(),
            "--".into(),
            path.to_string_lossy().into_owned(),
        ],
        false,
    )
}

pub fn merge(host: &dyn Host, root: &Path, name: &str) -> Result<()> {
    finish(host, root, vec!["merge".into(), name.to_string()], true)
}

pub fn rebase(host: &dyn Host, root: &Path, onto: &str) -> Result<()> {
    finish(
        host,
        root,
        vec!["rebase".into(), "--autostash".into(), onto.to_string()],
        true,
    )
}

/// Interactive rebase driven by a todo list `(action, oid)` in oldest-first
/// order. The todo is written to the git dir and fed to Git through a
/// `sequence.editor` that copies it over the generated one; `GIT_EDITOR=true`
/// (set by the command layer) accepts the default combined messages.
pub fn interactive_rebase(
    host: &dyn Host,
    root: &Path,
    upstream: &str,
    todo: &[(String, String)],
) -> Result<()> {
    anyhow::ensure!(
        !upstream.is_empty() && !upstream.starts_with('-'),
        "invalid upstream"
    );
    let git_dir = crate::stamp::git_dir(host, root).context("not a git repository")?;
    let mut text = String::new();
    for (action, oid) in todo {
        anyhow::ensure!(
            ["pick", "squash", "fixup", "drop"].contains(&action.as_str()),
            "unknown rebase action: {action}"
        );
        anyhow::ensure!(
            (7..=64).contains(&oid.len()) && oid.chars().all(|ch| ch.is_ascii_hexdigit()),
            "invalid commit id"
        );
        text.push_str(action);
        text.push(' ');
        text.push_str(oid);
        text.push('\n');
    }
    let path = git_dir.join("mycoder-rebase-todo");
    host.write_file(&path, text.as_bytes(), host::WriteCondition::Any)?;
    let sequence = format!("sequence.editor=cp {}", path.display());
    finish(
        host,
        root,
        vec![
            "-c".into(),
            sequence,
            "rebase".into(),
            "-i".into(),
            upstream.to_string(),
        ],
        true,
    )
}

pub fn cherry_pick(host: &dyn Host, root: &Path, oid: &str) -> Result<()> {
    finish(
        host,
        root,
        vec!["cherry-pick".into(), oid.to_string()],
        true,
    )
}

/// Revert one commit without opening the editor (`--no-edit`).
pub fn revert(host: &dyn Host, root: &Path, oid: &str) -> Result<()> {
    finish(
        host,
        root,
        vec!["revert".into(), "--no-edit".into(), oid.to_string()],
        true,
    )
}

/// Where HEAD (and the index / worktree) move on reset.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResetMode {
    Soft,
    Mixed,
    Hard,
}

impl ResetMode {
    pub fn flag(self) -> &'static str {
        match self {
            Self::Soft => "--soft",
            Self::Mixed => "--mixed",
            Self::Hard => "--hard",
        }
    }

    pub fn parse(value: &str) -> Self {
        match value {
            "soft" => Self::Soft,
            "hard" => Self::Hard,
            _ => Self::Mixed,
        }
    }
}

pub fn reset(host: &dyn Host, root: &Path, oid: &str, mode: ResetMode) -> Result<()> {
    anyhow::ensure!(!oid.is_empty() && !oid.starts_with('-'), "invalid revision");
    finish(
        host,
        root,
        vec!["reset".into(), mode.flag().into(), oid.to_string()],
        true,
    )
}

/// Abort whichever operation is in progress (merge / rebase / cherry-pick / revert).
pub fn abort_operation(host: &dyn Host, root: &Path, operation: &str) -> Result<()> {
    finish(
        host,
        root,
        vec![operation.to_string(), "--abort".to_string()],
        true,
    )
}

/// Continue after resolving conflicts (merge needs a commit, the rest `--continue`).
pub fn continue_operation(host: &dyn Host, root: &Path, operation: &str) -> Result<()> {
    if operation == "merge" {
        finish(host, root, vec!["commit".into(), "--no-edit".into()], true)
    } else {
        finish(
            host,
            root,
            vec![operation.to_string(), "--continue".into()],
            true,
        )
    }
}

// ── worktrees ──

pub fn worktree_add(
    host: &dyn Host,
    root: &Path,
    target: &Path,
    branch: &str,
    create: bool,
) -> Result<()> {
    let mut parts = vec![
        "worktree".to_string(),
        "add".to_string(),
        target.to_string_lossy().into_owned(),
    ];
    if create {
        parts.extend(["-b".to_string(), branch.to_string()]);
    } else {
        parts.push(branch.to_string());
    }
    finish(host, root, parts, false)
}

pub fn worktree_remove(host: &dyn Host, root: &Path, target: &Path, force: bool) -> Result<()> {
    let mut parts = vec!["worktree".to_string(), "remove".to_string()];
    if force {
        parts.push("--force".to_string());
    }
    parts.push(target.to_string_lossy().into_owned());
    finish(host, root, parts, false)
}

// ── stash ──

pub fn stash_push(host: &dyn Host, root: &Path, message: Option<&str>) -> Result<()> {
    let mut parts = vec!["stash".to_string(), "push".to_string(), "-u".to_string()];
    if let Some(message) = message.filter(|message| !message.trim().is_empty()) {
        parts.extend(["-m".to_string(), message.to_string()]);
    }
    finish(host, root, parts, false)
}

pub fn stash_apply(host: &dyn Host, root: &Path, selector: &str) -> Result<()> {
    finish(
        host,
        root,
        vec!["stash".into(), "apply".into(), selector.into()],
        false,
    )
}

pub fn stash_pop(host: &dyn Host, root: &Path, selector: &str) -> Result<()> {
    finish(
        host,
        root,
        vec!["stash".into(), "pop".into(), selector.into()],
        false,
    )
}

pub fn stash_drop(host: &dyn Host, root: &Path, selector: &str) -> Result<()> {
    finish(
        host,
        root,
        vec!["stash".into(), "drop".into(), selector.into()],
        false,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn git(root: &Path, args: &[&str]) -> bool {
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
    }

    fn cached_diff(root: &Path) -> String {
        let output = std::process::Command::new("git")
            .current_dir(root)
            .args(["diff", "--cached", "--", "a.txt"])
            .output()
            .unwrap();
        String::from_utf8_lossy(&output.stdout).into_owned()
    }

    #[test]
    fn stages_and_unstages_one_hunk() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        if !git(root, &["init", "-q"]) {
            return; // no git in this environment
        }
        std::fs::write(root.join("a.txt"), "1\n2\n3\n4\n5\n").unwrap();
        assert!(git(root, &["add", "-A"]));
        assert!(git(root, &["commit", "-qm", "init"]));
        std::fs::write(root.join("a.txt"), "1\n2\nthree\n4\n5\n").unwrap();

        let patch = "diff --git a/a.txt b/a.txt\n--- a/a.txt\n+++ b/a.txt\n@@ -1,5 +1,5 @@\n 1\n 2\n-3\n+three\n 4\n 5\n";
        let host = host::LocalHost::shared();
        apply_to_index(host.as_ref(), root, patch.as_bytes()).unwrap();
        let staged = cached_diff(root);
        assert!(
            staged.contains("-3") && staged.contains("+three"),
            "{staged}"
        );
        // The working tree keeps the edit.
        assert_eq!(
            std::fs::read_to_string(root.join("a.txt")).unwrap(),
            "1\n2\nthree\n4\n5\n"
        );

        apply_to_index_reverse(host.as_ref(), root, patch.as_bytes()).unwrap();
        assert!(cached_diff(root).trim().is_empty(), "index restored");
    }

    #[test]
    fn pushes_up_to_a_commit() {
        let dir = tempfile::tempdir().unwrap();
        let work = dir.path().join("work");
        std::fs::create_dir_all(&work).unwrap();
        let remote = dir.path().join("remote.git");
        let git = |cwd: &Path, args: &[&str]| {
            std::process::Command::new("git")
                .current_dir(cwd)
                .args(args)
                .env("GIT_AUTHOR_NAME", "t")
                .env("GIT_AUTHOR_EMAIL", "t@example.com")
                .env("GIT_COMMITTER_NAME", "t")
                .env("GIT_COMMITTER_EMAIL", "t@example.com")
                .output()
                .map(|output| output.status.success())
                .unwrap_or(false)
        };
        if !git(
            dir.path(),
            &["init", "-q", "--bare", remote.to_str().unwrap()],
        ) || !git(&work, &["init", "-q"])
        {
            return; // no git in this environment
        }
        assert!(git(&work, &["checkout", "-q", "-b", "main"]));
        std::fs::write(work.join("a.txt"), "one\n").unwrap();
        assert!(git(&work, &["add", "-A"]) && git(&work, &["commit", "-qm", "one"]));
        assert!(git(
            &work,
            &["remote", "add", "origin", remote.to_str().unwrap()]
        ));
        assert!(git(&work, &["push", "-q", "-u", "origin", "main"]));

        std::fs::write(work.join("a.txt"), "two\n").unwrap();
        assert!(git(&work, &["commit", "-qam", "two"]));
        let second = String::from_utf8_lossy(
            &std::process::Command::new("git")
                .current_dir(&work)
                .args(["rev-parse", "HEAD"])
                .output()
                .unwrap()
                .stdout,
        )
        .trim()
        .to_string();

        let host = host::LocalHost::shared();
        push_up_to(host.as_ref(), &work, &second).unwrap();
        let remote_head = std::process::Command::new("git")
            .current_dir(&remote)
            .args(["rev-parse", "main"])
            .output()
            .unwrap();
        assert_eq!(
            String::from_utf8_lossy(&remote_head.stdout).trim(),
            second,
            "the upstream branch moved to the selected commit"
        );

        // An older commit is not a fast-forward: Git must refuse it.
        let first = format!("{second}~1");
        assert!(push_up_to(host.as_ref(), &work, &first).is_err());
    }

    #[test]
    fn interactive_rebase_follows_the_todo() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        if !git(root, &["init", "-q"]) {
            return; // no git in this environment
        }
        assert!(git(root, &["commit", "-q", "--allow-empty", "-m", "base"]));
        for (file, content) in [("a.txt", "a\n"), ("b.txt", "b\n"), ("c.txt", "c\n")] {
            std::fs::write(root.join(file), content).unwrap();
            assert!(git(root, &["add", "-A"]));
            assert!(git(root, &["commit", "-qm", file]));
        }
        let base = String::from_utf8_lossy(
            &std::process::Command::new("git")
                .current_dir(root)
                .args(["rev-parse", "HEAD~3"])
                .output()
                .unwrap()
                .stdout,
        )
        .trim()
        .to_string();

        let output = std::process::Command::new("git")
            .current_dir(root)
            .args(["rev-list", "--reverse", "HEAD~3..HEAD"])
            .output()
            .unwrap();
        let oids: Vec<String> = String::from_utf8_lossy(&output.stdout)
            .lines()
            .map(str::to_string)
            .collect();
        assert_eq!(oids.len(), 3);
        let todo = vec![
            ("pick".to_string(), oids[0].clone()),
            ("squash".to_string(), oids[1].clone()),
            ("pick".to_string(), oids[2].clone()),
        ];
        let host = host::LocalHost::shared();
        interactive_rebase(host.as_ref(), root, "HEAD~3", &todo).unwrap();

        let count = std::process::Command::new("git")
            .current_dir(root)
            .args(["rev-list", "--count", &format!("{base}..HEAD")])
            .output()
            .unwrap();
        assert_eq!(String::from_utf8_lossy(&count.stdout).trim(), "2");
        for file in ["a.txt", "b.txt", "c.txt"] {
            assert!(root.join(file).exists(), "{file} survived the rebase");
        }
    }
}
