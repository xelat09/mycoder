use super::*;

impl EditorView {
    /// Lines covered by the main selection (1 start and end inclusive). If there is no selection, just the caret line. Multiple line selection
    /// If it ends at the beginning of the next line, do not include that line (as it looks when you select the entire line).
    pub fn primary_line_range(&self) -> (usize, usize) {
        let selection = self.primary();
        let snapshot = self.buffer.snapshot();
        let (low, high) = if selection.anchor <= selection.head {
            (selection.anchor, selection.head)
        } else {
            (selection.head, selection.anchor)
        };
        let start = snapshot.byte_to_point(low);
        let end = snapshot.byte_to_point(high);
        selection_line_span((start.row, start.column), (end.row, end.column))
    }

    /// 1 starting cursor position `(row, column)` for statusbar. The column is the number of characters in the row (not bytes).
    pub fn cursor_display(&self) -> (usize, usize) {
        let head = self.primary().head;
        let snapshot = self.buffer.snapshot();
        let point = snapshot.byte_to_point(head);
        let line_text = snapshot.line_text(point.row);
        let column = line_text
            .get(..point.column.min(line_text.len()))
            .map(|prefix| prefix.chars().count())
            .unwrap_or(0);
        (point.row + 1, column + 1)
    }

    /// Language label for statusbar (from extension; unknown extensions are capitalized, no extension is `None`).
    pub fn language_label(&self) -> Option<SharedString> {
        let path = self.buffer.path()?;
        if let Some(language) = lang::language_for_path(path) {
            return Some(SharedString::from(language.label()));
        }
        let extension = path.extension()?.to_str()?;
        let name = if extension.eq_ignore_ascii_case("txt") {
            "Text".to_string()
        } else {
            extension.to_uppercase()
        };
        Some(SharedString::from(name))
    }

    // ── Cursor movement ──

    pub(crate) fn apply_cursor<F>(&mut self, extend: bool, compute: F, cx: &mut Context<Self>)
    where
        F: Fn(&BufferSnapshot, &Selection) -> usize,
    {
        let snapshot = self.buffer.snapshot();
        let moved: Vec<Selection> = self
            .buffer
            .selections()
            .iter()
            .map(|selection| {
                let head = compute(&snapshot, selection);
                if extend {
                    Selection::new(selection.anchor, head)
                } else {
                    Selection::cursor(head)
                }
            })
            .collect();
        self.commit_cursor_move(moved, cx);
    }

    /// Store moved selections and materialize the caret immediately. Normal cursor movement
    /// also drops a rectangular (column) selection.
    fn commit_cursor_move(&mut self, moved: Vec<Selection>, cx: &mut Context<Self>) {
        self.clear_column_selection();
        self.buffer.set_selections(moved);
        self.marked_range = None;
        self.blink_visible = true;
        self.pending_caret_reveal = true;
        cx.notify();
    }

    pub(crate) fn move_left(&mut self, _: &MoveLeft, _: &mut Window, cx: &mut Context<Self>) {
        self.apply_cursor(
            false,
            |snapshot, selection| {
                if selection.is_empty() {
                    snapshot.prev_char_boundary(selection.head)
                } else {
                    selection.start()
                }
            },
            cx,
        );
    }

    pub(crate) fn move_right(&mut self, _: &MoveRight, _: &mut Window, cx: &mut Context<Self>) {
        self.apply_cursor(
            false,
            |snapshot, selection| {
                if selection.is_empty() {
                    snapshot.next_char_boundary(selection.head)
                } else {
                    selection.end()
                }
            },
            cx,
        );
    }

    pub(crate) fn move_up(&mut self, _: &MoveUp, _: &mut Window, cx: &mut Context<Self>) {
        self.move_vertical(-1, false, cx);
    }

    pub(crate) fn move_down(&mut self, _: &MoveDown, _: &mut Window, cx: &mut Context<Self>) {
        self.move_vertical(1, false, cx);
    }

    /// Vertical movement in display line units (soft wrap compatible/M10-12). If off, matches logical lines.
    pub(crate) fn move_vertical(&mut self, delta: isize, extend: bool, cx: &mut Context<Self>) {
        let snapshot = self.buffer.snapshot();
        let len = self.buffer.len_bytes();
        let moved: Vec<Selection> = self
            .buffer
            .selections()
            .iter()
            .map(|selection| {
                let mut head = self.vertical_display_target(&snapshot, selection.head, delta);
                // In flat input (composer, etc.), move the ↑ on the first line and ↓ on the last line to the beginning/end of the document
                // = Standard for chat input. It works only when it cannot move vertically (= reaches the end), so
                // Continue normal line movement for intermediate lines.
                if self.plain && head == selection.head {
                    head = if delta < 0 { 0 } else { len };
                }
                if extend {
                    Selection::new(selection.anchor, head)
                } else {
                    Selection::cursor(head)
                }
            })
            .collect();
        self.commit_cursor_move(moved, cx);
    }

    pub(crate) fn move_to_line_start(
        &mut self,
        _: &MoveToLineStart,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.apply_cursor(
            false,
            |snapshot, selection| line_edge(snapshot, selection.head, false),
            cx,
        );
    }

    pub(crate) fn move_to_line_end(
        &mut self,
        _: &MoveToLineEnd,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.apply_cursor(
            false,
            |snapshot, selection| line_edge(snapshot, selection.head, true),
            cx,
        );
    }

    pub(crate) fn select_left(&mut self, _: &SelectLeft, _: &mut Window, cx: &mut Context<Self>) {
        self.apply_cursor(
            true,
            |snapshot, selection| snapshot.prev_char_boundary(selection.head),
            cx,
        );
    }

    pub(crate) fn select_right(&mut self, _: &SelectRight, _: &mut Window, cx: &mut Context<Self>) {
        self.apply_cursor(
            true,
            |snapshot, selection| snapshot.next_char_boundary(selection.head),
            cx,
        );
    }

    pub(crate) fn select_up(&mut self, _: &SelectUp, _: &mut Window, cx: &mut Context<Self>) {
        self.move_vertical(-1, true, cx);
    }

    pub(crate) fn select_down(&mut self, _: &SelectDown, _: &mut Window, cx: &mut Context<Self>) {
        self.move_vertical(1, true, cx);
    }

    pub(crate) fn select_all(&mut self, _: &SelectAll, _: &mut Window, cx: &mut Context<Self>) {
        let len = self.buffer.len_bytes();
        self.clear_column_selection();
        self.buffer.set_selections(vec![Selection::new(0, len)]);
        self.marked_range = None;
        cx.notify();
    }

    // ── Selection and deletion of start/end of line/beginning/end of document (mac standard text editing/2026-09-05) ──

    pub(crate) fn select_to_line_start(
        &mut self,
        _: &SelectToLineStart,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.apply_cursor(
            true,
            |snapshot, selection| line_edge(snapshot, selection.head, false),
            cx,
        );
    }

    pub(crate) fn select_to_line_end(
        &mut self,
        _: &SelectToLineEnd,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.apply_cursor(
            true,
            |snapshot, selection| line_edge(snapshot, selection.head, true),
            cx,
        );
    }

    pub(crate) fn select_to_start(
        &mut self,
        _: &SelectToStart,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.apply_cursor(true, |_, _| 0, cx);
    }

    pub(crate) fn select_to_end(
        &mut self,
        _: &SelectToEnd,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.apply_cursor(true, |snapshot, _| snapshot.len_bytes(), cx);
    }

    // ── Editing gestures (M10-9): Word movement/deletion, line operations, comments, indentation ──

    pub(crate) fn move_word_left(
        &mut self,
        _: &MoveWordLeft,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.apply_cursor(
            false,
            |snapshot, selection| snapshot.prev_word_boundary(selection.head),
            cx,
        );
    }

    pub(crate) fn move_word_right(
        &mut self,
        _: &MoveWordRight,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.apply_cursor(
            false,
            |snapshot, selection| snapshot.next_word_boundary(selection.head),
            cx,
        );
    }

    pub(crate) fn select_word_left(
        &mut self,
        _: &SelectWordLeft,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.apply_cursor(
            true,
            |snapshot, selection| snapshot.prev_word_boundary(selection.head),
            cx,
        );
    }

    pub(crate) fn select_word_right(
        &mut self,
        _: &SelectWordRight,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.apply_cursor(
            true,
            |snapshot, selection| snapshot.next_word_boundary(selection.head),
            cx,
        );
    }

    pub(crate) fn move_to_start(
        &mut self,
        _: &MoveToStart,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.apply_cursor(false, |_, _| 0, cx);
    }

    pub(crate) fn move_to_end(&mut self, _: &MoveToEnd, _: &mut Window, cx: &mut Context<Self>) {
        self.apply_cursor(false, |snapshot, _| snapshot.len_bytes(), cx);
    }

    // ── multi-cursor(M10-10) ──

    /// ⌘D. Select Word → Add Next Match. Scroll to see new selection.
    pub(crate) fn select_next(&mut self, _: &SelectNext, _: &mut Window, cx: &mut Context<Self>) {
        if self.buffer.select_next_occurrence() {
            if let Some(last) = self.buffer.selections().iter().map(|s| s.end()).max() {
                self.pending_reveal = Some(last);
            }
            self.blink_visible = true;
            cx.notify();
        }
    }

    pub(crate) fn add_cursor_above(
        &mut self,
        _: &AddCursorAbove,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.buffer.add_cursor_vertically(false) {
            self.blink_visible = true;
            cx.notify();
        }
    }

    pub(crate) fn add_cursor_below(
        &mut self,
        _: &AddCursorBelow,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.buffer.add_cursor_vertically(true) {
            self.blink_visible = true;
            cx.notify();
        }
    }

    /// Esc. Collapse multiple selections into one (does nothing if it's single = doesn't interfere with other overlay Escs).
    ///
    /// **The key is not to crush it when it is not folded**. GPUI uses propagation before calling action listener.
    /// Because it stops (`Window::dispatch_action_on_node`), `cx.propagate()` can be executed without doing anything.
    /// Esc dies here unless you say so. The default keymap is `escape` in `Editor` context.
    /// Assigned to `editor::Cancel` = When the input field has focus, the parent's Esc
    /// (Agent panel turn interruption, etc.) could not be reached (2026-09-11).
    pub(crate) fn cancel(&mut self, _: &Cancel, _: &mut Window, cx: &mut Context<Self>) {
        // A rectangular box dissolves first (into plain multi-cursor, then collapsed), then a
        // live snippet session, then multi-cursor collapse.
        if self.column_selection.take().is_some() {
            self.buffer.collapse_to_primary();
            self.blink_visible = true;
            cx.notify();
            return;
        }
        if self.end_snippet() {
            self.blink_visible = true;
            cx.notify();
            return;
        }
        if self.buffer.collapse_to_primary() {
            self.blink_visible = true;
            cx.notify();
            return;
        }
        cx.propagate();
    }
}

/// Vertical movement (row ± delta, columns are left unchanged; if it goes beyond the end of the line, it is clipped to the end of the line).
pub(crate) fn vertical(snapshot: &BufferSnapshot, head: usize, delta: isize) -> usize {
    let point = snapshot.byte_to_point(head);
    let target_row = (point.row as isize + delta).max(0) as usize;
    let target_row = target_row.min(snapshot.line_count().saturating_sub(1));
    snapshot.point_to_byte(BufferPoint::new(target_row, point.column))
}

/// Byte offset of start of line / end of line.
pub(crate) fn line_edge(snapshot: &BufferSnapshot, head: usize, end: bool) -> usize {
    let row = snapshot.byte_to_point(head).row;
    let column = if end { usize::MAX } else { 0 };
    snapshot.point_to_byte(BufferPoint::new(row, column))
}

/// The row covered by the selection (row/column starts at 0, `start <= end`) (starts at 1, inclusive). Multiple line selection
/// If it ends at the beginning of the next line, do not include that line.
pub(crate) fn selection_line_span(start: (usize, usize), end: (usize, usize)) -> (usize, usize) {
    let last = if end.0 > start.0 && end.1 == 0 {
        end.0 - 1
    } else {
        end.0
    };
    (start.0 + 1, last + 1)
}
