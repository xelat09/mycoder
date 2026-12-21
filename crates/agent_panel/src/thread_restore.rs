//! DB-backed restoration of a stored thread (turns and marks).

use super::*;

/// The DB-backed parts of a stored thread, read in one batch (off the UI thread).
pub(crate) struct ThreadDetails {
    turns: Vec<(String, String)>,
    session_id: Option<String>,
    name_is_custom: bool,
    muted: bool,
    unseen: Vec<(String, bool)>,
}

/// Blocking: load a stored thread's turns and marks.
pub(crate) fn load_thread_details(
    storage: &storage::Storage,
    id: &str,
    turn_limit: i64,
) -> ThreadDetails {
    let turns = storage
        .load_recent_turns(id, turn_limit)
        .unwrap_or_default();
    let session_id = storage
        .load_thread_sessions()
        .unwrap_or_default()
        .into_iter()
        .find(|(thread_id, _)| thread_id == id)
        .map(|(_, session_id)| session_id);
    // Human-given names are not overwritten by the agent's title even when reopened from history (O2).
    let name_is_custom = storage
        .load_custom_named_threads()
        .unwrap_or_default()
        .iter()
        .any(|thread_id| thread_id == id);
    let muted = muted_thread_ids(storage).iter().any(|muted| muted == id);
    let unseen = unseen_thread_marks(storage);
    ThreadDetails {
        turns,
        session_id,
        name_is_custom,
        muted,
        unseen,
    }
}

/// Install the rows read by [`load_thread_details`].
pub(crate) fn apply_thread_details(thread: &mut Thread, details: ThreadDetails) {
    thread.entries = details.turns.into_iter().map(entry_from_turn).collect();
    thread.persisted_entries = thread.entries.len();
    // "What was asked" is re-derived from the last user turn in `turns` on restore (no new DB column).
    thread.last_prompt = last_prompt_from_entries(&thread.entries);
    thread.acp_session_id = details.session_id;
    thread.name_is_custom = details.name_is_custom;
    thread.muted = details.muted;
    restore_unseen_mark(thread, &details.unseen);
}
