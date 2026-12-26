//! Grammar-aware newline planning (FEATURES §4 "tree-sitter indent/bracket queries").
//!
//! [`newline_plan`] answers "what should Enter insert at this offset": the inserted text
//! (newline + indentation), where the caret lands inside it, and how many bytes after the
//! caret to remove (trailing whitespace of a suffix outdent). `None` means the language has
//! no grammar/query and the caller keeps its plain-text fallback.
//!
//! Queries (`crates/lang/queries/indent/*.scm`) capture four roles: `@indent` / `@outdent`
//! structural tokens (brackets, CMake/SQL keywords) forming a stack, `@construct` named nodes
//! (Python `if_statement`, Ruby `if`, YAML pairs), and `@branch` closing keywords (`else`,
//! `elsif`, `end`, …). Three plans, in order:
//!
//! 1. **split bracket** — Enter between an empty pair splits it over two lines (`foo(|)`);
//! 2. **suffix outdent** — Enter before a closing token (`}`) or branch keyword (`else`)
//!    aligns that token with its opener/construct instead of the body indentation;
//! 3. **normal indent** — every active construct plus every active stack entry adds one
//!    `tab_size` level on top of the outermost active context's start-line indentation; with
//!    nothing active the caret line's own indentation is preserved. A construct stays active
//!    right after its end while it is still *open* (a trailing `:`/`then`/`do`, or a missing
//!    zero-width closer such as Ruby's `end`), which is exactly the moment Enter follows the
//!    header line.
//!
//! Dockerfile and Make need no query file (line-continuation / plain preservation); Markdown
//! and languages without a grammar return `None`.

use crate::brackets::{collect_tokens, floor_boundary, pair_indices, BracketToken};
use crate::{grammar, parse_text, LanguageId};
use std::collections::{hash_map::Entry, HashMap};
use std::ops::Range;
use std::sync::{Arc, Mutex, OnceLock};
use tree_sitter::StreamingIterator as _;

/// One newline insertion. `insert` is placed over `[caret, caret + remove_after)`; the caret
/// ends at `caret` bytes into the inserted text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewlinePlan {
    pub insert: String,
    pub caret: usize,
    pub remove_after: usize,
}

/// What a capture in the `.scm` query means to the planner. Unknown names are inert.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CaptureRole {
    /// Structural opener token: pushes one stack level.
    Indent,
    /// Structural closer token: pops one stack level (and aligns a suffix).
    Outdent,
    /// Named construct node (e.g. `if_statement`): one level while it spans the caret.
    Construct,
    /// Closing keyword (`else`, `end`, …): aligns a suffix with its construct.
    Branch,
    /// Reserved; contributes nothing.
    Ephemeral,
}

fn role_for(name: &str) -> CaptureRole {
    match name {
        "indent" => CaptureRole::Indent,
        "outdent" => CaptureRole::Outdent,
        "construct" => CaptureRole::Construct,
        "branch" => CaptureRole::Branch,
        _ => CaptureRole::Ephemeral,
    }
}

struct CompiledQuery {
    query: tree_sitter::Query,
    /// Role per capture index (aligned with `query.capture_names()`).
    roles: Vec<CaptureRole>,
}

static QUERIES: OnceLock<Mutex<HashMap<LanguageId, Option<Arc<CompiledQuery>>>>> = OnceLock::new();

fn query_source(language: LanguageId) -> Option<&'static str> {
    Some(match language {
        LanguageId::Rust => include_str!("../queries/indent/rust.scm"),
        LanguageId::JavaScript => include_str!("../queries/indent/javascript.scm"),
        LanguageId::TypeScript | LanguageId::Tsx => {
            include_str!("../queries/indent/typescript.scm")
        }
        LanguageId::Python => include_str!("../queries/indent/python.scm"),
        LanguageId::Go => include_str!("../queries/indent/go.scm"),
        LanguageId::Json => include_str!("../queries/indent/json.scm"),
        LanguageId::Yaml => include_str!("../queries/indent/yaml.scm"),
        LanguageId::Toml => include_str!("../queries/indent/toml.scm"),
        LanguageId::Html => include_str!("../queries/indent/html.scm"),
        LanguageId::Css => include_str!("../queries/indent/css.scm"),
        LanguageId::Bash => include_str!("../queries/indent/bash.scm"),
        LanguageId::C => include_str!("../queries/indent/c.scm"),
        #[cfg(feature = "lang-cpp")]
        LanguageId::Cpp => include_str!("../queries/indent/cpp.scm"),
        LanguageId::Java => include_str!("../queries/indent/java.scm"),
        #[cfg(feature = "lang-ruby")]
        LanguageId::Ruby => include_str!("../queries/indent/ruby.scm"),
        #[cfg(feature = "lang-php")]
        LanguageId::Php => include_str!("../queries/indent/php.scm"),
        #[cfg(feature = "lang-sql")]
        LanguageId::Sql => include_str!("../queries/indent/sql.scm"),
        LanguageId::Lua => include_str!("../queries/indent/lua.scm"),
        #[cfg(feature = "lang-elixir")]
        LanguageId::Elixir => include_str!("../queries/indent/elixir.scm"),
        #[cfg(feature = "lang-zig")]
        LanguageId::Zig => include_str!("../queries/indent/zig.scm"),
        LanguageId::CMake => include_str!("../queries/indent/cmake.scm"),
        LanguageId::Protobuf => include_str!("../queries/indent/protobuf.scm"),
        LanguageId::GraphQl => include_str!("../queries/indent/graphql.scm"),
        // Dockerfile / Make are planned without a query file; Markdown has no grammar.
        _ => return None,
    })
}

/// Compile (once per language) and cache the query. `None` without a query file or on a
/// query that does not compile (the language then keeps the plain-text fallback).
fn compiled_query(
    language: LanguageId,
    ts_language: &tree_sitter::Language,
) -> Option<Arc<CompiledQuery>> {
    let cache = QUERIES.get_or_init(|| Mutex::new(HashMap::new()));
    let Ok(mut guard) = cache.lock() else {
        return None;
    };
    match guard.entry(language) {
        Entry::Occupied(entry) => entry.get().clone(),
        Entry::Vacant(entry) => {
            let compiled =
                query_source(language).and_then(|source| {
                    match tree_sitter::Query::new(ts_language, source) {
                        Ok(query) => {
                            let roles = query
                                .capture_names()
                                .iter()
                                .map(|name| role_for(name))
                                .collect();
                            Some(Arc::new(CompiledQuery { query, roles }))
                        }
                        Err(error) => {
                            eprintln!(
                                "{} indent query failed (plain-text fallback): {error}",
                                language.canonical_id()
                            );
                            None
                        }
                    }
                });
            entry.insert(compiled).clone()
        }
    }
}

/// Every capture the query produced over one parse, ready for per-offset evaluation.
#[derive(Default)]
struct Captures {
    /// Structural events `(token range, is_indent)`, source order, deduped. Same-range
    /// captures apply the outdent before the indent (CMake `elseif` has both).
    structural: Vec<(Range<usize>, bool)>,
    /// Construct node ranges with their open/closed state at parse time.
    constructs: Vec<(Range<usize>, bool)>,
    /// Non-empty branch tokens (`else`, `end`, …) in source order.
    branches: Vec<Range<usize>>,
    /// Non-empty outdent tokens (`}`, `endif`, …) in source order.
    outdents: Vec<Range<usize>>,
}

fn collect_captures(tree: &tree_sitter::Tree, text: &str, compiled: &CompiledQuery) -> Captures {
    let mut cursor = tree_sitter::QueryCursor::new();
    let mut matches = cursor.matches(&compiled.query, tree.root_node(), text.as_bytes());
    let mut captures = Captures::default();
    while let Some(match_) = matches.next() {
        for capture in match_.captures().iter() {
            let Some(role) = compiled.roles.get(capture.index as usize).copied() else {
                continue;
            };
            let node = capture.node;
            let range = node.byte_range();
            match role {
                CaptureRole::Indent => {
                    // HTML void tags (<br>, <img>, …) never open a level.
                    if node.kind() == "start_tag" && is_void_tag(node, text) {
                        continue;
                    }
                    captures.structural.push((range, true));
                }
                CaptureRole::Outdent => {
                    captures.structural.push((range.clone(), false));
                    if range.end > range.start {
                        captures.outdents.push(range);
                    }
                }
                CaptureRole::Construct => {
                    let open = construct_is_open(node, text);
                    captures.constructs.push((range, open));
                }
                CaptureRole::Branch => {
                    if range.end > range.start {
                        captures.branches.push(range);
                    }
                }
                CaptureRole::Ephemeral => {}
            }
        }
    }
    // Dedup (one token can be captured by several patterns) keeping source order.
    captures
        .structural
        .sort_by_key(|(range, is_indent)| (range.start, range.end, u8::from(*is_indent)));
    captures.structural.dedup();
    captures
        .constructs
        .sort_by_key(|(range, open)| (range.start, range.end, u8::from(*open)));
    captures.constructs.dedup();
    captures
        .branches
        .sort_by_key(|range| (range.start, range.end));
    captures.branches.dedup();
    captures
        .outdents
        .sort_by_key(|range| (range.start, range.end));
    captures.outdents.dedup();
    captures
}

const VOID_TAGS: &[&str] = &[
    "area", "base", "br", "col", "embed", "hr", "img", "input", "link", "meta", "param", "source",
    "track", "wbr",
];

/// Does this `start_tag` wrap a void element (`<br>` has no `</br>` and opens no level)?
fn is_void_tag(node: tree_sitter::Node, text: &str) -> bool {
    let mut cursor = node.walk();
    let mut children = node.children(&mut cursor);
    children.any(|child| {
        child.kind() == "tag_name"
            && child
                .utf8_text(text.as_bytes())
                .map(|name| VOID_TAGS.contains(&name.to_ascii_lowercase().as_str()))
                .unwrap_or(false)
    })
}

/// A construct is "open" when it visibly continues right after its own end: the last
/// non-whitespace character is an opener (`{[(:-`, `>` for HTML tags), the text ends on a
/// trailing opener keyword (`then` / `do` / `else` / `in`), or its subtree carries a missing
/// zero-width closer (`end`, `fi`, `done`, `esac`, SQL `keyword_end`).
fn construct_is_open(node: tree_sitter::Node, text: &str) -> bool {
    let range = node.byte_range();
    let Some(body) = text.get(range.start..range.end) else {
        return false;
    };
    let trimmed = body.trim_end();
    if let Some(ch) = trimmed.chars().next_back() {
        if matches!(ch, '{' | '[' | '(' | ':' | '-' | '>') {
            return true;
        }
    }
    if let Some(word) = last_word(trimmed) {
        if matches!(word.as_str(), "then" | "do" | "else" | "in") {
            return true;
        }
    }
    has_missing_closer(node)
}

/// The final identifier-like word of `text`, case-preserved (callers compare lowercase).
fn last_word(text: &str) -> Option<String> {
    let mut word = String::new();
    for ch in text.chars().rev() {
        if ch.is_alphanumeric() || ch == '_' {
            word.push(ch);
        } else if !word.is_empty() {
            break;
        }
    }
    let word = word.chars().rev().collect::<String>();
    (!word.is_empty()).then_some(word)
}

fn has_missing_closer(node: tree_sitter::Node) -> bool {
    if node.is_missing() {
        return matches!(node.kind(), "end" | "fi" | "done" | "esac" | "keyword_end");
    }
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        if has_missing_closer(child) {
            return true;
        }
    }
    false
}

impl Captures {
    /// Constructs active at `offset`: strictly spanning it, or ending at/just before it
    /// (only spaces/tabs in between) while still open.
    fn active_constructs<'a>(&'a self, text: &str, offset: usize) -> Vec<&'a (Range<usize>, bool)> {
        self.constructs
            .iter()
            .filter(|(range, open)| {
                if range.start < offset && offset < range.end {
                    true
                } else if offset >= range.end && *open {
                    text.get(range.end..offset)
                        .is_some_and(|gap| gap.bytes().all(|byte| byte == b' ' || byte == b'\t'))
                } else {
                    false
                }
            })
            .collect()
    }

    /// The structural stack left after processing every non-empty event with
    /// `range.end <= offset`. Zero-width tokens (a missing closer the parser recovered)
    /// never participate: they would close a level that is still being typed.
    fn active_stack(&self, offset: usize) -> Vec<Range<usize>> {
        let mut stack = Vec::new();
        for (range, is_indent) in &self.structural {
            if range.end > offset || range.is_empty() {
                continue;
            }
            if *is_indent {
                stack.push(range.clone());
            } else {
                stack.pop();
            }
        }
        stack
    }
}

/// Plans for every caret offset with one parse and one query run. All entries are `Some`
/// when the language participates (a plan always exists); all `None` when it does not.
pub fn newline_plans(
    text: &str,
    language: LanguageId,
    offsets: &[usize],
    tab_size: usize,
) -> Vec<Option<NewlinePlan>> {
    if offsets.is_empty() {
        return Vec::new();
    }
    // Languages planned without a query file.
    if language == LanguageId::Make {
        return offsets
            .iter()
            .map(|&offset| Some(plain_plan(text, offset, tab_size, false)))
            .collect();
    }
    if language == LanguageId::Dockerfile {
        return offsets
            .iter()
            .map(|&offset| Some(plain_plan(text, offset, tab_size, true)))
            .collect();
    }
    let Some(grammar) = grammar(language) else {
        return vec![None; offsets.len()];
    };
    let Some(tree) = parse_text(&grammar.language, text) else {
        return vec![None; offsets.len()];
    };
    let Some(compiled) = compiled_query(language, &grammar.language) else {
        return vec![None; offsets.len()];
    };
    let captures = collect_captures(&tree, text, &compiled);
    let tokens = collect_tokens(tree.root_node(), text);
    let pairs = pair_indices(&tokens);
    offsets
        .iter()
        .map(|&offset| Some(plan_at(text, offset, &captures, &tokens, &pairs, tab_size)))
        .collect()
}

/// Plan for one caret. `None` when the language has no grammar/query (plain-text fallback).
pub fn newline_plan(
    text: &str,
    language: LanguageId,
    offset: usize,
    tab_size: usize,
) -> Option<NewlinePlan> {
    newline_plans(text, language, &[offset], tab_size)
        .into_iter()
        .next()
        .flatten()
}

fn plan_at(
    text: &str,
    offset: usize,
    captures: &Captures,
    tokens: &[BracketToken],
    pairs: &[Option<usize>],
    tab_size: usize,
) -> NewlinePlan {
    let offset = floor_boundary(text, offset);
    split_bracket(text, offset, tokens, pairs, tab_size)
        .or_else(|| suffix_outdent(text, offset, captures))
        .unwrap_or_else(|| normal_indent(text, offset, captures, tab_size))
}

/// Enter between an empty pair: `foo(|)` → `foo(\n    |\n)`. Only when the matching closer
/// follows on the same row with nothing but spaces/tabs in between (removed).
fn split_bracket(
    text: &str,
    offset: usize,
    tokens: &[BracketToken],
    pairs: &[Option<usize>],
    tab_size: usize,
) -> Option<NewlinePlan> {
    let index = tokens
        .iter()
        .position(|token| token.is_open() && token.range.end == offset)?;
    let closer_index = pairs.get(index).copied().flatten()?;
    let closer = tokens[closer_index].clone();
    if closer.range.start < offset
        || !text[offset..closer.range.start]
            .bytes()
            .all(|byte| byte == b' ' || byte == b'\t')
    {
        return None;
    }
    let outer = leading_ws_before_caret(text, offset);
    let inner = format!("{outer}{}", " ".repeat(tab_size));
    Some(NewlinePlan {
        insert: format!("\n{inner}\n{outer}"),
        caret: 1 + inner.len(),
        remove_after: closer.range.start - offset,
    })
}

/// Enter before a closing token or branch keyword: that token moves to its opener's /
/// construct's start-line indentation and the whitespace the caret skipped is removed.
fn suffix_outdent(text: &str, offset: usize, captures: &Captures) -> Option<NewlinePlan> {
    let rest = text.get(offset..)?;
    let spaces = rest
        .bytes()
        .take_while(|byte| *byte == b' ' || *byte == b'\t')
        .count();
    let token_start = offset + spaces;
    // Structural closer (`}`): align with the innermost open structural opener.
    if captures
        .outdents
        .iter()
        .any(|range| range.start == token_start && range.end > range.start)
    {
        if let Some(opener) = captures.active_stack(offset).last() {
            return Some(align_plan(text, opener.start, spaces));
        }
    }
    // Branch keyword (`else`, `end`, …): align with the innermost enclosing construct,
    // falling back to the structural stack top.
    let is_branch = captures
        .branches
        .iter()
        .any(|range| range.start == token_start && range.end > range.start);
    if is_branch {
        let start = captures
            .active_constructs(text, offset)
            .iter()
            .map(|(range, _)| range.start)
            .max()
            .or_else(|| {
                captures
                    .active_stack(offset)
                    .last()
                    .map(|range| range.start)
            });
        if let Some(start) = start {
            return Some(align_plan(text, start, spaces));
        }
    }
    None
}

/// A newline that aligns with `context_start`'s line (the opener or construct start).
fn align_plan(text: &str, context_start: usize, remove_after: usize) -> NewlinePlan {
    let indent = leading_ws_of_line(text, context_start);
    NewlinePlan {
        insert: format!("\n{indent}"),
        caret: 1 + indent.len(),
        remove_after,
    }
}

fn normal_indent(text: &str, offset: usize, captures: &Captures, tab_size: usize) -> NewlinePlan {
    let constructs = captures.active_constructs(text, offset);
    let stack = captures.active_stack(offset);
    let levels = constructs.len() + stack.len();
    let indent = if levels == 0 {
        // Nothing active: keep the caret line's own indentation.
        leading_ws_before_caret(text, offset).to_string()
    } else {
        let outermost = constructs
            .iter()
            .map(|(range, _)| range.start)
            .chain(stack.iter().map(|range| range.start))
            .min()
            .expect("levels > 0 guarantees a context");
        let mut indent = leading_ws_of_line(text, outermost).to_string();
        indent.push_str(&" ".repeat(tab_size * levels));
        indent
    };
    NewlinePlan {
        insert: format!("\n{indent}"),
        caret: 1 + indent.len(),
        remove_after: 0,
    }
}

/// Dockerfile / Make: preserve the caret line's indentation; Dockerfile adds one level after
/// a trailing `\` line continuation.
fn plain_plan(text: &str, offset: usize, tab_size: usize, continuation_aware: bool) -> NewlinePlan {
    let offset = floor_boundary(text, offset);
    let mut indent = leading_ws_before_caret(text, offset).to_string();
    let continues = continuation_aware
        && text[line_start(text, offset)..offset]
            .trim_end()
            .ends_with('\\');
    if continues {
        indent.push_str(&" ".repeat(tab_size));
    }
    NewlinePlan {
        insert: format!("\n{indent}"),
        caret: 1 + indent.len(),
        remove_after: 0,
    }
}

fn line_start(text: &str, offset: usize) -> usize {
    text[..offset]
        .rfind('\n')
        .map(|position| position + 1)
        .unwrap_or(0)
}

/// The leading spaces/tabs of the line containing `offset`.
fn leading_ws_of_line(text: &str, offset: usize) -> &str {
    let start = line_start(text, offset);
    let take = text[start..]
        .bytes()
        .take_while(|byte| *byte == b' ' || *byte == b'\t')
        .count();
    &text[start..start + take]
}

/// The leading spaces/tabs of the caret line, stopped at the caret or the first content.
fn leading_ws_before_caret(text: &str, offset: usize) -> &str {
    let start = line_start(text, offset);
    let take = text[start..offset]
        .bytes()
        .take_while(|byte| *byte == b' ' || *byte == b'\t')
        .count();
    &text[start..start + take]
}
