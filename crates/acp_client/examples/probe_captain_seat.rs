//! **End-to-end check of running a real agent in the Captain's seat** (FLEET §5.8).
//!
//! Without opening a window, run one turn using the same parts mycoder gives Captain:
//! `acp_client::run_session_on` (ACP) + `mycoder mcp --captain` in `session/new`'s `mcpServers`
//! + the seat's permission mode (Claude Code = `default`, Codex = `read-only`) + answering
//!   permission requests with the same judgement as the seat (allow read/search/think/fetch and
//!   mycoder tools, deny everything else).
//!
//! What to verify: does the agent produce a breakdown using mycoder tools, does it stay away from
//! shell and edits, and in what shape do permission requests arrive (codex-acp sends MCP approvals
//! as "no title, kind execute, a mark in `_meta`").
//!
//! Usage (after preparing a practice repo and an isolated ledger):
//! ```sh
//! PROBE_MYCODER_HOME=/tmp/lab/home PROBE_GUI_SOCK=/tmp/lab/gui.sock \
//!   cargo run -p acp_client --example probe_captain_seat -- Codex /tmp/lab/app /tmp/lab/prompt.txt
//! ```
//! Arguments: agent display name, practice repo, prompt file. The mycoder binary comes from
//! `MYCODER_BIN` (default `target/debug/mycoder`). This incurs charges, so do not run it in CI. It
//! only touches the practice repo and the isolated ledger.
use acp_client::{AgentEvent, SessionCommand, SessionPreferences, ToolCallKind};
use futures::StreamExt as _;
use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

const TURN_TIMEOUT: Duration = Duration::from_secs(600);

/// The seat's tools (same list as `workspace::CAPTAIN_MCP_TOOLS`; acp_client does not know about
/// workspace, so copy them here).
const CAPTAIN_TOOLS: &[&str] = &[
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

/// The same judgement as the seat (same rules as `seat_allows` in `agent_panel::seat`).
fn allows(kind: Option<ToolCallKind>, title: &str, mcp_tool: bool) -> bool {
    let names_a_seat_tool = CAPTAIN_TOOLS.iter().any(|tool| title.contains(tool));
    if mcp_tool {
        return names_a_seat_tool;
    }
    match kind {
        Some(
            ToolCallKind::Read | ToolCallKind::Search | ToolCallKind::Think | ToolCallKind::Fetch,
        ) => true,
        Some(
            ToolCallKind::Edit | ToolCallKind::Delete | ToolCallKind::Move | ToolCallKind::Execute,
        ) => false,
        Some(ToolCallKind::Other) | None => names_a_seat_tool,
    }
}

fn main() {
    let mut args = std::env::args().skip(1);
    let label = args.next().unwrap_or_else(|| "Codex".to_string());
    let repo = PathBuf::from(args.next().expect("practice repo path"));
    let prompt =
        std::fs::read_to_string(args.next().expect("prompt file")).expect("cannot read prompt");
    let mycoder =
        std::env::var("MYCODER_BIN").unwrap_or_else(|_| "target/debug/mycoder".to_string());
    let mycoder = std::fs::canonicalize(&mycoder).expect("mycoder binary not found");

    let host = host::LocalHost::shared();
    let kind = acp_client::AgentKind::by_label(&label).expect("unknown agent");
    let command = kind
        .resolve_command_on(
            host.as_ref(),
            repo.clone(),
            None,
            acp_client::registry::load_cached().as_ref(),
        )
        .expect("resolution failed")
        .expect("agent is not installed");
    println!("Launching: {} {:?}", command.path.display(), command.args);
    let mode = match kind.id {
        "claude" => Some("default".to_string()),
        "codex" => Some("read-only".to_string()),
        _ => None,
    };
    // Only the MCP child process's ledger and socket are isolated (`PROBE_MYCODER_HOME` /
    // `PROBE_GUI_SOCK`). Replacing the probe's own `MYCODER_HOME` would hide the public registry
    // cache too and launch a different adapter version than the app (on 2026-09-25 it picked up an
    // old codex-acp from Zed's cache).
    let mut env = BTreeMap::new();
    for (from, to) in [
        ("PROBE_MYCODER_HOME", "MYCODER_HOME"),
        ("PROBE_GUI_SOCK", "MYCODER_GUI_SOCK"),
    ] {
        if let Ok(value) = std::env::var(from) {
            env.insert(to.to_string(), value);
        }
    }
    let mut preferences = SessionPreferences {
        mode,
        ..SessionPreferences::default()
    };
    // Use the same function as the production seat to keep only mycoder's MCP (block bringing in
    // other MCP servers).
    acp_client::preset::restrict_mcp_to(
        &mut preferences,
        kind.id,
        vec![acp_client::mcp::McpServerConfig {
            name: "mycoder".to_string(),
            source: acp_client::mcp::McpSource::Mycoder,
            enabled: true,
            transport: acp_client::mcp::McpTransport::Stdio {
                command: mycoder.display().to_string(),
                args: vec![
                    "mcp".to_string(),
                    "--captain".to_string(),
                    repo.display().to_string(),
                ],
                env,
            },
        }],
        &acp_client::mcp::codex_configured_server_names(),
    );
    println!(
        "mcpServers={} preset.env={:?}",
        preferences.mcp_servers.len(),
        preferences.preset.env.keys().collect::<Vec<_>>()
    );
    let (command_tx, command_rx) = futures::channel::mpsc::unbounded();
    let (event_tx, mut event_rx) = futures::channel::mpsc::unbounded();
    std::thread::spawn(move || {
        if let Err(error) = futures::executor::block_on(acp_client::run_session_on(
            Arc::clone(&host),
            command,
            preferences,
            command_rx,
            event_tx,
        )) {
            eprintln!("Session ended: {error:#}");
        }
    });
    command_tx
        .unbounded_send(SessionCommand::Prompt(prompt))
        .expect("send channel");

    let started = Instant::now();
    let mut titles: HashMap<String, String> = HashMap::new();
    let mut answer = String::new();
    futures::executor::block_on(async {
        loop {
            if started.elapsed() > TURN_TIMEOUT {
                println!("Timed out");
                break;
            }
            let Some(event) = event_rx.next().await else {
                println!("Session ended mid-turn");
                break;
            };
            match event {
                AgentEvent::SessionStarted { session_id, .. } => println!("[session] {session_id}"),
                AgentEvent::Modes { current, .. } => println!("[mode] {current}"),
                AgentEvent::ModeChanged(mode) => println!("[mode] → {mode}"),
                AgentEvent::ToolStarted(info) => {
                    let title = info.title.clone().unwrap_or_default();
                    println!("[tool] {:?} {title}", info.kind);
                    titles.insert(info.id.clone(), title);
                }
                AgentEvent::ToolUpdated(info) => {
                    if let Some(title) = info.title.clone().filter(|title| !title.is_empty()) {
                        titles.insert(info.id.clone(), title);
                    }
                    if let Some(completed) = info.completed {
                        let output: String =
                            info.output.unwrap_or_default().chars().take(160).collect();
                        println!("  -> completed={completed} {output}");
                    }
                }
                AgentEvent::PermissionRequest {
                    title,
                    kind,
                    options,
                    tool_call_id,
                    mcp_tool,
                    respond,
                    ..
                } => {
                    let known = titles.get(&tool_call_id).cloned().unwrap_or_default();
                    let judged = format!("{title} {known}");
                    let allowed = allows(kind, &judged, mcp_tool);
                    println!(
                        "[permission] title={title:?} kind={kind:?} id={tool_call_id} mcp={mcp_tool} known={known:?} -> {}",
                        if allowed { "allow" } else { "deny" }
                    );
                    let wanted = if allowed {
                        acp_client::PermissionKind::Allow
                    } else {
                        acp_client::PermissionKind::Reject
                    };
                    let choice = options
                        .iter()
                        .position(|option| option.kind == wanted)
                        .unwrap_or(if allowed {
                            0
                        } else {
                            options.len().saturating_sub(1)
                        });
                    respond.unbounded_send(choice).ok();
                }
                AgentEvent::AgentChunk(text) => answer.push_str(&text),
                AgentEvent::TurnEnded { reason } => {
                    println!("[turn ended] {reason:?}");
                    break;
                }
                AgentEvent::Failed(error) => {
                    println!("[failed] {error}");
                    break;
                }
                _ => {}
            }
        }
    });
    println!("\n[answer]\n{answer}");
}
