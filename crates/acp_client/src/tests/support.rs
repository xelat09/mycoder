//! Shared test fixtures used by more than one area.

use super::*;

pub(crate) fn claude() -> &'static AgentKind {
    AGENTS.iter().find(|a| a.id == "claude").expect("claude")
}
/// Preface to fix fake agent's stdio to **UTF-8**.
///
/// Python reads and writes stdin/stdout on Windows using the **locale sign** (cp1252 for US runner)
/// do. The Japanese word flowing through the ACP line is UTF-8, so the byte cannot be decoded as it is.
/// (such as `0x81` in a multibyte UTF-8 character) turns into an orphan surrogate in `surrogateescape`, and the agent
/// We cannot read the returned JSON (Windows CI's `lone leading surrogate in hex escape`/
///2026-09-19). **Does not reproduce on Mac**, so be sure to pass this when adding a fake agent.
pub(crate) const FAKE_AGENT_UTF8: &str = "import sys\nsys.stdin.reconfigure(encoding='utf-8')\n\
sys.stdout.reconfigure(encoding='utf-8')\n";

pub(crate) fn fake_agent_command(script: &str) -> Option<AgentCommand> {
    let python = find_in_path("python3")?;
    let cwd = std::env::current_dir().expect("cwd");
    let script = format!("{FAKE_AGENT_UTF8}{script}");
    Some(AgentCommand::new(python, vec!["-c".into(), script], cwd))
}

pub(crate) fn run_fake_agent_until_session_ends(
    script: &str,
    preferences: SessionPreferences,
    first_prompt: Option<&str>,
) -> Option<(Result<()>, Vec<AgentEvent>)> {
    let command = fake_agent_command(script)?;
    let (command_tx, command_rx) = mpsc::unbounded();
    let (event_tx, mut event_rx) = mpsc::unbounded();
    if let Some(prompt) = first_prompt {
        command_tx
            .unbounded_send(SessionCommand::Prompt(prompt.into()))
            .expect("send");
    }
    Some(futures::executor::block_on(async move {
        let session = run_session(command, preferences, command_rx, event_tx);
        let collect = async move {
            let mut seen = Vec::new();
            //Keep holding the send handle. Verify that the session ends **self**.
            while let Some(event) = event_rx.next().await {
                seen.push(event);
            }
            drop(command_tx);
            seen
        };
        futures::join!(session, collect)
    }))
}
/// The form when passing GLM's connection to Claude Code (`providers/set`'s destination and env when not advertising).
pub(crate) fn glm_for_claude_code() -> connections::ConnectionLaunch {
    let connection = connections::Connection {
        id: "glm".into(),
        name: "GLM".into(),
        preset: "zai-coding-plan".into(),
        protocol: connections::Protocol::Anthropic,
        base_url: "https://api.z.ai/api/anthropic".into(),
    };
    connections::Harness::ClaudeCode
        .launch(&connection, Some("sk-connection-key"))
        .expect("I can give it to you")
}
