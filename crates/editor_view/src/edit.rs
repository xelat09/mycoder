use super::*;

impl EditorView {
    /// ⌥Z toggle.
    pub(crate) fn toggle_soft_wrap(
        &mut self,
        _: &ToggleSoftWrap,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.soft_wrap = !self.soft_wrap;
        cx.notify();
    }

    /// Insert the shape selected in the slash menu (O29): `/` before the caret + replace the typed word with `text`,
    /// Place caret at `caret` (byte position in `text`, if not, at the end). If `/` is crossed out, just the word
    /// Replace. 1 move (⌘Z once returns to `/word`).
    pub fn apply_slash_command(
        &mut self,
        text: &str,
        caret: Option<usize>,
        cx: &mut Context<Self>,
    ) {
        self.clear_column_selection();
        let head = self.primary().head;
        let (word_start, _) = self.identifier_prefix_at_caret();
        let start = if word_start > 0 && self.buffer.text_range(word_start - 1..word_start) == "/" {
            word_start - 1
        } else {
            word_start
        };
        self.buffer.edit(&[start..head], text);
        let cursor = start + caret.unwrap_or(text.len()).min(text.len());
        self.buffer.set_selections(vec![Selection::cursor(cursor)]);
        self.after_edit(cx);
    }

    pub fn text_before_caret(&self, max_bytes: usize) -> String {
        let head = self.primary().head;
        self.buffer.text_range(head.saturating_sub(max_bytes)..head)
    }

    /// Replace the entire buffer (hot exit restoration). 1 Transaction = Undo allows you to return to the state before restoration.
    pub fn replace_all_text(&mut self, text: &str, cx: &mut Context<Self>) {
        let len = self.buffer.len_bytes();
        self.buffer.edit(&[0..len], text);
        self.after_edit(cx);
    }

    /// ⌘. "To UPPERCASE / To lowercase" (code actions local transform). Every non-empty
    /// selection is replaced in place, one undo step, and each replacement stays selected so
    /// transforms chain. Returns false when there was nothing to change.
    pub fn transform_selections(
        &mut self,
        transform: impl Fn(&str) -> String,
        cx: &mut Context<Self>,
    ) -> bool {
        let changed = self.buffer.transform_selections(transform);
        if changed {
            self.after_edit(cx);
        }
        changed
    }

    /// ⌘. "Sort Lines (Whole File) A→Z / Z→A". One undo step; the caret keeps its (row, column)
    /// (clamped to the sorted file). Returns false when the file was already sorted.
    pub fn sort_lines(&mut self, descending: bool, cx: &mut Context<Self>) -> bool {
        let snapshot = self.buffer.snapshot();
        let wanted = self.caret_point(&snapshot);
        let changed = self.buffer.sort_lines(descending);
        if !changed {
            return false;
        }
        self.restore_caret(wanted);
        self.after_edit(cx);
        true
    }

    /// ⌘. LINES utilities (dedupe / reverse / trim trailing / remove blank / number). A
    /// non-empty selection maps the whole lines it touches; otherwise the whole file. One undo
    /// step; the caret keeps its (row, column) (clamped). Returns false when nothing changed.
    pub fn transform_lines(&mut self, utility: LineUtility, cx: &mut Context<Self>) -> bool {
        let snapshot = self.buffer.snapshot();
        let wanted = self.caret_point(&snapshot);
        let range = match self
            .buffer
            .selections()
            .iter()
            .find(|selection| !selection.is_empty())
        {
            Some(selection) => selection.range(),
            None => 0..snapshot.len_bytes(),
        };
        let changed = self.buffer.transform_line_range(range, utility);
        if !changed {
            return false;
        }
        self.restore_caret(wanted);
        self.after_edit(cx);
        true
    }

    /// The caret's `(row, column)` with the column clipped to its line, saved before an edit and
    /// passed to [`Self::restore_caret`] after it.
    fn caret_point(&self, snapshot: &BufferSnapshot) -> (usize, usize) {
        let caret = snapshot.byte_to_point(self.primary().head);
        (
            caret.row,
            caret.column.min(snapshot.line_len_bytes(caret.row)),
        )
    }

    /// Put the caret back at `wanted` after an edit, clamped to the new text.
    fn restore_caret(&mut self, wanted: (usize, usize)) {
        let snapshot = self.buffer.snapshot();
        let row = wanted.0.min(snapshot.line_count().saturating_sub(1));
        let column = wanted.1.min(snapshot.line_len_bytes(row));
        let offset = snapshot.point_to_byte(BufferPoint::new(row, column));
        self.buffer.set_selections(vec![Selection::cursor(offset)]);
    }

    /// Backspace once (for type-through of completion popup; same post-processing as via action).
    pub fn delete_backward_char(&mut self, cx: &mut Context<Self>) {
        self.buffer.delete_backward();
        self.after_edit(cx);
    }

    /// Insert text at caret (for type-through in completion popup).
    /// Same post-processing as normal type + emit [`EditorInputEvent::Typed`] (used by automatic trigger to re-narrow down).
    pub fn insert_text(&mut self, text: &str, cx: &mut Context<Self>) {
        if text.is_empty() {
            return;
        }
        self.buffer.insert(text);
        self.after_edit(cx);
        cx.emit(EditorInputEvent::Typed(text.to_string()));
    }

    /// LSP position range (UTF-16 line/char) to byte range (for TextEdit application of format/rename).
    pub fn lsp_range_to_bytes(
        &self,
        start_line: u32,
        start_character: u32,
        end_line: u32,
        end_character: u32,
    ) -> Range<usize> {
        let snapshot = self.buffer.snapshot();
        let to_byte = |line: u32, character: u32| -> usize {
            let row = (line as usize).min(snapshot.line_count().saturating_sub(1));
            let line_start = snapshot.point_to_byte(BufferPoint::new(row, 0));
            let utf16_line_start = self.buffer.byte_to_utf16(line_start);
            self.buffer
                .utf16_to_byte(utf16_line_start + character as usize)
        };
        let start = to_byte(start_line, start_character);
        let end = to_byte(end_line, end_character).max(start);
        start..end
    }

    /// Apply LSP TextEdit group (byte range converted) in 1 Transaction and keep the caret position roughly.
    pub fn apply_lsp_edits(&mut self, edits: Vec<(Range<usize>, String)>, cx: &mut Context<Self>) {
        if edits.is_empty() {
            return;
        }
        // Save the caret (row, column) before editing → clamp it back to the same coordinates after applying.
        let snapshot = self.buffer.snapshot();
        let caret_point = snapshot.byte_to_point(self.primary().head);
        let scroll_top = self.scroll_top;
        self.buffer.edit_batch(&edits);
        let snapshot = self.buffer.snapshot();
        let restored = snapshot.point_to_byte(BufferPoint::new(
            caret_point.row.min(snapshot.line_count().saturating_sub(1)),
            caret_point.column,
        ));
        self.buffer
            .set_selections(vec![Selection::cursor(restored)]);
        self.after_edit(cx);
        // Maintain scrolling so that the screen does not jump due to formatting (clamp only).
        self.scroll_top = scroll_top.max(px(0.)).min(self.max_scroll_top());
    }

    /// Apply completion (replace the identifier prefix before the cursor with `text`).
    pub fn apply_completion(&mut self, text: &str, cx: &mut Context<Self>) {
        self.clear_column_selection();
        let head = self.primary().head;
        let (start, _) = self.identifier_prefix_at_caret();
        self.buffer.edit(&[start..head], text);
        let new_cursor = start + text.len();
        self.buffer
            .set_selections(vec![Selection::cursor(new_cursor)]);
        self.after_edit(cx);
    }

    // ── Edit ──

    pub(crate) fn backspace(&mut self, _: &Backspace, _: &mut Window, cx: &mut Context<Self>) {
        self.buffer.delete_backward();
        self.after_edit(cx);
    }

    pub(crate) fn delete(&mut self, _: &Delete, _: &mut Window, cx: &mut Context<Self>) {
        self.buffer.delete_forward();
        self.after_edit(cx);
    }

    pub(crate) fn delete_word_backward(
        &mut self,
        _: &DeleteWordBackward,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.buffer.delete_word_backward();
        self.after_edit(cx);
    }

    pub(crate) fn delete_word_forward(
        &mut self,
        _: &DeleteWordForward,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.buffer.delete_word_forward();
        self.after_edit(cx);
    }

    pub(crate) fn delete_to_line_start(
        &mut self,
        _: &DeleteToLineStart,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.buffer.delete_to_line_start();
        self.after_edit(cx);
    }

    pub(crate) fn delete_to_line_end(
        &mut self,
        _: &DeleteToLineEnd,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.buffer.delete_to_line_end();
        self.after_edit(cx);
    }

    pub(crate) fn move_line_up(&mut self, _: &MoveLineUp, _: &mut Window, cx: &mut Context<Self>) {
        if self.buffer.move_lines(false).is_some() {
            self.after_edit(cx);
        }
    }

    pub(crate) fn move_line_down(
        &mut self,
        _: &MoveLineDown,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.buffer.move_lines(true).is_some() {
            self.after_edit(cx);
        }
    }

    pub(crate) fn duplicate_line_up(
        &mut self,
        _: &DuplicateLineUp,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.buffer.duplicate_lines(false);
        self.after_edit(cx);
    }

    pub(crate) fn duplicate_line_down(
        &mut self,
        _: &DuplicateLineDown,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.buffer.duplicate_lines(true);
        self.after_edit(cx);
    }

    pub(crate) fn delete_line(&mut self, _: &DeleteLine, _: &mut Window, cx: &mut Context<Self>) {
        self.buffer.delete_lines();
        self.after_edit(cx);
    }

    /// ⌘/ Comment toggle (language-specific prefix/supported languages only).
    pub(crate) fn toggle_comment(
        &mut self,
        _: &ToggleComment,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(prefix) = self
            .buffer
            .path()
            .and_then(|path| path.extension())
            .and_then(|extension| extension.to_str())
            .and_then(lang::comment_prefix)
        else {
            return;
        };
        self.buffer.toggle_comment(prefix);
        self.after_edit(cx);
    }

    /// Tab: a live snippet session walks its placeholders, a matching snippet prefix
    /// expands, and otherwise indent (selection) / insert spaces. Nothing happens
    /// during IME composition - Tab must never interrupt a conversion.
    pub(crate) fn tab_indent(&mut self, _: &TabIndent, _: &mut Window, cx: &mut Context<Self>) {
        if self.marked_range.is_some() {
            return;
        }
        if self.snippet_next(cx) || self.expand_snippet(cx) {
            return;
        }
        let any_selection = self
            .buffer
            .selections()
            .iter()
            .any(|selection| !selection.is_empty());
        if any_selection {
            self.buffer.indent_lines(self.tab_size);
        } else {
            self.buffer.insert(&" ".repeat(self.tab_size));
        }
        self.after_edit(cx);
    }

    pub(crate) fn indent(&mut self, _: &Indent, _: &mut Window, cx: &mut Context<Self>) {
        self.buffer.indent_lines(self.tab_size);
        self.after_edit(cx);
    }

    /// Shift+Tab: previous snippet placeholder when a session is live, outdent otherwise.
    pub(crate) fn outdent(&mut self, _: &Outdent, _: &mut Window, cx: &mut Context<Self>) {
        if self.marked_range.is_some() {
            return;
        }
        if self.snippet_previous(cx) {
            return;
        }
        self.buffer.outdent_lines(self.tab_size);
        self.after_edit(cx);
    }

    pub(crate) fn newline(&mut self, _: &Newline, _: &mut Window, cx: &mut Context<Self>) {
        // Enter If sending is enabled, leave sending to parent. However, **Do not send during IME conversion (with marked_range)**
        // = The key to not sending the wrong message when pressing Enter to confirm the Japanese conversion (the pain point of `docs/JOURNAL.md`).
        if self.submit_on_enter && self.marked_range.is_none() {
            cx.emit(ComposerEvent::Submit);
            return;
        }
        if self.plain {
            self.buffer.insert("\n");
        } else if !self.newline_with_plans() {
            // Plain-text fallback (languages without a grammar/query, M10-9).
            self.buffer.insert_newline_indented(self.tab_size);
        }
        self.after_edit(cx);
    }

    /// Grammar-aware Enter (lang::indent): one newline plan per selection, applied as one
    /// transaction with one caret per plan. False when the language has no grammar/query
    /// (the caller keeps the plain-text heuristic).
    fn newline_with_plans(&mut self) -> bool {
        let Some(language) = self.buffer.path().and_then(lang::LanguageId::from_path) else {
            return false;
        };
        let text = self.buffer.text();
        let offsets: Vec<usize> = self
            .buffer
            .selections()
            .iter()
            .map(Selection::start)
            .collect();
        let plans = lang::indent::newline_plans(&text, language, &offsets, self.tab_size);
        if plans.iter().all(|plan| plan.is_none()) {
            return false;
        }
        let edits: Vec<(Range<usize>, String, usize)> = self
            .buffer
            .selections()
            .iter()
            .zip(&plans)
            .filter_map(|(selection, plan)| {
                let plan = plan.as_ref()?;
                // An empty selection also removes the whitespace the plan trims after the
                // caret (suffix outdent); a real selection is simply replaced.
                let end = if selection.is_empty() {
                    selection.head + plan.remove_after
                } else {
                    selection.end()
                };
                Some((selection.start()..end, plan.insert.clone(), plan.caret))
            })
            .collect();
        self.buffer.edit_batch_with_carets(&edits);
        true
    }

    /// Always insert a line break (when you want to insert a line break even if Enter sending is enabled = Shift+Enter). Never send it.
    pub(crate) fn insert_newline(
        &mut self,
        _: &InsertNewline,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.buffer.insert("\n");
        self.after_edit(cx);
    }

    pub(crate) fn undo(&mut self, _: &Undo, _: &mut Window, cx: &mut Context<Self>) {
        self.buffer.undo();
        self.after_edit(cx);
    }

    pub(crate) fn redo(&mut self, _: &Redo, _: &mut Window, cx: &mut Context<Self>) {
        self.buffer.redo();
        self.after_edit(cx);
    }

    pub(crate) fn after_edit(&mut self, cx: &mut Context<Self>) {
        self.sync_snippets();
        self.marked_range = None;
        // Any edit invalidates the box; the per-row selections themselves survive.
        self.clear_column_selection();
        self.blink_visible = true; // Materialize the caret immediately after editing (so that it does not disappear when the blinking is OFF)
        self.refresh_highlights();
        self.pending_caret_reveal = true;
        cx.notify();
    }

    /// Highlight tracking is done by prepaint (incremental parsing/M11-8). Only when needed for version comparison.
    pub(crate) fn refresh_highlights(&mut self) {
        // Do nothing (retained for compatibility. Parse using sync_highlight_tree in prepaint).
    }

    /// Highlight spans of `range` from the incremental highlighter (empty without one).
    pub(crate) fn highlight_spans(
        &self,
        snapshot: &BufferSnapshot,
        range: Range<usize>,
    ) -> Vec<lang::HighlightSpan> {
        self.highlighter
            .as_ref()
            .map(|highlighter| highlighter.spans(&snapshot.text(), range))
            .unwrap_or_default()
    }

    /// Call prepaint at the beginning: If buffer version is ahead, make Tree follow it.
    /// Single edit is incremental (Tree::edit + differential parsing), other (multiple edits/undo/redo/reload) is full text.
    pub(crate) fn sync_highlight_tree(&mut self) {
        let version = self.buffer.version();
        if version == self.highlight_version {
            return;
        }
        self.highlight_version = version;
        let Some(highlighter) = self.highlighter.as_mut() else {
            return;
        };
        let text = self.buffer.text();
        match self.buffer.last_change() {
            Some(edits) if edits.len() == 1 => {
                let (start, old, new) = (&edits[0].0, &edits[0].1, &edits[0].2);
                highlighter.apply_edit(&text, *start, old, new);
            }
            _ => highlighter.reparse_full(&text),
        }
    }
}
