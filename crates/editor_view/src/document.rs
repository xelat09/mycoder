use super::*;

impl EditorView {
    /// Replace theme (live preview/switch in theme selector). The next drawing will use the new color scheme.
    pub fn set_theme(&mut self, theme: Theme, cx: &mut Context<Self>) {
        self.theme = theme.clone();
        cx.notify();
    }

    /// Replace LSP diagnostics (row + severity) (push when workspace receives publishDiagnostics).
    pub fn set_diagnostics(
        &mut self,
        diagnostics: Vec<(u32, lang::lsp::Severity)>,
        cx: &mut Context<Self>,
    ) {
        self.diagnostics = diagnostics;
        cx.notify();
    }

    /// LSP position of the main caret `(line, character)` (character is the number of **UTF-16 code units** from the beginning of the line).
    /// Pass to completion/hover/definition request.
    pub fn cursor_lsp_position(&self) -> (u32, u32) {
        self.lsp_position_for_offset(self.primary().head)
    }

    /// LSP position `(line, character[UTF-16])` at arbitrary byte offset (for hover mouse position).
    pub fn lsp_position_for_offset(&self, offset: usize) -> (u32, u32) {
        let snapshot = self.buffer.snapshot();
        let offset = snapshot.clip_offset(offset);
        let point = snapshot.byte_to_point(offset);
        let line_start = snapshot.point_to_byte(BufferPoint::new(point.row, 0));
        let utf16_line_start = self.buffer.byte_to_utf16(line_start);
        let utf16_offset = self.buffer.byte_to_utf16(offset);
        (point.row as u32, (utf16_offset - utf16_line_start) as u32)
    }

    /// Jump to LSP position `(line, character[UTF-16])` (definition jump landing).
    /// Convert UTF-16 to byte column and delegate to [`Self::reveal_position`].
    pub fn reveal_lsp_position(&mut self, line: u32, character: u32, cx: &mut Context<Self>) {
        let snapshot = self.buffer.snapshot();
        let row = (line as usize).min(snapshot.line_count().saturating_sub(1));
        let line_start = snapshot.point_to_byte(BufferPoint::new(row, 0));
        let utf16_line_start = self.buffer.byte_to_utf16(line_start);
        let target = self
            .buffer
            .utf16_to_byte(utf16_line_start + character as usize);
        let column = target.saturating_sub(line_start);
        self.reveal_position(row, column, cx);
    }

    /// Window coordinates of the main caret (bottom left). Used for the display position of the completion popup. Most recently derived from paint.
    pub fn caret_window_position(&self) -> Option<Point<Pixels>> {
        self.caret_bounds
            .map(|bounds| point(bounds.left(), bounds.bottom()))
    }

    /// Identifier prefix (ASCII alphanumeric or `_` series) immediately before the cursor.
    /// The return value is `(byte offset of the beginning of the word, prefix string)`. `(caret, "")` if it is not in the middle of a word.
    /// Commonly used for applying completion, narrowing down automatic triggers, and determining words for Esc suppression.
    pub fn identifier_prefix_at_caret(&self) -> (usize, String) {
        let head = self.primary().head;
        let all = self.buffer.text();
        let bytes = all.as_bytes();
        let mut start = head;
        while start > 0 {
            let previous = bytes[start - 1];
            if previous.is_ascii_alphanumeric() || previous == b'_' {
                start -= 1;
            } else {
                break;
            }
        }
        (start, all[start..head].to_string())
    }

    /// Up to `max_bytes` bytes of text just before the cursor (for determining trigger characters such as `::`).
    /// From the beginning of the line at the caret to the caret (Check if the Markdown slash menu is at the beginning of the line - O29).
    pub fn line_before_caret(&self) -> String {
        let head = self.primary().head;
        let snapshot = self.buffer.snapshot();
        let row = snapshot.byte_to_point(head).row;
        let line_start = snapshot.point_to_byte(BufferPoint::new(row, 0));
        self.buffer.text_range(line_start..head)
    }

    // ── Tracking external changes (watch platform/M10) ──

    /// Handle the watch event (something happened to this file).
    /// Events caused by own save (revision match) are ignored. Automatic reload if no editing,
    /// If dirty, flag for warning bar (never overwrite).
    pub fn handle_external_change(&mut self, cx: &mut Context<Self>) {
        match self.buffer.disk_probably_unchanged() {
            Some(true) => {
                // Saved by me or already synced.
                if self.external_changed {
                    self.external_changed = false;
                    cx.notify();
                }
            }
            Some(false) if !self.buffer.is_dirty() => self.reload_from_disk(cx),
            Some(false) => {
                self.external_changed = true;
                cx.notify();
            }
            // Deletion/inaccessibility: Warn if dirty (you can save again), do nothing if not edited (v1).
            None => {
                if self.buffer.is_dirty() && self.buffer.path().is_some() {
                    self.external_changed = true;
                    cx.notify();
                }
            }
        }
    }

    /// Remote version of [`Self::handle_external_change`]. Metadata verification and reloading are SSH round trips, so
    /// Don't wait on the UI thread, read in the background and then reflect. When reflecting, "While reading, save
    /// Use revision to check if it has been reloaded, and dirty to check if it has started editing.
    /// Reread from disk (auto reload/'Reload' in warning bar). Clamp while maintaining scrolling.
    pub fn reload_from_disk(&mut self, cx: &mut Context<Self>) {
        if let Err(error) = self.buffer.reload() {
            eprintln!("Failed to reload: {error:#}");
            return;
        }
        self.after_reload(cx);
    }

    /// Rebuild the display after reloading (collapse warning bar, discard IME conversion, highlight and scroll).
    pub(crate) fn after_reload(&mut self, cx: &mut Context<Self>) {
        self.external_changed = false;
        self.marked_range = None;
        self.refresh_highlights();
        self.scroll_top = self.scroll_top.max(px(0.)).min(self.max_scroll_top());
        cx.notify();
    }

    /// Warning bar "as is" = Collapse only the warning (conflict detection when saving remains as a last resort).
    pub fn dismiss_external_change(&mut self, cx: &mut Context<Self>) {
        if self.external_changed {
            self.external_changed = false;
            cx.notify();
        }
    }

    /// Should there be a warning bar for external changes?
    pub fn is_externally_changed(&self) -> bool {
        self.external_changed
    }

    /// Recompute gutter diff explicitly (e.g. when watch detects a change in git state).
    pub fn refresh_diff(&mut self, cx: &mut Context<Self>) {
        self.schedule_diff(cx);
    }

    /// Recalculate gutter diff (HEAD vs current buffer). Called from prepaint every time version changes during editing.
    /// Debounce 250ms, git execution in background thread, continuous editing fold into one generation number (keep idle 0%).
    /// plain / Untitled files have no diff.
    pub(crate) fn schedule_diff(&mut self, cx: &mut Context<Self>) {
        let Some(path) = self.buffer.path().map(|path| path.to_path_buf()) else {
            if !self.diff_hunks.is_empty() {
                self.diff_hunks.clear();
                cx.notify();
            }
            return;
        };
        self.diff_gen = self.diff_gen.wrapping_add(1);
        let generation = self.diff_gen;
        let text = self.buffer.text();
        let host = self.buffer.host().clone();
        cx.spawn(async move |editor, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(250))
                .await;
            // Is it still the latest edit (if a subsequent edit has arrived, discard it = debounce).
            let latest = editor
                .update(cx, |editor, _| editor.diff_gen == generation)
                .unwrap_or(false);
            if !latest {
                return;
            }
            // Git calls (blocking) are executed in a background thread.
            let hunks = cx
                .background_executor()
                .spawn(async move { project::buffer_diff_on(host.as_ref(), &path, &text) })
                .await;
            let _ = editor.update(cx, |editor, cx| {
                if editor.diff_gen == generation {
                    editor.diff_hunks = hunks;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// The entire current text (read by composer on send).
    pub fn plain_text(&self) -> String {
        self.buffer.text()
    }

    /// The text of the first line (not including the trailing newline). Used by composer's parent to read `/` at the beginning of the line
    /// (don't duplicate the full text on every change).
    pub fn first_line_text(&self) -> String {
        self.buffer.snapshot().line_text(0)
    }

    /// Is the IME being converted (there are undefined characters)? Whether composer's parent opens completion/preempts Enter
    /// Used to decide (Enter during conversion is confirmation, not selection or submission).
    pub fn has_marked_text(&self) -> bool {
        self.marked_range.is_some()
    }

    /// Replace text (for composer draft pour/development probe).
    pub fn set_plain_text(&mut self, text: &str, cx: &mut Context<Self>) {
        self.buffer = Buffer::from_str(text);
        self.buffer
            .set_selections(vec![Selection::cursor(text.len())]);
        self.snippets = None;
        self.marked_range = None;
        self.highlight_version = self.buffer.version();
        self.invalidate_wrap_map();
        self.pending_caret_reveal = true; // Move the trailing caret to the visible range (also when wrapping)
        cx.notify();
    }

    /// Return text to empty (after composer send).
    pub fn clear(&mut self, cx: &mut Context<Self>) {
        self.buffer = Buffer::new();
        self.snippets = None;
        self.marked_range = None;
        self.highlight_version = self.buffer.version();
        self.invalidate_wrap_map();
        if let Some(highlighter) = self.highlighter.as_mut() {
            highlighter.reparse_full("");
        }
        self.scroll_top = px(0.);
        cx.notify();
    }

    /// ⌘S Save. Writes to background thread (remote can block for 30s — ARCHITECTURE §9).
    /// If edited while saving, it remains dirty (version comparison of `complete_save`).
    /// Save (background writing). Public version called from workspace's SaveActive / save format.
    pub fn save_now(&mut self, cx: &mut Context<Self>) {
        self.save_impl(cx);
    }

    pub(crate) fn save(&mut self, _: &Save, _: &mut Window, cx: &mut Context<Self>) {
        self.save_impl(cx);
    }

    pub(crate) fn save_impl(&mut self, cx: &mut Context<Self>) {
        if self.save_in_flight {
            // I was asked again while writing (this overlapped with the repeated pressing of ⌘S and auto-save). If you write two books at the same time,
            // I tried to write the latter part using the revision at the time of reading, and saw the previous post as ``changed outside''.
            // Rejected. After it's finished, if it's not saved yet, I'll write it again.
            self.save_queued = true;
            return;
        }
        let Some(pending) = self.buffer.prepare_save() else {
            eprintln!("Save destination not set (untitled buffer)");
            return;
        };
        let saved_version = pending.version;
        self.save_in_flight = true;
        cx.spawn(async move |editor, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { pending.write() })
                .await;
            // Err = Tab closed while writing (writing itself has already been completed).
            editor
                .update(cx, |editor, cx| {
                    editor.save_in_flight = false;
                    let queued = std::mem::take(&mut editor.save_queued);
                    match result {
                        Ok(revision) => {
                            editor.buffer.complete_save(revision, saved_version);
                            if queued && editor.buffer.is_dirty() {
                                editor.save_impl(cx);
                            }
                        }
                        Err(error) => eprintln!("Failed to save: {error:#}"),
                    }
                    cx.notify();
                })
                .ok();
        })
        .detach();
        cx.notify();
    }
}
