//! Patch parsing into files, hunks and addressable lines.

use unicode_width::UnicodeWidthChar;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LineKind {
    Context,
    Added,
    Removed,
    /// `@@ ... @@` header line.
    Hunk,
    /// `\ No newline at end of file`, binary notices, ...
    Meta,
}

impl LineKind {
    /// The character Git puts in front of a content line.
    pub fn marker(self) -> Option<char> {
        match self {
            Self::Context => Some(' '),
            Self::Added => Some('+'),
            Self::Removed => Some('-'),
            Self::Hunk | Self::Meta => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffLine {
    pub kind: LineKind,
    /// Old-side line number (removed / context).
    pub old: Option<u32>,
    /// New-side line number (added / context).
    pub new: Option<u32>,
    /// Content without the leading marker.
    pub text: String,
    /// Display cells, with tabs expanded to 4-column stops.
    pub cells: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffHunk {
    pub header: String,
    pub old_start: u32,
    pub old_len: u32,
    pub new_start: u32,
    pub new_len: u32,
    pub lines: Vec<DiffLine>,
    /// File header + this hunk: a valid one-hunk patch for `git apply`.
    pub patch: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DiffFile {
    /// New-side path (`b/` stripped).
    pub path: String,
    pub old_path: Option<String>,
    /// File-level header lines (`diff --git`, `index`, modes, ...).
    pub header: Vec<String>,
    pub hunks: Vec<DiffHunk>,
    pub is_binary: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DiffDocument {
    pub files: Vec<DiffFile>,
}

impl DiffDocument {
    pub fn file(&self, path: &str) -> Option<&DiffFile> {
        self.files.iter().find(|file| file.path == path)
    }

    pub fn is_empty(&self) -> bool {
        self.files.is_empty()
    }
}

impl DiffFile {
    /// Total number of content lines (for progress / overview projection).
    pub fn line_count(&self) -> usize {
        self.hunks.iter().map(|hunk| hunk.lines.len()).sum()
    }

    /// The file's full patch (header + every hunk), rebuilt from the model.
    pub fn patch(&self) -> String {
        let mut text = String::new();
        for line in &self.header {
            text.push_str(line);
            text.push('\n');
        }
        for hunk in &self.hunks {
            text.push_str(&hunk.header);
            text.push('\n');
            for line in &hunk.lines {
                if let Some(marker) = line.kind.marker() {
                    text.push(marker);
                }
                text.push_str(&line.text);
                text.push('\n');
            }
        }
        text
    }
}

/// Parse a unified / Git patch. Text before the first `diff --git` (a commit
/// message, for example) is ignored.
pub fn parse(patch: &str) -> DiffDocument {
    let mut document = DiffDocument::default();
    let mut file: Option<DiffFile> = None;
    let mut hunk: Option<HunkBuilder> = None;

    // `raw` keeps the marker so the hunk can be rebuilt for `git apply`.
    struct HunkBuilder {
        header: String,
        old_start: u32,
        old_len: u32,
        new_start: u32,
        new_len: u32,
        old: u32,
        new: u32,
        lines: Vec<DiffLine>,
        raw: Vec<String>,
    }

    let flush_hunk = |file: &mut DiffFile, hunk: HunkBuilder| {
        let mut patch = String::new();
        for line in &file.header {
            patch.push_str(line);
            patch.push('\n');
        }
        patch.push_str(&hunk.header);
        patch.push('\n');
        for line in &hunk.raw {
            patch.push_str(line);
            patch.push('\n');
        }
        file.hunks.push(DiffHunk {
            header: hunk.header,
            old_start: hunk.old_start,
            old_len: hunk.old_len,
            new_start: hunk.new_start,
            new_len: hunk.new_len,
            lines: hunk.lines,
            patch,
        });
    };

    for raw in patch.split_inclusive('\n') {
        let line = raw.trim_end_matches('\n').trim_end_matches('\r');
        if line.starts_with("diff --git ") {
            if let Some(mut current) = file.take() {
                if let Some(builder) = hunk.take() {
                    flush_hunk(&mut current, builder);
                }
                document.files.push(current);
            }
            let mut next = DiffFile {
                header: vec![line.to_string()],
                ..DiffFile::default()
            };
            next.path = path_from_header(line).unwrap_or_default();
            file = Some(next);
            continue;
        }
        let Some(current) = file.as_mut() else {
            continue; // preamble before the first file
        };
        if let Some(builder) = hunk.as_mut() {
            if line.starts_with("@@") {
                let builder = hunk.take().unwrap();
                flush_hunk(current, builder);
                hunk = parse_hunk_header(line).map(
                    |(header, old_start, old_len, new_start, new_len)| {
                        let mut builder = HunkBuilder {
                            header,
                            old_start,
                            old_len,
                            new_start,
                            new_len,
                            old: old_start,
                            new: new_start,
                            lines: Vec::new(),
                            raw: Vec::new(),
                        };
                        builder.raw.push(line.to_string());
                        builder
                    },
                );
                continue;
            }
            let (kind, text, old, new) = match line.chars().next() {
                Some('+') => (LineKind::Added, &line[1..], None, Some(builder.new)),
                Some('-') => (LineKind::Removed, &line[1..], Some(builder.old), None),
                Some('\\') => (LineKind::Meta, line, None, None),
                _ => (
                    LineKind::Context,
                    line.strip_prefix(' ').unwrap_or(line),
                    Some(builder.old),
                    Some(builder.new),
                ),
            };
            match kind {
                LineKind::Added => builder.new += 1,
                LineKind::Removed => builder.old += 1,
                LineKind::Context => {
                    builder.old += 1;
                    builder.new += 1;
                }
                _ => {}
            }
            builder.lines.push(DiffLine {
                kind,
                old,
                new,
                cells: display_cells(text),
                text: text.to_string(),
            });
            builder.raw.push(line.to_string());
            continue;
        }
        if line.starts_with("@@") {
            hunk =
                parse_hunk_header(line).map(|(header, old_start, old_len, new_start, new_len)| {
                    let mut builder = HunkBuilder {
                        header,
                        old_start,
                        old_len,
                        new_start,
                        new_len,
                        old: old_start,
                        new: new_start,
                        lines: Vec::new(),
                        raw: vec![line.to_string()],
                    };
                    builder.raw.clear();
                    builder
                });
            // The header itself is added to `raw` when the first body line arrives;
            // keep it here so an empty hunk still rebuilds.
            if let Some(builder) = hunk.as_mut() {
                builder.raw.push(line.to_string());
            }
        } else if let Some(rest) = line.strip_prefix("+++ ") {
            current.header.push(line.to_string());
            current.path = strip_prefix_path(rest).to_string();
        } else if let Some(rest) = line.strip_prefix("--- ") {
            current.header.push(line.to_string());
            current.old_path = Some(strip_prefix_path(rest).to_string());
        } else if line.starts_with("Binary files ") || line == "GIT binary patch" {
            current.is_binary = true;
            current.header.push(line.to_string());
        } else {
            current.header.push(line.to_string());
        }
    }
    if let Some(mut current) = file.take() {
        if let Some(builder) = hunk.take() {
            flush_hunk(&mut current, builder);
        }
        document.files.push(current);
    }
    document
}

fn path_from_header(line: &str) -> Option<String> {
    let rest = line.strip_prefix("diff --git ")?;
    let mut parts = rest.split_whitespace();
    let a = parts.next()?;
    let b = parts.next().unwrap_or(a);
    Some(
        b.strip_prefix("b/")
            .or_else(|| a.strip_prefix("a/"))
            .unwrap_or(b)
            .to_string(),
    )
}

fn strip_prefix_path(value: &str) -> &str {
    // `+++ b/src/x.rs` or `--- a/src/x.rs`; `/dev/null` stays as is.
    let value = value.split('\t').next().unwrap_or(value).trim();
    value
        .strip_prefix("b/")
        .or_else(|| value.strip_prefix("a/"))
        .unwrap_or(value)
}

fn parse_hunk_header(line: &str) -> Option<(String, u32, u32, u32, u32)> {
    let rest = line.strip_prefix("@@")?;
    let mut parts = rest.split_whitespace();
    let old = parts.next()?.strip_prefix('-')?;
    let new = parts.next()?.strip_prefix('+')?;
    let range = |text: &str| -> Option<(u32, u32)> {
        let mut pieces = text.split(',');
        let start = pieces.next()?.parse().ok()?;
        let len = pieces.next().map_or(Some(1), |len| len.parse().ok())?;
        Some((start, len))
    };
    let (old_start, old_len) = range(old)?;
    let (new_start, new_len) = range(new)?;
    Some((line.to_string(), old_start, old_len, new_start, new_len))
}

fn display_cells(text: &str) -> u32 {
    let mut column = 0u32;
    for ch in text.chars() {
        if ch == '\t' {
            column += 4 - (column % 4);
        } else {
            column += UnicodeWidthChar::width(ch).unwrap_or(0) as u32;
        }
    }
    column
}

/// A run of unchanged lines that can be folded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Gap {
    /// First line index in `hunk.lines`.
    pub start: usize,
    pub len: usize,
}

/// Context runs longer than `min` lines, per hunk.
pub fn context_gaps(hunk: &DiffHunk, min: usize) -> Vec<Gap> {
    let mut gaps = Vec::new();
    let mut index = 0;
    while index < hunk.lines.len() {
        if hunk.lines[index].kind != LineKind::Context {
            index += 1;
            continue;
        }
        let start = index;
        while index < hunk.lines.len() && hunk.lines[index].kind == LineKind::Context {
            index += 1;
        }
        if index - start > min {
            gaps.push(Gap {
                start,
                len: index - start,
            });
        }
    }
    gaps
}

#[cfg(test)]
mod tests {
    use super::*;

    const PATCH: &str = "commit message is ignored\ndiff --git a/src/a.rs b/src/a.rs\nindex 1..2 100644\n--- a/src/a.rs\n+++ b/src/a.rs\n@@ -1,3 +1,4 @@\n one\n-two\n+three\n+four\n five\ndiff --git a/img.png b/img.png\nindex 3..4 100644\nBinary files a/img.png and b/img.png differ\n";

    #[test]
    fn parses_files_hunks_and_both_sides() {
        let document = parse(PATCH);
        assert_eq!(document.files.len(), 2);
        let file = &document.files[0];
        assert_eq!(file.path, "src/a.rs");
        assert_eq!(file.hunks.len(), 1);
        let hunk = &file.hunks[0];
        assert_eq!(
            (hunk.old_start, hunk.old_len, hunk.new_start, hunk.new_len),
            (1, 3, 1, 4)
        );
        assert_eq!(hunk.lines.len(), 5);
        assert_eq!((hunk.lines[0].old, hunk.lines[0].new), (Some(1), Some(1)));
        assert_eq!((hunk.lines[1].old, hunk.lines[1].new), (Some(2), None));
        assert_eq!((hunk.lines[2].old, hunk.lines[2].new), (None, Some(2)));
        assert_eq!((hunk.lines[4].old, hunk.lines[4].new), (Some(3), Some(4)));
        assert!(document.files[1].is_binary);
    }

    #[test]
    fn hunk_patch_rebuilds_file_header_plus_hunk() {
        let document = parse(PATCH);
        let patch = &document.files[0].hunks[0].patch;
        assert!(patch.starts_with("diff --git a/src/a.rs b/src/a.rs\n"));
        assert!(patch.contains("@@ -1,3 +1,4 @@"));
        assert!(patch.contains("-two\n+three\n+four\n"));
        assert!(!patch.contains("img.png"));
    }

    #[test]
    fn tabs_expand_to_four_column_stops() {
        let document = parse("diff --git a/x b/x\n--- a/x\n+++ b/x\n@@ -1 +1 @@\n-\tab\n+\tcd\n");
        // Tab at column 0 -> 4, then two narrow chars.
        assert_eq!(document.files[0].hunks[0].lines[0].cells, 6);
    }

    #[test]
    fn context_gaps_find_long_unchanged_runs() {
        let document = parse(
            "diff --git a/x b/x\n--- a/x\n+++ b/x\n@@ -1,8 +1,8 @@\n a\n b\n c\n d\n-e\n+f\n g\n h\n",
        );
        // Leading run [0, 3] is 4 lines: only folded with min < 4.
        let hunk = &document.files[0].hunks[0];
        assert_eq!(context_gaps(hunk, 2), vec![Gap { start: 0, len: 4 }]);
        assert!(context_gaps(hunk, 4).is_empty());
    }
}
