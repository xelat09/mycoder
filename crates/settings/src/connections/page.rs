use super::*;
use gpui::{Div, FontWeight, MouseButton};

impl SettingsView {
    /// Re-read whether each connection has a key in the background (query the keychain without reading its contents).
    pub(crate) fn refresh_connection_keys(&mut self, cx: &mut Context<Self>) {
        let ids: Vec<String> = get(cx).connections.keys().cloned().collect();
        self.connection_keys_generation = self.connection_keys_generation.wrapping_add(1);
        let generation = self.connection_keys_generation;
        if ids.is_empty() {
            self.connection_keys.clear();
            return;
        }
        let store = secret_store(cx);
        cx.spawn(async move |view, cx| {
            let states = cx
                .background_executor()
                .spawn(async move {
                    ids.into_iter()
                        .map(|id| {
                            let state = match store.contains(&id) {
                                Ok(true) => KeyState::Present,
                                Ok(false) => KeyState::Missing,
                                Err(error)
                                    if error
                                        .downcast_ref::<conn::secrets::KeychainUnavailable>()
                                        .is_some() =>
                                {
                                    KeyState::Unavailable
                                }
                                Err(error) => {
                                    KeyState::Failed(SharedString::from(format!("{error:#}")))
                                }
                            };
                            (id, state)
                        })
                        .collect::<std::collections::BTreeMap<_, _>>()
                })
                .await;
            let updated = view.update(cx, |view, cx| {
                if view.connection_keys_generation == generation {
                    view.connection_keys = states;
                    cx.notify();
                }
            });
            if let Err(error) = updated {
                eprintln!("cannot return connection key presence to the UI: {error:#}");
            }
        })
        .detach();
    }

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

    /// A card for one connection (name, template, format and endpoint, whether a key exists, agents using it, and actions on the right).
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
        let key_line = match (self.connection_keys.get(id), connection.needs_key()) {
            (Some(KeyState::Present), _) => {
                (i18n::t!("settings.connection_key_present"), theme.fg1)
            }
            (Some(KeyState::Missing), true) => {
                (i18n::t!("settings.connection_key_missing"), theme.fg1)
            }
            (Some(KeyState::Missing), false) => {
                (i18n::t!("settings.connection_key_not_needed"), theme.fg2)
            }
            (Some(KeyState::Unavailable), _) => {
                (i18n::t!("settings.connection_key_unavailable"), theme.fg1)
            }
            (Some(KeyState::Failed(reason)), _) => (
                i18n::t!("settings.connection_key_failed", "reason" => reason.as_ref()),
                theme.err,
            ),
            (None, _) => (i18n::t!("settings.connection_key_checking"), theme.fg2),
        };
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
                    .child(
                        link(
                            ("connection-edit", index),
                            i18n::t!("settings.connection_edit"),
                        )
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |view, _, window, cx| {
                                view.open_connection_editor(Some(edit_id.clone()), window, cx)
                            }),
                        ),
                    )
                    .child(
                        link(
                            ("connection-remove", index),
                            i18n::t!("settings.connection_remove"),
                        )
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |view, _, _window, cx| {
                                view.remove_connection(&remove_id, cx)
                            }),
                        ),
                    ),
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
                    .text_color(key_line.1)
                    .child(SharedString::from(key_line.0)),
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
        div().flex().items_center().gap(px(10.)).child(
            div()
                .id("connection-add")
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
                .child(SharedString::from(i18n::t!("settings.connections_add")))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|view, _, window, cx| {
                        view.open_connection_editor(None, window, cx)
                    }),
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
                chips = chips.child(
                    chip(
                        ("agent-connection", chip_index),
                        i18n::t!("settings.connection_own_login"),
                        chosen.is_none(),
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
                        chips = chips.child(
                            chip(
                                ("agent-connection", chip_index),
                                connection.name.clone(),
                                chosen.as_deref() == Some(id.as_str()),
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

    /// Remove a connection (delete it from settings.json and remove its keychain key in the background). Agents using it
    /// revert to their own login (the referring row is removed too).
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
        if !removed {
            return;
        }
        let store = secret_store(cx);
        let id = connection_id.to_string();
        cx.spawn(async move |view, cx| {
            let deleted = cx
                .background_executor()
                .spawn(async move { store.delete(&id) })
                .await;
            let updated = view.update(cx, |view, cx| {
                let message = match deleted {
                    Ok(()) => i18n::t!("settings.connection_removed", "name" => &name),
                    Err(error) => i18n::t!(
                        "settings.connection_removed_key_left",
                        "name" => &name,
                        "reason" => format!("{error:#}")
                    ),
                };
                cx.emit(SettingsViewEvent::Notice(SharedString::from(message)));
                view.refresh_connection_keys(cx);
            });
            if let Err(error) = updated {
                eprintln!("cannot show the notice about a removed connection: {error:#}");
            }
        })
        .detach();
        cx.notify();
    }
}
