//! Proposal row execution records: the per-row state machine written as a proposal is applied.

use anyhow::{Context as _, Result};
use redb::{ReadableDatabase as _, ReadableTable as _};
use std::path::PathBuf;

use crate::fleet::write_task_parent;
use crate::schema::{
    CaptainProposalRecord, OpenProposalRow, ProposalRowData, ProposalRowRec, ProposalRowRecord,
    ProposalRowStatus, ProposalStatus, SpaceKind, TaskEventRow, TaskSpaceRecord, TaskSpaceRow,
    CAPTAIN_PROPOSALS, CAPTAIN_PROPOSAL_ROWS, META, TASK_EVENTS, TASK_SPACES,
};
use crate::util::{de, json, key2_num, next_id, parse_key2, scan_prefix, unix_ms};
use crate::worker::Storage;

impl Storage {
    // ── Proposal row execution records (FLEET §5.5, UX-CODE-REVIEW R09) ──

    /// Current record of a row, or `None`. Re-read right before resuming so a row advanced or closed by another window
    /// is not moved based on a stale startup copy.
    pub fn load_proposal_row(
        &self,
        proposal_id: &str,
        row: usize,
    ) -> Result<Option<ProposalRowRecord>> {
        let proposal_id = proposal_id.to_string();
        let key = key2_num(&proposal_id, row as u64);
        self.run(move |db| {
            let txn = db.begin_read().context("captain_proposal_rows read")?;
            let table = txn
                .open_table(CAPTAIN_PROPOSAL_ROWS)
                .context("captain_proposal_rows table")?;
            let record = match table
                .get(key.as_slice())
                .context("failed to read captain_proposal_rows")?
            {
                Some(value) => de::<ProposalRowRec>(value.value())?,
                None => return Ok(None),
            };
            Ok(Some(record.into_record(proposal_id)?))
        })
    }

    /// Records of the rows of a proposal (in row-number order).
    pub fn load_proposal_rows(&self, proposal_id: &str) -> Result<Vec<ProposalRowRecord>> {
        let proposal_id = proposal_id.to_string();
        self.run(move |db| {
            let txn = db.begin_read().context("captain_proposal_rows read")?;
            let table = txn
                .open_table(CAPTAIN_PROPOSAL_ROWS)
                .context("captain_proposal_rows table")?;
            let mut result = Vec::new();
            for (_, value) in scan_prefix(&table, format!("{}\0", proposal_id).as_bytes())? {
                let record: ProposalRowRec = de(&value)?;
                result.push(record.into_record(proposal_id.clone())?);
            }
            Ok(result)
        })
    }

    /// Return unfinished rows (waiting / creating / failed) together with their proposal and the phase of the registered task
    /// (proposals oldest first, rows in number order). Restored as interrupted rows in the sidebar at startup.
    pub fn load_open_proposal_rows(&self) -> Result<Vec<OpenProposalRow>> {
        self.run(move |db| {
            let txn = db.begin_read().context("captain_proposal_rows read")?;
            let rows = txn
                .open_table(CAPTAIN_PROPOSAL_ROWS)
                .context("captain_proposal_rows table")?;
            let proposals = txn
                .open_table(CAPTAIN_PROPOSALS)
                .context("captain_proposals table")?;
            let spaces = txn.open_table(TASK_SPACES).context("task_spaces table")?;
            let mut result = Vec::new();
            for row in rows
                .iter()
                .context("failed to read captain_proposal_rows (unfinished)")?
            {
                let (key, value) = row.context("failed to get captain_proposal_rows row")?;
                let (proposal_id, _) = parse_key2(key.value())?;
                let record: ProposalRowRec = de(value.value())?;
                if !matches!(record.status.as_str(), "waiting" | "creating" | "failed") {
                    continue;
                }
                // INNER JOIN captain_proposals: rows without their proposal are meaningless.
                let Some(proposal_value) = proposals
                    .get(proposal_id.as_str())
                    .context("failed to read captain_proposals")?
                else {
                    continue;
                };
                let proposal: ProposalRowData = de(proposal_value.value())?;
                // LEFT JOIN task_spaces: rows whose task is absent (or not yet registered) read as `None`.
                let task_phase = match record.task_id.as_deref() {
                    Some(task_id) => spaces
                        .get(task_id)
                        .context("failed to read task_spaces")?
                        .and_then(|value| de::<TaskSpaceRow>(value.value()).ok())
                        .map(|task_row| TaskSpaceRecord::parse_phase_column(&task_row.phase).1),
                    None => None,
                };
                result.push(OpenProposalRow {
                    record: record.into_record(proposal_id.clone())?,
                    proposal: CaptainProposalRecord {
                        id: proposal_id.clone(),
                        repository_id: proposal.repository_id,
                        root: PathBuf::from(proposal.root),
                        note: proposal.note,
                        tasks: proposal.tasks,
                        status: ProposalStatus::from_str(&proposal.status)
                            .context("status value")?,
                        outcome: proposal.outcome,
                        created_at: proposal.created_at,
                        resolved_at: proposal.resolved_at,
                    },
                    task_phase,
                });
            }
            result.sort_by(|a, b| {
                a.proposal
                    .created_at
                    .cmp(&b.proposal.created_at)
                    .then_with(|| a.proposal.id.cmp(&b.proposal.id))
                    .then_with(|| a.record.row.cmp(&b.record.row))
            });
            Ok(result)
        })
    }

    /// Update a row record (called before and after each step). Error if the row is absent (never advance a row that approval did not create).
    pub fn save_proposal_row(&self, record: &ProposalRowRecord) -> Result<()> {
        let record = record.clone();
        let now = unix_ms();
        self.run(move |db| {
            let txn = db.begin_write().context("captain_proposal_rows write")?;
            save_proposal_row_on(&txn, &record, now)?;
            txn.commit().context("captain_proposal_rows commit")
        })
    }

    /// Stop a row (close its record). Closes **only unfinished rows** and returns whether it closed one, so a row already finished
    /// in another window is not overwritten with Stop from a stale copy.
    pub fn discard_proposal_row(&self, proposal_id: &str, row: usize) -> Result<bool> {
        let proposal_id = proposal_id.to_string();
        let key = key2_num(&proposal_id, row as u64);
        let now = unix_ms();
        self.run(move |db| {
            let txn = db.begin_write().context("captain_proposal_rows write")?;
            let closed = {
                let mut table = txn
                    .open_table(CAPTAIN_PROPOSAL_ROWS)
                    .context("captain_proposal_rows table")?;
                let mut record: ProposalRowRec = {
                    let Some(existing) = table
                        .get(key.as_slice())
                        .context("failed to read captain_proposal_rows")?
                    else {
                        return Ok(false);
                    };
                    de(existing.value())?
                };
                if !ProposalRowStatus::from_str(&record.status)
                    .context("row status value")?
                    .is_open()
                {
                    return Ok(false);
                }
                record.status = ProposalRowStatus::Discarded.as_str().to_string();
                record.updated_at = now;
                table
                    .insert(key.as_slice(), json(&record).as_str())
                    .context("could not close captain_proposal_rows")?;
                true
            };
            txn.commit().context("captain_proposal_rows commit")?;
            Ok(closed)
        })
    }

    /// Register a task created from a proposal row (**one transaction**): task snapshot, parent (cleared if absent),
    /// `phase_changed` (creation transition), the `⚑` attribution event (`attribution_kind`), and the row record (task id and next step).
    /// Since a partial result is impossible, resume can decide whether to redo registration solely by whether the row has a task id,
    /// without duplicating ledger events.
    pub fn commit_proposal_row_task(
        &self,
        task: &TaskSpaceRecord,
        transition_payload: &str,
        attribution_kind: &str,
        attribution_payload: &str,
        row: &ProposalRowRecord,
    ) -> Result<()> {
        anyhow::ensure!(
            task.kind == SpaceKind::Task,
            "IntegrationSpace cannot be a proposal row: {}",
            task.id
        );
        let task = task.clone();
        let row = row.clone();
        let (transition_payload, attribution_kind, attribution_payload) = (
            transition_payload.to_string(),
            attribution_kind.to_string(),
            attribution_payload.to_string(),
        );
        let now = unix_ms();
        self.run(move |db| {
            let txn = db.begin_write().context("proposal row task begin")?;
            {
                let mut table = txn.open_table(TASK_SPACES).context("task_spaces table")?;
                let mut task_row = TaskSpaceRow::from_record(&task, now);
                if let Some(existing) = table.get(task.id.as_str()).context("task_spaces get")? {
                    task_row.created_at = de::<TaskSpaceRow>(existing.value())?.created_at;
                }
                table
                    .insert(task.id.as_str(), json(&task_row).as_str())
                    .context("failed to upsert task_spaces")?;
                write_task_parent(&txn, &task.id, task.parent.as_deref())?;
                let mut events = txn.open_table(TASK_EVENTS).context("task_events table")?;
                let mut meta = txn.open_table(META).context("meta table")?;
                for (kind, payload) in [
                    ("phase_changed", transition_payload),
                    (attribution_kind.as_str(), attribution_payload),
                ] {
                    let id = next_id(&mut meta, "next_event_id")?;
                    events
                        .insert(
                            id,
                            json(&TaskEventRow {
                                task_id: task.id.clone(),
                                kind: kind.to_string(),
                                payload,
                                created_at: now,
                            })
                            .as_str(),
                        )
                        .context("failed to append task event")?;
                }
                save_proposal_row_on(&txn, &row, now)?;
            }
            txn.commit().context("proposal row task commit")
        })
    }
}

/// Update a proposal row record inside an open write transaction (shared by standalone and in-transaction paths).
/// Error if the row is absent (approval must have created it first).
pub(crate) fn save_proposal_row_on(
    txn: &redb::WriteTransaction,
    record: &ProposalRowRecord,
    now: i64,
) -> Result<()> {
    let mut table = txn
        .open_table(CAPTAIN_PROPOSAL_ROWS)
        .context("captain_proposal_rows table")?;
    let key = key2_num(&record.proposal_id, record.row as u64);
    anyhow::ensure!(
        table.get(key.as_slice())?.is_some(),
        "no record for proposal row: row {} of {}",
        record.proposal_id,
        record.row + 1
    );
    table
        .insert(
            key.as_slice(),
            json(&ProposalRowRec::from_record(record, now)).as_str(),
        )
        .context("failed to update captain_proposal_rows")?;
    Ok(())
}
