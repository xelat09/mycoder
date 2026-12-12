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
enum Assessment {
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

/// Built-ins shown from the start (never collapsed even if not ready). Only the preset
/// ([`crate::PRESET_AGENT_ID`]); Claude Code and Codex hide behind "Show other AI agents".
/// AI helper features (commit messages, inline editing, today's plan) also work with
/// Claude Code / Codex (README).
const FEATURED_AGENTS: [&str; 1] = ["opencode"];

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
fn is_featured(agent: &acp_client::Agent) -> bool {
    agent.custom().is_some() || FEATURED_AGENTS.contains(&agent.id())
}

/// Whether the agent is the preset ([`crate::PRESET_AGENT_ID`]); it leads its group in the list.
fn is_preset(agent: &acp_client::Agent) -> bool {
    agent
        .builtin()
        .is_some_and(|kind| kind.id == crate::PRESET_AGENT_ID)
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
    let unix_only = kind.install_cmd.contains("| bash");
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

impl SettingsView {
    // ── list ─────────────────────────────────────────────────────────────────────

    /// The assessment for this machine (`None` while checking login or if not yet read).
    fn local_readiness(
        &self,
        agent: &acp_client::Agent,
        overrides: &BTreeMap<String, acp_client::AgentOverride>,
    ) -> Option<AgentReadiness> {
        if self.checking_agents {
            return None;
        }
        let facts = self.local_facts.as_ref()?;
        let login = agent.builtin().and_then(|kind| {
            let index = acp_client::AGENTS
                .iter()
                .position(|known| known.id == kind.id)?;
            self.auth_states.get(index).copied()
        });
        Some(acp_client::readiness::assess(
            agent,
            facts,
            login,
            overrides.get(agent.id()),
            self.registry.as_deref(),
        ))
    }

    /// The assessment on this machine (treated as disabled if `enabled` is false).
    fn assessment(&self, enabled: bool, local: Option<&AgentReadiness>) -> Assessment {
        if !enabled {
            return Assessment::Disabled;
        }
        local
            .cloned()
            .map_or(Assessment::Checking, Assessment::Known)
    }

    /// The agent list. Split into **two groups: "usable" and "ready to set up"** (2026-10-19, #69).
    ///
    /// Previously all seven were shown with equal weight on one card, every switch was on, and missing prerequisites were written in internal
    /// jargon like "Required actions: …" — newcomers could not tell which ones worked or what to click first.
    /// Now only usable agents get a switch and a default marker; agents being prepared show numbered steps (✓ for completed ones; a button on just the
    /// next one). Preparing agents other than OpenCode are collapsed under "Other AI agents".
    ///
    /// `page` = the Settings page (role, launch method, host switching) / `false` = first-run guide (this machine only;
    /// preparing rows can be expanded to see steps, but detailed settings are hidden, UI-SPEC §12).
    pub(crate) fn agents_list(
        &self,
        settings: &Settings,
        page: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let theme = self.theme.clone();
        let catalog = agent_catalog(cx);
        let overrides = builtin_overrides(settings);
        // ★ marks "the agent a new thread will actually use", whether chosen by the user or automatically selected.
        let default = DefaultMark {
            agent: crate::resolve_default_agent(
                settings,
                &catalog,
                &acp_client::authenticated_agent_labels(),
            ),
            automatic: crate::default_agent_is_automatic(settings, &catalog),
        };
        let environment = StepEnvironment::detect();
        let mut usable: Vec<(usize, acp_client::Agent, Option<AgentReadiness>)> = Vec::new();
        let mut setup: Vec<(usize, acp_client::Agent, Option<AgentReadiness>)> = Vec::new();
        for (index, agent) in catalog.agents().into_iter().enumerate() {
            let local = self.local_readiness(&agent, &overrides);
            // Groups are based on whether it runs on this host, regardless of enablement (even a disabled agent
            // appears in the "usable" group with its switch off, if it runs).
            let known = match self.assessment(true, local.as_ref()) {
                Assessment::Known(found) => Some(found),
                _ => None,
            };
            match &known {
                Some(found) if is_usable(&found.readiness) => usable.push((index, agent, known)),
                _ => setup.push((index, agent, known)),
            }
        }
        // The preset (OpenCode) leads its group; the rest keep catalog order.
        usable.sort_by_key(|(_, agent, _)| !is_preset(agent));
        setup.sort_by_key(|(_, agent, _)| !is_preset(agent));
        let checking = usable.is_empty() && setup.iter().any(|(_, _, known)| known.is_none());
        let hidden = setup
            .iter()
            .filter(|(_, agent, _)| !is_featured(agent))
            .count();
        let show_all = self.show_more_agents || hidden == 0;
        let card = |rows: Vec<gpui::AnyElement>| {
            let mut list = div()
                .flex()
                .flex_col()
                .rounded(px(9.))
                .bg(theme.bg2)
                .border_1()
                .border_color(theme.border);
            for (position, row) in rows.into_iter().enumerate() {
                list = list.child(
                    div()
                        .when(position > 0, |row| {
                            row.border_t_1().border_color(theme.border)
                        })
                        .child(row),
                );
            }
            list
        };
        let heading = |text: String| {
            div()
                .text_size(px(12.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme.fg1)
                .child(SharedString::from(text))
        };
        let usable_rows: Vec<gpui::AnyElement> = usable
            .iter()
            .map(|(index, agent, known)| {
                self.agent_row(
                    *index,
                    agent,
                    settings,
                    &default,
                    &overrides,
                    page,
                    AgentGroup::Usable,
                    known.as_ref(),
                    &environment,
                    cx,
                )
                .into_any_element()
            })
            .collect();
        let setup_rows: Vec<gpui::AnyElement> = setup
            .iter()
            .filter(|(_, agent, _)| show_all || is_featured(agent))
            .map(|(index, agent, known)| {
                self.agent_row(
                    *index,
                    agent,
                    settings,
                    &default,
                    &overrides,
                    page,
                    AgentGroup::Setup,
                    known.as_ref(),
                    &environment,
                    cx,
                )
                .into_any_element()
            })
            .collect();
        let empty_text = if checking {
            i18n::t!("settings.agent_status_checking")
        } else {
            i18n::t!("settings.agents_usable_empty")
        };
        // Everything in "Set up" can be hidden behind "Show other AI agents"; render no heading or
        // empty card in that case.
        let show_setup = !setup_rows.is_empty();
        div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(heading(i18n::t!("settings.agents_usable_heading")))
            .child(if usable_rows.is_empty() {
                div()
                    .px(px(12.))
                    .py(px(12.))
                    .rounded(px(9.))
                    .border_1()
                    .border_color(theme.border)
                    .text_size(px(11.5))
                    .text_color(theme.fg1)
                    .child(SharedString::from(empty_text))
            } else {
                card(usable_rows)
            })
            .when(show_setup, |list| {
                list.child(
                    div()
                        .pt(px(10.))
                        .flex()
                        .flex_col()
                        .gap(px(2.))
                        .child(heading(i18n::t!("settings.agents_setup_heading")))
                        .child(
                            div()
                                .text_size(px(10.5))
                                .text_color(theme.fg2)
                                .child(SharedString::from(i18n::t!("settings.agents_setup_sub"))),
                        ),
                )
                .child(card(setup_rows))
            })
            .when(hidden > 0, |list| {
                let text = if self.show_more_agents {
                    i18n::t!("settings.agents_show_less")
                } else {
                    i18n::t!("settings.agents_show_more", "n" => hidden)
                };
                list.child(
                    div().flex().child(
                        self.detail_link(("agents-show-more", 0), text)
                            .text_size(px(11.))
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|view, _, _window, cx| {
                                    view.show_more_agents = !view.show_more_agents;
                                    cx.notify();
                                }),
                            ),
                    ),
                )
            })
    }

    /// One row (header + expanded content if open). `known` is the assessment on this host (`None` if not yet read).
    #[allow(clippy::too_many_arguments)]
    fn agent_row(
        &self,
        index: usize,
        agent: &acp_client::Agent,
        settings: &Settings,
        default: &DefaultMark,
        overrides: &BTreeMap<String, acp_client::AgentOverride>,
        page: bool,
        group: AgentGroup,
        known: Option<&AgentReadiness>,
        environment: &StepEnvironment,
        cx: &mut Context<Self>,
    ) -> Div {
        let theme = self.theme.clone();
        let id = SharedString::from(agent.id().to_string());
        let enabled = settings.agent_enabled(agent.id());
        let usable_group = group == AgentGroup::Usable;
        // Do not mark a preparing agent as default (even if the automatic default points to it, it is unusable).
        let is_default = usable_group && default.agent.as_ref() == Some(agent);
        let default_text = if default.automatic {
            i18n::t!("settings.is_default_auto")
        } else {
            i18n::t!("settings.is_default")
        };
        let is_captain = settings.captain_agent.as_deref() == Some(agent.label());
        let local = self.local_readiness(agent, overrides);
        let assessment = self.assessment(enabled, local.as_ref());
        // Preparing rows can be expanded even in the first-run guide (to see steps). Usable rows expand only on the Settings page.
        // Also allow expanding a usable row that is logging in in the background during the first-run guide (to show the code input field).
        let has_job = agent
            .builtin()
            .is_some_and(|kind| self.agent_job(kind.id).is_some());
        let openable = page || !usable_group || has_job;
        let expanded = openable && self.expanded_agent.as_ref() == Some(&id);
        let steps = match (group, known) {
            (AgentGroup::Setup, Some(found)) => setup_steps(agent, found, environment),
            _ => Vec::new(),
        };
        let next_step = steps.iter().position(|step| !step.done);
        let badge = |text: String, accent: bool| {
            div()
                .flex_none()
                .px(px(6.))
                .rounded(px(4.))
                .text_size(px(10.5))
                .when(accent, |badge| {
                    badge.bg(self.accent.alpha(0.16)).text_color(self.accent)
                })
                .when(!accent, |badge| badge.bg(theme.bg3).text_color(theme.fg1))
                .child(SharedString::from(text))
        };
        let (icon, monogram, brand) = agent.brand();
        // Second line: status for usable rows; for preparing rows, background progress or "usable in N steps".
        let job_status = agent.builtin().and_then(|kind| self.agent_job_status(kind));
        let status = match (group, next_step) {
            (_, _) if job_status.is_some() => div()
                .text_size(px(11.))
                .text_color(theme.fg0)
                .children(job_status.map(SharedString::from))
                .into_any_element(),
            (AgentGroup::Setup, Some(next)) => div()
                .text_size(px(11.))
                .text_color(theme.fg1)
                .child(SharedString::from(i18n::t!(
                    "settings.agent_setup_remaining",
                    "n" => steps.len() - next
                )))
                .into_any_element(),
            _ => self.status_line(&assessment),
        };
        // Third line (preparing built-ins only): which AI it is and which account it uses.
        let about = (!usable_group)
            .then(|| agent.builtin().map(agent_about))
            .flatten();
        let text = div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .gap(px(1.))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(7.))
                    .child(
                        div()
                            .text_size(px(13.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.fg0)
                            .child(SharedString::from(agent.label().to_string())),
                    )
                    // Built-ins do not show a kind ("Standard" is meaningless to users). Only show it for added agents.
                    .when(agent.custom().is_some(), |line| {
                        line.child(div().text_size(px(10.5)).text_color(theme.fg2).child(
                            SharedString::from(kind_text(agent, self.registry.as_deref())),
                        ))
                    })
                    .when(is_default, |line| {
                        line.child(badge(default_text.clone(), true))
                    })
                    .when(is_captain && page && usable_group, |line| {
                        line.child(badge(i18n::t!("settings.is_captain"), false))
                    }),
            )
            .child(status)
            // Truncate the description to one line (do not wrap into many lines in the narrow Settings page).
            .when_some(about, |text, about| {
                text.child(
                    div()
                        .min_w_0()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .text_size(px(10.5))
                        .text_color(theme.fg2)
                        .child(SharedString::from(about)),
                )
            });
        let action = match (group, next_step) {
            (AgentGroup::Usable, _) => self.header_action(index, agent, &assessment, cx),
            (AgentGroup::Setup, Some(next)) if !expanded => {
                self.step_button(("agent-next-step", index), agent, &steps[next], cx)
            }
            _ => None,
        };
        let agent_id = id.clone();
        // Switches only on usable rows (preparing agents cannot be used, so on/off would be meaningless).
        let switch = usable_group.then(|| {
            self.switch(("agent-enabled", index), enabled)
                .flex_none()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |view, _, _window, cx| {
                        cx.stop_propagation();
                        view.toggle_agent_enabled(&agent_id, cx);
                    }),
                )
        });
        let toggle_id = id.clone();
        let header = div()
            .id(("agent-row", index))
            .flex()
            .items_center()
            .gap(px(10.))
            .px(px(12.))
            .py(px(10.))
            .when(openable, |header| {
                header.cursor_pointer().on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |view, _, _window, cx| {
                        view.toggle_agent_details(&toggle_id, cx)
                    }),
                )
            })
            .child(
                div()
                    .flex_none()
                    .when(!enabled || !usable_group, |logo| logo.opacity(0.55))
                    .child(agent_logo(icon, monogram, brand)),
            )
            .child(text)
            .children(action)
            .when(openable, |header| {
                header.child(
                    div()
                        .flex_none()
                        .w(px(14.))
                        .flex()
                        .justify_center()
                        .text_size(px(13.))
                        .text_color(theme.fg2)
                        .child(if expanded { "⌄" } else { "›" }),
                )
            })
            .children(switch);
        let mut row = div().flex().flex_col().child(header);
        if !expanded {
            return row;
        }
        let default_role = DefaultRole {
            badge: is_default.then_some(default_text.as_str()),
            // An automatically selected default can also be pinned with "Make default" (so adding others will not change it).
            can_pin: !is_default || default.automatic,
        };
        if usable_group {
            // Even for a usable row, if login is in progress in the background, show that first (from unverified login to "Log in").
            if let Some(job) = agent
                .builtin()
                .and_then(|kind| self.agent_job_view(index, kind, cx))
            {
                row = row.child(
                    div()
                        .pl(px(DETAILS_INSET))
                        .pr(px(12.))
                        .pb(px(10.))
                        .child(job),
                );
            }
            // In the first-run guide, do not show details of usable rows (role, launch method, …), UI-SPEC §12.
            if !page {
                return row;
            }
            return row.child(self.agent_details(
                index,
                agent,
                settings,
                enabled,
                default_role,
                is_captain,
                local.as_ref(),
                known,
                cx,
            ));
        }
        // Expanded content of a preparing row: steps → (Settings page only) detailed settings.
        row = row.child(self.setup_steps_view(index, agent, &steps, known, cx));
        if page {
            let open = self.agent_advanced_open;
            row = row.child(
                div().pl(px(DETAILS_INSET)).pb(px(10.)).flex().child(
                    self.detail_link(
                        ("agent-advanced", index),
                        if open {
                            i18n::t!("settings.agent_advanced_hide")
                        } else {
                            i18n::t!("settings.agent_advanced_show")
                        },
                    )
                    .text_size(px(11.))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|view, _, _window, cx| {
                            cx.stop_propagation();
                            view.agent_advanced_open = !view.agent_advanced_open;
                            cx.notify();
                        }),
                    ),
                ),
            );
            if open {
                row = row.child(self.agent_details(
                    index,
                    agent,
                    settings,
                    enabled,
                    default_role,
                    is_captain,
                    local.as_ref(),
                    known,
                    cx,
                ));
            }
        }
        row
    }

    /// Expand / collapse a row (only one open at a time, remembered in the view). Opening another row collapses detailed settings.
    pub(crate) fn toggle_agent_details(&mut self, agent_id: &SharedString, cx: &mut Context<Self>) {
        self.expanded_agent = if self.expanded_agent.as_ref() == Some(agent_id) {
            None
        } else {
            Some(agent_id.clone())
        };
        self.agent_advanced_open = false;
        cx.notify();
    }

    /// Setup steps (inside an expanded preparing row). Completed steps show ✓; the next one shows a numbered circle + description + command +
    /// button; later ones show only a faint number (steps must be done in order, so no button for them).
    fn setup_steps_view(
        &self,
        index: usize,
        agent: &acp_client::Agent,
        steps: &[SetupStep],
        known: Option<&AgentReadiness>,
        cx: &mut Context<Self>,
    ) -> Div {
        let theme = self.theme.clone();
        let mut view = div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .pl(px(DETAILS_INSET))
            .pr(px(12.))
            .pb(px(10.));
        match known.map(|found| &found.readiness) {
            Some(Readiness::Unavailable(error)) => {
                return view.child(
                    div()
                        .text_size(px(11.))
                        .text_color(theme.fg1)
                        .child(SharedString::from(add_agent::launch_problem_text(error))),
                );
            }
            None => {
                return view.child(div().text_size(px(11.)).text_color(theme.fg2).child(
                    SharedString::from(i18n::t!("settings.agent_status_checking")),
                ));
            }
            Some(_) => {}
        }
        let next = steps.iter().position(|step| !step.done);
        for (position, step) in steps.iter().enumerate() {
            let is_next = Some(position) == next;
            let number = SharedString::from((position + 1).to_string());
            let marker = div()
                .flex_none()
                .size(px(18.))
                .mt(px(1.))
                .rounded_full()
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(10.))
                .map(|marker| {
                    if step.done {
                        marker.bg(theme.bg3).text_color(theme.fg1).child("✓")
                    } else if is_next {
                        marker
                            .border_1()
                            .border_color(theme.fg1)
                            .text_color(theme.fg0)
                            .child(number)
                    } else {
                        marker
                            .border_1()
                            .border_color(theme.border)
                            .text_color(theme.fg2)
                            .child(number)
                    }
                });
            let mut body = div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(3.))
                .child(
                    div()
                        .text_size(px(12.))
                        .text_color(if is_next { theme.fg0 } else { theme.fg2 })
                        .when(is_next, |title| title.font_weight(FontWeight::SEMIBOLD))
                        .child(SharedString::from(step.title.clone())),
                );
            // While background work is in progress, the activity area says the same thing, so omit the step description.
            let job_running = agent
                .builtin()
                .is_some_and(|kind| self.agent_job(kind.id).is_some());
            if is_next && !job_running {
                if let Some(note) = &step.note {
                    body = body.child(
                        div()
                            .text_size(px(10.5))
                            .text_color(theme.fg2)
                            .child(SharedString::from(note.clone())),
                    );
                }
                if let Some(command) = step.command {
                    body = body.child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .child(
                                div()
                                    .min_w_0()
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .text_ellipsis()
                                    .px(px(6.))
                                    .py(px(1.))
                                    .rounded(px(4.))
                                    .bg(theme.bg1)
                                    .border_1()
                                    .border_color(theme.border)
                                    .font_family(ui::code_font(cx))
                                    .text_size(px(10.5))
                                    .text_color(theme.fg1)
                                    .child(SharedString::new_static(command)),
                            )
                            .child(
                                self.detail_link(
                                    ("agent-step-copy", index * 10 + position),
                                    i18n::t!("settings.agent_detail_copy"),
                                )
                                .text_size(px(10.5))
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(move |view, _, _window, cx| {
                                        cx.stop_propagation();
                                        view.copy_agent_command(command, cx)
                                    }),
                                ),
                            ),
                    );
                }
            }
            let button = if is_next {
                self.step_button(("agent-step", index * 10 + position), agent, step, cx)
            } else {
                None
            };
            view = view.child(
                div()
                    .flex()
                    .items_start()
                    .gap(px(10.))
                    .child(marker)
                    .child(body)
                    .children(button),
            );
        }
        // Background install / login progress (progress, code input field, failure reason).
        if let Some(job) = agent
            .builtin()
            .and_then(|kind| self.agent_job_view(index, kind, cx))
        {
            view = view.child(job);
        }
        view
    }

    /// The step button (only when there is a command that can be run on this machine). Clicking runs the command in a terminal and,
    /// for built-ins, watches for changes and re-reads the list (completed steps gain a ✓).
    fn step_button(
        &self,
        id: (&'static str, usize),
        agent: &acp_client::Agent,
        step: &SetupStep,
        cx: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
        // What the click does: install in the background / log in in the background / run the command in a terminal.
        #[derive(Clone, Copy)]
        enum Press {
            Install(&'static acp_client::AgentKind),
            Login(&'static acp_client::AgentKind),
            Run(&'static str),
        }
        let press = match (step.background, agent.builtin(), step.kind) {
            (true, Some(kind), StepKind::Login) => Press::Login(kind),
            (true, Some(kind), _) => Press::Install(kind),
            _ => Press::Run(step.command.filter(|_| step.runnable)?),
        };
        // Disable while background work is running or a failure is shown (the activity area has "Retry").
        if let Some(kind) = agent.builtin() {
            if self.agent_job(kind.id).is_some() {
                return None;
            }
        }
        let theme = self.theme.clone();
        let agent_index = agent.builtin().and_then(|kind| {
            acp_client::AGENTS
                .iter()
                .position(|known| known.id == kind.id)
        });
        Some(
            div()
                .id(id)
                .flex_none()
                .h(px(24.))
                .px(px(10.))
                .flex()
                .items_center()
                .rounded(px(5.))
                .bg(theme.bg3)
                .border_1()
                .border_color(theme.border)
                .text_size(px(11.5))
                .text_color(theme.fg0)
                .whitespace_nowrap()
                .cursor_pointer()
                .hover(|style| style.border_color(theme.fg2))
                .child(SharedString::from(step.button.clone()))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |view, _, _window, cx| {
                        cx.stop_propagation();
                        match press {
                            Press::Install(kind) => view.start_agent_setup(kind, cx),
                            Press::Login(kind) => view.start_agent_login(kind, cx),
                            Press::Run(command) => match agent_index {
                                Some(agent_index) => {
                                    view.run_agent_command(agent_index, command, cx)
                                }
                                None => cx.emit(SettingsViewEvent::RunCommand {
                                    command: command.to_string(),
                                    title: command_tab_title(None, command),
                                }),
                            },
                        }
                    }),
                )
                .into_any_element(),
        )
    }

    /// The status text (no hue; distinguish by text weight instead).
    fn status_line(&self, assessment: &Assessment) -> gpui::AnyElement {
        let theme = self.theme.clone();
        let line = |color: Hsla, text: String| {
            div()
                .text_size(px(11.))
                .text_color(color)
                .child(SharedString::from(text))
                .into_any_element()
        };
        let found = match assessment {
            Assessment::Disabled => {
                return line(theme.fg2, i18n::t!("settings.agent_status_disabled"))
            }
            Assessment::Checking => {
                return line(theme.fg2, i18n::t!("settings.agent_status_checking"))
            }
            Assessment::Known(found) => found,
        };
        match &found.readiness {
            Readiness::Ready => line(theme.fg1, i18n::t!("settings.agent_status_ready")),
            Readiness::Unverified => line(theme.fg0, i18n::t!("settings.agent_status_unverified")),
            Readiness::Missing(items) => div()
                .flex()
                .flex_wrap()
                .gap(px(4.))
                .text_size(px(11.))
                .child(
                    div()
                        .text_color(theme.fg1)
                        .child(SharedString::from(i18n::t!(
                            "settings.agent_status_missing"
                        ))),
                )
                .child(
                    div().text_color(theme.fg0).child(SharedString::from(
                        items
                            .iter()
                            .map(missing_text)
                            .collect::<Vec<_>>()
                            .join(&i18n::t!("settings.agent_missing_separator")),
                    )),
                )
                .into_any_element(),
            Readiness::Unavailable(error) => line(theme.fg0, add_agent::launch_problem_text(error)),
        }
    }

    /// Buttons at the right of the row header (enabled built-ins on this machine only): install / log in / open CLI.
    fn header_action(
        &self,
        index: usize,
        agent: &acp_client::Agent,
        assessment: &Assessment,
        cx: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
        let kind = agent.builtin()?;
        let Assessment::Known(found) = assessment else {
            return None;
        };
        let (text, command) = match &found.readiness {
            Readiness::Missing(items)
                if items.iter().any(|item| matches!(item, Missing::Cli(_)))
                    && !items
                        .iter()
                        .any(|item| matches!(item, Missing::Node | Missing::Uv)) =>
            {
                (i18n::t!("settings.agent_action_install"), kind.install_cmd)
            }
            Readiness::Missing(items) if items.as_slice() == [Missing::Login] => {
                (i18n::t!("settings.agent_action_login"), kind.login_cmd)
            }
            Readiness::Unverified => (i18n::t!("settings.agent_action_open_cli"), kind.login_cmd),
            // If Node.js / uv is missing, the preparing group's steps (setup_steps) will install it first.
            _ => return None,
        };
        // Do not show while background work is running (the activity area has "Stop" and "Retry").
        if self.agent_job(kind.id).is_some() {
            return None;
        }
        // Login (unverified or not logged in) proceeds without opening a terminal when the CLI supports background login.
        let login = command == kind.login_cmd && agent_setup::logs_in_in_background(kind);
        let text = if login {
            i18n::t!("settings.agent_action_login")
        } else {
            text
        };
        let theme = self.theme.clone();
        let agent_index = acp_client::AGENTS
            .iter()
            .position(|known| known.id == kind.id)?;
        let kind: &'static acp_client::AgentKind = &acp_client::AGENTS[agent_index];
        Some(
            div()
                .id(("agent-action", index))
                .flex_none()
                .h(px(22.))
                .px(px(8.))
                .flex()
                .items_center()
                .rounded(px(5.))
                .border_1()
                .border_color(theme.border)
                .text_size(px(11.))
                .text_color(theme.fg1)
                .whitespace_nowrap()
                .cursor_pointer()
                .hover(|style| style.bg(theme.bg3).text_color(theme.fg0))
                .child(SharedString::from(text))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |view, _, _window, cx| {
                        cx.stop_propagation();
                        if login {
                            view.start_agent_login(kind, cx);
                        } else {
                            view.run_agent_command(agent_index, command, cx);
                        }
                    }),
                )
                .into_any_element(),
        )
    }

    /// Run an install / login command in a terminal. Its completion cannot be detected (the terminal drops to a shell),
    /// so watch for changes from the moment of the click to eliminate update lag.
    ///
    /// Put the clicked agent into the **enabled** set. Agents are off by default, so do not make someone who completed setup
    /// hunt for the switch at the end (clicking means they intend to use it).
    pub(crate) fn run_agent_command(
        &mut self,
        agent_index: usize,
        command: &'static str,
        cx: &mut Context<Self>,
    ) {
        self.enable_agent(agent_index, cx);
        self.watch_agent_progress(agent_index, cx);
        cx.emit(SettingsViewEvent::RunCommand {
            command: command.to_string(),
            title: command_tab_title(acp_client::AGENTS.get(agent_index), command),
        });
    }

    /// Copy the command to the clipboard (for pasting into an SSH session, etc.).
    fn copy_agent_command(&mut self, command: &str, cx: &mut Context<Self>) {
        cx.write_to_clipboard(ClipboardItem::new_string(command.to_string()));
        cx.emit(SettingsViewEvent::Notice(SharedString::from(i18n::t!(
            "settings.agent_copied",
            "command" => command
        ))));
    }

    // ── expanded content ─────────────────────────────────────────────────────────

    /// Expanded content of a row (aligned with the name's left edge as a continuation, with no box).
    #[allow(clippy::too_many_arguments)]
    fn agent_details(
        &self,
        index: usize,
        agent: &acp_client::Agent,
        settings: &Settings,
        enabled: bool,
        default_role: DefaultRole<'_>,
        is_captain: bool,
        local: Option<&AgentReadiness>,
        known: Option<&AgentReadiness>,
        cx: &mut Context<Self>,
    ) -> Div {
        let id = SharedString::from(agent.id().to_string());
        let label = SharedString::from(agent.label().to_string());
        // Move the version out of the row header and show it only when expanded (newcomers do not need it).
        let version = known.and_then(|found| version_text(&found.version));
        let mut details = div()
            .flex()
            .flex_col()
            .gap(px(7.))
            .pl(px(DETAILS_INSET))
            .pr(px(12.))
            .pb(px(12.));
        // Only agents usable on this machine can be made default or Captain (same as the existing "Make default").
        let usable = local.is_some_and(|found| found.readiness == Readiness::Ready);
        if enabled {
            details = details.child(
                self.detail_line(
                    i18n::t!("settings.agent_detail_role"),
                    self.role_controls(
                        index,
                        label.clone(),
                        default_role,
                        is_captain,
                        usable,
                        settings,
                        cx,
                    )
                    .into_any_element(),
                ),
            );
        }
        let custom = agent.custom();
        details = details.child(
            self.detail_line(
                i18n::t!("settings.agent_detail_launch"),
                self.launch_controls(
                    index,
                    id.clone(),
                    label.clone(),
                    custom.is_some(),
                    settings,
                    cx,
                )
                .into_any_element(),
            ),
        );
        if let Some(version) = version {
            details = details.child(self.detail_line(
                i18n::t!("settings.agent_detail_version"),
                div().child(SharedString::from(version)).into_any_element(),
            ));
        }
        if let Some(text) = custom.and_then(|custom| self.distribution_text(custom)) {
            details = details.child(self.detail_line(
                i18n::t!("settings.agent_detail_distribution"),
                div().child(SharedString::from(text)).into_any_element(),
            ));
        }
        if let Some(kind) = agent.builtin() {
            let cli_present = self
                .local_facts
                .as_ref()
                .is_some_and(|facts| facts.has_command(kind.cli_command()));
            if let Some(var) =
                settings_core::account_env_var(kind.id).filter(|_| enabled && cli_present)
            {
                if let Some(agent_index) = acp_client::AGENTS
                    .iter()
                    .position(|known| known.id == kind.id)
                {
                    details = details.child(
                        self.detail_line(
                            i18n::t!("settings.agent_detail_account"),
                            self.account_controls(agent_index, kind.id, var, settings, cx)
                                .into_any_element(),
                        ),
                    );
                }
            }
            let agent_index = acp_client::AGENTS
                .iter()
                .position(|known| known.id == kind.id)
                .unwrap_or(index);
            details = details
                .child(
                    self.detail_line(
                        i18n::t!("settings.agent_detail_login"),
                        self.command_controls(
                            ("agent-login", index),
                            kind.login_cmd,
                            Some((i18n::t!("settings.agent_detail_run_login"), agent_index)),
                            cx,
                        )
                        .into_any_element(),
                    ),
                )
                .child(
                    self.detail_line(
                        i18n::t!("settings.agent_detail_install"),
                        self.command_controls(
                            ("agent-install", index),
                            kind.install_cmd,
                            Some((i18n::t!("settings.agent_detail_run_install"), agent_index)),
                            cx,
                        )
                        .into_any_element(),
                    ),
                );
        }
        details
    }

    /// One line in the expanded content (label 70 + value).
    fn detail_line(&self, label: String, content: gpui::AnyElement) -> Div {
        let theme = self.theme.clone();
        div()
            .flex()
            .items_start()
            .gap(px(10.))
            .child(
                div()
                    .flex_none()
                    .w(px(70.))
                    .pt(px(2.))
                    .text_size(px(10.5))
                    .text_color(theme.fg2)
                    .child(SharedString::from(label)),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_size(px(11.))
                    .text_color(theme.fg1)
                    .child(content),
            )
    }

    /// Text link (fg2, hover fg0).
    pub(crate) fn detail_link(&self, id: (&'static str, usize), text: String) -> Stateful<Div> {
        let theme = self.theme.clone();
        div()
            .id(id)
            .flex_none()
            .whitespace_nowrap()
            .text_color(theme.fg2)
            .cursor_pointer()
            .hover(|style| style.text_color(theme.fg0))
            .child(SharedString::from(text))
    }

    /// Framed button (selected = bg3 + fg0; no identity color).
    fn detail_button(
        &self,
        id: (&'static str, usize),
        text: String,
        chosen: bool,
    ) -> Stateful<Div> {
        let theme = self.theme.clone();
        div()
            .id(id)
            .flex_none()
            .h(px(20.))
            .px(px(8.))
            .flex()
            .items_center()
            .rounded(px(5.))
            .whitespace_nowrap()
            .when(chosen, |button| button.bg(theme.bg3).text_color(theme.fg0))
            .when(!chosen, |button| {
                button
                    .border_1()
                    .border_color(theme.border)
                    .text_color(theme.fg1)
                    .cursor_pointer()
                    .hover(|style| style.bg(theme.bg3).text_color(theme.fg0))
            })
            .child(SharedString::from(text))
    }

    /// Role: `★ Default` / `Make default` and `⚑ Captain (click to stop)` / `Make Captain`.
    #[allow(clippy::too_many_arguments)]
    fn role_controls(
        &self,
        index: usize,
        label: SharedString,
        default_role: DefaultRole<'_>,
        is_captain: bool,
        usable: bool,
        settings: &Settings,
        cx: &mut Context<Self>,
    ) -> Div {
        let mut controls = div().flex().flex_wrap().items_center().gap(px(6.));
        if let Some(badge) = default_role.badge {
            controls = controls.child(self.detail_button(
                ("agent-default", index),
                badge.to_string(),
                true,
            ));
        }
        if default_role.can_pin && usable {
            let label = label.clone();
            controls = controls.child(
                self.detail_button(
                    ("agent-make-default", index),
                    i18n::t!("settings.make_default"),
                    false,
                )
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |view, _, _window, cx| view.set_default_agent(&label, cx)),
                ),
            );
        }
        if is_captain || usable {
            let current = settings.captain_agent.clone();
            controls = controls.child(
                self.detail_button(
                    ("agent-captain", index),
                    if is_captain {
                        i18n::t!("settings.captain_dismiss")
                    } else {
                        i18n::t!("settings.make_captain")
                    },
                    is_captain,
                )
                .cursor_pointer()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |view, _, _window, cx| {
                        view.toggle_captain(&label, current.as_deref(), cx)
                    }),
                ),
            );
        }
        if default_role.badge.is_none() && !usable {
            controls = controls.child(
                div()
                    .text_color(self.theme.fg2)
                    .child(SharedString::from(i18n::t!("settings.agent_role_unusable"))),
            );
        }
        controls
    }

    /// Distribution (agents added from the registry): `npx / pi-acp@0.0.34` / `uvx / …` / `binary / darwin-aarch64 / sha256 present`.
    fn distribution_text(&self, custom: &acp_client::CustomAgent) -> Option<String> {
        if !matches!(custom.launch, acp_client::CustomLaunch::Registry { .. }) {
            return None;
        }
        let entry = self.registry.as_deref()?.agent(&custom.id)?;
        let platform = acp_client::registry::platform_key();
        Some(match entry.launch_for(platform)? {
            acp_client::registry::Launch::Npx(npx) => {
                i18n::t!("settings.agent_distribution_npx", "package" => npx.package)
            }
            acp_client::registry::Launch::Uvx(uvx) => {
                i18n::t!("settings.agent_distribution_uvx", "package" => uvx.package)
            }
            acp_client::registry::Launch::Binary {
                platform,
                distribution,
            } => {
                if distribution.sha256.is_some() {
                    i18n::t!("settings.agent_distribution_binary", "platform" => platform)
                } else {
                    i18n::t!(
                        "settings.agent_distribution_binary_unverified",
                        "platform" => platform
                    )
                }
            }
        })
    }

    /// Command (monospace, truncated to one line if long) + `Run in terminal…` (this machine only) + `Copy`.
    fn command_controls(
        &self,
        id: (&'static str, usize),
        command: &'static str,
        run: Option<(String, usize)>,
        cx: &mut Context<Self>,
    ) -> Div {
        let theme = self.theme.clone();
        let index = id.1;
        div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(6.))
            .child(
                div()
                    .min_w_0()
                    .max_w_full()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .px(px(6.))
                    .py(px(1.))
                    .rounded(px(4.))
                    .bg(theme.bg1)
                    .border_1()
                    .border_color(theme.border)
                    .font_family(ui::code_font(cx))
                    .text_size(px(11.))
                    .text_color(theme.fg0)
                    .child(SharedString::new_static(command)),
            )
            .when_some(run, |controls, (text, agent_index)| {
                controls.child(
                    self.detail_link((id.0, index * 10 + 1), text)
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |view, _, _window, cx| {
                                view.run_agent_command(agent_index, command, cx)
                            }),
                        ),
                )
            })
            .child(
                self.detail_link(
                    (id.0, index * 10 + 2),
                    i18n::t!("settings.agent_detail_copy"),
                )
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |view, _, _window, cx| view.copy_agent_command(command, cx)),
                ),
            )
    }

    /// Accounts (O14, Claude Code / Codex): default / created accounts / + New account / Log in.
    /// Selecting one writes `agent_servers.<id>.env.<var>` (credentials are not read; only the location is pointed to).
    fn account_controls(
        &self,
        index: usize,
        agent_id: &'static str,
        var: &'static str,
        settings: &Settings,
        cx: &mut Context<Self>,
    ) -> Div {
        let theme = self.theme.clone();
        let current = settings
            .agent_servers
            .get(agent_id)
            .and_then(|server| server.env().get(var))
            .cloned();
        let root = settings_core::accounts_root(agent_id);
        let accounts = self.accounts.get(index).cloned().unwrap_or_default();
        let selected = current.as_deref().and_then(|path| {
            let root = root.as_ref()?;
            let name = Path::new(path)
                .strip_prefix(root)
                .ok()?
                .to_str()?
                .to_string();
            accounts.contains(&name).then_some(name)
        });
        let mut line = div().flex().flex_wrap().items_center().gap(px(4.)).child(
            self.detail_button(
                ("account-default", index),
                i18n::t!("settings.account_default"),
                current.is_none(),
            )
            .cursor_pointer()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |view, _, _window, cx| view.use_account(agent_id, None, cx)),
            ),
        );
        for (position, name) in accounts.iter().enumerate() {
            let chosen = selected.as_deref() == Some(name.as_str());
            let account = name.clone();
            line = line.child(
                self.detail_button(("account", index * 100 + position), name.clone(), chosen)
                    .cursor_pointer()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |view, _, _window, cx| {
                            view.use_account(agent_id, Some(account.clone()), cx)
                        }),
                    ),
            );
        }
        // A hand-written settings.json points outside mycoder's install location: only show that it is selected.
        if current.is_some() && selected.is_none() {
            line = line.child(self.detail_button(
                ("account-elsewhere", index),
                i18n::t!("settings.account_elsewhere"),
                true,
            ));
        }
        line = line.child(
            self.detail_button(
                ("account-add", index),
                i18n::t!("settings.account_add"),
                false,
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |view, _, _window, cx| view.add_account(index, cx)),
            ),
        );
        if let Some(path) = current {
            line = line.child(
                self.detail_link(("account-login", index), i18n::t!("settings.account_login"))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |view, _, _window, cx| {
                            view.login_account(index, Path::new(&path), cx)
                        }),
                    ),
            );
        }
        div().flex().flex_col().gap(px(3.)).child(line).child(
            div()
                .text_size(px(10.))
                .text_color(theme.fg2)
                .child(SharedString::from(i18n::t!("settings.account_hint"))),
        )
    }

    // ── development (isolated offscreen capture) ──────────────────────────────────

    /// Development: jump to a step of the first-run guide (`agents` / `command` / `folder`); `finish` completes it.
    #[cfg(debug_assertions)]
    pub fn debug_onboarding(&mut self, step: &str, cx: &mut Context<Self>) {
        self.onboarding_step = match step {
            "command" => crate::OnboardingStep::Command,
            "folder" => crate::OnboardingStep::Folder,
            "finish" => {
                self.onboarding_step = crate::OnboardingStep::Folder;
                self.advance_onboarding(cx);
                return;
            }
            _ => crate::OnboardingStep::Agents,
        };
        cx.notify();
    }

    /// Development: expand a row on the AI Agents page (collapse if `agent_id` is empty).
    #[cfg(debug_assertions)]
    pub fn debug_expand_agent(&mut self, agent_id: &str, cx: &mut Context<Self>) {
        self.select_page(SettingsPage::Agents, cx);
        self.expanded_agent =
            (!agent_id.is_empty()).then(|| SharedString::from(agent_id.to_string()));
        // Also expand the collapsed "Other AI agents" group so its rows can be opened.
        if !agent_id.is_empty() && !FEATURED_AGENTS.contains(&agent_id) {
            self.show_more_agents = true;
        }
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn version_text(version: &VersionInfo) -> Option<String> {
        version_text_with(version, &|key| i18n::translate(key))
    }

    fn managed(
        kind: DistributionKind,
        current: Option<&str>,
        target: &str,
        fetchable: bool,
        verified: bool,
    ) -> VersionInfo {
        VersionInfo::Managed {
            kind,
            current: current.map(str::to_string),
            target: target.to_string(),
            fetchable,
            verified,
        }
    }

    /// Pin the wording of the version row (current and registry versions, whether it updates on next start, PATH installs do not update,
    /// no promise when a tool is missing, and binaries always state whether a checksum is available).
    #[test]
    fn the_version_line_says_the_current_and_the_registry_version() {
        use DistributionKind::{Binary, Npx, Uvx};
        assert_eq!(
            version_text(&managed(Npx, Some("0.84.0"), "0.84.0", true, false)).as_deref(),
            Some("0.84.0")
        );
        assert_eq!(
            version_text(&managed(Npx, Some("1.13.1"), "2.1.0", true, false)).as_deref(),
            Some("1.13.1 → 2.1.0 (updates on next start)")
        );
        assert_eq!(
            version_text(&managed(Npx, None, "0.0.34", true, false)).as_deref(),
            Some("0.0.34 (downloads on first start)")
        );
        assert_eq!(
            version_text(&managed(Npx, Some("1.13.1"), "2.1.0", false, false)).as_deref(),
            Some("1.13.1 (published version 2.1.0)"),
            "do not say 'on next start' if npx is missing"
        );
        assert_eq!(
            version_text(&managed(Uvx, None, "0.10.1", false, false)).as_deref(),
            Some("Published version 0.10.1")
        );
        assert_eq!(
            version_text(&managed(Binary, Some("0.9.0"), "0.9.0", true, true)).as_deref(),
            Some("0.9.0 (verified)")
        );
        assert_eq!(
            version_text(&managed(Binary, Some("0.9.0"), "0.9.0", true, false)).as_deref(),
            Some("0.9.0 (no verification information)")
        );
        assert_eq!(
            version_text(&managed(Binary, Some("0.8.0"), "0.9.0", true, true)).as_deref(),
            Some("0.8.0 → 0.9.0 (updates and verifies on next start)")
        );
        assert_eq!(
            version_text(&managed(Binary, None, "0.9.0", true, false)).as_deref(),
            Some("0.9.0 (downloads on first start, no verification information)")
        );
        assert_eq!(
            version_text(&VersionInfo::Path {
                command: "claude-agent-acp".to_string(),
                current: Some("0.70.2".to_string()),
                registry: Some("0.84.0".to_string()),
            })
            .as_deref(),
            Some("0.70.2 (claude-agent-acp · published version 0.84.0)")
        );
        assert_eq!(
            version_text(&VersionInfo::Path {
                command: "opencode".to_string(),
                current: None,
                registry: Some("1.18.34".to_string()),
            })
            .as_deref(),
            Some("opencode (published version 1.18.34)")
        );
        assert_eq!(
            version_text(&VersionInfo::Registry {
                version: "1.52.0".to_string()
            })
            .as_deref(),
            Some("Published version 1.52.0")
        );
        assert_eq!(
            version_text(&VersionInfo::OwnCommand {
                command: "dsh-acp --acp".to_string()
            })
            .as_deref(),
            Some("Custom command (dsh-acp --acp)")
        );
        assert_eq!(version_text(&VersionInfo::None), None);
    }

    /// Ordering and separators of missing prerequisites.
    #[test]
    fn missing_items_read_in_order() {
        for key in [
            "settings.agent_missing_node",
            "settings.agent_missing_uv",
            "settings.agent_missing_cli",
            "settings.agent_missing_command",
            "settings.agent_missing_login",
            "settings.agent_missing_separator",
            "settings.agent_status_missing",
        ] {
            assert!(i18n::has_key(key), "{key}");
        }
        assert_eq!(
            i18n::t!("settings.agent_missing_cli", "name" => "copilot"),
            "Install copilot"
        );
    }

    fn builtin(id: &str) -> acp_client::Agent {
        acp_client::Agent::Builtin(
            acp_client::AGENTS
                .iter()
                .find(|agent| agent.id == id)
                .expect("is built in"),
        )
    }

    fn missing(items: Vec<Missing>) -> AgentReadiness {
        AgentReadiness {
            readiness: Readiness::Missing(items),
            version: VersionInfo::None,
            distribution: None,
        }
    }

    /// Order of (completed, command, runnable on this machine).
    fn summary(steps: &[SetupStep]) -> Vec<(bool, Option<&'static str>, bool)> {
        steps
            .iter()
            .map(|step| (step.done, step.command, step.runnable))
            .collect()
    }

    /// Setup steps: tool to install → agent → login. Keep completed steps with a ✓; do not mark login complete until the agent is installed.
    #[test]
    fn setup_steps_list_the_tool_the_cli_and_the_login_in_order() {
        let windows = StepEnvironment {
            windows: true,
            brew: false,
        };
        // Node.js is present but the agent is missing (login cannot be checked until the agent is installed, so do not mark it complete).
        // On this machine Codex is installed and logged in in the background, so no command is shown.
        let steps = setup_steps(
            &builtin("codex"),
            &missing(vec![Missing::Cli("codex".to_string())]),
            &windows,
        );
        assert_eq!(
            summary(&steps),
            vec![(true, None, true), (false, None, true), (false, None, true)]
        );
        assert_eq!(
            steps
                .iter()
                .map(|step| (step.kind, step.background))
                .collect::<Vec<_>>(),
            vec![
                (StepKind::Tool, true),
                (StepKind::Cli, true),
                (StepKind::Login, true)
            ]
        );
        // The native claude is present but Node.js is missing (cannot fetch the ACP adapter, #69): only Node.js remains.
        let steps = setup_steps(&builtin("claude"), &missing(vec![Missing::Node]), &windows);
        assert_eq!(
            steps.iter().map(|step| step.done).collect::<Vec<_>>(),
            vec![false, true, true]
        );
        // Kimi is installed with uv; on a local mac, use Astral's method.
        let mac = StepEnvironment {
            windows: false,
            brew: true,
        };
        let steps = setup_steps(
            &builtin("kimi"),
            &missing(vec![Missing::Uv, Missing::Cli("kimi".to_string())]),
            &mac,
        );
        assert_eq!(steps[0].command, Some(UNIX_UV_INSTALL_COMMAND));
        assert_eq!(steps.len(), 3);
    }

    /// On Windows, agents installed via `curl … | bash` (Grok Build) get no button; a mac without Homebrew gets only a Node.js
    /// instruction.
    #[test]
    fn setup_steps_do_not_offer_commands_that_cannot_run_here() {
        let windows = StepEnvironment {
            windows: true,
            brew: false,
        };
        let steps = setup_steps(
            &builtin("grok"),
            &missing(vec![Missing::Cli("grok".to_string())]),
            &windows,
        );
        assert_eq!(steps[0].command, None, "cannot be run on Windows");
        let no_brew = StepEnvironment {
            windows: false,
            brew: false,
        };
        let steps = setup_steps(
            &builtin("codex"),
            &missing(vec![Missing::Node, Missing::Cli("codex".to_string())]),
            &no_brew,
        );
        assert_eq!(steps[0].command, None, "only points to nodejs.org");
    }

    /// Usable group: available, login unverified. Preparing group: missing prerequisites or cannot launch.
    #[test]
    fn usable_agents_are_the_ready_and_the_unverified() {
        assert!(is_usable(&Readiness::Ready));
        assert!(is_usable(&Readiness::Unverified));
        assert!(!is_usable(&Readiness::Missing(vec![Missing::Login])));
        assert!(is_preset(&builtin("opencode")));
        assert!(!is_preset(&builtin("claude")));
        assert!(is_featured(&builtin("opencode")), "the preset is featured");
        assert!(!is_featured(&builtin("claude")));
        assert!(!is_featured(&builtin("codex")));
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
