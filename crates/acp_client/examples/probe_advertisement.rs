//! Open a session without sending a single **prompt** to the real agent and receive advertisements (model, amount of thinking,
//! Confirmation probe that issues the privilege mode). Preconditions for Sakibari (prewarm of agent_panel) to hold
//! Use this to check "The model list will be advertised at `session/new`" on the actual machine.
//!
//! How to use: `cargo run -p acp_client --example probe_advertisement -- "Claude Code"`
use std::sync::Arc;

fn main() {
    let label = std::env::args().nth(1).unwrap_or("Claude Code".to_string());
    let host = host::LocalHost::shared();
    let kind = acp_client::AgentKind::by_label(&label).expect("unknown agent");
    let cwd = std::env::current_dir().expect("cwd");
    let command = kind
        .resolve_command_on(host.as_ref(), cwd, None, None)
        .expect("failed to resolve")
        .expect("Agent not installed");
    println!("Start: {}", command.path.display());

    let (command_tx, command_rx) = futures::channel::mpsc::unbounded();
    let (event_tx, event_rx) = futures::channel::mpsc::unbounded();
    let session = std::thread::spawn(move || {
        futures::executor::block_on(acp_client::run_session_on(
            Arc::clone(&host),
            command,
            acp_client::SessionPreferences::default(),
            command_rx,
            event_tx,
        ))
    });

    // The transmission path remains open (drop ends the session). Wait a few seconds for the ad to appear.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    futures::executor::block_on(async move {
        use futures::StreamExt as _;
        let mut event_rx = event_rx;
        while std::time::Instant::now() < deadline {
            let Some(event) = event_rx.next().await else {
                break;
            };
            match event {
                acp_client::AgentEvent::SessionStarted {
                    session_id,
                    resumed,
                    ..
                } => {
                    println!("SessionStarted: id={session_id} resumed={resumed}");
                }
                acp_client::AgentEvent::Modes { modes, current } => {
                    println!("Modes: current={current} {modes:?}");
                }
                acp_client::AgentEvent::Configs(configs) => {
                    for config in configs {
                        println!(
                            "Config[{:?}] {} ({}) kind={:?}",
                            config.category, config.name, config.config_id, config.kind
                        );
                    }
                    println!("--- Advertisement So far (prompt has not sent a single message)");
                    return;
                }
                acp_client::AgentEvent::Failed(error) => println!("Failed: {error}"),
                acp_client::AgentEvent::Notice(notice) => println!("Notice: {notice}"),
                _ => {}
            }
        }
        println!("Time expired: Ad not delivered");
    });
    drop(command_tx);
    let _ = session.join();
}
