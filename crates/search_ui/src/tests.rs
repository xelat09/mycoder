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
