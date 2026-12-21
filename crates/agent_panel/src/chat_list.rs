//! Chat list loading (off the UI thread) and the rows opened from it.

use super::*;
use crate::chat::{chat_start_mode, ChatThreadState};

impl AgentPanel {
    /// Reload the chat list rows from the DB, then rebuild the visible list.
    /// On the UI thread the reads happen on the background executor.
    pub(crate) fn refresh_chat_rows(&mut self, cx: &mut Context<Self>) {
        if !self.chat_mode {
            return;
        }
        if storage::is_ui_thread() {
            let Some(storage) = self.storage.clone() else {
                self.rebuild_chat_rows(cx);
                return;
            };
            let query = self.chat_search.trim().to_string();
            let generation = self.chat_load_gen.wrapping_add(1);
            self.chat_load_gen = generation;
            cx.spawn(async move |panel, cx| {
                let (records, stored, hits) = cx
                    .background_executor()
                    .spawn(async move {
                        let records = storage.load_thread_chats().unwrap_or_default();
                        let stored = storage.load_threads().unwrap_or_default();
                        let hits = if query.is_empty() {
                            Vec::new()
                        } else {
                            storage
                                .search_turns(chat_core::STORAGE_SCOPE, &query, 200)
                                .unwrap_or_default()
                        };
                        (records, stored, hits)
                    })
                    .await;
                let _ = panel.update(cx, |panel, cx| {
                    if panel.chat_load_gen != generation {
                        return;
                    }
                    panel.chat_thread_records = records;
                    panel.chat_stored_threads = stored;
                    panel.chat_search_hits = hits;
                    panel.rebuild_chat_rows(cx);
                });
            })
            .detach();
            return;
        }
        // Non-UI callers (tests): blocking is fine here.
        if let Some(storage) = self.storage.as_ref() {
            self.chat_thread_records = storage.load_thread_chats().unwrap_or_default();
            self.chat_stored_threads = storage.load_threads().unwrap_or_default();
            self.chat_search_hits = if self.chat_search.trim().is_empty() {
                Vec::new()
            } else {
                storage
                    .search_turns(chat_core::STORAGE_SCOPE, self.chat_search.trim(), 200)
                    .unwrap_or_default()
            };
        }
        self.rebuild_chat_rows(cx);
    }

    /// Rebuild the visible chat list from the rows already in memory.
    fn rebuild_chat_rows(&mut self, cx: &mut Context<Self>) {
        let mut rows: Vec<ChatRow> = Vec::new();
        {
            let records = &self.chat_thread_records;
            for (index, thread) in self.threads.iter().enumerate() {
                let chat = thread.chat.clone().unwrap_or_default();
                rows.push(ChatRow {
                    id: thread.id.clone(),
                    name: thread.name.clone(),
                    color: thread.color,
                    // Only **chats with a running agent** have state. An open chat that has not sent anything or was stopped has
                    // just an outline ● (the list's "n running" counts these too).
                    activity: (thread.command_tx.is_some() || thread.running)
                        .then(|| thread.activity()),
                    active: index == self.active,
                    pinned: chat.pinned,
                    sort_at_ms: thread.last_input_at_ms.unwrap_or(thread.created_at_ms),
                    artifacts: chat
                        .dir
                        .as_deref()
                        .map(|dir| chat_core::folder::list_artifacts(dir).len())
                        .unwrap_or(0),
                    snippet: None,
                });
            }
            for (id, name, color_index, project, _, _, _, _, _, created_at, last_input_at) in
                &self.chat_stored_threads
            {
                if project != chat_core::STORAGE_SCOPE || rows.iter().any(|row| row.id == *id) {
                    continue;
                }
                let record = records.iter().find(|record| record.thread_id == *id);
                rows.push(ChatRow {
                    id: id.clone(),
                    name: SharedString::from(name.clone()),
                    color: thread_color((*color_index).max(0) as usize),
                    activity: None,
                    active: false,
                    pinned: record.is_some_and(|record| record.pinned),
                    sort_at_ms: last_input_at.unwrap_or(*created_at),
                    artifacts: record
                        .and_then(|record| record.dir.as_deref())
                        .map(|dir| chat_core::folder::list_artifacts(Path::new(dir)).len())
                        .unwrap_or(0),
                    snippet: None,
                });
            }
        }

        let query = self.chat_search.trim().to_lowercase();
        if !query.is_empty() {
            let hits = &self.chat_search_hits;
            rows.retain_mut(|row| {
                let hit = hits.iter().find(|(thread_id, _)| *thread_id == row.id);
                row.snippet = hit.map(|(_, content)| snippet_around(content, &query));
                row.name.to_lowercase().contains(&query) || hit.is_some()
            });
        }
        rows.sort_by(|left, right| {
            right
                .pinned
                .cmp(&left.pinned)
                .then(right.sort_at_ms.cmp(&left.sort_at_ms))
        });
        self.chat_rows = rows;
        self.chat_artifacts = self.active_chat_artifacts();
        cx.emit(PanelEvent::ChatRowsChanged);
        cx.notify();
    }
    /// Install the rows read by [`load_chat_thread`] into the tab opened for that chat.
    pub(crate) fn apply_loaded_chat(
        &mut self,
        thread_id: &str,
        loaded: LoadedChat,
        cx: &mut Context<Self>,
    ) {
        let Some(thread) = self
            .threads
            .iter_mut()
            .find(|thread| thread.id == thread_id)
        else {
            return;
        };
        apply_thread_details(thread, loaded.details);
        thread.agent = loaded.agent.into();
        apply_agent_sticky(thread, cx);
        thread.permission_mode = chat_start_mode(&thread.agent, cx);
        if let Some(record) = &loaded.record {
            thread.context = record
                .attachments
                .iter()
                .map(|path| SharedString::from(path.clone()))
                .collect();
        }
        thread.chat = Some(ChatThreadState {
            dir: loaded
                .record
                .as_ref()
                .and_then(|record| record.dir.clone())
                .map(PathBuf::from),
            write_grants: loaded
                .record
                .as_ref()
                .map(|record| record.write_grants.iter().map(PathBuf::from).collect())
                .unwrap_or_default(),
            pinned: loaded.record.as_ref().is_some_and(|record| record.pinned),
        });
        self.reset_transcript_list(true);
        self.refresh_chat_rows(cx);
        // The cwd is known only now, so retry the prewarm that `switch_thread` may have skipped.
        self.schedule_prewarm(cx);
        cx.notify();
    }
}

/// DB-backed state of a chat opened from the list, read in one background batch.
pub(crate) struct LoadedChat {
    details: ThreadDetails,
    agent: String,
    record: Option<storage::ThreadChatRecord>,
}

/// Blocking reads for [`AgentPanel::open_chat`]; run on the background executor.
pub(crate) fn load_chat_thread(storage: &storage::Storage, id: &str) -> LoadedChat {
    let details = load_thread_details(storage, id, RESTORED_TURNS);
    let agent = storage
        .load_threads()
        .unwrap_or_default()
        .into_iter()
        .find(|row| row.0 == id)
        .and_then(|row| row.5)
        .unwrap_or_else(|| "Claude Code".into());
    let record = storage
        .load_thread_chats()
        .unwrap_or_default()
        .into_iter()
        .find(|record| record.thread_id == id);
    LoadedChat {
        details,
        agent,
        record,
    }
}
