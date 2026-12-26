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
//!
//! File layout: this root keeps the [`SettingsView`] struct, its [`Render`] entry, and the public
//! re-exports. Each page lives in its own module (`agents_page`, `connections`, `connectors_page`,
//! `theme_colors`, `preferences_page`, …), the shared store in `settings_global`, and shared row
//! widgets in `rows`.
// Clippy baseline: too_many_arguments: view-construction helpers stay explicit rather than hiding arguments in a struct.
#![allow(clippy::too_many_arguments)]

use editor_view::EditorView;
use gpui::{
    div, prelude::*, px, App, Context, Entity, EventEmitter, Hsla, IntoElement, Render, Role,
    SharedString, Window,
};
use skills_section::SkillsSnapshot;
use std::cell::Cell;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;
use theme_core::Theme;
mod add_agent;
mod agent_catalog;
mod agent_launch;
mod agent_setup;
mod agents_page;
mod cli_shim_section;
mod connections;
mod connectors_page;
mod focus;
mod pages;
mod preferences_page;
mod preferences_terminal;
mod rows;
mod settings_global;
mod skills_section;
mod theme_colors;
mod view;

#[cfg(test)]
mod tests;

pub use agent_catalog::{
    agent_by_label, agent_catalog, agent_label_enabled, custom_agent_specs, default_agent,
    default_agent_is_automatic, resolve_default_agent, selectable_agent_labels,
    toggled_enabled_agents, PRESET_AGENT_ID, PRESET_AGENT_LABEL,
};
pub use agent_launch::set_agent_server;
pub use connections::{connection_harnesses, connection_name, refusal_text};
pub use settings_global::{
    agent_connection, agent_connection_in, apply_theme_overrides, bypass_permissions_by_default,
    connection_of, forget_agent_config_default, forget_theme_overrides, get, init, mcp_servers,
    refresh_agent_availability, save_failure_message, set_agent_config_default,
    set_agent_connection, set_agent_server_env, set_connection, set_connector_tool_level,
    set_mcp_enabled, set_nested_user_value, set_oneshot_template, set_permission_default,
    set_project_dir, set_theme_override, set_user_value, set_user_values, user_keymap_path,
    user_themes_dir, SettingsGlobal,
};

pub use settings_core::{
    persist_agent_config_default, persist_mcp_enabled, persist_oneshot_template,
    persist_user_value, persist_user_values, user_settings_path, validate_commit_message_prompt,
    validate_oneshot_template, ConnectionProtocol, ConnectionSetting, Density, McpServerSetting,
    QuickCommandSetting, Settings, SettingsStore, UnreadableSettings,
};

/// Operations the SettingsView asks the workspace shell to perform.
pub enum SettingsViewEvent {
    /// Run a command in a new terminal (`title` is the tab name, e.g. "Install Codex").
    RunCommand { command: String, title: String },
    /// Theme selection (Appearance section). Applying a theme must propagate to all views, so the
    /// shell handles it (apply_theme).
    SelectTheme(theme_core::ThemeSource),
    /// Open the user's settings.json in an editor tab (needs a Window, so pass to the shell).
    OpenSettingsJson,
    /// Settings could not be saved (e.g. settings.json unreadable) or changed. The text is either
    /// [`save_failure_message`] or the reason for refusal. The shell shows the toast.
    SaveFailed(SharedString),
    /// Choose a font (O27). `key` is `ui_font_family` / `code_font_family` / `terminal_font_family`.
    /// The shell's picker handles listing installed fonts and filtering (it needs a window).
    PickFont { key: &'static str },
    /// Choose the local terminal shell (O25). The shell's picker lists installed shells.
    PickShell,
    /// Notice about something that was done (e.g. imported Ghostty settings). The shell shows the
    /// toast.
    Notice(SharedString),
    /// Open a URL in the default browser (for "browser didn't open" during agent login; the shell's
    /// open_url).
    OpenUrl(String),
    /// Esc on the Settings surface: the shell hides Settings.
    Close,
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
    agent_jobs: BTreeMap<String, agent_setup::AgentJob>,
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
    /// PageUp / PageDown, ⌃↑ / ⌃↓ scroll the right pane and the arrow keys move the keyboard
    /// selection (`Settings` context).
    focus_handle: gpui::FocusHandle,
    /// Keyboard selection over the nav or the current page's controls (`focus`).
    focus: focus::FocusState,
    /// What had focus before Settings opened; closing gives it back (`focus::restore_return_focus`).
    return_focus: Option<gpui::FocusHandle>,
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
    /// Local copy of the ACP registry (used for added-agent state and the add screen). Read via
    /// [`Self::refresh_lists`] on reopen so renders don't read the file each time.
    registry: Option<Arc<acp_client::registry::Registry>>,
    /// Location of binaries dropped by added agents (`external_agents/binary`, also where removal
    /// deletes them). Tests swap in a temp folder (never touching the real data location).
    agent_binary_root: Option<PathBuf>,
    /// Whether a Ghostty config file exists (whether to show "Import from Ghostty" in
    /// Preferences › Terminal, O45 H14). Checked and cached via [`Self::refresh_lists`] so render
    /// doesn't touch the fs.
    ghostty_config_present: bool,
    /// Install state of the terminal `mycodercli` shim (cli_shim crate). `Some(actual path)` =
    /// installed. mycoder does not install it on Windows (the installer puts `mycodercli.cmd` on
    /// PATH), so this is the location of `mycodercli` on PATH.
    cli_shim_target: Option<PathBuf>,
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
    /// Single-line editor for the default agent's helper model (Preferences › "AI helper
    /// commands"). Created lazily when those rows render; Enter saves
    /// `agent_config_defaults.<agent-id>.model` (the memory the Chat model pill writes).
    helper_model_editor: Option<Entity<EditorView>>,
    /// Agent id the helper-model editor currently shows. If the default agent changes while
    /// settings is open, the field is re-seeded with that agent's remembered model.
    helper_model_agent: Option<String>,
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
        // Collect this frame's keyboard stops (rows register as they are built below) and decide
        // whether the selection ring is visible (only while the pane itself has focus).
        let searching = self.searching();
        self.focus
            .begin_frame(self.focus_handle.is_focused(window), searching);
        // The helper-model field (Preferences › AI helper commands) follows the default agent and
        // its remembered model. Sync here: render may update view memory (same as
        // probe_availability), and only the Preferences page / search show that row.
        if self.page == SettingsPage::Preferences || searching {
            self.sync_helper_model_editor(&settings, cx);
        }
        // Two panes: left = non-scrolling nav column, right = scrolling surface for the single
        // selected page. Even as settings grow, you only add one nav row and it never grows
        // vertically without bound (UI-SPEC §12).
        let pane = div()
            .id("settings-pane")
            .role(Role::Region)
            .aria_label(i18n::t!("settings.title"))
            .relative()
            .size_full()
            .flex()
            .bg(theme.bg1)
            // The workspace focuses this when opened. Only while focus is here can keys move the
            // selection or scroll the right page (the keymap's `Settings` context).
            .key_context("Settings")
            .track_focus(&self.focus_handle)
            .on_key_down(cx.listener(Self::on_settings_key_down));
        // PageUp / PageDown and ⌃↑ / ⌃↓ scroll; Home / End move the selection to an edge.
        let pane = ui::on_scroll_actions_with_edges(
            pane,
            cx,
            |this| ui::ScrollTarget::Div(this.page_scroll.clone()),
            |this, _cx| {
                this.focus.select_edge(false);
            },
            |this, _cx| {
                this.focus.select_edge(true);
            },
        );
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
