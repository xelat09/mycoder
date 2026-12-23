//! Rendering of a question transcript turn: the interactive card while the agent waits, and the
//! compact record of the question and its answer afterwards.

use super::*;
use gpui::Role;

impl AgentPanel {
    /// One question row in the transcript. The same entry is interactive while it waits and a
    /// plain record once it is answered, so nothing jumps out of the conversation.
    pub(crate) fn render_question_entry(
        &self,
        index: usize,
        record: &QuestionRecord,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        match self
            .active_pending()
            .filter(|pending| pending.entry_index == index)
        {
            Some(pending) => self.render_pending_question(index, pending, cx),
            None => self.render_question_record(index, record, cx),
        }
    }

    /// Header line of a question row: dot + "Question", plus the wait time while it still waits.
    fn question_header(&self, color: Hsla, muted: bool, waited: Option<u64>) -> impl IntoElement {
        let theme = &self.theme;
        let tone = if muted { color.alpha(0.75) } else { color };
        div()
            .flex()
            .items_center()
            .gap(px(6.))
            .child(div().size(px(7.)).flex_none().rounded_full().bg(tone))
            .child(
                div()
                    .text_size(px(12.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(tone)
                    .child(SharedString::from(i18n::t!("agent.question_header"))),
            )
            .children(waited.map(|secs| {
                div()
                    .flex_1()
                    .text_size(px(11.))
                    .text_color(theme.fg2)
                    .child(SharedString::from(i18n::t!(
                        "agent.question_waiting",
                        "secs" => secs
                    )))
            }))
    }

    /// Whether the field's label adds information beyond the question text. Claude's AskUserQuestion
    /// puts the real question in the label and a generic sentence in `message`; the bridge's auto
    /// names (`question_0`) carry nothing and are hidden.
    fn question_label_worth_showing(field: &ElicitationField, message: &str) -> bool {
        let label = field.label.trim();
        if label.is_empty() || label == message.trim() {
            return false;
        }
        !label
            .strip_prefix("question_")
            .is_some_and(|rest| !rest.is_empty() && rest.chars().all(|c| c.is_ascii_digit()))
    }

    /// The live card: message, every field with its choices and Other input, then the actions.
    /// The row shares the "your move" surface with the user's own prompts (tinted, thread-color
    /// edge), so "the agent is waiting for you" reads at a glance.
    fn render_pending_question(
        &self,
        index: usize,
        pending: &PendingElicitation,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let theme = self.theme.clone();
        let color = self.active_color();
        let selected = pending.current_target();
        let container_handle = pending.focus.handle.clone();
        let all_answered = pending.answers().is_some();
        let waited = pending.since.elapsed().as_secs();

        // The column accumulates the row's content; the surface (thread-color edge + tint) wraps it.
        let mut column = div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .gap(px(9.))
            .px(px(11.))
            .py(px(9.))
            .child(self.question_header(color, false, Some(waited)))
            .child(
                div()
                    .text_size(px(13.))
                    .text_color(theme.fg0)
                    .child(pending.message.clone()),
            );

        let mut option_id = 0usize;
        for (field_index, field) in pending.fields.iter().enumerate() {
            let mut group = div().flex().flex_col().gap(px(4.));
            if Self::question_label_worth_showing(field, pending.message.as_ref()) {
                group =
                    group.child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(5.))
                            .text_size(px(12.))
                            .text_color(theme.fg1)
                            .child(SharedString::from(field.label.clone()))
                            .when(field.multi, |label| {
                                label.child(div().text_size(px(11.)).text_color(theme.fg2).child(
                                    SharedString::from(i18n::t!("agent.question_choose_any")),
                                ))
                            }),
                    );
            }
            for (option_index, option) in field.options.iter().enumerate() {
                let is_selected = pending
                    .selections
                    .get(&field.name)
                    .is_some_and(|values| values.contains(&option.value));
                let targeted = selected
                    == Some(QuestionTarget::Option {
                        field: field_index,
                        option: option_index,
                    });
                let field_name = field.name.clone();
                let value = option.value.clone();
                let description = option.description.clone();
                let title = SharedString::from(option.title.clone());
                let aria = match &description {
                    Some(description) => format!("{title}. {description}"),
                    None => title.to_string(),
                };
                let marker = selection_marker(is_selected, field.multi, color, &theme);
                let row = div()
                    .id(("question-option", index * 1000 + option_id))
                    .debug_selector({
                        let field_name = field.name.clone();
                        let value = option.value.clone();
                        move || format!("question-option-{field_name}-{value}")
                    })
                    .role(Role::Button)
                    .aria_label(aria)
                    .aria_selected(is_selected)
                    .flex()
                    .items_center()
                    .gap(px(9.))
                    .px(px(8.))
                    .py(px(5.))
                    .rounded(px(6.))
                    .when(is_selected, |row| row.bg(theme.bg3))
                    .when(targeted, |row| row.border_1().border_color(theme.fg1))
                    .cursor_pointer()
                    .hover(|style| style.bg(theme.bg3))
                    .child(marker)
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(1.))
                            .child(
                                div()
                                    .text_size(px(13.))
                                    .text_color(if is_selected { theme.fg0 } else { theme.fg1 })
                                    .child(title),
                            )
                            .children(description.map(|description| {
                                div()
                                    .text_size(px(12.))
                                    .text_color(theme.fg2)
                                    .child(SharedString::from(description))
                            })),
                    )
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |panel, _, window, cx| {
                            cx.stop_propagation();
                            panel.choose_elicitation_option(field_name.clone(), value.clone(), cx);
                            panel.refocus_after_question(window, cx);
                        }),
                    );
                group = group.child(row);
                option_id += 1;
            }
            if let Some(input) = pending.custom_inputs.get(&field.name) {
                group = group.child(self.render_other_input(
                    index,
                    field_index,
                    field,
                    input,
                    pending,
                    cx,
                ));
            }
            column = column.child(group);
        }

        let submit_enabled = all_answered;
        let submit_targeted = selected == Some(QuestionTarget::Submit);
        let column = column.child(
            div()
                .flex()
                .items_center()
                .gap(px(8.))
                .child(
                    div()
                        .text_size(px(11.))
                        .text_color(theme.fg2)
                        .child(SharedString::from(i18n::t!("agent.question_keys"))),
                )
                .child(div().flex_1())
                .child(
                    div()
                        .id(("question-decline", index))
                        .debug_selector(|| "question-decline".to_string())
                        .role(Role::Button)
                        .aria_label(i18n::t!("agent.elicitation_decline"))
                        .px(px(11.))
                        .py(px(4.))
                        .rounded(px(6.))
                        .border_1()
                        .border_color(theme.fg2.alpha(0.38))
                        .text_size(px(12.))
                        .text_color(theme.fg1)
                        .cursor_pointer()
                        .hover(|style| style.text_color(theme.fg0).bg(theme.bg3))
                        .child(SharedString::from(i18n::t!("agent.elicitation_decline")))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|panel, _, window, cx| {
                                cx.stop_propagation();
                                panel.decline_elicitation(cx);
                                panel.focus_composer(window, cx);
                            }),
                        ),
                )
                .child(
                    div()
                        .id(("question-submit", index))
                        .debug_selector(|| "question-submit".to_string())
                        .role(Role::Button)
                        .aria_label(i18n::t!("agent.elicitation_submit"))
                        .aria_disabled(!submit_enabled)
                        .px(px(14.))
                        .py(px(4.))
                        .rounded(px(6.))
                        .text_size(px(12.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .when(submit_targeted, |button| {
                            button.border_1().border_color(theme.fg0)
                        })
                        .when(submit_enabled, |button| {
                            button
                                .bg(color)
                                .text_color(theme.bg0)
                                .cursor_pointer()
                                .hover(|style| style.opacity(0.85))
                        })
                        .when(!submit_enabled, |button| {
                            button
                                .border_1()
                                .border_color(theme.fg2.alpha(0.38))
                                .text_color(theme.fg2)
                                .tooltip(Tooltip::text(
                                    i18n::t!("agent.question_submit_hint"),
                                    theme.clone(),
                                ))
                        })
                        .child(SharedString::from(i18n::t!("agent.elicitation_submit")))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|panel, _, window, cx| {
                                cx.stop_propagation();
                                if panel.submit_elicitation_at(panel.active, cx) {
                                    panel.focus_composer(window, cx);
                                } else {
                                    panel.focus_question_card(window, cx);
                                }
                            }),
                        ),
                ),
        );

        // The surface: tinted "your move" box with a thread-color edge, one focus target for the
        // whole card (clicking anywhere keeps the card focused; the panel root must not bounce
        // the focus back to the composer).
        div()
            .id(("question-card", index))
            .debug_selector(|| "question-card".to_string())
            .role(Role::Region)
            .aria_label(i18n::t!("agent.question_header"))
            .track_focus(&container_handle)
            .flex()
            .items_stretch()
            .rounded(px(7.))
            .overflow_hidden()
            .bg(theme.bg2)
            .on_key_down(cx.listener(Self::on_question_key_down))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |_, _, window, cx| {
                    cx.stop_propagation();
                    window.focus(&container_handle, cx);
                }),
            )
            .child(div().w(px(2.)).flex_none().bg(color))
            .child(column)
            .into_any_element()
    }

    /// The free-text Other field: a real one-line input with padding, a focus border and a
    /// placeholder that does not swallow the click.
    fn render_other_input(
        &self,
        index: usize,
        field_index: usize,
        field: &ElicitationField,
        input: &Entity<EditorView>,
        pending: &PendingElicitation,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let theme = self.theme.clone();
        let color = self.active_color();
        let blank = pending
            .custom_texts
            .get(&field.name)
            .is_none_or(|text| text.is_empty());
        let written = !pending.custom_text(&field.name).is_empty();
        let placeholder = if field.multi {
            i18n::t!("agent.elicitation_custom_multi")
        } else {
            i18n::t!("agent.elicitation_custom_single")
        };
        let input = input.clone();
        let input_handle = input.read(cx).focus_handle(cx);
        let debug_name = field.name.clone();
        div()
            .id(("question-other", index * 100 + field_index))
            .debug_selector(move || format!("question-input-{debug_name}"))
            .role(Role::TextInput)
            .aria_label(i18n::t!("agent.question_other"))
            .flex()
            .items_center()
            .gap(px(6.))
            .h(px(32.))
            .px(px(9.))
            .rounded(px(6.))
            .border_1()
            // `border` vanishes on the bg2 surface, so an untouched field uses muted fg instead.
            .border_color(if written {
                color
            } else {
                theme.fg2.alpha(0.38)
            })
            .bg(theme.bg0)
            .cursor(CursorStyle::IBeam)
            .capture_action(
                cx.listener(|panel, _: &editor_view::TabIndent, window, cx| {
                    cx.stop_propagation();
                    panel.move_question_target_from(window, 1, true, cx);
                }),
            )
            .capture_action(cx.listener(|panel, _: &editor_view::Outdent, window, cx| {
                cx.stop_propagation();
                panel.move_question_target_from(window, -1, true, cx);
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |_, _, window, cx| {
                    // The placeholder is drawn over the input; clicking anywhere in the box
                    // must still put the caret in the field. Without stop_propagation the panel
                    // root hands focus back to the composer and typing goes there instead.
                    cx.stop_propagation();
                    window.focus(&input_handle, cx);
                }),
            )
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_w_0()
                    // Without an explicit height it collapses to one line and the text is
                    // invisible (same as the search field).
                    .h(px(22.))
                    .child(input)
                    .when(blank, |slot| {
                        slot.child(
                            div()
                                .absolute()
                                .top(px(2.))
                                .left(px(0.))
                                .text_size(px(12.5))
                                .text_color(theme.fg2)
                                .child(SharedString::from(placeholder)),
                        )
                    }),
            )
            .into_any_element()
    }

    /// The settled record: what was asked and how it ended, in muted text.
    fn render_question_record(
        &self,
        index: usize,
        record: &QuestionRecord,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let theme = self.theme.clone();
        let color = self.active_color();
        let (answer, tone) = match record.outcome {
            Some(QuestionOutcome::Answered) if !record.answer.is_empty() => {
                (SharedString::from(record.answer.join(" · ")), theme.fg1)
            }
            Some(QuestionOutcome::Answered) => (
                SharedString::from(i18n::t!("agent.question_unanswered")),
                theme.fg2,
            ),
            Some(QuestionOutcome::Declined) => (
                SharedString::from(i18n::t!("agent.question_declined")),
                theme.fg2,
            ),
            Some(QuestionOutcome::Cancelled) => (
                SharedString::from(i18n::t!("agent.question_cancelled")),
                theme.fg2,
            ),
            None => (
                SharedString::from(i18n::t!("agent.question_unanswered")),
                theme.fg2,
            ),
        };
        div()
            .id(("question-record", index))
            .debug_selector(|| "question-record".to_string())
            .role(Role::Region)
            .aria_label(i18n::t!("agent.question_header"))
            .flex()
            .flex_col()
            .gap(px(4.))
            .child(self.question_header(color, true, None))
            .child(
                div()
                    .text_size(px(12.5))
                    .text_color(theme.fg1)
                    .child(self.selectable_text(record.message.clone(), cx)),
            )
            .child(
                div()
                    .flex()
                    .items_start()
                    .gap(px(6.))
                    .text_size(px(12.))
                    .text_color(tone)
                    .child(div().flex_none().text_color(color.alpha(0.8)).child("↳"))
                    .child(self.selectable_text(answer, cx)),
            )
            .into_any_element()
    }
}

/// Choice marker: a filled circle for single-select, a checked square for multi-select.
fn selection_marker(selected: bool, multi: bool, color: Hsla, theme: &Theme) -> gpui::AnyElement {
    div()
        .flex_none()
        .size(px(14.))
        .flex()
        .items_center()
        .justify_center()
        .border_1()
        .border_color(if selected {
            color
        } else {
            theme.fg2.alpha(0.6)
        })
        .when(selected, |marker| marker.bg(color))
        .when(multi, |marker| marker.rounded(px(3.)))
        .when(!multi, |marker| marker.rounded_full())
        .when(selected, |marker| {
            marker.child(div().text_size(px(10.)).text_color(theme.bg0).child("✓"))
        })
        .into_any_element()
}
