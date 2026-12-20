//! Resident ACP session runner: preferences, entry points, and attempt routing.

use super::*;

/// The turn loop waits for 4 systems (update from agent / response from plug-in / prompt response / response from UI)
/// command). Make the return value of `select!` an owned type and close the borrowing of `session` and `command_rx` within the block.
pub(crate) enum TurnEvent {
    Update(Box<Result<SessionMessage, acp::Error>>),
    Command(Option<SessionCommand>),
    /// `_session/steering` response ([`Steering`]).
    Steered(Result<serde_json::Value, acp::Error>),
    /// `session/prompt` response = end of turn. `Ok` is StopReason, `Err` is API/agent side
    /// Failure (e.g. streaming disconnection). In either case, the session itself is alive.
    PromptFinished(Result<v1::PromptResponse, acp::Error>),
}

/// 4 systems that wait while waiting (between turns). Agents send updates even when they are idle
/// (List of commands immediately after `session/new`, conversation name added asynchronously after the turn, self-propelled target turn).
/// If you leave it unread, it will accumulate in the SDK channel, and will flow all together at the beginning of the next prompt, causing a delay.
pub(crate) enum IdleEvent {
    Update(Box<Result<SessionMessage, acp::Error>>),
    Command(Option<SessionCommand>),
    /// A plug-in response sent at the end of a turn (may arrive after the turn).
    Steered(Result<serde_json::Value, acp::Error>),
    /// Transport closed (process terminated/SSH disconnected).
    Closed,
}

/// "Thread preferences" (authority mode, model, amount of thought) to match the agent when starting a session.
///
/// Follow-up commands ([`SessionCommand::SetMode`] / [`SessionCommand::SetConfig`]) from the UI are queued
/// **after the first prompt** with delayed startup and are deferred during the turn, so they do not affect the first turn.
/// [`run_session_on`] applies this immediately after `session/new` and before reading the first prompt, and displays the state after applying it.
/// Send to the UI as [`AgentEvent::Modes`] / [`AgentEvent::Configs`] (the collation on the UI side will match and no duplicate transmission will occur).
/// Each value is a display name or id (ignoring case). If the agent is not advertising, just leave it as default.
#[derive(Debug, Clone, Default)]
pub struct SessionPreferences {
    /// Play [`AgentEvent::AuthRequired`] when `auth_required` and wait for UI login. `false` is
    /// For callers who have no one to wait for (such as verification examples), return with failure as before.
    pub login_prompt: bool,
    /// Privilege mode (`session/set_mode`).
    pub mode: Option<String>,
    /// Model (`session/set_config_option`, category = Model).
    pub model: Option<String>,
    /// Thought level / effort (`session/set_config_option`, category = ThoughtLevel).
    pub effort: Option<String>,
    /// Settings outside of the model and amount of thought (Fast mode, etc., `session/set_config_option`). `(config_id of ACP,
    /// stored value)`; the value is a value_id for select and `true` / `false` for boolean ([`ConfigValue::to_stored`]).
    /// Match after the model (because if you change the model, the presence or absence of Fast mode will change). We will not send anything that is not in the advertisement.
    pub options: Vec<(String, String)>,
    /// The ACP session id used by this thread last time (remembered from [`AgentEvent::SessionStarted`]).
    /// If the agent advertises `loadSession`, take over the conversation with `session/load`. No ads/
    /// If the takeover fails, silently create a new session (SSH Return from disconnection/reboot/2026-09-08).
    pub resume: Option<String>,
    /// MCP server (resolved/[`mcp::resolve`] result) to pass to the agent in this session.
    /// **With ACP, the agent won't see any MCP unless you pass it** — On the agent side
    /// Even if it is registered in the configuration file, it will not appear in the session (at the beginning of the `mcp` module).
    pub mcp_servers: Vec<mcp::McpServerConfig>,
    /// Presets for how to create a session (Chat mode/`docs/CHAT.md` §5). `session/new` and
    /// Put the same `_meta` on **both** of `session/load` — if only one is used, the setting will be removed from the resumed conversation.
    pub preset: preset::SessionPreset,
    /// Pass the history played by `session/load` as [`AgentEvent::HistoryReplayed`] (O15).
    /// Displayed only when past conversations on the agent side (such as those created with CLI) are opened with mycoder. The usual restart
    /// The transcript is in the DB, so discard the playback (don't upload it twice).
    pub replay_history: bool,
    /// Connections (issue #38 H3, [`connections`]) to pass to this session. What can you give with `providers/set`?
    /// Send before `session/new` / `session/load`, otherwise pass in env at startup. `None` = agent
    /// Stay logged in as yourself.
    pub connection: Option<connections::ConnectionLaunch>,
}

/// **Resident Session Sequential Streaming**. Start the agent, open one session, and from `prompt_rx`
/// Send each prompt that arrives, reduce `session/update` to [`AgentEvent`], and sequentially stream it to `event_tx`.
/// Remains resident until `prompt_rx` is closed (= all sending handles are dropped) and maintains the process session
/// (Context continues within the same thread). Turn boundaries are `StopReason` = [`AgentEvent::TurnEnded`].
pub async fn run_session(
    command: AgentCommand,
    preferences: SessionPreferences,
    command_rx: mpsc::UnboundedReceiver<SessionCommand>,
    event_tx: mpsc::UnboundedSender<AgentEvent>,
) -> Result<()> {
    run_session_on(
        LocalHost::shared(),
        command,
        preferences,
        command_rx,
        event_tx,
    )
    .await
}

/// Resident ACP session on the specified host. Make remote filesystem and agent process coexist.
///
/// `preferences` is the thread's desired permission mode, model, and amount of thought (display name or id, ignoring case).
/// **Apply to the agent before reading the first prompt** — with delayed startup, the
/// The `SetMode` / `SetConfig` commands are lined up after Prompt, so if you don't match them here, your first turn will be delayed.
/// The agent runs in the default mode/model (the reason why bypass does not work - JOURNAL 2026-08-28).
/// "The pill is Opus, but Fable answers only the first time" has the same structure/2026-09-07).
pub async fn run_session_on(
    host: Arc<dyn Host>,
    command: AgentCommand,
    mut preferences: SessionPreferences,
    mut command_rx: mpsc::UnboundedReceiver<SessionCommand>,
    event_tx: mpsc::UnboundedSender<AgentEvent>,
) -> Result<()> {
    let command = if command.managed_npm.is_some() {
        blocking::unblock(move || install::prepare(command)).await
    } else {
        command
    };
    // `.mycoder/task.env` of the repository. In the session where you pass the connection key, enter the destination, communication path, and code to insert.
    // Do not read the variable to be changed (if read, the key can be intercepted/`connections::guarded_from_task_env`).
    let mut task_env = host::task_environment(host.as_ref(), &command.cwd)?;
    if preferences.connection.is_some() {
        let mut dropped: Vec<String> = task_env
            .keys()
            .filter(|name| connections::guarded_from_task_env(name))
            .cloned()
            .collect();
        dropped.sort();
        for name in &dropped {
            task_env.remove(name);
        }
        if !dropped.is_empty() {
            event_tx
                .unbounded_send(AgentEvent::TaskEnvSkipped(dropped))
                .ok();
        }
    }
    // How to pass the connection (issue #38 H3). Connections that can be passed with `providers/set` are first created without env (adapter's
    // Don't put the key in the process's env. The adapter sends the received destination and key to Claude Code's env and settings.
    // stronger than the env of `.claude/settings.json` in the repository). If it's an old adapter that doesn't advertise,
    //Add env and wake it up only once.
    let mut route = match &preferences.connection {
        Some(connection) if connection.provider.is_some() => ConnectionRoute::Providers,
        Some(_) => ConnectionRoute::Env,
        None => ConnectionRoute::None,
    };
    // Number of times the connector was restarted because it could not be used and the instructions to be played first on the next startup ([`Attempt::Restart`]).
    let mut restarts = 0;
    let mut pending = std::collections::VecDeque::new();
    loop {
        let attempt = run_session_attempt(
            &host,
            &command,
            &task_env,
            &preferences,
            route,
            AttemptStart {
                pending: std::mem::take(&mut pending),
                restarts,
            },
            &mut command_rx,
            &event_tx,
        )
        .await?;
        match attempt {
            Attempt::Finished => return Ok(()),
            Attempt::Restart {
                session_id,
                pending: carried,
            } => {
                restarts += 1;
                preferences.resume = Some(session_id);
                pending = carried;
            }
            Attempt::NeedsEnv => {
                eprintln!(
                    "{} does not advertise providers/set. Pass the connection as an environment variable and restart it",
                    command.path.display()
                );
                route = ConnectionRoute::Env;
            }
        }
    }
}

/// How to pass the connection (per invocation of [`run_session_on`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ConnectionRoute {
    /// No connection (agent's own login).
    None,
    /// `providers/set` (returns as [`Attempt::NeedsEnv`] if not advertised).
    Providers,
    /// Environment variables at startup.
    Env,
}

/// How one boot ends.
pub(crate) enum Attempt {
    /// The session has ended (the UI has abandoned/cut the transmission path).
    Finished,
    /// Agent not advertising `providers/set` (no session open). Restart with env.
    NeedsEnv,
    /// None of the connectors could be used. Take over `session_id` with `session/load` and restart it,
    /// Play `pending` (instruction to resend settings changes received during the turn) first.
    Restart {
        session_id: String,
        pending: std::collections::VecDeque<SessionCommand>,
    },
}

/// What to bring in one boot (continued from [`Attempt::Restart`]).
pub(crate) struct AttemptStart {
    /// The first instructions to play when opening a session (resend instructions and configuration changes that arrived during the previous startup turn).
    pending: std::collections::VecDeque<SessionCommand>,
    /// Number of times the connector was restarted because it was not usable (0 for the first startup).
    restarts: usize,
}

mod attempt;
mod env;
mod turns;
mod updates;

pub(crate) use attempt::*;
pub(crate) use env::*;
pub(crate) use turns::*;
pub(crate) use updates::*;
