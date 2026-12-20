use super::*;
use crate::test_support::hook_repo;
use crate::test_support::*;
use crate::*;

/// Diff-tab body has exactly one output line per source line: the printer appends a newline only
/// when the token lacks one, so line terminators are not doubled. The approval-card diff and
/// `mycodercli --diff` use the same function.
#[test]
fn unified_diff_has_one_line_per_diff_line() {
    let diff = unified_diff_labeled("same\nold\n", "same\nnew\n", "a/left", "b/right")
        .expect("there is a diff");
    assert_eq!(
        diff,
        "--- a/left\n+++ b/right\n@@ -1,2 +1,2 @@\n same\n-old\n+new\n"
    );
    // CRLF produces the same form (don't carry trailing \r into the body).
    assert_eq!(
        unified_diff_labeled("same\r\nold\r\n", "same\r\nnew\r\n", "a/left", "b/right"),
        Some(diff)
    );
    assert_eq!(unified_diff_labeled("x\n", "x\n", "a", "b"), None);
}

#[test]
fn hunk_stage_round_trip_on_temp_repo() {
    let dir = std::env::temp_dir().join(format!("mycoder_hunk_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let run = |args: &[&str]| {
        child_process::command("git")
            .current_dir(&dir)
            .args(args)
            .output()
            .unwrap()
    };
    run(&["init", "-q"]);
    run(&[
        "-c",
        "user.email=t@t",
        "-c",
        "user.name=t",
        "commit",
        "-q",
        "--allow-empty",
        "-m",
        "init",
    ]);
    let file = dir.join("a.txt");
    std::fs::write(&file, "one\ntwo\nthree\n").unwrap();
    run(&["add", "."]);
    run(&[
        "-c",
        "user.email=t@t",
        "-c",
        "user.name=t",
        "commit",
        "-q",
        "-m",
        "base",
    ]);
    // Create two hunks: append at the start + change at the end
    let current = "zero\none\ntwo\nTHREE\n";
    std::fs::write(&file, current).unwrap();
    let host = host::LocalHost::shared();
    let hunks = buffer_diff_on(host.as_ref(), &file, current);
    assert_eq!(hunks.len(), 2, "hunks: {hunks:?}");
    // Stage only the first hunk (adding zero)
    let head = head_text_on(host.as_ref(), &file).unwrap();
    let head_lines: Vec<&str> = head.lines().collect();
    let current_lines: Vec<&str> = current.lines().collect();
    let patch = hunk_patch_text("a.txt", &head_lines, &current_lines, &hunks[0]);
    apply_patch_to_index_on(host.as_ref(), &dir, &patch).expect("can stage");
    // The index should have only the zero addition; THREE should be unstaged
    let staged = String::from_utf8(run(&["diff", "--cached"]).stdout).unwrap();
    assert!(staged.contains("+zero"), "staged: {staged}");
    assert!(!staged.contains("+THREE"), "staged: {staged}");
    let unstaged = String::from_utf8(run(&["diff"]).stdout).unwrap();
    assert!(unstaged.contains("+THREE"), "unstaged: {unstaged}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn diff_hunks_classifies_add_modify_remove() {
    // Identical → no hunks
    assert!(diff_hunks("a\nb\n", "a\nb\n").is_empty());
    // Change (b→B) → Modified, current lines 0..1
    let modified = diff_hunks("a\n", "b\n");
    assert_eq!(modified.len(), 1);
    assert_eq!(modified[0].kind, HunkKind::Modified);
    assert_eq!(modified[0].new_range, 0..1);
    // Addition (insert b) → Added, current lines 1..2
    let added = diff_hunks("a\n", "a\nb\n");
    assert_eq!(added.len(), 1);
    assert_eq!(added[0].kind, HunkKind::Added);
    assert_eq!(added[0].new_range, 1..2);
    // Deletion (remove b) → Removed, current lines 1..1 (boundary)
    let removed = diff_hunks("a\nb\n", "a\n");
    assert_eq!(removed.len(), 1);
    assert_eq!(removed[0].kind, HunkKind::Removed);
    assert_eq!(removed[0].new_range, 1..1);
}

/// **The gutter must not show "all lines Modified"** (acceptance criterion in WINDOWS-PORT.md §W4).
///
/// Windows Git defaults to `core.autocrlf=true` from its installer, so
/// **index LF, worktree CRLF** is a common state. A naive comparison makes
/// every line look different and **turns the gutter of an unchanged file completely red**.
///
/// A `.gitattributes` workaround isn't viable because "mycoder opens other people's repos"
/// (§4). So **mycoder must normalize to LF before comparing** — that's the only path, and
/// this test pins it down.
///
/// The same situation can be created on macOS / Linux (by setting autocrlf explicitly), so
/// it's set up to **run on every platform**.
#[test]
fn gutter_ignores_line_ending_differences_but_not_real_edits() {
    let root = scratch("crlf-gutter");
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
    // **Deliberately set true like the Windows default to reproduce this trap.**
    git(&["config", "core.autocrlf", "true"]);

    // The index holds LF (autocrlf=true converts CRLF→LF on commit).
    let file = root.join("note.txt");
    std::fs::write(&file, "alpha\nbeta\ngamma\n").unwrap();
    git(&["add", "note.txt"]);
    git(&["commit", "-q", "-m", "init"]);

    // Make the worktree CRLF (same as what checkout does with autocrlf=true).
    std::fs::write(&file, "alpha\r\nbeta\r\ngamma\r\n").unwrap();
    let working = std::fs::read_to_string(&file).unwrap();
    assert!(working.contains("\r\n"), "worktree isn't CRLF");

    let tracked = paths::canonicalize(&file).unwrap();

    // ① Only newlines differ = no gutter lines at all (the main point).
    assert!(
        buffer_diff(&tracked, &working).is_empty(),
        "gutter appeared from newline differences alone (reproducing all-lines-Modified)"
    );

    // ② Normalization doesn't **hide real changes**. Change one line while keeping CRLF.
    let edited = "alpha\r\nBETA\r\ngamma\r\n";
    let hunks = buffer_diff(&tracked, edited);
    assert_eq!(hunks.len(), 1, "real change doesn't appear as one hunk");
    assert_eq!(hunks[0].kind, HunkKind::Modified);

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn unified_diff_body_has_one_line_per_diff_line() {
    let body = unified_diff_body("a\n\nb\n", "a\n\nc\n").unwrap();
    assert_eq!(
        body.lines().collect::<Vec<_>>(),
        ["@@ -1,3 +1,3 @@", " a", " ", "-b", "+c"]
    );
    // A trailing-newline-only difference also appears as a diff (one line replaced).
    let body = unified_diff_body("a\n", "a").unwrap();
    assert_eq!(
        body.lines().collect::<Vec<_>>(),
        ["@@ -1,1 +1,1 @@", "-a", "+a"]
    );
    assert_eq!(
        unified_diff_body("a\r\nb\r\n", "a\nb\n"),
        None,
        "newline style alone isn't a diff"
    );
}

/// Diffs opened from Fleet's "Changes" compare against the Task's base. Changes already committed by the agent
/// disappear when compared to HEAD but appear when compared to base. Distinguish deletion, addition, and whole-folder deletion.
#[test]
fn diff_against_a_base_commit_shows_committed_deleted_and_new_files() {
    let Some(root) = hook_repo("diff_base") else {
        return;
    };
    let host = LocalHost::shared();
    std::fs::create_dir_all(root.join("sub")).unwrap();
    std::fs::write(root.join("a.txt"), "one\n").unwrap();
    std::fs::write(root.join("gone.txt"), "bye\n").unwrap();
    std::fs::write(root.join("sub").join("deep.txt"), "deep\n").unwrap();
    stage_all(&root).unwrap();
    commit(&root, "base").unwrap();
    let base = git_head_oid_on(host.as_ref(), &root).unwrap();

    // Agent commit (after base) + worktree deletions and additions.
    std::fs::write(root.join("a.txt"), "two\n").unwrap();
    stage_all(&root).unwrap();
    commit(&root, "agent").unwrap();
    std::fs::remove_file(root.join("gone.txt")).unwrap();
    std::fs::remove_dir_all(root.join("sub")).unwrap();
    std::fs::write(root.join("new.txt"), "new\n").unwrap();

    let a = root.join("a.txt");
    let task_base = DiffBase::Commit(base.clone());
    assert_eq!(
        diff_file_on(host.as_ref(), &a, &DiffBase::Head, Some("two\n")),
        FileDiff::Unchanged,
        "committed changes disappear under HEAD comparison (reproducing the fixed bug)"
    );
    match diff_file_on(host.as_ref(), &a, &task_base, Some("two\n")) {
        FileDiff::Modified(body) => {
            assert!(body.contains("-one") && body.contains("+two"), "{body}")
        }
        other => panic!("base comparison shows the content: {other:?}"),
    }
    match diff_file_on(host.as_ref(), &root.join("gone.txt"), &task_base, None) {
        FileDiff::Deleted(body) => assert!(body.contains("-bye"), "{body}"),
        other => panic!("deletion appears as deletion: {other:?}"),
    }
    match diff_file_on(
        host.as_ref(),
        &root.join("sub").join("deep.txt"),
        &task_base,
        None,
    ) {
        FileDiff::Deleted(body) => assert!(body.contains("-deep"), "{body}"),
        other => panic!("whole-folder deletion appears as deletion: {other:?}"),
    }
    match diff_file_on(
        host.as_ref(),
        &root.join("new.txt"),
        &task_base,
        Some("new\n"),
    ) {
        FileDiff::Added(body) => assert!(body.contains("+new"), "{body}"),
        other => panic!("files absent from base are additions: {other:?}"),
    }
    assert_eq!(
        diff_file_on(host.as_ref(), &root.join("never.txt"), &task_base, None),
        FileDiff::Missing
    );

    assert_eq!(
        rev_text_on(host.as_ref(), &a, &base).as_deref(),
        Some("one\n")
    );
    assert_eq!(
        rev_text_on(host.as_ref(), &root.join("new.txt"), &base),
        None
    );
    assert_eq!(
        rev_text_on(host.as_ref(), &a, "--output=/tmp/mycoder-probe"),
        None,
        "don't pass revs that look like options to git"
    );
    assert_eq!(task_base.label(), base[..7]);
    assert_eq!(DiffBase::Head.label(), "HEAD");
    let _ = std::fs::remove_dir_all(&root);
}
