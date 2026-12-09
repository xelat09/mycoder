//! mcp — mycoder **MCP server** (`mycoder mcp [root]`). An interface for AI agents (Claude etc.) to
//! operate on mycoder projects (the core differentiator: AI-agent-native).
//!
//! The transport is the MCP-standard **stdio, newline-delimited JSON-RPC** (not Content-Length). A synchronous loop is sufficient.
//! Exposed tools: `list_files` / `read_file` / `write_file` / `search` / `git_status`.
//! `root` comes from the argument (`mycoder mcp <root>`), otherwise CWD. Project files can be read, written, searched, and diffed.
//!
//! Note: live control that tells a running GUI window to open something requires an IPC socket (later). v1 focuses
//! on project (file)-level operations. It is one of the same writers as the settings CLI (`mycoder config`).

use serde_json::{json, Value};
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};

/// Which tools to expose. `Captain` is the version mycoder automatically passes to Captain seat (FLEET §5.8);
/// it excludes write tools, direct task-branching tools, phase-writing tools, wait tools, and integrate.
/// Conversely, tools exclusive to Captain seat (the pending-approval recommendation `fleet_recommend`, §5.5) are not exposed in `Full`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Profile {
    Full,
    Captain,
    /// For Codex in Chat mode. Read-only (writes go through ACP apply_patch).
    ChatRead,
}

impl Profile {
    fn offers(self, tool: &str) -> bool {
        match self {
            Profile::Full => !workspace::CAPTAIN_ONLY_MCP_TOOLS.contains(&tool),
            Profile::Captain => workspace::CAPTAIN_MCP_TOOLS.contains(&tool),
            Profile::ChatRead => matches!(tool, "read_file" | "list_files" | "search"),
        }
    }

    /// Refusal message when a tool not in the list is called by name.
    fn refusal(self, tool: &str) -> String {
        match self {
            Profile::Full => format!("this tool is only available in Captain seat: {tool}"),
            Profile::Captain => format!("this tool is not available in Captain seat: {tool}"),
            Profile::ChatRead => {
                format!("this tool is not available in the Chat read-only server: {tool}")
            }
        }
    }
}

/// Returns true if it handled `mycoder mcp [--captain] [root]` (exits without opening the GUI).
pub fn run() -> bool {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().map(String::as_str) != Some("mcp") {
        return false;
    }
    let profile = if args.iter().any(|arg| arg == "--chat-read") {
        Profile::ChatRead
    } else if args.iter().any(|arg| arg == "--captain") {
        Profile::Captain
    } else {
        Profile::Full
    };
    let root = args
        .iter()
        .skip(1)
        .find(|arg| !arg.starts_with("--"))
        .map(PathBuf::from)
        .or_else(|| std::env::current_dir().ok())
        .unwrap_or_else(|| PathBuf::from("."));
    let root = paths::canonicalize(&root).unwrap_or(root);
    serve(&root, profile);
    true
}

/// JSON-RPC loop over stdio (newline-delimited). Exits on EOF/error.
fn serve(root: &Path, profile: Profile) {
    let stdin = std::io::stdin();
    let stdout = std::io::stdout();
    let mut line = String::new();
    loop {
        line.clear();
        match stdin.lock().read_line(&mut line) {
            Ok(0) | Err(_) => break, // EOF / error
            Ok(_) => {}
        }
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Ok(request) = serde_json::from_str::<Value>(trimmed) else {
            continue;
        };
        if let Some(response) = handle(&request, root, profile) {
            if let Ok(text) = serde_json::to_string(&response) {
                let mut out = stdout.lock();
                let _ = writeln!(out, "{text}");
                let _ = out.flush();
            }
        }
    }
}

/// Handle one request and return the response Value (`None` for notifications).
fn handle(request: &Value, root: &Path, profile: Profile) -> Option<Value> {
    let id = request.get("id").cloned();
    let method = request.get("method").and_then(Value::as_str)?;
    match method {
        "initialize" => Some(json!({
            "jsonrpc": "2.0", "id": id,
            "result": {
                "protocolVersion": "2024-11-05",
                "serverInfo": { "name": "mycoder", "version": "0.1.0" },
                "capabilities": { "tools": {} }
            }
        })),
        // Do not respond to notifications (no id).
        "notifications/initialized" | "notifications/cancelled" => None,
        "ping" => Some(json!({ "jsonrpc": "2.0", "id": id, "result": {} })),
        "tools/list" => Some(json!({
            "jsonrpc": "2.0", "id": id,
            "result": { "tools": tool_schemas_for(profile) }
        })),
        "tools/call" => Some(handle_tool_call(id, request, root, profile)),
        _ => id.map(|id| {
            json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32601, "message": "method not found" } })
        }),
    }
}

/// Tools exposed in `tools/list`. The Captain profile is narrowed to seat tools (FLEET §5.8).
fn tool_schemas_for(profile: Profile) -> Value {
    let full = tool_schemas();
    let captain_only = captain_only_tool_schemas();
    Value::Array(
        full.as_array()
            .into_iter()
            .flatten()
            .chain(captain_only.as_array().into_iter().flatten())
            .filter(|tool| {
                tool.get("name")
                    .and_then(Value::as_str)
                    .is_some_and(|name| profile.offers(name))
            })
            .cloned()
            .collect(),
    )
}

/// JSON Schema for all exposed tools (Full `tools/list`). The tool list in `mycoder skills get --full` reads the same thing.
pub(crate) fn tool_schemas() -> Value {
    json!([
        {
            "name": "list_files",
            "description": "List files under the project (respecting gitignore, relative paths)",
            "inputSchema": { "type": "object", "properties": {
                "limit": { "type": "integer", "description": "Maximum number of results (default 2000)" }
            } }
        },
        {
            "name": "read_file",
            "description": "Read a file (project-relative or absolute path)",
            "inputSchema": { "type": "object", "required": ["path"], "properties": {
                "path": { "type": "string" }
            } }
        },
        {
            "name": "write_file",
            "description": "Write contents to a file (parent directories are created automatically)",
            "inputSchema": { "type": "object", "required": ["path", "content"], "properties": {
                "path": { "type": "string" }, "content": { "type": "string" }
            } }
        },
        {
            "name": "search",
            "description": "Search text across the project (literal / regex)",
            "inputSchema": { "type": "object", "required": ["query"], "properties": {
                "query": { "type": "string" },
                "regex": { "type": "boolean", "description": "Treat the query as a regular expression (default false)" },
                "case_sensitive": { "type": "boolean", "description": "Case-sensitive (default false)" }
            } }
        },
        {
            "name": "git_status",
            "description": "Git working tree status (modified/added/deleted/untracked files)",
            "inputSchema": { "type": "object", "properties": {} }
        },
        {
            "name": "fleet_create_task",
            "description": "Create an isolated branch/worktree and register it in the persistent Task ledger. Called from within a task, it creates a child task branched from that branch. While mycoder is running it appears in Fleet; if a prompt is given, start the assignee and send it as the first instruction",
            "inputSchema": { "type": "object", "required": ["title"], "properties": {
                "title": { "type": "string" },
                "prompt": { "type": "string", "description": "First instruction to the assignee (goal and completion criteria). If omitted, no assignee is started" }
            } }
        },
        {
            "name": "fleet_list_tasks",
            "description": "List TaskSpaces and lifecycles in this repository",
            "inputSchema": { "type": "object", "properties": {} }
        },
        {
            "name": "fleet_update_task",
            "description": "Report a task phase and a structured result summary from an agent",
            "inputSchema": { "type": "object", "required": ["task_id", "phase"], "properties": {
                "task_id": { "type": "string" },
                "phase": { "type": "string", "enum": storage::TaskPhase::ALL.map(storage::TaskPhase::as_str) },
                "summary": { "type": "string" }
            } }
        },
        {
            "name": "fleet_wait_task",
            "description": "Wait on the persistent ledger until another task reaches the specified phase (does not depend on a GUI restart)",
            "inputSchema": { "type": "object", "required": ["task_id", "phase"], "properties": {
                "task_id": { "type": "string" },
                "phase": { "type": "string", "enum": storage::TaskPhase::ALL.map(storage::TaskPhase::as_str) },
                "timeout_seconds": { "type": "integer" }
            } }
        },
        {
            "name": "fleet_review_task",
            "description": "Run a read-only merge preview (Conflict Radar) and advance to merge_ready / changes_requested",
            "inputSchema": { "type": "object", "required": ["task_id"], "properties": {
                "task_id": { "type": "string" }
            } }
        },
        {
            "name": "fleet_integrate_task",
            "description": "Explicitly merge a merge_ready task into a clean IntegrationSpace. Aborts the merge on failure",
            "inputSchema": { "type": "object", "required": ["task_id"], "properties": {
                "task_id": { "type": "string" }
            } }
        },
        {
            "name": "fleet_spawn_agent",
            "description": "Start an AgentPanel/thread in a task worktree and send an initial prompt if needed (requires a running GUI, P5)",
            "inputSchema": { "type": "object", "required": ["task_id"], "properties": {
                "task_id": { "type": "string" },
                "agent": { "type": "string", "description": "Agent display name (omitted = default)" },
                "prompt": { "type": "string" }
            } }
        },
        {
            "name": "fleet_send",
            "description": "Send a follow-up prompt to the active thread of a running task (requires a running GUI, P5)",
            "inputSchema": { "type": "object", "required": ["task_id", "message"], "properties": {
                "task_id": { "type": "string" },
                "message": { "type": "string" }
            } }
        },
        {
            "name": "fleet_digest",
            "description": "Task facts plus Tier1 digest (phase/plan/digest/tokens). For threads with a pending approval, also return the request id and text (threads[].permission). Does not return the full transcript (three-level compression)",
            "inputSchema": { "type": "object", "required": ["task_id"], "properties": {
                "task_id": { "type": "string" }
            } }
        },
        {
            "name": "fleet_set_depends",
            "description": "Replace all dependencies (depends_on) of a task. With wait-deps this builds a wait-for-B-then-merge flow",
            "inputSchema": { "type": "object", "required": ["task_id", "depends_on"], "properties": {
                "task_id": { "type": "string" },
                "depends_on": { "type": "array", "items": { "type": "string" } }
            } }
        },
        {
            "name": "fleet_propose_tasks",
            "description": "Propose a task breakdown to a human (no branches or worktrees are created yet). mycoder creates only the approved rows, starts the assignees, and sends the goal and completion criteria as the first instruction. The return value is pending approval. Approval and rejection arrive in a later notification, so you may end your turn without waiting",
            "inputSchema": { "type": "object", "required": ["tasks"], "properties": {
                "tasks": {
                    "type": "array",
                    "minItems": 1,
                    "maxItems": workspace::MAX_PROPOSED_TASKS,
                    "items": { "type": "object", "required": ["title", "goal", "done_when"], "properties": {
                        "title": { "type": "string", "description": "Task name (one line, becomes the branch name)" },
                        "goal": { "type": "string", "description": "Goal (what to change and why)" },
                        "done_when": { "type": "string", "description": "Completion criteria (validation commands that should pass or observable outcomes)" },
                        "scope": { "type": "string", "description": "Files or directories that may be touched; do not overlap other rows" },
                        "agent": { "type": "string", "description": "Assignee agent display name (omitted = default agent)" }
                    } }
                },
                "note": { "type": "string", "description": "Reason for this breakdown (used by the human when deciding)" }
            } }
        },
        {
            "name": "fleet_events",
            "description": "task_events deltas across all tasks (newer than since_id, oldest first, up to 200)",
            "inputSchema": { "type": "object", "properties": {
                "since_id": { "type": "integer" }
            } }
        }
    ])
}

/// JSON Schema for tools exposed only in Captain seat (`workspace::CAPTAIN_ONLY_MCP_TOOLS`). Not in the Full `tools/list`,
/// nor in the `mycoder skills get --full` list.
fn captain_only_tool_schemas() -> Value {
    json!([
        {
            "name": "fleet_recommend",
            "description": "Add a one-line recommendation on whether to allow a single pending approval request. It only appears on the human needs-attention card with ✳ and does not answer (allow/deny) the request — the human presses the button. permission_id comes from the pending-approval line of a notification or fleet_digest threads[].permission.id. Refuse if the request was resolved, cancelled, or replaced (do not attach a recommendation for an old request to a new one). Only usable while the mycoder UI is open",
            "inputSchema": { "type": "object", "required": ["task_id", "permission_id", "verdict", "reason"], "properties": {
                "task_id": { "type": "string" },
                "permission_id": { "type": "string", "description": "Approval request id (refuse if it differs from the current request)" },
                "verdict": {
                    "type": "string",
                    "enum": workspace::RecommendationVerdict::ALL.map(workspace::RecommendationVerdict::as_str),
                    "description": "allow = safe to permit / deny = recommend refusal / ask_human = a human should inspect and decide (irreversible, outside the task scope, etc.)"
                },
                "reason": {
                    "type": "string",
                    "maxLength": workspace::MAX_RECOMMENDATION_REASON_CHARS,
                    "description": "One-line reason (e.g. only runs cargo test in the worktree, no writes)"
                }
            } }
        }
    ])
}

fn handle_tool_call(id: Option<Value>, request: &Value, root: &Path, profile: Profile) -> Value {
    let params = request.get("params");
    let name = params
        .and_then(|params| params.get("name"))
        .and_then(Value::as_str)
        .unwrap_or("");
    let arguments = params
        .and_then(|params| params.get("arguments"))
        .cloned()
        .unwrap_or(json!({}));
    // Tools not in the list cannot be called even if their names are known (Captain seat gate, FLEET §5.8).
    let outcome = if !profile.offers(name) {
        Err(profile.refusal(name))
    } else {
        call_tool(name, &arguments, root)
    };
    match outcome {
        Ok(text) => json!({ "jsonrpc": "2.0", "id": id, "result": {
            "content": [ { "type": "text", "text": text } ]
        } }),
        Err(message) => json!({ "jsonrpc": "2.0", "id": id, "result": {
            "content": [ { "type": "text", "text": message } ], "isError": true
        } }),
    }
}

fn call_tool(name: &str, arguments: &Value, root: &Path) -> Result<String, String> {
    let arguments = arguments.clone();
    match name {
        "list_files" => tool_list_files(&arguments, root),
        "read_file" => tool_read_file(&arguments, root),
        "write_file" => tool_write_file(&arguments, root),
        "search" => tool_search(&arguments, root),
        "git_status" => tool_git_status(root),
        "fleet_create_task" => tool_fleet_create(&arguments, root),
        "fleet_list_tasks" => tool_fleet_list(root),
        "fleet_update_task" => tool_fleet_update(&arguments),
        "fleet_wait_task" => tool_fleet_wait(&arguments),
        "fleet_review_task" => tool_fleet_review(&arguments, root),
        "fleet_integrate_task" => tool_fleet_integrate(&arguments, root),
        "fleet_spawn_agent" => tool_fleet_spawn(&arguments),
        "fleet_send" => tool_fleet_send(&arguments),
        "fleet_digest" => tool_fleet_digest(&arguments),
        "fleet_set_depends" => tool_fleet_set_depends(&arguments),
        "fleet_events" => tool_fleet_events(&arguments),
        "fleet_propose_tasks" => tool_fleet_propose(&arguments, root),
        "fleet_recommend" => tool_fleet_recommend(&arguments),
        other => Err(format!("unknown tool: {other}")),
    }
}

// ── Tool implementations (reuse: project / search) ──

/// Resolve an argument path to an absolute path based on the project root (absolute paths pass through).
fn resolve_path(root: &Path, raw: &str) -> PathBuf {
    let path = Path::new(raw);
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        root.join(path)
    }
}

fn tool_list_files(arguments: &Value, root: &Path) -> Result<String, String> {
    let limit = arguments
        .get("limit")
        .and_then(Value::as_u64)
        .unwrap_or(2000) as usize;
    let worktree = project::Worktree::new(root).map_err(|error| format!("{error:#}"))?;
    let files: Vec<String> = worktree
        .all_files(limit)
        .into_iter()
        .map(|(_, relative)| relative)
        .collect();
    Ok(files.join("\n"))
}

fn tool_read_file(arguments: &Value, root: &Path) -> Result<String, String> {
    let path = arguments
        .get("path")
        .and_then(Value::as_str)
        .ok_or("path is required")?;
    let full = resolve_path(root, path);
    std::fs::read_to_string(&full)
        .map_err(|error| format!("cannot read ({}): {error}", full.display()))
}

fn tool_write_file(arguments: &Value, root: &Path) -> Result<String, String> {
    let path = arguments
        .get("path")
        .and_then(Value::as_str)
        .ok_or("path is required")?;
    let content = arguments
        .get("content")
        .and_then(Value::as_str)
        .ok_or("content is required")?;
    let full = resolve_path(root, path);
    if let Some(parent) = full.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|error| format!("failed to create parent: {error}"))?;
    }
    std::fs::write(&full, content)
        .map_err(|error| format!("cannot write ({}): {error}", full.display()))?;
    Ok(format!(
        "write complete: {} ({} bytes)",
        full.display(),
        content.len()
    ))
}

fn tool_search(arguments: &Value, root: &Path) -> Result<String, String> {
    let query = arguments
        .get("query")
        .and_then(Value::as_str)
        .ok_or("query is required")?;
    let is_regex = arguments
        .get("regex")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let case_sensitive = arguments
        .get("case_sensitive")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let worktree = project::Worktree::new(root).map_err(|error| format!("{error:#}"))?;
    let files: Vec<PathBuf> = worktree
        .all_files(5000)
        .into_iter()
        .map(|(path, _)| path)
        .collect();
    let search_query = search::SearchQuery::new(query, is_regex, case_sensitive)
        .map_err(|error| format!("invalid search pattern: {error}"))?;
    let results = search_query.search_files(&files);
    let mut lines = Vec::new();
    let mut total = 0;
    for file in &results {
        let relative = file
            .path
            .strip_prefix(root)
            .unwrap_or(&file.path)
            .display()
            .to_string();
        for found in &file.matches {
            total += 1;
            if lines.len() < 200 {
                lines.push(format!(
                    "{}:{}: {}",
                    relative,
                    found.line + 1,
                    found.line_text.trim()
                ));
            }
        }
    }
    if total == 0 {
        return Ok("no matches".to_string());
    }
    let header = format!("{total} matches / {} files", results.len());
    Ok(format!("{header}\n{}", lines.join("\n")))
}

fn tool_git_status(root: &Path) -> Result<String, String> {
    let entries = project::git_status(root);
    if entries.is_empty() {
        return Ok("clean (or not under git)".to_string());
    }
    let lines: Vec<String> = entries
        .iter()
        .map(|(path, status)| {
            let relative = path
                .strip_prefix(root)
                .unwrap_or(path)
                .display()
                .to_string();
            format!("{:?}\t{}", status, relative)
        })
        .collect();
    Ok(lines.join("\n"))
}

fn task_json(task: &storage::TaskSpaceRecord) -> String {
    serde_json::to_string_pretty(&json!({
        "id": task.id,
        "root": task.root,
        "branch": task.branch,
        "title": task.title,
        "kind": task.kind.as_str(),
        "phase": task.phase.as_str(),
        "base_oid": task.base_oid,
        "head_oid": task.head_oid,
        "result_summary": task.result_summary,
    }))
    .unwrap_or_default()
}

fn tool_fleet_create(arguments: &Value, root: &Path) -> Result<String, String> {
    let title = arguments
        .get("title")
        .and_then(Value::as_str)
        .ok_or("title is required")?;
    let prompt = arguments.get("prompt").and_then(Value::as_str);
    super::fleet::create_task(root, title, prompt)
        .map(|task| task_json(&task))
        .map_err(|error| format!("{error:#}"))
}

/// Propose a breakdown (no worktree is created, FLEET §5.5). Returns the id of the pending proposal.
fn tool_fleet_propose(arguments: &Value, root: &Path) -> Result<String, String> {
    super::fleet::propose_tasks(root, arguments)
        .map_err(|error| format!("{error:#}"))
        .and_then(|result| serde_json::to_string_pretty(&result).map_err(|error| error.to_string()))
}

/// Recommendation for a pending approval (FLEET §5.5, Captain seat only). Only meaningful for the current request, so it is passed to the GUI.
fn tool_fleet_recommend(arguments: &Value) -> Result<String, String> {
    super::fleet::recommend(arguments)
        .map_err(|error| format!("{error:#}"))
        .and_then(|result| serde_json::to_string_pretty(&result).map_err(|error| error.to_string()))
}

fn tool_fleet_list(root: &Path) -> Result<String, String> {
    super::fleet::list_tasks(root)
        .map(|tasks| tasks.iter().map(task_json).collect::<Vec<_>>().join("\n"))
        .map_err(|error| format!("{error:#}"))
}

fn tool_fleet_update(arguments: &Value) -> Result<String, String> {
    let task_id = arguments
        .get("task_id")
        .and_then(Value::as_str)
        .ok_or("task_id is required")?;
    let phase = arguments
        .get("phase")
        .and_then(Value::as_str)
        .ok_or("phase is required")?;
    let phase = super::fleet::parse_phase(phase).map_err(|error| format!("{error:#}"))?;
    let summary = arguments.get("summary").and_then(Value::as_str);
    super::fleet::update_task(task_id, phase, summary)
        .map(|task| task_json(&task))
        .map_err(|error| format!("{error:#}"))
}

fn tool_fleet_wait(arguments: &Value) -> Result<String, String> {
    let task_id = arguments
        .get("task_id")
        .and_then(Value::as_str)
        .ok_or("task_id is required")?;
    let phase = arguments
        .get("phase")
        .and_then(Value::as_str)
        .ok_or("phase is required")?;
    let phase = super::fleet::parse_phase(phase).map_err(|error| format!("{error:#}"))?;
    let seconds = arguments
        .get("timeout_seconds")
        .and_then(Value::as_u64)
        .unwrap_or(600)
        .min(3600);
    super::fleet::wait_task(task_id, phase, std::time::Duration::from_secs(seconds))
        .map(|task| task_json(&task))
        .map_err(|error| format!("{error:#}"))
}

fn tool_fleet_review(arguments: &Value, root: &Path) -> Result<String, String> {
    let task_id = arguments
        .get("task_id")
        .and_then(Value::as_str)
        .ok_or("task_id is required")?;
    super::fleet::review_task(task_id, root)
        .map(|task| task_json(&task))
        .map_err(|error| format!("{error:#}"))
}

fn tool_fleet_integrate(arguments: &Value, root: &Path) -> Result<String, String> {
    let task_id = arguments
        .get("task_id")
        .and_then(Value::as_str)
        .ok_or("task_id is required")?;
    super::fleet::integrate_task(task_id, root)
        .map(|task| task_json(&task))
        .map_err(|error| format!("{error:#}"))
}

fn tool_fleet_spawn(arguments: &Value) -> Result<String, String> {
    let task_id = arguments
        .get("task_id")
        .and_then(Value::as_str)
        .ok_or("task_id is required")?;
    super::fleet::gui_request(
        "spawn_agent",
        json!({
            "task_id": task_id,
            "agent": arguments.get("agent").and_then(Value::as_str),
            "prompt": arguments.get("prompt").and_then(Value::as_str),
        }),
    )
    .map(|result| result.to_string())
    .map_err(|error| format!("{error:#}"))
}

fn tool_fleet_send(arguments: &Value) -> Result<String, String> {
    let task_id = arguments
        .get("task_id")
        .and_then(Value::as_str)
        .ok_or("task_id is required")?;
    let message = arguments
        .get("message")
        .and_then(Value::as_str)
        .ok_or("message is required")?;
    super::fleet::gui_request("send", json!({ "task_id": task_id, "message": message }))
        .map(|result| result.to_string())
        .map_err(|error| format!("{error:#}"))
}

fn tool_fleet_digest(arguments: &Value) -> Result<String, String> {
    let task_id = arguments
        .get("task_id")
        .and_then(Value::as_str)
        .ok_or("task_id is required")?;
    super::fleet::digest(task_id)
        .map(|result| result.to_string())
        .map_err(|error| format!("{error:#}"))
}

fn tool_fleet_set_depends(arguments: &Value) -> Result<String, String> {
    let task_id = arguments
        .get("task_id")
        .and_then(Value::as_str)
        .ok_or("task_id is required")?;
    let depends_on: Vec<String> = arguments
        .get("depends_on")
        .and_then(Value::as_array)
        .map(|values| {
            values
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .ok_or("depends_on (array) is required")?;
    super::fleet::set_depends(task_id, &depends_on)
        .map(|task| task_json(&task))
        .map_err(|error| format!("{error:#}"))
}

fn tool_fleet_events(arguments: &Value) -> Result<String, String> {
    let since = arguments
        .get("since_id")
        .and_then(Value::as_i64)
        .unwrap_or(0);
    super::fleet::events_since(since)
        .map(|result| result.to_string())
        .map_err(|error| format!("{error:#}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(tag: &str) -> PathBuf {
        // Use a tag per test (cargo test runs in parallel, so sharing would make tests delete each other files).
        let dir = std::env::temp_dir().join(format!("mycoder_mcp_{}_{}", tag, std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        paths::canonicalize(&dir).unwrap()
    }

    #[test]
    fn initialize_and_tools_list() {
        let root = scratch("init");
        let init = handle(
            &json!({ "jsonrpc":"2.0","id":1,"method":"initialize" }),
            &root,
            Profile::Full,
        )
        .unwrap();
        assert_eq!(init["result"]["serverInfo"]["name"], "mycoder");
        let list = handle(
            &json!({ "jsonrpc":"2.0","id":2,"method":"tools/list" }),
            &root,
            Profile::Full,
        )
        .unwrap();
        let tools = list["result"]["tools"].as_array().unwrap();
        assert_eq!(tools.len(), 17);
        // No response for notifications.
        assert!(handle(
            &json!({ "jsonrpc":"2.0","method":"notifications/initialized" }),
            &root,
            Profile::Full
        )
        .is_none());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn write_then_read_and_search() {
        let root = scratch("rw");
        // write_file
        let write = handle(
            &json!({ "jsonrpc":"2.0","id":1,"method":"tools/call",
                "params": { "name": "write_file", "arguments": { "path": "a.rs", "content": "fn main() { let todo = 1; }\n" } } }),
            &root,
            Profile::Full,
        )
        .unwrap();
        assert_eq!(write["result"]["isError"], Value::Null); // success (no isError)
                                                             // read_file
        let read = handle(
            &json!({ "jsonrpc":"2.0","id":2,"method":"tools/call",
                "params": { "name": "read_file", "arguments": { "path": "a.rs" } } }),
            &root,
            Profile::Full,
        )
        .unwrap();
        let text = read["result"]["content"][0]["text"].as_str().unwrap();
        assert!(text.contains("let todo"));
        // search
        let search = handle(
            &json!({ "jsonrpc":"2.0","id":3,"method":"tools/call",
                "params": { "name": "search", "arguments": { "query": "todo" } } }),
            &root,
            Profile::Full,
        )
        .unwrap();
        let found = search["result"]["content"][0]["text"].as_str().unwrap();
        assert!(found.contains("a.rs"), "search finds a.rs: {found}");
        // Unknown method → error
        let unknown = handle(
            &json!({ "jsonrpc":"2.0","id":9,"method":"nope" }),
            &root,
            Profile::Full,
        )
        .unwrap();
        assert_eq!(unknown["error"]["code"], -32601);
        let _ = std::fs::remove_dir_all(&root);
    }

    fn tool_names(profile: Profile, root: &Path) -> Vec<String> {
        let list = handle(
            &json!({ "jsonrpc":"2.0","id":1,"method":"tools/list" }),
            root,
            profile,
        )
        .unwrap();
        list["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|tool| tool["name"].as_str().unwrap().to_string())
            .collect()
    }

    /// The Captain profile (FLEET §5.8) excludes write, direct-branch, phase-write, wait, and integrate tools; they cannot be called even if their names are known.
    #[test]
    fn the_captain_profile_offers_only_the_seat_tools() {
        let root = scratch("captain");
        let captain = tool_names(Profile::Captain, &root);
        let full = tool_names(Profile::Full, &root);
        for forbidden in [
            "write_file",
            "fleet_create_task",
            "fleet_update_task",
            "fleet_wait_task",
            "fleet_integrate_task",
        ] {
            assert!(
                !captain.iter().any(|name| name == forbidden),
                "does not expose {forbidden}"
            );
            assert!(
                full.iter().any(|name| name == forbidden),
                "kept in the Full profile: {forbidden}"
            );
        }
        assert!(captain.iter().any(|name| name == "fleet_propose_tasks"));
        // All names in the table exist (a spelling mistake must not remove a seat tool).
        for tool in workspace::CAPTAIN_MCP_TOOLS {
            assert!(
                captain.iter().any(|name| name == tool),
                "nonexistent tool name: {tool}"
            );
        }
        // Captain-only tools are also in the seat table (otherwise the seat permission check refuses them).
        for tool in workspace::CAPTAIN_ONLY_MCP_TOOLS {
            assert!(workspace::CAPTAIN_MCP_TOOLS.contains(tool), "{tool}");
            assert!(
                !full.iter().any(|name| name == tool),
                "not exposed in the Full profile: {tool}"
            );
        }
        let refused = handle(
            &json!({ "jsonrpc":"2.0","id":2,"method":"tools/call",
                "params": { "name": "write_file", "arguments": { "path": "a.rs", "content": "x" } } }),
            &root,
            Profile::Captain,
        )
        .unwrap();
        assert_eq!(refused["result"]["isError"], true);
        assert!(!root.join("a.rs").exists(), "a refused tool writes nothing");
        let _ = std::fs::remove_dir_all(&root);
    }

    fn call(root: &Path, profile: Profile, name: &str, arguments: Value) -> (bool, String) {
        let response = handle(
            &json!({ "jsonrpc":"2.0","id":4,"method":"tools/call",
                "params": { "name": name, "arguments": arguments } }),
            root,
            profile,
        )
        .unwrap();
        (
            response["result"]["isError"] == true,
            response["result"]["content"][0]["text"]
                .as_str()
                .unwrap_or_default()
                .to_string(),
        )
    }

    /// Pending-approval recommendation (FLEET §5.5) is a Captain-seat-only tool: it is neither listed nor
    /// described in skills for normal MCP (Full), and calls by name are refused. The Captain profile validates arguments before touching the GUI
    /// (only the refusal case passes here, so the test never reaches a running GUI).
    #[test]
    fn the_recommend_tool_is_the_captains_alone_and_checks_its_arguments_first() {
        let root = scratch("recommend");
        let captain = tool_names(Profile::Captain, &root);
        let full = tool_names(Profile::Full, &root);
        assert!(captain.iter().any(|name| name == "fleet_recommend"));
        assert!(!full.iter().any(|name| name == "fleet_recommend"));
        let documented = tool_schemas();
        assert!(
            !documented
                .as_array()
                .unwrap()
                .iter()
                .any(|tool| tool["name"] == "fleet_recommend"),
            "not listed in skills get --full tool list (Full profile)"
        );
        let schema = captain_only_tool_schemas();
        let verdicts = &schema[0]["inputSchema"]["properties"]["verdict"]["enum"];
        assert_eq!(verdicts, &json!(["allow", "deny", "ask_human"]));

        let good = json!({
            "task_id": "space-rope", "permission_id": "1727-3", "verdict": "allow", "reason": "read-only",
        });
        let (refused, message) = call(&root, Profile::Full, "fleet_recommend", good);
        assert!(refused, "the Full profile refuses calls by name");
        assert!(message.contains("Captain seat"), "{message}");

        // Missing arguments are refused with a message starting with that name (so it is clear what to fix).
        for (arguments, missing) in [
            (
                json!({ "permission_id": "p", "verdict": "allow", "reason": "r" }),
                "task_id",
            ),
            (
                json!({ "task_id": "t", "verdict": "allow", "reason": "r" }),
                "permission_id",
            ),
            (
                json!({ "task_id": "t", "permission_id": "p", "reason": "r" }),
                "verdict",
            ),
            (
                json!({ "task_id": "t", "permission_id": "p", "verdict": "deny" }),
                "reason",
            ),
        ] {
            let (refused, message) = call(&root, Profile::Captain, "fleet_recommend", arguments);
            assert!(refused, "{missing}: {message}");
            assert!(message.starts_with(missing), "{missing}: {message}");
        }
        let (refused, message) = call(
            &root,
            Profile::Captain,
            "fleet_recommend",
            json!({ "task_id": "t", "permission_id": "p", "verdict": "yes", "reason": "r" }),
        );
        assert!(
            refused && message.contains("ask_human"),
            "includes a usable verdict: {message}"
        );
        let (refused, message) = call(
            &root,
            Profile::Captain,
            "fleet_recommend",
            json!({ "task_id": "t", "permission_id": "p", "verdict": "deny", "reason": "line 1\nline 2" }),
        );
        assert!(refused, "reason is one line: {message}");
        assert!(
            !message.contains("GUI"),
            "refused before touching the GUI: {message}"
        );
        if let Err(error) = std::fs::remove_dir_all(&root) {
            eprintln!("could not remove the temp folder: {error}");
        }
    }

    /// Validate proposal arguments before touching the GUI or DB (reject proposals without a goal or completion criteria).
    #[test]
    fn a_proposal_without_a_done_condition_is_refused_before_anything_is_stored() {
        let root = scratch("propose");
        let refused = handle(
            &json!({ "jsonrpc":"2.0","id":3,"method":"tools/call",
                "params": { "name": "fleet_propose_tasks", "arguments": { "tasks": [ { "title": "x", "goal": "y" } ] } } }),
            &root,
            Profile::Captain,
        )
        .unwrap();
        assert_eq!(refused["result"]["isError"], true);
        let message = refused["result"]["content"][0]["text"].as_str().unwrap();
        assert!(message.contains("done_when"), "{message}");
        let _ = std::fs::remove_dir_all(&root);
    }
}

#[cfg(test)]
mod chat_read_tests {
    use super::*;
    #[test]
    fn chat_read_cannot_call_write_or_fleet_tools_even_by_name() {
        let tools = tool_schemas_for(Profile::ChatRead);
        let names: Vec<_> = tools
            .as_array()
            .unwrap()
            .iter()
            .map(|tool| tool["name"].as_str().unwrap())
            .collect();
        assert_eq!(names, ["list_files", "read_file", "search"]);
        for name in ["write_file", "fleet_create_task", "git_status"] {
            let response = handle(&json!({"jsonrpc":"2.0", "id":1, "method":"tools/call", "params":{"name":name,"arguments":{}}}), Path::new("/"), Profile::ChatRead).unwrap();
            assert_eq!(response["result"]["isError"], true);
        }
    }
}
