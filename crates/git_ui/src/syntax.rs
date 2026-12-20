//! Background syntax highlighting for diff lines.
//!
//! Highlighting only the diff lines loses context (a multi-line comment or
//! string that starts in an unchanged line), so each hunk's old and new side is
//! reconstructed as full text, highlighted once, and split back per line.

use lang::{HighlightKind, HighlightSpan, IncrementalHighlighter};
use std::collections::HashMap;
use std::ops::Range;
use std::path::{Path, PathBuf};

/// Per-line highlight spans for one file patch (keys are line numbers).
#[derive(Debug, Default, Clone)]
pub struct DiffSyntax {
    pub path: PathBuf,
    pub patch_hash: u64,
    pub old: HashMap<usize, Vec<(Range<usize>, HighlightKind)>>,
    pub new: HashMap<usize, Vec<(Range<usize>, HighlightKind)>>,
}

impl DiffSyntax {
    pub fn old_line(&self, number: Option<u32>) -> &[(Range<usize>, HighlightKind)] {
        number
            .and_then(|number| self.old.get(&(number as usize)))
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    pub fn new_line(&self, number: Option<u32>) -> &[(Range<usize>, HighlightKind)] {
        number
            .and_then(|number| self.new.get(&(number as usize)))
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }
}

/// Highlight every hunk of the first file in `patch`.
pub fn compute(path: &Path, patch: &str, patch_hash: u64) -> DiffSyntax {
    let document = diff_view::parse(patch);
    let mut syntax = DiffSyntax {
        path: path.to_path_buf(),
        patch_hash,
        ..DiffSyntax::default()
    };
    let Some(file) = document.files.first() else {
        return syntax;
    };
    for hunk in &file.hunks {
        // Old side: context + removed lines, in file order.
        let old: Vec<&diff_view::DiffLine> = hunk
            .lines
            .iter()
            .filter(|line| line.old.is_some())
            .collect();
        if !old.is_empty() {
            let text = old
                .iter()
                .map(|line| line.text.as_str())
                .collect::<Vec<_>>()
                .join("\n");
            if let Some(highlighter) = IncrementalHighlighter::for_path(path) {
                let spans = highlight(&text, highlighter);
                for (line, spans) in old.iter().zip(spans) {
                    if let Some(number) = line.old {
                        syntax.old.insert(number as usize, spans);
                    }
                }
            }
        }
        // New side: context + added lines.
        let new: Vec<&diff_view::DiffLine> = hunk
            .lines
            .iter()
            .filter(|line| line.new.is_some())
            .collect();
        if !new.is_empty() {
            let text = new
                .iter()
                .map(|line| line.text.as_str())
                .collect::<Vec<_>>()
                .join("\n");
            if let Some(highlighter) = IncrementalHighlighter::for_path(path) {
                let spans = highlight(&text, highlighter);
                for (line, spans) in new.iter().zip(spans) {
                    if let Some(number) = line.new {
                        syntax.new.insert(number as usize, spans);
                    }
                }
            }
        }
    }
    syntax
}

fn highlight(
    text: &str,
    mut highlighter: IncrementalHighlighter,
) -> Vec<Vec<(Range<usize>, HighlightKind)>> {
    highlighter.reparse_full(text);
    let spans = highlighter.spans(text, 0..text.len());
    split_spans(text, &spans)
}

/// Distribute full-text spans over lines (clipping spans that cross lines).
pub fn split_spans(text: &str, spans: &[HighlightSpan]) -> Vec<Vec<(Range<usize>, HighlightKind)>> {
    let mut result = Vec::new();
    if text.is_empty() {
        return result;
    }
    let mut offset = 0;
    let mut first_span = 0;
    for raw in text.split('\n') {
        let start = offset;
        let end = start + raw.len();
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
        result.push(line_spans);
        offset = end + 1;
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spans_are_clipped_per_line() {
        let text = "a /* x\ny */ b\nc";
        let spans = vec![
            HighlightSpan {
                range: 2..11,
                kind: HighlightKind::Comment,
            },
            HighlightSpan {
                range: 14..15,
                kind: HighlightKind::Keyword,
            },
        ];
        let split = split_spans(text, &spans);
        assert_eq!(split[0], vec![(2..6, HighlightKind::Comment)]);
        assert_eq!(split[1], vec![(0..4, HighlightKind::Comment)]);
        assert_eq!(split[2], vec![(0..1, HighlightKind::Keyword)]);
    }

    #[test]
    fn computes_rust_spans_for_both_sides() {
        let patch = "diff --git a/x.rs b/x.rs\n--- a/x.rs\n+++ b/x.rs\n@@ -1,2 +1,2 @@\n fn main() {\n-    let x = 1;\n+    let y = \"hi\";\n";
        let syntax = compute(Path::new("x.rs"), patch, 7);
        assert!(syntax
            .old_line(Some(2))
            .iter()
            .any(|(_, kind)| *kind == HighlightKind::Number));
        assert!(syntax
            .new_line(Some(2))
            .iter()
            .any(|(_, kind)| *kind == HighlightKind::String));
    }
}
