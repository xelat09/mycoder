//! editor_core — the core of text editing (GPUI-independent, pure logic).
//! The rule of ARCHITECTURE §1/§3: this crate **knows nothing about GPUI**. It is pure data plus
//! logic, the fastest layer for unit tests. The rendering side (editor_view) reads only
//! [`BufferSnapshot`].
//!
//! All positions are **UTF-8 byte offsets**. [`Selection`] uses byte offsets, and edits and
//! snapshots always clip to char boundaries (1:1 with ropey 2.0's byte-index APIs). undo/redo is
//! per [`Transaction`]. Position-tracking anchors are a simple offset-based version in M2 (turned
//! into anchors when multibuffer arrives).
// Clippy baseline: should_implement_trait: these `from_str` helpers intentionally return `Option`, not `FromStr::Result`; single_range_in_vec_init: the edit APIs take a slice of ranges, so one-element slices are the intended shape.
#![allow(clippy::should_implement_trait, clippy::single_range_in_vec_init)]
pub mod fold;
pub mod snippet;

use anyhow::{Context as _, Result};
use host::{FileRevision, Host, LocalHost, WriteCondition};
use ropey::{LineType, Rope};
use std::io;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// How lines are counted. Since this is a code editor, only LF (and CRLF) count as newlines (a bare
/// CR is not a newline).
const LINE_TYPE: LineType = LineType::LF;

/// A selection (byte offsets). `anchor == head` is a caret.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Selection {
    pub anchor: usize,
    pub head: usize,
}

impl Selection {
    pub fn cursor(offset: usize) -> Self {
        Self {
            anchor: offset,
            head: offset,
        }
    }

    pub fn new(anchor: usize, head: usize) -> Self {
        Self { anchor, head }
    }

    pub fn start(&self) -> usize {
        self.anchor.min(self.head)
    }

    pub fn end(&self) -> usize {
        self.anchor.max(self.head)
    }

    pub fn is_empty(&self) -> bool {
        self.anchor == self.head
    }

    pub fn range(&self) -> Range<usize> {
        self.start()..self.end()
    }
}

/// Row and column (the column is a byte offset within the row, excluding the newline). Coordinates
/// for rendering and cursor math.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Point {
    pub row: usize,
    pub column: usize,
}

impl Point {
    pub fn new(row: usize, column: usize) -> Self {
        Self { row, column }
    }
}

/// A transaction identifier (monotonically increasing).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct TransactionId(u64);

/// One replacement. `start` is a byte offset in the **pre-change buffer**. Undo uses `old`, redo
/// uses `new`.
#[derive(Clone, Debug)]
struct Edit {
    start: usize,
    old: String,
    new: String,
}

/// One edit operation (groups the Edits for multiple cursors). The unit of undo/redo.
#[derive(Clone, Debug)]
struct Transaction {
    id: TransactionId,
    edits: Vec<Edit>, // ascending start, non-overlapping (pre-change coordinates)
    before: Vec<Selection>,
    after: Vec<Selection>,
}

#[derive(Default)]
struct History {
    undo: Vec<Transaction>,
    redo: Vec<Transaction>,
    next_id: u64,
}

impl History {
    fn allocate_id(&mut self) -> TransactionId {
        let id = TransactionId(self.next_id);
        self.next_id += 1;
        id
    }
}

/// The text buffer being edited. Holds the rope itself, the selection, and undo history.
pub struct Buffer {
    rope: Rope,
    selections: Vec<Selection>,
    history: History,
    version: u64,
    host: Arc<dyn Host>,
    file: Option<PathBuf>,
    file_revision: Option<FileRevision>,
    dirty: bool,
    /// (start, old, new) list of the most recent edit (**pre-change coordinates**, ascending start).
    /// Read by incremental parsing / didChange diffing (M11-8). `None` after undo/redo/reload
    /// (consumers fall back to a full update).
    last_change: Option<Vec<(usize, String, String)>>,
    /// Read-only (diff tabs etc., M11-9). While true, all editing operations are no-ops.
    read_only: bool,
}

impl Default for Buffer {
    fn default() -> Self {
        Self::new()
    }
}

impl Buffer {
    /// An empty, untitled buffer.
    pub fn new() -> Buffer {
        Buffer {
            rope: Rope::new(),
            selections: vec![Selection::cursor(0)],
            history: History::default(),
            version: 0,
            host: LocalHost::shared(),
            file: None,
            file_revision: None,
            dirty: false,
            last_change: None,
            read_only: false,
        }
    }

    /// Create an untitled buffer from a string (mainly for tests).
    pub fn from_str(text: &str) -> Buffer {
        Buffer {
            rope: Rope::from_str(text),
            ..Buffer::new()
        }
    }

    /// Load and open a file.
    pub fn from_file(path: impl AsRef<Path>) -> Result<Buffer> {
        Self::from_host(LocalHost::shared(), path)
    }

    /// Load and open a file through a Host that works for both local and remote.
    /// **Do not call directly from the UI thread** (remote may block for 30s, ARCHITECTURE §9).
    /// The UI path uses `host.read_file` in the background followed by [`Buffer::from_content`].
    pub fn from_host(host: Arc<dyn Host>, path: impl AsRef<Path>) -> Result<Buffer> {
        let path = path.as_ref();
        let content = host
            .read_file(path)
            .with_context(|| format!("could not open file: {}", path.display()))?;
        Self::from_content(host, path, content)
    }

    /// Create a buffer from already-loaded content (the caller does the actual load on a background
    /// thread).
    pub fn from_content(
        host: Arc<dyn Host>,
        path: impl AsRef<Path>,
        content: host::FileContent,
    ) -> Result<Buffer> {
        let path = path.as_ref();
        let rope = Rope::from_reader(io::Cursor::new(&content.bytes))
            .with_context(|| format!("could not read file: {}", path.display()))?;
        Ok(Buffer {
            rope,
            host,
            file: Some(path.to_path_buf()),
            file_revision: Some(content.revision),
            ..Buffer::new()
        })
    }

    // ── Editing ──

    /// Replace multiple ranges with the same text (like typing with multiple cursors). Grouped into
    /// one transaction.
    pub fn edit(&mut self, ranges: &[Range<usize>], text: &str) -> TransactionId {
        if self.read_only {
            return self.history.allocate_id();
        }
        let normalized = self.normalize_ranges(ranges);
        let edits: Vec<Edit> = normalized
            .iter()
            .map(|range| Edit {
                start: range.start,
                old: self.rope.slice(range.clone()).to_string(),
                new: text.to_string(),
            })
            .collect();
        self.commit(edits, None)
    }

    /// Shared tail of the edit APIs: apply `edits` (ascending, non-overlapping, pre-change
    /// coordinates) to the rope and record one transaction. `after = None` leaves a caret at the
    /// end of every replacement.
    fn commit(&mut self, edits: Vec<Edit>, after: Option<Vec<Selection>>) -> TransactionId {
        if edits.is_empty() {
            return self.history.allocate_id();
        }
        let before = self.selections.clone();
        let cursors = Self::apply_forward(&mut self.rope, &edits);
        let after = after.unwrap_or_else(|| cursors.into_iter().map(Selection::cursor).collect());

        let id = self.history.allocate_id();
        self.last_change = Some(
            edits
                .iter()
                .map(|edit| (edit.start, edit.old.clone(), edit.new.clone()))
                .collect(),
        );
        self.history.undo.push(Transaction {
            id,
            edits,
            before,
            after: after.clone(),
        });
        self.history.redo.clear();
        self.selections = after;
        self.version += 1;
        self.dirty = true;
        id
    }

    /// Batch replace each range with **different text** (applying LSP format/rename TextEdits).
    /// One transaction = one undo. Ranges are normalized (clip to char boundaries, sort ascending,
    /// discard overlaps keeping the first).
    pub fn edit_batch(&mut self, edits: &[(Range<usize>, String)]) -> TransactionId {
        if self.read_only {
            return self.history.allocate_id();
        }
        // Normalize: clip → ascending start → overlaps keep the first.
        let len = self.rope.len();
        let mut normalized: Vec<(Range<usize>, &str)> = edits
            .iter()
            .map(|(range, text)| {
                let start = self.rope.floor_char_boundary(range.start.min(len));
                let end = self.rope.ceil_char_boundary(range.end.min(len));
                (start.min(end)..start.max(end), text.as_str())
            })
            .collect();
        normalized.sort_by_key(|(range, _)| range.start);
        let mut applied: Vec<Edit> = Vec::with_capacity(normalized.len());
        let mut last_end = 0usize;
        for (range, text) in normalized {
            if !applied.is_empty() && range.start < last_end {
                continue; // drop overlaps (LSP guarantees non-overlap, but be defensive)
            }
            last_end = range.end;
            applied.push(Edit {
                start: range.start,
                old: self.rope.slice(range.clone()).to_string(),
                new: text.to_string(),
            });
        }
        self.commit(applied, None)
    }

    /// Replace every non-empty selection with `f(selected)` (⌘. local transforms: To UPPERCASE /
    /// To lowercase). One transaction = one undo, and every replacement stays selected so
    /// transforms chain. Selections that `f` leaves unchanged keep their (remapped) selection
    /// but record no edit. Returns false when nothing changed (no transaction, not dirty).
    /// Empty selections (carets) are ignored.
    pub fn transform_selections(&mut self, f: impl Fn(&str) -> String) -> bool {
        if self.read_only {
            return false;
        }
        // Same normalization as `edit_batch`: clip → ascending → overlaps keep the first.
        let len = self.rope.len();
        let mut ranges: Vec<Range<usize>> = self
            .selections
            .iter()
            .filter(|selection| !selection.is_empty())
            .map(|selection| selection.range())
            .map(|range| {
                let start = self.rope.floor_char_boundary(range.start.min(len));
                let end = self.rope.ceil_char_boundary(range.end.min(len));
                start.min(end)..start.max(end)
            })
            .collect();
        ranges.sort_by_key(|range| range.start);
        let mut applied: Vec<Edit> = Vec::with_capacity(ranges.len());
        // Post-change selections: start/end of each replacement, ordered by position.
        let mut after: Vec<Selection> = Vec::with_capacity(ranges.len());
        // Cumulative length change of the edits before the current one (byte offsets).
        let mut delta: isize = 0;
        let mut considered = 0usize;
        let mut last_end = 0usize;
        for range in ranges {
            if considered > 0 && range.start < last_end {
                continue; // drop overlaps (defensive; selections are normally disjoint)
            }
            considered += 1;
            last_end = range.end;
            let old = self.rope.slice(range.clone()).to_string();
            let new = f(&old);
            let start = (range.start as isize + delta) as usize;
            if old == new {
                after.push(Selection::new(start, start + old.len()));
                continue;
            }
            after.push(Selection::new(start, start + new.len()));
            delta += new.len() as isize - old.len() as isize;
            applied.push(Edit {
                start: range.start,
                old,
                new,
            });
        }
        if applied.is_empty() {
            return false;
        }
        self.commit(applied, Some(after));
        true
    }

    /// Sort every line of the buffer (⌘. "Sort Lines (Whole File)", A→Z / Z→A). Strict byte
    /// order; terminators are preserved by position (see [`sort_text_lines`]). One transaction =
    /// one undo. The caller re-clamps the selection (rows moved). Returns false when already
    /// sorted (no transaction, not dirty).
    pub fn sort_lines(&mut self, descending: bool) -> bool {
        if self.read_only {
            return false;
        }
        let old = self.rope.to_string();
        let new = sort_text_lines(&old, descending);
        if new == old {
            return false;
        }
        self.commit(vec![Edit { start: 0, old, new }], None);
        true
    }

    /// ⌘. LINES utilities (dedupe / reverse / trim / remove blanks / number) over the whole
    /// lines spanned by `range` (the caller expands a selection to line boundaries; the whole
    /// buffer is `0..len`). See [`map_text_lines`] for the semantics. One transaction = one
    /// undo. Returns false when nothing changed (no transaction, not dirty).
    pub fn transform_line_range(&mut self, range: Range<usize>, utility: LineUtility) -> bool {
        if self.read_only {
            return false;
        }
        let len = self.rope.len();
        let start = self.rope.floor_char_boundary(range.start.min(len));
        let end = self.rope.ceil_char_boundary(range.end.min(len));
        let (start, end) = (start.min(end), start.max(end));
        // Expand to whole lines: a partial first/last line is edited as a whole (trimming a
        // caret line's trailing whitespace or numbering a half-selected line is expected).
        let snapshot = self.snapshot();
        let first_row = snapshot.byte_to_point(start).row;
        let last_row = snapshot.byte_to_point(end).row;
        let start = snapshot.point_to_byte(Point::new(first_row, 0));
        let end = snapshot.point_to_byte(Point::new(last_row, usize::MAX));
        let old = self.rope.slice(start..end).to_string();
        let new = map_text_lines(&old, utility);
        if new == old {
            return false;
        }
        self.commit(vec![Edit { start, old, new }], None);
        true
    }

    /// Replace the current selection with text (i.e. insert / overwrite).
    pub fn insert(&mut self, text: &str) -> TransactionId {
        let ranges: Vec<Range<usize>> = self.selections.iter().map(Selection::range).collect();
        self.edit(&ranges, text)
    }

    /// Backspace: with an empty selection delete the previous char; with a range delete the range.
    pub fn delete_backward(&mut self) -> TransactionId {
        let ranges: Vec<Range<usize>> = self
            .selections
            .iter()
            .map(|selection| {
                if selection.is_empty() {
                    let head = selection.head;
                    let start = if head == 0 {
                        0
                    } else {
                        self.rope.floor_char_boundary(head - 1)
                    };
                    start..head
                } else {
                    selection.range()
                }
            })
            .collect();
        self.edit(&ranges, "")
    }

    /// Delete: with an empty selection delete the next char; with a range delete the range.
    pub fn delete_forward(&mut self) -> TransactionId {
        let len = self.rope.len();
        let ranges: Vec<Range<usize>> = self
            .selections
            .iter()
            .map(|selection| {
                if selection.is_empty() {
                    let head = selection.head;
                    let end = if head >= len {
                        len
                    } else {
                        self.rope.ceil_char_boundary(head + 1)
                    };
                    head..end
                } else {
                    selection.range()
                }
            })
            .collect();
        self.edit(&ranges, "")
    }

    /// Undo the most recent transaction.
    pub fn undo(&mut self) -> Option<TransactionId> {
        if self.read_only {
            return None;
        }
        self.last_change = None; // incremental consumers fall back to a full update
        let transaction = self.history.undo.pop()?;
        Self::apply_reverse(&mut self.rope, &transaction.edits);
        self.selections = transaction.before.clone();
        self.version += 1;
        self.dirty = true;
        let id = transaction.id;
        self.history.redo.push(transaction);
        Some(id)
    }

    /// Redo a transaction that was undone.
    pub fn redo(&mut self) -> Option<TransactionId> {
        if self.read_only {
            return None;
        }
        self.last_change = None;
        let transaction = self.history.redo.pop()?;
        Self::apply_forward(&mut self.rope, &transaction.edits);
        self.selections = transaction.after.clone();
        self.version += 1;
        self.dirty = true;
        let id = transaction.id;
        self.history.undo.push(transaction);
        Some(id)
    }

    // ── Editing gestures (M10-9: word delete, line ops, comments, indentation) ──

    /// ⌥⌫ delete word (delete back to the previous word boundary for each caret).
    pub fn delete_word_backward(&mut self) -> TransactionId {
        let snapshot = self.snapshot();
        let ranges: Vec<Range<usize>> = self
            .selections
            .iter()
            .map(|selection| {
                if selection.is_empty() {
                    snapshot.prev_word_boundary(selection.head)..selection.head
                } else {
                    selection.range()
                }
            })
            .collect();
        self.edit(&ranges, "")
    }

    /// ⌥Delete: with an empty selection delete from the caret to the next word boundary; with a
    /// range delete the range.
    pub fn delete_word_forward(&mut self) -> TransactionId {
        let snapshot = self.snapshot();
        let ranges: Vec<Range<usize>> = self
            .selections
            .iter()
            .map(|selection| {
                if selection.is_empty() {
                    selection.head..snapshot.next_word_boundary(selection.head)
                } else {
                    selection.range()
                }
            })
            .collect();
        self.edit(&ranges, "")
    }

    /// ⌘⌫: with an empty selection delete from line start to the caret. If already at line start,
    /// delete the preceding newline (like Backspace: join lines). With a range delete the range.
    pub fn delete_to_line_start(&mut self) -> TransactionId {
        let snapshot = self.snapshot();
        let ranges: Vec<Range<usize>> = self
            .selections
            .iter()
            .map(|selection| {
                if selection.is_empty() {
                    let head = selection.head;
                    let row = snapshot.byte_to_point(head).row;
                    let line_start = snapshot.point_to_byte(Point::new(row, 0));
                    if line_start < head {
                        line_start..head
                    } else {
                        snapshot.prev_char_boundary(head)..head
                    }
                } else {
                    selection.range()
                }
            })
            .collect();
        self.edit(&ranges, "")
    }

    /// ⌃K: with an empty selection delete from the caret to end of line. If already at end of line,
    /// delete the following newline (like emacs kill-line: join lines). With a range delete the range.
    pub fn delete_to_line_end(&mut self) -> TransactionId {
        let snapshot = self.snapshot();
        let ranges: Vec<Range<usize>> = self
            .selections
            .iter()
            .map(|selection| {
                if selection.is_empty() {
                    let head = selection.head;
                    let row = snapshot.byte_to_point(head).row;
                    let line_end = snapshot.point_to_byte(Point::new(row, usize::MAX));
                    if head < line_end {
                        head..line_end
                    } else {
                        head..snapshot.next_char_boundary(head)
                    }
                } else {
                    selection.range()
                }
            })
            .collect();
        self.edit(&ranges, "")
    }

    /// Return the primary selection's row range as `(first_row, last_row)`.
    fn primary_rows(&self) -> (usize, usize) {
        let snapshot = self.snapshot();
        let primary = self
            .selections
            .first()
            .copied()
            .unwrap_or(Selection::cursor(0));
        let first = snapshot.byte_to_point(primary.start()).row;
        // If the range ends exactly at a line start, don't include that line (same as VSCode).
        let end_point = snapshot.byte_to_point(primary.end());
        let last = if !primary.is_empty() && end_point.column == 0 && end_point.row > first {
            end_point.row - 1
        } else {
            end_point.row
        };
        (first, last)
    }

    /// ⌥↑↓ move lines (swap the primary selection's row range with the row above/below). No-op at
    /// the boundary.
    pub fn move_lines(&mut self, down: bool) -> Option<TransactionId> {
        let snapshot = self.snapshot();
        let (first, last) = self.primary_rows();
        let span = snapshot.line_span_bytes(first, last);
        let mut span_text = self.rope.slice(span.clone()).to_string();
        if down {
            if last + 1 >= snapshot.line_count() {
                return None;
            }
            let next = snapshot.line_span_bytes(last + 1, last + 1);
            let mut next_text = self.rope.slice(next.clone()).to_string();
            // When the last line (no trailing newline) is involved, rearrange the newlines to keep
            // things tidy.
            if !next_text.ends_with('\n') {
                next_text.push('\n');
                if span_text.ends_with('\n') {
                    span_text.pop();
                }
            }
            let selections = self.selections.clone();
            let delta = next_text.len();
            let id = self.edit(&[span.start..next.end], &format!("{next_text}{span_text}"));
            // Via set_selections = clamp to length and char boundaries (cursors outside the moved
            // rows follow approximately).
            self.set_selections(
                selections
                    .into_iter()
                    .map(|s| Selection::new(s.anchor + delta, s.head + delta))
                    .collect(),
            );
            Some(id)
        } else {
            if first == 0 {
                return None;
            }
            let previous = snapshot.line_span_bytes(first - 1, first - 1);
            let mut previous_text = self.rope.slice(previous.clone()).to_string();
            if !span_text.ends_with('\n') {
                span_text.push('\n');
                if previous_text.ends_with('\n') {
                    previous_text.pop();
                }
            }
            let selections = self.selections.clone();
            let delta = previous_text.len().min(previous.end - previous.start) as isize;
            let id = self.edit(
                &[previous.start..span.end],
                &format!("{span_text}{previous_text}"),
            );
            self.set_selections(
                selections
                    .into_iter()
                    .map(|s| {
                        Selection::new(
                            (s.anchor as isize - delta).max(0) as usize,
                            (s.head as isize - delta).max(0) as usize,
                        )
                    })
                    .collect(),
            );
            Some(id)
        }
    }

    /// ⇧⌥↑↓ duplicate lines (insert a copy of the primary selection's row range above/below; the
    /// caret stays on the original text).
    pub fn duplicate_lines(&mut self, down: bool) -> TransactionId {
        let snapshot = self.snapshot();
        let (first, last) = self.primary_rows();
        let span = snapshot.line_span_bytes(first, last);
        let mut text = self.rope.slice(span.clone()).to_string();
        if !text.ends_with('\n') {
            text.push('\n');
        }
        let selections = self.selections.clone();
        let id = self.edit(&[span.start..span.start], &text);
        // Insertion is at the span start, so the original text moves down by text.len().
        // down (duplicate below) = return the caret to the original position (upper copy);
        // up = leave it on the lower (moved) copy.
        if down {
            // Cursors after the insertion point see shifted content, so their position is
            // approximate (only clamping is guaranteed).
            self.set_selections(selections);
        } else {
            self.set_selections(
                selections
                    .into_iter()
                    .map(|s| Selection::new(s.anchor + text.len(), s.head + text.len()))
                    .collect(),
            );
        }
        id
    }

    /// ⌘⇧K delete lines (remove the primary selection's entire row range).
    pub fn delete_lines(&mut self) -> TransactionId {
        let snapshot = self.snapshot();
        let (first, last) = self.primary_rows();
        let span = snapshot.line_span_bytes(first, last);

        self.edit(&[span], "")
    }

    /// ⌘/ toggle comments. If all non-empty rows in the range start with `prefix`, remove it;
    /// otherwise add it.
    pub fn toggle_comment(&mut self, prefix: &str) -> TransactionId {
        let snapshot = self.snapshot();
        let (first, last) = self.primary_rows();
        let mut all_commented = true;
        let mut any_content = false;
        for row in first..=last {
            let line = snapshot.line_text(row);
            let trimmed = line.trim_start();
            if trimmed.is_empty() {
                continue;
            }
            any_content = true;
            if !trimmed.starts_with(prefix) {
                all_commented = false;
            }
        }
        if !any_content {
            return self.history.allocate_id();
        }
        if all_commented {
            // Remove: delete `prefix( )?` from each row.
            let mut ranges = Vec::new();
            for row in first..=last {
                let line = snapshot.line_text(row);
                let indent_len = line.len() - line.trim_start().len();
                let trimmed = line.trim_start();
                if !trimmed.starts_with(prefix) {
                    continue;
                }
                let line_start = snapshot.point_to_byte(Point::new(row, 0));
                let mut remove = prefix.len();
                if trimmed[prefix.len()..].starts_with(' ') {
                    remove += 1;
                }
                ranges.push(line_start + indent_len..line_start + indent_len + remove);
            }
            self.edit(&ranges, "")
        } else {
            // Add: insert `prefix ` at the indent position of non-empty rows (zero-width range +
            // identical text = one transaction).
            let mut ranges = Vec::new();
            for row in first..=last {
                let line = snapshot.line_text(row);
                if line.trim_start().is_empty() {
                    continue;
                }
                let indent_len = line.len() - line.trim_start().len();
                let position = snapshot.point_to_byte(Point::new(row, 0)) + indent_len;
                ranges.push(position..position);
            }
            self.edit(&ranges, &format!("{prefix} "))
        }
    }

    /// Newline + auto-indent (inherit the previous line's indentation, plus one level deeper right
    /// after a block opener `{([:`).
    pub fn insert_newline_indented(&mut self, tab_size: usize) -> TransactionId {
        let snapshot = self.snapshot();
        let head = self
            .selections
            .first()
            .copied()
            .unwrap_or(Selection::cursor(0))
            .start();
        let row = snapshot.byte_to_point(head).row;
        let line = snapshot.line_text(row);
        let column = head - snapshot.point_to_byte(Point::new(row, 0));
        let before_caret = &line[..column.min(line.len())];
        let indent: String = before_caret
            .chars()
            .take_while(|c| *c == ' ' || *c == '\t')
            .collect();
        let extra = if before_caret.trim_end().ends_with(['{', '(', '[', ':']) {
            " ".repeat(tab_size)
        } else {
            String::new()
        };
        self.insert(&format!("\n{indent}{extra}"))
    }

    /// Tab/⌘] indent (insert `tab_size` spaces at the start of each non-empty row in the primary
    /// selection's range).
    pub fn indent_lines(&mut self, tab_size: usize) -> TransactionId {
        let snapshot = self.snapshot();
        let (first, last) = self.primary_rows();
        let mut ranges = Vec::new();
        for row in first..=last {
            let position = snapshot.point_to_byte(Point::new(row, 0));
            ranges.push(position..position);
        }
        let selections = self.selections.clone();
        let id = self.edit(&ranges, &" ".repeat(tab_size));
        // Instead of moving each caret by rows × tab_size, simply shift every selection right.
        // Via set_selections = clamp to length and char boundaries (cursors outside the affected
        // rows follow approximately).
        let shift = tab_size;
        self.set_selections(
            selections
                .into_iter()
                .map(|s| Selection::new(s.anchor + shift, s.head + shift))
                .collect(),
        );
        id
    }

    /// ⇧Tab/⌘[ outdent (remove up to `tab_size` spaces, or one tab, from each row's start).
    pub fn outdent_lines(&mut self, tab_size: usize) -> TransactionId {
        let snapshot = self.snapshot();
        let (first, last) = self.primary_rows();
        let mut ranges = Vec::new();
        for row in first..=last {
            let line = snapshot.line_text(row);
            let line_start = snapshot.point_to_byte(Point::new(row, 0));
            let remove = if line.starts_with('\t') {
                1
            } else {
                line.chars()
                    .take(tab_size)
                    .take_while(|c| *c == ' ')
                    .count()
            };
            if remove > 0 {
                ranges.push(line_start..line_start + remove);
            }
        }
        if ranges.is_empty() {
            return self.history.allocate_id();
        }
        self.edit(&ranges, "")
    }

    // ── Multi-cursor (M10-10: ⌘D, ⌥⌘↑↓, Esc to collapse) ──

    /// ⌘D. With an empty selection, select the word at the caret. With a selection, add the
    /// **next match** of its contents (wraps around at the end; skips matches already selected).
    /// Returns true if a selection was added.
    pub fn select_next_occurrence(&mut self) -> bool {
        let snapshot = self.snapshot();
        // First press: grow an empty selection into a word selection.
        if self.selections.len() == 1 && self.selections[0].is_empty() {
            if let Some(range) = snapshot.word_range_at(self.selections[0].head) {
                self.selections = vec![Selection::new(range.start, range.end)];
                return true;
            }
            return false;
        }
        let primary = self
            .selections
            .first()
            .copied()
            .unwrap_or(Selection::cursor(0));
        if primary.is_empty() {
            return false;
        }
        let needle = self.text_range(primary.range());
        if needle.is_empty() {
            return false;
        }
        let text = self.text();
        let search_from = self
            .selections
            .iter()
            .map(Selection::end)
            .max()
            .unwrap_or(0);
        let already: Vec<Range<usize>> = self.selections.iter().map(Selection::range).collect();
        // Search from `search_from` onward, then from the start up to `search_from` (wrap).
        let find_next = |from: usize| -> Option<usize> {
            text.get(from..)
                .and_then(|tail| tail.find(&needle))
                .map(|position| from + position)
        };
        let mut cursor = search_from;
        for _ in 0..=already.len() + 1 {
            let found = match find_next(cursor) {
                Some(found) => found,
                None => match text.find(&needle) {
                    Some(found) => found,
                    None => return false,
                },
            };
            let range = found..found + needle.len();
            if already.contains(&range) {
                // Already selected → continue past it (if all are selected, one full loop ends it).
                cursor = range.end;
                if already.len() >= self.selections.len() && found < search_from {
                    return false;
                }
                if cursor >= text.len() {
                    cursor = 0;
                }
                continue;
            }
            let mut selections = self.selections.clone();
            selections.push(Selection::new(range.start, range.end));
            selections.sort_by_key(Selection::start);
            self.selections = selections;
            return true;
        }
        false
    }

    /// ⌥⌘↑↓. Add a caret in the row above/below at the same column as the edge selection. Returns
    /// true if one was added.
    pub fn add_cursor_vertically(&mut self, down: bool) -> bool {
        let snapshot = self.snapshot();
        let anchor_selection = if down {
            self.selections.iter().max_by_key(|s| s.head).copied()
        } else {
            self.selections.iter().min_by_key(|s| s.head).copied()
        };
        let Some(selection) = anchor_selection else {
            return false;
        };
        let point = snapshot.byte_to_point(selection.head);
        let target_row = if down {
            if point.row + 1 >= snapshot.line_count() {
                return false;
            }
            point.row + 1
        } else {
            if point.row == 0 {
                return false;
            }
            point.row - 1
        };
        let offset = snapshot.point_to_byte(Point::new(target_row, point.column));
        if self
            .selections
            .iter()
            .any(|s| s.head == offset && s.is_empty())
        {
            return false;
        }
        let mut selections = self.selections.clone();
        selections.push(Selection::cursor(offset));
        selections.sort_by_key(Selection::start);
        self.selections = selections;
        true
    }

    /// ⌥click. Add a caret at any position (no-op if one is already there).
    pub fn add_cursor_at(&mut self, offset: usize) {
        let snapshot = self.snapshot();
        let offset = snapshot.clip_offset(offset);
        if self
            .selections
            .iter()
            .any(|s| s.is_empty() && s.head == offset)
        {
            return;
        }
        let mut selections = self.selections.clone();
        selections.push(Selection::cursor(offset));
        selections.sort_by_key(Selection::start);
        self.selections = selections;
    }

    /// Esc. Collapse multiple selections to the first one. Returns true if collapsed (no-op when
    /// there is only one).
    pub fn collapse_to_primary(&mut self) -> bool {
        if self.selections.len() <= 1 {
            return false;
        }
        self.selections.truncate(1);
        true
    }

    // ── Saving ──

    /// Save to the open file. For an untitled buffer use [`Buffer::save_as`].
    /// **Do not call directly from the UI thread** (remote may block for 30s). The UI path is
    /// [`Buffer::prepare_save`] → background `PendingSave::write` → [`Buffer::complete_save`].
    pub fn save(&mut self) -> Result<()> {
        let path = self
            .file
            .clone()
            .context("no save destination set (untitled buffer)")?;
        self.save_to(&path)
    }

    /// Prepare an async save: copy everything needed to write (host, path, full text, conflict
    /// condition, current version). `None` for an untitled buffer.
    pub fn prepare_save(&self) -> Option<PendingSave> {
        let path = self.file.clone()?;
        Some(PendingSave {
            host: self.host.clone(),
            path,
            text: self.rope.to_string(),
            condition: self
                .file_revision
                .map(WriteCondition::Matches)
                .unwrap_or(WriteCondition::Any),
            version: self.version,
        })
    }

    /// Reflect completion of an async save. If there were no edits since saving began
    /// (`saved_version`), clear dirty (edits made during the write stay dirty and are saved next
    /// time).
    pub fn complete_save(&mut self, revision: FileRevision, saved_version: u64) {
        self.file_revision = Some(revision);
        if self.version == saved_version {
            self.dirty = false;
        }
    }

    /// Save to a given path and associate this buffer with that file from then on.
    pub fn save_as(&mut self, path: impl AsRef<Path>) -> Result<()> {
        let path = path.as_ref().to_path_buf();
        let previous_file = self.file.replace(path.clone());
        let previous_revision = self.file_revision.take();
        if let Err(error) = self.save_to(&path) {
            self.file = previous_file;
            self.file_revision = previous_revision;
            return Err(error);
        }
        Ok(())
    }

    fn save_to(&mut self, path: &Path) -> Result<()> {
        let condition = self
            .file_revision
            .map(WriteCondition::Matches)
            .unwrap_or(WriteCondition::Any);
        let text = self.rope.to_string();
        let revision = self
            .host
            .write_file(path, text.as_bytes(), condition)
            .with_context(|| format!("write failed: {}", path.display()))?;
        self.file_revision = Some(revision);
        self.dirty = false;
        Ok(())
    }

    // ── Following external changes (watch infrastructure, M10) ──

    /// Whether the on-disk file has (probably) not changed since loading. A cheap len + mtime
    /// comparison (`content_hash` isn't used because it can't be obtained without reading).
    /// `None` = untitled buffer or metadata unavailable (e.g. deleted).
    pub fn disk_probably_unchanged(&self) -> Option<bool> {
        let path = self.file.as_ref()?;
        self.file_revision.as_ref()?;
        let metadata = self.host.metadata(path).ok()?;
        Some(self.matches_revision(&metadata))
    }

    /// Revision at load time (for checking external changes). `None` for untitled or unsaved new
    /// buffers.
    pub fn file_revision(&self) -> Option<FileRevision> {
        self.file_revision
    }

    /// Whether disk metadata matches the load-time revision (the decision part of
    /// [`Self::disk_probably_unchanged`]). Does no I/O, so metadata read in the background for a
    /// remote host can be passed in here.
    pub fn matches_revision(&self, metadata: &host::HostMetadata) -> bool {
        self.file_revision.as_ref().is_some_and(|revision| {
            metadata.len == revision.len && metadata.modified_ns == revision.modified_ns
        })
    }

    /// Reload from disk (following an external change). Clamp selections to the buffer length and
    /// clear dirty. The undo history is reset (undoing across an external change would produce a
    /// bogus state).
    pub fn reload(&mut self) -> Result<()> {
        let path = self
            .file
            .clone()
            .context("no reload destination set (untitled buffer)")?;
        let content = self
            .host
            .read_file(&path)
            .with_context(|| format!("reload failed: {}", path.display()))?;
        self.apply_reloaded(content)
    }

    /// Replace contents with already-read data (the apply part of [`Self::reload`]; no I/O).
    pub fn apply_reloaded(&mut self, content: host::FileContent) -> Result<()> {
        let path = self
            .file
            .clone()
            .context("no reload destination set (untitled buffer)")?;
        let rope = Rope::from_reader(io::Cursor::new(&content.bytes))
            .with_context(|| format!("could not read reload contents: {}", path.display()))?;
        self.rope = rope;
        self.file_revision = Some(content.revision);
        self.history = History::default();
        self.last_change = None;
        self.version += 1;
        self.dirty = false;
        let selections = self.selections.clone();
        self.set_selections(selections); // clamp to length and char boundaries
        Ok(())
    }

    // ── Accessors ──

    pub fn selections(&self) -> &[Selection] {
        &self.selections
    }

    /// Replace the selections (clipped to char boundaries and buffer length). Empty means a caret
    /// at the start.
    pub fn set_selections(&mut self, selections: Vec<Selection>) {
        let len = self.rope.len();
        self.selections = if selections.is_empty() {
            vec![Selection::cursor(0)]
        } else {
            selections
                .into_iter()
                .map(|selection| Selection {
                    anchor: self.rope.floor_char_boundary(selection.anchor.min(len)),
                    head: self.rope.floor_char_boundary(selection.head.min(len)),
                })
                .collect()
        };
    }

    /// Make read-only (diff tabs, M11-9). Since delete_backward/forward and insert go through
    /// `edit()`, the guards in edit/edit_batch/undo/redo stop all modifications.
    pub fn set_read_only(&mut self, read_only: bool) {
        self.read_only = read_only;
    }

    pub fn is_read_only(&self) -> bool {
        self.read_only
    }

    pub fn is_dirty(&self) -> bool {
        self.dirty
    }

    pub fn path(&self) -> Option<&Path> {
        self.file.as_deref()
    }

    pub fn host(&self) -> &Arc<dyn Host> {
        &self.host
    }

    /// (start, old, new) list of the most recent edit (pre-change coordinates). `None` immediately
    /// after undo/redo/reload.
    pub fn last_change(&self) -> Option<&[(usize, String, String)]> {
        self.last_change.as_deref()
    }

    pub fn version(&self) -> u64 {
        self.version
    }

    pub fn len_bytes(&self) -> usize {
        self.rope.len()
    }

    pub fn text(&self) -> String {
        self.rope.to_string()
    }

    /// Byte offset → UTF-16 offset (OS IME / input handlers speak UTF-16).
    pub fn byte_to_utf16(&self, byte: usize) -> usize {
        self.rope.byte_to_utf16_idx(byte.min(self.rope.len()))
    }

    /// UTF-16 offset → byte offset (out of range is clipped to the end).
    pub fn utf16_to_byte(&self, utf16: usize) -> usize {
        let max = self.rope.byte_to_utf16_idx(self.rope.len());
        self.rope.utf16_to_byte_idx(utf16.min(max))
    }

    /// Text for a byte range (clipped to char boundaries and buffer length). Used by input handlers
    /// to fetch a range.
    pub fn text_range(&self, range: Range<usize>) -> String {
        let start = self
            .rope
            .floor_char_boundary(range.start.min(self.rope.len()));
        let end = self.rope.ceil_char_boundary(range.end.min(self.rope.len()));
        self.rope.slice(start.min(end)..start.max(end)).to_string()
    }

    /// Immutable snapshot for the rendering side (cloning a rope is cheap via structural sharing).
    pub fn snapshot(&self) -> BufferSnapshot {
        BufferSnapshot {
            rope: self.rope.clone(),
            selections: self.selections.clone(),
            version: self.version,
        }
    }

    // ── Internals ──

    /// Clip a set of ranges to char boundaries and the buffer length, then sort ascending and
    /// remove overlaps.
    fn normalize_ranges(&self, ranges: &[Range<usize>]) -> Vec<Range<usize>> {
        let len = self.rope.len();
        let mut normalized: Vec<Range<usize>> = ranges
            .iter()
            .map(|range| {
                let start = self.rope.floor_char_boundary(range.start.min(len));
                let end = self.rope.ceil_char_boundary(range.end.min(len));
                start.min(end)..start.max(end)
            })
            .collect();
        normalized.sort_by_key(|range| range.start);

        let mut result: Vec<Range<usize>> = Vec::with_capacity(normalized.len());
        for range in normalized {
            match result.last() {
                Some(last) if range.start < last.end => continue, // overlaps previous → drop it
                _ => result.push(range),
            }
        }
        result
    }

    /// Apply forward. `edits` are ascending and non-overlapping (pre-change coordinates). Returns
    /// each caret's position after insertion.
    fn apply_forward(rope: &mut Rope, edits: &[Edit]) -> Vec<usize> {
        let mut delta: isize = 0;
        let mut cursors = Vec::with_capacity(edits.len());
        for edit in edits {
            let start = (edit.start as isize + delta) as usize;
            rope.remove(start..start + edit.old.len());
            rope.insert(start, &edit.new);
            cursors.push(start + edit.new.len());
            delta += edit.new.len() as isize - edit.old.len() as isize;
        }
        cursors
    }

    /// Apply in reverse (undo). Restore each Edit's `new` to `old`, processing in descending order
    /// so positions stay valid.
    fn apply_reverse(rope: &mut Rope, edits: &[Edit]) {
        let mut finals = Vec::with_capacity(edits.len());
        let mut delta: isize = 0;
        for edit in edits {
            finals.push((edit.start as isize + delta) as usize);
            delta += edit.new.len() as isize - edit.old.len() as isize;
        }
        for index in (0..edits.len()).rev() {
            let start = finals[index];
            rope.remove(start..start + edits[index].new.len());
            rope.insert(start, &edits[index].old);
        }
    }
}

/// One async save operation (captured by [`Buffer::prepare_save`]). Call `write` on a background
/// thread.
pub struct PendingSave {
    host: Arc<dyn Host>,
    path: PathBuf,
    text: String,
    condition: WriteCondition,
    /// Buffer version when the save started (used to decide whether it's safe to clear dirty on
    /// completion).
    pub version: u64,
}

impl PendingSave {
    /// Write to disk (blocking; call on a background thread). Errors on conflict (never overwrites).
    pub fn write(&self) -> Result<FileRevision> {
        self.host
            .write_file(&self.path, self.text.as_bytes(), self.condition.clone())
            .with_context(|| format!("write failed: {}", self.path.display()))
    }
}

/// Character classes for word boundaries (1=identifier-like, 2=symbol-like). Whitespace is excluded
/// by the caller.
fn char_class(c: char) -> u8 {
    if c.is_alphanumeric() || c == '_' {
        1
    } else {
        2
    }
}

/// Sort all lines of `text` in strict byte order (the ⌘. "Sort Lines (Whole File)" tool).
/// Terminators are preserved **by position**: the i-th sorted line gets the terminator the i-th
/// original line had, so a CRLF file stays CRLF, a mixed file keeps its terminator positions and
/// the trailing final-newline state is kept exactly. An empty input is returned unchanged.
pub fn sort_text_lines(text: &str, descending: bool) -> String {
    let (lines, ends) = lines_with_ends(text);
    // Stable sort by content: strict byte order, ties keep their original order.
    let mut order: Vec<usize> = (0..lines.len()).collect();
    order.sort_by(|&a, &b| {
        let comparison = lines[a].cmp(lines[b]);
        if descending {
            comparison.reverse()
        } else {
            comparison
        }
    });
    let mut sorted = String::with_capacity(text.len());
    for position in 0..lines.len() {
        sorted.push_str(lines[order[position]]);
        sorted.push_str(ends[position]);
    }
    sorted
}

/// The ⌘. LINES utilities (each one ⌘. row). All operate on line *contents*; terminators and
/// the trailing final-newline state are preserved (see [`map_text_lines`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LineUtility {
    /// Keep the first of every run of equal lines.
    Dedupe,
    /// Reverse the line order.
    Reverse,
    /// Strip trailing whitespace from every line.
    TrimTrailing,
    /// Drop every line that is empty or whitespace-only.
    RemoveBlank,
    /// Prefix every line with a right-aligned `N. ` counter.
    Number,
}

/// Apply a [`LineUtility`] to `text`. Each output line keeps **its own** terminator, so CRLF
/// stays CRLF wherever it was, a file ending without a final newline still does, and
/// `RemoveBlank`'s survivors rejoin naturally ("a\n\nb" → "a\nb"). An empty input is returned
/// unchanged. (Whole-file `Sort` uses [`sort_text_lines`], which preserves terminators by
/// *position* instead — the right rule for a reorder, not for utilities that drop lines.)
pub fn map_text_lines(text: &str, utility: LineUtility) -> String {
    let (lines, ends) = lines_with_ends(text);
    let pairs: Vec<(&str, &str)> = lines.into_iter().zip(ends.iter().copied()).collect();
    let kept: Vec<(String, &str)> = match utility {
        LineUtility::Dedupe => {
            let mut seen: Vec<&str> = Vec::new();
            let mut kept = Vec::with_capacity(pairs.len());
            for (line, end) in pairs {
                if seen.contains(&line) {
                    continue;
                }
                seen.push(line);
                kept.push((line.to_string(), end));
            }
            kept
        }
        LineUtility::Reverse => {
            // A reorder keeps terminators by **position** (like `sort_text_lines`): the last
            // output line must inherit the input's final-newline state, or lines would merge.
            let mut contents: Vec<String> = pairs
                .into_iter()
                .rev()
                .map(|(line, _)| line.to_string())
                .collect();
            ends.iter()
                .zip(contents.drain(..))
                .map(|(end, line)| (line, *end))
                .collect()
        }
        LineUtility::TrimTrailing => pairs
            .into_iter()
            .map(|(line, end)| (line.trim_end().to_string(), end))
            .collect(),
        LineUtility::RemoveBlank => pairs
            .into_iter()
            .filter(|(line, _)| !line.trim().is_empty())
            .map(|(line, end)| (line.to_string(), end))
            .collect(),
        LineUtility::Number => {
            let width = pairs.len().to_string().len();
            pairs
                .into_iter()
                .enumerate()
                .map(|(index, (line, end))| (format!("{:>width$}. {line}", index + 1), end))
                .collect()
        }
    };
    let mut mapped = String::with_capacity(text.len());
    for (line, end) in kept {
        mapped.push_str(&line);
        mapped.push_str(end);
    }
    mapped
}

/// Split `text` into line contents and their terminators (`"\n"`, `"\r\n"` or `""` for a final
/// line without one). A text ending in `\n` has no extra element — the last consumed line
/// carries the terminator. Shared by [`sort_text_lines`] and [`map_text_lines`].
fn lines_with_ends(text: &str) -> (Vec<&str>, Vec<&str>) {
    let mut lines: Vec<&str> = Vec::new();
    let mut ends: Vec<&str> = Vec::new();
    let mut rest = text;
    while let Some(newline) = rest.find('\n') {
        let mut content_end = newline;
        if content_end > 0 && rest.as_bytes()[content_end - 1] == b'\r' {
            content_end -= 1;
        }
        lines.push(&rest[..content_end]);
        ends.push(&rest[content_end..=newline]);
        rest = &rest[newline + 1..];
    }
    if !rest.is_empty() {
        lines.push(rest);
        ends.push("");
    }
    (lines, ends)
}

/// Classification for automatic bracket/quote pairing (M10 gesture). Pure logic, so it is testable.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PairAction {
    /// Normal input (no pairing).
    Insert,
    /// Opening bracket/quote → insert `open+close` and place the caret between them.
    Pair(char),
    /// Surround the selection with `open...close`.
    Wrap(char),
    /// If the next character is the same closing character, insert nothing and just move the caret
    /// right (type-over).
    SkipOver,
}

/// Decide the pairing behavior for one typed character. Based on `selection_empty` and the
/// characters around the caret.
pub fn classify_pair_input(
    typed: char,
    selection_empty: bool,
    previous: Option<char>,
    next: Option<char>,
) -> PairAction {
    let closing_of = |open: char| match open {
        '(' => Some(')'),
        '[' => Some(']'),
        '{' => Some('}'),
        '"' => Some('"'),
        '\'' => Some('\''),
        '`' => Some('`'),
        _ => None,
    };
    let is_closer = matches!(typed, ')' | ']' | '}' | '"' | '\'' | '`');
    // Type-over: the next character is the same closer (for quotes, open == close).
    if selection_empty && is_closer && next == Some(typed) {
        return PairAction::SkipOver;
    }
    let Some(close) = closing_of(typed) else {
        return PairAction::Insert;
    };
    if !selection_empty {
        return PairAction::Wrap(close);
    }
    // Don't pair quotes in the middle of a word (identifier on both sides), to avoid apostrophes
    // and lifetimes.
    if matches!(typed, '"' | '\'' | '`') {
        let word_adjacent = previous
            .map(|c| char_class(c) == 1 && !c.is_whitespace())
            .unwrap_or(false)
            || next.map(|c| c.is_alphanumeric()).unwrap_or(false);
        if word_adjacent {
            return PairAction::Insert;
        }
    }
    // Opening bracket: don't pair if the next char is an identifier (avoid getting in the way when
    // inserting before existing code).
    if matches!(typed, '(' | '[' | '{')
        && next
            .map(|c| c.is_alphanumeric() || c == '_')
            .unwrap_or(false)
    {
        return PairAction::Insert;
    }
    PairAction::Pair(close)
}

/// Immutable snapshot read by the rendering side. Provides row access and coordinate conversions.
#[derive(Clone)]
pub struct BufferSnapshot {
    rope: Rope,
    selections: Vec<Selection>,
    version: u64,
}

impl BufferSnapshot {
    pub fn selections(&self) -> &[Selection] {
        &self.selections
    }

    pub fn version(&self) -> u64 {
        self.version
    }

    pub fn len_bytes(&self) -> usize {
        self.rope.len()
    }

    pub fn text(&self) -> String {
        self.rope.to_string()
    }

    /// Row count (always at least one row for rendering; an empty buffer still has one).
    pub fn line_count(&self) -> usize {
        self.rope.len_lines(LINE_TYPE).max(1)
    }

    /// A row's text (excluding the trailing `\n` / `\r\n`). The renderer shapes one row at a time.
    pub fn line_text(&self, row: usize) -> String {
        let Some(slice) = self.rope.get_line(row, LINE_TYPE) else {
            return String::new();
        };
        let mut text = slice.to_string();
        if text.ends_with('\n') {
            text.pop();
            if text.ends_with('\r') {
                text.pop();
            }
        }
        text
    }

    /// A row's byte length (excluding the newline).
    pub fn line_len_bytes(&self, row: usize) -> usize {
        self.line_text(row).len()
    }

    /// Byte offset → row and column.
    pub fn byte_to_point(&self, byte: usize) -> Point {
        let byte = byte.min(self.rope.len());
        let row = self.rope.byte_to_line_idx(byte, LINE_TYPE);
        let line_start = self.rope.line_to_byte_idx(row, LINE_TYPE);
        Point::new(row, byte.saturating_sub(line_start))
    }

    /// Row and column → byte offset (out of range clips to row/buffer end, rounds to a char
    /// boundary).
    pub fn point_to_byte(&self, point: Point) -> usize {
        let row = point.row.min(self.line_count().saturating_sub(1));
        let line_start = self.rope.line_to_byte_idx(row, LINE_TYPE);
        let column = point.column.min(self.line_len_bytes(row));
        self.rope.floor_char_boundary(line_start + column)
    }

    /// Clip a byte offset to the buffer length and a char boundary.
    pub fn clip_offset(&self, byte: usize) -> usize {
        self.rope.floor_char_boundary(byte.min(self.rope.len()))
    }

    /// Char boundary immediately before `byte` (for left movement and Backspace).
    pub fn prev_char_boundary(&self, byte: usize) -> usize {
        let byte = byte.min(self.rope.len());
        if byte == 0 {
            0
        } else {
            self.rope.floor_char_boundary(byte - 1)
        }
    }

    /// Previous word boundary (⌥←). Skips whitespace and lands at the start of the next run of the
    /// same class (identifier or symbol). Newlines count as whitespace, so this can cross rows to
    /// the end of the previous word.
    pub fn prev_word_boundary(&self, offset: usize) -> usize {
        let offset = self.clip_offset(offset);
        // A 256-byte lookback window is enough (ultra-long tokens are reached by pressing again).
        let window_start = self.clip_offset(offset.saturating_sub(256));
        let window = self.rope.slice(window_start..offset).to_string();
        let mut boundary = window.len();
        let mut chars = window.chars().rev().peekable();
        // 1) skip whitespace
        while let Some(&c) = chars.peek() {
            if c.is_whitespace() {
                boundary -= c.len_utf8();
                chars.next();
            } else {
                break;
            }
        }
        // 2) skip the first run of the same non-whitespace class
        let class = chars.peek().map(|&c| char_class(c));
        if let Some(class) = class {
            while let Some(&c) = chars.peek() {
                if !c.is_whitespace() && char_class(c) == class {
                    boundary -= c.len_utf8();
                    chars.next();
                } else {
                    break;
                }
            }
        }
        window_start + boundary
    }

    /// Next word boundary (⌥→). Skips whitespace and lands at the end of the next word (run of the
    /// same class).
    pub fn next_word_boundary(&self, offset: usize) -> usize {
        let offset = self.clip_offset(offset);
        let window_end = self.clip_offset((offset + 256).min(self.rope.len()));
        let window = self.rope.slice(offset..window_end).to_string();
        let mut boundary = 0usize;
        let mut chars = window.chars().peekable();
        while let Some(&c) = chars.peek() {
            if c.is_whitespace() {
                boundary += c.len_utf8();
                chars.next();
            } else {
                break;
            }
        }
        let class = chars.peek().map(|&c| char_class(c));
        if let Some(class) = class {
            while let Some(&c) = chars.peek() {
                if !c.is_whitespace() && char_class(c) == class {
                    boundary += c.len_utf8();
                    chars.next();
                } else {
                    break;
                }
            }
        }
        offset + boundary
    }

    /// Range of the word under `offset` (a run of identifier-class characters). `None` if not on a
    /// word. Used by the first ⌘D (select the word at the caret).
    pub fn word_range_at(&self, offset: usize) -> Option<Range<usize>> {
        let offset = self.clip_offset(offset);
        let window_start = self.clip_offset(offset.saturating_sub(256));
        let window_end = self.clip_offset((offset + 256).min(self.rope.len()));
        let window = self.rope.slice(window_start..window_end).to_string();
        let relative = offset - window_start;
        let is_word = |c: char| char_class(c) == 1 && !c.is_whitespace();
        // The character just before or just after the caret must be a word character.
        let after = window[relative..].chars().next();
        let before = window[..relative].chars().next_back();
        if !(after.map(&is_word).unwrap_or(false) || before.map(&is_word).unwrap_or(false)) {
            return None;
        }
        let mut start = relative;
        for c in window[..relative].chars().rev() {
            if is_word(c) {
                start -= c.len_utf8();
            } else {
                break;
            }
        }
        let mut end = relative;
        for c in window[relative..].chars() {
            if is_word(c) {
                end += c.len_utf8();
            } else {
                break;
            }
        }
        (start < end).then(|| window_start + start..window_start + end)
    }

    /// Byte range of the row span `[first_row, last_row]` (includes trailing newlines; the final row
    /// has none).
    fn line_span_bytes(&self, first_row: usize, last_row: usize) -> Range<usize> {
        let start = self.point_to_byte(Point::new(first_row, 0));
        let end = if last_row + 1 < self.line_count() {
            self.point_to_byte(Point::new(last_row + 1, 0))
        } else {
            self.rope.len()
        };
        start..end
    }

    /// Char boundary immediately after `byte` (for right movement and Delete).
    pub fn next_char_boundary(&self, byte: usize) -> usize {
        let len = self.rope.len();
        if byte >= len {
            len
        } else {
            self.rope.ceil_char_boundary(byte + 1)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_path(tag: &str) -> PathBuf {
        std::env::temp_dir().join(format!(
            "mycoder_editor_core_{}_{}.txt",
            tag,
            std::process::id()
        ))
    }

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

    // ── Data integrity (M13 release prep: "work disappearing" bugs are unacceptable even in beta) ──

    #[test]
    fn async_save_rejects_external_change_between_prepare_and_write() {
        let path = temp_path("async-conflict");
        std::fs::write(&path, "original").unwrap();
        let mut buffer = Buffer::from_file(&path).unwrap();
        buffer.set_selections(vec![Selection::new(0, buffer.len_bytes())]);
        buffer.insert("mine");

        let pending = buffer.prepare_save().unwrap();
        // An external change between prepare and write (also changes the length, so the revision
        // definitely mismatches).
        std::fs::write(&path, "external change!").unwrap();

        let error = pending.write().unwrap_err();
        assert!(
            format!("{error:#}").contains("Save conflict"),
            "should be a conflict error: {error:#}"
        );
        // The external content isn't overwritten and the buffer stays dirty, so neither side's work
        // is lost.
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "external change!");
        assert!(buffer.is_dirty());
        assert_eq!(buffer.text(), "mine");
        // Equivalent to the warning bar's "Reload" → normal saves work after that.
        buffer.reload().unwrap();
        assert_eq!(buffer.text(), "external change!");
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn reload_on_deleted_file_errors_and_keeps_buffer() {
        let path = temp_path("reload-deleted");
        std::fs::write(&path, "keep me").unwrap();
        let mut buffer = Buffer::from_file(&path).unwrap();
        buffer.set_selections(vec![Selection::cursor(buffer.len_bytes())]);
        buffer.insert("!");
        std::fs::remove_file(&path).unwrap();

        // Reload fails but unsaved edits aren't lost (dirty stays set).
        assert!(buffer.reload().is_err());
        assert_eq!(buffer.text(), "keep me!");
        assert!(buffer.is_dirty());
        // Save can write back to the deleted path (treated as a new file), rescuing the work.
        buffer.save().unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "keep me!");
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn save_as_binds_conflict_detection_to_new_file() {
        let original = temp_path("save-as-bind-a");
        let target = temp_path("save-as-bind-b");
        std::fs::write(&original, "one").unwrap();
        let mut buffer = Buffer::from_file(&original).unwrap();
        buffer.set_selections(vec![Selection::cursor(3)]);
        buffer.insert(" two");
        buffer.save_as(&target).unwrap();
        assert!(!buffer.is_dirty());

        // Future conflict detection now applies to the new file (target).
        buffer.insert(" three");
        std::fs::write(&target, "external on target!!").unwrap();
        let error = buffer.save().unwrap_err();
        assert!(format!("{error:#}").contains("Save conflict"));
        assert_eq!(
            std::fs::read_to_string(&target).unwrap(),
            "external on target!!"
        );
        // The original file is untouched after save_as.
        assert_eq!(std::fs::read_to_string(&original).unwrap(), "one");
        let _ = std::fs::remove_file(&original);
        let _ = std::fs::remove_file(&target);
    }

    // ── Performance measurement (ignored in normal test runs; run with
    // `cargo test -p editor_core --release -- --ignored --nocapture`) ──

    #[test]
    #[ignore = "for performance measurement"]
    fn bench_insert_and_undo_throughput() {
        use std::time::Instant;
        let operations = 100_000;
        let mut buffer = Buffer::new();

        let start = Instant::now();
        for _ in 0..operations {
            buffer.insert("x");
        }
        let insert_elapsed = start.elapsed();

        let start = Instant::now();
        for _ in 0..operations {
            buffer.undo();
        }
        let undo_elapsed = start.elapsed();

        eprintln!(
            "insert: {:.0} ops/s ({:.1}ms/{} runs) / undo: {:.0} ops/s ({:.1}ms)",
            operations as f64 / insert_elapsed.as_secs_f64(),
            insert_elapsed.as_secs_f64() * 1000.0,
            operations,
            operations as f64 / undo_elapsed.as_secs_f64(),
            undo_elapsed.as_secs_f64() * 1000.0,
        );
        assert_eq!(buffer.text(), "");
    }

    #[test]
    #[ignore = "for performance measurement"]
    fn bench_edit_on_large_buffer() {
        use std::time::Instant;
        let line = "The quick brown fox jumps over the lazy dog ※€ mix.\n";
        let text = line.repeat(15_000); // ~1MB+
        let mut buffer = Buffer::from_str(&text);
        let len = buffer.len_bytes();
        buffer.set_selections(vec![Selection::cursor(len / 2)]);

        let cycles = 10_000;
        let start = Instant::now();
        for _ in 0..cycles {
            buffer.insert("※");
            buffer.delete_backward();
        }
        let elapsed = start.elapsed();

        eprintln!(
            "large buffer ({} bytes): {:.0} edit-cycles/s ({:.1}ms/{} runs)",
            len,
            cycles as f64 / elapsed.as_secs_f64(),
            elapsed.as_secs_f64() * 1000.0,
            cycles,
        );
    }
}
