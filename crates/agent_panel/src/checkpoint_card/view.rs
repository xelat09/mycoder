use super::*;
use gpui::Role;

/// Maximum diff lines drawn per file in Review (the card is a preview, not a full diff viewer).
const REVIEW_MAX_LINES: usize = 300;

impl AgentPanel {
    /// One checkpoint entry: header (label + Review / Undo turn / Keep) and, unless kept, the file
    /// rows with per-file Undo / Keep, the lock reason and the expanded diff review.
    pub(crate) fn render_checkpoint_card(
        &self,
        checkpoint_id: i64,
        label: &SharedString,
        color: Hsla,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let theme = self.theme.clone();
        let card = self.checkpoint_cards.get(&checkpoint_id);
        let locked = self.checkpoint_undo_lock_reason(cx);
        let undoing = card.is_some_and(|card| card.undoing);
        let undo_enabled = !undoing && !card.is_some_and(|card| card.kept) && locked.is_none();
        let has_rows = card.is_some_and(|card| !card.kept && !card.rows.is_empty());
        let title = SharedString::from(i18n::t!(
            "agent.checkpoint_card_title",
            "label" => label
        ));

        let button = |id: ElementId, text: SharedString, enabled: bool| {
            div()
                .id(id)
                .flex_none()
                .px(px(6.))
                .py(px(1.))
                .rounded(px(4.))
                .border_1()
                .border_color(theme.border)
                .text_size(px(10.5))
                .whitespace_nowrap()
                .text_color(if enabled {
                    theme.fg1
                } else {
                    theme.fg2.alpha(0.5)
                })
                .when(enabled, |element| {
                    element.cursor_pointer().hover(|style| style.bg(theme.bg2))
                })
                .child(text)
        };

        let review_label = if card.is_some_and(|card| card.review) {
            i18n::t!("agent.checkpoint_review_hide")
        } else {
            i18n::t!("agent.checkpoint_review")
        };
        let review = button(
            ("checkpoint-review", checkpoint_id as usize).into(),
            SharedString::from(review_label),
            has_rows,
        )
        .when(has_rows, |element| {
            element.on_mouse_down(
                MouseButton::Left,
                cx.listener(move |panel, _, _window, cx| {
                    panel.toggle_checkpoint_review(checkpoint_id, cx)
                }),
            )
        });
        let undo_turn = button(
            ("checkpoint-undo-turn", checkpoint_id as usize).into(),
            SharedString::from(i18n::t!("agent.checkpoint_undo_turn")),
            undo_enabled && has_rows,
        )
        .when(undo_enabled && has_rows, |element| {
            element.on_mouse_down(
                MouseButton::Left,
                cx.listener(move |panel, _, _window, cx| {
                    panel.undo_checkpoint_turn(checkpoint_id, cx)
                }),
            )
        });
        let keep = button(
            ("checkpoint-keep", checkpoint_id as usize).into(),
            SharedString::from(i18n::t!("agent.checkpoint_keep")),
            true,
        )
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |panel, _, _window, cx| panel.keep_checkpoint(checkpoint_id, cx)),
        );

        let header = div()
            .flex()
            .items_center()
            .gap(px(7.))
            .child(
                div()
                    .flex_none()
                    .text_size(px(11.))
                    .text_color(color)
                    .child("⟲"),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_size(px(11.))
                    .text_color(theme.fg2)
                    .child(title.clone()),
            )
            .child(review)
            .child(undo_turn)
            .child(keep);

        let mut body = div().flex().flex_col().gap(px(4.)).pt(px(3.)).pl(px(18.));
        match card {
            None => {
                body = body.child(card_line(
                    SharedString::from(i18n::t!("agent.checkpoint_loading")),
                    theme.fg2,
                ));
            }
            Some(card) => {
                if let Some(error) = &card.error {
                    body = body.child(card_line(error.clone(), theme.err));
                }
                if card.kept {
                    body = body.child(card_line(
                        SharedString::from(i18n::t!("agent.checkpoint_kept")),
                        theme.fg2,
                    ));
                } else if card.loading {
                    body = body.child(card_line(
                        SharedString::from(i18n::t!("agent.checkpoint_loading")),
                        theme.fg2,
                    ));
                } else {
                    if card.rows.is_empty() {
                        body = body.child(card_line(
                            SharedString::from(i18n::t!("agent.checkpoint_no_files")),
                            theme.fg2,
                        ));
                    }
                    for (row_index, row) in card.rows.iter().enumerate() {
                        body = body.child(self.render_checkpoint_file_row(
                            checkpoint_id,
                            row_index,
                            row,
                            undo_enabled,
                            &theme,
                            cx,
                        ));
                    }
                    if card.review {
                        for row in &card.rows {
                            body = body.child(render_checkpoint_diff(row, &theme, cx));
                        }
                    }
                }
                if let Some(reason) = &locked {
                    body = body.child(card_line(reason.clone(), theme.warn));
                }
                if let Some(note) = &card.note {
                    body = body.child(card_line(note.clone(), theme.fg2));
                }
            }
        }

        div()
            .id(("checkpoint-card", checkpoint_id as usize))
            .role(Role::ListItem)
            .aria_label(title)
            .flex()
            .flex_col()
            .gap(px(3.))
            .px(px(9.))
            .py(px(6.))
            .rounded(px(6.))
            .border_1()
            .border_color(color.alpha(0.35))
            .child(header)
            .child(body)
            .into_any_element()
    }

    /// One file row: status, path, external-change flag and per-file Undo / Keep.
    fn render_checkpoint_file_row(
        &self,
        checkpoint_id: i64,
        row_index: usize,
        row: &CheckpointFileRow,
        undo_enabled: bool,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let status = row.status();
        let status_color = match status {
            CheckpointFileStatus::Modified => theme.warn,
            CheckpointFileStatus::Added => theme.ok,
            CheckpointFileStatus::Deleted => theme.err,
        };
        let mut element = div()
            .flex()
            .items_center()
            .gap(px(6.))
            .child(
                div()
                    .flex_none()
                    .w(px(56.))
                    .text_size(px(10.))
                    .text_color(status_color)
                    .child(SharedString::from(i18n::t!(status.key()))),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .font_family(ui::code_font(cx))
                    .text_size(px(10.5))
                    .text_color(theme.fg1)
                    .child(SharedString::from(row.path.display().to_string())),
            );
        if row.changed_outside_turn() {
            element = element.child(
                div()
                    .flex_none()
                    .text_size(px(9.5))
                    .text_color(theme.warn)
                    .child(SharedString::from(i18n::t!(
                        "agent.checkpoint_changed_outside"
                    ))),
            );
        }
        let undo_path = row.path.clone();
        element = element.child(
            checkpoint_small_button(
                ElementId::named_usize(format!("checkpoint-file-undo-{checkpoint_id}"), row_index),
                SharedString::from(i18n::t!("menu.undo")),
                undo_enabled,
                theme,
            )
            .when(undo_enabled, |element| {
                element.on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |panel, _, _window, cx| {
                        panel.undo_checkpoint_file(checkpoint_id, undo_path.clone(), cx)
                    }),
                )
            }),
        );
        let keep_path = row.path.clone();
        element = element.child(
            checkpoint_small_button(
                ElementId::named_usize(format!("checkpoint-file-keep-{checkpoint_id}"), row_index),
                SharedString::from(i18n::t!("agent.checkpoint_keep")),
                true,
                theme,
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |panel, _, _window, cx| {
                    panel.keep_checkpoint_file(checkpoint_id, keep_path.clone(), cx)
                }),
            ),
        );
        element.into_any_element()
    }
}

/// A tiny text link styled as a button (per-file Undo / Keep).
fn checkpoint_small_button(
    id: ElementId,
    text: SharedString,
    enabled: bool,
    theme: &Theme,
) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .flex_none()
        .px(px(5.))
        .rounded(px(3.))
        .text_size(px(10.))
        .text_color(if enabled {
            theme.fg1
        } else {
            theme.fg2.alpha(0.5)
        })
        .when(enabled, |element| {
            element.cursor_pointer().hover(|style| style.bg(theme.bg2))
        })
        .child(text)
}

/// One muted line in the card body.
fn card_line(text: SharedString, color: Hsla) -> gpui::AnyElement {
    div()
        .text_size(px(10.5))
        .text_color(color)
        .child(text)
        .into_any_element()
}

/// Read-only unified diff of one file (pre-change vs current), capped for display.
fn render_checkpoint_diff(
    row: &CheckpointFileRow,
    theme: &Theme,
    cx: &mut Context<AgentPanel>,
) -> gpui::AnyElement {
    let mut block = div()
        .flex()
        .flex_col()
        .rounded(px(5.))
        .border_1()
        .border_color(theme.border)
        .bg(theme.bg1)
        .px(px(7.))
        .py(px(4.))
        .child(
            div()
                .text_size(px(10.))
                .text_color(theme.fg2)
                .child(SharedString::from(row.path.display().to_string())),
        );
    let Some(diff) = row.diff() else {
        return block
            .child(
                div()
                    .text_size(px(10.))
                    .text_color(theme.fg2)
                    .child(SharedString::from(i18n::t!("agent.checkpoint_no_diff"))),
            )
            .into_any_element();
    };
    let total = diff.lines().count();
    let mut lines = div()
        .flex()
        .flex_col()
        .font_family(ui::code_font(cx))
        .text_size(px(10.));
    for line in diff.lines().take(REVIEW_MAX_LINES) {
        let color = if line.starts_with("@@") {
            theme.fg2
        } else if line.starts_with('+') {
            theme.ok
        } else if line.starts_with('-') {
            theme.err
        } else {
            theme.fg2
        };
        lines = lines.child(
            div()
                .text_color(color)
                .child(SharedString::from(line.to_string())),
        );
    }
    block = block.child(lines);
    if total > REVIEW_MAX_LINES {
        block = block.child(div().text_size(px(10.)).text_color(theme.fg2).child(
            SharedString::from(i18n::t!(
                "agent.checkpoint_diff_truncated",
                "n" => total - REVIEW_MAX_LINES
            )),
        ));
    }
    block.into_any_element()
}
