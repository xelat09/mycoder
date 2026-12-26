//! Project-wide replace state: the preview list model, background preview generation,
//! confirmation dispatch and apply feedback. The drawing lives in `replace_view.rs`.

use crate::{SearchPanel, SearchPanelEvent};
use gpui::{App, Context, Focusable, SharedString, Window};
use search::{
    preview_replace_files, FileReplacePlan, ReplacePreviewEntry, ReplaceRequest, ReplaceSkip,
    SearchQuery,
};

/// Flattened preview list rows (virtualized like the result rows).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum PreviewRow {
    /// Header for a ready file (`entry` indexes the preview entries).
    File { entry: usize },
    /// One affected line (`line` indexes `FileReplacePreview::lines`).
    Line { entry: usize, line: usize },
    /// More affected lines exist than the preview shows (all are still replaced).
    More { entry: usize, hidden: usize },
    /// A file that will be skipped, with its reason.
    Skipped { entry: usize },
}

/// The staged preview list and its totals.
pub(crate) struct ReplacePreviewState {
    pub(crate) entries: Vec<ReplacePreviewEntry>,
    pub(crate) rows: Vec<PreviewRow>,
    pub(crate) total_edits: usize,
    pub(crate) ready_files: usize,
    pub(crate) skipped_files: usize,
}

impl ReplacePreviewState {
    pub(crate) fn from_entries(entries: Vec<ReplacePreviewEntry>) -> Self {
        let rows = build_preview_rows(&entries);
        let mut total_edits = 0usize;
        let mut ready_files = 0usize;
        let mut skipped_files = 0usize;
        for entry in &entries {
            match entry {
                ReplacePreviewEntry::Ready(preview) => {
                    ready_files += 1;
                    total_edits += preview.edits.len();
                }
                ReplacePreviewEntry::Skipped { .. } => skipped_files += 1,
            }
        }
        Self {
            entries,
            rows,
            total_edits,
            ready_files,
            skipped_files,
        }
    }
}

/// Build the virtualized preview rows: a file header, its affected lines, a "+N more"
/// row when capped, and one row per skipped file.
pub(crate) fn build_preview_rows(entries: &[ReplacePreviewEntry]) -> Vec<PreviewRow> {
    let mut rows = Vec::new();
    for (entry, value) in entries.iter().enumerate() {
        match value {
            ReplacePreviewEntry::Skipped { .. } => rows.push(PreviewRow::Skipped { entry }),
            ReplacePreviewEntry::Ready(preview) => {
                rows.push(PreviewRow::File { entry });
                for line in 0..preview.lines.len() {
                    rows.push(PreviewRow::Line { entry, line });
                }
                let hidden = preview.total_lines.saturating_sub(preview.lines.len());
                if hidden > 0 {
                    rows.push(PreviewRow::More { entry, hidden });
                }
            }
        }
    }
    rows
}

impl SearchPanel {
    /// Clear the preview, pending flag and apply feedback (a query or option changed).
    /// Bumps the generation so an in-flight preview task is ignored when it lands.
    pub(crate) fn reset_replace_feedback(&mut self) {
        self.preview_gen = self.preview_gen.wrapping_add(1);
        self.preview_pending = false;
        self.replace_preview = None;
        self.apply_report = None;
    }

    /// Drop a staged preview without clearing the last apply report (new search start).
    pub(crate) fn invalidate_replace_preview(&mut self) {
        self.preview_gen = self.preview_gen.wrapping_add(1);
        self.preview_pending = false;
        self.replace_preview = None;
    }

    pub(crate) fn replace_preview_visible(&self) -> bool {
        self.replace_preview.is_some() || self.preview_pending || self.applying
    }

    pub(crate) fn query_input_focused(&self, window: &Window, cx: &App) -> bool {
        window
            .focused(cx)
            .is_some_and(|handle| handle == self.input.read(cx).focus_handle(cx))
    }

    pub(crate) fn replace_input_focused(&self, window: &Window, cx: &App) -> bool {
        window
            .focused(cx)
            .is_some_and(|handle| handle == self.replace_input.read(cx).focus_handle(cx))
    }

    /// Open/close the replace row; moves focus to the field that is now relevant.
    pub(crate) fn toggle_replace_mode(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.static_mode {
            return;
        }
        self.replace_mode = !self.replace_mode;
        self.reset_replace_feedback();
        if self.replace_mode {
            self.focus_replace_input(window, cx);
        } else {
            self.focus_input(window, cx);
        }
        cx.notify();
    }

    /// Set the replacement text (probes / tests); mirrors the input field.
    pub fn set_replacement(&mut self, text: impl Into<String>, cx: &mut Context<Self>) {
        let text = text.into();
        self.replace_input
            .update(cx, |input, cx| input.set_plain_text(&text, cx));
        self.replacement = text;
        self.reset_replace_feedback();
        cx.notify();
    }

    /// Whether replace mode is open and the preview list is not covering the results.
    pub(crate) fn replace_row_open(&self) -> bool {
        self.replace_mode && !self.static_mode
    }

    /// A capped match list or a truncated file listing would make a replacement preview
    /// silently cover only part of the project, so Preview stays unavailable.
    pub(crate) fn preview_blocked_by_caps(&self) -> bool {
        self.summary
            .as_ref()
            .is_some_and(|summary| summary.truncated || summary.files_limited)
    }

    /// Whether the Preview action may start a preview for the current results.
    pub(crate) fn can_request_preview(&self) -> bool {
        !self.static_mode
            && !self.running
            && !self.preview_pending
            && !self.applying
            && !self.query.trim().is_empty()
            && !self.results.is_empty()
            && self.results_query.as_deref() == Some(self.query.as_str())
            && !self.preview_blocked_by_caps()
    }

    /// Build the preview list on a background thread from the current results.
    pub(crate) fn request_preview(&mut self, cx: &mut Context<Self>) {
        if !self.can_request_preview() {
            return;
        }
        let query = self.query.clone();
        let is_regex = self.is_regex;
        let case_sensitive = self.case_sensitive;
        if SearchQuery::new(&query, is_regex, case_sensitive).is_err() {
            return;
        }
        let replacement = self.replacement.clone();
        let results = self.results.clone();
        let host = self.host.clone();
        self.preview_gen = self.preview_gen.wrapping_add(1);
        let generation = self.preview_gen;
        self.preview_pending = true;
        self.replace_preview = None;
        self.apply_report = None;
        self.preview_scroll = gpui::UniformListScrollHandle::new();
        self.preview_scrollbar = ui::ScrollbarState::new();
        cx.notify();
        cx.spawn(async move |panel, cx| {
            let entries = cx
                .background_executor()
                .spawn(async move {
                    match SearchQuery::new(&query, is_regex, case_sensitive) {
                        Ok(query) => {
                            preview_replace_files(host.as_ref(), &results, &query, &replacement)
                        }
                        Err(_) => Vec::new(),
                    }
                })
                .await;
            let _ = panel.update(cx, |panel, cx| {
                if panel.preview_gen == generation {
                    panel.preview_pending = false;
                    panel.replace_preview = Some(ReplacePreviewState::from_entries(entries));
                    cx.notify();
                }
            });
            cx.refresh();
        })
        .detach();
    }

    /// Cancel a staged/pending preview (Esc in preview mode).
    pub(crate) fn cancel_replace_preview(&mut self, cx: &mut Context<Self>) {
        if self.applying {
            return;
        }
        self.reset_replace_feedback();
        cx.notify();
    }

    const PREVIEW_PAGE_ROWS: usize = 20;

    /// PageUp / PageDown over the staged preview list.
    pub(crate) fn scroll_preview_page(&mut self, delta: isize, cx: &mut Context<Self>) {
        let Some(preview) = &self.replace_preview else {
            return;
        };
        let count = preview.rows.len();
        if count == 0 {
            return;
        }
        let top = self.preview_scroll.0.borrow().base_handle.top_item();
        let target = if delta < 0 {
            top.saturating_sub(Self::PREVIEW_PAGE_ROWS)
        } else {
            top.saturating_add(Self::PREVIEW_PAGE_ROWS).min(count - 1)
        };
        self.preview_scroll
            .scroll_to_item_strict(target, gpui::ScrollStrategy::Top);
        cx.notify();
    }

    /// Home / End over the staged preview list.
    pub(crate) fn scroll_preview_edge(&mut self, last: bool, cx: &mut Context<Self>) {
        let Some(preview) = &self.replace_preview else {
            return;
        };
        let count = preview.rows.len();
        if count == 0 {
            return;
        }
        let (target, strategy) = if last {
            (count - 1, gpui::ScrollStrategy::Bottom)
        } else {
            (0, gpui::ScrollStrategy::Top)
        };
        self.preview_scroll.scroll_to_item_strict(target, strategy);
        cx.notify();
    }

    /// Whether the staged preview has replacements that can be confirmed.
    pub(crate) fn can_confirm_replace(&self) -> bool {
        !self.applying
            && !self.preview_pending
            && self
                .replace_preview
                .as_ref()
                .is_some_and(|preview| preview.total_edits > 0)
    }

    /// Confirm the staged preview list: emit one apply request for the workspace shell.
    pub(crate) fn confirm_replace(&mut self, cx: &mut Context<Self>) {
        if self.applying || self.preview_pending {
            return;
        }
        let Some(preview) = &self.replace_preview else {
            return;
        };
        let files: Vec<FileReplacePlan> = preview
            .entries
            .iter()
            .filter_map(|entry| match entry {
                ReplacePreviewEntry::Ready(file) => Some(FileReplacePlan {
                    path: file.path.clone(),
                    revision: file.revision,
                    edits: file.edits.clone(),
                }),
                ReplacePreviewEntry::Skipped { .. } => None,
            })
            .collect();
        if files.is_empty() {
            return;
        }
        let skipped = preview
            .entries
            .iter()
            .filter_map(|entry| match entry {
                ReplacePreviewEntry::Ready(_) => None,
                ReplacePreviewEntry::Skipped { path, reason } => {
                    Some((path.clone(), reason.clone()))
                }
            })
            .collect();
        let request = ReplaceRequest {
            query: self.query.clone(),
            is_regex: self.is_regex,
            case_sensitive: self.case_sensitive,
            replacement: self.replacement.clone(),
            files,
            skipped,
        };
        self.applying = true;
        self.apply_report = None;
        cx.notify();
        cx.emit(SearchPanelEvent::ApplyReplace { request });
    }

    /// Outcome of the last finished apply, if any (shown under the search summary).
    pub fn apply_report(&self) -> Option<&search::ReplaceReport> {
        self.apply_report.as_ref()
    }

    /// Called by the workspace shell when applying the preview finished.
    pub fn replace_finished(&mut self, report: search::ReplaceReport, cx: &mut Context<Self>) {
        self.applying = false;
        let changed = report.files_saved + report.open_buffers;
        self.apply_report = Some(report);
        self.invalidate_replace_preview();
        if changed > 0 {
            self.run_search(cx);
        } else {
            cx.notify();
        }
    }

    /// Summary-line override while previewing/applying or right after an apply.
    pub(crate) fn replace_status_text(&self) -> Option<SharedString> {
        if self.error.is_some() {
            return None;
        }
        if self.applying {
            return Some(SharedString::from(i18n::t!("searchpanel.applying")));
        }
        if self.preview_pending {
            return Some(SharedString::from(i18n::t!("searchpanel.previewing")));
        }
        if let Some(preview) = &self.replace_preview {
            let mut text = if preview.total_edits == 0 {
                i18n::t!("searchpanel.preview_none")
            } else {
                i18n::t!(
                    "searchpanel.preview_summary",
                    "n" => preview.total_edits,
                    "files" => preview.ready_files
                )
            };
            if preview.skipped_files > 0 {
                text.push_str(" · ");
                text.push_str(&i18n::t!(
                    "searchpanel.preview_skipped",
                    "n" => preview.skipped_files
                ));
            }
            return Some(SharedString::from(text));
        }
        let report = self.apply_report.as_ref()?;
        if self.running {
            return None;
        }
        let mut text = if report.edits_applied == 0 {
            i18n::t!("searchpanel.apply_none")
        } else {
            i18n::t!(
                "searchpanel.apply_report",
                "saved" => report.files_saved,
                "open" => report.open_buffers,
                "n" => report.edits_applied
            )
        };
        if !report.skipped.is_empty() {
            text.push_str(" · ");
            text.push_str(&i18n::t!(
                "searchpanel.apply_skipped",
                "n" => report.skipped.len()
            ));
        }
        Some(SharedString::from(text))
    }
}

/// Human-readable text for a skip reason (localized).
pub(crate) fn skip_reason_text(reason: &ReplaceSkip) -> String {
    match reason {
        ReplaceSkip::Changed => i18n::t!("searchpanel.skip_changed"),
        ReplaceSkip::UnsupportedEncoding => i18n::t!("searchpanel.skip_encoding"),
        ReplaceSkip::TooLarge => i18n::t!("searchpanel.skip_too_large"),
        ReplaceSkip::Unreadable(_) => i18n::t!("searchpanel.skip_unreadable"),
        ReplaceSkip::ReadOnly => i18n::t!("searchpanel.skip_read_only"),
        ReplaceSkip::WriteFailed(_) => i18n::t!("searchpanel.skip_write_failed"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use search::FileReplacePreview;

    fn ready(path: &str, total_lines: usize, shown: usize, edits: usize) -> ReplacePreviewEntry {
        ReplacePreviewEntry::Ready(FileReplacePreview {
            path: path.into(),
            revision: host::FileRevision {
                len: 0,
                modified_ns: 0,
                content_hash: 0,
            },
            edits: (0..edits).map(|i| (i..i, "x".to_string())).collect(),
            lines: (0..shown)
                .map(|i| search::ReplacePreviewLine {
                    line: i,
                    old: "old".to_string(),
                    new: "new".to_string(),
                })
                .collect(),
            total_lines,
        })
    }

    #[test]
    fn rows_flatten_ready_and_skipped_entries() {
        let entries = vec![
            ready("a.rs", 3, 2, 3),
            ReplacePreviewEntry::Skipped {
                path: "b.rs".into(),
                reason: ReplaceSkip::Changed,
            },
        ];
        assert_eq!(
            build_preview_rows(&entries),
            vec![
                PreviewRow::File { entry: 0 },
                PreviewRow::Line { entry: 0, line: 0 },
                PreviewRow::Line { entry: 0, line: 1 },
                PreviewRow::More {
                    entry: 0,
                    hidden: 1
                },
                PreviewRow::Skipped { entry: 1 },
            ]
        );
        let state = ReplacePreviewState::from_entries(entries);
        assert_eq!(state.total_edits, 3);
        assert_eq!(state.ready_files, 1);
        assert_eq!(state.skipped_files, 1);
    }

    #[test]
    fn skip_reasons_have_labels() {
        for reason in [
            ReplaceSkip::Changed,
            ReplaceSkip::UnsupportedEncoding,
            ReplaceSkip::TooLarge,
            ReplaceSkip::Unreadable("x".into()),
            ReplaceSkip::ReadOnly,
            ReplaceSkip::WriteFailed("x".into()),
        ] {
            assert!(!skip_reason_text(&reason).is_empty());
        }
    }
}
