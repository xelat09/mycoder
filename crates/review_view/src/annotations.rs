//! Change review row comments (notes): Row selection, input field, note card, tray, destination menu.
//!
//! Hover over a row and press + on the left edge, or select a row and select `c` → below that row there is an input field (flat mode of `EditorView` =
//! IME safe, save with ⌘⏎, Esc with cancel). ⇧Multiple lines by clicking or dragging. Leave notes on storage
//! (Doesn't go away even after restarting), bundles and sends in one prompt from the bottom tray. List and send destination
//! Workspace has it (this view does not know AI).
//!
//! Reference: `docs/site/content/docs/review/annotate-ai-diff.mdx` of stablyai/orca@646e9a5 (+ / `c`)
//! Note on line/Send in bulk/Resolve and unresolved resends). The code is not shown, just a comparison of functions.

use crate::*;
use futures::StreamExt as _;
use gpui::{
    div, prelude::*, px, Context, FontWeight, KeyDownEvent, ListOffset, MouseButton, SharedString,
    Window,
};
use storage::ReviewNoteRecord;

/// The number of lines in the original excerpt to appear on the repositioned note card.
const LOST_EXCERPT_LINES: usize = 6;

/// One note was written to DB (R03). Each view is stacked in one column, and each view is streamed one by one in the order they are stacked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum NoteWrite {
    Upsert(ReviewNoteRecord),
    Delete(String),
}

impl NoteWrite {
    pub(crate) fn note_id(&self) -> &str {
        match self {
            Self::Upsert(record) => &record.id,
            Self::Delete(id) => id,
        }
    }
}

impl ReviewView {
    /// When the bundling unit changes, write a note reload (read it in the background and insert it into the line when it arrives).
    pub(crate) fn load_notes_if_needed(&mut self, cx: &mut Context<Self>) {
        let Some(context) = self.context.as_ref() else {
            return;
        };
        if self.notes_scope.as_deref() == Some(context.scope.as_str()) {
            return;
        }
        let scope = context.scope.clone();
        self.notes_scope = Some(scope.clone());
        self.notes.clear();
        self.lost_notes.clear();
        self.draft = None;
        let Some(storage) = context.storage.clone() else {
            return;
        };
        cx.spawn(async move |this, cx| {
            let loading_scope = scope.clone();
            let loaded = cx
                .background_executor()
                .spawn(async move { storage.load_review_notes(&loading_scope) })
                .await;
            let applied = this.update(cx, |this, cx| {
                if this.notes_scope.as_deref() != Some(scope.as_str()) {
                    return;
                }
                match loaded {
                    Ok(records) => {
                        for record in records {
                            // The notes you made before you finished reading are already there (don't double stack them). before you finish reading
                            // Deleted notes are not restored from old reading results (R03).
                            if this.notes.iter().any(|note| note.id == record.id)
                                || this.deleted_note_ids.contains(&record.id)
                            {
                                continue;
                            }
                            match ReviewNote::from_record(&record) {
                                Ok(note) => this.notes.push(note),
                                Err(error) => {
                                    eprintln!("Unable to read notes ({}): {error}", record.id)
                                }
                            }
                        }
                        this.notes.sort_by_key(|note| note.created_at);
                    }
                    Err(error) => eprintln!("Unable to read notes: {error:#}"),
                }
                this.reconcile_notes(cx);
                this.rebuild_rows();
                cx.notify();
            });
            if let Err(error) = applied {
                eprintln!("There is no destination for notes: {error:#}");
            }
        })
        .detach();
    }

    /// Rows that can be annotated (the row diff and the unfolded row context).
    pub(crate) fn is_line_row(&self, index: usize) -> bool {
        matches!(
            self.rows.get(index),
            Some(Row::Line { .. } | Row::Context { .. })
        )
    }

    /// Select a line (`extend` = ⇧Click/drag to extend within the same file).
    pub(crate) fn select_row(&mut self, index: usize, extend: bool, cx: &mut Context<Self>) {
        if !self.is_line_row(index) {
            return;
        }
        let same_file = |this: &Self, other: usize| {
            this.rows.get(other).map(Row::file) == this.rows.get(index).map(Row::file)
        };
        self.selection = match self.selection {
            Some(selection) if extend && same_file(self, selection.anchor) => Some(LineSelection {
                anchor: selection.anchor,
                head: index,
            }),
            _ => Some(LineSelection {
                anchor: index,
                head: index,
            }),
        };
        cx.notify();
    }

    /// Move the selection with ↑↓ (extend the range with ⇧). If there is no selection, start from the first line of the screen.
    pub(crate) fn move_selection(&mut self, delta: isize, extend: bool, cx: &mut Context<Self>) {
        let start = match self.selection {
            Some(selection) => selection.head,
            None => {
                let top = self.list.logical_scroll_top().item_ix;
                if let Some(first) = (top..self.rows.len()).find(|index| self.is_line_row(*index)) {
                    self.select_row(first, false, cx);
                    self.list.scroll_to_reveal_item(first);
                }
                return;
            }
        };
        let mut index = start as isize + delta;
        while index >= 0 && (index as usize) < self.rows.len() {
            if self.is_line_row(index as usize) {
                let target = index as usize;
                let crosses = self.rows.get(target).map(Row::file)
                    != self
                        .selection
                        .and_then(|selection| self.rows.get(selection.anchor))
                        .map(Row::file);
                self.select_row(target, extend && !crosses, cx);
                self.list.scroll_to_reveal_item(target);
                return;
            }
            index += delta;
        }
    }

    /// Creates a note target from the selected line. If added lines and context lines are included, it is the new side, and if only deleted lines are included, it is the old side.
    pub(crate) fn selection_target(&self) -> Option<DiffLinesTarget> {
        let selection = self.selection?;
        let diff = self.diff.as_ref()?;
        let (low, high) = if selection.anchor <= selection.head {
            (selection.anchor, selection.head)
        } else {
            (selection.head, selection.anchor)
        };
        let file = self.rows.get(low)?.file();
        let entry = diff.files.get(file)?;
        let syntax = self.syntax.get(file).cloned().flatten();
        let mut excerpt = Vec::new();
        let (mut new_lines, mut old_lines) = (Vec::new(), Vec::new());
        for row in self.rows.get(low..=high)? {
            match row {
                Row::Line {
                    file: row_file,
                    hunk,
                    line,
                } if *row_file == file => {
                    let line = entry.hunks.get(*hunk)?.lines.get(*line)?;
                    let kind = match line.kind {
                        DiffLineKind::Added => ExcerptKind::Added,
                        DiffLineKind::Removed => ExcerptKind::Removed,
                        DiffLineKind::Context => ExcerptKind::Context,
                    };
                    match line.kind {
                        DiffLineKind::Removed => old_lines.extend(line.old_line),
                        _ => new_lines.extend(line.new_line),
                    }
                    excerpt.push(ExcerptLine {
                        kind,
                        text: line.text.clone(),
                    });
                }
                Row::Context {
                    file: row_file,
                    new_line,
                    ..
                } if *row_file == file => {
                    let text = syntax
                        .as_ref()
                        .and_then(|syntax| syntax.new.as_ref())
                        .and_then(|text| text.line(*new_line))
                        .map(|(text, _)| text.to_string())
                        .unwrap_or_default();
                    new_lines.push(*new_line);
                    excerpt.push(ExcerptLine {
                        kind: ExcerptKind::Context,
                        text,
                    });
                }
                _ => {}
            }
        }
        let (side, lines) = if new_lines.is_empty() {
            (NoteSide::Old, old_lines)
        } else {
            (NoteSide::New, new_lines)
        };
        Some(DiffLinesTarget {
            path: entry.path.clone(),
            side,
            start: *lines.iter().min()?,
            end: *lines.iter().max()?,
            base: diff.base_oid.clone(),
            excerpt,
        })
    }

    /// Open a note input field below the selected line (+ / `c`).
    pub fn open_draft(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(target) = self.selection_target() else {
            return;
        };
        self.start_draft(target, None, String::new(), window, cx);
    }

    pub(crate) fn start_draft(
        &mut self,
        target: DiffLinesTarget,
        editing: Option<String>,
        body: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let theme = self.theme.clone();
        let accent = self.accent;
        let editor = cx.new(|cx| {
            let mut editor = EditorView::plain(theme, accent, false, cx);
            editor.set_plain_text(&body, cx);
            editor
        });
        let focus = editor.read(cx).focus_handle(cx);
        self.draft = Some(NoteDraft {
            target,
            editor,
            editing,
        });
        self.send_menu = None;
        self.rebuild_rows();
        if let Some(row) = self
            .rows
            .iter()
            .position(|row| matches!(row, Row::Draft { .. }))
        {
            self.list.scroll_to_reveal_item(row);
        }
        window.focus(&focus, cx);
        cx.notify();
    }

    /// override the unfinished text (for probe/photography).
    pub fn set_draft_text(&mut self, text: &str, cx: &mut Context<Self>) {
        if let Some(draft) = &self.draft {
            draft
                .editor
                .update(cx, |editor, cx| editor.set_plain_text(text, cx));
        }
    }

    /// Save note (⌘⏎). If empty, close without leaving anything. The corrected note will return to unsent.
    pub fn save_draft(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(draft) = self.draft.take() else {
            return;
        };
        let body = draft.editor.read(cx).plain_text().trim().to_string();
        let now = now_ms();
        if !body.is_empty() {
            match draft.editing {
                Some(id) => {
                    if let Some(note) = self.notes.iter_mut().find(|note| note.id == id) {
                        note.body = body;
                        note.state = ReviewNoteState::Unsent;
                        note.updated_at = now;
                    }
                    if let Some(note) = self.notes.iter().find(|note| note.id == id).cloned() {
                        self.persist_note(&note, cx);
                    }
                }
                None => {
                    let note = ReviewNote {
                        id: new_note_id(now),
                        target: NoteTarget::DiffLines(draft.target),
                        body,
                        state: ReviewNoteState::Unsent,
                        sent_at: None,
                        created_at: now,
                        updated_at: now,
                    };
                    self.persist_note(&note, cx);
                    self.notes.push(note);
                }
            }
        }
        self.selection = None;
        self.rebuild_rows();
        window.focus(&self.focus_handle, cx);
        cx.notify();
    }

    /// Discard unfinished writing (Esc).
    pub fn cancel_draft(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.draft.take().is_some() {
            self.rebuild_rows();
            window.focus(&self.focus_handle, cx);
            cx.notify();
        }
    }

    pub(crate) fn edit_note(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(note) = self.notes.get(index) else {
            return;
        };
        let NoteTarget::DiffLines(target) = note.target.clone();
        let (id, body) = (note.id.clone(), note.body.clone());
        self.start_draft(target, Some(id), body, window, cx);
    }

    /// Resolved ⇄ Unresolved (Return destination is already sent if it has been sent at least once).
    pub(crate) fn toggle_resolved(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(note) = self.notes.get_mut(index) else {
            return;
        };
        note.state = if note.state == ReviewNoteState::Resolved {
            note.reopened_state()
        } else {
            ReviewNoteState::Resolved
        };
        note.updated_at = now_ms();
        let note = note.clone();
        self.persist_note(&note, cx);
        self.rebuild_rows();
        cx.notify();
    }

    pub(crate) fn delete_note(&mut self, index: usize, cx: &mut Context<Self>) {
        if index >= self.notes.len() {
            return;
        }
        let note = self.notes.remove(index);
        self.deleted_note_ids.insert(note.id.clone());
        // If the deleted note remains in the failure column, it will be discarded (it will not be revived by retrying).
        self.failed_note_writes
            .retain(|write| write.note_id() != note.id);
        self.write_note(NoteWrite::Delete(note.id), cx);
        self.rebuild_rows();
        cx.notify();
    }

    /// Jump to the note line (from the tray). If it's a folded file, open it.
    pub(crate) fn jump_to_note(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(note) = self.notes.get(index) else {
            return;
        };
        let NoteTarget::DiffLines(target) = &note.target;
        if self.collapsed_files.remove(&target.path) {
            self.rebuild_rows();
        }
        if let Some(row) = self
            .rows
            .iter()
            .position(|row| matches!(row, Row::Note { note, .. } if *note == index))
        {
            self.list.scroll_to(ListOffset {
                item_ix: row.saturating_sub(2),
                offset_in_item: px(0.),
            });
        }
        cx.notify();
    }

    /// Align the note position to the current difference (R01). Called after reload, arrival of full text, and reading of notes.
    ///
    /// If the original excerpt does not match the current content, move it there only when the same content is arranged in one place.
    /// Re-save (renamed file to new name). If you can't decide, mark it as a "note whose position has changed"
    /// (Put it out with the original excerpt immediately after the heading, not on the line.) Do not check lines that you have not yet read.
    pub(crate) fn reconcile_notes(&mut self, cx: &mut Context<Self>) {
        let Some(diff) = self.diff.clone() else {
            return;
        };
        let mut moves: Vec<(usize, String, u32, u32)> = Vec::new();
        let mut lost = HashSet::new();
        for (index, note) in self.notes.iter().enumerate() {
            let NoteTarget::DiffLines(target) = &note.target;
            let Some(file_index) = diff.files.iter().position(|file| {
                file.path == target.path || file.old_path.as_deref() == Some(target.path.as_str())
            }) else {
                continue; // Files that disappeared from the difference (does not appear on the line. Visible from the tray)
            };
            let file = &diff.files[file_index];
            let syntax = self.syntax.get(file_index).cloned().flatten();
            let full = syntax.as_ref().and_then(|syntax| match target.side {
                NoteSide::New => syntax.new.as_ref(),
                NoteSide::Old => syntax.old.as_ref(),
            });
            let expected: Vec<&str> = target
                .excerpt
                .iter()
                .filter(|line| match target.side {
                    NoteSide::New => line.kind != ExcerptKind::Removed,
                    NoteSide::Old => line.kind == ExcerptKind::Removed,
                })
                .map(|line| line.text.as_str())
                .collect();
            let diff_lines: Vec<(u32, &str)> = file
                .hunks
                .iter()
                .flat_map(|hunk| hunk.lines.iter())
                .filter_map(|line| {
                    let number = match target.side {
                        NoteSide::New => line.new_line,
                        NoteSide::Old => line.old_line,
                    }?;
                    Some((number, line.text.as_str()))
                })
                .collect();
            let candidates: Vec<(u32, &str)> = match full {
                Some(text) => text
                    .lines
                    .iter()
                    .enumerate()
                    .map(|(offset, line)| (offset as u32 + 1, line.as_str()))
                    .collect(),
                None => diff_lines.clone(),
            };
            let lookup = |number: u32| match full {
                Some(text) => text.line(number).map(|(line, _)| line),
                None => diff_lines
                    .iter()
                    .find(|(line, _)| *line == number)
                    .map(|(_, text)| *text),
            };
            let renamed = file.path != target.path;
            match locate(&expected, target.start, target.end, lookup, &candidates) {
                NotePosition::Unchanged if renamed => {
                    moves.push((index, file.path.clone(), target.start, target.end))
                }
                NotePosition::Unchanged => {}
                NotePosition::Moved { start, end } => {
                    moves.push((index, file.path.clone(), start, end))
                }
                NotePosition::Lost => {
                    lost.insert(note.id.clone());
                }
            }
        }
        let now = now_ms();
        let mut changed = Vec::new();
        for (index, path, start, end) in moves {
            let Some(note) = self.notes.get_mut(index) else {
                continue;
            };
            let NoteTarget::DiffLines(target) = &mut note.target;
            target.path = path;
            target.start = start;
            target.end = end;
            if target.side == NoteSide::Old {
                // The line numbers on the old side are for the comparison standard file. Align it to the standards of the destination you moved it to.
                target.base = diff.base_oid.clone();
            }
            note.updated_at = now;
            changed.push(note.clone());
        }
        for note in &changed {
            self.persist_note(note, cx);
        }
        self.lost_notes = lost;
    }

    /// Is it a note whose position has changed (R01, used by cards and tests)?
    pub fn is_note_lost(&self, id: &str) -> bool {
        self.lost_notes.contains(id)
    }

    pub(crate) fn persist_note(&mut self, note: &ReviewNote, cx: &mut Context<Self>) {
        let Some(context) = self.context.as_ref() else {
            return;
        };
        let record = match note.to_record(&context.scope) {
            Ok(record) => record,
            Err(error) => {
                eprintln!("Unable to save notes: {error}");
                return;
            }
        };
        self.write_note(NoteWrite::Upsert(record), cx);
    }

    /// Stack notes written in a column (R03). There is one column in the view, and the items are sent to DB one by one in the order they are loaded.
    /// (Throw the next one after the previous one is finished.) It does nothing on windows where there is no save destination (such as for shooting).
    pub(crate) fn write_note(&mut self, write: NoteWrite, cx: &mut Context<Self>) {
        let Some(storage) = self
            .context
            .as_ref()
            .and_then(|context| context.storage.clone())
        else {
            return;
        };
        let sender = match &self.note_writes {
            Some(sender) if !sender.is_closed() => sender.clone(),
            _ => {
                let sender = spawn_note_writer(storage, cx);
                self.note_writes = Some(sender.clone());
                sender
            }
        };
        if let Err(error) = sender.unbounded_send(write) {
            // There is no receiver in line (a route that should be impossible). Leave it as a failure so that it is not lost.
            eprintln!("Unable to load notes: {error}");
            self.failed_note_writes.push(error.into_inner());
            cx.notify();
        }
    }

    /// Write failed (returning from column). The erased notes can be discarded and the remaining notes can be retried from the tray.
    pub(crate) fn note_write_failed(&mut self, write: NoteWrite, cx: &mut Context<Self>) {
        if matches!(&write, NoteWrite::Upsert(record) if self.deleted_note_ids.contains(&record.id))
        {
            return;
        }
        self.failed_note_writes.push(write);
        cx.notify();
    }

    /// Number of posts that could not be saved (⚠ and retry button in the tray).
    pub fn failed_note_write_count(&self) -> usize {
        self.failed_note_writes.len()
    }

    /// The writes that could not be saved are stacked again in the order in which they failed. Even if an older version arrives later, DB
    /// Discard (`upsert_review_note` ignores old writes as `updated_at`), so it does not rewind.
    pub fn retry_note_writes(&mut self, cx: &mut Context<Self>) {
        let failed = std::mem::take(&mut self.failed_note_writes);
        for write in failed {
            self.write_note(write, cx);
        }
        cx.notify();
    }

    /// Open/close tray list.
    pub fn toggle_tray(&mut self, cx: &mut Context<Self>) {
        self.tray_open = !self.tray_open;
        cx.notify();
    }

    /// Notes to send (`resend` = all unresolved, otherwise just unsent).
    pub(crate) fn notes_to_send(&self, resend: bool) -> Vec<&ReviewNote> {
        self.notes
            .iter()
            .filter(|note| {
                if resend {
                    note.is_unresolved()
                } else {
                    note.state == ReviewNoteState::Unsent
                }
            })
            .collect()
    }

    /// Send button: Ask Workspace for a list of destination.
    pub fn request_send(&mut self, resend: bool, cx: &mut Context<Self>) {
        if self.notes_to_send(resend).is_empty() {
            return;
        }
        self.base_menu = None;
        cx.emit(ReviewEvent::SendMenuRequested { resend });
    }

    /// Open menu for destination (Workspace passes list).
    pub fn show_send_menu(
        &mut self,
        targets: Vec<SendTarget>,
        resend: bool,
        cx: &mut Context<Self>,
    ) {
        self.send_menu = Some(SendMenu { targets, resend });
        cx.notify();
    }

    /// Is the destination menu open? (Check from the outside to make sure it reopens when it doesn't arrive.)
    pub fn send_menu_open(&self) -> bool {
        self.send_menu.is_some()
    }

    /// Selected destination: Pass the note as one prompt to Workspace.
    pub(crate) fn send_to(&mut self, target: SendTarget, cx: &mut Context<Self>) {
        let resend = self.send_menu.take().is_some_and(|menu| menu.resend);
        let notes = self.notes_to_send(resend);
        if notes.is_empty() {
            cx.notify();
            return;
        }
        let prompt = format_prompt_marking_lost(&notes, &self.lost_notes);
        let note_ids = notes.iter().map(|note| note.id.clone()).collect();
        cx.emit(ReviewEvent::SendNotes {
            target,
            prompt,
            note_ids,
            resend,
        });
        cx.notify();
    }

    /// Mark the received note as "sent" (called after Workspace has sent it).
    pub fn mark_notes_sent(&mut self, ids: &[String], cx: &mut Context<Self>) {
        let now = now_ms();
        let mut changed = Vec::new();
        for note in self.notes.iter_mut().filter(|note| ids.contains(&note.id)) {
            note.state = ReviewNoteState::Sent;
            note.sent_at = Some(now);
            note.updated_at = now;
            changed.push(note.clone());
        }
        for note in &changed {
            self.persist_note(note, cx);
        }
        self.rebuild_rows();
        cx.notify();
    }

    /// Number of notes (all, unsent).
    pub fn note_counts(&self) -> (usize, usize) {
        let unsent = self
            .notes
            .iter()
            .filter(|note| note.state == ReviewNoteState::Unsent)
            .count();
        (self.notes.len(), unsent)
    }

    /// Select the specified line (for probe/imaging). Search by line number `side`, and if `extend`, extend the range.
    pub fn select_line(
        &mut self,
        path: &str,
        side: NoteSide,
        line: u32,
        extend: bool,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(diff) = self.diff.clone() else {
            return false;
        };
        let found = (0..self.rows.len()).find(|index| match &self.rows[*index] {
            Row::Line {
                file,
                hunk,
                line: row_line,
            } => {
                let entry = &diff.files[*file];
                let Some(diff_line) = entry
                    .hunks
                    .get(*hunk)
                    .and_then(|hunk| hunk.lines.get(*row_line))
                else {
                    return false;
                };
                entry.path == path
                    && match side {
                        NoteSide::New => {
                            diff_line.kind != DiffLineKind::Removed
                                && diff_line.new_line == Some(line)
                        }
                        NoteSide::Old => {
                            diff_line.kind == DiffLineKind::Removed
                                && diff_line.old_line == Some(line)
                        }
                    }
            }
            Row::Context { file, new_line, .. } => {
                side == NoteSide::New && diff.files[*file].path == path && *new_line == line
            }
            _ => false,
        });
        match found {
            Some(index) => {
                self.select_row(index, extend, cx);
                self.list.scroll_to_reveal_item(index);
                true
            }
            None => false,
        }
    }

    pub(crate) fn render_note(
        &self,
        row: usize,
        note_index: usize,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let theme = self.theme.clone();
        let Some(note) = self.notes.get(note_index) else {
            return div().into_any_element();
        };
        let resolved = note.state == ReviewNoteState::Resolved;
        let lost = self.lost_notes.contains(&note.id);
        let NoteTarget::DiffLines(target) = &note.target;
        // For notes whose positions have changed (R01), the original excerpt is shown to show what the note was about.
        let excerpt: Vec<String> = if lost {
            target
                .excerpt
                .iter()
                .take(LOST_EXCERPT_LINES)
                .map(|line| {
                    let marker = match line.kind {
                        ExcerptKind::Added => '+',
                        ExcerptKind::Removed => '-',
                        ExcerptKind::Context => ' ',
                    };
                    format!("{marker}{}", line.text)
                })
                .collect()
        } else {
            Vec::new()
        };
        div()
            .id(("review-note", row))
            .pl(px(NUMBER_COLUMN_WIDTH * 2. + MARKER_COLUMN_WIDTH))
            .pr(px(16.))
            .py(px(4.))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .px(px(10.))
                    .py(px(7.))
                    .rounded(px(7.))
                    .bg(theme.bg2)
                    .border_1()
                    .border_color(theme.border)
                    .when(resolved, |card| card.opacity(0.6))
                    .when(lost, |card| {
                        card.child(div().text_size(px(10.5)).text_color(theme.warn).child(
                            SharedString::from(i18n::t!(
                                "review.note_lost",
                                "location" => note.target.location()
                            )),
                        ))
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .px(px(6.))
                                .py(px(3.))
                                .rounded(px(4.))
                                .bg(theme.bg1)
                                .font_family(ui::code_font(cx))
                                .text_size(px(11.))
                                .text_color(theme.fg2)
                                .children(excerpt.into_iter().map(|line| {
                                    div()
                                        .whitespace_nowrap()
                                        .overflow_hidden()
                                        .child(SharedString::from(line))
                                })),
                        )
                    })
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(
                                div()
                                    .flex_none()
                                    .text_size(px(10.5))
                                    .text_color(theme.fg2)
                                    .child(SharedString::from(note_state_label(note.state))),
                            )
                            .child(
                                div()
                                    .flex_none()
                                    .font_family(ui::code_font(cx))
                                    .text_size(px(10.5))
                                    .text_color(theme.fg2)
                                    .child(SharedString::from(note.target.location())),
                            )
                            .child(div().flex_1())
                            .children(self.note_actions(note_index, resolved, false, cx)),
                    )
                    .child(
                        div()
                            .text_size(px(12.5))
                            .text_color(theme.fg0)
                            .child(SharedString::from(note.body.clone())),
                    ),
            )
            .into_any_element()
    }

    /// Note operations (edit/resolve/return to unresolved/delete). Shared in the list of cards and trays below the row.
    pub(crate) fn note_actions(
        &self,
        note_index: usize,
        resolved: bool,
        in_tray: bool,
        cx: &mut Context<Self>,
    ) -> Vec<gpui::AnyElement> {
        let theme = self.theme.clone();
        let action = |id: &'static str, label: String| {
            div()
                .id((id, note_index))
                .flex_none()
                .px(px(6.))
                .h(px(20.))
                .flex()
                .items_center()
                .rounded(px(4.))
                .text_size(px(11.))
                .text_color(theme.fg1)
                .cursor_pointer()
                .hover(|style| style.bg(theme.bg3).text_color(theme.fg0))
                .child(SharedString::from(label))
        };
        let (edit_id, resolve_id, delete_id) = if in_tray {
            (
                "review-tray-edit",
                "review-tray-resolve",
                "review-tray-delete",
            )
        } else {
            (
                "review-note-edit",
                "review-note-resolve",
                "review-note-delete",
            )
        };
        let resolve_label = if resolved {
            i18n::t!("review.note_reopen")
        } else {
            i18n::t!("review.note_resolve")
        };
        vec![
            action(edit_id, i18n::t!("review.note_edit"))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, window, cx| {
                        cx.stop_propagation();
                        this.edit_note(note_index, window, cx);
                    }),
                )
                .into_any_element(),
            action(resolve_id, resolve_label)
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.toggle_resolved(note_index, cx);
                    }),
                )
                .into_any_element(),
            action(delete_id, i18n::t!("review.note_delete"))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.delete_note(note_index, cx);
                    }),
                )
                .into_any_element(),
        ]
    }

    pub(crate) fn render_draft(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let theme = self.theme.clone();
        let Some(draft) = self.draft.as_ref() else {
            return div().into_any_element();
        };
        let title = if draft.editing.is_some() {
            i18n::t!("review.note_editing")
        } else {
            i18n::t!("review.note_new")
        };
        let location = NoteTarget::DiffLines(draft.target.clone()).location();
        let button = |id: &'static str, label: String| {
            div()
                .id(id)
                .flex_none()
                .px(px(10.))
                .h(px(24.))
                .flex()
                .items_center()
                .rounded(px(5.))
                .border_1()
                .border_color(theme.border)
                .text_size(px(11.5))
                .text_color(theme.fg1)
                .cursor_pointer()
                .hover(|style| style.bg(theme.bg3).text_color(theme.fg0))
                .child(SharedString::from(label))
        };
        div()
            .id("review-draft-row")
            .pl(px(NUMBER_COLUMN_WIDTH * 2. + MARKER_COLUMN_WIDTH))
            .pr(px(16.))
            .py(px(4.))
            .child(
                div()
                    .id("review-draft")
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .p(px(8.))
                    .rounded(px(7.))
                    .bg(theme.bg2)
                    .border_1()
                    .border_color(theme.border)
                    // ⌘⏎ is assigned to `agent::SubmitPrompt` in Editor context, but there is no receiver here.
                    // Since there is no one there, it just goes up as keystroke. Esc is raised only when the input field does not collapse multiple selections.
                    .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                        let keystroke = &event.keystroke;
                        if keystroke.key == "enter" && keystroke.modifiers.secondary(cx) {
                            cx.stop_propagation();
                            this.save_draft(window, cx);
                        } else if keystroke.key == "escape" {
                            cx.stop_propagation();
                            this.cancel_draft(window, cx);
                        }
                    }))
                    .child(
                        div()
                            .flex()
                            .gap(px(8.))
                            .text_size(px(10.5))
                            .text_color(theme.fg2)
                            .child(SharedString::from(title))
                            .child(
                                div()
                                    .font_family(ui::code_font(cx))
                                    .child(SharedString::from(location)),
                            ),
                    )
                    .child(
                        div()
                            .h(px(72.))
                            .px(px(6.))
                            .py(px(4.))
                            .rounded(px(5.))
                            .bg(theme.bg1)
                            .border_1()
                            .border_color(theme.border)
                            .text_size(px(12.5))
                            .child(draft.editor.clone()),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .child(
                                div()
                                    .flex_1()
                                    .text_size(px(10.5))
                                    .text_color(theme.fg2)
                                    .child(SharedString::from(i18n::t!(
                                        "review.draft_hint",
                                        "save" => keymap_core::keystroke_label("ctrl-enter")
                                    ))),
                            )
                            .child(
                                button("review-draft-cancel", i18n::t!("review.draft_cancel"))
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(|this, _, window, cx| {
                                            this.cancel_draft(window, cx)
                                        }),
                                    ),
                            )
                            .child(
                                button("review-draft-save", i18n::t!("review.draft_save"))
                                    .text_color(theme.fg0)
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(|this, _, window, cx| {
                                            this.save_draft(window, cx)
                                        }),
                                    ),
                            ),
                    ),
            )
            .into_any_element()
    }

    /// Tray at the bottom (number of notes, list, send). If there is no note, it will not be issued.
    pub(crate) fn render_tray(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let unsaved = self.failed_note_writes.len();
        // Even if there are 0 notes, if there are still unsaved deletions, the tray will be ejected (retry location).
        if self.notes.is_empty() && unsaved == 0 {
            return None;
        }
        let theme = self.theme.clone();
        let (total, unsent) = self.note_counts();
        let resendable = self
            .notes
            .iter()
            .any(|note| note.state == ReviewNoteState::Sent);
        let button = |id: &'static str, label: String, enabled: bool| {
            div()
                .id(id)
                .flex_none()
                .px(px(10.))
                .h(px(24.))
                .flex()
                .items_center()
                .rounded(px(5.))
                .border_1()
                .border_color(theme.border)
                .text_size(px(11.5))
                .text_color(if enabled { theme.fg0 } else { theme.fg2 })
                .when(enabled, |button| {
                    button.cursor_pointer().hover(|style| style.bg(theme.bg3))
                })
                .child(SharedString::from(label))
        };
        let mut list = div()
            .id("review-tray-list")
            .max_h(px(200.))
            .overflow_y_scroll()
            .py(px(4.))
            .border_b_1()
            .border_color(theme.border);
        for (index, note) in self.notes.iter().enumerate() {
            let resolved = note.state == ReviewNoteState::Resolved;
            let first_line = note.body.lines().next().unwrap_or_default().to_string();
            list = list.child(
                div()
                    .id(("review-tray-note", index))
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .h(px(26.))
                    .px(px(12.))
                    .cursor_pointer()
                    .hover(|style| style.bg(theme.bg3))
                    .when(resolved, |row| row.opacity(0.6))
                    .child(
                        div()
                            .flex_none()
                            .w(px(64.))
                            .text_size(px(10.5))
                            .text_color(theme.fg2)
                            .child(SharedString::from(note_state_label(note.state))),
                    )
                    .child(
                        div()
                            .flex_none()
                            .font_family(ui::code_font(cx))
                            .text_size(px(11.))
                            .text_color(theme.fg1)
                            .child(SharedString::from(note.target.location())),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_size(px(12.))
                            .text_color(theme.fg0)
                            .child(SharedString::from(first_line)),
                    )
                    .children(self.note_actions(index, resolved, true, cx))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, _, cx| this.jump_to_note(index, cx)),
                    ),
            );
        }
        Some(
            div()
                .flex_none()
                .flex()
                .flex_col()
                .bg(theme.bg0)
                .border_t_1()
                .border_color(theme.border)
                .when(self.tray_open, |tray| tray.child(list))
                .child(
                    div()
                        .h(px(TRAY_HEIGHT))
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .px(px(10.))
                        .child(
                            div()
                                .id("review-tray-toggle")
                                .flex()
                                .items_center()
                                .gap(px(6.))
                                .text_size(px(12.))
                                .text_color(theme.fg1)
                                .cursor_pointer()
                                .hover(|style| style.text_color(theme.fg0))
                                .child(if self.tray_open { "▾" } else { "▴" })
                                .child(SharedString::from(i18n::t!(
                                    "review.tray_summary",
                                    "count" => total,
                                    "unsent" => unsent
                                )))
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(|this, _, _, cx| this.toggle_tray(cx)),
                                ),
                        )
                        .child(div().flex_1())
                        // Changes that could not be saved (R03). The text remains in memory, so you can rewrite it by retrying.
                        .when(unsaved > 0, |bar| {
                            bar.child(
                                div()
                                    .flex_none()
                                    .text_size(px(11.5))
                                    .text_color(theme.err)
                                    .child(SharedString::from(i18n::t!(
                                        "review.save_failed",
                                        "count" => unsaved
                                    ))),
                            )
                            .child(
                                button("review-save-retry", i18n::t!("review.save_retry"), true)
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(|this, _, _, cx| {
                                            cx.stop_propagation();
                                            this.retry_note_writes(cx)
                                        }),
                                    ),
                            )
                        })
                        .when(resendable, |bar| {
                            bar.child(
                                button("review-resend", i18n::t!("review.resend"), true)
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(|this, _, _, cx| {
                                            cx.stop_propagation();
                                            this.request_send(true, cx)
                                        }),
                                    ),
                            )
                        })
                        .child(
                            button(
                                "review-send",
                                format!("{} ▾", i18n::t!("review.send")),
                                unsent > 0,
                            )
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, _, _, cx| {
                                    cx.stop_propagation();
                                    this.request_send(false, cx)
                                }),
                            ),
                        ),
                )
                .into_any_element(),
        )
    }

    /// destination menu (opens on the top right of the tray).
    pub(crate) fn render_send_menu(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let menu = self.send_menu.as_ref()?;
        let theme = self.theme.clone();
        let count = self.notes_to_send(menu.resend).len();
        let mut body = div().flex().flex_col().p(px(4.)).child(
            div()
                .px(px(10.))
                .pt(px(6.))
                .pb(px(4.))
                .text_size(px(10.5))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme.fg2)
                .child(SharedString::from(
                    i18n::t!("review.send_to", "count" => count),
                )),
        );
        if menu.targets.is_empty() {
            body = body.child(
                div()
                    .px(px(10.))
                    .py(px(6.))
                    .text_size(px(12.))
                    .text_color(theme.fg2)
                    .child(SharedString::from(i18n::t!("review.send_empty"))),
            );
        }
        for (index, target) in menu.targets.iter().enumerate() {
            let chosen = target.clone();
            let detail = if target.is_default {
                SharedString::from(format!(
                    "{} · {}",
                    target.detail,
                    i18n::t!("review.send_default")
                ))
            } else {
                target.detail.clone()
            };
            body = body.child(
                div()
                    .id(("review-send-target", index))
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .px(px(10.))
                    .py(px(5.))
                    .rounded(px(5.))
                    .text_size(px(12.))
                    .text_color(theme.fg0)
                    .cursor_pointer()
                    .when(target.is_default, |item| item.bg(self.accent.alpha(0.16)))
                    .hover(|style| style.bg(theme.bg3))
                    .child(div().flex_none().size(px(7.)).rounded_full().bg(
                        if target.thread.is_some() {
                            target.color
                        } else {
                            theme.fg2
                        },
                    ))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .child(target.label.clone()),
                    )
                    .child(
                        div()
                            .flex_none()
                            .text_size(px(11.))
                            .text_color(theme.fg2)
                            .child(detail),
                    )
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.send_to(chosen.clone(), cx);
                        }),
                    ),
            );
        }
        Some(
            div()
                .absolute()
                .inset_0()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, _, cx| {
                        this.send_menu = None;
                        cx.notify();
                    }),
                )
                .child(
                    div()
                        .id("review-send-menu")
                        .absolute()
                        .right(px(10.))
                        .bottom(px(TRAY_HEIGHT + 4.))
                        .w(px(340.))
                        .max_h(px(320.))
                        .overflow_y_scroll()
                        .bg(theme.bg2)
                        .border_1()
                        .border_color(theme.border)
                        .rounded(px(8.))
                        .shadow(vec![gpui::BoxShadow::new(
                            px(0.),
                            px(6.),
                            gpui::hsla(0., 0., 0., 0.35),
                        )
                        .blur_radius(px(16.))])
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .child(body),
                )
                .into_any_element(),
        )
    }
}

/// Create a note column (R03). The receiver is a piece of background that is not bound by the lifespan of the view.
/// Even if the sender (view) disappears, the accumulated amount will be drained and finished.
fn spawn_note_writer(
    storage: Storage,
    cx: &mut Context<ReviewView>,
) -> futures::channel::mpsc::UnboundedSender<NoteWrite> {
    let (sender, mut receiver) = futures::channel::mpsc::unbounded::<NoteWrite>();
    cx.spawn(async move |this, cx| {
        while let Some(write) = receiver.next().await {
            let storage = storage.clone();
            let attempted = write.clone();
            let result = cx
                .background_executor()
                .spawn(async move {
                    match &attempted {
                        NoteWrite::Upsert(record) => storage.upsert_review_note(record),
                        NoteWrite::Delete(id) => storage.delete_review_note(id),
                    }
                })
                .await;
            if let Err(error) = result {
                eprintln!("Unable to save notes ({}): {error:#}", write.note_id());
                if this
                    .update(cx, |this, cx| this.note_write_failed(write, cx))
                    .is_err()
                {
                    eprintln!(
                        "There is no one to report the failure to save the note (window closed)"
                    );
                }
            }
        }
    })
    .detach();
    sender
}

pub(crate) fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_millis() as i64)
        .unwrap_or(0)
}

/// Note id (time + process + serial number. Even if two entries are created in the same millisecond, they will not overlap).
pub(crate) fn new_note_id(now: i64) -> String {
    static SEQUENCE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let sequence = SEQUENCE.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    format!("note-{now}-{}-{sequence}", std::process::id())
}

pub(crate) fn note_state_label(state: ReviewNoteState) -> String {
    match state {
        ReviewNoteState::Unsent => i18n::t!("review.note_unsent"),
        ReviewNoteState::Sent => i18n::t!("review.note_sent"),
        ReviewNoteState::Resolved => i18n::t!("review.note_resolved"),
    }
}
