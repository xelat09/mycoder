//! [`SettingsView`] lifecycle: construction, refreshing/background probing, and save reporting.

use super::*;
use std::time::Duration;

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
    pub(crate) fn refresh_lists(&mut self, cx: &mut Context<Self>) {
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
    pub(crate) fn probe_availability(&mut self, cx: &mut Context<Self>) {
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
    pub(crate) fn watch_agent_progress(&mut self, index: usize, cx: &mut Context<Self>) {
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
    pub(crate) fn report_save(&mut self, result: anyhow::Result<()>, cx: &mut Context<Self>) {
        if let Err(error) = result {
            cx.emit(SettingsViewEvent::SaveFailed(save_failure_message(&error)));
        }
    }
}
