use super::*;
use gpui::{Div, MouseButton};

impl SettingsView {
    // ── AI Agents (the "AI Agents" page; list in agents_page) ────────────────────────

    /// Default permission mode (O16): a choice of "Agent Default" / "Proceed Without Asking (Yolo)"
    /// plus a list of modes remembered from pill selections (press to forget). Choosing one clears
    /// all remembered modes and aligns them at once.
    pub(crate) fn permission_default_rows(
        &self,
        settings: &Settings,
        cx: &mut Context<Self>,
    ) -> Div {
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

    pub(crate) fn choose_permission_default(&mut self, value: &str, cx: &mut Context<Self>) {
        let result = set_permission_default(cx, value);
        self.report_save(result, cx);
        cx.notify();
    }

    pub(crate) fn forget_remembered_mode(&mut self, agent_id: &str, cx: &mut Context<Self>) {
        let result = forget_agent_config_default(cx, agent_id, "mode");
        self.report_save(result, cx);
        cx.notify();
    }
}
