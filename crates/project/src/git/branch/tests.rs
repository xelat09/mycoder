use super::*;
use crate::test_support::scratch;

/// The main checkout isn't a linked worktree even on `task/*` (basis for deciding not to remove it from the rail).
#[test]
fn linked_worktree_is_distinguished_from_main_checkout() {
    let base = scratch("linked-worktree");
    let main = base.join("main");
    std::fs::create_dir_all(&main).unwrap();
    let git = |dir: &Path, args: &[&str]| {
        child_process::command("git")
            .current_dir(dir)
            .args(args)
            .output()
            .expect("git ran")
    };
    if !git(&main, &["init", "-q", "-b", "main"]).status.success() {
        return; // skip when git isn't available
    }
    git(&main, &["config", "user.email", "t@example.com"]);
    git(&main, &["config", "user.name", "tester"]);
    git(&main, &["commit", "-q", "--allow-empty", "-m", "init"]);
    git(&main, &["switch", "-q", "-c", "task/in-main"]);
    let linked = base.join("linked");
    let linked_arg = linked.to_string_lossy().to_string();
    git(
        &main,
        &["worktree", "add", "-q", "-b", "task/linked", &linked_arg],
    );

    assert!(!is_linked_worktree_on(&LocalHost, &main));
    assert!(is_linked_worktree_on(&LocalHost, &linked));
    assert!(
        !is_linked_worktree_on(&LocalHost, &base),
        "false outside a repo"
    );
    // The main worktree can be derived from a linked one (basis for a child Task's location).
    let canonical_main = paths::canonicalize(&main).unwrap();
    let from_linked = main_worktree_root_on(&LocalHost, &linked)
        .map(|root| paths::canonicalize(&root).unwrap_or(root));
    assert_eq!(from_linked, Some(canonical_main.clone()));
    let from_main = main_worktree_root_on(&LocalHost, &main)
        .map(|root| paths::canonicalize(&root).unwrap_or(root));
    assert_eq!(from_main, Some(canonical_main));
    assert_eq!(main_worktree_root_on(&LocalHost, &base), None);

    let _ = std::fs::remove_dir_all(&base);
}

/// Real behavior of [`sync_current_branch_on`]: treat a local bare repo as upstream and
/// pin ①behind → fast-forward ②up to date → UpToDate ③dirty → skip (stop before fetch).
/// No network needed (local remote like file://).
#[test]
fn sync_current_branch_fast_forwards_and_skips_safely() {
    let base = scratch("branch-sync");
    let origin = base.join("origin.git");
    let upstream_work = base.join("upstream-work");
    let clone = base.join("clone");
    std::fs::create_dir_all(&base).unwrap();
    let git_in = |dir: &Path, args: &[&str]| {
        child_process::command("git")
            .current_dir(dir)
            .args(args)
            .output()
            .expect("git ran")
    };
    // Skip when git isn't available (e.g., CI). Use `-b main` even for bare — with master as the default branch
    // (CI leaves init.defaultBranch unset), HEAD points to a nonexistent master and
    // the clone gets an unborn HEAD and turns into Skipped("head").
    if !git_in(&base, &["init", "-q", "-b", "main", "--bare", "origin.git"])
        .status
        .success()
    {
        return;
    }
    // Upstream working repo → push one commit to origin.
    git_in(&base, &["init", "-q", "-b", "main", "upstream-work"]);
    let config = |dir: &Path| {
        git_in(dir, &["config", "user.email", "t@example.com"]);
        git_in(dir, &["config", "user.name", "tester"]);
    };
    config(&upstream_work);
    std::fs::write(upstream_work.join("a.txt"), "one\n").unwrap();
    git_in(&upstream_work, &["add", "a.txt"]);
    git_in(&upstream_work, &["commit", "-q", "-m", "c1"]);
    git_in(
        &upstream_work,
        &["remote", "add", "origin", origin.to_str().unwrap()],
    );
    git_in(&upstream_work, &["push", "-q", "-u", "origin", "main"]);
    // Clone (the sync target).
    git_in(
        &base,
        &[
            "clone",
            "-q",
            origin.to_str().unwrap(),
            clone.to_str().unwrap(),
        ],
    );
    config(&clone);
    let host = LocalHost;
    // ① Up to date → UpToDate.
    assert_eq!(
        sync_current_branch_on(&host, &clone),
        BranchSyncOutcome::UpToDate
    );
    // Advance upstream by two commits → clone is behind by 2.
    std::fs::write(upstream_work.join("a.txt"), "two\n").unwrap();
    git_in(&upstream_work, &["commit", "-q", "-am", "c2"]);
    std::fs::write(upstream_work.join("a.txt"), "three\n").unwrap();
    git_in(&upstream_work, &["commit", "-q", "-am", "c3"]);
    git_in(&upstream_work, &["push", "-q"]);
    // ② Behind → fast-forward two commits. The worktree follows too.
    assert_eq!(
        sync_current_branch_on(&host, &clone),
        BranchSyncOutcome::FastForwarded {
            branch: "main".to_string(),
            commits: 2
        }
    );
    assert_eq!(
        std::fs::read_to_string(clone.join("a.txt")).unwrap(),
        "three\n"
    );
    // ③ Dirty → don't touch the worktree (skip).
    std::fs::write(upstream_work.join("a.txt"), "four\n").unwrap();
    git_in(&upstream_work, &["commit", "-q", "-am", "c4"]);
    git_in(&upstream_work, &["push", "-q"]);
    std::fs::write(clone.join("a.txt"), "local edit\n").unwrap();
    assert_eq!(
        sync_current_branch_on(&host, &clone),
        BranchSyncOutcome::Skipped("dirty")
    );
    assert_eq!(
        std::fs::read_to_string(clone.join("a.txt")).unwrap(),
        "local edit\n"
    );
    let _ = std::fs::remove_dir_all(&base);
}
