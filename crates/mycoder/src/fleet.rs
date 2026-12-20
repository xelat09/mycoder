//! Worktree-native Fleet orchestration API.
//!
//! GUI, CLI, and MCP all use the same `storage::TaskSpaceRecord` and the project Git safety gate.
//! Captain creates tasks through this API, agents report status/results, and other processes can wait by
//! polling the persistent DB. Nothing depends on temporary state in the GUI process, so work continues after a restart.
//!
//! A CLI `<task>` can be specified not only by id but also by `branch:`, `name:`, or `active` (selected in the GUI)
//! ([`TaskSelector`]). The selector form was inspired by §Selectors of
//! `docs/site/content/docs/cli/reference.mdx` in stablyai/orca@646e9a5 (MIT); the resolution order and
//! scope (within the repository, integration space by id only) were decided independently to fit mycoder's ledger.

use anyhow::{Context as _, Result};
use host::LocalHost;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use storage::{SpaceKind, Storage, TaskPhase, TaskSpaceRecord};

fn unix_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis() as i64)
        .unwrap_or(0)
}

fn open_storage() -> Result<Storage> {
    let path = std::env::var("MYCODER_DB")
        .map(PathBuf::from)
        .ok()
        .or_else(storage::default_db_path)
        .context("could not determine the storage location for the Task ledger")?;
    Storage::open(&path)
}

fn record_json(record: &TaskSpaceRecord) -> Value {
    json!({
        "id": record.id,
        "repository_id": record.repository_id,
        "root": record.root,
        "branch": record.branch,
        "title": record.title,
        "kind": record.kind.as_str(),
        "phase": record.phase.as_str(),
        "base_oid": record.base_oid,
        "head_oid": record.head_oid,
        "result_summary": record.result_summary,
        "depends_on": record.depends_on,
        "parent": record.parent,
        "created_at": record.created_at,
        "updated_at": record.updated_at,
    })
}

/// One `mycoder fleet` subcommand (name, argument format, summary).
///
/// The usage text for missing arguments and the body of `mycoder skills get` share this table,
/// so adding a subcommand updates both (hand-written docs cannot drift from the implementation).
pub(crate) struct FleetCommand {
    pub(crate) name: &'static str,
    /// Argument format following `name` (`<required>`, `[optional]`, `...` = join remaining arguments with spaces into one).
    pub(crate) arguments: &'static str,
    pub(crate) summary: &'static str,
    /// Requires a running GUI (works via IPC to the GUI).
    pub(crate) needs_gui: bool,
    /// An operation only a human performs (agents do not run it; FLEET §5.2).
    pub(crate) human_only: bool,
}

/// All `mycoder fleet` subcommands (same order as the `run_cli` branches).
pub(crate) const FLEET_COMMANDS: &[FleetCommand] = &[
    FleetCommand {
        name: "create",
        arguments: "[root] [title]",
        summary: "Create a task/* branch and worktree from the integration space and register it in the ledger. Run from within a task to create a child task branched from it. While mycoder is running it also appears in Fleet (use the output id in later arguments)",
        needs_gui: false,
        human_only: false,
    },
    FleetCommand {
        name: "list",
        arguments: "[root]",
        summary: "List tasks in this repository",
        needs_gui: false,
        human_only: false,
    },
    FleetCommand {
        name: "status",
        arguments: "<task> <phase> [summary]",
        summary: "Advance a task phase and leave a summary (report)",
        needs_gui: false,
        human_only: false,
    },
    FleetCommand {
        name: "wait",
        arguments: "<task> <phase|activity> [timeout-seconds]",
        summary: "Wait until phase (ledger) or activity (current GUI state) reaches the given value (default 600 seconds; activity requires the GUI)",
        needs_gui: false,
        human_only: false,
    },
    FleetCommand {
        name: "depend",
        arguments: "<task> <depends-on...>",
        summary: "Replace and declare all task dependencies",
        needs_gui: false,
        human_only: false,
    },
    FleetCommand {
        name: "wait-deps",
        arguments: "<task> <phase> [timeout-seconds]",
        summary: "Wait until all dependencies reach the given phase (default 600 seconds)",
        needs_gui: false,
        human_only: false,
    },
    FleetCommand {
        name: "review",
        arguments: "<task> [integration-root]",
        summary: "Run Conflict Radar (a dry-run merge that does not change the integration space) and advance to merge_ready or changes_requested",
        needs_gui: false,
        human_only: false,
    },
    FleetCommand {
        name: "integrate",
        arguments: "<task> [integration-root]",
        summary: "Merge a merge_ready task into the integration space",
        needs_gui: false,
        human_only: true,
    },
    FleetCommand {
        name: "spawn-agent",
        arguments: "<task> [agent] [prompt...]",
        summary: "Start an agent thread in the task worktree and send a prompt if provided",
        needs_gui: true,
        human_only: false,
    },
    FleetCommand {
        name: "send",
        arguments: "<task> <message...>",
        summary: "Send a follow-up prompt to the active thread of a task",
        needs_gui: true,
        human_only: false,
    },
    FleetCommand {
        name: "digest",
        arguments: "<task>",
        summary: "Task facts and summary (phase, plan, digest, tokens). Does not return the transcript; without the GUI, returns only ledger data",
        needs_gui: false,
        human_only: false,
    },
    FleetCommand {
        name: "events",
        arguments: "[since-id]",
        summary: "Ledger events across all tasks after since-id, oldest first, up to 200",
        needs_gui: false,
        human_only: false,
    },
];

/// Activities `fleet wait` can wait for (current GUI state, a separate axis from ledger phase).
pub(crate) const ACTIVITIES: &[&str] = &["idle", "working", "blocked", "done", "interrupted"];

/// Error when `mycoder fleet <name>` is missing arguments (prints usage from the table).
fn usage_error(name: &str) -> anyhow::Error {
    match FLEET_COMMANDS.iter().find(|command| command.name == name) {
        Some(command) => anyhow::anyhow!(
            "Usage: mycoder fleet {} {}",
            command.name,
            command.arguments
        ),
        None => anyhow::anyhow!("{}", fleet_usage()),
    }
}

/// One-line usage for all subcommands.
fn fleet_usage() -> String {
    let commands = FLEET_COMMANDS
        .iter()
        .map(|command| format!("{} {}", command.name, command.arguments))
        .collect::<Vec<_>>()
        .join(" | ");
    format!("Usage: mycoder fleet <{commands}>")
}

/// String to enum at the CLI/MCP boundary. Invalid values produce an error listing valid values.
pub(crate) fn parse_phase(value: &str) -> Result<TaskPhase> {
    TaskPhase::from_str(value).with_context(|| {
        let valid = TaskPhase::ALL.map(TaskPhase::as_str).join(" | ");
        format!("invalid phase: {value} (valid: {valid})")
    })
}

/// IPC to a running GUI (P5: one connection per request, one line of JSON). Clear error if the GUI is absent.
/// Privileged operations (spawn/send) live only on this path, mycoder CLI/MCP (plan §0-8).
pub(crate) fn gui_request(method: &str, params: Value) -> Result<Value> {
    use std::io::{BufRead as _, BufReader, Write as _};
    // The socket is a unix socket / named pipe (WINDOWS-PORT.md §D2); this code does not know its internals.
    let socket_path = workspace::control_socket_path()
        .context("could not determine the GUI socket location (home directory unknown)")?;
    let mut stream = workspace::ControlStream::connect(&socket_path).with_context(|| {
        format!(
            "GUI is not running (could not connect to {}). Open mycoder before running this",
            socket_path.display()
        )
    })?;
    stream
        .set_read_timeout(Some(Duration::from_secs(60)))
        .context("failed to set IPC timeout")?;
    let request = json!({ "method": method, "params": params });
    writeln!(stream, "{request}").context("failed to send IPC request")?;
    stream.flush().context("failed to send IPC request")?;
    let mut line = String::new();
    BufReader::new(stream)
        .read_line(&mut line)
        .context("failed to read IPC response")?;
    let response: Value = serde_json::from_str(&line).context("IPC response is not JSON")?;
    if response.get("ok").and_then(Value::as_bool) == Some(true) {
        Ok(response.get("result").cloned().unwrap_or(Value::Null))
    } else {
        let error = response
            .get("error")
            .and_then(Value::as_str)
            .unwrap_or("unknown error");
        anyhow::bail!("{error}")
    }
}

/// `fleet events [since_id]`: task_events deltas across all tasks (oldest first, up to 200).
/// Read the DB directly when the GUI is absent; use IPC when it is running and holds the lock (P5). Captain/CLI remember the last id and read only the delta.
pub(crate) fn events_since(since_id: i64) -> Result<Value> {
    let events =
        match open_storage().and_then(|storage| storage.load_task_events_since(since_id, 200)) {
            Ok(events) => events,
            Err(error) if is_lock_error(&error) => {
                return gui_request("events", json!({ "since_id": since_id }));
            }
            Err(error) => return Err(error),
        };
    Ok(Value::Array(
        events
            .into_iter()
            .map(|event| {
                json!({
                    "id": event.id,
                    "task_id": event.task_id,
                    "kind": event.kind,
                    "payload": serde_json::from_str::<Value>(&event.payload)
                        .unwrap_or(Value::String(event.payload)),
                    "created_at": event.created_at,
                })
            })
            .collect(),
    ))
}

/// Task facts plus digest. Without the GUI, answer from the ledger alone (phase / result_summary survive restarts).
/// Shared by CLI and MCP. Captain sometimes gave up on a proposal when the digest failed (Codex experiment, 2026-09-25).
pub(crate) fn digest(task_id: &str) -> Result<Value> {
    anyhow::ensure!(
        !task_id.trim().is_empty(),
        "task_id is empty. Pass an id returned by fleet_list_tasks"
    );
    gui_request("digest", json!({ "task_id": task_id })).or_else(|gui_error| {
        task_by_id(task_id).map(|record| {
            json!({
                "task_id": record.id,
                "title": record.title,
                "kind": record.kind.as_str(),
                "phase": record.phase.as_str(),
                "branch": record.branch,
                "result_summary": record.result_summary,
                "gui": format!("offline（{gui_error:#}）"),
            })
        })
    })
}

/// A Captain proposal (FLEET §5.5). No worktree is created. Without the GUI (DB accessible), write directly to the DB
/// and it shows up as needing attention at next launch. With the GUI (DB locked), ask the GUI so it appears immediately.
pub(crate) fn propose_tasks(root: &Path, arguments: &Value) -> Result<Value> {
    let (tasks, note) = workspace::validate_proposed_tasks(arguments)
        .map_err(|message| anyhow::anyhow!(message))?;
    let root = paths::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
    match open_storage() {
        Ok(storage) => {
            let record = storage::CaptainProposalRecord {
                id: workspace::new_proposal_id(),
                repository_id: project::repository_id_on(LocalHost::shared().as_ref(), &root),
                root,
                note,
                tasks: serde_json::to_string(&tasks)
                    .context("could not serialize the proposal as JSON")?,
                status: storage::ProposalStatus::Pending,
                outcome: None,
                created_at: unix_ms(),
                resolved_at: None,
            };
            storage.insert_captain_proposal(&record)?;
            Ok(json!({
                "proposal_id": record.id,
                "status": "pending",
                "rows": tasks.len(),
                "message": i18n::t!("captain.proposal_pending_reply"),
            }))
        }
        Err(error) if is_lock_error(&error) => gui_request(
            "propose_tasks",
            json!({ "root": root, "tasks": tasks, "note": note }),
        ),
        Err(error) => Err(error),
    }
}

/// A Captain recommendation for a pending approval (FLEET §5.5). It only applies to the current pending request, so it is not stored in the DB;
/// it is only passed to the running GUI (`gui_request` refuses if the GUI is absent). Validate arguments before touching the GUI.
/// No CLI counterpart (`mycodercli fleet recommend`): like proposals, this tool is only for Captain's MCP seat.
pub(crate) fn recommend(arguments: &Value) -> Result<Value> {
    let request = workspace::validate_recommendation(arguments)
        .map_err(|message| anyhow::anyhow!(message))?;
    gui_request(
        "recommend",
        json!({
            "task_id": request.task_id,
            "permission_id": request.permission_id,
            "verdict": request.verdict.as_str(),
            "reason": request.reason,
        }),
    )
}

/// How to branch a new task, determined by the caller worktree ([`task_origin`]).
#[derive(Debug, PartialEq, Eq)]
struct TaskOrigin {
    /// Where worktrees go and the ledger base (the main working tree).
    integration_root: PathBuf,
    /// Starting point for the new branch (the caller branch if the caller is a task, otherwise the default).
    base: Option<String>,
    /// The parent task id (only when the caller is a task).
    parent: Option<String>,
}

/// If the caller is a linked worktree (a task), use the main working tree as the base and its branch as the starting point and parent.
/// For the main working tree (integration space) or a linked worktree with detached HEAD, keep the old behavior: no parent, default starting point.
fn task_origin(host: &dyn host::Host, caller: &Path) -> TaskOrigin {
    if !project::is_linked_worktree_on(host, caller) {
        return TaskOrigin {
            integration_root: caller.to_path_buf(),
            base: None,
            parent: None,
        };
    }
    let integration_root =
        project::main_worktree_root_on(host, caller).unwrap_or_else(|| caller.to_path_buf());
    let base = project::git_current_branch_on(host, caller);
    let parent = base
        .is_some()
        .then(|| project::stable_worktree_id_on(host, caller));
    TaskOrigin {
        integration_root,
        base,
        parent,
    }
}

/// Branch a task (`mycodercli fleet create` / MCP `fleet_create_task`). `root` is the caller worktree.
///
/// If the caller is a task (linked worktree), branch from its branch and record it as the parent (O21, so the lineage shows
/// it under the parent). Worktree locations are based on the main working tree (`<repo>-worktrees/`): no task is placed inside another task.
/// When the GUI is running, ask it to register the task in the ledger and, as with the `+` task, to create the slot, Fleet cell,
/// and start the assignee (`prompt` = the first instruction to the assignee; empty means do not start one).
pub(crate) fn create_task(
    root: &Path,
    title: &str,
    prompt: Option<&str>,
) -> Result<TaskSpaceRecord> {
    let caller = paths::canonicalize(root).context("could not open the IntegrationSpace")?;
    let host = LocalHost::shared();
    let base_oid =
        project::git_head_oid_on(host.as_ref(), &caller).context("not a Git repository")?;
    let origin = task_origin(host.as_ref(), &caller);
    let repository_id = project::repository_id_on(host.as_ref(), &origin.integration_root);
    let start = project::TaskStart {
        branch: None,
        base: origin.base,
        skip_setup: false,
    };
    let (target, branch, setup_failure) =
        project::create_task_with_on(host.as_ref(), &origin.integration_root, title, &start)?;
    let parent = origin.parent;
    let target = paths::canonicalize(&target).unwrap_or(target);
    let now = unix_ms();
    let record = TaskSpaceRecord {
        id: project::stable_worktree_id_on(host.as_ref(), &target),
        repository_id,
        root: target,
        branch: Some(branch),
        title: title.to_string(),
        kind: SpaceKind::Task,
        phase: if setup_failure.is_some() {
            TaskPhase::Failed
        } else {
            TaskPhase::Planned
        },
        base_oid: Some(base_oid.clone()),
        head_oid: Some(base_oid),
        result_summary: setup_failure,
        depends_on: Vec::new(),
        parent,
        created_at: now,
        updated_at: now,
    };
    match open_storage() {
        Ok(storage) => {
            storage.upsert_task_space(&record)?;
            storage.set_task_parent(&record.id, record.parent.as_deref())?;
            storage.append_task_event(
                &record.id,
                "task_created",
                &json!({ "source": "orchestration_api", "root": record.root }).to_string(),
            )?;
            Ok(record)
        }
        // GUI running (DB locked): ask the GUI (single writer) to register and add to the UI. The worktree already exists.
        Err(error) if is_lock_error(&error) => {
            let mut params = record_json(&record);
            params["prompt"] = json!(prompt.unwrap_or_default());
            record_from_json(&gui_request("adopt_task", params)?)
        }
        Err(error) => Err(error),
    }
}

/// The database takes an exclusive lock, so the DB cannot be opened directly while the GUI runs. Route through GUI IPC (single writer) instead.
fn is_lock_error(error: &anyhow::Error) -> bool {
    let text = format!("{error:#}");
    text.contains("Locking error") || text.contains("locked by another process")
}

/// Record JSON from an IPC response to `TaskSpaceRecord` (return path for GUI-mediated read/write, P5).
fn record_from_json(value: &Value) -> Result<TaskSpaceRecord> {
    Ok(TaskSpaceRecord {
        id: value
            .get("id")
            .and_then(Value::as_str)
            .context("record id")?
            .to_string(),
        repository_id: value
            .get("repository_id")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        root: PathBuf::from(
            value
                .get("root")
                .and_then(Value::as_str)
                .unwrap_or_default(),
        ),
        branch: value
            .get("branch")
            .and_then(Value::as_str)
            .map(str::to_string),
        title: value
            .get("title")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        kind: if value.get("kind").and_then(Value::as_str) == Some("integration") {
            SpaceKind::Integration
        } else {
            SpaceKind::Task
        },
        phase: value
            .get("phase")
            .and_then(Value::as_str)
            .and_then(TaskPhase::from_str)
            .unwrap_or(TaskPhase::Planned),
        base_oid: value
            .get("base_oid")
            .and_then(Value::as_str)
            .map(str::to_string),
        head_oid: value
            .get("head_oid")
            .and_then(Value::as_str)
            .map(str::to_string),
        result_summary: value
            .get("result_summary")
            .and_then(Value::as_str)
            .map(str::to_string),
        depends_on: value
            .get("depends_on")
            .and_then(Value::as_array)
            .map(|values| {
                values
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default(),
        parent: value
            .get("parent")
            .and_then(Value::as_str)
            .map(str::to_string),
        created_at: value.get("created_at").and_then(Value::as_i64).unwrap_or(0),
        updated_at: value.get("updated_at").and_then(Value::as_i64).unwrap_or(0),
    })
}

/// All tasks in the ledger (all repositories). While the GUI runs (DB lock), have its single writer read them.
fn load_task_records() -> Result<Vec<TaskSpaceRecord>> {
    match open_storage().and_then(|storage| storage.load_task_spaces()) {
        Ok(records) => Ok(records),
        Err(error) if is_lock_error(&error) => Ok(gui_request("tasks", json!({}))?
            .as_array()
            .map(|values| {
                values
                    .iter()
                    .filter_map(|value| record_from_json(value).ok())
                    .collect()
            })
            .unwrap_or_default()),
        Err(error) => Err(error),
    }
}

/// The ledger id of the repository at `root` (the same from any worktree, based on git common directory).
fn repository_id_of(root: &Path) -> String {
    let root = paths::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
    project::repository_id_on(&LocalHost, &root)
}

pub(crate) fn list_tasks(root: &Path) -> Result<Vec<TaskSpaceRecord>> {
    let repository_id = repository_id_of(root);
    Ok(load_task_records()?
        .into_iter()
        .filter(|task| task.repository_id == repository_id)
        .collect())
}

/// Ways to refer to a CLI `<task>`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum TaskSelector {
    /// `active` = the task selected in the GUI (ask the GUI).
    Active,
    /// `id:<id>`
    Id(String),
    /// `branch:<branch>` (`task/` may be omitted)
    Branch(String),
    /// `name:<name>` (exact match on the task name)
    Name(String),
    /// No prefix: search id, then branch, then name.
    Any(String),
}

impl TaskSelector {
    pub(crate) fn parse(raw: &str) -> Self {
        if raw == "active" {
            return Self::Active;
        }
        if let Some(id) = raw.strip_prefix("id:") {
            return Self::Id(id.to_string());
        }
        if let Some(branch) = raw.strip_prefix("branch:") {
            return Self::Branch(branch.to_string());
        }
        if let Some(name) = raw.strip_prefix("name:") {
            return Self::Name(name.to_string());
        }
        Self::Any(raw.to_string())
    }
}

impl std::fmt::Display for TaskSelector {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Active => write!(formatter, "active"),
            Self::Id(id) => write!(formatter, "id:{id}"),
            Self::Branch(branch) => write!(formatter, "branch:{branch}"),
            Self::Name(name) => write!(formatter, "name:{name}"),
            Self::Any(value) => write!(formatter, "{value}"),
        }
    }
}

/// Select exactly one task matching a selector from ledger records (pure function).
///
/// - Branches and names are searched only among tasks in `repository_id` (the current repository), so same-named
///   tasks in other repositories are not picked up. Ids are unique across repositories, so they work from anywhere.
/// - The integration space (main) can only be selected by id (avoid operating on main due to a name/branch mix-up).
/// - If it cannot be narrowed to one, return an error listing candidates; never guess one.
pub(crate) fn select_task(
    records: &[TaskSpaceRecord],
    selector: &TaskSelector,
    repository_id: &str,
) -> Result<TaskSpaceRecord> {
    let in_repository = || {
        records.iter().filter(|record| {
            record.repository_id == repository_id && record.kind == SpaceKind::Task
        })
    };
    let by_branch = |branch: &str| -> Vec<&TaskSpaceRecord> {
        in_repository()
            .filter(|record| {
                record.branch.as_deref().is_some_and(|candidate| {
                    candidate == branch || candidate.strip_prefix("task/") == Some(branch)
                })
            })
            .collect()
    };
    let by_name = |name: &str| -> Vec<&TaskSpaceRecord> {
        in_repository()
            .filter(|record| record.title == name)
            .collect()
    };
    let by_id = |id: &str| -> Vec<&TaskSpaceRecord> {
        records.iter().filter(|record| record.id == id).collect()
    };
    let found = match selector {
        TaskSelector::Id(id) => by_id(id),
        TaskSelector::Branch(branch) => by_branch(branch),
        TaskSelector::Name(name) => by_name(name),
        TaskSelector::Any(value) => {
            let mut found = by_id(value);
            if found.is_empty() {
                found = by_branch(value);
            }
            if found.is_empty() {
                found = by_name(value);
            }
            found
        }
        TaskSelector::Active => anyhow::bail!("active is resolved by querying the GUI"),
    };
    let describe = |record: &TaskSpaceRecord| {
        format!(
            "  {} | {} | {}",
            record.id,
            record.title,
            record.branch.as_deref().unwrap_or("-")
        )
    };
    match found.as_slice() {
        [record] => Ok((*record).clone()),
        [] => {
            let candidates: Vec<String> = in_repository().take(20).map(describe).collect();
            if candidates.is_empty() {
                anyhow::bail!("task not found: {selector} (no tasks in this repository)")
            }
            anyhow::bail!(
                "task not found: {selector}\ntasks in this repository (id | name | branch):\n{}",
                candidates.join("\n")
            )
        }
        many => {
            anyhow::bail!(
                "could not narrow to one task: {selector} ({} matches). Specify id or branch:\n{}",
                many.len(),
                many.iter()
                    .map(|record| describe(record))
                    .collect::<Vec<_>>()
                    .join("\n")
            )
        }
    }
}

/// Resolve `<task>` to a ledger task (`active` asks the GUI, everything else asks the ledger).
/// Branches and names are searched within the repository of the current folder.
pub(crate) fn resolve_task(raw: &str) -> Result<TaskSpaceRecord> {
    let selector = TaskSelector::parse(raw);
    let cwd = std::env::current_dir().context("could not determine the current directory")?;
    if selector == TaskSelector::Active {
        let active = gui_request("active_task", json!({}))?;
        let id = active
            .get("task_id")
            .and_then(Value::as_str)
            .context("GUI response has no task_id")?;
        return task_by_id(id);
    }
    select_task(&load_task_records()?, &selector, &repository_id_of(&cwd))
}

fn task_by_id(task_id: &str) -> Result<TaskSpaceRecord> {
    match open_storage().and_then(|storage| storage.load_task_spaces()) {
        Ok(tasks) => tasks
            .into_iter()
            .find(|task| task.id == task_id)
            .with_context(|| format!("task not found: {task_id}")),
        Err(error) if is_lock_error(&error) => {
            record_from_json(&gui_request("task", json!({ "task_id": task_id }))?)
        }
        Err(error) => Err(error),
    }
}

/// Orchestration-side entry point for phase transitions. Uses the same
/// `Storage::commit_task_transition` as the GUI `transition_task_space` (snapshot + task_events in one transaction, P0).
/// While the GUI runs (DB lock), route to the GUI transition entry via IPC (single writer, P5).
pub(crate) fn update_task(
    task_id: &str,
    phase: TaskPhase,
    summary: Option<&str>,
) -> Result<TaskSpaceRecord> {
    let storage = match open_storage() {
        Ok(storage) => storage,
        Err(error) if is_lock_error(&error) => {
            let result = gui_request(
                "update_task",
                json!({ "task_id": task_id, "phase": phase.as_str(), "summary": summary }),
            )?;
            return record_from_json(&result);
        }
        Err(error) => return Err(error),
    };
    let mut task = task_by_id(task_id)?;
    task.phase = phase;
    task.result_summary = summary.map(str::to_string).or(task.result_summary);
    task.head_oid = project::git_head_oid_on(&LocalHost, &task.root);
    task.updated_at = unix_ms();
    let payload = json!({
        "phase": phase.as_str(),
        "source": "orchestration_api",
        "summary": summary,
        "head_oid": task.head_oid,
    })
    .to_string();
    storage.commit_task_transition(&task, &payload)?;
    Ok(task)
}

pub(crate) fn wait_task(
    task_id: &str,
    phase: TaskPhase,
    timeout: Duration,
) -> Result<TaskSpaceRecord> {
    let started = Instant::now();
    loop {
        let task = task_by_id(task_id)?;
        if task.phase == phase {
            return Ok(task);
        }
        anyhow::ensure!(
            started.elapsed() < timeout,
            "task wait timed out: {} != {}",
            task.phase.as_str(),
            phase.as_str()
        );
        std::thread::sleep(Duration::from_millis(250));
    }
}

/// Activity wait (P6, runtime support for `fleet wait`): wait until the GUI live rollup activity matches.
/// Waits for what is happening now, a separate axis from ledger phase (e.g. wait for blocked to call a human, or idle to follow up).
pub(crate) fn wait_activity(task_id: &str, target: &str, timeout: Duration) -> Result<Value> {
    anyhow::ensure!(
        ACTIVITIES.contains(&target),
        "invalid activity: {target} (valid: {})",
        ACTIVITIES.join(" | ")
    );
    let rank = |activity: &str| match activity {
        "blocked" => 3,
        "working" => 2,
        "done" | "interrupted" => 1,
        _ => 0,
    };
    let started = Instant::now();
    loop {
        let digest = gui_request("digest", json!({ "task_id": task_id }))?;
        let rollup = digest
            .get("threads")
            .and_then(Value::as_array)
            .and_then(|threads| {
                threads
                    .iter()
                    .filter_map(|thread| thread.get("activity").and_then(Value::as_str))
                    .max_by_key(|activity| rank(activity))
                    .map(str::to_string)
            })
            .unwrap_or_else(|| "idle".to_string());
        if rollup == target {
            return Ok(digest);
        }
        anyhow::ensure!(
            started.elapsed() < timeout,
            "activity wait timed out: {rollup} != {target}"
        );
        std::thread::sleep(Duration::from_millis(500));
    }
}

/// Dependency configuration (P6). While the GUI runs (locked), go through IPC single writer.
pub(crate) fn set_depends(task_id: &str, depends_on: &[String]) -> Result<TaskSpaceRecord> {
    match open_storage() {
        Ok(storage) => storage.set_task_depends(task_id, depends_on)?,
        Err(error) if is_lock_error(&error) => {
            gui_request(
                "set_depends",
                json!({ "task_id": task_id, "depends_on": depends_on }),
            )?;
        }
        Err(error) => return Err(error),
    }
    task_by_id(task_id)
}

/// Wait until all dependencies reach `phase` (P6, the tool for waiting for B to finish, then merging).
pub(crate) fn wait_deps(task_id: &str, phase: TaskPhase, timeout: Duration) -> Result<Value> {
    let started = Instant::now();
    loop {
        let task = task_by_id(task_id)?;
        if task.depends_on.is_empty() {
            return Ok(json!({ "task_id": task.id, "depends_on": [], "note": "no dependencies" }));
        }
        let states: Vec<(String, TaskPhase)> = task
            .depends_on
            .iter()
            .map(|dep| task_by_id(dep).map(|record| (record.id, record.phase)))
            .collect::<Result<_>>()?;
        if states.iter().all(|(_, state)| *state == phase) {
            return Ok(json!({
                "task_id": task.id,
                "depends_on": states
                    .iter()
                    .map(|(id, state)| json!({ "id": id, "phase": state.as_str() }))
                    .collect::<Vec<_>>(),
            }));
        }
        anyhow::ensure!(
            started.elapsed() < timeout,
            "dependency wait timed out: {:?}",
            states
                .iter()
                .map(|(id, state)| format!("{id}={}", state.as_str()))
                .collect::<Vec<_>>()
        );
        std::thread::sleep(Duration::from_millis(500));
    }
}

pub(crate) fn review_task(task_id: &str, integration_root: &Path) -> Result<TaskSpaceRecord> {
    let task = task_by_id(task_id)?;
    let branch = task.branch.as_deref().context("task has no branch")?;
    let preview = project::preview_merge_on(&LocalHost, integration_root, branch)?;
    if preview.clean {
        update_task(
            task_id,
            TaskPhase::MergeReady,
            Some("Conflict Radar: clean"),
        )
    } else {
        update_task(task_id, TaskPhase::ChangesRequested, Some(&preview.detail))
    }
}

pub(crate) fn integrate_task(task_id: &str, integration_root: &Path) -> Result<TaskSpaceRecord> {
    let task = task_by_id(task_id)?;
    let branch = task.branch.as_deref().context("task has no branch")?;
    anyhow::ensure!(
        task.phase == TaskPhase::MergeReady,
        "task is not merge_ready"
    );
    update_task(task_id, TaskPhase::Integrating, None)?;
    match project::integrate_branch_on(&LocalHost, integration_root, branch) {
        Ok(head) => update_task(
            task_id,
            TaskPhase::Integrated,
            Some(&format!("integrated at {head}")),
        ),
        Err(error) => {
            let _ = update_task(
                task_id,
                TaskPhase::MergeReady,
                Some(&format!("integration failed: {error:#}")),
            );
            Err(error)
        }
    }
}

fn print_record(record: &TaskSpaceRecord) {
    println!(
        "{}",
        serde_json::to_string_pretty(&record_json(record)).unwrap_or_default()
    );
}

/// Returns true if it handled `mycoder fleet …`. Does not open the GUI. Failure exits with code 1
/// (as in `cli.rs`, so Captain and scripts can judge success via `&&` and exit codes).
pub(crate) fn run_cli() -> bool {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().map(String::as_str) != Some("fleet") {
        return false;
    }
    if let Err(error) = run(&args[1..]) {
        eprintln!("{error:#}");
        std::process::exit(1);
    }
    true
}

fn print_json(value: &Value) {
    println!(
        "{}",
        serde_json::to_string_pretty(value).unwrap_or_default()
    );
}

/// Handle arguments following `fleet`. Every `<task>` is resolved to a ledger task via [`resolve_task`] before use.
fn run(args: &[String]) -> Result<()> {
    let argument = |index: usize| args.get(index).map(String::as_str);
    let root_at = |index: usize| {
        args.get(index)
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("."))
    };
    let seconds_at = |index: usize| {
        args.get(index)
            .and_then(|value| value.parse().ok())
            .unwrap_or(600)
    };
    match argument(0) {
        Some("create") => print_record(&create_task(
            &root_at(1),
            argument(2).unwrap_or("Task"),
            None,
        )?),
        Some("list") => {
            let values: Vec<Value> = list_tasks(&root_at(1))?.iter().map(record_json).collect();
            print_json(&Value::Array(values));
        }
        Some("status") => {
            let (Some(task), Some(phase)) = (argument(1), argument(2)) else {
                return Err(usage_error("status"));
            };
            let task = resolve_task(task)?;
            print_record(&update_task(&task.id, parse_phase(phase)?, argument(3))?);
        }
        Some("wait") => {
            let (Some(task), Some(target)) = (argument(1), argument(2)) else {
                return Err(usage_error("wait"));
            };
            let task = resolve_task(task)?;
            let timeout = Duration::from_secs(seconds_at(3));
            // Support both phase (ledger) and activity (GUI live), P6. Try phase first.
            match parse_phase(target) {
                Ok(phase) => print_record(&wait_task(&task.id, phase, timeout)?),
                Err(_) => print_json(&wait_activity(&task.id, target, timeout)?),
            }
        }
        Some("depend") => {
            let Some(task) = argument(1).filter(|_| args.len() > 2) else {
                return Err(usage_error("depend"));
            };
            let task = resolve_task(task)?;
            let depends_on = args[2..]
                .iter()
                .map(|dependency| resolve_task(dependency).map(|record| record.id))
                .collect::<Result<Vec<_>>>()?;
            print_record(&set_depends(&task.id, &depends_on)?);
        }
        Some("wait-deps") => {
            let (Some(task), Some(phase)) = (argument(1), argument(2)) else {
                return Err(usage_error("wait-deps"));
            };
            let task = resolve_task(task)?;
            let timeout = Duration::from_secs(seconds_at(3));
            print_json(&wait_deps(&task.id, parse_phase(phase)?, timeout)?);
        }
        Some("review") => {
            let Some(task) = argument(1) else {
                return Err(usage_error("review"));
            };
            let task = resolve_task(task)?;
            print_record(&review_task(&task.id, &root_at(2))?);
        }
        Some("integrate") => {
            let Some(task) = argument(1) else {
                return Err(usage_error("integrate"));
            };
            let task = resolve_task(task)?;
            print_record(&integrate_task(&task.id, &root_at(2))?);
        }
        // ── GUI live control starts here (P5, requires a running GUI) ──
        Some("spawn-agent") => {
            let Some(task) = argument(1) else {
                return Err(usage_error("spawn-agent"));
            };
            let task = resolve_task(task)?;
            let prompt = (args.len() > 3).then(|| args[3..].join(" "));
            print_json(&gui_request(
                "spawn_agent",
                json!({ "task_id": task.id, "agent": argument(2), "prompt": prompt }),
            )?);
        }
        Some("send") => {
            let Some(task) = argument(1).filter(|_| args.len() > 2) else {
                return Err(usage_error("send"));
            };
            let task = resolve_task(task)?;
            print_json(&gui_request(
                "send",
                json!({ "task_id": task.id, "message": args[2..].join(" ") }),
            )?);
        }
        Some("digest") => {
            let Some(task) = argument(1) else {
                return Err(usage_error("digest"));
            };
            let task = resolve_task(task)?;
            // Without the GUI, answer from the ledger alone (same function as MCP `fleet_digest`).
            print_json(&digest(&task.id)?);
        }
        Some("events") => {
            let since = argument(1)
                .and_then(|value| value.parse().ok())
                .unwrap_or(0);
            print_json(&events_since(since)?);
        }
        _ => anyhow::bail!("{}", fleet_usage()),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Branching from within a task uses the main working tree as base, that branch as the starting point, and that task as parent.
    /// Branching from the integration space follows the old behavior (no parent, default starting point).
    #[test]
    fn task_origin_branches_from_the_calling_task() {
        let base = std::env::temp_dir().join(format!("mycoder_origin_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let main = base.join("repo");
        std::fs::create_dir_all(&main).unwrap();
        let git = |dir: &Path, args: &[&str]| {
            child_process::command("git")
                .current_dir(dir)
                .args(args)
                .output()
                .expect("run git")
        };
        if !git(&main, &["init", "-q", "-b", "main"]).status.success() {
            return; // skip in environments without git
        }
        git(&main, &["config", "user.email", "t@example.com"]);
        git(&main, &["config", "user.name", "tester"]);
        git(&main, &["commit", "-q", "--allow-empty", "-m", "init"]);
        let parent = base.join("repo-worktrees").join("parent");
        let parent_arg = parent.to_string_lossy().to_string();
        git(
            &main,
            &["worktree", "add", "-q", "-b", "task/parent", &parent_arg],
        );
        let main = paths::canonicalize(&main).unwrap();
        let parent = paths::canonicalize(&parent).unwrap();
        let host = LocalHost::shared();

        let from_task = task_origin(host.as_ref(), &parent);
        assert_eq!(
            paths::canonicalize(&from_task.integration_root).unwrap(),
            main,
            "location is based on the main working tree"
        );
        assert_eq!(from_task.base.as_deref(), Some("task/parent"));
        assert_eq!(
            from_task.parent,
            Some(project::stable_worktree_id_on(host.as_ref(), &parent))
        );

        let from_main = task_origin(host.as_ref(), &main);
        assert_eq!(
            from_main,
            TaskOrigin {
                integration_root: main.clone(),
                base: None,
                parent: None,
            }
        );

        let _ = std::fs::remove_dir_all(&base);
    }

    fn record(
        id: &str,
        repository: &str,
        title: &str,
        branch: &str,
        kind: SpaceKind,
    ) -> TaskSpaceRecord {
        TaskSpaceRecord {
            id: id.to_string(),
            repository_id: repository.to_string(),
            root: PathBuf::from(format!("/work/{id}")),
            branch: Some(branch.to_string()),
            title: title.to_string(),
            kind,
            phase: TaskPhase::Working,
            base_oid: None,
            head_oid: None,
            result_summary: None,
            depends_on: Vec::new(),
            parent: None,
            created_at: 0,
            updated_at: 0,
        }
    }

    fn ledger() -> Vec<TaskSpaceRecord> {
        vec![
            record(
                "main-space",
                "repo-a",
                "main",
                "main",
                SpaceKind::Integration,
            ),
            record(
                "space-login",
                "repo-a",
                "Fix login",
                "task/fix-login",
                SpaceKind::Task,
            ),
            record("space-docs", "repo-a", "Docs", "task/docs", SpaceKind::Task),
            // Same-named task in another repository (not picked up by name or branch).
            record(
                "space-other",
                "repo-b",
                "Docs",
                "task/docs",
                SpaceKind::Task,
            ),
            // Task whose name matches another task branch name (branch takes precedence).
            record(
                "space-tricky",
                "repo-a",
                "task/docs",
                "task/tricky",
                SpaceKind::Task,
            ),
            // Two tasks with overlapping names (cannot narrow down).
            record(
                "space-dup-1",
                "repo-a",
                "Refactor",
                "task/refactor",
                SpaceKind::Task,
            ),
            record(
                "space-dup-2",
                "repo-a",
                "Refactor",
                "task/refactor-2",
                SpaceKind::Task,
            ),
        ]
    }

    fn select(raw: &str) -> Result<String> {
        select_task(&ledger(), &TaskSelector::parse(raw), "repo-a").map(|record| record.id)
    }

    #[test]
    fn selectors_parse_prefixes() {
        assert_eq!(TaskSelector::parse("active"), TaskSelector::Active);
        assert_eq!(TaskSelector::parse("id:x"), TaskSelector::Id("x".into()));
        assert_eq!(
            TaskSelector::parse("branch:task/x"),
            TaskSelector::Branch("task/x".into())
        );
        assert_eq!(
            TaskSelector::parse("name:Fix login"),
            TaskSelector::Name("Fix login".into())
        );
        assert_eq!(TaskSelector::parse("x"), TaskSelector::Any("x".into()));
        assert_eq!(TaskSelector::parse("branch:y").to_string(), "branch:y");
    }

    #[test]
    fn selectors_resolve_by_id_branch_and_name_in_this_repository() {
        assert_eq!(select("space-login").expect("id"), "space-login");
        assert_eq!(
            select("id:space-other").expect("id works across repositories"),
            "space-other"
        );
        assert_eq!(
            select("branch:task/fix-login").expect("branch"),
            "space-login"
        );
        // `task/` can be omitted.
        assert_eq!(select("branch:fix-login").expect("branch"), "space-login");
        assert_eq!(
            select("fix-login").expect("unprefixed branch"),
            "space-login"
        );
        assert_eq!(select("name:Fix login").expect("name"), "space-login");
        assert_eq!(select("Fix login").expect("unprefixed name"), "space-login");
        // Without a prefix, branch beats name (task/docs is also the name of space-tricky).
        assert_eq!(
            select("task/docs").expect("branch takes precedence"),
            "space-docs"
        );
        assert_eq!(
            select("name:task/docs").expect("explicit name"),
            "space-tricky"
        );
        // Same-named tasks in other repositories are not candidates (only repo-a Docs).
        assert_eq!(
            select("name:Docs").expect("the single task in this repository"),
            "space-docs"
        );
    }

    #[test]
    fn selectors_refuse_ambiguity_missing_tasks_and_the_integration_space() {
        let ambiguous = select("Refactor").expect_err("matches two tasks");
        assert!(
            ambiguous
                .to_string()
                .contains("could not narrow to one task"),
            "{ambiguous}"
        );
        assert!(ambiguous.to_string().contains("space-dup-2"), "{ambiguous}");
        let missing = select("nothing").expect_err("not found");
        assert!(
            missing.to_string().contains("Fix login"),
            "lists candidates: {missing}"
        );
        // Integration space cannot be selected by branch or name (only by id).
        assert!(select("branch:main").is_err());
        assert!(select("name:main").is_err());
        assert_eq!(select("main-space").expect("id"), "main-space");
        // active is resolved by asking the GUI (not from the ledger alone).
        assert!(select("active").is_err());
    }
}
