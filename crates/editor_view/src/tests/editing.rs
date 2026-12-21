use super::*;

#[test]
fn selections_cover_the_lines_they_look_like() {
    assert_eq!(
        selection_line_span((4, 2), (4, 2)),
        (5, 5),
        "\u{30ad}\u{30e3}\u{30ec}\u{30c3}\u{30c8}\u{306f}\u{305d}\u{306e}\u{884c}"
    );
    assert_eq!(selection_line_span((4, 0), (6, 3)), (5, 7));
    assert_eq!(
            selection_line_span((4, 0), (7, 0)),
            (5, 7),
            "\u{6b21}\u{306e}\u{884c}\u{306e}\u{884c}\u{982d}\u{3067}\u{7d42}\u{308f}\u{308b}\u{9078}\u{629e}\u{306f}\u{305d}\u{306e}\u{884c}\u{3092}\u{542b}\u{3081}\u{306a}\u{3044}"
        );
    assert_eq!(selection_line_span((4, 3), (4, 9)), (5, 5));
}

#[test]
fn visible_rows_covers_only_the_window() {
    // 23px line/viewport 230px is exactly 10 lines → 0..10
    assert_eq!(visible_rows(0.0, 230.0, 23.0, 100), 0..10);
    // For odd heights, include the bottom line (ceil)
    assert_eq!(visible_rows(0.0, 240.0, 23.0, 100), 0..11);
    // 230px scroll → from line 10, 10..20
    assert_eq!(visible_rows(230.0, 230.0, 23.0, 100), 10..20);
    // Do not exceed the number of lines (trailing clamp)
    assert_eq!(visible_rows(0.0, 230.0, 23.0, 3), 0..3);
}

#[test]
fn ranges_overlapping_line_slices_by_binary_search() {
    let ranges = vec![0..3, 5..8, 10..20, 25..26];
    // Lines [4, 9]: 5..8 only (10..20 starts on next line)
    assert_eq!(ranges_overlapping_line(&ranges, 4, 9), &[5..8]);
    // Line [12, 15]: only straddles 10..20
    assert_eq!(ranges_overlapping_line(&ranges, 12, 15), &[10..20]);
    // line [21, 24]: does not overlap with any
    assert!(ranges_overlapping_line(&ranges, 21, 24).is_empty());
    // Includes end matches (end == start of line / start == end of line)
    assert_eq!(ranges_overlapping_line(&ranges, 3, 5), &[0..3, 5..8]);
    // empty string
    assert!(ranges_overlapping_line(&[], 0, 100).is_empty());
}

#[test]
fn wrap_segments_break_at_word_boundaries_and_cjk_cells() {
    // 10 cell width, "hello world foo" → "hello" / "world foo" (word boundary priority, last 9 cells fit)
    assert_eq!(compute_wrap_segments("hello world foo", 10), vec![0, 6]);
    // 3 columns for 8 cells wide: "hello" / "world" / "foo"
    assert_eq!(compute_wrap_segments("hello world foo", 8), vec![0, 6, 12]);
    // word exceeds width → cut by character
    assert_eq!(compute_wrap_segments("aaaaaaaaaaaa", 5), vec![0, 5, 10]);
    // Full-width is 2 cells: 4 cells wide "ah ah" → "ah" (4) / "ah"
    assert_eq!(compute_wrap_segments("\u{3042}\u{3042}ah", 4), vec![0, 6]);
    // Do not wrap within the width/columns=0 is invalid
    assert_eq!(compute_wrap_segments("short", 80), vec![0]);
    assert_eq!(compute_wrap_segments("anything at all", 0), vec![0]);
    // blank line
    assert_eq!(compute_wrap_segments("", 8), vec![0]);
}

/// Composer's pixel wrapping: Even if the line fits in the number of digits, if the character width is wide, it will be folded by the actual width (it will disappear at the right edge)
/// Regression, 2026-09-17). Here, we measure with a pseudo font of `m`=10px and others=5px.
#[test]
fn wrap_segments_by_width_follow_measured_glyph_widths() {
    let positions = |line: &str| {
        let mut position_at = vec![0f32; line.len() + 1];
        let mut x = 0f32;
        for (byte, character) in line.char_indices() {
            x += if character == 'm' { 10.0 } else { 5.0 };
            position_at[byte + character.len_utf8()] = x;
        }
        position_at
    };
    let wrap = |line: &str, width: f32| {
        let position_at = positions(line);
        compute_wrap_segments_by_width(line, width, |byte| position_at[byte])
    };
    // If 8 characters = number of digits, it will fit in 10 digits, but the actual width of 80px exceeds 50px, so fold every 5 characters.
    assert_eq!(wrap("mmmmmmmm", 50.0), vec![0, 5]);
    // The same 8 characters can fit in 40px if it is a thin font.
    assert_eq!(wrap("iiiiiiii", 50.0), vec![0]);
    // Word boundary priority ("mmm" = 35px, exceeded by next word → fold immediately after blank).
    assert_eq!(wrap("mmm mmm", 50.0), vec![0, 4]);
    // Even if one character exceeds the width, place at least one character (no infinite loop, no empty segment).
    assert_eq!(wrap("mm", 4.0), vec![0, 1]);
    assert_eq!(wrap("anything", 0.0), vec![0]);
}

#[test]
fn wrap_map_round_trips_display_and_logical_rows() {
    let buffer = Buffer::from_str("short\naaaaaaaaaaaa\nx");
    let snapshot = buffer.snapshot();
    let map = WrapMap::build(
        &snapshot,
        (0, 5, true),
        &editor_core::fold::FoldState::new(),
        |line| compute_wrap_segments(line, 5),
    );
    // Line 0 = 1seg, line 1 = 3seg (12 characters/5), line 2 = 1seg → total 5 display lines
    assert_eq!(map.total_display_rows(), 5);
    assert_eq!(map.display_to_logical(0), (0, 0));
    assert_eq!(map.display_to_logical(1), (1, 0));
    assert_eq!(map.display_to_logical(2), (1, 1));
    assert_eq!(map.display_to_logical(3), (1, 2));
    assert_eq!(map.display_to_logical(4), (2, 0));
    // inverse mapping
    assert_eq!(map.logical_to_display(1, 0), 1);
    assert_eq!(map.logical_to_display(1, 5), 2);
    assert_eq!(map.logical_to_display(1, 11), 3);
    // segment range
    assert_eq!(map.segment_range(1, 1, 12), 5..10);
    assert_eq!(map.segment_range(1, 2, 12), 10..12);
    // identity map
    let identity = WrapMap::identity(3, (0, 0, false));
    assert_eq!(identity.total_display_rows(), 3);
    assert_eq!(identity.display_to_logical(2), (2, 0));
}

#[test]
fn utf16_to_byte_in_handles_japanese_and_astral() {
    assert_eq!(utf16_to_byte_in("\u{3042}\u{3044}", 0), 0);
    assert_eq!(utf16_to_byte_in("\u{3042}\u{3044}", 1), 3); // "\u{3042}" = 3 bytes
    assert_eq!(utf16_to_byte_in("\u{3042}\u{3044}", 2), 6);
    // "𝔸" is 2 bytes in UTF-16 and 4 bytes in UTF-8
    assert_eq!(utf16_to_byte_in("𝔸x", 2), 4);
}

#[test]
fn build_line_runs_reproduces_heading_bold_and_emphasis_italic() {
    // Drawing and hit testing measure the width using the same run column (shape_body_line). Its run column is as per span
    // Fix face: Heading = Bold / Emphasis = Italic / Other = plain font.
    let font = gpui::font("Guguru Sans Code");
    let syntax = Theme::dark().syntax;
    let spans = vec![
        lang::HighlightSpan {
            range: 10..12,
            kind: lang::HighlightKind::Heading,
        },
        lang::HighlightSpan {
            range: 13..18,
            kind: lang::HighlightKind::Emphasis,
        },
    ];
    // Line "# *foo* bar" at offset 10 at the beginning of the line (span is an absolute byte)
    let runs = build_line_runs(
        "# *foo* bar",
        10,
        &spans,
        None,
        gpui::black(),
        &syntax,
        &font,
    );
    let faces: Vec<(usize, gpui::FontWeight, gpui::FontStyle)> = runs
        .iter()
        .map(|run| (run.len, run.font.weight, run.font.style))
        .collect();
    assert_eq!(
        faces,
        vec![
            (2, gpui::FontWeight::BOLD, gpui::FontStyle::Normal),
            (1, font.weight, gpui::FontStyle::Normal),
            (5, font.weight, gpui::FontStyle::Italic),
            (3, font.weight, gpui::FontStyle::Normal),
        ]
    );
    // Total length of run = byte length of the line (no gaps or overlaps)
    assert_eq!(
        runs.iter().map(|run| run.len).sum::<usize>(),
        "# *foo* bar".len()
    );
}

#[test]
fn visible_highlights_are_reused_only_for_the_same_version_and_covered_range() {
    let cached = VisibleHighlights {
        version: 7,
        range: 100..400,
        spans: vec![lang::HighlightSpan {
            range: 120..130,
            kind: lang::HighlightKind::Keyword,
        }],
    };
    // Within the same version/range → reuse
    assert!(cached.spans_covering(7, &(150..200)).is_some());
    assert!(cached.spans_covering(7, &(100..400)).is_some());
    // Version misalignment (not drawn yet after editing) → Ask again
    assert!(cached.spans_covering(8, &(150..200)).is_none());
    // Out of range (drag outside viewport) → Ask again
    assert!(cached.spans_covering(7, &(50..200)).is_none());
    assert!(cached.spans_covering(7, &(300..401)).is_none());
    // Initial state (undrawn) does not cover anything other than empty lines
    assert!(VisibleHighlights::default()
        .spans_covering(0, &(0..1))
        .is_none());
}

/// ⌘. local transforms: all non-empty selections are replaced in place, stay selected, and
/// one undo step restores everything.
#[gpui::test]
fn transform_selections_uppercase_in_place(cx: &mut gpui::TestAppContext) {
    let (editor, cx) = cx.add_window_view(|_, cx| {
        EditorView::new(
            Buffer::from_str("hello wörld"),
            Theme::dark(),
            gpui::red(),
            cx,
        )
    });
    editor.update_in(cx, |editor, _, cx| {
        // "wörld" is 6 bytes (ö = 2 bytes).
        editor
            .buffer
            .set_selections(vec![Selection::new(0, 5), Selection::new(6, 12)]);
        assert!(editor.transform_selections(|text| text.to_uppercase(), cx));
        assert_eq!(editor.buffer.text(), "HELLO WÖRLD");
        assert_eq!(
            editor.buffer.selections(),
            &[Selection::new(0, 5), Selection::new(6, 12)]
        );
        // One undo step restores text and selection.
        editor.buffer.undo();
        assert_eq!(editor.buffer.text(), "hello wörld");
        assert_eq!(
            editor.buffer.selections(),
            &[Selection::new(0, 5), Selection::new(6, 12)]
        );
    });
}

/// ⌘. sort lines: whole file, one undo step, the caret keeps its row and column.
#[gpui::test]
fn sort_lines_whole_file_keeps_caret(cx: &mut gpui::TestAppContext) {
    let (editor, cx) = cx.add_window_view(|_, cx| {
        EditorView::new(
            Buffer::from_str("c\na\nb\n"),
            Theme::dark(),
            gpui::red(),
            cx,
        )
    });
    editor.update_in(cx, |editor, _, cx| {
        // Caret on row 2 ("b"), column 0 (byte 4).
        editor.buffer.set_selections(vec![Selection::cursor(4)]);
        assert!(editor.sort_lines(false, cx));
        assert_eq!(editor.buffer.text(), "a\nb\nc\n");
        // Row 2 is preserved (now holding "c" at byte 4): the caret follows the row, not the
        // byte offset or the line it used to sit on.
        assert_eq!(editor.buffer.selections(), &[Selection::cursor(4)]);
        assert!(!editor.sort_lines(false, cx), "Sorted files are a no-op");
    });
}

/// ⌘. line utilities: a selection maps the whole lines it touches, a caret maps the whole
/// file, one undo step, and the caret keeps its row and column.
#[gpui::test]
fn transform_lines_selection_or_whole_file(cx: &mut gpui::TestAppContext) {
    let (editor, cx) = cx.add_window_view(|_, cx| {
        EditorView::new(
            Buffer::from_str("a\nx\nx\ny\n"),
            Theme::dark(),
            gpui::red(),
            cx,
        )
    });
    editor.update_in(cx, |editor, _, cx| {
        // A caret (empty selection) maps the whole file.
        editor.buffer.set_selections(vec![Selection::cursor(2)]);
        assert!(editor.transform_lines(LineUtility::Dedupe, cx));
        assert_eq!(editor.buffer.text(), "a\nx\ny\n");
        editor.buffer.undo();
        assert_eq!(editor.buffer.text(), "a\nx\nx\ny\n");
        // A selection covering the two "x" lines (bytes 2..6) dedupes just those whole
        // lines; "a" and "y" are untouched.
        editor.buffer.set_selections(vec![Selection::new(2, 6)]);
        assert!(editor.transform_lines(LineUtility::Dedupe, cx));
        assert_eq!(editor.buffer.text(), "a\nx\ny\n");
        editor.buffer.undo();
        // Nothing to change is a no-op (and a single-line file cannot reverse).
        editor.buffer.set_selections(vec![Selection::cursor(0)]);
        assert!(
            !editor.transform_lines(LineUtility::TrimTrailing, cx),
            "clean file"
        );
    });
}
