//! Code folding: fold ranges and the per-view fold state.
//!
//! Pure logic (the crate is GPUI-free): the rendering side owns one [`FoldState`]
//! per editor view and feeds it ranges computed from a [`BufferSnapshot`].
//!
//! A [`FoldRange`] is half-open `[start_line, end_line)`: `start_line` is the
//! header line (always visible; it carries the fold marker) and lines
//! `start_line + 1 .. end_line` are hidden while the fold is collapsed.
//!
//! Ranges are **nested**, not flattened: a block inside a block is its own
//! range so it can be folded after the outer one is unfolded. Candidates that
//! start on the same line are merged into the longest one.

use crate::BufferSnapshot;
use std::collections::BTreeSet;
use std::ops::Range;

/// One foldable line span `[start_line, end_line)`. `start_line` is the header
/// (kept visible), `end_line` is exclusive.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FoldRange {
    pub start_line: usize,
    pub end_line: usize,
}

impl FoldRange {
    pub fn new(start_line: usize, end_line: usize) -> Self {
        Self {
            start_line,
            end_line,
        }
    }

    /// Number of lines hidden when this range is folded (0 for an empty range).
    pub fn hidden_line_count(&self) -> usize {
        self.end_line.saturating_sub(self.start_line + 1)
    }

    /// The lines hidden while folded (empty for an empty range).
    pub fn hidden(&self) -> Range<usize> {
        (self.start_line + 1).min(self.end_line)..self.end_line
    }

    /// Is `line` hidden by this range (the header itself is visible)?
    pub fn hides(&self, line: usize) -> bool {
        line > self.start_line && line < self.end_line
    }
}

/// Normalize candidate ranges: drop spans with nothing to hide, sort by start,
/// and keep only the longest range per start line. Ranges that start on
/// different lines are kept even when one contains the other (nesting is what
/// makes unfolding useful).
pub fn normalize_fold_ranges(ranges: impl IntoIterator<Item = FoldRange>) -> Vec<FoldRange> {
    let mut sorted: Vec<FoldRange> = ranges
        .into_iter()
        .filter(|range| range.hidden_line_count() > 0)
        .collect();
    sorted.sort_by(|a, b| {
        a.start_line
            .cmp(&b.start_line)
            .then(b.end_line.cmp(&a.end_line))
    });
    let mut normalized: Vec<FoldRange> = Vec::with_capacity(sorted.len());
    for range in sorted {
        match normalized.last() {
            Some(last) if last.start_line == range.start_line => {}
            _ => normalized.push(range),
        }
    }
    normalized
}

/// Leading whitespace width of a line (tabs count as one column). Good enough
/// to compare block structure; mixed tabs/spaces are only approximated.
fn indent_of(text: &str) -> usize {
    text.chars().take_while(|c| c.is_whitespace()).count()
}

/// Indent folds: a line opens a fold when the next non-empty line is more
/// indented, and the fold runs until a non-empty line indents back to the
/// opener's level (or the last content line). Blank lines inside the block are
/// hidden with it.
pub fn indent_fold_ranges(snapshot: &BufferSnapshot) -> Vec<FoldRange> {
    let line_count = snapshot.line_count();
    // None = blank line (does not open or close anything).
    let indents: Vec<Option<usize>> = (0..line_count)
        .map(|row| {
            let text = snapshot.line_text(row);
            (!text.trim().is_empty()).then(|| indent_of(&text))
        })
        .collect();
    let last_content = indents.iter().rposition(Option::is_some);
    let mut ranges = Vec::new();
    // A block ends on the line that dedents; trailing blank lines are not worth a fold.
    let push = |ranges: &mut Vec<FoldRange>, start: usize, mut end: usize| {
        while end > start + 1 && indents[end - 1].is_none() {
            end -= 1;
        }
        if end > start + 1 {
            ranges.push(FoldRange::new(start, end));
        }
    };
    let mut open: Vec<usize> = Vec::new();
    for row in 0..line_count {
        let Some(indent) = indents[row] else {
            continue;
        };
        while let Some(&opener) = open.last() {
            if indents[opener].unwrap_or(0) >= indent {
                open.pop();
                push(&mut ranges, opener, row);
            } else {
                break;
            }
        }
        open.push(row);
    }
    // Unclosed blocks run to the end of the content (trailing blank lines do not
    // create a fold of their own).
    let end = last_content.map_or(0, |row| row + 1);
    for opener in open {
        push(&mut ranges, opener, end);
    }
    normalize_fold_ranges(ranges)
}

/// Bracket folds: matching `{}`, `[]` and `()` pairs spanning more than one
/// line. A small scanner skips `"strings"`, `// line comments` and
/// `/* block comments */` (raw strings and char literals are not understood).
pub fn bracket_fold_ranges(snapshot: &BufferSnapshot) -> Vec<FoldRange> {
    #[derive(Clone, Copy, PartialEq, Eq)]
    enum State {
        Code,
        String,
        BlockComment,
    }
    let mut state = State::Code;
    let mut escaped = false;
    let mut stack: Vec<(char, usize)> = Vec::new();
    let mut ranges = Vec::new();
    for row in 0..snapshot.line_count() {
        let text = snapshot.line_text(row);
        let mut chars = text.chars().peekable();
        while let Some(c) = chars.next() {
            match state {
                State::String => {
                    if escaped {
                        escaped = false;
                    } else if c == '\\' {
                        escaped = true;
                    } else if c == '"' {
                        state = State::Code;
                    }
                }
                State::BlockComment => {
                    if c == '*' && chars.peek() == Some(&'/') {
                        chars.next();
                        state = State::Code;
                    }
                }
                State::Code => match c {
                    '"' => state = State::String,
                    '/' => match chars.peek() {
                        Some('/') => break, // line comment: rest of the row
                        Some('*') => {
                            chars.next();
                            state = State::BlockComment;
                        }
                        _ => {}
                    },
                    '{' | '[' | '(' => stack.push((c, row)),
                    '}' | ']' | ')' => {
                        let opening = match c {
                            '}' => '{',
                            ']' => '[',
                            _ => '(',
                        };
                        if let Some((opener, opener_row)) = stack.pop() {
                            if opener == opening && row > opener_row {
                                ranges.push(FoldRange::new(opener_row, row + 1));
                            }
                        }
                    }
                    _ => {}
                },
            }
        }
        // A line comment ends with the row; strings and block comments carry on.
    }
    normalize_fold_ranges(ranges)
}

/// All fold ranges for `snapshot`, sorted by start line.
///
/// `preferred` are grammar-provided ranges (tree-sitter fold captures). They are
/// added to the heuristic ranges rather than replacing them: a grammar refines
/// the fold set, and a broken grammar can never remove a fold the text clearly
/// has. Callers without a grammar pass an empty slice.
pub fn fold_ranges(snapshot: &BufferSnapshot, preferred: &[FoldRange]) -> Vec<FoldRange> {
    let line_count = snapshot.line_count();
    let clamp = |range: FoldRange| FoldRange {
        start_line: range.start_line.min(line_count.saturating_sub(1)),
        end_line: range.end_line.min(line_count),
    };
    let mut ranges: Vec<FoldRange> = preferred.iter().copied().map(clamp).collect();
    ranges.extend(indent_fold_ranges(snapshot));
    ranges.extend(bracket_fold_ranges(snapshot));
    normalize_fold_ranges(ranges)
}

/// The collapsed folds of one editor view.
///
/// **Per view, not persisted**: the state lives in [`crate::Buffer`]'s consumer
/// (editor_view) and is discarded when the tab closes or the app restarts.
#[derive(Clone, Debug, Default)]
pub struct FoldState {
    /// Known foldable ranges, sorted by start line (see [`normalize_fold_ranges`]).
    ranges: Vec<FoldRange>,
    /// Start lines of the collapsed ranges.
    folded: BTreeSet<usize>,
    /// Bumped on every change so the view can rebuild its line map.
    generation: u64,
}

impl FoldState {
    pub fn new() -> Self {
        Self::default()
    }

    /// Changes whenever the visible line set may have changed.
    pub fn generation(&self) -> u64 {
        self.generation
    }

    fn changed(&mut self) {
        self.generation = self.generation.wrapping_add(1);
    }

    /// Replace the foldable ranges (recomputed when the buffer changes). Folds
    /// whose start line no longer exists are dropped; the rest survive.
    pub fn set_ranges(&mut self, ranges: Vec<FoldRange>) {
        let ranges = normalize_fold_ranges(ranges);
        if ranges == self.ranges {
            return;
        }
        self.ranges = ranges;
        let starts: BTreeSet<usize> = self.ranges.iter().map(|range| range.start_line).collect();
        self.folded.retain(|start| starts.contains(start));
        self.changed();
    }

    /// The range starting at `line`, if that line is foldable.
    pub fn range_starting_at(&self, line: usize) -> Option<FoldRange> {
        self.ranges
            .iter()
            .find(|range| range.start_line == line)
            .copied()
    }

    pub fn is_folded(&self, start: usize) -> bool {
        self.folded.contains(&start)
    }

    pub fn folded_starts(&self) -> impl Iterator<Item = usize> + '_ {
        self.folded.iter().copied()
    }

    /// Nothing is collapsed (the view is in its fully expanded state).
    pub fn is_empty(&self) -> bool {
        self.folded.is_empty()
    }

    /// Collapse the range starting at `start`. False when there is no such
    /// range or it is already folded.
    pub fn fold(&mut self, start: usize) -> bool {
        if self.range_starting_at(start).is_none() || self.folded.contains(&start) {
            return false;
        }
        self.folded.insert(start);
        self.changed();
        true
    }

    pub fn unfold(&mut self, start: usize) -> bool {
        if !self.folded.remove(&start) {
            return false;
        }
        self.changed();
        true
    }

    pub fn toggle(&mut self, start: usize) -> bool {
        if self.folded.contains(&start) {
            self.unfold(start)
        } else {
            self.fold(start)
        }
    }

    pub fn unfold_all(&mut self) -> bool {
        if self.folded.is_empty() {
            return false;
        }
        self.folded.clear();
        self.changed();
        true
    }

    /// Forget ranges and folds (the buffer was replaced).
    pub fn clear(&mut self) {
        if self.ranges.is_empty() && self.folded.is_empty() {
            return;
        }
        self.ranges.clear();
        self.folded.clear();
        self.changed();
    }

    /// Fold the innermost not-yet-folded range containing `line` (the caret
    /// line). Inside an already folded region this folds the next outer level.
    pub fn fold_at(&mut self, line: usize) -> bool {
        let candidate = self
            .ranges
            .iter()
            .rev()
            .find(|range| {
                range.start_line <= line
                    && line < range.end_line
                    && !self.folded.contains(&range.start_line)
            })
            .map(|range| range.start_line);
        candidate.is_some_and(|start| self.fold(start))
    }

    /// Unfold the innermost collapsed range containing `line`.
    pub fn unfold_at(&mut self, line: usize) -> bool {
        match self.folded_start_containing(line) {
            Some(start) => self.unfold(start),
            None => false,
        }
    }

    pub fn toggle_at(&mut self, line: usize) -> bool {
        if self.folded_start_containing(line).is_some() {
            self.unfold_at(line)
        } else {
            self.fold_at(line)
        }
    }

    /// Innermost collapsed range whose `[start, end)` contains `line`.
    fn folded_start_containing(&self, line: usize) -> Option<usize> {
        self.ranges
            .iter()
            .rev()
            .find(|range| {
                self.folded.contains(&range.start_line)
                    && range.start_line <= line
                    && line < range.end_line
            })
            .map(|range| range.start_line)
    }

    /// The hidden line spans of the collapsed ranges, sorted and disjoint
    /// (nested folds are merged so no line is counted twice).
    fn hidden_intervals(&self) -> Vec<Range<usize>> {
        let mut intervals: Vec<Range<usize>> = Vec::new();
        for range in &self.ranges {
            if !self.folded.contains(&range.start_line) {
                continue;
            }
            let hidden = range.hidden();
            if hidden.is_empty() {
                continue;
            }
            match intervals.last_mut() {
                Some(last) if hidden.start <= last.end => last.end = last.end.max(hidden.end),
                _ => intervals.push(hidden),
            }
        }
        intervals
    }

    /// Header line of the innermost collapsed fold hiding `line` (or `line`
    /// itself when it is visible).
    pub fn clamp_line(&self, line: usize) -> usize {
        self.ranges
            .iter()
            .rev()
            .find(|range| self.folded.contains(&range.start_line) && range.hides(line))
            .map(|range| range.start_line)
            .unwrap_or(line)
    }

    /// Buffer line → visible row (skipping hidden lines), or `None` when the
    /// line is hidden.
    pub fn visible_row(&self, line: usize) -> Option<usize> {
        let intervals = self.hidden_intervals();
        if intervals.iter().any(|interval| interval.contains(&line)) {
            return None;
        }
        let hidden_before: usize = intervals
            .iter()
            .filter(|interval| interval.end <= line)
            .map(|interval| interval.end - interval.start)
            .sum();
        Some(line - hidden_before)
    }

    /// Visible row → buffer line (inverse of [`Self::visible_row`]).
    pub fn visible_line(&self, row: usize, total_lines: usize) -> Option<usize> {
        let intervals = self.hidden_intervals();
        let mut line = 0usize;
        let mut visible = 0usize;
        for interval in intervals {
            let start = interval.start.min(total_lines);
            let gap = start.saturating_sub(line);
            if row < visible + gap {
                return Some(line + (row - visible));
            }
            visible += gap;
            line = interval.end.min(total_lines);
        }
        let gap = total_lines.saturating_sub(line);
        (row < visible + gap).then(|| line + (row - visible))
    }

    /// Number of visible lines in a buffer of `total_lines`.
    pub fn visible_line_count(&self, total_lines: usize) -> usize {
        self.visible_lines(total_lines).count()
    }

    /// All visible buffer lines in order (hidden lines are skipped).
    pub fn visible_lines(&self, total_lines: usize) -> impl Iterator<Item = usize> + '_ {
        let intervals = self.hidden_intervals();
        let mut index = 0usize;
        (0..total_lines).filter(move |line| {
            while index < intervals.len() && intervals[index].end <= *line {
                index += 1;
            }
            !(index < intervals.len() && intervals[index].contains(line))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Buffer;

    fn snapshot(text: &str) -> BufferSnapshot {
        Buffer::from_str(text).snapshot()
    }

    fn starts(ranges: &[FoldRange]) -> Vec<(usize, usize)> {
        ranges
            .iter()
            .map(|range| (range.start_line, range.end_line))
            .collect()
    }

    const RUST_SAMPLE: &str = "fn main() {\n    if true {\n        println!(\"hi\");\n    }\n}\n";

    #[test]
    fn indent_ranges_follow_blocks() {
        let ranges = indent_fold_ranges(&snapshot(RUST_SAMPLE));
        assert_eq!(starts(&ranges), vec![(0, 4), (1, 3)]);
    }

    #[test]
    fn bracket_ranges_match_pairs_and_skip_strings() {
        // The braces inside the string must not open a fold.
        let text =
            "fn main() {\n    let s = \"{ not a block\";\n    if x {\n        y();\n    }\n}\n";
        let ranges = bracket_fold_ranges(&snapshot(text));
        assert_eq!(starts(&ranges), vec![(0, 6), (2, 5)]);
    }

    #[test]
    fn rust_sample_merges_indent_and_brackets() {
        let ranges = fold_ranges(&snapshot(RUST_SAMPLE), &[]);
        // Bracket pair 0..5 wins over the indent range 0..4 for the same start.
        assert_eq!(starts(&ranges), vec![(0, 5), (1, 4)]);
    }

    #[test]
    fn json_sample_folds_objects_and_arrays() {
        let text = "{\n  \"a\": [\n    1,\n    2\n  ],\n  \"b\": {\n    \"c\": 3\n  }\n}\n";
        let snapshot = snapshot(text);
        let brackets = bracket_fold_ranges(&snapshot);
        assert_eq!(starts(&brackets), vec![(0, 9), (1, 5), (5, 8)]);
        let ranges = fold_ranges(&snapshot, &[]);
        // Indent folding agrees: same starts, the outer object reaches the final brace.
        assert_eq!(starts(&ranges), vec![(0, 9), (1, 5), (5, 8)]);
    }

    #[test]
    fn preferred_ranges_are_added_not_substituted() {
        let snapshot = snapshot(RUST_SAMPLE);
        let preferred = [FoldRange::new(1, 4)];
        let ranges = fold_ranges(&snapshot, &preferred);
        // Same start as a heuristic range → the longer one is kept.
        assert_eq!(starts(&ranges), vec![(0, 5), (1, 4)]);
    }

    #[test]
    fn normalization_keeps_nesting_and_longest_per_start() {
        let ranges = normalize_fold_ranges([
            FoldRange::new(0, 10),
            FoldRange::new(0, 6),
            FoldRange::new(2, 5),
            FoldRange::new(3, 4), // hides nothing
            FoldRange::new(2, 4),
        ]);
        assert_eq!(starts(&ranges), vec![(0, 10), (2, 5)]);
    }

    #[test]
    fn blank_and_comment_lines_stay_inside_indent_folds() {
        let text = "fn a() {\n    one();\n\n    // note\n    two();\n}\n";
        let ranges = indent_fold_ranges(&snapshot(text));
        assert_eq!(starts(&ranges), vec![(0, 5)]);
        assert_eq!(ranges[0].hidden_line_count(), 4);
    }

    #[test]
    fn fold_state_folds_unfolds_and_maps_rows() {
        let mut state = FoldState::new();
        state.set_ranges(vec![FoldRange::new(0, 5), FoldRange::new(2, 4)]);
        assert_eq!(state.visible_row(4), Some(4));

        assert!(state.fold(0));
        assert!(!state.fold(0), "already folded");
        assert!(state.is_folded(0));
        // Lines 1..=4 are hidden, line 5 follows the fold.
        assert_eq!(state.visible_row(0), Some(0));
        assert_eq!(state.visible_row(1), None);
        assert_eq!(state.visible_row(4), None);
        assert_eq!(state.visible_row(5), Some(1));

        // Nested fold: hidden intervals are merged, not double counted.
        assert!(state.fold(2));
        assert_eq!(state.visible_row(5), Some(1));
        assert_eq!(state.visible_line(1, 8), Some(5));

        // Unfold the outer fold: the inner one still hides line 3.
        assert!(state.unfold(0));
        assert_eq!(state.visible_row(3), None);
        assert_eq!(state.visible_row(2), Some(2));
        assert_eq!(state.visible_row(4), Some(3));

        assert!(state.unfold_all());
        assert!(!state.unfold_all());
        assert_eq!(state.visible_line_count(8), 8);
    }

    #[test]
    fn fold_state_fold_at_uses_innermost_then_outer() {
        let mut state = FoldState::new();
        state.set_ranges(vec![FoldRange::new(0, 10), FoldRange::new(2, 6)]);
        assert!(state.fold_at(3)); // innermost
        assert!(state.is_folded(2));
        assert!(state.fold_at(3)); // already folded → next outer
        assert!(state.is_folded(0));
        assert!(!state.fold_at(3), "nothing left to fold");

        assert!(state.unfold_at(3), "unfold innermost");
        assert!(!state.is_folded(2));
        assert!(state.is_folded(0));
        assert_eq!(state.clamp_line(3), 0, "still hidden by the outer fold");
    }

    #[test]
    fn fold_state_toggle_and_generation() {
        let mut state = FoldState::new();
        state.set_ranges(vec![FoldRange::new(1, 3)]);
        let generation = state.generation();
        assert!(state.toggle(1));
        assert!(state.generation() > generation);
        assert!(state.toggle(1));
        assert!(!state.is_folded(1));
        // Setting the same ranges again does not bump the generation.
        let generation = state.generation();
        state.set_ranges(vec![FoldRange::new(1, 3)]);
        assert_eq!(state.generation(), generation);
    }
}
