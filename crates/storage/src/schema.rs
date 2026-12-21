//! Table definitions and record types: one redb table per former SQL table, the JSON row
//! encodings stored in them, and the public records the query modules return.

use anyhow::{Context as _, Result};
use redb::TableDefinition;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

/// Single definition of the Task lifecycle (FLEET-CONTROL-PLAN P0). GUI, CLI, and MCP share this enum;
/// strings appear only at the DB and process boundaries (CLI and MCP arguments).
/// IntegrationSpace is not a phase but [`SpaceKind::Integration`] (a space kind, a separate axis).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TaskPhase {
    Planned,
    Working,
    Blocked,
    ReviewReady,
    ChangesRequested,
    MergeReady,
    Integrating,
    Integrated,
    Failed,
    Archived,
}

impl TaskPhase {
    /// For enumeration in transition pipelines etc. (declaration order roughly follows lifecycle progress).
    pub const ALL: [TaskPhase; 10] = [
        TaskPhase::Planned,
        TaskPhase::Working,
        TaskPhase::Blocked,
        TaskPhase::ReviewReady,
        TaskPhase::ChangesRequested,
        TaskPhase::MergeReady,
        TaskPhase::Integrating,
        TaskPhase::Integrated,
        TaskPhase::Failed,
        TaskPhase::Archived,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Planned => "planned",
            Self::Working => "working",
            Self::Blocked => "blocked",
            Self::ReviewReady => "review_ready",
            Self::ChangesRequested => "changes_requested",
            Self::MergeReady => "merge_ready",
            Self::Integrating => "integrating",
            Self::Integrated => "integrated",
            Self::Failed => "failed",
            Self::Archived => "archived",
        }
    }

    /// Strict parse. At boundaries (CLI/MCP), turn `None` into an invalid-phase error;
    /// when restoring from the DB, read leniently with `unwrap_or(TaskPhase::Planned)`.
    pub fn from_str(value: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|phase| phase.as_str() == value)
    }
}

/// Space kind. An IntegrationSpace (the main worktree of the integration target) has no Task lifecycle.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpaceKind {
    Integration,
    Task,
}

impl SpaceKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Integration => "integration",
            Self::Task => "task",
        }
    }
}

/// Persistent unit of work in Fleet mode. Its primary key is a stable `id`, not a UI cell position,
/// so task identity survives closing worktrees and reordering rails.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskSpaceRecord {
    pub id: String,
    /// Key grouping tasks in the same Git repository (including the remote host).
    pub repository_id: String,
    pub root: PathBuf,
    pub branch: Option<String>,
    pub title: String,
    /// Whether this is an Integration or a Task. For DB compatibility, the phase column stores `integration`
    /// (so existing DBs can be read without migration; this is confined to storage).
    pub kind: SpaceKind,
    pub phase: TaskPhase,
    pub base_oid: Option<String>,
    pub head_oid: Option<String>,
    pub result_summary: Option<String>,
    /// Ids of other tasks this task waits on (P6, dependency wait). The DB uses an additional table `task_deps`
    /// (no new columns, so existing DBs can be extended without migration).
    pub depends_on: Vec<String>,
    /// Id of the task this one was branched from (O21, A07, parent-child). The DB uses an additional table `task_parents`.
    /// Upsert writes only when `Some` (so a writer that does not know the parent, e.g. a CLI update, does not erase the relation).
    pub parent: Option<String>,
    pub created_at: i64,
    pub updated_at: i64,
}

impl TaskSpaceRecord {
    /// Value written to the DB phase column (kind=Integration uses the sentinel `integration`).
    pub(crate) fn phase_column(&self) -> &'static str {
        match self.kind {
            SpaceKind::Integration => "integration",
            SpaceKind::Task => self.phase.as_str(),
        }
    }

    /// Restore (kind, phase) from the DB phase column. Unknown values fall back to Task/Planned.
    pub(crate) fn parse_phase_column(value: &str) -> (SpaceKind, TaskPhase) {
        if value == "integration" {
            (SpaceKind::Integration, TaskPhase::Planned)
        } else {
            (
                SpaceKind::Task,
                TaskPhase::from_str(value).unwrap_or(TaskPhase::Planned),
            )
        }
    }
}

/// Extra information for one Chat-mode thread ([`Storage::load_thread_chats`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThreadChatRecord {
    pub thread_id: String,
    /// The chat folder (absolute path); `None` if no message has been sent yet.
    pub dir: Option<String>,
    pub pinned: bool,
    /// Files and folders passed by the user (absolute paths, in the order given).
    pub attachments: Vec<String>,
    /// Of those, the ones for which writing was approved henceforth in this chat.
    pub write_grants: Vec<String>,
}

/// Status of a change-review note (unsent / sent / resolved). The strings appear only in the DB.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ReviewNoteState {
    Unsent,
    Sent,
    Resolved,
}

impl ReviewNoteState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Unsent => "unsent",
            Self::Sent => "sent",
            Self::Resolved => "resolved",
        }
    }

    /// Unknown values are read as unsent (safer to be able to send again than to lose an unsent note).
    pub fn from_str_lossy(value: &str) -> Self {
        match value {
            "sent" => Self::Sent,
            "resolved" => Self::Resolved,
            _ => Self::Unsent,
        }
    }
}

/// One change-review note ([`Storage::load_review_notes`]). `scope` is the grouping unit (Fleet = task,
/// Editor = the project TaskSpace id). `target` is JSON describing the target (a diff line, later a page element),
/// with contents decided by the caller (storage does not interpret it). Only the kind is exposed as `target_kind` for filtering.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReviewNoteRecord {
    pub id: String,
    pub scope: String,
    pub target_kind: String,
    pub target: String,
    pub body: String,
    pub state: ReviewNoteState,
    /// Time it was last sent to the agent (unix ms). Used to restore "sent" when reopening a resolved note.
    pub sent_at: Option<i64>,
    pub created_at: i64,
    pub updated_at: i64,
}

/// Usage for one turn (O11, [`Storage::record_turn_usage`]). Values are kept exactly as reported by the agent.
/// **Write unreported values as `None`** (not 0, which would conclude they were unused, R08).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct TurnUsageRecord {
    pub thread_id: String,
    /// Label of the agent that spoke (same spelling as `threads.agent`, e.g. `Claude Code`).
    pub agent: String,
    /// Time the turn ended (unix ms). Key for daily aggregation.
    pub ended_at: i64,
    /// Tokens for this turn; `None` if the agent did not report (NULL in the ledger).
    pub tokens: Option<TurnTokenCounts>,
    /// Estimated cost for this turn (USD); `None` if the agent did not provide it. Not the actual bill.
    pub cost_usd: Option<f64>,
    /// Cumulative conversation cost reported by the agent (USD); baseline for the next turn delta.
    pub session_cost_usd: Option<f64>,
}

/// Token breakdown for a turn (as reported by the agent).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct TurnTokenCounts {
    pub input: u64,
    pub output: u64,
    pub cached_read: u64,
    pub cached_write: u64,
    pub total: u64,
}

/// One row of date × agent aggregation ([`Storage::daily_usage`], Stats screen).
#[derive(Debug, Clone, PartialEq)]
pub struct DailyUsage {
    /// Number of days since the local epoch (1970-01-01 = 0).
    pub day: i64,
    pub agent: String,
    pub turns: i64,
    /// Total tokens; `None` if no turn that day for that agent reported tokens.
    pub total_tokens: Option<i64>,
    /// Number of turns that reported tokens (if less than `turns`, the total is only a lower bound).
    pub token_turns: i64,
    /// Total estimated cost (USD); `None` if no turn that day for that agent reported cost.
    pub cost_usd: Option<f64>,
    /// Number of turns that reported cost (if less than `turns`, the total is only a lower bound).
    pub cost_turns: i64,
}

/// One full-text search hit ([`Storage::search_thread_turns`], O15). One per thread, the latest matching
/// utterance in that thread.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TurnSearchHit {
    pub thread_id: String,
    pub thread_name: String,
    /// Thread owner (`threads.project`): a TaskSpace stable id, `mycoder:chat` for Chat, or
    /// a project display name in rows from older versions.
    pub project: String,
    pub color_index: i64,
    pub archived: bool,
    /// Row id of the matching turn (used as a marker for how far to load when opening).
    pub turn_id: i64,
    /// `user` / `agent`。
    pub role: String,
    /// Excerpt around the match (from [`SEARCH_EXCERPT_BEFORE`] characters before the first match, up to
    /// [`SEARCH_EXCERPT_CHARS`] characters). The full text is not returned (so long utterances do not bloat results).
    /// Sides cut off are marked with `…`.
    pub excerpt: String,
    /// Time of the matching turn (unix ms).
    pub created_at: i64,
    /// Thread start time and last human input time (unix ms, derived as in [`Storage::load_all_threads`]).
    /// Used as metadata when opening a thread from a search hit.
    pub thread_created_at: i64,
    pub thread_last_input_at: Option<i64>,
}

/// Full-text excerpt: how many characters before the first match to start from.
pub const SEARCH_EXCERPT_BEFORE: i64 = 80;
/// Full-text excerpt: maximum characters returned per hit (the full text is not returned, capping result size).
pub const SEARCH_EXCERPT_CHARS: i64 = 400;
/// Maximum hits returned per search (also caps the caller `limit`).
pub const SEARCH_MAX_HITS: usize = 200;
/// Maximum query length in characters; longer queries are searched by their prefix only.
pub const SEARCH_QUERY_MAX_CHARS: usize = 200;

/// Append-only events of the Task lifecycle. Wait/orchestration state is read from this log and
/// `task_spaces.phase`, not from transient UI state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskEventRecord {
    pub id: i64,
    pub task_id: String,
    pub kind: String,
    pub payload: String,
    pub created_at: i64,
}

/// One ledger entry filtered by repository (material for Captain wake, FLEET §5.3).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepositoryEvent {
    pub event: TaskEventRecord,
    /// The task title; `None` for events not attached to a task, such as proposal events.
    pub title: Option<String>,
}

/// Decision on a proposal (FLEET §5.5).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProposalStatus {
    Pending,
    Approved,
    Rejected,
}

impl ProposalStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            ProposalStatus::Pending => "pending",
            ProposalStatus::Approved => "approved",
            ProposalStatus::Rejected => "rejected",
        }
    }

    pub fn from_str(value: &str) -> Option<Self> {
        match value {
            "pending" => Some(ProposalStatus::Pending),
            "approved" => Some(ProposalStatus::Approved),
            "rejected" => Some(ProposalStatus::Rejected),
            _ => None,
        }
    }
}

/// A proposal can no longer be decided (another window decided first, or it is absent from the DB). A type that separates this
/// from a genuine DB failure (the UI can restore the card and let the user retry on DB failure, but not in this case, R09).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProposalNotPending {
    pub id: String,
    /// No row in the DB (`false` = the row exists but was already decided).
    pub missing: bool,
}

impl std::fmt::Display for ProposalNotPending {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.missing {
            write!(formatter, "proposal not found: {}", self.id)
        } else {
            write!(formatter, "proposal was already decided: {}", self.id)
        }
    }
}

impl std::error::Error for ProposalNotPending {}

/// Captain proposal (FLEET §5.5). No worktree is created until it is approved.
/// `tasks` is kept as a JSON string (the row shape is decided by workspace, storage does not interpret it).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CaptainProposalRecord {
    pub id: String,
    pub repository_id: String,
    /// Root of the integration space (main worktree). Worktrees are branched from here on approval.
    pub root: PathBuf,
    /// Reason for the breakdown added by Captain.
    pub note: Option<String>,
    pub tasks: String,
    pub status: ProposalStatus,
    /// Decision result (approved rows, removed rows, etc. as JSON).
    pub outcome: Option<String>,
    pub created_at: i64,
    pub resolved_at: Option<i64>,
}

/// Execution state of one row of an approved proposal (FLEET §5.5, UX-CODE-REVIEW R09). `Waiting` is written
/// in the same transaction as approval, then advanced step by step. If mycoder crashes midway, the row stays `Waiting` / `Creating`
/// (restored as an interrupted row at startup).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProposalRowStatus {
    /// Approved; nothing created yet.
    Waiting,
    /// Creating (at step `step`).
    Creating,
    /// Delegation instructions delivered to the assignee.
    Succeeded,
    /// Failed at step `step` (`reason`). Can be retried from that step.
    Failed,
    /// Stopped by a human (record closed).
    Discarded,
}

impl ProposalRowStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Waiting => "waiting",
            Self::Creating => "creating",
            Self::Succeeded => "succeeded",
            Self::Failed => "failed",
            Self::Discarded => "discarded",
        }
    }

    pub fn from_str(value: &str) -> Option<Self> {
        match value {
            "waiting" => Some(Self::Waiting),
            "creating" => Some(Self::Creating),
            "succeeded" => Some(Self::Succeeded),
            "failed" => Some(Self::Failed),
            "discarded" => Some(Self::Discarded),
            _ => None,
        }
    }

    /// Not finished (restored at startup, can be resumed).
    pub fn is_open(self) -> bool {
        matches!(self, Self::Waiting | Self::Creating | Self::Failed)
    }
}

/// Steps for a proposal row (in declaration order). For `Creating` / `Failed` rows, this is the **next step to run** (the failed step).
/// Written before the step, so a crash retries that step. Retries reuse what already exists (no duplicate creation for the same row).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ProposalRowStep {
    /// Branch and worktree (name and location are written to `branch` / `target` before creation).
    Worktree,
    /// `task_shared` links, `.worktreeinclude`, and setup scripts.
    Setup,
    /// Open on a rail and register in the ledger (the task id is written in the same transaction as registration).
    Register,
    /// Start the assignee thread.
    Spawn,
    /// Send the delegation instructions.
    Send,
}

impl ProposalRowStep {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Worktree => "worktree",
            Self::Setup => "setup",
            Self::Register => "register",
            Self::Spawn => "spawn",
            Self::Send => "send",
        }
    }

    pub fn from_str(value: &str) -> Option<Self> {
        match value {
            "worktree" => Some(Self::Worktree),
            "setup" => Some(Self::Setup),
            "register" => Some(Self::Register),
            "spawn" => Some(Self::Spawn),
            "send" => Some(Self::Send),
            _ => None,
        }
    }
}

/// Execution record of one proposal row (DB `captain_proposal_rows`, keyed by proposal id + row number).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProposalRowRecord {
    pub proposal_id: String,
    /// Position in the proposal `tasks` (zero-based).
    pub row: usize,
    pub status: ProposalRowStatus,
    pub step: ProposalRowStep,
    /// Chosen branch name and worktree location, written **before** creating the worktree (so a retry uses the same name).
    pub branch: Option<String>,
    pub target: Option<PathBuf>,
    /// Id of the registered task (written in the same transaction as registration).
    pub task_id: Option<String>,
    /// Failure reason. If `Creating` at the `Register` step, the reason setup failed (the assignee is held back after registration).
    pub reason: Option<String>,
    pub updated_at: i64,
}

impl ProposalRowRecord {
    /// Row right after approval (nothing created yet).
    pub fn waiting(proposal_id: &str, row: usize) -> Self {
        Self {
            proposal_id: proposal_id.to_string(),
            row,
            status: ProposalRowStatus::Waiting,
            step: ProposalRowStep::Worktree,
            branch: None,
            target: None,
            task_id: None,
            reason: None,
            updated_at: 0,
        }
    }
}

/// A row restored at startup ([`Storage::load_open_proposal_rows`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenProposalRow {
    pub record: ProposalRowRecord,
    /// The row proposal (its content = `tasks` JSON and the integration repository).
    pub proposal: CaptainProposalRecord,
    /// Current phase of the task registered by the row (`None` if unregistered or absent from the ledger).
    pub task_phase: Option<TaskPhase>,
}
/// One file of a checkpoint card ([`Storage::load_checkpoint_card`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckpointFileRecord {
    pub path: PathBuf,
    /// Content just before the turn (`None` = the file did not exist then).
    pub before: Option<String>,
    /// SHA-256 hex of the content just after the turn (`None` = absent then).
    /// Meaningful only when [`CheckpointRecord::stamped`] is true.
    pub after: Option<String>,
}

/// Everything the checkpoint card shows: the pre-change snapshot plus the stamped post-turn hashes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckpointRecord {
    pub id: i64,
    pub label: String,
    pub created_at: i64,
    /// Whether the post-turn hashes were stamped (the turn ended and the hook recorded them).
    /// False = still mid-turn (or the checkpoint predates stamping), so "changed since" cannot be judged.
    pub stamped: bool,
    pub files: Vec<CheckpointFileRecord>,
}
// ── redb tables (one per former SQL table) ──────────────────────────────────────────

pub(crate) const WINDOW_SESSIONS: TableDefinition<&str, &str> =
    TableDefinition::new("window_sessions");
pub(crate) const HOT_EXIT: TableDefinition<&[u8], &str> = TableDefinition::new("hot_exit");
pub(crate) const THREADS: TableDefinition<&str, &str> = TableDefinition::new("threads");
pub(crate) const TURNS: TableDefinition<u64, &str> = TableDefinition::new("turns");
/// Secondary index: `thread_id \0 u64be(turn id)` → unit, so per-thread scans keep id order.
pub(crate) const TURNS_BY_THREAD: TableDefinition<&[u8], ()> =
    TableDefinition::new("turns_by_thread");
pub(crate) const TURN_USAGE: TableDefinition<u64, &str> = TableDefinition::new("turn_usage");
pub(crate) const THREAD_SESSIONS: TableDefinition<&str, &str> =
    TableDefinition::new("thread_sessions");
pub(crate) const THREAD_PAST_SESSIONS: TableDefinition<&str, &str> =
    TableDefinition::new("thread_past_sessions");
pub(crate) const THREAD_CUSTOM_NAMES: TableDefinition<&str, u64> =
    TableDefinition::new("thread_custom_names");
pub(crate) const THREAD_MUTES: TableDefinition<&str, u64> = TableDefinition::new("thread_mutes");
pub(crate) const THREAD_UNSEEN: TableDefinition<&str, u64> = TableDefinition::new("thread_unseen");
pub(crate) const THREAD_CHATS: TableDefinition<&str, &str> = TableDefinition::new("thread_chats");
pub(crate) const CHECKPOINTS: TableDefinition<u64, &str> = TableDefinition::new("checkpoints");
/// `u64be(checkpoint id) \0 path` → content hash (empty string = file did not exist).
pub(crate) const CHECKPOINT_FILES: TableDefinition<&[u8], &str> =
    TableDefinition::new("checkpoint_files");
/// `scope \0 path` → 0xRRGGBB.
pub(crate) const PROJECT_COLORS: TableDefinition<&[u8], u64> =
    TableDefinition::new("project_colors");
pub(crate) const LOCAL_PROJECTS: TableDefinition<&str, &str> =
    TableDefinition::new("local_projects");
pub(crate) const SEARCH_HISTORY: TableDefinition<&str, &str> =
    TableDefinition::new("search_history");
pub(crate) const TASK_SPACES: TableDefinition<&str, &str> = TableDefinition::new("task_spaces");
/// `task id \0 depends-on id` → unit (per-task prefix scans return deps sorted).
pub(crate) const TASK_DEPS: TableDefinition<&[u8], ()> = TableDefinition::new("task_deps");
pub(crate) const TASK_PARENTS: TableDefinition<&str, &str> = TableDefinition::new("task_parents");
pub(crate) const TASK_EVENTS: TableDefinition<u64, &str> = TableDefinition::new("task_events");
pub(crate) const CAPTAIN_CURSORS: TableDefinition<&str, u64> =
    TableDefinition::new("captain_cursors");
pub(crate) const CAPTAIN_PROPOSALS: TableDefinition<&str, &str> =
    TableDefinition::new("captain_proposals");
/// `proposal id \0 u64be(row index)` → row record.
pub(crate) const CAPTAIN_PROPOSAL_ROWS: TableDefinition<&[u8], &str> =
    TableDefinition::new("captain_proposal_rows");
pub(crate) const REVIEW_NOTES: TableDefinition<&str, &str> = TableDefinition::new("review_notes");
/// Autoincrement counters (`last_insert_rowid()` equivalents) and the schema marker.
pub(crate) const META: TableDefinition<&str, u64> = TableDefinition::new("meta");
// ── row encodings (serde; public record types stay serde-free) ──────────────────────

#[derive(Serialize, Deserialize)]
pub(crate) struct WindowRow {
    pub(crate) payload: String,
    pub(crate) created_at: i64,
    pub(crate) updated_at: i64,
    pub(crate) closed_at: Option<i64>,
}

#[derive(Serialize, Deserialize)]
pub(crate) struct ThreadRow {
    pub(crate) name: String,
    pub(crate) color_index: i64,
    pub(crate) project: String,
    pub(crate) branch: Option<String>,
    pub(crate) agent: Option<String>,
    pub(crate) model: Option<String>,
    pub(crate) tokens_used: i64,
    pub(crate) tokens_limit: i64,
    pub(crate) archived: bool,
    pub(crate) created_at: i64,
    pub(crate) updated_at: i64,
}

#[derive(Serialize, Deserialize, Clone)]
pub(crate) struct TurnRow {
    pub(crate) thread_id: String,
    pub(crate) role: String,
    pub(crate) content: String,
    pub(crate) created_at: i64,
}

#[derive(Serialize, Deserialize)]
pub(crate) struct UsageRow {
    pub(crate) thread_id: String,
    pub(crate) agent: String,
    pub(crate) ended_at: i64,
    pub(crate) input: Option<i64>,
    pub(crate) output: Option<i64>,
    pub(crate) cached_read: Option<i64>,
    pub(crate) cached_write: Option<i64>,
    pub(crate) total: Option<i64>,
    pub(crate) cost_usd: Option<f64>,
    pub(crate) session_cost_usd: Option<f64>,
}

#[derive(Serialize, Deserialize, Default)]
pub(crate) struct ThreadChatRow {
    pub(crate) dir: Option<String>,
    pub(crate) pinned: bool,
    pub(crate) attachments: Vec<String>,
    pub(crate) grants: Vec<String>,
    pub(crate) updated_at: i64,
}

#[derive(Serialize, Deserialize)]
pub(crate) struct CheckpointRow {
    pub(crate) thread_id: String,
    pub(crate) label: String,
    pub(crate) created_at: i64,
    /// Post-turn content hashes, stamped when the turn ended ([`Storage::stamp_checkpoint`]).
    /// Old rows have no field (serde default) and read as "not stamped".
    #[serde(default)]
    pub(crate) post_turn: Option<Vec<CheckpointPostFile>>,
}

/// One file's post-turn state in a checkpoint row (hash only; the content itself is not kept).
#[derive(Serialize, Deserialize)]
pub(crate) struct CheckpointPostFile {
    pub(crate) path: String,
    /// SHA-256 hex of the content after the turn; `None` = the file did not exist after the turn.
    pub(crate) hash: Option<String>,
}

#[derive(Serialize, Deserialize)]
pub(crate) struct LocalProjectRow {
    pub(crate) name: String,
    pub(crate) opened_at: i64,
}

#[derive(Serialize, Deserialize)]
pub(crate) struct TaskSpaceRow {
    pub(crate) repository_id: String,
    pub(crate) root: String,
    pub(crate) branch: Option<String>,
    pub(crate) title: String,
    /// The former `phase` column (kind=Integration uses the `integration` sentinel).
    pub(crate) phase: String,
    pub(crate) base_oid: Option<String>,
    pub(crate) head_oid: Option<String>,
    pub(crate) result_summary: Option<String>,
    pub(crate) created_at: i64,
    pub(crate) updated_at: i64,
}

impl TaskSpaceRow {
    pub(crate) fn from_record(task: &TaskSpaceRecord, now: i64) -> Self {
        Self {
            repository_id: task.repository_id.clone(),
            root: task.root.to_string_lossy().into_owned(),
            branch: task.branch.clone(),
            title: task.title.clone(),
            phase: task.phase_column().to_string(),
            base_oid: task.base_oid.clone(),
            head_oid: task.head_oid.clone(),
            result_summary: task.result_summary.clone(),
            created_at: if task.created_at > 0 {
                task.created_at
            } else {
                now
            },
            updated_at: now,
        }
    }
}

#[derive(Serialize, Deserialize, Clone)]
pub(crate) struct TaskEventRow {
    pub(crate) task_id: String,
    pub(crate) kind: String,
    pub(crate) payload: String,
    pub(crate) created_at: i64,
}

#[derive(Serialize, Deserialize)]
pub(crate) struct ProposalRowData {
    pub(crate) repository_id: String,
    pub(crate) root: String,
    pub(crate) note: Option<String>,
    pub(crate) tasks: String,
    pub(crate) status: String,
    pub(crate) outcome: Option<String>,
    pub(crate) created_at: i64,
    pub(crate) resolved_at: Option<i64>,
}

impl ProposalRowData {
    pub(crate) fn from_record(proposal: &CaptainProposalRecord) -> Self {
        Self {
            repository_id: proposal.repository_id.clone(),
            root: proposal.root.to_string_lossy().into_owned(),
            note: proposal.note.clone(),
            tasks: proposal.tasks.clone(),
            status: proposal.status.as_str().to_string(),
            outcome: proposal.outcome.clone(),
            created_at: proposal.created_at,
            resolved_at: proposal.resolved_at,
        }
    }
}

#[derive(Serialize, Deserialize)]
pub(crate) struct ProposalRowRec {
    pub(crate) row: usize,
    pub(crate) status: String,
    pub(crate) step: String,
    pub(crate) branch: Option<String>,
    pub(crate) target: Option<String>,
    pub(crate) task_id: Option<String>,
    pub(crate) reason: Option<String>,
    pub(crate) updated_at: i64,
}

impl ProposalRowRec {
    pub(crate) fn from_record(record: &ProposalRowRecord, now: i64) -> Self {
        Self {
            row: record.row,
            status: record.status.as_str().to_string(),
            step: record.step.as_str().to_string(),
            branch: record.branch.clone(),
            target: record
                .target
                .as_ref()
                .map(|target| target.to_string_lossy().into_owned()),
            task_id: record.task_id.clone(),
            reason: record.reason.clone(),
            updated_at: now,
        }
    }

    pub(crate) fn into_record(self, proposal_id: String) -> Result<ProposalRowRecord> {
        Ok(ProposalRowRecord {
            proposal_id,
            row: self.row,
            status: ProposalRowStatus::from_str(&self.status).context("row status value")?,
            step: ProposalRowStep::from_str(&self.step).context("row step value")?,
            branch: self.branch,
            target: self.target.map(PathBuf::from),
            task_id: self.task_id,
            reason: self.reason,
            updated_at: self.updated_at,
        })
    }
}

#[derive(Serialize, Deserialize, Clone)]
pub(crate) struct ReviewNoteRow {
    pub(crate) scope: String,
    pub(crate) target_kind: String,
    pub(crate) target: String,
    pub(crate) body: String,
    pub(crate) state: String,
    pub(crate) sent_at: Option<i64>,
    pub(crate) created_at: i64,
    pub(crate) updated_at: i64,
}

impl ReviewNoteRow {
    pub(crate) fn from_record(note: &ReviewNoteRecord) -> Self {
        Self {
            scope: note.scope.clone(),
            target_kind: note.target_kind.clone(),
            target: note.target.clone(),
            body: note.body.clone(),
            state: note.state.as_str().to_string(),
            sent_at: note.sent_at,
            created_at: note.created_at,
            updated_at: note.updated_at,
        }
    }

    pub(crate) fn into_record(self, id: String) -> ReviewNoteRecord {
        ReviewNoteRecord {
            id,
            scope: self.scope,
            target_kind: self.target_kind,
            target: self.target,
            body: self.body,
            state: ReviewNoteState::from_str_lossy(&self.state),
            sent_at: self.sent_at,
            created_at: self.created_at,
            updated_at: self.updated_at,
        }
    }
}
