use super::*;
use std::path::Path;

/// Command that points at an account folder and runs login (for POSIX shells; paths are wrapped in
/// single quotes).
pub(crate) fn account_login_command(var: &str, directory: &Path, login: &str) -> String {
    let quoted = directory.to_string_lossy().replace('\'', "'\\''");
    format!("{var}='{quoted}' {login}")
}

/// Value of `captain_agent` after pressing the Captain button. The same agent while appointed =
/// dismiss (`null`); anything else = appoint that agent (switching from another Captain is also one
/// press).
pub(crate) fn next_captain_value(label: &str, current: Option<&str>) -> serde_json::Value {
    if current == Some(label) {
        serde_json::Value::Null
    } else {
        serde_json::Value::String(label.to_string())
    }
}

impl SettingsView {
    // ── Account switching (O14) ───────────────────────────────────────────────────

    /// Choose the account to use with this agent (`None` = default account, i.e. remove the
    /// environment variable). Takes effect for the next agent started (running threads keep their
    /// current account).
    pub(crate) fn use_account(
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
    pub(crate) fn add_account(&mut self, agent_index: usize, cx: &mut Context<Self>) {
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
    pub(crate) fn login_account(
        &mut self,
        agent_index: usize,
        directory: &Path,
        cx: &mut Context<Self>,
    ) {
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
    pub(crate) fn set_default_agent(&mut self, label: &str, cx: &mut Context<Self>) {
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
    pub(crate) fn toggle_agent_enabled(&mut self, agent_id: &str, cx: &mut Context<Self>) {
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
    pub(crate) fn toggle_captain(
        &mut self,
        label: &str,
        current: Option<&str>,
        cx: &mut Context<Self>,
    ) {
        let result = set_user_value(cx, "captain_agent", next_captain_value(label, current));
        self.report_save(result, cx);
        cx.notify();
    }
}
