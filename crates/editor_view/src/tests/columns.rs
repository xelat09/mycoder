use super::*;

/// An in-memory buffer with a path, so newline plans and bracket matching pick the language.
fn buffer_with_path(text: &str, path: &str) -> Buffer {
    Buffer::from_content(
        host::LocalHost::shared(),
        path,
        host::FileContent {
            bytes: text.as_bytes().to_vec(),
            revision: host::FileRevision {
                len: text.len() as u64,
                modified_ns: 0,
                content_hash: 0,
            },
        },
    )
    .expect("in-memory file content")
}

fn editor_with(
    buffer: Buffer,
    cx: &mut gpui::TestAppContext,
) -> (Entity<EditorView>, &mut gpui::VisualTestContext) {
    let (editor, cx) =
        cx.add_window_view(|_, cx| EditorView::new(buffer, Theme::dark(), gpui::red(), cx));
    cx.simulate_resize(gpui::size(px(800.), px(600.)));
    cx.run_until_parked();
    cx.update(|window, cx| window.draw(cx).clear(cx));
    (editor, cx)
}

fn focus_of(editor: &Entity<EditorView>, cx: &gpui::VisualTestContext) -> gpui::FocusHandle {
    editor.read_with(cx, |editor, _| editor.focus_handle.clone())
}

/// Dispatch `action` to the focused editor (the same path a real keypress takes).
macro_rules! dispatch {
    ($focus:expr, $cx:expr, $action:expr) => {
        $cx.update(|window, cx| $focus.dispatch_action(&$action, window, cx))
    };
}

const BOX_TEXT: &str = "abcdef\nab\nabcdefgh\n";

// ── Keyboard box selection ──

#[gpui::test]
fn column_keys_materialize_one_selection_per_row(cx: &mut gpui::TestAppContext) {
    let (editor, cx) = editor_with(Buffer::from_str(BOX_TEXT), cx);
    editor.update_in(cx, |editor, _, _| {
        editor.buffer.set_selections(vec![Selection::cursor(0)]);
        assert!(editor.column_selection().is_none());
    });
    let focus = focus_of(&editor, cx);
    dispatch!(focus, cx, SelectColumnDown);
    dispatch!(focus, cx, SelectColumnDown);
    editor.update_in(cx, |editor, _, _| {
        let selection = editor.column_selection().expect("box active");
        assert_eq!(
            selection.anchor.row, 0,
            "the anchor stays where the caret was"
        );
        assert_eq!(selection.head.row, 2);
        // Rows 0, 1, 2 at column 0: 0, 7, 10.
        assert_eq!(
            editor.buffer.selections(),
            &[
                Selection::cursor(0),
                Selection::cursor(7),
                Selection::cursor(10)
            ]
        );
    });

    // Widening by three characters clips the short middle row to its length.
    dispatch!(focus, cx, SelectColumnRight);
    dispatch!(focus, cx, SelectColumnRight);
    dispatch!(focus, cx, SelectColumnRight);
    editor.update(cx, |editor, _| {
        assert_eq!(
            editor.buffer.selections(),
            &[
                Selection::new(0, 3),
                Selection::new(7, 9),
                Selection::new(10, 13)
            ]
        );
    });
}

#[gpui::test]
fn column_copy_cut_and_paste_treat_the_box_as_a_block(cx: &mut gpui::TestAppContext) {
    let (editor, cx) = editor_with(Buffer::from_str(BOX_TEXT), cx);
    editor.update_in(cx, |editor, _, _| {
        editor.buffer.set_selections(vec![Selection::cursor(0)]);
    });
    let focus = focus_of(&editor, cx);
    for _ in 0..3 {
        dispatch!(focus, cx, SelectColumnRight);
    }
    for _ in 0..2 {
        dispatch!(focus, cx, SelectColumnDown);
    }
    editor.update(cx, |editor, _| {
        assert_eq!(
            editor.column_copy_text().as_deref(),
            Some("abc\nab\nabc"),
            "rows joined with newlines"
        );
    });

    // Cut removes exactly the box.
    dispatch!(focus, cx, Cut);
    editor.update(cx, |editor, _| {
        assert_eq!(editor.buffer.text(), "def\n\ndefgh\n");
        assert!(editor.column_selection().is_none(), "cut ends the box");
    });
    assert_eq!(
        cx.read_from_clipboard()
            .and_then(|item| item.text())
            .as_deref(),
        Some("abc\nab\nabc")
    );

    // Paste cycles the clipboard lines across the rows.
    editor.update_in(cx, |editor, _, _| {
        editor.buffer.set_selections(vec![Selection::cursor(0)]);
    });
    dispatch!(focus, cx, SelectColumnDown);
    dispatch!(focus, cx, SelectColumnDown);
    cx.write_to_clipboard(gpui::ClipboardItem::new_string("X\nY".to_string()));
    dispatch!(focus, cx, Paste);
    editor.update(cx, |editor, _| {
        assert_eq!(editor.buffer.text(), "Xdef\nY\nXdefgh\n");
        assert!(editor.column_selection().is_none(), "paste ends the box");
    });
}

#[gpui::test]
fn typing_with_a_column_box_inserts_on_every_row(cx: &mut gpui::TestAppContext) {
    let (editor, cx) = editor_with(Buffer::from_str(BOX_TEXT), cx);
    editor.update_in(cx, |editor, _, _| {
        editor.buffer.set_selections(vec![Selection::cursor(0)]);
    });
    let focus = focus_of(&editor, cx);
    dispatch!(focus, cx, SelectColumnDown);
    dispatch!(focus, cx, SelectColumnDown);
    editor.update_in(cx, |editor, window, cx| {
        // Same route a real keystroke takes (GPUI input handler).
        EntityInputHandler::replace_text_in_range(editor, None, "X", window, cx);
    });
    editor.update(cx, |editor, _| {
        assert_eq!(editor.buffer.text(), "Xabcdef\nXab\nXabcdefgh\n");
        assert!(editor.column_selection().is_none(), "typing ends the box");
    });
}

#[gpui::test]
fn movement_escape_and_click_leave_the_box(cx: &mut gpui::TestAppContext) {
    let (editor, cx) = editor_with(Buffer::from_str(BOX_TEXT), cx);
    editor.update_in(cx, |editor, _, _| {
        editor.buffer.set_selections(vec![Selection::cursor(0)]);
    });
    let focus = focus_of(&editor, cx);
    dispatch!(focus, cx, SelectColumnDown);

    // Ordinary movement dissolves the box; the per-row carets stay (plain multi-cursor now).
    dispatch!(focus, cx, MoveRight);
    editor.update(cx, |editor, _| {
        assert!(editor.column_selection().is_none());
        assert_eq!(editor.buffer.selections().len(), 2);
    });

    // Escape (editor::Cancel) does the same while the box is the active gesture.
    dispatch!(focus, cx, SelectColumnDown);
    editor.update(cx, |editor, _| {
        assert!(editor.column_selection().is_some());
    });
    dispatch!(focus, cx, Cancel);
    editor.update(cx, |editor, _| {
        assert!(editor.column_selection().is_none());
        assert_eq!(editor.buffer.selections().len(), 1);
    });
}

// ── Mouse: Alt+drag box, Alt+click caret ──

#[gpui::test]
fn alt_drag_builds_a_box_and_alt_click_adds_a_caret(cx: &mut gpui::TestAppContext) {
    let (editor, cx) = editor_with(Buffer::from_str(BOX_TEXT), cx);
    let origin = editor.update(cx, |editor, _| editor.content_origin.expect("drawn"));
    let alt = gpui::Modifiers {
        alt: true,
        ..Default::default()
    };
    let start = gpui::point(origin.x + px(30.), origin.y + px(10.));

    // Mouse down alone changes nothing yet (click vs drag undecided).
    cx.simulate_mouse_down(start, gpui::MouseButton::Left, alt);
    cx.run_until_parked();
    editor.update(cx, |editor, _| {
        assert!(editor.column_selection().is_none(), "deferred");
        assert_eq!(editor.buffer.selections().len(), 1);
    });

    // Dragging down turns the gesture into a box over three rows.
    cx.simulate_mouse_move(
        gpui::point(origin.x + px(40.), origin.y + px(60.)),
        Some(gpui::MouseButton::Left),
        alt,
    );
    cx.run_until_parked();
    editor.update(cx, |editor, _| {
        let selection = editor.column_selection().expect("box active");
        assert_eq!(selection.anchor.row, 0);
        assert_eq!(selection.head.row, 2);
        assert_eq!(editor.buffer.selections().len(), 3, "one caret per row");
    });

    // Mouse up keeps the box; it is dropped by the next plain click.
    cx.simulate_mouse_up(start, gpui::MouseButton::Left, alt);
    cx.run_until_parked();
    editor.update(cx, |editor, _| {
        assert!(editor.column_selection().is_some());
    });
    cx.simulate_click(origin, gpui::Modifiers::none());
    cx.run_until_parked();
    editor.update(cx, |editor, _| {
        assert!(editor.column_selection().is_none(), "click clears the box");
        assert_eq!(editor.buffer.selections().len(), 1);
    });

    // Alt pressed and released without moving = the old extra-caret click.
    cx.simulate_mouse_down(
        gpui::point(origin.x + px(40.), origin.y + px(10.)),
        gpui::MouseButton::Left,
        alt,
    );
    cx.simulate_mouse_up(
        gpui::point(origin.x + px(40.), origin.y + px(10.)),
        gpui::MouseButton::Left,
        alt,
    );
    cx.run_until_parked();
    editor.update(cx, |editor, _| {
        assert!(editor.column_selection().is_none());
        assert_eq!(editor.buffer.selections().len(), 2, "a caret was added");
    });
}

// ── Grammar-aware Enter (lang::indent) and the plain-text fallback ──

#[gpui::test]
fn newline_follows_the_grammar_in_a_python_file(cx: &mut gpui::TestAppContext) {
    let (editor, cx) = editor_with(buffer_with_path("def f():", "main.py"), cx);
    let focus = focus_of(&editor, cx);
    editor.update_in(cx, |editor, _, _| {
        editor
            .buffer
            .set_selections(vec![Selection::cursor(editor.buffer.len_bytes())]);
    });
    dispatch!(focus, cx, Newline);
    editor.update(cx, |editor, _| {
        assert_eq!(editor.buffer.text(), "def f():\n    ");
    });
}

#[gpui::test]
fn newline_splits_an_empty_bracket_pair(cx: &mut gpui::TestAppContext) {
    let (editor, cx) = editor_with(buffer_with_path("foo()", "main.rs"), cx);
    let focus = focus_of(&editor, cx);
    editor.update_in(cx, |editor, _, _| {
        let offset = editor.buffer.text().find('(').unwrap() + 1;
        editor
            .buffer
            .set_selections(vec![Selection::cursor(offset)]);
    });
    dispatch!(focus, cx, Newline);
    editor.update(cx, |editor, _| {
        assert_eq!(
            editor.buffer.text(),
            "foo(\n    \n)",
            "the pair splits over two lines, caret inside"
        );
        assert_eq!(
            editor.primary(),
            Selection::cursor("foo(\n    ".len()),
            "caret lands on the inner line"
        );
    });
}

#[gpui::test]
fn newline_keeps_the_plain_text_fallback(cx: &mut gpui::TestAppContext) {
    // An untitled buffer has no language: the old heuristic still applies.
    let (editor, cx) = editor_with(Buffer::from_str("foo()"), cx);
    let focus = focus_of(&editor, cx);
    editor.update_in(cx, |editor, _, _| {
        let offset = editor.buffer.text().find('(').unwrap() + 1;
        editor
            .buffer
            .set_selections(vec![Selection::cursor(offset)]);
    });
    dispatch!(focus, cx, Newline);
    editor.update(cx, |editor, _| {
        assert_eq!(
            editor.buffer.text(),
            "foo(\n    )",
            "fallback indents after `(` but does not split the pair"
        );
    });

    // A plain-text file inherits the previous line's indentation.
    let (editor, cx) = editor_with(buffer_with_path("  note:", "readme.md"), cx);
    let focus = focus_of(&editor, cx);
    editor.update_in(cx, |editor, _, _| {
        editor
            .buffer
            .set_selections(vec![Selection::cursor(editor.buffer.len_bytes())]);
    });
    dispatch!(focus, cx, Newline);
    editor.update(cx, |editor, _| {
        assert_eq!(editor.buffer.text(), "  note:\n      ");
    });
}

// ── Matching bracket: highlight cache and Ctrl+Shift+\ jump ──

#[gpui::test]
fn match_bracket_jumps_between_the_pair(cx: &mut gpui::TestAppContext) {
    let text = "fn f() {\n    x\n}\n";
    let (editor, cx) = editor_with(buffer_with_path(text, "main.rs"), cx);
    let brace = text.find('{').unwrap();
    editor.update(cx, |editor, _| {
        editor.buffer.set_selections(vec![Selection::cursor(brace)]);
        let matched = editor.matched_bracket().expect("the brace is matched");
        assert_eq!(matched.open, brace..brace + 1);
        assert_eq!(matched.close, 15..16);
    });

    let focus = focus_of(&editor, cx);
    dispatch!(focus, cx, MatchBracket);
    editor.update(cx, |editor, _| {
        assert_eq!(editor.primary(), Selection::cursor(15));
    });
    dispatch!(focus, cx, MatchBracket);
    editor.update(cx, |editor, _| {
        assert_eq!(editor.primary(), Selection::cursor(brace), "jumps back");
    });

    // Without a language there is nothing to match and the action is a no-op.
    let (editor, cx) = editor_with(Buffer::from_str("()"), cx);
    editor.update(cx, |editor, _| {
        editor.buffer.set_selections(vec![Selection::cursor(1)]);
        assert!(editor.matched_bracket().is_none(), "no path, no language");
    });
    let focus = focus_of(&editor, cx);
    dispatch!(focus, cx, MatchBracket);
    editor.update(cx, |editor, _| {
        assert_eq!(editor.primary(), Selection::cursor(1), "unchanged");
    });
}
