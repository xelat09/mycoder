use super::*;
use crate::diff::buffer_diff;
use crate::test_support::scratch;
use crate::*;

#[test]
fn numstat_and_name_status_parse_nul_separated_output() {
    let counts = parse_numstat("148\t71\tcrates/a/buffer.rs\0-\t-\tassets/icon.png\0");
    assert_eq!(
        counts,
        vec![
            (148, 71, "crates/a/buffer.rs".to_string()),
            (0, 0, "assets/icon.png".to_string()),
        ]
    );
    let kinds = parse_name_status("M\0crates/a/buffer.rs\0A\0docs/new file.md\0D\0old.rs\0");
    assert_eq!(
        kinds,
        vec![
            (StatusKind::Modified, "crates/a/buffer.rs".to_string()),
            (StatusKind::Added, "docs/new file.md".to_string()),
            (StatusKind::Deleted, "old.rs".to_string()),
        ]
    );
    assert!(parse_numstat("").is_empty());
    assert!(parse_name_status("").is_empty());
}

#[test]
fn status_branch_parses_ahead_behind_dirty() {
    // Ahead/behind + dirty.
    let both = "## main...origin/main [ahead 3, behind 1]\n M src/a.rs\n?? new.txt\n";
    assert_eq!(
        parse_status_branch(both),
        WorktreeStatus {
            ahead: 3,
            behind: 1,
            dirty: true
        }
    );
    // No upstream, clean.
    assert_eq!(
        parse_status_branch("## feature\n"),
        WorktreeStatus::default()
    );
    // Ahead only.
    let ahead = "## main...origin/main [ahead 2]\n";
    assert_eq!(
        parse_status_branch(ahead),
        WorktreeStatus {
            ahead: 2,
            behind: 0,
            dirty: false
        }
    );
}

#[test]
fn git_status_and_buffer_diff_on_temp_repo() {
    let root = scratch("gitstatus");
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
    // Disable newline conversion. Windows Git defaults to core.autocrlf=true (installer default), so
    // without this, checked-out files become CRLF and the test fails with "written content differs from read content".
    // This test cares about merge/status, not newlines (WINDOWS-PORT.md §4).
    git(&["config", "core.autocrlf", "false"]);
    std::fs::write(root.join("tracked.txt"), "one\n").unwrap();
    git(&["add", "tracked.txt"]);
    git(&["commit", "-q", "-m", "init"]);
    // Modify a tracked file + add an untracked file
    std::fs::write(root.join("tracked.txt"), "two\n").unwrap();
    std::fs::write(root.join("new.txt"), "x\n").unwrap();

    let status: std::collections::HashMap<PathBuf, StatusKind> =
        git_status(&root).into_iter().collect();
    // git returns toplevel as a realpath, so canonicalize the comparison side too (macOS /var→/private/var).
    let tracked = paths::canonicalize(root.join("tracked.txt")).unwrap();
    let new = paths::canonicalize(root.join("new.txt")).unwrap();
    assert_eq!(status.get(&tracked), Some(&StatusKind::Modified));
    assert_eq!(status.get(&new), Some(&StatusKind::Untracked));

    // buffer_diff: HEAD="one\n" vs current "two\n" → one Modified line
    let hunks = buffer_diff(&tracked, "two\n");
    assert_eq!(hunks.len(), 1);
    assert_eq!(hunks[0].kind, HunkKind::Modified);

    let _ = std::fs::remove_dir_all(&root);
}
