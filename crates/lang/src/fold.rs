//! Tree-sitter fold ranges: syntax-aware fold candidates for the editor.
//!
//! The folding model itself lives in `editor_core` (`FoldRange` / `FoldState`);
//! this module only answers "which line spans would this grammar fold?" so a
//! view with a real grammar can prefer syntax over the plain-text heuristic.
//!
//! A node is foldable when it spans several lines and either
//! - starts with an opening bracket (`{`, `[`, `(`) as its first token, or
//! - is a multi-line comment or string (there is no statement structure there,
//!   but folding it is still useful).

use crate::{grammar, LanguageId};
use std::ops::Range;

/// Foldable row spans `[start_row, end_row)` for `text` parsed as `extension`.
/// Empty when the extension has no grammar (the caller then keeps the
/// heuristic ranges) or the text does not parse.
pub fn fold_ranges(text: &str, language: LanguageId) -> Vec<Range<usize>> {
    let Some(grammar) = grammar(language) else {
        return Vec::new();
    };
    let mut parser = tree_sitter::Parser::new();
    if parser.set_language(&grammar.language).is_err() {
        return Vec::new();
    }
    let Some(tree) = parser.parse(text, None) else {
        return Vec::new();
    };
    let mut ranges = Vec::new();
    collect(tree.root_node(), &mut ranges);
    ranges.sort_unstable_by_key(|range| (range.start, range.end));
    ranges.dedup();
    ranges
}

fn collect(node: tree_sitter::Node, ranges: &mut Vec<Range<usize>>) {
    let start = node.start_position().row;
    let end = node.end_position().row;
    if end > start && is_foldable(node) {
        ranges.push(start..end + 1);
    }
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        collect(child, ranges);
    }
}

fn is_foldable(node: tree_sitter::Node) -> bool {
    let kind = node.kind();
    if kind.contains("comment") || kind.contains("string") {
        return true;
    }
    let mut cursor = node.walk();
    let starts_with_bracket = node
        .children(&mut cursor)
        .find(|child| !child.is_extra())
        .is_some_and(|first| matches!(first.kind(), "{" | "[" | "("));
    starts_with_bracket
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rust_blocks_are_folded() {
        let text = "fn main() {\n    let x = 1;\n    if x > 0 {\n        x += 1;\n    }\n}\n";
        let ranges = fold_ranges(text, LanguageId::Rust);
        assert!(ranges.contains(&(0..6)), "function block: {ranges:?}");
        assert!(ranges.contains(&(2..5)), "if block: {ranges:?}");
    }

    #[test]
    fn json_objects_and_arrays_are_folded() {
        let text = "{\n  \"a\": [\n    1\n  ]\n}\n";
        let ranges = fold_ranges(text, LanguageId::Json);
        assert!(ranges.contains(&(0..5)), "object: {ranges:?}");
        assert!(ranges.contains(&(1..4)), "array: {ranges:?}");
    }

    #[test]
    fn single_line_containers_are_not_ranges() {
        let ranges = fold_ranges("fn a() { b(); }\n", LanguageId::Rust);
        assert!(ranges.is_empty(), "{ranges:?}");
    }

    #[test]
    fn languages_without_a_grammar_have_no_ranges() {
        assert!(fold_ranges("hello {\nworld\n}", LanguageId::Markdown).is_empty());
    }
}
