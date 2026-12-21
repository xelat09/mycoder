use super::*;
use gpui::{Div, FontWeight, MouseButton, Role};

impl SettingsView {
    /// The "Connections" page.
    pub(crate) fn connections_section(&self, settings: &Settings, cx: &mut Context<Self>) -> Div {
        let theme = self.theme.clone();
        let mut list = div().flex().flex_col().gap(px(6.));
        if settings.connections.is_empty() {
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
                    .child(SharedString::from(i18n::t!("settings.connections_empty"))),
            );
        }
        for (index, (id, setting)) in settings.connections.iter().enumerate() {
            list = list.child(self.connection_card(index, id, setting, settings, cx));
        }
        div()
            .flex()
            .flex_col()
            .gap(px(6.))
            .child(self.section_heading(
                i18n::t!("settings.connections_heading"),
                Some(i18n::t!("settings.connections_sub")),
            ))
            .child(list)
            .child(self.add_connection_row(cx))
            .child(self.agent_connection_rows(settings, cx))
    }

    /// A card for one connection (name, template, format and endpoint, agents using it, and actions on the right).
    fn connection_card(
        &self,
        index: usize,
        id: &str,
        setting: &ConnectionSetting,
        settings: &Settings,
        cx: &mut Context<Self>,
    ) -> Div {
        let theme = self.theme.clone();
        let connection = connection_of(id, setting);
        let preset = connection.preset();
        let preset_text = preset
            .map(preset_label)
            .unwrap_or_else(|| setting.preset.clone());
        let users: Vec<String> = settings
            .agent_connections
            .iter()
            .filter(|(_, connection_id)| connection_id.as_str() == id)
            .map(|(agent_id, _)| {
                agent_catalog(cx)
                    .by_id(agent_id)
                    .map(|agent| agent.label().to_string())
                    .unwrap_or_else(|| agent_id.clone())
            })
            .collect();
        let link = |id: (&'static str, usize), label: String| {
            div()
                .id(id)
                .role(Role::Button)
                .aria_label(label.clone())
                .flex_none()
                .px(px(6.))
                .text_size(px(11.))
                .text_color(theme.fg2)
                .cursor_pointer()
                .hover(|style| style.text_color(theme.fg0))
                .child(SharedString::from(label))
        };
        let edit_id = id.to_string();
        let remove_id = id.to_string();
        div()
            .flex()
            .flex_col()
            .gap(px(2.))
            .px(px(12.))
            .py(px(9.))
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
                            .flex()
                            .items_baseline()
                            .gap(px(8.))
                            .child(
                                div()
                                    .text_size(px(13.))
                                    .text_color(theme.fg0)
                                    .child(SharedString::from(connection.name.clone())),
                            )
                            .when(preset_text != connection.name, |line| {
                                line.child(
                                    div()
                                        .text_size(px(10.5))
                                        .text_color(theme.fg2)
                                        .child(SharedString::from(preset_text.clone())),
                                )
                            }),
                    )
                    .child({
                        let key_id = edit_id.clone();
                        let focused = self.focus_run(move |view, window, cx| {
                            view.open_connection_editor(Some(key_id.clone()), window, cx)
                        });
                        self.focus_ring(
                            focused,
                            link(
                                ("connection-edit", index),
                                i18n::t!("settings.connection_edit"),
                            ),
                        )
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |view, _, window, cx| {
                                view.open_connection_editor(Some(edit_id.clone()), window, cx)
                            }),
                        )
                    })
                    .child({
                        let key_id = remove_id.clone();
                        let focused =
                            self.focus_run(move |view, _, cx| view.remove_connection(&key_id, cx));
                        self.focus_ring(
                            focused,
                            link(
                                ("connection-remove", index),
                                i18n::t!("settings.connection_remove"),
                            ),
                        )
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |view, _, _window, cx| {
                                view.remove_connection(&remove_id, cx)
                            }),
                        )
                    }),
            )
            .child(
                div()
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .text_size(px(10.5))
                    .text_color(theme.fg2)
                    .child(SharedString::from(format!(
                        "{} / {}",
                        protocol_label(connection.protocol),
                        connection.base_url
                    ))),
            )
            .child(
                div()
                    .text_size(px(10.5))
                    .text_color(theme.fg2)
                    .child(SharedString::from(if users.is_empty() {
                        i18n::t!("settings.connection_used_by_none")
                    } else {
                        i18n::t!("settings.connection_used_by", "agents" => users.join(", "))
                    })),
            )
    }

    /// The "+ Add connection" row (same format as "Add agent").
    fn add_connection_row(&self, cx: &mut Context<Self>) -> Div {
        let theme = self.theme.clone();
        let label = i18n::t!("settings.connections_add");
        let focused =
            self.focus_run(|view, window, cx| view.open_connection_editor(None, window, cx));
        div().flex().items_center().gap(px(10.)).child(
            self.focus_ring(
                focused,
                div()
                    .id("connection-add")
                    .role(Role::Button)
                    .aria_label(label.clone())
                    .flex_none()
                    .px(px(10.))
                    .h(px(26.))
                    .flex()
                    .items_center()
                    .rounded(px(6.))
                    .border_1()
                    .border_color(theme.border)
                    .text_size(px(11.5))
                    .text_color(theme.fg1)
                    .cursor_pointer()
                    .hover(|style| style.bg(theme.bg3).text_color(theme.fg0))
                    .child(SharedString::from(label))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|view, _, window, cx| {
                            view.open_connection_editor(None, window, cx)
                        }),
                    ),
            ),
        )
    }

    /// Connections used per agent (only agents that know how to receive one). Selection chips use bg3 + fg0
    /// (no identity color, UI-SPEC §1.3). Unsupported connections are not made into chips, and a reason is shown.
    fn agent_connection_rows(&self, settings: &Settings, cx: &mut Context<Self>) -> Div {
        let theme = self.theme.clone();
        let catalog = agent_catalog(cx);
        let mut rows =
            div().flex().flex_col().gap(px(6.)).child(
                div()
                    .pt(px(8.))
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .child(
                        div()
                            .text_size(px(12.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.fg1)
                            .child(SharedString::from(i18n::t!(
                                "settings.connections_agents_heading"
                            ))),
                    )
                    .child(div().text_size(px(10.5)).text_color(theme.fg2).child(
                        SharedString::from(i18n::t!("settings.connections_agents_sub")),
                    )),
            );
        let chip = |id: (&'static str, usize), label: String, chosen: bool| {
            div()
                .id(id)
                .role(Role::Button)
                .aria_label(label.clone())
                .aria_toggled(if chosen {
                    gpui::Toggled::True
                } else {
                    gpui::Toggled::False
                })
                .flex_none()
                .px(px(9.))
                .h(px(24.))
                .flex()
                .items_center()
                .rounded(px(5.))
                .text_size(px(11.5))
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
        let mut chip_index = 0usize;
        for (row, (agent, harness)) in connection_harnesses(&catalog).into_iter().enumerate() {
            let agent_id = agent.id().to_string();
            let chosen = settings.agent_connections.get(&agent_id).cloned();
            let mut chips = div().flex().flex_wrap().items_center().gap(px(4.));
            {
                let agent_id = agent_id.clone();
                let key_id = agent_id.clone();
                let focused = self
                    .focus_run(move |view, _, cx| view.choose_agent_connection(&key_id, None, cx));
                chips = chips.child(
                    self.focus_ring(
                        focused,
                        chip(
                            ("agent-connection", chip_index),
                            i18n::t!("settings.connection_own_login"),
                            chosen.is_none(),
                        ),
                    )
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |view, _, _window, cx| {
                            view.choose_agent_connection(&agent_id, None, cx)
                        }),
                    ),
                );
                chip_index += 1;
            }
            // Group connections that cannot be passed by reason (do not repeat the same reason for each connection).
            let mut refused: Vec<(String, Vec<String>)> = Vec::new();
            for (id, setting) in &settings.connections {
                let connection = connection_of(id, setting);
                match harness.accepts(&connection) {
                    Ok(()) => {
                        let (agent_id, id) = (agent_id.clone(), id.clone());
                        let key_id = id.clone();
                        let key_agent = agent_id.clone();
                        let focused = self.focus_run(move |view, _, cx| {
                            view.choose_agent_connection(&key_agent, Some(key_id.clone()), cx)
                        });
                        chips = chips.child(
                            self.focus_ring(
                                focused,
                                chip(
                                    ("agent-connection", chip_index),
                                    connection.name.clone(),
                                    chosen.as_deref() == Some(id.as_str()),
                                ),
                            )
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |view, _, _window, cx| {
                                    view.choose_agent_connection(&agent_id, Some(id.clone()), cx)
                                }),
                            ),
                        );
                        chip_index += 1;
                    }
                    Err(refusal) => {
                        let reason = refusal_text(refusal);
                        match refused.iter_mut().find(|(known, _)| *known == reason) {
                            Some((_, names)) => names.push(connection.name),
                            None => refused.push((reason, vec![connection.name])),
                        }
                    }
                }
            }
            let refused: Vec<String> = refused
                .into_iter()
                .map(|(reason, names)| {
                    i18n::t!(
                        "settings.connection_refused_item",
                        "names" => names.join(", "),
                        "reason" => reason
                    )
                })
                .collect();
            // A hand-written setting points to a connection that cannot be passed or does not exist (startup stops here).
            let broken = chosen
                .as_deref()
                .and_then(|id| match settings.connections.get(id) {
                    None => Some(i18n::t!("settings.connection_choice_missing", "id" => id)),
                    Some(setting) => {
                        harness
                            .accepts(&connection_of(id, setting))
                            .err()
                            .map(|refusal| {
                                i18n::t!(
                                    "settings.connection_choice_refused",
                                    "name" => connection_name(id, setting),
                                    "reason" => refusal_text(refusal)
                                )
                            })
                    }
                });
            rows = rows.child(
                div()
                    .id(("agent-connection-row", row))
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .px(px(12.))
                    .py(px(9.))
                    .rounded(px(8.))
                    .bg(theme.bg2)
                    .border_1()
                    .border_color(theme.border)
                    .child(
                        div()
                            .text_size(px(13.))
                            .text_color(theme.fg0)
                            .child(SharedString::from(agent.label().to_string())),
                    )
                    .child(chips)
                    .when(!refused.is_empty(), |row| {
                        row.child(div().text_size(px(10.5)).text_color(theme.fg2).child(
                            SharedString::from(i18n::t!(
                                "settings.connection_refused_list",
                                "list" => refused.join(" / ")
                            )),
                        ))
                    })
                    .when_some(broken, |row, broken| {
                        row.child(
                            div()
                                .text_size(px(10.5))
                                .text_color(theme.err)
                                .child(SharedString::from(broken)),
                        )
                    }),
            );
        }
        rows.child(
            div()
                .px(px(12.))
                .text_size(px(10.5))
                .text_color(theme.fg2)
                .child(SharedString::from(i18n::t!(
                    "settings.connections_other_agents"
                ))),
        )
    }

    /// Choose the connection an agent uses (`None` = its own login). Takes effect from the next session started.
    pub(crate) fn choose_agent_connection(
        &mut self,
        agent_id: &str,
        connection_id: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let result = set_agent_connection(cx, agent_id, connection_id.as_deref());
        self.report_save(result, cx);
        cx.notify();
    }

    /// Remove a connection (delete it from settings.json). Agents using it revert to their own login
    /// (the referring row is removed too).
    pub(crate) fn remove_connection(&mut self, connection_id: &str, cx: &mut Context<Self>) {
        let settings = get(cx);
        let name = settings
            .connections
            .get(connection_id)
            .map(|setting| connection_name(connection_id, setting))
            .unwrap_or_else(|| connection_id.to_string());
        let result = set_connection(cx, connection_id, None);
        let removed = result.is_ok();
        self.report_save(result, cx);
        if removed {
            cx.emit(SettingsViewEvent::Notice(SharedString::from(i18n::t!(
                "settings.connection_removed",
                "name" => &name
            ))));
        }
        cx.notify();
    }
}
