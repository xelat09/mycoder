use super::*;

// ── ⌘. LINES utilities (map_text_lines / transform_line_range) ──

#[test]
fn map_text_lines_dedupe_keeps_first() {
    assert_eq!(
        map_text_lines("b\na\nb\na\nc\n", LineUtility::Dedupe),
        "b\na\nc\n"
    );
    // Without a final newline the result still has none.
    assert_eq!(map_text_lines("b\na\nb\n", LineUtility::Dedupe), "b\na\n");
    // Trivia: unique lines and an empty input are unchanged.
    assert_eq!(map_text_lines("a\nb\n", LineUtility::Dedupe), "a\nb\n");
    assert_eq!(map_text_lines("", LineUtility::Dedupe), "");
}

#[test]
fn map_text_lines_reverse_keeps_terminators_by_position() {
    // Like sort: position 1's terminator stays at position 1, and the text still ends
    // without a newline.
    assert_eq!(
        map_text_lines("1\n2\r\n3", LineUtility::Reverse),
        "3\n2\r\n1"
    );
    assert_eq!(map_text_lines("a\nb\n", LineUtility::Reverse), "b\na\n");
}

#[test]
fn map_text_lines_trim_trailing_and_remove_blank() {
    assert_eq!(
        map_text_lines("x  \t\ny\n\t\n", LineUtility::TrimTrailing),
        "x\ny\n\n",
        "trailing spaces/tabs trimmed; a whitespace-only line becomes empty"
    );
    assert_eq!(
        map_text_lines("a\n\nb\n   \nc", LineUtility::RemoveBlank),
        "a\nb\nc",
        "empty and whitespace-only lines drop, final-newline state kept"
    );
    // Removing the only content leaves nothing (no stray terminator).
    assert_eq!(map_text_lines("\n\n", LineUtility::RemoveBlank), "");
}

#[test]
fn map_text_lines_number_right_aligns() {
    assert_eq!(
        map_text_lines("x\ny\nz\n", LineUtility::Number),
        "1. x\n2. y\n3. z\n"
    );
    // Ten lines pad the counter to a common width.
    let ten = "l\n".repeat(10);
    let numbered = map_text_lines(&ten, LineUtility::Number);
    assert!(numbered.starts_with(" 1. l\n"), "{numbered}");
    assert!(numbered.contains("10. l\n"), "{numbered}");
}

#[test]
fn transform_line_range_expands_to_whole_lines() {
    let mut buffer = Buffer::from_str("aa\nbb\ncc\ndd\n");
    // "b" and half of "cc" selected: the whole lines 2–3 transform.
    assert!(buffer.transform_line_range(3..7, LineUtility::Reverse));
    assert_eq!(buffer.text(), "aa\ncc\nbb\ndd\n");
    // A caret inside a line maps just that line (whole-file is the caller's choice).
    let mut buffer = Buffer::from_str("a\nb\nc\n");
    assert!(buffer.transform_line_range(2..2, LineUtility::Number));
    assert_eq!(buffer.text(), "a\n1. b\nc\n");
    // The full length is the whole file.
    let len = buffer.len_bytes();
    assert!(buffer.transform_line_range(0..len, LineUtility::Number));
    assert_eq!(buffer.text(), "1. a\n2. 1. b\n3. c\n");
    buffer.undo();
    buffer.undo();
    assert_eq!(buffer.text(), "a\nb\nc\n");
}

#[test]
fn transform_line_range_one_undo_and_noop() {
    let mut buffer = Buffer::from_str("a\na\nb\n");
    assert!(buffer.transform_line_range(0..6, LineUtility::Dedupe));
    assert_eq!(buffer.text(), "a\nb\n");
    assert!(buffer.is_dirty());
    buffer.undo();
    assert_eq!(buffer.text(), "a\na\nb\n");
    // Nothing to trim → no transaction, not dirty.
    let mut clean = Buffer::from_str("a\nb\n");
    assert!(!clean.transform_line_range(0..4, LineUtility::TrimTrailing));
    assert!(!clean.is_dirty());
    // Read-only refuses.
    clean.set_read_only(true);
    assert!(!clean.transform_line_range(0..4, LineUtility::Dedupe));
}

#[test]
fn transform_line_range_is_clipped_to_char_boundaries() {
    // "öé \nff\n" — a range cut mid-char still lands on whole lines and trims line 1.
    let mut buffer = Buffer::from_str("öé \nff\n");
    assert!(buffer.transform_line_range(2..4, LineUtility::TrimTrailing));
    assert_eq!(buffer.text(), "öé\nff\n");
}

#[test]
fn insert_replaces_selection() {
    let mut buffer = Buffer::from_str("hello world");
    buffer.set_selections(vec![Selection::new(0, 5)]);
    buffer.insert("goodbye");
    assert_eq!(buffer.text(), "goodbye world");
    assert_eq!(buffer.selections(), &[Selection::cursor(7)]);
}

#[test]
fn undo_redo_round_trip() {
    let mut buffer = Buffer::new();
    buffer.insert("abc");
    buffer.insert("def");
    assert_eq!(buffer.text(), "abcdef");

    buffer.undo();
    assert_eq!(buffer.text(), "abc");
    buffer.undo();
    assert_eq!(buffer.text(), "");

    buffer.redo();
    assert_eq!(buffer.text(), "abc");
    buffer.redo();
    assert_eq!(buffer.text(), "abcdef");
}

#[test]
fn undo_restores_selection() {
    let mut buffer = Buffer::from_str("hello");
    buffer.set_selections(vec![Selection::cursor(5)]);
    buffer.insert("!");
    assert_eq!(buffer.selections(), &[Selection::cursor(6)]);
    buffer.undo();
    assert_eq!(buffer.text(), "hello");
    assert_eq!(buffer.selections(), &[Selection::cursor(5)]);
}

#[test]
fn new_edit_clears_redo() {
    let mut buffer = Buffer::new();
    buffer.insert("a");
    buffer.undo();
    buffer.insert("b");
    // the redo stack is cleared
    assert!(buffer.redo().is_none());
    assert_eq!(buffer.text(), "b");
}

#[test]
fn multi_cursor_insert() {
    let mut buffer = Buffer::from_str("a.b.c");
    // Insert simultaneously at three carets (after positions 0, 2, 4)
    buffer.set_selections(vec![
        Selection::cursor(1),
        Selection::cursor(3),
        Selection::cursor(5),
    ]);
    buffer.insert("!");
    assert_eq!(buffer.text(), "a!.b!.c!");
    // Each caret shifts by the amount inserted
    assert_eq!(
        buffer.selections(),
        &[
            Selection::cursor(2),
            Selection::cursor(5),
            Selection::cursor(8)
        ]
    );
    buffer.undo();
    assert_eq!(buffer.text(), "a.b.c");
}

#[test]
fn backspace_deletes_previous_char() {
    let mut buffer = Buffer::from_str("abc");
    buffer.set_selections(vec![Selection::cursor(3)]);
    buffer.delete_backward();
    assert_eq!(buffer.text(), "ab");
    assert_eq!(buffer.selections(), &[Selection::cursor(2)]);
}

#[test]
fn backspace_at_start_is_noop() {
    let mut buffer = Buffer::from_str("abc");
    buffer.set_selections(vec![Selection::cursor(0)]);
    buffer.delete_backward();
    assert_eq!(buffer.text(), "abc");
}

#[test]
fn delete_forward_removes_next_char() {
    let mut buffer = Buffer::from_str("abc");
    buffer.set_selections(vec![Selection::cursor(0)]);
    buffer.delete_forward();
    assert_eq!(buffer.text(), "bc");
    assert_eq!(buffer.selections(), &[Selection::cursor(0)]);
}

#[test]
fn backspace_respects_multibyte_boundary() {
    // "café" — é is 2 bytes ([3,5)). Backspace from the end caret deletes the whole é.
    let mut buffer = Buffer::from_str("café");
    assert_eq!(buffer.len_bytes(), 5);
    buffer.set_selections(vec![Selection::cursor(5)]);
    buffer.delete_backward();
    assert_eq!(buffer.text(), "caf");
    assert_eq!(buffer.selections(), &[Selection::cursor(3)]);
}

#[test]
fn multibyte_insert_and_backspace() {
    let mut buffer = Buffer::new();
    buffer.insert("※€→");
    assert_eq!(buffer.text(), "※€→");
    // Each character is 3 bytes, so the end is 9
    assert_eq!(buffer.selections(), &[Selection::cursor(9)]);
    buffer.delete_backward();
    assert_eq!(buffer.text(), "※€");
    assert_eq!(buffer.selections(), &[Selection::cursor(6)]);
}

#[test]
fn snapshot_is_independent_of_later_edits() {
    let mut buffer = Buffer::from_str("first");
    buffer.set_selections(vec![Selection::cursor(5)]); // from_str puts the caret at the start
    let snapshot = buffer.snapshot();
    buffer.insert("!");
    assert_eq!(snapshot.text(), "first");
    assert_eq!(buffer.text(), "first!");
    assert_ne!(snapshot.version(), buffer.version());
}

#[test]
fn line_access_strips_newlines_and_counts() {
    let snapshot = Buffer::from_str("one\ntwo\nthree").snapshot();
    assert_eq!(snapshot.line_count(), 3);
    assert_eq!(snapshot.line_text(0), "one");
    assert_eq!(snapshot.line_text(1), "two");
    assert_eq!(snapshot.line_text(2), "three");

    // With a trailing newline, an extra empty row appears at the end
    let trailing = Buffer::from_str("a\n").snapshot();
    assert_eq!(trailing.line_count(), 2);
    assert_eq!(trailing.line_text(1), "");
}

#[test]
fn empty_buffer_has_one_line() {
    let snapshot = Buffer::new().snapshot();
    assert_eq!(snapshot.line_count(), 1);
    assert_eq!(snapshot.line_text(0), "");
}

#[test]
fn point_and_byte_convert_both_ways() {
    let snapshot = Buffer::from_str("abc\n※€\nxyz").snapshot();
    // Row 1 is "※€" (3 bytes each). Column 3 = just before "€"
    let point = Point::new(1, 3);
    let byte = snapshot.point_to_byte(point);
    assert_eq!(snapshot.byte_to_point(byte), point);
    // Line start "abc\n" = 4 bytes, so row 1 starts at 4
    assert_eq!(snapshot.point_to_byte(Point::new(1, 0)), 4);
    // A column past the row end is clipped to the row end
    assert_eq!(snapshot.point_to_byte(Point::new(0, 999)), 3);
}

#[test]
fn char_boundary_navigation() {
    let snapshot = Buffer::from_str("a※b").snapshot(); // a[0] ※[1..4] b[4]
    assert_eq!(snapshot.next_char_boundary(0), 1);
    assert_eq!(snapshot.next_char_boundary(1), 4); // jump over ※
    assert_eq!(snapshot.prev_char_boundary(4), 1); // back to the start of ※
    assert_eq!(snapshot.prev_char_boundary(0), 0);
    assert_eq!(snapshot.next_char_boundary(5), 5); // end
}

#[test]
fn save_and_reload_round_trip() {
    let path = temp_path("save");
    let mut buffer = Buffer::new();
    buffer.insert("save test\nsecond line\n");
    assert!(buffer.is_dirty());
    buffer.save_as(&path).expect("saves");
    assert!(!buffer.is_dirty());
    assert_eq!(buffer.path(), Some(path.as_path()));

    let reloaded = Buffer::from_file(&path).expect("reloads");
    assert_eq!(reloaded.text(), "save test\nsecond line\n");

    let _ = std::fs::remove_file(&path);
}

#[test]
fn reload_follows_external_change_and_clamps_selection() {
    let path = temp_path("reload");
    std::fs::write(&path, "line one\nline two\n").unwrap();
    let mut buffer = Buffer::from_file(&path).unwrap();
    buffer.set_selections(vec![Selection::cursor(15)]);
    assert_eq!(buffer.disk_probably_unchanged(), Some(true));

    // External change (gets shorter) → unchanged=false → reload follows, selection is clamped,
    // dirty is cleared
    std::thread::sleep(std::time::Duration::from_millis(5)); // work around mtime granularity
    std::fs::write(&path, "short\n").unwrap();
    assert_eq!(buffer.disk_probably_unchanged(), Some(false));
    buffer.reload().expect("reloads");
    assert_eq!(buffer.text(), "short\n");
    assert!(!buffer.is_dirty());
    assert!(buffer.selections()[0].head <= buffer.len_bytes());
    // History is reset (can't undo past the external change)
    assert!(buffer.undo().is_none());
    // After reload we are in sync with disk
    assert_eq!(buffer.disk_probably_unchanged(), Some(true));

    let _ = std::fs::remove_file(&path);
}

#[test]
fn disk_probably_unchanged_is_none_for_untitled_or_missing() {
    assert_eq!(Buffer::new().disk_probably_unchanged(), None);
    let path = temp_path("gone");
    std::fs::write(&path, "x").unwrap();
    let buffer = Buffer::from_file(&path).unwrap();
    std::fs::remove_file(&path).unwrap();
    assert_eq!(buffer.disk_probably_unchanged(), None); // deleted → metadata unavailable
}

#[test]
fn prepare_and_complete_save_round_trip() {
    let path = temp_path("async-save");
    std::fs::write(&path, "before").unwrap();
    let mut buffer = Buffer::from_file(&path).unwrap();
    buffer.set_selections(vec![Selection::new(0, buffer.len_bytes())]);
    buffer.insert("after");
    let pending = buffer
        .prepare_save()
        .expect("can save because there is a path");
    let revision = pending.write().expect("equivalent to a background write");
    buffer.complete_save(revision, pending.version);
    assert!(!buffer.is_dirty());
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "after");
    // Our own save is not an external change (the watcher's "ignore our own save event" check
    // applies).
    assert_eq!(buffer.disk_probably_unchanged(), Some(true));
    // Edits made after the save started leave dirty set
    buffer.insert("!");
    let pending = buffer.prepare_save().unwrap();
    let revision = pending.write().unwrap();
    buffer.insert("?"); // simulate an edit during the write
    buffer.complete_save(revision, pending.version);
    assert!(buffer.is_dirty());
    // A second save picks up the edit made during the write and becomes clean (our revision =
    // no conflict).
    let pending = buffer.prepare_save().unwrap();
    let revision = pending
        .write()
        .expect("continuation of our own save, so no conflict");
    buffer.complete_save(revision, pending.version);
    assert!(!buffer.is_dirty());
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "after!?");
    // Untitled buffers give None
    assert!(Buffer::new().prepare_save().is_none());
    let _ = std::fs::remove_file(&path);
}

#[test]
fn word_boundaries_move_over_words_and_punctuation() {
    let snapshot = Buffer::from_str("let foo_bar = baz();\n").snapshot();
    // ⌥← from the end of "baz();" (20, before the newline) lands at the start of "();",
    // not "baz" (symbol class)
    assert_eq!(snapshot.prev_word_boundary(20), 17); // start of "();"
    assert_eq!(snapshot.prev_word_boundary(17), 14); // start of "baz"
    assert_eq!(snapshot.prev_word_boundary(14), 12); // "=" in "= "
    assert_eq!(snapshot.prev_word_boundary(4), 0); // start of "let"
                                                   // ⌥→
    assert_eq!(snapshot.next_word_boundary(0), 3); // after "let"
    assert_eq!(snapshot.next_word_boundary(3), 11); // after " foo_bar"
    assert_eq!(snapshot.next_word_boundary(11), 13); // after " ="
                                                     // Non-ASCII text (identifier class) is one word
    let jp = Buffer::from_str("※€→※€ world").snapshot();
    assert_eq!(jp.next_word_boundary(0), 15); // five characters × 3 bytes
    assert_eq!(jp.prev_word_boundary(15), 0);
}

#[test]
fn delete_word_backward_removes_previous_word() {
    let mut buffer = Buffer::from_str("hello world");
    buffer.set_selections(vec![Selection::cursor(11)]);
    buffer.delete_word_backward();
    assert_eq!(buffer.text(), "hello ");
    buffer.delete_word_backward();
    assert_eq!(buffer.text(), "");
}

#[test]
fn delete_word_forward_removes_next_word() {
    let mut buffer = Buffer::from_str("hello world");
    buffer.set_selections(vec![Selection::cursor(0)]);
    buffer.delete_word_forward();
    assert_eq!(buffer.text(), " world");
    // A range selection deletes only that range
    buffer.set_selections(vec![Selection::new(1, 3)]);
    buffer.delete_word_forward();
    assert_eq!(buffer.text(), " rld");
}

#[test]
fn delete_to_line_start_clears_prefix_then_joins_lines() {
    let mut buffer = Buffer::from_str("aaa\nbbb ccc\nddd");
    // Just after "bbb " (byte 8) → delete back to the line start
    buffer.set_selections(vec![Selection::cursor(8)]);
    buffer.delete_to_line_start();
    assert_eq!(buffer.text(), "aaa\nccc\nddd");
    assert_eq!(buffer.selections()[0].head, 4);
    // If already at the line start, delete the preceding newline and join with the previous line
    buffer.delete_to_line_start();
    assert_eq!(buffer.text(), "aaaccc\nddd");
    assert_eq!(buffer.selections()[0].head, 3);
    // No-op at the start of the document
    buffer.set_selections(vec![Selection::cursor(0)]);
    buffer.delete_to_line_start();
    assert_eq!(buffer.text(), "aaaccc\nddd");
    // Multi-byte characters don't break boundaries
    let mut jp = Buffer::from_str("※€→※€\n€→");
    jp.set_selections(vec![Selection::cursor(9)]); // just after "※€→"
    jp.delete_to_line_start();
    assert_eq!(jp.text(), "※€\n€→");
}

#[test]
fn delete_to_line_end_kills_suffix_then_joins_lines() {
    let mut buffer = Buffer::from_str("aaa bbb\nccc");
    buffer.set_selections(vec![Selection::cursor(3)]);
    buffer.delete_to_line_end();
    assert_eq!(buffer.text(), "aaa\nccc");
    assert_eq!(buffer.selections()[0].head, 3);
    // If already at the line end, delete the newline and join with the next line (emacs
    // kill-line)
    buffer.delete_to_line_end();
    assert_eq!(buffer.text(), "aaaccc");
    // No-op at the end of the document
    buffer.set_selections(vec![Selection::cursor(6)]);
    buffer.delete_to_line_end();
    assert_eq!(buffer.text(), "aaaccc");
}

#[test]
fn move_lines_swaps_with_neighbors_and_survives_last_line() {
    let mut buffer = Buffer::from_str("aaa\nbbb\nccc");
    // Caret on the bbb row → move down (the final row, ccc, has no newline)
    buffer.set_selections(vec![Selection::cursor(4)]);
    buffer.move_lines(true).expect("moves");
    assert_eq!(buffer.text(), "aaa\nccc\nbbb");
    // No-op at the boundary
    assert!(buffer.move_lines(true).is_none());
    // Two moves up return to the top
    buffer.move_lines(false).unwrap();
    assert_eq!(buffer.text(), "aaa\nbbb\nccc");
    buffer.move_lines(false).unwrap();
    assert_eq!(buffer.text(), "bbb\naaa\nccc");
    assert!(buffer.move_lines(false).is_none());
    // One undo restores it
    buffer.undo();
    assert_eq!(buffer.text(), "aaa\nbbb\nccc");
}

#[test]
fn duplicate_and_delete_lines() {
    let mut buffer = Buffer::from_str("one\ntwo\nthree");
    buffer.set_selections(vec![Selection::cursor(5)]); // the "two" row
    buffer.duplicate_lines(true); // duplicate below; caret stays on the upper (original) copy
    assert_eq!(buffer.text(), "one\ntwo\ntwo\nthree");
    assert_eq!(buffer.selections()[0].head, 5);
    buffer.undo();
    buffer.duplicate_lines(false); // duplicate above; caret stays on the lower (original) copy
    assert_eq!(buffer.text(), "one\ntwo\ntwo\nthree");
    assert_eq!(buffer.selections()[0].head, 9);
    buffer.undo();
    buffer.set_selections(vec![Selection::cursor(5)]);
    buffer.delete_lines();
    assert_eq!(buffer.text(), "one\nthree");
    // Deleting the final row (no newline)
    let mut tail = Buffer::from_str("a\nb");
    tail.set_selections(vec![Selection::cursor(2)]);
    tail.delete_lines();
    assert_eq!(tail.text(), "a\n");
}

#[test]
fn toggle_comment_adds_and_removes_prefix() {
    let mut buffer = Buffer::from_str("    let x = 1;\n\n    let y = 2;");
    buffer.set_selections(vec![Selection::new(0, buffer.len_bytes())]);
    buffer.toggle_comment("//");
    assert_eq!(buffer.text(), "    // let x = 1;\n\n    // let y = 2;");
    buffer.set_selections(vec![Selection::new(0, buffer.len_bytes())]);
    buffer.toggle_comment("//");
    assert_eq!(buffer.text(), "    let x = 1;\n\n    let y = 2;");
    // One undo (all rows = one transaction)
    buffer.undo();
    assert_eq!(buffer.text(), "    // let x = 1;\n\n    // let y = 2;");
}

#[test]
fn newline_inherits_indent_and_deepens_after_block_open() {
    let mut buffer = Buffer::from_str("    fn main() {");
    buffer.set_selections(vec![Selection::cursor(buffer.len_bytes())]);
    buffer.insert_newline_indented(4);
    assert_eq!(buffer.text(), "    fn main() {\n        ");
    // Rows that don't open a block only inherit indentation
    let mut plain = Buffer::from_str("    let x = 1;");
    plain.set_selections(vec![Selection::cursor(plain.len_bytes())]);
    plain.insert_newline_indented(4);
    assert_eq!(plain.text(), "    let x = 1;\n    ");
}

#[test]
fn indent_and_outdent_lines() {
    let mut buffer = Buffer::from_str("a\n    b\nc");
    buffer.set_selections(vec![Selection::new(0, buffer.len_bytes())]);
    buffer.indent_lines(4);
    assert_eq!(buffer.text(), "    a\n        b\n    c");
    buffer.set_selections(vec![Selection::new(0, buffer.len_bytes())]);
    buffer.outdent_lines(4);
    assert_eq!(buffer.text(), "a\n    b\nc");
    // Rows that can't be outdented further are left alone; one undo
    buffer.set_selections(vec![Selection::new(0, buffer.len_bytes())]);
    buffer.outdent_lines(4);
    assert_eq!(buffer.text(), "a\nb\nc");
    buffer.undo();
    assert_eq!(buffer.text(), "a\n    b\nc");
}

#[test]
fn pair_classification_covers_brackets_and_quotes() {
    use PairAction::*;
    // Opening bracket → pair (pass through if the next char is an identifier)
    assert_eq!(classify_pair_input('(', true, None, None), Pair(')'));
    assert_eq!(
        classify_pair_input('(', true, Some('a'), Some(' ')),
        Pair(')')
    );
    assert_eq!(classify_pair_input('(', true, None, Some('x')), Insert);
    // Type-over
    assert_eq!(
        classify_pair_input(')', true, Some('('), Some(')')),
        SkipOver
    );
    assert_eq!(
        classify_pair_input('"', true, Some('"'), Some('"')),
        SkipOver
    );
    // With a selection, surround it
    assert_eq!(classify_pair_input('(', false, None, None), Wrap(')'));
    assert_eq!(classify_pair_input('"', false, None, None), Wrap('"'));
    // Don't pair quotes mid-word (avoids don't → don''t accidents)
    assert_eq!(
        classify_pair_input('\'', true, Some('n'), Some('t')),
        Insert
    );
    assert_eq!(classify_pair_input('"', true, Some(' '), None), Pair('"'));
    // Non-pairing character
    assert_eq!(classify_pair_input('a', true, None, None), Insert);
}

#[test]
fn select_next_occurrence_grows_word_then_adds_matches() {
    let mut buffer = Buffer::from_str("foo bar foo baz foo");
    buffer.set_selections(vec![Selection::cursor(1)]); // inside "foo"
    assert!(buffer.select_next_occurrence()); // select the word
    assert_eq!(buffer.selections(), &[Selection::new(0, 3)]);
    assert!(buffer.select_next_occurrence()); // second match
    assert_eq!(buffer.selections().len(), 2);
    assert!(buffer.select_next_occurrence()); // third match
    assert_eq!(buffer.selections().len(), 3);
    assert!(!buffer.select_next_occurrence()); // all selected → false
                                               // Rewrite three places at once (acceptance: three ⌘D presses
                                               // can rewrite three occurrences of the same name)
    buffer.insert("qux");
    assert_eq!(buffer.text(), "qux bar qux baz qux");
    // One undo restores it
    buffer.undo();
    assert_eq!(buffer.text(), "foo bar foo baz foo");
}

#[test]
fn add_cursor_vertically_clips_column_and_stops_at_edges() {
    let mut buffer = Buffer::from_str("long line here\nshort\nlong line again");
    buffer.set_selections(vec![Selection::cursor(10)]); // col 10 on row 1
    assert!(buffer.add_cursor_vertically(true)); // row 2 = short (5 bytes) → clipped to row end
    assert_eq!(buffer.selections().len(), 2);
    assert_eq!(buffer.selections()[1].head, 15 + 5); // end of "short"
    assert!(buffer.add_cursor_vertically(true)); // row 3, col 10... from the bottom
    assert_eq!(buffer.selections().len(), 3);
    assert!(!buffer.add_cursor_vertically(true)); // final row → false
                                                  // Typing goes to all three places at once
    buffer.insert("X");
    assert_eq!(buffer.text().matches('X').count(), 3);
}

#[test]
fn collapse_and_add_cursor_at() {
    let mut buffer = Buffer::from_str("aaa\nbbb");
    buffer.set_selections(vec![Selection::cursor(0)]);
    buffer.add_cursor_at(4);
    assert_eq!(buffer.selections().len(), 2);
    buffer.add_cursor_at(4); // duplicates don't increase the count
    assert_eq!(buffer.selections().len(), 2);
    assert!(buffer.collapse_to_primary());
    assert_eq!(buffer.selections().len(), 1);
    assert!(!buffer.collapse_to_primary());
}

#[test]
fn edit_batch_applies_different_texts_in_one_transaction() {
    let mut buffer = Buffer::from_str("fn main(){let x=1;}");
    // Format-style: different text at two places
    buffer.edit_batch(&[
        (9..10, " {\n    ".to_string()), // "{" → " {\n    "
        (18..19, "\n}".to_string()),     // replace the final "}"
    ]);
    assert_eq!(buffer.text(), "fn main() {\n    let x=1;\n}");
    // One undo restores everything
    buffer.undo();
    assert_eq!(buffer.text(), "fn main(){let x=1;}");
    // Overlaps keep the first; an empty batch is a no-op
    let mut buffer = Buffer::from_str("abcdef");
    buffer.edit_batch(&[(0..3, "X".to_string()), (2..5, "Y".to_string())]);
    assert_eq!(buffer.text(), "Xdef");
    buffer.edit_batch(&[]);
    assert_eq!(buffer.text(), "Xdef");
}

#[test]
fn edit_batch_with_carets_applies_and_places_carets() {
    let mut buffer = Buffer::from_str("abcdef");
    buffer.edit_batch_with_carets(&[
        (0..1, "XX".to_string(), 2), // caret at the end of the insertion
        (3..4, "Y".to_string(), 0),  // caret at the start of the insertion
    ]);
    assert_eq!(buffer.text(), "XXbcYef");
    // Carets follow the cumulative shift of the earlier edit.
    assert_eq!(
        buffer.selections(),
        &[Selection::cursor(2), Selection::cursor(4)]
    );
    // One undo restores everything.
    buffer.undo();
    assert_eq!(buffer.text(), "abcdef");
    assert_eq!(buffer.selections(), &[Selection::cursor(0)]);

    // Overlaps keep the first edit and drop the second's caret; an empty batch is a no-op.
    let mut buffer = Buffer::from_str("abcdef");
    buffer.edit_batch_with_carets(&[(0..3, "X".to_string(), 1), (2..5, "Y".to_string(), 1)]);
    assert_eq!(buffer.text(), "Xdef");
    assert_eq!(buffer.selections(), &[Selection::cursor(1)]);
    buffer.edit_batch_with_carets(&[]);
    assert_eq!(buffer.text(), "Xdef");

    // Carets are clamped into the inserted text and floored to a char boundary
    // ("éé" is 4 bytes; a caret at 5 lands after the second é).
    let mut buffer = Buffer::from_str("abc");
    buffer.edit_batch_with_carets(&[(1..2, "éé".to_string(), 5)]);
    assert_eq!(buffer.text(), "aééc");
    assert_eq!(buffer.selections(), &[Selection::cursor(5)]);

    // Read-only buffers refuse.
    buffer.set_read_only(true);
    let version = buffer.version();
    buffer.edit_batch_with_carets(&[(0..1, "X".to_string(), 1)]);
    assert_eq!(buffer.version(), version);
}

#[test]
fn save_rejects_external_change_without_overwriting_it() {
    let path = temp_path("conflict");
    std::fs::write(&path, "original").unwrap();
    let mut buffer = Buffer::from_file(&path).unwrap();
    buffer.set_selections(vec![Selection::new(0, buffer.len_bytes())]);
    buffer.insert("mine");

    std::fs::write(&path, "external").unwrap();
    let error = buffer.save().unwrap_err();
    assert!(format!("{error:#}").contains("Save conflict"));
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "external");
    assert!(buffer.is_dirty());
    assert_eq!(buffer.path(), Some(path.as_path()));
    let _ = std::fs::remove_file(&path);
}

#[test]
fn failed_save_as_keeps_original_file_binding() {
    let original = temp_path("save-as-original");
    std::fs::write(&original, "one").unwrap();
    let mut buffer = Buffer::from_file(&original).unwrap();
    buffer.insert("two");
    let invalid = original.join("child.txt");

    assert!(buffer.save_as(&invalid).is_err());
    assert_eq!(buffer.path(), Some(original.as_path()));
    assert!(buffer.is_dirty());
    let _ = std::fs::remove_file(&original);
}

#[test]
fn utf16_conversions_handle_astral_and_bmp() {
    // "a" = 1 UTF-16, "※" = 1 UTF-16 (3 bytes), "𝔸" = 2 UTF-16 (surrogate pair, 4 bytes)
    let buffer = Buffer::from_str("a※𝔸");
    assert_eq!(buffer.len_bytes(), 1 + 3 + 4);
    assert_eq!(buffer.byte_to_utf16(0), 0);
    assert_eq!(buffer.byte_to_utf16(1), 1); // after "a"
    assert_eq!(buffer.byte_to_utf16(4), 2); // after "※"
    assert_eq!(buffer.byte_to_utf16(8), 4); // after "𝔸" (2 UTF-16 units)
                                            // Reverse conversion
    assert_eq!(buffer.utf16_to_byte(2), 4);
    assert_eq!(buffer.utf16_to_byte(4), 8);
    // Out of range is clipped
    assert_eq!(buffer.utf16_to_byte(999), 8);
}

#[test]
fn save_without_path_errors() {
    let mut buffer = Buffer::new();
    buffer.insert("x");
    assert!(buffer.save().is_err());
}
