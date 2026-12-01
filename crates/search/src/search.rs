//! search — text search within a buffer or across a project. Independent of GPUI and testable.
//!
//! ARCHITECTURE §2 / ROADMAP M6. Unify literal and regex (with a case-sensitivity toggle) by compiling to regex.
//! All positions are byte offsets. Cross-project search scans each file with a "file path list + query"
//! (file collection is `project::Worktree::all_files`'s job; this module focuses on searching).

use anyhow::{Context as _, Result};
use host::{Host, TextSearchSpec};
use regex::{Regex, RegexBuilder};
use std::ops::Range;
use std::path::PathBuf;

/// A single hit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Match {
    /// Zero-based line number.
    pub line: usize,
    /// Byte range within the line.
    pub column: usize,
    /// Byte range within the whole text.
    pub byte_range: Range<usize>,
    /// Text of the matched line (without newline, for preview).
    pub line_text: String,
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
    pattern: String,
    is_regex: bool,
    case_sensitive: bool,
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
            pattern: pattern.to_string(),
            is_regex,
            case_sensitive,
        })
    }

    /// Search text (one buffer). Does not span newlines.
    pub fn search_text(&self, text: &str) -> Vec<Match> {
        if self.is_empty {
            return Vec::new();
        }
        let mut matches = Vec::new();
        let mut line_start = 0usize;
        for (line_index, raw_line) in text.split_inclusive('\n').enumerate() {
            let line_content = raw_line
                .strip_suffix('\n')
                .map(|line| line.strip_suffix('\r').unwrap_or(line))
                .unwrap_or(raw_line);
            for found in self.regex.find_iter(line_content) {
                matches.push(Match {
                    line: line_index,
                    column: found.start(),
                    byte_range: (line_start + found.start())..(line_start + found.end()),
                    line_text: line_content.to_string(),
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
            let matches = self.search_text(&text);
            if !matches.is_empty() {
                results.push(FileMatch {
                    path: path.clone(),
                    matches,
                });
            }
        }
        results
    }

    /// Search the whole project on the host side in one batch. For remote hosts, file contents are not transferred in full to the local side.
    pub fn search_project_on(
        &self,
        host: &dyn Host,
        root: &std::path::Path,
        file_limit: usize,
        max_matches: usize,
    ) -> Vec<FileMatch> {
        self.try_search_project_on(host, root, file_limit, max_matches)
            .unwrap_or_default()
    }

    /// A version that preserves failures from [`Self::search_project_on`] so the UI does not confuse a remote disconnect with an empty result.
    pub fn try_search_project_on(
        &self,
        host: &dyn Host,
        root: &std::path::Path,
        file_limit: usize,
        max_matches: usize,
    ) -> Result<Vec<FileMatch>> {
        if self.is_empty {
            return Ok(Vec::new());
        }
        let spec = TextSearchSpec {
            pattern: self.pattern.clone(),
            is_regex: self.is_regex,
            case_sensitive: self.case_sensitive,
            max_matches,
        };
        let hits = host.search_project(root, &spec, file_limit)?;
        let mut results = Vec::<FileMatch>::new();
        for hit in hits {
            let item = Match {
                line: hit.line,
                column: hit.column,
                byte_range: hit.byte_start..hit.byte_end,
                line_text: hit.line_text,
            };
            match results.last_mut() {
                Some(file) if file.path == hit.path => file.matches.push(item),
                _ => results.push(FileMatch {
                    path: hit.path,
                    matches: vec![item],
                }),
            }
        }
        Ok(results)
    }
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

    /// Search within a folder (D18): when a folder is passed as root, only files inside it are returned.
    #[test]
    fn project_search_can_be_scoped_to_a_folder() {
        let root =
            std::env::temp_dir().join(format!("mycoder_search_scope_{}", std::process::id()));
        if root.exists() {
            std::fs::remove_dir_all(&root).expect("remove the previous temp directory");
        }
        std::fs::create_dir_all(root.join("sub/deeper")).expect("create the folder");
        std::fs::write(root.join("top.txt"), "TODO top\n").expect("top.txt");
        std::fs::write(root.join("sub/a.txt"), "TODO a\n").expect("sub/a.txt");
        std::fs::write(root.join("sub/deeper/b.txt"), "TODO b\n").expect("sub/deeper/b.txt");

        let query = SearchQuery::new("TODO", false, true).expect("query");
        let host = host::LocalHost::shared();
        let whole = query
            .try_search_project_on(host.as_ref(), &root, 100, 100)
            .expect("search everything");
        assert_eq!(whole.len(), 3);
        let scoped = query
            .try_search_project_on(host.as_ref(), &root.join("sub"), 100, 100)
            .expect("search inside the folder");
        let mut paths: Vec<PathBuf> = scoped.into_iter().map(|file| file.path).collect();
        paths.sort();
        assert_eq!(
            paths,
            vec![root.join("sub/a.txt"), root.join("sub/deeper/b.txt")],
            "files outside the folder (top.txt) are not returned"
        );

        std::fs::remove_dir_all(&root).expect("clean up");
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
