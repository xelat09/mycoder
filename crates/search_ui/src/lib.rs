//! Project search panel. This crate is intentionally independent from the workspace shell.
//! The query row is a real `EditorView` (IME, caret, paste and selection all work); the panel
//! owns the search state, the result list and the render.
//!
//! Module split by responsibility: `stream` runs the searches (debounce, cancellation,
//! streaming batches), `view` draws the overlay. The state lives here.
// Clippy baseline: too_many_arguments: view-construction helpers stay explicit rather than hiding arguments in a struct.
#![allow(clippy::too_many_arguments)]

use editor_view::EditorView;
use gpui::{
    prelude::*, App, Context, Entity, EventEmitter, FocusHandle, Focusable, SharedString,
    Subscription, Window,
};
use host::Host;
use search::FileMatch;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;
use theme_core::Theme;

mod stream;
mod view;

/// Interim display cap until the results list is virtualized: the engine collects up to
/// 20,000 matches; the list renders at most this many rows plus a "showing first" notice.
pub(crate) const MAX_ROWS: usize = 500;
/// Keep typing responsive: coalesce a burst of keystrokes into one search.
pub(crate) const SEARCH_DEBOUNCE: Duration = Duration::from_millis(150);

/// Notifications sent from `SearchPanel` to the workspace shell.
pub enum SearchPanelEvent {
    OpenMatch {
        path: PathBuf,
        line: usize,
        column: usize,
    },
    Dismissed,
    /// Search results arrived; the shell view invalidates on this so the list repaints.
    ResultsChanged,
}

/// Owns the query, results, async search generation and rendering of project search.
pub struct SearchPanel {
    host: Arc<dyn Host>,
    root: PathBuf,
    /// Restrict the search to one folder (Explorer "Search in folder", D18).
    /// `None` means the whole project; result headers stay relative to `root` even when scoped.
    scope: Option<PathBuf>,
    query: String,
    /// Real single-line input: IME composition, caret, paste and selection work here.
    input: Entity<EditorView>,
    /// Kept alive so text changes keep updating `query`.
    _input_subscription: Subscription,
    case_sensitive: bool,
    is_regex: bool,
    results: Vec<FileMatch>,
    results_query: Option<String>,
    selected: usize,
    error: Option<SharedString>,
    running: bool,
    active_search: Option<u64>,
    next_search_id: u64,
    /// Invalidates pending debounce timers whenever a search starts.
    search_timer_gen: u64,
    /// Cancels the in-flight search (`None` while idle). Set when the query, the flags or
    /// the scope change, and when the panel is dismissed.
    cancel: Option<Arc<AtomicBool>>,
    /// What the engine reported for `results` (skips, caps) — shown in the summary line.
    summary: Option<search::SearchSummary>,
    /// Dot-directories are excluded by default; `set_include_hidden` toggles and re-runs.
    include_hidden: bool,
    /// Id of the search that produced `results`; the first batch of a new search replaces
    /// the old rows instead of appending to them.
    results_search_id: u64,
    focus: FocusHandle,
    return_focus: FocusHandle,
    theme: Theme,
    accent: gpui::Hsla,
}

impl SearchPanel {
    pub fn new(
        host: Arc<dyn Host>,
        root: PathBuf,
        theme: Theme,
        accent: gpui::Hsla,
        return_focus: FocusHandle,
        cx: &mut Context<Self>,
    ) -> Self {
        let input = cx.new(|cx| {
            let mut input = EditorView::plain(theme.clone(), accent, true, cx);
            input.set_typography(12.0, 4, cx);
            input
        });
        let input_subscription = cx.observe(&input, |panel: &mut Self, input, cx| {
            let (composing, text) = {
                let input = input.read(cx);
                (input.has_marked_text(), input.first_line_text())
            };
            // Do not refilter mid-composition: romaji/kana conversion must not jump the list.
            if !composing && panel.query != text {
                panel.query = text;
                panel.schedule_search(cx);
            }
        });
        Self {
            host,
            root,
            scope: None,
            query: String::new(),
            input,
            _input_subscription: input_subscription,
            case_sensitive: false,
            is_regex: false,
            results: Vec::new(),
            results_query: None,
            selected: 0,
            error: None,
            running: false,
            active_search: None,
            next_search_id: 1,
            search_timer_gen: 0,
            cancel: None,
            summary: None,
            include_hidden: false,
            results_search_id: 0,
            focus: cx.focus_handle(),
            return_focus,
            theme,
            accent,
        }
    }

    pub fn with_results(
        host: Arc<dyn Host>,
        root: PathBuf,
        query: String,
        results: Vec<FileMatch>,
        theme: Theme,
        accent: gpui::Hsla,
        return_focus: FocusHandle,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut panel = Self::new(host, root, theme, accent, return_focus, cx);
        panel.set_input_text(&query, cx);
        panel.results_query = Some(query.clone());
        panel.query = query;
        panel.case_sensitive = true;
        panel.results = results;
        panel
    }

    pub fn focus_handle(&self) -> FocusHandle {
        self.focus.clone()
    }

    /// Move OS/keyboard focus to the input field rather than the fake field.
    pub fn focus_input(&self, window: &mut Window, cx: &mut Context<Self>) {
        let handle = self.input.read(cx).focus_handle(cx);
        window.focus(&handle, cx);
    }

    fn set_input_text(&mut self, query: &str, cx: &mut Context<Self>) {
        self.input
            .update(cx, |input, cx| input.set_plain_text(query, cx));
    }

    /// Set the query and search immediately (dev probes / programmatic use).
    pub fn set_query(&mut self, query: impl Into<String>, cx: &mut Context<Self>) {
        let query = query.into();
        self.set_input_text(&query, cx);
        self.query = query;
        self.run_search(cx);
    }

    pub fn scope(&self) -> Option<&Path> {
        self.scope.as_deref()
    }

    /// Narrow the search to one folder, or clear the scope with `None`. Re-runs the search
    /// if a query is present.
    pub fn set_scope(&mut self, scope: Option<PathBuf>, cx: &mut Context<Self>) {
        // `root` itself (or anything outside it) is the same as searching the whole project:
        // do not show a scope chip for it.
        let scope = scope.filter(|folder| folder != &self.root && folder.starts_with(&self.root));
        if scope == self.scope {
            return;
        }
        self.scope = scope;
        if self.query.trim().is_empty() {
            self.results.clear();
            self.results_query = None;
            cx.notify();
        } else {
            self.run_search(cx);
        }
    }

    pub fn set_theme(&mut self, theme: Theme, accent: gpui::Hsla, cx: &mut Context<Self>) {
        self.theme = theme;
        self.accent = accent;
        cx.notify();
    }

    fn flat(&self) -> Vec<(usize, usize)> {
        self.results
            .iter()
            .enumerate()
            .flat_map(|(file_index, file)| {
                (0..file.matches.len()).map(move |match_index| (file_index, match_index))
            })
            .collect()
    }

    fn total_matches(&self) -> usize {
        self.results.iter().map(|file| file.matches.len()).sum()
    }

    fn move_selection(&mut self, delta: isize, cx: &mut Context<Self>) {
        let len = self.flat().len() as isize;
        if len > 0 {
            self.selected = (self.selected as isize + delta).rem_euclid(len) as usize;
            cx.notify();
        }
    }

    fn open_selected(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.results_query.as_deref() != Some(self.query.as_str()) {
            return false;
        }
        let Some((file_index, match_index)) = self.flat().get(self.selected).copied() else {
            return false;
        };
        let Some(file) = self.results.get(file_index) else {
            return false;
        };
        let Some(found) = file.matches.get(match_index) else {
            return false;
        };
        cx.emit(SearchPanelEvent::OpenMatch {
            path: file.path.clone(),
            line: found.line,
            column: found.column,
        });
        window.focus(&self.return_focus, cx);
        true
    }

    fn dismiss(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // A dismissed overlay must not keep scanning in the background (Phase 2 keeps the
        // panel entity and only closes the surface; the search still stops).
        if let Some(cancel) = self.cancel.take() {
            cancel.store(true, Ordering::Relaxed);
        }
        self.running = false;
        window.focus(&self.return_focus, cx);
        cx.emit(SearchPanelEvent::Dismissed);
    }

    fn select_previous(&mut self, cx: &mut Context<Self>) {
        self.move_selection(-1, cx);
    }

    fn select_next(&mut self, cx: &mut Context<Self>) {
        self.move_selection(1, cx);
    }

    /// Enter: open the highlighted match when the shown results belong to the current query,
    /// otherwise run the search. While a search is streaming, wait instead of starting a
    /// second one.
    fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.running {
            return;
        }
        if self.open_selected(window, cx) {
            return;
        }
        self.run_search(cx);
    }

    /// Backspace on an empty query removes the folder scope chip (same as clicking ×).
    /// Returns `true` when the key was consumed.
    fn backspace_or_clear_scope(&mut self, cx: &mut Context<Self>) -> bool {
        if self.query.is_empty() && self.scope.is_some() {
            self.set_scope(None, cx);
            return true;
        }
        false
    }

    /// The query is a single-line field: paste only the first line of clipboard text.
    fn paste_first_line(&mut self, cx: &mut Context<Self>) {
        let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) else {
            return;
        };
        if let Some(line) = text.lines().next() {
            let line = line.to_string();
            self.input
                .update(cx, |input, cx| input.insert_text(&line, cx));
        }
    }

    /// True while the IME is composing (Enter/Esc belong to the composition, not to the panel).
    fn composing(&self, cx: &App) -> bool {
        self.input.read(cx).has_marked_text()
    }

    fn toggle_case(&mut self, cx: &mut Context<Self>) {
        self.case_sensitive = !self.case_sensitive;
        self.run_search(cx);
    }

    fn toggle_regex(&mut self, cx: &mut Context<Self>) {
        self.is_regex = !self.is_regex;
        self.run_search(cx);
    }

    /// Cancel an in-flight search, keeping the current results (the search tab was closed).
    pub fn cancel_search(&mut self, cx: &mut Context<Self>) {
        if let Some(cancel) = self.cancel.take() {
            cancel.store(true, std::sync::atomic::Ordering::Relaxed);
        }
        self.running = false;
        self.active_search = None;
        cx.notify();
    }

    /// Whether dot-directories are searched. Off by default (like ripgrep); the toolbar
    /// toggle (Phase 4) flips it and re-runs.
    pub fn include_hidden(&self) -> bool {
        self.include_hidden
    }

    pub fn set_include_hidden(&mut self, include: bool, cx: &mut Context<Self>) {
        if self.include_hidden == include {
            return;
        }
        self.include_hidden = include;
        if self.query.trim().is_empty() {
            cx.notify();
        } else {
            self.run_search(cx);
        }
    }
}

impl EventEmitter<SearchPanelEvent> for SearchPanel {}

/// Label for the scope chip: relative to `root`, with a trailing `/` and normalized separators.
fn scope_label(root: &Path, scope: Option<&Path>) -> Option<String> {
    let scope = scope?;
    let relative = scope.strip_prefix(root).unwrap_or(scope);
    let mut label = relative.to_string_lossy().replace('\\', "/");
    label.push('/');
    Some(label)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scope_label_is_relative_to_the_project() {
        let root = Path::new("/p");
        assert_eq!(
            scope_label(root, Some(Path::new("/p/src/ui"))),
            Some("src/ui/".to_string())
        );
        assert_eq!(scope_label(root, None), None);
    }

    #[test]
    fn total_and_flat_indices_follow_file_order() {
        let results = [2usize, 0, 3];
        let flat: Vec<_> = results
            .iter()
            .enumerate()
            .flat_map(|(file, count)| (0..*count).map(move |item| (file, item)))
            .collect();
        assert_eq!(flat, vec![(0, 0), (0, 1), (2, 0), (2, 1), (2, 2)]);
    }
}
