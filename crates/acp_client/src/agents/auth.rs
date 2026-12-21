//! Agent authentication state: login traces, cached states, and failure detection.

use super::*;

/// Login trace (don't read the contents of the credentials, just see if they exist). [`AgentKind::configured_auth_state`]
/// (this machine) and when the AI agent page in the settings looks SSH ahead ([`readiness`]) use the same
/// [`AuthModes`] table.
/// OpenCode credentials (as seen from home). On this machine I also see `XDG_DATA_HOME` ([`opencode_auth_exists`]).
pub(crate) const OPENCODE_AUTH: &str = ".local/share/opencode/auth.json";

/// Agent usage status displayed by the configuration screen. The credentials themselves are not read, but the status of CLI,
/// Determine only by existence of configuration file or ACP session probe without prompt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AgentAuthState {
    /// Authenticated status, or ACP initialize → session/new successful. Selectable.
    Available,
    /// Credentials/provider settings were found, but their online validity has not been confirmed.
    Configured,
    /// CLI has not been installed or there is no authentication information that can be confirmed.
    SignedOut,
}

pub(crate) static AGENT_AUTH_STATES: OnceLock<RwLock<Vec<AgentAuthState>>> = OnceLock::new();

/// Agents that are available or whose credentials have been verified. composer will present this list to you for selection.
/// `Configured` will be promoted to `Available` after the session is successful in the background refresh of Settings.
pub fn authenticated_agent_labels() -> Vec<&'static str> {
    let states = cached_agent_auth_states();
    AGENTS
        .iter()
        .zip(states)
        .filter_map(|(agent, state)| (state != AgentAuthState::SignedOut).then_some(agent.label))
        .collect()
}

/// Determine whether the [`AgentEvent::Failed`] message is **Authentication expired** (a failure that can be fixed by logging in again).
///
/// ACP has a dedicated code (`-32000 auth_required`), but it is actually in the message of `-32603 Internal error`.
/// There are many Agents that are posted in free text (e.g. claude-agent-acp "Internal error: Failed to authenticate: OAuth
/// session expired and could not be refreshed: {"errorKind":"authentication_failed"}"). What will arrive here
/// Since it is only a string, include the `-32000` standard phrase "Authentication required" in the vocabulary.
/// Vocabulary is different for each Agent, so it appears in the actual text of Claude / Codex / Copilot / Gemini series CLI
/// Pick up fixed phrases ignoring case. If this is true, the UI will not display a general “Error: …”
/// I took out the "Re-login required" card (guidance reconnection lead) and held the old token.
/// Throw away the process. A false positive is only ``an extra prompt to re-login'' and is less serious than a missed error.
pub fn is_auth_failure(message: &str) -> bool {
    const MARKERS: &[&str] = &[
        "authentication_failed",
        "authentication failed",
        "authentication required",
        "failed to authenticate",
        "oauth",
        "not logged in",
        "not authenticated",
        "unauthenticated",
        "unauthorized",
        "invalid api key",
        "invalid_api_key",
        "invalid authentication",
        "auth_required",
        "login required",
        "please run /login",
        "please log in",
        "please login",
    ];
    let lowered = message.to_lowercase();
    MARKERS.iter().any(|marker| lowered.contains(marker))
}

/// Check if the message of [`AgentEvent::Failed`] is **Session ended** (failure that cannot be fixed by sending anything to the same process)
/// Determine. claude-agent-acp uses the subsequent `session/prompt` when the query stream of SDK dies.
/// Continues to refuse with "The Claude Agent session has ended. Please start a new session." (The Claude Agent session has ended. Please start a new session.)
/// It also falls here when resume fails). If this is true, the UI discards the sending path and creates a new process for the next sending.
pub fn is_session_ended(message: &str) -> bool {
    const MARKERS: &[&str] = &[
        "session has ended",
        "start a new session",
        "session not found",
        "process exited unexpectedly",
    ];
    let lowered = message.to_lowercase();
    MARKERS.iter().any(|marker| lowered.contains(marker))
}

/// Last checked status of all Agents. The first time, only a light local CLI/config check is performed.
pub fn cached_agent_auth_states() -> Vec<AgentAuthState> {
    AGENT_AUTH_STATES
        .get_or_init(|| RwLock::new(detect_configured_agent_states()))
        .read()
        .map(|states| states.clone())
        .unwrap_or_else(|_| vec![AgentAuthState::SignedOut; AGENTS.len()])
}

/// In addition to the CLI/config check, the required Agents will open a brief unprompted ACP session.
/// probe is parallel, has a timeout, and always kills/wait the child process when it terminates.
///
/// The agent for `disabled` (things that are not in `enabled_agents` in the settings/`AgentKind::id`) is a trial version of ACP.
/// Don't wake up a session (don't go check things you don't use/O16). status of CLI (`claude auth status`
/// etc.) — The agent is off by default, so if you turn it off, even things that have been installed and logged in will be streamed.
/// The first guidance will lead you to ``You can use it if you prepare it.''
pub async fn refresh_agent_auth_states(
    cwd: impl Into<PathBuf>,
    disabled: &[String],
) -> Vec<AgentAuthState> {
    let cwd = cwd.into();
    let initial = detect_configured_agent_states();
    let probes = AGENTS
        .iter()
        .zip(initial.iter().copied())
        .map(|(agent, state)| {
            let cwd = cwd.clone();
            let skip = disabled.iter().any(|id| id == agent.id);
            async move {
                if !agent.cli_installed() {
                    return state;
                }
                // Since the status command can take up to 2 seconds, place it only in the background processing of this explicit refresh.
                // Never call cached_agent_auth_states()/composer from render (to eliminate startup delay).
                let status_available = agent
                    .spec()
                    .and_then(|spec| spec.auth.status)
                    .is_some_and(|status| command_succeeds(status.binary, status.args));
                if status_available || state == AgentAuthState::Available {
                    return AgentAuthState::Available;
                }
                if skip {
                    return state;
                }
                if agent.probe_acp_session(cwd).await {
                    AgentAuthState::Available
                } else {
                    state
                }
            }
        });
    let states = futures::future::join_all(probes).await;
    let shared = AGENT_AUTH_STATES.get_or_init(|| RwLock::new(Vec::new()));
    if let Ok(mut current) = shared.write() {
        *current = states.clone();
    }
    states
}

pub(crate) fn detect_configured_agent_states() -> Vec<AgentAuthState> {
    AGENTS
        .iter()
        .map(AgentKind::configured_auth_state)
        .collect()
}

impl AgentKind {
    /// Lightweight decision that does not interact or launch child processes. It is called from composer's first render, so
    /// View only file existence and environment variables. Separate status/probe into explicit background refresh.
    /// Introducing the settings screen/Post-login polling (change detection) is also called every second based on this lightness.
    pub fn configured_auth_state(&self) -> AgentAuthState {
        if !self.cli_installed() {
            return AgentAuthState::SignedOut;
        }
        self.auth_state_from_traces(
            |name| env_has_any(&[name]),
            |file| {
                if file == OPENCODE_AUTH {
                    opencode_auth_exists()
                } else {
                    home_path_exists(file)
                }
            },
        )
    }

    /// Login trace table ([`AuthModes`]). View the same table on this machine and on SSH.
    pub(crate) fn login_traces(&self) -> AuthModes {
        self.spec().map(|spec| spec.auth).unwrap_or_default()
    }

    /// Determine the login status from the trace (do not check the presence or absence of CLI). Environment variables and file views are passed by the caller.
    /// (This machine is real, SSH is a fact read by [`readiness`]).
    pub(crate) fn auth_state_from_traces(
        &self,
        has_env: impl Fn(&str) -> bool,
        has_file: impl Fn(&str) -> bool,
    ) -> AgentAuthState {
        let traces = self.login_traces();
        if traces.ready_env.iter().any(|name| has_env(name)) {
            return AgentAuthState::Available;
        }
        if traces.env.iter().any(|name| has_env(name))
            || traces.files.iter().any(|file| has_file(file))
        {
            AgentAuthState::Configured
        } else {
            AgentAuthState::SignedOut
        }
    }
}

pub(crate) fn env_has_any(names: &[&str]) -> bool {
    names
        .iter()
        .any(|name| std::env::var_os(name).is_some_and(|value| !value.is_empty()))
}

pub(crate) fn home_path_exists(relative: impl AsRef<Path>) -> bool {
    paths::home_dir().is_some_and(|home| home.join(relative).exists())
}

pub(crate) fn opencode_auth_exists() -> bool {
    let path = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .or_else(|| paths::home_dir().map(|home| home.join(".local/share")))
        .map(|root| root.join("opencode/auth.json"));
    path.and_then(|path| std::fs::metadata(path).ok())
        .is_some_and(|metadata| metadata.is_file() && metadata.len() > 2)
}

pub(crate) fn command_succeeds(binary: &str, args: &[&str]) -> bool {
    let Some(path) = find_in_path(binary) else {
        return false;
    };
    let mut child = match child_process::command(path)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    {
        Ok(child) => child,
        Err(_) => return false,
    };
    let deadline = std::time::Instant::now() + Duration::from_secs(2);
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return status.success(),
            Ok(None) if std::time::Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(20));
            }
            Ok(None) | Err(_) => {
                let _kill = child.kill();
                let _wait = child.wait();
                return false;
            }
        }
    }
}
