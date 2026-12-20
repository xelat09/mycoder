use super::*;

/// Verification window: The first line of the text is long and tall enough (can be scrolled both vertically and horizontally).
fn long_line_text() -> String {
    let long = "0123456789".repeat(40);
    let filler: String = (0..300).map(|index| format!("line {index}\n")).collect();
    format!("{long}\n{filler}short\nshort\n")
}

/// Keyboard scrolling: PageDown is 90% of the viewport, ⌃↓ is 1 line, ⌃Home/⌃End is
/// beginning/end. The caret and selection do not move at all, and are clamped at both ends.
#[gpui::test]
fn keyboard_scroll_moves_the_viewport_not_the_caret(cx: &mut gpui::TestAppContext) {
    let text: String = (0..300).map(|index| format!("line {index}\n")).collect();
    let (editor, cx) = cx.add_window_view(|_, cx| {
        EditorView::new(Buffer::from_str(&text), Theme::dark(), gpui::red(), cx)
    });
    cx.simulate_resize(gpui::size(px(800.), px(600.)));
    cx.run_until_parked();
    cx.update(|window, cx| window.draw(cx).clear(cx));

    let max_top = editor.update_in(cx, |editor, _, _| editor.max_scroll_top());
    editor.update_in(cx, |editor, window, cx| {
        assert_eq!(editor.scroll_top, px(0.), "Start first");
        editor.scroll_page_down(&ui::ScrollPageDown, window, cx);
    });
    editor.update_in(cx, |editor, _, _| {
            assert_eq!(editor.scroll_top, px(540.), "1 page = 90% of 600");
            assert_eq!(
                editor.primary().head,
                0,
                "\u{30ad}\u{30e3}\u{30ec}\u{30c3}\u{30c8}\u{306f}\u{52d5}\u{304b}\u{306a}\u{3044}\u{ff08}\u{8868}\u{793a}\u{57df}\u{3060}\u{3051}\u{304c}\u{52d5}\u{304f}\u{ff09}"
            );
        });
    editor.update_in(cx, |editor, window, cx| {
        editor.scroll_page_down(&ui::ScrollPageDown, window, cx);
        editor.scroll_page_up(&ui::ScrollPageUp, window, cx);
        editor.scroll_line_down(&ui::ScrollLineDown, window, cx);
        editor.scroll_line_up(&ui::ScrollLineUp, window, cx);
    });
    editor.update_in(cx, |editor, _, _| {
        assert_eq!(
            editor.scroll_top,
            px(540.),
            "Page ↑↓ returns, line ↑↓ cancels"
        );
    });
    editor.update_in(cx, |editor, window, cx| {
        editor.scroll_to_bottom(&ui::ScrollToBottom, window, cx);
    });
    editor.update_in(cx, |editor, _, _| {
        assert_eq!(editor.scroll_top, max_top, "⌃End = total height - viewport");
        assert_eq!(editor.primary().head, 0, "Caret hasn't moved yet");
    });
    // It doesn't move even if you send it further at the end (clamp).
    editor.update_in(cx, |editor, window, cx| {
        editor.scroll_page_down(&ui::ScrollPageDown, window, cx);
    });
    editor.update_in(cx, |editor, _, _| {
        assert_eq!(editor.scroll_top, max_top);
    });
    editor.update_in(cx, |editor, window, cx| {
        editor.scroll_to_top(&ui::ScrollToTop, window, cx);
        editor.scroll_page_up(&ui::ScrollPageUp, window, cx);
    });
    editor.update_in(cx, |editor, _, _| {
        assert_eq!(
            editor.scroll_top,
            px(0.),
            "⌃Home doesn't work at the beginning or top"
        );
    });
}

/// Wheels: Vertical as before (with clamps). The long line of wrap off moves horizontally,
/// ⇧+Wheel is also projected sideways. When the wrap is on, the side does not move.
#[gpui::test]
fn wheel_scrolls_both_axes_and_clamps(cx: &mut gpui::TestAppContext) {
    let (editor, cx) = cx.add_window_view(|_, cx| {
        EditorView::new(
            Buffer::from_str(&long_line_text()),
            Theme::dark(),
            gpui::red(),
            cx,
        )
    });
    cx.simulate_resize(gpui::size(px(800.), px(600.)));
    cx.run_until_parked();
    cx.update(|window, cx| window.draw(cx).clear(cx));
    let max_left = editor.update_in(cx, |editor, _, _| editor.max_scroll_left());
    assert!(
        max_left > px(0.),
        "There are long lines so you can scroll horizontally."
    );

    let center = gpui::point(px(400.), px(300.));
    // Vertical (traditional behavior): negative y = down.
    cx.simulate_event(gpui::ScrollEvent {
        position: center,
        delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.), px(-120.))),
        ..Default::default()
    });
    cx.run_until_parked();
    editor.update_in(cx, |editor, _, _| {
        assert_eq!(editor.scroll_top, px(120.), "Wheel down = content moves up");
        assert_eq!(editor.scroll_left, px(0.));
    });
    // Horizontal tilt / Horizontal pan of the trackpad.
    cx.simulate_event(gpui::ScrollEvent {
        position: center,
        delta: gpui::ScrollDelta::Pixels(gpui::point(px(-120.), px(0.))),
        ..Default::default()
    });
    cx.run_until_parked();
    editor.update_in(cx, |editor, _, _| {
        assert_eq!(
            editor.scroll_left,
            px(120.),
            "Horizontal component goes sideways"
        );
    });
    // ⇧+wheel (alternative when the OS does not convert to horizontal).
    cx.simulate_event(gpui::ScrollEvent {
        position: center,
        delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.), px(-100.))),
        modifiers: gpui::Modifiers {
            shift: true,
            ..Default::default()
        },
        ..Default::default()
    });
    cx.run_until_parked();
    editor.update_in(cx, |editor, _, _| {
        assert_eq!(
            editor.scroll_left,
            px(220.),
            "⇧+Wheel is projected sideways"
        );
    });
    // Clamp if the feed is too large.
    cx.simulate_event(gpui::ScrollEvent {
        position: center,
        delta: gpui::ScrollDelta::Pixels(gpui::point(px(-100_000.), px(0.))),
        ..Default::default()
    });
    cx.run_until_parked();
    editor.update_in(cx, |editor, _, _| {
        assert_eq!(
            editor.scroll_left, max_left,
            "The sides also stop at maximum"
        );
    });
    // If wrap is on, there is no horizontal movement (⇧+ wheel also returns to being treated vertically = does not go horizontal).
    editor.update_in(cx, |editor, _, cx| editor.set_soft_wrap(true, cx));
    cx.update(|window, cx| window.draw(cx).clear(cx));
    editor.update_in(cx, |editor, _, _| {
            assert_eq!(
                editor.scroll_left,
                px(0.),
                "\u{6298}\u{8fd4}\u{3057} on \u{3067}\u{6a2a} offset \u{306f}\u{30ea}\u{30bb}\u{30c3}\u{30c8}"
            );
            assert_eq!(editor.max_scroll_left(), px(0.));
        });
    cx.simulate_event(gpui::ScrollEvent {
        position: center,
        delta: gpui::ScrollDelta::Pixels(gpui::point(px(-120.), px(0.))),
        ..Default::default()
    });
    cx.run_until_parked();
    editor.update_in(cx, |editor, _, _| {
        assert_eq!(
            editor.scroll_left,
            px(0.),
            "Horizontal component is ignored when wrapping on"
        );
    });
}

/// Click hit test passes scroll_left: Even at the same screen position, after horizontal scrolling
/// Matches another character (the expected value is also measured using the same shape as the drawing).
#[gpui::test]
fn horizontal_hit_test_follows_the_offset(cx: &mut gpui::TestAppContext) {
    let (editor, cx) = cx.add_window_view(|_, cx| {
        EditorView::new(
            Buffer::from_str(&long_line_text()),
            Theme::dark(),
            gpui::red(),
            cx,
        )
    });
    cx.simulate_resize(gpui::size(px(800.), px(600.)));
    cx.run_until_parked();
    cx.update(|window, cx| window.draw(cx).clear(cx));
    let (origin, font, font_size) = editor.update_in(cx, |editor, _, _| {
        let origin = editor.content_origin.expect("Drawn");
        (
            origin,
            editor.text_font.clone().expect("Body font"),
            editor.font_size,
        )
    });
    let click = gpui::point(origin.x + px(40.), origin.y + px(5.));
    // Expected value: Measure the character at position (40 + scroll_left) with the same shape_body_line as drawing.
    let expected_at = |scroll_left: f32, window: &mut Window| -> usize {
        let line_text = long_line_text();
        let line_text = line_text.lines().next().unwrap_or_default().to_string();
        let shaped = shape_body_line(
            &line_text,
            0,
            &[],
            None,
            gpui::black(),
            &Theme::dark().syntax,
            &font,
            font_size,
            window,
        );
        shaped.closest_index_for_x(px(40. + scroll_left))
    };
    let at_zero = editor.update_in(cx, |editor, window, _| {
        editor.offset_for_position(click, window)
    });
    editor.update_in(cx, |editor, _, _| {
        editor.scroll_left = px(300.);
    });
    let at_scrolled = editor.update_in(cx, |editor, window, _| {
        editor.offset_for_position(click, window)
    });
    assert_ne!(
        at_zero, at_scrolled,
        "Historically scrolling hits another character"
    );
    editor.update_in(cx, |editor, window, _| {
            let expected_column = expected_at(300.0, window);
            let snapshot = editor.buffer.snapshot();
            assert_eq!(
                at_scrolled,
                snapshot.point_to_byte(BufferPoint::new(0, expected_column)),
                "\u{30af}\u{30ea}\u{30c3}\u{30af}\u{4f4d}\u{7f6e}\u{306f} scroll_left \u{3092}\u{901a}\u{3057}\u{3066}\u{672c}\u{6587}\u{4e0a}\u{306e} x \u{3078}\u{6620}\u{5c04}\u{3055}\u{308c}\u{308b}"
            );
            let _ = at_zero;
        });
}

/// Esc return for ⌘F: Returns both vertical and horizontal scroll position and selection.
#[gpui::test]
fn position_snapshot_restores_both_scroll_axes(cx: &mut gpui::TestAppContext) {
    let text: String = (0..300)
        .map(|index| format!("{} {}\n", index, "0123456789".repeat(30)))
        .collect();
    let (editor, cx) = cx.add_window_view(|_, cx| {
        EditorView::new(Buffer::from_str(&text), Theme::dark(), gpui::red(), cx)
    });
    cx.simulate_resize(gpui::size(px(800.), px(600.)));
    cx.run_until_parked();
    cx.update(|window, cx| window.draw(cx).clear(cx));
    let snapshot = editor.update_in(cx, |editor, _, _cx| {
        editor.buffer.set_selections(vec![Selection::cursor(50)]);
        editor.scroll_top = editor.max_scroll_top();
        editor.scroll_left = editor.max_scroll_left();
        editor.position_snapshot()
    });
    editor.update_in(cx, |editor, _, cx| {
        editor.scroll_top = px(0.);
        editor.scroll_left = px(0.);
        editor.buffer.set_selections(vec![Selection::cursor(0)]);
        editor.restore_position(&snapshot, cx);
    });
    editor.update_in(cx, |editor, _, _| {
        assert_eq!(
            editor.scroll_top,
            editor.max_scroll_top(),
            "vertical returns"
        );
        assert_eq!(
            editor.scroll_left,
            editor.max_scroll_left(),
            "The side returns"
        );
        assert_eq!(editor.primary().head, 50, "Selection also returns");
    });
}

/// Horizontal caret visualization: In the frame after editing or moving the caret to the right of the display area,
/// Send it to the side with a small margin until it is visible (with clamp).
#[gpui::test]
fn caret_reveal_scrolls_horizontally(cx: &mut gpui::TestAppContext) {
    let (editor, cx) = cx.add_window_view(|_, cx| {
        EditorView::new(
            Buffer::from_str(&long_line_text()),
            Theme::dark(),
            gpui::red(),
            cx,
        )
    });
    cx.simulate_resize(gpui::size(px(800.), px(600.)));
    cx.run_until_parked();
    cx.update(|window, cx| window.draw(cx).clear(cx));
    // Move caret to end of line (right end of long line) → request reveal → draw.
    editor.update_in(cx, |editor, _, cx| {
        let line_len = long_line_text().lines().next().unwrap().len();
        editor
            .buffer
            .set_selections(vec![Selection::cursor(line_len)]);
        editor.pending_caret_reveal = true;
        cx.notify();
    });
    cx.update(|window, cx| window.draw(cx).clear(cx));
    editor.update_in(cx, |editor, window, _| {
            let max_left = f32::from(editor.max_scroll_left());
            assert!(max_left > 0.0);
            assert!(
                editor.scroll_left > px(0.),
                "\u{53f3}\u{7aef}\u{306e}\u{30ad}\u{30e3}\u{30ec}\u{30c3}\u{30c8}\u{3078}\u{6a2a}\u{30b9}\u{30af}\u{30ed}\u{30fc}\u{30eb}\u{3059}\u{308b}"
            );
            assert!(f32::from(editor.scroll_left) <= max_left, "clamp");
            // Make sure that the caret x (the same shape as the drawing) is in the display area.
            let snapshot = editor.buffer.snapshot();
            let line_text = snapshot.line_text(0);
            let font = editor.text_font.clone().expect("Body font");
            let spans: Vec<lang::HighlightSpan> = editor
                .highlighter
                .as_ref()
                .map(|highlighter| highlighter.spans(&snapshot.text(), 0..line_text.len()))
                .unwrap_or_default();
            let shaped = shape_body_line(
                &line_text,
                0,
                &spans,
                None,
                editor.theme.fg0,
                &editor.theme.syntax,
                &font,
                editor.font_size,
                window,
            );
            let caret_x = f32::from(shaped.x_for_index(line_text.len()));
            let viewport = f32::from(editor.content_width);
            let left = f32::from(editor.scroll_left);
            assert!(
                caret_x - left <= viewport,
                "\u{30ad}\u{30e3}\u{30ec}\u{30c3}\u{30c8}\u{306f}\u{8868}\u{793a}\u{57df}\u{306e}\u{53f3}\u{7aef}\u{306e}\u{4e2d}: caret_x={caret_x} left={left} viewport={viewport}"
            );
        });
}

/// Line width cache: When the line becomes longer due to editing, the maximum width increases, and when wrapping is done, it is updated incrementally.
/// (Single edit remeasures only that line).
#[gpui::test]
fn line_widths_follow_edits(cx: &mut gpui::TestAppContext) {
    let (editor, cx) = cx.add_window_view(|_, cx| {
        EditorView::new(
            Buffer::from_str("short\nshort\n"),
            Theme::dark(),
            gpui::red(),
            cx,
        )
    });
    cx.simulate_resize(gpui::size(px(800.), px(600.)));
    cx.run_until_parked();
    cx.update(|window, cx| window.draw(cx).clear(cx));
    let narrow = editor.update_in(cx, |editor, _, _| {
        // "short\nshort\n" = 2 lines of text + 1 blank line at the end.
        assert_eq!(editor.line_widths.len(), 3);
        editor.max_line_width
    });
    assert!(narrow < px(700.), "Short lines fit in the viewport");
    // Make the second line longer at once (single edit).
    editor.update_in(cx, |editor, _, cx| {
        editor.buffer.set_selections(vec![Selection::cursor(6)]); // start of second line
        editor.buffer.insert(&"0123456789".repeat(40));
        cx.notify();
    });
    cx.update(|window, cx| window.draw(cx).clear(cx));
    editor.update_in(cx, |editor, _, _| {
            assert_eq!(editor.line_widths.len(), 3, "Same number of lines");
            assert!(
                editor.max_line_width > narrow,
                "\u{9577}\u{304f}\u{3057}\u{305f}\u{884c}\u{3076}\u{3093}\u{3060}\u{3051}\u{6700}\u{5927}\u{3082}\u{5897}\u{3048}\u{308b}"
            );
            assert!(editor.max_scroll_left() > px(0.), "Can scroll horizontally");
        });
}
