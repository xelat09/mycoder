//! Interactive rebase planner overlay.

use super::*;

pub(super) fn rebase_overlay(panel: &mut GitPanel, cx: &mut Context<GitPanel>) -> AnyElement {
    let theme = panel.theme.clone();
    let accent = panel.accent;
    let Some(plan) = panel.rebase_plan.clone() else {
        return div().into_any_element();
    };
    let busy = panel.busy;
    let upstream = plan.upstream.clone();
    let rows = plan.rows.clone();
    let todo: Vec<(String, String)> = rows
        .iter()
        .map(|row| (row.action.command().to_string(), row.oid.clone()))
        .collect();

    let mut list = div()
        .id("rebase-rows")
        .flex_1()
        .min_h_0()
        .overflow_y_scroll()
        .flex()
        .flex_col()
        .py(px(4.));
    for (index, row) in rows.iter().enumerate() {
        let color = match row.action {
            crate::RebaseAction::Pick => theme.ok,
            crate::RebaseAction::Squash => theme.warn,
            crate::RebaseAction::Fixup => accent,
            crate::RebaseAction::Drop => theme.err,
        };
        let up_enabled = index > 0;
        let down_enabled = index + 1 < rows.len();
        list = list.child(
            div()
                .id(("rebase-row", index))
                .flex()
                .items_center()
                .gap(px(8.))
                .px(px(12.))
                .h(px(30.))
                .text_size(TEXT_MD)
                .child(
                    div()
                        .w(px(16.))
                        .text_size(TEXT_XS)
                        .text_color(theme.fg2)
                        .child(index.to_string()),
                )
                .child(
                    div()
                        .id(("rebase-action", index))
                        .w(px(52.))
                        .px(px(4.))
                        .py(px(1.))
                        .rounded(px(3.))
                        .bg(color.alpha(0.12))
                        .text_color(color)
                        .text_size(TEXT_XS)
                        .cursor_pointer()
                        .child(row.action.label())
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, _, _window, cx| {
                                this.cycle_rebase_action(index, cx)
                            }),
                        ),
                )
                .child(
                    div()
                        .w(px(56.))
                        .text_size(TEXT_XS)
                        .text_color(theme.fg2)
                        .child(row.short.clone()),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.))
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_color(theme.fg1)
                        .child(row.summary.clone()),
                )
                .child(
                    div()
                        .id(("rebase-up", index))
                        .flex()
                        .items_center()
                        .justify_center()
                        .size(px(18.))
                        .rounded(px(3.))
                        .text_color(if up_enabled { theme.fg1 } else { theme.border })
                        .when(up_enabled, |button| {
                            button
                                .cursor_pointer()
                                .hover(|style| style.bg(theme.bg3))
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(move |this, _, _window, cx| {
                                        this.move_rebase_row(index, -1, cx)
                                    }),
                                )
                        })
                        .child("↑"),
                )
                .child(
                    div()
                        .id(("rebase-down", index))
                        .flex()
                        .items_center()
                        .justify_center()
                        .size(px(18.))
                        .rounded(px(3.))
                        .text_color(if down_enabled {
                            theme.fg1
                        } else {
                            theme.border
                        })
                        .when(down_enabled, |button| {
                            button
                                .cursor_pointer()
                                .hover(|style| style.bg(theme.bg3))
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(move |this, _, _window, cx| {
                                        this.move_rebase_row(index, 1, cx)
                                    }),
                                )
                        })
                        .child("↓"),
                ),
        );
    }

    let cancel = div()
        .id("rebase-cancel")
        .px(px(8.))
        .h(px(22.))
        .flex()
        .items_center()
        .rounded(px(4.))
        .border_1()
        .border_color(theme.border)
        .text_size(TEXT_MD)
        .text_color(theme.fg1)
        .cursor_pointer()
        .hover(|style| style.bg(theme.bg3).text_color(theme.fg0))
        .child("Cancel")
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(|this, _, _window, cx| this.close_rebase(cx)),
        );

    let start_upstream = upstream.clone();
    let start_todo = todo.clone();
    let start = div()
        .id("rebase-start")
        .px(px(10.))
        .h(px(22.))
        .flex()
        .items_center()
        .rounded(px(4.))
        .text_size(TEXT_MD)
        .text_color(theme.bg0)
        .when(!busy, |button| {
            button
                .bg(accent)
                .cursor_pointer()
                .hover(|style| style.opacity(0.9))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, _window, cx| {
                        this.rebase_plan = None;
                        cx.emit(GitPanelEvent::RunInteractiveRebase {
                            upstream: start_upstream.clone(),
                            todo: start_todo.clone(),
                        });
                        cx.notify();
                    }),
                )
        })
        .when(busy, |button| button.bg(theme.bg2).text_color(theme.fg2))
        .child("Start rebase");

    let card = div()
        .w(px(640.))
        .max_h(px(560.))
        .flex()
        .flex_col()
        .rounded(px(10.))
        .border_1()
        .border_color(theme.border)
        .bg(theme.bg1)
        .shadow(vec![gpui::BoxShadow::new(
            px(0.),
            px(10.),
            gpui::hsla(0., 0., 0., 0.5),
        )
        .blur_radius(px(28.))])
        .child(
            div()
                .flex_none()
                .px(px(12.))
                .py(px(8.))
                .flex()
                .items_center()
                .gap(px(8.))
                .border_b_1()
                .border_color(theme.border)
                .child(
                    div()
                        .flex_1()
                        .flex()
                        .flex_col()
                        .gap(px(2.))
                        .child(
                            div()
                                .text_size(TEXT_LG)
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .text_color(theme.fg0)
                                .child(SharedString::from(format!(
                                    "Interactive rebase onto {upstream}"
                                ))),
                        )
                        .child(div().text_size(TEXT_SM).text_color(theme.fg2).child(
                            SharedString::from(
                                "Oldest first · squash/fixup fold into the row above",
                            ),
                        )),
                )
                .child(
                    div()
                        .id("rebase-close")
                        .flex()
                        .items_center()
                        .justify_center()
                        .size(px(20.))
                        .rounded(px(4.))
                        .cursor_pointer()
                        .text_color(theme.fg2)
                        .hover(|style| style.bg(theme.bg3).text_color(theme.fg0))
                        .child("×")
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _, _window, cx| this.close_rebase(cx)),
                        ),
                ),
        )
        .child(list)
        .child(
            div()
                .flex_none()
                .px(px(12.))
                .py(px(8.))
                .flex()
                .items_center()
                .gap(px(8.))
                .border_t_1()
                .border_color(theme.border)
                .child(div().flex_1())
                .child(cancel)
                .child(start),
        );

    div()
        .absolute()
        .top_0()
        .left_0()
        .right_0()
        .bottom_0()
        .flex()
        .items_center()
        .justify_center()
        .bg(gpui::hsla(0., 0., 0., 0.45))
        .child(card)
        .into_any_element()
}
