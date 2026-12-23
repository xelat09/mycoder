use super::*;
use crate::settings_global::write_user_file;
use gpui::{svg, Div, FontWeight, MouseButton, Role, Stateful};

impl SettingsView {
    /// Counts added to the sidebar badge (number of connected connectors, and how many are enabled).
    pub(crate) fn connector_counts(&self, settings: &Settings) -> (usize, usize) {
        let connected: Vec<&Connector> = self
            .connectors
            .services
            .iter()
            .filter(|connector| connector.state == ConnectorState::Connected)
            .collect();
        let enabled = connected
            .iter()
            .filter(|connector| {
                settings
                    .connectors
                    .get(&service_key(connector))
                    .is_none_or(|setting| setting.enabled)
            })
            .count();
        (connected.len(), enabled)
    }

    /// If the list hasn't been checked yet, start checking in the background (on first render of the page).
    pub(crate) fn ensure_connectors(&mut self, cx: &mut Context<Self>) {
        if !self.connectors.requested {
            self.refresh_connectors(cx);
        }
    }

    pub(crate) fn refresh_connectors(&mut self, cx: &mut Context<Self>) {
        if self.connectors.checking {
            return;
        }
        self.connectors.requested = true;
        self.connectors.checking = true;
        self.connectors.failed = false;
        cx.notify();
        let codex_env = get(cx)
            .agent_servers
            .get("codex")
            .map(|server| server.env().clone())
            .unwrap_or_default();
        cx.spawn(async move |view, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    let claude = std::thread::spawn(acp_client::connector::probe_claude_connectors);
                    let codex = acp_client::connector::probe_codex_connectors(&codex_env);
                    let claude = claude
                        .join()
                        .unwrap_or_else(|_| Err(anyhow::anyhow!("Claude connection check exited")));
                    match (claude, codex) {
                        (Ok(mut services), Ok(apps)) => {
                            services.extend(apps);
                            Ok(services)
                        }
                        (Ok(services), Err(error)) | (Err(error), Ok(services)) => {
                            eprintln!("Could not check the other AI's connectors: {error:#}");
                            Ok(services)
                        }
                        (Err(error), Err(_)) => Err(error),
                    }
                })
                .await;
            view.update(cx, |view, cx| {
                view.connectors.checking = false;
                match result {
                    Ok(services) => view.connectors.services = services,
                    Err(error) => {
                        eprintln!("Could not check connectors: {error:#}");
                        view.connectors.failed = true;
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// The key a connector is stored under (`codex_app:<id>` for Codex apps, else a slug of the name).
    fn connector_key_for(&self, name: &str) -> String {
        self.connectors
            .services
            .iter()
            .find(|service| service.name == name)
            .map(service_key)
            .unwrap_or_else(|| connector_key(name))
    }

    fn set_connector_enabled(&mut self, name: &str, enabled: bool, cx: &mut Context<Self>) {
        let key = self.connector_key_for(name);
        let result = write_user_file(cx, |path| {
            settings_core::persist_connector_enabled(path, &key, enabled)
        });
        self.report_save(result, cx);
        cx.notify();
    }

    pub(crate) fn set_connector_tools(
        &mut self,
        name: &str,
        tools: Vec<String>,
        level: ConnectorToolLevel,
        cx: &mut Context<Self>,
    ) {
        let key = self.connector_key_for(name);
        let result = write_user_file(cx, |path| {
            settings_core::persist_connector_tools(path, &key, &tools, level)
        });
        self.report_save(result, cx);
        cx.notify();
    }

    fn open_connector(&mut self, name: String, cx: &mut Context<Self>) {
        self.connectors.detail = Some(name);
        self.connectors.expanded = None;
        cx.notify();
    }

    pub(crate) fn close_connector(&mut self, cx: &mut Context<Self>) {
        if self.connectors.detail.take().is_some() {
            cx.notify();
        }
    }

    /// For development (offscreen verification): open a connector's detail view.
    #[cfg(debug_assertions)]
    pub fn debug_open_connector(&mut self, name: &str, cx: &mut Context<Self>) {
        self.open_connector(name.to_string(), cx);
    }

    pub(crate) fn connector_logo(&self, connector: &Connector) -> Div {
        let (path, brand) = service_logo(connector);
        let color = brand.map_or(self.theme.fg2, |brand| gpui::rgb(brand).into());
        div()
            .flex_none()
            .size(px(26.))
            .flex()
            .items_center()
            .justify_center()
            .child(svg().path(path).size(px(20.)).text_color(color))
    }

    /// Badge for the AI that uses this connection.
    fn connector_ai_badge(&self, connector: &Connector) -> Div {
        div()
            .flex_none()
            .size(px(22.))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(5.))
            .bg(self.theme.bg3)
            .child(
                svg()
                    .path(if connector.codex_app_id.is_some() {
                        "icons/server.svg"
                    } else {
                        "icons/brand-claude.svg"
                    })
                    .size(px(14.))
                    .text_color(gpui::rgb(CLAUDE_BRAND)),
            )
    }

    pub(crate) fn connector_action(
        &self,
        id: (&'static str, usize),
        label: String,
    ) -> Stateful<Div> {
        let theme = self.theme.clone();
        div()
            .id(id)
            .role(Role::Button)
            .aria_label(label.clone())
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
            .cursor_pointer()
            .hover(|style| style.bg(theme.bg3).text_color(theme.fg0))
            .child(SharedString::from(label))
    }

    /// The "Services" heading and list.
    pub(crate) fn connectors_section(&self, settings: &Settings, cx: &mut Context<Self>) -> Div {
        let theme = self.theme.clone();
        let heading = div()
            .flex()
            .items_center()
            .gap(px(8.))
            .mt(px(6.))
            .child(
                div()
                    .flex_1()
                    .text_size(px(12.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.fg1)
                    .child(SharedString::from(i18n::t!("settings.connectors_services"))),
            )
            .child({
                let label = if self.connectors.checking {
                    i18n::t!("settings.connectors_checking")
                } else {
                    i18n::t!("settings.connectors_recheck")
                };
                let focused = self.focus_run(|view, _, cx| view.refresh_connectors(cx));
                self.focus_ring(
                    focused,
                    div()
                        .id("connectors-recheck")
                        .role(Role::Button)
                        .aria_label(label.clone())
                        .flex_none()
                        .text_size(px(11.))
                        .text_color(theme.fg2)
                        .cursor_pointer()
                        .hover(|style| style.text_color(theme.fg0))
                        .child(SharedString::from(label))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|view, _, _window, cx| view.refresh_connectors(cx)),
                        ),
                )
            });
        let body = if self.connectors.services.is_empty() {
            let message = if self.connectors.failed {
                i18n::t!("settings.connectors_failed")
            } else if self.connectors.checking {
                i18n::t!("settings.connectors_checking")
            } else {
                i18n::t!("settings.connectors_empty")
            };
            div()
                .px(px(12.))
                .py(px(9.))
                .rounded(px(8.))
                .bg(theme.bg2)
                .border_1()
                .border_color(theme.border)
                .text_size(px(11.5))
                .text_color(theme.fg2)
                .child(SharedString::from(message))
        } else {
            let mut list = div()
                .flex()
                .flex_col()
                .rounded(px(9.))
                .bg(theme.bg2)
                .border_1()
                .border_color(theme.border)
                .overflow_hidden();
            for (index, connector) in self.connectors.services.iter().enumerate() {
                list = list.child(self.connector_row(index, connector, settings, cx));
            }
            list
        };
        div()
            .flex()
            .flex_col()
            .gap(px(6.))
            .child(heading)
            .child(body)
    }

    fn connector_row(
        &self,
        index: usize,
        connector: &Connector,
        settings: &Settings,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = self.theme.clone();
        let name = connector.name.clone();
        let setting = settings.connectors.get(&service_key(connector));
        let enabled = setting.is_none_or(|setting| setting.enabled);
        let connected = connector.state == ConnectorState::Connected;
        let dimmed = !connected || !enabled;
        let sub = match connector.state {
            ConnectorState::Connected => i18n::t!(
                if connector.codex_app_id.is_some() { "settings.connectors_codex_tools" } else { "settings.connectors_connected" },
                "count" => connector.tools.len()
            ),
            ConnectorState::NeedsAuth => i18n::t!("settings.connectors_needs_login"),
            ConnectorState::Pending => i18n::t!("settings.connectors_pending"),
            ConnectorState::Failed => i18n::t!("settings.connectors_unavailable"),
        };
        let row = div()
            .id(("connector-row", index))
            .role(Role::ListItem)
            .aria_label(format!("{}: {sub}", connector.display_name()))
            .flex()
            .items_center()
            .gap(px(10.))
            .px(px(12.))
            .py(px(9.))
            .when(index > 0, |row| row.border_t_1().border_color(theme.border))
            .child(self.connector_logo(connector))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .text_size(px(13.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(if dimmed { theme.fg1 } else { theme.fg0 })
                            .child(SharedString::from(connector.display_name().to_string())),
                    )
                    .child(
                        div()
                            .truncate()
                            .text_size(px(11.))
                            .text_color(if connector.state == ConnectorState::NeedsAuth {
                                theme.fg0
                            } else {
                                theme.fg2
                            })
                            .child(SharedString::from(sub)),
                    ),
            );
        if connected {
            let toggle_name = name.clone();
            let key_name = toggle_name.clone();
            let open_name = name.clone();
            let switch_focused = self
                .focus_run(move |view, _, cx| view.set_connector_enabled(&key_name, !enabled, cx));
            let open_focused =
                self.focus_run(move |view, _, cx| view.open_connector(open_name.clone(), cx));
            row.cursor_pointer()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |view, _, _window, cx| view.open_connector(name.clone(), cx)),
                )
                .child(self.connector_ai_badge(connector))
                .child(
                    self.focus_ring(
                        switch_focused,
                        self.switch(
                            ("connector-switch", index),
                            enabled,
                            connector.display_name().to_string(),
                        )
                        .flex_none()
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |view, _, _window, cx| {
                                cx.stop_propagation();
                                view.set_connector_enabled(&toggle_name, !enabled, cx);
                            }),
                        ),
                    ),
                )
                .child(
                    self.focus_ring(
                        open_focused,
                        div()
                            .id(("connector-open", index))
                            .role(Role::Button)
                            .aria_label(connector.display_name().to_string())
                            .flex_none()
                            .w(px(14.))
                            .text_size(px(13.))
                            .text_color(theme.fg2)
                            .child("›"),
                    ),
                )
                .into_any_element()
        } else {
            let label = i18n::t!("settings.connectors_login");
            let focused = self.focus_run(|_view, _, cx| {
                cx.emit(SettingsViewEvent::OpenUrl(
                    CLAUDE_CONNECTORS_URL.to_string(),
                ));
            });
            row.child(
                self.focus_ring(
                    focused,
                    self.connector_action(("connector-login", index), label),
                )
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|_view, _, _window, cx| {
                        cx.emit(SettingsViewEvent::OpenUrl(
                            CLAUDE_CONNECTORS_URL.to_string(),
                        ));
                    }),
                ),
            )
            .into_any_element()
        }
    }
}
