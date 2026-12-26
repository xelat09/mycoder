//! Matching-bracket highlight and jump (`Ctrl+Shift+\`).
//!
//! The pair around the primary caret is computed by `lang::brackets` (tree-sitter, so
//! brackets inside strings/comments never match) and cached per buffer version + caret
//! offset + language; prepaint paints a neutral `bg3` surface under both brackets.

use super::*;

/// Cache of the last matching-bracket lookup: key (buffer version, primary caret offset,
/// language) → pair. `None` until the first lookup.
pub(crate) type BracketCache = Option<(
    (u64, usize, Option<lang::LanguageId>),
    Option<lang::brackets::BracketMatch>,
)>;

impl EditorView {
    /// The bracket pair adjacent to the primary caret, cached until one of the key inputs
    /// changes.
    pub(crate) fn matched_bracket(&mut self) -> Option<lang::brackets::BracketMatch> {
        let version = self.buffer.version();
        let offset = self.primary().head;
        let language = self.buffer.path().and_then(lang::LanguageId::from_path);
        if let Some(((cached_version, cached_offset, cached_language), matched)) =
            &self.bracket_cache
        {
            if *cached_version == version
                && *cached_offset == offset
                && *cached_language == language
            {
                return matched.clone();
            }
        }
        let matched = language.and_then(|language| {
            lang::brackets::bracket_match(&self.buffer.text(), language, offset)
        });
        self.bracket_cache = Some(((version, offset, language), matched.clone()));
        matched
    }

    /// Jump to the bracket on the other side of the pair (no-op without a match).
    pub(crate) fn match_bracket(
        &mut self,
        _: &MatchBracket,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(matched) = self.matched_bracket() else {
            return;
        };
        let head = self.primary().head;
        // Adjacent to the opener (at or right after it) → the closer; otherwise the opener.
        let target = if head <= matched.open.end {
            matched.close.start
        } else {
            matched.open.start
        };
        self.buffer.set_selections(vec![Selection::cursor(target)]);
        self.clear_column_selection();
        self.pending_reveal = Some(target);
        self.blink_visible = true;
        cx.notify();
    }
}
