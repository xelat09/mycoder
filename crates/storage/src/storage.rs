//! storage — local persistence (redb, a pure-Rust embedded key-value store, MIT/Apache-2.0).
//!
//! Scope is limited to hot exit / thread persistence / per-turn usage (O11) / checkpoint
//! metadata (**only**); settings and todos.md keep "the file is the truth". Do not let redb
//! types leak outside this crate. Originally turso/SQLite (DECISIONS 2026-07-16); swapped to
//! redb 2026-11-30 for binary size — the data is key-value shaped and small, and search was
//! already a LIKE scan. A legacy SQLite file is renamed to `*.unused-sqlite` on open (not migrated).
//!
//! **Threading model**: redb is synchronous, but callers get the same **blocking API** as
//! before, serialized on one dedicated worker thread plus a channel (callers must call from a
//! background executor, never the UI thread, §9). All queries are full/prefix scans in Rust —
//! the tables hold app-state-sized row counts, so scans cost microseconds to low milliseconds.
//!
//! **Encoding**: one redb table per former SQL table. Keys are strings (`\0`-joined composite
//! keys) or `u64` (autoincrement rows); values are JSON (serde). `NULL` columns are `None`
//! fields (never 0, R08). Autoincrement ids live as counters in the `meta` table, bumped in
//! the same write transaction as the insert (the `last_insert_rowid()` equivalent).
// Clippy baseline: should_implement_trait: these `from_str` helpers intentionally return `Option`, not `FromStr::Result`.
#![allow(clippy::should_implement_trait)]

use anyhow::{Context as _, Result};
#[allow(unused_imports)] // `begin_read` resolves through this trait in the test module
use redb::{Database, ReadableDatabase as _, ReadableTable, TableDefinition};
use serde::{Deserialize, Serialize};
use std::ops::Bound;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::{SystemTime, UNIX_EPOCH};

/// One job sent to the worker (a closure executed on the DB).
type Job = Box<dyn FnOnce(&Database) + Send>;

/// Handle to the local DB. Clones are cheap (internally just a channel sender).
#[derive(Clone)]
pub struct Storage {
    inner: std::sync::Arc<StorageInner>,
}

struct StorageInner {
    sender: std::mem::ManuallyDrop<mpsc::Sender<Job>>,
    worker: std::sync::Mutex<Option<std::thread::JoinHandle<()>>>,
}

impl Drop for StorageInner {
    fn drop(&mut self) {
        // Close the channel so the worker finishes its loop, then wait for it to exit: the
        // redb file lock is released when the worker's `Database` drops, and callers (tests,
        // quick relaunches) may open the DB again immediately after the last handle drops.
        unsafe { std::mem::ManuallyDrop::drop(&mut self.sender) };
        if let Some(worker) = self.worker.lock().ok().and_then(|mut handle| handle.take()) {
            let _ = worker.join();
        }
    }
}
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
    fn phase_column(&self) -> &'static str {
        match self.kind {
            SpaceKind::Integration => "integration",
            SpaceKind::Task => self.phase.as_str(),
        }
    }

    /// Restore (kind, phase) from the DB phase column. Unknown values fall back to Task/Planned.
    fn parse_phase_column(value: &str) -> (SpaceKind, TaskPhase) {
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

/// Default DB path. Location decisions are centralized in the `paths` crate (WINDOWS-PORT.md §D1).
/// On Windows use Local, not Roaming (the DB can grow to hundreds of MB).
pub fn default_db_path() -> Option<PathBuf> {
    paths::db_file()
}

/// Default blob directory (content-addressed checkpoint bodies, M12-2).
pub fn default_blobs_dir() -> Option<PathBuf> {
    paths::blobs_dir()
}

/// Write content to a blob using SHA-256 (do not rewrite if present, i.e. deduplicate). Returns the hash in hex.
fn write_blob(blobs_dir: &Path, content: &str) -> Result<String> {
    let hash = sha256_hex(content.as_bytes());
    let dir = blobs_dir.join(&hash[..2]);
    let path = dir.join(&hash);
    if !path.exists() {
        std::fs::create_dir_all(&dir)
            .with_context(|| format!("could not create blob directory: {}", dir.display()))?;
        // Temporary file → rename (never leave a partially written blob).
        let temp = dir.join(format!("{hash}.tmp"));
        std::fs::write(&temp, content).with_context(|| format!("failed to write blob: {hash}"))?;
        std::fs::rename(&temp, &path)
            .with_context(|| format!("failed to finalize blob: {hash}"))?;
    }
    Ok(hash)
}

fn read_blob(blobs_dir: &Path, hash: &str) -> Result<String> {
    let path = blobs_dir.join(&hash[..2]).join(hash);
    std::fs::read_to_string(&path).with_context(|| format!("could not read blob: {hash}"))
}

/// Dependency-free SHA-256 (straightforward FIPS 180-4 implementation), for checkpoint content addressing.
fn sha256_hex(bytes: &[u8]) -> String {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];
    let mut message = bytes.to_vec();
    let bit_len = (bytes.len() as u64).wrapping_mul(8);
    message.push(0x80);
    while message.len() % 64 != 56 {
        message.push(0);
    }
    message.extend_from_slice(&bit_len.to_be_bytes());
    for chunk in message.chunks(64) {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([
                chunk[i * 4],
                chunk[i * 4 + 1],
                chunk[i * 4 + 2],
                chunk[i * 4 + 3],
            ]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let (mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh) =
            (h[0], h[1], h[2], h[3], h[4], h[5], h[6], h[7]);
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);
            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }
        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
        h[5] = h[5].wrapping_add(f);
        h[6] = h[6].wrapping_add(g);
        h[7] = h[7].wrapping_add(hh);
    }
    h.iter().map(|word| format!("{word:08x}")).collect()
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
    payload: String,
    created_at: i64,
    updated_at: i64,
    closed_at: Option<i64>,
}

#[derive(Serialize, Deserialize)]
pub(crate) struct ThreadRow {
    name: String,
    color_index: i64,
    project: String,
    branch: Option<String>,
    agent: Option<String>,
    model: Option<String>,
    tokens_used: i64,
    tokens_limit: i64,
    archived: bool,
    created_at: i64,
    updated_at: i64,
}

#[derive(Serialize, Deserialize, Clone)]
pub(crate) struct TurnRow {
    thread_id: String,
    role: String,
    content: String,
    created_at: i64,
}

#[derive(Serialize, Deserialize)]
pub(crate) struct UsageRow {
    thread_id: String,
    agent: String,
    ended_at: i64,
    input: Option<i64>,
    output: Option<i64>,
    cached_read: Option<i64>,
    cached_write: Option<i64>,
    total: Option<i64>,
    cost_usd: Option<f64>,
    session_cost_usd: Option<f64>,
}

#[derive(Serialize, Deserialize, Default)]
pub(crate) struct ThreadChatRow {
    dir: Option<String>,
    pinned: bool,
    attachments: Vec<String>,
    grants: Vec<String>,
    updated_at: i64,
}

#[derive(Serialize, Deserialize)]
pub(crate) struct CheckpointRow {
    thread_id: String,
    label: String,
    created_at: i64,
}

#[derive(Serialize, Deserialize)]
pub(crate) struct LocalProjectRow {
    name: String,
    opened_at: i64,
}

#[derive(Serialize, Deserialize)]
pub(crate) struct TaskSpaceRow {
    repository_id: String,
    root: String,
    branch: Option<String>,
    title: String,
    /// The former `phase` column (kind=Integration uses the `integration` sentinel).
    phase: String,
    base_oid: Option<String>,
    head_oid: Option<String>,
    result_summary: Option<String>,
    created_at: i64,
    updated_at: i64,
}

impl TaskSpaceRow {
    fn from_record(task: &TaskSpaceRecord, now: i64) -> Self {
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
    task_id: String,
    kind: String,
    payload: String,
    created_at: i64,
}

#[derive(Serialize, Deserialize)]
pub(crate) struct ProposalRowData {
    repository_id: String,
    root: String,
    note: Option<String>,
    tasks: String,
    status: String,
    outcome: Option<String>,
    created_at: i64,
    resolved_at: Option<i64>,
}

impl ProposalRowData {
    fn from_record(proposal: &CaptainProposalRecord) -> Self {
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
    row: usize,
    status: String,
    step: String,
    branch: Option<String>,
    target: Option<String>,
    task_id: Option<String>,
    reason: Option<String>,
    updated_at: i64,
}

impl ProposalRowRec {
    fn from_record(record: &ProposalRowRecord, now: i64) -> Self {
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

    fn into_record(self, proposal_id: String) -> Result<ProposalRowRecord> {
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
    scope: String,
    target_kind: String,
    target: String,
    body: String,
    state: String,
    sent_at: Option<i64>,
    created_at: i64,
    updated_at: i64,
}

impl ReviewNoteRow {
    fn from_record(note: &ReviewNoteRecord) -> Self {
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

    fn into_record(self, id: String) -> ReviewNoteRecord {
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

// ── small helpers ───────────────────────────────────────────────────────────────────

fn unix_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis() as i64)
        .unwrap_or(0)
}

/// `\0`-joined two-part key (parts must not contain NUL; ids/paths don't).
pub(crate) fn key2(a: &str, b: &str) -> Vec<u8> {
    let mut key = a.as_bytes().to_vec();
    key.push(0);
    key.extend_from_slice(b.as_bytes());
    key
}

/// `\0`-joined key with a big-endian integer part, so prefix scans iterate in numeric order.
pub(crate) fn key2_num(a: &str, n: u64) -> Vec<u8> {
    let mut key = a.as_bytes().to_vec();
    key.push(0);
    key.extend_from_slice(&n.to_be_bytes());
    key
}

pub(crate) fn parse_key2(key: &[u8]) -> Result<(String, String)> {
    let Some(split) = key.iter().position(|&byte| byte == 0) else {
        anyhow::bail!("composite key is missing the separator");
    };
    let (a, b) = (&key[..split], &key[split + 1..]);
    Ok((
        String::from_utf8(a.to_vec()).context("key part is not UTF-8")?,
        String::from_utf8(b.to_vec()).context("key part is not UTF-8")?,
    ))
}

/// `\0`-joined key: big-endian integer first, string second (`id \0 path`).
pub(crate) fn key_id_str(id: u64, rest: &str) -> Vec<u8> {
    let mut key = id.to_be_bytes().to_vec();
    key.push(0);
    key.extend_from_slice(rest.as_bytes());
    key
}

fn json<T: Serialize>(value: &T) -> String {
    serde_json::to_string(value).expect("storage row is serializable")
}

fn de<T: serde::de::DeserializeOwned>(text: &str) -> Result<T> {
    serde_json::from_str(text).context("stored row does not decode")
}

/// Exclusive upper bound that ends a `prefix` scan (last byte incremented, with carry).
/// `None` when every byte is `0xFF` (the scan has no upper bound).
fn prefix_upper(prefix: &[u8]) -> Option<Vec<u8>> {
    let mut end = prefix.to_vec();
    for byte in end.iter_mut().rev() {
        if *byte < 0xFF {
            *byte += 1;
            return Some(end);
        }
    }
    None
}

/// Collect all `(key, value)` pairs whose key starts with `prefix` (in key order).
fn scan_prefix(
    table: &impl ReadableTable<&'static [u8], &'static str>,
    prefix: &[u8],
) -> Result<Vec<(Vec<u8>, String)>> {
    let upper = prefix_upper(prefix);
    let range = match upper.as_deref() {
        Some(end) => (Bound::Included(prefix), Bound::Excluded(end)),
        None => (Bound::Included(prefix), Bound::Unbounded),
    };
    let mut result = Vec::new();
    for row in table.range(range).context("prefix scan failed")? {
        let (key, value) = row.context("row read failed")?;
        result.push((key.value().to_vec(), value.value().to_string()));
    }
    Ok(result)
}

/// Advance an autoincrement counter in the open write transaction and return the new id.
fn next_id(meta: &mut redb::Table<'_, &'static str, u64>, name: &str) -> Result<u64> {
    let next = meta.get(name)?.map(|value| value.value()).unwrap_or(0) + 1;
    meta.insert(name, next)?;
    Ok(next)
}

/// Create every table up front (the SQL backend did the same with `CREATE TABLE IF NOT EXISTS`),
/// so reads on a fresh store find empty tables instead of missing ones. Idempotent.
fn initialize_schema(db: &Database) -> Result<()> {
    let txn = db.begin_write().context("schema init")?;
    {
        for table in [
            &WINDOW_SESSIONS,
            &THREADS,
            &THREAD_SESSIONS,
            &THREAD_PAST_SESSIONS,
            &THREAD_CHATS,
            &LOCAL_PROJECTS,
            &TASK_SPACES,
            &TASK_PARENTS,
            &CAPTAIN_PROPOSALS,
            &REVIEW_NOTES,
        ] {
            txn.open_table(*table).context("schema init table")?;
        }
        for table in [
            &THREAD_CUSTOM_NAMES,
            &THREAD_MUTES,
            &THREAD_UNSEEN,
            &CAPTAIN_CURSORS,
        ] {
            txn.open_table(*table).context("schema init table")?;
        }
        for table in [&HOT_EXIT, &CHECKPOINT_FILES] {
            txn.open_table(*table).context("schema init table")?;
        }
        for table in [&TURNS_BY_THREAD, &TASK_DEPS] {
            txn.open_table(*table).context("schema init table")?;
        }
        {
            let table = &PROJECT_COLORS;
            txn.open_table(*table).context("schema init table")?;
        }
        for table in [&TURNS, &TURN_USAGE, &TASK_EVENTS, &CHECKPOINTS] {
            txn.open_table(*table).context("schema init table")?;
        }
        txn.open_table(CAPTAIN_PROPOSAL_ROWS)
            .context("schema init table")?;
        let mut meta = txn.open_table(META).context("schema init meta")?;
        meta.insert("schema_version", 1).context("schema version")?;
    }
    txn.commit().context("schema init commit")
}

/// Open the redb store, creating it if absent. A legacy SQLite database (pre-redb builds wrote
/// turso/SQLite files, see DECISIONS 2026-07-16) cannot be opened here: it is renamed to
/// `*.unused-sqlite` once and a fresh store starts — the old file stays on disk untouched.
fn open_or_create(path: &Path) -> Result<Database> {
    if !path.exists() {
        return Database::create(path)
            .with_context(|| format!("could not create DB: {}", path.display()));
    }
    match Database::open(path) {
        Ok(db) => Ok(db),
        Err(open_error) => {
            // Only step aside for files that are clearly not redb stores (legacy SQLite).
            let header = std::fs::read(path).unwrap_or_default();
            if !header.starts_with(b"SQLite format 3\x00") {
                return Err(open_error)
                    .with_context(|| format!("could not open DB: {}", path.display()));
            }
            let mut renamed = path.as_os_str().to_os_string();
            renamed.push(".unused-sqlite");
            let renamed = PathBuf::from(renamed);
            std::fs::rename(path, &renamed).with_context(|| {
                format!(
                    "legacy SQLite DB found but could not move it aside: {}",
                    path.display()
                )
            })?;
            Database::create(path)
                .with_context(|| format!("could not create DB: {}", path.display()))
        }
    }
}

impl Storage {
    /// Open the DB (creating it and initializing the schema if absent). Starts one worker thread.
    /// A legacy turso/SQLite file at `path` is not migrated: it is renamed to `*.unused-sqlite`
    /// and a fresh redb store is created.
    pub fn open(path: &Path) -> Result<Storage> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .with_context(|| format!("could not create DB directory: {}", parent.display()))?;
        }
        let db = open_or_create(path)?;
        initialize_schema(&db)?;
        let (sender, receiver) = mpsc::channel::<Job>();
        let worker = std::thread::Builder::new()
            .name("mycoder-storage".into())
            .spawn(move || {
                // Job loop (exits when all senders are dropped). The thread owns the Database,
                // so the redb file lock is released when the loop ends and `db` drops.
                while let Ok(job) = receiver.recv() {
                    job(&db);
                }
            })
            .context("could not start the storage worker thread")?;
        Ok(Storage {
            inner: std::sync::Arc::new(StorageInner {
                sender: std::mem::ManuallyDrop::new(sender),
                worker: std::sync::Mutex::new(Some(worker)),
            }),
        })
    }

    /// Run a job on the worker and wait for the result (blocking; call from a background executor).
    fn run<T: Send + 'static>(
        &self,
        job: impl FnOnce(&Database) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        let (sender, receiver) = mpsc::channel();
        self.inner
            .sender
            .send(Box::new(move |db| {
                let _ = sender.send(job(db));
            }))
            .ok()
            .context("storage worker has stopped")?;
        receiver.recv().context("storage worker did not respond")?
    }

    // ── hot exit (M10, snapshots of dirty buffers) ──

    /// Upsert a snapshot of a dirty buffer. `scope` is a host identifier
    /// (local = "local", remote = an SSH URI, etc.), separating the same absolute path on local and remote (M13).
    pub fn save_hot_exit(&self, scope: &str, path: &Path, content: &str) -> Result<()> {
        let key = key2(scope, &path.to_string_lossy());
        let content = content.to_string();
        self.run(move |db| {
            let txn = db.begin_write().context("hot_exit write")?;
            {
                let mut table = txn.open_table(HOT_EXIT).context("hot_exit table")?;
                table
                    .insert(key.as_slice(), content.as_str())
                    .context("failed to write hot_exit")?;
            }
            txn.commit().context("hot_exit commit")
        })
    }

    /// Delete one snapshot (saved, tab closed, or buffer became clean).
    pub fn remove_hot_exit(&self, scope: &str, path: &Path) -> Result<()> {
        let key = key2(scope, &path.to_string_lossy());
        self.run(move |db| {
            let txn = db.begin_write().context("hot_exit write")?;
            {
                let mut table = txn.open_table(HOT_EXIT).context("hot_exit table")?;
                table
                    .remove(key.as_slice())
                    .context("failed to delete hot_exit")?;
            }
            txn.commit().context("hot_exit commit")
        })
    }

    /// Read all snapshots (for restore suggestions at startup). Returns `(scope, path, content)`.
    pub fn load_hot_exit_all(&self) -> Result<Vec<(String, PathBuf, String)>> {
        self.run(move |db| {
            let txn = db.begin_read().context("hot_exit read")?;
            let table = txn.open_table(HOT_EXIT).context("hot_exit table")?;
            let mut result = Vec::new();
            for row in table.iter().context("failed to read hot_exit")? {
                let (key, content) = row.context("failed to get hot_exit row")?;
                let (scope, path) = parse_key2(key.value())?;
                result.push((scope, PathBuf::from(path), content.value().to_string()));
            }
            Ok(result)
        })
    }

    /// Discard all snapshots (normal exit or the Discard action on restore).
    pub fn clear_hot_exit(&self) -> Result<()> {
        self.run(move |db| {
            let txn = db.begin_write().context("hot_exit write")?;
            {
                let mut table = txn.open_table(HOT_EXIT).context("hot_exit table")?;
                let keys: Vec<Vec<u8>> = table
                    .iter()
                    .context("failed to read hot_exit")?
                    .filter_map(|row| row.ok())
                    .map(|(key, _)| key.value().to_vec())
                    .collect();
                for key in keys {
                    table
                        .remove(key.as_slice())
                        .context("failed to clear hot_exit")?;
                }
            }
            txn.commit().context("hot_exit commit")
        })
    }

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

    // ── checkpoints (M12-2, content-addressed; DECISIONS log 2026-07-17) ──

    /// Record one checkpoint. `files` is (path, content at that time; `None` = the file did not exist then).
    /// Content is stored in the blob directory by SHA-256 (identical content is stored once, deduplicated). Returns the checkpoint id.
    pub fn save_checkpoint(
        &self,
        thread_id: &str,
        label: &str,
        files: Vec<(PathBuf, Option<String>)>,
        blobs_dir: &Path,
    ) -> Result<i64> {
        let (thread_id, label) = (thread_id.to_string(), label.to_string());
        let blobs_dir = blobs_dir.to_path_buf();
        let now = unix_ms();
        self.run(move |db| {
            let txn = db.begin_write().context("checkpoints write")?;
            let id = {
                let mut table = txn.open_table(CHECKPOINTS).context("checkpoints table")?;
                let mut meta = txn.open_table(META).context("meta table")?;
                let id = next_id(&mut meta, "next_checkpoint_id")?;
                table
                    .insert(
                        id,
                        json(&CheckpointRow {
                            thread_id,
                            label,
                            created_at: now,
                        })
                        .as_str(),
                    )
                    .context("failed to append checkpoints")?;
                let mut files_table = txn
                    .open_table(CHECKPOINT_FILES)
                    .context("checkpoint_files table")?;
                for (path, content) in files {
                    let hash = match content {
                        Some(content) => Some(write_blob(&blobs_dir, &content)?),
                        None => None,
                    };
                    files_table
                        .insert(
                            key_id_str(id, &path.to_string_lossy()).as_slice(),
                            hash.as_deref().unwrap_or(""),
                        )
                        .context("failed to append checkpoint_files")?;
                }
                id
            };
            txn.commit().context("checkpoints commit")?;
            Ok(id as i64)
        })
    }

    /// Checkpoint contents (path, content at that time; `None` = absent then, so restore deletes the file).
    pub fn load_checkpoint(
        &self,
        checkpoint_id: i64,
        blobs_dir: &Path,
    ) -> Result<Vec<(PathBuf, Option<String>)>> {
        let blobs_dir = blobs_dir.to_path_buf();
        let checkpoint_id = checkpoint_id.max(0) as u64;
        self.run(move |db| {
            let txn = db.begin_read().context("checkpoints read")?;
            let files = txn
                .open_table(CHECKPOINT_FILES)
                .context("checkpoint_files table")?;
            let mut result = Vec::new();
            for (key, hash) in scan_prefix(&files, &checkpoint_id.to_be_bytes())? {
                // Key shape: `u64be(id) \0 path` — the path follows the 9-byte prefix.
                let path = String::from_utf8(key[9..].to_vec()).context("checkpoint path")?;
                let content = if hash.is_empty() {
                    None
                } else {
                    Some(read_blob(&blobs_dir, &hash)?)
                };
                result.push((PathBuf::from(path), content));
            }
            Ok(result)
        })
    }

    /// Checkpoints of a thread (newest first): (id, label, created_at).
    pub fn list_checkpoints(&self, thread_id: &str) -> Result<Vec<(i64, String, i64)>> {
        let thread_id = thread_id.to_string();
        self.run(move |db| {
            let txn = db.begin_read().context("checkpoints read")?;
            let table = txn.open_table(CHECKPOINTS).context("checkpoints table")?;
            let mut result = Vec::new();
            for row in table.iter().context("failed to read checkpoints")? {
                let (id, value) = row.context("failed to get checkpoints row")?;
                let checkpoint: CheckpointRow = de(value.value())?;
                if checkpoint.thread_id == thread_id {
                    result.push((id.value() as i64, checkpoint.label, checkpoint.created_at));
                }
            }
            result.sort_by_key(|a| std::cmp::Reverse(a.0));
            Ok(result)
        })
    }

    // ── Per-turn usage (O11): used for Stats daily totals and for carrying the cost-delta baseline ──

    /// Append one row of usage for a turn (when it finishes). NULL if no tokens were reported.
    pub fn record_turn_usage(&self, record: &TurnUsageRecord) -> Result<()> {
        let record = record.clone();
        let count = |value: u64| i64::try_from(value).unwrap_or(i64::MAX);
        let tokens = record.tokens;
        let field =
            |pick: fn(&TurnTokenCounts) -> u64| tokens.as_ref().map(|tokens| count(pick(tokens)));
        let row = UsageRow {
            thread_id: record.thread_id,
            agent: record.agent,
            ended_at: record.ended_at,
            input: field(|tokens| tokens.input),
            output: field(|tokens| tokens.output),
            cached_read: field(|tokens| tokens.cached_read),
            cached_write: field(|tokens| tokens.cached_write),
            total: field(|tokens| tokens.total),
            cost_usd: record.cost_usd,
            session_cost_usd: record.session_cost_usd,
        };
        self.run(move |db| {
            let txn = db.begin_write().context("turn_usage write")?;
            {
                let mut table = txn.open_table(TURN_USAGE).context("turn_usage table")?;
                let mut meta = txn.open_table(META).context("meta table")?;
                let id = next_id(&mut meta, "next_usage_id")?;
                table
                    .insert(id, json(&row).as_str())
                    .context("failed to append turn_usage")?;
            }
            txn.commit().context("turn_usage commit")
        })
    }

    /// Last recorded cumulative conversation cost for this thread (USD). A conversation resumed with `session/load`
    /// includes past amounts in its first cumulative value, so use this as the delta baseline. `None` if no record exists.
    pub fn last_session_cost(&self, thread_id: &str) -> Result<Option<f64>> {
        let thread_id = thread_id.to_string();
        self.run(move |db| {
            let txn = db.begin_read().context("turn_usage read")?;
            let table = txn.open_table(TURN_USAGE).context("turn_usage table")?;
            for row in table.iter().context("failed to read turn_usage")?.rev() {
                let (_, value) = row.context("failed to get turn_usage row")?;
                let usage: UsageRow = de(value.value())?;
                if usage.thread_id == thread_id {
                    if let Some(cost) = usage.session_cost_usd {
                        return Ok(Some(cost));
                    }
                }
            }
            Ok(None)
        })
    }

    /// Aggregate turns since `since_ms` by local date × agent (newest day first, and within a day,
    /// ordered by agent name). `offset_ms` is the local offset from UTC (so the day boundary is local midnight).
    /// Turns with no report (NULL) are excluded from sums (not added as 0), and the count of reporting turns is included.
    pub fn daily_usage(&self, since_ms: i64, offset_ms: i64) -> Result<Vec<DailyUsage>> {
        self.run(move |db| {
            let txn = db.begin_read().context("turn_usage read")?;
            let table = txn.open_table(TURN_USAGE).context("turn_usage table")?;
            #[derive(Default)]
            struct Bucket {
                turns: i64,
                total_tokens: Option<i64>,
                token_turns: i64,
                cost_usd: Option<f64>,
                cost_turns: i64,
            }
            let mut buckets: std::collections::BTreeMap<(i64, String), Bucket> =
                std::collections::BTreeMap::new();
            for row in table.iter().context("failed to read daily usage")? {
                let (_, value) = row.context("failed to get daily usage row")?;
                let usage: UsageRow = de(value.value())?;
                if usage.ended_at < since_ms {
                    continue;
                }
                let day = (usage.ended_at + offset_ms) / 86_400_000;
                let bucket = buckets.entry((day, usage.agent)).or_default();
                bucket.turns += 1;
                if let Some(total) = usage.total {
                    *bucket.total_tokens.get_or_insert(0) += total;
                    bucket.token_turns += 1;
                }
                if let Some(cost) = usage.cost_usd {
                    *bucket.cost_usd.get_or_insert(0.0) += cost;
                    bucket.cost_turns += 1;
                }
            }
            // BTreeMap iterates (day, agent) ascending; the SQL ordered day DESC, agent ASC.
            let mut result: Vec<DailyUsage> = buckets
                .into_iter()
                .map(|((day, agent), bucket)| DailyUsage {
                    day,
                    agent,
                    turns: bucket.turns,
                    total_tokens: bucket.total_tokens,
                    token_turns: bucket.token_turns,
                    cost_usd: bucket.cost_usd,
                    cost_turns: bucket.cost_turns,
                })
                .collect();
            result.sort_by(|a, b| b.day.cmp(&a.day).then_with(|| a.agent.cmp(&b.agent)));
            Ok(result)
        })
    }

    // ── Project colors (scope + path → 0xRRGGBB): both manual choices and initial automatic assignments are baked here ──
    //
    // Ledger that keeps identity colors independent of rail order (2026-09-07). scope is always "local".
    // `.mycoder/settings.json` takes precedence if present; this table is a copy plus a record of automatic assignments.

    /// Read all project colors as (scope, path, color) in one bulk read at startup.
    pub fn load_project_colors(&self) -> Result<Vec<(String, String, u32)>> {
        self.run(move |db| {
            let txn = db.begin_read().context("project_colors read")?;
            let table = txn
                .open_table(PROJECT_COLORS)
                .context("project_colors table")?;
            let mut result = Vec::new();
            for row in table.iter().context("failed to read project_colors")? {
                let (key, color) = row.context("failed to get project_colors row")?;
                let (scope, path) = parse_key2(key.value())?;
                result.push((scope, path, color.value() as u32));
            }
            Ok(result)
        })
    }

    /// Read the color (0xRRGGBB) of one project; `None` if absent.
    pub fn project_color(&self, scope: &str, path: &str) -> Result<Option<u32>> {
        let key = key2(scope, path);
        self.run(move |db| {
            let txn = db.begin_read().context("project_colors read")?;
            let table = txn
                .open_table(PROJECT_COLORS)
                .context("project_colors table")?;
            let color = table
                .get(key.as_slice())
                .context("failed to read project_colors")?
                .map(|value| value.value() as u32);
            Ok(color)
        })
    }

    /// Assign and save a color (0xRRGGBB) for one project (upsert).
    pub fn set_project_color(&self, scope: &str, path: &str, color: u32) -> Result<()> {
        let key = key2(scope, path);
        self.run(move |db| {
            let txn = db.begin_write().context("project_colors write")?;
            {
                let mut table = txn
                    .open_table(PROJECT_COLORS)
                    .context("project_colors table")?;
                table
                    .insert(key.as_slice(), color as u64)
                    .context("failed to write project_colors")?;
            }
            txn.commit().context("project_colors commit")
        })
    }

    /// Record a locally opened project (upsert by path, updating opened_at).
    /// Shown under Recent in the unified + Open flow (closed local projects can still be found).
    pub fn record_local_project(&self, path: &str, name: &str) -> Result<()> {
        let path = path.to_string();
        let name = name.to_string();
        let now = unix_ms();
        self.run(move |db| {
            let txn = db.begin_write().context("local_projects write")?;
            {
                let mut table = txn
                    .open_table(LOCAL_PROJECTS)
                    .context("local_projects table")?;
                table
                    .insert(
                        path.as_str(),
                        json(&LocalProjectRow {
                            name,
                            opened_at: now,
                        })
                        .as_str(),
                    )
                    .context("failed to write local_projects")?;
            }
            txn.commit().context("local_projects commit")
        })
    }

    /// Recently opened local projects (opened_at descending). Returns (path, name, opened_at).
    pub fn recent_local_projects(&self) -> Result<Vec<(String, String, i64)>> {
        self.run(move |db| {
            let txn = db.begin_read().context("local_projects read")?;
            let table = txn
                .open_table(LOCAL_PROJECTS)
                .context("local_projects table")?;
            let mut result = Vec::new();
            for row in table.iter().context("failed to read local_projects")? {
                let (path, value) = row.context("failed to get local_projects row")?;
                let project: LocalProjectRow = de(value.value())?;
                result.push((path.value().to_string(), project.name, project.opened_at));
            }
            result.sort_by_key(|a| std::cmp::Reverse(a.2));
            Ok(result)
        })
    }

    /// Remove a local project from Recent (take it out of the history).
    pub fn forget_recent_project(&self, path: &str) -> Result<()> {
        let path = path.to_string();
        self.run(move |db| {
            let txn = db.begin_write().context("local_projects write")?;
            {
                let mut table = txn
                    .open_table(LOCAL_PROJECTS)
                    .context("local_projects table")?;
                table
                    .remove(path.as_str())
                    .context("failed to delete local_projects")?;
            }
            txn.commit().context("local_projects commit")
        })
    }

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
                let stale = table
                    .get(note.id.as_str())
                    .context("failed to read review_notes")?
                    .map(|value| de::<ReviewNoteRow>(value.value()).map(|row| row.updated_at))
                    .transpose()?;
                if stale.is_none_or(|current| current <= note.updated_at) {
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

/// `INSERT OR IGNORE` equivalent for path lists: dedupe while keeping the given order.
fn dedupe_preserving_order(paths: &[String]) -> Vec<String> {
    let mut seen = std::collections::BTreeSet::new();
    paths
        .iter()
        .filter(|path| seen.insert((*path).clone()))
        .cloned()
        .collect()
}

/// Write or clear a task parent inside an open write transaction (shared by upsert and explicit setter).
fn write_task_parent(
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

/// Update a proposal row record inside an open write transaction (shared by standalone and in-transaction paths).
/// Error if the row is absent (approval must have created it first).
fn save_proposal_row_on(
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

/// Delete closed window-session rows. `keep` = an id to always spare (the just-closed window);
/// `None` keeps only the most recently closed row (the startup restore candidate).
fn delete_closed_windows(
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

/// Thread metadata rows (id + row) as (updated_at DESC) ordered list.
fn thread_rows(txn: &redb::ReadTransaction) -> Result<Vec<(String, ThreadRow)>> {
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
fn last_user_input_by_thread(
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
#[cfg(test)]
mod tests {
    use super::*;

    fn temp_db(tag: &str) -> PathBuf {
        std::env::temp_dir().join(format!("mycoder_storage_{}_{}.db", tag, std::process::id()))
    }

    #[test]
    fn window_sessions_restore_live_windows_or_last_closed() {
        let path = temp_db("window_sessions");
        let _ = std::fs::remove_file(&path);
        let storage = Storage::open(&path).expect("DB opens");

        storage.upsert_window_session("w1", "{\"a\":1}").unwrap();
        storage.upsert_window_session("w2", "{\"b\":2}").unwrap();
        // An overwrite updates the same row (no new rows), and the last touched window is last.
        storage.upsert_window_session("w1", "{\"a\":11}").unwrap();
        let live = storage.claim_window_sessions().unwrap();
        assert_eq!(
            live,
            vec![
                ("w2".to_string(), "{\"b\":2}".to_string()),
                ("w1".to_string(), "{\"a\":11}".to_string()),
            ]
        );

        // Close w1 → only w2 is live. A late upsert after closing must not bring w1 back to life.
        storage.mark_window_session_closed("w1").unwrap();
        storage.upsert_window_session("w1", "{\"a\":12}").unwrap();
        let live = storage.claim_window_sessions().unwrap();
        assert_eq!(live, vec![("w2".to_string(), "{\"b\":2}".to_string())]);

        // Close w2 too → no live rows → only the last closed window w2 is returned and restored to live
        // (w1 closed row has been cleaned up).
        storage.mark_window_session_closed("w2").unwrap();
        let fallback = storage.claim_window_sessions().unwrap();
        assert_eq!(fallback, vec![("w2".to_string(), "{\"b\":2}".to_string())]);
        let live = storage.claim_window_sessions().unwrap();
        assert_eq!(live, vec![("w2".to_string(), "{\"b\":2}".to_string())]);

        // Rows accumulated by repeated argument launches and ⌘Q: keep live only the windows open at ⌘Q time.
        storage.upsert_window_session("old1", "{}").unwrap();
        storage.upsert_window_session("old2", "{}").unwrap();
        storage.upsert_window_session("w3", "{\"c\":3}").unwrap();
        storage
            .retain_window_sessions(&["w2".to_string(), "w3".to_string()])
            .unwrap();
        let live = storage.claim_window_sessions().unwrap();
        assert_eq!(
            live,
            vec![
                ("w2".to_string(), "{\"b\":2}".to_string()),
                ("w3".to_string(), "{\"c\":3}".to_string()),
            ]
        );

        drop(storage);
        let _ = std::fs::remove_file(&path);
    }

    /// Notes survive a restart (reopening the DB) and can be read in creation order per grouping unit.
    #[test]
    fn review_notes_persist_per_scope() {
        let path = temp_db("review_notes");
        let _ = std::fs::remove_file(&path);
        let note = |id: &str, scope: &str, created_at: i64| ReviewNoteRecord {
            id: id.to_string(),
            scope: scope.to_string(),
            target_kind: "diff_lines".to_string(),
            target: format!("{{\"path\":\"src/{id}.rs\"}}"),
            body: format!("text {id}"),
            state: ReviewNoteState::Unsent,
            sent_at: None,
            created_at,
            updated_at: created_at,
        };
        {
            let storage = Storage::open(&path).expect("DB opens");
            storage
                .upsert_review_note(&note("b", "task-1", 20))
                .unwrap();
            storage
                .upsert_review_note(&note("a", "task-1", 10))
                .unwrap();
            storage.upsert_review_note(&note("c", "task-2", 5)).unwrap();
            let mut sent = note("a", "task-1", 10);
            sent.state = ReviewNoteState::Sent;
            sent.sent_at = Some(99);
            sent.body = "fixed text".to_string();
            sent.updated_at = 30;
            storage.upsert_review_note(&sent).unwrap();
            storage.delete_review_note("b").unwrap();
        }
        // Reopen the DB (simulating a restart).
        let storage = Storage::open(&path).expect("DB reopens");
        let notes = storage.load_review_notes("task-1").unwrap();
        assert_eq!(notes.len(), 1);
        assert_eq!(notes[0].id, "a");
        assert_eq!(notes[0].body, "fixed text");
        assert_eq!(notes[0].state, ReviewNoteState::Sent);
        assert_eq!(notes[0].sent_at, Some(99));
        assert_eq!(
            notes[0].created_at, 10,
            "overwrite does not change creation time"
        );
        assert_eq!(notes[0].updated_at, 30);
        assert_eq!(storage.load_review_notes("task-2").unwrap().len(), 1);
        assert!(storage.load_review_notes("none").unwrap().is_empty());
        assert_eq!(
            ReviewNoteState::from_str_lossy("??"),
            ReviewNoteState::Unsent
        );
        drop(storage);
        let _ = std::fs::remove_file(&path);
    }

    /// R03: even if updates arrive out of order, the text and state with the newest `updated_at` remain.
    #[test]
    fn review_note_updates_never_go_back_in_time() {
        let path = temp_db("review_notes_order");
        let _ = std::fs::remove_file(&path);
        let storage = Storage::open(&path).expect("DB opens");
        let version = |body: &str, state: ReviewNoteState, updated_at: i64| ReviewNoteRecord {
            id: "a".to_string(),
            scope: "task-1".to_string(),
            target_kind: "diff_lines".to_string(),
            target: "{}".to_string(),
            body: body.to_string(),
            state,
            sent_at: None,
            created_at: 1,
            updated_at,
        };
        storage
            .upsert_review_note(&version("new text", ReviewNoteState::Resolved, 30))
            .unwrap();
        // The older version, which was written first, arrives later.
        storage
            .upsert_review_note(&version("old text", ReviewNoteState::Unsent, 20))
            .unwrap();
        let notes = storage.load_review_notes("task-1").unwrap();
        assert_eq!(notes.len(), 1);
        assert_eq!(notes[0].body, "new text");
        assert_eq!(notes[0].state, ReviewNoteState::Resolved);
        assert_eq!(notes[0].updated_at, 30);
        // Allow a rewrite at the same timestamp (do not drop consecutive edits within the same ms).
        storage
            .upsert_review_note(&version("same-time text", ReviewNoteState::Resolved, 30))
            .unwrap();
        assert_eq!(
            storage.load_review_notes("task-1").unwrap()[0].body,
            "same-time text"
        );
        drop(storage);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn hot_exit_round_trip() {
        let path = temp_db("roundtrip");
        let _ = std::fs::remove_file(&path);
        let storage = Storage::open(&path).expect("DB opens");

        let file_a = PathBuf::from("/tmp/a.rs");
        let file_b = PathBuf::from("/tmp/b.rs");
        storage
            .save_hot_exit("local", &file_a, "content A")
            .unwrap();
        storage
            .save_hot_exit("local", &file_b, "content B (multibyte)")
            .unwrap();
        // upsert (overwrite the same scope + path)
        storage
            .save_hot_exit("local", &file_a, "content A v2")
            .unwrap();

        let all = storage.load_hot_exit_all().unwrap();
        assert_eq!(all.len(), 2);
        assert_eq!(
            all[0],
            (
                "local".to_string(),
                file_a.clone(),
                "content A v2".to_string()
            )
        );
        assert_eq!(
            all[1],
            (
                "local".to_string(),
                file_b.clone(),
                "content B (multibyte)".to_string()
            )
        );

        storage.remove_hot_exit("local", &file_a).unwrap();
        assert_eq!(storage.load_hot_exit_all().unwrap().len(), 1);

        storage.clear_hot_exit().unwrap();
        assert!(storage.load_hot_exit_all().unwrap().is_empty());

        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn hot_exit_scope_isolates_distinct_scopes() {
        // Acceptance (M13): the same absolute path under different scopes is restored separately without collision.
        let path = temp_db("hotexit-scope");
        let _ = std::fs::remove_file(&path);
        let storage = Storage::open(&path).expect("DB opens");

        let same = PathBuf::from("/home/dev/work/sample/src/lib.rs");
        storage
            .save_hot_exit("local", &same, "local unsaved")
            .unwrap();
        storage
            .save_hot_exit("other", &same, "other scope unsaved")
            .unwrap();

        let all = storage.load_hot_exit_all().unwrap();
        assert_eq!(
            all.len(),
            2,
            "same path with different scopes yields separate records"
        );
        let local = all.iter().find(|(scope, ..)| scope == "local").unwrap();
        let other = all.iter().find(|(scope, ..)| scope == "other").unwrap();
        assert_eq!(local.2, "local unsaved");
        assert_eq!(other.2, "other scope unsaved");

        // Deleting one (local) leaves the other intact
        storage.remove_hot_exit("local", &same).unwrap();
        let after = storage.load_hot_exit_all().unwrap();
        assert_eq!(after.len(), 1);
        assert_eq!(after[0].0, "other");

        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn project_colors_round_trip() {
        let path = temp_db("projectcolors");
        let _ = std::fs::remove_file(&path);
        let storage = Storage::open(&path).unwrap();

        // Unregistered returns None; the bulk read is empty.
        assert_eq!(
            storage
                .project_color("local", "/Users/d/Work/mycoder")
                .unwrap(),
            None
        );
        assert!(storage.load_project_colors().unwrap().is_empty());
        storage
            .set_project_color("local", "/Users/d/Work/mycoder", 0xef4444)
            .unwrap();
        storage
            .set_project_color("gpu_box", "/home/dev/proj", 0x3b82f6)
            .unwrap();
        // The same path with a different scope is a different project.
        storage
            .set_project_color("gpu_spare", "/home/dev/proj", 0xa855f7)
            .unwrap();
        assert_eq!(
            storage
                .project_color("local", "/Users/d/Work/mycoder")
                .unwrap(),
            Some(0xef4444)
        );
        assert_eq!(
            storage.project_color("gpu_box", "/home/dev/proj").unwrap(),
            Some(0x3b82f6)
        );
        assert_eq!(
            storage
                .project_color("gpu_spare", "/home/dev/proj")
                .unwrap(),
            Some(0xa855f7)
        );
        // upsert (overwrite the same key).
        storage
            .set_project_color("local", "/Users/d/Work/mycoder", 0x22c55e)
            .unwrap();
        assert_eq!(
            storage
                .project_color("local", "/Users/d/Work/mycoder")
                .unwrap(),
            Some(0x22c55e)
        );
        let mut all = storage.load_project_colors().unwrap();
        all.sort();
        assert_eq!(
            all,
            vec![
                (
                    "gpu_box".to_string(),
                    "/home/dev/proj".to_string(),
                    0x3b82f6
                ),
                (
                    "gpu_spare".to_string(),
                    "/home/dev/proj".to_string(),
                    0xa855f7
                ),
                (
                    "local".to_string(),
                    "/Users/d/Work/mycoder".to_string(),
                    0x22c55e
                ),
            ]
        );

        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn local_projects_round_trip_and_forget() {
        let path = temp_db("local_projects");
        let _ = std::fs::remove_file(&path);
        let storage = Storage::open(&path).unwrap();

        // Unregistered is empty.
        assert!(storage.recent_local_projects().unwrap().is_empty());
        storage
            .record_local_project("/Users/d/Work/mycoder", "mycoder")
            .unwrap();
        storage
            .record_local_project("/Users/d/Work/blog", "blog")
            .unwrap();
        let recent = storage.recent_local_projects().unwrap();
        assert_eq!(recent.len(), 2);
        assert!(recent
            .iter()
            .any(|row| row.0 == "/Users/d/Work/mycoder" && row.1 == "mycoder"));
        // Re-recording the same path does not add a row; only name/opened_at are updated (upsert).
        storage
            .record_local_project("/Users/d/Work/mycoder", "mycoder")
            .unwrap();
        let recent2 = storage.recent_local_projects().unwrap();
        assert_eq!(recent2.len(), 2);
        assert!(recent2
            .iter()
            .any(|row| row.0 == "/Users/d/Work/mycoder" && row.1 == "mycoder"));

        // forget: removed from history.
        storage.forget_recent_project("/Users/d/Work/blog").unwrap();
        let after = storage.recent_local_projects().unwrap();
        assert_eq!(after.len(), 1);
        assert!(!after.iter().any(|row| row.0 == "/Users/d/Work/blog"));

        let _ = std::fs::remove_file(&path);
    }

    /// ACP session ids round-trip per thread, can be overwritten, and are deleted with the thread (2026-09-08).
    #[test]
    fn thread_unseen_marks_survive_reopening_and_follow_thread_deletion() {
        let path = temp_db("thread_unseen");
        let _ = std::fs::remove_file(&path);
        let storage = Storage::open(&path).unwrap();
        storage
            .upsert_thread("t1", "design", 0, "mycoder", None, None, None, 0, 0)
            .unwrap();
        assert!(storage.load_unseen_threads().unwrap().is_empty());
        storage.set_thread_unseen("t1", Some(false)).unwrap();
        storage.set_thread_unseen("t1", Some(true)).unwrap(); // rewriting changes how it ended
        storage.set_thread_unseen("t2", Some(false)).unwrap();
        storage.set_thread_unseen("t2", None).unwrap(); // viewing removes the row
        drop(storage);

        let storage = Storage::open(&path).unwrap();
        assert_eq!(
            storage.load_unseen_threads().unwrap(),
            vec![("t1".to_string(), true)],
            "survives restarts"
        );
        storage.delete_thread("t1").unwrap();
        assert!(
            storage.load_unseen_threads().unwrap().is_empty(),
            "deleting the thread removes the mark"
        );
        drop(storage);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn thread_mutes_survive_reopening_and_follow_thread_deletion() {
        let path = temp_db("thread_mutes");
        let _ = std::fs::remove_file(&path);
        let storage = Storage::open(&path).unwrap();
        storage
            .upsert_thread("t1", "design", 0, "mycoder", None, None, None, 0, 0)
            .unwrap();
        assert!(storage.load_muted_threads().unwrap().is_empty());
        storage.set_thread_muted("t1", true).unwrap();
        storage.set_thread_muted("t1", true).unwrap(); // still one row after a double click
        storage.set_thread_muted("t2", true).unwrap();
        storage.set_thread_muted("t2", false).unwrap(); // unmuting removes the row
        drop(storage);

        // Survives reopening (acceptance test for the bug where mutes were lost on restart).
        let storage = Storage::open(&path).unwrap();
        assert_eq!(
            storage.load_muted_threads().unwrap(),
            vec!["t1".to_string()]
        );
        storage.delete_thread("t1").unwrap();
        assert!(
            storage.load_muted_threads().unwrap().is_empty(),
            "deleting the thread removes the mute"
        );
        drop(storage);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn thread_sessions_round_trip_and_follow_thread_deletion() {
        let path = temp_db("thread_sessions");
        let _ = std::fs::remove_file(&path);
        let storage = Storage::open(&path).unwrap();
        storage
            .upsert_thread("t1", "design", 0, "mycoder", None, None, None, 0, 0)
            .unwrap();
        assert!(storage.load_thread_sessions().unwrap().is_empty());
        storage.set_thread_session("t1", "sess-old").unwrap();
        storage.set_thread_session("t1", "sess-new").unwrap();
        storage.set_thread_session("t2", "sess-other").unwrap();
        let mut sessions = storage.load_thread_sessions().unwrap();
        sessions.sort();
        assert_eq!(
            sessions,
            vec![
                ("t1".to_string(), "sess-new".to_string()),
                ("t2".to_string(), "sess-other".to_string()),
            ],
            "the same thread is overwritten with the latest id"
        );
        storage.delete_thread("t1").unwrap();
        assert_eq!(
            storage.load_thread_sessions().unwrap(),
            vec![("t2".to_string(), "sess-other".to_string())],
            "deleting the thread removes the session id"
        );
        let _ = std::fs::remove_file(&path);
    }

    /// The manual-name mark round-trips, can be cleared, and is removed with the thread (O2).
    #[test]
    fn custom_thread_names_round_trip_and_follow_thread_deletion() {
        let path = temp_db("thread_custom_names");
        let _ = std::fs::remove_file(&path);
        let storage = Storage::open(&path).unwrap();
        storage
            .upsert_thread(
                "t1",
                "design question",
                0,
                "mycoder",
                None,
                None,
                None,
                0,
                0,
            )
            .unwrap();
        assert!(storage.load_custom_named_threads().unwrap().is_empty());
        storage.set_thread_name_custom("t1", true).unwrap();
        storage.set_thread_name_custom("t1", true).unwrap();
        storage.set_thread_name_custom("t2", true).unwrap();
        let mut custom = storage.load_custom_named_threads().unwrap();
        custom.sort();
        assert_eq!(custom, vec!["t1".to_string(), "t2".to_string()]);
        storage.set_thread_name_custom("t2", false).unwrap();
        assert_eq!(
            storage.load_custom_named_threads().unwrap(),
            vec!["t1".to_string()]
        );
        storage.delete_thread("t1").unwrap();
        assert!(
            storage.load_custom_named_threads().unwrap().is_empty(),
            "deleting the thread removes the mark"
        );
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn thread_chats_round_trip_and_follow_thread_deletion() {
        let path = temp_db("thread_chats");
        let _ = std::fs::remove_file(&path);
        let storage = Storage::open(&path).unwrap();
        assert!(storage.load_thread_chats().unwrap().is_empty());

        let dir = "/Users/test/Documents/mycoder/2026-09-18 timer";
        storage
            .set_thread_chat("c1", Some(dir), &["/work/note.md".into()], &[])
            .unwrap();
        // Replacement: attachments grew and one gained write permission. The folder is unchanged.
        storage
            .set_thread_chat(
                "c1",
                Some(dir),
                &["/work/note.md".into(), "/work/blog".into()],
                &["/work/blog".into()],
            )
            .unwrap();
        // A chat with no messages yet can also be pinned (it has no folder).
        storage.set_thread_chat_pinned("c2", true).unwrap();

        let records = storage.load_thread_chats().unwrap();
        assert_eq!(
            records,
            vec![
                ThreadChatRecord {
                    thread_id: "c1".into(),
                    dir: Some(dir.into()),
                    pinned: false,
                    attachments: vec!["/work/note.md".into(), "/work/blog".into()],
                    write_grants: vec!["/work/blog".into()],
                },
                ThreadChatRecord {
                    thread_id: "c2".into(),
                    dir: None,
                    pinned: true,
                    attachments: Vec::new(),
                    write_grants: Vec::new(),
                },
            ]
        );

        // Pinning does not change the folder or attachments, and vice versa.
        storage.set_thread_chat_pinned("c1", true).unwrap();
        storage.set_thread_chat("c2", Some("/x"), &[], &[]).unwrap();
        let records = storage.load_thread_chats().unwrap();
        assert!(records[0].pinned && records[0].dir.as_deref() == Some(dir));
        assert!(records[1].pinned && records[1].dir.as_deref() == Some("/x"));

        storage
            .upsert_thread("c1", "timer", 0, "mycoder:chat", None, None, None, 0, 0)
            .unwrap();
        storage.delete_thread("c1").unwrap();
        let remaining: Vec<String> = storage
            .load_thread_chats()
            .unwrap()
            .into_iter()
            .map(|record| record.thread_id)
            .collect();
        assert_eq!(
            remaining,
            vec!["c2".to_string()],
            "deleting the thread removes its extra information"
        );
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn search_turns_finds_the_latest_match_per_thread_within_a_scope() {
        let path = temp_db("search_turns");
        let _ = std::fs::remove_file(&path);
        let storage = Storage::open(&path).unwrap();
        for (id, project) in [
            ("c1", "mycoder:chat"),
            ("c2", "mycoder:chat"),
            ("p1", "mycoder"),
        ] {
            storage
                .upsert_thread(id, id, 0, project, None, None, None, 0, 0)
                .unwrap();
        }
        storage
            .insert_turn("c1", "user", "make a pomodoro timer")
            .unwrap();
        storage
            .insert_turn("c1", "agent", "I made the timer")
            .unwrap();
        storage
            .insert_turn("c1", "step", "Write timer.html")
            .unwrap();
        storage.insert_turn("c2", "user", "tax expenses").unwrap();
        storage
            .insert_turn("p1", "user", "add the timer crate")
            .unwrap();
        storage
            .insert_turn("c2", "user", "I want to write 100% progress")
            .unwrap();

        let hits = storage.search_turns("mycoder:chat", "timer", 10).unwrap();
        assert_eq!(
            hits,
            vec![("c1".to_string(), "I made the timer".to_string())],
            "out-of-scope p1 and non-conversation step rows are excluded; one row per thread, the latest"
        );
        // `%` is searched literally (not as a wildcard).
        let hits = storage.search_turns("mycoder:chat", "100%", 10).unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].0, "c2");
        assert_eq!(
            storage.search_turns("mycoder:chat", "%", 10).unwrap().len(),
            1
        );

        storage.archive_thread("c1").unwrap();
        assert!(
            storage
                .search_turns("mycoder:chat", "timer", 10)
                .unwrap()
                .is_empty(),
            "closed chats are not returned"
        );
        let _ = std::fs::remove_file(&path);
    }

    /// Full-text search across all threads (O15): spans Editor / Fleet / Chat scopes, includes closed threads,
    /// returns one hit per thread (the latest match) ordered by match recency, with the turn id needed to open it.
    #[test]
    fn search_thread_turns_spans_every_scope_and_keeps_archived_threads() {
        let path = temp_db("search_thread_turns");
        let _ = std::fs::remove_file(&path);
        let storage = Storage::open(&path).unwrap();
        for (id, name, project) in [
            ("editor", "build fix", "space:mycoder"),
            ("fleet", "Task 12", "space:task-12"),
            ("chat", "travel question", "mycoder:chat"),
            ("other", "unrelated", "space:mycoder"),
        ] {
            storage
                .upsert_thread(id, name, 3, project, None, None, None, 0, 0)
                .unwrap();
        }
        storage
            .insert_turn("editor", "user", "fix the rope bug")
            .unwrap();
        storage
            .insert_turn("editor", "step", "Read rope.rs")
            .unwrap();
        storage
            .insert_turn("editor", "agent", "fixed the rope boundary")
            .unwrap();
        storage
            .insert_turn("fleet", "agent", "added a Rope index")
            .unwrap();
        storage
            .insert_turn("chat", "user", "rope in Kyoto?")
            .unwrap();
        storage
            .insert_turn("other", "user", "unrelated topic")
            .unwrap();
        storage.archive_thread("fleet").unwrap();

        let hits = storage.search_thread_turns(None, true, "rope", 10).unwrap();
        let found: Vec<(&str, &str, bool)> = hits
            .iter()
            .map(|hit| (hit.thread_id.as_str(), hit.excerpt.as_str(), hit.archived))
            .collect();
        assert_eq!(
            found,
            vec![
                ("chat", "rope in Kyoto?", false),
                ("fleet", "added a Rope index", true),
                ("editor", "fixed the rope boundary", false),
            ],
            "all scopes, including closed; case-insensitive; step rows are not text"
        );
        assert_eq!(hits[2].thread_name, "build fix");
        assert!(hits[2].thread_created_at > 0);
        assert!(
            hits[2].thread_last_input_at.is_some(),
            "thread with human input"
        );
        assert_eq!(
            hits[1].thread_last_input_at, None,
            "thread without human input"
        );
        assert_eq!(hits[2].project, "space:mycoder");
        assert_eq!(hits[2].color_index, 3);
        assert_eq!(hits[2].role, "agent");
        // Count from the matching utterance onward (inclusive) = minimum turns to load when opening.
        assert_eq!(
            storage
                .count_turns_since("editor", hits[2].turn_id)
                .unwrap(),
            1
        );
        let first_editor_turn = hits[2].turn_id - 2;
        assert_eq!(
            storage
                .count_turns_since("editor", first_editor_turn)
                .unwrap(),
            3
        );

        let closed_excluded = storage
            .search_thread_turns(None, false, "rope", 10)
            .unwrap();
        assert!(closed_excluded.iter().all(|hit| hit.thread_id != "fleet"));
        let scoped = storage
            .search_thread_turns(Some("space:mycoder"), true, "rope", 10)
            .unwrap();
        assert_eq!(scoped.len(), 1);
        assert_eq!(scoped[0].thread_id, "editor");
        assert_eq!(
            storage
                .search_thread_turns(None, true, "rope", 1)
                .unwrap()
                .len(),
            1,
            "hit limit applies"
        );
        let _ = std::fs::remove_file(&path);
    }

    /// Full-text search limits (O15): each hit is only an excerpt around the match (full text is not returned), hit count is capped, and
    /// an empty query returns nothing.
    #[test]
    fn search_thread_turns_returns_bounded_excerpts() {
        let path = temp_db("search_excerpts");
        let _ = std::fs::remove_file(&path);
        let storage = Storage::open(&path).unwrap();
        storage
            .upsert_thread("long", "long conversation", 0, "p", None, None, None, 0, 0)
            .unwrap();
        let long = format!("{}Rope index{}", "a".repeat(2_000), "b".repeat(2_000));
        storage.insert_turn("long", "agent", &long).unwrap();
        let hits = storage.search_thread_turns(None, true, "rope", 10).unwrap();
        assert_eq!(hits.len(), 1);
        let excerpt = &hits[0].excerpt;
        assert!(
            excerpt.starts_with('…') && excerpt.ends_with('…'),
            "{excerpt}"
        );
        assert!(
            excerpt.contains("Rope index"),
            "includes the match: {excerpt}"
        );
        assert!(
            excerpt.chars().count() as i64 <= SEARCH_EXCERPT_CHARS + 2,
            "excerpt is capped at the limit: {}",
            excerpt.chars().count()
        );
        assert!(
            excerpt.find("Rope").expect("match position") > 0,
            "starts slightly before the match"
        );

        for number in 0..5 {
            let id = format!("t{number}");
            storage
                .upsert_thread(&id, &id, 0, "p", None, None, None, 0, 0)
                .unwrap();
            storage.insert_turn(&id, "user", "about rope").unwrap();
        }
        assert_eq!(
            storage
                .search_thread_turns(None, true, "rope", usize::MAX)
                .unwrap()
                .len(),
            6,
            "an oversized limit is capped (here, all rows)"
        );
        assert!(storage
            .search_thread_turns(None, true, "   ", 10)
            .unwrap()
            .is_empty());
        let _ = std::fs::remove_file(&path);
    }

    /// Session ids held by mycoder (O15): only those with a thread row. Deleting it starts a new conversation next time.
    #[test]
    fn known_sessions_need_a_thread_row_and_can_be_cleared() {
        let path = temp_db("known_sessions");
        let _ = std::fs::remove_file(&path);
        let storage = Storage::open(&path).unwrap();
        storage
            .upsert_thread("kept", "kept", 0, "p", None, None, None, 0, 0)
            .unwrap();
        storage.set_thread_session("kept", "session-a").unwrap();
        storage.set_thread_session("orphan", "session-b").unwrap();
        assert_eq!(
            storage.load_known_sessions().unwrap(),
            vec!["session-a".to_string()],
            "ids without a thread row are not counted"
        );
        // Conversations replaced because they could not be resumed, and those continued in a new session, also count as existing.
        storage.set_thread_session("kept", "session-c").unwrap();
        storage.clear_thread_session("kept").unwrap();
        let mut known = storage.load_known_sessions().unwrap();
        known.sort();
        assert_eq!(
            known,
            vec!["session-a".to_string(), "session-c".to_string()],
            "previous conversation ids remain (not repeated in the list)"
        );
        assert!(
            storage
                .load_thread_sessions()
                .unwrap()
                .iter()
                .all(|(thread_id, _)| thread_id != "kept"),
            "next time starts a new conversation"
        );
        storage.delete_thread("kept").unwrap();
        assert!(storage.load_known_sessions().unwrap().is_empty());
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn delete_thread_removes_thread_and_turns() {
        let path = temp_db("delete-thread");
        let _ = std::fs::remove_file(&path);
        let storage = Storage::open(&path).unwrap();
        storage
            .upsert_thread(
                "seed",
                "tab colors",
                1,
                "proj",
                None,
                None,
                None,
                0,
                200_000,
            )
            .unwrap();
        storage
            .upsert_thread(
                "keep",
                "real thread",
                2,
                "proj",
                None,
                None,
                None,
                100,
                200_000,
            )
            .unwrap();
        storage
            .insert_turn("seed", "user", "turn that disappears")
            .unwrap();
        storage.delete_thread("seed").unwrap();
        let names: Vec<String> = storage
            .load_threads()
            .unwrap()
            .into_iter()
            .map(|row| row.1)
            .collect();
        assert_eq!(names, vec!["real thread".to_string()]);
        assert!(storage.load_recent_turns("seed", 10).unwrap().is_empty());
    }

    #[test]
    fn threads_and_turns_round_trip() {
        let path = temp_db("threads");
        let _ = std::fs::remove_file(&path);
        let storage = Storage::open(&path).unwrap();
        storage
            .upsert_thread(
                "t1",
                "rope design",
                0,
                "mycoder",
                Some("main"),
                Some("Codex"),
                Some("claude"),
                1200,
                200_000,
            )
            .unwrap();
        storage.insert_turn("t1", "user", "what is 1+1?").unwrap();
        storage.insert_turn("t1", "agent", "2").unwrap();
        storage
            .upsert_thread(
                "t1",
                "rope design (renamed)",
                0,
                "mycoder",
                Some("main"),
                Some("Codex"),
                Some("claude"),
                2400,
                200_000,
            )
            .unwrap();
        storage
            .upsert_thread("t2", "other thread", 1, "probe", None, None, None, 0, 0)
            .unwrap();

        let threads = storage.load_threads().unwrap();
        assert_eq!(threads.len(), 2);
        // updated_at descending = most recently updated t2 or t1 (timestamps may tie, so check as a set)
        assert!(threads
            .iter()
            .any(|t| t.0 == "t1" && t.1 == "rope design (renamed)" && t.7 == 2400));
        // Time derivation (M14): created_at is a positive unix ms; last_input_at is Some only for t1, which has a user turn.
        let t1 = threads.iter().find(|t| t.0 == "t1").unwrap();
        assert_eq!(t1.5.as_deref(), Some("Codex"));
        assert!(t1.9 > 0, "created_at is set");
        assert!(
            t1.10.is_some(),
            "last_input_at is Some because there is a user turn"
        );
        let t2 = threads.iter().find(|t| t.0 == "t2").unwrap();
        assert!(
            t2.10.is_none(),
            "last_input_at is None for a thread with no input"
        );
        let turns = storage.load_recent_turns("t1", 10).unwrap();
        assert_eq!(
            turns,
            vec![
                ("user".to_string(), "what is 1+1?".to_string()),
                ("agent".to_string(), "2".to_string()),
            ]
        );
        // limit applies (only the latest, returned oldest first)
        storage.insert_turn("t1", "user", "third").unwrap();
        let last_two = storage.load_recent_turns("t1", 2).unwrap();
        assert_eq!(last_two[0].1, "2");
        assert_eq!(last_two[1].1, "third");
        // archiving hides it from the list
        storage.archive_thread("t2").unwrap();
        assert_eq!(storage.load_threads().unwrap().len(), 1);
        // unarchiving brings it back (⌘⇧T / reopened from history)
        storage.unarchive_thread("t2").unwrap();
        assert_eq!(storage.load_threads().unwrap().len(), 2);
        storage.archive_thread("t2").unwrap();
        let _ = std::fs::remove_file(&path);
    }

    /// A turn id allows rewriting just that row later (used to replace a shell result saved mid-run with its
    /// final form when it finishes, #37). Neither ordering nor other rows change.
    #[test]
    fn a_turn_can_be_rewritten_by_its_id() {
        let path = temp_db("update_turn");
        let _ = std::fs::remove_file(&path);
        let storage = Storage::open(&path).unwrap();
        let first = storage.insert_turn("t1", "user", "run the tests").unwrap();
        let running = storage.insert_turn("t1", "shell", "running").unwrap();
        let after = storage.insert_turn("t1", "agent", "running").unwrap();
        assert!(
            first < running && running < after,
            "ids increase in append order"
        );
        storage.update_turn(running, "exited 0").unwrap();
        assert_eq!(
            storage.load_recent_turns("t1", 10).unwrap(),
            vec![
                ("user".to_string(), "run the tests".to_string()),
                ("shell".to_string(), "exited 0".to_string()),
                ("agent".to_string(), "running".to_string()),
            ]
        );
        let _ = std::fs::remove_file(&path);
    }

    /// Per-turn usage (O11): aggregate by local date × agent. The day boundary is local midnight
    /// (`offset_ms`); turns before `since_ms` are excluded, and a day with only cost-less turns has cost `None`.
    /// Unreported tokens are written as NULL and not added as 0 to totals (the count of reporting turns is included, R08).
    #[test]
    fn turn_usage_is_aggregated_per_local_day_and_agent() {
        let path = temp_db("turn_usage");
        let _ = std::fs::remove_file(&path);
        let storage = Storage::open(&path).unwrap();
        const DAY: i64 = 86_400_000;
        const HOUR: i64 = 3_600_000;
        // UTC+9 (Japan). 2026-09-25 16:00 UTC is 2026-09-26 01:00 local.
        let offset = 9 * HOUR;
        let day_start_utc = 20_722 * DAY; // 2026-09-26 00:00 UTC
        let record =
            |thread: &str, agent: &str, ended_at: i64, total: Option<u64>, cost: Option<f64>| {
                TurnUsageRecord {
                    thread_id: thread.into(),
                    agent: agent.into(),
                    ended_at,
                    tokens: total.map(|total| TurnTokenCounts {
                        input: total / 2,
                        output: total / 2,
                        total,
                        ..TurnTokenCounts::default()
                    }),
                    cost_usd: cost,
                    session_cost_usd: cost,
                }
            };
        for row in [
            // outside the aggregation range (too old)
            record(
                "t1",
                "Claude Code",
                day_start_utc - 40 * DAY,
                Some(9_999),
                Some(9.0),
            ),
            // local 2026-09-25
            record(
                "t1",
                "Claude Code",
                day_start_utc - 20 * HOUR,
                Some(500),
                None,
            ),
            // local 2026-09-26 (16:00 the previous day and 02:00/02:30 that day in UTC). The last turn
            // reports only cost, no tokens (not added as zero).
            record(
                "t1",
                "Claude Code",
                day_start_utc - 8 * HOUR,
                Some(1_000),
                Some(0.25),
            ),
            record(
                "t1",
                "Claude Code",
                day_start_utc + 2 * HOUR,
                Some(3_000),
                Some(0.5),
            ),
            record(
                "t1",
                "Claude Code",
                day_start_utc + 2 * HOUR + HOUR / 2,
                None,
                Some(0.75),
            ),
            record("t2", "Codex", day_start_utc + 3 * HOUR, Some(7_000), None),
            // A day with neither tokens nor cost reported (local 2026-09-24 17:00).
            record("t2", "Codex", day_start_utc - 40 * HOUR, None, None),
        ] {
            storage.record_turn_usage(&row).unwrap();
        }
        let rows = storage
            .daily_usage(day_start_utc - 30 * DAY, offset)
            .unwrap();
        let today = (day_start_utc + offset) / DAY;
        assert_eq!(
            rows,
            vec![
                DailyUsage {
                    day: today,
                    agent: "Claude Code".into(),
                    turns: 3,
                    total_tokens: Some(4_000),
                    token_turns: 2,
                    cost_usd: Some(1.5),
                    cost_turns: 3,
                },
                DailyUsage {
                    day: today,
                    agent: "Codex".into(),
                    turns: 1,
                    total_tokens: Some(7_000),
                    token_turns: 1,
                    cost_usd: None,
                    cost_turns: 0,
                },
                DailyUsage {
                    day: today - 1,
                    agent: "Claude Code".into(),
                    turns: 1,
                    total_tokens: Some(500),
                    token_turns: 1,
                    cost_usd: None,
                    cost_turns: 0,
                },
                DailyUsage {
                    day: today - 2,
                    agent: "Codex".into(),
                    turns: 1,
                    total_tokens: None,
                    token_turns: 0,
                    cost_usd: None,
                    cost_turns: 0,
                },
            ]
        );
        // Unreported tokens remain NULL, not 0 (including the breakdown column).
        let unreported = storage
            .run(move |db| {
                let txn = db.begin_read()?;
                let table = txn.open_table(TURN_USAGE)?;
                let mut count = 0i64;
                for row in table.iter()? {
                    let (_, value) = row?;
                    let usage: UsageRow = serde_json::from_str(value.value())?;
                    if usage.total.is_none()
                        && usage.input.is_none()
                        && usage.output.is_none()
                        && usage.cached_read.is_none()
                        && usage.cached_write.is_none()
                    {
                        count += 1;
                    }
                }
                Ok(count)
            })
            .unwrap();
        assert_eq!(unreported, 2);
        // Baseline for cumulative conversation cost: the last known value for that thread (skip rows with no cost).
        assert_eq!(storage.last_session_cost("t1").unwrap(), Some(0.75));
        assert_eq!(storage.last_session_cost("t2").unwrap(), None);
        assert_eq!(storage.last_session_cost("none").unwrap(), None);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn task_spaces_and_events_round_trip() {
        let path = temp_db("task_spaces");
        let _ = std::fs::remove_file(&path);
        let storage = Storage::open(&path).unwrap();
        let mut task = TaskSpaceRecord {
            id: "space-auth".into(),
            repository_id: "local:/repo/.git".into(),
            root: PathBuf::from("/repo-worktrees/auth"),
            branch: Some("task/auth".into()),
            title: "auth API".into(),
            kind: SpaceKind::Task,
            phase: TaskPhase::Planned,
            base_oid: Some("abc123".into()),
            head_oid: None,
            result_summary: None,
            depends_on: Vec::new(),
            parent: None,
            created_at: 1,
            updated_at: 1,
        };
        storage.upsert_task_space(&task).unwrap();
        let tasks = storage.load_task_spaces().unwrap();
        assert_eq!(tasks.len(), 1);
        assert_eq!(tasks[0].id, task.id);
        assert_eq!(tasks[0].root, task.root);
        assert_eq!(tasks[0].kind, SpaceKind::Task);

        storage
            .append_task_event("space-auth", "agent_spawned", r#"{"agent":"codex"}"#)
            .unwrap();
        task.phase = TaskPhase::Working;
        storage
            .commit_task_transition(&task, r#"{"from":"planned","to":"working"}"#)
            .unwrap();
        let updated = storage.load_task_spaces().unwrap();
        assert_eq!(updated[0].phase, TaskPhase::Working);
        let events = storage.load_task_events("space-auth").unwrap();
        assert_eq!(events.len(), 2);
        assert_eq!(events[0].kind, "agent_spawned");
        assert_eq!(events[1].kind, "phase_changed");

        // IntegrationSpace is rejected by the sole transition entry point (P0 domain rule).
        let integration = TaskSpaceRecord {
            id: "space-main".into(),
            kind: SpaceKind::Integration,
            branch: None,
            ..task.clone()
        };
        assert!(storage.commit_task_transition(&integration, "{}").is_err());

        // The `integration` phase value in an existing DB is restored to kind (compatibility read).
        storage.upsert_task_space(&integration).unwrap();
        let all = storage.load_task_spaces().unwrap();
        let restored = all.iter().find(|record| record.id == "space-main").unwrap();
        assert_eq!(restored.kind, SpaceKind::Integration);
        let _ = std::fs::remove_file(&path);
    }

    /// O21, A07: parent-child relations live in a separate table and are not erased by a writer that does not know the parent (an upsert with `parent: None`).
    #[test]
    fn task_parents_survive_upserts_that_do_not_know_them() {
        let path = temp_db("task_parents");
        let _ = std::fs::remove_file(&path);
        let storage = Storage::open(&path).unwrap();
        let parent = TaskSpaceRecord {
            id: "space-api".into(),
            repository_id: "local:/repo/.git".into(),
            root: PathBuf::from("/repo-worktrees/api"),
            branch: Some("task/api".into()),
            title: "API".into(),
            kind: SpaceKind::Task,
            phase: TaskPhase::Working,
            base_oid: None,
            head_oid: None,
            result_summary: None,
            depends_on: Vec::new(),
            parent: None,
            created_at: 1,
            updated_at: 1,
        };
        let child = TaskSpaceRecord {
            id: "space-api-tests".into(),
            root: PathBuf::from("/repo-worktrees/api-tests"),
            branch: Some("task/api-tests".into()),
            title: "API test".into(),
            parent: Some("space-api".into()),
            ..parent.clone()
        };
        storage.upsert_task_space(&parent).unwrap();
        storage.upsert_task_space(&child).unwrap();
        let parent_of = |storage: &Storage, id: &str| {
            storage
                .load_task_spaces()
                .unwrap()
                .into_iter()
                .find(|record| record.id == id)
                .and_then(|record| record.parent)
        };
        assert_eq!(
            parent_of(&storage, "space-api-tests").as_deref(),
            Some("space-api")
        );
        assert_eq!(parent_of(&storage, "space-api"), None);
        // An upsert that does not know the parent, like a CLI update, does not erase the relation.
        storage
            .upsert_task_space(&TaskSpaceRecord {
                parent: None,
                phase: TaskPhase::ReviewReady,
                ..child.clone()
            })
            .unwrap();
        assert_eq!(
            parent_of(&storage, "space-api-tests").as_deref(),
            Some("space-api")
        );
        storage.set_task_parent("space-api-tests", None).unwrap();
        assert_eq!(parent_of(&storage, "space-api-tests"), None);
        storage
            .set_task_parent("space-api-tests", Some("space-api"))
            .unwrap();
        assert_eq!(
            parent_of(&storage, "space-api-tests").as_deref(),
            Some("space-api")
        );
        let _ = std::fs::remove_file(&path);
    }

    /// Captain cursor and proposals (FLEET §5.3 / §5.5): unread events are scoped by repository, the cursor never rewinds,
    /// and a proposal cannot be decided twice (no duplicate worktree from a double-click).
    #[test]
    fn captain_cursor_and_proposals_round_trip() {
        let path = temp_db("captain");
        let _ = std::fs::remove_file(&path);
        let storage = Storage::open(&path).unwrap();
        let task = |id: &str, repository: &str, title: &str| TaskSpaceRecord {
            id: id.into(),
            repository_id: repository.into(),
            root: PathBuf::from(format!("/work/{id}")),
            branch: Some(format!("task/{id}")),
            title: title.into(),
            kind: SpaceKind::Task,
            phase: TaskPhase::Planned,
            base_oid: None,
            head_oid: None,
            result_summary: None,
            depends_on: Vec::new(),
            parent: None,
            created_at: 1,
            updated_at: 1,
        };
        storage
            .upsert_task_space(&task("space-a", "repo-a", "rope design"))
            .unwrap();
        storage
            .upsert_task_space(&task("space-b", "repo-b", "other repository"))
            .unwrap();
        assert_eq!(storage.latest_task_event_id().unwrap(), 0);
        let first = storage
            .append_task_event("space-a", "phase_changed", r#"{"phase":"review_ready"}"#)
            .unwrap();
        storage
            .append_task_event("space-b", "phase_changed", r#"{"phase":"failed"}"#)
            .unwrap();
        let human = storage
            .append_task_event("space-a", "human_send", r#"{"text":"tests too"}"#)
            .unwrap();
        assert_eq!(storage.latest_task_event_id().unwrap(), human);

        // Read position: absent → saved → never rewinds.
        assert_eq!(storage.load_captain_cursor("repo-a").unwrap(), None);
        storage.save_captain_cursor("repo-a", first).unwrap();
        storage.save_captain_cursor("repo-a", 0).unwrap();
        assert_eq!(storage.load_captain_cursor("repo-a").unwrap(), Some(first));

        // Unread events are scoped by repository and carry the task title.
        let unread = storage
            .load_repository_events_since("repo-a", first, 100)
            .unwrap();
        assert_eq!(unread.len(), 1);
        assert_eq!(unread[0].event.kind, "human_send");
        assert_eq!(unread[0].title.as_deref(), Some("rope design"));

        // Proposal: saving appends captain_proposed to the ledger and adds it to unread events in the same repository.
        let proposal = CaptainProposalRecord {
            id: "proposal-1".into(),
            repository_id: "repo-a".into(),
            root: PathBuf::from("/work/main"),
            note: Some("bundled implementation and tests into one".into()),
            tasks: r#"[{"title":"division","goal":"add divide","done_when":"tests pass"}]"#.into(),
            status: ProposalStatus::Pending,
            outcome: None,
            created_at: 5,
            resolved_at: None,
        };
        storage.insert_captain_proposal(&proposal).unwrap();
        let pending = storage.load_pending_captain_proposals().unwrap();
        assert_eq!(pending, vec![proposal.clone()]);
        let unread = storage
            .load_repository_events_since("repo-a", human, 100)
            .unwrap();
        assert_eq!(unread.len(), 1);
        assert_eq!(unread[0].event.kind, "captain_proposed");
        assert_eq!(unread[0].title, None);
        assert!(storage
            .load_repository_events_since("repo-b", human, 100)
            .unwrap()
            .is_empty());

        // Decide: appended to the ledger, removed from pending, and the second attempt errors.
        let resolved = storage
            .resolve_captain_proposal(
                "proposal-1",
                ProposalStatus::Approved,
                r#"{"approved":["division"]}"#,
                &[0],
            )
            .unwrap();
        assert!(resolved > human);
        assert!(storage.load_pending_captain_proposals().unwrap().is_empty());
        let twice = storage
            .resolve_captain_proposal("proposal-1", ProposalStatus::Rejected, "{}", &[])
            .expect_err("cannot decide twice");
        assert_eq!(
            twice.downcast_ref::<ProposalNotPending>(),
            Some(&ProposalNotPending {
                id: "proposal-1".into(),
                missing: false
            }),
            "distinguishable from a DB failure (the UI does not restore the card)"
        );
        assert!(storage
            .resolve_captain_proposal("proposal-none", ProposalStatus::Approved, "{}", &[0])
            .expect_err("cannot decide a missing proposal")
            .downcast_ref::<ProposalNotPending>()
            .is_some_and(|error| error.missing));
        assert!(storage
            .resolve_captain_proposal("proposal-1", ProposalStatus::Pending, "{}", &[])
            .is_err());
        assert_eq!(
            storage.load_proposal_rows("proposal-1").unwrap(),
            vec![ProposalRowRecord {
                updated_at: storage.load_proposal_rows("proposal-1").unwrap()[0].updated_at,
                ..ProposalRowRecord::waiting("proposal-1", 0)
            }],
            "only the rows created on approval (a second decision adds none)"
        );
        assert!(storage
            .load_proposal_rows("proposal-none")
            .unwrap()
            .is_empty());
        let unread = storage
            .load_repository_events_since("repo-a", human, 100)
            .unwrap();
        assert_eq!(
            unread
                .iter()
                .map(|event| event.event.kind.as_str())
                .collect::<Vec<_>>(),
            vec!["captain_proposed", "proposal_approved"]
        );

        // Material for ⚑ attribution: tasks can be selected by event kind.
        storage
            .append_task_event("space-a", "captain_task", r#"{"proposal":"proposal-1"}"#)
            .unwrap();
        assert_eq!(
            storage.load_task_ids_with_event("captain_task").unwrap(),
            vec!["space-a".to_string()]
        );
        let _ = std::fs::remove_file(&path);
    }

    /// Proposal row execution records (R09): waiting rows are written in the same transaction as approval and advanced step by step.
    /// Registration is one transaction (task, transition, ⚑ attribution, row); if the row is absent, nothing is left behind. At startup,
    /// only unfinished rows are returned, together with the proposal and the registered task phase.
    #[test]
    fn proposal_rows_record_each_step_and_only_open_rows_come_back() {
        let path = temp_db("proposal_rows");
        let _ = std::fs::remove_file(&path);
        let storage = Storage::open(&path).unwrap();
        let proposal = |id: &str, created_at: i64| CaptainProposalRecord {
            id: id.into(),
            repository_id: "repo-a".into(),
            root: PathBuf::from("/work/main"),
            note: None,
            tasks: r#"[{"title":"rope"},{"title":"README"},{"title":"division"}]"#.into(),
            status: ProposalStatus::Pending,
            outcome: None,
            created_at,
            resolved_at: None,
        };
        for (id, created_at) in [("proposal-1", 5), ("proposal-2", 6), ("proposal-3", 7)] {
            storage
                .insert_captain_proposal(&proposal(id, created_at))
                .unwrap();
        }
        storage
            .resolve_captain_proposal("proposal-1", ProposalStatus::Approved, "{}", &[0, 2])
            .unwrap();
        storage
            .resolve_captain_proposal("proposal-2", ProposalStatus::Rejected, "{}", &[])
            .unwrap();
        assert!(
            storage
                .resolve_captain_proposal("proposal-3", ProposalStatus::Rejected, "{}", &[0])
                .is_err(),
            "a rejection has no rows to create"
        );
        assert_eq!(
            storage.load_pending_captain_proposals().unwrap().len(),
            1,
            "a refused decision writes nothing"
        );
        let rows = storage.load_proposal_rows("proposal-1").unwrap();
        assert_eq!(
            rows.iter()
                .map(|row| (row.row, row.status, row.step))
                .collect::<Vec<_>>(),
            vec![
                (0, ProposalRowStatus::Waiting, ProposalRowStep::Worktree),
                (2, ProposalRowStatus::Waiting, ProposalRowStep::Worktree),
            ],
            "only the marked row, with nothing created yet"
        );
        let open = storage.load_open_proposal_rows().unwrap();
        assert_eq!(open.len(), 2);
        assert_eq!(open[0].proposal.id, "proposal-1");
        assert_eq!(open[0].proposal.repository_id, "repo-a");
        assert_eq!(open[0].task_phase, None);

        // Write the name and location before creating the worktree.
        let mut first = rows[0].clone();
        first.status = ProposalRowStatus::Creating;
        first.branch = Some("task/rope".into());
        first.target = Some(PathBuf::from("/work/main-worktrees/rope"));
        storage.save_proposal_row(&first).unwrap();
        assert_eq!(
            storage
                .load_proposal_row("proposal-1", 0)
                .unwrap()
                .map(|row| (row.status, row.branch, row.target)),
            Some((
                ProposalRowStatus::Creating,
                Some("task/rope".to_string()),
                Some(PathBuf::from("/work/main-worktrees/rope"))
            ))
        );
        assert!(
            storage
                .save_proposal_row(&ProposalRowRecord::waiting("proposal-1", 1))
                .is_err(),
            "a row not created by approval cannot be advanced"
        );
        assert!(storage
            .load_proposal_row("proposal-1", 1)
            .unwrap()
            .is_none());

        // Registration: task, transition, ⚑ attribution, and row in one transaction. Clear the parent of any previous task in the same folder.
        let task = |id: &str| TaskSpaceRecord {
            id: id.into(),
            repository_id: "repo-a".into(),
            root: PathBuf::from("/work/main-worktrees/rope"),
            branch: Some("task/rope".into()),
            title: "rope".into(),
            kind: SpaceKind::Task,
            phase: TaskPhase::Planned,
            base_oid: None,
            head_oid: None,
            result_summary: None,
            depends_on: Vec::new(),
            parent: None,
            created_at: 1,
            updated_at: 1,
        };
        storage
            .set_task_parent("space-rope", Some("space-old"))
            .unwrap();
        first.step = ProposalRowStep::Spawn;
        first.task_id = Some("space-rope".into());
        storage
            .commit_proposal_row_task(
                &task("space-rope"),
                r#"{"phase":"planned","reason":"task_created"}"#,
                "captain_task",
                r#"{"proposal":"proposal-1","row":0}"#,
                &first,
            )
            .unwrap();
        assert_eq!(
            storage
                .load_task_events("space-rope")
                .unwrap()
                .iter()
                .map(|event| event.kind.as_str())
                .collect::<Vec<_>>(),
            vec!["phase_changed", "captain_task"]
        );
        let registered = storage
            .load_task_spaces()
            .unwrap()
            .into_iter()
            .find(|record| record.id == "space-rope")
            .expect("registered in the ledger");
        assert_eq!(
            registered.parent, None,
            "does not inherit the previous task parent"
        );
        assert_eq!(
            storage
                .load_proposal_row("proposal-1", 0)
                .unwrap()
                .map(|row| (row.step, row.task_id)),
            Some((ProposalRowStep::Spawn, Some("space-rope".to_string())))
        );
        // If the row is absent, roll everything back (leave neither task nor events).
        let ghost = ProposalRowRecord {
            task_id: Some("space-ghost".into()),
            ..ProposalRowRecord::waiting("proposal-1", 1)
        };
        assert!(storage
            .commit_proposal_row_task(&task("space-ghost"), "{}", "captain_task", "{}", &ghost)
            .is_err());
        assert!(storage.load_task_events("space-ghost").unwrap().is_empty());
        assert!(!storage
            .load_task_spaces()
            .unwrap()
            .iter()
            .any(|record| record.id == "space-ghost"));

        // Startup read also returns the registered task phase (the caller closes the row of a finished task).
        let open = storage.load_open_proposal_rows().unwrap();
        assert_eq!(open[0].task_phase, Some(TaskPhase::Planned));

        // Success, failure, and stopped rows are not returned; failures come with a reason.
        first.status = ProposalRowStatus::Succeeded;
        storage.save_proposal_row(&first).unwrap();
        let mut last = open[1].record.clone();
        last.status = ProposalRowStatus::Failed;
        last.reason = Some("fatal: cannot lock ref".into());
        storage.save_proposal_row(&last).unwrap();
        let open = storage.load_open_proposal_rows().unwrap();
        assert_eq!(
            open.iter()
                .map(|open| (
                    open.record.row,
                    open.record.status,
                    open.record.reason.clone()
                ))
                .collect::<Vec<_>>(),
            vec![(
                2,
                ProposalRowStatus::Failed,
                Some("fatal: cannot lock ref".to_string())
            )]
        );
        // Stop: close only unfinished rows (do not mark an already finished row as stopped from a stale copy).
        assert!(!storage.discard_proposal_row("proposal-1", 0).unwrap());
        assert_eq!(
            storage
                .load_proposal_row("proposal-1", 0)
                .unwrap()
                .map(|row| row.status),
            Some(ProposalRowStatus::Succeeded)
        );
        assert!(storage.discard_proposal_row("proposal-1", 2).unwrap());
        assert!(!storage.discard_proposal_row("proposal-1", 2).unwrap());
        assert!(
            !storage.discard_proposal_row("proposal-1", 1).unwrap(),
            "missing row"
        );
        assert!(storage.load_open_proposal_rows().unwrap().is_empty());
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn load_all_threads_includes_archived() {
        let path = temp_db("all_threads");
        let _ = std::fs::remove_file(&path);
        let storage = Storage::open(&path).unwrap();
        storage
            .upsert_thread(
                "t1",
                "live",
                0,
                "mycoder",
                Some("main"),
                Some("Codex"),
                Some("claude"),
                1200,
                200_000,
            )
            .unwrap();
        storage
            .upsert_thread("t2", "closed", 1, "probe", None, None, None, 500, 0)
            .unwrap();
        storage.archive_thread("t2").unwrap();
        // load_threads excludes archived rows (one row).
        assert_eq!(storage.load_threads().unwrap().len(), 1);
        // load_all_threads includes archived rows (history view, #5): two rows.
        let all = storage.load_all_threads().unwrap();
        assert_eq!(all.len(), 2);
        let archived = all.iter().find(|row| row.0 == "t2").expect("t2 is present");
        assert_eq!(archived.1, "closed"); // name
        assert_eq!(archived.5, 500); // tokens_used
        assert!(archived.6, "t2 is archived=true");
        let live = all.iter().find(|row| row.0 == "t1").expect("t1 is present");
        assert!(!live.6, "t1 is archived=false");
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn sha256_matches_known_vectors() {
        assert_eq!(
            sha256_hex(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn checkpoint_round_trip_with_dedup() {
        let path = temp_db("checkpoint");
        let blobs = std::env::temp_dir().join(format!("mycoder_blobs_{}", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_dir_all(&blobs);
        let storage = Storage::open(&path).unwrap();

        let a = PathBuf::from("/proj/a.rs");
        let b = PathBuf::from("/proj/b.rs");
        let c = PathBuf::from("/proj/new.rs");
        let id1 = storage
            .save_checkpoint(
                "t1",
                "before turn 1",
                vec![
                    (a.clone(), Some("A v1".to_string())),
                    (b.clone(), Some("B v1".to_string())),
                    (c.clone(), None), // did not exist at that time
                ],
                &blobs,
            )
            .unwrap();
        // Re-recording identical content does not add a blob (deduplication)
        let id2 = storage
            .save_checkpoint(
                "t1",
                "before turn 2",
                vec![(a.clone(), Some("A v1".to_string()))],
                &blobs,
            )
            .unwrap();
        assert!(id2 > id1);
        let blob_count = walkdir_count(&blobs);
        assert_eq!(blob_count, 2, "only two blobs: A v1 and B v1");

        let restored = storage.load_checkpoint(id1, &blobs).unwrap();
        assert_eq!(restored.len(), 3);
        assert!(restored
            .iter()
            .any(|(p, content)| p == &a && content.as_deref() == Some("A v1")));
        assert!(restored
            .iter()
            .any(|(p, content)| p == &c && content.is_none()));

        let list = storage.list_checkpoints("t1").unwrap();
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].1, "before turn 2"); // newest first

        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_dir_all(&blobs);
    }

    fn walkdir_count(dir: &Path) -> usize {
        let mut count = 0;
        if let Ok(entries) = std::fs::read_dir(dir) {
            for entry in entries.flatten() {
                if entry.path().is_dir() {
                    count += walkdir_count(&entry.path());
                } else {
                    count += 1;
                }
            }
        }
        count
    }

    #[test]
    fn survives_reopen_like_a_crash() {
        let path = temp_db("reopen");
        let _ = std::fs::remove_file(&path);
        {
            let storage = Storage::open(&path).expect("DB opens");
            storage
                .save_hot_exit("local", &PathBuf::from("/tmp/x.rs"), "unsaved!")
                .unwrap();
        } // drop stands in for process death (check that it was flushed)
        let storage = Storage::open(&path).expect("reopens");
        let all = storage.load_hot_exit_all().unwrap();
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].2, "unsaved!");
        let _ = std::fs::remove_file(&path);
    }
}
