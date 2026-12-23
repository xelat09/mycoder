//! Change-review notes, persisted per grouping unit.

use anyhow::{Context as _, Result};
use redb::{ReadableDatabase as _, ReadableTable as _};

use crate::schema::{ReviewNoteRecord, ReviewNoteRow, REVIEW_NOTES};
use crate::util::{de, json};
use crate::worker::Storage;

impl Storage {
    // ── Change-review notes (persist across restarts, read per grouping unit) ──

    /// Write one note (overwrite if the same id). **Discard writes whose `updated_at` is older than the current row**
    /// (R03: even if writes arrive out of order, never roll back newer text or state with older data).
    pub fn upsert_review_note(&self, note: &ReviewNoteRecord) -> Result<()> {
        let note = note.clone();
        self.run(move |db| {
            let txn = db.begin_write().context("review_notes write")?;
            {
                let mut table = txn.open_table(REVIEW_NOTES).context("review_notes table")?;
                let row = ReviewNoteRow::from_record(&note);
                // `WHERE review_notes.updated_at <= ?9`: never roll back newer data with older writes.
                let current = table
                    .get(note.id.as_str())
                    .context("failed to read review_notes")?
                    .map(|value| de::<ReviewNoteRow>(value.value()))
                    .transpose()?
                    .map(|row| row.updated_at);
                if current.is_none_or(|current| current <= note.updated_at) {
                    table
                        .insert(note.id.as_str(), json(&row).as_str())
                        .context("failed to write review_notes")?;
                }
            }
            txn.commit().context("review_notes commit")
        })
    }

    /// Delete a note.
    pub fn delete_review_note(&self, id: &str) -> Result<()> {
        let id = id.to_string();
        self.run(move |db| {
            let txn = db.begin_write().context("review_notes write")?;
            {
                let mut table = txn.open_table(REVIEW_NOTES).context("review_notes table")?;
                table
                    .remove(id.as_str())
                    .context("failed to delete review_notes")?;
            }
            txn.commit().context("review_notes commit")
        })
    }

    /// Read notes of a grouping unit in creation order.
    pub fn load_review_notes(&self, scope: &str) -> Result<Vec<ReviewNoteRecord>> {
        let scope = scope.to_string();
        self.run(move |db| {
            let txn = db.begin_read().context("review_notes read")?;
            let table = txn.open_table(REVIEW_NOTES).context("review_notes table")?;
            let mut notes = Vec::new();
            for row in table.iter().context("failed to read review_notes")? {
                let (id, value) = row.context("failed to get review_notes row")?;
                let note: ReviewNoteRow = de(value.value())?;
                if note.scope == scope {
                    notes.push(note.into_record(id.value().to_string()));
                }
            }
            notes.sort_by(|a, b| {
                a.created_at
                    .cmp(&b.created_at)
                    .then_with(|| a.id.cmp(&b.id))
            });
            Ok(notes)
        })
    }
}
