//! Split the highlighting of the full text line by line (a pure function computed on a background thread).
//!
//! Analyzing only the diff lines loses context and breaks coloring (multi-line comments or strings that start mid-line),
//! so pass the **full text** of both the old and new sides through the existing `lang` highlighter and distribute the result to the lines.

use lang::{HighlightKind, HighlightSpan, IncrementalHighlighter};
use std::ops::Range;
use std::path::Path;

/// A full text split into lines (the line body and the color type for each byte range within the line).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HighlightedText {
    /// The line body (without newline or CR).
    pub lines: Vec<String>,
    /// Same index as `lines`, with the in-line byte range + type (non-overlapping, ascending).
    pub spans: Vec<Vec<(Range<usize>, HighlightKind)>>,
}

impl HighlightedText {
    /// Look up the body and colors by 1-based line number.
    pub fn line(&self, number: u32) -> Option<(&str, &[(Range<usize>, HighlightKind)])> {
        let index = (number as usize).checked_sub(1)?;
        let text = self.lines.get(index)?;
        let spans = self.spans.get(index).map(Vec::as_slice).unwrap_or(&[]);
        Some((text.as_str(), spans))
    }
}

/// Highlighting of the full text on the old and new sides (`None` for a side that could not be read).
#[derive(Clone, Debug, Default)]
pub struct FileSyntax {
    pub old: Option<HighlightedText>,
    pub new: Option<HighlightedText>,
}

/// Determine the language from the extension of `path`, highlight the full text, and split it into lines. If there is no matching language, return only the lines without colors.
pub fn highlight_text(path: &Path, text: &str) -> HighlightedText {
    let spans = IncrementalHighlighter::for_path(path)
        .map(|mut highlighter| {
            highlighter.reparse_full(text);
            highlighter.spans(text, 0..text.len())
        })
        .unwrap_or_default();
    split_highlights(text, &spans)
}

/// Split the spans of the full text (non-overlapping, ascending byte ranges) per line. Spans that cross lines (such as multi-line comments)
/// are clipped to each line's range.
pub fn split_highlights(text: &str, spans: &[HighlightSpan]) -> HighlightedText {
    let mut result = HighlightedText::default();
    if text.is_empty() {
        return result;
    }
    let body = text.strip_suffix('\n').unwrap_or(text);
    let mut offset = 0;
    let mut first_span = 0;
    for raw in body.split('\n') {
        let start = offset;
        let line = raw.strip_suffix('\r').unwrap_or(raw);
        let end = start + line.len();
        while first_span < spans.len() && spans[first_span].range.end <= start {
            first_span += 1;
        }
        let mut line_spans = Vec::new();
        for span in spans[first_span..]
            .iter()
            .take_while(|span| span.range.start < end)
        {
            let from = span.range.start.max(start) - start;
            let to = span.range.end.min(end) - start;
            if from < to {
                line_spans.push((from..to, span.kind));
            }
        }
        result.lines.push(line.to_string());
        result.spans.push(line_spans);
        offset = start + raw.len() + 1;
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spans_are_split_per_line_and_clipped() {
        let text = "a /* x\ny */ b\r\nc\n";
        let spans = vec![
            HighlightSpan {
                range: 2..11,
                kind: HighlightKind::Comment,
            },
            HighlightSpan {
                range: 15..16,
                kind: HighlightKind::Keyword,
            },
        ];
        let split = split_highlights(text, &spans);
        assert_eq!(split.lines, vec!["a /* x", "y */ b", "c"]);
        assert_eq!(split.spans[0], vec![(2..6, HighlightKind::Comment)]);
        assert_eq!(split.spans[1], vec![(0..4, HighlightKind::Comment)]);
        assert_eq!(split.spans[2], vec![(0..1, HighlightKind::Keyword)]);
        assert_eq!(split.line(2).map(|(text, _)| text), Some("y */ b"));
        assert_eq!(split.line(0), None);
    }

    #[test]
    fn rust_text_is_highlighted_per_line() {
        let highlighted =
            highlight_text(Path::new("x.rs"), "fn main() {\n    let s = \"hi\";\n}\n");
        assert_eq!(highlighted.lines.len(), 3);
        assert!(highlighted.spans[0]
            .iter()
            .any(|(range, kind)| *kind == HighlightKind::Keyword && *range == (0..2)));
        assert!(highlighted.spans[1]
            .iter()
            .any(|(_, kind)| *kind == HighlightKind::String));
        let plain = highlight_text(Path::new("notes.unknown"), "a\nb");
        assert_eq!(plain.lines, vec!["a", "b"]);
        assert!(plain.spans.iter().all(Vec::is_empty));
    }
}
