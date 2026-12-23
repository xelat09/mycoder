//! Recent searches: the per-project list shown when the query is empty.
//!
//! `storage::search_history` owns the table and its API; this module owns the panel-side
//! copy (load once, record when a search is used, remove, clear) and runs the blocking
//! storage calls on the background executor. [`History`] is pure and unit-tested; the
//! `SearchPanel` methods wire it to the DB and the query field.

use crate::SearchPanel;
use gpui::{div, prelude::*, px, svg, Context, IntoElement, MouseButton, Role};
use std::cmp::Reverse;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};
use storage::{SearchHistoryEntry, SEARCH_HISTORY_LIMIT};
use ui::Tooltip;

/// The panel's copy of the project's recent searches, newest first.
#[derive(Default)]
pub(crate) struct History {
    pub(crate) entries: Vec<SearchHistoryEntry>,
    /// Selected row while the list is shown (the query is empty).
    pub(crate) selected: usize,
    /// Whether the stored list was read (loading happens on first use only).
    pub(crate) loaded: bool,
    /// Restore the newest entry's flags as soon as the list loads (the tab opened with an
    /// empty query before the first load finished).
    pub(crate) restore_pending: bool,
    /// The newest entry's flags were applied once. Reopening the tab keeps the user's
    /// toggles instead of resetting them on every open.
    pub(crate) restored: bool,
}

impl History {
    /// Insert an entry as the newest: the same identity is replaced, the list is capped
    /// exactly like the stored row.
    pub(crate) fn record(&mut self, entry: SearchHistoryEntry) {
        self.entries.retain(|kept| !kept.same_identity(&entry));
        self.entries.insert(0, entry);
        self.entries.truncate(SEARCH_HISTORY_LIMIT);
        self.selected = 0;
    }

    /// Remove one entry; the selection stays on a valid row.
    pub(crate) fn remove(&mut self, index: usize) -> Option<SearchHistoryEntry> {
        if index >= self.entries.len() {
            return None;
        }
        let entry = self.entries.remove(index);
        self.selected = self.selected.min(self.entries.len().saturating_sub(1));
        Some(entry)
    }

    pub(crate) fn clear(&mut self) {
        self.entries.clear();
        self.selected = 0;
    }

    /// Move the selection by `delta`, clamped to the list (no wrap: Enter applies it).
    pub(crate) fn step(&mut self, delta: isize) {
        if self.entries.is_empty() {
            self.selected = 0;
            return;
        }
        let last = self.entries.len() as isize - 1;
        self.selected = (self.selected as isize + delta).clamp(0, last) as usize;
    }
}

impl SearchPanel {
    /// Hand the DB to the panel (the same handle the agent panel gets) and read the
    /// project's recent searches in the background on first use.
    pub fn set_storage(&mut self, storage: storage::Storage, cx: &mut Context<Self>) {
        self.storage = Some(storage);
        self.load_history(cx);
    }

    /// Root key of this project's history row (the whole project, not the folder scope).
    fn storage_root(&self) -> String {
        self.root.to_string_lossy().to_string()
    }

    /// Run one history write against the DB in the background. The in-memory list already
    /// changed, so a failure is reported rather than retried.
    fn spawn_history_write(
        &self,
        cx: &mut Context<Self>,
        write: impl FnOnce(storage::Storage, String) + Send + 'static,
    ) {
        let Some(storage) = self.storage.clone() else {
            return;
        };
        let root = self.storage_root();
        cx.background_executor()
            .spawn(async move { write(storage, root) })
            .detach();
    }

    fn load_history(&mut self, cx: &mut Context<Self>) {
        if self.history.loaded {
            return;
        }
        let Some(storage) = self.storage.clone() else {
            return;
        };
        let root = self.storage_root();
        let task = cx
            .background_executor()
            .spawn(async move { storage.recent_searches(&root) });
        cx.spawn(async move |panel, cx| {
            let entries = task.await.unwrap_or_else(|error| {
                eprintln!("could not load the search history: {error:#}");
                Vec::new()
            });
            let _ = panel.update(cx, |panel, cx| {
                // Merge instead of replacing: a search recorded (or a probe seeded) while
                // the read was in flight is newer than the DB snapshot.
                let mut merged = entries;
                for current in panel.history.entries.drain(..) {
                    if !merged.iter().any(|entry| entry.same_identity(&current)) {
                        merged.push(current);
                    }
                }
                merged.sort_by_key(|entry| Reverse(entry.last_used));
                merged.truncate(SEARCH_HISTORY_LIMIT);
                panel.history.entries = merged;
                panel.history.loaded = true;
                if std::mem::take(&mut panel.history.restore_pending) {
                    panel.restore_recent(cx);
                }
                cx.notify();
            });
            cx.refresh();
        })
        .detach();
    }

    /// The tab opened with an empty query: adopt the newest search's flags and scope
    /// once per panel. Waits for the first load when it has not happened yet.
    pub fn prepare_recent(&mut self, cx: &mut Context<Self>) {
        if self.history.restored || !self.query.is_empty() {
            return;
        }
        if self.history.loaded {
            self.restore_recent(cx);
        } else {
            self.history.restore_pending = true;
        }
    }

    fn restore_recent(&mut self, cx: &mut Context<Self>) {
        self.history.restored = true;
        let Some(entry) = self.history.entries.first().cloned() else {
            return;
        };
        self.case_sensitive = entry.case_sensitive;
        self.is_regex = entry.is_regex;
        self.include_hidden = entry.include_hidden;
        self.scope = entry
            .scope
            .as_deref()
            .and_then(|scope| self.scope_path(scope));
        cx.notify();
    }

    /// Absolute scope path from a stored root-relative one, kept only when it is really
    /// inside the project (a moved or deleted folder restores as no scope).
    fn scope_path(&self, scope: &str) -> Option<PathBuf> {
        let folder = self.root.join(scope);
        (folder != self.root && folder.starts_with(&self.root)).then_some(folder)
    }

    /// The query is empty: the results area shows the recent searches.
    pub(crate) fn showing_history(&self) -> bool {
        !self.static_mode && self.query.is_empty() && !self.history.entries.is_empty()
    }

    /// Remember the current search once a result is opened (or Enter with results):
    /// debounce ticks and abandoned queries are not recorded.
    pub(crate) fn record_current_search(&mut self, cx: &mut Context<Self>) {
        if self.query.trim().is_empty() {
            return;
        }
        let entry = SearchHistoryEntry {
            query: self.query.clone(),
            is_regex: self.is_regex,
            case_sensitive: self.case_sensitive,
            include_hidden: self.include_hidden,
            scope: self
                .scope
                .as_deref()
                .and_then(|scope| scope.strip_prefix(&self.root).ok())
                .map(|relative| relative.to_string_lossy().replace('\\', "/")),
            last_used: now_ms(),
        };
        self.history.record(entry.clone());
        self.spawn_history_write(cx, move |storage, root| {
            if let Err(error) = storage.record_search(&root, entry) {
                eprintln!("could not record the search: {error:#}");
            }
        });
        cx.notify();
    }

    /// Fill the query from a history row and search it with the row's flags and scope.
    pub(crate) fn apply_history(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(entry) = self.history.entries.get(index).cloned() else {
            return;
        };
        self.case_sensitive = entry.case_sensitive;
        self.is_regex = entry.is_regex;
        self.include_hidden = entry.include_hidden;
        self.scope = entry
            .scope
            .as_deref()
            .and_then(|scope| self.scope_path(scope));
        self.set_input_text(&entry.query, cx);
        self.run_search(cx);
    }

    /// Remove one row (its ×) from the list and the DB.
    pub(crate) fn forget_history(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(entry) = self.history.remove(index) else {
            return;
        };
        self.spawn_history_write(cx, move |storage, root| {
            if let Err(error) = storage.forget_search(&root, &entry) {
                eprintln!("could not forget the search: {error:#}");
            }
        });
        cx.notify();
    }

    /// Drop the whole list (the header's Clear) from the panel and the DB.
    pub(crate) fn clear_history(&mut self, cx: &mut Context<Self>) {
        self.history.clear();
        self.spawn_history_write(cx, move |storage, root| {
            if let Err(error) = storage.clear_search_history(&root) {
                eprintln!("could not clear the search history: {error:#}");
            }
        });
        cx.notify();
    }

    /// The recent-searches list shown while the query is empty: a header with Clear,
    /// then one row per remembered search (query, case / regex badges, scope, remove).
    pub(crate) fn render_history(&mut self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let theme = self.theme.clone();
        let accent = self.accent;
        let selected = self.history.selected;
        let rows: Vec<gpui::AnyElement> = self
            .history
            .entries
            .iter()
            .enumerate()
            .map(|(index, entry)| {
                let is_selected = index == selected;
                let query = entry.query.clone();
                let mut row = div()
                    .id(("search-history-row", index))
                    .role(Role::ListBoxOption)
                    .aria_label(query.clone())
                    .aria_selected(is_selected)
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .h(ui::row_height(cx, 22.))
                    .mx_1()
                    .px_2()
                    .rounded(px(4.))
                    .cursor_pointer()
                    .when(is_selected, |element| element.bg(accent.alpha(0.16)))
                    .hover(|style| style.bg(theme.bg3))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, _window, cx| this.apply_history(index, cx)),
                    )
                    .child(
                        svg()
                            .path("icons/search.svg")
                            .size(px(12.))
                            .flex_none()
                            .text_color(theme.fg2),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .text_ellipsis()
                            .whitespace_nowrap()
                            .text_size(px(12.))
                            .text_color(theme.fg1)
                            .child(query),
                    );
                for (flag, label) in [(entry.case_sensitive, "Aa"), (entry.is_regex, ".*")] {
                    if flag {
                        row = row.child(
                            div()
                                .flex_none()
                                .px(px(4.))
                                .rounded(px(3.))
                                .bg(theme.bg3)
                                .text_size(px(9.5))
                                .text_color(theme.fg2)
                                .child(label),
                        );
                    }
                }
                if let Some(scope) = &entry.scope {
                    row = row.child(
                        div()
                            .flex_none()
                            .text_size(px(10.5))
                            .text_color(theme.fg2)
                            .child(format!("{scope}/")),
                    );
                }
                row.child(
                    div()
                        .id(("search-history-remove", index))
                        .flex_none()
                        .px(px(5.))
                        .rounded(px(4.))
                        .text_color(theme.fg2)
                        .hover(|style| style.text_color(theme.fg0).bg(theme.bg2))
                        .tooltip(Tooltip::text(
                            i18n::t!("searchpanel.history_remove"),
                            theme.clone(),
                        ))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, _, _window, cx| {
                                cx.stop_propagation();
                                this.forget_history(index, cx);
                            }),
                        )
                        .child("×"),
                )
                .into_any_element()
            })
            .collect();
        div()
            .id("search-history")
            .flex()
            .flex_col()
            .size_full()
            .py(px(4.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .px_3()
                    .pb(px(4.))
                    .child(
                        div()
                            .text_size(px(10.5))
                            .text_color(theme.fg2)
                            .child(i18n::t!("searchpanel.history_title")),
                    )
                    .child(
                        div()
                            .id("search-history-clear")
                            .px(px(4.))
                            .rounded(px(4.))
                            .text_size(px(10.5))
                            .text_color(theme.fg2)
                            .cursor_pointer()
                            .hover(|style| style.text_color(theme.fg0).bg(theme.bg3))
                            .tooltip(Tooltip::text(
                                i18n::t!("searchpanel.history_clear"),
                                theme.clone(),
                            ))
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, _, _window, cx| {
                                    cx.stop_propagation();
                                    this.clear_history(cx);
                                }),
                            )
                            .child(i18n::t!("searchpanel.history_clear")),
                    ),
            )
            .children(rows)
            .into_any_element()
    }
    /// Step the history selection (↑ / ↓ while the list is shown).
    pub(crate) fn step_history(&mut self, delta: isize, cx: &mut Context<Self>) {
        self.history.step(delta);
        cx.notify();
    }

    /// Jump the history selection to an edge (Home / End).
    pub(crate) fn history_edge(&mut self, last: bool, cx: &mut Context<Self>) {
        if self.history.entries.is_empty() {
            return;
        }
        self.history.selected = if last {
            self.history.entries.len() - 1
        } else {
            0
        };
        cx.notify();
    }
}

/// Wall-clock time in unix milliseconds, stamped on recorded entries (the storage API
/// keeps the list ordered by it).
fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis() as i64)
        .unwrap_or(0)
}

/// Dev probe ([`MYCODER_SEARCH_HISTORY`]): seed a few recent searches so the empty-query
/// view can be screenshotted without a DB. Debug builds only, like every probe.
#[cfg(debug_assertions)]
impl SearchPanel {
    pub fn seed_history_probe(&mut self, cx: &mut Context<Self>) {
        let now = now_ms();
        let samples = [
            ("fn main", false, false),
            ("TODO", false, true),
            ("impl Host for", true, false),
            ("mycoder-search://panel", false, false),
        ];
        for (index, (query, is_regex, case_sensitive)) in samples.into_iter().enumerate() {
            self.history.record(SearchHistoryEntry {
                query: query.to_string(),
                is_regex,
                case_sensitive,
                include_hidden: false,
                scope: None,
                last_used: now - index as i64,
            });
        }
        self.history.loaded = true;
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(query: &str, last_used: i64) -> SearchHistoryEntry {
        SearchHistoryEntry {
            query: query.to_string(),
            is_regex: false,
            case_sensitive: false,
            include_hidden: false,
            scope: None,
            last_used,
        }
    }

    #[test]
    fn recording_the_same_search_moves_it_to_the_front() {
        let mut history = History::default();
        history.record(entry("fn", 1));
        history.record(entry("todo", 2));
        history.record(entry("fn", 3));
        assert_eq!(
            history.entries,
            vec![entry("fn", 3), entry("todo", 2)],
            "one row per identity, newest first"
        );
    }

    #[test]
    fn recording_more_than_the_limit_drops_the_oldest() {
        let mut history = History::default();
        for index in 0..SEARCH_HISTORY_LIMIT + 3 {
            history.record(entry(&format!("query {index}"), index as i64));
        }
        assert_eq!(history.entries.len(), SEARCH_HISTORY_LIMIT);
        assert_eq!(
            history.entries[0].query,
            format!("query {}", SEARCH_HISTORY_LIMIT + 2)
        );
        assert!(!history.entries.iter().any(|entry| entry.query == "query 0"));
    }

    #[test]
    fn removing_a_row_keeps_the_selection_valid() {
        let mut history = History::default();
        history.record(entry("a", 1));
        history.record(entry("b", 2));
        history.selected = 1;
        assert_eq!(
            history.remove(1).map(|entry| entry.query),
            Some("a".to_string()),
            "recording puts the newest entry first: index 1 is the older one"
        );
        assert_eq!(history.selected, 0, "clamped onto the remaining row");
        assert_eq!(history.remove(5), None, "an out-of-range row is ignored");
    }

    #[test]
    fn stepping_clamps_instead_of_wrapping() {
        let mut history = History::default();
        history.record(entry("a", 1));
        history.record(entry("b", 2));
        history.step(-1);
        assert_eq!(history.selected, 0, "stays at the top");
        history.step(5);
        assert_eq!(history.selected, 1, "stays at the bottom");
        assert_eq!(history.entries[history.selected].query, "a");
        history.clear();
        assert!(history.entries.get(history.selected).is_none());
    }
}
