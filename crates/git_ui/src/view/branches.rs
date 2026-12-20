//! Branches and tags: tree list plus branch/tag detail.

use super::changes::group_header;
use super::*;

pub(super) fn branches_list(
    panel: &mut GitPanel,
    snapshot: &RepoSnapshot,
    cx: &mut Context<GitPanel>,
) -> AnyElement {
    let theme = panel.theme.clone();
    let accent = panel.accent;
    let selected = panel.selected_branch.clone();
    if snapshot.branches.is_empty() {
        return scroll_body()
            .child(empty_note(&theme, i18n::t!("git.no_commits")))
            .into_any_element();
    }
    let mut body = scroll_body();
    for (index, branch) in snapshot.branches.iter().enumerate() {
        let name = branch.name.clone();
        let is_selected = selected.as_deref() == Some(name.as_str());
        body = body.child(
            div()
                .id(("git-branch-list", index))
                .flex()
                .items_center()
                .gap(px(6.))
                .mx(px(6.))
                .px(px(6.))
                .h(px(24.))
                .rounded(px(4.))
                .cursor_pointer()
                .text_size(TEXT_MD)
                .when(is_selected, |row| row.bg(theme.bg3))
                .hover(|style| style.bg(theme.bg3))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, _window, cx| {
                        this.selected_branch = Some(name.clone());
                        this.selected_tag = None;
                        cx.notify();
                    }),
                )
                .child(
                    div()
                        .w(px(8.))
                        .flex_none()
                        .text_color(accent)
                        .child(if branch.is_head { "●" } else { "" }),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_color(if branch.is_head { theme.fg0 } else { theme.fg1 })
                        .child(SharedString::from(branch.name.clone())),
                )
                .when_some(branch.upstream.clone(), |row, upstream| {
                    row.child(
                        div()
                            .flex_none()
                            .text_size(TEXT_XS)
                            .text_color(theme.fg2)
                            .child(SharedString::from(upstream)),
                    )
                }),
        );
    }
    if !snapshot.tags.is_empty() {
        body = body.child(group_header(
            &theme,
            "Tags".to_string(),
            snapshot.tags.len(),
            None,
        ));
        for (index, tag) in snapshot.tags.iter().enumerate() {
            let name = tag.name.clone();
            let is_selected = panel.selected_tag.as_deref() == Some(name.as_str());
            body = body.child(
                div()
                    .id(("git-tag-list", index))
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .mx(px(6.))
                    .px(px(6.))
                    .h(px(26.))
                    .rounded(px(4.))
                    .cursor_pointer()
                    .text_size(TEXT_MD)
                    .when(is_selected, |row| row.bg(theme.bg3))
                    .hover(|style| style.bg(theme.bg3))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, _window, cx| {
                            this.selected_tag = Some(name.clone());
                            this.selected_branch = None;
                            cx.notify();
                        }),
                    )
                    .child(
                        div()
                            .w(px(8.))
                            .flex_none()
                            .text_color(theme.warn)
                            .child("◆"),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_color(theme.fg1)
                            .child(SharedString::from(tag.name.clone())),
                    )
                    .when_some(tag.message.clone(), |row, message| {
                        row.child(
                            div()
                                .flex_none()
                                .max_w(px(110.))
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .text_size(TEXT_XS)
                                .text_color(theme.fg2)
                                .child(SharedString::from(message)),
                        )
                    }),
            );
        }
    }
    body.into_any_element()
}

pub(super) fn branch_detail(
    panel: &mut GitPanel,
    snapshot: &RepoSnapshot,
    cx: &mut Context<GitPanel>,
) -> AnyElement {
    let theme = panel.theme.clone();
    if let Some(name) = panel.selected_tag.clone() {
        return tag_detail(panel, snapshot, name, cx);
    }
    let Some(name) = panel.selected_branch.clone() else {
        return empty_detail(&theme, i18n::t!("git.select_branch"));
    };
    let branch = snapshot.branches.iter().find(|branch| branch.name == name);
    let mut column = div()
        .flex_1()
        .min_h_0()
        .flex()
        .flex_col()
        .p(px(12.))
        .gap(px(8.));
    column = column.child(
        div()
            .text_size(TEXT_LG)
            .font_weight(gpui::FontWeight::SEMIBOLD)
            .child(SharedString::from(name.clone())),
    );
    if let Some(branch) = branch {
        column = column.child(div().text_size(TEXT_SM).text_color(theme.fg2).child(
            SharedString::from(format!(
                    "{}{}",
                    branch.oid.chars().take(10).collect::<String>(),
                    branch
                        .upstream
                        .as_ref()
                        .map(|upstream| format!(" · {upstream}"))
                        .unwrap_or_default()
                )),
        ));
    }
    let button_row = div()
        .flex()
        .flex_wrap()
        .gap(px(6.))
        .child(detail_button(
            "git-branch-switch",
            i18n::t!("git.switch_branch"),
            &theme,
            panel.busy,
            {
                let name = name.clone();
                move |cx| cx.emit(GitPanelEvent::SwitchBranch(name.clone()))
            },
            cx,
        ))
        .child(detail_button(
            "git-branch-merge",
            i18n::t!("git.merge_into_current"),
            &theme,
            panel.busy,
            {
                let name = name.clone();
                move |cx| cx.emit(GitPanelEvent::MergeBranch(name.clone()))
            },
            cx,
        ))
        .child(detail_button(
            "git-branch-rebase-i",
            "Rebase -i",
            &theme,
            panel.busy,
            {
                let name = name.clone();
                move |cx| cx.emit(GitPanelEvent::OpenRebasePlan(name.clone()))
            },
            cx,
        ))
        .child(detail_button(
            "git-branch-rebase",
            i18n::t!("git.rebase_onto"),
            &theme,
            panel.busy,
            {
                let name = name.clone();
                move |cx| cx.emit(GitPanelEvent::RebaseBranch(name.clone()))
            },
            cx,
        ))
        .child(detail_button(
            "git-branch-worktree",
            i18n::t!("git.open_worktree"),
            &theme,
            panel.busy,
            {
                let name = name.clone();
                let root = panel.root.clone();
                move |cx| {
                    if let Some(root) = &root {
                        let path = root
                            .parent()
                            .map(|parent| {
                                parent.join(format!(
                                    "{}-{}",
                                    root.file_name()
                                        .map(|name| name.to_string_lossy().to_string())
                                        .unwrap_or_else(|| "repo".to_string()),
                                    name.replace('/', "-")
                                ))
                            })
                            .unwrap_or_else(|| {
                                root.join(format!("worktree-{}", name.replace('/', "-")))
                            });
                        cx.emit(GitPanelEvent::AddWorktree {
                            path,
                            branch: name.clone(),
                            create: false,
                        });
                    }
                }
            },
            cx,
        ))
        .child(detail_button(
            "git-branch-delete",
            i18n::t!("git.delete"),
            &theme,
            panel.busy,
            {
                let name = name.clone();
                move |cx| cx.emit(GitPanelEvent::DeleteBranch(name.clone()))
            },
            cx,
        ));
    column.child(button_row).into_any_element()
}

fn tag_detail(
    panel: &mut GitPanel,
    snapshot: &RepoSnapshot,
    name: String,
    cx: &mut Context<GitPanel>,
) -> AnyElement {
    let theme = panel.theme.clone();
    let tag = snapshot.tags.iter().find(|tag| tag.name == name);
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
    if let Some(tag) = tag {
        column = column.child(div().text_size(TEXT_SM).text_color(theme.fg2).child(
            SharedString::from(format!(
                    "{}{}",
                    tag.oid.chars().take(10).collect::<String>(),
                    tag.message
                        .as_ref()
                        .map(|message| format!(" · {message}"))
                        .unwrap_or_default()
                )),
        ));
    }
    let checkout = name.clone();
    let delete = name.clone();
    let push_tag = name.clone();
    column
        .child(
            div()
                .flex()
                .flex_wrap()
                .gap(px(6.))
                .child(detail_button(
                    "git-tag-checkout",
                    "Checkout",
                    &theme,
                    panel.busy,
                    move |cx| cx.emit(GitPanelEvent::CheckoutTag(checkout.clone())),
                    cx,
                ))
                .child(detail_button(
                    "git-tag-delete",
                    "Delete",
                    &theme,
                    panel.busy,
                    move |cx| cx.emit(GitPanelEvent::DeleteTag(delete.clone())),
                    cx,
                ))
                .child(detail_button(
                    "git-tag-push",
                    "Push",
                    &theme,
                    panel.busy,
                    move |cx| cx.emit(GitPanelEvent::PushTag(push_tag.clone())),
                    cx,
                )),
        )
        .into_any_element()
}
