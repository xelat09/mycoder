//! Fleet ledger: TaskSpace records, the append-only task event log, and Captain cursors/proposals.

use anyhow::{Context as _, Result};
use redb::{ReadableDatabase as _, ReadableTable as _};
use std::ops::Bound;
use std::path::PathBuf;

use crate::schema::{
    CaptainProposalRecord, ProposalNotPending, ProposalRowData, ProposalRowRec, ProposalRowRecord,
    ProposalStatus, RepositoryEvent, SpaceKind, TaskEventRecord, TaskEventRow, TaskSpaceRecord,
    TaskSpaceRow, CAPTAIN_CURSORS, CAPTAIN_PROPOSALS, CAPTAIN_PROPOSAL_ROWS, META, TASK_DEPS,
    TASK_EVENTS, TASK_PARENTS, TASK_SPACES,
};
use crate::util::{de, json, key2, key2_num, next_id, parse_key2, prefix_upper, unix_ms};
use crate::worker::Storage;

impl Storage {
    // ── Fleet TaskSpace (M14, worktree-native orchestration) ──

    /// Create or update a TaskSpace. `created_at` keeps its initial value; other fields are replaced by the latest snapshot.
    pub fn upsert_task_space(&self, task: &TaskSpaceRecord) -> Result<()> {
        let task = task.clone();
        let now = unix_ms();
        self.run(move |db| {
            let txn = db.begin_write().context("task_spaces write")?;
            {
                let mut table = txn.open_table(TASK_SPACES).context("task_spaces table")?;
                let mut row = TaskSpaceRow::from_record(&task, now);
                // created_at keeps its initial value on update (the SQL upsert did not touch it either).
                if let Some(existing) = table.get(task.id.as_str()).context("task_spaces get")? {
                    row.created_at = de::<TaskSpaceRow>(existing.value())?.created_at;
                }
                table
                    .insert(task.id.as_str(), json(&row).as_str())
                    .context("failed to upsert task_spaces")?;
                // Like the SQL upsert (write only when Some), an update that does not know the
                // parent (e.g. a CLI update) does not erase the relation.
                if let Some(parent) = task.parent.as_deref() {
                    write_task_parent(&txn, &task.id, Some(parent))?;
                }
            }
            txn.commit().context("task_spaces commit")
        })
    }

    /// Return all TaskSpaces ordered by update time. Tasks not open in the workspace remain in the orchestration ledger.
    pub fn load_task_spaces(&self) -> Result<Vec<TaskSpaceRecord>> {
        self.run(move |db| {
            let txn = db.begin_read().context("task_spaces read")?;
            let table = txn.open_table(TASK_SPACES).context("task_spaces table")?;
            let mut result: Vec<(TaskSpaceRecord, i64)> = Vec::new();
            for row in table.iter().context("failed to read task_spaces")? {
                let (id, value) = row.context("failed to get task_spaces row")?;
                let task_row: TaskSpaceRow = de(value.value())?;
                let (kind, phase) = TaskSpaceRecord::parse_phase_column(&task_row.phase);
                result.push((
                    TaskSpaceRecord {
                        id: id.value().to_string(),
                        repository_id: task_row.repository_id,
                        root: PathBuf::from(&task_row.root),
                        branch: task_row.branch,
                        title: task_row.title,
                        kind,
                        phase,
                        base_oid: task_row.base_oid,
                        head_oid: task_row.head_oid,
                        result_summary: task_row.result_summary,
                        depends_on: Vec::new(),
                        parent: None,
                        created_at: task_row.created_at,
                        updated_at: task_row.updated_at,
                    },
                    task_row.updated_at,
                ));
            }
            // Join dependencies and parent-child relations in memory (P6 / O21, A07).
            let deps = txn.open_table(TASK_DEPS).context("task_deps table")?;
            for row in deps.iter().context("failed to read task_deps")? {
                let (key, _) = row.context("failed to get task_deps row")?;
                let (task_id, depends_on) = parse_key2(key.value())?;
                if let Some((record, _)) =
                    result.iter_mut().find(|(record, _)| record.id == task_id)
                {
                    record.depends_on.push(depends_on);
                }
            }
            let parents = txn.open_table(TASK_PARENTS).context("task_parents table")?;
            for row in parents.iter().context("failed to read task_parents")? {
                let (task_id, parent) = row.context("failed to get task_parents row")?;
                if let Some((record, _)) = result
                    .iter_mut()
                    .find(|(record, _)| record.id == task_id.value())
                {
                    record.parent = Some(parent.value().to_string());
                }
            }
            let mut records: Vec<TaskSpaceRecord> =
                result.into_iter().map(|(record, _)| record).collect();
            records.sort_by_key(|a| std::cmp::Reverse(a.updated_at));
            Ok(records)
        })
    }

    /// The **only** entry point for committing a task phase transition (FLEET-CONTROL-PLAN P0).
    /// Both the GUI `transition_task_space` and CLI/MCP `update_task` go through here.
    /// The snapshot upsert and the `phase_changed` append to `task_events` happen in one transaction.
    pub fn commit_task_transition(&self, task: &TaskSpaceRecord, payload: &str) -> Result<()> {
        anyhow::ensure!(
            task.kind == SpaceKind::Task,
            "IntegrationSpace does not transition phases: {}",
            task.id
        );
        let task = task.clone();
        let payload = payload.to_string();
        let now = unix_ms();
        self.run(move |db| {
            let txn = db.begin_write().context("task transition begin")?;
            {
                let mut table = txn.open_table(TASK_SPACES).context("task_spaces table")?;
                let mut row = TaskSpaceRow::from_record(&task, now);
                if let Some(existing) = table.get(task.id.as_str()).context("task_spaces get")? {
                    row.created_at = de::<TaskSpaceRow>(existing.value())?.created_at;
                }
                table
                    .insert(task.id.as_str(), json(&row).as_str())
                    .context("failed to upsert task_spaces")?;
                write_task_parent(&txn, &task.id, task.parent.as_deref())?;
                let mut events = txn.open_table(TASK_EVENTS).context("task_events table")?;
                let mut meta = txn.open_table(META).context("meta table")?;
                let id = next_id(&mut meta, "next_event_id")?;
                events
                    .insert(
                        id,
                        json(&TaskEventRow {
                            task_id: task.id.clone(),
                            kind: "phase_changed".to_string(),
                            payload,
                            created_at: now,
                        })
                        .as_str(),
                    )
                    .context("failed to append task event")?;
            }
            txn.commit().context("task transition commit")
        })
    }

    /// Replace all dependencies of a task (P6). An empty vec means no dependencies.
    pub fn set_task_depends(&self, task_id: &str, depends_on: &[String]) -> Result<()> {
        let task_id = task_id.to_string();
        let depends_on = depends_on.to_vec();
        self.run(move |db| {
            let txn = db.begin_write().context("task_deps write")?;
            {
                let mut table = txn.open_table(TASK_DEPS).context("task_deps table")?;
                let prefix = format!("{}\0", task_id).into_bytes();
                let upper = prefix_upper(&prefix);
                let range = match upper.as_deref() {
                    Some(end) => (Bound::Included(prefix.as_slice()), Bound::Excluded(end)),
                    None => (Bound::Included(prefix.as_slice()), Bound::Unbounded),
                };
                let stale: Vec<Vec<u8>> = table
                    .range(range)
                    .context("failed to scan task_deps")?
                    .filter_map(|row| row.ok())
                    .map(|(key, _)| key.value().to_vec())
                    .collect();
                for key in stale {
                    table
                        .remove(key.as_slice())
                        .context("failed to delete task_deps")?;
                }
                for dep in &depends_on {
                    table
                        .insert(key2(&task_id, dep).as_slice(), ())
                        .context("failed to insert task_deps")?;
                }
            }
            txn.commit().context("task_deps commit")
        })
    }

    /// Set or clear a task parent (O21, A07). `None` = no parent (deleting the parent leaves the child, so
    /// use this only when the caller explicitly clears it).
    pub fn set_task_parent(&self, task_id: &str, parent: Option<&str>) -> Result<()> {
        let task_id = task_id.to_string();
        let parent = parent.map(str::to_string);
        self.run(move |db| {
            let txn = db.begin_write().context("task_parents write")?;
            write_task_parent(&txn, &task_id, parent.as_deref())?;
            txn.commit().context("task_parents commit")
        })
    }

    pub fn append_task_event(&self, task_id: &str, kind: &str, payload: &str) -> Result<i64> {
        let (task_id, kind, payload) = (task_id.to_string(), kind.to_string(), payload.to_string());
        let now = unix_ms();
        self.run(move |db| {
            let txn = db.begin_write().context("task_events write")?;
            let id = {
                let mut events = txn.open_table(TASK_EVENTS).context("task_events table")?;
                let mut meta = txn.open_table(META).context("meta table")?;
                let id = next_id(&mut meta, "next_event_id")?;
                events
                    .insert(
                        id,
                        json(&TaskEventRow {
                            task_id,
                            kind,
                            payload,
                            created_at: now,
                        })
                        .as_str(),
                    )
                    .context("failed to append task event")?;
                id
            };
            txn.commit().context("task_events commit")?;
            Ok(id as i64)
        })
    }

    /// Return events across all tasks newer than `since_id`, oldest first (`fleet events` delta read, P5).
    /// Supervisors and CLI remember how far they read by id and receive only the delta.
    pub fn load_task_events_since(
        &self,
        since_id: i64,
        limit: i64,
    ) -> Result<Vec<TaskEventRecord>> {
        let since_id = since_id.max(0) as u64;
        self.run(move |db| {
            let txn = db.begin_read().context("task_events read")?;
            let table = txn.open_table(TASK_EVENTS).context("task_events table")?;
            let mut result = Vec::new();
            for row in table
                .range(since_id + 1..)
                .context("failed to read task_events (delta)")?
            {
                let (id, value) = row.context("failed to get task_events row")?;
                if result.len() as i64 >= limit {
                    break;
                }
                let event: TaskEventRow = de(value.value())?;
                result.push(TaskEventRecord {
                    id: id.value() as i64,
                    task_id: event.task_id,
                    kind: event.kind,
                    payload: event.payload,
                    created_at: event.created_at,
                });
            }
            Ok(result)
        })
    }

    /// Most recent events across all tasks (newest first, newsfeed backfill at startup, P2).
    pub fn load_recent_task_events(&self, limit: i64) -> Result<Vec<TaskEventRecord>> {
        self.run(move |db| {
            let txn = db.begin_read().context("task_events read")?;
            let table = txn.open_table(TASK_EVENTS).context("task_events table")?;
            let mut result = Vec::new();
            for row in table
                .iter()
                .context("failed to read task_events (cross-task)")?
                .rev()
            {
                let (id, value) = row.context("failed to get task_events row")?;
                if result.len() as i64 >= limit {
                    break;
                }
                let event: TaskEventRow = de(value.value())?;
                result.push(TaskEventRecord {
                    id: id.value() as i64,
                    task_id: event.task_id,
                    kind: event.kind,
                    payload: event.payload,
                    created_at: event.created_at,
                });
            }
            Ok(result)
        })
    }

    pub fn load_task_events(&self, task_id: &str) -> Result<Vec<TaskEventRecord>> {
        let task_id = task_id.to_string();
        self.run(move |db| {
            let txn = db.begin_read().context("task_events read")?;
            let table = txn.open_table(TASK_EVENTS).context("task_events table")?;
            // The SQL backend indexed (task_id, id); the scan here is the same class of work at ledger sizes.
            let mut result = Vec::new();
            for row in table.iter().context("failed to read task_events")? {
                let (id, value) = row.context("failed to get task_events row")?;
                let event: TaskEventRow = de(value.value())?;
                if event.task_id == task_id {
                    result.push(TaskEventRecord {
                        id: id.value() as i64,
                        task_id: event.task_id,
                        kind: event.kind,
                        payload: event.payload,
                        created_at: event.created_at,
                    });
                }
            }
            Ok(result)
        })
    }

    // ── Captain cursor and proposals (FLEET §5.3 / §5.5) ──

    /// Sequence number of the ledger tail (0 if empty). A newly appointed repository starts its read position here,
    /// without streaming the entire history to Captain.
    pub fn latest_task_event_id(&self) -> Result<i64> {
        self.run(move |db| {
            let txn = db.begin_read().context("task_events read")?;
            let table = txn.open_table(TASK_EVENTS).context("task_events table")?;
            let latest = table
                .last()
                .context("failed to read task_events tail")?
                .map(|(id, _)| id.value() as i64)
                .unwrap_or(0);
            Ok(latest)
        })
    }

    /// How far Captain has read this repository ledger. `None` = never read.
    pub fn load_captain_cursor(&self, repository_id: &str) -> Result<Option<i64>> {
        let repository_id = repository_id.to_string();
        self.run(move |db| {
            let txn = db.begin_read().context("captain_cursors read")?;
            let table = txn
                .open_table(CAPTAIN_CURSORS)
                .context("captain_cursors table")?;
            let cursor = table
                .get(repository_id.as_str())
                .context("failed to read captain_cursors")?
                .map(|value| value.value() as i64);
            Ok(cursor)
        })
    }

    /// Advance the read position. **Never rewind** (a late old commit would otherwise move the cursor back and
    /// deliver the same event twice).
    pub fn save_captain_cursor(&self, repository_id: &str, last_event_id: i64) -> Result<()> {
        let repository_id = repository_id.to_string();
        self.run(move |db| {
            let txn = db.begin_write().context("captain_cursors write")?;
            {
                let mut table = txn
                    .open_table(CAPTAIN_CURSORS)
                    .context("captain_cursors table")?;
                if let Some(current) = table
                    .get(repository_id.as_str())
                    .context("failed to read captain_cursors")?
                    .map(|value| value.value())
                {
                    if current >= last_event_id.max(0) as u64 {
                        return Ok(());
                    }
                }
                table
                    .insert(repository_id.as_str(), last_event_id.max(0) as u64)
                    .context("failed to save captain_cursors")?;
            }
            txn.commit().context("captain_cursors commit")
        })
    }

    /// Return events attached to tasks and proposals in this repository newer than `since_id`, oldest first.
    /// Material for a single Captain wake message (the caller decides which kinds to pass). `cap` prevents over-reading.
    pub fn load_repository_events_since(
        &self,
        repository_id: &str,
        since_id: i64,
        cap: i64,
    ) -> Result<Vec<RepositoryEvent>> {
        let repository_id = repository_id.to_string();
        let since_id = since_id.max(0) as u64;
        self.run(move |db| {
            let txn = db.begin_read().context("repository ledger read")?;
            // LEFT JOIN task_spaces / captain_proposals by task id, as in the SQL query.
            let mut task_repo: std::collections::HashMap<String, (String, Option<String>)> =
                std::collections::HashMap::new();
            let spaces = txn.open_table(TASK_SPACES).context("task_spaces table")?;
            for row in spaces.iter().context("failed to read task_spaces")? {
                let (id, value) = row.context("failed to get task_spaces row")?;
                let row: TaskSpaceRow = de(value.value())?;
                task_repo.insert(id.value().to_string(), (row.repository_id, Some(row.title)));
            }
            let proposals = txn
                .open_table(CAPTAIN_PROPOSALS)
                .context("captain_proposals table")?;
            for row in proposals
                .iter()
                .context("failed to read captain_proposals")?
            {
                let (id, value) = row.context("failed to get captain_proposals row")?;
                let proposal: ProposalRowData = de(value.value())?;
                task_repo
                    .entry(id.value().to_string())
                    .or_insert((proposal.repository_id, None));
            }
            let events = txn.open_table(TASK_EVENTS).context("task_events table")?;
            let mut result = Vec::new();
            for row in events
                .range(since_id + 1..)
                .context("failed to read repository ledger delta")?
            {
                let (id, value) = row.context("failed to get task_events row")?;
                if result.len() as i64 >= cap {
                    break;
                }
                let event: TaskEventRow = de(value.value())?;
                let Some((repo, title)) = task_repo.get(&event.task_id) else {
                    continue;
                };
                if repo != &repository_id {
                    continue;
                }
                result.push(RepositoryEvent {
                    event: TaskEventRecord {
                        id: id.value() as i64,
                        task_id: event.task_id,
                        kind: event.kind,
                        payload: event.payload,
                        created_at: event.created_at,
                    },
                    title: title.clone(),
                });
            }
            Ok(result)
        })
    }

    /// Save a proposal and append `captain_proposed` to the ledger (one transaction).
    pub fn insert_captain_proposal(&self, proposal: &CaptainProposalRecord) -> Result<()> {
        let proposal = proposal.clone();
        self.run(move |db| {
            let txn = db.begin_write().context("proposal begin")?;
            {
                let mut table = txn
                    .open_table(CAPTAIN_PROPOSALS)
                    .context("captain_proposals table")?;
                table
                    .insert(
                        proposal.id.as_str(),
                        json(&ProposalRowData::from_record(&proposal)).as_str(),
                    )
                    .context("failed to insert captain_proposals")?;
                let mut events = txn.open_table(TASK_EVENTS).context("task_events table")?;
                let mut meta = txn.open_table(META).context("meta table")?;
                let id = next_id(&mut meta, "next_event_id")?;
                events
                    .insert(
                        id,
                        json(&TaskEventRow {
                            task_id: proposal.id.clone(),
                            kind: "captain_proposed".to_string(),
                            payload: proposal.tasks.clone(),
                            created_at: proposal.created_at,
                        })
                        .as_str(),
                    )
                    .context("failed to append captain_proposed")?;
            }
            txn.commit().context("proposal commit")
        })
    }

    /// Undecided proposals (oldest first), restored as needing attention at startup.
    pub fn load_pending_captain_proposals(&self) -> Result<Vec<CaptainProposalRecord>> {
        self.run(move |db| {
            let txn = db.begin_read().context("captain_proposals read")?;
            let table = txn
                .open_table(CAPTAIN_PROPOSALS)
                .context("captain_proposals table")?;
            let mut result = Vec::new();
            for row in table.iter().context("failed to read captain_proposals")? {
                let (id, value) = row.context("failed to get captain_proposals row")?;
                let proposal: ProposalRowData = de(value.value())?;
                if proposal.status != ProposalStatus::Pending.as_str() {
                    continue;
                }
                result.push(CaptainProposalRecord {
                    id: id.value().to_string(),
                    repository_id: proposal.repository_id,
                    root: PathBuf::from(proposal.root),
                    note: proposal.note,
                    tasks: proposal.tasks,
                    status: ProposalStatus::Pending,
                    outcome: proposal.outcome,
                    created_at: proposal.created_at,
                    resolved_at: proposal.resolved_at,
                });
            }
            result.sort_by_key(|proposal| proposal.created_at);
            Ok(result)
        })
    }

    /// Decide a proposal (approve / reject). Append `proposal_approved` / `proposal_rejected` to the ledger and return its sequence number.
    /// Error if an already-decided proposal is decided again (prevents duplicate worktrees from double-clicks or races with another window).
    /// On approval, write waiting execution records for the rows to create (`rows` = positions in the proposal `tasks`) **in the same transaction**,
    /// so a crash right after committing approval still leaves the rows recorded (R09).
    pub fn resolve_captain_proposal(
        &self,
        id: &str,
        status: ProposalStatus,
        outcome: &str,
        rows: &[usize],
    ) -> Result<i64> {
        anyhow::ensure!(
            status != ProposalStatus::Pending,
            "cannot revert to pending"
        );
        anyhow::ensure!(
            status == ProposalStatus::Approved || rows.is_empty(),
            "a rejected proposal has no rows to create"
        );
        let (id, outcome) = (id.to_string(), outcome.to_string());
        let rows = rows.to_vec();
        let now = unix_ms();
        self.run(move |db| {
            let txn = db.begin_write().context("proposal resolve begin")?;
            let event_id = {
                let mut table = txn
                    .open_table(CAPTAIN_PROPOSALS)
                    .context("captain_proposals table")?;
                let mut proposal: ProposalRowData = {
                    let Some(existing) = table
                        .get(id.as_str())
                        .context("failed to read captain_proposals")?
                    else {
                        return Err(anyhow::Error::new(ProposalNotPending {
                            id: id.clone(),
                            missing: true,
                        }));
                    };
                    de(existing.value())?
                };
                if proposal.status != ProposalStatus::Pending.as_str() {
                    return Err(anyhow::Error::new(ProposalNotPending {
                        id: id.clone(),
                        missing: false,
                    }));
                }
                proposal.status = status.as_str().to_string();
                proposal.outcome = Some(outcome.clone());
                proposal.resolved_at = Some(now);
                table
                    .insert(id.as_str(), json(&proposal).as_str())
                    .context("failed to update captain_proposals")?;
                if status == ProposalStatus::Approved {
                    let mut records = txn
                        .open_table(CAPTAIN_PROPOSAL_ROWS)
                        .context("captain_proposal_rows table")?;
                    for row in &rows {
                        let record = ProposalRowRecord::waiting(&id, *row);
                        records
                            .insert(
                                key2_num(&id, *row as u64).as_slice(),
                                json(&ProposalRowRec::from_record(&record, now)).as_str(),
                            )
                            .context("failed to insert captain_proposal_rows")?;
                    }
                }
                let kind = match status {
                    ProposalStatus::Approved => "proposal_approved",
                    _ => "proposal_rejected",
                };
                let mut events = txn.open_table(TASK_EVENTS).context("task_events table")?;
                let mut meta = txn.open_table(META).context("meta table")?;
                let event_id = next_id(&mut meta, "next_event_id")?;
                events
                    .insert(
                        event_id,
                        json(&TaskEventRow {
                            task_id: id.clone(),
                            kind: kind.to_string(),
                            payload: outcome,
                            created_at: now,
                        })
                        .as_str(),
                    )
                    .context("failed to append proposal decision")?;
                event_id
            };
            txn.commit().context("proposal resolve commit")?;
            Ok(event_id as i64)
        })
    }

    /// Ids of tasks that have an event of a given kind (no duplicates). `captain_task` = a task created by approving a proposal (`⚑` attribution).
    pub fn load_task_ids_with_event(&self, kind: &str) -> Result<Vec<String>> {
        let kind = kind.to_string();
        self.run(move |db| {
            let txn = db.begin_read().context("task_events read")?;
            let table = txn.open_table(TASK_EVENTS).context("task_events table")?;
            let mut seen = std::collections::BTreeSet::new();
            for row in table
                .iter()
                .context("failed to read task_events (by kind)")?
            {
                let (_, value) = row.context("failed to get task_events row")?;
                let event: TaskEventRow = de(value.value())?;
                if event.kind == kind {
                    seen.insert(event.task_id);
                }
            }
            Ok(seen.into_iter().collect())
        })
    }
}

/// Write or clear a task parent inside an open write transaction (shared by upsert and explicit setter).
pub(crate) fn write_task_parent(
    txn: &redb::WriteTransaction,
    task_id: &str,
    parent: Option<&str>,
) -> Result<()> {
    let mut table = txn.open_table(TASK_PARENTS).context("task_parents table")?;
    match parent {
        Some(parent) => table
            .insert(task_id, parent)
            .context("failed to write task_parents")?,
        None => table
            .remove(task_id)
            .context("failed to delete task_parents")?,
    };
    Ok(())
}
