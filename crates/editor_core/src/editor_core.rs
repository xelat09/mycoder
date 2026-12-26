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
use host::{FileContent, FileRevision, Host, HostMetadata, LocalHost, WriteCondition};
use ropey::{LineType, Rope};
use std::io;
use std::iter::Peekable;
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
        content: FileContent,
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

    /// Batch replace each range with **different text and one caret each** (grammar newline
    /// plans, rectangular paste). One transaction = one undo. Ranges are normalized like
    /// [`Buffer::edit_batch`] (clip → sort ascending → overlaps keep the first); a dropped
    /// edit also drops its caret. Each caret offset is clamped into the inserted text and
    /// floored to a char boundary, then placed after the edit (earlier edits shift it).
    pub fn edit_batch_with_carets(
        &mut self,
        edits: &[(Range<usize>, String, usize)],
    ) -> TransactionId {
        if self.read_only {
            return self.history.allocate_id();
        }
        // Normalize: clip → ascending start → overlaps keep the first.
        let mut normalized: Vec<(Range<usize>, &str, usize)> = edits
            .iter()
            .map(|(range, text, caret)| {
                (clip_range(&self.rope, range.clone()), text.as_str(), *caret)
            })
            .collect();
        normalized.sort_by_key(|(range, _, _)| range.start);
        let mut applied: Vec<Edit> = Vec::with_capacity(normalized.len());
        let mut after: Vec<Selection> = Vec::with_capacity(normalized.len());
        let mut delta: isize = 0;
        let mut last_end = 0usize;
        for (range, text, caret) in normalized {
            if !applied.is_empty() && range.start < last_end {
                continue; // drop overlaps together with their caret
            }
            last_end = range.end;
            let old = self.rope.slice(range.clone()).to_string();
            let start = (range.start as isize + delta) as usize;
            let caret = floor_boundary_in(text, caret);
            after.push(Selection::cursor(start + caret));
            delta += text.len() as isize - old.len() as isize;
            applied.push(Edit {
                start: range.start,
                old,
                new: text.to_string(),
            });
        }
        if applied.is_empty() {
            return self.history.allocate_id();
        }
        self.commit(applied, Some(after))
    }

    /// Batch replace each range with **different text** (applying LSP format/rename TextEdits).
    /// One transaction = one undo. Ranges are normalized (clip to char boundaries, sort ascending,
    /// discard overlaps keeping the first).
    pub fn edit_batch(&mut self, edits: &[(Range<usize>, String)]) -> TransactionId {
        if self.read_only {
            return self.history.allocate_id();
        }
        // Normalize: clip → ascending start → overlaps keep the first.
        let mut normalized: Vec<(Range<usize>, &str)> = edits
            .iter()
            .map(|(range, text)| (clip_range(&self.rope, range.clone()), text.as_str()))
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
        let mut ranges: Vec<Range<usize>> = self
            .selections
            .iter()
            .filter(|selection| !selection.is_empty())
            .map(|selection| clip_range(&self.rope, selection.range()))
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
        let range = clip_range(&self.rope, range);
        // Expand to whole lines: a partial first/last line is edited as a whole (trimming a
        // caret line's trailing whitespace or numbering a half-selected line is expected).
        let snapshot = self.snapshot();
        let first_row = snapshot.byte_to_point(range.start).row;
        let last_row = snapshot.byte_to_point(range.end).row;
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
            self.shift_selections(selections, delta as isize);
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
            self.shift_selections(selections, -delta);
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
            self.shift_selections(selections, text.len() as isize);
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
        self.shift_selections(selections, tab_size as isize);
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
                // Already selected → continue past it. Wrapping past the start means every match
                // was already selected, so one full loop ends the search.
                cursor = range.end;
                if found < search_from {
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
            condition: self.write_condition(),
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

    /// Reject the write when the file changed on disk since the last load/save.
    fn write_condition(&self) -> WriteCondition {
        self.file_revision
            .map(WriteCondition::Matches)
            .unwrap_or(WriteCondition::Any)
    }

    fn save_to(&mut self, path: &Path) -> Result<()> {
        let condition = self.write_condition();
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
    pub fn matches_revision(&self, metadata: &HostMetadata) -> bool {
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
    pub fn apply_reloaded(&mut self, content: FileContent) -> Result<()> {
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
        self.rope.slice(clip_range(&self.rope, range)).to_string()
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
        let mut normalized: Vec<Range<usize>> = ranges
            .iter()
            .map(|range| clip_range(&self.rope, range.clone()))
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

    /// Move every selection by `delta` bytes (clamped at 0), then clamp to the buffer. Used by the
    /// line gestures, where the exact row-based position is not worth recomputing.
    fn shift_selections(&mut self, selections: Vec<Selection>, delta: isize) {
        let shifted = selections
            .into_iter()
            .map(|selection| {
                Selection::new(
                    (selection.anchor as isize + delta).max(0) as usize,
                    (selection.head as isize + delta).max(0) as usize,
                )
            })
            .collect();
        self.set_selections(shifted);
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

/// Clip `range` to char boundaries and the rope's length, keeping `start <= end`.
fn clip_range(rope: &Rope, range: Range<usize>) -> Range<usize> {
    let len = rope.len();
    let start = rope.floor_char_boundary(range.start.min(len));
    let end = rope.ceil_char_boundary(range.end.min(len));
    start.min(end)..start.max(end)
}

/// Floor `offset` into `text`'s length and char boundaries (carets inside inserted text).
fn floor_boundary_in(text: &str, mut offset: usize) -> usize {
    offset = offset.min(text.len());
    while offset > 0 && !text.is_char_boundary(offset) {
        offset -= 1;
    }
    offset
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

/// Bytes consumed by skipping whitespace and then one run of the same non-whitespace class. The
/// shared step of [`BufferSnapshot::prev_word_boundary`] and [`BufferSnapshot::next_word_boundary`];
/// `chars` may run in either direction.
fn scan_word<I: Iterator<Item = char>>(chars: &mut Peekable<I>) -> usize {
    let mut consumed = 0usize;
    // 1) skip whitespace
    while let Some(&c) = chars.peek() {
        if c.is_whitespace() {
            consumed += c.len_utf8();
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
                consumed += c.len_utf8();
                chars.next();
            } else {
                break;
            }
        }
    }
    consumed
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
        let mut chars = window.chars().rev().peekable();
        window_start + window.len() - scan_word(&mut chars)
    }

    /// Next word boundary (⌥→). Skips whitespace and lands at the end of the next word (run of the
    /// same class).
    pub fn next_word_boundary(&self, offset: usize) -> usize {
        let offset = self.clip_offset(offset);
        let window_end = self.clip_offset((offset + 256).min(self.rope.len()));
        let window = self.rope.slice(offset..window_end).to_string();
        let mut chars = window.chars().peekable();
        offset + scan_word(&mut chars)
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
mod tests;
