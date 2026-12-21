use super::*;

const SAMPLE: &str = "fn main() {\n    let a = 1;\n    let b = 2;\n}\n";
const NESTED: &str = "fn main() {\n    if true {\n        let b = 2;\n    }\n}\n";

fn editor_with<'a>(
    text: &str,
    cx: &'a mut gpui::TestAppContext,
) -> (Entity<EditorView>, &'a mut gpui::VisualTestContext) {
    let (editor, cx) = cx.add_window_view(|_, cx| {
        EditorView::new(Buffer::from_str(text), Theme::dark(), gpui::red(), cx)
    });
    cx.simulate_resize(gpui::size(px(800.), px(600.)));
    cx.run_until_parked();
    cx.update(|window, cx| window.draw(cx).clear(cx));
    (editor, cx)
}

/// A click on the gutter marker toggles the fold: the hidden rows disappear from the display map
/// and come back on the second click.
#[gpui::test]
fn gutter_marker_click_toggles_the_fold(cx: &mut gpui::TestAppContext) {
    let (editor, cx) = editor_with(SAMPLE, cx);
    let (origin, expanded_rows) = editor.update_in(cx, |editor, _, _| {
        assert!(
            editor.folds.range_starting_at(0).is_some(),
            "the Rust block is foldable"
        );
        (
            editor.content_origin.expect("drawn"),
            editor.wrap_map.total_display_rows(),
        )
    });
    assert_eq!(expanded_rows, 5, "4 lines + trailing empty line");

    // Marker sits at the right edge of the gutter, on row 0.
    let marker = gpui::point(origin.x - px(6.), origin.y + px(5.));
    cx.simulate_click(marker, gpui::Modifiers::none());
    cx.run_until_parked();
    cx.update(|window, cx| window.draw(cx).clear(cx));
    editor.update_in(cx, |editor, _, _| {
        assert!(editor.folds.is_folded(0));
        assert_eq!(editor.folds.visible_row(1), None, "body lines are hidden");
        assert_eq!(editor.wrap_map.total_display_rows(), 2, "header + tail");
    });

    // Vertical movement skips the hidden rows: from the header the next row is the line after
    // the fold, not the first hidden one.
    editor.update_in(cx, |editor, window, cx| {
        editor.move_down(&MoveDown, window, cx);
    });
    editor.update_in(cx, |editor, _, _| {
        let row = editor
            .buffer
            .snapshot()
            .byte_to_point(editor.primary().head)
            .row;
        assert_eq!(row, 4, "down jumps over the folded block");
    });

    cx.simulate_click(marker, gpui::Modifiers::none());
    cx.run_until_parked();
    editor.update_in(cx, |editor, _, _| {
        assert!(!editor.folds.is_folded(0));
        assert_eq!(editor.wrap_map.total_display_rows(), expanded_rows);
    });
}

/// Fold/unfold actions close the range at the caret and pull it to the fold header when it sits
/// on a hidden line.
#[gpui::test]
fn fold_actions_fold_at_caret_and_clamp_the_caret(cx: &mut gpui::TestAppContext) {
    let (editor, cx) = editor_with(NESTED, cx);
    editor.update_in(cx, |editor, window, cx| {
        editor.focus_handle.focus(window, cx)
    });

    // Caret on line 2: folding closes the innermost range (1..4) and clamps the caret to line 1.
    let line_two = NESTED.find("        let b").expect("line 2");
    editor.update_in(cx, |editor, _, _| {
        editor
            .buffer
            .set_selections(vec![Selection::cursor(line_two)]);
    });
    let focus = editor.read_with(cx, |editor, _| editor.focus_handle.clone());
    cx.update(|window, cx| focus.dispatch_action(&Fold, window, cx));
    cx.run_until_parked();
    editor.update_in(cx, |editor, window, _| {
        assert!(
            editor.folds.is_folded(1),
            "innermost block folded: {:?} focused={}",
            editor.folds.folded_starts().collect::<Vec<_>>(),
            editor.focus_handle.is_focused(window)
        );
        let row = editor
            .buffer
            .snapshot()
            .byte_to_point(editor.primary().head)
            .row;
        assert_eq!(row, 1, "caret moved to the fold header");
    });

    // The same key again folds the next outer level (line 0). The caret on line 1 is now hidden
    // by the outer fold, so it is clamped to line 0.
    cx.update(|window, cx| focus.dispatch_action(&Fold, window, cx));
    cx.run_until_parked();
    editor.update_in(cx, |editor, _, _| {
        assert!(editor.folds.is_folded(0));
        let row = editor
            .buffer
            .snapshot()
            .byte_to_point(editor.primary().head)
            .row;
        assert_eq!(row, 0, "caret clamped to the outer header");
    });

    // Unfold at caret opens the outer range; the inner fold stays collapsed.
    cx.update(|window, cx| focus.dispatch_action(&Unfold, window, cx));
    cx.run_until_parked();
    editor.update_in(cx, |editor, _, _| {
        assert!(!editor.folds.is_folded(0));
        assert!(editor.folds.is_folded(1), "inner fold kept");
    });
}
