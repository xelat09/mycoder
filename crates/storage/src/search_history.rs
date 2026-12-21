//! Recent searches, one JSON row per project root in the `search_history` table: the entry list
//! kept newest first and capped, plus the entry type and the identity rule that decides when a
//! recorded search replaces an older one instead of adding to the list.

use anyhow::{Context as _, Result};
use redb::{ReadableDatabase as _, ReadableTable as _};
use serde::{Deserialize, Serialize};

use crate::schema::SEARCH_HISTORY;
use crate::util::{de, json};
use crate::worker::Storage;

/// Maximum remembered searches per project root; recording more drops the oldest.
pub const SEARCH_HISTORY_LIMIT: usize = 30;

/// One remembered search ([`Storage::recent_searches`]). Its identity is the five option fields
/// (`query`, `is_regex`, `case_sensitive`, `include_hidden`, `scope`): recording the same identity
/// again replaces the old entry (updating `last_used`) instead of adding a row.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SearchHistoryEntry {
    pub query: String,
    #[serde(default)]
    pub is_regex: bool,
    #[serde(default)]
    pub case_sensitive: bool,
    #[serde(default)]
    pub include_hidden: bool,
    /// Root-relative folder the search was limited to (`/` separators); `None` = whole project.
    #[serde(default)]
    pub scope: Option<String>,
    /// Time of last use (unix ms); the list is kept ordered by it, newest first. Stamped by the
    /// caller ([`Storage::record_search`] stores the entry as given).
    pub last_used: i64,
}

/// The JSON row stored under one project root. `entries` defaults so a row written before the
/// field existed still loads as empty.
#[derive(Serialize, Deserialize)]
pub(crate) struct SearchHistoryRow {
    #[serde(default)]
    pub(crate) entries: Vec<SearchHistoryEntry>,
}

impl SearchHistoryEntry {
    /// Identity of an entry: the query plus every option that changes what it matches.
    /// `last_used` is deliberately left out, so re-recording updates it instead of
    /// duplicating the entry. Storage uses it to dedupe; the panel uses it to keep its
    /// in-memory list in step.
    pub fn same_identity(&self, other: &Self) -> bool {
        self.query == other.query
            && self.is_regex == other.is_regex
            && self.case_sensitive == other.case_sensitive
            && self.include_hidden == other.include_hidden
            && self.scope == other.scope
    }
}

impl Storage {
    /// Recent searches of one project root, newest first (`last_used` descending). Empty when
    /// nothing was ever recorded for the root.
    pub fn recent_searches(&self, root: &str) -> Result<Vec<SearchHistoryEntry>> {
        let root = root.to_string();
        self.run(move |db| {
            let txn = db.begin_read().context("search_history read")?;
            let table = txn
                .open_table(SEARCH_HISTORY)
                .context("search_history table")?;
            let row: SearchHistoryRow = match table
                .get(root.as_str())
                .context("failed to read search_history")?
            {
                Some(value) => de(value.value())?,
                None => SearchHistoryRow {
                    entries: Vec::new(),
                },
            };
            let mut entries = row.entries;
            // The stored row is already sorted, but sorting on read also orders rows written by
            // anything else (as `recent_local_projects` does).
            entries.sort_by_key(|entry| std::cmp::Reverse(entry.last_used));
            Ok(entries)
        })
    }

    /// Record one search under its project root (the caller stamps `last_used`): the entry with
    /// the same identity is replaced, the list is kept newest first and capped at
    /// [`SEARCH_HISTORY_LIMIT`]. Read-modify-write in one write transaction, so a reader on the
    /// worker never sees a half-updated row.
    pub fn record_search(&self, root: &str, entry: SearchHistoryEntry) -> Result<()> {
        let root = root.to_string();
        self.run(move |db| {
            let txn = db.begin_write().context("search_history write")?;
            {
                let mut table = txn
                    .open_table(SEARCH_HISTORY)
                    .context("search_history table")?;
                let mut row: SearchHistoryRow = match table
                    .get(root.as_str())
                    .context("failed to read search_history")?
                {
                    Some(value) => de(value.value())?,
                    None => SearchHistoryRow {
                        entries: Vec::new(),
                    },
                };
                row.entries.retain(|kept| !kept.same_identity(&entry));
                row.entries.push(entry);
                row.entries
                    .sort_by_key(|entry| std::cmp::Reverse(entry.last_used));
                row.entries.truncate(SEARCH_HISTORY_LIMIT);
                table
                    .insert(root.as_str(), json(&row).as_str())
                    .context("failed to write search_history")?;
            }
            txn.commit().context("search_history commit")
        })
    }

    /// Remove exactly the entry with the same identity (all five fields); the other entries stay.
    /// Forgetting an identity that is not present does nothing.
    pub fn forget_search(&self, root: &str, entry: &SearchHistoryEntry) -> Result<()> {
        let root = root.to_string();
        let entry = entry.clone();
        self.run(move |db| {
            let txn = db.begin_write().context("search_history write")?;
            {
                let mut table = txn
                    .open_table(SEARCH_HISTORY)
                    .context("search_history table")?;
                let mut row: SearchHistoryRow = match table
                    .get(root.as_str())
                    .context("failed to read search_history")?
                {
                    Some(value) => de(value.value())?,
                    // Nothing recorded for this root: nothing to forget.
                    None => return Ok(()),
                };
                let before = row.entries.len();
                row.entries.retain(|kept| !kept.same_identity(&entry));
                // Write only when something was removed (an unchanged row is not rewritten).
                if row.entries.len() != before {
                    table
                        .insert(root.as_str(), json(&row).as_str())
                        .context("failed to write search_history")?;
                }
            }
            txn.commit().context("search_history commit")
        })
    }

    /// Delete the whole search history of a project root.
    pub fn clear_search_history(&self, root: &str) -> Result<()> {
        let root = root.to_string();
        self.run(move |db| {
            let txn = db.begin_write().context("search_history write")?;
            {
                let mut table = txn
                    .open_table(SEARCH_HISTORY)
                    .context("search_history table")?;
                table
                    .remove(root.as_str())
                    .context("failed to delete search_history")?;
            }
            txn.commit().context("search_history commit")
        })
    }
}
