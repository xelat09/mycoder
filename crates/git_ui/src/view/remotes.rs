//! Remotes view: list and detail.

use super::*;

pub(super) fn remotes_list(
    panel: &mut GitPanel,
    snapshot: &RepoSnapshot,
    cx: &mut Context<GitPanel>,
) -> AnyElement {
    let theme = panel.theme.clone();
    let selected = panel.selected_remote.clone();
    if snapshot.remotes.is_empty() {
        return scroll_body()
            .child(empty_note(&theme, "No remotes configured"))
            .into_any_element();
    }
    let mut body = scroll_body();
    for (index, remote) in snapshot.remotes.iter().enumerate() {
        let name = remote.name.clone();
        let is_selected = selected.as_deref() == Some(name.as_str());
        body = body.child(
            div()
                .id(("git-remote-row", index))
                .flex()
                .items_center()
                .gap(px(6.))
                .mx(px(6.))
                .px(px(8.))
                .h(px(30.))
                .rounded(px(4.))
                .cursor_pointer()
                .text_size(TEXT_MD)
                .when(is_selected, |row| row.bg(theme.bg3))
                .hover(|style| style.bg(theme.bg3))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, _window, cx| {
                        this.selected_remote = Some(name.clone());
                        cx.notify();
                    }),
                )
                .child(
                    svg()
                        .path("icons/server.svg")
                        .size(px(11.))
                        .flex_none()
                        .text_color(theme.fg2),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.))
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_color(theme.fg0)
                        .child(SharedString::from(remote.name.clone())),
                )
                .child(
                    div()
                        .flex_none()
                        .max_w(px(130.))
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_size(TEXT_XS)
                        .text_color(theme.fg2)
                        .child(SharedString::from(remote.fetch_url.clone())),
                ),
        );
    }
    body.into_any_element()
}

pub(super) fn remotes_detail(
    panel: &mut GitPanel,
    snapshot: &RepoSnapshot,
    cx: &mut Context<GitPanel>,
) -> AnyElement {
    let theme = panel.theme.clone();
    let Some(name) = panel.selected_remote.clone() else {
        return empty_detail(&theme, "Select a remote");
    };
    let remote = snapshot.remotes.iter().find(|remote| remote.name == name);
    let mut column = div()
        .flex_1()
        .min_h_0()
        .flex()
        .flex_col()
        .p(px(12.))
        .gap(px(8.))
        .child(
            div()
                .text_size(TEXT_LG)
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .child(SharedString::from(name.clone())),
        );
    if let Some(remote) = remote {
        column = column
            .child(
                div()
                    .text_size(TEXT_SM)
                    .text_color(theme.fg2)
                    .child(SharedString::from(remote.fetch_url.clone())),
            )
            .when_some(remote.push_url.clone(), |column, push| {
                column.child(
                    div()
                        .text_size(TEXT_SM)
                        .text_color(theme.fg2)
                        .child(SharedString::from(format!("push: {push}"))),
                )
            });
    }
    let set_name = name.clone();
    let remove_name = name.clone();
    column
        .child(
            div()
                .flex()
                .flex_wrap()
                .gap(px(6.))
                .child(
                    div()
                        .id("git-remote-set-url")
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
                        .child(SharedString::from("Set URL"))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, _, window, cx| {
                                this.start_remote_input(
                                    crate::RemoteInputKind::SetUrl(set_name.clone()),
                                    window,
                                    cx,
                                )
                            }),
                        ),
                )
                .child(detail_button(
                    "git-remote-remove",
                    "Remove",
                    &theme,
                    panel.busy,
                    move |cx| cx.emit(GitPanelEvent::RemoveRemote(remove_name.clone())),
                    cx,
                )),
        )
        .into_any_element()
}
