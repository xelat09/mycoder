//! GPUI-backed tests for the search panel: scroll-follow of the selection and
//! virtualization of the results list. The pure row model is tested in `rows.rs`.

use crate::SearchPanel;
use gpui::{hsla, Entity, TestAppContext, VisualTestContext};
use search::{FileMatch, Match};
use std::ops::Range;
use std::path::{Path, PathBuf};
use theme_core::Theme;

/// One file whose matches are consecutive lines, each with a distinct preview.
fn file_match(path: &str, lines: Range<usize>) -> FileMatch {
    FileMatch {
        path: PathBuf::from(path),
        matches: lines
            .map(|line| Match {
                line,
                column: 0,
                byte_range: 0..4,
                line_text: format!("alpha line {line}"),
                line_text_offset: 0,
            })
            .collect(),
    }
}

/// A panel showing static results (the References / Diagnostics mode) in a test window.
fn open_panel(
    cx: &mut TestAppContext,
    results: Vec<FileMatch>,
) -> (Entity<SearchPanel>, &mut VisualTestContext) {
    cx.add_window_view(|_, cx| {
        let return_focus = cx.focus_handle();
        SearchPanel::with_results(
            host::LocalHost::shared(),
            PathBuf::from("/p"),
            "alpha".to_string(),
            results,
            Theme::dark(),
            hsla(0.5, 0.5, 0.5, 1.0),
            return_focus,
            cx,
        )
    })
}

/// A live panel (no static results) rooted at `root`, in a test window.
fn open_live_panel<'a>(
    cx: &'a mut TestAppContext,
    root: &Path,
) -> (Entity<SearchPanel>, &'a mut VisualTestContext) {
    let root = root.to_path_buf();
    cx.add_window_view(|_, cx| {
        let return_focus = cx.focus_handle();
        SearchPanel::new(
            host::LocalHost::shared(),
            root,
            Theme::dark(),
            hsla(0.5, 0.5, 0.5, 1.0),
            return_focus,
            cx,
        )
    })
}

/// A fresh scratch directory for a test (unique per tag and process).
fn temp_dir(tag: &str) -> PathBuf {
    let path = std::env::temp_dir().join(format!("mycoder_search_ui_{tag}_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&path);
    std::fs::create_dir_all(&path).expect("create the scratch dir");
    path
}

/// A history entry with every option off, for tests that only care about the query.
fn entry(query: &str, last_used: i64) -> storage::SearchHistoryEntry {
    storage::SearchHistoryEntry {
        query: query.to_string(),
        is_regex: false,
        case_sensitive: false,
        include_hidden: false,
        scope: None,
        last_used,
    }
}

/// The offset the results list is scrolled to.
fn scroll_offset(cx: &mut VisualTestContext, panel: &Entity<SearchPanel>) -> f32 {
    cx.update(|_, app| {
        panel
            .read(app)
            .list_scroll
            .0
            .borrow()
            .base_handle
            .offset()
            .y
            .into()
    })
}

#[gpui::test]
fn scroll_target_follows_the_selection(cx: &mut TestAppContext) {
    // Taller than the test window: 20 files of 40 lines each.
    let results = (0..20)
        .map(|file| file_match(&format!("f{file}.rs"), 0..40))
        .collect();
    let (panel, cx) = open_panel(cx, results);

    // Rows: a file header, then one match row per line. The panel opens on the
    // first match row, at the top.
    assert_eq!(scroll_offset(cx, &panel), 0.0);

    cx.update(|_, app| panel.update(app, |panel, cx| panel.select_edge(true, cx)));
    cx.update(|window, cx| window.draw(cx).clear(cx));
    let bottom = scroll_offset(cx, &panel);
    assert!(
        bottom < 0.0,
        "End scrolls the last match into view (offset is negative when scrolled down), got {bottom}"
    );

    cx.update(|_, app| panel.update(app, |panel, cx| panel.select_edge(false, cx)));
    cx.update(|window, cx| window.draw(cx).clear(cx));
    let top = scroll_offset(cx, &panel);
    // `Nearest` only scrolls when the row is out of view, so the first match can sit at
    // the top edge instead of exactly 0: assert we are back at the first page.
    assert!(
        (-100.0..=0.0).contains(&top),
        "Home scrolls back to the first match, got {top} (was {bottom})"
    );
}

#[gpui::test]
fn a_large_result_set_draws_only_visible_rows(cx: &mut TestAppContext) {
    // 20,000 matches in one file, with the per-file line cap lifted: the row model is
    // large, the drawn list is not.
    let (panel, cx) = open_panel(cx, vec![file_match("big.rs", 0..20_000)]);
    cx.update(|_, app| panel.update(app, |panel, cx| panel.expand_more(0, cx)));
    assert_eq!(cx.update(|_, app| panel.read(app).rows.len()), 20_001);

    cx.simulate_accessibility_activation();
    cx.update(|window, cx| window.draw(cx).clear(cx));
    let json = cx
        .update(|window, _| window.debug_a11y_tree_json())
        .expect("a tree was captured");

    // A 1080px-high test window fits about 50 rows of 20px; the drawn tree holds only
    // those, not the 20,000 rows of the model.
    let drawn = json.matches("\"role\": \"ListBoxOption\"").count();
    assert!(drawn > 0, "match rows reach the tree: {json}");
    assert!(drawn < 200, "only the visible rows are built, got {drawn}");

    let selected = json.matches("\"selected\": true").count();
    assert_eq!(selected, 1, "exactly the selected row is marked: {json}");
}

/// Moved from `lib.rs`: the scope chip's label is root-relative.
#[test]
fn scope_label_is_relative_to_the_project() {
    assert_eq!(
        crate::scope_label(Path::new("/p"), Some(Path::new("/p/src/ui"))),
        Some("src/ui/".to_string())
    );
    assert_eq!(crate::scope_label(Path::new("/p"), None), None);
}

/// Moved from `lib.rs`: flat indices enumerate files in order.
#[test]
fn total_and_flat_indices_follow_file_order() {
    let results = [2usize, 0, 3];
    let flat: Vec<_> = results
        .iter()
        .enumerate()
        .flat_map(|(file, count)| (0..*count).map(move |item| (file, item)))
        .collect();
    assert_eq!(flat, vec![(0, 0), (0, 1), (2, 0), (2, 1), (2, 2)]);
}

#[gpui::test]
fn static_results_never_become_a_live_search(cx: &mut TestAppContext) {
    let (panel, cx) = open_panel(cx, vec![file_match("a.rs", 0..2)]);
    assert!(cx.update(|_, app| panel.read(app).static_mode));

    // Let the debounce window pass: the title must not start a search of itself.
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(500));
    cx.run_until_parked();
    let (running, error) = cx.update(|_, app| {
        let panel = panel.read(app);
        (panel.running, panel.error.is_some())
    });
    assert!(!running, "no search started from the static title");
    assert!(!error, "no search failed in the background");
}

#[gpui::test]
fn static_mode_hands_the_field_back(cx: &mut TestAppContext) {
    let (panel, cx) = open_panel(cx, vec![file_match("a.rs", 0..2)]);
    cx.update(|window, app| panel.update(app, |panel, cx| panel.exit_static_mode(window, cx)));
    assert!(!cx.update(|_, app| panel.read(app).static_mode));
}

#[gpui::test]
fn recent_searches_load_from_storage(cx: &mut TestAppContext) {
    let project = temp_dir("history");
    let storage = storage::Storage::open(&project.join("mycoder.db")).expect("open the DB");
    let root = project.to_string_lossy().to_string();
    storage.record_search(&root, entry("fn main", 10)).unwrap();
    storage.record_search(&root, entry("todo", 20)).unwrap();

    let (panel, cx) = open_live_panel(cx, &project);
    cx.update(|_, app| panel.update(app, |panel, cx| panel.set_storage(storage.clone(), cx)));
    cx.run_until_parked();

    let queries: Vec<String> = cx.update(|_, app| {
        panel
            .read(app)
            .history
            .entries
            .iter()
            .map(|entry| entry.query.clone())
            .collect()
    });
    assert_eq!(
        queries,
        vec!["todo".to_string(), "fn main".to_string()],
        "newest first"
    );
}

#[gpui::test]
fn applying_a_history_row_restores_its_flags(cx: &mut TestAppContext) {
    let project = temp_dir("apply");
    let storage = storage::Storage::open(&project.join("mycoder.db")).expect("open the DB");
    let root = project.to_string_lossy().to_string();
    let mut saved = entry("alpha", 5);
    saved.is_regex = true;
    saved.case_sensitive = true;
    saved.include_hidden = true;
    storage.record_search(&root, saved).unwrap();

    let (panel, cx) = open_live_panel(cx, &project);
    cx.update(|_, app| panel.update(app, |panel, cx| panel.set_storage(storage.clone(), cx)));
    cx.run_until_parked();
    cx.update(|_, app| panel.update(app, |panel, cx| panel.apply_history(0, cx)));

    let (query, is_regex, case_sensitive, include_hidden) = cx.update(|_, app| {
        let panel = panel.read(app);
        (
            panel.query.clone(),
            panel.is_regex,
            panel.case_sensitive,
            panel.include_hidden,
        )
    });
    assert_eq!(query, "alpha", "the field is filled from the row");
    assert!(is_regex && case_sensitive && include_hidden);
}

#[gpui::test]
fn the_first_open_restores_the_newest_flags_once(cx: &mut TestAppContext) {
    let project = temp_dir("restore");
    let storage = storage::Storage::open(&project.join("mycoder.db")).expect("open the DB");
    let root = project.to_string_lossy().to_string();
    let mut saved = entry("alpha", 5);
    saved.case_sensitive = true;
    storage.record_search(&root, saved).unwrap();

    let (panel, cx) = open_live_panel(cx, &project);
    cx.update(|_, app| panel.update(app, |panel, cx| panel.set_storage(storage.clone(), cx)));
    cx.run_until_parked();
    cx.update(|_, app| panel.update(app, |panel, cx| panel.prepare_recent(cx)));
    assert!(cx.update(|_, app| panel.read(app).case_sensitive));

    // The user turns it off; reopening the tab must keep that choice.
    cx.update(|_, app| panel.update(app, |panel, cx| panel.toggle_case(cx)));
    cx.update(|_, app| panel.update(app, |panel, cx| panel.prepare_recent(cx)));
    assert!(!cx.update(|_, app| panel.read(app).case_sensitive));
}

#[gpui::test]
fn reopening_selects_the_last_opened_match(cx: &mut TestAppContext) {
    let (panel, cx) = open_panel(cx, vec![file_match("a.rs", 0..3)]);
    // Rows: header at 0, one match row per line at 1..=3. Open the third line.
    cx.update(|_, app| {
        panel.update(app, |panel, cx| {
            panel.selected = 3;
            assert!(panel.open_selected(cx));
        })
    });
    // Move away, then reopen: the selection returns to what was opened.
    cx.update(|_, app| panel.update(app, |panel, _| panel.selected = 1));
    cx.update(|_, app| panel.update(app, |panel, cx| panel.restore_last_opened(cx)));
    assert_eq!(cx.update(|_, app| panel.read(app).selected), 3);
}
