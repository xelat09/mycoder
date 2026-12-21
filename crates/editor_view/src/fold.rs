//! Code folding for the editor view.
//!
//! The ranges and the collapsed-set logic live in `editor_core::fold` (GPUI-free). This module
//! wires them to the view: recompute ranges when the buffer changes, draw/click the gutter marker,
//! and handle the keyboard actions.
//!
//! **Caret policy**: a caret inside a folded region is moved to the fold's header line (the first
//! visible line of the range). Fold actions clamp the selections immediately, and the prepaint
//! clamps again so a caret can never be drawn inside hidden lines (e.g. after undo or an LSP jump
//! into a folded region).
//!
//! **State lifetime**: [`EditorView::folds`] belongs to one view and is not persisted across
//! restart (folding does not change the file). Ranges are recomputed when the buffer version
//! changes; the collapsed set is kept as long as its start lines exist.

use super::*;
use editor_core::fold::FoldRange;

impl EditorView {
    /// Recompute the foldable ranges when the buffer changed. Grammar-provided ranges (tree-sitter)
    /// are passed as preferred candidates; without a grammar the plain-text heuristic is used.
    /// Cheap when the version matches; the text scan is O(buffer) once per version.
    pub(crate) fn ensure_fold_ranges(&mut self, snapshot: &BufferSnapshot) {
        if self.plain || self.fold_ranges_version == snapshot.version() {
            return;
        }
        self.fold_ranges_version = snapshot.version();
        let preferred = self.preferred_fold_ranges(snapshot);
        let before = self.folds.generation();
        self.folds
            .set_ranges(editor_core::fold::fold_ranges(snapshot, &preferred));
        if self.folds.generation() != before {
            self.wrap_map.refold(&self.folds);
            self.clamp_selections_to_folds();
        }
    }

    /// Syntax-aware ranges when the file's grammar is available (empty otherwise).
    fn preferred_fold_ranges(&self, snapshot: &BufferSnapshot) -> Vec<FoldRange> {
        let Some(language) = self.buffer.path().and_then(lang::LanguageId::from_path) else {
            return Vec::new();
        };
        lang::fold::fold_ranges(&snapshot.text(), language)
            .into_iter()
            .map(|rows| FoldRange::new(rows.start, rows.end))
            .collect()
    }

    /// Line of the primary caret (fold ranges ensured first).
    fn caret_line(&mut self) -> usize {
        let snapshot = self.buffer.snapshot();
        self.ensure_fold_ranges(&snapshot);
        snapshot.byte_to_point(self.primary().head).row
    }

    /// Rebuild the visible rows after a fold change, keep the caret on a visible line and redraw.
    fn after_fold_change(&mut self, cx: &mut Context<Self>) {
        self.wrap_map.refold(&self.folds);
        self.clamp_selections_to_folds();
        self.scroll_top = self.scroll_top.max(px(0.)).min(self.max_scroll_top());
        self.pending_caret_reveal = true;
        self.blink_visible = true;
        cx.notify();
    }

    /// Pull every selection end that sits on a hidden line back to its fold header (same column,
    /// clipped to the header's length).
    pub(crate) fn clamp_selections_to_folds(&mut self) {
        if self.folds.is_empty() {
            return;
        }
        let snapshot = self.buffer.snapshot();
        let folds = &self.folds;
        let clamp = |offset: usize| {
            let point = snapshot.byte_to_point(offset);
            let line = folds.clamp_line(point.row);
            if line == point.row {
                offset
            } else {
                snapshot.point_to_byte(BufferPoint::new(
                    line,
                    point.column.min(snapshot.line_len_bytes(line)),
                ))
            }
        };
        let current = self.buffer.selections().to_vec();
        let clamped: Vec<Selection> = current
            .iter()
            .map(|selection| Selection::new(clamp(selection.anchor), clamp(selection.head)))
            .collect();
        if clamped != current {
            self.buffer.set_selections(clamped);
        }
    }

    /// Gutter marker click: toggle the fold starting at `line`.
    pub(crate) fn toggle_fold_at_line(&mut self, line: usize, cx: &mut Context<Self>) {
        if self.folds.toggle_at(line) {
            self.after_fold_change(cx);
        }
    }

    // ── Actions ──

    pub(crate) fn fold_at_caret(&mut self, _: &Fold, _: &mut Window, cx: &mut Context<Self>) {
        if self.plain {
            return;
        }
        let line = self.caret_line();
        if self.folds.fold_at(line) {
            self.after_fold_change(cx);
        }
    }

    pub(crate) fn unfold_at_caret(&mut self, _: &Unfold, _: &mut Window, cx: &mut Context<Self>) {
        if self.plain {
            return;
        }
        let line = self.caret_line();
        if self.folds.unfold_at(line) {
            self.after_fold_change(cx);
        }
    }

    pub(crate) fn toggle_fold(&mut self, _: &ToggleFold, _: &mut Window, cx: &mut Context<Self>) {
        if self.plain {
            return;
        }
        let line = self.caret_line();
        if self.folds.toggle_at(line) {
            self.after_fold_change(cx);
        }
    }

    pub(crate) fn unfold_all_folds(
        &mut self,
        _: &UnfoldAll,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.folds.unfold_all() {
            self.after_fold_change(cx);
        }
    }
}
