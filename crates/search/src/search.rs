//! search — text search within a buffer or across a project. Independent of GPUI and testable.
//!
//! ARCHITECTURE §2 / ROADMAP M6. Unify literal and regex (with a case-sensitivity toggle) by compiling to regex.
//! All positions are byte offsets. Cross-project search scans each file with a "file path list + query"
//! (file collection is `project::Worktree::all_files`'s job; this module focuses on searching).

use anyhow::{Context as _, Result};
use host::Host;
use regex::{Regex, RegexBuilder};
use std::ops::Range;
use std::path::PathBuf;

mod project;
mod replace;

pub use project::{
    search_project, ProjectSearchSpec, SearchSummary, SearchUpdate, FILE_LIST_LIMIT,
    MAX_MATCHES_CAP,
};
pub use replace::{
    apply_edits, decode_replaceable_text, preview_replace_files, replacement_edits,
    FileReplacePlan, FileReplacePreview, ReplacePreviewEntry, ReplacePreviewLine, ReplaceReport,
    ReplaceRequest, ReplaceSkip, PREVIEW_LINES_PER_FILE,
};

/// Bytes of line preview stored around a match. A single minified line must not hand
/// megabytes to the UI thread; the row builder clips further for display.
pub const PREVIEW_BYTES: usize = 1024;

/// A single hit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Match {
    /// Zero-based line number.
    pub line: usize,
    /// Byte offset of the match within [`Self::line_text`].
    pub column: usize,
    /// Byte range within the whole text. For [`Self::search_text`] that is the buffer; for
    /// project search it is the searched (decoded) file text.
    pub byte_range: Range<usize>,
    /// Text of the matched line (without newline, for preview). Project search bounds this
    /// to [`PREVIEW_BYTES`] around the line's first match; other producers pass the line.
    pub line_text: String,
    /// Byte offset of [`Self::line_text`] within the real line (0 unless bounded).
    pub line_text_offset: usize,
}

/// Bound `line` to roughly `max` bytes around the match `start..end`, cutting at `char`
/// boundaries. Returns the bounded text and its byte offset within `line`.
pub fn bound_line(line: &str, start: usize, end: usize, max: usize) -> (String, usize) {
    let half = max / 2;
    let mut lo = start.saturating_sub(half);
    let mut hi = (end + half).min(line.len());
    while lo > 0 && !line.is_char_boundary(lo) {
        lo -= 1;
    }
    while hi < line.len() && !line.is_char_boundary(hi) {
        hi += 1;
    }
    (line[lo..hi].to_string(), lo)
}

/// Hits for one file.
#[derive(Debug, Clone)]
pub struct FileMatch {
    pub path: PathBuf,
    pub matches: Vec<Match>,
}

/// A compiled search query.
pub struct SearchQuery {
    regex: Regex,
    is_empty: bool,
    is_regex: bool,
}

impl SearchQuery {
    /// Build a query. With `is_regex=false` the pattern is treated as a literal (escaped). `case_sensitive=false` ignores case.
    pub fn new(pattern: &str, is_regex: bool, case_sensitive: bool) -> Result<SearchQuery> {
        let body = if is_regex {
            pattern.to_string()
        } else {
            regex::escape(pattern)
        };
        let regex = RegexBuilder::new(&body)
            .case_insensitive(!case_sensitive)
            .build()
            .context("invalid search pattern")?;
        Ok(SearchQuery {
            regex,
            is_empty: pattern.is_empty(),
            is_regex,
        })
    }

    /// Build replacement edits for `text` using the same line-based matching semantics as
    /// [`Self::search_text`]. Ranges are absolute byte offsets in `text`, ascending and
    /// non-overlapping. Literal mode inserts `replacement` verbatim (no `$` expansion);
    /// regex mode expands captures (`$1`, `${name}`, `$$`) in the context of the matched
    /// line, so anchors and boundaries behave as they did during the search.
    pub fn replacement_edits(&self, text: &str, replacement: &str) -> Vec<(Range<usize>, String)> {
        if self.is_empty {
            return Vec::new();
        }
        let mut edits = Vec::new();
        let mut line_start = 0usize;
        for raw_line in text.split_inclusive('\n') {
            let line_content = line_content(raw_line);
            if self.is_regex {
                for captures in self.regex.captures_iter(line_content) {
                    let Some(whole) = captures.get(0) else {
                        continue;
                    };
                    let mut expanded = String::new();
                    captures.expand(replacement, &mut expanded);
                    edits.push((
                        (line_start + whole.start())..(line_start + whole.end()),
                        expanded,
                    ));
                }
            } else {
                for found in self.regex.find_iter(line_content) {
                    edits.push((
                        (line_start + found.start())..(line_start + found.end()),
                        replacement.to_string(),
                    ));
                }
            }
            line_start += raw_line.len();
        }
        edits
    }

    /// Search text (one buffer). Does not span newlines.
    pub fn search_text(&self, text: &str) -> Vec<Match> {
        if self.is_empty {
            return Vec::new();
        }
        let mut matches = Vec::new();
        let mut line_start = 0usize;
        for (line_index, raw_line) in text.split_inclusive('\n').enumerate() {
            let line = line_content(raw_line);
            for found in self.regex.find_iter(line) {
                matches.push(Match {
                    line: line_index,
                    column: found.start(),
                    byte_range: (line_start + found.start())..(line_start + found.end()),
                    line_text: line.to_string(),
                    line_text_offset: 0,
                });
            }
            line_start += raw_line.len();
        }
        matches
    }

    /// Search the whole text from the start and return only byte ranges (for ⌘F in-buffer search).
    /// Unlike [`Self::search_text`], it does not split into lines, so literals containing newlines are found.
    /// Ranges are in ascending start order and non-overlapping. Stops at `max` hits (the caller uses this to show "n+ matches").
    pub fn find_in(&self, text: &str, max: usize) -> Vec<Range<usize>> {
        if self.is_empty {
            return Vec::new();
        }
        self.regex
            .find_iter(text)
            .take(max)
            .map(|found| found.start()..found.end())
            .collect()
    }

    /// Search across multiple files. Files that cannot be read as UTF-8 (e.g. binaries) are skipped.
    pub fn search_files(&self, files: &[PathBuf]) -> Vec<FileMatch> {
        self.search_files_on(host::LocalHost::shared().as_ref(), files)
    }

    /// Search across multiple files on the given host. Files that cannot be read as UTF-8 are skipped.
    /// Line previews are bounded (see [`bound_line`]) so a single minified line cannot hand
    /// megabytes to a consumer such as the MCP `search` tool.
    pub fn search_files_on(&self, host: &dyn Host, files: &[PathBuf]) -> Vec<FileMatch> {
        if self.is_empty {
            return Vec::new();
        }
        let mut results = Vec::new();
        for path in files {
            let Ok(content) = host.read_file(path) else {
                continue;
            };
            let Ok(text) = String::from_utf8(content.bytes) else {
                continue;
            };
            let mut matches = self.search_text(&text);
            for found in &mut matches {
                let (bounded, offset) = bound_line(
                    &found.line_text,
                    found.column,
                    found.column + found.byte_range.len(),
                    PREVIEW_BYTES,
                );
                found.line_text = bounded;
                found.line_text_offset = offset;
                found.column -= offset;
            }
            if !matches.is_empty() {
                results.push(FileMatch {
                    path: path.clone(),
                    matches,
                });
            }
        }
        results
    }
}

/// Line content without its terminator (`\n`, or `\r\n`).
fn line_content(raw_line: &str) -> &str {
    raw_line
        .strip_suffix('\n')
        .map(|line| line.strip_suffix('\r').unwrap_or(line))
        .unwrap_or(raw_line)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = "fn main() {\n    // TODO: fix later\n    let todo = 1;\n}\n";

    #[test]
    fn literal_search_finds_lines_and_ranges() {
        let query = SearchQuery::new("TODO", false, true).unwrap();
        let matches = query.search_text(SAMPLE);
        assert_eq!(matches.len(), 1); // only uppercase TODO (case-sensitive)
        assert_eq!(matches[0].line, 1);
        // byte_range refers to the whole text
        assert_eq!(&SAMPLE[matches[0].byte_range.clone()], "TODO");
    }

    #[test]
    fn case_insensitive_finds_both() {
        let query = SearchQuery::new("todo", false, false).unwrap();
        let matches = query.search_text(SAMPLE);
        assert_eq!(matches.len(), 2); // "TODO" and "todo"
        assert_eq!(matches[0].line, 1);
        assert_eq!(matches[1].line, 2);
    }

    #[test]
    fn regex_search() {
        let query = SearchQuery::new(r"let \w+", true, true).unwrap();
        let matches = query.search_text(SAMPLE);
        assert_eq!(matches.len(), 1);
        assert_eq!(&SAMPLE[matches[0].byte_range.clone()], "let todo");
    }

    #[test]
    fn empty_pattern_yields_nothing() {
        let query = SearchQuery::new("", false, false).unwrap();
        assert!(query.search_text(SAMPLE).is_empty());
    }

    #[test]
    fn invalid_regex_errors() {
        assert!(SearchQuery::new("(unclosed", true, true).is_err());
    }

    #[test]
    fn replacement_edits_expand_in_line_context() {
        let query = SearchQuery::new(r"(\w+)", true, true).unwrap();
        let edits = query.replacement_edits("one two\nthree\n", "[$1]");
        assert_eq!(edits.len(), 3);
        assert_eq!(
            crate::apply_edits("one two\nthree\n", &edits).unwrap(),
            "[one] [two]\n[three]\n"
        );
    }

    #[test]
    fn literal_replacement_does_not_expand_dollars() {
        let query = SearchQuery::new("foo", false, true).unwrap();
        let edits = query.replacement_edits("foo foo", "$1");
        assert_eq!(edits.len(), 2);
        assert!(edits.iter().all(|(_, text)| text == "$1"));
    }

    #[test]
    fn multibyte_line_offsets_are_correct() {
        // byte_range still points to the original text correctly on lines with multibyte characters
        let text = "α = 1\nTODO write\n";
        let query = SearchQuery::new("TODO", false, true).unwrap();
        let matches = query.search_text(text);
        assert_eq!(matches.len(), 1);
        assert_eq!(matches[0].line, 1);
        assert_eq!(&text[matches[0].byte_range.clone()], "TODO");
    }

    #[test]
    fn find_in_returns_ranges_in_order_with_cap() {
        let query = SearchQuery::new("todo", false, false).unwrap();
        let ranges = query.find_in(SAMPLE, usize::MAX);
        assert_eq!(ranges.len(), 2); // "TODO" and "todo"
        assert_eq!(&SAMPLE[ranges[0].clone()], "TODO");
        assert_eq!(&SAMPLE[ranges[1].clone()], "todo");
        assert!(ranges[0].start < ranges[1].start);
        // stops at the limit
        assert_eq!(query.find_in(SAMPLE, 1).len(), 1);
    }

    #[test]
    fn find_in_matches_across_newlines() {
        // Without line splitting, literals containing newlines are found (impossible with search_text)
        let query = SearchQuery::new("() {\n    //", false, true).unwrap();
        let ranges = query.find_in(SAMPLE, usize::MAX);
        assert_eq!(ranges.len(), 1);
        assert_eq!(&SAMPLE[ranges[0].clone()], "() {\n    //");
    }

    #[test]
    fn search_files_across_temp_files() {
        let dir = std::env::temp_dir().join(format!("mycoder_search_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let a = dir.join("a.rs");
        let b = dir.join("b.rs");
        std::fs::write(&a, "// TODO one\nok\n").unwrap();
        std::fs::write(&b, "no match here\n").unwrap();

        let query = SearchQuery::new("TODO", false, true).unwrap();
        let results = query.search_files(&[a.clone(), b.clone()]);
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].path, a);
        assert_eq!(results[0].matches.len(), 1);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
