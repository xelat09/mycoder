use super::*;

/// An in-memory buffer with a path, so the snippet table picks the language.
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

/// A Rust file with `fn` typed: Tab expands the built-in snippet and selects the
/// first placeholder (`name`).
#[gpui::test]
fn tab_expands_a_rust_snippet_and_selects_the_first_placeholder(cx: &mut gpui::TestAppContext) {
    let (editor, cx) = editor_with(buffer_with_path("fn", "main.rs"), cx);
    editor.update_in(cx, |editor, window, cx| {
        editor.buffer.set_selections(vec![Selection::cursor(2)]);
        editor.tab_indent(&TabIndent, window, cx);
        assert_eq!(editor.buffer.text(), "fn name(args) {\n    \n}");
        assert_eq!(editor.primary(), Selection::new(3, 7), "name selected");
        assert!(editor.snippets.is_some(), "session active");
    });
}

/// Without a matching prefix Tab keeps the old behavior (insert spaces).
#[gpui::test]
fn tab_without_a_snippet_prefix_keeps_the_indent_behavior(cx: &mut gpui::TestAppContext) {
    let (editor, cx) = editor_with(buffer_with_path("", "main.rs"), cx);
    editor.update_in(cx, |editor, window, cx| {
        editor.buffer.set_selections(vec![Selection::cursor(0)]);
        editor.tab_indent(&TabIndent, window, cx);
        assert_eq!(editor.buffer.text(), "    ");
        assert!(editor.snippets.is_none());
    });
}

/// The prefix table is per language: a Python file has no Rust `struct` snippet.
#[gpui::test]
fn snippets_are_language_specific(cx: &mut gpui::TestAppContext) {
    let (editor, cx) = editor_with(buffer_with_path("struct", "main.py"), cx);
    editor.update_in(cx, |editor, window, cx| {
        editor.buffer.set_selections(vec![Selection::cursor(6)]);
        editor.tab_indent(&TabIndent, window, cx);
        assert_eq!(editor.buffer.text(), "struct    ", "plain indent");
        assert!(editor.snippets.is_none());
    });
}

/// Tab / Shift+Tab walk the placeholders; Escape leaves the session and keeps the text.
#[gpui::test]
fn placeholders_navigate_with_tab_shift_tab_and_escape(cx: &mut gpui::TestAppContext) {
    let (editor, cx) = editor_with(buffer_with_path("fn", "main.rs"), cx);
    editor.update_in(cx, |editor, window, cx| {
        editor.buffer.set_selections(vec![Selection::cursor(2)]);
        editor.tab_indent(&TabIndent, window, cx); // expand → name
        assert_eq!(editor.primary(), Selection::new(3, 7));
        editor.tab_indent(&TabIndent, window, cx); // args
        assert_eq!(editor.primary(), Selection::new(8, 12));
        editor.tab_indent(&TabIndent, window, cx); // $0, an empty caret
        assert!(editor.primary().is_empty(), "final tabstop");

        editor.outdent(&Outdent, window, cx); // back to args
        assert_eq!(editor.primary(), Selection::new(8, 12));

        editor.cancel(&Cancel, window, cx);
        assert!(editor.snippets.is_none(), "Escape leaves the session");
        assert_eq!(editor.buffer.text(), "fn name(args) {\n    \n}");
    });
}

/// Typing over the selected placeholder replaces it; Tab away and back keeps the
/// typed text (the stop was remapped, not reverted to the default).
#[gpui::test]
fn typing_over_a_placeholder_replaces_it_and_navigation_keeps_the_text(
    cx: &mut gpui::TestAppContext,
) {
    let (editor, cx) = editor_with(buffer_with_path("fn", "main.rs"), cx);
    editor.update_in(cx, |editor, window, cx| {
        editor.focus_handle.focus(window, cx);
        editor.buffer.set_selections(vec![Selection::cursor(2)]);
        editor.tab_indent(&TabIndent, window, cx);
    });
    // Draw once so the focused editor registers its input handler, then type.
    cx.update(|window, cx| window.draw(cx).clear(cx));
    cx.simulate_input("do_work");
    editor.update_in(cx, |editor, window, cx| {
        assert_eq!(editor.buffer.text(), "fn do_work(args) {\n    \n}");
        editor.tab_indent(&TabIndent, window, cx); // args
        editor.outdent(&Outdent, window, cx); // back to the typed name
        assert_eq!(editor.primary(), Selection::new(3, 10), "typed text kept");
    });
}

/// Tab during an IME composition is ignored: neither the snippet expands nor is
/// the composition text touched.
#[gpui::test]
fn tab_is_ignored_while_ime_is_composing(cx: &mut gpui::TestAppContext) {
    let (editor, cx) = editor_with(buffer_with_path("fn", "main.rs"), cx);
    editor.update_in(cx, |editor, window, cx| {
        editor.buffer.set_selections(vec![Selection::cursor(2)]);
        editor.marked_range = Some(1..2); // a conversion is in progress
        editor.tab_indent(&TabIndent, window, cx);
        assert_eq!(editor.buffer.text(), "fn", "no expansion, no spaces");
        assert!(editor.snippets.is_none());
        assert_eq!(editor.marked_range, Some(1..2), "composition untouched");

        // Shift+Tab is ignored too.
        editor.outdent(&Outdent, window, cx);
        assert_eq!(editor.buffer.text(), "fn");
    });
}

/// One Tab expansion is one undo transaction: ⌘Z restores the prefix.
#[gpui::test]
fn expanding_a_snippet_is_one_undo(cx: &mut gpui::TestAppContext) {
    let (editor, cx) = editor_with(buffer_with_path("fn", "main.rs"), cx);
    editor.update_in(cx, |editor, window, cx| {
        editor.buffer.set_selections(vec![Selection::cursor(2)]);
        editor.tab_indent(&TabIndent, window, cx);
        assert_ne!(editor.buffer.text(), "fn");
        editor.undo(&Undo, window, cx);
        assert_eq!(editor.buffer.text(), "fn");
        assert!(editor.snippets.is_none(), "undo ends the session");
    });
}
