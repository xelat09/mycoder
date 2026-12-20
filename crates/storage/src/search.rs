//! Full-text search over turns: ASCII-case-insensitive substring scans with bounded excerpts.

use anyhow::{Context as _, Result};
use redb::{ReadableDatabase as _, ReadableTable as _};
use std::ops::Bound;

use crate::schema::{
    ThreadRow, TurnRow, TurnSearchHit, SEARCH_EXCERPT_BEFORE, SEARCH_EXCERPT_CHARS,
    SEARCH_MAX_HITS, SEARCH_QUERY_MAX_CHARS, THREADS, TURNS, TURNS_BY_THREAD,
};
use crate::util::{de, key2_num, prefix_upper};
use crate::worker::Storage;

impl Storage {
    /// Threads whose text contains `query` (only rows with `project` = `scope`, excluding closed ones, newest first).
    /// Returns (thread_id, text of the matching turn). One per thread (the latest match).
    ///
    /// Chat full-text search (`docs/CHAT.md` §4.1): [`Self::search_thread_turns`] narrowed to a scope.
    pub fn search_turns(
        &self,
        scope: &str,
        query: &str,
        limit: usize,
    ) -> Result<Vec<(String, String)>> {
        Ok(self
            .search_thread_turns(Some(scope), false, query, limit)?
            .into_iter()
            .map(|hit| (hit.thread_id, hit.excerpt))
            .collect())
    }

    /// Full-text search across all threads (O15): threads whose text (human and agent) contains `query`,
    /// ordered by the matching utterance, newest first. One per thread (its latest match).
    ///
    /// Filter by `scope` = `threads.project` (`None` = all of Editor / Fleet / Chat).
    /// `include_archived` = include closed threads (the history view does, the Chat list does not).
    ///
    /// Same scan semantics as the SQL `LIKE`: ASCII-case-insensitive substring match over the
    /// transcript (no index, was accepted at these text sizes). The scan runs in Rust instead of
    /// SQLite; hit count and excerpt caps are identical.
    ///
    /// **Limits**: hit count is `limit` (max [`SEARCH_MAX_HITS`]), each hit is capped at
    /// [`SEARCH_EXCERPT_CHARS`] characters (the full text is not returned), and the query is
    /// capped at [`SEARCH_QUERY_MAX_CHARS`] characters. An empty query returns nothing (never every row).
    pub fn search_thread_turns(
        &self,
        scope: Option<&str>,
        include_archived: bool,
        query: &str,
        limit: usize,
    ) -> Result<Vec<TurnSearchHit>> {
        let query: String = query.trim().chars().take(SEARCH_QUERY_MAX_CHARS).collect();
        if query.is_empty() {
            return Ok(Vec::new());
        }
        let scope = scope.map(str::to_string);
        let limit = limit.min(SEARCH_MAX_HITS);
        self.run(move |db| {
            let txn = db.begin_read().context("search read")?;
            let turns = txn.open_table(TURNS).context("turns table")?;
            let threads = txn.open_table(THREADS).context("threads table")?;
            // As with SQLite `lower()`, fold ASCII only (non-ASCII compares as-is).
            let needle = ascii_lower(&query);
            // Latest matching turn id per thread, plus each thread's last user-input time.
            let mut latest_match: std::collections::HashMap<String, u64> =
                std::collections::HashMap::new();
            let mut last_input: std::collections::HashMap<String, i64> =
                std::collections::HashMap::new();
            for row in turns.iter().context("failed to search turns")? {
                let (id, value) = row.context("failed to get turns row")?;
                let turn: TurnRow = de(value.value())?;
                if turn.role == "user" {
                    last_input
                        .entry(turn.thread_id.clone())
                        .and_modify(|latest| *latest = (*latest).max(turn.created_at))
                        .or_insert(turn.created_at);
                }
                if turn.role != "user" && turn.role != "agent" {
                    continue;
                }
                if !ascii_lower(&turn.content).contains(&needle) {
                    continue;
                }
                latest_match
                    .entry(turn.thread_id)
                    .and_modify(|latest| *latest = (*latest).max(id.value()))
                    .or_insert(id.value());
            }
            // Order by the matching turn id, newest first; fetch thread metadata with the SQL filters.
            let mut candidates: Vec<(u64, &String)> =
                latest_match.iter().map(|(id, turn)| (*turn, id)).collect();
            candidates.sort_unstable_by_key(|a| std::cmp::Reverse(a.0));
            let mut result = Vec::new();
            for (turn_id, thread_id) in candidates {
                if result.len() >= limit {
                    break;
                }
                let Some(thread) = threads
                    .get(thread_id.as_str())
                    .context("failed to read threads")?
                else {
                    continue;
                };
                let thread: ThreadRow = de(thread.value())?;
                if let Some(scope) = &scope {
                    if &thread.project != scope {
                        continue;
                    }
                }
                if !include_archived && thread.archived {
                    continue;
                }
                let turn = turns
                    .get(turn_id)
                    .context("failed to read turns")?
                    .context("matching turn disappeared")?;
                let turn: TurnRow = de(turn.value())?;
                result.push(TurnSearchHit {
                    thread_id: thread_id.clone(),
                    thread_name: thread.name,
                    project: thread.project,
                    color_index: thread.color_index,
                    archived: thread.archived,
                    turn_id: turn_id as i64,
                    role: turn.role,
                    excerpt: search_excerpt(&turn.content, &query),
                    created_at: turn.created_at,
                    thread_created_at: thread.created_at,
                    thread_last_input_at: last_input.get(thread_id).copied(),
                });
            }
            Ok(result)
        })
    }

    /// Number of turns in a thread whose row id is at least `turn_id` (O15). Used when opening an utterance matched by
    /// full-text search to expand the restored turn count until it is included (it may be beyond the default latest 200).
    pub fn count_turns_since(&self, thread_id: &str, turn_id: i64) -> Result<i64> {
        let thread_id = thread_id.to_string();
        self.run(move |db| {
            let txn = db.begin_read().context("turns read")?;
            let index = txn
                .open_table(TURNS_BY_THREAD)
                .context("turns_by_thread table")?;
            let prefix = format!("{}\0", thread_id).into_bytes();
            let from = key2_num(&thread_id, turn_id.max(0) as u64);
            let upper = prefix_upper(&prefix);
            let range = match upper.as_deref() {
                Some(end) => (Bound::Included(from.as_slice()), Bound::Excluded(end)),
                None => (Bound::Included(from.as_slice()), Bound::Unbounded),
            };
            let mut count = 0i64;
            for row in index.range(range).context("failed to count turns")? {
                row.context("failed to get turn count")?;
                count += 1;
            }
            Ok(count)
        })
    }
}

/// ASCII-case-insensitive fold (SQLite `lower()` folds ASCII only; non-ASCII compares as-is).
fn ascii_lower(text: &str) -> String {
    text.chars().map(|c| c.to_ascii_lowercase()).collect()
}

/// The `substr(turns.content, max(1, instr - 80), 400)` excerpt with `…` markers on clipped sides.
/// All positions are character-based, exactly as in the SQL backend.
fn search_excerpt(content: &str, query: &str) -> String {
    let total = content.chars().count() as i64;
    let needle = ascii_lower(query);
    let first_match = ascii_lower(content)
        .find(&needle)
        .map(|byte| content[..byte].chars().count() as i64 + 1)
        .unwrap_or(1);
    let start = (first_match - SEARCH_EXCERPT_BEFORE).max(1);
    let shown: String = content
        .chars()
        .skip((start - 1) as usize)
        .take(SEARCH_EXCERPT_CHARS as usize)
        .collect();
    let mut marked = String::with_capacity(shown.len() + 6);
    if start > 1 {
        marked.push('…');
    }
    marked.push_str(&shown);
    if ((start - 1) + shown.chars().count() as i64) < total {
        marked.push('…');
    }
    marked
}
