//! LSP-style snippets: parse a snippet body, expand it, and navigate the result.
//!
//! The supported grammar is the part of the LSP snippet syntax the editor uses:
//!
//! - tabstops: `$1`, `${1}`, `${1:default text}`
//! - variables: `$NAME`, `${NAME}`, `${NAME:default text}` (there is no context to resolve a
//!   name against, so the default text is used, or nothing when there is none)
//! - nesting: `${1:outer ${2:inner}}`
//! - escapes: `\$` is a literal dollar sign
//!
//! Malformed constructs (`${1:oops`, `${}`, a trailing `$`) stay literal text, so a
//! bad snippet never loses characters. Choices (`${1|a,b|}`) are not supported yet
//! and stay literal too.
//!
//! Expansion is pure text: [`Snippet::expand`] returns the text and the tabstop
//! ranges. [`SnippetSession::insert`] writes it into a [`Buffer`] as **one** edit
//! (one undo transaction) and keeps the ranges mapped while the user types.

use crate::{Buffer, Selection};
use std::ops::Range;

/// One node of a parsed snippet body.
#[derive(Clone, Debug, PartialEq, Eq)]
enum SnippetPart {
    /// Literal text (escapes already resolved).
    Text(String),
    /// A tabstop (`$1`) or a variable (`$NAME`).
    Placeholder(Placeholder),
}

/// A tabstop or a variable.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Placeholder {
    /// Tabstop number for `$1` / `${1:...}`. `None` for a named variable.
    number: Option<u32>,
    /// Default content (the text after `:`), possibly with nested placeholders.
    children: Vec<SnippetPart>,
}

/// A parsed snippet body.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Snippet {
    parts: Vec<SnippetPart>,
}

impl Snippet {
    /// Parse an LSP snippet body. Never fails: malformed syntax stays literal.
    pub fn parse(body: &str) -> Self {
        let chars: Vec<char> = body.chars().collect();
        let mut position = 0;
        let parts = parse_parts(&chars, &mut position, false);
        Self { parts }
    }

    /// Expand the body: plain text plus one range per tabstop occurrence.
    pub fn expand(&self) -> SnippetExpansion {
        let mut text = String::new();
        let mut found: Vec<(u32, Range<usize>)> = Vec::new();
        expand_parts(&self.parts, &mut text, &mut found);
        SnippetExpansion::new(text, found)
    }
}

/// The result of expanding a snippet: the text to insert and the tabstops inside it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SnippetExpansion {
    text: String,
    tabstops: Vec<Tabstop>,
}

impl SnippetExpansion {
    fn new(text: String, found: Vec<(u32, Range<usize>)>) -> Self {
        let mut numbers: Vec<u32> = Vec::new();
        for (number, _) in &found {
            if !numbers.contains(number) {
                numbers.push(*number);
            }
        }
        // $0 (the final position) is visited last, after every numbered tabstop.
        numbers.sort_by_key(|number| if *number == 0 { u32::MAX } else { *number });
        let tabstops = numbers
            .into_iter()
            .map(|number| Tabstop {
                number,
                ranges: found
                    .iter()
                    .filter(|(found_number, _)| *found_number == number)
                    .map(|(_, range)| range.clone())
                    .collect(),
            })
            .collect();
        Self { text, tabstops }
    }

    /// The plain text to insert.
    pub fn text(&self) -> &str {
        &self.text
    }

    /// Tabstops in navigation order (`1, 2, …`, then `0`). A mirrored tabstop appears
    /// once with several ranges.
    pub fn tabstops(&self) -> &[Tabstop] {
        &self.tabstops
    }
}

/// One navigation stop of an expanded snippet.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Tabstop {
    /// Tabstop number (`0` is the final position).
    pub number: u32,
    /// Every occurrence of this number, in source order (mirrors share a stop).
    pub ranges: Vec<Range<usize>>,
}

/// One live snippet expansion in a buffer.
///
/// Ranges are absolute byte offsets. After every edit they are remapped from
/// [`Buffer::last_change`]; undo/redo/reload (which carry no diff) end the session.
#[derive(Clone, Debug)]
pub struct SnippetSession {
    stops: Vec<Tabstop>,
    current: Option<usize>,
    version: u64,
}

impl SnippetSession {
    /// Insert `snippet` over `range` as **one** undo transaction and select its first
    /// tabstop. `None` when the snippet has no tabstops (nothing to navigate) or the
    /// buffer is read-only.
    pub fn insert(buffer: &mut Buffer, range: Range<usize>, snippet: &Snippet) -> Option<Self> {
        if buffer.is_read_only() {
            return None;
        }
        let expansion = snippet.expand();
        let start = range.start.min(buffer.len_bytes());
        buffer.edit(&[range], expansion.text());
        if expansion.tabstops().is_empty() {
            buffer.set_selections(vec![Selection::cursor(start + expansion.text().len())]);
            return None;
        }
        let stops: Vec<Tabstop> = expansion
            .tabstops()
            .iter()
            .map(|stop| Tabstop {
                number: stop.number,
                ranges: stop
                    .ranges
                    .iter()
                    .map(|range| start + range.start..start + range.end)
                    .collect(),
            })
            .collect();
        let session = Self {
            stops,
            current: Some(0),
            version: buffer.version(),
        };
        session.select(buffer);
        Some(session)
    }

    /// Tabstop the session is on.
    pub fn current(&self) -> Option<&Tabstop> {
        self.current.and_then(|index| self.stops.get(index))
    }

    /// All tracked tabstops (ranges in current buffer coordinates).
    pub fn tabstops(&self) -> &[Tabstop] {
        &self.stops
    }

    /// Bring the ranges up to date with the edits made since the last call.
    /// Returns false when the session cannot be tracked anymore (undo/redo, or
    /// every tabstop was swallowed by an edit).
    pub fn sync(&mut self, buffer: &Buffer) -> bool {
        if buffer.version() == self.version {
            return true;
        }
        self.version = buffer.version();
        // Undo/redo/reload have no diff to replay: the ranges would silently lie.
        let Some(changes) = buffer.last_change() else {
            return false;
        };
        let mut delta: isize = 0;
        let current = self.current;
        for (start, old, new) in changes {
            let edit_start = (*start as isize + delta) as usize;
            let old_end = edit_start + old.len();
            let new_end = edit_start + new.len();
            for (index, stop) in self.stops.iter_mut().enumerate() {
                stop.ranges.retain_mut(|range| {
                    if current == Some(index) {
                        remap_current(range, edit_start, old_end, new_end);
                        true
                    } else {
                        remap_range(range, edit_start, old_end, new_end)
                    }
                });
            }
            delta += new.len() as isize - old.len() as isize;
        }
        self.stops.retain(|stop| !stop.ranges.is_empty());
        if self.stops.is_empty() {
            return false;
        }
        if let Some(index) = self.current {
            self.current = Some(index.min(self.stops.len() - 1));
        }
        true
    }

    /// Move to the next tabstop. Returns false when this was the last one.
    pub fn next(&mut self, buffer: &mut Buffer) -> bool {
        if !self.sync(buffer) {
            return false;
        }
        match self.current {
            Some(index) if index + 1 < self.stops.len() => {
                self.current = Some(index + 1);
                self.select(buffer);
                true
            }
            _ => false,
        }
    }

    /// Move to the previous tabstop (stays on the first one).
    pub fn previous(&mut self, buffer: &mut Buffer) -> bool {
        if !self.sync(buffer) {
            return false;
        }
        if let Some(index) = self.current {
            self.current = Some(index.saturating_sub(1));
            self.select(buffer);
        }
        true
    }

    /// Select every range of the current tabstop (an empty range is a caret).
    fn select(&self, buffer: &mut Buffer) {
        let Some(stop) = self.current.and_then(|index| self.stops.get(index)) else {
            return;
        };
        let selections: Vec<Selection> = stop
            .ranges
            .iter()
            .map(|range| Selection::new(range.start, range.end))
            .collect();
        if !selections.is_empty() {
            buffer.set_selections(selections);
        }
    }
}

/// Remap one tabstop range through an edit `[edit_start, old_end) -> [edit_start, new_end)`.
/// Returns false when the range no longer exists (a nested tabstop swallowed by the
/// replacement of its parent).
fn remap_range(
    range: &mut Range<usize>,
    edit_start: usize,
    old_end: usize,
    new_end: usize,
) -> bool {
    let shift = new_end as isize - old_end as isize;
    if range.end <= edit_start {
        return true;
    }
    if range.start == range.end && range.start == edit_start {
        // An empty tabstop the user typed into grows with the typed text.
        range.end = new_end;
        return true;
    }
    if range.start >= old_end {
        range.start = (range.start as isize + shift) as usize;
        range.end = (range.end as isize + shift) as usize;
        return true;
    }
    if range.start >= edit_start && range.end <= old_end {
        if range.start == edit_start && range.end == old_end {
            // The tabstop itself was replaced: it becomes the replacement.
            range.end = new_end;
            return true;
        }
        return false;
    }
    remap_overlap(range, edit_start, old_end, new_end);
    true
}

/// Remap a range that the edit partially overlaps (shared tail of [`remap_range`] and
/// [`remap_current`]): keep the uncovered start, and move or replace the end.
fn remap_overlap(range: &mut Range<usize>, edit_start: usize, old_end: usize, new_end: usize) {
    let shift = new_end as isize - old_end as isize;
    let start = range.start.min(edit_start);
    let end = if range.end >= old_end {
        (range.end as isize + shift).max(0) as usize
    } else {
        new_end
    };
    *range = start..end.max(start);
}

/// Remap the tabstop the session is on. Unlike a background stop it follows the
/// caret: typing at its end grows it instead of leaving it behind, and deleting
/// inside shrinks it. This is what keeps "type over a placeholder, Tab away,
/// Shift+Tab back" selecting everything that was typed.
fn remap_current(range: &mut Range<usize>, edit_start: usize, old_end: usize, new_end: usize) {
    let shift = new_end as isize - old_end as isize;
    if old_end == edit_start {
        // Pure insertion.
        if edit_start <= range.start {
            range.start = (range.start as isize + shift) as usize;
            range.end = (range.end as isize + shift) as usize;
        } else if edit_start <= range.end {
            // Inside the stop or exactly at its end: the stop grows with the text.
            range.end = (range.end as isize + shift) as usize;
        }
        return;
    }
    if old_end <= range.start {
        range.start = (range.start as isize + shift) as usize;
        range.end = (range.end as isize + shift) as usize;
    } else if edit_start >= range.end {
        // The edit is after the stop: leave it alone.
    } else {
        remap_overlap(range, edit_start, old_end, new_end);
    }
}

/// Parse literal text and placeholders until the end of input (or the closing `}` of
/// the enclosing braced placeholder when `nested`).
fn parse_parts(chars: &[char], position: &mut usize, nested: bool) -> Vec<SnippetPart> {
    let mut parts = Vec::new();
    let mut text = String::new();
    while let Some(&current) = chars.get(*position) {
        if nested && current == '}' {
            break; // the caller consumes the closing brace
        }
        match current {
            '$' => match parse_placeholder(chars, *position) {
                Some((placeholder, next)) => {
                    push_text(&mut parts, &mut text);
                    parts.push(SnippetPart::Placeholder(placeholder));
                    *position = next;
                }
                None => {
                    text.push('$');
                    *position += 1;
                }
            },
            '\\' if chars.get(*position + 1) == Some(&'$') => {
                text.push('$');
                *position += 2;
            }
            _ => {
                text.push(current);
                *position += 1;
            }
        }
    }
    push_text(&mut parts, &mut text);
    parts
}

fn push_text(parts: &mut Vec<SnippetPart>, text: &mut String) {
    if !text.is_empty() {
        parts.push(SnippetPart::Text(std::mem::take(text)));
    }
}

/// Parse a placeholder starting at `start` (`chars[start] == '$'`). Returns the
/// placeholder and the position after it, or `None` when this `$` is literal.
fn parse_placeholder(chars: &[char], start: usize) -> Option<(Placeholder, usize)> {
    match chars.get(start + 1)? {
        '{' => parse_braced(chars, start),
        current if current.is_ascii_digit() => {
            let (number, next) = parse_number(chars, start + 1)?;
            Some((
                Placeholder {
                    number: Some(number),
                    children: Vec::new(),
                },
                next,
            ))
        }
        current if is_name_start(*current) => {
            let next = parse_name(chars, start + 1);
            Some((
                Placeholder {
                    number: None,
                    children: Vec::new(),
                },
                next,
            ))
        }
        _ => None,
    }
}

/// Parse `${...}` starting at `start` (`chars[start] == '$'`, `chars[start + 1] == '{'`).
fn parse_braced(chars: &[char], start: usize) -> Option<(Placeholder, usize)> {
    let mut position = start + 2;
    let first = *chars.get(position)?;
    let number = if first.is_ascii_digit() {
        let (number, next) = parse_number(chars, position)?;
        position = next;
        Some(number)
    } else if is_name_start(first) {
        position = parse_name(chars, position);
        None
    } else {
        return None;
    };
    match chars.get(position)? {
        '}' => Some((
            Placeholder {
                number,
                children: Vec::new(),
            },
            position + 1,
        )),
        ':' => {
            position += 1;
            let children = parse_parts(chars, &mut position, true);
            if chars.get(position) != Some(&'}') {
                return None;
            }
            Some((Placeholder { number, children }, position + 1))
        }
        _ => None,
    }
}

/// Digits of a tabstop number (overflow makes the construct malformed).
fn parse_number(chars: &[char], start: usize) -> Option<(u32, usize)> {
    let mut value: u32 = 0;
    let mut position = start;
    while let Some(digit) = chars.get(position).and_then(|current| current.to_digit(10)) {
        value = value.checked_mul(10)?.checked_add(digit)?;
        position += 1;
    }
    Some((value, position))
}

/// End of a variable name identifier (the name itself has no meaning without a
/// context to resolve it against, so only the position is needed).
fn parse_name(chars: &[char], start: usize) -> usize {
    let mut position = start;
    while chars
        .get(position)
        .is_some_and(|current| is_name_continue(*current))
    {
        position += 1;
    }
    position
}

fn is_name_start(current: char) -> bool {
    current.is_ascii_alphabetic() || current == '_'
}

fn is_name_continue(current: char) -> bool {
    current.is_ascii_alphanumeric() || current == '_'
}

/// Walk the tree, appending text and recording every numbered tabstop's range.
/// Variables contribute their default text (or nothing when unknown) but are not
/// tabstops.
fn expand_parts(parts: &[SnippetPart], text: &mut String, found: &mut Vec<(u32, Range<usize>)>) {
    for part in parts {
        match part {
            SnippetPart::Text(literal) => text.push_str(literal),
            SnippetPart::Placeholder(placeholder) => {
                let start = text.len();
                expand_parts(&placeholder.children, text, found);
                let end = text.len();
                if let Some(number) = placeholder.number {
                    found.push((number, start..end));
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stops(expansion: &SnippetExpansion) -> Vec<(u32, Vec<Range<usize>>)> {
        expansion
            .tabstops()
            .iter()
            .map(|stop| (stop.number, stop.ranges.clone()))
            .collect()
    }

    #[test]
    fn numbered_tabstops_expand_in_navigation_order() {
        let expansion = Snippet::parse("a $2 b ${1} c $0").expand();
        assert_eq!(expansion.text(), "a  b  c ");
        // $0 is visited last even though it is written last anyway; $1 comes before $2.
        assert_eq!(
            stops(&expansion),
            vec![(1, vec![5..5]), (2, vec![2..2]), (0, vec![8..8])]
        );
    }

    #[test]
    fn named_default_text_becomes_the_placeholder_range() {
        let expansion = Snippet::parse("fn ${1:name}(${2:args})").expand();
        assert_eq!(expansion.text(), "fn name(args)");
        assert_eq!(stops(&expansion), vec![(1, vec![3..7]), (2, vec![8..12])]);
    }

    #[test]
    fn nested_placeholders_nest_their_ranges() {
        let expansion = Snippet::parse("${1:outer ${2:inner}}").expand();
        assert_eq!(expansion.text(), "outer inner");
        assert_eq!(stops(&expansion), vec![(1, vec![0..11]), (2, vec![6..11])]);
    }

    #[test]
    fn variables_expand_their_default_but_are_not_tabstops() {
        let expansion = Snippet::parse("${TM_FILENAME:file.rs} $UNKNOWN").expand();
        assert_eq!(expansion.text(), "file.rs ");
        assert!(expansion.tabstops().is_empty());
    }

    #[test]
    fn escaped_dollar_is_literal_text() {
        let expansion = Snippet::parse(r"\$1 costs \$2").expand();
        assert_eq!(expansion.text(), "$1 costs $2");
        assert!(expansion.tabstops().is_empty());
    }

    #[test]
    fn malformed_constructs_stay_literal() {
        for body in ["${1:unclosed", "${}", "$", "${x", "${1"] {
            let expansion = Snippet::parse(body).expand();
            assert_eq!(expansion.text(), body, "{body}");
            assert!(expansion.tabstops().is_empty(), "{body}");
        }
        // A malformed opener does not stop the parser from seeing a later valid stop.
        let expansion = Snippet::parse("${1:oops $2").expand();
        assert_eq!(expansion.text(), "${1:oops ");
        assert_eq!(stops(&expansion), vec![(2, vec![9..9])]);
    }

    #[test]
    fn mirrored_tabstops_share_one_stop() {
        let expansion = Snippet::parse("${1:name} = $1").expand();
        // The second occurrence is a mirror of tabstop 1: one navigation stop with two
        // ranges. Live mirroring of the *text* is not implemented - only ranges are
        // tracked - so the bare occurrence contributes no text of its own.
        assert_eq!(expansion.text(), "name = ");
        assert_eq!(stops(&expansion), vec![(1, vec![0..4, 7..7])]);
    }

    #[test]
    fn insert_is_one_undo_transaction() {
        let mut buffer = Buffer::from_str("let x = ;");
        buffer.set_selections(vec![Selection::cursor(8)]);
        let session = SnippetSession::insert(&mut buffer, 8..8, &Snippet::parse("${1:value}"));
        assert!(session.is_some());
        assert_eq!(buffer.text(), "let x = value;");
        assert_eq!(buffer.selections(), &[Selection::new(8, 13)]);
        buffer.undo();
        assert_eq!(buffer.text(), "let x = ;");
    }

    #[test]
    fn navigation_keeps_typed_text() {
        let mut buffer = Buffer::from_str("");
        let mut session =
            SnippetSession::insert(&mut buffer, 0..0, &Snippet::parse("${1:first} ${2:second}"))
                .expect("two tabstops");
        assert_eq!(buffer.selections(), &[Selection::new(0, 5)]);

        // Type over the first placeholder (the selection is replaced).
        buffer.insert("typed");
        assert!(session.sync(&buffer));

        // Tab → the second placeholder.
        assert!(session.next(&mut buffer));
        assert_eq!(buffer.selections(), &[Selection::new(6, 12)]);

        // Shift+Tab → the first one now selects what was typed.
        assert!(session.previous(&mut buffer));
        assert_eq!(buffer.selections(), &[Selection::new(0, 5)]);
        assert_eq!(buffer.text(), "typed second");
    }

    #[test]
    fn the_current_placeholder_follows_typed_text() {
        let mut buffer = Buffer::from_str("");
        let mut session = SnippetSession::insert(&mut buffer, 0..0, &Snippet::parse("${1:name}"))
            .expect("one stop");
        // First character replaces the default selection, the rest is inserted at its end.
        buffer.insert("d");
        assert!(session.sync(&buffer));
        buffer.insert("o");
        assert!(session.sync(&buffer));
        assert_eq!(session.current().expect("current").ranges, vec![0..2]);
        // Backspace shrinks it again.
        buffer.delete_backward();
        assert!(session.sync(&buffer));
        assert_eq!(session.current().expect("current").ranges, vec![0..1]);
    }

    #[test]
    fn tab_past_the_last_stop_ends_the_session() {
        let mut buffer = Buffer::from_str("");
        let mut session =
            SnippetSession::insert(&mut buffer, 0..0, &Snippet::parse("${1:a}")).expect("one stop");
        assert!(!session.next(&mut buffer));
    }

    #[test]
    fn undo_ends_the_session() {
        let mut buffer = Buffer::from_str("");
        let mut session =
            SnippetSession::insert(&mut buffer, 0..0, &Snippet::parse("${1:a}")).expect("one stop");
        buffer.undo();
        assert!(!session.sync(&buffer));
    }

    #[test]
    fn mirrored_selections_are_all_selected() {
        let mut buffer = Buffer::from_str("");
        let session = SnippetSession::insert(&mut buffer, 0..0, &Snippet::parse("${1:a} $1"))
            .expect("mirror");
        assert_eq!(session.current().expect("current").ranges.len(), 2);
        assert_eq!(buffer.selections().len(), 2);
    }
}
