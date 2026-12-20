//! Thread persistence: thread metadata, ACP session ids, names/mutes/unseen marks, chat extras,
//! turn rows, and thread deletion.

use anyhow::{Context as _, Result};
use redb::{ReadableDatabase as _, ReadableTable as _};
use std::ops::Bound;

use crate::schema::{
    ThreadChatRecord, ThreadChatRow, ThreadRow, TurnRow, META, THREADS, THREAD_CHATS,
    THREAD_CUSTOM_NAMES, THREAD_MUTES, THREAD_PAST_SESSIONS, THREAD_SESSIONS, THREAD_UNSEEN, TURNS,
    TURNS_BY_THREAD,
};
use crate::util::{de, dedupe_preserving_order, json, key2_num, next_id, prefix_upper, unix_ms};
use crate::worker::Storage;

impl Storage {
    // ── Thread persistence (M12-1, append-only with one INSERT per turn) ──

    /// Upsert thread metadata (creation, rename, token total updates).
    #[allow(clippy::too_many_arguments)]
    pub fn upsert_thread(
        &self,
        id: &str,
        name: &str,
        color_index: i64,
        project: &str,
        branch: Option<&str>,
        agent: Option<&str>,
        model: Option<&str>,
        tokens_used: i64,
        tokens_limit: i64,
    ) -> Result<()> {
        let (id, name, project) = (id.to_string(), name.to_string(), project.to_string());
        let branch = branch.map(str::to_string);
        let agent = agent.map(str::to_string);
        let model = model.map(str::to_string);
        let now = unix_ms();
        self.run(move |db| {
            let txn = db.begin_write().context("threads write")?;
            {
                let mut table = txn.open_table(THREADS).context("threads table")?;
                // ON CONFLICT keeps created_at and archived (the SQL upsert did not touch them).
                let mut row = ThreadRow {
                    name,
                    color_index,
                    project,
                    branch,
                    agent,
                    model,
                    tokens_used,
                    tokens_limit,
                    archived: false,
                    created_at: now,
                    updated_at: now,
                };
                if let Some(existing) = table.get(id.as_str()).context("failed to read threads")? {
                    let existing: ThreadRow = de(existing.value())?;
                    row.archived = existing.archived;
                    row.created_at = existing.created_at;
                }
                table
                    .insert(id.as_str(), json(&row).as_str())
                    .context("failed to upsert threads")?;
            }
            txn.commit().context("threads commit")
        })
    }

    /// Append one turn row (call after streaming completes). Returns the id of the appended row
    /// (used for rows rewritten later, e.g. a shell result saved while still running).
    pub fn insert_turn(&self, thread_id: &str, role: &str, content: &str) -> Result<i64> {
        let (thread_id, role, content) =
            (thread_id.to_string(), role.to_string(), content.to_string());
        let now = unix_ms();
        self.run(move |db| {
            let txn = db.begin_write().context("turns write")?;
            let id = {
                let mut turns = txn.open_table(TURNS).context("turns table")?;
                let mut meta = txn.open_table(META).context("meta table")?;
                let id = next_id(&mut meta, "next_turn_id")?;
                turns
                    .insert(
                        id,
                        json(&TurnRow {
                            thread_id: thread_id.clone(),
                            role,
                            content,
                            created_at: now,
                        })
                        .as_str(),
                    )
                    .context("failed to append turns")?;
                let mut index = txn
                    .open_table(TURNS_BY_THREAD)
                    .context("turns_by_thread table")?;
                index
                    .insert(key2_num(&thread_id, id).as_slice(), ())
                    .context("failed to index turns")?;
                id
            };
            txn.commit().context("turns commit")?;
            Ok(id as i64)
        })
    }

    /// Rewrite the content of an appended turn (`turn_id` is the id returned by [`Self::insert_turn`]).
    /// Used to replace a shell result saved mid-run (`!`, #37) with its final form when it finishes.
    pub fn update_turn(&self, turn_id: i64, content: &str) -> Result<()> {
        let content = content.to_string();
        let turn_id = turn_id.max(0) as u64;
        self.run(move |db| {
            let txn = db.begin_write().context("turns write")?;
            {
                let mut turns = txn.open_table(TURNS).context("turns table")?;
                let mut row: TurnRow = {
                    let Some(existing) = turns.get(turn_id).context("failed to read turns")? else {
                        return Ok(());
                    };
                    de(existing.value())?
                };
                row.content = content;
                turns
                    .insert(turn_id, json(&row).as_str())
                    .context("failed to rewrite turns")?;
            }
            txn.commit().context("turns commit")
        })
    }

    /// Record the last ACP session id used by a thread (right after `session/new` / `session/load`).
    /// When restarting the agent for this thread next time (after an SSH disconnect or a restart), if the agent advertises
    /// `loadSession`, resume the conversation with this id (2026-09-08).
    ///
    /// If it differs from the previous id, keep the old one as a past conversation of this thread (O15, [`Self::load_known_sessions`]).
    pub fn set_thread_session(&self, thread_id: &str, acp_session: &str) -> Result<()> {
        let (thread_id, acp_session) = (thread_id.to_string(), acp_session.to_string());
        self.run(move |db| {
            let txn = db.begin_write().context("thread_sessions write")?;
            {
                let mut current = txn
                    .open_table(THREAD_SESSIONS)
                    .context("thread_sessions table")?;
                let mut past = txn
                    .open_table(THREAD_PAST_SESSIONS)
                    .context("thread_past_sessions table")?;
                // Archive a differing previous id (INSERT OR IGNORE kept the first archive per session id).
                let previous = current
                    .get(thread_id.as_str())
                    .context("failed to read thread_sessions")?
                    .map(|old| old.value().to_string());
                if let Some(old) = previous {
                    if old != acp_session && past.get(old.as_str())?.is_none() {
                        past.insert(old.as_str(), thread_id.as_str())?;
                    }
                }
                current
                    .insert(thread_id.as_str(), acp_session.as_str())
                    .context("failed to upsert thread_sessions")?;
            }
            txn.commit().context("thread_sessions commit")
        })
    }

    /// Forget a thread ACP session id (O15 "continue in a new session", Captain conversation rotation,
    /// FLEET §5.6). The next time this thread agent starts, it begins with `session/new` instead of
    /// loading the previous conversation with `session/load`.
    /// The forgotten id is kept as a past conversation of this thread (its text lives in the transcript, so the history view
    /// does not show it again in the agent list).
    pub fn clear_thread_session(&self, thread_id: &str) -> Result<()> {
        let thread_id = thread_id.to_string();
        self.run(move |db| {
            let txn = db.begin_write().context("thread_sessions write")?;
            {
                let mut current = txn
                    .open_table(THREAD_SESSIONS)
                    .context("thread_sessions table")?;
                let mut past = txn
                    .open_table(THREAD_PAST_SESSIONS)
                    .context("thread_past_sessions table")?;
                let previous = current
                    .remove(thread_id.as_str())
                    .context("failed to delete thread_sessions")?
                    .map(|old| old.value().to_string());
                if let Some(old) = previous {
                    if past.get(old.as_str())?.is_none() {
                        past.insert(old.as_str(), thread_id.as_str())?;
                    }
                }
            }
            txn.commit().context("thread_sessions commit")
        })
    }

    /// All ACP session ids held by mycoder threads (O15): both current conversations and earlier ones that
    /// continued in a new session or were replaced because they could not be resumed. Only ids with a thread row are included (an id without a row
    /// has no conversation left, e.g. the thread was opened and immediately closed). Used in the history view to exclude from agent past
    /// conversations those already present in mycoder.
    pub fn load_known_sessions(&self) -> Result<Vec<String>> {
        self.run(move |db| {
            let txn = db.begin_read().context("thread_sessions read")?;
            let current = txn
                .open_table(THREAD_SESSIONS)
                .context("thread_sessions table")?;
            let past = txn
                .open_table(THREAD_PAST_SESSIONS)
                .context("thread_past_sessions table")?;
            let threads = txn.open_table(THREADS).context("threads table")?;
            // JOIN threads: only ids whose thread row still exists.
            let known = |session: String, thread_id: String| -> Result<Option<String>> {
                if threads.get(thread_id.as_str())?.is_some() {
                    Ok(Some(session))
                } else {
                    Ok(None)
                }
            };
            let mut result = Vec::new();
            for row in current.iter().context("failed to read thread_sessions")? {
                let (thread_id, session) = row.context("failed to get thread_sessions row")?;
                if let Some(session) =
                    known(session.value().to_string(), thread_id.value().to_string())?
                {
                    result.push(session);
                }
            }
            for row in past.iter().context("failed to read thread_past_sessions")? {
                let (session, thread_id) = row.context("failed to get thread_past_sessions row")?;
                if let Some(session) =
                    known(session.value().to_string(), thread_id.value().to_string())?
                {
                    result.push(session);
                }
            }
            Ok(result)
        })
    }

    /// ACP session ids for all threads (thread_id → acp_session), read in bulk during startup restoration.
    pub fn load_thread_sessions(&self) -> Result<Vec<(String, String)>> {
        self.run(move |db| {
            let txn = db.begin_read().context("thread_sessions read")?;
            let current = txn
                .open_table(THREAD_SESSIONS)
                .context("thread_sessions table")?;
            let mut result = Vec::new();
            for row in current.iter().context("failed to read thread_sessions")? {
                let (thread_id, session) = row.context("failed to get thread_sessions row")?;
                result.push((thread_id.value().to_string(), session.value().to_string()));
            }
            Ok(result)
        })
    }

    /// Mark whether a thread name was set **by a human** (O2). `custom = false` clears the mark.
    /// Conversation titles sent by the agent (ACP `SessionInfoUpdate.title`) must not overwrite the name of a marked thread.
    /// The mark survives restarts (otherwise a resumed conversation title would change the tab name back).
    pub fn set_thread_name_custom(&self, thread_id: &str, custom: bool) -> Result<()> {
        let thread_id = thread_id.to_string();
        let now = unix_ms();
        self.run(move |db| {
            let txn = db.begin_write().context("thread_custom_names write")?;
            {
                let mut table = txn
                    .open_table(THREAD_CUSTOM_NAMES)
                    .context("thread_custom_names table")?;
                if custom {
                    table
                        .insert(thread_id.as_str(), now.max(0) as u64)
                        .context("failed to upsert thread_custom_names")?;
                } else {
                    table
                        .remove(thread_id.as_str())
                        .context("failed to delete thread_custom_names")?;
                }
            }
            txn.commit().context("thread_custom_names commit")
        })
    }

    /// Ids of threads named by a human (read in bulk during startup restoration).
    pub fn load_custom_named_threads(&self) -> Result<Vec<String>> {
        self.run(move |db| {
            let txn = db.begin_read().context("thread_custom_names read")?;
            let table = txn
                .open_table(THREAD_CUSTOM_NAMES)
                .context("thread_custom_names table")?;
            let mut result = Vec::new();
            for row in table.iter().context("failed to read thread_custom_names")? {
                let (thread_id, _) = row.context("failed to get thread_custom_names row")?;
                result.push(thread_id.value().to_string());
            }
            Ok(result)
        })
    }

    /// Record a thread mute (no toasts, notification sounds, or OS notifications). Only muted threads
    /// have a row (unmuting deletes the row), so the default "ringing" state is the absence of a row.
    pub fn set_thread_muted(&self, thread_id: &str, muted: bool) -> Result<()> {
        let thread_id = thread_id.to_string();
        let now = unix_ms();
        self.run(move |db| {
            let txn = db.begin_write().context("thread_mutes write")?;
            {
                let mut table = txn.open_table(THREAD_MUTES).context("thread_mutes table")?;
                if muted {
                    table
                        .insert(thread_id.as_str(), now.max(0) as u64)
                        .context("failed to record thread_mutes")?;
                } else {
                    table
                        .remove(thread_id.as_str())
                        .context("failed to clear thread_mutes")?;
                }
            }
            txn.commit().context("thread_mutes commit")
        })
    }

    /// Ids of muted threads (read in bulk during startup restoration).
    pub fn load_muted_threads(&self) -> Result<Vec<String>> {
        self.run(move |db| {
            let txn = db.begin_read().context("thread_mutes read")?;
            let table = txn.open_table(THREAD_MUTES).context("thread_mutes table")?;
            let mut result = Vec::new();
            for row in table.iter().context("failed to read thread_mutes")? {
                let (thread_id, _) = row.context("failed to get thread_mutes row")?;
                result.push(thread_id.value().to_string());
            }
            Ok(result)
        })
    }

    /// Mark a thread as unseen (a turn finished but has not been viewed). `None` clears the mark.
    /// `Some(true)` marks a turn ended by interruption or failure (shown differently). Persisted across restarts.
    pub fn set_thread_unseen(&self, thread_id: &str, interrupted: Option<bool>) -> Result<()> {
        let thread_id = thread_id.to_string();
        self.run(move |db| {
            let txn = db.begin_write().context("thread_unseen write")?;
            {
                let mut table = txn
                    .open_table(THREAD_UNSEEN)
                    .context("thread_unseen table")?;
                match interrupted {
                    Some(interrupted) => {
                        table
                            .insert(thread_id.as_str(), u64::from(interrupted))
                            .context("failed to record thread_unseen")?;
                    }
                    None => {
                        table
                            .remove(thread_id.as_str())
                            .context("failed to clear thread_unseen")?;
                    }
                }
            }
            txn.commit().context("thread_unseen commit")
        })
    }

    /// Unseen thread ids and whether they ended by interruption or failure (read in bulk at startup).
    pub fn load_unseen_threads(&self) -> Result<Vec<(String, bool)>> {
        self.run(move |db| {
            let txn = db.begin_read().context("thread_unseen read")?;
            let table = txn
                .open_table(THREAD_UNSEEN)
                .context("thread_unseen table")?;
            let mut result = Vec::new();
            for row in table.iter().context("failed to read thread_unseen")? {
                let (thread_id, interrupted) = row.context("failed to get thread_unseen row")?;
                result.push((thread_id.value().to_string(), interrupted.value() != 0));
            }
            Ok(result)
        })
    }

    /// Write extra information for one Chat-mode thread (`docs/CHAT.md` §2.3 / §3.2).
    ///
    /// A folder location is **never changed after creation** (the agent looks up sessions by the cwd path string),
    /// so every resume fetches the same path from here. Attachments and write permissions remember the decision
    /// that "passing a file = telling the agent it may touch it", preserving the same verdict across restarts. All three move together, so replace them in one shot.
    pub fn set_thread_chat(
        &self,
        thread_id: &str,
        dir: Option<&str>,
        attachments: &[String],
        write_grants: &[String],
    ) -> Result<()> {
        let thread_id = thread_id.to_string();
        let dir = dir.map(str::to_string);
        let attachments = dedupe_preserving_order(attachments);
        let write_grants = dedupe_preserving_order(write_grants);
        self.run(move |db| {
            let txn = db.begin_write().context("thread_chats write")?;
            {
                let mut table = txn.open_table(THREAD_CHATS).context("thread_chats table")?;
                let mut row: ThreadChatRow = table
                    .get(thread_id.as_str())
                    .context("failed to read thread_chats")?
                    .map(|value| de(value.value()))
                    .transpose()?
                    .unwrap_or_default();
                // ON CONFLICT updates dir + updated_at only (pinned survives).
                row.dir = dir;
                row.updated_at = unix_ms();
                row.attachments = attachments;
                row.grants = write_grants;
                table
                    .insert(thread_id.as_str(), json(&row).as_str())
                    .context("failed to upsert thread_chats")?;
            }
            txn.commit().context("thread_chats commit")
        })
    }

    /// Toggle a chat pin (fix it at the top of the list). Even a chat with no messages yet
    /// (hence no folder) can be pinned, so create a row if absent.
    pub fn set_thread_chat_pinned(&self, thread_id: &str, pinned: bool) -> Result<()> {
        let thread_id = thread_id.to_string();
        self.run(move |db| {
            let txn = db.begin_write().context("thread_chats write")?;
            {
                let mut table = txn.open_table(THREAD_CHATS).context("thread_chats table")?;
                let mut row: ThreadChatRow = table
                    .get(thread_id.as_str())
                    .context("failed to read thread_chats")?
                    .map(|value| de(value.value()))
                    .transpose()?
                    .unwrap_or_default();
                // ON CONFLICT updates pinned + updated_at only (dir and paths survive).
                row.pinned = pinned;
                row.updated_at = unix_ms();
                table
                    .insert(thread_id.as_str(), json(&row).as_str())
                    .context("failed to pin thread_chats")?;
            }
            txn.commit().context("thread_chats commit")
        })
    }

    /// Extra information for all chats, read in bulk at startup and when drawing the list (the count is small).
    pub fn load_thread_chats(&self) -> Result<Vec<ThreadChatRecord>> {
        self.run(move |db| {
            let txn = db.begin_read().context("thread_chats read")?;
            let table = txn.open_table(THREAD_CHATS).context("thread_chats table")?;
            let mut records = Vec::new();
            for row in table.iter().context("failed to read thread_chats")? {
                let (thread_id, value) = row.context("failed to get thread_chats row")?;
                let chat: ThreadChatRow = de(value.value())?;
                records.push(ThreadChatRecord {
                    thread_id: thread_id.value().to_string(),
                    dir: chat.dir,
                    pinned: chat.pinned,
                    attachments: chat.attachments,
                    write_grants: chat.grants,
                });
            }
            Ok(records)
        })
    }

    /// Delete a thread with its whole conversation (one threads row, all its turns, and ACP session ids).
    /// Used to clean up demo threads seeded into new projects by older versions (agent_panel, 2026-08-17).
    pub fn delete_thread(&self, id: &str) -> Result<()> {
        let id = id.to_string();
        self.run(move |db| {
            let txn = db.begin_write().context("thread delete write")?;
            {
                let prefix = format!("{}\0", id).into_bytes();
                let mut index = txn
                    .open_table(TURNS_BY_THREAD)
                    .context("turns_by_thread table")?;
                let mut turns = txn.open_table(TURNS).context("turns table")?;
                let upper = prefix_upper(&prefix);
                let range = match upper.as_deref() {
                    Some(end) => (Bound::Included(prefix.as_slice()), Bound::Excluded(end)),
                    None => (Bound::Included(prefix.as_slice()), Bound::Unbounded),
                };
                let turn_ids: Vec<u64> = index
                    .range(range)
                    .context("failed to scan turns index")?
                    .filter_map(|row| row.ok())
                    .map(|(key, _)| {
                        let mut turn_id = [0u8; 8];
                        let bytes = key.value();
                        turn_id.copy_from_slice(&bytes[bytes.len() - 8..]);
                        u64::from_be_bytes(turn_id)
                    })
                    .collect();
                for turn_id in turn_ids {
                    index
                        .remove(key2_num(&id, turn_id).as_slice())
                        .context("failed to delete turns index")?;
                    turns.remove(turn_id).context("failed to delete turns")?;
                }
                let mut sessions = txn
                    .open_table(THREAD_SESSIONS)
                    .context("thread_sessions table")?;
                sessions
                    .remove(id.as_str())
                    .context("failed to delete thread_sessions")?;
                let mut past = txn
                    .open_table(THREAD_PAST_SESSIONS)
                    .context("thread_past_sessions table")?;
                // thread_past_sessions is keyed by acp_session; delete those pointing at this thread.
                let stale: Vec<String> = past
                    .iter()
                    .context("failed to scan thread_past_sessions")?
                    .filter_map(|row| row.ok())
                    .filter(|(_, thread)| thread.value() == id)
                    .map(|(session, _)| session.value().to_string())
                    .collect();
                for session in stale {
                    past.remove(session.as_str())
                        .context("failed to delete thread_past_sessions")?;
                }
                let mut names = txn
                    .open_table(THREAD_CUSTOM_NAMES)
                    .context("thread_custom_names table")?;
                names
                    .remove(id.as_str())
                    .context("failed to delete thread_custom_names")?;
                let mut mutes = txn.open_table(THREAD_MUTES).context("thread_mutes table")?;
                mutes
                    .remove(id.as_str())
                    .context("failed to delete thread_mutes")?;
                let mut unseen = txn
                    .open_table(THREAD_UNSEEN)
                    .context("thread_unseen table")?;
                unseen
                    .remove(id.as_str())
                    .context("failed to delete thread_unseen")?;
                let mut chats = txn.open_table(THREAD_CHATS).context("thread_chats table")?;
                chats
                    .remove(id.as_str())
                    .context("failed to delete thread_chats")?;
                let mut threads = txn.open_table(THREADS).context("threads table")?;
                threads
                    .remove(id.as_str())
                    .context("failed to delete threads")?;
            }
            txn.commit().context("thread delete commit")
        })
    }

    /// Metadata for all threads (updated_at descending).
    /// Returns (id, name, color_index, project, branch, agent, model, tokens_used, tokens_limit,
    ///          created_at, last_input_at)。
    /// last_input_at = time of the last user turn (unix ms, `None` if none). Derived from turns without
    /// changing the schema (for showing when it started and when the user last typed, M14).
    #[allow(clippy::type_complexity)]
    pub fn load_threads(
        &self,
    ) -> Result<
        Vec<(
            String,
            String,
            i64,
            String,
            Option<String>,
            Option<String>,
            Option<String>,
            i64,
            i64,
            i64,
            Option<i64>,
        )>,
    > {
        self.run(move |db| {
            let txn = db.begin_read().context("threads read")?;
            let last_input = last_user_input_by_thread(&txn)?;
            let mut result = Vec::new();
            for (id, thread) in thread_rows(&txn)? {
                if thread.archived {
                    continue;
                }
                let last_input_at = last_input.get(&id).copied();
                result.push((
                    id,
                    thread.name,
                    thread.color_index,
                    thread.project,
                    thread.branch,
                    thread.agent,
                    thread.model,
                    thread.tokens_used,
                    thread.tokens_limit,
                    thread.created_at,
                    last_input_at,
                ));
            }
            Ok(result)
        })
    }

    /// For the history view: metadata for all threads (**including archived**, updated_at descending, #5).
    /// Returns (id, name, color_index, project, branch, tokens_used, archived,
    ///          created_at, last_input_at). last_input_at is derived as in [`Self::load_threads`].
    #[allow(clippy::type_complexity)]
    pub fn load_all_threads(
        &self,
    ) -> Result<
        Vec<(
            String,
            String,
            i64,
            String,
            Option<String>,
            i64,
            bool,
            i64,
            Option<i64>,
        )>,
    > {
        self.run(move |db| {
            let txn = db.begin_read().context("threads read")?;
            let last_input = last_user_input_by_thread(&txn)?;
            let mut result = Vec::new();
            for (id, thread) in thread_rows(&txn)? {
                let last_input_at = last_input.get(&id).copied();
                result.push((
                    id,
                    thread.name,
                    thread.color_index,
                    thread.project,
                    thread.branch,
                    thread.tokens_used,
                    thread.archived,
                    thread.created_at,
                    last_input_at,
                ));
            }
            Ok(result)
        })
    }

    /// The latest `limit` turns of one thread (returned oldest first, so they can be loaded straight into the transcript).
    pub fn load_recent_turns(&self, thread_id: &str, limit: i64) -> Result<Vec<(String, String)>> {
        let thread_id = thread_id.to_string();
        self.run(move |db| {
            let txn = db.begin_read().context("turns read")?;
            let index = txn
                .open_table(TURNS_BY_THREAD)
                .context("turns_by_thread table")?;
            let turns = txn.open_table(TURNS).context("turns table")?;
            let prefix = format!("{}\0", thread_id).into_bytes();
            // Walk the thread's turns newest-first, take `limit`, then restore oldest-first order.
            let upper = prefix_upper(&prefix);
            let range = match upper.as_deref() {
                Some(end) => (Bound::Included(prefix.as_slice()), Bound::Excluded(end)),
                None => (Bound::Included(prefix.as_slice()), Bound::Unbounded),
            };
            let mut result = Vec::new();
            for row in index.range(range).context("failed to read turns")?.rev() {
                if result.len() as i64 >= limit {
                    break;
                }
                let (key, _) = row.context("failed to get turns row")?;
                let mut turn_id = [0u8; 8];
                turn_id.copy_from_slice(&key.value()[key.value().len() - 8..]);
                let turn = turns
                    .get(u64::from_be_bytes(turn_id))
                    .context("failed to read turns")?
                    .context("turn index points at a missing turn")?;
                let turn: TurnRow = de(turn.value())?;
                result.push((turn.role, turn.content));
            }
            result.reverse();
            Ok(result)
        })
    }

    /// Archive a thread (hide it from the list but keep the row so ledger totals survive).
    pub fn archive_thread(&self, thread_id: &str) -> Result<()> {
        self.set_thread_archived(thread_id, true)
    }

    /// Unarchive (return a thread reopened from history via ⌘⇧T to the list).
    /// Without this, a reopened tab would disappear at the next startup (the reverse side of the close detection).
    pub fn unarchive_thread(&self, thread_id: &str) -> Result<()> {
        self.set_thread_archived(thread_id, false)
    }

    fn set_thread_archived(&self, thread_id: &str, archived: bool) -> Result<()> {
        let thread_id = thread_id.to_string();
        self.run(move |db| {
            let txn = db.begin_write().context("threads write")?;
            {
                let mut table = txn.open_table(THREADS).context("threads table")?;
                let mut row: ThreadRow = {
                    let Some(existing) = table
                        .get(thread_id.as_str())
                        .context("failed to read threads")?
                    else {
                        return Ok(());
                    };
                    de(existing.value())?
                };
                row.archived = archived;
                table
                    .insert(thread_id.as_str(), json(&row).as_str())
                    .context("failed to archive threads")?;
            }
            txn.commit().context("threads commit")
        })
    }
}

/// Thread metadata rows (id + row) as (updated_at DESC) ordered list.
pub(crate) fn thread_rows(txn: &redb::ReadTransaction) -> Result<Vec<(String, ThreadRow)>> {
    let table = txn.open_table(THREADS).context("threads table")?;
    let mut rows: Vec<(String, ThreadRow)> = Vec::new();
    for row in table.iter().context("failed to read threads")? {
        let (id, value) = row.context("failed to get threads row")?;
        rows.push((id.value().to_string(), de(value.value())?));
    }
    rows.sort_by_key(|a| std::cmp::Reverse(a.1.updated_at));
    Ok(rows)
}

/// Time of the last user turn per thread id (the SQL `(SELECT MAX(created_at) … role = 'user')`).
pub(crate) fn last_user_input_by_thread(
    txn: &redb::ReadTransaction,
) -> Result<std::collections::HashMap<String, i64>> {
    let turns = txn.open_table(TURNS).context("turns table")?;
    let mut last_input: std::collections::HashMap<String, i64> = std::collections::HashMap::new();
    for row in turns.iter().context("failed to read turns")? {
        let (_, value) = row.context("failed to get turns row")?;
        let turn: TurnRow = de(value.value())?;
        if turn.role == "user" {
            last_input
                .entry(turn.thread_id)
                .and_modify(|latest| *latest = (*latest).max(turn.created_at))
                .or_insert(turn.created_at);
        }
    }
    Ok(last_input)
}
