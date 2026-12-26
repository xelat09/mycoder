//! Project-wide replace: pure planning/preview and the request/report types shared by
//! `search_ui` (the preview list and inputs) and `workspace` (applying the edits).
//!
//! Literal mode inserts the replacement verbatim; regex mode expands capture groups
//! (`$1`, `${name}`, `$$`) through the same `regex` crate the search uses.

use crate::project::LARGE_FILE_BYTES;
use crate::{FileMatch, Match, SearchQuery};
use host::{FileRevision, Host};
use std::ops::Range;
use std::path::{Path, PathBuf};

/// Preview rows kept per file; a file with more affected lines still replaces all of them.
pub const PREVIEW_LINES_PER_FILE: usize = 50;

/// Why a file was skipped during preview or apply.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReplaceSkip {
    /// The file no longer matches what the search snapshot showed (or changed on disk).
    Changed,
    /// UTF-16, binary or otherwise not plain UTF-8 text.
    UnsupportedEncoding,
    TooLarge,
    Unreadable(String),
    /// The open editor tab is read-only.
    ReadOnly,
    WriteFailed(String),
}

/// One affected line as shown in the preview list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReplacePreviewLine {
    /// Zero-based line number in the file.
    pub line: usize,
    pub old: String,
    pub new: String,
}

/// Everything needed to preview and later apply one file's replacements.
#[derive(Debug, Clone)]
pub struct FileReplacePreview {
    pub path: PathBuf,
    pub revision: FileRevision,
    /// Byte-range edits in the decoded UTF-8 file text, ascending.
    pub edits: Vec<(Range<usize>, String)>,
    /// First [`PREVIEW_LINES_PER_FILE`] affected lines.
    pub lines: Vec<ReplacePreviewLine>,
    /// All distinct affected lines (may exceed `lines.len()`).
    pub total_lines: usize,
}

/// One file in the preview list: ready to apply, or skipped with a reason.
#[derive(Debug, Clone)]
pub enum ReplacePreviewEntry {
    Ready(FileReplacePreview),
    Skipped { path: PathBuf, reason: ReplaceSkip },
}

impl ReplacePreviewEntry {
    pub fn path(&self) -> &Path {
        match self {
            ReplacePreviewEntry::Ready(preview) => &preview.path,
            ReplacePreviewEntry::Skipped { path, .. } => path,
        }
    }
}

/// One file's confirmed edits, ready for the workspace apply step.
#[derive(Debug, Clone)]
pub struct FileReplacePlan {
    pub path: PathBuf,
    pub revision: FileRevision,
    pub edits: Vec<(Range<usize>, String)>,
}

/// A confirmed Replace All request emitted by the search panel.
#[derive(Debug, Clone)]
pub struct ReplaceRequest {
    pub query: String,
    pub is_regex: bool,
    pub case_sensitive: bool,
    pub replacement: String,
    pub files: Vec<FileReplacePlan>,
    /// Files already skipped during preview; carried into the final report.
    pub skipped: Vec<(PathBuf, ReplaceSkip)>,
}

/// Outcome of one apply step, shown under the search summary.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ReplaceReport {
    pub files_saved: usize,
    /// Open editor tabs updated in memory (left dirty, never silently overwritten on disk).
    pub open_buffers: usize,
    pub edits_applied: usize,
    pub skipped: Vec<(PathBuf, ReplaceSkip)>,
}

/// Compute the replacement preview for every file in `results`. Call from a background
/// thread: files are read through the blocking `Host`.
pub fn preview_replace_files(
    host: &dyn Host,
    results: &[FileMatch],
    query: &SearchQuery,
    replacement: &str,
) -> Vec<ReplacePreviewEntry> {
    results
        .iter()
        .map(|file| preview_replace_file(host, file, query, replacement))
        .collect()
}

/// Preview one file. `file.matches` is the snapshot the search produced; if the file no
/// longer matches it, the file is skipped as `Changed`.
pub fn preview_replace_file(
    host: &dyn Host,
    file: &FileMatch,
    query: &SearchQuery,
    replacement: &str,
) -> ReplacePreviewEntry {
    let path = file.path.clone();
    let content = match host.read_file(&path) {
        Ok(content) => content,
        Err(error) => {
            return ReplacePreviewEntry::Skipped {
                path,
                reason: ReplaceSkip::Unreadable(format!("{error:#}")),
            };
        }
    };
    if content.bytes.len() as u64 > LARGE_FILE_BYTES {
        return ReplacePreviewEntry::Skipped {
            path,
            reason: ReplaceSkip::TooLarge,
        };
    }
    let Some(text) = decode_replaceable_text(content.bytes) else {
        return ReplacePreviewEntry::Skipped {
            path,
            reason: ReplaceSkip::UnsupportedEncoding,
        };
    };
    let actual = query.search_text(&text);
    if !matches_snapshot(&actual, &file.matches) {
        return ReplacePreviewEntry::Skipped {
            path,
            reason: ReplaceSkip::Changed,
        };
    }
    let edits = query.replacement_edits(&text, replacement);
    if edits.len() != file.matches.len()
        || edits
            .iter()
            .zip(&file.matches)
            .any(|((range, _), found)| *range != found.byte_range)
    {
        return ReplacePreviewEntry::Skipped {
            path,
            reason: ReplaceSkip::Changed,
        };
    }
    let (lines, total_lines) = preview_lines(&text, &file.matches, &edits);
    ReplacePreviewEntry::Ready(FileReplacePreview {
        path,
        revision: content.revision,
        edits,
        lines,
        total_lines,
    })
}

/// Decode file bytes for replacement. Returns `None` for UTF-16 or UTF-8 BOMs, NUL bytes
/// (binary), and invalid UTF-8. Preview reports these as [`ReplaceSkip::UnsupportedEncoding`]
/// and the apply step re-checks before writing, so an encoding change is never overwritten.
pub fn decode_replaceable_text(bytes: Vec<u8>) -> Option<String> {
    if bytes.starts_with(&[0xFF, 0xFE])
        || bytes.starts_with(&[0xFE, 0xFF])
        || bytes.starts_with(&[0xEF, 0xBB, 0xBF])
        || bytes.contains(&0)
    {
        return None;
    }
    String::from_utf8(bytes).ok()
}

fn matches_snapshot(actual: &[Match], expected: &[Match]) -> bool {
    actual.len() == expected.len()
        && actual
            .iter()
            .zip(expected)
            .all(|(a, b)| a.byte_range == b.byte_range && a.line == b.line)
}

fn preview_lines(
    text: &str,
    matches: &[Match],
    edits: &[(Range<usize>, String)],
) -> (Vec<ReplacePreviewLine>, usize) {
    let spans = line_spans(text);
    let mut lines = Vec::new();
    let mut total_lines = 0usize;
    let mut index = 0usize;
    while index < matches.len() {
        let line = matches[index].line;
        let mut end = index + 1;
        while end < matches.len() && matches[end].line == line {
            end += 1;
        }
        total_lines += 1;
        if lines.len() < PREVIEW_LINES_PER_FILE {
            if let Some(&(line_start, line_end)) = spans.get(line) {
                let old = text[line_start..line_end].to_string();
                let new = render_new_line(&old, line_start, line_end, &edits[index..end]);
                lines.push(ReplacePreviewLine { line, old, new });
            }
        }
        index = end;
    }
    (lines, total_lines)
}

/// Bytes of each line's content (without the line terminator). Line indices match
/// `text.split_inclusive('\n')`.
fn line_spans(text: &str) -> Vec<(usize, usize)> {
    let mut spans = Vec::new();
    let mut offset = 0usize;
    for raw in text.split_inclusive('\n') {
        let mut content_len = raw.len();
        if raw.ends_with('\n') {
            content_len -= 1;
            if content_len > 0 && raw.as_bytes()[content_len - 1] == b'\r' {
                content_len -= 1;
            }
        }
        spans.push((offset, offset + content_len));
        offset += raw.len();
    }
    spans
}

fn render_new_line(
    old: &str,
    line_start: usize,
    line_end: usize,
    edits: &[(Range<usize>, String)],
) -> String {
    let mut new = String::new();
    let mut cursor = 0usize;
    for (range, replacement) in edits {
        let rel_start = range.start.saturating_sub(line_start).min(old.len());
        let rel_end = range.end.saturating_sub(line_start).min(old.len());
        if rel_start < cursor || rel_end < rel_start || rel_start > old.len() || rel_end > old.len()
        {
            continue;
        }
        if !old.is_char_boundary(rel_start) || !old.is_char_boundary(rel_end) {
            continue;
        }
        // Edits outside the line's content (defensive) are ignored in the preview; the
        // real edit list still carries them.
        if range.start < line_start || range.start > line_end {
            continue;
        }
        new.push_str(&old[cursor..rel_start]);
        new.push_str(replacement);
        cursor = rel_end;
    }
    new.push_str(&old[cursor..]);
    new
}

/// Build the edits for a buffer's current text (used for dirty open buffers whose
/// content no longer equals the searched snapshot).
pub fn replacement_edits(
    query: &SearchQuery,
    text: &str,
    replacement: &str,
) -> Vec<(Range<usize>, String)> {
    query.replacement_edits(text, replacement)
}

/// Apply ascending, non-overlapping byte-range edits to `text`. Returns `None` when an
/// edit is out of bounds or splits a character (the caller treats the file as changed).
pub fn apply_edits(text: &str, edits: &[(Range<usize>, String)]) -> Option<String> {
    let mut out = String::with_capacity(text.len());
    let mut cursor = 0usize;
    for (range, replacement) in edits {
        if range.start < cursor
            || range.end < range.start
            || range.end > text.len()
            || !text.is_char_boundary(range.start)
            || !text.is_char_boundary(range.end)
        {
            return None;
        }
        out.push_str(&text[cursor..range.start]);
        out.push_str(replacement);
        cursor = range.end;
    }
    out.push_str(&text[cursor..]);
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use host::LocalHost;
    use std::fs;

    fn scratch(tag: &str, text: &[u8]) -> (PathBuf, FileMatch) {
        let dir = std::env::temp_dir().join(format!(
            "mycoder_search_replace_{tag}_{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("file.txt");
        fs::write(&path, text).unwrap();
        let query = SearchQuery::new("foo", false, true).unwrap();
        let file = FileMatch {
            path: path.clone(),
            matches: query.search_text(&String::from_utf8_lossy(text)),
        };
        (path, file)
    }

    fn ready(entry: ReplacePreviewEntry) -> FileReplacePreview {
        match entry {
            ReplacePreviewEntry::Ready(preview) => preview,
            ReplacePreviewEntry::Skipped { path, reason } => {
                panic!("expected ready, got skipped {}: {reason:?}", path.display())
            }
        }
    }

    #[test]
    fn literal_replacement_does_not_expand_dollars() {
        let (path, file) = scratch("literal", b"foo and foo\n");
        let query = SearchQuery::new("foo", false, true).unwrap();
        let preview = ready(preview_replace_file(
            LocalHost::shared().as_ref(),
            &file,
            &query,
            "$1-x",
        ));
        assert_eq!(preview.edits.len(), 2);
        assert_eq!(preview.edits[0].1, "$1-x");
        assert_eq!(preview.lines.len(), 1);
        assert_eq!(preview.lines[0].new, "$1-x and $1-x");
        let _ = fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn regex_replacement_expands_captures() {
        let text = "let alpha = 1;\nlet beta = 2;\n";
        let query = SearchQuery::new(r"let (\w+)", true, true).unwrap();
        let file = FileMatch {
            path: PathBuf::from("/virtual/a.rs"),
            matches: query.search_text(text),
        };
        let dir = std::env::temp_dir().join(format!(
            "mycoder_search_replace_regex_{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("a.rs");
        fs::write(&path, text).unwrap();
        let file = FileMatch { path, ..file };
        let preview = ready(preview_replace_file(
            LocalHost::shared().as_ref(),
            &file,
            &query,
            "const ${1}_x",
        ));
        assert_eq!(preview.lines.len(), 2);
        assert_eq!(preview.lines[0].new, "const alpha_x = 1;");
        assert_eq!(preview.lines[1].new, "const beta_x = 2;");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn regex_replacement_supports_literal_dollar() {
        let query = SearchQuery::new(r"(\d+)", true, true).unwrap();
        let text = "n = 42\n";
        let file = FileMatch {
            path: PathBuf::from("/virtual/a.txt"),
            matches: query.search_text(text),
        };
        let dir = std::env::temp_dir().join(format!(
            "mycoder_search_replace_dollar_{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("a.txt");
        fs::write(&path, text).unwrap();
        let preview = ready(preview_replace_file(
            LocalHost::shared().as_ref(),
            &FileMatch { path, ..file },
            &query,
            "$$$1",
        ));
        assert_eq!(preview.lines[0].new, "n = $42");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn regex_replacement_uses_line_context_for_boundaries() {
        let text = "xfoo\nfoo\n";
        let query = SearchQuery::new(r"\Bfoo", true, true).unwrap();
        let dir = std::env::temp_dir().join(format!(
            "mycoder_search_replace_boundary_{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("a.txt");
        fs::write(&path, text).unwrap();
        let file = FileMatch {
            path: path.clone(),
            matches: query.search_text(text),
        };
        let preview = ready(preview_replace_file(
            LocalHost::shared().as_ref(),
            &file,
            &query,
            "bar",
        ));
        assert_eq!(preview.edits.len(), 1);
        assert_eq!(
            apply_edits(text, &preview.edits).unwrap(),
            "xbar\nfoo\n",
            "the boundary is evaluated against the whole line, not the matched slice"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn regex_replacement_expands_named_captures() {
        let text = "alpha=1\n";
        let query = SearchQuery::new(r"(?P<word>[a-z]+)=(\d+)", true, true).unwrap();
        let edits = query.replacement_edits(text, "${word}:$2");
        assert_eq!(apply_edits(text, &edits).unwrap(), "alpha:1\n");
    }

    #[test]
    fn replacement_edits_are_line_based_like_search_text() {
        let query = SearchQuery::new(r"^foo", true, true).unwrap();
        let edits = replacement_edits(&query, "foo\nfoo\n", "bar");
        assert_eq!(edits.len(), 2);
        assert_eq!(apply_edits("foo\nfoo\n", &edits).unwrap(), "bar\nbar\n");
    }

    #[test]
    fn utf8_bom_file_is_skipped() {
        let (path, file) = scratch("utf8_bom", b"\xEF\xBB\xBFfoo\n");
        let query = SearchQuery::new("foo", false, true).unwrap();
        let entry = preview_replace_file(LocalHost::shared().as_ref(), &file, &query, "bar");
        assert!(matches!(
            entry,
            ReplacePreviewEntry::Skipped {
                reason: ReplaceSkip::UnsupportedEncoding,
                ..
            }
        ));
        let _ = fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn changed_file_is_skipped() {
        let (path, file) = scratch("changed", b"foo\n");
        fs::write(&path, b"bar\n").unwrap();
        let query = SearchQuery::new("foo", false, true).unwrap();
        let entry = preview_replace_file(LocalHost::shared().as_ref(), &file, &query, "baz");
        assert!(matches!(
            entry,
            ReplacePreviewEntry::Skipped {
                reason: ReplaceSkip::Changed,
                ..
            }
        ));
        let _ = fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn utf16_file_is_skipped() {
        let (path, file) = scratch("utf16", b"\xFF\xFEf\0o\0o\0\n\0");
        let query = SearchQuery::new("foo", false, true).unwrap();
        let entry = preview_replace_file(LocalHost::shared().as_ref(), &file, &query, "bar");
        assert!(matches!(
            entry,
            ReplacePreviewEntry::Skipped {
                reason: ReplaceSkip::UnsupportedEncoding,
                ..
            }
        ));
        let _ = fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn apply_edits_builds_new_text_and_rejects_bad_ranges() {
        let edits = vec![
            (0..3, "bar".to_string()),
            (3..3, "-".to_string()),
            (7..10, "BAZ".to_string()),
        ];
        assert_eq!(apply_edits("foo xx foo!", &edits).unwrap(), "bar- xx BAZ!");
        assert!(apply_edits("foo", &[(0..9, "x".to_string())]).is_none());
        assert!(apply_edits("αβ", &[(1..2, "x".to_string())]).is_none());
    }

    #[test]
    fn preview_caps_lines_but_counts_all() {
        let dir =
            std::env::temp_dir().join(format!("mycoder_search_replace_cap_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("many.txt");
        let text: String = (0..PREVIEW_LINES_PER_FILE + 5)
            .map(|i| format!("foo {i}\n"))
            .collect();
        fs::write(&path, &text).unwrap();
        let query = SearchQuery::new("foo", false, true).unwrap();
        let file = FileMatch {
            path: path.clone(),
            matches: query.search_text(&text),
        };
        let preview = ready(preview_replace_file(
            LocalHost::shared().as_ref(),
            &file,
            &query,
            "bar",
        ));
        assert_eq!(preview.lines.len(), PREVIEW_LINES_PER_FILE);
        assert_eq!(preview.total_lines, PREVIEW_LINES_PER_FILE + 5);
        assert_eq!(preview.edits.len(), PREVIEW_LINES_PER_FILE + 5);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn replacement_edits_use_the_query_semantics() {
        let query = SearchQuery::new(r"(\w+)=(\d+)", true, true).unwrap();
        let edits = replacement_edits(&query, "a=1 b=2", "$2:$1");
        assert_eq!(edits.len(), 2);
        assert_eq!(apply_edits("a=1 b=2", &edits).unwrap(), "1:a 2:b");
    }
}
