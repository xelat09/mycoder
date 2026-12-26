//! Project search panel. This crate is intentionally independent from the workspace shell.
//! The query row is a real `EditorView` (IME, caret, paste and selection all work); the panel
//! owns the search state, the result list and the render.
//!
//! Module split by responsibility: `stream` runs the searches (debounce, cancellation,
//! streaming batches), `history` remembers them across sessions, `rows` groups the results,
//! `view` draws the tab. The state lives here.
// Clippy baseline: too_many_arguments: view-construction helpers stay explicit rather than hiding arguments in a struct.
#![allow(clippy::too_many_arguments)]

use editor_view::EditorView;
use gpui::{
    actions, prelude::*, App, Context, Entity, EventEmitter, FocusHandle, Focusable, SharedString,
    Subscription, Window,
};
use host::Host;
use search::FileMatch;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;
use theme_core::Theme;

actions!(search_ui, [OpenMatchToSide]);

mod history;
mod replace;
mod replace_view;
mod rows;
mod stream;
mod view;

pub(crate) use history::History;
pub(crate) use replace::{PreviewRow, ReplacePreviewState};
pub(crate) use rows::{preview_segments, Row};

/// Keep typing responsive: coalesce a burst of keystrokes into one search.
pub(crate) const SEARCH_DEBOUNCE: Duration = Duration::from_millis(150);

/// Notifications sent from `SearchPanel` to the workspace shell.
pub enum SearchPanelEvent {
    OpenMatch {
        path: PathBuf,
        line: usize,
        column: usize,
        /// Open in the right split pane instead of a preview tab.
        to_side: bool,
    },
    Dismissed,
    /// Search results arrived; the shell view invalidates on this so the list repaints.
    ResultsChanged,
    /// The confirmed preview list should be applied by the workspace shell.
    ApplyReplace {
        request: search::ReplaceRequest,
    },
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
    /// Replacement field shown when replace mode is open (same IME-safe input as the query).
    replace_input: Entity<EditorView>,
    _replace_subscription: Subscription,
    /// Whether the replace row is open (project-wide replace).
    replace_mode: bool,
    /// Current replacement text (literal, or a regex template in regex mode).
    replacement: String,
    /// Bumped whenever a preview is invalidated; stale background previews are dropped.
    preview_gen: u64,
    preview_pending: bool,
    /// Staged preview list shown after "Preview" and before the one final confirmation.
    replace_preview: Option<ReplacePreviewState>,
    preview_scroll: gpui::UniformListScrollHandle,
    preview_scrollbar: ui::ScrollbarState,
    /// Outcome of the last apply (saved/updated/skipped), shown under the summary.
    apply_report: Option<search::ReplaceReport>,
    applying: bool,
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
    /// Collapsed file groups (indices into `results`).
    collapsed: HashSet<usize>,
    /// Files where a "+N more" click removed the per-file line cap.
    expanded: HashSet<usize>,
    /// The row list the view draws (rebuilt on results / collapse changes).
    rows: Vec<Row>,
    /// Scroll state of the results `uniform_list`.
    list_scroll: gpui::UniformListScrollHandle,
    /// Auto-hiding scrollbar of the results list.
    list_scrollbar: ui::ScrollbarState,
    /// Cancels the in-flight search (`None` while idle). Set when the query, the flags or
    /// the scope change, and when the panel is dismissed.
    cancel: Option<Arc<AtomicBool>>,
    /// What the engine reported for `results` (skips, caps) — shown in the summary line.
    summary: Option<search::SearchSummary>,
    /// Dot-directories are excluded by default; `set_include_hidden` toggles and re-runs.
    include_hidden: bool,
    /// Static mode (References / Diagnostics): the query field shows a title and is
    /// read-only until the user asks for the live field back.
    static_mode: bool,
    /// The local DB, handed in by the shell; recent searches live in it.
    storage: Option<storage::Storage>,
    /// Recent searches of this project (shown when the query is empty).
    history: History,
    /// The result opened last (path, line, column): reopening the tab selects it again
    /// while it is still in the list.
    last_opened: Option<(PathBuf, usize, usize)>,
    /// Right-click menu on a result row: (row index, window position).
    context_menu: Option<(usize, gpui::Point<gpui::Pixels>)>,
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
                panel.reset_replace_feedback();
                panel.schedule_search(cx);
            }
        });
        let replace_input = cx.new(|cx| {
            let mut input = EditorView::plain(theme.clone(), accent, true, cx);
            input.set_typography(12.0, 4, cx);
            input
        });
        let replace_subscription = cx.observe(&replace_input, |panel: &mut Self, input, cx| {
            let (composing, text) = {
                let input = input.read(cx);
                (input.has_marked_text(), input.first_line_text())
            };
            if !composing && panel.replacement != text {
                panel.replacement = text;
                panel.reset_replace_feedback();
                cx.notify();
            }
        });
        Self {
            host,
            root,
            scope: None,
            query: String::new(),
            input,
            _input_subscription: input_subscription,
            replace_input,
            _replace_subscription: replace_subscription,
            replace_mode: false,
            replacement: String::new(),
            preview_gen: 0,
            preview_pending: false,
            replace_preview: None,
            preview_scroll: gpui::UniformListScrollHandle::new(),
            preview_scrollbar: ui::ScrollbarState::new(),
            apply_report: None,
            applying: false,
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
            collapsed: HashSet::new(),
            expanded: HashSet::new(),
            rows: Vec::new(),
            list_scroll: gpui::UniformListScrollHandle::new(),
            list_scrollbar: ui::ScrollbarState::new(),
            cancel: None,
            summary: None,
            include_hidden: false,
            static_mode: false,
            storage: None,
            history: History::default(),
            last_opened: None,
            context_menu: None,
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
        panel.case_sensitive = true;
        panel.set_results(query, results, cx);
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

    /// Move focus to the replacement field (when replace mode is open).
    pub fn focus_replace_input(&self, window: &mut Window, cx: &mut Context<Self>) {
        let handle = self.replace_input.read(cx).focus_handle(cx);
        window.focus(&handle, cx);
    }

    fn set_input_text(&mut self, query: &str, cx: &mut Context<Self>) {
        self.input
            .update(cx, |input, cx| input.set_plain_text(query, cx));
    }

    /// Set the query and search immediately (dev probes / programmatic use).
    pub fn set_query(&mut self, query: impl Into<String>, cx: &mut Context<Self>) {
        let query = query.into();
        self.reset_replace_feedback();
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
        self.reset_replace_feedback();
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

    fn total_matches(&self) -> usize {
        self.results.iter().map(|file| file.matches.len()).sum()
    }

    /// Rebuild the row list after results or collapse state changed, and clamp the
    /// selection onto a match row (scrolls it into view).
    fn rebuild_rows(&mut self, cx: &mut Context<Self>) {
        self.rows = rows::build_rows(&self.results, &self.collapsed, &self.expanded);
        self.selected = rows::clamp_selection(&self.rows, self.selected);
        self.list_scroll
            .scroll_to_item(self.selected, gpui::ScrollStrategy::Nearest);
        cx.notify();
    }

    fn move_selection(&mut self, delta: isize, notify: bool, cx: &mut Context<Self>) -> bool {
        if let Some(index) = rows::step_selection(&self.rows, self.selected, delta) {
            self.selected = index;
            self.list_scroll
                .scroll_to_item(index, gpui::ScrollStrategy::Nearest);
            if notify {
                cx.notify();
            }
            return true;
        }
        false
    }

    fn select_page(&mut self, delta: isize, cx: &mut Context<Self>) {
        if self.replace_preview_visible() {
            self.scroll_preview_page(delta, cx);
            return;
        }
        if self.showing_history() {
            self.step_history(delta * 10, cx);
            return;
        }
        const PAGE_ROWS: isize = 20;
        let mut moved = false;
        for _ in 0..PAGE_ROWS {
            moved |= self.move_selection(delta, false, cx);
        }
        if moved {
            cx.notify();
        }
    }

    fn select_edge(&mut self, last: bool, cx: &mut Context<Self>) {
        if self.replace_preview_visible() {
            self.scroll_preview_edge(last, cx);
            return;
        }
        if self.showing_history() {
            self.history_edge(last, cx);
            return;
        }
        let target = if last {
            self.rows
                .iter()
                .rposition(|row| row.selectable())
                .unwrap_or(self.selected)
        } else {
            rows::first_selection(&self.rows).unwrap_or(self.selected)
        };
        if target != self.selected {
            self.selected = target;
            self.list_scroll
                .scroll_to_item(target, gpui::ScrollStrategy::Nearest);
            cx.notify();
        }
    }

    /// Collapse / expand a file's group (header click).
    pub(crate) fn toggle_collapse(&mut self, file: usize, cx: &mut Context<Self>) {
        if !self.collapsed.remove(&file) {
            self.collapsed.insert(file);
        }
        self.rebuild_rows(cx);
    }

    /// Remove the per-file line cap after a "+N more" click.
    pub(crate) fn expand_more(&mut self, file: usize, cx: &mut Context<Self>) {
        self.expanded.insert(file);
        self.rebuild_rows(cx);
    }

    /// Replace the panel state with static results (references, diagnostics). `query` is
    /// the title in the field; the field is read-only until the user asks for the live
    /// search back ([`Self::exit_static_mode`]).
    pub fn set_results(&mut self, query: String, results: Vec<FileMatch>, cx: &mut Context<Self>) {
        // A live search in flight must not overwrite the static list with its late
        // batches (or its error): cancel it first.
        if let Some(cancel) = self.cancel.take() {
            cancel.store(true, Ordering::Relaxed);
        }
        // Set the state before the input text: the input observer ignores the change when
        // `query` already equals the text, so no live search of the title starts.
        self.query = query.clone();
        self.results_query = Some(query.clone());
        self.set_input_text(&query, cx);
        self.input.update(cx, |input, _| input.set_read_only(true));
        self.static_mode = true;
        self.results = results;
        self.results_search_id = 0;
        self.summary = None;
        self.error = None;
        self.running = false;
        self.active_search = None;
        self.selected = 0;
        self.reset_replace_feedback();
        self.rebuild_rows(cx);
    }

    /// Leave static mode (References / Diagnostics) and hand the field back to the live
    /// search, keeping the title text for the user to edit.
    pub fn exit_static_mode(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.static_mode {
            return;
        }
        self.static_mode = false;
        self.input.update(cx, |input, _| input.set_read_only(false));
        self.focus_input(window, cx);
        cx.notify();
    }

    /// Empty the query (the toolbar's ×) and return to the idle state.
    fn clear_query(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.reset_replace_feedback();
        self.set_input_text("", cx);
        self.query.clear();
        self.run_search(cx);
        self.focus_input(window, cx);
    }

    fn open_selected(&mut self, cx: &mut Context<Self>) -> bool {
        self.open_selected_with(false, cx)
    }

    /// Open the selected match, in the right split pane when `to_side` (Ctrl+Enter).
    fn open_selected_with(&mut self, to_side: bool, cx: &mut Context<Self>) -> bool {
        if self.replace_preview_visible() {
            return false;
        }
        if self.results_query.as_deref() != Some(self.query.as_str()) {
            return false;
        }
        let Some(Row::Match { file, hits }) = self.rows.get(self.selected) else {
            return false;
        };
        let Some(file) = self.results.get(*file) else {
            return false;
        };
        let Some(found) = file.matches.get(hits.first().copied().unwrap_or(0)) else {
            return false;
        };
        let (path, line, column) = (file.path.clone(), found.line, found.column);
        self.last_opened = Some((path.clone(), line, column));
        self.record_current_search(cx);
        cx.emit(SearchPanelEvent::OpenMatch {
            path,
            line,
            column,
            to_side,
        });
        true
    }

    /// Step over match rows by `delta` and open the result landed on: the F3 path.
    /// Returns false when there is nothing to step through.
    pub fn step_and_open(&mut self, delta: isize, cx: &mut Context<Self>) -> bool {
        if self.rows.is_empty() {
            return false;
        }
        if self.move_selection(delta, true, cx) {
            self.open_selected(cx)
        } else {
            false
        }
    }

    /// Whether the query field is empty (used before seeding it from a selection).
    pub fn query_empty(&self) -> bool {
        self.query.is_empty()
    }

    /// Whether the panel shows a static result set (References / Diagnostics).
    pub fn static_mode(&self) -> bool {
        self.static_mode
    }

    /// Seed the field from an editor selection; the input observer starts the search.
    pub fn seed_query(&mut self, text: String, cx: &mut Context<Self>) {
        if self.query.is_empty() {
            self.set_input_text(&text, cx);
        }
    }

    /// Select the result opened last, when it is still in a list that belongs to the
    /// current query (reopening the tab lands where the user left off).
    pub fn restore_last_opened(&mut self, cx: &mut Context<Self>) {
        if self.results_query.as_deref() != Some(self.query.as_str()) {
            return;
        }
        let Some((path, line, column)) = self.last_opened.clone() else {
            return;
        };
        let target = self.rows.iter().position(|row| {
            let Row::Match { file, hits } = row else {
                return false;
            };
            let Some(file) = self.results.get(*file) else {
                return false;
            };
            file.path == path
                && hits.iter().any(|hit| {
                    let found = &file.matches[*hit];
                    found.line == line && found.column == column
                })
        });
        if let Some(index) = target {
            self.selected = index;
            self.list_scroll
                .scroll_to_item(index, gpui::ScrollStrategy::Nearest);
            cx.notify();
        }
    }

    fn dismiss(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // Leaving the tab must not keep scanning in the background: the panel entity
        // stays (query and results are kept), the search stops.
        if let Some(cancel) = self.cancel.take() {
            cancel.store(true, Ordering::Relaxed);
        }
        self.running = false;
        self.invalidate_replace_preview();
        window.focus(&self.return_focus, cx);
        cx.emit(SearchPanelEvent::Dismissed);
    }

    fn select_previous(&mut self, cx: &mut Context<Self>) {
        if self.replace_preview_visible() {
            return;
        }
        if self.showing_history() {
            self.step_history(-1, cx);
            return;
        }
        self.move_selection(-1, true, cx);
    }

    fn select_next(&mut self, cx: &mut Context<Self>) {
        if self.replace_preview_visible() {
            return;
        }
        if self.showing_history() {
            self.step_history(1, cx);
            return;
        }
        self.move_selection(1, true, cx);
    }

    /// Enter: open the highlighted match when the shown results belong to the current query,
    /// otherwise run the search. While a search is streaming, wait instead of starting a
    /// second one. In replace mode Enter previews from the replacement field and confirms
    /// the staged preview list once it is shown.
    fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.running {
            return;
        }
        if self.replace_preview_visible() {
            self.confirm_replace(cx);
            return;
        }
        if !self.static_mode && self.replace_input_focused(window, cx) {
            self.request_preview(cx);
            return;
        }
        // An empty query shows the recent searches: Enter runs the selected one.
        if self.showing_history() {
            self.apply_history(self.history.selected, cx);
            return;
        }
        // A static result set never turns into a project search by Enter: it only opens.
        if self.static_mode {
            self.open_selected(cx);
            return;
        }
        if self.open_selected(cx) {
            return;
        }
        self.run_search(cx);
    }

    /// Backspace on an empty query removes the folder scope chip (same as clicking ×).
    /// Returns `true` when the key was consumed.
    fn backspace_or_clear_scope(&mut self, window: &Window, cx: &mut Context<Self>) -> bool {
        if !self.query_input_focused(window, cx) {
            return false;
        }
        if self.query.is_empty() && self.scope.is_some() {
            self.set_scope(None, cx);
            return true;
        }
        false
    }

    /// Single-line fields paste only the first line of clipboard text (query or replace
    /// field, whichever has focus).
    fn paste_first_line(&mut self, window: &Window, cx: &mut Context<Self>) {
        let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) else {
            return;
        };
        let Some(line) = text.lines().next().map(str::to_string) else {
            return;
        };
        if self.replace_input_focused(window, cx) {
            self.replace_input
                .update(cx, |input, cx| input.insert_text(&line, cx));
        } else if self.query_input_focused(window, cx) {
            self.input
                .update(cx, |input, cx| input.insert_text(&line, cx));
        }
    }

    /// True while the IME is composing (Enter/Esc belong to the composition, not to the panel).
    fn composing(&self, cx: &App) -> bool {
        self.input.read(cx).has_marked_text() || self.replace_input.read(cx).has_marked_text()
    }

    fn toggle_case(&mut self, cx: &mut Context<Self>) {
        self.case_sensitive = !self.case_sensitive;
        self.reset_replace_feedback();
        self.run_search(cx);
    }

    fn toggle_regex(&mut self, cx: &mut Context<Self>) {
        self.is_regex = !self.is_regex;
        self.reset_replace_feedback();
        self.run_search(cx);
    }

    /// Cancel an in-flight search, keeping the current results (the search tab was closed).
    pub fn cancel_search(&mut self, cx: &mut Context<Self>) {
        if let Some(cancel) = self.cancel.take() {
            cancel.store(true, Ordering::Relaxed);
        }
        self.running = false;
        self.active_search = None;
        cx.notify();
    }

    /// Whether dot-directories are searched. Off by default (like ripgrep); the toolbar's
    /// eye toggle flips it and re-runs.
    pub fn include_hidden(&self) -> bool {
        self.include_hidden
    }

    pub fn set_include_hidden(&mut self, include: bool, cx: &mut Context<Self>) {
        if self.include_hidden == include {
            return;
        }
        self.include_hidden = include;
        self.reset_replace_feedback();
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
mod tests;
