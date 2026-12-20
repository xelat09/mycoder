//! Conflict resolution (O19, part of E05). Conflict markers git leaves in a file (`<<<<<<<` … `>>>>>>>`,
//! including diff3's `|||||||`) are resolved one at a time in a band above the editor as "current / incoming / both"
//! (same idea as VS Code's inline resolution). The palette has the same actions plus "Next Conflict".
//!
//! Only the active editor is inspected and conflicts are recounted when the buffer version changes (not on every paint;
//! files over 4 MB are skipped). The target is the conflict at the caret (otherwise the first after the caret, wrapping to
//! the top). Each resolution is one edit, undoable with a single ⌘Z.
//!
//! Aborting a merge/rebase (`git merge --abort` / `git rebase --abort`) is done from the palette. Check which operation
//! is in progress, then confirm in an OS dialog before running it (the source-control panel is being rebuilt in O18, so leave it alone).
//!
//! "Compare side by side" (band button / palette) shows one surface with the current / base (if diff3 markers exist) / incoming
//! side of the caret's conflict in columns. Columns are read-only; buttons perform the same resolution as the band (one edit)
//! and show the next conflict. The result field below the columns is a normal editor: start from the current side, edit it, and
//! "Resolve with result" (⌘⏎ inside the field) replaces that text with it (VS Code's merge editor result field idea, but one conflict at a time).

use crate::workspace::*;
use gpui::{PromptButton, PromptLevel};

/// Files larger than this are not scanned for conflicts (the whole file is read on every keystroke).
const MAX_SCAN_BYTES: usize = 4 * 1024 * 1024;

/// One conflict in a file. Ranges are bytes (including newlines).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ConflictBlock {
    /// From the start of the `<<<<<<<` line through the end of the `>>>>>>>` line (including newline).
    pub(crate) whole: Range<usize>,
    /// Current side (from the line after `<<<<<<<` up to `|||||||` or `=======`).
    pub(crate) ours: Range<usize>,
    /// Base (common ancestor; after diff3's `|||||||` up to `=======`). `None` for two-way markers.
    pub(crate) base: Option<Range<usize>>,
    /// Incoming side (after `=======` up to `>>>>>>>`).
    pub(crate) theirs: Range<usize>,
    /// Name after the markers (`HEAD`, a branch name, etc.; empty if absent).
    pub(crate) ours_label: String,
    pub(crate) theirs_label: String,
    /// Line number of `<<<<<<<` (0-based).
    pub(crate) line: usize,
}

/// Which side to resolve with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ConflictSide {
    Ours,
    Theirs,
    Both,
}

/// Is this a marker line (seven in a row as in `<<<<<<<`, followed by whitespace or end of line)? Returns the trailing name.
fn marker(line: &str, character: char) -> Option<&str> {
    let line = line.trim_end_matches(['\n', '\r']);
    let rest = line.strip_prefix(&character.to_string().repeat(7))?;
    if rest.is_empty() {
        return Some("");
    }
    rest.strip_prefix([' ', '\t']).map(str::trim)
}

/// Collect all conflicts. Unclosed conflicts (no `>>>>>>>`) are skipped.
pub(crate) fn parse_conflicts(text: &str) -> Vec<ConflictBlock> {
    enum State {
        Outside,
        Ours {
            start: usize,
            line: usize,
            label: String,
            body: usize,
        },
        Base {
            start: usize,
            line: usize,
            label: String,
            ours: Range<usize>,
            base: usize,
        },
        Theirs {
            start: usize,
            line: usize,
            label: String,
            ours: Range<usize>,
            base: Option<Range<usize>>,
            body: usize,
        },
    }
    let mut blocks = Vec::new();
    let mut state = State::Outside;
    let mut offset = 0;
    for (index, line) in text.split_inclusive('\n').enumerate() {
        let line_start = offset;
        let line_end = offset + line.len();
        offset = line_end;
        state = match state {
            State::Outside => match marker(line, '<') {
                Some(label) => State::Ours {
                    start: line_start,
                    line: index,
                    label: label.to_string(),
                    body: line_end,
                },
                None => State::Outside,
            },
            State::Ours {
                start,
                line: first,
                label,
                body,
            } => {
                if marker(line, '|').is_some() {
                    State::Base {
                        start,
                        line: first,
                        label,
                        ours: body..line_start,
                        base: line_end,
                    }
                } else if marker(line, '=').is_some() {
                    State::Theirs {
                        start,
                        line: first,
                        label,
                        ours: body..line_start,
                        base: None,
                        body: line_end,
                    }
                } else if let Some(label) = marker(line, '<') {
                    // A new conflict started before the previous closed: discard the old one and restart counting here.
                    State::Ours {
                        start: line_start,
                        line: index,
                        label: label.to_string(),
                        body: line_end,
                    }
                } else {
                    State::Ours {
                        start,
                        line: first,
                        label,
                        body,
                    }
                }
            }
            State::Base {
                start,
                line: first,
                label,
                ours,
                base,
            } => {
                if marker(line, '=').is_some() {
                    State::Theirs {
                        start,
                        line: first,
                        label,
                        ours,
                        base: Some(base..line_start),
                        body: line_end,
                    }
                } else {
                    State::Base {
                        start,
                        line: first,
                        label,
                        ours,
                        base,
                    }
                }
            }
            State::Theirs {
                start,
                line: first,
                label,
                ours,
                base,
                body,
            } => {
                if let Some(theirs_label) = marker(line, '>') {
                    blocks.push(ConflictBlock {
                        whole: start..line_end,
                        ours,
                        base,
                        theirs: body..line_start,
                        ours_label: label,
                        theirs_label: theirs_label.to_string(),
                        line: first,
                    });
                    State::Outside
                } else {
                    State::Theirs {
                        start,
                        line: first,
                        label,
                        ours,
                        base,
                        body,
                    }
                }
            }
        };
    }
    blocks
}

/// Text after resolving that conflict with `side` (to replace `whole` with).
pub(crate) fn resolution(text: &str, block: &ConflictBlock, side: ConflictSide) -> String {
    let ours = &text[block.ours.clone()];
    let theirs = &text[block.theirs.clone()];
    match side {
        ConflictSide::Ours => ours.to_string(),
        ConflictSide::Theirs => theirs.to_string(),
        ConflictSide::Both => format!("{ours}{theirs}"),
    }
}

/// Conflict chosen by the caret: the one containing it, else the first after it, else the first.
pub(crate) fn conflict_at(blocks: &[ConflictBlock], caret: usize) -> Option<usize> {
    if blocks.is_empty() {
        return None;
    }
    blocks
        .iter()
        .position(|block| block.whole.contains(&caret) || block.whole.start >= caret)
        .or(Some(0))
}

/// Conflicts of the active editor (remembered per buffer version).
pub(crate) struct ConflictCache {
    pub(crate) editor: gpui::EntityId,
    pub(crate) version: u64,
    pub(crate) blocks: Rc<[ConflictBlock]>,
}

/// One "compare side by side" surface (only while open).
pub(crate) struct ConflictView {
    focus: FocusHandle,
    /// Editor that was open when this was shown (closed when moving to another tab — it is a surface for that one conflict).
    editor: gpui::EntityId,
    /// Copy of the conflict being shown. To avoid reading the whole file on each paint, refresh it on open, after an action, or
    /// when the buffer version changes. `None` if the conflict is gone (then close).
    shown: Option<ShownConflict>,
    /// Result field. Refilled with the current side whenever the shown conflict changes (otherwise keep the edited text).
    result: Entity<EditorView>,
}

/// One conflict shown side by side (a copy).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ShownConflict {
    /// Its index (1-based) and the total count.
    pub(crate) index: usize,
    pub(crate) count: usize,
    /// Line number of `<<<<<<<` (1-based).
    pub(crate) line: usize,
    pub(crate) ours: String,
    pub(crate) base: Option<String>,
    pub(crate) theirs: String,
    pub(crate) ours_label: String,
    pub(crate) theirs_label: String,
}

/// Buttons of the side-by-side surface.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ConflictViewAct {
    Resolve(ConflictSide),
    /// Resolve with the text in the result field (also ⌘⏎ inside the field).
    ResolveWithResult,
    /// Refill the result field with that text.
    Fill(ResultSeed),
    Next,
}

/// Source for filling the result field.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ResultSeed {
    Side(ConflictSide),
    /// Base (shown only when diff3 markers exist).
    Base,
}

/// Text to put in the result field (normalize newlines to `\n`; the field is an editor, so do not show CRLF's `\r`).
pub(crate) fn seed_text(shown: &ShownConflict, seed: ResultSeed) -> String {
    let text = match seed {
        ResultSeed::Side(ConflictSide::Ours) => shown.ours.clone(),
        ResultSeed::Side(ConflictSide::Theirs) => shown.theirs.clone(),
        ResultSeed::Side(ConflictSide::Both) => format!("{}{}", shown.ours, shown.theirs),
        ResultSeed::Base => shown.base.clone().unwrap_or_default(),
    };
    text.replace("\r\n", "\n")
}

/// Turn the result field's text into text replacing the whole conflict (markers included). Empty removes the conflict entirely.
/// Otherwise preserve the final newline (adding one if missing, so it does not join the next line). Write CRLF to CRLF files.
pub(crate) fn result_for_file(result: &str, crlf: bool) -> String {
    if result.is_empty() {
        return String::new();
    }
    let mut text = result.replace("\r\n", "\n");
    if !text.ends_with('\n') {
        text.push('\n');
    }
    if crlf {
        text = text.replace('\n', "\r\n");
    }
    text
}

/// Whether that file uses CRLF (decided at the end of the `<<<<<<<` line; git writes marker lines with the file's line endings.
/// Incoming-side CRLF lines may be mixed into the conflict body, so do not decide from the body).
pub(crate) fn marker_line_is_crlf(text: &str, block: &ConflictBlock) -> bool {
    text.get(block.whole.clone())
        .and_then(|whole| whole.split_once('\n'))
        .is_some_and(|(marker, _)| marker.ends_with('\r'))
}

/// Max lines to show in one column (anything beyond is counted only).
const VIEW_MAX_LINES: usize = 400;

/// In-progress git operation (target of abort).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum InProgress {
    Merge,
    Rebase,
}

impl Workspace {
    /// Recount conflicts in the active editor (only when the version changed, from `on_editor_changed`).
    pub(crate) fn refresh_conflicts(
        &mut self,
        editor: &Entity<EditorView>,
        cx: &mut Context<Self>,
    ) {
        if self.active_editor().as_ref() != Some(editor) {
            return;
        }
        let id = editor.entity_id();
        let view = editor.read(cx);
        let version = view.buffer().version();
        if self
            .chrome
            .conflicts
            .as_ref()
            .is_some_and(|cache| cache.editor == id && cache.version == version)
        {
            return;
        }
        let blocks = if view.buffer().len_bytes() > MAX_SCAN_BYTES {
            Vec::new()
        } else {
            let text = view.buffer().text();
            if text.contains("<<<<<<<") {
                parse_conflicts(&text)
            } else {
                Vec::new()
            }
        };
        self.chrome.conflicts = Some(ConflictCache {
            editor: id,
            version,
            blocks: blocks.into(),
        });
        self.refresh_conflict_view(cx);
    }

    /// Active editor and its conflicts (`None` if absent or before recounting).
    fn active_conflicts(&self) -> Option<(Entity<EditorView>, Rc<[ConflictBlock]>)> {
        let editor = self.active_editor()?;
        let cache = self.chrome.conflicts.as_ref()?;
        (cache.editor == editor.entity_id() && !cache.blocks.is_empty())
            .then(|| (editor, cache.blocks.clone()))
    }

    /// Resolve the conflict at the caret (else after it, else the first) with `side` (band button / palette).
    pub(crate) fn resolve_conflict(&mut self, side: ConflictSide, cx: &mut Context<Self>) {
        self.replace_conflict(conflict_at, |text, block| resolution(text, block, side), cx);
    }

    /// Replace the conflict shown by the side-by-side surface (not the caret's conflict). Even if F8 or ⌃G inside the field moves
    /// the main caret, resolve what is being shown. Do nothing if the copy is stale.
    fn replace_shown_conflict(
        &mut self,
        make: impl FnOnce(&str, &ConflictBlock) -> String,
        cx: &mut Context<Self>,
    ) {
        let Some(shown) = self
            .chrome
            .conflict_view
            .as_ref()
            .and_then(|view| view.shown.clone())
        else {
            return;
        };
        self.replace_conflict(
            |blocks, _caret| {
                let index = shown.index.checked_sub(1)?;
                blocks
                    .get(index)
                    .filter(|block| block.line + 1 == shown.line)
                    .map(|_| index)
            },
            make,
            cx,
        );
    }

    /// Replace the conflict chosen by `pick` (conflict order and caret → index) with `make`'s text, markers included
    /// (one edit). Move the caret to the replacement.
    fn replace_conflict(
        &mut self,
        pick: impl FnOnce(&[ConflictBlock], usize) -> Option<usize>,
        make: impl FnOnce(&str, &ConflictBlock) -> String,
        cx: &mut Context<Self>,
    ) {
        let Some((editor, blocks)) = self.active_conflicts() else {
            let color = self.accent();
            self.push_toast(i18n::t!("conflict.none").into(), color, cx);
            return;
        };
        let (range, text) = {
            let view = editor.read(cx);
            let caret = view
                .buffer()
                .selections()
                .first()
                .map_or(0, |selection| selection.head);
            let Some(index) = pick(&blocks, caret) else {
                return;
            };
            let block = &blocks[index];
            (block.whole.clone(), make(&view.buffer().text(), block))
        };
        editor.update(cx, |view, cx| {
            view.replace_ranges(std::slice::from_ref(&range), &text, cx);
            view.select_byte_range(range.start..range.start, cx);
        });
        self.refresh_conflicts(&editor, cx);
        cx.notify();
    }

    /// Go to the next conflict (after the caret, wrapping to the top).
    pub(crate) fn next_conflict(&mut self, cx: &mut Context<Self>) {
        let Some((editor, blocks)) = self.active_conflicts() else {
            let color = self.accent();
            self.push_toast(i18n::t!("conflict.none").into(), color, cx);
            return;
        };
        let caret = editor
            .read(cx)
            .buffer()
            .selections()
            .first()
            .map_or(0, |selection| selection.head);
        let target = blocks
            .iter()
            .find(|block| block.whole.start > caret)
            .or_else(|| blocks.first())
            .map(|block| block.whole.start);
        if let Some(start) = target {
            editor.update(cx, |view, cx| view.select_byte_range(start..start, cx));
        }
    }

    /// "Next" on the side-by-side surface: move the caret to the conflict after the one shown (wrapping to the top). Not the one after
    /// the caret but **the one after what is shown** (even if the caret is before the first conflict, one step advances to the second).
    fn show_next_conflict(&mut self, cx: &mut Context<Self>) {
        let Some((editor, blocks)) = self.active_conflicts() else {
            return;
        };
        let Some(shown) = self
            .chrome
            .conflict_view
            .as_ref()
            .and_then(|view| view.shown.as_ref())
        else {
            return;
        };
        let next = shown.index % blocks.len();
        if let Some(start) = blocks.get(next).map(|block| block.whole.start) {
            editor.update(cx, |view, cx| view.select_byte_range(start..start, cx));
        }
    }

    /// Band's "Compare side by side" / palette "Merge: Compare Conflicts Side by Side".
    pub(crate) fn show_conflict_side_by_side(
        &mut self,
        _: &ShowConflictSideBySide,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(shown) = self.conflict_snapshot(cx) else {
            let color = self.accent();
            self.push_toast(i18n::t!("conflict.none").into(), color, cx);
            return;
        };
        let theme = self.theme.clone();
        let accent = self.accent();
        let (font_size, tab_size) = {
            let current = settings::get(cx);
            (current.font_size, current.tab_size)
        };
        let seed = seed_text(&shown, ResultSeed::Side(ConflictSide::Ours));
        let result = cx.new(|cx| {
            let mut editor = EditorView::new(Buffer::new(), theme, accent, cx);
            editor.set_typography(font_size, tab_size, cx);
            editor.set_plain_text(&seed, cx);
            editor
        });
        let Some(editor) = self.active_editor().map(|editor| editor.entity_id()) else {
            return;
        };
        let focus = cx.focus_handle();
        window.focus(&result.read(cx).focus_handle(cx), cx);
        self.chrome.conflict_view = Some(ConflictView {
            focus,
            editor,
            shown: Some(shown),
            result,
        });
        cx.notify();
    }

    /// A surface whose original editor is gone (another tab opened, closed, or project switched) or which has no conflict left to show.
    /// Not painted and closed before the next paint ([`Self::process_pending_shell_effects`]).
    /// There are many ways to leave a tab (selecting, opening, closing, switching projects) and not all of them refresh the copy,
    /// so the showing side checks it.
    pub(crate) fn conflict_view_is_stale(&self) -> bool {
        self.chrome.conflict_view.as_ref().is_some_and(|view| {
            view.shown.is_none()
                || self.active_editor().map(|editor| editor.entity_id()) != Some(view.editor)
        })
    }

    /// Close (Esc, outside, close button, or conflict gone). Return focus to the editor.
    pub(crate) fn close_conflict_view(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.chrome.conflict_view.take().is_none() {
            return;
        }
        if let Some(editor) = self.active_editor() {
            let handle = editor.read(cx).focus_handle(cx);
            window.focus(&handle, cx);
        }
        cx.notify();
    }

    /// Buttons on the side-by-side surface: same resolution as the band (or next), then show the next conflict. Close if none left.
    pub(crate) fn conflict_view_act(
        &mut self,
        act: ConflictViewAct,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match act {
            ConflictViewAct::Resolve(side) => {
                self.replace_shown_conflict(|text, block| resolution(text, block, side), cx)
            }
            ConflictViewAct::ResolveWithResult => {
                let Some(result) = self
                    .chrome
                    .conflict_view
                    .as_ref()
                    .map(|view| view.result.read(cx).plain_text())
                else {
                    return;
                };
                self.replace_shown_conflict(
                    |text, block| result_for_file(&result, marker_line_is_crlf(text, block)),
                    cx,
                );
            }
            ConflictViewAct::Fill(seed) => {
                if let Some(view) = self.chrome.conflict_view.as_ref() {
                    if let Some(shown) = &view.shown {
                        let text = seed_text(shown, seed);
                        view.result
                            .update(cx, |editor, cx| editor.set_plain_text(&text, cx));
                    }
                }
            }
            ConflictViewAct::Next => self.show_next_conflict(cx),
        }
        self.refresh_conflict_view(cx);
        match self.chrome.conflict_view.as_ref() {
            // Return focus to the result field so typing still works after clicking (a click moves focus to the button card).
            Some(view) => {
                let focus = view.result.read(cx).focus_handle(cx);
                window.focus(&focus, cx);
            }
            // No conflicts left and closed: do not wait for the next paint to return to the editor.
            None => {
                if let Some(focus) = self.take_pending_focus() {
                    window.focus(&focus, cx);
                }
            }
        }
    }

    /// Refresh the copy while open (the caret's conflict changed or the buffer changed). If the shown conflict changed, refill the
    /// result field with the current side (otherwise keep the in-progress edit).
    ///
    /// Close if moved to another tab or the conflict vanished (rewritten outside). This has no window, so focus returns to the editor
    /// on the next paint (leaving it open would refill the field on return and lose the in-progress edit, while focus stayed in the
    /// editor below and neither Esc nor ⌘⏎ reached it).
    fn refresh_conflict_view(&mut self, cx: &mut Context<Self>) {
        let Some(opened_for) = self.chrome.conflict_view.as_ref().map(|view| view.editor) else {
            return;
        };
        let active = self.active_editor();
        let shown = if active.as_ref().map(|editor| editor.entity_id()) == Some(opened_for) {
            self.conflict_snapshot(cx)
        } else {
            None
        };
        if shown.is_none() {
            self.chrome.conflict_view = None;
            if let Some(editor) = active {
                self.queue_shell_effect(ShellEffect::FocusNextFrame(
                    editor.read(cx).focus_handle(cx),
                ));
            }
            cx.notify();
            return;
        }
        if let Some(view) = self.chrome.conflict_view.as_mut() {
            if view.shown != shown {
                if let Some(shown) = &shown {
                    let seed = seed_text(shown, ResultSeed::Side(ConflictSide::Ours));
                    view.result
                        .update(cx, |editor, cx| editor.set_plain_text(&seed, cx));
                }
                view.shown = shown;
            }
        }
        cx.notify();
    }

    /// Copy of the conflict at the caret (else after it, else first; read the whole file only once).
    fn conflict_snapshot(&self, cx: &App) -> Option<ShownConflict> {
        let (editor, blocks) = self.active_conflicts()?;
        let view = editor.read(cx);
        let caret = view
            .buffer()
            .selections()
            .first()
            .map_or(0, |selection| selection.head);
        let index = conflict_at(&blocks, caret)?;
        let block = &blocks[index];
        let text = view.buffer().text();
        let section = |range: &Range<usize>| text.get(range.clone()).map(str::to_string);
        Some(ShownConflict {
            index: index + 1,
            count: blocks.len(),
            line: block.line + 1,
            ours: section(&block.ours)?,
            base: block.base.as_ref().and_then(section),
            theirs: section(&block.theirs)?,
            ours_label: block.ours_label.clone(),
            theirs_label: block.theirs_label.clone(),
        })
    }

    fn on_conflict_view_key_down(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if event.keystroke.key.as_str() == "escape" {
            self.close_conflict_view(window, cx);
        }
    }

    /// One side-by-side surface (center of screen, 86% wide, 86% high): columns for current / base / incoming, result field below,
    /// and the same buttons as the band.
    pub(crate) fn render_conflict_view(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        if self.conflict_view_is_stale() {
            return None;
        }
        let view = self.chrome.conflict_view.as_ref()?;
        let shown = view.shown.clone()?;
        let theme = self.theme.clone();
        let named = |side: String, name: &str| {
            if name.is_empty() {
                side
            } else {
                format!("{side}（{name}）")
            }
        };
        let column = |id: &'static str, title: String, body: &str| {
            let lines: Vec<&str> = body.lines().collect();
            let hidden = lines.len().saturating_sub(VIEW_MAX_LINES);
            let content = if lines.is_empty() {
                div()
                    .text_color(theme.fg2)
                    .child(SharedString::from(i18n::t!("conflict.view_empty")))
            } else {
                div()
                    .flex()
                    .flex_col()
                    .children(lines.into_iter().take(VIEW_MAX_LINES).map(|line| {
                        div()
                            .min_h(px(17.))
                            .child(SharedString::from(line.replace('\t', "    ")))
                    }))
                    .when(hidden > 0, |list| {
                        list.child(div().text_color(theme.fg2).child(SharedString::from(
                            i18n::t!("conflict.view_more", "count" => hidden),
                        )))
                    })
            };
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .border_1()
                .border_color(theme.border)
                .rounded(px(6.))
                .overflow_hidden()
                .child(
                    div()
                        .flex_none()
                        .px(px(10.))
                        .py(px(5.))
                        .bg(theme.bg1)
                        .border_b_1()
                        .border_color(theme.border)
                        .text_size(px(11.))
                        .text_color(theme.fg1)
                        .child(SharedString::from(title)),
                )
                .child(
                    div()
                        .id(id)
                        .flex_1()
                        .min_h_0()
                        .overflow_y_scroll()
                        .px(px(10.))
                        .py(px(6.))
                        .font_family(ui::code_font(cx))
                        .text_size(px(12.))
                        .text_color(theme.fg0)
                        .child(content),
                )
        };
        let button = |id: &'static str, label: String| {
            div()
                .id(id)
                .flex_none()
                .px(px(10.))
                .py(px(4.))
                .rounded(px(6.))
                .border_1()
                .border_color(theme.warn.alpha(0.5))
                .text_size(px(11.5))
                .text_color(theme.fg0)
                .cursor_pointer()
                .hover(|style| style.bg(theme.warn.alpha(0.18)))
                .child(SharedString::from(label))
        };
        let act = |act: ConflictViewAct| {
            cx.listener(move |this, _: &MouseDownEvent, window, cx| {
                this.conflict_view_act(act, window, cx)
            })
        };
        let ours_title = named(i18n::t!("conflict.ours"), &shown.ours_label);
        let theirs_title = named(i18n::t!("conflict.theirs"), &shown.theirs_label);
        let mut columns = div().flex_1().min_h_0().flex().gap(px(8.)).child(column(
            "conflict-view-ours",
            ours_title.clone(),
            &shown.ours,
        ));
        if let Some(base) = &shown.base {
            columns = columns.child(column(
                "conflict-view-base",
                i18n::t!("conflict.view_base"),
                base,
            ));
        }
        columns = columns.child(column(
            "conflict-view-theirs",
            theirs_title.clone(),
            &shown.theirs,
        ));
        let fill = |id: &'static str, label: String, seed: ResultSeed| {
            div()
                .id(id)
                .flex_none()
                .text_color(theme.fg2)
                .cursor_pointer()
                .hover(|style| style.text_color(theme.fg0))
                .child(SharedString::from(label))
                .on_mouse_down(MouseButton::Left, act(ConflictViewAct::Fill(seed)))
        };
        let result = div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .border_1()
            .border_color(theme.border)
            .rounded(px(6.))
            .overflow_hidden()
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .px(px(10.))
                    .py(px(5.))
                    .bg(theme.bg1)
                    .border_b_1()
                    .border_color(theme.border)
                    .text_size(px(11.))
                    .child(div().flex_1().min_w_0().text_color(theme.fg1).child(
                        SharedString::from(i18n::t!(
                            "conflict.view_result",
                            "key" => keymap_core::keystroke_label("cmd-enter")
                        )),
                    ))
                    .child(fill(
                        "conflict-view-fill-ours",
                        i18n::t!("conflict.view_fill_ours"),
                        ResultSeed::Side(ConflictSide::Ours),
                    ))
                    .when(shown.base.is_some(), |header| {
                        header.child(fill(
                            "conflict-view-fill-base",
                            i18n::t!("conflict.view_fill_base"),
                            ResultSeed::Base,
                        ))
                    })
                    .child(fill(
                        "conflict-view-fill-theirs",
                        i18n::t!("conflict.view_fill_theirs"),
                        ResultSeed::Side(ConflictSide::Theirs),
                    ))
                    .child(fill(
                        "conflict-view-fill-both",
                        i18n::t!("conflict.view_fill_both"),
                        ResultSeed::Side(ConflictSide::Both),
                    )),
            )
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .overflow_hidden()
                    .child(view.result.clone()),
            );
        let card = div()
            .track_focus(&view.focus)
            .on_key_down(cx.listener(Self::on_conflict_view_key_down))
            // Esc and ⌘⏎ in the result field (an editor) bubble up as actions if the editor does not consume them.
            .on_action(cx.listener(|this, _: &editor_view::Cancel, window, cx| {
                this.close_conflict_view(window, cx)
            }))
            .on_action(
                cx.listener(|this, _: &agent_panel::SubmitPrompt, window, cx| {
                    this.conflict_view_act(ConflictViewAct::ResolveWithResult, window, cx)
                }),
            )
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .w(gpui::relative(0.86))
            .h(gpui::relative(0.86))
            .flex()
            .flex_col()
            .gap(px(10.))
            .p(px(14.))
            .rounded(px(10.))
            .bg(theme.bg2)
            .border_1()
            .border_color(theme.border)
            .shadow(vec![gpui::BoxShadow::new(
                px(0.),
                px(12.),
                gpui::hsla(0., 0., 0., 0.5),
            )
            .blur_radius(px(28.))])
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .text_size(px(13.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.fg0)
                    .child(SharedString::from(i18n::t!(
                        "conflict.view_title",
                        "index" => shown.index,
                        "count" => shown.count,
                        "line" => shown.line
                    ))),
            )
            .child(columns)
            .child(result)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(px(10.5))
                            .text_color(theme.fg2)
                            .when(shown.base.is_none(), |hint| {
                                hint.child(SharedString::from(i18n::t!("conflict.view_no_base")))
                            }),
                    )
                    .child(
                        button("conflict-view-use-result", i18n::t!("conflict.use_result"))
                            .on_mouse_down(
                                MouseButton::Left,
                                act(ConflictViewAct::ResolveWithResult),
                            ),
                    )
                    .child(button("conflict-view-use-ours", ours_title).on_mouse_down(
                        MouseButton::Left,
                        act(ConflictViewAct::Resolve(ConflictSide::Ours)),
                    ))
                    .child(
                        button("conflict-view-use-theirs", theirs_title).on_mouse_down(
                            MouseButton::Left,
                            act(ConflictViewAct::Resolve(ConflictSide::Theirs)),
                        ),
                    )
                    .child(
                        button("conflict-view-use-both", i18n::t!("conflict.both")).on_mouse_down(
                            MouseButton::Left,
                            act(ConflictViewAct::Resolve(ConflictSide::Both)),
                        ),
                    )
                    .child(
                        button("conflict-view-next", i18n::t!("conflict.next"))
                            .on_mouse_down(MouseButton::Left, act(ConflictViewAct::Next)),
                    )
                    .child(
                        div()
                            .id("conflict-view-close")
                            .flex_none()
                            .px(px(10.))
                            .py(px(4.))
                            .rounded(px(6.))
                            .border_1()
                            .border_color(theme.border)
                            .text_size(px(11.5))
                            .text_color(theme.fg1)
                            .cursor_pointer()
                            .hover(|style| style.bg(theme.bg3).text_color(theme.fg0))
                            .child(SharedString::from(i18n::t!("conflict.view_close")))
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, _, window, cx| {
                                    this.close_conflict_view(window, cx)
                                }),
                            ),
                    ),
            );
        Some(
            div()
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .bg(gpui::hsla(0., 0., 0., 0.25))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, window, cx| this.close_conflict_view(window, cx)),
                )
                .child(card)
                .into_any_element(),
        )
    }

    /// Palette "Git: Abort Merge / Rebase": detect the in-progress one and abort after confirmation.
    pub(crate) fn abort_merge_or_rebase(
        &mut self,
        _: &AbortMergeOrRebase,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(worktree) = self.active_worktree() else {
            return;
        };
        let host = worktree.host().clone();
        let root = worktree.root().to_path_buf();
        cx.spawn_in(window, async move |workspace, cx| {
            let found = cx
                .background_executor()
                .spawn({
                    let host = host.clone();
                    let root = root.clone();
                    async move { in_progress(host.as_ref(), &root) }
                })
                .await;
            let Some(kind) = found else {
                workspace
                    .update(cx, |workspace, cx| {
                        let color = workspace.accent();
                        workspace.push_toast(
                            i18n::t!("conflict.nothing_to_abort").into(),
                            color,
                            cx,
                        );
                    })
                    .ok();
                return;
            };
            let (message, detail, button) = match kind {
                InProgress::Merge => (
                    i18n::t!("conflict.abort_merge_title"),
                    i18n::t!("conflict.abort_merge_detail"),
                    i18n::t!("conflict.abort_merge_confirm"),
                ),
                InProgress::Rebase => (
                    i18n::t!("conflict.abort_rebase_title"),
                    i18n::t!("conflict.abort_rebase_detail"),
                    i18n::t!("conflict.abort_rebase_confirm"),
                ),
            };
            let Ok(answer) = workspace.update_in(cx, |_, window, cx| {
                window.prompt(
                    PromptLevel::Warning,
                    &message,
                    Some(&detail),
                    &[
                        PromptButton::ok(button),
                        PromptButton::cancel(i18n::t!("conflict.abort_cancel")),
                    ],
                    cx,
                )
            }) else {
                return;
            };
            if answer.await != Ok(0) {
                return;
            }
            let aborted = cx
                .background_executor()
                .spawn(async move { abort(host.as_ref(), &root, kind) })
                .await;
            workspace
                .update(cx, |workspace, cx| {
                    let color = workspace.accent();
                    match aborted {
                        Ok(()) => {
                            workspace.push_toast(i18n::t!("conflict.aborted").into(), color, cx);
                            workspace.refresh_git_status(cx);
                        }
                        Err(error) => workspace.push_failure_toast(
                            SharedString::from(format!("{error:#}")),
                            None,
                            cx,
                        ),
                    }
                })
                .ok();
        })
        .detach();
    }

    /// Band above the editor (only while conflicts exist): `⑂ N conflicts (line M)` + current / incoming / both / next.
    pub(crate) fn render_conflict_bar(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let (editor, blocks) = self.active_conflicts()?;
        let caret = editor
            .read(cx)
            .buffer()
            .selections()
            .first()
            .map_or(0, |selection| selection.head);
        let block = &blocks[conflict_at(&blocks, caret)?];
        let theme = self.theme.clone();
        let label = |side: &str, name: &str| {
            if name.is_empty() {
                side.to_string()
            } else {
                format!("{side}（{name}）")
            }
        };
        let ours = label(&i18n::t!("conflict.ours"), &block.ours_label);
        let theirs = label(&i18n::t!("conflict.theirs"), &block.theirs_label);
        let button = |id: &'static str, text: String| {
            div()
                .id(id)
                .flex_none()
                .h(px(20.))
                .px(px(8.))
                .rounded(px(5.))
                .flex()
                .items_center()
                .border_1()
                .border_color(theme.warn.alpha(0.5))
                .text_size(px(11.))
                .text_color(theme.fg0)
                .cursor_pointer()
                .hover(|style| style.bg(theme.warn.alpha(0.18)))
                .child(SharedString::from(text))
        };
        Some(
            div()
                .id("conflict-bar")
                .flex()
                .items_center()
                .gap(px(8.))
                .h(px(30.))
                .px(px(12.))
                .flex_none()
                .bg(theme.warn.alpha(0.12))
                .border_b_1()
                .border_color(theme.warn.alpha(0.4))
                .text_size(px(11.5))
                .text_color(theme.fg0)
                .child(SharedString::from(i18n::t!(
                    "conflict.bar",
                    "count" => blocks.len(),
                    "line" => block.line + 1
                )))
                .child(div().flex_1())
                .child(button("conflict-ours", ours).on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, _window, cx| {
                        this.resolve_conflict(ConflictSide::Ours, cx)
                    }),
                ))
                .child(button("conflict-theirs", theirs).on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, _window, cx| {
                        this.resolve_conflict(ConflictSide::Theirs, cx)
                    }),
                ))
                .child(
                    button("conflict-both", i18n::t!("conflict.both")).on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, _window, cx| {
                            this.resolve_conflict(ConflictSide::Both, cx)
                        }),
                    ),
                )
                .child(
                    button("conflict-next", i18n::t!("conflict.next")).on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, _window, cx| this.next_conflict(cx)),
                    ),
                )
                .child(
                    button("conflict-side-by-side", i18n::t!("conflict.side_by_side"))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _, window, cx| {
                                this.show_conflict_side_by_side(&ShowConflictSideBySide, window, cx)
                            }),
                        ),
                )
                .into_any_element(),
        )
    }
}

/// In-progress merge / rebase (`None` if neither). Ask git in the worktree for the right location.
/// Check rebase first: when `git rebase -r` stops on a merge conflict MERGE_HEAD also exists, and `merge --abort` will not
/// cancel it, leaving the rebase behind (with HEAD still detached).
fn in_progress(host: &dyn host::Host, root: &Path) -> Option<InProgress> {
    let git = |args: &[&str]| {
        host.run_command(&host::CommandSpec::new("git", root).args(args.iter().copied()))
            .ok()
            .filter(|output| output.status_code == Some(0))
            .map(|output| String::from_utf8_lossy(&output.stdout).trim().to_string())
    };
    for directory in ["rebase-merge", "rebase-apply"] {
        let Some(path) = git(&["rev-parse", "--git-path", directory]) else {
            continue;
        };
        if exists_from(host, &root.join(path)) {
            return Some(InProgress::Rebase);
        }
    }
    if git(&["rev-parse", "-q", "--verify", "MERGE_HEAD"]).is_some() {
        return Some(InProgress::Merge);
    }
    None
}

/// Whether `path` exists.
fn exists_from(host: &dyn host::Host, path: &Path) -> bool {
    host.metadata(path).is_ok()
}

fn abort(host: &dyn host::Host, root: &Path, kind: InProgress) -> anyhow::Result<()> {
    let args: &[&str] = match kind {
        InProgress::Merge => &["merge", "--abort"],
        InProgress::Rebase => &["rebase", "--abort"],
    };
    let output =
        host.run_command(&host::CommandSpec::new("git", root).args(args.iter().copied()))?;
    anyhow::ensure!(
        output.status_code == Some(0),
        "{}",
        String::from_utf8_lossy(&output.stderr).trim()
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const TWO_WAY: &str = "fn a() {}\n<<<<<<< HEAD\nlet x = 1;\n=======\nlet x = 2;\nlet y = 3;\n>>>>>>> feature/x\nfn b() {}\n";

    const THREE_WAY: &str = "<<<<<<< HEAD\nlet x = 1;\n||||||| base\nlet x = 0;\n=======\nlet x = 2;\n>>>>>>> feature/x\n";

    /// Also pick up base (common ancestor) if diff3 markers (`|||||||`) exist. Absent for two-way markers.
    #[test]
    fn the_base_comes_from_diff3_markers() {
        let block = &parse_conflicts(THREE_WAY)[0];
        assert_eq!(&THREE_WAY[block.ours.clone()], "let x = 1;\n");
        assert_eq!(
            block.base.clone().map(|base| &THREE_WAY[base]),
            Some("let x = 0;\n")
        );
        assert_eq!(&THREE_WAY[block.theirs.clone()], "let x = 2;\n");
        assert_eq!(parse_conflicts(TWO_WAY)[0].base, None);
    }

    /// Compare side by side (O19): show current / base / incoming for the caret's conflict; buttons resolve like the band and
    /// show the next conflict, closing when none are left. If there are no conflicts, notify without opening.
    #[gpui::test]
    fn conflicts_can_be_compared_side_by_side(cx: &mut gpui::TestAppContext) {
        let root =
            std::env::temp_dir().join(format!("mycoder_conflicts_view_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let settings_path = root.join("settings.json");
        std::fs::write(
            &settings_path,
            r#"{"onboarded":true,"agent_prewarm":false}"#,
        )
        .unwrap();
        let file = root.join("merge.rs");
        std::fs::write(&file, format!("{THREE_WAY}{TWO_WAY}")).unwrap();
        cx.update(|cx| settings::init(Some(settings_path), None, cx));
        let (workspace, cx) = cx.add_window_view(|_window, cx| {
            Workspace::new(vec![root.clone()], Theme::dark(), None, cx)
        });
        workspace.update_in(cx, |workspace, window, cx| {
            for session in workspace.project_sessions.sessions_mut() {
                session._watch = None;
                session._watch_pump = None;
            }
            workspace.open_file_sync(file.clone(), window, cx);
            let editor = workspace.active_editor().expect("editor");
            workspace.refresh_conflicts(&editor, cx);
            workspace.show_conflict_side_by_side(&ShowConflictSideBySide, window, cx);
            let shown = workspace
                .chrome
                .conflict_view
                .as_ref()
                .and_then(|view| view.shown.clone())
                .expect("open");
            assert_eq!((shown.index, shown.count, shown.line), (1, 2, 1));
            assert_eq!(shown.ours, "let x = 1;\n");
            assert_eq!(shown.base.as_deref(), Some("let x = 0;\n"));
            assert_eq!(shown.theirs, "let x = 2;\n");
            assert_eq!(shown.theirs_label, "feature/x");
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        workspace.update_in(cx, |workspace, window, cx| {
            workspace.conflict_view_act(ConflictViewAct::Resolve(ConflictSide::Theirs), window, cx);
            let shown = workspace
                .chrome
                .conflict_view
                .as_ref()
                .and_then(|view| view.shown.clone())
                .expect("show the next conflict");
            assert_eq!((shown.index, shown.count), (1, 1));
            assert_eq!(shown.base, None, "two-way markers only");
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        workspace.update_in(cx, |workspace, window, cx| {
            workspace.conflict_view_act(ConflictViewAct::Resolve(ConflictSide::Ours), window, cx);
            assert!(
                workspace.chrome.conflict_view.is_none(),
                "closes when none are left"
            );
            let editor = workspace.active_editor().expect("editor");
            assert_eq!(
                editor.read(cx).plain_text(),
                "let x = 2;\nfn a() {}\nlet x = 1;\nfn b() {}\n"
            );
            workspace.show_conflict_side_by_side(&ShowConflictSideBySide, window, cx);
            assert!(workspace.chrome.conflict_view.is_none());
            assert!(workspace
                .notifications
                .toasts
                .iter()
                .any(|toast| toast.text.as_ref() == i18n::t!("conflict.none")));
        });
        let _ = std::fs::remove_dir_all(&root);
    }

    /// A window with one file containing conflict markers (with the default keymap so ⌘⏎ / Esc go through as real keys).
    fn open_conflicted<'a>(
        cx: &'a mut gpui::TestAppContext,
        name: &str,
        content: &str,
    ) -> (Entity<Workspace>, &'a mut gpui::VisualTestContext, PathBuf) {
        let root =
            std::env::temp_dir().join(format!("mycoder_conflicts_{name}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let settings_path = root.join("settings.json");
        std::fs::write(
            &settings_path,
            r#"{"onboarded":true,"agent_prewarm":false}"#,
        )
        .unwrap();
        let file = root.join("merge.rs");
        std::fs::write(&file, content).unwrap();
        cx.update(|cx| {
            settings::init(Some(settings_path), None, cx);
            let bindings = keymap_core::load_bindings(keymap_core::DEFAULT_KEYMAP_JSON, cx)
                .expect("default keymap loads");
            cx.bind_keys(bindings);
        });
        let (workspace, cx) = cx.add_window_view(|_window, cx| {
            Workspace::new(vec![root.clone()], Theme::dark(), None, cx)
        });
        workspace.update_in(cx, |workspace, window, cx| {
            for session in workspace.project_sessions.sessions_mut() {
                session._watch = None;
                session._watch_pump = None;
            }
            workspace.open_file_sync(file.clone(), window, cx);
            let editor = workspace.active_editor().expect("editor");
            workspace.refresh_conflicts(&editor, cx);
            workspace.show_conflict_side_by_side(&ShowConflictSideBySide, window, cx);
        });
        (workspace, cx, root)
    }

    /// The result field and its focus (only while open).
    fn result_of(workspace: &Workspace, window: &Window, cx: &App) -> Option<(String, bool)> {
        let view = workspace.chrome.conflict_view.as_ref()?;
        let result = view.result.read(cx);
        Some((
            result.plain_text(),
            result.focus_handle(cx).is_focused(window),
        ))
    }

    /// Result field (O19): starts with the current side (focus in the field), can be refilled with base / both, and can
    /// resolve with the edited text (⌘⏎ inside the field; a final newline is added). On resolve, refill with the next conflict's
    /// current side. Esc closes even from inside the field, and an empty result removes the conflict entirely.
    #[gpui::test]
    fn a_conflict_is_resolved_with_the_edited_result(cx: &mut gpui::TestAppContext) {
        let (workspace, cx, root) = open_conflicted(cx, "result", &format!("{THREE_WAY}{TWO_WAY}"));
        workspace.update_in(cx, |workspace, window, cx| {
            assert_eq!(
                result_of(workspace, window, cx),
                Some(("let x = 1;\n".to_string(), true)),
                "starts with the current side and focus is in the field"
            );
            workspace.conflict_view_act(ConflictViewAct::Fill(ResultSeed::Base), window, cx);
            assert_eq!(
                result_of(workspace, window, cx).map(|(text, _)| text),
                Some("let x = 0;\n".to_string())
            );
            workspace.conflict_view_act(
                ConflictViewAct::Fill(ResultSeed::Side(ConflictSide::Both)),
                window,
                cx,
            );
            assert_eq!(
                result_of(workspace, window, cx),
                Some(("let x = 1;\nlet x = 2;\n".to_string(), true)),
                "typing still works in the field after refilling"
            );
            let result = workspace
                .chrome
                .conflict_view
                .as_ref()
                .map(|view| view.result.clone())
                .expect("field");
            result.update(cx, |editor, cx| editor.set_plain_text("let x = 3;", cx));
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        cx.simulate_input(" // manual");
        cx.simulate_keystrokes("cmd-enter");
        cx.run_until_parked();
        workspace.update_in(cx, |workspace, window, cx| {
            let editor = workspace.active_editor().expect("editor");
            assert_eq!(
                editor.read(cx).plain_text(),
                format!("let x = 3; // manual\n{TWO_WAY}")
            );
            let shown = workspace
                .chrome
                .conflict_view
                .as_ref()
                .and_then(|view| view.shown.clone())
                .expect("show the next conflict");
            assert_eq!((shown.index, shown.count), (1, 1));
            assert_eq!(
                result_of(workspace, window, cx),
                Some(("let x = 1;\n".to_string(), true)),
                "refilled with the next conflict's current side"
            );
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        workspace.update_in(cx, |workspace, window, cx| {
            assert!(
                workspace.chrome.conflict_view.is_none(),
                "Esc inside the field closes"
            );
            workspace.show_conflict_side_by_side(&ShowConflictSideBySide, window, cx);
            let result = workspace
                .chrome
                .conflict_view
                .as_ref()
                .map(|view| view.result.clone())
                .expect("reopened");
            result.update(cx, |editor, cx| editor.set_plain_text("", cx));
            workspace.conflict_view_act(ConflictViewAct::ResolveWithResult, window, cx);
            assert!(
                workspace.chrome.conflict_view.is_none(),
                "closes when none are left"
            );
            let editor = workspace.active_editor().expect("editor");
            assert_eq!(
                editor.read(cx).plain_text(),
                "let x = 3; // manual\nfn a() {}\nfn b() {}\n",
                "an empty result removes the conflict entirely"
            );
        });
        let _ = std::fs::remove_dir_all(&root);
    }

    /// CRLF file: show `\n` in the field and write CRLF back (do not mix line endings in one file).
    #[gpui::test]
    fn the_result_keeps_crlf_line_endings(cx: &mut gpui::TestAppContext) {
        let crlf = "fn a() {}\r\n<<<<<<< HEAD\r\nlet x = 1;\r\n=======\r\nlet x = 2;\r\n>>>>>>> b\r\nfn b() {}\r\n";
        let (workspace, cx, root) = open_conflicted(cx, "crlf", crlf);
        workspace.update_in(cx, |workspace, window, cx| {
            assert_eq!(
                result_of(workspace, window, cx).map(|(text, _)| text),
                Some("let x = 1;\n".to_string())
            );
            let result = workspace
                .chrome
                .conflict_view
                .as_ref()
                .map(|view| view.result.clone())
                .expect("field");
            result.update(cx, |editor, cx| {
                editor.set_plain_text("let x = 3;\nlet y = 4;", cx)
            });
            workspace.conflict_view_act(ConflictViewAct::ResolveWithResult, window, cx);
            let editor = workspace.active_editor().expect("editor");
            assert_eq!(
                editor.read(cx).plain_text(),
                "fn a() {}\r\nlet x = 3;\r\nlet y = 4;\r\nfn b() {}\r\n"
            );
        });
        let _ = std::fs::remove_dir_all(&root);
    }

    /// The side-by-side surface resolves the conflict it is showing (O19, review): even if F8 or ⌃G in the field moves the main
    /// caret to another conflict, replace what is shown. "Next" advances past what is shown (even if the caret is before the first
    /// conflict, one step reaches the second; after the last wraps to the first).
    #[gpui::test]
    fn the_card_resolves_the_conflict_it_shows(cx: &mut gpui::TestAppContext) {
        let content = format!("head\n{TWO_WAY}{THREE_WAY}");
        let (workspace, cx, root) = open_conflicted(cx, "shown", &content);
        workspace.update_in(cx, |workspace, window, cx| {
            let shown = |workspace: &Workspace| {
                workspace
                    .chrome
                    .conflict_view
                    .as_ref()
                    .and_then(|view| view.shown.as_ref())
                    .map(|shown| (shown.index, shown.count))
            };
            assert_eq!(
                shown(workspace),
                Some((1, 2)),
                "caret is before the first conflict"
            );
            workspace.conflict_view_act(ConflictViewAct::Next, window, cx);
            assert_eq!(
                shown(workspace),
                Some((2, 2)),
                "one step reaches the second"
            );
            workspace.conflict_view_act(ConflictViewAct::Next, window, cx);
            assert_eq!(
                shown(workspace),
                Some((1, 2)),
                "after the last wraps to the first"
            );
            // Keep showing the first while moving only the main caret into the second conflict (as F8 / ⌃G would).
            let editor = workspace.active_editor().expect("editor");
            let second = content.rfind("<<<<<<<").expect("second") + 3;
            editor.update(cx, |editor, cx| {
                editor.select_byte_range(second..second, cx)
            });
            let result = workspace
                .chrome
                .conflict_view
                .as_ref()
                .map(|view| view.result.clone())
                .expect("field");
            result.update(cx, |editor, cx| editor.set_plain_text("let z = 9;", cx));
            workspace.conflict_view_act(ConflictViewAct::ResolveWithResult, window, cx);
            assert_eq!(
                editor.read(cx).plain_text(),
                format!("head\nfn a() {{}}\nlet z = 9;\nfn b() {{}}\n{THREE_WAY}"),
                "replaces the first shown and leaves the second"
            );
            workspace.conflict_view_act(ConflictViewAct::Resolve(ConflictSide::Theirs), window, cx);
            assert_eq!(
                editor.read(cx).plain_text(),
                "head\nfn a() {}\nlet z = 9;\nfn b() {}\nlet x = 2;\n"
            );
            assert!(
                workspace.chrome.conflict_view.is_none(),
                "closes when none are left"
            );
        });
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Moving to another tab closes the surface (O19, review). It does not come back on return (leaving it open would refill the
    /// field and lose the in-progress edit, while focus stayed in the editor below and neither Esc nor ⌘⏎ reached it).
    #[gpui::test]
    fn the_card_closes_when_the_tab_changes(cx: &mut gpui::TestAppContext) {
        let (workspace, cx, root) = open_conflicted(cx, "tabs", THREE_WAY);
        let plain = root.join("plain.rs");
        std::fs::write(&plain, "fn main() {}\n").unwrap();
        workspace.update_in(cx, |workspace, window, cx| {
            workspace.open_file_sync(plain.clone(), window, cx);
            assert!(
                workspace.render_conflict_view(cx).is_none(),
                "not painted above the newly opened tab"
            );
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        cx.run_until_parked();
        workspace.update_in(cx, |workspace, window, cx| {
            assert!(
                workspace.chrome.conflict_view.is_none(),
                "closes on the next paint"
            );
            let merge = workspace
                .active_session_mut()
                .editor_area
                .tabs
                .iter()
                .position(|tab| tab.path.ends_with("merge.rs"))
                .expect("merge.rs tab");
            let plain_tab = workspace
                .active_session_mut()
                .editor_area
                .tabs
                .iter()
                .position(|tab| tab.path.ends_with("plain.rs"))
                .expect("plain.rs tab");
            workspace.select_tab(merge, window, cx);
            assert!(
                workspace.chrome.conflict_view.is_none(),
                "does not come back on return"
            );
            workspace.show_conflict_side_by_side(&ShowConflictSideBySide, window, cx);
            assert!(workspace.chrome.conflict_view.is_some());
            workspace.select_tab(plain_tab, window, cx);
            assert!(
                workspace.chrome.conflict_view.is_none(),
                "selecting another tab also closes it"
            );
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        cx.run_until_parked();
        workspace.update_in(cx, |workspace, window, cx| {
            let editor = workspace.active_editor().expect("editor");
            assert!(editor.read(cx).plain_text().starts_with("fn main"));
            assert!(
                editor.read(cx).focus_handle(cx).is_focused(window),
                "focus moves to the editor we switched to"
            );
        });
        let _ = std::fs::remove_dir_all(&root);
    }

    /// In an LF file, a conflict whose incoming side has CRLF lines writes the result with LF (O19, review).
    /// Decide line endings from the `<<<<<<<` line (deciding from the body would turn the current side's LF lines into CRLF).
    #[gpui::test]
    fn the_result_follows_the_marker_line_ending(cx: &mut gpui::TestAppContext) {
        let mixed = "a\n<<<<<<< HEAD\nx\n=======\ny\r\n>>>>>>> b\nz\n";
        let (workspace, cx, root) = open_conflicted(cx, "mixed", mixed);
        workspace.update_in(cx, |workspace, window, cx| {
            let result = workspace
                .chrome
                .conflict_view
                .as_ref()
                .map(|view| view.result.clone())
                .expect("field");
            result.update(cx, |editor, cx| editor.set_plain_text("p\nq", cx));
            workspace.conflict_view_act(ConflictViewAct::ResolveWithResult, window, cx);
            let editor = workspace.active_editor().expect("editor");
            assert_eq!(editor.read(cx).plain_text(), "a\np\nq\nz\n");
        });
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Text to put in the field and text to write back (empty removes the conflict, a final newline is added, one blank line is kept).
    #[test]
    fn the_result_is_seeded_and_written_back() {
        let shown = ShownConflict {
            index: 1,
            count: 1,
            line: 1,
            ours: "a\r\nb\r\n".to_string(),
            base: None,
            theirs: "c\r\n".to_string(),
            ours_label: String::new(),
            theirs_label: String::new(),
        };
        assert_eq!(
            seed_text(&shown, ResultSeed::Side(ConflictSide::Ours)),
            "a\nb\n"
        );
        assert_eq!(
            seed_text(&shown, ResultSeed::Side(ConflictSide::Both)),
            "a\nb\nc\n"
        );
        assert_eq!(seed_text(&shown, ResultSeed::Base), "");
        assert_eq!(result_for_file("a\nb", true), "a\r\nb\r\n");
        assert_eq!(result_for_file("a\r\nb\n", false), "a\nb\n");
        assert_eq!(result_for_file("", true), "");
        assert_eq!(result_for_file("\n", false), "\n");
    }

    #[test]
    fn conflicts_are_found_with_both_sides_and_labels() {
        let blocks = parse_conflicts(TWO_WAY);
        assert_eq!(blocks.len(), 1);
        let block = &blocks[0];
        assert_eq!(&TWO_WAY[block.ours.clone()], "let x = 1;\n");
        assert_eq!(&TWO_WAY[block.theirs.clone()], "let x = 2;\nlet y = 3;\n");
        assert_eq!(block.ours_label, "HEAD");
        assert_eq!(block.theirs_label, "feature/x");
        assert_eq!(block.line, 1);
        assert!(TWO_WAY[block.whole.clone()].starts_with("<<<<<<<"));
        assert!(TWO_WAY[block.whole.clone()].ends_with("feature/x\n"));
    }

    #[test]
    fn each_side_replaces_the_whole_block() {
        let block = &parse_conflicts(TWO_WAY)[0];
        let apply = |side| {
            let mut text = TWO_WAY.to_string();
            text.replace_range(block.whole.clone(), &resolution(TWO_WAY, block, side));
            text
        };
        assert_eq!(
            apply(ConflictSide::Ours),
            "fn a() {}\nlet x = 1;\nfn b() {}\n"
        );
        assert_eq!(
            apply(ConflictSide::Theirs),
            "fn a() {}\nlet x = 2;\nlet y = 3;\nfn b() {}\n"
        );
        assert_eq!(
            apply(ConflictSide::Both),
            "fn a() {}\nlet x = 1;\nlet x = 2;\nlet y = 3;\nfn b() {}\n"
        );
    }

    /// diff3 (base from `|||||||`) is not included in the current side. Do not misread CRLF, missing final newline, unclosed
    /// markers or marker-like lines (eight in a row, a `=======` in the middle).
    #[test]
    fn diff3_crlf_and_near_markers_are_read_right() {
        let diff3 = "<<<<<<< ours\r\na\r\n||||||| base\r\nold\r\n=======\r\nb\r\n>>>>>>> theirs";
        let blocks = parse_conflicts(diff3);
        assert_eq!(blocks.len(), 1);
        assert_eq!(&diff3[blocks[0].ours.clone()], "a\r\n");
        assert_eq!(&diff3[blocks[0].theirs.clone()], "b\r\n");
        assert_eq!(blocks[0].whole.end, diff3.len());

        assert!(
            parse_conflicts("<<<<<<< HEAD\nx\n=======\ny\n").is_empty(),
            "unclosed"
        );
        assert!(parse_conflicts("<<<<<<<< HEAD\nx\n=======\ny\n>>>>>>> b\n").is_empty());
        assert!(parse_conflicts("a\n=======\nb\n").is_empty());
        // If a new conflict starts before the previous closes, discard the previous one.
        let restarted = "<<<<<<< a\nx\n<<<<<<< b\ny\n=======\nz\n>>>>>>> c\n";
        let blocks = parse_conflicts(restarted);
        assert_eq!(blocks.len(), 1);
        assert_eq!(blocks[0].ours_label, "b");
    }

    /// Band above the editor: count conflicts in the open file and resolve them one by one from the caret's conflict.
    /// Each resolution is one edit. When all are done the band disappears and actions report "No conflicts".
    #[gpui::test]
    fn conflicts_in_the_active_file_are_resolved_one_at_a_time(cx: &mut gpui::TestAppContext) {
        let root = std::env::temp_dir().join(format!("mycoder_conflicts_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let settings_path = root.join("settings.json");
        std::fs::write(
            &settings_path,
            r#"{"onboarded":true,"agent_prewarm":false}"#,
        )
        .unwrap();
        let file = root.join("merge.rs");
        std::fs::write(&file, format!("{TWO_WAY}{TWO_WAY}")).unwrap();
        cx.update(|cx| settings::init(Some(settings_path), None, cx));
        let (workspace, cx) = cx.add_window_view(|_window, cx| {
            Workspace::new(vec![root.clone()], Theme::dark(), None, cx)
        });
        workspace.update_in(cx, |workspace, window, cx| {
            for session in workspace.project_sessions.sessions_mut() {
                session._watch = None;
                session._watch_pump = None;
            }
            workspace.open_file_sync(file.clone(), window, cx);
            let editor = workspace.active_editor().expect("editor");
            workspace.refresh_conflicts(&editor, cx);
            assert_eq!(workspace.active_conflicts().map(|(_, blocks)| blocks.len()), Some(2));
            assert!(workspace.render_conflict_bar(cx).is_some(), "band appears");

            workspace.resolve_conflict(ConflictSide::Ours, cx);
            assert_eq!(workspace.active_conflicts().map(|(_, blocks)| blocks.len()), Some(1));
            workspace.next_conflict(cx);
            workspace.resolve_conflict(ConflictSide::Both, cx);
            assert_eq!(
                editor.read(cx).plain_text(),
                "fn a() {}\nlet x = 1;\nfn b() {}\nfn a() {}\nlet x = 1;\nlet x = 2;\nlet y = 3;\nfn b() {}\n"
            );
            assert!(workspace.active_conflicts().is_none());
            assert!(workspace.render_conflict_bar(cx).is_none(), "band disappears when done");
            workspace.resolve_conflict(ConflictSide::Ours, cx);
            assert!(workspace
                .notifications
                .toasts
                .iter()
                .any(|toast| toast.text.as_ref() == i18n::t!("conflict.none")));
        });
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Find and abort an in-progress merge (create a real conflict with git). Skipped where git is unavailable.
    #[test]
    fn a_merge_in_progress_is_found_and_aborted() {
        let repo =
            std::env::temp_dir().join(format!("mycoder_conflicts_git_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&repo);
        std::fs::create_dir_all(&repo).unwrap();
        let git = |args: &[&str]| {
            child_process::command("git")
                .args([
                    "-c",
                    "user.name=mycoder",
                    "-c",
                    "user.email=mycoder@example.com",
                ])
                .args(["-c", "commit.gpgsign=false", "-c", "core.autocrlf=false"])
                .args(args)
                .current_dir(&repo)
                .output()
        };
        let Ok(init) = git(&["init", "-q", "-b", "main"]) else {
            return;
        };
        if !init.status.success() {
            return;
        }
        let file = repo.join("a.txt");
        std::fs::write(&file, "base\n").unwrap();
        git(&["add", "a.txt"]).unwrap();
        git(&["commit", "-q", "-m", "base"]).unwrap();
        git(&["checkout", "-q", "-b", "other"]).unwrap();
        std::fs::write(&file, "other\n").unwrap();
        git(&["commit", "-q", "-am", "other"]).unwrap();
        git(&["checkout", "-q", "main"]).unwrap();
        std::fs::write(&file, "main\n").unwrap();
        git(&["commit", "-q", "-am", "main"]).unwrap();
        let merged = git(&["merge", "--no-edit", "other"]).unwrap();
        assert!(!merged.status.success(), "conflicts");
        let host = host::LocalHost::shared();
        assert_eq!(in_progress(host.as_ref(), &repo), Some(InProgress::Merge));
        assert_eq!(
            parse_conflicts(&std::fs::read_to_string(&file).unwrap()).len(),
            1,
            "can read git markers"
        );
        abort(host.as_ref(), &repo, InProgress::Merge).unwrap();
        assert_eq!(in_progress(host.as_ref(), &repo), None);
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "main\n");
        let _ = std::fs::remove_dir_all(&repo);
    }

    fn scratch_git(
        tag: &str,
    ) -> Option<(PathBuf, impl Fn(&Path, &[&str]) -> std::process::Output)> {
        let base =
            std::env::temp_dir().join(format!("mycoder_conflicts_{tag}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(base.join("repo")).unwrap();
        let base = paths::canonicalize(&base).unwrap();
        let git = |dir: &Path, args: &[&str]| {
            child_process::command("git")
                .args([
                    "-c",
                    "user.name=mycoder",
                    "-c",
                    "user.email=mycoder@example.com",
                ])
                .args(["-c", "commit.gpgsign=false", "-c", "core.autocrlf=false"])
                .args(args)
                .current_dir(dir)
                .output()
                .unwrap()
        };
        git(&base.join("repo"), &["init", "-q", "-b", "main"])
            .status
            .success()
            .then_some((base, git))
    }

    /// When `git rebase -r` stops on a merge conflict MERGE_HEAD also exists. Abort the rebase (real git).
    #[test]
    fn a_rebase_stopped_on_a_merge_is_aborted_as_a_rebase() {
        let Some((base, git)) = scratch_git("rebase_merges") else {
            return;
        };
        let repo = base.join("repo");
        let file = repo.join("a.txt");
        std::fs::write(&file, "base\n").unwrap();
        git(&repo, &["add", "a.txt"]);
        git(&repo, &["commit", "-q", "-m", "base"]);
        // side and feature change the same line in a hand-resolved merge. main changes only another file
        // (each pick applies, only recreating the merge conflicts).
        git(&repo, &["checkout", "-q", "-b", "side"]);
        std::fs::write(&file, "side\n").unwrap();
        git(&repo, &["commit", "-q", "-am", "side"]);
        git(&repo, &["checkout", "-q", "-b", "feature", "main"]);
        std::fs::write(&file, "feature\n").unwrap();
        git(&repo, &["commit", "-q", "-am", "feature"]);
        git(&repo, &["merge", "-q", "--no-edit", "side"]);
        std::fs::write(&file, "resolved\n").unwrap();
        git(&repo, &["add", "a.txt"]);
        git(&repo, &["commit", "-q", "-m", "merge side"]);
        git(&repo, &["checkout", "-q", "main"]);
        std::fs::write(repo.join("m.txt"), "m\n").unwrap();
        git(&repo, &["add", "m.txt"]);
        git(&repo, &["commit", "-q", "-m", "main"]);
        let rebased = git(&repo, &["rebase", "-r", "main", "feature"]);
        assert!(!rebased.status.success(), "conflicts on merge replay");
        assert!(
            git(&repo, &["rev-parse", "-q", "--verify", "MERGE_HEAD"])
                .status
                .success(),
            "MERGE_HEAD also exists"
        );
        let host = host::LocalHost::shared();
        assert_eq!(in_progress(host.as_ref(), &repo), Some(InProgress::Rebase));
        abort(host.as_ref(), &repo, InProgress::Rebase).unwrap();
        assert_eq!(in_progress(host.as_ref(), &repo), None);
        let _ = std::fs::remove_dir_all(&base);
    }

    /// Also find a rebase in a linked worktree (git's location is in the integration target's `.git/worktrees/…`).
    #[cfg(unix)]
    #[test]
    fn a_rebase_in_a_linked_worktree_is_found() {
        let Some((base, git)) = scratch_git("linked_rebase") else {
            return;
        };
        let repo = base.join("repo");
        let task = base.join("task");
        std::fs::write(repo.join("a.txt"), "base\n").unwrap();
        git(&repo, &["add", "a.txt"]);
        git(&repo, &["commit", "-q", "-m", "base"]);
        git(
            &repo,
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                "task",
                task.to_str().unwrap(),
            ],
        );
        std::fs::write(task.join("a.txt"), "task\n").unwrap();
        git(&task, &["commit", "-q", "-am", "task"]);
        std::fs::write(repo.join("a.txt"), "main\n").unwrap();
        git(&repo, &["commit", "-q", "-am", "main"]);
        let rebased = git(&task, &["rebase", "main"]);
        assert!(!rebased.status.success(), "conflicts");
        let host = host::LocalHost::shared();
        assert_eq!(in_progress(host.as_ref(), &task), Some(InProgress::Rebase));
        git(&task, &["rebase", "--abort"]);
        assert_eq!(in_progress(host.as_ref(), &task), None);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn the_caret_picks_the_conflict_it_is_in_or_the_next() {
        let text = format!("{TWO_WAY}{TWO_WAY}");
        let blocks = parse_conflicts(&text);
        assert_eq!(blocks.len(), 2);
        assert_eq!(conflict_at(&blocks, 0), Some(0), "before → first");
        assert_eq!(
            conflict_at(&blocks, blocks[0].whole.start + 3),
            Some(0),
            "middle"
        );
        assert_eq!(
            conflict_at(&blocks, blocks[0].whole.end + 1),
            Some(1),
            "between → next"
        );
        assert_eq!(
            conflict_at(&blocks, text.len()),
            Some(0),
            "after the last → first"
        );
        assert_eq!(conflict_at(&[], 0), None);
    }
}
