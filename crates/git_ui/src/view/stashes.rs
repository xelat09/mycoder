//! Stash / Shelf view: segmented list, entries and detail.

use super::*;

pub(super) fn stashes_list(
    panel: &mut GitPanel,
    snapshot: &RepoSnapshot,
    cx: &mut Context<GitPanel>,
) -> AnyElement {
    let theme = panel.theme.clone();
    let view = panel.stash_view;
    let mut body = scroll_body();
    body = body.child(segmented(&theme, view, cx));
    match view {
        crate::StashView::Stash => {
            let selected = panel.selected_stash.clone();
            if snapshot.stashes.is_empty() {
                return body
                    .child(empty_note(&theme, i18n::t!("git.no_stashes")))
                    .into_any_element();
            }
            for (index, stash) in snapshot.stashes.iter().enumerate() {
                let selector = stash.selector.clone();
                let is_selected = selected.as_deref() == Some(selector.as_str());
                body = body.child(
                    div()
                        .id(("git-stash-list", index))
                        .flex()
                        .flex_col()
                        .gap(px(1.))
                        .mx(px(6.))
                        .px(px(8.))
                        .py(px(5.))
                        .rounded(px(4.))
                        .cursor_pointer()
                        .when(is_selected, |row| row.bg(theme.bg3))
                        .hover(|style| style.bg(theme.bg3))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, _, _window, cx| {
                                this.selected_stash = Some(selector.clone());
                                if let (Some(host), Some(root)) =
                                    (this.host.clone(), this.root.clone())
                                {
                                    let selector = selector.clone();
                                    this.service.update(cx, |service, cx| {
                                        service.load_stash_patch(host, root, selector, cx);
                                    });
                                }
                                cx.notify();
                            }),
                        )
                        .child(
                            div()
                                .text_size(TEXT_MD)
                                .text_color(theme.fg1)
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .child(SharedString::from(stash.summary.clone())),
                        )
                        .child(
                            div()
                                .text_size(TEXT_XS)
                                .text_color(theme.fg2)
                                .child(SharedString::from(stash.selector.clone())),
                        ),
                );
            }
        }
        crate::StashView::Shelf => {
            let selected = panel.selected_shelf.clone();
            if snapshot.shelf.is_empty() {
                return body
                    .child(empty_note(&theme, "No shelved patches"))
                    .into_any_element();
            }
            let (host, root) = (panel.host.clone(), panel.root.clone());
            for (index, entry) in snapshot.shelf.iter().enumerate() {
                let name = entry.name.clone();
                let is_selected = selected.as_deref() == Some(name.as_str());
                let load_name = name.clone();
                let (host, root) = (host.clone(), root.clone());
                body = body.child(
                    div()
                        .id(("git-shelf-list", index))
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .mx(px(6.))
                        .px(px(8.))
                        .h(px(28.))
                        .rounded(px(4.))
                        .cursor_pointer()
                        .text_size(TEXT_MD)
                        .when(is_selected, |row| row.bg(theme.bg3))
                        .hover(|style| style.bg(theme.bg3))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, _, _window, cx| {
                                this.selected_shelf = Some(name.clone());
                                if let (Some(host), Some(root)) = (host.clone(), root.clone()) {
                                    this.service.update(cx, |service, cx| {
                                        service.load_shelf_patch(host, root, load_name.clone(), cx);
                                    });
                                }
                                cx.notify();
                            }),
                        )
                        .child(
                            svg()
                                .path("icons/inbox.svg")
                                .size(px(11.))
                                .flex_none()
                                .text_color(theme.fg2),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .text_color(theme.fg1)
                                .child(SharedString::from(entry.name.clone())),
                        )
                        .child(
                            div()
                                .flex_none()
                                .text_size(TEXT_XS)
                                .text_color(theme.fg2)
                                .child(SharedString::from(format!("{} B", entry.bytes))),
                        ),
                );
            }
        }
    }
    body.into_any_element()
}

fn segmented(theme: &Theme, view: crate::StashView, cx: &mut Context<GitPanel>) -> AnyElement {
    let button = |label: String, target: crate::StashView, id: &'static str| {
        let active = view == target;
        div()
            .id(id)
            .flex()
            .items_center()
            .justify_center()
            .flex_1()
            .h(px(20.))
            .rounded(px(4.))
            .text_size(TEXT_SM)
            .cursor_pointer()
            .when(active, |tab| tab.bg(theme.bg1).text_color(theme.fg0))
            .when(!active, |tab| {
                tab.text_color(theme.fg2)
                    .hover(|style| style.text_color(theme.fg0))
            })
            .child(SharedString::from(label))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, _window, cx| {
                    this.stash_view = target;
                    if target == crate::StashView::Shelf && this.selected_shelf.is_none() {
                        if let (Some(name), Some(host), Some(root)) = (
                            this.snapshot(cx).and_then(|snapshot| {
                                snapshot.shelf.first().map(|entry| entry.name.clone())
                            }),
                            this.host.clone(),
                            this.root.clone(),
                        ) {
                            this.selected_shelf = Some(name.clone());
                            this.service.update(cx, |service, cx| {
                                service.load_shelf_patch(host, root, name, cx);
                            });
                        }
                    }
                    cx.notify();
                }),
            )
    };
    div()
        .flex_none()
        .mx(px(8.))
        .my(px(6.))
        .p(px(2.))
        .rounded(px(6.))
        .bg(theme.bg2)
        .flex()
        .gap(px(2.))
        .child(button(
            i18n::t!("git.stashes"),
            crate::StashView::Stash,
            "shelf-stash",
        ))
        .child(button(
            "Shelf".to_string(),
            crate::StashView::Shelf,
            "shelf-shelf",
        ))
        .into_any_element()
}

pub(super) fn stash_detail(
    panel: &mut GitPanel,
    snapshot: &RepoSnapshot,
    cx: &mut Context<GitPanel>,
) -> AnyElement {
    let theme = panel.theme.clone();
    if panel.stash_view == crate::StashView::Shelf {
        let Some(name) = panel.selected_shelf.clone() else {
            return empty_detail(&theme, "Select a shelf entry");
        };
        let patch_text = snapshot
            .shelf_patch
            .as_ref()
            .map(|patch| patch.to_string())
            .unwrap_or_default();
        let apply = name.clone();
        let keep = name.clone();
        let delete = name.clone();
        return div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .child(
                div()
                    .flex_none()
                    .px(px(10.))
                    .py(px(6.))
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .border_b_1()
                    .border_color(theme.border)
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_size(TEXT_MD)
                            .text_color(theme.fg0)
                            .child(SharedString::from(name)),
                    )
                    .child(detail_button(
                        "git-shelf-apply",
                        i18n::t!("git.apply"),
                        &theme,
                        panel.busy,
                        move |cx| {
                            cx.emit(GitPanelEvent::ApplyShelf {
                                name: apply.clone(),
                                keep: false,
                            })
                        },
                        cx,
                    ))
                    .child(detail_button(
                        "git-shelf-keep",
                        "Apply & keep",
                        &theme,
                        panel.busy,
                        move |cx| {
                            cx.emit(GitPanelEvent::ApplyShelf {
                                name: keep.clone(),
                                keep: true,
                            })
                        },
                        cx,
                    ))
                    .child(detail_button(
                        "git-shelf-delete",
                        i18n::t!("git.drop"),
                        &theme,
                        panel.busy,
                        move |cx| cx.emit(GitPanelEvent::DeleteShelf(delete.clone())),
                        cx,
                    )),
            )
            .child(diff::patch_body(panel, &patch_text, None, cx))
            .into_any_element();
    }
    let Some(selector) = panel.selected_stash.clone() else {
        return empty_detail(&theme, i18n::t!("git.select_stash"));
    };
    let stash: Option<&StashEntry> = snapshot
        .stashes
        .iter()
        .find(|stash| stash.selector == selector);
    let mut column = div()
        .flex_1()
        .min_h_0()
        .flex()
        .flex_col()
        .p(px(12.))
        .gap(px(8.));
    column = column
        .child(
            div()
                .text_size(TEXT_LG)
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .child(SharedString::from(
                    stash
                        .map(|stash| stash.summary.clone())
                        .unwrap_or_else(|| selector.clone()),
                )),
        )
        .child(
            div()
                .text_size(TEXT_SM)
                .text_color(theme.fg2)
                .child(SharedString::from(selector.clone())),
        );
    let mut row = div().flex().flex_wrap().gap(px(6.));
    for (id, label, event) in [
        ("git-stash-apply", i18n::t!("git.apply"), 0usize),
        ("git-stash-pop", i18n::t!("git.pop"), 1),
        ("git-stash-drop", i18n::t!("git.drop"), 2),
    ] {
        let selector = selector.clone();
        row = row.child(detail_button(
            id,
            label,
            &theme,
            panel.busy,
            move |cx| {
                cx.emit(match event {
                    0 => GitPanelEvent::StashApply(selector.clone()),
                    1 => GitPanelEvent::StashPop(selector.clone()),
                    _ => GitPanelEvent::StashDrop(selector.clone()),
                })
            },
            cx,
        ));
    }
    let patch_text = snapshot
        .stash_patch
        .as_ref()
        .filter(|patch| patch.selector == selector)
        .map(|patch| patch.patch.clone())
        .unwrap_or_default();
    column
        .child(row)
        .child(diff::patch_body(panel, &patch_text, None, cx))
        .into_any_element()
}
