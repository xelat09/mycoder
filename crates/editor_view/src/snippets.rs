//! Snippets in the editor view: the built-in prefix tables, Tab expansion and
//! placeholder navigation.
//!
//! Parsing, expansion and range tracking live in `editor_core::snippet`
//! (GPUI-free). This module only decides *when* a snippet applies:
//!
//! - Tab with a matching prefix before the caret expands it (otherwise the normal
//!   indent behavior stays).
//! - While a session is live, Tab / Shift+Tab walk its tabstops and Escape leaves
//!   it. The current tabstop is a normal buffer selection, so the existing
//!   selection style shows it and typing replaces it.
//! - Nothing happens during IME composition (`marked_range`): Tab must never
//!   interrupt a conversion.
//!
//! User snippets (`~/.config/mycoder/snippets.json`) are not read yet: this crate
//! has no JSON dependency and no config loading. A follow-up lane needs
//! `serde`/`serde_json` in `editor_view` (or a loader in `settings`), a
//! `paths::config_dir()` lookup for the file, and a reload hook that merges the
//! user table into [`builtin_snippets`] keyed by language and prefix.

use super::*;
use editor_core::snippet::{Snippet, SnippetSession};
use lang::LanguageId;

// ── Built-in snippet tables (prefix, body) ──

const RUST: &[(&str, &str)] = &[
    ("fn", "fn ${1:name}(${2:args}) {\n    ${0}\n}"),
    ("impl", "impl ${1:Type} {\n    ${0}\n}"),
    ("struct", "struct ${1:Name} {\n    ${0}\n}"),
    ("enum", "enum ${1:Name} {\n    ${0}\n}"),
    ("match", "match ${1:value} {\n    ${2:pattern} => ${0},\n}"),
    ("for", "for ${1:item} in ${2:iter} {\n    ${0}\n}"),
    ("test", "#[test]\nfn ${1:name}() {\n    ${0}\n}"),
    ("mod", "mod ${1:name};\n"),
];

const TYPESCRIPT: &[(&str, &str)] = &[
    ("fn", "function ${1:name}(${2:params}) {\n    ${0}\n}"),
    (
        "afn",
        "const ${1:name} = async (${2:params}) => {\n    ${0}\n};",
    ),
    ("log", "console.log(${0});"),
    ("if", "if (${1:condition}) {\n    ${0}\n}"),
    ("for", "for (const ${1:item} of ${2:items}) {\n    ${0}\n}"),
    ("imp", "import ${1:thing} from \"${2:module}\";"),
    ("type", "type ${1:Name} = {\n    ${0}\n};"),
];

const JAVASCRIPT: &[(&str, &str)] = &[
    ("fn", "function ${1:name}(${2:params}) {\n    ${0}\n}"),
    ("log", "console.log(${0});"),
    ("if", "if (${1:condition}) {\n    ${0}\n}"),
    ("for", "for (const ${1:item} of ${2:items}) {\n    ${0}\n}"),
    ("imp", "import ${1:thing} from \"${2:module}\";"),
];

const PYTHON: &[(&str, &str)] = &[
    ("def", "def ${1:name}(${2:args}):\n    ${0}"),
    (
        "class",
        "class ${1:Name}:\n    def __init__(self):\n        ${0}",
    ),
    ("if", "if ${1:condition}:\n    ${0}"),
    ("for", "for ${1:item} in ${2:items}:\n    ${0}"),
    ("main", "if __name__ == \"__main__\":\n    ${0}"),
    (
        "try",
        "try:\n    ${1}\nexcept ${2:Exception} as error:\n    ${0}",
    ),
];

const MARKDOWN: &[(&str, &str)] = &[
    ("link", "[${1:text}](${2:url})"),
    ("img", "![${1:alt}](${2:url})"),
    ("code", "```${1:lang}\n${0}\n```"),
    (
        "table",
        "| ${1:column} | ${2:column} |\n| --- | --- |\n| ${0} |  |",
    ),
    ("todo", "- [ ] ${0}"),
];

/// Built-in snippets for `language` (empty when the language has none).
fn builtin_snippets(language: LanguageId) -> &'static [(&'static str, &'static str)] {
    match language {
        LanguageId::Rust => RUST,
        // TSX reuses the TypeScript table (JSX markup is typed, not templated).
        LanguageId::TypeScript | LanguageId::Tsx => TYPESCRIPT,
        LanguageId::JavaScript => JAVASCRIPT,
        LanguageId::Python => PYTHON,
        LanguageId::Markdown => MARKDOWN,
        _ => &[],
    }
}

impl EditorView {
    /// Language of the open buffer (`None` for untitled buffers and the composer).
    fn snippet_language(&self) -> Option<LanguageId> {
        self.buffer.path().and_then(LanguageId::from_path)
    }

    /// The identifier characters immediately before the caret, with their byte range.
    /// `None` when the selection is not a caret or the word is empty.
    fn snippet_word(&self) -> Option<(Range<usize>, String)> {
        // A single caret only: expanding from multiple cursors would replace just the
        // primary word and discard the others.
        if self.buffer.selections().len() != 1 {
            return None;
        }
        let selection = self.primary();
        if !selection.is_empty() {
            return None;
        }
        let head = selection.head;
        let snapshot = self.buffer.snapshot();
        let row = snapshot.byte_to_point(head).row;
        let line_start = snapshot.point_to_byte(BufferPoint::new(row, 0));
        let before = self.buffer.text_range(line_start..head);
        let start = before
            .char_indices()
            .rev()
            .take_while(|(_, character)| character.is_alphanumeric() || *character == '_')
            .last()
            .map(|(index, _)| index)?;
        let word = before.get(start..)?.to_string();
        Some((line_start + start..head, word))
    }

    /// Tab with no live session: expand a matching prefix. Returns true when handled.
    pub(crate) fn expand_snippet(&mut self, cx: &mut Context<Self>) -> bool {
        if self.plain {
            return false;
        }
        let Some(language) = self.snippet_language() else {
            return false;
        };
        let Some((range, word)) = self.snippet_word() else {
            return false;
        };
        let Some((_, body)) = builtin_snippets(language)
            .iter()
            .find(|(prefix, _)| *prefix == word)
        else {
            return false;
        };
        self.snippets = SnippetSession::insert(&mut self.buffer, range, &Snippet::parse(body));
        self.after_edit(cx);
        true
    }

    /// Tab inside a session: go to the next tabstop. Returns true when a session
    /// existed (the Tab is consumed even when it was the last one).
    pub(crate) fn snippet_next(&mut self, cx: &mut Context<Self>) -> bool {
        self.step_snippet(cx, SnippetSession::next)
    }

    /// Shift+Tab inside a session: go to the previous tabstop. Returns true when a
    /// session existed.
    pub(crate) fn snippet_previous(&mut self, cx: &mut Context<Self>) -> bool {
        self.step_snippet(cx, SnippetSession::previous)
    }

    /// Walk the live session with `step`, dropping it when the step can no longer track it.
    fn step_snippet(
        &mut self,
        cx: &mut Context<Self>,
        step: impl FnOnce(&mut SnippetSession, &mut Buffer) -> bool,
    ) -> bool {
        let Some(mut session) = self.snippets.take() else {
            return false;
        };
        if step(&mut session, &mut self.buffer) {
            self.snippets = Some(session);
        }
        self.after_edit(cx);
        true
    }

    /// Escape: leave the session, keeping the text (the selection stays where it is).
    pub(crate) fn end_snippet(&mut self) -> bool {
        self.snippets.take().is_some()
    }

    /// Keep the session's ranges in sync after an edit. Drops the session when the
    /// edit cannot be tracked (undo/redo/reload).
    pub(crate) fn sync_snippets(&mut self) {
        let Some(mut session) = self.snippets.take() else {
            return;
        };
        if session.sync(&self.buffer) {
            self.snippets = Some(session);
        }
    }
}
