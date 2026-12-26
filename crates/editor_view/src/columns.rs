//! Rectangular (column) selection: box selection by keyboard and Alt+drag.
//!
//! The state is two corner points in (row, character column); the box materializes as one
//! [`Selection`] per row, top to bottom, clipped to each line's length (a shorter row keeps
//! a caret at its end). Because the box lives in ordinary buffer selections, rendering,
//! hit testing and plain typing work unchanged; copy/cut/paste treat it as a block below.
//! Normal movement, clicks, slash commands, completion and every edit drop the box and fall
//! back to plain selections.

use super::*;

/// One corner of the box: row and **character** column within the row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ColumnPoint {
    pub(crate) row: usize,
    pub(crate) column: usize,
}

/// An active box selection: `anchor` is where it started, `head` the moving corner.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ColumnSelection {
    pub(crate) anchor: ColumnPoint,
    pub(crate) head: ColumnPoint,
}

impl ColumnSelection {
    fn rows(&self) -> (usize, usize) {
        (
            self.anchor.row.min(self.head.row),
            self.anchor.row.max(self.head.row),
        )
    }

    fn columns(&self) -> (usize, usize) {
        (
            self.anchor.column.min(self.head.column),
            self.anchor.column.max(self.head.column),
        )
    }
}

/// Character column of the byte offset within its row.
pub(crate) fn column_point(snapshot: &BufferSnapshot, offset: usize) -> ColumnPoint {
    let point = snapshot.byte_to_point(offset);
    let line = snapshot.line_text(point.row);
    let column = line
        .get(..point.column.min(line.len()))
        .map(|prefix| prefix.chars().count())
        .unwrap_or(0);
    ColumnPoint {
        row: point.row,
        column,
    }
}

/// Byte offset of character `column` in `line` (clamped to the line end).
fn column_to_byte(line: &str, column: usize) -> usize {
    line.char_indices()
        .nth(column)
        .map(|(byte, _)| byte)
        .unwrap_or(line.len())
}

impl EditorView {
    pub(crate) fn column_selection(&self) -> Option<ColumnSelection> {
        self.column_selection
    }

    pub(crate) fn clear_column_selection(&mut self) {
        self.column_selection = None;
    }

    /// The box as ordinary per-row selections (top to bottom, columns clipped per line).
    pub(crate) fn column_selections(&self, selection: &ColumnSelection) -> Vec<Selection> {
        let snapshot = self.buffer.snapshot();
        let (top, bottom) = selection.rows();
        let (left, right) = selection.columns();
        (top..=bottom)
            .map(|row| {
                let line = snapshot.line_text(row);
                let start = column_to_byte(&line, left);
                let end = column_to_byte(&line, right);
                let line_start = snapshot.point_to_byte(BufferPoint::new(row, 0));
                Selection::new(line_start + start, line_start + end)
            })
            .collect()
    }

    /// One Alt+drag move: the head corner follows the pointer, the box materializes.
    pub(crate) fn extend_column_box(
        &mut self,
        anchor: ColumnPoint,
        offset: usize,
        cx: &mut Context<Self>,
    ) {
        let snapshot = self.buffer.snapshot();
        let head = column_point(&snapshot, offset);
        let selection = ColumnSelection { anchor, head };
        let selections = self.column_selections(&selection);
        self.column_selection = Some(selection);
        self.buffer.set_selections(selections);
        self.marked_range = None;
        self.blink_visible = true;
        cx.notify();
    }

    /// Column keyboard movement (`Ctrl+Shift+Up/Down`, `Ctrl+Alt+Shift+Left/Right`). The first
    /// press anchors the box at the primary caret; further presses move the head corner.
    pub(crate) fn select_column(
        &mut self,
        row_delta: isize,
        column_delta: isize,
        cx: &mut Context<Self>,
    ) {
        let snapshot = self.buffer.snapshot();
        let anchor = self
            .column_selection
            .map(|selection| selection.anchor)
            .unwrap_or_else(|| column_point(&snapshot, self.primary().head));
        let mut head = self
            .column_selection
            .map(|selection| selection.head)
            .unwrap_or(anchor);
        head.row = (head.row as isize + row_delta).max(0) as usize;
        head.row = head.row.min(snapshot.line_count().saturating_sub(1));
        head.column = (head.column as isize + column_delta).max(0) as usize;
        let selection = ColumnSelection { anchor, head };
        let selections = self.column_selections(&selection);
        self.column_selection = Some(selection);
        self.buffer.set_selections(selections);
        self.marked_range = None;
        self.blink_visible = true;
        self.pending_caret_reveal = true;
        cx.notify();
    }

    /// The per-row text of the box joined with `\n` (box copy/cut). `None` without a box.
    pub(crate) fn column_copy_text(&self) -> Option<String> {
        let selection = self.column_selection?;
        Some(
            self.column_selections(&selection)
                .iter()
                .map(|selection| self.buffer.text_range(selection.range()))
                .collect::<Vec<_>>()
                .join("\n"),
        )
    }

    /// Paste into the box: clipboard lines distribute across the rows top to bottom, cycling
    /// when there are fewer lines than rows. One undo step; carets stay after each insertion.
    /// False without a box (the caller pastes normally).
    pub(crate) fn paste_column(&mut self, text: &str, cx: &mut Context<Self>) -> bool {
        let Some(selection) = self.column_selection else {
            return false;
        };
        let lines: Vec<&str> = text.split('\n').collect();
        if lines.is_empty() {
            return false;
        }
        let selections = self.column_selections(&selection);
        let edits: Vec<(Range<usize>, String, usize)> = selections
            .iter()
            .enumerate()
            .map(|(index, selection)| {
                let piece = lines[index % lines.len()];
                (selection.range(), piece.to_string(), piece.len())
            })
            .collect();
        self.buffer.edit_batch_with_carets(&edits);
        self.clear_column_selection();
        self.after_edit(cx);
        true
    }

    // ── Actions ──

    pub(crate) fn select_column_up(
        &mut self,
        _: &SelectColumnUp,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.select_column(-1, 0, cx);
    }

    pub(crate) fn select_column_down(
        &mut self,
        _: &SelectColumnDown,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.select_column(1, 0, cx);
    }

    pub(crate) fn select_column_left(
        &mut self,
        _: &SelectColumnLeft,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.select_column(0, -1, cx);
    }

    pub(crate) fn select_column_right(
        &mut self,
        _: &SelectColumnRight,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.select_column(0, 1, cx);
    }
}
