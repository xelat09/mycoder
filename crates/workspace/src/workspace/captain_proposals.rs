//! Captain's breakdown proposal (FLEET §5.5) — **worktree and branches are cut only as long as they are approved by humans**.
//!
//! For Captain, just output "I want to divide this N into books" in `fleet_propose_tasks` (MCP for Captain, §5.8).
//! worktree is not created. Place the draft on DB (`captain_proposals`) and play one **breakdown proposal card** on action-needed.
//! Cut only the lines marked by humans + in the same way as Task (line under creation of `task_creation.rs`, cancel, redo).
//! Judgment is accumulated on ledger (`proposal_approved` / `proposal_rejected`) and causes Captain (§5.3).
//!
//! What I learned from the experiment (JOURNAL 2026-09-24): Captain cuts worktree without hesitation even if there is a single typographical error.
//! mycoder itself runs the initial build of GPUI for each one, so it becomes gate, which is most effective if approved before cutting.
//!
//! **Approved lines continue beyond the end** (UX-CODE-REVIEW R09 condition 1): Execution record for each line
//! (DB `captain_proposal_rows`·Waiting / Creating / Successful / Failed / Abandoned + stage) in the same transaction as the approval,
//! Proceed to write **before** the stage (worktree, preparation, registration of Task, activation of person in charge, sending delegation message). DB and git are one
//! Since it cannot be made into a transaction, write the branch name and location of worktree before creating it, and use the existing one when redoing.
//! (Do not make two lines on the same line). To register Task, write a line record of ledger (Task, transition, `⚑` attribution) in one transaction.
//! At startup, unfinished lines are simply returned to the sidebar as "interrupted row", and **does not continue automatically** (just after starting
//! (does not wake the agent). Only the rows where the person presses "Resume" will continue from the recorded row.

use super::fleet_view::FanoutTask;
use super::task_creation::{CreatedWorktree, CreationStage};
use crate::workspace::*;
use anyhow::Context as _;
use storage::{ProposalRowRecord, ProposalRowStatus, ProposalRowStep};

/// A tool issued by MCP (`mycoder mcp --captain`) for Captain. **I will not list anything other than this, and I will decline even if I am called**.
/// The permission decision in the seating arrangement (§5.8) is also checked using this name (one table has the dual checkpoints of MCP and permission).
///
/// Items not to be issued: `write_file` (not written), `fleet_create_task` (cut mycoder after approval),
/// `fleet_update_task` (phase will be reported by the person in charge)·`fleet_wait_task` (block the seats·Results will be sent by notification)·
/// `fleet_integrate_task` (human gate).
pub const CAPTAIN_MCP_TOOLS: &[&str] = &[
    "fleet_list_tasks",
    "fleet_digest",
    "fleet_events",
    "fleet_propose_tasks",
    "fleet_spawn_agent",
    "fleet_send",
    "fleet_set_depends",
    "fleet_review_task",
    "fleet_recommend",
    "list_files",
    "read_file",
    "search",
    "git_status",
];

/// Tools to be given only to the Captain seat (normal `mycoder mcp` = not shown to the Full edition, and refused even if invited).
/// `fleet_recommend`'s recommendation will appear on the action-needed card as "✳ Captain:", so the person in charge will respond to your approval request.
/// Do not give the path of adding assessment in the name of Captain as a tool (FLEET §5.5).
pub const CAPTAIN_ONLY_MCP_TOOLS: &[&str] = &["fleet_recommend"];

/// Maximum number of lines that can appear in a proposal. More than that is too much division (research conclusion: too much division slows down the process due to sequential dependence).
pub const MAX_PROPOSED_TASKS: usize = 6;

/// breakdown 1 line of proposal = 1 line of Task you want to cut. Purpose and completion conditions are **required** (Delegation statement type/research P1).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ProposedTask {
    pub title: String,
    pub goal: String,
    pub done_when: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<String>,
    /// Display name of the assigned agent (omitted = default agent).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
}

/// Check the arguments of `fleet_propose_tasks`. The return value is `(rows, reason for the breakdown)`.
/// The error statement is returned to Captain as is (make it a statement that tells you what needs to be fixed).
pub fn validate_proposed_tasks(
    arguments: &serde_json::Value,
) -> Result<(Vec<ProposedTask>, Option<String>), String> {
    let Some(items) = arguments.get("tasks").and_then(serde_json::Value::as_array) else {
        return Err(i18n::t!("captain.proposal_err_tasks"));
    };
    if items.is_empty() {
        return Err(i18n::t!("captain.proposal_err_tasks"));
    }
    if items.len() > MAX_PROPOSED_TASKS {
        return Err(i18n::t!("captain.proposal_err_too_many", "max" => MAX_PROPOSED_TASKS));
    }
    let text = |item: &serde_json::Value, key: &str| {
        item.get(key)
            .and_then(serde_json::Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_string)
    };
    let mut tasks = Vec::with_capacity(items.len());
    for (index, item) in items.iter().enumerate() {
        let row = index + 1;
        let required = |key: &str| {
            text(item, key)
                .ok_or_else(|| i18n::t!("captain.proposal_err_field", "row" => row, "field" => key))
        };
        let title = required("title")?;
        let goal = required("goal")?;
        let done_when = required("done_when")?;
        let agent = match text(item, "agent") {
            None => None,
            Some(raw) => Some(resolve_agent_label(&raw).ok_or_else(|| {
                i18n::t!(
                    "captain.proposal_err_agent",
                    "row" => row,
                    "agent" => &raw,
                    "known" => acp_client::AGENTS.iter().map(|kind| kind.label).collect::<Vec<_>>().join(", ")
                )
            })?),
        };
        tasks.push(ProposedTask {
            title,
            goal,
            done_when,
            scope: text(item, "scope"),
            agent,
        });
    }
    let note = arguments
        .get("note")
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|note| !note.is_empty())
        .map(str::to_string);
    Ok((tasks, note))
}

/// Convert agent specifications to display name (display name / id / case sensitive). If unknown, `None`.
fn resolve_agent_label(raw: &str) -> Option<String> {
    let wanted = raw.trim().to_lowercase();
    acp_client::AGENTS
        .iter()
        .find(|kind| kind.label.to_lowercase() == wanted || kind.id == wanted)
        .map(|kind| kind.label.to_string())
}

/// Breakdown proposal id (`proposal-<ms>-<sequence>`). Since it is also stored in the ledger's `task_id` column, use a prefix that does not conflict with Task ids.
pub fn new_proposal_id() -> String {
    static COUNTER: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let serial = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    format!(
        "proposal-{:x}-{:x}{serial:x}",
        now_unix_ms(),
        std::process::id()
    )
}

fn now_unix_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_millis() as i64)
        .unwrap_or(0)
}

/// When you can't leave the judgment on DB, do you return the card breakdown proposal (R09)? If DB fails, return it (since nothing was cut)
/// (You can press it again). The idea ([`storage::ProposalNotPending`]) that was decided by another window first and is not in DB will not be returned (even if you press it again)
/// Do not leave any cards that cannot be judged).
fn card_survives_failed_resolve(error: &anyhow::Error) -> bool {
    error
        .downcast_ref::<storage::ProposalNotPending>()
        .is_none()
}

/// Make the approved line the first instruction to the person in charge. **The first line is the title** (+ Create the Task name and branch name from the first line, just like Task).
pub(crate) fn delegation_prompt(task: &ProposedTask) -> String {
    let mut prompt = i18n::t!(
        "captain.delegation",
        "title" => &task.title,
        "goal" => &task.goal,
        "done_when" => &task.done_when,
    );
    if let Some(scope) = &task.scope {
        prompt.push('\n');
        prompt.push_str(&i18n::t!("captain.delegation_scope", "scope" => scope));
    }
    prompt
}

/// breakdown proposal displayed on the screen (line of DB + deciphered line + mark for each line).
pub(crate) struct CaptainProposal {
    pub(crate) record: storage::CaptainProposalRecord,
    pub(crate) tasks: Vec<ProposedTask>,
    /// Marks for each line (default is all true). The deleted lines will not be cut even if you approve them.
    pub(crate) selected: Vec<bool>,
}

impl CaptainProposal {
    /// Assemble from the line DB. If `tasks` is unreadable, don't throw it away, mark it as an error (don't erase it silently).
    pub(crate) fn from_record(record: storage::CaptainProposalRecord) -> anyhow::Result<Self> {
        let tasks: Vec<ProposedTask> = serde_json::from_str(&record.tasks)
            .with_context(|| format!("Can't read line breakdown proposal {}", record.id))?;
        let selected = vec![true; tasks.len()];
        Ok(Self {
            record,
            tasks,
            selected,
        })
    }

    pub(crate) fn chosen_count(&self) -> usize {
        self.selected.iter().filter(|selected| **selected).count()
    }
}

/// breakdown 1 line of proposal (draft id + line number). Execution record key (R09).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct ProposalRowKey {
    pub(crate) proposal_id: String,
    pub(crate) row: usize,
}

impl ProposalRowKey {
    pub(crate) fn of(record: &ProposalRowRecord) -> Self {
        Self {
            proposal_id: record.proposal_id.clone(),
            row: record.row,
        }
    }
}

/// Line break (where mycoder can fall). Stop the test here and check that you can restart from the remaining records and git.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RowCheckpoint {
    /// Before touching the line (the line immediately after confirming approval is here).
    Start,
    /// Immediately after writing a record for a tier (that tier hasn't done anything yet).
    Recorded(ProposalRowStep),
    /// Immediately after completing a dan (before writing the record for the next dan).
    Done(ProposalRowStep),
}

/// The line breakdown proposal that is currently running (shared in all windows of this startup). Do not move the same row in two windows at the same time. The process
/// If it falls, it disappears, so lines that do not end with DB at startup are not moving in any window (=interrupted row).
#[derive(Default)]
struct RunningProposalRows(std::collections::HashSet<ProposalRowKey>);

impl gpui::Global for RunningProposalRows {}

/// interrupted row "Where did you stop?" in the second row.
pub(crate) fn interrupted_step_label(record: &ProposalRowRecord) -> String {
    i18n::t!(interrupted_step_key(record))
}

/// i18n key of [`interrupted_step_label`] (distinguishes columns regardless of display language).
fn interrupted_step_key(record: &ProposalRowRecord) -> &'static str {
    // Lines that stopped before deciding on a name haven't created anything yet.
    if record.status == ProposalRowStatus::Waiting || record.branch.is_none() {
        return "fleet.creating_step_waiting";
    }
    match record.step {
        ProposalRowStep::Worktree => "fleet.creating_step_worktree",
        ProposalRowStep::Setup => "fleet.creating_step_setup",
        ProposalRowStep::Register => "fleet.creating_step_register",
        ProposalRowStep::Spawn => "fleet.creating_step_spawn",
        ProposalRowStep::Send => "fleet.creating_step_send",
    }
}

/// "Resume"/"Redo" explanation. Where did it stop at the beginning? (For the line that could not be created, the full reason why = Only the first line appears in the line,
/// There is no toast after restarting), and the branch name decided at the end (use/create that name worktree).
pub(crate) fn resume_tip(record: &ProposalRowRecord, interrupted: bool) -> String {
    let (status, tip) = if interrupted {
        let tip = if record.step == ProposalRowStep::Send {
            i18n::t!("fleet.creating_resume_send_tip")
        } else {
            i18n::t!("fleet.creating_resume_tip")
        };
        (
            i18n::t!("fleet.creating_interrupted", "step" => interrupted_step_label(record)),
            tip,
        )
    } else {
        (
            record.reason.clone().unwrap_or_default(),
            i18n::t!("fleet.creating_proposal_retry_tip"),
        )
    };
    let mut lines = vec![status.trim().to_string(), tip];
    if let Some(branch) = &record.branch {
        lines.push(format!("⎇ {branch}"));
    }
    lines.retain(|line| !line.is_empty());
    lines.join("\n")
}

/// How to display rows that are not moving: For rows that could not be created, "Could not create: 1st line of reason + retry", for other rows (wait/
/// (Stopped while creating) is "interrupted + Resume".
fn resting_stage(record: &ProposalRowRecord) -> CreationStage {
    match record.status {
        ProposalRowStatus::Failed => CreationStage::Failed(SharedString::from(
            record
                .reason
                .as_deref()
                .and_then(|reason| reason.lines().next())
                .unwrap_or("")
                .trim()
                .to_string(),
        )),
        _ => CreationStage::Interrupted,
    }
}

/// Is there at least one person's utterance in the conversation (the delegation message was received and saved in the previous startup/the person wrote it first)? restored
/// Since the thread does not have `last_prompt`, we will look at the utterances of the person transcript (`▸`).
fn has_human_message(panel: &AgentPanel) -> bool {
    (0..)
        .map_while(|thread| panel.thread_id(thread).map(|_| thread))
        .any(|thread| {
            panel
                .transcript_lines(thread, usize::MAX)
                .iter()
                .any(|(bullet, _)| bullet.as_ref() == "▸")
        })
}

/// breakdown "How to cut" when treating the line proposal as the line being created + Task (from the title to the branch name and the agent in charge).
fn proposal_fanout_task(task: &ProposedTask) -> FanoutTask {
    FanoutTask {
        slug_source: task.title.clone(),
        branch: None,
        agent: task.agent.clone(),
        title_suffix: None,
    }
}

/// One common ingredient for moving rows (where to merge and DB).
struct RowRun {
    host: Arc<dyn host::Host>,
    root: PathBuf,
    repository_key: String,
    storage: Option<storage::Storage>,
}

/// Contents of one row (taken from the row being created/used in the next row even after removing the row).
struct RowJob {
    record: ProposalRowRecord,
    prompt: String,
    task: FanoutTask,
}

impl Workspace {
    /// breakdown Add proposal to the screen (`propose_tasks` of IPC and restore at startup). The same id will not overlap.
    pub(crate) fn add_captain_proposal(
        &mut self,
        proposal: CaptainProposal,
        cx: &mut Context<Self>,
    ) {
        if self
            .chrome
            .captain_proposals
            .iter()
            .any(|existing| existing.record.id == proposal.record.id)
        {
            return;
        }
        self.chrome.captain_proposals.push(proposal);
        cx.notify();
    }

    /// At startup: breakdown proposal that has not been judged, Task (`⚑` attribution) made from breakdown proposal, and unfinished lines of the approved plan.
    /// Return (interrupted row·R09) from DB. It only moves the line back, but doesn't continue (it doesn't create anything until the person presses "Resume").
    pub(crate) fn restore_captain_proposals(&mut self, cx: &mut Context<Self>) {
        let Some(storage) = self.persistence.storage.clone() else {
            return;
        };
        cx.spawn(async move |workspace, cx| {
            let loaded = cx
                .background_executor()
                .spawn(async move {
                    let proposals = storage.load_pending_captain_proposals();
                    let origins = storage.load_task_ids_with_event(CAPTAIN_TASK_EVENT);
                    let rows = storage.load_open_proposal_rows();
                    (proposals, origins, rows)
                })
                .await;
            let (proposals, origins, rows) = loaded;
            let _ = workspace.update(cx, |workspace, cx| {
                match rows {
                    Ok(rows) => workspace.restore_proposal_rows(rows, cx),
                    Err(error) => eprintln!(
                        "breakdown proposal's interrupted row cannot be restored: {error:#}"
                    ),
                }
                match proposals {
                    Ok(records) => {
                        for record in records {
                            match CaptainProposal::from_record(record) {
                                Ok(proposal) => workspace.add_captain_proposal(proposal, cx),
                                Err(error) => eprintln!("{error:#}"),
                            }
                        }
                    }
                    Err(error) => eprintln!("breakdown proposal cannot be restored: {error:#}"),
                }
                match origins {
                    Ok(ids) => {
                        for slot in &mut workspace.project_sessions.projects {
                            if ids.iter().any(|id| id == slot.task_space.id.as_str()) {
                                slot.task_space.captain_origin = true;
                            }
                        }
                    }
                    Err(error) => eprintln!("⚑ Unable to restore attribution: {error:#}"),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// breakdown proposal Toggle the row markings on the card.
    pub(crate) fn toggle_proposal_row(
        &mut self,
        proposal_id: &str,
        row: usize,
        cx: &mut Context<Self>,
    ) {
        if let Some(selected) = self
            .chrome
            .captain_proposals
            .iter_mut()
            .find(|proposal| proposal.record.id == proposal_id)
            .and_then(|proposal| proposal.selected.get_mut(row))
        {
            *selected = !*selected;
            cx.notify();
        }
    }

    /// Approval: Cut only the marked line branch and worktree. If there are 0 marks, it is the same as rejection.
    /// Confirm the judgment with DB first and then cut (do not cut worktree twice due to double press or conflict with another window).
    /// The execution record of the line to be cut is placed in the same transaction as the judgment (even if it fails immediately after approval, the line to be cut remains - R09).
    pub(crate) fn approve_captain_proposal(&mut self, proposal_id: &str, cx: &mut Context<Self>) {
        let Some(position) = self
            .chrome
            .captain_proposals
            .iter()
            .position(|proposal| proposal.record.id == proposal_id)
        else {
            return;
        };
        if self.chrome.captain_proposals[position].chosen_count() == 0 {
            self.reject_captain_proposal(proposal_id, cx);
            return;
        }
        let proposal = self.chrome.captain_proposals.remove(position);
        let mut chosen = Vec::new();
        let mut skipped = Vec::new();
        for (row, (task, selected)) in proposal
            .tasks
            .iter()
            .zip(proposal.selected.iter().copied())
            .enumerate()
        {
            if selected {
                chosen.push((row, task.clone()));
            } else {
                skipped.push(task.title.clone());
            }
        }
        let outcome = serde_json::json!({
            "approved": chosen.iter().map(|(_, task)| task.title.as_str()).collect::<Vec<_>>(),
            "skipped": skipped,
        })
        .to_string();
        self.resolve_proposal(
            proposal,
            storage::ProposalStatus::Approved,
            outcome,
            chosen,
            cx,
        );
    }

    /// Rejected: Create nothing.
    pub(crate) fn reject_captain_proposal(&mut self, proposal_id: &str, cx: &mut Context<Self>) {
        let Some(position) = self
            .chrome
            .captain_proposals
            .iter()
            .position(|proposal| proposal.record.id == proposal_id)
        else {
            return;
        };
        let proposal = self.chrome.captain_proposals.remove(position);
        let outcome = serde_json::json!({
            "rejected": proposal.tasks.iter().map(|task| task.title.as_str()).collect::<Vec<_>>(),
        })
        .to_string();
        self.resolve_proposal(
            proposal,
            storage::ProposalStatus::Rejected,
            outcome,
            Vec::new(),
            cx,
        );
    }

    /// Confirm the judgment to DB, and if approved, start cutting the marked line (`chosen` = position and line in the draft).
    fn resolve_proposal(
        &mut self,
        proposal: CaptainProposal,
        status: storage::ProposalStatus,
        outcome: String,
        chosen: Vec<(usize, ProposedTask)>,
        cx: &mut Context<Self>,
    ) {
        let repository = proposal.record.repository_id.clone();
        let proposal_id = proposal.record.id.clone();
        let rows: Vec<usize> = chosen.iter().map(|(row, _)| *row).collect();
        let Some(storage) = self.persistence.storage.clone() else {
            // There is no save destination (for tests, etc.): Judge only on the screen (do not write line records).
            self.start_proposal_rows(&repository, &proposal_id, chosen, cx);
            cx.notify();
            return;
        };
        cx.notify();
        cx.spawn(async move |workspace, cx| {
            let id_for_resolve = proposal_id.clone();
            let resolved = cx
                .background_executor()
                .spawn(async move {
                    storage.resolve_captain_proposal(&id_for_resolve, status, &outcome, &rows)
                })
                .await;
            // Err = The window closed while I was waiting. If the record of judgment and line remains in DB, interrupted row will be displayed on the next startup.
            // Returns as (R09).
            workspace
                .update(cx, |workspace, cx| match resolved {
                    Ok(_) => {
                        workspace.start_proposal_rows(&repository, &proposal_id, chosen, cx);
                        workspace.request_captain_wake(&repository, cx);
                    }
                    Err(error) => {
                        // Failed to leave judgment (DB failure): Return the card with the seal (R09/Can be pressed again. Nothing was cut).
                        if card_survives_failed_resolve(&error) {
                            workspace.add_captain_proposal(proposal, cx);
                        }
                        let accent = workspace.accent();
                        workspace.push_toast(
                            SharedString::from(i18n::t!("captain.proposal_err_resolve", "detail" => format!("{error:#}"))),
                            accent,
                            cx,
                        );
                    }
                })
                .ok();
        })
        .detach();
    }

    /// Output the approved line in the same line as + Task and cut it in order (preparation script, start of person in charge, first instruction).
    /// If the integration target is not open, the row will be left as interrupted row (the record will remain in standby mode and can be resumed after opening).
    fn start_proposal_rows(
        &mut self,
        repository: &str,
        proposal_id: &str,
        chosen: Vec<(usize, ProposedTask)>,
        cx: &mut Context<Self>,
    ) {
        if chosen.is_empty() {
            return;
        }
        let integration = self.integration_slot_for(repository);
        let ids: Vec<u64> = chosen
            .iter()
            .map(|(row, task)| {
                let stage = match integration {
                    None => CreationStage::Interrupted,
                    Some(_) => CreationStage::Waiting,
                };
                self.begin_proposal_row(
                    repository,
                    &delegation_prompt(task),
                    proposal_fanout_task(task),
                    ProposalRowRecord::waiting(proposal_id, *row),
                    stage,
                )
            })
            .collect();
        let Some(integration) = integration else {
            let accent = self.accent();
            self.push_toast(
                SharedString::from(i18n::t!("captain.proposal_err_no_integration")),
                accent,
                cx,
            );
            cx.notify();
            return;
        };
        self.run_proposal_rows(integration, ids, true, cx);
    }

    /// breakdown proposal is output as a line being created (approval/restore at startup/resubmit the line that could not be created).
    fn begin_proposal_row(
        &mut self,
        repository_key: &str,
        prompt: &str,
        task: FanoutTask,
        record: ProposalRowRecord,
        stage: CreationStage,
    ) -> u64 {
        let id = self.begin_task_creation(
            repository_key,
            prompt,
            &project::TaskStart::default(),
            task,
            stage,
        );
        if let Some(creation) = self
            .chrome
            .task_creations
            .iter_mut()
            .find(|creation| creation.id == id)
        {
            creation.proposal_row = Some(record);
        }
        id
    }

    /// Create lines breakdown proposal in order (common for approval/resumption/R09). `ids` is id of the row being created. For each line, write the record for each column, then**
    /// It moves forward, so even if you fall midway through, you can continue from that step. Don't let failure of one line stop you from doing the rest. `sync_base` = integration target first
    /// Fast forward to upstream (when there is a line before creating worktree). Don't steal the stage (not fan-out).
    fn run_proposal_rows(
        &mut self,
        integration_index: usize,
        ids: Vec<u64>,
        sync_base: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(slot) = self.project_sessions.projects.get(integration_index) else {
            return;
        };
        let run = RowRun {
            host: slot.worktree.host().clone(),
            root: slot.worktree.root().to_path_buf(),
            repository_key: slot.repository_key().to_string(),
            storage: self.persistence.storage.clone(),
        };
        let rows: Vec<(u64, Option<ProposalRowKey>)> = ids
            .iter()
            .map(|id| {
                let key = self
                    .chrome
                    .task_creations
                    .iter()
                    .find(|creation| creation.id == *id)
                    .and_then(|creation| creation.proposal_row.as_ref())
                    .map(ProposalRowKey::of);
                (*id, key)
            })
            .collect();
        cx.default_global::<RunningProposalRows>()
            .0
            .extend(rows.iter().filter_map(|(_, key)| key.clone()));
        let turn = super::task_creation::creation_turn(&run.repository_key, cx);
        cx.notify();
        cx.spawn(async move |workspace, cx| {
            // Wait until the previous round (+ Task, breakdown proposal line) of the same repository is finished (the line remains "Waiting for your turn...").
            let _turn = turn.lock().await;
            let mut finished = 0;
            let ran =
                drive_proposal_rows(&workspace, &run, &rows, sync_base, &mut finished, cx).await;
            // I will also let go of the line that this episode did not end with (I stopped it because the window closed/fallen).
            cx.update(|cx| {
                let running = &mut cx.default_global::<RunningProposalRows>().0;
                for key in rows
                    .iter()
                    .skip(finished)
                    .filter_map(|(_, key)| key.as_ref())
                {
                    running.remove(key);
                }
            });
            if let Err(error) = ran {
                eprintln!(
                    "breakdown proposal line stopped here (continued can be resumed as interrupted row): {error:#}"
                );
            }
        })
        .detach();
    }

    /// interrupted "Restart" of row/"Redo" of lines that could not be created (R09): reload the current record of DB, and then continue from that stage.
    /// (Do not move lines that were completed or closed by another window as they were at startup.)
    pub(crate) fn resume_proposal_row(&mut self, id: u64, cx: &mut Context<Self>) {
        let Some(creation) = self
            .chrome
            .task_creations
            .iter()
            .find(|creation| creation.id == id)
        else {
            return;
        };
        let Some(record) = creation.proposal_row.clone() else {
            return;
        };
        if !matches!(
            creation.stage,
            CreationStage::Interrupted | CreationStage::Failed(_)
        ) {
            return;
        }
        let previous_stage = creation.stage.clone();
        let repository_key = creation.repository_key.clone();
        let key = ProposalRowKey::of(&record);
        if self.integration_slot_for(&repository_key).is_none() {
            let accent = self.accent();
            self.push_toast(
                SharedString::from(i18n::t!("captain.proposal_err_no_integration")),
                accent,
                cx,
            );
            return;
        }
        if !cx
            .default_global::<RunningProposalRows>()
            .0
            .insert(key.clone())
        {
            // Another window is driving this line.
            self.remove_task_creation(id, cx);
            let accent = self.accent();
            self.push_toast(
                SharedString::from(i18n::t!("fleet.creating_proposal_running_elsewhere")),
                accent,
                cx,
            );
            return;
        }
        self.set_creation_stage(id, CreationStage::Waiting, cx);
        let Some(storage) = self.persistence.storage.clone() else {
            self.start_resumed_proposal_row(id, record, cx);
            return;
        };
        cx.spawn(async move |workspace, cx| {
            let fresh = {
                let key = key.clone();
                cx.background_executor()
                    .spawn(async move { storage.load_proposal_row(&key.proposal_id, key.row) })
                    .await
            };
            let updated = workspace.update(cx, |workspace, cx| match fresh {
                Ok(Some(fresh)) if fresh.status.is_open() => {
                    workspace.start_resumed_proposal_row(id, fresh, cx)
                }
                Ok(_) => {
                    // Lines that you have finished/stopped creating in another window (the record is closed).
                    workspace.release_proposal_row(&key, cx);
                    workspace.remove_task_creation(id, cx);
                    let accent = workspace.accent();
                    workspace.push_toast(
                        SharedString::from(i18n::t!("fleet.creating_proposal_done_elsewhere")),
                        accent,
                        cx,
                    );
                }
                Err(error) => {
                    workspace.release_proposal_row(&key, cx);
                    workspace.set_creation_stage(id, previous_stage, cx);
                    let accent = workspace.accent();
                    workspace.push_toast(SharedString::from(format!("{error:#}")), accent, cx);
                }
            });
            if updated.is_err() {
                // The window closed while I was reading.
                cx.update(|cx| {
                    cx.default_global::<RunningProposalRows>().0.remove(&key);
                });
            }
        })
        .detach();
    }

    /// Move the line by recording reload (do not move the line that you stopped while reading).
    fn start_resumed_proposal_row(
        &mut self,
        id: u64,
        record: ProposalRowRecord,
        cx: &mut Context<Self>,
    ) {
        let key = ProposalRowKey::of(&record);
        let Some(creation) = self
            .chrome
            .task_creations
            .iter_mut()
            .find(|creation| creation.id == id)
        else {
            self.release_proposal_row(&key, cx);
            return;
        };
        // If it is a line before creating worktree, make the integration destination the latest as with + Task and then cut it.
        let sync_base = record.step == ProposalRowStep::Worktree;
        let resting = resting_stage(&record);
        creation.proposal_row = Some(record);
        let repository_key = creation.repository_key.clone();
        let Some(integration) = self.integration_slot_for(&repository_key) else {
            self.release_proposal_row(&key, cx);
            self.set_creation_stage(id, resting, cx);
            return;
        };
        self.run_proposal_rows(integration, vec![id], sync_base, cx);
    }

    fn release_proposal_row(&mut self, key: &ProposalRowKey, cx: &mut Context<Self>) {
        cx.default_global::<RunningProposalRows>().0.remove(key);
    }

    fn set_creation_stage(&mut self, id: u64, stage: CreationStage, cx: &mut Context<Self>) {
        if let Some(creation) = self
            .chrome
            .task_creations
            .iter_mut()
            .find(|creation| creation.id == id)
        {
            creation.stage = stage;
            cx.notify();
        }
    }

    /// Remove the line being created (if any).
    fn remove_task_creation(&mut self, id: u64, cx: &mut Context<Self>) {
        let before = self.chrome.task_creations.len();
        self.chrome
            .task_creations
            .retain(|creation| creation.id != id);
        if self.chrome.task_creations.len() != before {
            cx.notify();
        }
    }

    /// Stopped the line (closed record, if not finished yet). worktree and Task that were created will not be deleted.
    pub(crate) fn close_proposal_row(
        &mut self,
        record: &ProposalRowRecord,
        cx: &mut Context<Self>,
    ) {
        let Some(storage) = self.persistence.storage.clone() else {
            return;
        };
        let (proposal_id, row) = (record.proposal_id.clone(), record.row);
        cx.background_executor()
            .spawn(async move {
                if let Err(error) = storage.discard_proposal_row(&proposal_id, row) {
                    eprintln!("breakdown proposal row cannot be closed: {error:#}");
                }
            })
            .detach();
    }

    /// Sent the mandate statement that was held back due to a failure in preparation ("Redo preparation"/"Skip preparation and start"): The line was successful (R09).
    pub(crate) fn finish_held_proposal_row(&mut self, space: &SpaceId, cx: &mut Context<Self>) {
        let Some(mut record) = self.chrome.held_proposal_rows.remove(space) else {
            return;
        };
        let Some(storage) = self.persistence.storage.clone() else {
            return;
        };
        record.status = ProposalRowStatus::Succeeded;
        record.reason = None;
        cx.background_executor()
            .spawn(async move {
                if let Err(error) = storage.save_proposal_row(&record) {
                    eprintln!("breakdown Unable to record success for row proposal: {error:#}");
                }
            })
            .detach();
    }

    /// Task was changed to cleanup (archived) and worktree was deleted: Close the breakdown proposal line of Task. Mandate due to failure in preparation
    /// The line that I was holding back and the line that was output as interrupted row (on the next startup, ``Restart'' does not reopen cleanup Task).
    pub(crate) fn close_proposal_rows_for_task(
        &mut self,
        space: &SpaceId,
        root: &Path,
        cx: &mut Context<Self>,
    ) {
        if let Some(record) = self.chrome.held_proposal_rows.remove(space) {
            self.close_proposal_row(&record, cx);
        }
        let belongs = |record: &ProposalRowRecord| {
            record.task_id.as_deref() == Some(space.as_str())
                || record.target.as_deref() == Some(root)
        };
        let (closing, kept): (Vec<_>, Vec<_>) = std::mem::take(&mut self.chrome.task_creations)
            .into_iter()
            .partition(|creation| {
                creation.proposal_row.as_ref().is_some_and(belongs)
                    && matches!(
                        creation.stage,
                        CreationStage::Interrupted | CreationStage::Failed(_)
                    )
            });
        self.chrome.task_creations = kept;
        for creation in closing {
            if let Some(record) = creation.proposal_row {
                self.close_proposal_row(&record, cx);
            }
        }
        cx.notify();
    }

    /// At startup: Unfinished lines are displayed in the sidebar as interrupted row (redo lines that could not be created). I won't continue.
    /// Skip lines that are moving in another window or lines that have already appeared. The lines cleanup and Task are closed.
    fn restore_proposal_rows(
        &mut self,
        rows: Vec<storage::OpenProposalRow>,
        cx: &mut Context<Self>,
    ) {
        let running = cx
            .try_global::<RunningProposalRows>()
            .map(|running| running.0.clone())
            .unwrap_or_default();
        for open in rows {
            let key = ProposalRowKey::of(&open.record);
            let shown = self.chrome.task_creations.iter().any(|creation| {
                creation
                    .proposal_row
                    .as_ref()
                    .map(ProposalRowKey::of)
                    .as_ref()
                    == Some(&key)
            });
            if shown || running.contains(&key) {
                continue;
            }
            if open.task_phase == Some(TaskPhase::Archived) {
                self.close_proposal_row(&open.record, cx);
                continue;
            }
            let task = serde_json::from_str::<Vec<ProposedTask>>(&open.proposal.tasks)
                .with_context(|| format!("Can't read line breakdown proposal {}", open.proposal.id))
                .and_then(|tasks| {
                    tasks.into_iter().nth(open.record.row).with_context(|| {
                        format!(
                            "breakdown proposal {} has no {} line",
                            open.proposal.id,
                            open.record.row + 1
                        )
                    })
                });
            let task = match task {
                Ok(task) => task,
                Err(error) => {
                    eprintln!("{error:#}");
                    continue;
                }
            };
            let stage = resting_stage(&open.record);
            self.begin_proposal_row(
                &open.proposal.repository_id,
                &delegation_prompt(&task),
                proposal_fanout_task(&task),
                open.record,
                stage,
            );
        }
        cx.notify();
    }

    fn proposal_row_job(&self, id: u64) -> Option<RowJob> {
        let creation = self
            .chrome
            .task_creations
            .iter()
            .find(|creation| creation.id == id)?;
        Some(RowJob {
            record: creation.proposal_row.clone()?,
            prompt: creation.prompt.clone(),
            task: creation.task.clone(),
        })
    }

    /// Mark cancel on the line being created (`None` = no line = quit before starting).
    fn proposal_row_cancelled(&self, id: u64) -> Option<bool> {
        self.chrome
            .task_creations
            .iter()
            .find(|creation| creation.id == id)
            .map(|creation| creation.cancelled)
    }

    fn slot_for_task_id(&self, task_id: &str) -> Option<usize> {
        self.project_sessions
            .projects
            .iter()
            .position(|slot| slot.task_space.id.as_str() == task_id)
    }

    /// slot of worktree in the line (if it is not on the rail, just add it, if it is, switch it = + Same as Task).
    fn proposal_row_slot(
        &mut self,
        worktree: Worktree,
        task_space: TaskSpace,
        branch: &str,
        cx: &mut Context<Self>,
    ) -> Option<usize> {
        let root = worktree.root().to_path_buf();
        if let Some(index) = self
            .project_sessions
            .projects
            .iter()
            .position(|slot| slot.worktree.root() == root)
        {
            self.overlays.pending_project_switch = Some(index);
            cx.notify();
            return Some(index);
        }
        self.add_worktree_to_rail(worktree, task_space, Some(branch.to_string()), cx);
        self.project_sessions
            .projects
            .iter()
            .position(|slot| slot.worktree.root() == root)
    }

    /// Put the newly created line Task on the screen (title, `⚑`, transition and news when created). Do not write in ledger
    /// (caller records rows and writes in one transaction). What is returned is host of snapshot and Task written in slot and ledger.
    fn register_proposal_row_task(
        &mut self,
        worktree: Worktree,
        task_space: TaskSpace,
        branch: &str,
        task: &FanoutTask,
        cx: &mut Context<Self>,
    ) -> Option<(usize, storage::TaskSpaceRecord, Arc<dyn host::Host>)> {
        let index = self.proposal_row_slot(worktree, task_space, branch, cx)?;
        let slot = self.project_sessions.projects.get_mut(index)?;
        if slot.task_space.is_integration() {
            return None;
        }
        let space = slot.task_space.id.clone();
        let host = slot.worktree.host().clone();
        // `:rocket:` is an emoji (same as O20, A08, + Task).
        slot.task_space.title = ui::emoji::expand_shortcodes(&task.slug_source).into();
        // The parent and child of Task that was previously in the same folder is not inherited (O21/A07).
        slot.task_space.parent = None;
        slot.task_space.captain_origin = true;
        // The Japanese-only title (`task/task`) is renamed with the name of the first thread (same as O23, A23, + Task).
        if let Some(auto_branch) = super::task_creation::auto_branch_plan(task, branch) {
            self.chrome.auto_branches.insert(space.clone(), auto_branch);
        }
        self.ensure_task_cell(&space);
        let record = self.apply_task_transition(index, TaskPhase::Planned, None, cx)?;
        Some((index, record, host))
    }

    /// Open the line Task that was posted on ledger in the previous startup (if it is not on the rail, add it and overlap the contents of ledger).
    fn reopen_proposal_row_task(
        &mut self,
        worktree: Worktree,
        task_space: TaskSpace,
        branch: &str,
        stored: Option<storage::TaskSpaceRecord>,
        cx: &mut Context<Self>,
    ) -> Option<usize> {
        let root = worktree.root().to_path_buf();
        let fresh = !self
            .project_sessions
            .projects
            .iter()
            .any(|slot| slot.worktree.root() == root);
        let index = self.proposal_row_slot(worktree, task_space, branch, cx)?;
        let slot = self.project_sessions.projects.get_mut(index)?;
        if fresh {
            if let Some(stored) = &stored {
                slot.task_space.overlay_stored(stored);
            }
        }
        slot.task_space.captain_origin = true;
        let space = slot.task_space.id.clone();
        self.ensure_task_cell(&space);
        cx.notify();
        Some(index)
    }

    /// Return Task, which was set to Failed due to failure of preparation (same as "redoing preparation").
    fn clear_setup_failure(&mut self, index: usize, cx: &mut Context<Self>) {
        let failed = self
            .project_sessions
            .projects
            .get(index)
            .is_some_and(|slot| slot.task_space.phase == TaskPhase::Failed);
        if failed {
            self.transition_task_space(index, TaskPhase::Planned, "setup_retried", None, cx);
        }
    }

    /// Wake up the thread you are responsible for (if there is an empty thread, reuse it = it will not increase even if you try again).
    fn acquire_proposal_row_thread(
        &mut self,
        index: usize,
        agent: Option<String>,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(panel) = self
            .project_sessions
            .sessions
            .get(index)
            .and_then(|session| session.fleet_agents.first())
            .cloned()
        else {
            return false;
        };
        panel.update(cx, |panel, cx| {
            panel.acquire_thread(agent, cx);
        });
        cx.notify();
        true
    }

    /// Send a letter of authorization. If there is already a person's utterance in the Task conversation, it will not be sent (it arrived in the previous startup/the person wrote it first =
    /// (Do not give the same instructions twice) Return value = Did you just send it?
    fn send_proposal_row_delegation(
        &mut self,
        index: usize,
        agent: Option<String>,
        prompt: &str,
        cx: &mut Context<Self>,
    ) -> bool {
        let delivered = self
            .project_sessions
            .sessions
            .get(index)
            .is_some_and(|session| {
                session
                    .fleet_agents
                    .iter()
                    .any(|panel| has_human_message(panel.read(cx)))
            });
        if delivered {
            return false;
        }
        self.ipc_spawn_into(index, agent, Some(prompt.to_string()), cx);
        true
    }

    /// Line where preparation failed: Leave Task out, refrain from the delegate statement, and wait for "Redo preparation"/"Skip preparation and start"
    /// (Same as +Task·O20). If sent, the line will be successful ([`Self::finish_held_proposal_row`]).
    fn hold_proposal_row(
        &mut self,
        index: usize,
        record: ProposalRowRecord,
        prompt: &str,
        agent: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let Some(slot) = self.project_sessions.projects.get(index) else {
            return;
        };
        let space = slot.task_space.id.clone();
        let reason = record.reason.clone().unwrap_or_default();
        self.chrome
            .pending_task_prompts
            .insert(space.clone(), prompt.to_string());
        if let Some(agent) = agent {
            self.chrome.pending_task_agents.insert(space.clone(), agent);
        }
        self.chrome.held_proposal_rows.insert(space, record);
        self.transition_task_space(index, TaskPhase::Failed, "setup_failed", Some(&reason), cx);
    }

    /// Set the line to ``Could not be created'' and request a redo (if the line was omitted, resubmit it).
    fn show_failed_proposal_row(
        &mut self,
        id: u64,
        repository_key: &str,
        job: &RowJob,
        record: ProposalRowRecord,
        error: &anyhow::Error,
        cx: &mut Context<Self>,
    ) {
        if let Some(creation) = self
            .chrome
            .task_creations
            .iter_mut()
            .find(|creation| creation.id == id)
        {
            creation.proposal_row = Some(record);
            self.fail_task_creation(id, error, cx);
            return;
        }
        let reason = format!("{error:#}");
        let first_line = reason.lines().next().unwrap_or("").trim().to_string();
        self.begin_proposal_row(
            repository_key,
            &job.prompt,
            job.task.clone(),
            record,
            CreationStage::Failed(first_line.into()),
        );
        let accent = self.accent();
        self.push_toast(SharedString::from(reason), accent, cx);
        cx.notify();
    }

    /// For development (`MYCODER_FLEET_PROBE=interrupted`): The rows of breakdown proposal of Captain, which ended prematurely in the previous startup, are executed step by step.
    /// Prepare (verify the appearance of R09, do not write in DB, do not create worktree). Submit to the selected repository.
    #[cfg(debug_assertions)]
    pub(crate) fn debug_seed_interrupted_rows(&mut self, cx: &mut Context<Self>) {
        let Some(repository_key) = self
            .active_slot()
            .map(|slot| slot.repository_key().to_string())
        else {
            return;
        };
        let rows = [
            (
                "Replace with rope",
                ProposalRowStatus::Waiting,
                ProposalRowStep::Worktree,
                None,
                None,
            ),
            (
                "Typo README",
                ProposalRowStatus::Creating,
                ProposalRowStep::Register,
                Some("task/readme"),
                None,
            ),
            (
                "Add divide",
                ProposalRowStatus::Creating,
                ProposalRowStep::Send,
                Some("task/add-divide"),
                None,
            ),
            (
                "increase dependence",
                ProposalRowStatus::Failed,
                ProposalRowStep::Worktree,
                Some("task/deps"),
                Some("fatal: cannot lock ref 'refs/heads/task/deps': File exists"),
            ),
        ];
        let root = self
            .active_slot()
            .and_then(|slot| project::task_worktree_dir(slot.worktree.root()));
        for (row, (title, status, step, branch, reason)) in rows.into_iter().enumerate() {
            let task = ProposedTask {
                title: title.to_string(),
                goal: String::new(),
                done_when: String::new(),
                scope: None,
                agent: None,
            };
            let record = ProposalRowRecord {
                proposal_id: "proposal-probe".to_string(),
                row,
                status,
                step,
                branch: branch.map(str::to_string),
                target: branch.and_then(|branch| {
                    root.as_ref()
                        .map(|root| root.join(branch.trim_start_matches("task/")))
                }),
                task_id: None,
                reason: reason.map(str::to_string),
                updated_at: 0,
            };
            let stage = resting_stage(&record);
            self.begin_proposal_row(
                &repository_key,
                &delegation_prompt(&task),
                proposal_fanout_task(&task),
                record,
                stage,
            );
        }
        cx.notify();
    }

    /// Cancelled line (× during creation): Delete only worktree created in this episode and the branch you just cut, and close the record.
    /// worktree created in the previous startup is not deleted (it remains as external worktree).
    fn settle_cancelled_proposal_row(
        &mut self,
        id: u64,
        run: &RowRun,
        record: &ProposalRowRecord,
        prepared: Option<project::PlannedTaskWorktree>,
        cx: &mut Context<Self>,
    ) {
        self.remove_task_creation(id, cx);
        if let (Some(prepared), Some(branch)) = (
            prepared.filter(|prepared| prepared.created_worktree),
            record.branch.clone(),
        ) {
            self.discard_created_task(
                run.host.clone(),
                run.root.clone(),
                CreatedWorktree {
                    target: prepared.path,
                    branch,
                    new_branch: prepared.created_branch,
                    include_failure: None,
                    run_setup: false,
                },
                cx,
            );
        }
        self.close_proposal_row(record, cx);
    }

    /// action-needed breakdown proposal (in this repository/oldest first).
    pub(crate) fn captain_proposals_for(
        &self,
        repository: &str,
    ) -> impl Iterator<Item = &CaptainProposal> {
        let repository = repository.to_string();
        self.chrome
            .captain_proposals
            .iter()
            .filter(move |proposal| proposal.record.repository_id == repository)
    }

    /// breakdown proposal Card contents (under heading). **Place approval/rejection first**: action-needed fields have a height limit.
    /// Since it scrolls, if the button is below the line it will be hidden (confirmed on the actual screen of 2026-09-24). The reason is 2 lines,
    /// Fold objectives and completion into separate lines (the full text is in the Captain conversation).
    pub(crate) fn render_proposal_body(
        &self,
        position: usize,
        proposal_id: &str,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let theme = self.theme.clone();
        let Some(proposal) = self
            .chrome
            .captain_proposals
            .iter()
            .find(|proposal| proposal.record.id == proposal_id)
        else {
            return div().into_any_element();
        };
        let chosen = proposal.chosen_count();
        let approve_id = proposal_id.to_string();
        let reject_id = proposal_id.to_string();
        let button = |id: (&'static str, usize), label: SharedString, primary: bool| {
            div()
                .id(id)
                .flex_none()
                .px(px(8.))
                .py(px(3.))
                .rounded(px(4.))
                .border_1()
                .border_color(theme.border)
                .when(primary, |element| element.bg(theme.bg2))
                .text_size(px(10.))
                .text_color(if primary { theme.fg0 } else { theme.fg1 })
                .cursor_pointer()
                .hover(|style| style.bg(theme.bg3))
                .child(label)
        };
        let mut body = div().flex().flex_col().gap(px(6.)).child(
            div()
                .flex()
                .gap(px(5.))
                .child(
                    button(
                        ("proposal-approve", position),
                        SharedString::from(i18n::t!("captain.proposal_approve", "n" => chosen)),
                        chosen > 0,
                    )
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, _window, cx| {
                            cx.stop_propagation();
                            this.approve_captain_proposal(&approve_id, cx);
                        }),
                    ),
                )
                .child(
                    button(
                        ("proposal-reject", position),
                        SharedString::from(i18n::t!("captain.proposal_reject")),
                        false,
                    )
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, _window, cx| {
                            cx.stop_propagation();
                            this.reject_captain_proposal(&reject_id, cx);
                        }),
                    ),
                ),
        );
        if let Some(note) = &proposal.record.note {
            body = body.child(
                div()
                    .text_size(px(10.5))
                    .text_color(theme.fg1)
                    .line_clamp(2)
                    .child(SharedString::from(note.clone())),
            );
        }
        let line = |text: String, color: Hsla| {
            div()
                .text_size(px(10.))
                .text_color(color)
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .child(SharedString::from(text))
        };
        for (row, task) in proposal.tasks.iter().enumerate() {
            let selected = proposal.selected.get(row).copied().unwrap_or(false);
            let id_for_toggle = proposal_id.to_string();
            let mut detail = div()
                .flex()
                .flex_col()
                .gap(px(1.))
                .flex_1()
                .min_w_0()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .text_ellipsis()
                                .text_size(px(11.))
                                .text_color(if selected { theme.fg0 } else { theme.fg2 })
                                .child(SharedString::from(task.title.clone())),
                        )
                        .when_some(task.agent.clone(), |element, agent| {
                            element.child(
                                div()
                                    .flex_none()
                                    .text_size(px(9.5))
                                    .text_color(theme.fg2)
                                    .child(SharedString::from(agent)),
                            )
                        }),
                )
                .child(line(
                    i18n::t!("captain.proposal_goal", "text" => &task.goal),
                    theme.fg1,
                ))
                .child(line(
                    i18n::t!("captain.proposal_done_when", "text" => &task.done_when),
                    theme.fg1,
                ));
            if let Some(scope) = &task.scope {
                detail = detail.child(line(
                    i18n::t!("captain.proposal_scope", "text" => scope),
                    theme.fg2,
                ));
            }
            body = body.child(
                div()
                    .id(("proposal-row", position * 16 + row))
                    .flex()
                    .items_start()
                    .gap(px(7.))
                    .py(px(2.))
                    .cursor_pointer()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, _window, cx| {
                            cx.stop_propagation();
                            this.toggle_proposal_row(&id_for_toggle, row, cx);
                        }),
                    )
                    .child(
                        div()
                            .flex_none()
                            .pt(px(1.))
                            .text_size(px(11.))
                            .text_color(if selected { theme.fg0 } else { theme.fg2 })
                            .child(if selected { "☑" } else { "☐" }),
                    )
                    .child(detail),
            );
        }
        body.into_any_element()
    }
}

/// Create rows breakdown proposal in order (one time). `finished` = number of finished lines (finished lines immediately remove the moving mark).
/// `Err` = the window closed or was stopped as if it had crashed (test) = the remaining rows are not created in this round (the records stay as they are
/// at that point and return as interrupted rows on the next startup).
async fn drive_proposal_rows(
    workspace: &gpui::WeakEntity<Workspace>,
    run: &RowRun,
    rows: &[(u64, Option<ProposalRowKey>)],
    sync_base: bool,
    finished: &mut usize,
    cx: &mut gpui::AsyncApp,
) -> anyhow::Result<()> {
    if sync_base {
        // Fast-forward the base (the integration target's checked-out branch) to upstream first (same as + Task).
        if let Some((first, _)) = rows.first() {
            workspace.update(cx, |workspace, cx| {
                workspace.enter_creation_stage(*first, CreationStage::Syncing, cx)
            })?;
        }
        let sync = {
            let host = run.host.clone();
            let root = run.root.clone();
            cx.background_executor()
                .spawn(async move { project::sync_current_branch_on(host.as_ref(), &root) })
                .await
        };
        workspace.update(cx, |workspace, cx| workspace.report_base_sync(sync, cx))?;
    }
    for (id, key) in rows {
        drive_proposal_row(workspace, run, *id, cx).await?;
        // Release finished rows immediately (so a failed row can be retried without waiting for the rest of this round).
        if let Some(key) = key {
            cx.update(|cx| {
                cx.default_global::<RunningProposalRows>().0.remove(key);
            });
        }
        *finished += 1;
    }
    workspace.update(cx, |workspace, cx| {
        workspace.hint_fleet_mode_once(cx);
        cx.notify();
    })?;
    Ok(())
}

/// Advance one row from its recorded step to the end (R09). Write the record **before** each step: branch name and worktree location before creation,
/// Task id in the same transaction as registration. A retry reuses existing items (never creates two for the same row). A failed step leaves
/// a reason on the row so it can be retried from that step.
async fn drive_proposal_row(
    workspace: &gpui::WeakEntity<Workspace>,
    run: &RowRun,
    id: u64,
    cx: &mut gpui::AsyncApp,
) -> anyhow::Result<()> {
    // No row = stopped before starting (the record was closed with ×).
    let Some(job) = workspace.update(cx, |workspace, _| workspace.proposal_row_job(id))? else {
        return Ok(());
    };
    let mut record = job.record.clone();
    let key = ProposalRowKey::of(&record);
    crash_point(workspace, &key, RowCheckpoint::Start, cx)?;
    // Worktrees prepared in this round (only items created in this round are removed on cancellation).
    let mut prepared: Option<project::PlannedTaskWorktree> = None;
    loop {
        match record.step {
            ProposalRowStep::Worktree => {
                let entered = workspace.update(cx, |workspace, cx| {
                    workspace.enter_creation_stage(id, CreationStage::Worktree, cx)
                })?;
                if !entered {
                    return settle_cancelled(workspace, run, id, &record, prepared, cx);
                }
                if record.branch.is_none() || record.target.is_none() {
                    let planned = {
                        let host = run.host.clone();
                        let root = run.root.clone();
                        let title = job.task.slug_source.clone();
                        cx.background_executor()
                            .spawn(async move {
                                project::plan_task_target_on(host.as_ref(), &root, &title)
                            })
                            .await
                    };
                    match planned {
                        Ok((target, branch)) => {
                            record.target = Some(target);
                            record.branch = Some(branch);
                        }
                        Err(error) => {
                            return fail_row(workspace, run, id, &job, record, error, cx).await
                        }
                    }
                }
                record.status = ProposalRowStatus::Creating;
                record.reason = None;
                // Write the name and location before creating (if writing fails, do not create — leave no chance of a second one after a crash).
                if let Err(error) = save_row(run, &record, cx).await {
                    return fail_row(workspace, run, id, &job, record, error, cx).await;
                }
                crash_point(
                    workspace,
                    &key,
                    RowCheckpoint::Recorded(ProposalRowStep::Worktree),
                    cx,
                )?;
                match ensure_row_worktree(run, &record, cx).await {
                    Ok(worktree) => {
                        record.target = Some(worktree.path.clone());
                        prepared = Some(worktree);
                    }
                    Err(error) => {
                        return fail_row(workspace, run, id, &job, record, error, cx).await
                    }
                }
                crash_point(
                    workspace,
                    &key,
                    RowCheckpoint::Done(ProposalRowStep::Worktree),
                    cx,
                )?;
                record.step = ProposalRowStep::Setup;
                if let Err(error) = save_row(run, &record, cx).await {
                    return fail_row(workspace, run, id, &job, record, error, cx).await;
                }
            }
            ProposalRowStep::Setup => {
                if prepared.is_none() {
                    // Continue from a previous startup: check whether the worktree still exists (recreate it with the recorded name if not).
                    match ensure_row_worktree(run, &record, cx).await {
                        Ok(worktree) => prepared = Some(worktree),
                        Err(error) => {
                            record.step = ProposalRowStep::Worktree;
                            return fail_row(workspace, run, id, &job, record, error, cx).await;
                        }
                    }
                }
                let has_script = {
                    let host = run.host.clone();
                    let script = project::worktree_setup_script(&run.root);
                    cx.background_executor()
                        .spawn(async move { host.metadata(&script).is_ok() })
                        .await
                };
                let stage = if has_script {
                    CreationStage::Setup
                } else {
                    CreationStage::Worktree
                };
                let entered = workspace.update(cx, |workspace, cx| {
                    workspace.enter_creation_stage(id, stage, cx)
                })?;
                if !entered {
                    return settle_cancelled(workspace, run, id, &record, prepared, cx);
                }
                crash_point(
                    workspace,
                    &key,
                    RowCheckpoint::Recorded(ProposalRowStep::Setup),
                    cx,
                )?;
                // Links, `.worktreeinclude`, and the setup script (none overwrite existing items).
                let failure = {
                    let host = run.host.clone();
                    let root = run.root.clone();
                    let target = record.target.clone().unwrap_or_default();
                    let branch = record.branch.clone().unwrap_or_default();
                    cx.background_executor()
                        .spawn(async move {
                            project::prepare_task_worktree_on(
                                host.as_ref(),
                                &root,
                                &target,
                                &branch,
                                true,
                            )
                            .err()
                            .map(|error| format!("{error:#}"))
                        })
                        .await
                };
                crash_point(
                    workspace,
                    &key,
                    RowCheckpoint::Done(ProposalRowStep::Setup),
                    cx,
                )?;
                if workspace.update(cx, |workspace, _| workspace.proposal_row_cancelled(id))?
                    == Some(true)
                {
                    return settle_cancelled(workspace, run, id, &record, prepared, cx);
                }
                // A setup failure holds back the delegation prompt until after registration (the Task is created, same as + Task).
                record.step = ProposalRowStep::Register;
                record.reason = failure;
                if let Err(error) = save_row(run, &record, cx).await {
                    return fail_row(workspace, run, id, &job, record, error, cx).await;
                }
            }
            ProposalRowStep::Register => {
                match workspace.update(cx, |workspace, _| workspace.proposal_row_cancelled(id))? {
                    Some(true) => {
                        return settle_cancelled(workspace, run, id, &record, prepared, cx)
                    }
                    // Cancelled while rereading the record after pressing Resume.
                    None => return Ok(()),
                    Some(false) => {}
                }
                if prepared.is_none() {
                    match ensure_row_worktree(run, &record, cx).await {
                        Ok(worktree) => prepared = Some(worktree),
                        Err(error) => {
                            record.step = ProposalRowStep::Worktree;
                            return fail_row(workspace, run, id, &job, record, error, cx).await;
                        }
                    }
                }
                crash_point(
                    workspace,
                    &key,
                    RowCheckpoint::Recorded(ProposalRowStep::Register),
                    cx,
                )?;
                let Some(index) =
                    register_row_task(workspace, run, id, &job, &mut record, cx).await?
                else {
                    return Ok(());
                };
                crash_point(
                    workspace,
                    &key,
                    RowCheckpoint::Done(ProposalRowStep::Register),
                    cx,
                )?;
                // A Task row appeared, so remove the in-progress row (same as + Task).
                workspace.update(cx, |workspace, cx| workspace.remove_task_creation(id, cx))?;
                if record.status == ProposalRowStatus::Failed {
                    // Setup failed: hold the delegation prompt and wait for "Retry setup" / "Skip setup and start".
                    let held = record.clone();
                    workspace.update(cx, |workspace, cx| {
                        workspace.hold_proposal_row(
                            index,
                            held,
                            &job.prompt,
                            job.task.agent.clone(),
                            cx,
                        )
                    })?;
                    return Ok(());
                }
            }
            ProposalRowStep::Spawn => {
                let Some(index) = open_row_task(workspace, run, id, &job, &record, cx).await?
                else {
                    return Ok(());
                };
                workspace.update(cx, |workspace, cx| workspace.remove_task_creation(id, cx))?;
                crash_point(
                    workspace,
                    &key,
                    RowCheckpoint::Recorded(ProposalRowStep::Spawn),
                    cx,
                )?;
                let agent = job.task.agent.clone();
                let acquired = workspace.update(cx, |workspace, cx| {
                    workspace.acquire_proposal_row_thread(index, agent, cx)
                })?;
                if !acquired {
                    let error = anyhow::anyhow!(i18n::t!("fleet.creating_proposal_no_panel"));
                    return fail_row(workspace, run, id, &job, record, error, cx).await;
                }
                crash_point(
                    workspace,
                    &key,
                    RowCheckpoint::Done(ProposalRowStep::Spawn),
                    cx,
                )?;
                record.step = ProposalRowStep::Send;
                if let Err(error) = save_row(run, &record, cx).await {
                    return fail_row(workspace, run, id, &job, record, error, cx).await;
                }
            }
            ProposalRowStep::Send => {
                let Some(index) = open_row_task(workspace, run, id, &job, &record, cx).await?
                else {
                    return Ok(());
                };
                workspace.update(cx, |workspace, cx| workspace.remove_task_creation(id, cx))?;
                crash_point(
                    workspace,
                    &key,
                    RowCheckpoint::Recorded(ProposalRowStep::Send),
                    cx,
                )?;
                let agent = job.task.agent.clone();
                workspace.update(cx, |workspace, cx| {
                    workspace.send_proposal_row_delegation(index, agent, &job.prompt, cx)
                })?;
                crash_point(
                    workspace,
                    &key,
                    RowCheckpoint::Done(ProposalRowStep::Send),
                    cx,
                )?;
                record.status = ProposalRowStatus::Succeeded;
                record.reason = None;
                if let Err(error) = save_row(run, &record, cx).await {
                    // The delegation prompt was delivered; only writing the record failed (it appears as "sending the delegation prompt" on the next startup).
                    workspace.update(cx, |workspace, cx| {
                        let accent = workspace.accent();
                        workspace.push_toast(SharedString::from(format!("{error:#}")), accent, cx);
                    })?;
                }
                return Ok(());
            }
        }
    }
}

/// Register a Task (R09): open it on the rail and, if it is not yet in the ledger, write the Task, the transition for its creation, the `⚑` attribution, and the row record in
/// **one transaction**. If it was already registered in a previous startup (the row has a Task id), only open it without writing to the ledger
/// (do not duplicate events). `None` = creation failed (a reason is put on the row).
async fn register_row_task(
    workspace: &gpui::WeakEntity<Workspace>,
    run: &RowRun,
    id: u64,
    job: &RowJob,
    record: &mut ProposalRowRecord,
    cx: &mut gpui::AsyncApp,
) -> anyhow::Result<Option<usize>> {
    let (worktree, task_space, branch) = match open_row_worktree(run, record, cx).await {
        Ok(opened) => opened,
        Err(error) => {
            fail_row(workspace, run, id, job, record.clone(), error, cx).await?;
            return Ok(None);
        }
    };
    let setup_failure = record.reason.clone();
    if record.task_id.is_none() {
        let registered = workspace.update(cx, |workspace, cx| {
            workspace.register_proposal_row_task(worktree, task_space, &branch, &job.task, cx)
        })?;
        let Some((index, task_record, _)) = registered else {
            let error = anyhow::anyhow!(i18n::t!("fleet.creating_proposal_not_task"));
            fail_row(workspace, run, id, job, record.clone(), error, cx).await?;
            return Ok(None);
        };
        let payload = Workspace::transition_payload(
            TaskPhase::Planned,
            "task_created",
            None,
            &task_record.head_oid,
        );
        let mut next = record.clone();
        next.task_id = Some(task_record.id.clone());
        if setup_failure.is_some() {
            next.status = ProposalRowStatus::Failed;
            next.step = ProposalRowStep::Setup;
        } else {
            next.status = ProposalRowStatus::Creating;
            next.step = ProposalRowStep::Spawn;
        }
        if let Some(storage) = run.storage.clone() {
            let attribution = serde_json::json!({
                "proposal": record.proposal_id,
                "row": record.row,
            })
            .to_string();
            let committed = {
                let next = next.clone();
                cx.background_executor()
                    .spawn(async move {
                        storage.commit_proposal_row_task(
                            &task_record,
                            &payload,
                            CAPTAIN_TASK_EVENT,
                            &attribution,
                            &next,
                        )
                    })
                    .await
            };
            // Not in the ledger: retry from setup (register again using the same worktree).
            if let Err(error) = committed {
                fail_row(workspace, run, id, job, record.clone(), error, cx).await?;
                return Ok(None);
            }
        }
        *record = next;
        return Ok(Some(index));
    }
    // It was registered in a previous startup.
    let stored = load_stored_task(run, record, cx).await;
    let index = workspace.update(cx, |workspace, cx| {
        workspace.reopen_proposal_row_task(worktree, task_space, &branch, stored, cx)
    })?;
    let Some(index) = index else {
        let error = anyhow::anyhow!(i18n::t!("fleet.creating_proposal_not_task"));
        fail_row(workspace, run, id, job, record.clone(), error, cx).await?;
        return Ok(None);
    };
    if setup_failure.is_some() {
        record.status = ProposalRowStatus::Failed;
        record.step = ProposalRowStep::Setup;
    } else {
        workspace.update(cx, |workspace, cx| workspace.clear_setup_failure(index, cx))?;
        record.status = ProposalRowStatus::Creating;
        record.step = ProposalRowStep::Spawn;
    }
    if let Err(error) = save_row(run, record, cx).await {
        fail_row(workspace, run, id, job, record.clone(), error, cx).await?;
        return Ok(None);
    }
    Ok(Some(index))
}

/// Find the row's Task on the rail (if missing, check the worktree, open it, and overlay the ledger contents = continuing from a previous startup).
/// `None` = could not open (a reason is put on the row).
async fn open_row_task(
    workspace: &gpui::WeakEntity<Workspace>,
    run: &RowRun,
    id: u64,
    job: &RowJob,
    record: &ProposalRowRecord,
    cx: &mut gpui::AsyncApp,
) -> anyhow::Result<Option<usize>> {
    let task_id = record.task_id.clone().unwrap_or_default();
    if let Some(index) =
        workspace.update(cx, |workspace, _| workspace.slot_for_task_id(&task_id))?
    {
        return Ok(Some(index));
    }
    if let Err(error) = ensure_row_worktree(run, record, cx).await {
        fail_row(workspace, run, id, job, record.clone(), error, cx).await?;
        return Ok(None);
    }
    let (worktree, task_space, branch) = match open_row_worktree(run, record, cx).await {
        Ok(opened) => opened,
        Err(error) => {
            fail_row(workspace, run, id, job, record.clone(), error, cx).await?;
            return Ok(None);
        }
    };
    let stored = load_stored_task(run, record, cx).await;
    let index = workspace.update(cx, |workspace, cx| {
        workspace.reopen_proposal_row_task(worktree, task_space, &branch, stored, cx)
    })?;
    if index.is_none() {
        let error = anyhow::anyhow!(i18n::t!("fleet.creating_proposal_not_task"));
        fail_row(workspace, run, id, job, record.clone(), error, cx).await?;
    }
    Ok(index)
}

/// Write a row record (does nothing if there is no DB = tests and screenshots).
async fn save_row(
    run: &RowRun,
    record: &ProposalRowRecord,
    cx: &mut gpui::AsyncApp,
) -> anyhow::Result<()> {
    let Some(storage) = run.storage.clone() else {
        return Ok(());
    };
    let record = record.clone();
    cx.background_executor()
        .spawn(async move { storage.save_proposal_row(&record) })
        .await
}

/// Prepare a worktree with the recorded name and location (reuse it if present, in the background). But if the row has not yet registered a Task in the ledger
/// and a pre-existing worktree at that location is **registered as a different Task**, do not use it (a + Task with the same name created after the interruption,
/// or something adopted in another window must not become this row's Task and receive the delegation prompt). This row's registration is
/// in one transaction with its record, so if the row has no Task id, the ledger Task is not this row's.
async fn ensure_row_worktree(
    run: &RowRun,
    record: &ProposalRowRecord,
    cx: &mut gpui::AsyncApp,
) -> anyhow::Result<project::PlannedTaskWorktree> {
    let target = record
        .target
        .clone()
        .context("worktree location is not decided")?;
    let branch = record
        .branch
        .clone()
        .context("branch name is not decided")?;
    let host = run.host.clone();
    let root = run.root.clone();
    let ledger = run.storage.clone().filter(|_| record.task_id.is_none());
    cx.background_executor()
        .spawn(async move {
            let prepared =
                project::ensure_planned_task_worktree_on(host.as_ref(), &root, &target, &branch)?;
            if let (false, Some(storage)) = (prepared.created_worktree, ledger) {
                // The Task id is derived from the normalized location of the opened worktree (`SpaceId::for_worktree`).
                let canonical = host
                    .canonicalize(&prepared.path)
                    .unwrap_or_else(|_| prepared.path.clone());
                let task_id = project::stable_worktree_id_on(host.as_ref(), &canonical);
                if let Some(other) = storage
                    .load_task_spaces()?
                    .into_iter()
                    .find(|task| task.id == task_id)
                {
                    anyhow::bail!(i18n::t!(
                        "fleet.creating_proposal_taken",
                        "title" => other.title,
                        "path" => prepared.path.display()
                    ));
                }
            }
            Ok(prepared)
        })
        .await
}

/// Open the row's worktree (reads `.gitignore` and asks git, so run in the background).
async fn open_row_worktree(
    run: &RowRun,
    record: &ProposalRowRecord,
    cx: &mut gpui::AsyncApp,
) -> anyhow::Result<(Worktree, TaskSpace, String)> {
    let target = record
        .target
        .clone()
        .context("worktree location is not decided")?;
    let branch = record
        .branch
        .clone()
        .context("branch name is not decided")?;
    let host = run.host.clone();
    cx.background_executor()
        .spawn(async move {
            let worktree = Worktree::with_host(host, &target)?;
            let task_space = TaskSpace::for_worktree(&worktree, Some(&branch));
            Ok::<_, anyhow::Error>((worktree, task_space, branch))
        })
        .await
}

/// Contents of the row's Task registered in a previous startup (title, phase, etc.). `None` if it cannot be read (keep the opened worktree as is).
async fn load_stored_task(
    run: &RowRun,
    record: &ProposalRowRecord,
    cx: &mut gpui::AsyncApp,
) -> Option<storage::TaskSpaceRecord> {
    let storage = run.storage.clone()?;
    let task_id = record.task_id.clone()?;
    let stored = cx
        .background_executor()
        .spawn(async move { storage.load_task_spaces() })
        .await;
    match stored {
        Ok(records) => records.into_iter().find(|stored| stored.id == task_id),
        Err(error) => {
            eprintln!("Cannot read the Task ledger: {error:#}");
            None
        }
    }
}

/// Mark a row as "could not be created" (retryable from the recorded step). Also write the reason to the record (log only if writing fails).
/// If Cancel was pressed, mark it as stopped rather than failed.
async fn fail_row(
    workspace: &gpui::WeakEntity<Workspace>,
    run: &RowRun,
    id: u64,
    job: &RowJob,
    mut record: ProposalRowRecord,
    error: anyhow::Error,
    cx: &mut gpui::AsyncApp,
) -> anyhow::Result<()> {
    if workspace.update(cx, |workspace, _| workspace.proposal_row_cancelled(id))? == Some(true) {
        return settle_cancelled(workspace, run, id, &record, None, cx);
    }
    // The `reason` at the Register step carries the setup failure. Writing the failure reason here would hide the setup result,
    // so retry from setup (setup does not overwrite existing items).
    if record.step == ProposalRowStep::Register {
        record.step = ProposalRowStep::Setup;
    }
    record.status = ProposalRowStatus::Failed;
    record.reason = Some(format!("{error:#}"));
    if let Err(save_error) = save_row(run, &record, cx).await {
        eprintln!("Cannot record the breakdown row failure: {save_error:#}");
    }
    workspace.update(cx, |workspace, cx| {
        workspace.show_failed_proposal_row(id, &run.repository_key, job, record, &error, cx)
    })?;
    Ok(())
}

fn settle_cancelled(
    workspace: &gpui::WeakEntity<Workspace>,
    run: &RowRun,
    id: u64,
    record: &ProposalRowRecord,
    prepared: Option<project::PlannedTaskWorktree>,
    cx: &mut gpui::AsyncApp,
) -> anyhow::Result<()> {
    workspace.update(cx, |workspace, cx| {
        workspace.settle_cancelled_proposal_row(id, run, record, prepared, cx)
    })
}

/// Test: simulate mycoder crashing at the chosen checkpoint and stop this round (records and git stay as they are at that point, R09).
#[cfg(test)]
fn crash_point(
    workspace: &gpui::WeakEntity<Workspace>,
    key: &ProposalRowKey,
    checkpoint: RowCheckpoint,
    cx: &mut gpui::AsyncApp,
) -> anyhow::Result<()> {
    let crashed = workspace.update(cx, |workspace, _| {
        workspace.chrome.proposal_row_crash.as_ref() == Some(&(key.clone(), checkpoint))
    })?;
    anyhow::ensure!(
        !crashed,
        "Test: stopped at row {} of {} with {checkpoint:?}",
        key.proposal_id,
        key.row + 1
    );
    Ok(())
}

#[cfg(not(test))]
fn crash_point(
    _workspace: &gpui::WeakEntity<Workspace>,
    _key: &ProposalRowKey,
    _checkpoint: RowCheckpoint,
    _cx: &mut gpui::AsyncApp,
) -> anyhow::Result<()> {
    Ok(())
}

/// Ledger marker attached to a Task created from a breakdown proposal (material for `⚑` attribution).
pub(crate) const CAPTAIN_TASK_EVENT: &str = "captain_task";

#[cfg(test)]
mod tests {
    use super::*;

    /// R09: on a DB failure return the card; do not return a proposal that can no longer be judged (already judged or missing from the DB).
    #[test]
    fn only_a_database_failure_brings_the_card_back() {
        assert!(card_survives_failed_resolve(&anyhow::anyhow!(
            "database is locked"
        )));
        let resolved = anyhow::Error::new(storage::ProposalNotPending {
            id: "proposal-1".into(),
            missing: false,
        });
        assert!(!card_survives_failed_resolve(&resolved));
        assert!(!card_survives_failed_resolve(
            &resolved.context("failed to append the proposal decision")
        ));
    }

    fn arguments(value: serde_json::Value) -> Result<(Vec<ProposedTask>, Option<String>), String> {
        validate_proposed_tasks(&value)
    }

    #[test]
    fn proposals_require_goal_and_done_condition_on_every_row() {
        let (tasks, note) = arguments(serde_json::json!({
            "tasks": [
                { "title": " Typo README ", "goal": "Fix Calcurator", "done_when": "grep finds 0 results", "agent": "codex" },
                { "title": "Division", "goal": "Add divide", "done_when": "pytest passes", "scope": "calc.py and tests/" }
            ],
            "note": "Bundle implementation and tests into one Task"
        }))
        .unwrap();
        assert_eq!(tasks.len(), 2);
        assert_eq!(
            tasks[0].title, "Typo README",
            "leading and trailing spaces are trimmed"
        );
        assert_eq!(
            tasks[0].agent.as_deref(),
            Some("Codex"),
            "falls back to the display name when addressed by id"
        );
        assert_eq!(tasks[1].scope.as_deref(), Some("calc.py and tests/"));
        assert_eq!(
            note.as_deref(),
            Some("Bundle implementation and tests into one Task")
        );

        assert!(arguments(serde_json::json!({ "tasks": [] })).is_err());
        assert!(arguments(serde_json::json!({})).is_err());
        let missing =
            arguments(serde_json::json!({ "tasks": [{ "title": "x", "goal": "y" }] })).unwrap_err();
        assert!(
            missing.contains("done_when"),
            "returns what is missing: {missing}"
        );
        let unknown = arguments(serde_json::json!({
            "tasks": [{ "title": "x", "goal": "y", "done_when": "z", "agent": "gpt" }]
        }))
        .unwrap_err();
        assert!(
            unknown.contains("Claude Code"),
            "adds usable names: {unknown}"
        );
        let too_many: Vec<_> = (0..=MAX_PROPOSED_TASKS)
            .map(|index| serde_json::json!({ "title": format!("t{index}"), "goal": "g", "done_when": "d" }))
            .collect();
        assert!(arguments(serde_json::json!({ "tasks": too_many })).is_err());
    }

    #[test]
    fn delegation_prompt_starts_with_the_title() {
        let prompt = delegation_prompt(&ProposedTask {
            title: "Add division".into(),
            goal: "Add divide".into(),
            done_when: "pytest passes".into(),
            scope: Some("calc.py".into()),
            agent: None,
        });
        assert_eq!(
            prompt.lines().next(),
            Some("Add division"),
            "builds the Task name and branch name from the first line"
        );
        assert!(
            prompt.contains("Add divide")
                && prompt.contains("pytest passes")
                && prompt.contains("calc.py")
        );
    }

    #[test]
    fn proposal_ids_do_not_collide_with_task_ids() {
        let first = new_proposal_id();
        let second = new_proposal_id();
        assert!(first.starts_with("proposal-") && !first.starts_with("space-"));
        assert_ne!(first, second);
    }

    // ── Execution records and resumption of approved rows (UX-CODE-REVIEW R09 conditions 1 and 2) ──

    /// A disposable repo (one commit on main, normalized spelling), settings, and DB. The settings are configured so no agent can be started
    /// (a nonexistent command means a real agent is never contacted). `None` if git is unavailable.
    struct Scratch {
        base: PathBuf,
        repo: PathBuf,
        settings: PathBuf,
        storage: storage::Storage,
    }

    fn git_in(dir: &Path, args: &[&str]) -> std::process::Output {
        child_process::command("git")
            .current_dir(dir)
            .args(["-c", "user.email=t@t", "-c", "user.name=t"])
            .args(args)
            .output()
            .expect("can start git")
    }

    fn scratch(label: &str) -> Option<Scratch> {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0);
        let base = std::env::temp_dir().join(format!(
            "mycoder_resume_{label}_{}_{nanos}",
            std::process::id()
        ));
        std::fs::create_dir_all(base.join("repo")).expect("Create a working folder");
        let base = paths::canonicalize(&base).expect("Can be normalized");
        let repo = base.join("repo");
        if !git_in(&repo, &["init", "-q", "-b", "main"])
            .status
            .success()
        {
            return None;
        }
        std::fs::write(repo.join("calc.py"), "def add(a, b):\n    return a + b\n")
            .expect("I can write");
        git_in(&repo, &["add", "-A"]);
        git_in(&repo, &["commit", "-qm", "initial"]);
        let settings = base.join("settings.json");
        std::fs::write(
            &settings,
            r#"{"onboarded":true,"agent_prewarm":false,"captain_agent":"Claude Code",
                "enabled_agents":["claude"],"tier2_summaries":false,"agent_auto_name":false,
                "agent_servers":{"claude":{"type":"custom","command":"/nonexistent/mycoder-test-agent"}}}"#,
        )
        .expect("Can write settings");
        let storage = storage::Storage::open(&base.join("mycoder.db")).expect("Open DB");
        Some(Scratch {
            base,
            repo,
            settings,
            storage,
        })
    }

    fn settle(cx: &mut gpui::VisualTestContext) {
        cx.executor()
            .advance_clock(std::time::Duration::from_secs(3));
        cx.run_until_parked();
    }

    /// Open a window (as at startup: restore the ledger, proposals, and interrupted rows from the DB). Stop watching files in the integration target.
    fn open_window<'a>(
        cx: &'a mut gpui::TestAppContext,
        scratch: &Scratch,
        window_id: &str,
    ) -> (Entity<Workspace>, &'a mut gpui::VisualTestContext) {
        let persistence = WindowPersistence {
            storage: Some(scratch.storage.clone()),
            window_id: Some(window_id.to_string()),
        };
        let repo = scratch.repo.clone();
        let (workspace, cx) = cx.add_window_view(|_window, cx| {
            Workspace::new(vec![repo], Theme::dark(), Some(persistence), cx)
        });
        settle(cx);
        workspace.update(cx, |workspace, _| {
            for session in &mut workspace.project_sessions.sessions {
                session._watch = None;
                session._watch_pump = None;
            }
        });
        (workspace, cx)
    }

    fn proposed(title: &str) -> ProposedTask {
        ProposedTask {
            title: title.to_string(),
            goal: format!("Do {title}"),
            done_when: "Tests pass".to_string(),
            scope: None,
            agent: None,
        }
    }

    /// Put a Captain breakdown proposal in the DB and in action-needed (`fleet_propose_tasks` has the same shape). Returns the proposal id.
    fn propose(
        workspace: &Entity<Workspace>,
        cx: &mut gpui::VisualTestContext,
        scratch: &Scratch,
        titles: &[&str],
    ) -> String {
        let repository = workspace.update(cx, |workspace, _| {
            workspace.project_sessions.projects[0]
                .repository_key()
                .to_string()
        });
        let tasks: Vec<ProposedTask> = titles.iter().map(|title| proposed(title)).collect();
        let record = storage::CaptainProposalRecord {
            id: new_proposal_id(),
            repository_id: repository,
            root: scratch.repo.clone(),
            note: None,
            tasks: serde_json::to_string(&tasks).expect("can serialize to JSON"),
            status: storage::ProposalStatus::Pending,
            outcome: None,
            created_at: 1,
            resolved_at: None,
        };
        scratch
            .storage
            .insert_captain_proposal(&record)
            .expect("can place the proposal");
        let proposal_id = record.id.clone();
        workspace.update(cx, |workspace, cx| {
            workspace
                .add_captain_proposal(CaptainProposal::from_record(record).expect("Can read"), cx)
        });
        proposal_id
    }

    /// When row `row` reaches `checkpoint`, simulate a crash and approve the proposal.
    fn approve_crashing_at(
        workspace: &Entity<Workspace>,
        cx: &mut gpui::VisualTestContext,
        proposal_id: &str,
        crash: Option<(usize, RowCheckpoint)>,
    ) {
        workspace.update(cx, |workspace, cx| {
            workspace.chrome.proposal_row_crash = crash.map(|(row, checkpoint)| {
                (
                    ProposalRowKey {
                        proposal_id: proposal_id.to_string(),
                        row,
                    },
                    checkpoint,
                )
            });
            workspace.approve_captain_proposal(proposal_id, cx);
        });
        settle(cx);
    }

    fn task_branches(repo: &Path) -> Vec<String> {
        project::git_branches(repo)
            .into_iter()
            .filter(|branch| branch.starts_with("task/"))
            .collect()
    }

    /// Interrupted or failed rows (breakdown rows only): `(row index, step, id of the in-progress row)`.
    fn proposal_rows_shown(
        workspace: &Entity<Workspace>,
        cx: &mut gpui::VisualTestContext,
    ) -> Vec<(usize, CreationStage, u64)> {
        workspace.update(cx, |workspace, _| {
            workspace
                .chrome
                .task_creations
                .iter()
                .filter_map(|creation| {
                    creation
                        .proposal_row
                        .as_ref()
                        .map(|record| (record.row, creation.stage.clone(), creation.id))
                })
                .collect()
        })
    }

    /// Ledger events for a Task: `(number of ⚑ attributions, number of created events)`.
    fn ledger_counts(storage: &storage::Storage, task_id: &str) -> (usize, usize) {
        let events = storage
            .load_task_events(task_id)
            .expect("can read the ledger");
        let attributions = events
            .iter()
            .filter(|event| event.kind == CAPTAIN_TASK_EVENT)
            .count();
        let created = events
            .iter()
            .filter(|event| {
                event.kind == "phase_changed" && event.payload.contains("\"task_created\"")
            })
            .count();
        (attributions, created)
    }

    /// Number of delegation prompts delivered to the Task's conversations (in any thread, as human utterances). The first line of a delegation prompt is its title,
    /// so identify them by title (display language can change when tests run in parallel, so do not compare the body).
    fn delegations_delivered(
        workspace: &Entity<Workspace>,
        cx: &mut gpui::VisualTestContext,
        task_id: &str,
        title: &str,
    ) -> usize {
        let first_line = format!("{title}\n");
        workspace.update(cx, |workspace, cx| {
            let Some(index) = workspace.slot_for_task_id(task_id) else {
                return 0;
            };
            workspace.project_sessions.sessions[index]
                .fleet_agents
                .iter()
                .map(|panel| {
                    let panel = panel.read(cx);
                    (0..)
                        .map_while(|thread| panel.thread_id(thread).map(|_| thread))
                        .flat_map(|thread| panel.transcript_lines(thread, usize::MAX))
                        .filter(|(bullet, text)| {
                            bullet.as_ref() == "▸" && text.starts_with(&first_line)
                        })
                        .count()
                })
                .sum()
        })
    }

    /// How to check R09: approve a one-row proposal, simulate mycoder crashing at `checkpoint` → reopen a window with the same DB and repo
    /// (restart) → the row appears as "Interrupted: `label`" and startup alone creates nothing → on Resume, the branch,
    /// worktree, Task, ledger events (created and ⚑), and the delegation prompt to the assignee are each created exactly once.
    fn crash_then_resume(
        cx: &mut gpui::TestAppContext,
        checkpoint: RowCheckpoint,
        step_key: &'static str,
    ) {
        let Some(scratch) = scratch(&format!("{checkpoint:?}").replace(['(', ')'], "_")) else {
            return;
        };
        cx.update(|cx| settings::init(Some(scratch.settings.clone()), None, cx));
        let (first, cx) = open_window(cx, &scratch, "before");
        let proposal_id = propose(&first, cx, &scratch, &["Fix the parser"]);
        approve_crashing_at(&first, cx, &proposal_id, Some((0, checkpoint)));
        let crashed = scratch
            .storage
            .load_proposal_row(&proposal_id, 0)
            .expect("Can read")
            .expect("row is placed in the same transaction as the approval");
        assert!(
            crashed.status.is_open(),
            "{checkpoint:?}: crashed row is not finished: {crashed:?}"
        );
        let branches_at_crash = task_branches(&scratch.repo);
        let worktrees_at_crash = project::git_worktrees(&scratch.repo).len();

        // Restart (a new window with the same DB and repo).
        let (second, cx) = open_window(cx, &scratch, "after");
        let shown = proposal_rows_shown(&second, cx);
        assert_eq!(shown.len(), 1, "{checkpoint:?}: interrupted row appears");
        let (_, stage, id) = shown[0].clone();
        assert_eq!(stage, CreationStage::Interrupted, "{checkpoint:?}");
        let record = second.update(cx, |workspace, _| {
            workspace.chrome.task_creations[0]
                .proposal_row
                .clone()
                .expect("copy of the record")
        });
        assert_eq!(interrupted_step_key(&record), step_key, "{checkpoint:?}");
        assert_eq!(
            task_branches(&scratch.repo),
            branches_at_crash,
            "{checkpoint:?}: startup alone creates nothing"
        );
        assert_eq!(
            project::git_worktrees(&scratch.repo).len(),
            worktrees_at_crash
        );
        assert!(
            second.update(cx, |workspace, _| workspace
                .project_sessions
                .projects
                .iter()
                .all(|slot| slot.task_space.is_integration())),
            "{checkpoint:?}: startup alone does not open a Task (does not start the assignee)"
        );

        second.update(cx, |workspace, cx| workspace.retry_task_creation(id, cx));
        settle(cx);

        let done = scratch
            .storage
            .load_proposal_row(&proposal_id, 0)
            .expect("Can read")
            .expect("there is a line");
        assert_eq!(
            done.status,
            ProposalRowStatus::Succeeded,
            "{checkpoint:?}: {done:?}"
        );
        let task_id = done.task_id.clone().expect("Task id remains");
        assert_eq!(
            task_branches(&scratch.repo),
            vec!["task/fix-the-parser".to_string()],
            "{checkpoint:?}: one branch (no `-2`)"
        );
        assert_eq!(
            project::git_worktrees(&scratch.repo).len(),
            2,
            "{checkpoint:?}: one worktree (plus the integration target)"
        );
        assert_eq!(
            ledger_counts(&scratch.storage, &task_id),
            (1, 1),
            "{checkpoint:?}: ⚑ attribution and created event each once"
        );
        assert_eq!(
            delegations_delivered(&second, cx, &task_id, "Fix the parser"),
            1,
            "{checkpoint:?}: delegation prompt delivered to the assignee once"
        );
        second.update(cx, |workspace, _| {
            assert!(
                proposal_rows_shown_in(workspace).is_empty(),
                "{checkpoint:?}: row is gone"
            );
            let index = workspace
                .slot_for_task_id(&task_id)
                .expect("Task opens on the rail");
            assert!(
                workspace.project_sessions.projects[index]
                    .task_space
                    .captain_origin,
                "{checkpoint:?}: ⚑"
            );
        });
        assert!(
            scratch
                .storage
                .load_open_proposal_rows()
                .expect("Can read")
                .is_empty(),
            "{checkpoint:?}: nothing appears on the next startup"
        );
        std::fs::remove_dir_all(&scratch.base).ok();
    }

    fn proposal_rows_shown_in(workspace: &Workspace) -> Vec<usize> {
        workspace
            .chrome
            .task_creations
            .iter()
            .filter_map(|creation| creation.proposal_row.as_ref().map(|record| record.row))
            .collect()
    }

    /// Right after the approval is committed to the DB (nothing has been created yet).
    #[gpui::test]
    fn a_row_cut_off_right_after_approval_resumes_once(cx: &mut gpui::TestAppContext) {
        crash_then_resume(cx, RowCheckpoint::Start, "fleet.creating_step_waiting");
    }

    /// Right after the name and location are recorded (no worktree yet). Resume creates using the recorded name.
    #[gpui::test]
    fn a_row_cut_off_before_its_worktree_resumes_once(cx: &mut gpui::TestAppContext) {
        crash_then_resume(
            cx,
            RowCheckpoint::Recorded(ProposalRowStep::Worktree),
            "fleet.creating_step_worktree",
        );
    }

    /// Right after the worktree is created (before recording). Resume uses it instead of recreating it.
    #[gpui::test]
    fn a_row_cut_off_right_after_its_worktree_resumes_once(cx: &mut gpui::TestAppContext) {
        crash_then_resume(
            cx,
            RowCheckpoint::Done(ProposalRowStep::Worktree),
            "fleet.creating_step_worktree",
        );
    }

    /// Right after the setup script finishes (before recording). Resume runs setup again (does not overwrite existing items).
    #[gpui::test]
    fn a_row_cut_off_during_setup_resumes_once(cx: &mut gpui::TestAppContext) {
        crash_then_resume(
            cx,
            RowCheckpoint::Done(ProposalRowStep::Setup),
            "fleet.creating_step_setup",
        );
    }

    /// Just before registration in the ledger.
    #[gpui::test]
    fn a_row_cut_off_before_registration_resumes_once(cx: &mut gpui::TestAppContext) {
        crash_then_resume(
            cx,
            RowCheckpoint::Recorded(ProposalRowStep::Register),
            "fleet.creating_step_register",
        );
    }

    /// Right after registration in the ledger (Task, event, and row in one transaction). Resume does not register again.
    #[gpui::test]
    fn a_row_cut_off_right_after_registration_resumes_once(cx: &mut gpui::TestAppContext) {
        crash_then_resume(
            cx,
            RowCheckpoint::Done(ProposalRowStep::Register),
            "fleet.creating_step_spawn",
        );
    }

    /// Just before starting the assignee.
    #[gpui::test]
    fn a_row_cut_off_right_before_the_agent_starts_resumes_once(cx: &mut gpui::TestAppContext) {
        crash_then_resume(
            cx,
            RowCheckpoint::Recorded(ProposalRowStep::Spawn),
            "fleet.creating_step_spawn",
        );
    }

    /// Right after starting the assignee's thread (before recording). Resume reuses the empty thread.
    #[gpui::test]
    fn a_row_cut_off_after_the_agent_started_resumes_once(cx: &mut gpui::TestAppContext) {
        crash_then_resume(
            cx,
            RowCheckpoint::Done(ProposalRowStep::Spawn),
            "fleet.creating_step_spawn",
        );
    }

    /// Just before sending the delegation prompt.
    #[gpui::test]
    fn a_row_cut_off_before_the_instructions_resumes_once(cx: &mut gpui::TestAppContext) {
        crash_then_resume(
            cx,
            RowCheckpoint::Recorded(ProposalRowStep::Send),
            "fleet.creating_step_send",
        );
    }

    /// Right after delivering the delegation prompt (before writing success). If it is not in the previous startup's conversation, send it again (delivery is unknown).
    #[gpui::test]
    fn a_row_cut_off_right_after_the_instructions_resumes_once(cx: &mut gpui::TestAppContext) {
        crash_then_resume(
            cx,
            RowCheckpoint::Done(ProposalRowStep::Send),
            "fleet.creating_step_send",
        );
    }

    /// If it finishes without crashing, the row closes with success (the Task id) and nothing appears on the next startup. Rows whose marker is removed are not recorded.
    #[gpui::test]
    fn an_uninterrupted_approval_closes_every_row(cx: &mut gpui::TestAppContext) {
        let Some(scratch) = scratch("uninterrupted") else {
            return;
        };
        cx.update(|cx| settings::init(Some(scratch.settings.clone()), None, cx));
        let (workspace, cx) = open_window(cx, &scratch, "only");
        let proposal_id = propose(&workspace, cx, &scratch, &["Rope buffer", "Write README"]);
        workspace.update(cx, |workspace, cx| {
            workspace.toggle_proposal_row(&proposal_id, 1, cx)
        });
        approve_crashing_at(&workspace, cx, &proposal_id, None);
        let rows = scratch
            .storage
            .load_proposal_rows(&proposal_id)
            .expect("Can read");
        assert_eq!(
            rows.len(),
            1,
            "rows whose marker is removed are not recorded: {rows:?}"
        );
        assert_eq!(rows[0].status, ProposalRowStatus::Succeeded);
        assert_eq!(rows[0].branch.as_deref(), Some("task/rope-buffer"));
        let task_id = rows[0].task_id.clone().expect("Task of id");
        assert_eq!(ledger_counts(&scratch.storage, &task_id), (1, 1));
        assert_eq!(
            delegations_delivered(&workspace, cx, &task_id, "Rope buffer"),
            1
        );
        // On the next startup (reopening the window), finished rows do not appear.
        let (next, cx) = open_window(cx, &scratch, "next");
        assert!(proposal_rows_shown(&next, cx).is_empty());
        assert!(scratch
            .storage
            .load_open_proposal_rows()
            .expect("Can read")
            .is_empty());
        std::fs::remove_dir_all(&scratch.base).ok();
    }

    /// R09 (one of three rows fails, stopped partway): row 1 succeeds, row 2 fails at the worktree step, and row 3 crashes
    /// right after creating its worktree → on restart, row 2 shows "Failed + Retry" and row 3 "Interrupted + Resume",
    /// while row 1 does not appear → after fixing and retrying/resuming, all succeed and row 1 is not recreated (branch, worktree, and ⚑
    /// each remain single).
    #[gpui::test]
    fn a_failed_row_and_a_row_cut_off_mid_way_resume_without_redoing_the_finished_one(
        cx: &mut gpui::TestAppContext,
    ) {
        let Some(scratch) = scratch("three_rows") else {
            return;
        };
        cx.update(|cx| settings::init(Some(scratch.settings.clone()), None, cx));
        let (first, cx) = open_window(cx, &scratch, "before");
        // Lock row 2's branch ref (`git worktree add -b` refuses = failure at the worktree step).
        let refs = scratch
            .repo
            .join(".git")
            .join("refs")
            .join("heads")
            .join("task");
        std::fs::create_dir_all(&refs).expect("I can make it");
        let lock = refs.join("write-readme.lock");
        std::fs::write(&lock, "").expect("I can write");
        let proposal_id = propose(
            &first,
            cx,
            &scratch,
            &["Rope buffer", "Write README", "Add divide"],
        );
        approve_crashing_at(
            &first,
            cx,
            &proposal_id,
            Some((2, RowCheckpoint::Done(ProposalRowStep::Worktree))),
        );
        let rows = scratch
            .storage
            .load_proposal_rows(&proposal_id)
            .expect("Can read");
        assert_eq!(
            rows.iter().map(|row| row.status).collect::<Vec<_>>(),
            vec![
                ProposalRowStatus::Succeeded,
                ProposalRowStatus::Failed,
                ProposalRowStatus::Creating
            ],
            "{rows:?}"
        );
        assert_eq!(rows[1].step, ProposalRowStep::Worktree);
        assert!(
            rows[1]
                .reason
                .as_deref()
                .is_some_and(|reason| reason.contains("lock")),
            "{:?}",
            rows[1].reason
        );
        let finished_task = rows[0].task_id.clone().expect("row 1's Task");
        assert_eq!(
            task_branches(&scratch.repo),
            vec![
                "task/add-divide".to_string(),
                "task/rope-buffer".to_string()
            ],
            "row 3 crashed after creating the worktree"
        );

        // Restart.
        let (second, cx) = open_window(cx, &scratch, "after");
        let shown = proposal_rows_shown(&second, cx);
        assert_eq!(
            shown.len(),
            2,
            "row 1 (finished) does not appear: {shown:?}"
        );
        assert_eq!(shown[0].0, 1);
        assert!(
            matches!(&shown[0].1, CreationStage::Failed(reason) if !reason.is_empty()),
            "a failed row includes the first line of the reason: {:?}",
            shown[0].1
        );
        assert_eq!(
            (shown[1].0, shown[1].1.clone()),
            (2, CreationStage::Interrupted)
        );

        // Fix it (remove the lock), retry row 2, and resume row 3.
        std::fs::remove_file(&lock).expect("can remove");
        second.update(cx, |workspace, cx| {
            workspace.retry_task_creation(shown[0].2, cx)
        });
        settle(cx);
        second.update(cx, |workspace, cx| {
            workspace.retry_task_creation(shown[1].2, cx)
        });
        settle(cx);

        let rows = scratch
            .storage
            .load_proposal_rows(&proposal_id)
            .expect("Can read");
        assert!(
            rows.iter()
                .all(|row| row.status == ProposalRowStatus::Succeeded),
            "{rows:?}"
        );
        assert_eq!(
            rows[0].task_id.as_deref(),
            Some(finished_task.as_str()),
            "row 1 is not recreated"
        );
        assert_eq!(
            task_branches(&scratch.repo),
            vec![
                "task/add-divide".to_string(),
                "task/rope-buffer".to_string(),
                "task/write-readme".to_string()
            ],
            "one branch per row"
        );
        assert_eq!(
            project::git_worktrees(&scratch.repo).len(),
            4,
            "Integration target + 3 book"
        );
        for row in &rows {
            let task_id = row.task_id.as_deref().expect("Task of id");
            assert_eq!(
                ledger_counts(&scratch.storage, task_id),
                (1, 1),
                "row {}: ⚑ attribution and created event each once",
                row.row + 1
            );
        }
        assert!(proposal_rows_shown(&second, cx).is_empty());
        std::fs::remove_dir_all(&scratch.base).ok();
    }

    /// Stopping: × on an interrupted row closes its record and it does not appear on the next startup. The worktree and branch that were created are kept
    /// (they remain as external worktrees).
    #[gpui::test]
    fn dropping_an_interrupted_row_closes_it_and_keeps_the_worktree(cx: &mut gpui::TestAppContext) {
        let Some(scratch) = scratch("drop") else {
            return;
        };
        cx.update(|cx| settings::init(Some(scratch.settings.clone()), None, cx));
        let (first, cx) = open_window(cx, &scratch, "before");
        let proposal_id = propose(&first, cx, &scratch, &["Fix the parser"]);
        approve_crashing_at(
            &first,
            cx,
            &proposal_id,
            Some((0, RowCheckpoint::Done(ProposalRowStep::Worktree))),
        );
        let (second, cx) = open_window(cx, &scratch, "after");
        let shown = proposal_rows_shown(&second, cx);
        assert_eq!(shown.len(), 1);
        second.update(cx, |workspace, cx| workspace.refresh_fleet_worktrees(cx));
        settle(cx);
        assert!(
            second.update(cx, |workspace, _| workspace.external_worktrees().is_empty()),
            "an interrupted row's worktree is taken over by the row (not offered for adoption)"
        );
        second.update(cx, |workspace, cx| {
            workspace.cancel_task_creation(shown[0].2, cx)
        });
        settle(cx);
        assert!(proposal_rows_shown(&second, cx).is_empty());
        second.update(cx, |workspace, cx| {
            workspace.forget_fleet_worktrees();
            workspace.refresh_fleet_worktrees(cx);
        });
        settle(cx);
        assert_eq!(
            second.update(cx, |workspace, _| workspace
                .external_worktrees()
                .into_iter()
                .map(|(_, branch, _)| branch)
                .collect::<Vec<_>>()),
            vec![Some("task/fix-the-parser".to_string())],
            "a stopped row's worktree appears as an external worktree (can be adopted and cleaned up)"
        );
        assert_eq!(
            scratch
                .storage
                .load_proposal_row(&proposal_id, 0)
                .expect("Can read")
                .map(|row| row.status),
            Some(ProposalRowStatus::Discarded)
        );
        assert_eq!(
            task_branches(&scratch.repo),
            vec!["task/fix-the-parser".to_string()],
            "keep the branch that was created"
        );
        assert_eq!(
            project::git_worktrees(&scratch.repo).len(),
            2,
            "keep the worktree too"
        );
        let (third, cx) = open_window(cx, &scratch, "again");
        assert!(
            proposal_rows_shown(&third, cx).is_empty(),
            "a stopped row does not appear on the next startup"
        );
        std::fs::remove_dir_all(&scratch.base).ok();
    }

    /// A row whose setup failed (same as O20): the Task is created and the delegation prompt is held; the row remains "Setup failed" (with the Task id).
    /// Sending via "Skip setup and start" makes the row succeed. If it exits without sending, after a restart use "Retry" to continue from setup;
    /// if that succeeds, send the delegation prompt to the same Task (do not recreate the Task; created events stay single).
    #[gpui::test]
    fn a_row_whose_setup_failed_is_held_and_resumes_from_setup(cx: &mut gpui::TestAppContext) {
        let Some(scratch) = scratch("setup_failed") else {
            return;
        };
        cx.update(|cx| settings::init(Some(scratch.settings.clone()), None, cx));
        let script = project::worktree_setup_script(&scratch.repo);
        std::fs::create_dir_all(script.parent().expect("location")).expect("can create it");
        std::fs::write(&script, "#!/bin/sh\necho broken >&2\nexit 1\n").expect("I can write");
        let (first, cx) = open_window(cx, &scratch, "before");
        let proposal_id = propose(&first, cx, &scratch, &["Fix the parser", "Write README"]);
        approve_crashing_at(&first, cx, &proposal_id, None);
        let rows = scratch
            .storage
            .load_proposal_rows(&proposal_id)
            .expect("Can read");
        for row in &rows {
            assert_eq!(
                (row.status, row.step),
                (ProposalRowStatus::Failed, ProposalRowStep::Setup),
                "{row:?}"
            );
            assert!(row.task_id.is_some(), "Task was created");
        }
        let held_task = rows[0].task_id.clone().expect("Task of id");
        let later_task = rows[1].task_id.clone().expect("Task of id");
        let index = first.update(cx, |workspace, _| {
            assert_eq!(workspace.chrome.held_proposal_rows.len(), 2);
            assert!(
                proposal_rows_shown_in(workspace).is_empty(),
                "the Task card takes it over"
            );
            workspace.slot_for_task_id(&held_task).expect("Task exists")
        });
        // Row 1: send the held delegation prompt via "Skip setup and start" → the row succeeds.
        first.update(cx, |workspace, cx| {
            workspace.start_task_without_setup(index, cx)
        });
        settle(cx);
        assert_eq!(
            scratch
                .storage
                .load_proposal_row(&proposal_id, 0)
                .expect("Can read")
                .map(|row| row.status),
            Some(ProposalRowStatus::Succeeded)
        );

        // Row 2's "Fix and pass" requires the setup script to run. The local Windows machine has no POSIX shell
        // (`LocalHost::has_posix_shell`), so setup always fails; stop here (row 1 skipped setup and started).
        if !host::LocalHost::shared().has_posix_shell() {
            std::fs::remove_dir_all(&scratch.base).ok();
            return;
        }

        // Row 2: exit without sending → fix setup and restart → Retry.
        std::fs::write(&script, "#!/bin/sh\nexit 0\n").expect("I can write");
        let (second, cx) = open_window(cx, &scratch, "after");
        let shown = proposal_rows_shown(&second, cx);
        assert_eq!(shown.len(), 1, "{shown:?}");
        assert_eq!(shown[0].0, 1);
        assert!(
            matches!(shown[0].1, CreationStage::Failed(_)),
            "{:?}",
            shown[0].1
        );
        second.update(cx, |workspace, cx| {
            workspace.retry_task_creation(shown[0].2, cx)
        });
        settle(cx);
        let row = scratch
            .storage
            .load_proposal_row(&proposal_id, 1)
            .expect("Can read")
            .expect("there is a line");
        assert_eq!(row.status, ProposalRowStatus::Succeeded, "{row:?}");
        assert_eq!(
            row.task_id.as_deref(),
            Some(later_task.as_str()),
            "same Task"
        );
        assert_eq!(ledger_counts(&scratch.storage, &later_task), (1, 1));
        assert_eq!(
            delegations_delivered(&second, cx, &later_task, "Write README"),
            1
        );
        second.update(cx, |workspace, _| {
            let index = workspace
                .slot_for_task_id(&later_task)
                .expect("Task opened");
            assert_ne!(
                workspace.project_sessions.projects[index].task_space.phase,
                TaskPhase::Failed,
                "setup passed, so it returns from failure"
            );
        });
        assert_eq!(
            task_branches(&scratch.repo).len(),
            2,
            "does not recreate the Task"
        );
        std::fs::remove_dir_all(&scratch.base).ok();
    }

    /// After the interruption, before pressing Resume, the row's worktree was registered as a different Task (a + Task with the same name, or
    /// adoption in another window): Resume must not make it this row's Task (no delegation prompt or `⚑`). The row remains "Failed",
    /// and a human decides whether to stop it or fix it.
    #[gpui::test]
    fn a_worktree_another_task_took_over_is_not_reused(cx: &mut gpui::TestAppContext) {
        let Some(scratch) = scratch("taken") else {
            return;
        };
        cx.update(|cx| settings::init(Some(scratch.settings.clone()), None, cx));
        let (first, cx) = open_window(cx, &scratch, "before");
        let proposal_id = propose(&first, cx, &scratch, &["Fix the parser"]);
        approve_crashing_at(
            &first,
            cx,
            &proposal_id,
            Some((0, RowCheckpoint::Done(ProposalRowStep::Worktree))),
        );
        let crashed = scratch
            .storage
            .load_proposal_row(&proposal_id, 0)
            .expect("Can read")
            .expect("there is a line");
        let target = crashed.target.clone().expect("location is recorded");
        let host = host::LocalHost::shared();
        let other_id = project::stable_worktree_id_on(
            host.as_ref(),
            &paths::canonicalize(&target).expect("worktree exists"),
        );
        let repository = first.update(cx, |workspace, _| {
            workspace.project_sessions.projects[0]
                .repository_key()
                .to_string()
        });
        scratch
            .storage
            .upsert_task_space(&storage::TaskSpaceRecord {
                id: other_id.clone(),
                repository_id: repository,
                root: target.clone(),
                branch: Some("task/fix-the-parser".into()),
                title: "Manually adopted Task".into(),
                kind: SpaceKind::Task,
                phase: TaskPhase::Working,
                base_oid: None,
                head_oid: None,
                result_summary: None,
                depends_on: Vec::new(),
                parent: None,
                created_at: 0,
                updated_at: 0,
            })
            .expect("I can write");

        let (second, cx) = open_window(cx, &scratch, "after");
        let shown = proposal_rows_shown(&second, cx);
        assert_eq!(shown.len(), 1);
        second.update(cx, |workspace, cx| {
            workspace.retry_task_creation(shown[0].2, cx)
        });
        settle(cx);
        let row = scratch
            .storage
            .load_proposal_row(&proposal_id, 0)
            .expect("Can read")
            .expect("there is a line");
        assert_eq!(
            (row.status, row.step, row.task_id.clone()),
            (ProposalRowStatus::Failed, ProposalRowStep::Worktree, None),
            "{row:?}"
        );
        assert!(
            row.reason
                .as_deref()
                .is_some_and(|reason| reason.contains("Manually adopted Task")),
            "shows which Task is using it: {:?}",
            row.reason
        );
        assert_eq!(
            ledger_counts(&scratch.storage, &other_id),
            (0, 0),
            "no ⚑ or created events on the other Task"
        );
        assert!(
            second.update(cx, |workspace, _| workspace
                .slot_for_task_id(&other_id)
                .is_none()),
            "does not open it or send a delegation prompt"
        );
        let shown = proposal_rows_shown(&second, cx);
        assert!(
            matches!(shown.as_slice(), [(0, CreationStage::Failed(_), _)]),
            "{shown:?}"
        );
        std::fs::remove_dir_all(&scratch.base).ok();
    }

    /// Separate Resume presses also create rows of the same repository one at a time in order: two rows with the same title decide on the same branch name
    /// and do not fight over one worktree (the second gets `-2`). If the order is broken, with scheduler seed 2 both rows "succeed" with the same Task
    /// (verified). Run with several seeds.
    #[gpui::test(iterations = 4)]
    fn separate_resumes_of_same_titled_rows_make_two_tasks(cx: &mut gpui::TestAppContext) {
        let Some(scratch) = scratch("same_title") else {
            return;
        };
        cx.update(|cx| settings::init(Some(scratch.settings.clone()), None, cx));
        let (first, cx) = open_window(cx, &scratch, "before");
        let proposal_id = propose(&first, cx, &scratch, &["Fix the parser", "Fix the parser"]);
        approve_crashing_at(&first, cx, &proposal_id, Some((0, RowCheckpoint::Start)));
        let (second, cx) = open_window(cx, &scratch, "after");
        let shown = proposal_rows_shown(&second, cx);
        assert_eq!(shown.len(), 2, "{shown:?}");
        second.update(cx, |workspace, cx| {
            workspace.retry_task_creation(shown[0].2, cx);
            workspace.retry_task_creation(shown[1].2, cx);
        });
        settle(cx);
        let rows = scratch
            .storage
            .load_proposal_rows(&proposal_id)
            .expect("Can read");
        assert!(
            rows.iter()
                .all(|row| row.status == ProposalRowStatus::Succeeded),
            "{rows:?}"
        );
        assert_ne!(rows[0].task_id, rows[1].task_id, "different Tasks");
        assert_eq!(
            task_branches(&scratch.repo),
            vec![
                "task/fix-the-parser".to_string(),
                "task/fix-the-parser-2".to_string()
            ]
        );
        assert_eq!(project::git_worktrees(&scratch.repo).len(), 3);
        std::fs::remove_dir_all(&scratch.base).ok();
    }

    /// If the Task of a row that held back its delegation prompt due to a setup failure is cleaned up (discarded = archived), the row also closes: on the next startup show "Retry"
    /// and do not recreate the cleaned-up Task or send the delegation prompt.
    #[gpui::test]
    fn archiving_a_held_task_closes_its_row(cx: &mut gpui::TestAppContext) {
        let Some(scratch) = scratch("held_archived") else {
            return;
        };
        cx.update(|cx| settings::init(Some(scratch.settings.clone()), None, cx));
        let script = project::worktree_setup_script(&scratch.repo);
        std::fs::create_dir_all(script.parent().expect("location")).expect("can create it");
        std::fs::write(&script, "#!/bin/sh\nexit 1\n").expect("I can write");
        let (first, cx) = open_window(cx, &scratch, "before");
        let proposal_id = propose(&first, cx, &scratch, &["Fix the parser"]);
        approve_crashing_at(&first, cx, &proposal_id, None);
        let task_id = scratch
            .storage
            .load_proposal_row(&proposal_id, 0)
            .expect("Can read")
            .and_then(|row| row.task_id)
            .expect("Task was created");
        first.update(cx, |workspace, cx| {
            let index = workspace.slot_for_task_id(&task_id).expect("Task exists");
            workspace.transition_task_space(index, TaskPhase::Archived, "task_discarded", None, cx);
            assert!(workspace.chrome.held_proposal_rows.is_empty());
        });
        settle(cx);
        assert_eq!(
            scratch
                .storage
                .load_proposal_row(&proposal_id, 0)
                .expect("Can read")
                .map(|row| row.status),
            Some(ProposalRowStatus::Discarded)
        );
        let (second, cx) = open_window(cx, &scratch, "after");
        assert!(proposal_rows_shown(&second, cx).is_empty());
        std::fs::remove_dir_all(&scratch.base).ok();
    }

    /// A failed row can be retried even while the rest of this round is being created (the "working" marker on finished rows is
    /// removed immediately). The pressed row is created in order after the current round for that repository finishes.
    #[gpui::test]
    fn a_failed_row_can_be_retried_while_the_same_run_continues(cx: &mut gpui::TestAppContext) {
        let Some(scratch) = scratch("retry_mid_run") else {
            return;
        };
        cx.update(|cx| settings::init(Some(scratch.settings.clone()), None, cx));
        let (first, cx) = open_window(cx, &scratch, "only");
        let refs = scratch
            .repo
            .join(".git")
            .join("refs")
            .join("heads")
            .join("task");
        std::fs::create_dir_all(&refs).expect("I can make it");
        let lock = refs.join("rope-buffer.lock");
        std::fs::write(&lock, "").expect("I can write");
        let proposal_id = propose(&first, cx, &scratch, &["Rope buffer", "Write README"]);
        first.update(cx, |workspace, cx| {
            workspace.approve_captain_proposal(&proposal_id, cx)
        });
        // Advance step by step until row 1 becomes "Failed" (row 2 is still in this round).
        let row_stage = |workspace: &Workspace, row: usize| {
            workspace
                .chrome
                .task_creations
                .iter()
                .find(|creation| {
                    creation
                        .proposal_row
                        .as_ref()
                        .is_some_and(|record| record.row == row)
                })
                .map(|creation| (creation.id, creation.stage.clone()))
        };
        let mut steps = 0;
        let failed = loop {
            if let Some((id, CreationStage::Failed(_))) =
                first.read_with(cx, |workspace, _| row_stage(workspace, 0))
            {
                break id;
            }
            assert!(cx.executor().tick(), "stopped before row 1 failed");
            steps += 1;
            assert!(steps < 100_000, "row 1 never fails");
        };
        assert!(
            first
                .read_with(cx, |workspace, _| row_stage(workspace, 1))
                .is_some(),
            "row 2 is still being created (part of this round)"
        );
        std::fs::remove_file(&lock).expect("can remove");
        first.update(cx, |workspace, cx| {
            workspace.retry_task_creation(failed, cx)
        });
        assert!(
            first
                .read_with(cx, |workspace, _| row_stage(workspace, 0))
                .is_some(),
            "does not remove it when another window is working on it"
        );
        settle(cx);
        let rows = scratch
            .storage
            .load_proposal_rows(&proposal_id)
            .expect("Can read");
        assert!(
            rows.iter()
                .all(|row| row.status == ProposalRowStatus::Succeeded),
            "{rows:?}"
        );
        assert_eq!(
            task_branches(&scratch.repo),
            vec![
                "task/rope-buffer".to_string(),
                "task/write-readme".to_string()
            ]
        );
        std::fs::remove_dir_all(&scratch.base).ok();
    }
}
