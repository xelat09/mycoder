use super::*;
use crate::git::branch::{git_branches, git_current_branch, git_worktrees, switch_branch};
use crate::git::command::failure_output;
use crate::git::status::git_changes;
use crate::task::create_task_worktree_on;
use crate::test_support::{commit_count, hook_repo, scratch, write_hook};
use crate::*;
use std::path::PathBuf;

#[test]
fn discard_restores_tracked_files_and_hands_back_untracked_ones() {
    let root = scratch("discard");
    std::fs::create_dir_all(&root).unwrap();
    let git = |args: &[&str]| {
        child_process::command("git")
            .current_dir(&root)
            .args(args)
            .output()
            .expect("git ran")
    };
    // Skip when git isn't available (e.g., CI).
    if !git(&["init", "-q"]).status.success() {
        return;
    }
    git(&["config", "user.email", "t@example.com"]);
    git(&["config", "user.name", "tester"]);
    git(&["config", "core.autocrlf", "false"]);
    std::fs::write(root.join("tracked.txt"), "one\n").unwrap();
    git(&["add", "tracked.txt"]);
    git(&["commit", "-q", "-m", "init"]);

    // Changes (both staged and unstaged) → restore to HEAD.
    std::fs::write(root.join("tracked.txt"), "two\n").unwrap();
    git(&["add", "tracked.txt"]);
    std::fs::write(root.join("tracked.txt"), "three\n").unwrap();
    let tracked = root.join("tracked.txt");
    assert_eq!(
        discard_path_on(&LocalHost, &root, &tracked).unwrap(),
        DiscardOutcome::Restored
    );
    assert_eq!(std::fs::read_to_string(&tracked).unwrap(), "one\n");
    assert!(
        git_status(&root).is_empty(),
        "index and worktree both match HEAD"
    );

    // Untracked → cleanup is the caller's job (the file still exists).
    let untracked = root.join("new.txt");
    std::fs::write(&untracked, "x\n").unwrap();
    assert_eq!(
        discard_path_on(&LocalHost, &root, &untracked).unwrap(),
        DiscardOutcome::Untracked
    );
    assert!(untracked.exists());

    // Added only (absent from HEAD) → removed from the index, back to untracked.
    git(&["add", "new.txt"]);
    assert_eq!(
        discard_path_on(&LocalHost, &root, &untracked).unwrap(),
        DiscardOutcome::Untracked
    );
    let status: std::collections::HashMap<PathBuf, StatusKind> =
        git_status(&root).into_iter().collect();
    let canonical = paths::canonicalize(&untracked).unwrap();
    assert_eq!(status.get(&canonical), Some(&StatusKind::Untracked));

    // Refuse files with no changes.
    assert!(discard_path_on(&LocalHost, &root, &tracked).is_err());
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn git_ops_stage_commit_branch_on_temp_repo() {
    let root = scratch("gitops");
    std::fs::create_dir_all(&root).unwrap();
    let git = |args: &[&str]| {
        child_process::command("git")
            .current_dir(&root)
            .args(args)
            .output()
            .expect("git ran")
    };
    if !git(&["init", "-q"]).status.success() {
        return; // skip when git isn't available
    }
    git(&["config", "user.email", "t@example.com"]);
    git(&["config", "user.name", "tester"]);
    // Disable newline conversion. Windows Git defaults to core.autocrlf=true (installer default), so
    // without this, checked-out files become CRLF and the test fails with "written content differs from read content".
    // This test cares about merge/status, not newlines (WINDOWS-PORT.md §4).
    git(&["config", "core.autocrlf", "false"]);

    // New file → before staging, unstaged=Untracked
    std::fs::write(root.join("a.txt"), "one\n").unwrap();
    let a = paths::canonicalize(root.join("a.txt")).unwrap();
    let before = git_changes(&root);
    let entry = before
        .iter()
        .find(|c| c.path == a)
        .expect("a.txt appears in changes");
    assert_eq!(entry.unstaged, Some(StatusKind::Untracked));
    assert_eq!(entry.staged, None);

    // Stage → staged=Added
    stage_all(&root).unwrap();
    let staged = git_changes(&root);
    let entry = staged
        .iter()
        .find(|c| c.path == a)
        .expect("a.txt appears in staged");
    assert_eq!(entry.staged, Some(StatusKind::Added));

    // Commit → clean working tree
    commit(&root, "add a").unwrap();
    assert!(git_changes(&root).is_empty(), "no changes after commit");

    // Create a new branch → current branch is feature
    create_branch(&root, "feature").unwrap();
    assert_eq!(git_current_branch(&root).as_deref(), Some("feature"));

    // Edit on feature → stage_path → commit
    std::fs::write(root.join("a.txt"), "two\n").unwrap();
    stage_path(&root, &root.join("a.txt")).unwrap();
    commit(&root, "edit a").unwrap();

    // Return to the default branch (name is environment-dependent main/master, so pick anything but feature)
    let base = git_branches(&root)
        .into_iter()
        .find(|branch| branch != "feature")
        .expect("base branch");
    switch_branch(&root, &base).unwrap();

    // Delete feature (force, since it's unmerged)
    delete_branch(&root, "feature", true).unwrap();
    assert!(!git_branches(&root).contains(&"feature".to_string()));

    // A commit with an empty message fails
    assert!(commit(&root, "   ").is_err());

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn worktree_add_remove_and_branch_delete_guard() {
    let root = scratch("worktree");
    std::fs::create_dir_all(&root).unwrap();
    let git = |args: &[&str]| {
        child_process::command("git")
            .current_dir(&root)
            .args(args)
            .output()
            .expect("git ran")
    };
    if !git(&["init", "-q"]).status.success() {
        return; // skip when git isn't available
    }
    git(&["config", "user.email", "t@example.com"]);
    git(&["config", "user.name", "tester"]);
    // Disable newline conversion. Windows Git defaults to core.autocrlf=true (installer default), so
    // without this, checked-out files become CRLF and the test fails with "written content differs from read content".
    // This test cares about merge/status, not newlines (WINDOWS-PORT.md §4).
    git(&["config", "core.autocrlf", "false"]);
    std::fs::write(root.join("a.txt"), "one\n").unwrap();
    stage_all(&root).unwrap();
    commit(&root, "init").unwrap();

    // Create the feature branch and return to base (leave feature unchecked out).
    create_branch(&root, "feature").unwrap();
    let base = git_branches(&root)
        .into_iter()
        .find(|branch| branch != "feature")
        .expect("base branch");
    switch_branch(&root, &base).unwrap();

    // Open feature as a neighboring worktree.
    let wt = root
        .parent()
        .unwrap()
        .join(format!("wt_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&wt);
    add_worktree(&root, &wt, "feature").unwrap();
    assert!(
        git_worktrees(&root)
            .iter()
            .any(|worktree| worktree.branch.as_deref() == Some("feature")),
        "feature appears in the worktree list"
    );

    // A branch checked out in a worktree can't be deleted (git refuses = the reported bug).
    assert!(
        delete_branch(&root, "feature", true).is_err(),
        "deleting a branch in use by a worktree fails"
    );

    // Remove the worktree → it disappears from the list.
    remove_worktree(&root, &wt, true).unwrap();
    assert!(
        !git_worktrees(&root)
            .iter()
            .any(|worktree| worktree.branch.as_deref() == Some("feature")),
        "feature worktree is gone after remove"
    );

    // Once the worktree is gone, branch deletion succeeds.
    delete_branch(&root, "feature", true).unwrap();
    assert!(!git_branches(&root).contains(&"feature".to_string()));

    let _ = std::fs::remove_dir_all(&root);
    let _ = std::fs::remove_dir_all(&wt);
}

#[test]
fn push_sets_upstream_to_local_bare_remote() {
    let root = scratch("gitpush");
    let bare = scratch("gitpush_remote");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::create_dir_all(&bare).unwrap();
    let git = |dir: &Path, args: &[&str]| {
        child_process::command("git")
            .current_dir(dir)
            .args(args)
            .output()
            .expect("git ran")
    };
    if !git(&root, &["init", "-q"]).status.success() {
        return; // skip when git isn't available
    }
    git(&bare, &["init", "-q", "--bare"]);
    git(&root, &["config", "user.email", "t@example.com"]);
    git(&root, &["config", "user.name", "tester"]);
    // Disable newline conversion (guard against Windows Git's default core.autocrlf=true; WINDOWS-PORT.md §4).
    git(&root, &["config", "core.autocrlf", "false"]);
    git(&root, &["remote", "add", "origin", &bare.to_string_lossy()]);
    std::fs::write(root.join("a.txt"), "one\n").unwrap();
    git(&root, &["add", "-A"]);
    git(&root, &["commit", "-q", "-m", "init"]);

    // No upstream → push succeeds via set-upstream
    push(&root).unwrap();
    // Second push (upstream set, up-to-date) also succeeds
    push(&root).unwrap();

    let _ = std::fs::remove_dir_all(&root);
    let _ = std::fs::remove_dir_all(&bare);
}

/// Commits from the panel run hooks and return their output when blocked.
/// Automatic git (worktree creation) doesn't run hooks.
#[cfg(unix)]
#[test]
fn commit_runs_hooks_and_reports_their_output() {
    let Some(root) = hook_repo("hooks_commit") else {
        return; // skip when git isn't available
    };
    std::fs::write(root.join("a.txt"), "one\n").unwrap();
    stage_all(&root).unwrap();
    commit(&root, "init").unwrap();

    write_hook(
        &root,
        "pre-commit",
        "echo 'pre-commit: trailing whitespace' >&2\nexit 1",
    );
    std::fs::write(root.join("a.txt"), "two \n").unwrap();
    stage_all(&root).unwrap();
    let error = commit(&root, "blocked").unwrap_err();
    assert!(
        failure_output(&error).contains("pre-commit: trailing whitespace"),
        "{error:#}"
    );
    assert_eq!(commit_count(&root), 1, "a blocked hook prevents the commit");

    write_hook(&root, "pre-commit", "touch pre-commit-ran\nexit 0");
    write_hook(
        &root,
        "commit-msg",
        "grep -q '^fix' \"$1\" || { echo 'commit-msg: must start with fix' >&2; exit 1; }",
    );
    let error = commit(&root, "tidy").unwrap_err();
    assert!(
        failure_output(&error).contains("commit-msg: must start with fix"),
        "{error:#}"
    );
    commit(&root, "fix: trailing space").unwrap();
    assert!(root.join("pre-commit-ran").exists(), "pre-commit ran");
    assert_eq!(commit_count(&root), 2);

    // Automatic git points hooksPath at /dev/null, so post-checkout doesn't run.
    write_hook(&root, "post-checkout", "touch post-checkout-ran");
    let worktree = scratch("hooks_commit_worktree");
    create_task_worktree_on(&LocalHost, &root, &worktree, "task/hooks").unwrap();
    assert!(
        !root.join("post-checkout-ran").exists() && !worktree.join("post-checkout-ran").exists(),
        "a hook ran under automatic git"
    );
    remove_worktree(&root, &worktree, true).unwrap();
    let _ = std::fs::remove_dir_all(&root);
}

/// Pushes from the panel run pre-push and return its output when blocked.
#[cfg(unix)]
#[test]
fn push_runs_the_pre_push_hook() {
    let Some(root) = hook_repo("hooks_push") else {
        return;
    };
    let bare = scratch("hooks_push_remote");
    std::fs::create_dir_all(&bare).unwrap();
    let bare_init = child_process::command("git")
        .current_dir(&bare)
        .args(["init", "-q", "--bare"])
        .output()
        .unwrap();
    assert!(bare_init.status.success());
    child_process::command("git")
        .current_dir(&root)
        .args(["remote", "add", "origin", &bare.to_string_lossy()])
        .output()
        .unwrap();
    std::fs::write(root.join("a.txt"), "one\n").unwrap();
    stage_all(&root).unwrap();
    commit(&root, "init").unwrap();
    push(&root).unwrap(); // no upstream → passes via set-upstream (no hook)

    write_hook(
        &root,
        "pre-push",
        "echo 'pre-push: tests are failing' >&2\nexit 1",
    );
    std::fs::write(root.join("a.txt"), "two\n").unwrap();
    stage_all(&root).unwrap();
    commit(&root, "second").unwrap();
    let error = push(&root).unwrap_err();
    assert!(
        failure_output(&error).contains("pre-push: tests are failing"),
        "{error:#}"
    );
    let _ = std::fs::remove_dir_all(&root);
    let _ = std::fs::remove_dir_all(&bare);
}
