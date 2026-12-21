//! Settings › AI Agents page (issue #38 H2 presentation, UI-SPEC §12; the visual source of truth is
//! `mock/settings-agents.html`).
//!
//! Built-in agents, agents added with a custom command, and agents added from the registry are shown in one column on one card; each row shows
//! whether it runs on this host (available / missing prerequisites), its version (current and registry), and an enable/disable switch.
//! Switching the host (this machine / the remote of an SSH project open in this window) shows the state on that machine.
//! Opening a row shows the role (default, Captain), launch override (O16), account (O14), login, and
//! setup instructions together. Status and version are decided solely by `acp_client::readiness` (it does not launch the CLI).
//!
//! Out of scope: automatic updates of the CLI itself and features that touch other apps' credentials (zeron's Accounts).

use super::*;
use acp_client::readiness::{AgentReadiness, Missing, Readiness, VersionInfo};
use acp_client::registry::DistributionKind;
use gpui::ClipboardItem;
use std::collections::BTreeMap;

/// The left edge of a row on the page (logo 26 + gap 10 + row padding 12). Align the expanded content with the name's left edge.
const DETAILS_INSET: f32 = 48.;

/// The assessment shown for a row.
pub(crate) enum Assessment {
    /// Disabled (not in `enabled_agents`).
    Disabled,
    /// Not yet read (still checking login on this machine).
    Checking,
    Known(AgentReadiness),
}

/// Disable or remove `agent_id`, which **clears the Captain appointment if set**. Captain cannot run on a disabled agent, so
/// clear the appointment and show a toast (a result of the user's action in Settings, DECISIONS §8).
///
/// The default agent is not cleared — the default is reselected from the agents used by [`crate::resolve_default_agent`], and
/// re-enabling it restores the user's choice as the default. **No agent is made "unremovable"** (turning all off = opting out of AI features
/// is also a valid choice, 2026-10-09).
pub(crate) fn releases_captain(
    settings: &Settings,
    catalog: &acp_client::AgentCatalog,
    agent_id: &str,
) -> bool {
    settings
        .captain_agent
        .as_deref()
        .and_then(|label| catalog.by_label(label))
        .is_some_and(|agent| agent.id() == agent_id)
}

/// Map a built-in launch override (`agent_servers.<built-in id>` in settings.json) into acp_client's terminology.
pub(crate) fn builtin_overrides(
    settings: &Settings,
) -> BTreeMap<String, acp_client::AgentOverride> {
    settings
        .agent_servers
        .iter()
        .filter(|(id, _)| {
            acp_client::AGENTS
                .iter()
                .any(|agent| agent.id == id.as_str())
        })
        .map(|(id, setting)| {
            let own = match setting {
                settings_core::AgentServerSetting::Custom {
                    command, args, env, ..
                } => acp_client::AgentOverride {
                    command: Some(command.clone()),
                    args: args.clone(),
                    env: env.clone(),
                },
                settings_core::AgentServerSetting::Registry { env, .. } => {
                    acp_client::AgentOverride {
                        command: None,
                        args: Vec::new(),
                        env: env.clone(),
                    }
                }
            };
            (id.clone(), own)
        })
        .collect()
}

/// Command to install Node.js (LTS) on Windows. winget ships with Windows 10 1809+ / 11.
const WINDOWS_NODE_INSTALL_COMMAND: &str = "winget install -e --id OpenJS.NodeJS.LTS";
/// Command to install Node.js on mac / Linux with Homebrew (if absent, only point the user to nodejs.org).
const BREW_NODE_INSTALL_COMMAND: &str = "brew install node";
/// Command to install uv on Windows.
const WINDOWS_UV_INSTALL_COMMAND: &str = "winget install -e --id astral-sh.uv";
/// Command to install uv on mac / Linux (including remotes), using Astral's official method.
const UNIX_UV_INSTALL_COMMAND: &str = "curl -LsSf https://astral.sh/uv/install.sh | sh";

/// Names of the terminal tabs opened by Settings buttons ("Install Codex", "Log in to Codex"). Previously
/// the PowerShell exe path was used as the tab name, so it was unclear what was running (#69).
pub(crate) fn command_tab_title(kind: Option<&acp_client::AgentKind>, command: &str) -> String {
    let tool = match command {
        WINDOWS_NODE_INSTALL_COMMAND | BREW_NODE_INSTALL_COMMAND => Some("Node.js"),
        WINDOWS_UV_INSTALL_COMMAND | UNIX_UV_INSTALL_COMMAND => Some("uv"),
        _ => None,
    };
    if let Some(tool) = tool {
        return i18n::t!("settings.agent_terminal_install", "name" => tool);
    }
    match kind {
        Some(kind) if command == kind.login_cmd => {
            i18n::t!("settings.agent_terminal_login", "name" => kind.label)
        }
        Some(kind) => i18n::t!("settings.agent_terminal_install", "name" => kind.label),
        None => i18n::t!("settings.agent_terminal_setup"),
    }
}

/// A group in the list ([`SettingsView::agents_list`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum AgentGroup {
    /// Usable on this host (including unverified logins). Shows a switch and the default marker.
    Usable,
    /// Can be made usable (missing prerequisites, cannot launch, or not yet read). Shows setup steps.
    Setup,
}

/// Whether to place an agent in the "usable" group. Agents whose login could not be verified (but have a trace) go on the usable side.
fn is_usable(readiness: &Readiness) -> bool {
    matches!(readiness, Readiness::Ready | Readiness::Unverified)
}

/// Whether to show an agent even while it is being prepared (the preset and user-added agents).
/// Built-ins shown from the start are those with the `featured` capability (only the preset,
/// [`crate::PRESET_AGENT_ID`]); Claude Code and Codex hide behind "Show other AI agents".
/// AI helper features (commit messages, inline editing, today's plan) also work with
/// Claude Code / Codex (README).
fn is_featured(agent: &acp_client::Agent) -> bool {
    agent.custom().is_some()
        || agent
            .builtin()
            .is_some_and(|kind| kind.capabilities().featured)
}

/// Whether the agent is the preset ([`crate::PRESET_AGENT_ID`]); it leads its group in the list.
fn is_preset(agent: &acp_client::Agent) -> bool {
    agent
        .builtin()
        .is_some_and(|kind| kind.capabilities().preset)
}

/// The description of a built-in row (which AI it is and which account it uses).
fn agent_about(kind: &acp_client::AgentKind) -> String {
    i18n::translate(&format!("settings.agent_about_{}", kind.id))
}

/// Facts about this host used when assembling setup steps.
#[derive(Clone, Copy, Debug)]
pub(crate) struct StepEnvironment {
    /// The local machine is Windows (install via winget; `curl … | bash` cannot be run).
    pub(crate) windows: bool,
    /// Homebrew is available locally (Node.js can be installed with `brew install node`).
    pub(crate) brew: bool,
}

impl StepEnvironment {
    pub(crate) fn detect() -> Self {
        Self {
            windows: false,
            brew: host::find_in_path("brew").is_some(),
        }
    }
}

/// The kind of step (determines what the button does).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum StepKind {
    /// A tool to install (Node.js / uv).
    Tool,
    /// The agent itself.
    Cli,
    /// A command that was not found (launch configuration).
    Command,
    /// Login.
    Login,
}

/// One setup step.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct SetupStep {
    pub(crate) kind: StepKind,
    pub(crate) title: String,
    /// What the step is for (shown only for the next step).
    pub(crate) note: Option<String>,
    pub(crate) done: bool,
    /// The command to run in a terminal (if absent, no copy button is shown — explanation only). Steps that mycoder performs in the background
    /// ([`SetupStep::background`]) are not shown.
    pub(crate) command: Option<&'static str>,
    /// Whether it can be run in a terminal on this machine (when viewing a remote, only copy is offered).
    pub(crate) runnable: bool,
    /// Performed in the background by mycoder (one "Install" covers everything from Node.js to the agent; login uses a browser).
    pub(crate) background: bool,
    /// The button label (`Install` / `Log in`).
    pub(crate) button: String,
}

/// Lay out the setup steps (keep completed ones with a ✓ so progress is visible). Missing prerequisites are determined by
/// [`acp_client::readiness::assess`] (`found`); this module only decides ordering and presentation.
///
/// Built-ins: (1) install tools (Node.js / uv) → (2) install the agent → (3) log in. Agents needing no tools skip step 1.
/// User-added agents: missing tools and commands that were not found.
///
/// **Built-ins installed via npm (Claude Code, Codex, Copilot, Qwen, OpenCode) are installed in the background on this machine**
/// (steps 1 and 2 are covered by one "Install" button, with no commands shown). Claude Code and Codex also log in in the background.
/// Everything else (Kimi via uv, Grok via `curl | bash`, and remotes) keeps the old behavior of running commands in a terminal.
pub(crate) fn setup_steps(
    agent: &acp_client::Agent,
    found: &AgentReadiness,
    environment: &StepEnvironment,
) -> Vec<SetupStep> {
    let missing: Vec<Missing> = match &found.readiness {
        Readiness::Missing(items) => items.clone(),
        _ => Vec::new(),
    };
    let lacks = |item: &Missing| missing.contains(item);
    let runnable = true;
    let builtin = agent.builtin();
    let installs = builtin.is_some_and(agent_setup::installs_in_background);
    let logs_in = builtin.is_some_and(agent_setup::logs_in_in_background);
    let install_button = i18n::t!("settings.agent_step_install_button");
    let tool_step = |tool: &Missing| -> SetupStep {
        let done = !lacks(tool);
        match tool {
            Missing::Uv => SetupStep {
                kind: StepKind::Tool,
                title: i18n::t!("settings.agent_step_uv"),
                note: Some(i18n::t!("settings.agent_step_uv_note")),
                done,
                command: Some(if environment.windows {
                    WINDOWS_UV_INSTALL_COMMAND
                } else {
                    UNIX_UV_INSTALL_COMMAND
                }),
                runnable,
                background: false,
                button: install_button.clone(),
            },
            _ if installs => SetupStep {
                kind: StepKind::Tool,
                title: i18n::t!("settings.agent_step_node"),
                note: Some(i18n::t!("settings.agent_step_node_background")),
                done,
                command: None,
                runnable,
                background: true,
                button: install_button.clone(),
            },
            _ => {
                let command = if environment.windows {
                    Some(WINDOWS_NODE_INSTALL_COMMAND)
                } else if environment.brew {
                    Some(BREW_NODE_INSTALL_COMMAND)
                } else {
                    None
                };
                let note = if command.is_some() {
                    i18n::t!("settings.agent_step_node_note")
                } else {
                    i18n::t!("settings.agent_step_node_manual")
                };
                SetupStep {
                    kind: StepKind::Tool,
                    title: i18n::t!("settings.agent_step_node"),
                    note: Some(note),
                    done,
                    command,
                    runnable,
                    background: false,
                    button: install_button.clone(),
                }
            }
        }
    };
    // Tools: missing ones first. Even if present, show a ✓ if it is a tool used to install something.
    let mut tools: Vec<Missing> = missing
        .iter()
        .filter(|item| matches!(item, Missing::Node | Missing::Uv))
        .cloned()
        .collect();
    if let Some(kind) = builtin {
        if let Some(tool) = acp_client::readiness::install_prerequisite(kind) {
            if !tools.contains(&tool) {
                tools.insert(0, tool);
            }
        }
    }
    let mut steps: Vec<SetupStep> = tools.iter().map(tool_step).collect();
    for item in &missing {
        if let Missing::Command(command) = item {
            steps.push(SetupStep {
                kind: StepKind::Command,
                title: i18n::t!("settings.agent_step_command", "command" => command),
                note: Some(i18n::t!("settings.agent_step_command_note")),
                done: false,
                command: None,
                runnable: false,
                background: false,
                button: String::new(),
            });
        }
    }
    let Some(kind) = builtin else {
        return steps;
    };
    let cli_missing = missing.iter().any(|item| matches!(item, Missing::Cli(_)));
    // Things installed with `curl … | bash` (Grok Build) cannot be run in the Windows terminal (PowerShell).
    let unix_only = kind.spec().is_some_and(|spec| spec.install.unix_only);
    let windows_cannot_install = environment.windows && unix_only;
    steps.push(SetupStep {
        kind: StepKind::Cli,
        title: i18n::t!("settings.agent_step_cli", "name" => kind.label),
        note: Some(if installs {
            i18n::t!("settings.agent_step_cli_background")
        } else if windows_cannot_install {
            i18n::t!("settings.agent_step_cli_windows_unsupported")
        } else {
            i18n::t!("settings.agent_step_cli_note")
        }),
        done: !cli_missing,
        command: (!installs && !windows_cannot_install).then_some(kind.install_cmd),
        runnable,
        background: installs,
        button: install_button,
    });
    // Login can only be checked when the CLI exists (readiness also omits Login if there is no CLI).
    let blocked = cli_missing
        || missing
            .iter()
            .any(|item| matches!(item, Missing::Command(_)));
    steps.push(SetupStep {
        kind: StepKind::Login,
        title: i18n::t!("settings.agent_step_login"),
        note: Some(if logs_in {
            i18n::t!("settings.agent_step_login_background")
        } else {
            i18n::t!("settings.agent_step_login_note")
        }),
        done: !blocked && !lacks(&Missing::Login),
        command: (!logs_in).then_some(kind.login_cmd),
        runnable,
        background: logs_in,
        button: i18n::t!("settings.agent_step_login_button"),
    });
    steps
}

/// One missing prerequisite.
fn missing_text(missing: &Missing) -> String {
    match missing {
        Missing::Node => i18n::t!("settings.agent_missing_node"),
        Missing::Uv => i18n::t!("settings.agent_missing_uv"),
        Missing::Cli(name) => i18n::t!("settings.agent_missing_cli", "name" => name),
        Missing::Command(command) => {
            i18n::t!("settings.agent_missing_command", "command" => command)
        }
        Missing::Login => i18n::t!("settings.agent_missing_login"),
    }
}

/// The version row (`None` if there is nothing to show).
pub(crate) fn version_text(version: &VersionInfo) -> Option<String> {
    version_text_with(version, &i18n::translate)
}

/// The body of [`version_text`] (accepts a translation function; tests pin the exact wording).
fn version_text_with(version: &VersionInfo, translate: &dyn Fn(&str) -> String) -> Option<String> {
    let fill = |key: &str, pairs: &[(&str, &str)]| {
        pairs.iter().fold(translate(key), |text, (name, value)| {
            text.replace(&format!("%{{{name}}}"), value)
        })
    };
    Some(match version {
        VersionInfo::None => return None,
        VersionInfo::OwnCommand { command } => {
            fill("settings.agent_version_own", &[("command", command)])
        }
        VersionInfo::Registry { version } => {
            fill("settings.agent_version_registry", &[("version", version)])
        }
        VersionInfo::Path {
            command,
            current,
            registry,
        } => match (current, registry) {
            (Some(current), Some(registry)) if current == registry => fill(
                "settings.agent_version_path_same",
                &[("version", current), ("command", command)],
            ),
            (Some(current), Some(registry)) => fill(
                "settings.agent_version_path_behind",
                &[
                    ("current", current),
                    ("registry", registry),
                    ("command", command),
                ],
            ),
            (Some(current), None) => fill(
                "settings.agent_version_path_current",
                &[("version", current), ("command", command)],
            ),
            (None, Some(registry)) => fill(
                "settings.agent_version_path_registry",
                &[("registry", registry), ("command", command)],
            ),
            (None, None) => fill("settings.agent_version_path", &[("command", command)]),
        },
        VersionInfo::Managed {
            kind,
            current,
            target,
            fetchable,
            verified,
        } => {
            let binary = *kind == DistributionKind::Binary;
            match (current, fetchable) {
                (Some(current), _) if current == target => match (binary, verified) {
                    (false, _) => fill("settings.agent_version_same", &[("version", target)]),
                    (true, true) => {
                        fill("settings.agent_version_binary_same", &[("version", target)])
                    }
                    (true, false) => fill(
                        "settings.agent_version_binary_same_unverified",
                        &[("version", target)],
                    ),
                },
                (Some(current), true) => {
                    let key = match (binary, verified) {
                        (false, _) => "settings.agent_version_update",
                        (true, true) => "settings.agent_version_binary_update",
                        (true, false) => "settings.agent_version_binary_update_unverified",
                    };
                    fill(key, &[("current", current), ("target", target)])
                }
                (None, true) => {
                    let key = match (binary, verified) {
                        (false, _) => "settings.agent_version_fetch",
                        (true, true) => "settings.agent_version_binary_fetch",
                        (true, false) => "settings.agent_version_binary_fetch_unverified",
                    };
                    fill(key, &[("version", target)])
                }
                // If there is no tool to fetch with, do not promise "on next start".
                (Some(current), false) => fill(
                    "settings.agent_version_behind",
                    &[("current", current), ("target", target)],
                ),
                (None, false) => fill("settings.agent_version_registry", &[("version", target)]),
            }
        }
    })
}

/// The kind label (to the right of the name, fg2).
fn kind_text(
    agent: &acp_client::Agent,
    registry: Option<&acp_client::registry::Registry>,
) -> String {
    match agent {
        acp_client::Agent::Builtin(_) => i18n::t!("settings.agent_kind_builtin"),
        acp_client::Agent::Custom(custom) => match &custom.launch {
            acp_client::CustomLaunch::Command { .. } => i18n::t!("settings.agent_kind_command"),
            acp_client::CustomLaunch::Registry { .. } => {
                let kind = registry
                    .and_then(|registry| registry.agent(&custom.id))
                    .and_then(|entry| {
                        entry
                            .launch()
                            .map(|launch| launch.kind())
                            .or_else(|| entry.kinds().first().copied())
                    });
                match kind {
                    Some(kind) => {
                        i18n::t!("settings.agent_kind_registry_with", "kind" => kind.as_str())
                    }
                    None => i18n::t!("settings.agent_kind_registry"),
                }
            }
        },
    }
}

/// The ★ in the list (the default agent and whether it was selected automatically).
pub(crate) struct DefaultMark {
    agent: Option<acp_client::Agent>,
    automatic: bool,
}

/// The default part of the "Role" section in an expanded row: the ★ chip (if default) and whether "Make default" may be shown.
#[derive(Clone, Copy)]
pub(crate) struct DefaultRole<'a> {
    badge: Option<&'a str>,
    can_pin: bool,
}

mod list;

mod setup;

mod details;

pub(crate) mod accounts;

mod permissions;

#[cfg(test)]
mod tests;
