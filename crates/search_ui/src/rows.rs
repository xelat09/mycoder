//! The result list's row model: one header row per file, one row per line with all of that
//! line's hits, a "+N more" row past [`MAX_LINES_PER_FILE`], and collapsible file groups.
//!
//! Built once per results/collapse change (not per frame); the view draws it with a
//! `uniform_list`, so a frame's work is proportional to the visible rows. Pure and
//! unit-tested — no GPUI here.

use search::FileMatch;
use std::collections::HashSet;

/// Distinct lines shown per file before a "+N more" row collapses the rest.
pub(crate) const MAX_LINES_PER_FILE: usize = 50;

/// Preview characters drawn per match row; longer lines are windowed around the first hit.
pub(crate) const MAX_EXCERPT: usize = 200;

/// Characters of context kept before the first hit when a line is windowed.
const EXCERPT_CONTEXT_BEFORE: usize = 40;

/// One row of the results list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Row {
    /// File header (click / ← → collapses the group).
    File { file: usize },
    /// All hits on one line of one file; `hits` are indices into `file.matches`.
    Match { file: usize, hits: Vec<usize> },
    /// `hidden` further lines exist in this file; click expands (removes the cap).
    More { file: usize, hidden: usize },
}

impl Row {
    /// Whether the selection can rest on this row.
    pub(crate) fn selectable(&self) -> bool {
        matches!(self, Row::Match { .. })
    }
}

/// Group the hits of one file by line, in order. `matches` arrive sorted by position, so
/// consecutive equal `line` values group up.
fn group_lines(file: &FileMatch) -> Vec<Vec<usize>> {
    let mut lines: Vec<Vec<usize>> = Vec::new();
    for (index, found) in file.matches.iter().enumerate() {
        match lines.last_mut() {
            Some(last) if file.matches[last[0]].line == found.line => last.push(index),
            _ => lines.push(vec![index]),
        }
    }
    lines
}

/// Build the row list. `collapsed` holds file indices whose group is folded to the header;
/// `expanded` holds file indices where the user removed the per-file line cap.
pub(crate) fn build_rows(
    results: &[FileMatch],
    collapsed: &HashSet<usize>,
    expanded: &HashSet<usize>,
) -> Vec<Row> {
    let mut rows = Vec::new();
    for (file, file_match) in results.iter().enumerate() {
        rows.push(Row::File { file });
        if collapsed.contains(&file) {
            continue;
        }
        let lines = group_lines(file_match);
        if expanded.contains(&file) || lines.len() <= MAX_LINES_PER_FILE {
            for hits in lines {
                rows.push(Row::Match { file, hits });
            }
        } else {
            for hits in lines.iter().take(MAX_LINES_PER_FILE) {
                rows.push(Row::Match {
                    file,
                    hits: hits.clone(),
                });
            }
            rows.push(Row::More {
                file,
                hidden: lines.len() - MAX_LINES_PER_FILE,
            });
        }
    }
    rows
}

/// The selectable row nearest to `from`, moving `delta` steps over match rows (skipping
/// headers and "more" rows, wrapping at the ends like ↑ / ↓ in the old list).
pub(crate) fn step_selection(rows: &[Row], from: usize, delta: isize) -> Option<usize> {
    if rows.is_empty() {
        return None;
    }
    let len = rows.len() as isize;
    let mut index = from.min(rows.len() - 1) as isize;
    for _ in 0..len {
        index = (index + delta).rem_euclid(len);
        if rows[index as usize].selectable() {
            return Some(index as usize);
        }
    }
    None
}

/// First selectable row (initial selection after new results).
pub(crate) fn first_selection(rows: &[Row]) -> Option<usize> {
    rows.iter().position(|row| row.selectable())
}

/// Keep `selected` on a selectable row after the row list changed (results, collapse or
/// expand). Stays put when possible, else steps forward, then backward, then gives up on 0.
pub(crate) fn clamp_selection(rows: &[Row], selected: usize) -> usize {
    if rows.get(selected).is_some_and(|row| row.selectable()) {
        return selected;
    }
    step_selection(rows, selected, 1)
        .or_else(|| step_selection(rows, selected, -1))
        .unwrap_or(0)
}

/// Byte index of the `index`-th char of `text` (`text.len()` past the end).
fn char_to_byte(text: &str, index: usize) -> usize {
    text.char_indices()
        .nth(index)
        .map_or(text.len(), |(byte, _)| byte)
}

/// Merge the hit ranges of one line into sorted, non-overlapping byte runs.
fn hit_runs(hits: &[&search::Match], line_len: usize) -> Vec<(usize, usize)> {
    let mut runs: Vec<(usize, usize)> = hits
        .iter()
        .map(|found| {
            let start = found.column.min(line_len);
            let end = (found.column + found.byte_range.len()).clamp(start, line_len);
            (start, end)
        })
        .filter(|(start, end)| end > start)
        .collect();
    runs.sort();
    let mut merged: Vec<(usize, usize)> = Vec::new();
    for (start, end) in runs {
        match merged.last_mut() {
            Some(last) if start <= last.1 => last.1 = last.1.max(end),
            _ => merged.push((start, end)),
        }
    }
    merged
}

/// The preview of one match row: at most [`MAX_EXCERPT`] chars of `line_text`, windowed
/// around the first hit and cut at char boundaries, as (is_match, text) segments. A cut
/// edge is marked with `…`.
pub(crate) fn preview_segments(line_text: &str, hits: &[&search::Match]) -> Vec<(bool, String)> {
    let runs = hit_runs(hits, line_text.len());
    let total = line_text.chars().count();
    let (start, end) = if total <= MAX_EXCERPT {
        (0, total)
    } else {
        let first_hit = runs.first().map_or(0, |(start, _)| *start);
        let hit_char = line_text[..first_hit].chars().count();
        let mut start = hit_char.saturating_sub(EXCERPT_CONTEXT_BEFORE);
        let mut end = (start + MAX_EXCERPT).min(total);
        // Keep a full window when the hit sits near the end of the line.
        if end == total {
            start = end.saturating_sub(MAX_EXCERPT);
        }
        end = end.max(start);
        (start, end)
    };
    let start_byte = char_to_byte(line_text, start);
    let end_byte = char_to_byte(line_text, end);
    let window = &line_text[start_byte..end_byte];

    let mut segments: Vec<(bool, String)> = Vec::new();
    if start_byte > 0 {
        segments.push((false, "…".to_string()));
    }
    let mut cursor = 0;
    for (run_start, run_end) in runs {
        let run_start = run_start.clamp(start_byte, end_byte) - start_byte;
        let run_end = run_end.clamp(start_byte, end_byte) - start_byte;
        if run_end <= run_start {
            continue;
        }
        if run_start > cursor {
            segments.push((false, window[cursor..run_start].to_string()));
        }
        segments.push((true, window[run_start..run_end].to_string()));
        cursor = run_end;
    }
    if cursor < window.len() {
        segments.push((false, window[cursor..].to_string()));
    }
    if end_byte < line_text.len() {
        segments.push((false, "…".to_string()));
    }
    segments
}

#[cfg(test)]
mod tests {
    use super::*;
    use search::Match;
    use std::path::PathBuf;

    fn hit(line: usize, column: usize) -> Match {
        Match {
            line,
            column,
            byte_range: column..column,
            line_text: String::new(),
            line_text_offset: 0,
        }
    }

    fn file(lines: &[usize]) -> FileMatch {
        FileMatch {
            path: PathBuf::from("a.rs"),
            matches: lines.iter().map(|line| hit(*line, 0)).collect(),
        }
    }

    #[test]
    fn rows_group_hits_by_line_and_cap_per_file() {
        let results = [file(&[0, 0, 0, 2]), file(&[1])];
        let rows = build_rows(&results, &HashSet::new(), &HashSet::new());
        assert_eq!(
            rows,
            vec![
                Row::File { file: 0 },
                Row::Match {
                    file: 0,
                    hits: vec![0, 1, 2]
                },
                Row::Match {
                    file: 0,
                    hits: vec![3]
                },
                Row::File { file: 1 },
                Row::Match {
                    file: 1,
                    hits: vec![0]
                },
            ]
        );
    }

    #[test]
    fn collapsed_files_shrink_to_the_header() {
        let results = [file(&[0, 1])];
        let mut collapsed = HashSet::new();
        collapsed.insert(0);
        let rows = build_rows(&results, &collapsed, &HashSet::new());
        assert_eq!(rows, vec![Row::File { file: 0 }]);
    }

    #[test]
    fn more_row_hides_lines_until_expanded() {
        let lines: Vec<usize> = (0..MAX_LINES_PER_FILE + 7).collect();
        let results = [file(&lines)];
        let rows = build_rows(&results, &HashSet::new(), &HashSet::new());
        let matches = rows
            .iter()
            .filter(|row| matches!(row, Row::Match { .. }))
            .count();
        assert_eq!(matches, MAX_LINES_PER_FILE);
        assert_eq!(rows.last(), Some(&Row::More { file: 0, hidden: 7 }));
        let mut expanded = HashSet::new();
        expanded.insert(0);
        let rows = build_rows(&results, &HashSet::new(), &expanded);
        assert!(rows.iter().all(|row| !matches!(row, Row::More { .. })));
    }

    #[test]
    fn selection_skips_headers_and_wraps() {
        let results = [file(&[0]), file(&[0])];
        let rows = build_rows(&results, &HashSet::new(), &HashSet::new());
        // rows: 0 header, 1 match, 2 header, 3 match
        assert_eq!(step_selection(&rows, 1, 1), Some(3));
        assert_eq!(step_selection(&rows, 3, 1), Some(1), "wraps past the end");
        assert_eq!(
            step_selection(&rows, 1, -1),
            Some(3),
            "wraps before the start"
        );
        assert_eq!(step_selection(&rows, 0, 1), Some(1), "skips the header");
        assert_eq!(first_selection(&rows), Some(1));
        assert_eq!(step_selection(&[], 0, 1), None);
    }

    #[test]
    fn collapsing_a_group_moves_the_selection_off_its_hidden_rows() {
        // Two files of two lines each: rows are header, match, match, header, match, match.
        let results = [file(&[0, 1]), file(&[0, 1])];
        let rows = build_rows(&results, &HashSet::new(), &HashSet::new());
        assert_eq!(
            clamp_selection(&rows, 2),
            2,
            "a visible match row stays put"
        );

        // Collapsing the first file removes its two match rows: header, header, match, match.
        let mut collapsed = HashSet::new();
        collapsed.insert(0);
        let rows = build_rows(&results, &collapsed, &HashSet::new());
        assert_eq!(
            clamp_selection(&rows, 1),
            2,
            "steps forward onto a match row"
        );

        // With every group collapsed nothing is selectable: fall back to the top.
        let all: HashSet<usize> = (0..results.len()).collect();
        let rows = build_rows(&results, &all, &HashSet::new());
        assert_eq!(clamp_selection(&rows, 3), 0);
    }

    /// Concatenated segment text, for excerpt assertions.
    fn joined(segments: &[(bool, String)]) -> String {
        segments.iter().map(|(_, text)| text.as_str()).collect()
    }

    fn hit_at(column: usize, len: usize) -> Match {
        Match {
            line: 0,
            column,
            byte_range: 0..len,
            line_text: String::new(),
            line_text_offset: 0,
        }
    }

    #[test]
    fn short_lines_keep_every_hit() {
        let line = "aaa bbb ccc";
        let (a, b) = (hit_at(0, 3), hit_at(4, 3));
        let segments = preview_segments(line, &[&a, &b]);
        assert_eq!(
            segments,
            vec![
                (true, "aaa".to_string()),
                (false, " ".to_string()),
                (true, "bbb".to_string()),
                (false, " ccc".to_string()),
            ]
        );
    }

    #[test]
    fn long_lines_are_windowed_around_the_first_hit() {
        let line = "x".repeat(500);
        let found = hit_at(400, 5);
        let segments = preview_segments(&line, &[&found]);
        // 360..560 clamped to the line, then shifted back to keep a full window: 300..500.
        assert_eq!(
            segments.first(),
            Some(&(false, "…".to_string())),
            "cut head"
        );
        assert_eq!(segments.last().map(|(is_match, _)| *is_match), Some(false));
        assert_eq!(joined(&segments).chars().count(), MAX_EXCERPT + 1);
        assert_eq!(
            segments
                .iter()
                .filter(|(is_match, _)| *is_match)
                .map(|(_, text)| text.as_str())
                .collect::<String>(),
            "xxxxx",
            "the hit is inside the window"
        );
    }

    #[test]
    fn long_lines_cut_at_char_boundaries() {
        // Multibyte line, hit near the end: cutting at a byte offset would panic.
        let line = "あ".repeat(400);
        let found = hit_at(380 * 3, 3);
        let segments = preview_segments(&line, &[&found]);
        assert_eq!(segments.first(), Some(&(false, "…".to_string())));
        assert_eq!(joined(&segments).chars().count(), MAX_EXCERPT + 1);
        assert!(
            segments.iter().any(|(is_match, _)| *is_match),
            "the hit survives the window"
        );
    }

    #[test]
    fn a_hit_near_the_start_keeps_the_head() {
        let line = "y".repeat(500);
        let found = hit_at(10, 4);
        let segments = preview_segments(&line, &[&found]);
        assert_eq!(segments.first().map(|(is_match, _)| *is_match), Some(false));
        assert_ne!(
            segments.first(),
            Some(&(false, "…".to_string())),
            "no head cut"
        );
        assert_eq!(segments.last(), Some(&(false, "…".to_string())), "cut tail");
    }

    #[test]
    fn overlapping_hits_merge_into_one_run() {
        let line = "abcdef";
        let (a, b) = (hit_at(1, 3), hit_at(3, 2));
        let segments = preview_segments(line, &[&a, &b]);
        assert_eq!(
            segments,
            vec![
                (false, "a".to_string()),
                (true, "bcde".to_string()),
                (false, "f".to_string()),
            ]
        );
    }
}
