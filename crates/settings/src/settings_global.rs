//! The settings store global: the app-wide [`SettingsGlobal`], the settings file watcher, the
//! secret store, and every writer that applies and persists a value to settings.json.

use super::agent_catalog::agent_catalog_for;
use super::*;
use gpui::{App, BorrowAppContext, Global};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};
use theme_core::Theme;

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
    pub(crate) catalog: acp_client::AgentCatalog,
    pub(crate) user_path: Option<PathBuf>,
    pub(crate) project_dir: Option<PathBuf>,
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
pub(crate) fn write_user_file(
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

/// User theme location (`themes/` next to the user settings.json). Startup resolution, the settings
/// screen, the theme selector, and "Save as My Theme" all look only here (don't let locations differ
/// per OS). `None` if settings aren't initialized (in tests it sits next to the temp settings.json).
pub fn user_themes_dir(cx: &App) -> Option<PathBuf> {
    let global = cx.try_global::<SettingsGlobal>()?;
    Some(global.user_path.as_ref()?.parent()?.join("themes"))
}
