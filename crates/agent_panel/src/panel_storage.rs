//! Background restoration and the serialized write queue for the Agent panel's local DB.
//!
//! Reads are batched on the background executor before they touch panel state, and writes go
//! through one queue, so no storage call blocks the UI thread.

use super::*;
use crate::thread::StoredThreadRow;

/// Everything the panel restores from the DB, read in one background batch.
struct RestoredRows {
    threads: Vec<StoredThreadRow>,
    turns: Vec<(String, Vec<(String, String)>)>,
    sessions: Vec<(String, String)>,
    custom_names: Vec<String>,
    muted: Vec<String>,
    unseen: Vec<(String, bool)>,
}

/// Blocking DB reads for [`AgentPanel::set_storage_inner`]; run this on the background executor.
fn load_storage_restore(
    storage: &storage::Storage,
    scope: Option<&str>,
    legacy_project: Option<&str>,
) -> RestoredRows {
    let restored = storage
        .load_threads()
        .unwrap_or_default()
        .into_iter()
        .filter(|row| {
            scope.is_none_or(|scope| {
                row.3 == scope || legacy_project.is_some_and(|legacy| row.3 == legacy)
            })
        })
        .collect::<Vec<_>>();
    // Clean up remnants of demo threads that older versions seeded into new projects (2026-08-17).
    // Only threads with the exact seed name and zero conversations are targeted; threads ever sent to or renamed are kept.
    let (seed_leftovers, threads): (Vec<_>, Vec<_>) = restored.into_iter().partition(|row| {
        matches!(
            row.1.as_str(),
            "rope design" | "tab color coding" | "gpui startup"
        ) && storage
            .load_recent_turns(&row.0, 1)
            .is_ok_and(|turns| turns.is_empty())
    });
    for row in &seed_leftovers {
        if let Err(error) = storage.delete_thread(&row.0) {
            eprintln!("Failed to clean up demo threads (will retry next startup): {error:#}");
        }
    }
    let turns = threads
        .iter()
        .map(|row| {
            (
                row.0.clone(),
                storage
                    .load_recent_turns(&row.0, RESTORED_TURNS)
                    .unwrap_or_default(),
            )
        })
        .collect();
    RestoredRows {
        threads,
        turns,
        sessions: storage.load_thread_sessions().unwrap_or_default(),
        custom_names: storage.load_custom_named_threads().unwrap_or_default(),
        muted: muted_thread_ids(storage),
        unseen: unseen_thread_marks(storage),
    }
}

impl AgentPanel {
    pub(crate) fn set_storage_inner(
        &mut self,
        storage: storage::Storage,
        scope: Option<String>,
        legacy_project: Option<&str>,
        cx: &mut Context<Self>,
    ) {
        if storage::is_ui_thread() {
            self.ensure_persist_queue(&storage, cx);
            // Reading the DB is blocking: hand it to the background executor and apply the rows on the UI.
            let storage_for_load = storage.clone();
            let scope_for_load = scope.clone();
            let legacy_for_load = legacy_project.map(str::to_string);
            cx.spawn(async move |panel, cx| {
                let restored = cx
                    .background_executor()
                    .spawn(async move {
                        load_storage_restore(
                            &storage_for_load,
                            scope_for_load.as_deref(),
                            legacy_for_load.as_deref(),
                        )
                    })
                    .await;
                let _ = panel.update(cx, |panel, cx| {
                    panel.apply_storage_restore(storage, scope, restored, cx)
                });
            })
            .detach();
            return;
        }
        // Non-UI callers (tests, CLI): blocking is fine here.
        let restored = load_storage_restore(&storage, scope.as_deref(), legacy_project);
        self.apply_storage_restore(storage, scope, restored, cx);
    }

    /// Install rows read by [`load_storage_restore`], build the threads, and start prewarm.
    fn apply_storage_restore(
        &mut self,
        storage: storage::Storage,
        scope: Option<String>,
        restored: RestoredRows,
        cx: &mut Context<Self>,
    ) {
        let RestoredRows {
            threads: restored,
            turns,
            sessions,
            custom_names,
            muted,
            unseen,
        } = restored;
        let turns: std::collections::HashMap<_, _> = turns.into_iter().collect();
        if !restored.is_empty() {
            let mut threads = Vec::new();
            for (
                id,
                name,
                color_index,
                _project,
                _branch,
                agent,
                // The source of truth for selection is sticky. This is used for **display and initial-launch preference** when sticky is empty.
                last_used_model,
                tokens_used,
                tokens_limit,
                created_at_ms,
                last_input_at_ms,
            ) in restored
            {
                let mut thread = Thread::empty(name, color_index as usize);
                thread.id = id.clone();
                thread.created_at_ms = created_at_ms;
                thread.last_input_at_ms = last_input_at_ms;
                // Old DB rows (agent=NULL) cannot know the agent at save time, so use the current explicit default.
                // New rows restore the thread's own agent and do not silently revert to Claude Code.
                // Added agents (H1) are looked up in the current settings list (matched by id even if renamed).
                let recorded_agent = agent
                    .and_then(|agent| settings::agent_by_label(cx, &agent))
                    .map(|agent| SharedString::from(agent.label().to_string()));
                thread.agent = recorded_agent
                    .clone()
                    .unwrap_or_else(|| default_agent_name(cx));
                // Restored threads also open with **that agent's sticky**. The DB's `threads.model` is
                // a record of "what that thread used", not the source of truth for what to select next
                // (Zed also applies default config on resume). Taking the DB value here would let
                // stale vocabulary in old rows override sticky, falling back to the agent default every time.
                apply_agent_sticky(&mut thread, cx);
                // However, if sticky is **empty** (the pill was never used), use the model that row last used.
                // The session does not start until the first send, so no advertisement has arrived; if we left it
                // empty here, the pill would show "—" until then (a real 0.1.14 issue). Since we do not overwrite sticky,
                // the "stale vocabulary overrides sticky" problem does not occur; a spelling absent from the advertisement
                // is reset to the advertised current by `AgentEvent::Configs`. Old rows without a recorded agent
                // are excluded because they might introduce another vendor's spelling.
                if thread.model.is_empty() && recorded_agent.is_some() {
                    if let Some(model) = last_used_model.filter(|model| !model.is_empty()) {
                        thread.model = model.into();
                    }
                }
                thread.tokens_used = tokens_used.max(0) as u32;
                thread.tokens_shown = thread.tokens_used as f32;
                if tokens_limit > 0 {
                    thread.tokens_max = tokens_limit as u32;
                }
                thread.entries = turns
                    .get(&id)
                    .cloned()
                    .unwrap_or_default()
                    .into_iter()
                    .map(entry_from_turn)
                    .collect();
                thread.persisted_entries = thread.entries.len();
                threads.push(thread);
            }
            // Previous agent-side session id. Key for continuing the conversation on relaunch; none means a new one.
            // The human-given name mark (do not overwrite with the agent's conversation title, O2), muted and
            // unseen marks all came from the same background read.
            for thread in &mut threads {
                if let Some((_, session_id)) = sessions.iter().find(|(id, _)| *id == thread.id) {
                    thread.acp_session_id = Some(session_id.clone());
                }
                thread.name_is_custom = custom_names.contains(&thread.id);
                thread.muted = muted.contains(&thread.id);
                restore_unseen_mark(thread, &unseen);
            }
            self.threads = threads;
            self.active = 0;
        } else {
            // First launch: register only metadata for the current (seed) thread (do not write mock conversation bodies).
            let project = scope.clone().unwrap_or_default();
            let rows: Vec<_> = self
                .threads
                .iter()
                .enumerate()
                .map(|(index, thread)| {
                    (
                        thread.id.clone(),
                        thread.name.to_string(),
                        index as i64,
                        project.clone(),
                        thread.agent.to_string(),
                        thread.model.to_string(),
                        thread.tokens_used as i64,
                        thread.tokens_max as i64,
                    )
                })
                .collect();
            for thread in &mut self.threads {
                thread.persisted_entries = thread.entries.len();
            }
            let storage_for_write = storage.clone();
            cx.background_executor()
                .spawn(async move {
                    for (id, name, index, project, agent, model, used, max) in rows {
                        let _ = storage_for_write.upsert_thread(
                            &id,
                            &name,
                            index,
                            &project,
                            None,
                            Some(&agent),
                            Some(&model),
                            used,
                            max,
                        );
                    }
                })
                .detach();
        }
        self.storage = Some(storage);
        self.storage_scope = scope;
        if std::env::var_os("MYCODER_SCROLL_TOP").is_none() {
            self.reset_transcript_list(true); // show the tail (latest) right after restore too
        }
        // Model/mode lists are needed right at startup, so connect first here (fixes 0.1.14's "pill stuck at —").
        self.schedule_prewarm(cx);
        cx.notify();
    }
    pub(crate) fn ensure_persist_queue(
        &mut self,
        storage: &storage::Storage,
        cx: &mut Context<Self>,
    ) {
        if self.persist_queue.is_some() {
            return;
        }
        let (queue, mut outcomes) =
            persist::PersistQueue::start(storage.clone(), cx.background_executor());
        cx.spawn(async move |panel, cx| {
            use futures::StreamExt as _;
            while let Some(outcome) = outcomes.next().await {
                let _ = panel.update(cx, |panel, _cx| panel.apply_persist_outcome(outcome));
            }
        })
        .detach();
        self.persist_queue = Some(queue);
    }

    /// A background write finished: remember the DB row of a still-running `!` entry.
    fn apply_persist_outcome(&mut self, outcome: persist::PersistOutcome) {
        match outcome {
            persist::PersistOutcome::TurnSaved {
                thread_id,
                entry_index,
                shell_run_id,
                turn_id,
            } => {
                let Some(run_id) = shell_run_id else {
                    return;
                };
                let Some(thread) = self
                    .threads
                    .iter_mut()
                    .find(|thread| thread.id == thread_id)
                else {
                    return;
                };
                if let Some(Entry::Shell(run)) = thread.entries.get_mut(entry_index) {
                    if run.id == run_id {
                        run.note_stored(turn_id);
                    }
                }
            }
            persist::PersistOutcome::TurnFailed { thread_id, error } => {
                eprintln!("Failed to persist a turn of {thread_id}: {error}");
            }
        }
    }
}
