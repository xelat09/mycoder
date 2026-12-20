//! The agent catalog and default-agent resolution built from settings.

use super::*;

/// Map non-built-in ids from `agent_servers` into acp_client's terms as added agents (H1).
/// acp_client doesn't know the settings schema, so this layer does the mapping. Built-in ids are not
/// dropped here ([`acp_client::AgentCatalog::new`] treats them as overrides).
pub fn custom_agent_specs(settings: &Settings) -> Vec<acp_client::CustomAgentSpec> {
    settings
        .agent_servers
        .iter()
        .filter(|(id, _)| {
            !acp_client::AGENTS
                .iter()
                .any(|agent| agent.id == id.as_str())
        })
        .map(|(id, setting)| {
            let launch = match setting {
                settings_core::AgentServerSetting::Custom {
                    command, args, env, ..
                } => acp_client::CustomLaunch::Command {
                    command: command.clone(),
                    args: args.clone(),
                    env: env.clone(),
                },
                // Added from the registry (H2): the id is the registry id; launch from the
                // registry's distribution.
                settings_core::AgentServerSetting::Registry { env, .. } => {
                    acp_client::CustomLaunch::Registry { env: env.clone() }
                }
            };
            acp_client::CustomAgentSpec {
                id: id.clone(),
                name: setting.name().map(str::to_string),
                launch,
            }
        })
        .collect()
}

/// Build the list of selectable agents from settings. Read the registry cache only when a registry
/// entry has no name (to look up the name; no network access).
pub(crate) fn agent_catalog_for(settings: &Settings) -> acp_client::AgentCatalog {
    let specs = custom_agent_specs(settings);
    let needs_registry = specs.iter().any(|spec| {
        spec.name.is_none() && matches!(spec.launch, acp_client::CustomLaunch::Registry { .. })
    });
    let registry = if needs_registry {
        acp_client::registry::load_cached()
    } else {
        None
    };
    acp_client::AgentCatalog::new(specs, registry.as_ref())
}

/// List of selectable agents (built-in plus added ones). Built-ins only if settings aren't
/// initialized.
pub fn agent_catalog(cx: &App) -> acp_client::AgentCatalog {
    cx.try_global::<SettingsGlobal>()
        .map(|global| global.catalog.clone())
        .unwrap_or_default()
}

/// Look up an agent by display name (a thread's `agent`), built-ins first, then added ones.
pub fn agent_by_label(cx: &App, label: &str) -> Option<acp_client::Agent> {
    agent_catalog(cx).by_label(label)
}

/// Whether an agent with this display name is enabled (`enabled_agents`, O16). Names not in the list
/// are treated as enabled (there's no reason to exclude them).
pub fn agent_label_enabled(cx: &App, label: &str) -> bool {
    label_enabled_in(&get(cx), &agent_catalog(cx), label)
}

/// Body of [`agent_label_enabled`] (can be given settings and a list).
pub(crate) fn label_enabled_in(
    settings: &Settings,
    catalog: &acp_client::AgentCatalog,
    label: &str,
) -> bool {
    catalog
        .by_label(label)
        .is_none_or(|agent| settings.agent_enabled(agent.id()))
}

/// The preset agent (`opencode`): featured on Settings › AI Agents, preferred by the automatic
/// default ([`resolve_default_agent`]), first in the composer pill ([`selectable_agent_labels`]),
/// the placeholder for new threads, and the Chat fallback (`agent_panel::chat`). A human-chosen
/// default still wins (DECISIONS §8), and Claude Code / Codex stay selectable behind
/// "Show other AI agents".
pub const PRESET_AGENT_ID: &str = "opencode";
/// Display name of [`PRESET_AGENT_ID`] (matches `AgentKind::label` for `opencode`).
pub const PRESET_AGENT_LABEL: &str = "OpenCode";

/// Default agent (used by helper roles such as new threads, Captain suggestions, and auto-titling).
/// `None` means no agents are enabled (all AI features are off).
///
/// Resolution is in [`resolve_default_agent`]. **No agent is mandatory** — on 2026-10-09 we removed
/// the behavior where an uninstalled Claude Code stayed as an unremovable default (a user who only
/// wanted Codex read it as "Claude is required").
pub fn default_agent(cx: &App) -> Option<acp_client::Agent> {
    resolve_default_agent(
        &get(cx),
        &agent_catalog(cx),
        &acp_client::authenticated_agent_labels(),
    )
}

/// Body of default-agent resolution (can be given settings, a list, and the label of a built-in
/// whose login was verified).
///
/// 1. If `default_agent` (written by "Make default" in settings) is an **enabled** agent, use it. A
///    human-chosen default never drifts (DECISIONS §8).
/// 2. If empty, not in the list, or disabled, choose **automatically** among enabled agents:
///    OpenCode (the preset, [`PRESET_AGENT_LABEL`]) when its login is verified → the first
///    verified-login built-in → the first added agent → OpenCode → the first enabled agent.
///    Since the human decided nothing, whatever is actually usable wins; an unverified OpenCode
///    never blocks a ready agent (same spirit as the 2026-10-09 "no agent is mandatory" decision).
pub fn resolve_default_agent(
    settings: &Settings,
    catalog: &acp_client::AgentCatalog,
    signed_in: &[&str],
) -> Option<acp_client::Agent> {
    let enabled = |agent: &acp_client::Agent| settings.agent_enabled(agent.id());
    let is_preset = |agent: &acp_client::Agent| {
        agent
            .builtin()
            .is_some_and(|kind| kind.id == PRESET_AGENT_ID)
    };
    if let Some(chosen) = catalog.by_label(&settings.default_agent) {
        if enabled(&chosen) {
            return Some(chosen);
        }
    }
    let agents: Vec<acp_client::Agent> = catalog.agents().into_iter().filter(enabled).collect();
    agents
        .iter()
        .find(|agent| is_preset(agent) && signed_in.contains(&agent.label()))
        .or_else(|| {
            agents
                .iter()
                .find(|agent| agent.builtin().is_some() && signed_in.contains(&agent.label()))
        })
        .or_else(|| agents.iter().find(|agent| agent.custom().is_some()))
        .or_else(|| agents.iter().find(|agent| is_preset(agent)))
        .or_else(|| agents.first())
        .cloned()
}

/// Whether the default was chosen automatically rather than by the user (shown as "★ Default (auto)"
/// in settings).
pub fn default_agent_is_automatic(settings: &Settings, catalog: &acp_client::AgentCatalog) -> bool {
    catalog
        .by_label(&settings.default_agent)
        .is_none_or(|chosen| !settings.agent_enabled(chosen.id()))
}

/// Agents (display names) shown in the composer pill and the ＋ Task side-by-side comparison:
/// verified-login built-ins plus everything added in settings (login can't be verified for those,
/// so all are included). Disabled agents (O16) are excluded. The preset (OpenCode) leads; the rest
/// keep catalog order.
pub fn selectable_agent_labels(cx: &App) -> Vec<SharedString> {
    let settings = get(cx);
    let catalog = agent_catalog(cx);
    let mut builtins = acp_client::authenticated_agent_labels();
    builtins.sort_by_key(|label| *label != PRESET_AGENT_LABEL);
    builtins
        .into_iter()
        .map(str::to_string)
        .chain(catalog.customs().iter().map(|custom| custom.label.clone()))
        .filter(|label| label_enabled_in(&settings, &catalog, label))
        .map(SharedString::from)
        .collect()
}

/// `enabled_agents` after toggling `agent_id` on/off (order is preserved).
pub fn toggled_enabled_agents(enabled: &[String], agent_id: &str) -> Vec<String> {
    if enabled.iter().any(|id| id == agent_id) {
        enabled
            .iter()
            .filter(|id| *id != agent_id)
            .cloned()
            .collect()
    } else {
        let mut next = enabled.to_vec();
        next.push(agent_id.to_string());
        next
    }
}
