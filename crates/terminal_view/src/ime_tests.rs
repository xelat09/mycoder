use super::*;

#[gpui::test]
fn composition_confirmation_does_not_send_enter(cx: &mut gpui::TestAppContext) {
    let (terminal, cx) = cx.add_window_view(|_, cx| TerminalView::new_test(Theme::dark(), cx));
    terminal.update_in(cx, |terminal, window, cx| {
        // Only the focused terminal receives keys (when the search field has focus, it receives them).
        window.focus(&terminal.focus_handle, cx);
        terminal.replace_and_mark_text_in_range(
            None,
            "\u{306b}\u{307b}\u{3093}\u{3054}",
            Some(4..4),
            window,
            cx,
        );
        assert_eq!(terminal.marked_text_range(window, cx), Some(0..4));
        assert!(terminal.written_input.borrow().is_empty());
        // Even if the Enter used for IME operation arrives on the normal key path, do not send it.
        let enter = KeyDownEvent {
            keystroke: gpui::Keystroke::parse("enter").unwrap(),
            is_held: false,
            prefer_character_input: false,
        };
        terminal.on_key_down(&enter, window, cx);
        assert!(terminal.written_input.borrow().is_empty());
        terminal.replace_text_in_range(None, "\u{65e5}\u{672c}\u{8a9e}", window, cx);
        assert_eq!(
            &*terminal.written_input.borrow(),
            "\u{65e5}\u{672c}\u{8a9e}".as_bytes()
        );
        assert_eq!(terminal.marked_text_range(window, cx), None);
        // After committing a composition, the next Enter pressed intentionally is sent normally.
        terminal.on_key_down(&enter, window, cx);
        assert_eq!(
            &*terminal.written_input.borrow(),
            "\u{65e5}\u{672c}\u{8a9e}\r".as_bytes()
        );
    });
}

#[gpui::test]
fn cancelled_composition_and_utf16_ranges(cx: &mut gpui::TestAppContext) {
    let (terminal, cx) = cx.add_window_view(|_, cx| TerminalView::new_test(Theme::dark(), cx));
    terminal.update_in(cx, |terminal, window, cx| {
        terminal.replace_and_mark_text_in_range(None, "\u{732b}🐱", Some(1..3), window, cx);
        assert_eq!(terminal.marked_text_range(window, cx), Some(0..3));
        assert_eq!(
            terminal
                .selected_text_range(false, window, cx)
                .unwrap()
                .range,
            1..3
        );
        assert_eq!(
            terminal
                .text_for_range(1..3, &mut None, window, cx)
                .as_deref(),
            Some("🐱")
        );
        terminal.unmark_text(window, cx);
        assert_eq!(terminal.marked_text_range(window, cx), None);
        assert!(terminal.written_input.borrow().is_empty());
        terminal.replace_and_mark_text_in_range(None, "", None, window, cx);
        assert_eq!(terminal.marked_text_range(window, cx), None);
    });
}
