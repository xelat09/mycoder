use super::*;
use crate::cursor::vertical;

impl EditorView {
    /// **display line** at offset (when wrap is enabled). If the map is old (just before the prepaint), fall back to logical lines.
    pub(crate) fn display_row_for_offset(&self, snapshot: &BufferSnapshot, offset: usize) -> usize {
        let point = snapshot.byte_to_point(offset);
        if self.wrap_map.key.0 == snapshot.version() {
            self.wrap_map.logical_to_display(point.row, point.column)
        } else {
            point.row
        }
    }

    /// Total number of displayed lines (or logical lines if the map is old).
    pub(crate) fn total_display_rows(&self, snapshot: &BufferSnapshot) -> usize {
        if self.wrap_map.key.0 == snapshot.version() {
            self.wrap_map.total_display_rows()
        } else {
            snapshot.line_count()
        }
    }

    /// Vertical movement destination byte for each displayed line (intraline movement during wrap). If the map is old, move the logical line.
    pub(crate) fn vertical_display_target(
        &self,
        snapshot: &BufferSnapshot,
        head: usize,
        delta: isize,
    ) -> usize {
        if self.wrap_map.key.0 != snapshot.version() {
            return vertical(snapshot, head, delta);
        }
        let point = snapshot.byte_to_point(head);
        let display = self.wrap_map.logical_to_display(point.row, point.column);
        let total = self.wrap_map.total_display_rows();
        let target = (display as isize + delta).clamp(0, total.saturating_sub(1) as isize) as usize;
        if target == display {
            return head;
        }
        let (line, segment) = self.wrap_map.display_to_logical(target);
        let line_len = snapshot.line_len_bytes(line);
        let target_range = self.wrap_map.segment_range(line, segment, line_len);
        // Maintain relative bytes within the current segment (mono-width approximation/end-of-line clipping).
        let current_range = {
            let (c_line, c_segment) = self.wrap_map.display_to_logical(display);
            self.wrap_map
                .segment_range(c_line, c_segment, snapshot.line_len_bytes(c_line))
        };
        let relative = point.column.saturating_sub(current_range.start);
        let column = (target_range.start + relative).min(target_range.end);
        snapshot.clip_offset(snapshot.point_to_byte(BufferPoint::new(line, column)))
    }

    /// After replacing the entire buffer, make sure to recreate the wrapping table in the next prepaint.
    /// The version of the new buffer starts from 0, so the previous buffer also has version 0 (no keys were pressed).
    /// composer/replacement), the table keys match and the old table remains, **only the first row appears**.
    /// Folds are line numbers too, so they are dropped with the old text.
    pub(crate) fn invalidate_wrap_map(&mut self) {
        self.folds.clear();
        self.fold_ranges_version = u64::MAX;
        let lines = self.buffer.snapshot().line_count();
        self.wrap_map = WrapMap::identity(lines, (u64::MAX, 0, false));
    }
}

// ── free function ──

/// Row range to display (virtualization). Returns only the lines visible from scroll_top and viewport.
pub(crate) fn visible_rows(
    scroll_top: f32,
    viewport_height: f32,
    line_height: f32,
    line_count: usize,
) -> Range<usize> {
    if line_height <= 0.0 {
        return 0..line_count;
    }
    let first = (scroll_top / line_height).floor().max(0.0) as usize;
    let last = ((scroll_top + viewport_height) / line_height).ceil() as usize;
    first.min(line_count)..last.min(line_count)
}

/// Extract the subsequence that overlaps `start..=end` from `ranges` (start ascending order, non-overlapping) using binary search.
/// Used for line-by-line search highlighting (only visible lines are viewed even if there are many matches).
pub(crate) fn ranges_overlapping_line(
    ranges: &[Range<usize>],
    start: usize,
    end: usize,
) -> &[Range<usize>] {
    let first = ranges.partition_point(|range| range.end < start);
    let mut last = first;
    while last < ranges.len() && ranges[last].start <= end {
        last += 1;
    }
    &ranges[first..last]
}

// ── soft wrap (M10-12): Logical line → display line map. Design: docs/JOURNAL.md 2026-07-16 ──

/// 1 **Segment start byte column** (must start with 0) when logical line is wrapped with cell width `columns`.
/// Monospace assumption: ASCII=1 cell, East Asia full-width=2 cell (unicode-width). Cut with priority given to word boundaries (immediately after spaces),
/// If a word exceeds the width, cut at the character. columns==0 is treated as no wrapping.
pub(crate) fn compute_wrap_segments(line: &str, columns: usize) -> Vec<usize> {
    use unicode_width::UnicodeWidthChar as _;
    if columns == 0 {
        return vec![0];
    }
    // Cumulative number of cells from the beginning of the line (byte position → cell). Since they are of equal width, the position is determined by the sum of the character widths.
    let mut cell_at = vec![0f32; line.len() + 1];
    let mut cells = 0f32;
    for (byte, character) in line.char_indices() {
        cells += character.width().unwrap_or(1).max(1) as f32;
        cell_at[byte + character.len_utf8()] = cells;
    }
    compute_wrap_segments_by_width(line, columns as f32, |byte| cell_at[byte])
}

/// Width-based version of [`compute_wrap_segments`]. `position_at(byte)` is the width from the beginning of the line to `byte`
/// (Called only at character boundaries, units are the same as `max_width`). composer (proportional Sans) is
/// Pass the actual x of the shaped row and wrap at pixels. The folding method is the same: word boundaries (immediately after blanks) are given priority.
/// If one word exceeds the width, cut at the character. Put at least one character in one segment.
pub(crate) fn compute_wrap_segments_by_width(
    line: &str,
    max_width: f32,
    position_at: impl Fn(usize) -> f32,
) -> Vec<usize> {
    let mut starts = vec![0usize];
    if max_width <= 0.0 {
        return starts;
    }
    let mut last_break: Option<usize> = None; // Latest wrapping candidate (byte immediately after blank)
    let mut segment_start = 0usize;
    for (byte, character) in line.char_indices() {
        let end = byte + character.len_utf8();
        if position_at(end) - position_at(segment_start) > max_width && byte > segment_start {
            // Fold at the word boundary if there is one, otherwise at the current position (character boundary).
            let break_at = match last_break {
                Some(candidate) if candidate > segment_start => candidate,
                _ => byte,
            };
            starts.push(break_at);
            segment_start = break_at;
            last_break = None;
        }
        if character == ' ' || character == '\t' {
            last_break = Some(end);
        }
    }
    starts
}

/// Logical line ↔ display line map. Recreate (prepaint) if (buffer version, columns, valid) changes.
/// Folding is layered on top: [`Self::refold`] hides the lines of collapsed [`FoldState`] ranges
/// without recomputing the wrap segments.
pub(crate) struct WrapMap {
    /// Segment start byte column for each logical row. `[0]` when short lines.
    segments: Vec<Vec<usize>>,
    /// Logical lines that still have display rows (lines hidden by folding are skipped).
    lines: Vec<usize>,
    /// First displayed line (cumulative) of `lines[i]`. len = lines.len() + 1, end = total number of displayed lines.
    prefix_rows: Vec<usize>,
    /// Computed this map (buffer version, wrapping width, enabled). The unit of folding width is equal width = number of digits.
    /// composer=px (the same EditorView will never go back and forth between both, so the key is shared).
    pub(crate) key: (u64, usize, bool),
    /// [`FoldState::generation`] this visibility was computed from.
    pub(crate) fold_gen: u64,
}

impl WrapMap {
    pub(crate) fn identity(line_count: usize, key: (u64, usize, bool)) -> WrapMap {
        let mut map = WrapMap {
            segments: vec![vec![0]; line_count],
            lines: Vec::new(),
            prefix_rows: Vec::new(),
            key,
            fold_gen: 0,
        };
        map.refold(&editor_core::fold::FoldState::new());
        map
    }

    /// `segments_for(linetext)` returns the segment start byte column for that line (monospace = number of digits / composer = pixels).
    /// Segments are computed for every line; folding then decides which lines are visible, so unfolding never
    /// needs a reshape.
    pub(crate) fn build(
        snapshot: &BufferSnapshot,
        key: (u64, usize, bool),
        folds: &editor_core::fold::FoldState,
        mut segments_for: impl FnMut(&str) -> Vec<usize>,
    ) -> WrapMap {
        let line_count = snapshot.line_count();
        let mut segments = Vec::with_capacity(line_count);
        for row in 0..line_count {
            segments.push(segments_for(&snapshot.line_text(row)));
        }
        let mut map = WrapMap {
            segments,
            lines: Vec::new(),
            prefix_rows: Vec::new(),
            key,
            fold_gen: 0,
        };
        map.refold(folds);
        map
    }

    /// Recompute the visible rows for `folds` (the wrap segments do not depend on folding).
    pub(crate) fn refold(&mut self, folds: &editor_core::fold::FoldState) {
        self.lines.clear();
        self.prefix_rows.clear();
        let mut total = 0usize;
        for line in folds.visible_lines(self.segments.len()) {
            self.lines.push(line);
            self.prefix_rows.push(total);
            total += self.segments[line].len().max(1);
        }
        self.prefix_rows.push(total);
        self.fold_gen = folds.generation();
    }

    pub(crate) fn total_display_rows(&self) -> usize {
        self.prefix_rows.last().copied().unwrap_or(0).max(1)
    }

    /// Display line → (logical line, segment number).
    pub(crate) fn display_to_logical(&self, display_row: usize) -> (usize, usize) {
        let index = self
            .prefix_rows
            .partition_point(|&first| first <= display_row)
            .saturating_sub(1);
        let line = self.lines.get(index).copied().unwrap_or(0);
        let segment = display_row.saturating_sub(self.prefix_rows.get(index).copied().unwrap_or(0));
        (
            line,
            segment.min(
                self.segments
                    .get(line)
                    .map_or(0, |s| s.len())
                    .saturating_sub(1),
            ),
        )
    }

    /// (logical row, in-row byte column) → display row. A line hidden by a fold maps to the first
    /// display row of its fold header (the caret is never drawn inside a folded region).
    pub(crate) fn logical_to_display(&self, line: usize, column: usize) -> usize {
        let line = line.min(self.segments.len().saturating_sub(1));
        let index = self
            .lines
            .partition_point(|&visible| visible <= line)
            .saturating_sub(1);
        let (Some(&visible), Some(&prefix)) = (self.lines.get(index), self.prefix_rows.get(index))
        else {
            return 0;
        };
        if visible != line {
            return prefix;
        }
        let starts = &self.segments[line];
        let segment = starts
            .partition_point(|&start| start <= column)
            .saturating_sub(1);
        prefix + segment
    }

    /// Segment byte range of display line (inline relative). end is clipped by the line byte length (passed by the caller).
    pub(crate) fn segment_range(
        &self,
        line: usize,
        segment: usize,
        line_len: usize,
    ) -> Range<usize> {
        let starts = &self.segments[line.min(self.segments.len().saturating_sub(1))];
        let start = starts.get(segment).copied().unwrap_or(0);
        let end = starts.get(segment + 1).copied().unwrap_or(line_len);
        start..end.max(start)
    }
}
