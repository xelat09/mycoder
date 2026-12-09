//! Note position alignment (R01): check whether the line a note points to still has the same
//! content in the current diff as when it was created. Independent of GPUI.
//!
//! In addition to "path + side + line number", a note stores an excerpt of the matching line at
//! creation time. If we placed notes by line number alone, then when lines were inserted above,
//! the comparison baseline changed, or a line's content was rewritten, the note would
//! **silently attach to an unrelated line**. So before placing, we compare the excerpt with the
//! current content and classify the result as:
//!
//! - matches (or cannot be checked because the content is not readable yet) → leave as is
//! - does not match, but exactly one run of the same content exists → move it there
//! - neither → "note with a changed position" (shown right after the file heading, with the
//!   original excerpt)
//!

/// Determining where a note belongs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NotePosition {
    /// Still on the original line (content matched / cannot be checked yet).
    Unchanged,
    /// Exactly one run with the same content was found elsewhere (1-based, both ends included).
    Moved { start: u32, end: u32 },
    /// The content of the annotated line changed and the same content does not resolve to one
    /// unique run.
    Lost,
}

/// Determine the position of a note.
///
/// - `expected`: the excerpt lines on the note's side (added and context lines on the new side,
///   removed lines on the old side)
/// - `start..=end`: the lines the note currently points to
/// - `lookup`: one line of the current content (`None` if it cannot be read)
/// - `candidates`: lines to search for a new location (ascending line numbers; the full text if
///   available, otherwise only the diff lines)
pub fn locate<'a>(
    expected: &[&str],
    start: u32,
    end: u32,
    lookup: impl Fn(u32) -> Option<&'a str>,
    candidates: &[(u32, &str)],
) -> NotePosition {
    if expected.is_empty() || end < start {
        return NotePosition::Unchanged;
    }
    // Compare all lines when the excerpt has the same length as the range; otherwise (for
    // example when part of the range was folded) compare only the two ends.
    let span = (end - start + 1) as usize;
    let pairs: Vec<(u32, &str)> = if expected.len() == span {
        expected
            .iter()
            .enumerate()
            .map(|(offset, text)| (start + offset as u32, *text))
            .collect()
    } else {
        vec![(start, expected[0]), (end, expected[expected.len() - 1])]
    };
    let mismatch = pairs
        .iter()
        .any(|(line, text)| lookup(*line).is_some_and(|current| current != *text));
    if !mismatch {
        return NotePosition::Unchanged;
    }
    let mut found = None;
    for window in candidates.windows(expected.len()) {
        let consecutive = window.windows(2).all(|pair| pair[1].0 == pair[0].0 + 1);
        let same = window
            .iter()
            .zip(expected)
            .all(|((_, current), text)| current == text);
        if consecutive && same {
            if found.is_some() {
                // The same content appears in two or more places = cannot decide which one;
                // do not silently attach it to either.
                return NotePosition::Lost;
            }
            found = Some((window[0].0, window[window.len() - 1].0));
        }
    }
    match found {
        Some((start, end)) => NotePosition::Moved { start, end },
        None => NotePosition::Lost,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(lines: &[&'static str]) -> Vec<(u32, &'static str)> {
        lines
            .iter()
            .enumerate()
            .map(|(index, line)| (index as u32 + 1, *line))
            .collect()
    }

    fn lookup<'a>(lines: &'a [(u32, &'a str)]) -> impl Fn(u32) -> Option<&'a str> {
        move |number| {
            lines
                .iter()
                .find(|(line, _)| *line == number)
                .map(|(_, text)| *text)
        }
    }

    #[test]
    fn matching_lines_stay_where_they_are() {
        let current = text(&["a", "b", "c", "d"]);
        assert_eq!(
            locate(&["b", "c"], 2, 3, lookup(&current), &current),
            NotePosition::Unchanged
        );
    }

    #[test]
    fn lines_inserted_above_move_the_note_down() {
        let current = text(&["new 1", "new 2", "a", "b", "c", "d"]);
        assert_eq!(
            locate(&["b", "c"], 2, 3, lookup(&current), &current),
            NotePosition::Moved { start: 4, end: 5 }
        );
    }

    #[test]
    fn rewritten_lines_lose_the_note_instead_of_attaching_it_elsewhere() {
        let current = text(&["a", "B!", "c", "d"]);
        assert_eq!(
            locate(&["b", "c"], 2, 3, lookup(&current), &current),
            NotePosition::Lost
        );
    }

    #[test]
    fn duplicated_content_is_not_guessed() {
        let current = text(&["x", "b", "c", "y", "b", "c"]);
        assert_eq!(
            locate(&["b", "c"], 1, 2, lookup(&current), &current),
            NotePosition::Lost,
            "two identical runs = attach to neither"
        );
    }

    #[test]
    fn unreadable_lines_and_empty_excerpts_are_left_alone() {
        let partial = vec![(40, "far away")];
        assert_eq!(
            locate(&["b"], 2, 2, lookup(&partial), &partial),
            NotePosition::Unchanged,
"lines whose content is not readable yet cannot be checked (recheck when the full text arrives)"
        );
        let current = text(&["a"]);
        assert_eq!(
            locate(&[], 1, 1, lookup(&current), &current),
            NotePosition::Unchanged
        );
    }

    #[test]
    fn moves_are_found_only_across_consecutive_lines() {
        // Only diff lines (full text not yet available): do not match across gaps in line numbers.
        let hunks = vec![
            (1, "x"),
            (2, "y"),
            (3, "b"),
            (10, "c"),
            (20, "b"),
            (21, "c"),
        ];
        assert_eq!(
            locate(&["b", "c"], 1, 2, lookup(&hunks), &hunks),
            NotePosition::Moved { start: 20, end: 21 }
        );
    }
}
