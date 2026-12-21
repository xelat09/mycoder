//! Engine tests run against `LocalHost` and real temp trees: the interesting failures here
//! are file-shaped (NUL bytes, BOMs, giant single lines), which mocks cannot reproduce.

use super::{search_one, search_project, Counters, ProjectSearchSpec, SearchSummary, SearchUpdate};
use crate::PREVIEW_BYTES;
use host::LocalHost;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

fn temp_tree(tag: &str) -> PathBuf {
    let root = std::env::temp_dir().join(format!("mycoder_search_{}_{tag}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).expect("create the tree");
    root
}

fn write(path: &Path, contents: &str) {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).expect("create the folder");
    }
    std::fs::write(path, contents).expect("write the file");
}

/// Runs a search to completion and returns the batches in arrival order plus the summary.
fn collect(root: &Path, spec: ProjectSearchSpec) -> (Vec<super::FileMatch>, SearchSummary) {
    collect_with_cancel(root, spec, Arc::new(AtomicBool::new(false)))
}

fn collect_with_cancel(
    root: &Path,
    spec: ProjectSearchSpec,
    cancel: Arc<AtomicBool>,
) -> (Vec<super::FileMatch>, SearchSummary) {
    let (tx, rx) = std::sync::mpsc::channel();
    search_project(
        LocalHost::shared(),
        root.to_path_buf(),
        spec,
        cancel,
        move |update| tx.send(update).is_ok(),
    )
    .expect("the search runs");
    let mut files = Vec::new();
    let mut summary = SearchSummary::default();
    for update in rx {
        match update {
            SearchUpdate::Batch(batch) => files.extend(batch),
            SearchUpdate::Done(done) => summary = done,
            SearchUpdate::Failed(_) => {}
        }
    }
    (files, summary)
}

/// 40 files across two chunks: parallel workers must not reorder the stream.
#[test]
fn results_arrive_in_path_order_across_chunks() {
    let root = temp_tree("order");
    for index in 0..40 {
        write(
            &root.join(format!("file{index:03}.txt")),
            &"needle\n".repeat(3),
        );
    }
    let (files, _) = collect(&root, ProjectSearchSpec::new("needle", false, false, false));
    assert_eq!(files.len(), 40, "every file is a hit");
    let mut expected: Vec<PathBuf> = files.iter().map(|file| file.path.clone()).collect();
    expected.sort();
    assert_eq!(
        files
            .iter()
            .map(|file| file.path.clone())
            .collect::<Vec<_>>(),
        expected,
        "batches arrive in path order"
    );
    std::fs::remove_dir_all(&root).expect("clean up");
}

/// Cancelling from inside the first batch must stop the search within a chunk or two.
#[test]
fn cancellation_stops_the_search_early() {
    let root = temp_tree("cancel");
    for index in 0..200 {
        write(
            &root.join(format!("f{index:03}.txt")),
            &"needle\n".repeat(50),
        );
    }
    let cancel = Arc::new(AtomicBool::new(false));
    let cancel_from_emit = cancel.clone();
    let (tx, rx) = std::sync::mpsc::channel();
    search_project(
        LocalHost::shared(),
        root.clone(),
        ProjectSearchSpec::new("needle", false, false, false),
        cancel.clone(),
        move |update| {
            if matches!(update, SearchUpdate::Batch(_)) {
                cancel_from_emit.store(true, Ordering::Relaxed);
            }
            tx.send(update).is_ok()
        },
    )
    .expect("the search runs");
    let mut batches = 0;
    let mut done = false;
    for update in rx {
        match update {
            SearchUpdate::Batch(_) => batches += 1,
            SearchUpdate::Done(_) => done = true,
            SearchUpdate::Failed(_) => {}
        }
    }
    assert!(done, "the summary still arrives after a cancel");
    assert!(
        batches <= 3,
        "the search stops within a chunk or two, saw {batches} batches"
    );
    std::fs::remove_dir_all(&root).expect("clean up");
}

/// A NUL byte marks a binary file: skipped, counted, never a hit.
#[test]
fn binary_files_are_skipped_and_counted() {
    let root = temp_tree("binary");
    std::fs::write(root.join("bundle.bin"), b"needle\x00needle\n").expect("write binary");
    write(&root.join("text.txt"), "needle\n");
    let (files, summary) = collect(&root, ProjectSearchSpec::new("needle", false, false, true));
    assert_eq!(summary.skipped_binary, 1);
    assert_eq!(summary.files_searched, 1);
    assert_eq!(files.len(), 1);
    assert_eq!(files[0].path, root.join("text.txt"));
    std::fs::remove_dir_all(&root).expect("clean up");
}

/// Over the size cap a file counts as `skipped_large` instead of being read.
#[test]
fn large_files_are_skipped_and_counted() {
    let root = temp_tree("large");
    std::fs::write(root.join("huge.txt"), vec![b'a'; 17 * 1024 * 1024]).expect("write huge");
    write(&root.join("small.txt"), "needle\n");
    let (files, summary) = collect(&root, ProjectSearchSpec::new("needle", false, false, false));
    assert_eq!(summary.skipped_large, 1);
    assert_eq!(files.len(), 1, "only the small file is searched");
    std::fs::remove_dir_all(&root).expect("clean up");
}

/// A huge single line yields a bounded, char-boundary-safe excerpt with consistent offsets.
#[test]
fn long_lines_are_bounded_at_char_boundaries() {
    let root = temp_tree("longline");
    let mut line = "ααββ".repeat(6_000); // 48_000 bytes of two-byte chars
    line.push_str("needle");
    line.push_str(&"γγγγ".repeat(3_000));
    line.push('\n');
    write(&root.join("minified.js"), &line);
    let (files, _) = collect(&root, ProjectSearchSpec::new("needle", false, false, false));
    assert_eq!(files.len(), 1);
    assert_eq!(files[0].matches.len(), 1);
    let found = &files[0].matches[0];
    assert!(
        found.line_text.len() <= PREVIEW_BYTES + "needle".len() + 8,
        "the excerpt is bounded, got {} bytes",
        found.line_text.len()
    );
    assert!(
        found.line_text_offset > 0,
        "the excerpt starts inside the line"
    );
    assert_eq!(
        &found.line_text[found.column..found.column + "needle".len()],
        "needle",
        "column points at the match inside the excerpt"
    );
    assert_eq!(found.line, 0);
    std::fs::remove_dir_all(&root).expect("clean up");
}

/// The match cap stops the search and is reported, and every hit on a grouped line shares
/// the same excerpt with its own column.
#[test]
fn match_cap_sets_truncated_and_grouped_hits_share_the_preview() {
    let root = temp_tree("cap");
    write(&root.join("many.txt"), &("needle ".repeat(60) + "\n"));
    let mut spec = ProjectSearchSpec::new("needle", false, false, false);
    spec.max_matches = 10;
    let (files, summary) = collect(&root, spec);
    assert!(summary.truncated, "the cap is reported");
    assert!(summary.matches >= 10, "at least the cap was collected");
    assert_eq!(files.len(), 1);
    assert_eq!(files[0].matches.len(), 60, "hits on the same line group");
    let first = &files[0].matches[0];
    for found in &files[0].matches {
        assert_eq!(found.line, 0, "every hit is on the first line");
        assert_eq!(
            found.line_text_offset, first.line_text_offset,
            "grouped hits share one excerpt per line"
        );
        assert_eq!(
            &found.line_text[found.column..found.column + "needle".len()],
            "needle"
        );
    }
    std::fs::remove_dir_all(&root).expect("clean up");
}

/// Dot-directories are excluded unless the spec includes them.
#[test]
fn hidden_files_are_excluded_unless_included() {
    let root = temp_tree("hidden");
    write(&root.join(".opencode/secret.txt"), "needle\n");
    write(&root.join("visible.txt"), "needle\n");

    let (files, _) = collect(&root, ProjectSearchSpec::new("needle", false, false, false));
    assert_eq!(files.len(), 1, "hidden files stay out by default");
    assert_eq!(files[0].path, root.join("visible.txt"));

    let (files, _) = collect(&root, ProjectSearchSpec::new("needle", false, false, true));
    assert_eq!(files.len(), 2, "the toggle includes them");
    std::fs::remove_dir_all(&root).expect("clean up");
}

/// A folder scope passes the folder as the root: only files inside it are searched (D18).
#[test]
fn folder_scope_searches_only_inside_the_folder() {
    let root = temp_tree("scope");
    write(&root.join("top.txt"), "TODO top\n");
    write(&root.join("sub/a.txt"), "TODO a\n");
    write(&root.join("sub/deeper/b.txt"), "TODO b\n");
    let (whole, _) = collect(&root, ProjectSearchSpec::new("TODO", false, true, false));
    assert_eq!(whole.len(), 3);
    let (scoped, _) = collect(
        &root.join("sub"),
        ProjectSearchSpec::new("TODO", false, true, false),
    );
    let mut paths: Vec<PathBuf> = scoped.into_iter().map(|file| file.path).collect();
    paths.sort();
    assert_eq!(
        paths,
        vec![root.join("sub/a.txt"), root.join("sub/deeper/b.txt")],
        "files outside the folder are not returned"
    );
    std::fs::remove_dir_all(&root).expect("clean up");
}

/// A UTF-16 file (BOM) is decoded and searched; offsets refer to the decoded text.
#[test]
fn utf16_files_are_decoded_and_searched() {
    let root = temp_tree("utf16");
    let mut bytes = vec![0xFF, 0xFE];
    for unit in "needle in utf16\nsecond needle\n".encode_utf16() {
        bytes.extend_from_slice(&unit.to_le_bytes());
    }
    std::fs::write(root.join("unicode.txt"), bytes).expect("write utf16");
    let (files, summary) = collect(&root, ProjectSearchSpec::new("needle", false, false, false));
    assert_eq!(files.len(), 1, "the file is searched, not skipped");
    assert_eq!(summary.skipped_binary, 0, "a BOM is not a NUL hit");
    assert_eq!(files[0].matches.len(), 2);
    assert_eq!(files[0].matches[0].line, 0);
    assert_eq!(files[0].matches[1].line, 1);
    assert_eq!(
        files[0].matches[0].byte_range,
        0.."needle".len(),
        "offsets refer to the decoded text"
    );
    std::fs::remove_dir_all(&root).expect("clean up");
}

/// Regex mode passes the pattern through; an unsearched file is not counted as searched.
#[test]
fn regex_mode_and_summary_counts() {
    let root = temp_tree("regex");
    write(&root.join("a.txt"), "fn one() {}\nfn two() {}\n");
    write(&root.join("b.txt"), "nothing here\n");
    let (files, summary) = collect(&root, ProjectSearchSpec::new(r"fn \w+", true, true, false));
    assert_eq!(files.len(), 1);
    assert_eq!(files[0].matches.len(), 2);
    assert_eq!(summary.files_listed, 2);
    assert_eq!(summary.files_searched, 1, "only files with hits count");
    assert!(!summary.truncated);
    assert!(!summary.files_limited);
    std::fs::remove_dir_all(&root).expect("clean up");
}

/// `search_one` skips unreadable files without disturbing the counters (unit-level check).
#[test]
fn search_one_on_a_missing_file_is_none() {
    let root = temp_tree("missing");
    let matcher = super::build_matcher(&ProjectSearchSpec::new("needle", false, false, false))
        .expect("matcher");
    let counters = Counters::default();
    let found = search_one(
        LocalHost::shared().as_ref(),
        &root.join("gone.txt"),
        &matcher,
        &AtomicBool::new(false),
        &counters,
    );
    assert!(found.is_none());
    assert_eq!(counters.searched.load(Ordering::Relaxed), 0);
    std::fs::remove_dir_all(&root).expect("clean up");
}
