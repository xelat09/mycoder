use super::*;
use crate::test_support::scratch;

#[test]
fn layout_graph_diamond_merge() {
    let raw = |hash: &str, parents: &[&str]| RawCommit {
        hash: hash.to_string(),
        parents: parents.iter().map(|parent| parent.to_string()).collect(),
        summary: String::new(),
        refs: Vec::new(),
        time_unix_secs: 0,
    };
    // C(merge B,D) / B(A) / D(A) / A(root) → diamond
    let rows = layout_graph(&[
        raw("C", &["B", "D"]),
        raw("B", &["A"]),
        raw("D", &["A"]),
        raw("A", &[]),
    ]);
    assert_eq!(rows.len(), 4);
    // C is in lane 0, branching to lane 1 for D
    assert_eq!(rows[0].dot_lane, 0);
    assert!(rows[0].connectors.contains(&1), "C→D branch connector");
    // D is in lane 1
    assert_eq!(rows[2].dot_lane, 1);
    // Two lanes merge at A (lane 1→0)
    assert_eq!(rows[3].dot_lane, 0);
    assert!(rows[3].connectors.contains(&1), "D's lane merges at A");
    // A is the root (no lines extending downward)
    assert!(rows[3].lanes_out.is_empty());
}

#[test]
fn git_log_graph_linear_on_temp_repo() {
    let root = scratch("gitgraph");
    std::fs::create_dir_all(&root).unwrap();
    let git = |args: &[&str]| {
        child_process::command("git")
            .current_dir(&root)
            .args(args)
            .output()
            .expect("git ran")
    };
    if !git(&["init", "-q"]).status.success() {
        return;
    }
    git(&["config", "user.email", "t@example.com"]);
    git(&["config", "user.name", "tester"]);
    // Disable newline conversion. Windows Git defaults to core.autocrlf=true (installer default), so
    // without this, checked-out files become CRLF and the test fails with "written content differs from read content".
    // This test cares about merge/status, not newlines (WINDOWS-PORT.md §4).
    git(&["config", "core.autocrlf", "false"]);
    for name in ["one", "two", "three"] {
        std::fs::write(root.join("a.txt"), format!("{name}\n")).unwrap();
        git(&["add", "-A"]);
        git(&["commit", "-q", "-m", name]);
    }
    let graph = git_log_graph(&root, 10);
    assert_eq!(graph.len(), 3);
    // Linear history → all in lane 0, summaries newest-first (three → two → one)
    assert!(graph.iter().all(|commit| commit.dot_lane == 0));
    assert_eq!(graph[0].summary, "three");
    assert_eq!(graph[2].summary, "one");
    let _ = std::fs::remove_dir_all(&root);
}
