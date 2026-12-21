use super::*;

#[test]
fn insert_puts_text_and_moves_cursor() {
    let mut buffer = Buffer::new();
    buffer.insert("hello");
    assert_eq!(buffer.text(), "hello");
    assert_eq!(buffer.selections(), &[Selection::cursor(5)]);
    assert!(buffer.is_dirty());
}

// ── ⌘. local transforms (transform_selections / sort_lines) ──

#[test]
fn transform_selections_replaces_all_and_stays_selected() {
    let mut buffer = Buffer::from_str("hello wörld");
    // "wörld" is 6 bytes (ö is 2 bytes) → 6..12.
    buffer.set_selections(vec![Selection::new(0, 5), Selection::new(6, 12)]);
    assert!(buffer.transform_selections(|text| text.to_uppercase()));
    assert_eq!(buffer.text(), "HELLO WÖRLD");
    // Each replacement stays selected so transforms can chain.
    assert_eq!(
        buffer.selections(),
        &[Selection::new(0, 5), Selection::new(6, 12)]
    );
    // One transaction: a single undo restores text and selection.
    buffer.undo();
    assert_eq!(buffer.text(), "hello wörld");
    assert_eq!(
        buffer.selections(),
        &[Selection::new(0, 5), Selection::new(6, 12)]
    );
}

#[test]
fn transform_selections_maps_later_selections_through_length_change() {
    let mut buffer = Buffer::from_str("one two");
    buffer.set_selections(vec![Selection::new(0, 3), Selection::new(4, 7)]);
    assert!(buffer.transform_selections(|text| format!("[{text}]")));
    assert_eq!(buffer.text(), "[one] [two]");
    // "two" shifted right by 2 bytes; its replacement is 5 bytes long.
    assert_eq!(
        buffer.selections(),
        &[Selection::new(0, 5), Selection::new(6, 11)]
    );
}

#[test]
fn transform_selections_ignores_carets_and_identity() {
    let mut buffer = Buffer::from_str("ALREADY  x");
    // One caret, one identity selection, one real change.
    buffer.set_selections(vec![
        Selection::cursor(9),
        Selection::new(0, 7),
        Selection::new(9, 10),
    ]);
    assert!(buffer.transform_selections(|text| text.to_uppercase()));
    assert_eq!(buffer.text(), "ALREADY  X");
    // No-op selection is remapped but records no edit.
    let mut unchanged = Buffer::from_str("ALREADY");
    unchanged.set_selections(vec![Selection::new(0, 7)]);
    assert!(!unchanged.transform_selections(|text| text.to_uppercase()));
    assert!(!unchanged.is_dirty());
    assert!(unchanged.undo().is_none());
}

#[test]
fn transform_selections_is_noop_when_read_only() {
    let mut buffer = Buffer::from_str("abc");
    buffer.set_selections(vec![Selection::new(0, 3)]);
    buffer.set_read_only(true);
    assert!(!buffer.transform_selections(|text| text.to_uppercase()));
    assert_eq!(buffer.text(), "abc");
}

#[test]
fn transform_selections_unicode_uppercase() {
    // "ß" uppercases to "SS": 2 UTF-8 bytes → 2 bytes, so the selection keeps its length.
    let mut buffer = Buffer::from_str("straße");
    buffer.set_selections(vec![Selection::new(4, 6)]);
    assert!(buffer.transform_selections(|text| text.to_uppercase()));
    assert_eq!(buffer.text(), "straSSe");
    assert_eq!(buffer.selections(), &[Selection::new(4, 6)]);
}

#[test]
fn sort_text_lines_strict_byte_order() {
    // 'B' (0x42) sorts before 'a' (0x61): strict byte order, case-sensitive.
    assert_eq!(sort_text_lines("b\nA\na\nB\n", false), "A\nB\na\nb\n");
    assert_eq!(sort_text_lines("b\nA\na\nB\n", true), "b\na\nB\nA\n");
}

#[test]
fn sort_text_lines_preserves_newlines_and_crlf() {
    assert_eq!(sort_text_lines("2\n1\n", false), "1\n2\n");
    assert_eq!(sort_text_lines("2\n1", false), "1\n2");
    assert_eq!(sort_text_lines("b\r\na\r\n", false), "a\r\nb\r\n");
    // Mixed terminators keep their positions: the second line's CRLF stays second.
    assert_eq!(sort_text_lines("b\na\r\n", false), "a\nb\r\n");
    // Empty lines sort to the top.
    assert_eq!(sort_text_lines("a\n\nb\n", false), "\na\nb\n");
    // Trivia.
    assert_eq!(sort_text_lines("", false), "");
    assert_eq!(sort_text_lines("solo", false), "solo");
    assert_eq!(sort_text_lines("\n", false), "\n");
    // Stable: equal lines keep their original order.
    assert_eq!(sort_text_lines("a\na\n", false), "a\na\n");
}

#[test]
fn buffer_sort_lines_noop_when_sorted() {
    let mut buffer = Buffer::from_str("a\nb\nc\n");
    assert!(!buffer.sort_lines(false));
    assert!(!buffer.is_dirty());
    assert_eq!(buffer.text(), "a\nb\nc\n");
}

#[test]
fn buffer_sort_lines_one_undo() {
    let mut buffer = Buffer::from_str("a\nb\nc\n");
    assert!(buffer.sort_lines(true));
    assert_eq!(buffer.text(), "c\nb\na\n");
    buffer.undo();
    assert_eq!(buffer.text(), "a\nb\nc\n");
}
