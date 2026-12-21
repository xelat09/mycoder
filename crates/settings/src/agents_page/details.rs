use super::*;
use gpui::{Div, MouseButton, Role, Stateful};
use std::path::Path;

impl SettingsView {
    /// Buttons at the right of the row header (enabled built-ins on this machine only): install / log in / open CLI.
    pub(crate) fn header_action(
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
        let key_text = text.clone();
        let focused = self.focus_run(move |view, _, cx| {
            view.run_agent_action(agent_index, command, login, cx);
        });
        Some(
            self.focus_ring(
                focused,
                div()
                    .id(("agent-action", index))
                    .role(Role::Button)
                    .aria_label(key_text)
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
                            view.run_agent_action(agent_index, command, login, cx);
                        }),
                    ),
            )
            .into_any_element(),
        )
    }

    /// Run a row action from both its keyboard stop and its click handler: a background login when
    /// `login`, otherwise the install / CLI command in a terminal.
    fn run_agent_action(
        &mut self,
        agent_index: usize,
        command: &'static str,
        login: bool,
        cx: &mut Context<Self>,
    ) {
        if login {
            if let Some(kind) = acp_client::AGENTS.get(agent_index) {
                self.start_agent_login(kind, cx);
            }
        } else {
            self.run_agent_command(agent_index, command, cx);
        }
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
    pub(crate) fn copy_agent_command(&mut self, command: &str, cx: &mut Context<Self>) {
        cx.write_to_clipboard(ClipboardItem::new_string(command.to_string()));
        cx.emit(SettingsViewEvent::Notice(SharedString::from(i18n::t!(
            "settings.agent_copied",
            "command" => command
        ))));
    }

    // ── expanded content ─────────────────────────────────────────────────────────

    /// Expanded content of a row (aligned with the name's left edge as a continuation, with no box).
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn agent_details(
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
            .role(Role::Button)
            .aria_label(text.clone())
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
            let key_label = label.clone();
            let text = i18n::t!("settings.make_default");
            let focused = self.focus_run(move |view, _, cx| view.set_default_agent(&key_label, cx));
            controls = controls.child(
                self.focus_ring(
                    focused,
                    self.detail_button(("agent-make-default", index), text.clone(), false)
                        .role(Role::Button)
                        .aria_label(text),
                )
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |view, _, _window, cx| view.set_default_agent(&label, cx)),
                ),
            );
        }
        if is_captain || usable {
            let current = settings.captain_agent.clone();
            let text = if is_captain {
                i18n::t!("settings.captain_dismiss")
            } else {
                i18n::t!("settings.make_captain")
            };
            let key_label = label.clone();
            let key_current = current.clone();
            let focused = self.focus_run(move |view, _, cx| {
                view.toggle_captain(&key_label, key_current.as_deref(), cx)
            });
            controls = controls.child(
                self.focus_ring(
                    focused,
                    self.detail_button(("agent-captain", index), text.clone(), is_captain)
                        .cursor_pointer()
                        .role(Role::Button)
                        .aria_label(text),
                )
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
                let focused = self
                    .focus_run(move |view, _, cx| view.run_agent_command(agent_index, command, cx));
                controls.child(
                    self.focus_ring(focused, self.detail_link((id.0, index * 10 + 1), text))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |view, _, _window, cx| {
                                view.run_agent_command(agent_index, command, cx)
                            }),
                        ),
                )
            })
            .child({
                let focused =
                    self.focus_run(move |view, _, cx| view.copy_agent_command(command, cx));
                self.focus_ring(
                    focused,
                    self.detail_link(
                        (id.0, index * 10 + 2),
                        i18n::t!("settings.agent_detail_copy"),
                    ),
                )
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |view, _, _window, cx| view.copy_agent_command(command, cx)),
                )
            })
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
}
