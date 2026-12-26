//! The search lifecycle: debounce, one in-flight search, cancellation, and the streaming
//! application of engine batches. Split out of `lib.rs`, which holds the panel state and
//! the render; this module owns everything that happens between keystroke and result.

use crate::{SearchPanel, SearchPanelEvent, SEARCH_DEBOUNCE};
use futures::StreamExt;
use gpui::{Context, SharedString};
use search::{search_project, FileMatch, SearchUpdate};
use std::sync::atomic::Ordering;

impl SearchPanel {
    /// Re-run the search shortly after the last text change. A new search (including one
    /// triggered by Enter) invalidates any timer still pending.
    pub(crate) fn schedule_search(&mut self, cx: &mut Context<Self>) {
        self.search_timer_gen = self.search_timer_gen.wrapping_add(1);
        let generation = self.search_timer_gen;
        cx.spawn(async move |panel, cx| {
            cx.background_executor().timer(SEARCH_DEBOUNCE).await;
            let _ = panel.update(cx, |panel, cx| {
                if panel.search_timer_gen == generation {
                    panel.run_search(cx);
                }
            });
            // A foreground task can run after the platform render loop has parked.
            cx.refresh();
        })
        .detach();
        cx.notify();
    }

    pub(crate) fn run_search(&mut self, cx: &mut Context<Self>) {
        // Any live search leaves static mode (References / Diagnostics): the field is
        // editable again from here on.
        if self.static_mode {
            self.static_mode = false;
            self.input.update(cx, |input, _| input.set_read_only(false));
        }
        self.invalidate_replace_preview();
        // A search that starts now makes any queued text-change timer obsolete, and stops
        // the previous search as soon as it reaches its next file.
        self.search_timer_gen = self.search_timer_gen.wrapping_add(1);
        if let Some(cancel) = self.cancel.take() {
            cancel.store(true, Ordering::Relaxed);
        }
        let query_text = self.query.clone();
        let is_regex = self.is_regex;
        let case_sensitive = self.case_sensitive;
        let include_hidden = self.include_hidden;
        if query_text.trim().is_empty() {
            self.results.clear();
            self.results_query = Some(query_text);
            self.summary = None;
            self.error = None;
            self.selected = 0;
            self.running = false;
            self.active_search = None;
            cx.notify();
            return;
        }
        // Validate instantly so a broken regex shows its error while the user is still
        // typing it; the engine would only surface it after the listing.
        if let Err(error) = search::SearchQuery::new(&query_text, is_regex, case_sensitive) {
            self.results.clear();
            self.results_query = Some(query_text);
            self.summary = None;
            self.error = Some(SharedString::from(format!("{error}")));
            self.selected = 0;
            self.running = false;
            self.active_search = None;
            cx.notify();
            return;
        }
        let search_id = self.next_search_id;
        self.next_search_id = self.next_search_id.wrapping_add(1).max(1);
        self.running = true;
        self.active_search = Some(search_id);
        self.error = None;
        cx.notify();
        let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        self.cancel = Some(cancel.clone());
        let host = self.host.clone();
        let root = self.scope.clone().unwrap_or_else(|| self.root.clone());
        let spec =
            search::ProjectSearchSpec::new(query_text, is_regex, case_sensitive, include_hidden);
        let (tx, mut rx) = futures::channel::mpsc::unbounded::<SearchUpdate>();
        let failed_tx = tx.clone();
        cx.spawn(async move |panel, cx| {
            // The engine blocks a background thread and streams batches through the
            // channel; this foreground task only forwards them into the entity and wakes
            // the renderer after each one.
            let producer = cx.background_executor().spawn(async move {
                let outcome = search_project(host, root, spec, cancel, move |update| {
                    tx.unbounded_send(update).is_ok()
                });
                if let Err(error) = outcome {
                    let _ = failed_tx.unbounded_send(SearchUpdate::Failed(format!("{error:#}")));
                }
            });
            while let Some(update) = rx.next().await {
                let last = !matches!(update, SearchUpdate::Batch(_));
                let ok = panel
                    .update(cx, |panel, cx| panel.apply_update(update, cx))
                    .is_ok();
                if last || !ok {
                    break;
                }
            }
            // Once this task ends, `rx` drops and the engine's next emit fails, stopping the
            // search; await the producer so no background job leaks past the task.
            producer.await;
            // The updates arrive on a foreground task; wake a render loop that may have parked.
            cx.refresh();
        })
        .detach();
    }

    /// Applies one streamed update. Stale updates (an older search's late batches) are
    /// dropped; a dead panel ends the drain loop in the caller.
    fn apply_update(&mut self, update: SearchUpdate, cx: &mut Context<Self>) {
        match update {
            SearchUpdate::Batch(batch) => self.apply_batch(batch, cx),
            SearchUpdate::Done(summary) => self.apply_done(summary, cx),
            SearchUpdate::Failed(error) => {
                self.results.clear();
                self.error = Some(error.into());
                self.summary = None;
                self.running = false;
                self.active_search = None;
                self.cancel = None;
                cx.notify();
                cx.emit(SearchPanelEvent::ResultsChanged);
            }
        }
    }

    fn apply_batch(&mut self, batch: Vec<FileMatch>, cx: &mut Context<Self>) {
        let Some(search_id) = self.active_search else {
            return;
        };
        if self.results_search_id != search_id {
            // First batch of this query replaces whatever an older search left behind.
            self.results = batch;
            self.results_search_id = search_id;
            self.selected = 0;
        } else {
            self.results.extend(batch);
        }
        self.results_query = Some(self.query.clone());
        self.rebuild_rows(cx);
        cx.emit(SearchPanelEvent::ResultsChanged);
    }

    fn apply_done(&mut self, summary: search::SearchSummary, cx: &mut Context<Self>) {
        let Some(search_id) = self.active_search else {
            return;
        };
        if self.results_search_id != search_id {
            // A search without hits produced no batches: the old rows must go.
            self.results.clear();
            self.results_search_id = search_id;
            self.selected = 0;
        }
        self.results_query = Some(self.query.clone());
        self.summary = Some(summary);
        self.running = false;
        self.active_search = None;
        self.cancel = None;
        self.rebuild_rows(cx);
        cx.emit(SearchPanelEvent::ResultsChanged);
    }
}
