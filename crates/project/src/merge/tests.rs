use super::*;
use crate::git::branch::git_head_oid_on;
use crate::git::status::git_status_on;
use crate::merge_changes::{local_changes_on, LocalChanges};
use crate::remove_worktree;
use crate::task::create_task_worktree_on;
use crate::test_support::scratch;
use crate::*;
use host::LocalHost;
use std::path::PathBuf;

#[test]
fn task_worktree_preview_and_explicit_integration() {
    let root = scratch("task_integration");
    let wt = scratch("task_integration_wt");
    let _ = std::fs::remove_dir_all(&root);
    let _ = std::fs::remove_dir_all(&wt);
    std::fs::create_dir_all(&root).unwrap();
    let git = |dir: &Path, args: &[&str]| {
        child_process::command("git")
            .current_dir(dir)
            .args(args)
            .output()
            .expect("git ran")
    };
    if !git(&root, &["init", "-q"]).status.success() {
        return;
    }
    git(&root, &["config", "user.email", "t@example.com"]);
    git(&root, &["config", "user.name", "tester"]);
    // Disable newline conversion (guard against Windows Git's default core.autocrlf=true; WINDOWS-PORT.md §4).
    git(&root, &["config", "core.autocrlf", "false"]);
    std::fs::write(root.join("base.txt"), "base\n").unwrap();
    git(&root, &["add", "-A"]);
    git(&root, &["commit", "-q", "-m", "base"]);

    create_task_worktree_on(&LocalHost, &root, &wt, "task/preview").unwrap();
    std::fs::write(wt.join("task.txt"), "done\n").unwrap();
    git(&wt, &["add", "-A"]);
    git(&wt, &["commit", "-q", "-m", "task result"]);

    let preview = preview_merge_on(&LocalHost, &root, "task/preview").unwrap();
    assert!(
        preview.clean,
        "independent changes pass Conflict Radar: {}",
        preview.detail
    );
    let before = git_head_oid_on(&LocalHost, &root).unwrap();
    let after = integrate_branch_on(&LocalHost, &root, "task/preview").unwrap();
    assert_ne!(before, after);
    assert_eq!(
        std::fs::read_to_string(root.join("task.txt")).unwrap(),
        "done\n"
    );

    remove_worktree(&root, &wt, true).unwrap();
    let _ = std::fs::remove_dir_all(&root);
    let _ = std::fs::remove_dir_all(&wt);
}

/// O19: a Task that changed the same line as the target is stopped by the preview, and the error lists the conflicted files (the target isn't touched).
#[test]
fn conflicting_integration_names_the_conflicted_files() {
    let root = scratch("task_conflict");
    let wt = scratch("task_conflict_wt");
    let _ = std::fs::remove_dir_all(&root);
    let _ = std::fs::remove_dir_all(&wt);
    std::fs::create_dir_all(&root).unwrap();
    let git = |dir: &Path, args: &[&str]| {
        child_process::command("git")
            .current_dir(dir)
            .args([
                "-c",
                "user.email=t@t",
                "-c",
                "user.name=t",
                "-c",
                "core.autocrlf=false",
            ])
            .args(args)
            .output()
            .expect("git ran")
    };
    if !git(&root, &["init", "-q"]).status.success() {
        return;
    }
    std::fs::write(root.join("a.txt"), "base\n").unwrap();
    std::fs::write(root.join("b.txt"), "base\n").unwrap();
    git(&root, &["add", "-A"]);
    git(&root, &["commit", "-q", "-m", "base"]);
    create_task_worktree_on(&LocalHost, &root, &wt, "task/conflict").unwrap();
    std::fs::write(wt.join("a.txt"), "task\n").unwrap();
    std::fs::write(wt.join("c.txt"), "new\n").unwrap();
    git(&wt, &["add", "-A"]);
    git(&wt, &["commit", "-q", "-m", "task"]);
    std::fs::write(root.join("a.txt"), "main\n").unwrap();
    git(&root, &["commit", "-qam", "main"]);
    let before = git_head_oid_on(&LocalHost, &root).unwrap();

    let error = integrate_branch_on(&LocalHost, &root, "task/conflict").unwrap_err();
    let conflicts = error
        .downcast_ref::<MergeConflicts>()
        .unwrap_or_else(|| panic!("returned as a conflict: {error:#}"));
    assert_eq!(
        conflicts.paths,
        vec!["a.txt".to_string()],
        "only the conflicted file"
    );
    assert!(error
        .to_string()
        .starts_with("can't integrate due to conflicts"));
    assert_eq!(
        git_head_oid_on(&LocalHost, &root).unwrap(),
        before,
        "target isn't touched"
    );
    assert!(git_status_on(&LocalHost, &root).is_empty());

    remove_worktree(&root, &wt, true).unwrap();
    let _ = std::fs::remove_dir_all(&root);
    let _ = std::fs::remove_dir_all(&wt);
}

#[test]
fn merge_tree_output_lists_each_conflicted_file_once() {
    let stdout =
        "4b825dc642cb6eb9a060e54bf8d69288fbee4904\na.txt\nsrc/lib.rs\n\nAuto-merging a.txt\n";
    assert_eq!(merge_tree_conflicts(stdout), vec!["a.txt", "src/lib.rs"]);
    assert!(merge_tree_conflicts("4b825dc642cb6eb9a060e54bf8d69288fbee4904\n").is_empty());
    assert!(merge_tree_conflicts("").is_empty());
}

/// Git helper for integration tests (fixes author and newline conversion).
fn integration_git(dir: &Path, args: &[&str]) -> std::process::Output {
    child_process::command("git")
        .current_dir(dir)
        .args([
            "-c",
            "user.email=t@t",
            "-c",
            "user.name=t",
            "-c",
            "core.autocrlf=false",
        ])
        .args(args)
        .output()
        .expect("git ran")
}

/// Fixture for integration tests: the target `root` (one commit with `base` contents) and a Task worktree cut from it
/// (branch `task/<tag>`). Write `task` on the Task side (`None` deletes) and commit. `None` if git is unavailable.
fn integration_fixture(
    tag: &str,
    base: &[(&str, &[u8])],
    task: &[(&str, Option<&[u8]>)],
) -> Option<(PathBuf, PathBuf, String)> {
    let root = scratch(&format!("{tag}_main"));
    let worktree = scratch(&format!("{tag}_wt"));
    std::fs::create_dir_all(&root).unwrap();
    if !integration_git(&root, &["init", "-q", "-b", "main"])
        .status
        .success()
    {
        return None;
    }
    // The integration merge commit is made by mycoder's git (without `-c`), so author and newline conversion
    // are written into the repo config (on Windows runners without a git author, merge stops without this).
    integration_git(&root, &["config", "user.email", "t@t"]);
    integration_git(&root, &["config", "user.name", "t"]);
    integration_git(&root, &["config", "core.autocrlf", "false"]);
    let write = |dir: &Path, path: &str, content: &[u8]| {
        let file = dir.join(path);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, content).unwrap();
    };
    for (path, content) in base {
        write(&root, path, content);
    }
    integration_git(&root, &["add", "-A"]);
    integration_git(&root, &["commit", "-qm", "base"]);
    let branch = format!("task/{tag}");
    create_task_worktree_on(&LocalHost, &root, &worktree, &branch).unwrap();
    for (path, content) in task {
        match content {
            Some(content) => write(&worktree, path, content),
            None => std::fs::remove_file(worktree.join(path)).unwrap(),
        }
    }
    integration_git(&worktree, &["add", "-A"]);
    integration_git(&worktree, &["commit", "-qm", "task"]);
    Some((root, worktree, branch))
}

fn integration_cleanup(root: &Path, worktree: &Path) {
    remove_worktree(root, worktree, true).unwrap();
    std::fs::remove_dir_all(root).ok();
    std::fs::remove_dir_all(worktree).ok();
}

/// Reread the target's local changes from the current `git status` (for before/after comparisons in tests).
fn local_changes_now(root: &Path) -> LocalChanges {
    local_changes_on(&LocalHost, root).unwrap()
}

/// 2026-10-03: integrate even when the target has local changes that don't overlap (worktree-only changes to tracked files)
/// and untracked files/folders. After integration, both remain byte-for-byte unchanged and
/// aren't included in the merge commit (same as the user's main: a CLAUDE.md edit + an unpublished untracked folder).
#[test]
fn integration_keeps_local_changes_that_do_not_overlap() {
    let Some((root, worktree, branch)) = integration_fixture(
        "keep_local",
        &[
            ("CLAUDE.md", b"# guide\n"),
            ("a.txt", b"base\n"),
            ("docs/x.md", b"x\n"),
        ],
        &[
            ("a.txt", Some(b"task\n")),
            ("src/new.rs", Some(b"fn new() {}\n")),
        ],
    ) else {
        return;
    };
    // CRLF, Japanese text, non-UTF-8 bytes, and no trailing newline (content that breaks if anything rereads/rewrites it).
    let edited: &[u8] = b"# guide\r\nlocal line \xe6\x97\xa5\r\n\xff\xfe";
    std::fs::write(root.join("CLAUDE.md"), edited).unwrap();
    let untracked: [(&str, &[u8]); 4] = [
        ("docs/mycoder-router.md", b"router\r\n"),
        ("reports/2026-10.md", b"report \xe2\x9c\x93"),
        ("research_notes/deep/notes.txt", b"\x00\x01binary"),
        ("promo/banner.svg", b"<svg/>"),
    ];
    for (path, content) in untracked {
        let file = root.join(path);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, content).unwrap();
    }
    let local_before = local_changes_now(&root);
    assert_eq!(local_before.unstaged, vec!["CLAUDE.md".to_string()]);
    assert_eq!(local_before.untracked.len(), 4, "{local_before:?}");
    let before = git_head_oid_on(&LocalHost, &root).unwrap();

    let after = integrate_branch_on(&LocalHost, &root, &branch).unwrap_or_else(|error| {
        panic!("integrate despite non-overlapping local changes: {error:#}")
    });

    assert_ne!(before, after);
    let parent = |spec: &str| {
        String::from_utf8(integration_git(&root, &["rev-parse", spec]).stdout)
            .unwrap()
            .trim()
            .to_string()
    };
    assert_eq!(
        parent("HEAD^1"),
        before,
        "the target's previous HEAD is the first parent"
    );
    assert_eq!(
        parent("HEAD^2"),
        parent(&branch),
        "the Task tip is the second parent"
    );
    assert_eq!(std::fs::read(root.join("a.txt")).unwrap(), b"task\n");
    assert_eq!(
        std::fs::read(root.join("src/new.rs")).unwrap(),
        b"fn new() {}\n"
    );
    assert_eq!(
        std::fs::read(root.join("CLAUDE.md")).unwrap(),
        edited,
        "local changes remain byte-for-byte unchanged"
    );
    for (path, content) in untracked {
        assert_eq!(
            std::fs::read(root.join(path)).unwrap(),
            content,
            "untracked file remains byte-for-byte unchanged: {path}"
        );
    }
    assert_eq!(
        integration_git(&root, &["show", "HEAD:CLAUDE.md"]).stdout,
        b"# guide\n",
        "local changes aren't in the merge commit"
    );
    assert_eq!(
        local_changes_now(&root),
        local_before,
        "local changes remain unchanged after integration"
    );

    integration_cleanup(&root, &worktree);
}

/// 2026-10-03: refuse if local changes modified (or deleted) a file the integration touches, naming only those files.
/// Neither HEAD nor local changes in the target are touched.
#[test]
fn integration_refuses_local_edits_to_files_it_touches() {
    let Some((root, worktree, branch)) = integration_fixture(
        "overlap",
        &[("a.txt", b"base\n"), ("b.txt", b"b\n"), ("d.txt", b"d\n")],
        &[
            ("a.txt", Some(b"task\n")),
            ("d.txt", Some(b"task d\n")),
            ("c.txt", Some(b"new\n")),
        ],
    ) else {
        return;
    };
    std::fs::write(root.join("a.txt"), b"mine\r\n").unwrap();
    std::fs::write(root.join("b.txt"), b"unrelated\n").unwrap();
    std::fs::remove_file(root.join("d.txt")).unwrap();
    std::fs::write(root.join("notes.md"), b"memo\n").unwrap();
    let local_before = local_changes_now(&root);
    let before = git_head_oid_on(&LocalHost, &root).unwrap();

    let error = integrate_branch_on(&LocalHost, &root, &branch).unwrap_err();
    let blocking = error
        .downcast_ref::<BlockingLocalChanges>()
        .unwrap_or_else(|| panic!("returned as local changes: {error:#}"));
    assert_eq!(blocking.reason, BlockingReason::Overlapping);
    assert_eq!(
        blocking.paths,
        vec!["a.txt".to_string(), "d.txt".to_string()],
        "only changes/deletions of files the integration touches (b.txt and notes.md are unrelated)"
    );
    let message = error.to_string();
    assert!(
        message.contains("a.txt") && message.contains("d.txt"),
        "{message}"
    );
    assert_eq!(git_head_oid_on(&LocalHost, &root).unwrap(), before);
    assert_eq!(std::fs::read(root.join("a.txt")).unwrap(), b"mine\r\n");
    assert!(!root.join("c.txt").exists(), "don't integrate");
    assert_eq!(local_changes_now(&root), local_before);

    integration_cleanup(&root, &worktree);
}

/// 2026-10-03: refuse if an untracked file sits at a path where the integration adds a file. Other files in the same folder
/// or unrelated untracked files aren't named.
#[test]
fn integration_refuses_untracked_files_where_it_adds_one() {
    let Some((root, worktree, branch)) = integration_fixture(
        "untracked",
        &[("a.txt", b"base\n")],
        &[
            ("new.txt", Some(b"task\n")),
            ("dir/added.txt", Some(b"task\n")),
        ],
    ) else {
        return;
    };
    std::fs::write(root.join("new.txt"), b"mine\n").unwrap();
    std::fs::create_dir_all(root.join("dir")).unwrap();
    std::fs::write(root.join("dir/mine.txt"), b"mine\n").unwrap();
    std::fs::write(root.join("other.txt"), b"other\n").unwrap();
    let before = git_head_oid_on(&LocalHost, &root).unwrap();

    let error = integrate_branch_on(&LocalHost, &root, &branch).unwrap_err();
    let blocking = error
        .downcast_ref::<BlockingLocalChanges>()
        .unwrap_or_else(|| panic!("returned as local changes: {error:#}"));
    assert_eq!(blocking.reason, BlockingReason::Overlapping);
    assert_eq!(blocking.paths, vec!["new.txt".to_string()]);
    assert!(error.to_string().contains("new.txt"));
    assert_eq!(git_head_oid_on(&LocalHost, &root).unwrap(), before);
    assert_eq!(std::fs::read(root.join("new.txt")).unwrap(), b"mine\n");
    assert!(!root.join("dir/added.txt").exists(), "don't integrate");

    integration_cleanup(&root, &worktree);
}

/// 2026-10-03: refuse staged changes even if they don't overlap (aborting a mid-integration failure
/// may not restore them). Leave the staged content intact.
#[test]
fn integration_refuses_staged_changes() {
    let Some((root, worktree, branch)) = integration_fixture(
        "staged",
        &[("a.txt", b"base\n"), ("b.txt", b"b\n")],
        &[("a.txt", Some(b"task\n"))],
    ) else {
        return;
    };
    std::fs::write(root.join("b.txt"), b"staged\n").unwrap();
    integration_git(&root, &["add", "b.txt"]);
    let local_before = local_changes_now(&root);
    assert_eq!(local_before.staged, vec!["b.txt".to_string()]);
    let before = git_head_oid_on(&LocalHost, &root).unwrap();

    let error = integrate_branch_on(&LocalHost, &root, &branch).unwrap_err();
    let blocking = error
        .downcast_ref::<BlockingLocalChanges>()
        .unwrap_or_else(|| panic!("returned as local changes: {error:#}"));
    assert_eq!(blocking.reason, BlockingReason::Staged);
    assert_eq!(blocking.paths, vec!["b.txt".to_string()]);
    assert!(error.to_string().contains("b.txt"));
    assert_eq!(git_head_oid_on(&LocalHost, &root).unwrap(), before);
    assert_eq!(std::fs::read(root.join("a.txt")).unwrap(), b"base\n");
    assert_eq!(
        local_changes_now(&root),
        local_before,
        "staging is also unchanged"
    );
    assert_eq!(
        integration_git(&root, &["show", ":b.txt"]).stdout,
        b"staged\n"
    );

    integration_cleanup(&root, &worktree);
}
