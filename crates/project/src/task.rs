//! Task worktree naming, planning and creation.

use crate::git::branch::{git_branches_on, git_worktrees_on};
use crate::git::command::{git_fail_message, run_git};
use crate::task_setup::{prepare_task_worktree_on, repository_task_sparse_on};
use anyhow::{Context as _, Result};
use host::Host;
use std::path::{Path, PathBuf};

/// For Fleet's `+ Task`: create a new branch and linked worktree from the current HEAD in one go.
/// Keep it separate from the usual "open an existing branch" [`add_worktree_on`] so the default action is always isolated.
pub fn create_task_worktree_on(
    host: &dyn Host,
    dir: &Path,
    path: &Path,
    branch: &str,
) -> Result<()> {
    add_task_worktree_on(host, dir, path, Some(branch), "HEAD")
}

/// Cut a Task worktree. If `new_branch` is Some, create a new branch from `start`; if None,
/// create a worktree for the existing branch `start`. If the repo has `task_sparse` ([`repository_task_sparse_on`]),
/// do a sparse checkout (cone) of just those folders (and root files) (O20, A24).
/// If sparse setup fails, check out everything and continue (don't leave an empty worktree).
fn add_task_worktree_on(
    host: &dyn Host,
    dir: &Path,
    path: &Path,
    new_branch: Option<&str>,
    start: &str,
) -> Result<()> {
    let sparse = repository_task_sparse_on(host, dir);
    let path_text = path.to_string_lossy().into_owned();
    let mut args: Vec<&str> = vec!["worktree", "add"];
    if !sparse.is_empty() {
        args.push("--no-checkout");
    }
    if let Some(branch) = new_branch {
        args.extend(["-b", branch]);
    }
    args.extend([path_text.as_str(), start]);
    let output = run_git(host, dir, args).context("failed to create Task worktree")?;
    anyhow::ensure!(
        output.success(),
        "failed to create Task worktree: {}",
        git_fail_message(&output)
    );
    if sparse.is_empty() {
        return Ok(());
    }
    // Run git inside the new worktree on a host that reopened that worktree (an SSH host can't have a cwd outside the opened
    // project).
    let worktree_host = host
        .host_for_project(path)
        .context("can't open Task worktree")?;
    let mut set: Vec<&str> = vec!["sparse-checkout", "set", "--cone"];
    set.extend(sparse.iter().map(String::as_str));
    let configured =
        run_git(worktree_host.as_ref(), path, set).is_ok_and(|output| output.success());
    if !configured {
        eprintln!(
            "couldn't set task_sparse, checking out everything: {}",
            path.display()
        );
    }
    let branch = new_branch.unwrap_or(start);
    let output = run_git(worktree_host.as_ref(), path, ["checkout", "-q", branch])
        .context("failed to check out Task worktree")?;
    anyhow::ensure!(
        output.success(),
        "failed to check out Task worktree: {}",
        git_fail_message(&output)
    );
    Ok(())
}

/// Common Task-naming helper for GUI / CLI. The title is for display; the branch uses a safe ASCII slug.
pub fn task_slug(title: &str) -> String {
    let text: String = title
        .lines()
        .next()
        .unwrap_or("")
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect();
    let slug = text
        .split('-')
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("-");
    let slug = slug
        .chars()
        .take(40)
        .collect::<String>()
        .trim_end_matches('-')
        .to_string();
    if slug.is_empty() {
        "task".to_string()
    } else {
        slug
    }
}

/// Parent folder for Task worktrees: `<repo parent>/<repo name>-worktrees` (FLEET §4.1, §6.1).
/// Keep the calculation in one place so the dialog's preview and actual creation point to the same location.
pub fn task_worktree_dir(root: &Path) -> Option<PathBuf> {
    let parent = root.parent()?;
    let repo = root.file_name()?.to_string_lossy();
    Some(parent.join(format!("{repo}-worktrees")))
}

/// Location of the setup script (relative to the integration target's worktree, §6.2).
pub fn worktree_setup_script(root: &Path) -> PathBuf {
    root.join(".mycoder/worktree-setup.sh")
}

/// Template for the setup script written by the "Create" button (the three uses from §6.2 verbatim).
/// Don't give mycoder language-specific knowledge — sharing Rust's `CARGO_TARGET_DIR` is the script's decision.
pub const WORKTREE_SETUP_TEMPLATE: &str = r#"#!/bin/sh
# mycoder Task worktree setup script. Runs once right after creating the worktree, with it as cwd.
# Environment: MYCODER_MAIN_ROOT (integration target) / MYCODER_TASK_ROOT (new worktree) / MYCODER_TASK_BRANCH
set -e
# 1) Bring in untracked files (a worktree only contains committed files)
for f in .env .env.local .mycoder/settings.local.json; do
  if [ -f "$MYCODER_MAIN_ROOT/$f" ]; then
    mkdir -p "$(dirname "$MYCODER_TASK_ROOT/$f")"
    cp "$MYCODER_MAIN_ROOT/$f" "$MYCODER_TASK_ROOT/$f"
  fi
done
# 2) Env vars passed to Task processes (ACP, terminal), one KEY=VALUE per line; .gitignore recommended
mkdir -p "$MYCODER_TASK_ROOT/.mycoder"
cat > "$MYCODER_TASK_ROOT/.mycoder/task.env" <<ENV
CARGO_TARGET_DIR=$MYCODER_MAIN_ROOT/target
ENV
# 3) Prepare dependencies (per language, optional)
# pnpm install --prefer-offline
"#;

/// Per-repo default base (O20): `task_base` in the integration target's `.mycoder/settings.json`
/// (e.g., `"origin/develop"`). Used when ＋ Task, fan-out, or `mycodercli fleet create` **creates a new branch
/// without specifying a base. Missing/unreadable/empty = the target's HEAD. Read via the host (same for SSH repos).
pub fn repository_task_base_on(host: &dyn Host, root: &Path) -> Option<String> {
    let content = host
        .read_file(&root.join(".mycoder").join("settings.json"))
        .ok()?;
    let value: serde_json::Value = serde_json::from_slice(&content.bytes).ok()?;
    value
        .get("task_base")?
        .as_str()
        .map(str::trim)
        .filter(|base| !base.is_empty())
        .map(str::to_string)
}

/// Create a worktree and run setup once. Even if setup fails, return the created worktree so the ledger can record failed.
/// Base is the repo default ([`repository_task_base_on`]), otherwise the target's HEAD.
pub fn create_named_task_on(
    host: &dyn Host,
    root: &Path,
    title: &str,
    run_setup: bool,
) -> Result<(PathBuf, String, Option<String>)> {
    let worktrees = task_worktree_dir(root).context("no location for creating the worktree")?;
    let stem = task_slug(title);
    let used = git_branches_on(host, root);
    let mut number = 1;
    let (branch, target) = loop {
        let suffix = if number == 1 {
            stem.clone()
        } else {
            format!("{stem}-{number}")
        };
        let branch = format!("task/{suffix}");
        let target = worktrees.join(&suffix);
        if !used.contains(&branch) && host.metadata(&target).is_err() {
            break (branch, target);
        }
        number += 1;
    };
    match repository_task_base_on(host, root) {
        Some(base) => create_task_worktree_from_on(host, root, &target, &branch, &base)?,
        None => create_task_worktree_on(host, root, &target, &branch)?,
    }
    let failure = prepare_task_worktree_on(host, root, &target, &branch, run_setup)
        .err()
        .map(|error| format!("{error:#}"));
    Ok((target, branch, failure))
}

/// How a ＋ Task is created (O20, dialog "Details"). If both are empty, same as [`create_named_task_on`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TaskStart {
    /// Branch name. Empty = `task/<slug>` from the first line. **If it's an existing local branch name, create that branch's
    /// worktree** (don't create a new branch or use a base).
    pub branch: Option<String>,
    /// Base for the new branch (branch / tag / commit). Empty = the repo default
    /// ([`repository_task_base_on`]), otherwise the target's HEAD.
    pub base: Option<String>,
    /// Skip the setup script this time (still bring in `.worktreeinclude` files, O20).
    pub skip_setup: bool,
}

/// Create a Task worktree per [`TaskStart`] and run the setup script (O20).
/// Returns `(worktree, branch, setup failure)`.
pub fn create_task_with_on(
    host: &dyn Host,
    root: &Path,
    title: &str,
    start: &TaskStart,
) -> Result<(PathBuf, String, Option<String>)> {
    let branch = start
        .branch
        .as_deref()
        .map(str::trim)
        .filter(|branch| !branch.is_empty());
    let base = start
        .base
        .as_deref()
        .map(str::trim)
        .filter(|base| !base.is_empty());
    let run_setup = !start.skip_setup;
    // No explicit base → repo default (O20). If name and base are both empty, create_named_task_on below reads it.
    let repository_base = if base.is_none() && branch.is_some() {
        repository_task_base_on(host, root)
    } else {
        None
    };
    let base = base.or(repository_base.as_deref());
    let Some(branch) = branch else {
        if base.is_none() {
            return create_named_task_on(host, root, title, run_setup);
        }
        // Name is automatic; only the base is specified.
        let (target, branch) = free_task_target(host, root, &task_slug(title))?;
        create_task_worktree_from_on(host, root, &target, &branch, base.unwrap_or("HEAD"))?;
        let failure = prepare_task_worktree_on(host, root, &target, &branch, run_setup)
            .err()
            .map(|error| format!("{error:#}"));
        return Ok((target, branch, failure));
    };
    let worktrees = task_worktree_dir(root).context("no location for creating the worktree")?;
    let folder = branch.replace('/', "-");
    let mut target = worktrees.join(&folder);
    let mut number = 2;
    while host.metadata(&target).is_ok() {
        target = worktrees.join(format!("{folder}-{number}"));
        number += 1;
    }
    if git_branches_on(host, root)
        .iter()
        .any(|known| known == branch)
    {
        // Existing branch = create its worktree (git refuses if it's used by another worktree).
        add_task_worktree_on(host, root, &target, None, branch)?;
    } else {
        let valid = run_git(host, root, ["check-ref-format", "--branch", branch])
            .is_ok_and(|output| output.success());
        anyhow::ensure!(valid, "branch name contains invalid characters: {branch}");
        create_task_worktree_from_on(host, root, &target, branch, base.unwrap_or("HEAD"))?;
    }
    let failure = prepare_task_worktree_on(host, root, &target, branch, run_setup)
        .err()
        .map(|error| format!("{error:#}"));
    Ok((target, branch.to_string(), failure))
}

/// Rename an automatically named Task branch (`old`) to `task/<stem>` (O23, A23). If the name is taken,
/// append `-2`, `-3`, …. `dir` is the Task worktree. **Refuse**: the worktree is no longer on `old` (a human switched or
/// renamed it), or `old` was pushed under the same name (tracked via `git push -u`, or the same name exists on some remote,
/// which would diverge from the remote name). If it only tracks a base (`origin/main`, etc.), that's not a push, so rename
/// (git carries the tracking config along when renaming).
/// Returns the new name (if `old` itself is free, returns it unchanged).
pub fn rename_task_branch_on(host: &dyn Host, dir: &Path, old: &str, stem: &str) -> Result<String> {
    let head = run_git(host, dir, ["symbolic-ref", "--quiet", "--short", "HEAD"])?;
    anyhow::ensure!(
        head.success() && String::from_utf8_lossy(&head.stdout).trim() == old,
        "the worktree is no longer on {old}"
    );
    let merge_key = format!("branch.{old}.merge");
    let merge = run_git(host, dir, ["config", "--get", merge_key.as_str()])?;
    let pushed_as_itself = merge.success()
        && String::from_utf8_lossy(&merge.stdout).trim() == format!("refs/heads/{old}");
    let remotes = run_git(
        host,
        dir,
        ["for-each-ref", "--format=%(refname:short)", "refs/remotes"],
    )?;
    let on_a_remote = String::from_utf8_lossy(&remotes.stdout)
        .lines()
        .any(|remote| remote.trim().ends_with(&format!("/{old}")));
    anyhow::ensure!(
        !pushed_as_itself && !on_a_remote,
        "{old} was pushed (renaming would diverge from the remote name)"
    );
    let known = git_branches_on(host, dir);
    let mut candidate = format!("task/{stem}");
    let mut number = 2;
    while candidate != old && known.contains(&candidate) {
        candidate = format!("task/{stem}-{number}");
        number += 1;
    }
    if candidate == old {
        return Ok(candidate);
    }
    let valid = run_git(
        host,
        dir,
        ["check-ref-format", "--branch", candidate.as_str()],
    )
    .is_ok_and(|output| output.success());
    anyhow::ensure!(
        valid,
        "branch name contains invalid characters: {candidate}"
    );
    let renamed = run_git(host, dir, ["branch", "-m", old, candidate.as_str()])?;
    anyhow::ensure!(
        renamed.success(),
        "can't rename the branch: {}",
        git_fail_message(&renamed)
    );
    Ok(candidate)
}

/// Decide a Task's branch name (`task/<slug>`) and worktree location **without creating anything** (same rules as [`create_named_task_on`]).
/// Captain's breakdown rows record this before creating (R09; on resume, reuse the name and don't create a second one).
/// Returns `(worktree location, branch name)`.
pub fn plan_task_target_on(host: &dyn Host, root: &Path, title: &str) -> Result<(PathBuf, String)> {
    free_task_target(host, root, &task_slug(title))
}

/// A Task worktree prepared with a pre-decided name and location ([`ensure_planned_task_worktree_on`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlannedTaskWorktree {
    /// Worktree location (git's own spelling when reusing a listed worktree).
    pub path: PathBuf,
    /// Whether this branch was created now (may be deleted on undo).
    pub created_branch: bool,
    /// Whether the worktree was created now (false when reusing one from a previous run).
    pub created_worktree: bool,
}

/// Prepare a Task worktree at a pre-decided name (`branch`) and location (`target`) (R09). **Reuse existing ones without creating**:
/// use a worktree for that branch at that location; if only the branch exists, create its worktree (same as ＋ Task's "existing
/// branch"); if neither exists, create from the base (repo default, otherwise the target's HEAD).
/// Refuse without creating when things look ambiguous: a different branch's worktree or a non-worktree at that location, or the branch
/// used by a worktree elsewhere. No setup (links, `.worktreeinclude`, setup script) is performed.
pub fn ensure_planned_task_worktree_on(
    host: &dyn Host,
    root: &Path,
    target: &Path,
    branch: &str,
) -> Result<PlannedTaskWorktree> {
    // git's list may use normalized spellings (macOS /var vs /private/var). Compare after canonicalizing.
    let canonical_target = paths::canonicalize(target).ok();
    let same_place = |listed: &Path| {
        listed == target
            || canonical_target.as_deref().is_some_and(|canonical| {
                paths::canonicalize(listed).ok().as_deref() == Some(canonical)
            })
    };
    let worktrees = git_worktrees_on(host, root);
    if let Some(existing) = worktrees.iter().find(|worktree| same_place(&worktree.path)) {
        anyhow::ensure!(
            existing.branch.as_deref() == Some(branch),
            "{} has a worktree for a different branch ({}),",
            target.display(),
            existing.branch.as_deref().unwrap_or("detached")
        );
        return Ok(PlannedTaskWorktree {
            path: existing.path.clone(),
            created_branch: false,
            created_worktree: false,
        });
    }
    if let Some(elsewhere) = worktrees
        .iter()
        .find(|worktree| worktree.branch.as_deref() == Some(branch))
    {
        anyhow::bail!(
            "{branch} is used by a worktree elsewhere ({}),",
            elsewhere.path.display()
        );
    }
    anyhow::ensure!(
        host.metadata(target).is_err(),
        "{} already exists (it isn't a worktree),",
        target.display()
    );
    if git_branches_on(host, root)
        .iter()
        .any(|known| known == branch)
    {
        add_task_worktree_on(host, root, target, None, branch)?;
        return Ok(PlannedTaskWorktree {
            path: target.to_path_buf(),
            created_branch: false,
            created_worktree: true,
        });
    }
    let valid = run_git(host, root, ["check-ref-format", "--branch", branch])
        .is_ok_and(|output| output.success());
    anyhow::ensure!(valid, "branch name contains invalid characters: {branch}");
    let base = repository_task_base_on(host, root);
    create_task_worktree_from_on(
        host,
        root,
        target,
        branch,
        base.as_deref().unwrap_or("HEAD"),
    )?;
    Ok(PlannedTaskWorktree {
        path: target.to_path_buf(),
        created_branch: true,
        created_worktree: true,
    })
}

/// Find a free `task/<slug>` (and worktree location) using the same rules as [`create_named_task_on`].
fn free_task_target(host: &dyn Host, root: &Path, stem: &str) -> Result<(PathBuf, String)> {
    let worktrees = task_worktree_dir(root).context("no location for creating the worktree")?;
    let used = git_branches_on(host, root);
    let mut number = 1;
    loop {
        let suffix = if number == 1 {
            stem.to_string()
        } else {
            format!("{stem}-{number}")
        };
        let branch = format!("task/{suffix}");
        let target = worktrees.join(&suffix);
        if !used.contains(&branch) && host.metadata(&target).is_err() {
            return Ok((target, branch));
        }
        number += 1;
    }
}

/// Create a new branch and worktree from base `base` (`git worktree add -b <branch> <path> <base>`).
pub fn create_task_worktree_from_on(
    host: &dyn Host,
    dir: &Path,
    path: &Path,
    branch: &str,
    base: &str,
) -> Result<()> {
    anyhow::ensure!(
        !base.starts_with('-'),
        "name can't be used as a base: {base}"
    );
    add_task_worktree_on(host, dir, path, Some(branch), base)
}

#[cfg(test)]
mod tests;
