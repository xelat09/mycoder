// Clippy baseline: hot path for keyboard/IME/clipboard input; no panicking access.
#![cfg_attr(
    not(test),
    deny(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)
)]

use super::*;

/// Register the default keymap (call when booting from bin). Context is "Editor".
pub fn bind_default_keys(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("backspace", Backspace, Some("Editor")),
        KeyBinding::new("delete", Delete, Some("Editor")),
        KeyBinding::new("enter", Newline, Some("Editor")),
        KeyBinding::new("shift-enter", InsertNewline, Some("Editor")),
        KeyBinding::new("left", MoveLeft, Some("Editor")),
        KeyBinding::new("right", MoveRight, Some("Editor")),
        KeyBinding::new("up", MoveUp, Some("Editor")),
        KeyBinding::new("down", MoveDown, Some("Editor")),
        KeyBinding::new("home", MoveToLineStart, Some("Editor")),
        KeyBinding::new("end", MoveToLineEnd, Some("Editor")),
        KeyBinding::new("cmd-left", MoveToLineStart, Some("Editor")),
        KeyBinding::new("cmd-right", MoveToLineEnd, Some("Editor")),
        KeyBinding::new("ctrl-a", MoveToLineStart, Some("Editor")),
        KeyBinding::new("ctrl-e", MoveToLineEnd, Some("Editor")),
        KeyBinding::new("shift-left", SelectLeft, Some("Editor")),
        KeyBinding::new("shift-right", SelectRight, Some("Editor")),
        KeyBinding::new("shift-up", SelectUp, Some("Editor")),
        KeyBinding::new("shift-down", SelectDown, Some("Editor")),
        KeyBinding::new("cmd-a", SelectAll, Some("Editor")),
        KeyBinding::new("cmd-z", Undo, Some("Editor")),
        KeyBinding::new("cmd-shift-z", Redo, Some("Editor")),
        KeyBinding::new("cmd-s", Save, Some("Editor")),
    ]);
}

impl EditorView {
    pub(crate) fn copy(&mut self, _: &Copy, _: &mut Window, cx: &mut Context<Self>) {
        // A rectangular box copies as one block (rows joined with `\n`).
        if let Some(text) = self.column_copy_text() {
            cx.write_to_clipboard(gpui::ClipboardItem::new_string(text));
            return;
        }
        let selection = self.primary();
        if selection.is_empty() {
            // Give the empty selection copy to the parent without consuming it. GPUI action flows from leaf→root, so
            // Yielding allows agent_panel to pick up the drag-selected copy of transcript (M13).
            cx.propagate();
            return;
        }
        let text = self.buffer.text_range(selection.range());
        cx.write_to_clipboard(gpui::ClipboardItem::new_string(text));
    }

    pub(crate) fn cut(&mut self, _: &Cut, _: &mut Window, cx: &mut Context<Self>) {
        // A rectangular box cuts as one block (rows joined with `\n`).
        if let Some(text) = self.column_copy_text() {
            cx.write_to_clipboard(gpui::ClipboardItem::new_string(text));
            self.buffer.insert(""); // the box's per-row selections are deleted
            self.after_edit(cx);
            return;
        }
        let selection = self.primary();
        if selection.is_empty() {
            return;
        }
        let text = self.buffer.text_range(selection.range());
        cx.write_to_clipboard(gpui::ClipboardItem::new_string(text));
        self.buffer.insert(""); // Replace selection with empty = delete
        self.after_edit(cx);
    }

    /// For development: Causes paste directly from clipboard (offscreen validation, same path as real ⌘V).
    #[cfg(debug_assertions)]
    pub fn debug_paste(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.paste(&Paste, window, cx);
    }

    pub(crate) fn paste(&mut self, _: &Paste, _window: &mut Window, cx: &mut Context<Self>) {
        let Some(item) = cx.read_from_clipboard() else {
            return;
        };
        // Paste the text if it is available (copying from the web will include both text and images.
        // What I want in the input field is characters). If it is just an image (screenshot), composer will pass it to the parent.
        if let Some(text) = item.text() {
            // A rectangular box pastes line-per-row (cycling when short); normal otherwise.
            if !self.paste_column(&text, cx) {
                self.buffer.insert(&text);
                self.after_edit(cx);
            }
            return;
        }
        if !self.plain {
            return;
        }
        for entry in item.into_entries() {
            if let gpui::ClipboardEntry::Image(image) = entry {
                cx.emit(PastedImage {
                    format: image.format,
                    bytes: image.bytes,
                });
            }
        }
    }

    /// Automatic pairing of parentheses/quotes. true if intervened (caller normally skips insert);
    /// Pairing only makes sense for one plain caret: with several selections or a rectangular
    /// box, the typed character inserts everywhere unchanged.
    pub(crate) fn handle_pair_input(&mut self, typed: char, cx: &mut Context<Self>) -> bool {
        if self.column_selection().is_some() || self.buffer.selections().len() > 1 {
            return false;
        }
        let selection = self.primary();
        let snapshot = self.buffer.snapshot();
        let previous = if selection.start() > 0 {
            self.buffer
                .text_range(snapshot.prev_char_boundary(selection.start())..selection.start())
                .chars()
                .next()
        } else {
            None
        };
        let next = self
            .buffer
            .text_range(selection.end()..snapshot.next_char_boundary(selection.end()))
            .chars()
            .next();
        match editor_core::classify_pair_input(typed, selection.is_empty(), previous, next) {
            editor_core::PairAction::Insert => false,
            editor_core::PairAction::Pair(close) => {
                let text = format!("{typed}{close}");
                self.buffer.edit(&[selection.range()], &text);
                let cursor = selection.start() + typed.len_utf8();
                self.buffer.set_selections(vec![Selection::cursor(cursor)]);
                self.after_edit(cx);
                cx.emit(EditorInputEvent::Typed(typed.to_string()));
                true
            }
            editor_core::PairAction::Wrap(close) => {
                let inner = self.buffer.text_range(selection.range());
                let text = format!("{typed}{inner}{close}");
                let start = selection.start();
                self.buffer.edit(&[selection.range()], &text);
                // Reselect the inner text (so you can continue working with it).
                self.buffer.set_selections(vec![Selection::new(
                    start + typed.len_utf8(),
                    start + typed.len_utf8() + inner.len(),
                )]);
                self.after_edit(cx);
                true
            }
            editor_core::PairAction::SkipOver => {
                let cursor = snapshot.next_char_boundary(selection.end());
                self.buffer.set_selections(vec![Selection::cursor(cursor)]);
                self.blink_visible = true;
                cx.emit(EditorInputEvent::Typed(typed.to_string()));
                cx.notify();
                true
            }
        }
    }

    /// Input handler range resolution: explicit range → marked → currently selected (all bytes).
    pub(crate) fn resolve_range(&self, range_utf16: Option<Range<usize>>) -> Range<usize> {
        if let Some(range) = range_utf16 {
            self.buffer.utf16_to_byte(range.start)..self.buffer.utf16_to_byte(range.end)
        } else if let Some(marked) = self.marked_range.clone() {
            marked
        } else {
            self.primary().range()
        }
    }
}

impl EntityInputHandler for EditorView {
    fn text_for_range(
        &mut self,
        range_utf16: Range<usize>,
        actual_range: &mut Option<Range<usize>>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<String> {
        let start = self.buffer.utf16_to_byte(range_utf16.start);
        let end = self.buffer.utf16_to_byte(range_utf16.end);
        actual_range.replace(self.buffer.byte_to_utf16(start)..self.buffer.byte_to_utf16(end));
        Some(self.buffer.text_range(start..end))
    }

    fn selected_text_range(
        &mut self,
        _ignore_disabled_input: bool,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        let selection = self.primary();
        Some(UTF16Selection {
            range: self.buffer.byte_to_utf16(selection.start())
                ..self.buffer.byte_to_utf16(selection.end()),
            reversed: selection.head < selection.anchor,
        })
    }

    fn marked_text_range(
        &self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Range<usize>> {
        let marked = self.marked_range.as_ref()?;
        Some(self.buffer.byte_to_utf16(marked.start)..self.buffer.byte_to_utf16(marked.end))
    }

    fn unmark_text(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        self.marked_range = None;
        cx.notify();
    }

    fn replace_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Automatic pairing of parentheses/quotes (M10-9). Only normal types (no explicit range, non-IME, code only) intervene.
        // With several selections (multiple cursors / a rectangular box), insert at every caret.
        let multi_selection = range_utf16.is_none()
            && self.marked_range.is_none()
            && self.buffer.selections().len() > 1;
        if !self.plain && range_utf16.is_none() && self.marked_range.is_none() {
            let mut chars = new_text.chars();
            if let (Some(typed), None) = (chars.next(), chars.next()) {
                if self.handle_pair_input(typed, cx) {
                    return;
                }
            }
        }
        if multi_selection {
            self.buffer.insert(new_text);
        } else {
            let range = self.resolve_range(range_utf16);
            self.buffer.edit(&[range], new_text);
        }
        self.sync_snippets();
        self.marked_range = None;
        self.clear_column_selection();
        self.refresh_highlights();
        self.pending_caret_reveal = true;
        // Notify parent of confirmed input (automatic completion trigger). Route that is not taken during IME conversion (replace_and_mark).
        if !new_text.is_empty() {
            cx.emit(EditorInputEvent::Typed(new_text.to_string()));
        }
        cx.notify();
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        new_selected_range_utf16: Option<Range<usize>>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = self.resolve_range(range_utf16);
        let start = range.start;
        self.buffer.edit(&[range], new_text);
        self.sync_snippets();

        self.marked_range = if new_text.is_empty() {
            None
        } else {
            Some(start..start + new_text.len())
        };

        let selection = match new_selected_range_utf16 {
            Some(selected) => Selection::new(
                start + utf16_to_byte_in(new_text, selected.start),
                start + utf16_to_byte_in(new_text, selected.end),
            ),
            None => Selection::cursor(start + new_text.len()),
        };
        self.buffer.set_selections(vec![selection]);
        self.refresh_highlights();
        self.pending_caret_reveal = true;
        cx.notify();
    }

    fn bounds_for_range(
        &mut self,
        _range_utf16: Range<usize>,
        _element_bounds: Bounds<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        // Display the conversion candidate window at the caret position (approximation of M2).
        self.caret_bounds
    }

    fn character_index_for_point(
        &mut self,
        point: Point<Pixels>,
        window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        let byte = self.offset_for_position(point, window);
        Some(self.buffer.byte_to_utf16(byte))
    }
}

/// Convert UTF-16 offset in new_text to byte offset (select resolution during conversion).
pub(crate) fn utf16_to_byte_in(text: &str, utf16: usize) -> usize {
    let mut counted_utf16 = 0;
    let mut byte = 0;
    for ch in text.chars() {
        if counted_utf16 >= utf16 {
            break;
        }
        counted_utf16 += ch.len_utf16();
        byte += ch.len_utf8();
    }
    byte
}
