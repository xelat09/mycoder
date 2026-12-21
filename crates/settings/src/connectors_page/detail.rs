use super::*;
use gpui::{svg, Div, FontWeight, MouseButton, Role, Toggled};

impl SettingsView {
    /// Expand / collapse one tool category in a connector's details (mouse and keyboard share this).
    pub(crate) fn toggle_connector_group(&mut self, access: ToolAccess, cx: &mut Context<Self>) {
        self.connectors.expanded = (self.connectors.expanded != Some(access)).then_some(access);
        cx.notify();
    }

    /// Three-level switch. `None` for `selected` means the tools have mixed permissions.
    fn level_segments(
        &self,
        id: &'static str,
        id_base: usize,
        selected: Option<ConnectorToolLevel>,
        name: &str,
        tools: Vec<String>,
        cx: &mut Context<Self>,
    ) -> Div {
        let theme = self.theme.clone();
        let mut segments = div()
            .flex_none()
            .flex()
            .rounded(px(6.))
            .border_1()
            .border_color(theme.border)
            .overflow_hidden();
        for (index, level) in LEVELS.into_iter().enumerate() {
            let chosen = selected == Some(level);
            let name = name.to_string();
            let tools = tools.clone();
            let key_name = name.clone();
            let key_tools = tools.clone();
            segments = segments.child(
                self.focusable(
                    move |view, _, cx| {
                        view.set_connector_tools(&key_name, key_tools.clone(), level, cx)
                    },
                    div()
                        .id((id, id_base * LEVELS.len() + index))
                        .role(Role::Button)
                        .aria_label(level_label(level))
                        .aria_toggled(if chosen {
                            Toggled::True
                        } else {
                            Toggled::False
                        })
                        .h(px(22.))
                        .px(px(8.))
                        .flex()
                        .items_center()
                        .when(index > 0, |segment| {
                            segment.border_l_1().border_color(theme.border)
                        })
                        .text_size(px(10.5))
                        .cursor_pointer()
                        .when(chosen, |segment| {
                            segment
                                .bg(theme.bg3)
                                .text_color(theme.fg0)
                                .font_weight(FontWeight::SEMIBOLD)
                        })
                        .when(!chosen, |segment| {
                            segment
                                .text_color(theme.fg2)
                                .hover(|style| style.text_color(theme.fg0))
                        })
                        .child(SharedString::from(level_label(level)))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |view, _, _window, cx| {
                                cx.stop_propagation();
                                view.set_connector_tools(&name, tools.clone(), level, cx);
                            }),
                        ),
                ),
            );
        }
        segments
    }

    /// Connector details (centered over the settings surface).
    pub(crate) fn render_connector_detail(
        &self,
        settings: &Settings,
        cx: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
        let detail = self.connectors.detail.as_ref()?;
        let connector = self
            .connectors
            .services
            .iter()
            .find(|connector| &connector.name == detail)?
            .clone();
        let theme = self.theme.clone();
        let setting = settings.connectors.get(&service_key(&connector));
        let section_title = |title: String, sub: Option<String>| {
            div()
                .flex()
                .items_baseline()
                .gap(px(6.))
                .text_size(px(11.))
                .child(
                    div()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.fg1)
                        .child(SharedString::from(title)),
                )
                .children(sub.map(|sub| {
                    div()
                        .text_size(px(10.5))
                        .text_color(theme.fg2)
                        .child(SharedString::from(sub))
                }))
        };
        let box_style = || {
            div()
                .flex()
                .flex_col()
                .rounded(px(8.))
                .bg(theme.bg2)
                .border_1()
                .border_color(theme.border)
                .overflow_hidden()
        };

        let header = div()
            .flex_none()
            .flex()
            .items_center()
            .gap(px(10.))
            .px(px(16.))
            .py(px(12.))
            .border_b_1()
            .border_color(theme.border)
            .child(self.connector_logo(&connector))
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
                            .text_color(theme.fg0)
                            .child(SharedString::from(connector.display_name().to_string())),
                    )
                    .child(
                        div()
                            .truncate()
                            .text_size(px(11.))
                            .text_color(theme.fg2)
                            .child(SharedString::from(i18n::t!(
                                "settings.connectors_detail_sub",
                                "host" => connector.host().unwrap_or(""),
                                "count" => connector.tools.len()
                            ))),
                    ),
            )
            .child({
                let label = i18n::t!("close");
                let focused = self.focus_run(|view, _, cx| view.close_connector(cx));
                self.focus_ring(
                    focused,
                    div()
                        .id("connector-close")
                        .role(Role::Button)
                        .aria_label(label)
                        .flex_none()
                        .px(px(4.))
                        .text_size(px(15.))
                        .text_color(theme.fg2)
                        .cursor_pointer()
                        .hover(|style| style.text_color(theme.fg0))
                        .child("✕")
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|view, _, _window, cx| view.close_connector(cx)),
                        ),
                )
            });

        let claude_row = box_style().child(
            div()
                .flex()
                .items_center()
                .gap(px(10.))
                .px(px(10.))
                .py(px(8.))
                .child(
                    svg()
                        .path(if connector.codex_app_id.is_some() {
                            "icons/server.svg"
                        } else {
                            "icons/brand-claude.svg"
                        })
                        .flex_none()
                        .size(px(16.))
                        .text_color(gpui::rgb(CLAUDE_BRAND)),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .child(div().text_size(px(12.)).text_color(theme.fg0).child(
                            if connector.codex_app_id.is_some() {
                                "Codex"
                            } else {
                                "Claude"
                            },
                        ))
                        .child(div().text_size(px(10.5)).text_color(theme.fg2).child(
                            SharedString::from(i18n::t!(if connector.codex_app_id.is_some() {
                                "settings.connectors_codex_connected"
                            } else {
                                "settings.connectors_claude_connected"
                            })),
                        )),
                )
                .child({
                    let url = if connector.codex_app_id.is_some() {
                        "https://chatgpt.com/apps"
                    } else {
                        CLAUDE_CONNECTORS_URL
                    }
                    .to_string();
                    let key_url = url.clone();
                    self.focusable(
                        move |_view, _, cx| cx.emit(SettingsViewEvent::OpenUrl(key_url.clone())),
                        self.connector_action(
                            ("connector-manage", 0),
                            i18n::t!(if connector.codex_app_id.is_some() {
                                "settings.connectors_codex_manage"
                            } else {
                                "settings.connectors_manage"
                            }),
                        )
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |_view, _, _window, cx| {
                                cx.emit(SettingsViewEvent::OpenUrl(url.clone()));
                            }),
                        ),
                    )
                }),
        );

        let mut permissions = box_style();
        let mut row_index = 0usize;
        for (group_index, access) in ToolAccess::ALL.into_iter().enumerate() {
            let tools: Vec<&ConnectorTool> = connector
                .tools
                .iter()
                .filter(|tool| tool.access == access)
                .collect();
            if tools.is_empty() {
                continue;
            }
            let (label, sub) = access_label(access);
            let names: Vec<String> = tools.iter().map(|tool| tool.name.clone()).collect();
            let open = self.connectors.expanded == Some(access);
            let segments = self.level_segments(
                "connector-group-level",
                group_index,
                group_level(setting, &tools),
                &connector.name,
                names,
                cx,
            );
            let group_focused =
                self.focus_run(move |view, _, cx| view.toggle_connector_group(access, cx));
            permissions = permissions.child(
                self.focus_ring(
                    group_focused,
                    div()
                        .id(("connector-group", group_index))
                        .role(Role::Button)
                        .aria_label(label.clone())
                        .aria_expanded(open)
                        .flex()
                        .items_center()
                        .gap(px(10.))
                        .px(px(10.))
                        .py(px(8.))
                        .cursor_pointer()
                        .when(row_index > 0, |row| {
                            row.border_t_1().border_color(theme.border)
                        })
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |view, _, _window, cx| {
                                view.toggle_connector_group(access, cx);
                            }),
                        )
                        .child(
                            div()
                                .flex_none()
                                .w(px(12.))
                                .text_color(theme.fg2)
                                .child(if open { "⌄" } else { "›" }),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .child(
                                    div()
                                        .flex()
                                        .items_baseline()
                                        .gap(px(6.))
                                        .text_size(px(12.))
                                        .text_color(theme.fg0)
                                        .child(SharedString::from(label))
                                        .child(
                                            div()
                                                .text_size(px(10.5))
                                                .text_color(theme.fg2)
                                                .child(SharedString::from(tools.len().to_string())),
                                        ),
                                )
                                .child(
                                    div()
                                        .truncate()
                                        .text_size(px(10.5))
                                        .text_color(theme.fg2)
                                        .child(SharedString::from(sub)),
                                ),
                        )
                        .child(segments),
                ),
            );
            row_index += 1;
            if open {
                let mut list = div()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .py(px(4.))
                    .bg(theme.bg1)
                    .border_t_1()
                    .border_color(theme.border);
                for (tool_index, tool) in tools.iter().enumerate() {
                    let segments = self.level_segments(
                        "connector-tool-level",
                        group_index * 1000 + tool_index,
                        Some(tool_level(setting, &tool.name)),
                        &connector.name,
                        vec![tool.name.clone()],
                        cx,
                    );
                    list = list.child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(10.))
                            .pl(px(32.))
                            .pr(px(10.))
                            .py(px(2.))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .font_family(ui::code_font(cx))
                                    .text_size(px(11.))
                                    .text_color(theme.fg1)
                                    .child(SharedString::from(tool.name.clone())),
                            )
                            .child(segments),
                    );
                }
                permissions = permissions.child(list);
            }
        }

        let card = div()
            .w(px(600.))
            .max_h(px(640.))
            .flex()
            .flex_col()
            .rounded(px(12.))
            .bg(theme.bg1)
            .border_1()
            .border_color(theme.border)
            .shadow(vec![gpui::BoxShadow::new(
                px(0.),
                px(12.),
                gpui::hsla(0., 0., 0., 0.5),
            )
            .blur_radius(px(28.))])
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(header)
            .child(
                div()
                    .id("connector-detail-body")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .px(px(16.))
                    .py(px(14.))
                    .child(section_title(
                        i18n::t!("settings.connectors_available_ai"),
                        None,
                    ))
                    .child(claude_row)
                    .child(div().h(px(6.)))
                    .child(section_title(
                        i18n::t!("settings.connectors_permissions"),
                        Some(i18n::t!("settings.connectors_permissions_sub")),
                    ))
                    .child(permissions)
                    .child(
                        div()
                            .text_size(px(10.5))
                            .text_color(theme.fg2)
                            .child(SharedString::from(i18n::t!("settings.connectors_note"))),
                    ),
            );
        Some(
            div()
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .bg(gpui::hsla(0., 0., 0., 0.25))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|view, _, _window, cx| view.close_connector(cx)),
                )
                .child(card)
                .into_any_element(),
        )
    }
}
