//! probe_connectors — check with real Claude whether connector status arrives every turn and whether switching models after a restart
//! is recorded in the conversation (for verifying the Chat issue of 2026-11-09).
//!
//! ```sh
//! cargo run -p acp_client --example probe_connectors -- <working folder> [model] [seconds until first send]
//! ```
//!
//! Send two turns in the first process (whether `Connectors` arrives on each turn), then tear down the process
//! and send one more turn after restarting with `session/load` (the same path as sending after an idle stop).
//! When done, check that there is no `/model` record in `~/.claude/projects/…/<session>.jsonl`.

use acp_client::preset::SessionPreset;
use acp_client::{AgentEvent, SessionCommand, SessionPreferences};
use futures::StreamExt as _;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

const TURN_TIMEOUT: Duration = Duration::from_secs(180);

fn main() {
    let mut args = std::env::args().skip(1);
    let folder = PathBuf::from(args.next().expect("working folder"));
    let model = args.next().unwrap_or_else(|| "opus".to_string());
    // Wait in seconds from startup until the first send. Measures how long it takes for the list to populate.
    let first_delay: f32 = args
        .next()
        .and_then(|text| text.parse().ok())
        .unwrap_or(0.0);
    let host = host::LocalHost::shared();
    let kind = acp_client::AgentKind::by_label("Claude Code").expect("Claude Code");

    let mut session_id = None;
    for (round, prompts) in [
        (
            "startup",
            vec!["Reply with just: OK", "Reply with just: OK again"],
        ),
        ("restart", vec!["Reply with just: back"]),
    ] {
        println!("== {round}");
        let command = kind
            .resolve_command_on(
                host.as_ref(),
                folder.clone(),
                None,
                acp_client::registry::load_cached().as_ref(),
            )
            .expect("failed to resolve")
            .expect("Claude is not installed");
        let mut env = std::collections::BTreeMap::new();
        env.insert("CLAUDE_CODE_ENABLE_CFC".to_string(), "0".to_string());
        // Create a state where the connectors were missed (to exercise the restart path).
        if std::env::var_os("PROBE_NO_CONNECTORS").is_some() {
            env.insert(
                "ENABLE_CLAUDEAI_MCP_SERVERS".to_string(),
                "false".to_string(),
            );
        }
        let preferences = SessionPreferences {
            model: Some(model.clone()),
            resume: session_id.clone(),
            preset: SessionPreset {
                tools: Some(vec!["Read".to_string(), "ToolSearch".to_string()]),
                setting_sources: Some(Vec::new()),
                watch_connectors: true,
                env,
                ..SessionPreset::default()
            },
            ..SessionPreferences::default()
        };
        let (command_tx, command_rx) = futures::channel::mpsc::unbounded();
        let (event_tx, mut event_rx) = futures::channel::mpsc::unbounded();
        let session_host = Arc::clone(&host);
        let worker = std::thread::spawn(move || {
            if let Err(error) = futures::executor::block_on(acp_client::run_session_on(
                session_host,
                command,
                preferences,
                command_rx,
                event_tx,
            )) {
                eprintln!("session ended: {error:#}");
            }
        });
        let started = Instant::now();
        std::thread::sleep(Duration::from_secs_f32(first_delay));
        for prompt in prompts {
            command_tx
                .unbounded_send(SessionCommand::Prompt(prompt.to_string()))
                .expect("send channel");
            let turn_started = Instant::now();
            futures::executor::block_on(async {
                while turn_started.elapsed() < TURN_TIMEOUT {
                    let Some(event) = event_rx.next().await else {
                        println!("session ended early");
                        return;
                    };
                    let at = started.elapsed().as_secs_f32();
                    match event {
                        AgentEvent::SessionStarted {
                            session_id: id,
                            resumed,
                            ..
                        } => {
                            println!("[{at:5.1}s] session {id} resumed={resumed}");
                            session_id = Some(id);
                        }
                        AgentEvent::Connectors(report) => println!(
                            "[{at:5.1}s] connectors connected={} pending={} failed={} needs_auth={} none_usable={}",
                            report.connected.len(),
                            report.pending.len(),
                            report.failed.len(),
                            report.needs_auth.len(),
                            report.none_usable()
                        ),
                        AgentEvent::ConnectorsReconnecting => {
                            println!("[{at:5.1}s] restarting")
                        }
                        AgentEvent::ConnectorsUnavailable => println!("[{at:5.1}s] unavailable"),
                        AgentEvent::TurnStarted => println!("[{at:5.1}s] turn started"),
                        AgentEvent::AgentChunk(text) => print!("{text}"),
                        AgentEvent::TurnEnded { reason } => {
                            println!("\n[{at:5.1}s] turn ended {reason:?}");
                            return;
                        }
                        AgentEvent::Failed(error) => {
                            println!("[{at:5.1}s] failed {error}");
                            return;
                        }
                        _ => {}
                    }
                }
                println!("timed out");
            });
        }
        drop(command_tx);
        worker.join().ok();
    }
    println!("session={}", session_id.unwrap_or_default());
}
