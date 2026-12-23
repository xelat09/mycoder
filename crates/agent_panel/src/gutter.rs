use super::*;
use gpui::Role;

/// Operations shown on the goal row (O17): among those the agent accepts, the ones fitting the current state.
pub(crate) fn goal_actions_for(
    status: acp_client::GoalStatus,
    supported: &[acp_client::GoalAction],
) -> Vec<acp_client::GoalAction> {
    use acp_client::{GoalAction, GoalStatus};
    let fitting = match status {
        GoalStatus::Active | GoalStatus::Blocked => vec![GoalAction::Pause, GoalAction::Clear],
        GoalStatus::Paused | GoalStatus::Limited => vec![GoalAction::Resume, GoalAction::Clear],
        GoalStatus::Complete | GoalStatus::Other => vec![GoalAction::Clear],
    };
    fitting
        .into_iter()
        .filter(|action| supported.contains(action))
        .collect()
}

impl AgentPanel {
    /// Workbench work gutter (spec "work side gutter"): a collapsible work column placed to the right of the transcript column.
    /// Sections are Todos / Queued / Goal / Threads / Context, and **sections with no content are not shown**.
    /// Things that demand an answer, such as approval cards, stay out of the gutter and
    /// remain docked just above the composer (spec "cards stay docked above the composer").
    pub(crate) fn render_gutter(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let theme = self.theme.clone();
        let todos = self.render_gutter_todos(cx);
        let queued = self.render_gutter_queued(cx);
        let goal = self.render_gutter_goal(cx);
        let threads = self.render_gutter_threads(cx);
        let context = self.render_gutter_context(cx);
        div()
            .id("work-gutter")
            .flex_none()
            .flex()
            .flex_col()
            .gap(px(6.))
            .w(px(GUTTER_WIDTH))
            .h_full()
            .overflow_y_scroll()
            .bg(theme.bg0)
            .border_l_1()
            .border_color(theme.border)
            .p(px(6.))
            .children(todos)
            .children(queued)
            .children(goal)
            .children(threads)
            .children(context)
            .into_any_element()
    }

    /// Common frame for a gutter section: heading (▾/▸ + title + note) and body shown only when open.
    /// Pressing it runs `toggle` (flips that section's open flag).
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn gutter_section(
        &self,
        id: &'static str,
        open: bool,
        title: SharedString,
        note: Option<SharedString>,
        body: gpui::AnyElement,
        toggle: impl Fn(&mut Self, &MouseDownEvent, &mut Window, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let theme = self.theme.clone();
        // No box around the section: the gutter used to be a card inside a card inside a card.
        // A heading with a hover surface and the open body are enough structure.
        div()
            .id(SharedString::from(id))
            .flex_none()
            .flex()
            .flex_col()
            .child(
                div()
                    .id(SharedString::from(format!("{id}-head")))
                    .role(Role::Button)
                    .aria_label(title.clone())
                    .aria_expanded(open)
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .px(px(8.))
                    .py(px(5.))
                    .cursor_pointer()
                    .hover(|style| style.bg(theme.bg2))
                    .child(
                        div()
                            .flex_none()
                            .text_size(px(9.))
                            .text_color(theme.fg2)
                            .child(if open { "▾" } else { "▸" }),
                    )
                    .child(
                        div()
                            .flex_none()
                            .text_size(px(11.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.fg1)
                            .child(title),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_size(px(10.))
                            .text_color(theme.fg2)
                            .children(note),
                    )
                    .on_mouse_down(MouseButton::Left, cx.listener(toggle)),
            )
            .when(open, |section| {
                section.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(3.))
                        .px(px(8.))
                        .pb(px(7.))
                        .child(body),
                )
            })
            .into_any_element()
    }

    /// Todos section (successor to the old render_plan / persistent checklist above the transcript).
    /// Heading shows progress and the in-progress item; body shows all items (● = in progress, thread color / ☒ = done / ☐ = not started).
    pub(crate) fn render_gutter_todos(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let thread = self.threads.get(self.active)?;
        if thread.plan.is_empty() {
            return None;
        }
        let theme = self.theme.clone();
        let color = thread.color;
        let (done, total) = thread.plan_progress();
        let current = thread
            .plan
            .iter()
            .find(|item| item.status == PlanStatus::InProgress)
            .map(|item| item.content.clone());
        let note = Some(SharedString::from(match current {
            Some(current) => format!("{done}/{total} · {}", flatten_digest_line(&current)),
            None => format!("{done}/{total}"),
        }));
        let mut body = div().flex().flex_col().gap(px(3.));
        for item in &thread.plan {
            let (mark, mark_color, text_color) = match item.status {
                PlanStatus::Completed => ("☒", theme.fg2, theme.fg2),
                PlanStatus::InProgress => ("●", color, theme.fg0),
                PlanStatus::Pending => ("☐", theme.fg2, theme.fg1),
            };
            body = body.child(
                div()
                    .flex()
                    .items_start()
                    .gap(px(6.))
                    .text_size(px(11.5))
                    .child(div().flex_none().text_color(mark_color).child(mark))
                    .child(div().text_color(text_color).child(item.content.clone())),
            );
        }
        Some(self.gutter_section(
            "gutter-todos",
            self.gutter_todos_open,
            SharedString::from(i18n::t!("agent.todos")),
            note,
            body.into_any_element(),
            |this, _, _window, cx| {
                this.gutter_todos_open = !this.gutter_todos_open;
                cx.notify();
            },
            cx,
        ))
    }

    /// Threads section: overview of all threads (state dot + name + one-line digest).
    /// Purpose: grasp state without opening them (the permanent home for spec "live thread digests").
    /// If there are no threads, hide the whole section (same as other empty sections).
    pub(crate) fn render_gutter_threads(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        if self.threads.is_empty() {
            return None;
        }
        let theme = self.theme.clone();
        let active = self.active;
        let rows = self.threads.iter().enumerate().map(|(index, thread)| {
            let is_active = index == active;
            let color = thread.color;
            let digest = thread.digest_line();
            div()
                .id(("gutter-thread-row", index))
                .flex_none()
                .flex()
                .flex_col()
                .gap(px(1.))
                .px(px(6.))
                .py(px(3.))
                .rounded(px(5.))
                .cursor_pointer()
                .when(is_active, |element| element.bg(theme.bg2))
                .hover(|style| style.bg(theme.bg2))
                // First line: state dot + agent badge + name (active is marked with a thread-color left bar).
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .child(
                            div()
                                .w(px(2.))
                                .h(px(10.))
                                .rounded(px(1.))
                                .flex_none()
                                .bg(if is_active { color } else { theme.bg0 }),
                        )
                        .child(activity_dot(
                            ("gutter-dot", index),
                            7.0,
                            color,
                            thread.activity(),
                        ))
                        .child(agent_badge(&thread.agent, 12.0))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .text_size(px(11.5))
                                .text_color(if is_active || wants_attention(thread.activity()) {
                                    theme.fg0
                                } else {
                                    theme.fg1
                                })
                                .child(thread.name.clone()),
                        ),
                )
                // Second line: digest (fg2, flattened to one line).
                .child(
                    div()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .text_size(px(10.))
                        .text_color(theme.fg2)
                        .child(digest),
                )
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, window, cx| {
                        this.switch_thread(index, cx);
                        this.mark_thread_viewed(index, cx);
                        this.focus_composer(window, cx);
                    }),
                )
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(move |this, event: &MouseDownEvent, _window, cx| {
                        cx.stop_propagation();
                        this.open_thread_menu(index, event.position, cx);
                    }),
                )
        });
        Some(
            self.gutter_section(
                "gutter-threads",
                self.gutter_threads_open,
                SharedString::from(i18n::t!("agent.gutter_threads")),
                None,
                div()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .children(rows)
                    .into_any_element(),
                |this, _, _window, cx| {
                    this.gutter_threads_open = !this.gutter_threads_open;
                    cx.notify();
                },
                cx,
            ),
        )
    }
}

impl AgentPanel {
    /// Always show the goal the agent is pursuing (`/goal`, O2) as one line just above the composer.
    /// Codex / Claude send goal and state via `SessionInfoUpdate._meta.goal`. The surface survives a session drop
    /// Goal section (successor to the old render_goal / standing row above the composer). Goal (`/goal`) body +
    /// state + operations advertised by the agent (pause / resume / cancel). Hidden if absent.
    pub(crate) fn render_gutter_goal(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let thread = self.threads.get(self.active)?;
        let goal = thread.goal.as_ref()?;
        let theme = self.theme.clone();
        let actions = goal_actions_for(goal.status, &thread.goal_actions);
        let status = match goal.status {
            acp_client::GoalStatus::Active => Some(i18n::t!("agent.goal_status_active")),
            acp_client::GoalStatus::Paused => Some(i18n::t!("agent.goal_status_paused")),
            acp_client::GoalStatus::Blocked => Some(i18n::t!("agent.goal_status_blocked")),
            acp_client::GoalStatus::Complete => Some(i18n::t!("agent.goal_status_complete")),
            acp_client::GoalStatus::Limited => Some(i18n::t!("agent.goal_status_limited")),
            acp_client::GoalStatus::Other => None,
        };
        let objective = SharedString::from(goal.objective.clone());
        let mut body = div()
            .flex()
            .flex_col()
            .gap(px(4.))
            .child(
                div()
                    .min_w_0()
                    .text_size(px(11.5))
                    .text_color(theme.fg1)
                    .child(objective.clone()),
            )
            .children(status.map(|status| {
                div()
                    .text_size(px(10.))
                    .text_color(theme.fg2)
                    .child(SharedString::from(status))
            }));
        for action in actions {
            let label = match action {
                acp_client::GoalAction::Pause => i18n::t!("agent.goal_pause"),
                acp_client::GoalAction::Resume => i18n::t!("agent.goal_resume"),
                acp_client::GoalAction::Clear => i18n::t!("agent.goal_clear"),
            };
            let id = match action {
                acp_client::GoalAction::Pause => "goal-pause",
                acp_client::GoalAction::Resume => "goal-resume",
                acp_client::GoalAction::Clear => "goal-clear",
            };
            body = body.child(
                div()
                    .id(id)
                    .flex_none()
                    .px(px(7.))
                    .py(px(2.))
                    .mr_auto()
                    .rounded(px(5.))
                    .border_1()
                    .border_color(theme.border)
                    .text_size(px(10.5))
                    .text_color(theme.fg1)
                    .cursor_pointer()
                    .hover(|style| style.bg(theme.bg3).text_color(theme.fg0))
                    .child(SharedString::from(label))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |panel, _, _window, cx| {
                            cx.stop_propagation();
                            panel.send_goal_action(action, cx);
                        }),
                    ),
            );
        }
        Some(self.gutter_section(
            "gutter-goal",
            self.gutter_goal_open,
            SharedString::from(i18n::t!("agent.gutter_goal")),
            None,
            body.into_any_element(),
            |this, _, _window, cx| {
                this.gutter_goal_open = !this.gutter_goal_open;
                cx.notify();
            },
            cx,
        ))
    }

    /// Send a goal operation (active thread, O17). The result shows up in the goal state the agent re-sends.
    pub(crate) fn send_goal_action(
        &mut self,
        action: acp_client::GoalAction,
        cx: &mut Context<Self>,
    ) {
        let Some(thread) = self.threads.get(self.active) else {
            return;
        };
        if let Some(command_tx) = thread.command_tx.as_ref() {
            command_tx.unbounded_send(SessionCommand::Goal(action)).ok();
        }
        cx.notify();
    }

    /// Queued section (successor to the old render_queued_prompts card above the composer).
    /// Show a steering awaiting a response at the top as `Steering…`, followed by queued lines.
    /// The row's "Now" is labeled `Steer now` for agents that support steering; otherwise (and for slash commands)
    /// `Interrupt and send now`. Disabled while awaiting a steering response (one at a time).
    pub(crate) fn render_gutter_queued(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let thread = self.threads.get(self.active)?;
        let steering = thread.steering.as_ref().map(|steer| steer.prompt.clone());
        if thread.queued_prompts.is_empty() && steering.is_none() {
            return None;
        }
        let theme = self.theme.clone();
        let color = thread.color;
        let steerable = thread.steerable;
        let prompts = thread.queued_prompts.clone();
        let count = prompts.len() + usize::from(steering.is_some());
        let row = |preview: &str| {
            div()
                .flex()
                .items_center()
                .gap(px(6.))
                .rounded(px(7.))
                .bg(theme.bg2)
                .border_1()
                .border_color(color.alpha(0.4))
                .px(px(9.))
                .py(px(5.))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_size(px(11.5))
                        .text_color(theme.fg1)
                        .child(step_args_preview("", preview)),
                )
        };
        let mut body = div().flex().flex_col().gap(px(4.));
        if let Some(prompt) = &steering {
            body = body.child(
                row(prompt).child(
                    div()
                        .flex_none()
                        .px(px(7.))
                        .py(px(2.))
                        .text_size(px(10.5))
                        .text_color(theme.fg2)
                        .child(SharedString::from(i18n::t!("agent.queue_steering"))),
                ),
            );
        }
        for (index, prompt) in prompts.iter().enumerate() {
            let label = if steerable && !is_slash_command(prompt) {
                i18n::t!("agent.queue_steer_now")
            } else {
                i18n::t!("agent.queue_send_now")
            };
            let send_now = div()
                .id(("queue-send-now", index))
                .flex_none()
                .px(px(7.))
                .py(px(2.))
                .rounded(px(5.))
                .border_1()
                .border_color(theme.border)
                .text_size(px(10.5))
                .child(SharedString::from(label));
            // Disabled while awaiting a steering response (one at a time; `send_queued_now` ignores presses too).
            let send_now = if steering.is_some() {
                send_now.text_color(theme.fg2)
            } else {
                send_now
                    .text_color(theme.fg1)
                    .cursor_pointer()
                    .hover(|style| style.bg(theme.bg3).text_color(theme.fg0))
                    .on_mouse_down(
                        gpui::MouseButton::Left,
                        cx.listener(move |panel, _, _window, cx| {
                            cx.stop_propagation();
                            panel.send_queued_now(index, cx);
                        }),
                    )
            };
            body = body.child(
                row(prompt).child(send_now).child(
                    div()
                        .id(("queue-remove", index))
                        .flex_none()
                        .text_size(px(11.))
                        .text_color(theme.fg2)
                        .cursor_pointer()
                        .hover(|style| style.text_color(theme.fg0))
                        .child("✕")
                        .on_mouse_down(
                            gpui::MouseButton::Left,
                            cx.listener(move |panel, _, _window, cx| {
                                cx.stop_propagation();
                                panel.remove_queued_prompt(index, cx);
                            }),
                        ),
                ),
            );
        }
        Some(self.gutter_section(
            "gutter-queued",
            self.gutter_queued_open,
            SharedString::from(i18n::t!("agent.gutter_queued")),
            Some(SharedString::from(i18n::t!(
                "agent.gutter_queued_note",
                "n" => count
            ))),
            body.into_any_element(),
            |this, _, _window, cx| {
                this.gutter_queued_open = !this.gutter_queued_open;
                cx.notify();
            },
            cx,
        ))
    }

    /// Context section: @chips attached to every send (＋ to add, × to remove) and results from `!` commands
    /// that are queued for the next send. Successor to the attachment row above the composer (spec "work side
    /// gutter"). Always show the section (even when empty there is ＋, so the add entry point is not hidden).
    pub(crate) fn render_gutter_context(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let theme = self.theme.clone();
        let context: Vec<SharedString> = self
            .threads
            .get(self.active)
            .map(|thread| thread.context.clone())
            .unwrap_or_default();
        let mut body = div().flex().flex_col().gap(px(4.));
        if !context.is_empty() {
            body = body.children(context.into_iter().enumerate().map(|(index, path)| {
                // Use **short readable names** on chips and show the full text in a tooltip
                // (a pasted image's cache path would be long and unreadable).
                let label = self
                    .context_labels
                    .get(&path)
                    .cloned()
                    .unwrap_or_else(|| context_chip_label(&path));
                let theme_for_tip = theme.clone();
                div()
                    .id(("gutter-context-chip", index))
                    .role(Role::ListItem)
                    .aria_label(label.clone())
                    .aria_description(path.clone())
                    .flex()
                    .items_center()
                    .gap(px(4.))
                    .min_w_0()
                    .px(px(7.))
                    .py(px(2.))
                    .rounded(px(6.))
                    .bg(theme.bg3)
                    .text_size(px(10.5))
                    .text_color(theme.fg1)
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .child(label),
                    )
                    // State here that the chip remains after sending, i.e. it attaches to the next send too (2026-09-30
                    // when the author wondered "is it sent every time? or actually not?").
                    .tooltip(Tooltip::text(
                        i18n::t!("agent.attach_chip_tip", "path" => path.clone()),
                        theme_for_tip,
                    ))
                    .child(
                        div()
                            .id(("gutter-context-chip-x", index))
                            .role(Role::Button)
                            .aria_label(i18n::t!("agent.attach_chip_tip", "path" => path.clone()))
                            .flex_none()
                            .text_color(theme.fg2)
                            .cursor_pointer()
                            .hover(|style| style.text_color(theme.fg0))
                            .child("×")
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |this, _, _window, cx| {
                                    this.remove_context(index, cx)
                                }),
                            ),
                    )
            }));
        }
        // Results of `!` commands queued for the next send (#37).
        body = body.children(self.render_shell_chips(cx));
        body = body.child(
            div()
                .id("gutter-add-context")
                .role(Role::Button)
                .aria_label(i18n::t!("agent.attach_tip"))
                .flex()
                .items_center()
                .px(px(7.))
                .py(px(3.))
                .mr_auto()
                .rounded(px(6.))
                .border_1()
                .border_color(if self.context_picker.is_some() {
                    theme.fg1
                } else {
                    theme.border
                })
                .text_size(px(10.5))
                .text_color(if self.context_picker.is_some() {
                    theme.fg0
                } else {
                    theme.fg2
                })
                .cursor_pointer()
                .hover(|style| style.text_color(theme.fg0).border_color(theme.fg1))
                .child("＋ context")
                .tooltip(Tooltip::text(i18n::t!("agent.attach_tip"), theme.clone()))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, window, cx| {
                        // Do not let the ancestor (Workspace root)'s track_focus steal focus back (#39).
                        cx.stop_propagation();
                        this.toggle_context_menu(window, cx)
                    }),
                ),
        );
        Some(self.gutter_section(
            "gutter-context",
            self.gutter_context_open,
            SharedString::from(i18n::t!("agent.gutter_context")),
            Some(SharedString::from(i18n::t!("agent.gutter_context_note"))),
            body.into_any_element(),
            |this, _, _window, cx| {
                this.gutter_context_open = !this.gutter_context_open;
                cx.notify();
            },
            cx,
        ))
    }
}
