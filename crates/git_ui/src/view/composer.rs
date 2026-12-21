//! Composer and the small name/URL input bars.

use super::*;

pub(super) fn branch_input_bar(panel: &mut GitPanel, _cx: &mut Context<GitPanel>) -> AnyElement {
    let theme = panel.theme.clone();
    let Some(input) = panel.branch_name.clone() else {
        return div().into_any_element();
    };
    div()
        .flex_none()
        .px(px(10.))
        .py(px(6.))
        .flex()
        .items_center()
        .gap(px(6.))
        .bg(theme.bg0)
        .border_b_1()
        .border_color(theme.border)
        .child(
            div()
                .flex_1()
                .h(px(24.))
                .rounded(px(5.))
                .border_1()
                .border_color(panel.accent)
                .bg(theme.bg2)
                .px(px(6.))
                .py(px(2.))
                .child(input),
        )
        .child(
            div()
                .flex_none()
                .text_size(TEXT_SM)
                .text_color(theme.fg2)
                .child(SharedString::from(i18n::t!(
                    "git.branch_placeholder",
                    "key" => "⏎"
                ))),
        )
        .into_any_element()
}

pub(super) fn tag_input_bar(panel: &mut GitPanel, _cx: &mut Context<GitPanel>) -> AnyElement {
    let theme = panel.theme.clone();
    let Some(input) = panel.tag_name.clone() else {
        return div().into_any_element();
    };
    let target = panel
        .tag_target
        .as_deref()
        .map(|oid| oid.chars().take(8).collect::<String>())
        .unwrap_or_default();
    div()
        .flex_none()
        .px(px(10.))
        .py(px(6.))
        .flex()
        .items_center()
        .gap(px(6.))
        .bg(theme.bg0)
        .border_b_1()
        .border_color(theme.border)
        .child(
            div()
                .flex_none()
                .text_size(TEXT_SM)
                .text_color(theme.fg2)
                .child(SharedString::from(i18n::t!(
                    "git.tag_input_label",
                    "commit" => target
                ))),
        )
        .child(
            div()
                .flex_1()
                .h(px(24.))
                .rounded(px(5.))
                .border_1()
                .border_color(panel.accent)
                .bg(theme.bg2)
                .px(px(6.))
                .py(px(2.))
                .child(input),
        )
        .child(
            div()
                .flex_none()
                .text_size(TEXT_SM)
                .text_color(theme.fg2)
                .child(SharedString::from(i18n::t!(
                    "git.tag_placeholder",
                    "key" => "⏎"
                ))),
        )
        .into_any_element()
}

pub(super) fn remote_input_bar(panel: &mut GitPanel, _cx: &mut Context<GitPanel>) -> AnyElement {
    let theme = panel.theme.clone();
    let Some(input) = panel.remote_input.clone() else {
        return div().into_any_element();
    };
    let label = match panel.remote_input_kind.clone() {
        Some(crate::RemoteInputKind::AddName) => "New remote name".to_string(),
        Some(crate::RemoteInputKind::AddUrl(name)) => format!("URL for {name}"),
        Some(crate::RemoteInputKind::SetUrl(name)) => format!("New URL for {name}"),
        None => "Remote".to_string(),
    };
    div()
        .flex_none()
        .px(px(10.))
        .py(px(6.))
        .flex()
        .items_center()
        .gap(px(6.))
        .bg(theme.bg0)
        .border_b_1()
        .border_color(theme.border)
        .child(
            div()
                .flex_none()
                .text_size(TEXT_SM)
                .text_color(theme.fg2)
                .child(SharedString::from(label)),
        )
        .child(
            div()
                .flex_1()
                .h(px(24.))
                .rounded(px(5.))
                .border_1()
                .border_color(panel.accent)
                .bg(theme.bg2)
                .px(px(6.))
                .py(px(2.))
                .child(input),
        )
        .child(
            div()
                .flex_none()
                .text_size(TEXT_SM)
                .text_color(theme.fg2)
                .child(SharedString::from("⏎ next · Esc cancel")),
        )
        .into_any_element()
}

pub(super) fn commit_box(panel: &mut GitPanel, cx: &mut Context<GitPanel>) -> AnyElement {
    let theme = panel.theme.clone();
    let busy = panel.busy;
    let input = panel.message.clone();
    let generation_error = panel.generation_error.clone();
    let commit_menu = panel.commit_menu;
    let empty_message = panel.message.read(cx).plain_text().trim().is_empty();
    let history_open = panel.message_history_open;
    let message_history = panel.message_history.clone();
    let placeholder = i18n::t!(
        "git.message_placeholder",
        "key" => keymap_core::keystroke_label("ctrl-enter")
    );

    let editor_box = div()
        .flex_1()
        .min_w(px(0.))
        .h(px(64.))
        .rounded(px(6.))
        .border_1()
        .border_color(theme.border)
        .bg(theme.bg2)
        .px(px(8.))
        .py(px(4.))
        .flex()
        .relative()
        .child(div().flex_1().min_w_0().h_full().child(input))
        .when(empty_message, |field| {
            field.child(
                div()
                    .absolute()
                    .top(px(5.))
                    .left(px(10.))
                    .text_size(TEXT_MD)
                    .text_color(theme.fg2)
                    .child(SharedString::from(placeholder)),
            )
        })
        .child(
            div()
                .id("git-message-history")
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .size(px(20.))
                .rounded(px(4.))
                .text_color(theme.fg1)
                .cursor_pointer()
                .hover(|style| style.bg(theme.bg3).text_color(theme.fg0))
                .child(
                    svg()
                        .path("icons/rows-2.svg")
                        .size(px(12.))
                        .flex_none()
                        .text_color(theme.fg2),
                )
                .tooltip(Tooltip::text("Recent messages", theme.clone()))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, _window, cx| {
                        this.message_history_open = !this.message_history_open;
                        cx.notify();
                    }),
                ),
        )
        .child(
            div()
                .id("git-ai-message")
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .size(px(20.))
                .rounded(px(4.))
                .text_color(if busy { theme.fg2 } else { theme.fg1 })
                .when(!busy, |button| {
                    button
                        .cursor_pointer()
                        .hover(|style| style.bg(theme.bg3).text_color(theme.fg0))
                })
                .child(
                    svg()
                        .path("icons/sparkles.svg")
                        .size(px(12.))
                        .flex_none()
                        .text_color(if busy { theme.fg2 } else { theme.fg1 }),
                )
                .tooltip(Tooltip::text(i18n::t!("git.ai_message_tip"), theme.clone()))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|_this, _, _window, cx| cx.emit(GitPanelEvent::GenerateMessage)),
                ),
        );

    let ready = !busy && !empty_message;
    let commit_button = div()
        .id("git-commit-main")
        .flex_1()
        .min_w(px(0.))
        .flex()
        .items_center()
        .justify_center()
        .gap(px(5.))
        .h(px(26.))
        .rounded_l(px(6.))
        .text_size(TEXT_MD)
        .when(ready, |button| {
            button
                .bg(panel.accent)
                .text_color(theme.bg0)
                .cursor_pointer()
                .hover(|style| style.opacity(0.9))
        })
        .when(!ready, |button| button.bg(theme.bg2).text_color(theme.fg2))
        .when(ready, |button| {
            button.on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _window, cx| {
                    this.remember_message(cx);
                    cx.emit(GitPanelEvent::Commit);
                }),
            )
        })
        .child(
            svg()
                .path("icons/check.svg")
                .size(px(11.))
                .flex_none()
                .text_color(if ready { theme.bg0 } else { theme.fg2 }),
        )
        .child(SharedString::from(i18n::t!("git.commit")));

    let menu_button = div()
        .id("git-commit-menu")
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .w(px(22.))
        .h(px(26.))
        .rounded_r(px(6.))
        .border_l_1()
        .border_color(theme.bg1)
        .text_color(theme.fg1)
        .cursor_pointer()
        .hover(|style| style.bg(theme.bg3))
        .child("▾")
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(|this, _, _window, cx| {
                this.commit_menu = !this.commit_menu;
                cx.notify();
            }),
        );

    let mut split = div()
        .relative()
        .flex()
        .child(commit_button)
        .child(menu_button);
    if commit_menu {
        split = split.child(
            div()
                .id("git-commit-popover")
                .absolute()
                .bottom(px(32.))
                .right(px(0.))
                .w(px(210.))
                .rounded(px(7.))
                .border_1()
                .border_color(theme.border)
                .bg(theme.bg2)
                .p(px(4.))
                .shadow(vec![gpui::BoxShadow::new(
                    px(0.),
                    px(6.),
                    gpui::hsla(0., 0., 0., 0.4),
                )
                .blur_radius(px(16.))])
                .children([
                    menu_item(
                        "git-menu-commit-push",
                        i18n::t!("git.commit_push_menu"),
                        &theme,
                        cx,
                    )
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, _window, cx| {
                            this.commit_menu = false;
                            this.remember_message(cx);
                            cx.emit(GitPanelEvent::CommitAndPush);
                        }),
                    ),
                    menu_item("git-menu-amend", i18n::t!("git.amend_menu"), &theme, cx)
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _, _window, cx| {
                                this.commit_menu = false;
                                this.remember_message(cx);
                                cx.emit(GitPanelEvent::Amend);
                            }),
                        ),
                    menu_item("git-menu-sync", i18n::t!("git.sync_menu"), &theme, cx)
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _, _window, cx| {
                                this.commit_menu = false;
                                cx.emit(GitPanelEvent::Sync);
                            }),
                        ),
                ]),
        );
    }

    let commit_side = div()
        .w(px(210.))
        .flex_none()
        .flex()
        .flex_col()
        .gap(px(6.))
        .child(split)
        .child(
            div()
                .text_size(TEXT_XS)
                .text_color(theme.fg2)
                .text_right()
                .child(SharedString::from("Commit & Push · Amend · Sync")),
        );

    let mut box_ = div()
        .flex_none()
        .border_t_1()
        .border_color(theme.border)
        .px(px(10.))
        .py(px(8.))
        .flex()
        .flex_col()
        .gap(px(6.))
        .child(
            div()
                .flex()
                .items_stretch()
                .gap(px(8.))
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.))
                        .flex()
                        .flex_col()
                        .gap(px(4.))
                        .child(prefix_row(panel, &theme, cx))
                        .child(editor_box),
                )
                .child(commit_side),
        );

    if history_open {
        let mut history_box = div()
            .id("git-message-history-list")
            .flex()
            .flex_col()
            .gap(px(2.))
            .max_h(px(140.))
            .overflow_y_scroll()
            .rounded(px(5.))
            .border_1()
            .border_color(theme.border)
            .p(px(4.));
        if message_history.is_empty() {
            history_box = history_box.child(
                div()
                    .px(px(6.))
                    .py(px(3.))
                    .text_size(TEXT_SM)
                    .text_color(theme.fg2)
                    .child(SharedString::from("No recent messages")),
            );
        }
        for (index, message) in message_history.iter().enumerate() {
            let text = message.clone();
            let editor = panel.message.clone();
            history_box = history_box.child(
                div()
                    .id(("git-history-message", index))
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .px(px(6.))
                    .py(px(4.))
                    .rounded(px(4.))
                    .text_size(TEXT_SM)
                    .text_color(theme.fg1)
                    .cursor_pointer()
                    .hover(|style| style.bg(theme.bg3).text_color(theme.fg0))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .child(SharedString::from(message.clone())),
                    )
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, window, cx| {
                            editor
                                .update(cx, |editor, cx| editor.set_plain_text(text.as_str(), cx));
                            this.message_history_open = false;
                            let focus = editor.read(cx).focus_handle(cx);
                            window.focus(&focus, cx);
                            cx.notify();
                        }),
                    ),
            );
        }
        box_ = box_.child(history_box);
    }

    if let Some(error) = generation_error {
        box_ = box_.child(
            div()
                .text_size(TEXT_SM)
                .text_color(theme.err)
                .child(SharedString::from(error)),
        );
    }
    box_.into_any_element()
}

fn prefix_row(panel: &mut GitPanel, theme: &Theme, cx: &mut Context<GitPanel>) -> AnyElement {
    let text = panel.message.read(cx).plain_text();
    let current = crate::active_prefix(&text);
    let mut row = div().flex().items_center().gap(px(4.));
    for (index, prefix) in crate::COMMIT_PREFIXES.into_iter().enumerate() {
        let active = current == Some(prefix);
        row = row.child(
            div()
                .id(("git-prefix", index))
                .px(px(6.))
                .h(px(16.))
                .flex()
                .items_center()
                .rounded(px(8.))
                .border_1()
                .border_color(if active { theme.bg3 } else { theme.border })
                .text_size(TEXT_XS)
                .text_color(if active { theme.fg0 } else { theme.fg2 })
                .cursor_pointer()
                .when(active, |chip| chip.bg(theme.bg3))
                .hover(|style| style.bg(theme.bg3).text_color(theme.fg0))
                .child(SharedString::from(prefix))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, _window, cx| this.apply_prefix(prefix, cx)),
                ),
        );
    }
    if current.is_some() {
        row = row.child(
            div()
                .id("git-prefix-clear")
                .px(px(4.))
                .text_size(TEXT_XS)
                .text_color(theme.fg2)
                .cursor_pointer()
                .hover(|style| style.text_color(theme.fg0))
                .child("×")
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, _window, cx| this.apply_prefix("", cx)),
                ),
        );
    }
    row.into_any_element()
}

fn menu_item(
    id: &'static str,
    label: String,
    theme: &Theme,
    _cx: &mut Context<GitPanel>,
) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .flex()
        .items_center()
        .gap(px(6.))
        .px(px(8.))
        .py(px(5.))
        .rounded(px(4.))
        .text_size(TEXT_MD)
        .text_color(theme.fg1)
        .cursor_pointer()
        .hover(|style| style.bg(theme.bg3).text_color(theme.fg0))
        .child(SharedString::from(label))
}
