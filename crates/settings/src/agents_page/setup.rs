use super::*;
use gpui::{Div, FontWeight, MouseButton, Role};

impl SettingsView {
    /// Setup steps (inside an expanded preparing row). Completed steps show ✓; the next one shows a numbered circle + description + command +
    /// button; later ones show only a faint number (steps must be done in order, so no button for them).
    pub(crate) fn setup_steps_view(
        &self,
        index: usize,
        agent: &acp_client::Agent,
        steps: &[SetupStep],
        known: Option<&AgentReadiness>,
        cx: &mut Context<Self>,
    ) -> Div {
        let theme = self.theme.clone();
        let mut view = div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .pl(px(DETAILS_INSET))
            .pr(px(12.))
            .pb(px(10.));
        match known.map(|found| &found.readiness) {
            Some(Readiness::Unavailable(error)) => {
                return view.child(
                    div()
                        .text_size(px(11.))
                        .text_color(theme.fg1)
                        .child(SharedString::from(add_agent::launch_problem_text(error))),
                );
            }
            None => {
                return view.child(div().text_size(px(11.)).text_color(theme.fg2).child(
                    SharedString::from(i18n::t!("settings.agent_status_checking")),
                ));
            }
            Some(_) => {}
        }
        let next = steps.iter().position(|step| !step.done);
        for (position, step) in steps.iter().enumerate() {
            let is_next = Some(position) == next;
            let number = SharedString::from((position + 1).to_string());
            let marker = div()
                .flex_none()
                .size(px(18.))
                .mt(px(1.))
                .rounded_full()
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(10.))
                .map(|marker| {
                    if step.done {
                        marker.bg(theme.bg3).text_color(theme.fg1).child("✓")
                    } else if is_next {
                        marker
                            .border_1()
                            .border_color(theme.fg1)
                            .text_color(theme.fg0)
                            .child(number)
                    } else {
                        marker
                            .border_1()
                            .border_color(theme.border)
                            .text_color(theme.fg2)
                            .child(number)
                    }
                });
            let mut body = div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(3.))
                .child(
                    div()
                        .text_size(px(12.))
                        .text_color(if is_next { theme.fg0 } else { theme.fg2 })
                        .when(is_next, |title| title.font_weight(FontWeight::SEMIBOLD))
                        .child(SharedString::from(step.title.clone())),
                );
            // While background work is in progress, the activity area says the same thing, so omit the step description.
            let job_running = agent
                .builtin()
                .is_some_and(|kind| self.agent_job(kind.id).is_some());
            if is_next && !job_running {
                if let Some(note) = &step.note {
                    body = body.child(
                        div()
                            .text_size(px(10.5))
                            .text_color(theme.fg2)
                            .child(SharedString::from(note.clone())),
                    );
                }
                if let Some(command) = step.command {
                    body = body.child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .child(
                                div()
                                    .min_w_0()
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
                                    .text_size(px(10.5))
                                    .text_color(theme.fg1)
                                    .child(SharedString::new_static(command)),
                            )
                            .child(
                                self.detail_link(
                                    ("agent-step-copy", index * 10 + position),
                                    i18n::t!("settings.agent_detail_copy"),
                                )
                                .text_size(px(10.5))
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(move |view, _, _window, cx| {
                                        cx.stop_propagation();
                                        view.copy_agent_command(command, cx)
                                    }),
                                ),
                            ),
                    );
                }
            }
            let button = if is_next {
                self.step_button(("agent-step", index * 10 + position), agent, step, cx)
            } else {
                None
            };
            view = view.child(
                div()
                    .flex()
                    .items_start()
                    .gap(px(10.))
                    .child(marker)
                    .child(body)
                    .children(button),
            );
        }
        // Background install / login progress (progress, code input field, failure reason).
        if let Some(job) = agent
            .builtin()
            .and_then(|kind| self.agent_job_view(index, kind, cx))
        {
            view = view.child(job);
        }
        view
    }

    /// The step button (only when there is a command that can be run on this machine). Clicking runs the command in a terminal and,
    /// for built-ins, watches for changes and re-reads the list (completed steps gain a ✓).
    pub(crate) fn step_button(
        &self,
        id: (&'static str, usize),
        agent: &acp_client::Agent,
        step: &SetupStep,
        cx: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
        // What the click does: install in the background / log in in the background / run the command in a terminal.
        #[derive(Clone, Copy)]
        enum Press {
            Install(&'static acp_client::AgentKind),
            Login(&'static acp_client::AgentKind),
            Run(&'static str),
        }
        let press = match (step.background, agent.builtin(), step.kind) {
            (true, Some(kind), StepKind::Login) => Press::Login(kind),
            (true, Some(kind), _) => Press::Install(kind),
            _ => Press::Run(step.command.filter(|_| step.runnable)?),
        };
        // Disable while background work is running or a failure is shown (the activity area has "Retry").
        if let Some(kind) = agent.builtin() {
            if self.agent_job(kind.id).is_some() {
                return None;
            }
        }
        let theme = self.theme.clone();
        let agent_index = agent.builtin().and_then(|kind| {
            acp_client::AGENTS
                .iter()
                .position(|known| known.id == kind.id)
        });
        let press_step = move |view: &mut SettingsView, cx: &mut Context<SettingsView>| match press
        {
            Press::Install(kind) => view.start_agent_setup(kind, cx),
            Press::Login(kind) => view.start_agent_login(kind, cx),
            Press::Run(command) => match agent_index {
                Some(agent_index) => view.run_agent_command(agent_index, command, cx),
                None => cx.emit(SettingsViewEvent::RunCommand {
                    command: command.to_string(),
                    title: command_tab_title(None, command),
                }),
            },
        };
        let mouse_step = press_step;
        let key_step = press_step;
        let label = step.button.clone();
        let focused = self.focus_run(move |view, _, cx| key_step(view, cx));
        Some(
            self.focus_ring(
                focused,
                div()
                    .id(id)
                    .role(Role::Button)
                    .aria_label(label.clone())
                    .flex_none()
                    .h(px(24.))
                    .px(px(10.))
                    .flex()
                    .items_center()
                    .rounded(px(5.))
                    .bg(theme.bg3)
                    .border_1()
                    .border_color(theme.border)
                    .text_size(px(11.5))
                    .text_color(theme.fg0)
                    .whitespace_nowrap()
                    .cursor_pointer()
                    .hover(|style| style.border_color(theme.fg2))
                    .child(SharedString::from(label))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |view, _, _window, cx| {
                            cx.stop_propagation();
                            mouse_step(view, cx);
                        }),
                    ),
            )
            .into_any_element(),
        )
    }

    /// The status text (no hue; distinguish by text weight instead).
    pub(crate) fn status_line(&self, assessment: &Assessment) -> gpui::AnyElement {
        let theme = self.theme.clone();
        let line = |color: Hsla, text: String| {
            div()
                .text_size(px(11.))
                .text_color(color)
                .child(SharedString::from(text))
                .into_any_element()
        };
        let found = match assessment {
            Assessment::Disabled => {
                return line(theme.fg2, i18n::t!("settings.agent_status_disabled"))
            }
            Assessment::Checking => {
                return line(theme.fg2, i18n::t!("settings.agent_status_checking"))
            }
            Assessment::Known(found) => found,
        };
        match &found.readiness {
            Readiness::Ready => line(theme.fg1, i18n::t!("settings.agent_status_ready")),
            Readiness::Unverified => line(theme.fg0, i18n::t!("settings.agent_status_unverified")),
            Readiness::Missing(items) => div()
                .flex()
                .flex_wrap()
                .gap(px(4.))
                .text_size(px(11.))
                .child(
                    div()
                        .text_color(theme.fg1)
                        .child(SharedString::from(i18n::t!(
                            "settings.agent_status_missing"
                        ))),
                )
                .child(
                    div().text_color(theme.fg0).child(SharedString::from(
                        items
                            .iter()
                            .map(missing_text)
                            .collect::<Vec<_>>()
                            .join(&i18n::t!("settings.agent_missing_separator")),
                    )),
                )
                .into_any_element(),
            Readiness::Unavailable(error) => line(theme.fg0, add_agent::launch_problem_text(error)),
        }
    }
}
