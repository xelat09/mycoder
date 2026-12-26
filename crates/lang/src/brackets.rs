//! Tree-sitter bracket matching (FEATURES §4 "tree-sitter indent/bracket queries").
//!
//! Matching runs over the parsed tree, so brackets inside comments and strings never
//! participate. Tokens are the grammar's own bracket leaves (`(` `)` `[` `]` `{` `}`),
//! collected in source order and stack-matched; unmatched tokens are ignored. [`bracket_match`]
//! answers "which pair is the caret adjacent to" for the editor's highlight/jump; the indent
//! planner reuses the same token collection for its split-bracket plan.

use crate::{grammar, parse_text, LanguageId};
use std::ops::Range;

/// Byte ranges of a matched bracket pair. `open` always starts before `close`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BracketMatch {
    pub open: Range<usize>,
    pub close: Range<usize>,
}

/// One bracket token found in the tree: a zero-child leaf holding a single bracket character.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct BracketToken {
    pub(crate) ch: char,
    pub(crate) range: Range<usize>,
}

impl BracketToken {
    pub(crate) fn is_open(&self) -> bool {
        matches!(self.ch, '(' | '[' | '{')
    }
}

fn is_bracket_byte(byte: u8) -> bool {
    matches!(byte, b'(' | b')' | b'[' | b']' | b'{' | b'}')
}

/// The pair around `offset` (the caret may touch either bracket of the pair). Parses only when
/// the caret is actually adjacent to a bracket; without a grammar or a match, `None`.
pub fn bracket_match(text: &str, language: LanguageId, offset: usize) -> Option<BracketMatch> {
    let offset = floor_boundary(text, offset);
    // Quick exit: no parse unless a bracket is at or right before the caret.
    let adjacent = text
        .as_bytes()
        .get(offset)
        .is_some_and(|&b| is_bracket_byte(b))
        || (offset > 0 && is_bracket_byte(text.as_bytes()[offset - 1]));
    if !adjacent {
        return None;
    }
    let grammar = grammar(language)?;
    let tree = parse_text(&grammar.language, text)?;
    let tokens = collect_tokens(tree.root_node(), text);
    let pairs = pair_indices(&tokens);
    // Prefer a token starting at the caret (`()` with the caret in between counts as the
    // closing bracket), falling back to one ending at the caret.
    let index = tokens
        .iter()
        .position(|token| token.range.start == offset)
        .or_else(|| tokens.iter().position(|token| token.range.end == offset))?;
    let other = pairs.get(index).copied().flatten()?;
    let (open, close) = if tokens[index].is_open() {
        (index, other)
    } else {
        (other, index)
    };
    Some(BracketMatch {
        open: tokens[open].range.clone(),
        close: tokens[close].range.clone(),
    })
}

/// Bracket tokens of the tree in source order. Subtrees of comments, strings, characters,
/// regexes and templates are skipped (their characters are text, not structure).
pub(crate) fn collect_tokens(node: tree_sitter::Node, text: &str) -> Vec<BracketToken> {
    let mut tokens = Vec::new();
    collect(node, text, &mut tokens);
    tokens
}

fn collect(node: tree_sitter::Node, text: &str, tokens: &mut Vec<BracketToken>) {
    if skipped_kind(node.kind()) {
        return;
    }
    if node.child_count() == 0 {
        let range = node.byte_range();
        if range.len() == 1 {
            if let Some(ch) = text[range.start..range.end].chars().next() {
                if matches!(ch, '(' | ')' | '[' | ']' | '{' | '}') {
                    tokens.push(BracketToken { ch, range });
                }
            }
        }
    }
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        collect(child, text, tokens);
    }
}

fn skipped_kind(kind: &str) -> bool {
    kind.contains("comment")
        || kind.contains("string")
        || kind.contains("char")
        || kind.contains("regex")
        || kind.contains("template")
}

/// For every token, the index of its matching counterpart (`None` for unmatched tokens).
/// A closer matches the nearest compatible opener on the stack; leftover openers and
/// closers stay unmatched.
pub(crate) fn pair_indices(tokens: &[BracketToken]) -> Vec<Option<usize>> {
    let mut pairs: Vec<Option<usize>> = vec![None; tokens.len()];
    let mut stack: Vec<usize> = Vec::new();
    for (index, token) in tokens.iter().enumerate() {
        if token.is_open() {
            stack.push(index);
            continue;
        }
        let closer = token.ch;
        let Some(position) = stack.iter().rposition(|&open| {
            matches!(
                (tokens[open].ch, closer),
                ('(', ')') | ('[', ']') | ('{', '}')
            )
        }) else {
            continue; // unmatched closer: ignored
        };
        let open = stack[position];
        pairs[open] = Some(index);
        pairs[index] = Some(open);
        stack.truncate(position); // everything inside was left unclosed: mismatches ignored
    }
    pairs
}

/// Floor `offset` to the buffer length and a char boundary.
pub(crate) fn floor_boundary(text: &str, mut offset: usize) -> usize {
    offset = offset.min(text.len());
    while offset > 0 && !text.is_char_boundary(offset) {
        offset -= 1;
    }
    offset
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rust_brackets_match_through_the_tree() {
        let text = "fn main() {\n    let a = (1 + 2);\n}\n";
        let paren = text.find('(').unwrap() + 1; // just after the `(` of `(1 + 2)`
        let matched = bracket_match(text, LanguageId::Rust, paren).expect("pair at the paren");
        assert_eq!(&text[matched.open.clone()], "(");
        assert_eq!(&text[matched.close.clone()], ")");
        // The caret before the closer matches the same pair from the other side.
        let mirrored = bracket_match(text, LanguageId::Rust, matched.close.start).unwrap();
        assert_eq!(mirrored, matched);
        // The function braces pair too.
        let brace = text.find('{').unwrap();
        let braces = bracket_match(text, LanguageId::Rust, brace).expect("pair at the brace");
        assert_eq!(&text[braces.open.clone()], "{");
        assert_eq!(&text[braces.close.clone()], "}");
    }

    #[test]
    fn brackets_inside_strings_and_comments_do_not_match() {
        // A `(` inside a string and a stray `)` in a comment: the string's paren has no token.
        let text = "let s = \"(\"; // )\nfn f() {}\n";
        let in_string = text.find("(\"").unwrap() + 1;
        assert_eq!(bracket_match(text, LanguageId::Rust, in_string), None);
        // The real pairs still match.
        let paren = text.find("fn f()").unwrap() + 4; // the `(` of `f()`
        assert!(bracket_match(text, LanguageId::Rust, paren).is_some());
    }

    #[test]
    fn caret_between_an_empty_pair_counts_as_the_closer() {
        let text = "fn f() {}\nfoo()";
        let between = text.len(); // right after `(`, before `)`
        let matched = bracket_match(text, LanguageId::Rust, between).expect("pair");
        assert_eq!(&text[matched.open.clone()], "(");
    }

    #[test]
    fn no_parse_without_a_bracket_at_the_caret_or_a_grammar() {
        let text = "let a = (1);\n";
        let middle = text.find("let").unwrap();
        assert_eq!(bracket_match(text, LanguageId::Rust, middle), None);
        // Markdown has no grammar at all.
        assert_eq!(bracket_match("(a)", LanguageId::Markdown, 1), None);
    }
}
