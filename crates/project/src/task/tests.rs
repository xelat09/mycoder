use super::*;
use crate::git::branch::{git_branches_on, git_worktrees_on};
use crate::test_support::scratch;
use host::LocalHost;

/// O23 (A23): rename an automatically named branch, adding a number if the name is taken; refuse when a human switched
/// the worktree or the branch was already pushed.
#[test]
fn auto_named_task_branches_are_renamed_only_when_safe() {
    let base = scratch("rename_branch");
    let repo = base.join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    let git = |dir: &Path, args: &[&str]| {
        child_process::command("git")
            .current_dir(dir)
            .args(["-c", "user.email=t@t", "-c", "user.name=t"])
            .args(args)
            .output()
            .expect("git ran")
    };
    if !git(&repo, &["init", "-q", "-b", "main"]).status.success() {
        return;
    }
    std::fs::write(repo.join("a.txt"), "1\n").unwrap();
    git(&repo, &["add", "-A"]);
    git(&repo, &["commit", "-qm", "first"]);
    git(&repo, &["branch", "task/fix-login"]);
    let task = base.join("task");
    let task_str = task.to_string_lossy().to_string();
    assert!(git(
        &repo,
        &["worktree", "add", "-q", "-b", "task/task", &task_str]
    )
    .status
    .success());

    let renamed = rename_task_branch_on(&LocalHost, &task, "task/task", "fix-login").unwrap();
    assert_eq!(renamed, "task/fix-login-2", "avoid duplicate names");
    let head = git(&task, &["symbolic-ref", "--short", "HEAD"]);
    assert_eq!(
        String::from_utf8_lossy(&head.stdout).trim(),
        "task/fix-login-2"
    );
    assert!(
        rename_task_branch_on(&LocalHost, &task, "task/task", "other").is_err(),
        "no longer on the original name"
    );

    // Rename if it only tracks a starting point (the tracking config is carried along).
    git(&task, &["config", "branch.task/fix-login-2.remote", "."]);
    git(
        &task,
        &["config", "branch.task/fix-login-2.merge", "refs/heads/main"],
    );
    let renamed = rename_task_branch_on(&LocalHost, &task, "task/fix-login-2", "again").unwrap();
    assert_eq!(renamed, "task/again");
    let merge = git(&task, &["config", "--get", "branch.task/again.merge"]);
    assert_eq!(
        String::from_utf8_lossy(&merge.stdout).trim(),
        "refs/heads/main"
    );

    // Refuse if pushed under the same name (tracked via `git push -u`).
    git(
        &task,
        &["config", "branch.task/again.merge", "refs/heads/task/again"],
    );
    assert!(rename_task_branch_on(&LocalHost, &task, "task/again", "later").is_err());
    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn task_slug_is_ascii_first_line_and_never_empty() {
    // First line only, lowercase ASCII, separators collapsed to '-' (FLEET §4.1).
    assert_eq!(
        task_slug("Rope design (undo)\nsecond line ignored"),
        "rope-design-undo"
    );
    assert_eq!(task_slug("  --Fix:  Login!!  "), "fix-login");
    // Truncate to 40 chars and don't keep a trailing '-'.
    let long = task_slug(&"abcdefghij-".repeat(6));
    assert!(long.len() <= 40 && !long.ends_with('-'), "{long}");
    // With no ASCII characters at all, use the default name (so the branch name isn't empty).
    assert_eq!(task_slug("é"), "task");
    assert_eq!(task_slug(""), "task");
}

/// O20: ＋ Task "Details" — choose a name / choose a base / create a worktree for an existing branch.
#[test]
fn tasks_can_start_from_a_chosen_branch_or_base() {
    let base = scratch("task_start");
    let root = base.join("repo");
    std::fs::create_dir_all(&root).unwrap();
    let git = |args: &[&str]| {
        child_process::command("git")
            .current_dir(&root)
            .args(["-c", "user.email=t@t", "-c", "user.name=t"])
            .args(args)
            .output()
            .unwrap()
    };
    if !git(&["init", "-q", "-b", "main"]).status.success() {
        return;
    }
    std::fs::write(root.join("a.txt"), "1\n").unwrap();
    git(&["add", "-A"]);
    git(&["commit", "-qm", "first"]);
    let first = String::from_utf8_lossy(&git(&["rev-parse", "HEAD"]).stdout)
        .trim()
        .to_string();
    std::fs::write(root.join("a.txt"), "2\n").unwrap();
    git(&["commit", "-qam", "second"]);
    git(&["branch", "feature/existing"]);
    let head_of = |dir: &Path| {
        let output = child_process::command("git")
            .current_dir(dir)
            .args(["rev-parse", "HEAD"])
            .output()
            .unwrap();
        String::from_utf8_lossy(&output.stdout).trim().to_string()
    };
    let start = |branch: &str, base: &str| TaskStart {
        branch: (!branch.is_empty()).then(|| branch.to_string()),
        base: (!base.is_empty()).then(|| base.to_string()),
        skip_setup: false,
    };

    // Name and base both empty = the old behavior: task/<slug> from HEAD.
    let (target, branch, _) =
        create_task_with_on(&LocalHost, &root, "Fix the parser", &start("", "")).unwrap();
    assert_eq!(branch, "task/fix-the-parser");
    assert_eq!(head_of(&target), head_of(&root));

    // Choose a name and cut from the previous commit.
    let (target, branch, _) =
        create_task_with_on(&LocalHost, &root, "x", &start("feature/new", &first)).unwrap();
    assert_eq!(branch, "feature/new");
    assert!(target.ends_with("feature-new"));
    assert_eq!(head_of(&target), first, "cuts from the base");

    // Existing branch = create its worktree (don't create a new branch).
    let (target, branch, _) =
        create_task_with_on(&LocalHost, &root, "x", &start("feature/existing", "")).unwrap();
    assert_eq!(branch, "feature/existing");
    assert_eq!(head_of(&target), head_of(&root));
    assert_eq!(
        git_branches_on(&LocalHost, &root)
            .iter()
            .filter(|known| known.as_str() == "feature/existing")
            .count(),
        1
    );

    // Base only = name is automatic.
    let (target, branch, _) =
        create_task_with_on(&LocalHost, &root, "Old base", &start("", &first)).unwrap();
    assert_eq!(branch, "task/old-base");
    assert_eq!(head_of(&target), first);

    // Refuse unusable names.
    assert!(create_task_with_on(&LocalHost, &root, "x", &start("bad..name", "")).is_err());

    // Per-repo default base (`task_base` in `.mycoder/settings.json`): used when creating a new branch without specifying a
    // base. An explicit base or an existing branch takes precedence.
    std::fs::create_dir_all(root.join(".mycoder")).unwrap();
    std::fs::write(
        root.join(".mycoder/settings.json"),
        format!(r#"{{ "task_base": " {first} " }}"#),
    )
    .unwrap();
    assert_eq!(
        repository_task_base_on(&LocalHost, &root).as_deref(),
        Some(first.as_str())
    );
    let (target, branch, _) =
        create_task_with_on(&LocalHost, &root, "From default", &start("", "")).unwrap();
    assert_eq!(branch, "task/from-default");
    assert_eq!(
        head_of(&target),
        first,
        "name and base both empty = use the repo default"
    );
    let (target, _, _) =
        create_task_with_on(&LocalHost, &root, "x", &start("feature/named", "")).unwrap();
    assert_eq!(head_of(&target), first, "name only = use the repo default");
    let (target, _, _) =
        create_task_with_on(&LocalHost, &root, "Explicit", &start("", "HEAD")).unwrap();
    assert_eq!(head_of(&target), head_of(&root), "explicit base wins");
    let (target, _, _) = create_named_task_on(&LocalHost, &root, "CLI", false).unwrap();
    assert_eq!(
        head_of(&target),
        first,
        "mycodercli fleet create uses the same default"
    );
    std::fs::write(
        root.join(".mycoder/settings.json"),
        r#"{ "task_base": "" }"#,
    )
    .unwrap();
    assert_eq!(
        repository_task_base_on(&LocalHost, &root),
        None,
        "empty is the same as missing"
    );
    let _ = std::fs::remove_dir_all(&base);
}

/// R09: Captain's breakdown rows decide the name and location first (`plan_task_target_on`), then reuse existing things when creating.
/// Whether a worktree from a previous run exists, only a branch exists, or nothing exists, never create a second one. When things look ambiguous
/// (a different branch's worktree at that location, a non-worktree there, or the branch used elsewhere), refuse.
#[test]
fn planned_task_worktrees_are_reused_instead_of_made_twice() {
    let base = scratch("planned_task");
    let root = base.join("repo");
    std::fs::create_dir_all(&root).unwrap();
    let git = |args: &[&str]| {
        child_process::command("git")
            .current_dir(&root)
            .args(["-c", "user.email=t@t", "-c", "user.name=t"])
            .args(args)
            .output()
            .unwrap()
    };
    if !git(&["init", "-q", "-b", "main"]).status.success() {
        return;
    }
    std::fs::write(root.join("a.txt"), "1\n").unwrap();
    git(&["add", "-A"]);
    git(&["commit", "-qm", "first"]);
    let task_branches = || {
        git_branches_on(&LocalHost, &root)
            .into_iter()
            .filter(|branch| branch.starts_with("task/"))
            .collect::<Vec<_>>()
    };

    // Nothing exists: create with the chosen name and location.
    let (target, branch) = plan_task_target_on(&LocalHost, &root, "Fix the parser").unwrap();
    assert_eq!(branch, "task/fix-the-parser");
    assert!(target.ends_with("fix-the-parser"));
    assert!(!target.exists(), "plan without creating");
    let made = ensure_planned_task_worktree_on(&LocalHost, &root, &target, &branch).unwrap();
    assert!(made.created_branch && made.created_worktree);
    assert!(target.join("a.txt").exists());

    // Created in a previous run (crashed before writing the record): reuse instead of recreating.
    let again = ensure_planned_task_worktree_on(&LocalHost, &root, &target, &branch).unwrap();
    assert!(!again.created_branch && !again.created_worktree);
    assert_eq!(
        task_branches(),
        vec![branch.clone()],
        "don't create a second branch"
    );
    assert_eq!(
        git_worktrees_on(&LocalHost, &root).len(),
        2,
        "integration target + one"
    );

    // Only the branch existed (crashed right after creating it): create its worktree.
    let (readme_target, readme_branch) = plan_task_target_on(&LocalHost, &root, "README").unwrap();
    git(&["branch", &readme_branch]);
    let made =
        ensure_planned_task_worktree_on(&LocalHost, &root, &readme_target, &readme_branch).unwrap();
    assert!(!made.created_branch && made.created_worktree);
    assert!(readme_target.join("a.txt").exists());

    // When things look ambiguous, refuse without creating.
    let (stray, stray_branch) = plan_task_target_on(&LocalHost, &root, "Stray").unwrap();
    std::fs::create_dir_all(stray.join("notes")).unwrap();
    assert!(
        ensure_planned_task_worktree_on(&LocalHost, &root, &stray, &stray_branch).is_err(),
        "a non-worktree exists there"
    );
    assert!(
        ensure_planned_task_worktree_on(&LocalHost, &root, &target, "task/other").is_err(),
        "a different branch's worktree is at that location"
    );
    let elsewhere = target.with_file_name("elsewhere");
    assert!(
        ensure_planned_task_worktree_on(&LocalHost, &root, &elsewhere, &branch).is_err(),
        "that branch is used by a worktree elsewhere"
    );
    assert!(!elsewhere.exists());
    assert_eq!(
        task_branches(),
        vec![branch, readme_branch],
        "don't create a branch when refusing"
    );
    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn task_worktrees_sit_beside_the_repository() {
    let dir = task_worktree_dir(Path::new("/work/mycoder")).unwrap();
    assert_eq!(dir, PathBuf::from("/work/mycoder-worktrees"));
    assert_eq!(
        worktree_setup_script(Path::new("/work/mycoder")),
        PathBuf::from("/work/mycoder/.mycoder/worktree-setup.sh")
    );
    assert!(
        task_worktree_dir(Path::new("/")).is_none(),
        "can't create without a parent"
    );
}
