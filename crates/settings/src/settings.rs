//! settings — the **reactive layer** that mounts settings_core (pure logic, GPUI-independent)
//! into the GPUI app.
//!
//! Design (user-confirmed 2026-07-12): make **settings.json the single source of truth**, with UI
//! toggles / CLI / MCP / manual edits all acting as "writers" to that one store. Three separate
//! stores would drift, so they are consolidated into one.
//! - Truth: [`settings_core::SettingsStore`] (three-layer merge default→user→project)
//! - Reactive: [`SettingsGlobal`] (a gpui `Global`); views react via
//!   `cx.observe_global::<SettingsGlobal>`
//! - Watching: poll the mtime of user/project `settings.json` every ~1.2s and call `update_global`
//!   **only when the resolved value actually changed** — no change means observers don't fire
//!   (**keep idle at 0%**). Manual edits and CLI in another process are reflected this way too.
//! - In-process (UI toggles, in-process MCP) apply immediately and persist via [`set_user_value`]
//!   (no waiting for the poll).
//!
//! Watching uses polling (mtime diffs). It could later be swapped for true event-driven watching
//! (FSEvents/notify), but two stats every 1.2s are effectively 0% and trigger no redraw (only
//! changes do).
// Clippy baseline: too_many_arguments: view-construction helpers stay explicit rather than hiding arguments in a struct.
#![allow(clippy::too_many_arguments)]

use editor_view::EditorView;
use gpui::{
    div, prelude::*, px, svg, App, BorrowAppContext, Context, Div, Entity, EventEmitter,
    FontWeight, Global, Hsla, IntoElement, MouseButton, Render, SharedString, Stateful, Window,
};
use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};
use theme_core::Theme;
mod add_agent;
mod agent_launch;
mod agent_setup;
mod agents_page;
mod connections;
mod connectors_page;
mod theme_colors;

pub use agent_launch::set_agent_server;
use agents_page::releases_captain;
pub use connections::{connection_harnesses, connection_name, refusal_text};

pub use settings_core::{
    persist_agent_config_default, persist_mcp_enabled, persist_oneshot_template,
    persist_user_value, persist_user_values, user_settings_path, validate_commit_message_prompt,
    validate_oneshot_template, ConnectionProtocol, ConnectionSetting, Density, McpServerSetting,
    QuickCommandSetting, Settings, SettingsStore, UnreadableSettings,
};

/// Storage for connection API keys (issue #38 H3). **Only app startup (main) installs the OS
/// keychain** — if it hasn't been installed, use memory-only storage (so tests and isolated
/// offscreen launches never touch the real keychain).
pub struct SecretStoreGlobal(pub std::sync::Arc<dyn acp_client::connections::secrets::SecretStore>);

impl Global for SecretStoreGlobal {}

impl Default for SecretStoreGlobal {
    fn default() -> Self {
        Self(std::sync::Arc::new(
            acp_client::connections::secrets::MemoryStore::default(),
        ))
    }
}

/// Decide the key storage (called once at startup by main: the OS keychain).
pub fn install_secret_store(
    store: std::sync::Arc<dyn acp_client::connections::secrets::SecretStore>,
    cx: &mut App,
) {
    cx.set_global(SecretStoreGlobal(store));
}

/// Called by app startup (main): set the connection key storage to the OS keychain.
///
/// For development (debug builds only): with `MYCODER_SECRET_STORE=memory`, use memory-only storage
/// (so isolated offscreen capture doesn't touch the real keychain). With `memory:<id>,<id>`, place
/// fake keys for those connections so capture can show "present in keychain".
pub fn install_os_keychain(cx: &mut App) {
    #[cfg(debug_assertions)]
    use acp_client::connections::secrets::SecretStore as _;
    #[cfg(debug_assertions)]
    if let Some(seed) = std::env::var("MYCODER_SECRET_STORE")
        .ok()
        .and_then(|value| value.strip_prefix("memory").map(str::to_string))
    {
        let store = acp_client::connections::secrets::MemoryStore::default();
        for id in seed
            .trim_start_matches(':')
            .split(',')
            .filter(|id| !id.is_empty())
        {
            if let Err(error) = store.set(id, "mycoder-offscreen-dummy-key") {
                eprintln!("could not place capture key: {error:#}");
            }
        }
        install_secret_store(std::sync::Arc::new(store), cx);
        return;
    }
    install_secret_store(
        std::sync::Arc::new(acp_client::connections::secrets::Keychain),
        cx,
    );
}

/// Key storage (if none has been installed, installs memory-only storage here). Reads and writes
/// can block on a keychain permission dialog, so use this from a background thread.
pub fn secret_store(
    cx: &mut App,
) -> std::sync::Arc<dyn acp_client::connections::secrets::SecretStore> {
    cx.default_global::<SecretStoreGlobal>().0.clone()
}

/// Map a configured connection (`connections.<id>`) into acp_client's terms (name from `name` →
/// template name → id).
pub fn connection_of(id: &str, setting: &ConnectionSetting) -> acp_client::connections::Connection {
    acp_client::connections::Connection {
        id: id.to_string(),
        name: connection_name(id, setting),
        preset: setting.preset.clone(),
        protocol: match setting.protocol {
            ConnectionProtocol::Anthropic => acp_client::connections::Protocol::Anthropic,
            ConnectionProtocol::OpenAi => acp_client::connections::Protocol::OpenAi,
        },
        base_url: setting.base_url.clone(),
    }
}

/// Connection an agent (`AgentKind::id`) will use for its next session (`agent_connections`, issue
/// #38 H3). `None` if undecided or the referenced connection is missing (keep the agent's own
/// login).
pub fn agent_connection(
    settings: &Settings,
    agent_id: &str,
) -> Option<acp_client::connections::Connection> {
    settings
        .connection_for(agent_id)
        .map(|(id, setting)| connection_of(id, setting))
}

/// Current configured version of [`agent_connection`] (looked up without cloning all settings; also
/// called from render).
pub fn agent_connection_in(
    cx: &App,
    agent_id: &str,
) -> Option<acp_client::connections::Connection> {
    cx.try_global::<SettingsGlobal>()
        .and_then(|global| agent_connection(global.settings(), agent_id))
}

/// Write `connections.<id>` (`None` = delete, also clearing any `agent_connections` that pointed to
/// it). **Applies immediately and persists.** Does not write keys (the caller handles the keychain
/// through [`secret_store`]).
pub fn set_connection(
    cx: &mut App,
    connection_id: &str,
    setting: Option<&ConnectionSetting>,
) -> anyhow::Result<()> {
    write_user_file(cx, |path| {
        settings_core::persist_connection(path, connection_id, setting)
    })
}

/// Write `agent_connections.<agent_id>` (`None` = restore the agent's own login). **Applies
/// immediately and persists.**
pub fn set_agent_connection(
    cx: &mut App,
    agent_id: &str,
    connection_id: Option<&str>,
) -> anyhow::Result<()> {
    write_user_file(cx, |path| {
        settings_core::persist_agent_connection(path, agent_id, connection_id)
    })
}

/// Polling interval. Manual edits and CLI changes are reflected within this delay (in-process
/// changes are immediate and unaffected).
const POLL_INTERVAL: Duration = Duration::from_millis(1200);

/// The app-wide shared source of truth for settings. UI toggles, CLI, MCP, and manual edits all
/// update it here, and `observe_global` propagates changes to every view.
pub struct SettingsGlobal {
    store: SettingsStore,
    /// List of selectable agents (built-in plus entries added via `agent_servers`, H1). Rebuilt
    /// whenever the store is replaced, so settings aren't copied again on every render.
    catalog: acp_client::AgentCatalog,
    user_path: Option<PathBuf>,
    project_dir: Option<PathBuf>,
}

impl Global for SettingsGlobal {}

impl SettingsGlobal {
    /// Current resolved settings.
    pub fn settings(&self) -> &Settings {
        self.store.settings()
    }

    /// Reload from the files and replace the store.
    fn reload(&mut self) {
        self.replace_store(SettingsStore::load(
            self.user_path.as_deref(),
            self.project_dir.as_deref(),
        ));
    }

    /// Replace the store and rebuild the agent list from the same settings (the single entry point
    /// that keeps the two in sync).
    fn replace_store(&mut self, store: SettingsStore) {
        self.catalog = agent_catalog_for(store.settings());
        self.store = store;
    }
}

/// Load settings, install the global, and start file watching (polling). Called once at startup by
/// main. If `project_dir` is given, `.mycoder/settings.json` is also watched and merged.
pub fn init(user_path: Option<PathBuf>, project_dir: Option<PathBuf>, cx: &mut App) {
    let store = SettingsStore::load(user_path.as_deref(), project_dir.as_deref());
    cx.set_global(SettingsGlobal {
        catalog: agent_catalog_for(store.settings()),
        store,
        user_path: user_path.clone(),
        project_dir: project_dir.clone(),
    });
    // GPUI's animation elements and our own ticker read the same accessibility setting. To follow
    // live reloads of the global, changes from the settings screen / CLI / manual edits stop or
    // resume animations immediately.
    let apply_reduce_motion = |cx: &mut App| {
        cx.set_reduce_motion(get(cx).reduce_motion);
    };
    apply_reduce_motion(cx);
    cx.observe_global::<SettingsGlobal>(apply_reduce_motion)
        .detach();
    spawn_watcher(user_path.clone(), cx);
}

/// Point the project settings layer at `project_dir` and reload it (called when the active rail
/// project changes). No-op when unchanged, so switching tabs in the same project never resets it.
/// The watcher reads the directory from the global on every poll, so it follows the new file too.
pub fn set_project_dir(project_dir: Option<PathBuf>, cx: &mut App) {
    let changed = cx
        .try_global::<SettingsGlobal>()
        .is_some_and(|global| global.project_dir != project_dir);
    if !changed {
        return;
    }
    cx.update_global::<SettingsGlobal, _>(|global, _| {
        global.project_dir = project_dir;
        global.reload();
    });
}

/// Re-check which agents are usable and publish the result to every settings observer.
///
/// The initial check (`acp_client::cached_agent_auth_states`) happens while `SettingsGlobal` is
/// created and touches only PATH/auth files. A GUI launch can have a reduced PATH and users often
/// log in after starting the app; without this, e.g. OpenCode stays "signed out" for the whole run,
/// disappears from the agent pill and no session can be started in any newly created panel.
pub fn refresh_agent_availability(cx: &mut App) {
    let disabled: Vec<String> = acp_client::AGENTS
        .iter()
        .map(|agent| agent.id.to_string())
        .filter(|id| !get(cx).agent_enabled(id))
        .collect();
    let before = acp_client::authenticated_agent_labels();
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    cx.spawn(async move |cx| {
        cx.background_executor()
            .spawn(async move { acp_client::refresh_agent_auth_states(cwd, &disabled).await })
            .await;
        cx.update(|cx| {
            let after = acp_client::authenticated_agent_labels();
            if before != after {
                eprintln!(
                    "agent availability refreshed: {} -> {}",
                    before.join(", "),
                    after.join(", ")
                );
            }
            // `update_global` notifies observers, so every panel re-reads selectable agents.
            cx.update_global::<SettingsGlobal, _>(|_, _| {});
        });
    })
    .detach();
}

/// The user's keymap.json (in the same folder as the user settings.json). Read and written by the
/// key-bindings screen (O27). `None` if settings haven't been initialized (in tests it sits next to
/// the temp folder's settings.json).
pub fn user_keymap_path(cx: &App) -> Option<PathBuf> {
    let global = cx.try_global::<SettingsGlobal>()?;
    Some(global.user_path.as_ref()?.parent()?.join("keymap.json"))
}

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
fn agent_catalog_for(settings: &Settings) -> acp_client::AgentCatalog {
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
fn label_enabled_in(settings: &Settings, catalog: &acp_client::AgentCatalog, label: &str) -> bool {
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

/// Get a clone of the current resolved settings. Views react via
/// `cx.observe_global::<SettingsGlobal>`. Safely returns defaults even before the global is
/// initialized.
pub fn get(cx: &App) -> Settings {
    cx.try_global::<SettingsGlobal>()
        .map(|global| global.settings().clone())
        .unwrap_or_default()
}

/// Write a single value to the user settings file and reload the store (observers fire and changes
/// propagate to all views). If the write fails, still reload, so the UI returns to the file's actual
/// value. Return the failure to the caller, which shows a toast via [`save_failure_message`] (never
/// silently corrupt or discard settings.json).
fn write_user_file(
    cx: &mut App,
    write: impl FnOnce(&Path) -> anyhow::Result<()>,
) -> anyhow::Result<()> {
    let path = cx
        .try_global::<SettingsGlobal>()
        .and_then(|global| global.user_path.clone());
    let result = match path {
        Some(path) => write(&path),
        None => Ok(()),
    };
    if cx.has_global::<SettingsGlobal>() {
        cx.update_global::<SettingsGlobal, _>(|global, _| global.reload());
    }
    if let Err(error) = &result {
        eprintln!("failed to save settings: {error:#}");
    }
    result
}

/// Update one key in the user settings with **immediate application and persistence** (from UI
/// toggles or in-process MCP). Write → reload fires observers and propagates to all views; no
/// waiting for polling. If the existing settings.json can't be read, don't write and return `Err`
/// ([`UnreadableSettings`]).
pub fn set_user_value(cx: &mut App, key: &str, value: serde_json::Value) -> anyhow::Result<()> {
    write_user_file(cx, |path| persist_user_value(path, key, value))
}

/// Update multiple keys with one write and one reload (for values that change together, imports,
/// etc.). Never leave a half-written state (if unreadable, write nothing and return `Err`).
pub fn set_user_values(cx: &mut App, values: Vec<(&str, serde_json::Value)>) -> anyhow::Result<()> {
    write_user_file(cx, |path| persist_user_values(path, values))
}

/// Update one `agent_config_defaults.<agent_id>.<config_id>` value with **immediate application and
/// persistence** (the composer pill's sticky choice). Same path as `set_user_value` (write → reload
/// → observers). Stored per agent, so a choice never leaks to another agent.
///
/// `config_id` / `value_id` must use **exactly the spelling ACP advertised** (not display names). If
/// mycoder reconstructs the spelling, the next match against the advertisement fails and falls back
/// to the agent default.
pub fn set_agent_config_default(
    cx: &mut App,
    agent_id: &str,
    config_id: &str,
    value_id: &str,
) -> anyhow::Result<()> {
    write_user_file(cx, |path| {
        persist_agent_config_default(path, agent_id, config_id, value_id)
    })
}

/// Forget one pill memory (`agent_config_defaults.<agent_id>.<config_id>`) with **immediate
/// application and persistence** (O16). The next new thread starts from the permission default
/// (`agent_permission_default`) or the agent default.
pub fn forget_agent_config_default(
    cx: &mut App,
    agent_id: &str,
    config_id: &str,
) -> anyhow::Result<()> {
    write_user_file(cx, |path| {
        settings_core::forget_agent_config_default(path, agent_id, config_id)
    })
}

/// Write or reset `oneshot_templates.<agent_id>` (the per-agent CLI template for AI helper tasks).
/// Same immediate-apply-and-persist path as `set_agent_config_default`; `None` restores the built-in.
pub fn set_oneshot_template(
    cx: &mut App,
    agent_id: &str,
    template: Option<&str>,
) -> anyhow::Result<()> {
    write_user_file(cx, |path| {
        persist_oneshot_template(path, agent_id, template)
    })
}

/// Choose the default permission mode (`"default"` / `"bypass"`). Also clears every agent's pill
/// memory (mode) so they all line up at once (**immediate application and persistence**, O16).
pub fn set_permission_default(cx: &mut App, value: &str) -> anyhow::Result<()> {
    write_user_file(cx, |path| {
        settings_core::persist_permission_default(path, value)
    })
}

/// Whether the permission default is "proceed without asking" (Yolo, O16). Read per stream event,
/// so it is checked without cloning all settings.
pub fn bypass_permissions_by_default(cx: &App) -> bool {
    cx.try_global::<SettingsGlobal>()
        .is_some_and(|global| global.settings().agent_permission_default == "bypass")
}

/// Update `agent_servers.<agent_id>.env.<var>` with **immediate application and persistence**
/// (`None` = delete, O14).
pub fn set_agent_server_env(
    cx: &mut App,
    agent_id: &str,
    var: &str,
    value: Option<&str>,
) -> anyhow::Result<()> {
    write_user_file(cx, |path| {
        settings_core::persist_agent_server_env(path, agent_id, var, value)
    })
}

/// Command that points at an account folder and runs login (for POSIX shells; paths are wrapped in
/// single quotes).
pub(crate) fn account_login_command(var: &str, directory: &Path, login: &str) -> String {
    let quoted = directory.to_string_lossy().replace('\'', "'\\''");
    format!("{var}='{quoted}' {login}")
}

/// Update `<section>.<key>` (one level of nesting, e.g. `chat.directory`) with **immediate
/// application and persistence**. Same path as `set_user_value` (write → reload → observers).
pub fn set_nested_user_value(
    cx: &mut App,
    section: &str,
    key: &str,
    value: serde_json::Value,
) -> anyhow::Result<()> {
    write_user_file(cx, |path| {
        settings_core::persist_nested_value(path, section, key, value)
    })
}

/// Update the permission for one connector tool with **immediate application and persistence**
/// ("Always allow" on the confirmation card).
pub fn set_connector_tool_level(
    cx: &mut App,
    key: &str,
    tool: String,
    level: settings_core::ConnectorToolLevel,
) -> anyhow::Result<()> {
    write_user_file(cx, |path| {
        settings_core::persist_connector_tools(path, key, &[tool], level)
    })
}

/// Update `theme_overrides.<theme>.<key>` with **immediate application and persistence** (`None`
/// restores that color to the theme default).
pub fn set_theme_override(
    cx: &mut App,
    theme: &str,
    key: &str,
    value: Option<&str>,
) -> anyhow::Result<()> {
    write_user_file(cx, |path| {
        settings_core::persist_theme_override(path, theme, key, value)
    })
}

/// Remove an entire `theme_overrides.<theme>` entry, restoring all that theme's colors to their
/// defaults.
pub fn forget_theme_overrides(cx: &mut App, theme: &str) -> anyhow::Result<()> {
    write_user_file(cx, |path| {
        settings_core::forget_theme_overrides(path, theme)
    })
}

/// Apply `theme_overrides.<theme name>` from settings to a theme (always call right after loading a
/// theme).
pub fn apply_theme_overrides(theme: &mut Theme, cx: &App) {
    let Some(global) = cx.try_global::<SettingsGlobal>() else {
        return;
    };
    let pairs = global.settings().theme_override_pairs(theme.name.as_ref());
    theme_core::apply_overrides(
        theme,
        pairs
            .iter()
            .map(|(key, value)| (key.as_str(), value.as_str())),
    );
}

/// Update `mcp_servers.<name>.enabled` with **immediate application and persistence** (the settings
/// toggle). Same path as `set_user_value` (write → reload → observers). Applies to the next session
/// opened.
pub fn set_mcp_enabled(cx: &mut App, name: &str, enabled: bool) -> anyhow::Result<()> {
    write_user_file(cx, |path| persist_mcp_enabled(path, name, enabled))
}

/// Toast text for a settings save failure. If settings.json can't be read (broken mid-edit), say
/// "not saved because it couldn't be read" plus the reason; otherwise (write failure) say "could not
/// save" plus the reason.
pub fn save_failure_message(error: &anyhow::Error) -> SharedString {
    match error.downcast_ref::<UnreadableSettings>() {
        Some(unreadable) => {
            let file = match unreadable.path.parent().and_then(Path::file_name) {
                Some(folder) if folder == ".mycoder" => ".mycoder/settings.json".to_string(),
                _ => unreadable
                    .path
                    .file_name()
                    .map(|name| name.to_string_lossy().to_string())
                    .unwrap_or_else(|| unreadable.path.display().to_string()),
            };
            SharedString::from(i18n::t!(
                "settings.save_unreadable",
                "file" => file,
                "reason" => &unreadable.reason
            ))
        }
        None => SharedString::from(i18n::t!(
            "settings.save_failed",
            "reason" => format!("{error:#}")
        )),
    }
}

/// List of MCP servers available on this machine (the reconciled result of **settings plus
/// discovery from other tools**).
///
/// The settings screen lists and toggles these, and threads pass them to
/// [`acp_client::SessionPreferences`], so what is shown and what is actually handed to the agent
/// come from the same resolution. This reads other tools' config files (three a few-KB JSON/TOML
/// files), so call it when settings are opened or a session starts, not every frame.
pub fn mcp_servers(cx: &App) -> Vec<acp_client::mcp::McpServerConfig> {
    let settings = get(cx);
    let overrides = settings
        .mcp_servers
        .iter()
        .map(|(name, setting)| (name.clone(), mcp_override(setting)))
        .collect();
    acp_client::mcp::resolve(&overrides, acp_client::mcp::discover())
}

/// Map the settings schema (`settings_core`) into acp_client's terms. Transport interpretation is
/// delegated to the **same single rule** used when reading other tools' configs
/// ([`acp_client::mcp::transport_from_parts`]), so the same notation never means different things in
/// different places.
fn mcp_override(setting: &McpServerSetting) -> acp_client::mcp::McpServerOverride {
    acp_client::mcp::McpServerOverride {
        enabled: setting.enabled,
        transport: acp_client::mcp::transport_from_parts(
            setting.transport.as_deref(),
            setting.command.as_deref(),
            &setting.args,
            &setting.env,
            setting.url.as_deref(),
            &setting.headers,
        ),
    }
}

/// Poll user/project settings.json and update the global **only when the resolved value actually
/// changed**.
fn spawn_watcher(user_path: Option<PathBuf>, cx: &mut App) {
    cx.spawn(async move |cx| {
        let mut seen_user = mtime(user_path.as_deref());
        let mut seen_project = current_project_settings_mtime(cx);
        loop {
            cx.background_executor().timer(POLL_INTERVAL).await;
            let now_user = mtime(user_path.as_deref());
            let now_project = current_project_settings_mtime(cx);
            if now_user == seen_user && now_project == seen_project {
                continue; // no change → don't fire observers (keep idle at 0%)
            }
            seen_user = now_user;
            seen_project = now_project;
            // The mtime changed, but fire observers via update_global **only if the resolved value
            // really changed** (avoid needless redraws from touches or unrelated re-saves). After
            // the app exits, this task isn't run at all (it is dropped while awaiting the timer),
            // so no liveness check is needed.
            cx.update(|cx| {
                if !cx.has_global::<SettingsGlobal>() {
                    return;
                }
                let global = cx.global::<SettingsGlobal>();
                let fresh =
                    SettingsStore::load(global.user_path.as_deref(), global.project_dir.as_deref());
                let differs = fresh.settings() != global.settings();
                if differs {
                    cx.update_global::<SettingsGlobal, _>(|global, _| global.replace_store(fresh));
                }
            });
        }
    })
    .detach();
}

/// Path of the project settings file (`<project>/.mycoder/settings.json`).
fn project_settings_path(project_dir: Option<&Path>) -> Option<PathBuf> {
    Some(project_dir?.join(".mycoder").join("settings.json"))
}

/// File's last-modified time (`None` if unavailable).
fn mtime(path: Option<&Path>) -> Option<SystemTime> {
    std::fs::metadata(path?).ok()?.modified().ok()
}

/// mtime of the **current** project layer. It is read from the global rather than captured, so
/// `set_project_dir` (rail project switch) moves the watcher to the new project's settings file.
fn current_project_settings_mtime(cx: &gpui::AsyncApp) -> Option<SystemTime> {
    let dir = cx.update(|cx| {
        cx.try_global::<SettingsGlobal>()
            .and_then(|global| global.project_dir.clone())
    });
    mtime(project_settings_path(dir.as_deref()).as_deref())
}

/// Onboarding steps (UI-SPEC §12 "Onboarding"). View memory only (not written to settings.json).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum OnboardingStep {
    /// ① Choose the AI agent to use (install it and log in).
    #[default]
    Agents,
    /// ② The terminal `mycodercli` command.
    Command,
    /// ③ The folder to work in.
    Folder,
}

impl OnboardingStep {
    const ALL: [OnboardingStep; 3] = [Self::Agents, Self::Command, Self::Folder];

    fn label(self) -> String {
        match self {
            Self::Agents => i18n::t!("settings.onboarding_step_agents"),
            Self::Command => i18n::t!("settings.onboarding_step_command"),
            Self::Folder => i18n::t!("settings.onboarding_step_folder"),
        }
    }

    fn next(self) -> Option<Self> {
        match self {
            Self::Agents => Some(Self::Command),
            Self::Command => Some(Self::Folder),
            Self::Folder => None,
        }
    }

    fn previous(self) -> Option<Self> {
        match self {
            Self::Agents => None,
            Self::Command => Some(Self::Agents),
            Self::Folder => Some(Self::Command),
        }
    }
}

/// Operations the SettingsView asks the workspace shell to perform.
pub enum SettingsViewEvent {
    /// Run a command in a new terminal (`title` is the tab name, e.g. "Install Codex").
    RunCommand {
        command: String,
        title: String,
    },
    OnboardingCompleted,
    /// Onboarding step ③: show the OS folder picker, add the chosen folder to the rail, and switch
    /// to it (handled by the shell).
    PickProjectFolder,
    /// Theme selection (Appearance section). Applying a theme must propagate to all views, so the
    /// shell handles it (apply_theme).
    SelectTheme(theme_core::ThemeSource),
    /// Open the user's settings.json in an editor tab (needs a Window, so pass to the shell).
    OpenSettingsJson,
    /// Preview a notification sound (play it at the chosen moment). Playback lives in
    /// agent_panel::sound, so the shell handles it. `key` is `"sound_done"` / `"sound_waiting"`
    /// (the cue) and `value` is the chosen setting value.
    PreviewSound {
        key: &'static str,
        value: String,
    },
    /// Settings could not be saved (e.g. settings.json unreadable) or changed. The text is either
    /// [`save_failure_message`] or the reason for refusal. The shell shows the toast.
    SaveFailed(SharedString),
    /// Choose a font (O27). `key` is `ui_font_family` / `code_font_family` / `terminal_font_family`.
    /// The shell's picker handles listing installed fonts and filtering (it needs a window).
    PickFont {
        key: &'static str,
    },
    /// Choose the local terminal shell (O25). The shell's picker lists installed shells.
    PickShell,
    /// Notice about something that was done (e.g. imported Ghostty settings). The shell shows the
    /// toast.
    Notice(SharedString),
    /// Open a URL in the default browser (for "browser didn't open" during agent login; the shell's
    /// open_url).
    OpenUrl(String),
}

/// A settings-home page (one row in the left nav; declaration order is display order, UI-SPEC §12).
///
/// The selected page is **view memory** and is not written to `settings.json` — "which page I was
/// viewing" is not a setting. The view keeps the last page across close/reopen; a new window
/// starts on [`SettingsPage::Agents`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingsPage {
    Agents,
    /// Connections (issue #38 H3, `connections.rs`).
    Connections,
    Mcp,
    Appearance,
    Preferences,
}

impl SettingsPage {
    /// All pages shown in the nav (top to bottom).
    const ALL: [SettingsPage; 5] = [
        SettingsPage::Agents,
        SettingsPage::Connections,
        SettingsPage::Mcp,
        SettingsPage::Appearance,
        SettingsPage::Preferences,
    ];

    /// Nav label. Uses **the same key as the page's heading** (don't give the TOC and the body
    /// different names).
    fn heading_key(self) -> &'static str {
        match self {
            SettingsPage::Agents => "settings.agents_heading",
            SettingsPage::Connections => "settings.connections_heading",
            SettingsPage::Mcp => "settings.connectors_heading",
            SettingsPage::Appearance => "settings.appearance_heading",
            SettingsPage::Preferences => "settings.prefs_heading",
        }
    }

    /// Key for the page's subtitle (read together with the heading when matching a page in search,
    /// O27). `None` for pages with no subtitle (the heading and content make it clear). Keep the
    /// description to one line (UI-SPEC §1.5).
    fn sub_key(self) -> Option<&'static str> {
        match self {
            // Even if the page is named "Connectors", make it findable by people searching for
            // "MCP" (used only for search).
            SettingsPage::Mcp => Some("settings.mcp_heading"),
            SettingsPage::Connections => Some("settings.connections_sub"),
            SettingsPage::Agents | SettingsPage::Appearance | SettingsPage::Preferences => None,
        }
    }

    /// Whether search matches this page row by row. Only pages made of stacked rows (label +
    /// subtitle + control) qualify. Pages made of lists, QR codes, or cards are matched by page
    /// name and subtitle, and only an "Open" action is shown.
    fn searches_rows(self) -> bool {
        matches!(self, SettingsPage::Appearance | SettingsPage::Preferences)
    }
}

/// Settings search (O27): split the query on whitespace; a match requires **every word** to appear
/// in one of the `haystacks`. Case-insensitive (`Auto save` and `auto` both match).
fn search_matches(query: &str, haystacks: &[&str]) -> bool {
    let haystack = haystacks.join("\n").to_lowercase();
    let mut words = query.split_whitespace().peekable();
    words.peek().is_some() && words.all(|word| haystack.contains(&word.to_lowercase()))
}

/// User theme location (`themes/` next to the user settings.json). Startup resolution, the settings
/// screen, the theme selector, and "Save as My Theme" all look only here (don't let locations differ
/// per OS). `None` if settings aren't initialized (in tests it sits next to the temp settings.json).
pub fn user_themes_dir(cx: &App) -> Option<PathBuf> {
    let global = cx.try_global::<SettingsGlobal>()?;
    Some(global.user_path.as_ref()?.parent()?.join("themes"))
}

/// Settings home. Saves values itself and escalates only operations that need a Window/Terminal to
/// the shell.
pub struct SettingsView {
    theme: Theme,
    /// Theme before overrides (`theme_overrides`) are applied. The Appearance section's "customize
    /// colors" sample reads the theme's default colors from here.
    theme_base: Theme,
    accent: Hsla,
    auth_states: Vec<acp_client::AgentAuthState>,
    /// Facts about this machine (PATH, installed versions, login traces, `acp_client::readiness`).
    /// Read in the background together with the CLI probe (`None` = not read yet).
    local_facts: Option<acp_client::readiness::HostFacts>,
    /// Row open on the AI Agents page (agent id; at most one; view memory).
    expanded_agent: Option<SharedString>,
    /// Whether "Advanced" (role, launch method, command) is expanded on a preparing row (view
    /// memory).
    agent_advanced_open: bool,
    /// Whether "Other AI Agents" (things other than OpenCode that aren't prepared yet)
    /// is shown.
    show_more_agents: bool,
    /// In-progress state of a background "Install" or "Log in" (per agent id, view memory).
    agent_jobs: std::collections::BTreeMap<String, agent_setup::AgentJob>,
    /// Whether a watcher redrawing the in-progress state is running (only one).
    agent_job_ticker: bool,
    checking_agents: bool,
    availability_generation: u64,
    /// Flag for watching changes after pressing Install/Log in (per agent, prevents duplicate
    /// starts).
    watching_agents: Vec<bool>,
    /// Kick the vendor CLI probe once on the next render (set by [`Self::refresh_availability`],
    /// cleared by render). **Probing launches a real CLI** (`probe_acp_session`), so don't spawn
    /// child processes for a settings home that isn't even open. This one bit makes sure it runs
    /// only when settings home was actually drawn.
    availability_pending: bool,
    /// Themes listed in the Appearance section (built-in + bundled + user JSON). Cached to avoid
    /// scanning the filesystem every render; refreshed by [`Self::refresh_availability`] each time
    /// settings are reopened.
    themes: Vec<(SharedString, theme_core::ThemeSource)>,
    /// Current page (left nav selection). Not persisted ([`SettingsPage`]).
    page: SettingsPage,
    /// Whether "Customize Colors" is open under Appearance › Theme (view memory).
    theme_details_open: bool,
    /// Token whose color is being edited in "Customize Colors" (only one; a `theme_colors` key).
    color_editor: Option<theme_colors::ColorEditor>,
    /// Name input for "Save as My Theme" (only while open).
    theme_save: Option<theme_colors::ThemeSaveForm>,
    /// Scroll of the right pane. Used to send capture commands all the way down to the save input.
    page_scroll: gpui::ScrollHandle,
    /// Auto-hiding scrollbar for the right pane (follows keyboard and wheel movement).
    page_scrollbar: ui::ScrollbarState,
    /// Settings-home focus (set by the workspace when opened). Only while focus is here do
    /// PageUp / PageDown, ⌃↑ / ⌃↓, and Home / End scroll the right pane (`Settings` context).
    focus_handle: gpui::FocusHandle,
    /// MCP server list (settings + discovery from other tools). Cached so renders don't read three
    /// files each time; refreshed via [`Self::refresh_availability`] whenever settings are reopened
    /// or a toggle is flipped.
    mcp_servers: Vec<acp_client::mcp::McpServerConfig>,
    /// MCP page filter: source (`None` = all).
    mcp_filter_source: Option<acp_client::mcp::McpSource>,
    /// MCP page filter: show only enabled servers.
    mcp_filter_enabled_only: bool,
    /// Account folder name per agent (same order as `acp_client::AGENTS`, O14). Read via
    /// [`Self::refresh_lists`] on reopen/create so renders don't touch the filesystem.
    accounts: Vec<Vec<String>>,
    /// Dialog for editing a launch override (O16, `agent_launch`).
    launch_editor: Option<agent_launch::LaunchEditor>,
    /// "Add Agent" dialog (H2, `add_agent`).
    add_agent: Option<add_agent::AddAgentDialog>,
    /// Connectors page's service list and details (`connectors_page`).
    connectors: connectors_page::ConnectorsState,
    /// Dialog for adding / editing a connection (issue #38 H3, `connections`).
    connection_editor: Option<connections::ConnectionEditor>,
    /// Presence of a key per connection (queried from the keychain without reading its contents).
    /// Read in the background on reopen/write so render never touches the keychain
    /// ([`Self::refresh_connection_keys`]).
    connection_keys: std::collections::BTreeMap<String, connections::KeyState>,
    connection_keys_generation: u64,
    /// Local copy of the ACP registry (used for added-agent state and the add screen). Read via
    /// [`Self::refresh_lists`] on reopen so renders don't read the file each time.
    registry: Option<std::sync::Arc<acp_client::registry::Registry>>,
    /// Location of binaries dropped by added agents (`external_agents/binary`, also where removal
    /// deletes them). Tests swap in a temp folder (never touching the real data location).
    agent_binary_root: Option<PathBuf>,
    /// Whether a Ghostty config file exists (whether to show "Import from Ghostty" in onboarding,
    /// O45 H14). Checked and cached via [`Self::refresh_lists`] so render doesn't touch the fs.
    ghostty_config_present: bool,
    /// Install state of the terminal `mycodercli` shim (cli_shim crate). `Some(actual path)` =
    /// installed. mycoder does not install it on Windows (the installer puts `mycodercli.cmd` on
    /// PATH), so this is the location of `mycodercli` on PATH.
    cli_shim_target: Option<PathBuf>,
    /// Current onboarding step.
    pub(crate) onboarding_step: OnboardingStep,
    /// Current folder shown in onboarding step ③ (passed by the shell on each render; the local
    /// project root).
    onboarding_folder: Option<PathBuf>,
    /// Whether the `mycodercli` shim is being installed/removed (prevents double clicks, shows
    /// "Working...").
    cli_shim_busy: bool,
    /// Most recent `mycodercli` shim failure (e.g. admin dialog cancelled). Shown in red below the
    /// row.
    cli_shim_error: Option<SharedString>,
    /// Contents of the Skills section (scanned skill locations and the state of mycoder's skills).
    /// `None` = not read yet. Reads dozens of other people's locations, so it is loaded in the
    /// background and render only looks at this cache.
    skills: Option<SkillsSnapshot>,
    /// Projects to include in the list (active local project roots). Passed by the workspace before
    /// settings open.
    skills_project: Option<PathBuf>,
    /// While installing mycoder's skill (prevents double clicks, shows "Working...").
    skills_busy: bool,
    /// Most recent installation failure. Shown below the row.
    skills_error: Option<SharedString>,
    skills_generation: u64,
    /// Settings search field (O27). Typing turns the right pane into matching rows across all
    /// pages.
    search: Entity<EditorView>,
    /// Copy of the search query (whitespace only = not searching, i.e. normal page display).
    search_query: String,
    /// Count of matching rows during a search render. Reset to zero per page; pages with zero
    /// matches are not shown.
    search_hits: Cell<usize>,
    _search_subscription: gpui::Subscription,
}

/// What to show in the Skills section (read once in the background).
#[derive(Clone)]
struct SkillsSnapshot {
    /// Home directory, used to shorten paths to `~/...` for display.
    home: PathBuf,
    skills: Vec<agent_skills::SkillEntry>,
    /// Number of items dropped from the list because their front matter was broken.
    skipped: usize,
    /// State per mycoder skill location (the same destinations used when `--agent` is omitted).
    placements: Vec<agent_skills::StubPlacement>,
}

/// Actions shown on a mycoder skill row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MycoderSkillAction {
    /// An older version written by mycoder exists ("Update available" + Update). If any location is
    /// missing the skill, install it there too.
    Update,
    /// Some locations don't have it (Install).
    Install,
    /// Every location is up to date (Installed).
    Installed,
    /// No action to show (only human-written SKILL.md files, unreadable files, etc.; show only a
    /// note).
    Nothing,
}

/// Decide a row's action from the per-location states (unreadable locations aren't in `states`).
fn mycoder_skill_action(states: &[agent_skills::StubState]) -> MycoderSkillAction {
    use agent_skills::StubState;
    if states.contains(&StubState::Outdated) {
        MycoderSkillAction::Update
    } else if states.contains(&StubState::Missing) {
        MycoderSkillAction::Install
    } else if !states.is_empty() && states.iter().all(|state| *state == StubState::Current) {
        MycoderSkillAction::Installed
    } else {
        MycoderSkillAction::Nothing
    }
}

/// Read the Skills section contents (from a background thread). `None` if the home directory is
/// unknown.
fn load_skills(project: Option<&Path>) -> Option<SkillsSnapshot> {
    let home = agent_skills::default_home()?;
    let scan = agent_skills::scan(&agent_skills::skill_roots(&home, project));
    let placements = match cli_shim::current_binary() {
        Ok(binary) => agent_skills::user_stub_placements(
            &home,
            &agent_skills::default_agents(&home),
            &agent_skills::stub_skill_md(&binary),
        ),
        Err(error) => {
            eprintln!("could not check mycoder skill state: {error:#}");
            Vec::new()
        }
    };
    Some(SkillsSnapshot {
        home,
        skills: scan.skills,
        skipped: scan.skipped.len(),
        placements,
    })
}

impl SettingsView {
    pub fn new(theme: Theme, accent: Hsla, cx: &mut Context<Self>) -> Self {
        let search = cx.new(|cx| EditorView::plain(theme.clone(), accent, true, cx));
        let search_subscription = cx.observe(&search, |view, search, cx| {
            let query = search.read(cx).plain_text();
            if view.search_query != query {
                view.search_query = query;
                cx.notify();
            }
        });
        let mut view = Self {
            theme_base: theme.clone(),
            theme,
            accent,
            auth_states: vec![acp_client::AgentAuthState::SignedOut; acp_client::AGENTS.len()],
            local_facts: None,
            expanded_agent: None,
            agent_advanced_open: false,
            show_more_agents: false,
            agent_jobs: std::collections::BTreeMap::new(),
            agent_job_ticker: false,
            theme_details_open: false,
            color_editor: None,
            theme_save: None,
            page_scroll: gpui::ScrollHandle::new(),
            page_scrollbar: ui::ScrollbarState::new(),
            focus_handle: cx.focus_handle(),
            checking_agents: true,
            availability_generation: 0,
            watching_agents: vec![false; acp_client::AGENTS.len()],
            availability_pending: false,
            themes: theme_core::available_themes(user_themes_dir(cx).as_deref()),
            page: SettingsPage::Agents,
            mcp_servers: Vec::new(),
            mcp_filter_source: None,
            mcp_filter_enabled_only: false,
            accounts: Vec::new(),
            launch_editor: None,
            add_agent: None,
            connectors: connectors_page::ConnectorsState::default(),
            connection_editor: None,
            connection_keys: std::collections::BTreeMap::new(),
            connection_keys_generation: 0,
            registry: None,
            agent_binary_root: acp_client::deploy::binary_root(),
            ghostty_config_present: false,
            cli_shim_target: None,
            onboarding_step: OnboardingStep::default(),
            onboarding_folder: None,
            cli_shim_busy: false,
            cli_shim_error: None,
            skills: None,
            skills_project: None,
            skills_busy: false,
            skills_error: None,
            skills_generation: 0,
            search,
            search_query: String::new(),
            search_hits: Cell::new(0),
            _search_subscription: search_subscription,
        };
        view.refresh_availability(cx);
        view
    }

    /// Whether a search is active (the query contains non-whitespace characters).
    fn searching(&self) -> bool {
        !self.search_query.trim().is_empty()
    }

    /// While searching, check whether this row matches the query and count it if so. When not
    /// searching, always show it. `keywords` are extra words to match besides the label and subtitle
    /// (settings.json keys, choice names).
    fn search_admits(&self, keywords: &[&str], label: &str, sub: Option<&str>) -> bool {
        if !self.searching() {
            return true;
        }
        let mut haystacks = vec![label, sub.unwrap_or("")];
        haystacks.extend_from_slice(keywords);
        let admitted = search_matches(&self.search_query, &haystacks);
        if admitted {
            self.search_hits.set(self.search_hits.get() + 1);
        }
        admitted
    }

    /// Clear the search (✕ or when a page is selected).
    fn clear_search(&mut self, cx: &mut Context<Self>) {
        self.search
            .update(cx, |search, cx| search.set_plain_text("", cx));
        self.search_query.clear();
        cx.notify();
    }

    /// Open a page from search results or the nav. If searching, clear the search first and then go
    /// to that page.
    fn open_page(&mut self, page: SettingsPage, cx: &mut Context<Self>) {
        if self.searching() {
            self.clear_search(cx);
        }
        self.select_page(page, cx);
    }

    /// Receive the window's theme (with and without overrides) and accent color (each render), and
    /// the folder to show in onboarding step ③ (the shell passes the current project).
    pub fn set_onboarding_folder(&mut self, folder: Option<PathBuf>) {
        self.onboarding_folder = folder;
    }

    pub fn set_visuals(&mut self, theme: Theme, theme_base: Theme, accent: Hsla) {
        // When switching themes, close the color picker that was editing the old theme.
        if theme.name != self.theme.name {
            self.color_editor = None;
            self.theme_save = None;
        }
        self.theme = theme;
        self.theme_base = theme_base;
        self.accent = accent;
    }

    /// Reload the theme / MCP lists (synchronous, filesystem only). Updates the cache so renders
    /// don't scan the fs.
    fn refresh_lists(&mut self, cx: &mut Context<Self>) {
        self.themes = theme_core::available_themes(user_themes_dir(cx).as_deref());
        self.mcp_servers = mcp_servers(cx);
        self.accounts = acp_client::AGENTS
            .iter()
            .map(|agent| {
                settings_core::accounts_root(agent.id)
                    .map(|root| settings_core::list_accounts(&root))
                    .unwrap_or_default()
            })
            .collect();
        self.ghostty_config_present = settings_core::ghostty::config_candidates()
            .iter()
            .any(|path| path.is_file());
        self.registry = acp_client::registry::load_cached().map(std::sync::Arc::new);
        self.refresh_connection_keys(cx);
    }

    // ── Account switching (O14) ───────────────────────────────────────────────────

    /// Choose the account to use with this agent (`None` = default account, i.e. remove the
    /// environment variable). Takes effect for the next agent started (running threads keep their
    /// current account).
    fn use_account(
        &mut self,
        agent_id: &'static str,
        account: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let Some(var) = settings_core::account_env_var(agent_id) else {
            return;
        };
        let directory = account
            .and_then(|name| settings_core::accounts_root(agent_id).map(|root| root.join(name)));
        let value = directory
            .as_ref()
            .map(|path| path.to_string_lossy().into_owned());
        let result = set_agent_server_env(cx, agent_id, var, value.as_deref());
        self.report_save(result, cx);
        cx.notify();
    }

    /// Plus "New Account": create an empty folder in the location, select it, and run the official
    /// CLI's login in a terminal.
    fn add_account(&mut self, agent_index: usize, cx: &mut Context<Self>) {
        let Some(agent) = acp_client::AGENTS.get(agent_index) else {
            return;
        };
        let Some(root) = settings_core::accounts_root(agent.id) else {
            return;
        };
        let existing = self.accounts.get(agent_index).cloned().unwrap_or_default();
        let name = settings_core::next_account_name(&existing);
        let directory = root.join(&name);
        if let Err(error) = std::fs::create_dir_all(&directory) {
            cx.emit(SettingsViewEvent::SaveFailed(SharedString::from(format!(
                "{}: {error}",
                directory.display()
            ))));
            return;
        }
        self.refresh_lists(cx);
        self.use_account(agent.id, Some(name), cx);
        self.login_account(agent_index, &directory, cx);
    }

    /// Run the official CLI's login in the chosen account folder (terminal; the CLI handles
    /// credentials itself).
    fn login_account(&mut self, agent_index: usize, directory: &Path, cx: &mut Context<Self>) {
        let Some(agent) = acp_client::AGENTS.get(agent_index) else {
            return;
        };
        let (Some(var), Some(login)) = (
            settings_core::account_env_var(agent.id),
            agent.login_command(),
        ) else {
            return;
        };
        self.watch_agent_progress(agent_index, cx);
        cx.emit(SettingsViewEvent::RunCommand {
            command: account_login_command(var, directory, login),
            title: i18n::t!("settings.agent_terminal_login", "name" => agent.label),
        });
    }

    /// Called when settings home is opened or reopened. Lists are reloaded immediately here (so a
    /// JSON file added to `themes/` is picked up at once), but **vendor CLI probing is scheduled for
    /// the next render** ([`Self::availability_pending`]). Probing launches a real CLI, so use
    /// "drawn" rather than "opened" as the trigger.
    pub fn refresh_availability(&mut self, cx: &mut Context<Self>) {
        self.refresh_lists(cx);
        self.checking_agents = true;
        self.availability_pending = true;
        cx.notify();
    }

    /// Run a scheduled vendor CLI probe once (called from render; only the latest generation is
    /// applied). In the same background pass, read the AI Agents page's "facts about this machine"
    /// (PATH, installed versions, login traces).
    fn probe_availability(&mut self, cx: &mut Context<Self>) {
        self.availability_pending = false;
        // Also reload skill locations on "drawn" (don't walk the fs for settings that aren't open).
        self.refresh_skills(cx);
        self.availability_generation = self.availability_generation.wrapping_add(1);
        let generation = self.availability_generation;
        let settings = get(cx);
        let disabled: Vec<String> = acp_client::AGENTS
            .iter()
            .map(|agent| agent.id.to_string())
            .filter(|id| !settings.agent_enabled(id))
            .collect();
        let agents = agent_catalog(cx).agents();
        let overrides = agents_page::builtin_overrides(&settings);
        let registry = self.registry.clone();
        cx.spawn(async move |view, cx| {
            let (auth_states, shim_target, facts) = cx
                .background_executor()
                .spawn(async move {
                    // On Windows, pick up node / claude installed after launch here (so "Recheck"
                    // works without a restart).
                    host::refresh_search_path();
                    let cwd =
                        std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from("."));
                    let auth_states = acp_client::refresh_agent_auth_states(cwd, &disabled).await;
                    let facts = acp_client::readiness::local_facts(
                        &agents,
                        &overrides,
                        registry.as_deref(),
                    );
                    let shim_target = cli_shim::installed_target();
                    (auth_states, shim_target, facts)
                })
                .await;
            let applied = view.update(cx, |view, cx| {
                if view.availability_generation == generation {
                    view.auth_states = auth_states;
                    view.cli_shim_target = shim_target;
                    view.local_facts = Some(facts);
                    view.checking_agents = false;
                    cx.notify();
                }
            });
            if let Err(error) = applied {
                eprintln!("could not return agent state to the UI: {error:#}");
            }
        })
        .detach();
    }

    /// Mitigates the lag after install/login: only after a button press, run a lightweight check
    /// every second (just stat PATH / credential files, no child processes) and switch to
    /// [`Self::refresh_availability`] the moment a change is detected. This reaches "Available"
    /// without reopening settings.
    fn watch_agent_progress(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(agent) = acp_client::AGENTS.get(index) else {
            return;
        };
        if self.watching_agents.get(index).copied().unwrap_or(true) {
            return; // already watching (prevents double clicks and duplicate install/login)
        }
        self.watching_agents[index] = true;
        // Watch node too: when the native claude exists but only Node.js is missing, installing
        // node doesn't change the CLI / login, so without this the change isn't reflected (#69).
        // Same for uv (Kimi is installed with uv, the first preparation step).
        let probe = move || {
            (
                agent.cli_installed(),
                agent.configured_auth_state(),
                host::find_in_path("node").is_some(),
                host::find_in_path("uv").is_some(),
            )
        };
        let baseline = probe();
        cx.spawn(async move |view, cx| {
            // npm installs can take several minutes, so watch for up to 10 minutes (a few stats per
            // second is effectively free).
            let mut changed = false;
            for _ in 0..600 {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                let current = cx
                    .background_executor()
                    .spawn(async move {
                        // Even if install extends the system/user PATH, this process's PATH stays
                        // stale (Windows).
                        host::refresh_search_path();
                        probe()
                    })
                    .await;
                if current != baseline {
                    changed = true;
                    break;
                }
            }
            let _ = view.update(cx, |view, cx| {
                if let Some(flag) = view.watching_agents.get_mut(index) {
                    *flag = false;
                }
                if changed {
                    view.refresh_availability(cx);
                }
            });
        })
        .detach();
    }

    /// Handle the settings save result. Failures are toasted by the shell (never silently dropped).
    fn report_save(&mut self, result: anyhow::Result<()>, cx: &mut Context<Self>) {
        if let Err(error) = result {
            cx.emit(SettingsViewEvent::SaveFailed(save_failure_message(&error)));
        }
    }

    fn set_default_agent(&mut self, label: &str, cx: &mut Context<Self>) {
        let result = set_user_value(
            cx,
            "default_agent",
            serde_json::Value::String(label.to_string()),
        );
        self.report_save(result, cx);
        cx.notify();
    }

    /// Enable `AGENTS[agent_index]` (no-op if already enabled). Used when a preparation button is
    /// pressed.
    pub(crate) fn enable_agent(&mut self, agent_index: usize, cx: &mut Context<Self>) {
        let Some(agent) = acp_client::AGENTS.get(agent_index) else {
            return;
        };
        self.enable_agent_id(agent.id, cx);
    }

    /// ID-based version of [`Self::enable_agent`] (for enabling/logging in silently).
    pub(crate) fn enable_agent_id(&mut self, agent_id: &str, cx: &mut Context<Self>) {
        let settings = get(cx);
        if settings.agent_enabled(agent_id) {
            return;
        }
        let next = toggled_enabled_agents(&settings.enabled_agents, agent_id);
        let result = set_user_value(cx, "enabled_agents", serde_json::json!(next));
        self.report_save(result, cx);
        cx.notify();
    }

    /// Enable / disable an agent (O16). Re-enabling also re-verifies its login (it wasn't checked
    /// while disabled). **Any or all agents can be disabled** — the default agent is re-chosen from
    /// the enabled ones ([`resolve_default_agent`]), and a disabled Captain is dismissed.
    /// （[`releases_captain`]）。
    fn toggle_agent_enabled(&mut self, agent_id: &str, cx: &mut Context<Self>) {
        let settings = get(cx);
        let next = toggled_enabled_agents(&settings.enabled_agents, agent_id);
        let enabling = next.iter().any(|id| id == agent_id);
        let release = !enabling && releases_captain(&settings, &agent_catalog(cx), agent_id);
        let result = set_user_value(cx, "enabled_agents", serde_json::json!(next));
        let saved = result.is_ok();
        self.report_save(result, cx);
        if saved && release {
            self.release_captain(cx);
        }
        if enabling {
            self.refresh_availability(cx);
        }
        cx.notify();
    }

    /// Dismiss the Captain and notify (when the Captain's agent is disabled or removed).
    pub(crate) fn release_captain(&mut self, cx: &mut Context<Self>) {
        let Some(label) = get(cx).captain_agent else {
            return;
        };
        let result = set_user_value(cx, "captain_agent", serde_json::Value::Null);
        let saved = result.is_ok();
        self.report_save(result, cx);
        if saved {
            cx.emit(SettingsViewEvent::Notice(SharedString::from(i18n::t!(
                "settings.captain_released",
                "agent" => label
            ))));
        }
    }

    /// Appoint / dismiss a Captain (FLEET §5.7). Pressing the same agent again dismisses it
    /// (`null`). Appointment requires an explicit human action (no default drift, DECISIONS §8), so
    /// it is not linked to the default agent.
    fn toggle_captain(&mut self, label: &str, current: Option<&str>, cx: &mut Context<Self>) {
        let result = set_user_value(cx, "captain_agent", next_captain_value(label, current));
        self.report_save(result, cx);
        cx.notify();
    }

    /// Open the "AI Agents" page (the destination of Fleet's Captain row "Appoint").
    pub fn show_agents_page(&mut self, cx: &mut Context<Self>) {
        self.select_page(SettingsPage::Agents, cx);
    }

    /// One onboarding card (UI-SPEC §12 "Onboarding"): header (welcome + step row) → contents of the
    /// current step → bottom buttons (Back / Next, Get Started).
    fn onboarding_body(&self, settings: &Settings, cx: &mut Context<Self>) -> Div {
        let theme = self.theme.clone();
        let accent = self.accent;
        let step = self.onboarding_step;
        let note = |text: String| {
            div()
                .text_size(px(11.5))
                .text_color(theme.fg2)
                .child(SharedString::from(text))
        };
        // Step row: done = ✓ (bg3), current = number (fg1 border) + bold, upcoming = number
        // (border). Not clickable.
        let mut steps = div().flex().flex_wrap().items_center().gap(px(16.));
        let current = OnboardingStep::ALL
            .iter()
            .position(|candidate| *candidate == step)
            .unwrap_or(0);
        for (position, candidate) in OnboardingStep::ALL.iter().enumerate() {
            let done = position < current;
            let active = position == current;
            let mark = div()
                .size(px(18.))
                .flex()
                .items_center()
                .justify_center()
                .rounded_full()
                .text_size(px(10.5))
                .when(done, |mark| {
                    mark.bg(theme.bg3).text_color(theme.fg2).child("✓")
                })
                .when(!done, |mark| {
                    mark.border_1()
                        .border_color(if active { theme.fg1 } else { theme.border })
                        .text_color(if active { theme.fg0 } else { theme.fg2 })
                        .child(SharedString::from((position + 1).to_string()))
                });
            steps = steps.child(
                div().flex().items_center().gap(px(6.)).child(mark).child(
                    div()
                        .text_size(px(11.5))
                        .text_color(if active { theme.fg0 } else { theme.fg2 })
                        .when(active, |label| label.font_weight(FontWeight::SEMIBOLD))
                        .child(SharedString::from(candidate.label())),
                ),
            );
        }
        let content = match step {
            OnboardingStep::Agents => div()
                .flex()
                .flex_col()
                .gap(px(12.))
                .child(note(i18n::t!("settings.onboarding_agents_note")))
                // The list owns the heading ("Available AI Agents" / "AI Agents Available After
                // Setup").
                .child(self.agents_list(settings, false, cx))
                // If the user uses Ghostty, its terminal font and colors can be imported here
                // (O45, H14).
                .when(self.ghostty_config_present, |body| {
                    body.child(self.ghostty_import_row(cx))
                }),
            // On mac / Linux, use the same row as the settings page (which owns the heading and
            // description). On Windows, just show whether it exists.
            OnboardingStep::Command if cli_shim::supported() => self.cli_section(cx),
            OnboardingStep::Command => div()
                .flex()
                .flex_col()
                .gap(px(12.))
                .child(note(i18n::t!("settings.onboarding_command_note")))
                .child(self.windows_command_row()),
            OnboardingStep::Folder => {
                let folder =
                    match &self.onboarding_folder {
                        Some(path) => div()
                            .flex()
                            .flex_col()
                            .gap(px(2.))
                            .child(
                                div()
                                    .text_size(px(13.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme.fg0)
                                    .child(SharedString::from(
                                        path.file_name()
                                            .map(|name| name.to_string_lossy().to_string())
                                            .unwrap_or_else(|| path.display().to_string()),
                                    )),
                            )
                            .child(
                                div()
                                    .text_size(px(10.5))
                                    .text_color(theme.fg2)
                                    .child(SharedString::from(path.display().to_string())),
                            ),
                        None => div().text_size(px(12.)).text_color(theme.fg2).child(
                            SharedString::from(i18n::t!("settings.onboarding_folder_none")),
                        ),
                    };
                div()
                    .flex()
                    .flex_col()
                    .gap(px(12.))
                    .child(note(i18n::t!("settings.onboarding_folder_note")))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(12.))
                            .px(px(12.))
                            .py(px(10.))
                            .rounded(px(9.))
                            .bg(theme.bg2)
                            .border_1()
                            .border_color(theme.border)
                            .child(div().flex_1().min_w_0().child(folder))
                            .child(
                                div()
                                    .id("onboarding-pick-folder")
                                    .flex_none()
                                    .h(px(26.))
                                    .px(px(10.))
                                    .flex()
                                    .items_center()
                                    .rounded(px(6.))
                                    .border_1()
                                    .border_color(theme.border)
                                    .text_size(px(11.5))
                                    .text_color(theme.fg0)
                                    .cursor_pointer()
                                    .hover(|style| style.bg(theme.bg3))
                                    .child(SharedString::from(i18n::t!(
                                        "settings.onboarding_pick_folder"
                                    )))
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(|_view, _, _window, cx| {
                                            cx.emit(SettingsViewEvent::PickProjectFolder);
                                        }),
                                    ),
                            ),
                    )
            }
        };
        // Primary button: filled accent when advancing gains something; outline when advancing
        // yields nothing (clickable but not recommended).
        let any_enabled = agent_catalog(cx)
            .agents()
            .iter()
            .any(|agent| settings.agent_enabled(agent.id()));
        let (primary_text, emphasized) = match step {
            OnboardingStep::Agents if any_enabled => (i18n::t!("settings.onboarding_next"), true),
            OnboardingStep::Agents => (i18n::t!("settings.onboarding_next_without_ai"), false),
            OnboardingStep::Command => (i18n::t!("settings.onboarding_next"), true),
            OnboardingStep::Folder if self.onboarding_folder.is_some() => {
                (i18n::t!("settings.get_started"), true)
            }
            OnboardingStep::Folder => (i18n::t!("settings.onboarding_start_without_folder"), false),
        };
        let primary = div()
            .id("onboarding-start")
            .flex_1()
            .flex()
            .items_center()
            .justify_center()
            .h(px(38.))
            .rounded(px(8.))
            .text_size(px(13.))
            .font_weight(FontWeight::SEMIBOLD)
            .cursor_pointer()
            .when(emphasized, |button| {
                button
                    .bg(accent)
                    .text_color(theme.bg0)
                    .hover(|style| style.bg(accent.alpha(0.85)))
            })
            .when(!emphasized, |button| {
                button
                    .border_1()
                    .border_color(theme.border)
                    .text_color(theme.fg1)
                    .hover(|style| style.bg(theme.bg3).text_color(theme.fg0))
            })
            .child(SharedString::from(primary_text))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|view, _, _window, cx| view.advance_onboarding(cx)),
            );
        let footer = div()
            .flex()
            .items_center()
            .gap(px(16.))
            .when(step.previous().is_some(), |footer| {
                footer.child(
                    div()
                        .id("onboarding-back")
                        .flex_none()
                        .text_size(px(12.))
                        .text_color(theme.fg2)
                        .cursor_pointer()
                        .hover(|style| style.text_color(theme.fg0))
                        .child(SharedString::from(i18n::t!("settings.onboarding_back")))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|view, _, _window, cx| {
                                if let Some(previous) = view.onboarding_step.previous() {
                                    view.onboarding_step = previous;
                                    cx.notify();
                                }
                            }),
                        ),
                )
            })
            .child(primary);
        div()
            .flex()
            .flex_col()
            .gap(px(16.))
            .w_full()
            .max_w(px(680.))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(
                        div()
                            .text_size(px(18.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.fg0)
                            .child(SharedString::from(i18n::t!("settings.welcome_title"))),
                    )
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(theme.fg2)
                            .child(SharedString::from(i18n::t!("settings.welcome_sub"))),
                    ),
            )
            .child(steps)
            .child(content)
            .child(footer)
    }

    /// Step ② row on Windows: mycoder does not install `mycodercli` (the installer puts
    /// `mycodercli.cmd` on PATH), so just show whether it exists.
    fn windows_command_row(&self) -> Div {
        let theme = self.theme.clone();
        let accent = self.accent;
        let status = if self.cli_shim_target.is_some() {
            div()
                .px(px(8.))
                .py(px(3.))
                .rounded(px(5.))
                .bg(accent.alpha(0.16))
                .text_size(px(11.))
                .text_color(accent)
                .child(SharedString::from(i18n::t!("settings.cli_installed_chip")))
        } else {
            div()
                .text_size(px(11.))
                .text_color(theme.fg1)
                .child(SharedString::from(i18n::t!(
                    "settings.onboarding_command_windows_missing"
                )))
        };
        div()
            .flex()
            .items_center()
            .gap(px(12.))
            .px(px(12.))
            .py(px(10.))
            .rounded(px(9.))
            .bg(theme.bg2)
            .border_1()
            .border_color(theme.border)
            .child(
                div()
                    .flex_1()
                    .text_size(px(13.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.fg0)
                    .child(SharedString::from(i18n::t!("settings.cli_row_label"))),
            )
            .child(status)
    }

    /// Advance onboarding by one step (finish it if this was the last step).
    pub(crate) fn advance_onboarding(&mut self, cx: &mut Context<Self>) {
        match self.onboarding_step.next() {
            Some(next) => {
                self.onboarding_step = next;
                cx.notify();
            }
            None => self.finish_onboarding(cx),
        }
    }

    fn finish_onboarding(&mut self, cx: &mut Context<Self>) {
        let result = set_user_value(cx, "onboarded", serde_json::Value::Bool(true));
        self.report_save(result, cx);
        cx.emit(SettingsViewEvent::OnboardingCompleted);
        cx.notify();
    }

    // ── Command line (`mycodercli` shim, cli_shim crate) ───────────────────────────────

    /// Install/remove the `mycodercli` shim in the background. If /usr/local/bin isn't writable,
    /// cli_shim falls back to an admin dialog (osascript), so the UI thread never waits. The row's
    /// state is updated from the result.
    fn run_cli_shim_action(&mut self, install: bool, cx: &mut Context<Self>) {
        if self.cli_shim_busy {
            return; // prevent double clicks (avoid multiple dialogs)
        }
        // Dev.app's `mycodercli` points at the same /usr/local/bin as the regular mycoder, so don't
        // install or remove it.
        if paths::is_dev_bundle() {
            self.cli_shim_error = Some(i18n::t!("settings.dev_bundle_shared_install").into());
            cx.notify();
            return;
        }
        self.cli_shim_busy = true;
        self.cli_shim_error = None;
        cx.notify();
        cx.spawn(async move |view, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    if install {
                        let binary = cli_shim::current_binary()?;
                        cli_shim::install(&binary)?;
                    } else {
                        cli_shim::uninstall()?;
                    }
                    Ok::<_, anyhow::Error>(cli_shim::installed_target())
                })
                .await;
            let _ = view.update(cx, |view, cx| {
                view.cli_shim_busy = false;
                match result {
                    Ok(target) => view.cli_shim_target = target,
                    Err(error) => {
                        view.cli_shim_error = Some(SharedString::from(format!("{error:#}")))
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// "Command Line" section: status and install/remove for the `mycodercli <path>` shim (like
    /// VSCode's "Shell Command: Install 'code' command in PATH"; installed to /usr/local/bin).
    fn cli_section(&self, cx: &mut Context<Self>) -> Div {
        let theme = self.theme.clone();
        let accent = self.accent;
        let shim_path = cli_shim::shim_path().display().to_string();
        let sub = match &self.cli_shim_target {
            Some(target) => i18n::t!(
                "settings.cli_row_sub_installed",
                "path" => shim_path,
                "target" => target.display()
            ),
            None => i18n::t!("settings.cli_row_sub_missing", "path" => shim_path),
        };
        let action_button = |id: &'static str, text: String, install: bool| {
            div()
                .id(id)
                .px(px(8.))
                .py(px(3.))
                .rounded(px(5.))
                .border_1()
                .border_color(theme.border)
                .text_size(px(11.))
                .text_color(theme.fg1)
                .cursor_pointer()
                .hover(|style| style.bg(theme.bg3).text_color(theme.fg0))
                .child(SharedString::from(text))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |view, _, _window, cx| view.run_cli_shim_action(install, cx)),
                )
        };
        let control = if self.cli_shim_busy || self.checking_agents {
            div()
                .text_size(px(11.))
                .text_color(theme.fg2)
                .child(SharedString::from(i18n::t!("settings.cli_busy")))
                .into_any_element()
        } else if self.cli_shim_target.is_some() {
            div()
                .flex()
                .items_center()
                .gap(px(6.))
                .child(
                    div()
                        .px(px(8.))
                        .py(px(3.))
                        .rounded(px(5.))
                        .bg(accent.alpha(0.16))
                        .text_size(px(11.))
                        .text_color(accent)
                        .child(SharedString::from(i18n::t!("settings.cli_installed_chip"))),
                )
                .child(action_button(
                    "cli-shim-uninstall",
                    i18n::t!("settings.cli_uninstall_button"),
                    false,
                ))
                .into_any_element()
        } else {
            action_button(
                "cli-shim-install",
                i18n::t!("settings.cli_install_button"),
                true,
            )
            .into_any_element()
        };
        div()
            .flex()
            .flex_col()
            .gap(px(6.))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(3.))
                    .child(
                        div()
                            .text_size(px(13.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.fg1)
                            .child(SharedString::from(i18n::t!("settings.cli_heading"))),
                    )
                    .child(
                        div()
                            .text_size(px(11.5))
                            .text_color(theme.fg2)
                            .child(SharedString::from(i18n::t!("settings.cli_sub"))),
                    ),
            )
            .child(self.pref_row(i18n::t!("settings.cli_row_label"), Some(sub), control))
            .when_some(self.cli_shim_error.clone(), |element, error| {
                element.child(
                    div()
                        .px(px(12.))
                        .text_size(px(10.5))
                        .text_color(self.theme.err)
                        .child(error),
                )
            })
    }

    // ── Skills (agent skill locations, agent_skills crate) ──────────────────────────

    /// Projects to include in the list (active local project roots; `None` for remote). Passed by
    /// the workspace just before settings open. Takes effect on the next reload.
    pub fn set_skills_project(&mut self, project: Option<PathBuf>) {
        self.skills_project = project;
    }

    /// Reload the Skills section contents in the background (only the latest generation is applied).
    fn refresh_skills(&mut self, cx: &mut Context<Self>) {
        self.skills_generation = self.skills_generation.wrapping_add(1);
        let generation = self.skills_generation;
        let project = self.skills_project.clone();
        cx.spawn(async move |view, cx| {
            let snapshot = cx
                .background_executor()
                .spawn(async move { load_skills(project.as_deref()) })
                .await;
            let applied = view.update(cx, |view, cx| {
                if view.skills_generation == generation {
                    view.skills = snapshot;
                    cx.notify();
                }
            });
            if applied.is_err() {
                // Settings home was closed entirely, so there is nothing to apply to.
            }
        })
        .detach();
    }

    /// Install mycoder's skill into locations that lack it and update older versions written by
    /// mycoder. Never overwrite a `SKILL.md` written by a human or another tool (no marker); only
    /// the CLI's `--force` does that.
    fn install_mycoder_skill(&mut self, cx: &mut Context<Self>) {
        if self.skills_busy {
            return; // prevent double clicks
        }
        // Skill locations (~/.claude etc.) are also read by the regular mycoder's agents. Placing a
        // skill that points at Dev.app's bundle makes the regular agent invoke the Dev version;
        // deleting Dev.app would leave a broken skill behind.
        if paths::is_dev_bundle() {
            self.skills_error = Some(i18n::t!("settings.dev_bundle_shared_install").into());
            cx.notify();
            return;
        }
        let Some(snapshot) = &self.skills else {
            return;
        };
        let targets: Vec<(PathBuf, bool)> = snapshot
            .placements
            .iter()
            .filter_map(|placement| match placement.state {
                Ok(agent_skills::StubState::Missing) => Some((placement.path.clone(), false)),
                Ok(agent_skills::StubState::Outdated) => Some((placement.path.clone(), true)),
                _ => None,
            })
            .collect();
        if targets.is_empty() {
            return;
        }
        self.skills_busy = true;
        self.skills_error = None;
        cx.notify();
        cx.spawn(async move |view, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    let desired = agent_skills::stub_skill_md(&cli_shim::current_binary()?);
                    for (path, force) in targets {
                        agent_skills::install_stub(&path, &desired, force)?;
                    }
                    Ok::<_, anyhow::Error>(())
                })
                .await;
            let applied = view.update(cx, |view, cx| {
                view.skills_busy = false;
                if let Err(error) = result {
                    view.skills_error = Some(SharedString::from(format!("{error:#}")));
                }
                view.refresh_skills(cx);
                cx.notify();
            });
            if applied.is_err() {
                // Settings home was closed entirely, so there's nowhere to show the result (the
                // files have already been written).
            }
        })
        .detach();
    }

    /// "Which agents read this" shown in the list. Keep product names as-is; translate common
    /// locations and "Project".
    fn skill_scope_label(scope: agent_skills::SkillScope) -> String {
        match scope {
            agent_skills::SkillScope::ClaudeUser => {
                agent_skills::SkillAgent::ClaudeCode.label().to_string()
            }
            agent_skills::SkillScope::CodexUser => {
                agent_skills::SkillAgent::Codex.label().to_string()
            }
            agent_skills::SkillScope::SharedUser => i18n::t!("settings.skills_scope_shared"),
            agent_skills::SkillScope::ClaudeProject => {
                i18n::t!("settings.skills_scope_claude_project")
            }
            agent_skills::SkillScope::SharedProject => {
                i18n::t!("settings.skills_scope_shared_project")
            }
        }
    }

    /// "Skills" section (at the end of the AI Agents page). Top = install / update mycoder's
    /// skills; bottom = list of skills found in the locations (name, description, location, agents).
    fn skills_section(&self, cx: &mut Context<Self>) -> Div {
        let theme = self.theme.clone();
        let accent = self.accent;
        let heading = self.section_heading(
            i18n::t!("settings.skills_heading"),
            Some(i18n::t!("settings.skills_sub")),
        );
        let muted = |text: String| {
            div()
                .text_size(px(11.))
                .text_color(theme.fg2)
                .child(SharedString::from(text))
        };
        let Some(snapshot) = &self.skills else {
            return div()
                .flex()
                .flex_col()
                .gap(px(6.))
                .child(heading)
                .child(self.pref_row(
                    i18n::t!("settings.skills_mycoder_label"),
                    None,
                    muted(i18n::t!("settings.skills_checking")).into_any_element(),
                ));
        };
        let states: Vec<agent_skills::StubState> = snapshot
            .placements
            .iter()
            .filter_map(|placement| placement.state.clone().ok())
            .collect();
        let action = mycoder_skill_action(&states);
        let action_button = |id: &'static str, text: String| {
            div()
                .id(id)
                .px(px(8.))
                .py(px(3.))
                .rounded(px(5.))
                .border_1()
                .border_color(theme.border)
                .text_size(px(11.))
                .text_color(theme.fg1)
                .cursor_pointer()
                .hover(|style| style.bg(theme.bg3).text_color(theme.fg0))
                .child(SharedString::from(text))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|view, _, _window, cx| view.install_mycoder_skill(cx)),
                )
        };
        // No hue for state (UI-SPEC §1.3): "Update available" is fg1 text, with only the installed
        // mark using the same accent-dim chip as the `mycodercli` command row.
        let control =
            if self.skills_busy {
                muted(i18n::t!("settings.skills_busy")).into_any_element()
            } else if action == MycoderSkillAction::Update {
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(div().text_size(px(11.)).text_color(theme.fg1).child(
                        SharedString::from(i18n::t!("settings.skills_update_available")),
                    ))
                    .child(action_button(
                        "skills-update",
                        i18n::t!("settings.skills_update_button"),
                    ))
                    .into_any_element()
            } else if action == MycoderSkillAction::Install {
                action_button("skills-install", i18n::t!("settings.skills_install_button"))
                    .into_any_element()
            } else if action == MycoderSkillAction::Installed {
                div()
                    .px(px(8.))
                    .py(px(3.))
                    .rounded(px(5.))
                    .bg(accent.alpha(0.16))
                    .text_size(px(11.))
                    .text_color(accent)
                    .child(SharedString::from(i18n::t!(
                        "settings.skills_installed_chip"
                    )))
                    .into_any_element()
            } else {
                div().into_any_element()
            };
        let placements_sub = snapshot
            .placements
            .iter()
            .map(|placement| {
                format!(
                    "{} {}",
                    placement.agent.label(),
                    agent_skills::display_path(&placement.path, &snapshot.home)
                )
            })
            .collect::<Vec<_>>()
            .join(" · ");
        let mut notes = div().flex().flex_col().gap(px(2.)).px(px(12.));
        for placement in &snapshot.placements {
            let path = agent_skills::display_path(&placement.path, &snapshot.home);
            let note = match &placement.state {
                Ok(agent_skills::StubState::Foreign) => {
                    Some(i18n::t!("settings.skills_foreign", "path" => path))
                }
                Err(error) => Some(i18n::t!(
                    "settings.skills_read_error",
                    "path" => path,
                    "error" => error
                )),
                Ok(_) => None,
            };
            if let Some(note) = note {
                notes = notes.child(
                    div()
                        .text_size(px(10.5))
                        .text_color(theme.fg2)
                        .child(SharedString::from(note)),
                );
            }
        }
        let mut list = div().flex().flex_col().gap(px(6.));
        if snapshot.skills.is_empty() {
            list = list.child(
                div()
                    .px(px(12.))
                    .py(px(9.))
                    .rounded(px(8.))
                    .bg(theme.bg2)
                    .border_1()
                    .border_color(theme.border)
                    .text_size(px(11.5))
                    .text_color(theme.fg2)
                    .child(SharedString::from(i18n::t!("settings.skills_empty"))),
            );
        }
        for skill in &snapshot.skills {
            list = list.child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .px(px(12.))
                    .py(px(8.))
                    .rounded(px(8.))
                    .bg(theme.bg2)
                    .border_1()
                    .border_color(theme.border)
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(px(13.))
                                    .text_color(theme.fg0)
                                    .child(SharedString::from(skill.name.clone())),
                            )
                            .child(
                                div()
                                    .flex_none()
                                    .text_size(px(11.))
                                    .text_color(theme.fg2)
                                    .child(SharedString::from(Self::skill_scope_label(
                                        skill.scope,
                                    ))),
                            ),
                    )
                    .child(
                        div()
                            .text_size(px(10.5))
                            .text_color(theme.fg1)
                            .line_clamp(2)
                            .text_ellipsis()
                            .child(SharedString::from(skill.description.clone())),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(px(10.))
                            .text_color(theme.fg2)
                            .child(SharedString::from(agent_skills::display_path(
                                &skill.path,
                                &snapshot.home,
                            ))),
                    ),
            );
        }
        div()
            .flex()
            .flex_col()
            .gap(px(6.))
            .child(heading)
            .child(self.pref_row(
                i18n::t!("settings.skills_mycoder_label"),
                (!placements_sub.is_empty()).then_some(placements_sub),
                control,
            ))
            .child(notes)
            .when_some(self.skills_error.clone(), |element, error| {
                element.child(
                    div()
                        .px(px(12.))
                        .text_size(px(10.5))
                        .text_color(theme.err)
                        .child(error),
                )
            })
            .child(
                div()
                    .px(px(2.))
                    .pt(px(8.))
                    .text_size(px(11.))
                    .font_weight(FontWeight::BOLD)
                    .text_color(theme.fg2)
                    .child(SharedString::from(i18n::t!(
                        "settings.skills_found",
                        "count" => snapshot.skills.len()
                    ))),
            )
            .child(list)
            .when(snapshot.skipped > 0, |element| {
                element.child(muted(i18n::t!(
                    "settings.skills_skipped",
                    "count" => snapshot.skipped
                )))
            })
    }

    // ── Preferences (applying settings, M13) ──────────────────────────────────────
    // With settings.json as the single source of truth, toggle/adjust individual values directly in
    // the UI. set_user_value handles persistence + observe_global propagation, so changes appear in
    // every view immediately.

    fn set_pref_bool(&mut self, key: &'static str, value: bool, cx: &mut Context<Self>) {
        let result = set_user_value(cx, key, serde_json::Value::Bool(value));
        self.report_save(result, cx);
        cx.notify();
    }

    fn set_pref_int(&mut self, key: &'static str, value: i64, cx: &mut Context<Self>) {
        let result = set_user_value(cx, key, serde_json::json!(value));
        self.report_save(result, cx);
        cx.notify();
    }

    fn set_pref_float(&mut self, key: &'static str, value: f64, cx: &mut Context<Self>) {
        let result = set_user_value(cx, key, serde_json::json!(value));
        self.report_save(result, cx);
        cx.notify();
    }

    fn set_pref_string(&mut self, key: &'static str, value: &'static str, cx: &mut Context<Self>) {
        // Empty string means "unset" (remove an `Option<String>` setting, e.g. dismissing a
        // Captain). `null` removes the key entirely (`persist_user_values`).
        let json = if value.is_empty() {
            serde_json::Value::Null
        } else {
            serde_json::Value::String(value.to_string())
        };
        let result = set_user_value(cx, key, json);
        self.report_save(result, cx);
        cx.notify();
    }

    /// On/off switch (knob slides left/right; on = accent).
    fn switch(&self, id: (&'static str, usize), on: bool) -> Stateful<Div> {
        let track = if on { self.accent } else { self.theme.bg3 };
        div()
            .id(id)
            .w(px(34.))
            .h(px(18.))
            .rounded(px(9.))
            .bg(track)
            .flex()
            .items_center()
            .px(px(2.))
            .cursor_pointer()
            .when(on, |element| element.justify_end())
            .child(div().size(px(14.)).rounded(px(7.)).bg(gpui::white()))
    }

    /// Settings row container (left = label + subtitle, right = control).
    ///
    /// Give the left column `flex_1` **together with `min_w_0`** (the GPUI trap described at the top
    /// of this crate). Without `min_w_0`, a long subtitle (an MCP stdio command with an absolute
    /// path can exceed 100 characters) won't shrink and pushes the right control off, **collapsing
    /// the toggle to width 0 so it can't be clicked** (found in offscreen inspection on 2026-09-10).
    /// Also stop the control side from shrinking.
    fn pref_row(&self, label: String, sub: Option<String>, control: gpui::AnyElement) -> Div {
        self.pref_row_with_keywords(&[], label, sub, control)
    }

    /// Body of a settings row. While searching (O27), non-matching rows are **removed from the
    /// layout** (`display: none` doesn't remove the column gap). `keywords` are extra words matched
    /// in search besides the label and subtitle.
    fn pref_row_with_keywords(
        &self,
        keywords: &[&str],
        label: String,
        sub: Option<String>,
        control: gpui::AnyElement,
    ) -> Div {
        if !self.search_admits(keywords, &label, sub.as_deref()) {
            return div().hidden();
        }
        let theme = self.theme.clone();
        div()
            .flex()
            .items_center()
            .gap(px(10.))
            .px(px(12.))
            .py(px(9.))
            .rounded(px(8.))
            .bg(theme.bg2)
            .border_1()
            .border_color(theme.border)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(1.))
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .text_size(px(13.))
                            .text_color(theme.fg0)
                            .child(SharedString::from(label)),
                    )
                    .when_some(sub, |element, sub| {
                        element.child(
                            div()
                                .text_size(px(10.5))
                                .text_color(theme.fg2)
                                .child(SharedString::from(sub)),
                        )
                    }),
            )
            .child(div().flex_shrink_0().child(control))
    }

    /// Settings row container (top = label + subtitle, bottom = control spanning the whole row).
    ///
    /// **Never put a horizontally growing control (a row of chips) inside [`pref_row`]**. Its right
    /// column uses `flex_shrink_0`, so when the chips' total width exceeds the row, only the left
    /// column collapses to width 0; text without spaces wraps one character at a time and the
    /// **label looks vertical** (happened when themes grew to seven, 2026-09-13). Splitting top and
    /// bottom lets the control use the full row and wrap naturally with `flex_wrap`.
    fn pref_stack(&self, label: String, sub: Option<String>, control: gpui::AnyElement) -> Div {
        if !self.search_admits(&[], &label, sub.as_deref()) {
            return div().hidden();
        }
        let theme = self.theme.clone();
        div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .px(px(12.))
            .py(px(9.))
            .rounded(px(8.))
            .bg(theme.bg2)
            .border_1()
            .border_color(theme.border)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(1.))
                    .min_w_0()
                    .child(
                        div()
                            .text_size(px(13.))
                            .text_color(theme.fg0)
                            .child(SharedString::from(label)),
                    )
                    .when_some(sub, |element, sub| {
                        element.child(
                            div()
                                .text_size(px(10.5))
                                .text_color(theme.fg2)
                                .child(SharedString::from(sub)),
                        )
                    }),
            )
            .child(div().w_full().min_w_0().child(control))
    }

    fn toggle_row(
        &self,
        key: &'static str,
        idx: usize,
        label: String,
        sub: Option<String>,
        value: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let control = self
            .switch((key, idx), value)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |view, _, _window, cx| view.set_pref_bool(key, !value, cx)),
            )
            .into_any_element();
        self.pref_row_with_keywords(&[key], label, sub, control)
    }

    fn stepper_button(
        &self,
        key: &'static str,
        id: (&'static str, usize),
        glyph: &'static str,
        target: f64,
        is_int: bool,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let theme = self.theme.clone();
        div()
            .id(id)
            .size(px(22.))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(5.))
            .border_1()
            .border_color(theme.border)
            .text_size(px(13.))
            .text_color(theme.fg1)
            .cursor_pointer()
            .hover(|style| style.bg(theme.bg3).text_color(theme.fg0))
            .child(glyph)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |view, _, _window, cx| {
                    if is_int {
                        view.set_pref_int(key, target as i64, cx)
                    } else {
                        view.set_pref_float(key, target, cx)
                    }
                }),
            )
    }

    /// Numeric stepper ([−] value [+], clamped to min/max). Works for ints and floats.
    fn stepper_row(
        &self,
        key: &'static str,
        label: String,
        value: f64,
        min: f64,
        max: f64,
        step: f64,
        is_int: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let (dec, inc) = stepper_targets(value, min, max, step);
        let display = if value.fract() == 0.0 {
            format!("{}", value as i64)
        } else {
            format!("{value:.1}")
        };
        let control = div()
            .flex()
            .items_center()
            .gap(px(6.))
            .child(self.stepper_button(key, (key, 0), "−", dec, is_int, cx))
            .child(
                div()
                    .min_w(px(28.))
                    .text_size(px(12.5))
                    .text_color(self.theme.fg0)
                    .child(SharedString::from(display)),
            )
            .child(self.stepper_button(key, (key, 1), "+", inc, is_int, cx))
            .into_any_element();
        self.pref_row_with_keywords(&[key], label, None, control)
    }

    /// Segmented choice (pick one of several values; selected uses accent).
    fn segmented_row(
        &self,
        key: &'static str,
        label: String,
        options: &[(&'static str, String)],
        current: &str,
        cx: &mut Context<Self>,
    ) -> Div {
        self.segmented_row_with(key, label, None, options, current, false, cx)
    }

    /// Body of a segmented row. With `preview` set, pressing also raises
    /// [`SettingsViewEvent::PreviewSound`] in addition to saving (you can't choose a notification
    /// sound without hearing it).
    #[allow(clippy::too_many_arguments)]
    fn segmented_row_with(
        &self,
        key: &'static str,
        label: String,
        sub: Option<String>,
        options: &[(&'static str, String)],
        current: &str,
        preview: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let theme = self.theme.clone();
        let accent = self.accent;
        // Some rows, like notification sounds, have many choices, so wrap them (prevents overflow
        // that makes choices unclickable).
        let mut segments = div()
            .flex()
            .flex_wrap()
            .justify_end()
            .items_center()
            .gap(px(4.));
        for (idx, (value, display)) in options.iter().enumerate() {
            let selected = *value == current;
            let value = *value;
            segments = segments.child(
                div()
                    .id((key, idx))
                    .px(px(9.))
                    .py(px(3.))
                    .rounded(px(5.))
                    .text_size(px(11.5))
                    .when(selected, |element| {
                        element.bg(accent.alpha(0.16)).text_color(accent)
                    })
                    .when(!selected, |element| {
                        element
                            .text_color(theme.fg2)
                            .cursor_pointer()
                            .hover(|style| style.bg(theme.bg3).text_color(theme.fg0))
                    })
                    .child(SharedString::from(display.clone()))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |view, _, _window, cx| {
                            view.set_pref_string(key, value, cx);
                            if preview {
                                cx.emit(SettingsViewEvent::PreviewSound {
                                    key,
                                    value: value.to_string(),
                                });
                            }
                        }),
                    ),
            );
        }
        // Also match choice names (e.g. "Glass" should land on the notification sound row).
        let keywords: Vec<&str> = std::iter::once(key)
            .chain(options.iter().map(|(_, display)| display.as_str()))
            .collect();
        self.pref_row_with_keywords(&keywords, label, sub, segments.into_any_element())
    }

    /// Numeric choice (for settings whose values are numbers, like `terminal_scrollback`; selected
    /// uses accent). Looks like a segmented row, but segmented rows write string values, so numeric
    /// settings must use this (a string wouldn't type-check and couldn't be read).
    fn number_choice_row(
        &self,
        key: &'static str,
        label: String,
        sub: Option<String>,
        options: &[(i64, String)],
        current: i64,
        cx: &mut Context<Self>,
    ) -> Div {
        let theme = self.theme.clone();
        let accent = self.accent;
        let mut segments = div()
            .flex()
            .flex_wrap()
            .justify_end()
            .items_center()
            .gap(px(4.));
        for (idx, (value, display)) in options.iter().enumerate() {
            let selected = *value == current;
            let value = *value;
            segments = segments.child(
                div()
                    .id((key, idx))
                    .px(px(9.))
                    .py(px(3.))
                    .rounded(px(5.))
                    .text_size(px(11.5))
                    .when(selected, |element| {
                        element.bg(accent.alpha(0.16)).text_color(accent)
                    })
                    .when(!selected, |element| {
                        element
                            .text_color(theme.fg2)
                            .cursor_pointer()
                            .hover(|style| style.bg(theme.bg3).text_color(theme.fg0))
                    })
                    .child(SharedString::from(display.clone()))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |view, _, _window, cx| view.set_pref_int(key, value, cx)),
                    ),
            );
        }
        let keywords: Vec<&str> = std::iter::once(key)
            .chain(options.iter().map(|(_, display)| display.as_str()))
            .collect();
        self.pref_row_with_keywords(&keywords, label, sub, segments.into_any_element())
    }

    /// "Appearance" section. Themes are shown as a row of chips; clicking applies immediately and
    /// saves to settings.json. Applying (propagating to all views) needs the shell's apply_theme, so
    /// raise [`SettingsViewEvent::SelectTheme`].
    fn appearance_section(&self, settings: &Settings, cx: &mut Context<Self>) -> Div {
        let theme = self.theme.clone();
        let (user_font_size, agent_font_size) = settings.agent_font_sizes();
        let accent = self.accent;
        let current = settings.theme.as_str();
        let mut chips = div().flex().flex_wrap().gap(px(4.));
        for (index, (display, source)) in self.themes.iter().enumerate() {
            // settings.json stores the id for built-ins (e.g. mycoder-dark) and the display name
            // for bundled/user themes. resolve accepts either, so match both when checking which is
            // selected.
            let selected = current == display.as_ref()
                || matches!(source, theme_core::ThemeSource::BuiltIn(id) if current == *id);
            let source = source.clone();
            chips = chips.child(
                div()
                    .id(("theme-chip", index))
                    .px(px(9.))
                    .py(px(3.))
                    .rounded(px(5.))
                    .text_size(px(11.5))
                    .when(selected, |element| {
                        element.bg(accent.alpha(0.16)).text_color(accent)
                    })
                    .when(!selected, |element| {
                        element
                            .text_color(theme.fg2)
                            .cursor_pointer()
                            .hover(|style| style.bg(theme.bg3).text_color(theme.fg0))
                    })
                    .child(display.clone())
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |_, _, _window, cx| {
                            cx.emit(SettingsViewEvent::SelectTheme(source.clone()))
                        }),
                    ),
            );
        }
        let open_json = div()
            .id("open-settings-json")
            .px(px(8.))
            .py(px(3.))
            .rounded(px(5.))
            .border_1()
            .border_color(theme.border)
            .text_size(px(11.))
            .text_color(theme.fg1)
            .cursor_pointer()
            .hover(|style| style.bg(theme.bg3).text_color(theme.fg0))
            .child(SharedString::from(i18n::t!("settings.open_json_button")))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|_, _, _window, cx| cx.emit(SettingsViewEvent::OpenSettingsJson)),
            )
            .into_any_element();
        div()
            .flex()
            .flex_col()
            .gap(px(6.))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(3.))
                    .child(
                        div()
                            .text_size(px(13.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.fg1)
                            .child(SharedString::from(i18n::t!("settings.appearance_heading"))),
                    )
                    // While searching, the results pane shows the page name, so omit the page
                    // heading (O27).
                    .when(self.searching(), |heading| heading.hidden()),
            )
            // There is one chip per theme, so they won't fit in a right column. Use a two-tier
            // container. Below the chips, put "Customize Colors" for editing the selected theme's
            // colors one by one (hidden while searching).
            .child(
                self.pref_stack(
                    i18n::t!("settings.theme_label"),
                    None,
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(10.))
                        .child(chips)
                        .when(!self.searching(), |element| {
                            element.child(self.theme_details(settings, cx))
                        })
                        .into_any_element(),
                ),
            )
            // Fonts (O27): choose from installed fonts. Empty = bundled default (the terminal uses
            // the code font).
            .child(self.font_row(
                "ui_font_family",
                i18n::t!("settings.font_ui"),
                &settings.ui_font_family,
                i18n::t!("settings.font_default"),
                cx,
            ))
            .child(self.font_row(
                "code_font_family",
                i18n::t!("settings.font_code"),
                &settings.code_font_family,
                i18n::t!("settings.font_default"),
                cx,
            ))
            .child(self.font_row(
                "terminal_font_family",
                i18n::t!("settings.font_terminal"),
                &settings.terminal_font_family,
                i18n::t!("settings.font_terminal_default"),
                cx,
            ))
            .child(self.stepper_row(
                "agent_user_font_size",
                i18n::t!("settings.pref_agent_user_font_size"),
                f64::from(user_font_size),
                8.0,
                32.0,
                1.0,
                false,
                cx,
            ))
            .child(self.stepper_row(
                "agent_font_size",
                i18n::t!("settings.pref_agent_font_size"),
                f64::from(agent_font_size),
                8.0,
                32.0,
                1.0,
                false,
                cx,
            ))
            // Row density (O27): row height of the Explorer, pickers, search results, and Fleet
            // tasks.
            .child(self.segmented_row_with(
                "density",
                i18n::t!("settings.density_label"),
                None,
                &[
                    ("compact", i18n::t!("settings.density_compact")),
                    ("cozy", i18n::t!("settings.density_cozy")),
                ],
                match settings.density {
                    Density::Compact => "compact",
                    Density::Cozy => "cozy",
                },
                false,
                cx,
            ))
            .child(self.pref_row(i18n::t!("settings.open_json"), None, open_json))
    }

    /// One font row (O27): the subtitle shows the current font (or a default description if empty);
    /// on the right are "Choose..." (the shell's picker) and "Reset to Default" (only when a setting
    /// is present).
    fn font_row(
        &self,
        key: &'static str,
        label: String,
        current: &str,
        default_sub: String,
        cx: &mut Context<Self>,
    ) -> Div {
        let theme = self.theme.clone();
        let small_button = |id: String, label: String| {
            div()
                .id(SharedString::from(id))
                .px(px(8.))
                .py(px(3.))
                .rounded(px(5.))
                .border_1()
                .border_color(theme.border)
                .text_size(px(11.))
                .text_color(theme.fg1)
                .cursor_pointer()
                .hover(|style| style.bg(theme.bg3).text_color(theme.fg0))
                .child(SharedString::from(label))
        };
        let current = current.trim().to_string();
        let control = div()
            .flex()
            .items_center()
            .gap(px(6.))
            .child(
                small_button(format!("font-pick-{key}"), i18n::t!("settings.font_pick"))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |_, _, _window, cx| {
                            cx.emit(SettingsViewEvent::PickFont { key })
                        }),
                    ),
            )
            .when(!current.is_empty(), |row| {
                row.child(
                    small_button(format!("font-reset-{key}"), i18n::t!("settings.font_reset"))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |view, _, _window, cx| {
                                let result = set_user_value(
                                    cx,
                                    key,
                                    serde_json::Value::String(String::new()),
                                );
                                view.report_save(result, cx);
                                cx.notify();
                            }),
                        ),
                )
            })
            .into_any_element();
        let sub = if current.is_empty() {
            default_sub
        } else {
            current
        };
        self.pref_row_with_keywords(&[key, "font"], label, Some(sub), control)
    }

    // ── AI Agents (the "AI Agents" page; list in agents_page) ────────────────────────

    /// Default permission mode (O16): a choice of "Agent Default" / "Proceed Without Asking (Yolo)"
    /// plus a list of modes remembered from pill selections (press to forget). Choosing one clears
    /// all remembered modes and aligns them at once.
    fn permission_default_rows(&self, settings: &Settings, cx: &mut Context<Self>) -> Div {
        let theme = self.theme.clone();
        let bypass = settings.agent_permission_default == "bypass";
        let chip = |id: &'static str, label: String, chosen: bool| {
            div()
                .id(id)
                .flex_none()
                .whitespace_nowrap()
                .px(px(8.))
                .h(px(22.))
                .flex()
                .items_center()
                .rounded(px(5.))
                .text_size(px(11.))
                .cursor_pointer()
                .when(chosen, |chip| chip.bg(theme.bg3).text_color(theme.fg0))
                .when(!chosen, |chip| {
                    chip.border_1()
                        .border_color(theme.border)
                        .text_color(theme.fg1)
                        .hover(|style| style.text_color(theme.fg0))
                })
                .child(SharedString::from(label))
        };
        let choices = div()
            .flex()
            .gap(px(4.))
            .child(
                chip(
                    "permission-default-agent",
                    i18n::t!("settings.permission_default_agent"),
                    !bypass,
                )
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|view, _, _window, cx| {
                        view.choose_permission_default("default", cx)
                    }),
                ),
            )
            .child(
                chip(
                    "permission-default-bypass",
                    i18n::t!("settings.permission_default_bypass"),
                    bypass,
                )
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|view, _, _window, cx| {
                        view.choose_permission_default("bypass", cx)
                    }),
                ),
            );
        let mut rows = div().flex().flex_col().gap(px(6.)).child(self.pref_row(
            i18n::t!("settings.permission_default"),
            Some(i18n::t!("settings.permission_default_sub")),
            choices.into_any_element(),
        ));
        // Also list memories for added agents (H1, H2), remembered by id.
        let remembered: Vec<(usize, SharedString, String, String)> = agent_catalog(cx)
            .agents()
            .iter()
            .enumerate()
            .filter_map(|(index, agent)| {
                let mode = settings
                    .agent_config_defaults
                    .get(agent.id())?
                    .get("mode")
                    .filter(|mode| !mode.is_empty())?;
                Some((
                    index,
                    SharedString::from(agent.id().to_string()),
                    agent.label().to_string(),
                    mode.clone(),
                ))
            })
            .collect();
        if !remembered.is_empty() {
            let mut line =
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(4.))
                    .pl(px(12.))
                    .child(div().text_size(px(10.5)).text_color(theme.fg2).child(
                        SharedString::from(i18n::t!("settings.permission_remembered")),
                    ));
            for (index, agent_id, label, mode) in remembered {
                line = line.child(
                    div()
                        .id(("permission-forget", index))
                        .flex()
                        .items_center()
                        .gap(px(5.))
                        .px(px(8.))
                        .h(px(20.))
                        .rounded(px(5.))
                        .border_1()
                        .border_color(theme.border)
                        .text_size(px(11.))
                        .text_color(theme.fg1)
                        .cursor_pointer()
                        .hover(|style| style.bg(theme.bg3).text_color(theme.fg0))
                        .child(SharedString::from(format!("{label} · {mode}")))
                        .child(div().text_color(theme.fg2).child("✕"))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |view, _, _window, cx| {
                                view.forget_remembered_mode(&agent_id, cx)
                            }),
                        ),
                );
            }
            rows = rows.child(line);
        }
        rows
    }

    fn choose_permission_default(&mut self, value: &str, cx: &mut Context<Self>) {
        let result = set_permission_default(cx, value);
        self.report_save(result, cx);
        cx.notify();
    }

    fn forget_remembered_mode(&mut self, agent_id: &str, cx: &mut Context<Self>) {
        let result = forget_agent_config_default(cx, agent_id, "mode");
        self.report_save(result, cx);
        cx.notify();
    }

    // ── Page container (left nav + page pane) ─────────────────────────────────────

    /// A nav row was pressed. **Page selection is not persisted** ([`SettingsPage`]).
    /// For development (offscreen checks): open a specified page, e.g. `"prefs"` / `"mcp"` /
    /// `"agents"`.
    #[cfg(debug_assertions)]
    pub fn debug_select_page(&mut self, page: &str, cx: &mut Context<Self>) {
        let page = match page {
            "prefs" => SettingsPage::Preferences,
            "connections" => SettingsPage::Connections,
            "mcp" => SettingsPage::Mcp,
            "appearance" => SettingsPage::Appearance,
            _ => SettingsPage::Agents,
        };
        self.select_page(page, cx);
    }

    fn select_page(&mut self, page: SettingsPage, cx: &mut Context<Self>) {
        if self.page != page {
            self.page = page;
            cx.notify();
        }
    }

    /// Section heading (bold label + subtitle), the counterpart that uses the same key as the nav
    /// label.
    fn section_heading(&self, title: String, sub: Option<String>) -> Div {
        let theme = self.theme.clone();
        div()
            .flex()
            .flex_col()
            .gap(px(3.))
            .child(
                div()
                    .text_size(px(13.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.fg1)
                    .child(SharedString::from(title)),
            )
            .when_some(sub, |element, sub| {
                element.child(
                    div()
                        .text_size(px(11.5))
                        .text_color(theme.fg2)
                        .child(SharedString::from(sub)),
                )
            })
    }

    /// Left nav (table of contents for pages). **Does not scroll**, so your location is always
    /// visible (UI-SPEC §12).
    fn nav_column(&self, cx: &mut Context<Self>) -> Div {
        let theme = self.theme.clone();
        let accent = self.accent;
        let enabled = self
            .mcp_servers
            .iter()
            .filter(|server| server.enabled)
            .count();
        let mut column = div()
            .flex()
            .flex_col()
            .gap(px(2.))
            .flex_none()
            .w(px(184.))
            .h_full()
            .px(px(12.))
            .py(px(24.))
            .border_r_1()
            .border_color(theme.border)
            .child(
                div()
                    .px(px(8.))
                    .pb(px(10.))
                    .text_size(px(18.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.fg0)
                    .child(SharedString::from(i18n::t!("settings.title"))),
            )
            .child(self.search_box(cx));
        let searching = self.searching();
        for (index, page) in SettingsPage::ALL.iter().enumerate() {
            let page = *page;
            let selected = !searching && self.page == page;
            // Only MCP gets an "enabled/total" suffix, so its state is visible without opening it.
            let badge = (page == SettingsPage::Mcp)
                .then(|| {
                    let (connected, connectors_on) = self.connector_counts(&get(cx));
                    let total = self.mcp_servers.len() + connected;
                    (total > 0).then(|| format!("{}/{total}", enabled + connectors_on))
                })
                .flatten();
            column = column.child(
                div()
                    .id(("settings-nav", index))
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .h(px(30.))
                    .px(px(8.))
                    .rounded(px(6.))
                    .text_size(px(12.5))
                    // Keep a transparent 2px line even when unselected so text doesn't shift when
                    // selected.
                    .border_l_2()
                    .border_color(if selected {
                        accent
                    } else {
                        gpui::transparent_black()
                    })
                    .when(selected, |element| {
                        element.bg(theme.bg3).text_color(theme.fg0)
                    })
                    .when(!selected, |element| {
                        element
                            .text_color(theme.fg1)
                            .cursor_pointer()
                            .hover(|style| style.bg(theme.bg3).text_color(theme.fg0))
                    })
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(SharedString::from(i18n::t!(page.heading_key()))),
                    )
                    .when_some(badge, |element, badge| {
                        element.child(
                            div()
                                .flex_shrink_0()
                                .text_size(px(11.))
                                .text_color(theme.fg2)
                                .child(SharedString::from(badge)),
                        )
                    })
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |view, _, _window, cx| view.open_page(page, cx)),
                    ),
            );
        }
        column
    }

    /// Search field at the top of the nav (O27). Typing turns the right pane into matching settings
    /// across all pages; ✕ clears it.
    fn search_box(&self, cx: &mut Context<Self>) -> Div {
        let theme = self.theme.clone();
        let blank = self.search_query.is_empty();
        div()
            .flex()
            .items_center()
            .gap(px(6.))
            .mb(px(8.))
            .h(px(28.))
            .px(px(8.))
            .rounded(px(6.))
            .bg(theme.bg2)
            .border_1()
            .border_color(theme.border)
            .text_size(px(12.))
            .child(div().flex_none().text_color(theme.fg2).child("⌕"))
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_w_0()
                    // Without a height it collapses to one row and the text disappears (same as the
                    // transcript search field).
                    .h(px(18.))
                    .child(self.search.clone())
                    .when(blank, |field| {
                        field.child(
                            div()
                                .absolute()
                                .top(px(0.))
                                .left(px(1.))
                                .text_color(theme.fg2)
                                .child(SharedString::from(i18n::t!("settings.search_placeholder"))),
                        )
                    }),
            )
            .when(!blank, |row| {
                row.child(
                    div()
                        .id("settings-search-clear")
                        .flex_none()
                        .text_size(px(11.))
                        .text_color(theme.fg2)
                        .cursor_pointer()
                        .hover(|style| style.text_color(theme.fg0))
                        .child("✕")
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|view, _, _window, cx| view.clear_search(cx)),
                        ),
                )
            })
    }

    /// Contents of the selected page. One page = one section (only the Agents page also includes
    /// the `mycodercli` command and Skills).
    fn page_body(&self, page: SettingsPage, settings: &Settings, cx: &mut Context<Self>) -> Div {
        match page {
            SettingsPage::Agents => div()
                .flex()
                .flex_col()
                .gap(px(14.))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(10.))
                        .child(self.section_heading(i18n::t!("settings.agents_heading"), None))
                        .child(self.agents_list(settings, true, cx))
                        // Add from the whole registry (H2). Not shown during onboarding.
                        .child(self.add_agent_row(cx))
                        .child(self.permission_default_rows(settings, cx)),
                )
                // Place the `mycodercli` command right after the installation items (agent CLIs).
                // Unsupported on Windows through the W phase, so hide the whole section there.
                .when(cli_shim::supported(), |element| {
                    element.child(self.cli_section(cx))
                })
                // Instruction files agents read (SKILL.md). After `mycodercli`, the order is "teach
                // mycoder to the agent".
                .child(self.skills_section(cx)),
            SettingsPage::Connections => self.connections_section(settings, cx),
            SettingsPage::Mcp => self.mcp_section(cx),
            SettingsPage::Appearance => self.appearance_section(settings, cx),
            SettingsPage::Preferences => self.preferences_section(settings, cx),
        }
    }

    /// Search result groups (O27): in nav order, the matching pages, their contents (for pages
    /// matched row by row), and match counts. Row-matched pages show the real rows (so you can switch
    /// right there); non-matching rows are already removed from the layout. Other pages are matched
    /// by name and subtitle, with no contents shown.
    fn search_sections(
        &self,
        settings: &Settings,
        cx: &mut Context<Self>,
    ) -> Vec<(SettingsPage, Option<Div>, usize)> {
        let mut sections = Vec::new();
        for page in SettingsPage::ALL {
            if page.searches_rows() {
                self.search_hits.set(0);
                let body = self.page_body(page, settings, cx);
                let hits = self.search_hits.get();
                if hits > 0 {
                    sections.push((page, Some(body), hits));
                }
            } else {
                let heading = i18n::t!(page.heading_key());
                let sub = page.sub_key().map(|key| i18n::t!(key)).unwrap_or_default();
                if search_matches(&self.search_query, &[&heading, &sub]) {
                    sections.push((page, None, 1));
                }
            }
        }
        sections
    }

    /// Right pane while searching: match count → per page "page name ›" (click to open that page)
    /// plus matching rows.
    fn search_results(&self, settings: &Settings, cx: &mut Context<Self>) -> Div {
        let theme = self.theme.clone();
        let sections = self.search_sections(settings, cx);
        let total: usize = sections.iter().map(|(_, _, hits)| hits).sum();
        let mut results = div().flex().flex_col().gap(px(18.)).child(
            div()
                .text_size(px(11.5))
                .text_color(theme.fg2)
                .child(SharedString::from(if total == 0 {
                    i18n::t!("settings.search_none")
                } else {
                    i18n::t!("settings.search_count", "count" => total)
                })),
        );
        for (index, (page, body, _)) in sections.into_iter().enumerate() {
            let link = div()
                .id(("settings-search-page", index))
                .flex()
                .items_center()
                .gap(px(4.))
                .text_size(px(13.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme.fg1)
                .cursor_pointer()
                .hover(|style| style.text_color(theme.fg0))
                .child(SharedString::from(i18n::t!(page.heading_key())))
                .child(div().text_color(theme.fg2).child("›"))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |view, _, _window, cx| view.open_page(page, cx)),
                );
            results = results.child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .child(link)
                    .children(body),
            );
        }
        results
    }

    // ── MCP servers (tools handed to ACP sessions) ────────────────────────────────

    /// Save one server's on/off state and reload the list (takes effect in the next thread session
    /// opened).
    fn toggle_mcp_server(&mut self, name: String, enabled: bool, cx: &mut Context<Self>) {
        let result = set_mcp_enabled(cx, &name, enabled);
        self.report_save(result, cx);
        self.mcp_servers = mcp_servers(cx);
        cx.notify();
    }

    /// "MCP Servers" section. Lists servers written in mycoder's settings alongside servers
    /// **discovered** in other tools' configs (Codex CLI / Claude Code / Cursor), with toggles to
    /// enable them.
    ///
    /// ACP leaves "which MCP servers to connect to" up to the client, so only those turned on here
    /// are visible to the agent (the agent's own config file doesn't appear in the session).
    /// Discovered servers default to off so we never start a subprocess or connect to a billable
    /// remote server based on someone else's config.
    fn mcp_section(&self, cx: &mut Context<Self>) -> Div {
        let theme = self.theme.clone();
        let total = self.mcp_servers.len();
        let enabled_count = self
            .mcp_servers
            .iter()
            .filter(|server| server.enabled)
            .count();
        // claude.ai account connectors enter Claude threads without going through mycoder's list
        // (the sole exception to "only pass what is selected here"). So make them switchable at the
        // very top of this page.
        let settings = get(cx).clone();
        let connectors = settings.claude_ai_connectors;
        let chat_connectors = settings.chat.connectors;
        let connector_services = self.connectors_section(&settings, cx);
        let mut rows = div().flex().flex_col().gap(px(6.));
        let mut shown = 0usize;
        for (index, server) in self.mcp_servers.iter().enumerate() {
            if !self.mcp_row_visible(server) {
                continue;
            }
            shown += 1;
            let name = server.name.clone();
            let enabled = server.enabled;
            let source = mcp_source_label(server.source);
            let control = self
                .switch(("mcp-server", index), enabled)
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |view, _, _window, cx| {
                        view.toggle_mcp_server(name.clone(), !enabled, cx)
                    }),
                )
                .into_any_element();
            rows = rows.child(self.pref_row(
                server.name.clone(),
                Some(format!("{source} · {}", server.transport.summary())),
                control,
            ));
        }
        // "No servers at all" (show how to register one) is different from "filter matched
        // nothing", so use different wording.
        if total == 0 || shown == 0 {
            let message = if total == 0 {
                i18n::t!("settings.mcp_empty")
            } else {
                i18n::t!("settings.mcp_filtered_empty")
            };
            rows = rows.child(
                div()
                    .px(px(12.))
                    .py(px(9.))
                    .rounded(px(8.))
                    .bg(theme.bg2)
                    .border_1()
                    .border_color(theme.border)
                    .text_size(px(11.5))
                    .text_color(theme.fg2)
                    .child(SharedString::from(message)),
            );
        }
        div()
            .flex()
            .flex_col()
            .gap(px(6.))
            .child(self.section_heading(
                i18n::t!("settings.connectors_heading"),
                Some(i18n::t!("settings.connectors_sub")),
            ))
            // claude.ai connectors are **not a server list** (they are a switch for things that
            // arrive without going through mycoder's settings), so keep them outside the count,
            // filter, and list below.
            .child(
                self.pref_row_with_keywords(
                    &["chat.connectors", "gmail"],
                    i18n::t!("settings.connectors_chat"),
                    Some(i18n::t!("settings.connectors_chat_sub")),
                    self.switch(("chat-connectors", 0), chat_connectors)
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |view, _, _window, cx| {
                                let result = set_nested_user_value(
                                    cx,
                                    "chat",
                                    "connectors",
                                    serde_json::Value::Bool(!chat_connectors),
                                );
                                view.report_save(result, cx);
                                cx.notify();
                            }),
                        )
                        .into_any_element(),
                ),
            )
            .child(self.toggle_row(
                "claude_ai_connectors",
                0,
                i18n::t!("settings.connectors_editor"),
                Some(i18n::t!("settings.connectors_editor_sub")),
                connectors,
                cx,
            ))
            .child(connector_services)
            .child(
                div()
                    .mt(px(6.))
                    .text_size(px(12.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.fg1)
                    .child(SharedString::from(i18n::t!("settings.mcp_heading"))),
            )
            // Show the count and filters only when there is at least one item (controls on an empty
            // screen just clutter it).
            .when(total > 0, |element| {
                element.child(self.mcp_filter_bar(total, enabled_count, cx))
            })
            .child(rows)
            .child(
                // Notes use fg2 (color is only for identification, UI-SPEC §1; don't make this
                // accent).
                div()
                    .px(px(12.))
                    .text_size(px(10.5))
                    .text_color(theme.fg2)
                    .child(SharedString::from(i18n::t!("settings.mcp_note"))),
            )
    }

    /// Whether a row passes the filters (source / enabled only).
    fn mcp_row_visible(&self, server: &acp_client::mcp::McpServerConfig) -> bool {
        self.mcp_filter_source
            .is_none_or(|source| source == server.source)
            && (!self.mcp_filter_enabled_only || server.enabled)
    }

    fn set_mcp_filter_source(
        &mut self,
        source: Option<acp_client::mcp::McpSource>,
        cx: &mut Context<Self>,
    ) {
        self.mcp_filter_source = source;
        cx.notify();
    }

    fn toggle_mcp_filter_enabled_only(&mut self, cx: &mut Context<Self>) {
        self.mcp_filter_enabled_only = !self.mcp_filter_enabled_only;
        cx.notify();
    }

    /// "M of N enabled" plus filter chips. Only sources that actually have at least one item get a
    /// chip (don't show chips that do nothing when pressed).
    fn mcp_filter_bar(&self, total: usize, enabled_count: usize, cx: &mut Context<Self>) -> Div {
        let theme = self.theme.clone();
        let mut chips = div().flex().flex_wrap().items_center().gap(px(4.)).child(
            self.filter_chip(
                ("mcp-filter", 0),
                i18n::t!("settings.mcp_filter_all"),
                self.mcp_filter_source.is_none(),
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|view, _, _window, cx| view.set_mcp_filter_source(None, cx)),
            ),
        );
        for (index, source) in MCP_SOURCES.iter().enumerate() {
            let source = *source;
            if !self
                .mcp_servers
                .iter()
                .any(|server| server.source == source)
            {
                continue;
            }
            chips = chips.child(
                self.filter_chip(
                    ("mcp-filter", index + 1),
                    mcp_source_label(source),
                    self.mcp_filter_source == Some(source),
                )
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |view, _, _window, cx| {
                        view.set_mcp_filter_source(Some(source), cx)
                    }),
                ),
            );
        }
        chips = chips.child(
            self.filter_chip(
                ("mcp-filter", MCP_SOURCES.len() + 1),
                i18n::t!("settings.mcp_filter_enabled"),
                self.mcp_filter_enabled_only,
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|view, _, _window, cx| view.toggle_mcp_filter_enabled_only(cx)),
            ),
        );
        div()
            .flex()
            .flex_col()
            .gap(px(6.))
            .px(px(12.))
            .child(
                div()
                    .text_size(px(11.))
                    .text_color(theme.fg2)
                    .child(SharedString::from(i18n::t!(
                        "settings.mcp_count",
                        "total" => total,
                        "enabled" => enabled_count,
                    ))),
            )
            .child(chips)
    }

    /// Filter chip (selected = accent-dim; same styling as the Appearance theme chips).
    fn filter_chip(
        &self,
        id: (&'static str, usize),
        label: String,
        selected: bool,
    ) -> Stateful<Div> {
        let theme = self.theme.clone();
        let accent = self.accent;
        div()
            .id(id)
            .px(px(9.))
            .py(px(3.))
            .rounded(px(5.))
            .text_size(px(11.5))
            .cursor_pointer()
            .when(selected, |element| {
                element.bg(accent.alpha(0.16)).text_color(accent)
            })
            .when(!selected, |element| {
                element
                    .text_color(theme.fg2)
                    .hover(|style| style.bg(theme.bg3).text_color(theme.fg0))
            })
            .child(SharedString::from(label))
    }

    /// "Behavior & Editor" section (settings.json is the truth; this is just the control surface).
    fn preferences_section(&self, settings: &Settings, cx: &mut Context<Self>) -> Div {
        let theme = self.theme.clone();
        div()
            .flex()
            .flex_col()
            .gap(px(6.))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(3.))
                    .child(
                        div()
                            .text_size(px(13.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.fg1)
                            .child(SharedString::from(i18n::t!("settings.prefs_heading"))),
                    )
                    .when(self.searching(), |heading| heading.hidden()),
            )
            .child(self.toggle_row(
                "submit_on_enter",
                0,
                i18n::t!("settings.pref_submit_on_enter"),
                Some(i18n::t!("settings.pref_submit_on_enter_sub")),
                settings.submit_on_enter,
                cx,
            ))
            .child(self.toggle_row(
                "soft_wrap",
                1,
                i18n::t!("settings.pref_soft_wrap"),
                Some(i18n::t!("settings.pref_soft_wrap_sub")),
                settings.soft_wrap,
                cx,
            ))
            .child(self.toggle_row(
                "format_on_save",
                2,
                i18n::t!("settings.pref_format_on_save"),
                None,
                settings.format_on_save,
                cx,
            ))
            // Preview tabs (O26). Value is `preview_tabs` in settings.json.
            .child(self.toggle_row(
                "preview_tabs",
                8,
                i18n::t!("settings.pref_preview_tabs"),
                Some(i18n::t!("settings.pref_preview_tabs_sub")),
                settings.preview_tabs,
                cx,
            ))
            // Auto save (O26). Value is `auto_save` in settings.json.
            .child(self.segmented_row_with(
                "auto_save",
                i18n::t!("settings.pref_auto_save"),
                None,
                &[
                    ("off", i18n::t!("settings.auto_save_off")),
                    ("focus_change", i18n::t!("settings.auto_save_focus_change")),
                    ("after_delay", i18n::t!("settings.auto_save_after_delay")),
                ],
                &settings.auto_save,
                false,
                cx,
            ))
            .child(self.toggle_row(
                "agent_auto_name",
                3,
                i18n::t!("settings.pref_agent_auto_name"),
                None,
                settings.agent_auto_name,
                cx,
            ))
            .child(self.toggle_row(
                "agent_prewarm",
                6,
                i18n::t!("settings.pref_agent_prewarm"),
                Some(i18n::t!("settings.pref_agent_prewarm_sub")),
                settings.agent_prewarm,
                cx,
            ))
            .child(self.toggle_row(
                "update_check",
                7,
                i18n::t!("settings.pref_update_check"),
                Some(i18n::t!("settings.pref_update_check_sub")),
                settings.update_check,
                cx,
            ))
            .child(self.toggle_row(
                "reduce_motion",
                5,
                i18n::t!("settings.pref_reduce_motion"),
                None,
                settings.reduce_motion,
                cx,
            ))
            .child(self.stepper_row(
                "font_size",
                i18n::t!("settings.pref_font_size"),
                settings.font_size as f64,
                8.0,
                32.0,
                1.0,
                false,
                cx,
            ))
            .child(self.stepper_row(
                "tab_size",
                i18n::t!("settings.pref_tab_size"),
                settings.tab_size as f64,
                1.0,
                16.0,
                1.0,
                true,
                cx,
            ))
            // Terminal appearance (O25). Values are the `terminal_*` keys in settings.json (fonts
            // live only in JSON).
            .child(self.stepper_row(
                "terminal_font_size",
                i18n::t!("settings.pref_terminal_font_size"),
                f64::from(settings.terminal_font_size),
                // Use the same range as terminal_view's rounding (8–32). Keep it in step with the
                // editor's font size too.
                8.0,
                32.0,
                1.0,
                false,
                cx,
            ))
            .child(self.number_choice_row(
                "terminal_scrollback",
                i18n::t!("settings.pref_terminal_scrollback"),
                None,
                &[
                    (
                        1_000,
                        i18n::t!("settings.terminal_scrollback_lines", "n" => "1,000"),
                    ),
                    (
                        10_000,
                        i18n::t!("settings.terminal_scrollback_lines", "n" => "10,000"),
                    ),
                    (
                        50_000,
                        i18n::t!("settings.terminal_scrollback_lines", "n" => "50,000"),
                    ),
                    (
                        100_000,
                        i18n::t!("settings.terminal_scrollback_lines", "n" => "100,000"),
                    ),
                ],
                i64::try_from(settings.terminal_scrollback).unwrap_or(i64::MAX),
                cx,
            ))
            .child(self.segmented_row_with(
                "terminal_cursor",
                i18n::t!("settings.pref_terminal_cursor"),
                None,
                &[
                    ("block", i18n::t!("settings.terminal_cursor_block")),
                    ("bar", i18n::t!("settings.terminal_cursor_bar")),
                    ("underline", i18n::t!("settings.terminal_cursor_underline")),
                ],
                &settings.terminal_cursor,
                false,
                cx,
            ))
            .child(self.terminal_color_scheme_row(settings, cx))
            .child(self.terminal_shell_row(settings, cx))
            // Floating terminal (⌃`) appearance and behavior (O25).
            .child(self.stepper_row(
                "terminal_float_opacity",
                i18n::t!("settings.pref_terminal_float_opacity"),
                settings.terminal_float_opacity.clamp(0.3, 1.0),
                0.3,
                1.0,
                0.1,
                false,
                cx,
            ))
            .child(self.toggle_row(
                "terminal_float_auto_hide",
                8,
                i18n::t!("settings.pref_terminal_float_auto_hide"),
                Some(i18n::t!("settings.pref_terminal_float_auto_hide_sub")),
                settings.terminal_float_auto_hide,
                cx,
            ))
            .child(self.ghostty_import_row(cx))
            .child(self.segmented_row_with(
                "sound_done",
                i18n::t!("settings.pref_sound_done"),
                None,
                &sound_options(),
                &settings.sound_done,
                true,
                cx,
            ))
            .child(self.segmented_row_with(
                "sound_waiting",
                i18n::t!("settings.pref_sound_waiting"),
                None,
                &sound_options(),
                &settings.sound_waiting,
                true,
                cx,
            ))
            // Notification sound volume (O13). Zero means silent.
            .child(self.stepper_row(
                "sound_volume",
                i18n::t!("settings.pref_sound_volume"),
                settings.sound_volume as f64,
                0.0,
                100.0,
                10.0,
                true,
                cx,
            ))
            .child(self.toggle_row(
                "system_notifications",
                7,
                i18n::t!("settings.pref_system_notifications"),
                Some(i18n::t!("settings.pref_system_notifications_sub")),
                settings.system_notifications,
                cx,
            ))
            // Confirm on ⌘Q / closing the last window (O4). Value is `confirm_quit` in settings.json.
            .child(self.segmented_row_with(
                "confirm_quit",
                i18n::t!("settings.pref_confirm_quit"),
                Some(i18n::t!("settings.pref_confirm_quit_sub")),
                &[
                    ("running", i18n::t!("settings.confirm_quit_running")),
                    ("never", i18n::t!("settings.confirm_quit_never")),
                ],
                &settings.confirm_quit,
                false,
                cx,
            ))
            // Prevent sleep while an agent is working (O13). Value is `keep_awake` in settings.json.
            // Only show on OSes with a way to do this (mac's caffeinate / Windows'
            // SetThreadExecutionState).
            .when(
                cfg!(any(target_os = "macos", target_os = "windows")),
                |group| {
                    group.child(self.segmented_row_with(
                        "keep_awake",
                        i18n::t!("settings.pref_keep_awake"),
                        None,
                        &[
                            ("working", i18n::t!("settings.keep_awake_working")),
                            ("off", i18n::t!("settings.keep_awake_off")),
                        ],
                        &settings.keep_awake,
                        false,
                        cx,
                    ))
                },
            )
            .child(self.segmented_row(
                "work_tabs_position",
                i18n::t!("settings.pref_tabs_position"),
                &[
                    ("top", i18n::t!("settings.tabs_position_top")),
                    ("left", i18n::t!("settings.tabs_position_left")),
                ],
                &settings.work_tabs_position,
                cx,
            ))
            .child(self.stepper_row_with_sub(
                "agent_idle_stop_minutes",
                i18n::t!("settings.pref_agent_idle_stop"),
                i18n::t!("settings.pref_agent_idle_stop_sub"),
                settings.agent_idle_stop_minutes as f64,
                0.0,
                240.0,
                5.0,
                cx,
            ))
            // Permission for `mycodercli terminal send` (typing into a terminal from the CLI).
            // Off by default (sent text is executed as-is). The `mycodercli` section is hidden on
            // OSes where the shim can't be installed, but sending uses IPC, so keep this here on
            // every OS.
            .child(self.toggle_row(
                "allow_terminal_send",
                7,
                i18n::t!("settings.pref_allow_terminal_send"),
                Some(i18n::t!("settings.pref_allow_terminal_send_sub")),
                settings.allow_terminal_send,
                cx,
            ))
            .child(self.chat_group(settings, cx))
            .child(self.oneshot_helpers_group(settings, cx))
    }

    /// Fractional stepper with a subtitle. `stepper_row` can't have one, so use this only for
    /// settings that need an explanation.
    #[allow(clippy::too_many_arguments)]
    fn stepper_row_with_sub(
        &self,
        key: &'static str,
        label: String,
        sub: String,
        value: f64,
        min: f64,
        max: f64,
        step: f64,
        cx: &mut Context<Self>,
    ) -> Div {
        let control = div()
            .flex()
            .items_center()
            .gap(px(6.))
            .child(self.stepper_button(key, (key, 0), "−", (value - step).max(min), true, cx))
            .child(
                div()
                    .min_w(px(28.))
                    .text_size(px(12.5))
                    .text_color(self.theme.fg0)
                    .child(SharedString::from(format!("{}", value as i64))),
            )
            .child(self.stepper_button(key, (key, 1), "+", (value + step).min(max), true, cx))
            .into_any_element();
        self.pref_row_with_keywords(&[key], label, Some(sub), control)
    }

    /// Chat mode settings (`docs/CHAT.md` §2.2 / §4.1): storage location, auto-stop, custom
    /// instructions.
    fn chat_group(&self, settings: &Settings, cx: &mut Context<Self>) -> Div {
        let theme = self.theme.clone();
        let small_button = |id: &'static str, label: String| {
            div()
                .id(id)
                .px(px(8.))
                .py(px(3.))
                .rounded(px(5.))
                .border_1()
                .border_color(theme.border)
                .text_size(px(11.))
                .text_color(theme.fg1)
                .cursor_pointer()
                .hover(|style| style.bg(theme.bg3).text_color(theme.fg0))
                .child(SharedString::from(label))
        };
        let directory = settings.chat.directory.trim().to_string();
        let directory_control = div()
            .flex()
            .items_center()
            .gap(px(6.))
            .child(
                small_button(
                    "chat-directory-pick",
                    i18n::t!("settings.chat_directory_pick"),
                )
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|view, _, _window, cx| view.pick_chat_directory(cx)),
                ),
            )
            .when(!directory.is_empty(), |row| {
                row.child(
                    small_button(
                        "chat-directory-reset",
                        i18n::t!("settings.chat_directory_reset"),
                    )
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|view, _, _window, cx| {
                            let result = set_nested_user_value(
                                cx,
                                "chat",
                                "directory",
                                serde_json::Value::String(String::new()),
                            );
                            view.report_save(result, cx);
                            cx.notify();
                        }),
                    ),
                )
            })
            .into_any_element();
        let idle = settings.chat.idle_stop_minutes as f64;
        let idle_button = |id: (&'static str, usize), glyph: &'static str, target: f64| {
            div()
                .id(id)
                .size(px(22.))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(5.))
                .border_1()
                .border_color(theme.border)
                .text_size(px(13.))
                .text_color(theme.fg1)
                .cursor_pointer()
                .hover(|style| style.bg(theme.bg3).text_color(theme.fg0))
                .child(glyph)
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |view, _, _window, cx| {
                        let result = set_nested_user_value(
                            cx,
                            "chat",
                            "idle_stop_minutes",
                            serde_json::json!(target as i64),
                        );
                        view.report_save(result, cx);
                        cx.notify();
                    }),
                )
        };
        let idle_control = div()
            .flex()
            .items_center()
            .gap(px(6.))
            .child(idle_button(("chat-idle", 0), "−", (idle - 5.0).max(0.0)))
            .child(
                div()
                    .min_w(px(28.))
                    .text_size(px(12.5))
                    .text_color(theme.fg0)
                    .child(SharedString::from(format!("{}", idle as i64))),
            )
            .child(idle_button(("chat-idle", 1), "+", (idle + 5.0).min(240.0)))
            .into_any_element();
        let instructions = settings.chat.instructions.trim();
        let instructions_sub = if instructions.is_empty() {
            i18n::t!("settings.chat_instructions_none")
        } else {
            let head: String = instructions.chars().take(60).collect();
            if instructions.chars().count() > 60 {
                format!("{head}…")
            } else {
                head
            }
        };
        let instructions_control = small_button(
            "chat-instructions-edit",
            i18n::t!("settings.open_json_button"),
        )
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(|_, _, _window, cx| cx.emit(SettingsViewEvent::OpenSettingsJson)),
        )
        .into_any_element();
        // Build rows first (so the match count is known while searching). If none match, drop the
        // whole group (O27).
        let hits_before = self.search_hits.get();
        let rows = [
            self.pref_row(
                i18n::t!("settings.chat_directory"),
                Some(if directory.is_empty() {
                    i18n::t!("settings.chat_directory_default")
                } else {
                    directory.clone()
                }),
                directory_control,
            ),
            self.pref_row(
                i18n::t!("settings.chat_idle_stop"),
                Some(i18n::t!("settings.chat_idle_stop_sub")),
                idle_control,
            ),
            self.pref_row(
                i18n::t!("settings.chat_instructions"),
                Some(instructions_sub),
                instructions_control,
            ),
        ];
        let empty = self.searching() && self.search_hits.get() == hits_before;
        div()
            .flex()
            .flex_col()
            .gap(px(6.))
            .pt(px(14.))
            .child(
                div()
                    .px(px(2.))
                    .text_size(px(11.))
                    .font_weight(gpui::FontWeight::BOLD)
                    .text_color(theme.fg2)
                    .child(SharedString::from(i18n::t!("settings.chat_heading"))),
            )
            .children(rows)
            .when(empty, |group| group.hidden())
    }

    /// AI helpers use a per-agent one-shot shell template. Built-ins cover Claude Code, Codex and
    /// OpenCode; `oneshot_templates.<agent-id>` in settings.json replaces any of them (including
    /// custom agents), e.g. to pass `--model` or a faster command. The commit message follows
    /// Conventional Commits by default; `commit_message_prompt` in settings.json replaces it.
    fn oneshot_helpers_group(&self, settings: &Settings, cx: &mut Context<Self>) -> Div {
        let theme = self.theme.clone();
        let small_button = |id: &'static str, label: String| {
            div()
                .id(id)
                .px(px(8.))
                .py(px(3.))
                .rounded(px(5.))
                .border_1()
                .border_color(theme.border)
                .text_size(px(11.))
                .text_color(theme.fg1)
                .cursor_pointer()
                .hover(|style| style.bg(theme.bg3).text_color(theme.fg0))
                .child(SharedString::from(label))
        };
        let overridden: Vec<String> = settings.oneshot_templates.keys().cloned().collect();
        let sub = if overridden.is_empty() {
            i18n::t!("settings.oneshot_helpers_sub")
        } else {
            i18n::t!(
                "settings.oneshot_helpers_overridden",
                "agents" => overridden.join(", ")
            )
        };
        let hits_before = self.search_hits.get();
        let group = div()
            .flex()
            .flex_col()
            .gap(px(6.))
            .pt(px(14.))
            .child(
                div()
                    .px(px(2.))
                    .text_size(px(11.))
                    .font_weight(gpui::FontWeight::BOLD)
                    .text_color(theme.fg2)
                    .child(SharedString::from(i18n::t!(
                        "settings.oneshot_helpers_heading"
                    ))),
            )
            .child(
                self.pref_row_with_keywords(
                    &[
                        "oneshot_templates",
                        "commit_message_prompt",
                        "model",
                        "helper",
                        "commit",
                        "title",
                        "summary",
                    ],
                    i18n::t!("settings.oneshot_helpers_heading"),
                    Some(sub),
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .child(
                            small_button(
                                "oneshot-helpers-edit",
                                i18n::t!("settings.open_json_button"),
                            )
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|_, _, _window, cx| {
                                    cx.emit(SettingsViewEvent::OpenSettingsJson)
                                }),
                            ),
                        )
                        .when(!overridden.is_empty(), |row| {
                            row.child(
                                small_button(
                                    "oneshot-helpers-reset",
                                    i18n::t!("settings.oneshot_helpers_reset"),
                                )
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(move |view, _, _, cx| {
                                        for id in &overridden {
                                            view.report_save(
                                                set_oneshot_template(cx, id, None),
                                                cx,
                                            );
                                        }
                                        cx.notify();
                                    }),
                                ),
                            )
                        })
                        .into_any_element(),
                ),
            );
        let empty = self.searching() && self.search_hits.get() == hits_before;
        group.when(empty, |group| group.hidden())
    }

    /// Terminal color-scheme file (O25): "Choose..." / "Reset to Default". The subtitle shows the
    /// current filename (or a default description).
    fn terminal_color_scheme_row(&self, settings: &Settings, cx: &mut Context<Self>) -> Div {
        let theme = self.theme.clone();
        let small_button = |id: &'static str, label: String| {
            div()
                .id(id)
                .px(px(8.))
                .py(px(3.))
                .rounded(px(5.))
                .border_1()
                .border_color(theme.border)
                .text_size(px(11.))
                .text_color(theme.fg1)
                .cursor_pointer()
                .hover(|style| style.bg(theme.bg3).text_color(theme.fg0))
                .child(SharedString::from(label))
        };
        let current = settings.terminal_color_scheme.trim().to_string();
        let control = div()
            .flex()
            .items_center()
            .gap(px(6.))
            .child(
                small_button(
                    "terminal-color-scheme-pick",
                    i18n::t!("settings.terminal_color_scheme_pick"),
                )
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|view, _, _window, cx| view.pick_terminal_color_scheme(cx)),
                ),
            )
            .when(!current.is_empty(), |row| {
                row.child(
                    small_button(
                        "terminal-color-scheme-reset",
                        i18n::t!("settings.terminal_color_scheme_reset"),
                    )
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|view, _, _window, cx| {
                            let result = set_user_value(
                                cx,
                                "terminal_color_scheme",
                                serde_json::Value::String(String::new()),
                            );
                            view.report_save(result, cx);
                            cx.notify();
                        }),
                    ),
                )
            })
            .into_any_element();
        let sub = if current.is_empty() {
            i18n::t!("settings.terminal_color_scheme_default")
        } else {
            std::path::Path::new(&current)
                .file_name()
                .map(|name| name.to_string_lossy().to_string())
                .unwrap_or(current)
        };
        self.pref_row_with_keywords(
            &[
                "terminal_color_scheme",
                "ghostty",
                "iterm",
                "windows terminal",
            ],
            i18n::t!("settings.pref_terminal_color_scheme"),
            Some(sub),
            control,
        )
    }

    /// Import from Ghostty (O45, H14): copy Ghostty's font, size, cursor, and colors into the
    /// terminal settings.
    fn ghostty_import_row(&self, cx: &mut Context<Self>) -> Div {
        let theme = self.theme.clone();
        let control = div()
            .id("terminal-ghostty-import")
            .px(px(8.))
            .py(px(3.))
            .rounded(px(5.))
            .border_1()
            .border_color(theme.border)
            .text_size(px(11.))
            .text_color(theme.fg1)
            .cursor_pointer()
            .hover(|style| style.bg(theme.bg3).text_color(theme.fg0))
            .child(SharedString::from(i18n::t!("settings.ghostty_import")))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|view, _, _window, cx| view.import_ghostty(cx)),
            )
            .into_any_element();
        self.pref_row_with_keywords(
            &[
                "ghostty",
                "import",
                "terminal_font_family",
                "terminal_color_scheme",
            ],
            i18n::t!("settings.pref_ghostty_import"),
            Some(i18n::t!("settings.pref_ghostty_import_sub")),
            control,
        )
    }

    /// Read the Ghostty config and write only the values found there into the user's settings.json
    /// (O45, H14).
    fn import_ghostty(&mut self, cx: &mut Context<Self>) {
        let imported = settings_core::ghostty::read().map(|(_, imported)| imported);
        self.apply_ghostty_import(imported, cx);
    }

    /// Write everything read in one pass and report what was imported (`None` = no config found).
    fn apply_ghostty_import(
        &mut self,
        imported: Option<settings_core::ghostty::GhosttyTerminal>,
        cx: &mut Context<Self>,
    ) {
        let Some(imported) = imported else {
            cx.emit(SettingsViewEvent::Notice(
                i18n::t!("settings.ghostty_not_found").into(),
            ));
            return;
        };
        let mut values = Vec::new();
        let mut items = Vec::new();
        if let Some(family) = imported.font_family {
            values.push(("terminal_font_family", serde_json::Value::String(family)));
            items.push(i18n::t!("settings.ghostty_item_font"));
        }
        if let Some(size) = imported.font_size {
            values.push(("terminal_font_size", serde_json::json!(size)));
            items.push(i18n::t!("settings.ghostty_item_size"));
        }
        if let Some(cursor) = imported.cursor {
            values.push((
                "terminal_cursor",
                serde_json::Value::String(cursor.to_string()),
            ));
            items.push(i18n::t!("settings.ghostty_item_cursor"));
        }
        if let Some(scheme) = imported.color_scheme {
            values.push((
                "terminal_color_scheme",
                serde_json::Value::String(scheme.display().to_string()),
            ));
            items.push(i18n::t!("settings.ghostty_item_colors"));
        }
        if values.is_empty() {
            cx.emit(SettingsViewEvent::Notice(
                i18n::t!("settings.ghostty_nothing").into(),
            ));
            return;
        }
        match set_user_values(cx, values) {
            Ok(()) => cx.emit(SettingsViewEvent::Notice(
                i18n::t!("settings.ghostty_imported", "items" => items.join("·")).into(),
            )),
            Err(error) => cx.emit(SettingsViewEvent::SaveFailed(save_failure_message(&error))),
        }
        cx.notify();
    }

    /// Local terminal shell (O25): "Choose..." (shell's picker) / "Reset to Default". The subtitle
    /// shows the current shell.
    fn terminal_shell_row(&self, settings: &Settings, cx: &mut Context<Self>) -> Div {
        let theme = self.theme.clone();
        let small_button = |id: &'static str, label: String| {
            div()
                .id(id)
                .px(px(8.))
                .py(px(3.))
                .rounded(px(5.))
                .border_1()
                .border_color(theme.border)
                .text_size(px(11.))
                .text_color(theme.fg1)
                .cursor_pointer()
                .hover(|style| style.bg(theme.bg3).text_color(theme.fg0))
                .child(SharedString::from(label))
        };
        let current = settings.terminal_shell.trim().to_string();
        let control = div()
            .flex()
            .items_center()
            .gap(px(6.))
            .child(
                small_button(
                    "terminal-shell-pick",
                    i18n::t!("settings.terminal_shell_pick"),
                )
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|_, _, _window, cx| cx.emit(SettingsViewEvent::PickShell)),
                ),
            )
            .when(!current.is_empty(), |row| {
                row.child(
                    small_button(
                        "terminal-shell-reset",
                        i18n::t!("settings.terminal_shell_reset"),
                    )
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|view, _, _window, cx| {
                            let result = set_user_value(
                                cx,
                                "terminal_shell",
                                serde_json::Value::String(String::new()),
                            );
                            view.report_save(result, cx);
                            cx.notify();
                        }),
                    ),
                )
            })
            .into_any_element();
        let sub = if current.is_empty() {
            i18n::t!("settings.terminal_shell_default")
        } else {
            current
        };
        self.pref_row_with_keywords(
            &["terminal_shell", "shell", "zsh", "bash", "fish", "pwsh"],
            i18n::t!("settings.pref_terminal_shell"),
            Some(sub),
            control,
        )
    }

    /// Choose a terminal color-scheme file (Ghostty theme, Windows Terminal JSON, or `.itermcolors`).
    fn pick_terminal_color_scheme(&mut self, cx: &mut Context<Self>) {
        let receiver = cx.prompt_for_paths(gpui::PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(SharedString::from(i18n::t!(
                "settings.terminal_color_scheme_pick"
            ))),
        });
        cx.spawn(async move |view, cx| {
            let Ok(Ok(Some(paths))) = receiver.await else {
                return;
            };
            let Some(path) = paths.into_iter().next() else {
                return;
            };
            let updated = view.update(cx, |view, cx| {
                let result = set_user_value(
                    cx,
                    "terminal_color_scheme",
                    serde_json::Value::String(path.display().to_string()),
                );
                view.report_save(result, cx);
                cx.notify();
            });
            if let Err(error) = updated {
                eprintln!("could not save terminal colors: {error:#}");
            }
        })
        .detach();
    }

    /// Choose the chat storage folder with a folder picker. Don't move existing chats (only newly
    /// created chats use the new location).
    fn pick_chat_directory(&mut self, cx: &mut Context<Self>) {
        let receiver = cx.prompt_for_paths(gpui::PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some(SharedString::from(i18n::t!("settings.chat_directory_pick"))),
        });
        cx.spawn(async move |view, cx| {
            if let Ok(Ok(Some(paths))) = receiver.await {
                if let Some(path) = paths.into_iter().next() {
                    let _ = view.update(cx, |view, cx| {
                        let result = set_nested_user_value(
                            cx,
                            "chat",
                            "directory",
                            serde_json::Value::String(path.display().to_string()),
                        );
                        view.report_save(result, cx);
                        cx.notify();
                    });
                }
            }
        })
        .detach();
    }
}

/// Notification-sound segment (bundled cat meow → system sound → off). Both rows (Done and
/// Awaiting Input) use the same order, so a different sound can be assigned to each cue. Sounds with
/// no label show their id verbatim (so adding a new sound doesn't make it unselectable while waiting
/// for translations).
/// Value of `captain_agent` after pressing the Captain button. The same agent while appointed =
/// dismiss (`null`); anything else = appoint that agent (switching from another Captain is also one
/// press).
fn next_captain_value(label: &str, current: Option<&str>) -> serde_json::Value {
    if current == Some(label) {
        serde_json::Value::Null
    } else {
        serde_json::Value::String(label.to_string())
    }
}

/// Value written when pressing ± on a numeric setting (−, +). Snap to the step grid (from 12.5,
/// − gives 12 and + gives 13; a value already on the grid moves by one step). Never goes outside the
/// range.
fn stepper_targets(value: f64, min: f64, max: f64, step: f64) -> (f64, f64) {
    let decrease = (((value - step) / step).ceil() * step).max(min);
    let increase = (((value + step) / step).floor() * step).min(max);
    (decrease, increase)
}

fn sound_options() -> Vec<(&'static str, String)> {
    let mut options: Vec<(&'static str, String)> = settings_core::SOUND_VOICES
        .iter()
        .map(|voice| {
            let label = match *voice {
                "nya" => i18n::t!("settings.sound_nya"),
                "nyaan" => i18n::t!("settings.sound_nyaan"),
                "mew" => i18n::t!("settings.sound_mew"),
                other => other.to_string(),
            };
            (*voice, label)
        })
        .collect();
    options.push(("system", i18n::t!("settings.sound_system")));
    options.push(("off", i18n::t!("settings.sound_off")));
    options
}

impl EventEmitter<SettingsViewEvent> for SettingsView {}

impl Render for SettingsView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // Kick the vendor CLI probe scheduled at open time exactly once, now that we have actually
        // been drawn.
        if self.availability_pending {
            self.probe_availability(cx);
        }
        // Check once, the first time "Connectors" is shown (don't launch claude every time settings
        // open).
        if self.page == SettingsPage::Mcp {
            self.ensure_connectors(cx);
        }
        let theme = self.theme.clone();
        let settings = get(cx);
        let onboarding = !settings.onboarded;
        // On first launch, don't show the frame (nav): we want top-to-bottom reading, so keep it to
        // a single scroll (UI-SPEC §12).
        if onboarding {
            let body = self.onboarding_body(&settings, cx);
            return div()
                .id("settings-scroll")
                .size_full()
                .overflow_y_scroll()
                .bg(theme.bg1)
                .child(
                    div()
                        .flex()
                        .justify_center()
                        .px(px(28.))
                        .py(px(24.))
                        .child(body),
                );
        }

        // Two panes: left = non-scrolling nav column, right = scrolling surface for the single
        // selected page. Even as settings grow, you only add one nav row and it never grows
        // vertically without bound (UI-SPEC §12).
        let pane = div()
            .id("settings-pane")
            .relative()
            .size_full()
            .flex()
            .bg(theme.bg1)
            // The workspace focuses this when opened. Only while focus is here can keys scroll the
            // right page (the keymap's `Settings` context).
            .key_context("Settings")
            .track_focus(&self.focus_handle);
        let pane = ui::on_scroll_actions(pane, cx, |this: &Self| {
            ui::ScrollTarget::Div(this.page_scroll.clone())
        });
        pane.child(self.nav_column(cx))
            .child(
                // Wrap in `relative` and overlay an auto-hiding scrollbar on the right edge.
                div()
                    .relative()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .child(
                        div()
                            .id("settings-scroll")
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .overflow_y_scroll()
                            .track_scroll(&self.page_scroll)
                            .on_scroll(cx.listener(|_, _: &gpui::ScrollEvent, _, cx| cx.notify()))
                            .child(
                                div().flex().justify_center().px(px(28.)).py(px(24.)).child(
                                    div()
                                        .flex()
                                        .flex_col()
                                        .gap(px(14.))
                                        .w_full()
                                        .max_w(px(680.))
                                        .child(if self.searching() {
                                            self.search_results(&settings, cx)
                                        } else {
                                            self.page_body(self.page, &settings, cx)
                                        }),
                                ),
                            ),
                    )
                    .child(ui::scrollbar(
                        "settings-scrollbar",
                        ui::ScrollTarget::Div(self.page_scroll.clone()),
                        &self.page_scrollbar,
                        &theme,
                        window,
                    )),
            )
            .children(self.render_launch_editor(cx))
            .children(self.render_add_agent(&settings, cx))
            .children(self.render_connector_detail(&settings, cx))
            .children(self.render_connection_editor(cx))
    }
}

impl gpui::Focusable for SettingsView {
    fn focus_handle(&self, _: &App) -> gpui::FocusHandle {
        self.focus_handle.clone()
    }
}

/// Sources listed as filter chips (order: **mycoder settings, then the three discovery sources**).
const MCP_SOURCES: [acp_client::mcp::McpSource; 4] = [
    acp_client::mcp::McpSource::Mycoder,
    acp_client::mcp::McpSource::Codex,
    acp_client::mcp::McpSource::ClaudeCode,
    acp_client::mcp::McpSource::Cursor,
];

/// Display name of a source. List keys literally (assembling them dynamically hides forgotten
/// locale entries).
fn mcp_source_label(source: acp_client::mcp::McpSource) -> String {
    match source {
        acp_client::mcp::McpSource::Mycoder => i18n::t!("settings.mcp_source_mycoder"),
        acp_client::mcp::McpSource::Codex => i18n::t!("settings.mcp_source_codex"),
        acp_client::mcp::McpSource::ClaudeCode => i18n::t!("settings.mcp_source_claude"),
        acp_client::mcp::McpSource::Cursor => i18n::t!("settings.mcp_source_cursor"),
    }
}

/// Agent logo (a stock SVG in brand colors, or a rounded monogram if none). Fit in a 26px frame.
fn agent_logo(icon: Option<&'static str>, monogram: String, brand: u32) -> gpui::AnyElement {
    match icon {
        Some(path) => div()
            .flex_none()
            .size(px(26.))
            .flex()
            .items_center()
            .justify_center()
            .child(svg().path(path).size(px(20.)).text_color(gpui::rgb(brand)))
            .into_any_element(),
        None => div()
            .flex_none()
            .size(px(26.))
            .rounded(px(7.))
            .flex()
            .items_center()
            .justify_center()
            .bg(gpui::rgb(brand))
            .text_size(px(12.))
            .font_weight(FontWeight::BOLD)
            .text_color(gpui::white())
            .child(SharedString::from(monogram))
            .into_any_element(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// O16: enable/disable agents (preserving order, and removing on reset) and look them up by
    /// display name. **All are off by default** (2026-10-19).
    #[test]
    fn agents_are_turned_off_and_on_by_id() {
        let catalog = agent_catalog_for(&Settings::default());
        assert!(
            !label_enabled_in(&Settings::default(), &catalog, "Claude Code"),
            "off by default"
        );
        let on = toggled_enabled_agents(&["grok".to_string()], "kimi");
        assert_eq!(on, vec!["grok".to_string(), "kimi".to_string()]);
        assert_eq!(
            toggled_enabled_agents(&on, "grok"),
            vec!["kimi".to_string()]
        );
        let mut settings = Settings {
            enabled_agents: on,
            ..Settings::default()
        };
        let catalog = agent_catalog_for(&settings);
        assert!(label_enabled_in(&settings, &catalog, "Kimi CLI"));
        assert!(!label_enabled_in(&settings, &catalog, "Codex"));
        assert!(
            label_enabled_in(&settings, &catalog, "Someone Else"),
            "don't exclude names not in the catalog"
        );
        // Added agents (H1) are also enabled/disabled by id (look up the id from the display name).
        settings.agent_servers.insert(
            "dsh".to_string(),
            settings_core::AgentServerSetting::Custom {
                name: Some("DeepSeek Harness".to_string()),
                command: "dsh-acp".to_string(),
                args: Vec::new(),
                env: Default::default(),
            },
        );
        let catalog = agent_catalog_for(&settings);
        assert!(!label_enabled_in(&settings, &catalog, "DeepSeek Harness"));
        settings.enabled_agents.push("dsh".to_string());
        assert!(label_enabled_in(&settings, &catalog, "DeepSeek Harness"));
    }

    #[test]
    fn account_login_quotes_the_folder_for_the_shell() {
        assert_eq!(
            account_login_command(
                "CLAUDE_CONFIG_DIR",
                Path::new("/Users/me/Library/Application Support/mycoder/accounts/claude/account-2"),
                "claude auth login"
            ),
            "CLAUDE_CONFIG_DIR='/Users/me/Library/Application Support/mycoder/accounts/claude/account-2' claude auth login"
        );
        assert_eq!(
            account_login_command("CODEX_HOME", Path::new("/tmp/it's"), "codex login"),
            "CODEX_HOME='/tmp/it'\\''s' codex login",
            "close and escape the single quote, then reopen it"
        );
    }

    #[test]
    fn steppers_snap_to_their_step() {
        assert_eq!(
            stepper_targets(12.5, 8.0, 32.0, 1.0),
            (12.0, 13.0),
            "snap off-grid values to the step"
        );
        assert_eq!(stepper_targets(13.0, 8.0, 32.0, 1.0), (12.0, 14.0));
        assert_eq!(
            stepper_targets(8.0, 8.0, 32.0, 1.0),
            (8.0, 9.0),
            "don't go below the lower bound"
        );
        assert_eq!(stepper_targets(32.0, 8.0, 32.0, 1.0), (31.0, 32.0));
        assert_eq!(stepper_targets(40.0, 0.0, 100.0, 10.0), (30.0, 50.0));
    }

    #[test]
    fn search_needs_every_word_somewhere() {
        let haystacks = ["auto save", "save after stopping editing", "auto_save"];
        assert!(search_matches("save", &haystacks));
        assert!(search_matches("AUTO", &haystacks), "ignore case");
        assert!(
            search_matches("auto stopping", &haystacks),
            "each word may be in any field"
        );
        assert!(
            !search_matches("auto font", &haystacks),
            "all words are required"
        );
        assert!(
            !search_matches("   ", &haystacks),
            "whitespace alone is not a search"
        );
    }

    /// Settings search (O27): for row-matched pages, count only matching rows and omit pages with no
    /// matches. Other pages are matched by page name. Opening a page clears the search.
    #[gpui::test]
    fn search_lists_matching_settings_across_pages(cx: &mut gpui::TestAppContext) {
        let path = std::env::temp_dir().join(format!(
            "mycoder-settings-search-{}.json",
            std::process::id()
        ));
        std::fs::write(&path, r#"{ "onboarded": true }"#).expect("seed");
        cx.update(|cx| init(Some(path.clone()), None, cx));
        let (view, cx) = cx.add_window_view(|_window, cx| {
            let mut view = SettingsView::new(Theme::dark(), gpui::red(), cx);
            // Don't probe a real CLI during render.
            view.availability_pending = false;
            view
        });
        let search = |query: &str, cx: &mut gpui::VisualTestContext| {
            view.update(cx, |view, cx| {
                view.search
                    .update(cx, |search, cx| search.set_plain_text(query, cx))
            });
            cx.run_until_parked();
            view.update(cx, |view, cx| {
                let settings = get(cx);
                view.search_sections(&settings, cx)
                    .into_iter()
                    .map(|(page, _, hits)| (page, hits))
                    .collect::<Vec<_>>()
            })
        };
        assert_eq!(
            search("preview_tabs", cx),
            vec![(SettingsPage::Preferences, 1)],
            "also match settings.json keys; omit non-matching pages"
        );
        assert_eq!(
            search("tab_size preview", cx),
            Vec::new(),
            "all words are required"
        );
        assert!(
            search("MCP", cx).contains(&(SettingsPage::Mcp, 1)),
            "pages without rows are matched by page name"
        );
        view.update(cx, |view, cx| {
            assert!(view.searching());
            view.open_page(SettingsPage::Mcp, cx);
            assert!(!view.searching(), "opening a page clears the search");
            assert_eq!(view.page, SettingsPage::Mcp);
            assert!(view.search.read(cx).plain_text().is_empty());
        });
        std::fs::remove_file(&path).ok();
    }

    /// O16: on the agent page, toggle agents on/off, change the permission default, and forget
    /// remembered modes. Must render in any state (no layout panic).
    #[gpui::test]
    fn the_agents_page_turns_agents_off_and_sets_the_permission_default(
        cx: &mut gpui::TestAppContext,
    ) {
        let path = std::env::temp_dir().join(format!(
            "mycoder-settings-agents-{}.json",
            std::process::id()
        ));
        std::fs::write(
            &path,
            r#"{ "onboarded": true,
                "agent_config_defaults": { "claude": { "mode": "plan" }, "qwen": { "mode": "yolo" } } }"#,
        )
        .expect("seed");
        cx.update(|cx| init(Some(path.clone()), None, cx));
        let (view, cx) = cx.add_window_view(|_window, cx| {
            let mut view = SettingsView::new(Theme::dark(), gpui::red(), cx);
            view.availability_pending = false;
            view
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        view.update(cx, |view, cx| {
            view.toggle_agent_enabled("kimi", cx);
            assert_eq!(get(cx).enabled_agents, vec!["kimi".to_string()]);
            // Enabling schedules a login check (a real CLI); not triggered in tests.
            view.availability_pending = false;
            view.forget_remembered_mode("qwen", cx);
            assert!(!get(cx).agent_config_defaults.contains_key("qwen"));
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        view.update(cx, |view, cx| {
            view.availability_pending = false;
            view.choose_permission_default("bypass", cx);
            let settings = get(cx);
            assert_eq!(settings.agent_permission_default, "bypass");
            assert!(
                settings.agent_config_defaults.is_empty(),
                "choosing one clears all remembered modes"
            );
            view.toggle_agent_enabled("kimi", cx);
            assert!(get(cx).enabled_agents.is_empty(), "can be restored");
            view.availability_pending = false;
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        std::fs::remove_file(&path).ok();
    }

    /// O16: write a launch override from the UI (env vars only → custom command → restore default).
    #[gpui::test]
    fn the_launch_override_is_written_from_the_agents_page(cx: &mut gpui::TestAppContext) {
        let path = std::env::temp_dir().join(format!(
            "mycoder-settings-launch-{}.json",
            std::process::id()
        ));
        std::fs::write(&path, r#"{ "onboarded": true }"#).expect("seed");
        cx.update(|cx| init(Some(path.clone()), None, cx));
        let (view, cx) = cx.add_window_view(|_window, cx| {
            let mut view = SettingsView::new(Theme::dark(), gpui::red(), cx);
            view.availability_pending = false;
            view
        });
        let set =
            |view: &mut SettingsView, which: &str, text: &str, cx: &mut Context<SettingsView>| {
                let editor = view.launch_editor.as_ref().expect("is open");
                let field = match which {
                    "command" => editor.command.clone(),
                    "args" => editor.args.clone(),
                    _ => editor.env.clone(),
                };
                field.update(cx, |field, cx| field.set_plain_text(text, cx));
            };
        view.update_in(cx, |view, window, cx| {
            view.open_launch_editor("codex".into(), "Codex".into(), window, cx);
            set(view, "env", "CODEX_HOME=/opt/codex", cx);
            view.save_launch_editor(cx);
            assert!(view.launch_editor.is_none(), "closes after saving");
            assert_eq!(
                get(cx).agent_servers.get("codex"),
                Some(&settings_core::AgentServerSetting::Registry {
                    name: None,
                    env: [("CODEX_HOME".to_string(), "/opt/codex".to_string())].into()
                })
            );

            view.open_launch_editor("codex".into(), "Codex".into(), window, cx);
            assert_eq!(
                view.launch_editor
                    .as_ref()
                    .map(|editor| editor.env.read(cx).plain_text()),
                Some("CODEX_HOME=/opt/codex".to_string()),
                "opens with the current value in the field"
            );
            view.set_launch_custom(true, cx);
            view.save_launch_editor(cx);
            assert!(
                view.launch_editor
                    .as_ref()
                    .is_some_and(|editor| editor.error.is_some()),
                "don't write if the command is empty"
            );
            set(view, "command", "codex-acp", cx);
            set(view, "args", "--verbose\n\n--color never", cx);
            view.save_launch_editor(cx);
            match get(cx).agent_servers.get("codex") {
                Some(settings_core::AgentServerSetting::Custom { command, args, .. }) => {
                    assert_eq!(command, "codex-acp");
                    assert_eq!(
                        args,
                        &vec!["--verbose".to_string(), "--color never".to_string()]
                    );
                }
                other => panic!("did not become a custom command: {other:?}"),
            }
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        view.update(cx, |view, cx| {
            view.reset_agent_launch("codex", cx);
            assert!(
                !get(cx).agent_servers.contains_key("codex"),
                "restores the default"
            );
        });
        std::fs::remove_file(&path).ok();
    }

    /// H1: writing a new id to `agent_servers` in settings.json adds it to the lists (pill,
    /// side-by-side comparison, settings rows). The name survives launch overrides and disappears
    /// on "Remove". The default agent can't be removed.
    #[gpui::test]
    fn a_custom_agent_is_listed_edited_and_removed(cx: &mut gpui::TestAppContext) {
        let path = std::env::temp_dir().join(format!(
            "mycoder-settings-custom-agent-{}.json",
            std::process::id()
        ));
        std::fs::write(
            &path,
            r#"{ "onboarded": true, "enabled_agents": ["dsh"],
                "agent_servers": {
                    "dsh": { "name": "DeepSeek Harness", "command": "definitely-not-dsh-acp",
                             "env": { "DEEPSEEK_MODEL": "v4" } },
                    "codex": { "type": "registry", "env": { "CODEX_HOME": "/x" } }
                } }"#,
        )
        .expect("seed");
        cx.update(|cx| init(Some(path.clone()), None, cx));
        cx.update(|cx| {
            let catalog = agent_catalog(cx);
            assert_eq!(
                catalog
                    .customs()
                    .iter()
                    .map(|custom| custom.label.as_str())
                    .collect::<Vec<_>>(),
                vec!["DeepSeek Harness"],
                "the built-in id (codex) keeps its override and adds no list entry"
            );
            assert!(selectable_agent_labels(cx)
                .iter()
                .any(|label| label.as_ref() == "DeepSeek Harness"));
            assert_eq!(
                agent_by_label(cx, "DeepSeek Harness").map(|agent| agent.id().to_string()),
                Some("dsh".to_string())
            );
        });
        let binaries = std::env::temp_dir().join(format!(
            "mycoder-settings-custom-agent-binaries-{}",
            std::process::id()
        ));
        let (view, cx) = cx.add_window_view(|_window, cx| {
            let mut view = SettingsView::new(Theme::dark(), gpui::red(), cx);
            view.availability_pending = false;
            // Removal also targets the temp folder (never touching the real data location).
            view.agent_binary_root = Some(binaries.clone());
            view
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        view.update_in(cx, |view, window, cx| {
            // Disabling removes it from the selectable list (remembered by id).
            view.toggle_agent_enabled("dsh", cx);
            assert!(get(cx).enabled_agents.is_empty());
            assert!(!selectable_agent_labels(cx)
                .iter()
                .any(|label| label.as_ref() == "DeepSeek Harness"));
            view.toggle_agent_enabled("dsh", cx);
            // Re-enabling schedules a login check (a real CLI); not triggered in tests.
            view.availability_pending = false;

            // The name survives changing the launch command. Custom commands have no "add env var"
            // form.
            view.open_launch_editor("dsh".into(), "DeepSeek Harness".into(), window, cx);
            let editor = view.launch_editor.as_ref().expect("is open");
            assert!(editor.custom && !editor.registry_allowed && !editor.builtin);
            let args = editor.args.clone();
            args.update(cx, |field, cx| field.set_plain_text("--stdio", cx));
            view.save_launch_editor(cx);
            assert_eq!(
                get(cx).agent_servers.get("dsh"),
                Some(&settings_core::AgentServerSetting::Custom {
                    name: Some("DeepSeek Harness".to_string()),
                    command: "definitely-not-dsh-acp".to_string(),
                    args: vec!["--stdio".to_string()],
                    env: [("DEEPSEEK_MODEL".to_string(), "v4".to_string())].into(),
                })
            );

            // Former defaults and Captains can also be removed; the default goes back to auto and
            // the Captain is dismissed.
            view.set_default_agent("DeepSeek Harness", cx);
            view.toggle_captain("DeepSeek Harness", None, cx);
            assert_eq!(get(cx).captain_agent.as_deref(), Some("DeepSeek Harness"));
            assert!(!default_agent_is_automatic(&get(cx), &agent_catalog(cx)));
            view.remove_custom_agent("dsh", cx);
            assert!(!get(cx).agent_servers.contains_key("dsh"), "removes it");
            assert_eq!(get(cx).captain_agent, None, "dismisses the Captain");
            assert!(
                default_agent_is_automatic(&get(cx), &agent_catalog(cx)),
                "a default not in the list falls back to auto"
            );
            assert!(agent_catalog(cx).customs().is_empty());
            assert!(
                get(cx).agent_servers.contains_key("codex"),
                "don't touch the override"
            );
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        std::fs::remove_file(&path).ok();
    }

    /// #38 H2: enabling/disabling round-trips through `enabled_agents` in settings.json (the same
    /// after re-reading the written file). Disabled agents are hidden from the composer. **Even the
    /// last one and the default agent can be removed** (all off = no AI features; no refusal toast,
    /// 2026-10-09).
    #[gpui::test]
    fn enabled_agents_round_trip_and_every_agent_can_be_turned_off(cx: &mut gpui::TestAppContext) {
        let path = std::env::temp_dir().join(format!(
            "mycoder-settings-last-agent-{}.json",
            std::process::id()
        ));
        std::fs::write(
            &path,
            r#"{ "onboarded": true, "default_agent": "DeepSeek Harness",
                "enabled_agents": ["dsh"],
                "agent_servers": {
                    "dsh": { "name": "DeepSeek Harness", "command": "definitely-not-dsh-acp" } } }"#,
        )
        .expect("seed");
        cx.update(|cx| init(Some(path.clone()), None, cx));
        let (view, cx) = cx.add_window_view(|_window, cx| {
            let mut view = SettingsView::new(Theme::dark(), gpui::red(), cx);
            view.availability_pending = false;
            view
        });
        let refusals = std::rc::Rc::new(std::cell::RefCell::new(Vec::<String>::new()));
        let record = refusals.clone();
        let _subscription = cx.update(|_window, cx| {
            cx.subscribe(&view, move |_, event: &SettingsViewEvent, _| {
                if let SettingsViewEvent::SaveFailed(message) = event {
                    record.borrow_mut().push(message.to_string());
                }
            })
        });
        let on_disk = |path: &Path| {
            SettingsStore::load(Some(path), None)
                .settings()
                .enabled_agents
                .clone()
        };
        view.update(cx, |view, cx| {
            // Only dsh is enabled, and it is the default. Even that can be disabled.
            assert_eq!(
                default_agent(cx).map(|agent| agent.id().to_string()),
                Some("dsh".to_string())
            );
            view.toggle_agent_enabled("dsh", cx);
            assert!(get(cx).enabled_agents.is_empty());
            assert!(
                on_disk(&path).is_empty(),
                "same after writing to the file and re-reading"
            );
            assert_eq!(default_agent(cx), None, "all off = no default agent");
            assert!(
                !selectable_agent_labels(cx)
                    .iter()
                    .any(|label| label.as_ref() == "DeepSeek Harness"),
                "don't show disabled agents in the composer"
            );
            assert_eq!(
                get(cx).default_agent,
                "DeepSeek Harness",
                "don't overwrite a human-chosen default (re-enabling restores it as default)"
            );

            view.toggle_agent_enabled("dsh", cx);
            view.availability_pending = false;
            assert_eq!(on_disk(&path), vec!["dsh".to_string()], "can be restored");
            assert_eq!(
                default_agent(cx).map(|agent| agent.id().to_string()),
                Some("dsh".to_string()),
                "re-enabling restores the human-chosen default"
            );
        });
        assert!(refusals.borrow().is_empty(), "doesn't refuse");
        std::fs::remove_file(&path).ok();
    }

    /// Default-agent resolution: use a human-chosen default if it is still enabled; if empty or
    /// disabled, pick among enabled agents in the order OpenCode (the preset, when its login is
    /// verified) → verified-login built-ins → added agents → OpenCode → first enabled. None if
    /// everything is off. Disabling the Captain dismisses it.
    #[test]
    fn the_default_agent_follows_the_switches() {
        let id = |agent: Option<acp_client::Agent>| agent.map(|agent| agent.id().to_string());
        let mut settings = Settings::default();
        assert_eq!(
            settings.default_agent, "",
            "the built-in default is automatic (nothing is mandatory)"
        );
        let catalog = agent_catalog_for(&settings);
        assert_eq!(
            resolve_default_agent(&settings, &catalog, &["Codex"]),
            None,
            "all off = no default agent (until one is installed and enabled)"
        );
        settings.enabled_agents = acp_client::AGENTS
            .iter()
            .map(|agent| agent.id.to_string())
            .collect();
        assert!(default_agent_is_automatic(&settings, &catalog));
        assert_eq!(
            id(resolve_default_agent(&settings, &catalog, &[])),
            Some("opencode".to_string()),
            "with nothing verified, the preset (OpenCode) is chosen"
        );
        assert_eq!(
            id(resolve_default_agent(&settings, &catalog, &["Codex"])),
            Some("codex".to_string()),
            "with only Codex installed, use Codex"
        );
        assert_eq!(
            id(resolve_default_agent(
                &settings,
                &catalog,
                &["Claude Code", "OpenCode"]
            )),
            Some("opencode".to_string()),
            "the preset wins among verified-login built-ins"
        );

        settings.default_agent = "Codex".to_string();
        assert!(!default_agent_is_automatic(&settings, &catalog));
        assert_eq!(
            id(resolve_default_agent(&settings, &catalog, &["Claude Code"])),
            Some("codex".to_string()),
            "a human-chosen default doesn't change with login status"
        );

        settings.enabled_agents.retain(|id| id != "codex");
        assert!(default_agent_is_automatic(&settings, &catalog));
        assert_eq!(
            id(resolve_default_agent(
                &settings,
                &catalog,
                &["Codex", "Kimi CLI"]
            )),
            Some("kimi".to_string()),
            "skip a disabled default and choose from the enabled ones"
        );

        settings.enabled_agents.clear();
        assert_eq!(resolve_default_agent(&settings, &catalog, &["Codex"]), None);

        settings.captain_agent = Some("Codex".to_string());
        assert!(releases_captain(&settings, &catalog, "codex"));
        assert!(!releases_captain(&settings, &catalog, "claude"));
    }

    /// #38 H2: the AI Agents page infers status from adapter versions on PATH, login traces, and
    /// npx cache versions. Verified-login results for built-ins are used only for cases that traces
    /// alone can't decide.
    #[gpui::test]
    fn the_agents_page_assesses_agents_from_facts(cx: &mut gpui::TestAppContext) {
        let path = std::env::temp_dir().join(format!(
            "mycoder-settings-agent-hosts-{}.json",
            std::process::id()
        ));
        std::fs::write(
            &path,
            r#"{ "onboarded": true, "enabled_agents": ["claude", "codex", "dsh", "pi-acp"],
                "agent_servers": {
                    "pi-acp": { "type": "registry", "name": "pi ACP" },
                    "dsh": { "name": "DeepSeek Harness", "command": "dsh-acp", "args": ["--acp"] } } }"#,
        )
        .expect("seed");
        cx.update(|cx| init(Some(path.clone()), None, cx));
        let registry = acp_client::registry::parse(
            r#"{"version":"1.0.0","agents":[
              {"id":"claude-acp","name":"Claude Agent","version":"0.84.0","description":"",
               "distribution":{"npx":{"package":"@agentclientprotocol/claude-agent-acp@0.84.0"}}},
              {"id":"codex-acp","name":"Codex","version":"2.1.0","description":"",
               "distribution":{"npx":{"package":"@agentclientprotocol/codex-acp@2.1.0"}}},
              {"id":"pi-acp","name":"pi ACP","version":"0.0.34","description":"",
               "distribution":{"npx":{"package":"pi-acp@0.0.34"}}}
            ]}"#,
        )
        .expect("can read the fixture");
        let (view, cx) = cx.add_window_view(|_window, cx| {
            let mut view = SettingsView::new(Theme::dark(), gpui::red(), cx);
            view.availability_pending = false;
            view
        });
        view.update(cx, |view, cx| {
            view.registry = Some(std::sync::Arc::new(registry.clone()));
            let mut facts = acp_client::readiness::HostFacts::default();
            for name in [
                "node",
                "npx",
                "claude",
                "codex",
                "claude-agent-acp",
                "opencode",
                "dsh-acp",
            ] {
                facts
                    .commands
                    .insert(name.to_string(), format!("/usr/local/bin/{name}"));
            }
            facts.command_packages.insert(
                "claude-agent-acp".to_string(),
                (
                    "@agentclientprotocol/claude-agent-acp".to_string(),
                    "0.70.2".to_string(),
                ),
            );
            facts.npm_versions.insert(
                "@agentclientprotocol/codex-acp".to_string(),
                ["1.13.1".to_string()].into_iter().collect(),
            );
            facts.npm_versions.insert(
                "pi-acp".to_string(),
                ["0.0.30".to_string()].into_iter().collect(),
            );
            facts
                .home_files
                .insert(".claude/.credentials.json".to_string());
            facts.env.insert("OPENAI_API_KEY".to_string());
            view.local_facts = Some(facts);
            // Claude can't be verified from traces alone (Unverified); Codex is authenticated
            // (Ready).
            view.auth_states[0] = acp_client::AgentAuthState::Configured;
            view.auth_states[1] = acp_client::AgentAuthState::Available;
            view.checking_agents = false;
            view.debug_expand_agent("codex", cx);
            assert_eq!(view.expanded_agent.as_deref(), Some("codex"));

            let catalog = agent_catalog(cx);
            let judge = |label: &str| {
                let agent = catalog.by_label(label).expect("is in the catalog");
                let login = agent.builtin().and_then(|kind| {
                    let index = acp_client::AGENTS
                        .iter()
                        .position(|known| known.id == kind.id)?;
                    view.auth_states.get(index).copied()
                });
                acp_client::readiness::assess(
                    &agent,
                    view.local_facts.as_ref().expect("facts are present"),
                    login,
                    None,
                    Some(&registry),
                )
            };
            let claude = judge("Claude Code");
            assert_eq!(
                claude.readiness,
                acp_client::readiness::Readiness::Unverified,
                "traces only (not verified)"
            );
            assert_eq!(
                agents_page::version_text(&claude.version),
                Some(i18n::t!(
                    "settings.agent_version_fetch",
                    "version" => "0.84.0"
                ))
            );
            assert_eq!(
                judge("Codex").readiness,
                acp_client::readiness::Readiness::Ready,
                "authenticated"
            );
            assert_eq!(
                agents_page::version_text(&judge("pi ACP").version),
                Some(i18n::t!(
                    "settings.agent_version_update",
                    "current" => "0.0.30",
                    "target" => "0.0.34"
                ))
            );
            assert_eq!(
                judge("DeepSeek Harness").readiness,
                acp_client::readiness::Readiness::Ready
            );
            view.debug_expand_agent("claude", cx);
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        std::fs::remove_file(&path).ok();
    }

    /// Removing (H2-b): removing an added agent deletes its dropped binary
    /// (`external_agents/binary/<id>`). Re-read settings.json just before deletion and skip it if
    /// the same id is still written there (rewritten by another writer). The repository's
    /// `.mycoder/settings.json` `agent_servers` is not read (issue #38 H3), so an id there is unused
    /// and is still deleted. The location is a temp folder (never touches the real data location).
    #[gpui::test]
    fn removing_an_added_agent_deletes_its_downloaded_binary(cx: &mut gpui::TestAppContext) {
        let root = std::env::temp_dir().join(format!(
            "mycoder-settings-remove-binary-{}",
            std::process::id()
        ));
        std::fs::remove_dir_all(&root).ok();
        let binaries = root.join("binary");
        let distribution = acp_client::registry::BinaryDistribution {
            archive: "https://example.invalid/agent".to_string(),
            cmd: "./agent".to_string(),
            args: Vec::new(),
            env: Default::default(),
            sha256: None,
        };
        for id in ["amp-acp", "vtcode"] {
            acp_client::deploy::BinaryTarget {
                id,
                version: "1.0.0",
                platform: "darwin-aarch64",
                distribution: &distribution,
            }
            .deploy_with(&binaries, |_url: &str, destination: &Path| {
                std::fs::write(destination, "#!/bin/sh\n")
                    .map_err(|error| acp_client::deploy::DeployError::Io(error.to_string()))
            })
            .expect("can place it");
        }
        let project = root.join("project");
        std::fs::create_dir_all(project.join(".mycoder")).expect("can create it");
        // The repository config also mentions vtcode (project-level agent_servers isn't read, so it
        // is unused).
        std::fs::write(
            project.join(".mycoder/settings.json"),
            r#"{ "agent_servers": { "vtcode": { "type": "registry", "name": "VT Code" } } }"#,
        )
        .expect("can write");
        let user = root.join("settings.json");
        std::fs::write(
            &user,
            r#"{ "onboarded": true, "agent_servers": {
                "amp-acp": { "type": "registry", "name": "Amp" },
                "vtcode": { "type": "registry", "name": "VT Code" } } }"#,
        )
        .expect("can write");
        cx.update(|cx| init(Some(user.clone()), Some(project.clone()), cx));
        let (view, cx) = cx.add_window_view(|_window, cx| {
            let mut view = SettingsView::new(Theme::dark(), gpui::red(), cx);
            view.availability_pending = false;
            view.agent_binary_root = Some(binaries.clone());
            view
        });
        view.update(cx, |view, cx| {
            view.remove_custom_agent("amp-acp", cx);
            // Still written in the settings.json re-read just before deletion (another writer
            // rewrote it).
            let user_path = cx
                .try_global::<SettingsGlobal>()
                .and_then(|global| global.user_path.clone())
                .expect("user settings");
            view.remove_custom_agent("vtcode", cx);
            settings_core::persist_agent_server(
                &user_path,
                "vtcode",
                Some(&settings_core::AgentServerSetting::Registry {
                    name: Some("VT Code".to_string()),
                    env: Default::default(),
                }),
            )
            .expect("can rewrite");
        });
        cx.run_until_parked();
        assert!(
            !binaries.join("amp-acp").exists(),
            "removing deletes the dropped binary"
        );
        assert!(
            binaries.join("vtcode/1.0.0/darwin-aarch64/agent").exists(),
            "don't delete an id rewritten just before deletion"
        );
        cx.update(|_window, cx| {
            assert!(!get(cx).agent_servers.contains_key("amp-acp"));
            let project_only = SettingsStore::load(None, Some(&project));
            assert!(
                project_only.settings().agent_servers.is_empty(),
                "don't read the repository's agent_servers"
            );
        });
        std::fs::remove_dir_all(&root).ok();
    }

    /// H2: "Add Agent" lists and searches the whole registry; adding writes
    /// `{"type": "registry", "name": ...}` to `agent_servers.<registry id>` in settings.json. Added
    /// agents appear in the lists. Registry entries for built-in agents can't be added as
    /// "built-in". The registry is a cached copy (tests pass local JSON; no network access).
    #[gpui::test]
    fn registry_agents_are_added_from_the_dialog(cx: &mut gpui::TestAppContext) {
        let path = std::env::temp_dir().join(format!(
            "mycoder-settings-add-agent-{}.json",
            std::process::id()
        ));
        std::fs::write(&path, r#"{ "onboarded": true }"#).expect("seed");
        cx.update(|cx| init(Some(path.clone()), None, cx));
        let registry = acp_client::registry::parse(
            r#"{"version":"1.0.0","agents":[
              {"id":"pi-acp","name":"pi ACP","version":"0.0.34","description":"ACP adapter for pi",
               "license":"MIT","distribution":{"npx":{"package":"pi-acp@0.0.34"}}},
              {"id":"amp-acp","name":"Amp","version":"0.9.0","description":"frontier coding agent",
               "distribution":{"binary":{"darwin-aarch64":{"archive":"https://example.invalid/a.tar.gz",
                                                           "cmd":"./amp-acp"}}}},
              {"id":"claude-acp","name":"Claude Agent","version":"0.81.0","description":"",
               "distribution":{"npx":{"package":"@agentclientprotocol/claude-agent-acp@0.81.0"}}}
            ]}"#,
        )
        .expect("can read the fixture");
        let (view, cx) = cx.add_window_view(|_window, cx| {
            let mut view = SettingsView::new(Theme::dark(), gpui::red(), cx);
            view.availability_pending = false;
            view
        });
        view.update_in(cx, |view, window, cx| {
            view.registry = Some(std::sync::Arc::new(registry.clone()));
            view.open_add_agent(window, cx);
            let search = view.add_agent.as_ref().expect("is open").search.clone();
            search.update(cx, |search, cx| search.set_plain_text("npx pi", cx));
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        view.update(cx, |view, cx| {
            let query = view.add_agent.as_ref().expect("is open").query.clone();
            assert_eq!(query, "npx pi", "filters by the typed words");
            assert_eq!(
                registry
                    .search(&query)
                    .iter()
                    .map(|agent| agent.id.as_str())
                    .collect::<Vec<_>>(),
                vec!["pi-acp"]
            );
            view.add_registry_agent("pi-acp", "pi ACP", cx);
            assert_eq!(
                get(cx).agent_servers.get("pi-acp"),
                Some(&settings_core::AgentServerSetting::Registry {
                    name: Some("pi ACP".to_string()),
                    env: Default::default(),
                })
            );
            assert!(
                get(cx).enabled_agents == vec!["pi-acp".to_string()],
                "added agents are enabled (not left disabled in the list)"
            );
            assert!(
                agent_by_label(cx, "pi ACP").is_some(),
                "appears in the list"
            );
            assert!(view.add_agent.is_some(), "stays open so more can be added");
            // Registry entries for built-in agents don't add to the list even when selected.
            assert!(acp_client::custom::builtin_for_registry_id("claude-acp").is_some());
            view.close_add_agent(cx);
            assert!(view.add_agent.is_none());
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        std::fs::remove_file(&path).ok();
    }

    /// O45, H14: write everything picked up from Ghostty in one pass and report it. When nothing
    /// was found or there is no config, report without writing. Never reads the real locations
    /// (home / XDG); the test passes in the read result.
    #[gpui::test]
    fn ghostty_settings_are_imported_in_one_write(cx: &mut gpui::TestAppContext) {
        let path = std::env::temp_dir().join(format!(
            "mycoder-settings-ghostty-{}.json",
            std::process::id()
        ));
        std::fs::write(
            &path,
            r#"{ "onboarded": true, "terminal_cursor": "bar", "terminal_scrollback": 20000 }"#,
        )
        .expect("seed");
        cx.update(|cx| init(Some(path.clone()), None, cx));
        let (view, cx) = cx.add_window_view(|_window, cx| {
            let mut view = SettingsView::new(Theme::dark(), gpui::red(), cx);
            view.availability_pending = false;
            view
        });
        let notices = std::rc::Rc::new(std::cell::RefCell::new(Vec::<String>::new()));
        let record = notices.clone();
        let _subscription = cx.update(|_window, cx| {
            cx.subscribe(&view, move |_, event: &SettingsViewEvent, _| {
                if let SettingsViewEvent::Notice(message) = event {
                    record.borrow_mut().push(message.to_string());
                }
            })
        });
        let scheme = std::env::temp_dir().join("mycoder-ghostty-theme");
        view.update(cx, |view, cx| {
            view.apply_ghostty_import(
                Some(settings_core::ghostty::GhosttyTerminal {
                    font_family: Some("Iosevka".to_string()),
                    font_size: Some(14.0),
                    cursor: Some("block"),
                    color_scheme: Some(scheme.clone()),
                }),
                cx,
            );
            let settings = get(cx);
            assert_eq!(settings.terminal_font_family, "Iosevka");
            assert_eq!(settings.terminal_font_size, 14.0);
            assert_eq!(
                settings.terminal_cursor, "block",
                "overwrites with imported values"
            );
            assert_eq!(settings.terminal_color_scheme, scheme.display().to_string());
            assert_eq!(
                settings.terminal_scrollback, 20000,
                "values not imported stay unchanged"
            );
        });
        view.update(cx, |view, cx| {
            view.apply_ghostty_import(Some(settings_core::ghostty::GhosttyTerminal::default()), cx);
            view.apply_ghostty_import(None, cx);
            assert_eq!(get(cx).terminal_font_family, "Iosevka", "writes nothing");
        });
        let items = [
            "settings.ghostty_item_font",
            "settings.ghostty_item_size",
            "settings.ghostty_item_cursor",
            "settings.ghostty_item_colors",
        ]
        .map(i18n::translate)
        .join("·");
        assert_eq!(
            *notices.borrow(),
            vec![
                i18n::t!("settings.ghostty_imported", "items" => items),
                i18n::t!("settings.ghostty_nothing"),
                i18n::t!("settings.ghostty_not_found"),
            ]
        );
        std::fs::remove_file(&path).ok();
    }

    #[test]
    fn captain_button_appoints_switches_and_dismisses() {
        // Not appointed → appoint
        assert_eq!(
            next_captain_value("Claude Code", None),
            serde_json::Value::String("Claude Code".to_string())
        );
        // Switch from a different Captain
        assert_eq!(
            next_captain_value("Codex", Some("Claude Code")),
            serde_json::Value::String("Codex".to_string())
        );
        // Same agent while appointed → dismiss
        assert_eq!(
            next_captain_value("Claude Code", Some("Claude Code")),
            serde_json::Value::Null
        );
    }

    #[test]
    fn mycoder_skill_row_offers_update_before_install() {
        use agent_skills::StubState::{Current, Foreign, Missing, Outdated};
        // If any old version exists, show "Update available" (the same button also installs into
        // locations that lack it).
        assert_eq!(
            mycoder_skill_action(&[Current, Outdated]),
            MycoderSkillAction::Update
        );
        assert_eq!(
            mycoder_skill_action(&[Outdated, Missing]),
            MycoderSkillAction::Update
        );
        assert_eq!(
            mycoder_skill_action(&[Missing, Current]),
            MycoderSkillAction::Install
        );
        assert_eq!(
            mycoder_skill_action(&[Current, Current]),
            MycoderSkillAction::Installed
        );
        // A human-written SKILL.md is never overwritten from settings (only a note is shown).
        assert_eq!(
            mycoder_skill_action(&[Foreign]),
            MycoderSkillAction::Nothing
        );
        assert_eq!(
            mycoder_skill_action(&[Current, Foreign]),
            MycoderSkillAction::Nothing
        );
        assert_eq!(mycoder_skill_action(&[]), MycoderSkillAction::Nothing);
    }

    #[test]
    fn dismissed_captain_reads_back_as_unappointed() {
        // Dismissing writes `null`; re-reading yields None (not appointed), so Fleet's "Appoint"
        // button returns.
        let store = settings_core::SettingsStore::from_json_layers(&[
            settings_core::DEFAULT_SETTINGS_JSON,
            r#"{ "captain_agent": "Claude Code" }"#,
            r#"{ "captain_agent": null }"#,
        ])
        .expect("can merge");
        assert_eq!(store.settings().captain_agent, None);
    }

    /// Notice when a writer didn't touch an unreadable settings.json: show which file plus the
    /// reason.
    #[test]
    fn save_failure_names_the_unreadable_file_and_the_reason() {
        let dir = std::env::temp_dir().join(format!(
            "mycoder-settings-save-failure-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("settings.json");
        std::fs::create_dir_all(&dir).expect("mkdir");
        let broken = "{ \"theme\": \"mycoder-light\", }";
        std::fs::write(&path, broken).expect("seed");
        let error = persist_user_value(&path, "submit_on_enter", serde_json::Value::Bool(true))
            .expect_err("don't write to a broken file");
        let message = save_failure_message(&error);
        assert!(message.contains("settings.json"), "{message}");
        assert!(message.contains("trailing comma"), "{message}");
        assert_eq!(std::fs::read_to_string(&path).expect("read"), broken);

        // The project settings (where colors are saved) must be named recognizably as
        // `.mycoder/settings.json`.
        let project = dir.join(".mycoder").join("settings.json");
        std::fs::create_dir_all(project.parent().expect("parent")).expect("mkdir");
        std::fs::write(&project, "{ // note\n}").expect("seed");
        let error = persist_user_value(&project, "color", serde_json::json!("#ff0000"))
            .expect_err("don't write to a broken file");
        assert!(save_failure_message(&error).contains(".mycoder/settings.json"));

        // When the file was writable but the write failed, use a different message (with the
        // reason).
        let other = anyhow::anyhow!("disk full");
        assert!(save_failure_message(&other).contains("disk full"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
