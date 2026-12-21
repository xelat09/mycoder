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
}
