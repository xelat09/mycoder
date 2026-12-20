//! Window sessions: one row per window holding the open projects and tabs it should restore.

use anyhow::{Context as _, Result};
use redb::{ReadableDatabase as _, ReadableTable as _};

use crate::schema::{WindowRow, WINDOW_SESSIONS};
use crate::util::{de, json, unix_ms};
use crate::worker::Storage;

impl Storage {
    // ── Window sessions (list of open projects and, per project, open tabs; one window = one row) ──
    //
    // The old `state.json` (one file shared by all windows, overwritten wholesale) let the last writing window win,
    // so tabs closed in another window came back at next startup (2026-09-03). Split into one row per window; each window updates only
    // its own row. The payload is JSON decided by workspace (storage does not interpret it).

    /// Upsert a window session. Do not touch closed_at (so a late write after closing cannot bring the row back
    /// to life; only `claim_window_sessions` may do that).
    pub fn upsert_window_session(&self, window_id: &str, payload: &str) -> Result<()> {
        let window_id = window_id.to_string();
        let payload = payload.to_string();
        let now = unix_ms();
        self.run(move |db| {
            let txn = db.begin_write().context("window_sessions write")?;
            {
                let mut table = txn
                    .open_table(WINDOW_SESSIONS)
                    .context("window_sessions table")?;
                // updated_at orders windows by most recent touch, so advance it monotonically even within the same millisecond.
                let latest = table
                    .iter()
                    .context("failed to read window_sessions updated_at")?
                    .filter_map(|row| row.ok())
                    .filter_map(|(_, value)| de::<WindowRow>(value.value()).ok())
                    .map(|row| row.updated_at)
                    .max()
                    .unwrap_or(0);
                let now = now.max(latest + 1);
                // ON CONFLICT updates payload + updated_at; closed_at is untouched (except on insert).
                let closed_at = table
                    .get(window_id.as_str())
                    .context("failed to read window_sessions")?
                    .map(|value| de::<WindowRow>(value.value()).map(|row| row.closed_at))
                    .transpose()?
                    .flatten();
                table
                    .insert(
                        window_id.as_str(),
                        json(&WindowRow {
                            payload,
                            created_at: now,
                            updated_at: now,
                            closed_at,
                        })
                        .as_str(),
                    )
                    .context("failed to write window_sessions")?;
            }
            txn.commit().context("window_sessions commit")
        })
    }

    /// Mark a window as closed by the user (exclude from startup restoration). Keep the row, but retain only the most recently closed one,
    /// so quitting after closing all windows still restores the last closed window next time (same feel as the old state.json).
    pub fn mark_window_session_closed(&self, window_id: &str) -> Result<()> {
        let window_id = window_id.to_string();
        let now = unix_ms();
        self.run(move |db| {
            let txn = db.begin_write().context("window_sessions write")?;
            {
                let mut table = txn
                    .open_table(WINDOW_SESSIONS)
                    .context("window_sessions table")?;
                let current = table
                    .get(window_id.as_str())
                    .context("failed to read window_sessions")?
                    .map(|value| de::<WindowRow>(value.value()));
                if let Some(mut row) = current.transpose()? {
                    row.closed_at = Some(now);
                    table
                        .insert(window_id.as_str(), json(&row).as_str())
                        .context("failed to mark window_sessions closed")?;
                }
                // Keep the closed rows except the one just closed (SQL: closed_at IS NOT NULL AND window_id != ?1).
                delete_closed_windows(&mut table, Some(window_id.as_str()))?;
            }
            txn.commit().context("window_sessions commit")
        })
    }

    /// On ⌘Q: mark as closed all live rows except the windows open at that moment (`live_ids`).
    /// Prevents rows from staying live and accumulating when repeatedly launching with arguments and quitting, which would open them all on the next plain launch.
    /// The restore set is always the windows open at the last exit (same meaning as VSCode restoreWindows).
    /// Keep only the most recent closed row (same cleanup as `mark_window_session_closed`).
    pub fn retain_window_sessions(&self, live_ids: &[String]) -> Result<()> {
        let live_ids = live_ids.to_vec();
        let now = unix_ms();
        self.run(move |db| {
            let txn = db.begin_write().context("window_sessions write")?;
            {
                let mut table = txn
                    .open_table(WINDOW_SESSIONS)
                    .context("window_sessions table")?;
                let stale: Vec<String> = table
                    .iter()
                    .context("failed to read window_sessions")?
                    .filter_map(|row| row.ok())
                    .filter(|(_, value)| {
                        de::<WindowRow>(value.value())
                            .map(|row| row.closed_at.is_none())
                            .unwrap_or(false)
                    })
                    .map(|(id, _)| id.value().to_string())
                    .filter(|id| !live_ids.contains(id))
                    .collect();
                for id in stale {
                    let current = table
                        .get(id.as_str())
                        .context("failed to read window_sessions")?
                        .map(|value| de::<WindowRow>(value.value()));
                    if let Some(mut row) = current.transpose()? {
                        row.closed_at = Some(now);
                        table
                            .insert(id.as_str(), json(&row).as_str())
                            .context("failed to mark window_sessions closed")?;
                    }
                }
                // Keep only the latest closed row (do not touch live rows).
                delete_closed_windows(&mut table, None)?;
            }
            txn.commit().context("window_sessions commit")
        })
    }

    /// Get window sessions to restore at startup ((window_id, payload), updated_at ascending so the last touched window is last).
    /// If any live row exists (closed_at IS NULL), return all of them; otherwise return the last closed row.
    /// Since the returned rows are about to be opened, restore them to live (set closed_at to NULL).
    pub fn claim_window_sessions(&self) -> Result<Vec<(String, String)>> {
        self.run(move |db| {
            let mut result: Vec<(String, WindowRow)> = Vec::new();
            let mut reopen_id: Option<String> = None;
            {
                let txn = db.begin_read().context("window_sessions read")?;
                let table = txn
                    .open_table(WINDOW_SESSIONS)
                    .context("window_sessions table")?;
                let mut live: Vec<(String, WindowRow)> = Vec::new();
                let mut closed: Vec<(String, WindowRow)> = Vec::new();
                for row in table.iter().context("failed to read window_sessions")? {
                    let (id, value) = row.context("failed to get window_sessions row")?;
                    let window: WindowRow = de(value.value())?;
                    let id = id.value().to_string();
                    if window.closed_at.is_none() {
                        live.push((id, window));
                    } else {
                        closed.push((id, window));
                    }
                }
                if !live.is_empty() {
                    live.sort_by_key(|(_, window)| window.updated_at);
                    result = live;
                } else {
                    // The most recently closed window is the restore candidate.
                    closed.sort_by(|a, b| {
                        b.1.closed_at
                            .cmp(&a.1.closed_at)
                            .then_with(|| b.1.updated_at.cmp(&a.1.updated_at))
                    });
                    if let Some((id, window)) = closed.into_iter().next() {
                        result = vec![(id.clone(), window)];
                        reopen_id = Some(id);
                    }
                }
            }
            if let Some(id) = reopen_id {
                let txn = db.begin_write().context("window_sessions write")?;
                {
                    let mut table = txn
                        .open_table(WINDOW_SESSIONS)
                        .context("window_sessions table")?;
                    let current = table
                        .get(id.as_str())
                        .context("failed to read window_sessions")?
                        .map(|value| de::<WindowRow>(value.value()));
                    if let Some(mut row) = current.transpose()? {
                        row.closed_at = None;
                        table
                            .insert(id.as_str(), json(&row).as_str())
                            .context("failed to mark window_sessions for restoration")?;
                    }
                }
                txn.commit().context("window_sessions commit")?;
            }
            Ok(result
                .into_iter()
                .map(|(id, window)| (id, window.payload))
                .collect())
        })
    }
}

/// Delete closed window-session rows. `keep` = an id to always spare (the just-closed window);
/// `None` keeps only the most recently closed row (the startup restore candidate).
pub(crate) fn delete_closed_windows(
    table: &mut redb::Table<'_, &'static str, &'static str>,
    keep: Option<&str>,
) -> Result<()> {
    let mut closed: Vec<(String, WindowRow)> = table
        .iter()
        .context("failed to read window_sessions")?
        .filter_map(|row| row.ok())
        .filter_map(|(id, value)| {
            de::<WindowRow>(value.value())
                .ok()
                .map(|row| (id.value().to_string(), row))
        })
        .filter(|(_, row)| row.closed_at.is_some())
        .collect();
    match keep {
        Some(keep) => {
            for (id, _) in closed.iter().filter(|(id, _)| id != keep) {
                table
                    .remove(id.as_str())
                    .context("failed to delete old closed windows")?;
            }
        }
        None => {
            closed.sort_by(|a, b| {
                b.1.closed_at
                    .cmp(&a.1.closed_at)
                    .then_with(|| b.1.updated_at.cmp(&a.1.updated_at))
            });
            for (id, _) in closed.iter().skip(1) {
                table
                    .remove(id.as_str())
                    .context("failed to delete old closed windows")?;
            }
        }
    }
    Ok(())
}
