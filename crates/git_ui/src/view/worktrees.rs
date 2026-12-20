//! Worktrees view: list, detail and the sync pre-flight card.

use super::*;

pub(super) fn worktrees_list(
    panel: &mut GitPanel,
    snapshot: &RepoSnapshot,
    cx: &mut Context<GitPanel>,
) -> AnyElement {
    let theme = panel.theme.clone();
    let selected = panel.selected_worktree.clone();
    if snapshot.worktrees.is_empty() {
        return scroll_body()
            .child(empty_note(&theme, i18n::t!("git.no_worktrees")))
            .into_any_element();
    }
    let mut body = scroll_body();
    for (index, worktree) in snapshot.worktrees.iter().enumerate() {
        let path = worktree.path.clone();
        let is_selected = selected.as_deref() == Some(path.as_path());
        let name = path
            .file_name()
            .map(|name| name.to_string_lossy().to_string())
            .unwrap_or_else(|| path.display().to_string());
        body = body.child(
            div()
                .id(("git-worktree-list", index))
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
                        this.selected_worktree = Some(path.clone());
                        cx.notify();
                    }),
                )
                .child(
                    svg()
                        .path("icons/columns-2.svg")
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
                        .child(SharedString::from(name)),
                )
                .when_some(worktree.branch.clone(), |row, branch| {
                    row.child(
                        div()
                            .flex_none()
                            .text_size(TEXT_XS)
                            .text_color(theme.fg2)
                            .child(SharedString::from(branch)),
                    )
                }),
        );
    }
    body.into_any_element()
}

pub(super) fn worktree_detail(
    panel: &mut GitPanel,
    snapshot: &RepoSnapshot,
    cx: &mut Context<GitPanel>,
) -> AnyElement {
    let theme = panel.theme.clone();
    let Some(path) = panel.selected_worktree.clone() else {
        return empty_detail(&theme, i18n::t!("git.select_worktree"));
    };
    let entry: Option<&WorktreeEntry> = snapshot.worktrees.iter().find(|entry| entry.path == path);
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
                    path.file_name()
                        .map(|name| name.to_string_lossy().to_string())
                        .unwrap_or_else(|| path.display().to_string()),
                )),
        )
        .child(
            div()
                .text_size(TEXT_SM)
                .text_color(theme.fg2)
                .child(SharedString::from(path.display().to_string())),
        );
    if let Some(entry) = entry {
        if let Some(branch) = &entry.branch {
            column = column.child(
                div()
                    .text_size(TEXT_SM)
                    .text_color(theme.fg2)
                    .child(SharedString::from(branch.clone())),
            );
        }
    }
    let open_path = path.clone();
    let branch = entry.and_then(|entry| entry.branch.clone());
    let remove_path = path.clone();
    let sync_path = path.clone();
    let is_main = snapshot
        .worktrees
        .first()
        .is_some_and(|entry| entry.path == path);
    column = column.child(
        div()
            .flex()
            .flex_wrap()
            .gap(px(6.))
            .child(detail_button(
                "git-worktree-open",
                "Open in rail",
                &theme,
                panel.busy,
                move |cx| {
                    cx.emit(GitPanelEvent::OpenWorktree {
                        path: open_path.clone(),
                        branch: branch.clone(),
                    })
                },
                cx,
            ))
            .child(detail_button(
                "git-worktree-remove",
                "Remove",
                &theme,
                panel.busy,
                move |cx| cx.emit(GitPanelEvent::RemoveWorktree(remove_path.clone())),
                cx,
            ))
            .when(!is_main, |row| {
                row.child(detail_button(
                    "git-worktree-sync",
                    "Sync with main",
                    &theme,
                    panel.busy,
                    move |cx| cx.emit(GitPanelEvent::PrepareWorktreeSync(sync_path.clone())),
                    cx,
                ))
            }),
    );
    if panel.worktree_sync_target.as_deref() == Some(path.as_path()) {
        column = column.child(worktree_sync_panel(panel, &theme, &path, cx));
    }
    column.into_any_element()
}

fn worktree_sync_panel(
    panel: &mut GitPanel,
    theme: &Theme,
    target: &Path,
    cx: &mut Context<GitPanel>,
) -> AnyElement {
    let Some(preview) = panel.worktree_sync_preview(cx, target) else {
        return div()
            .p(px(8.))
            .text_size(TEXT_SM)
            .text_color(theme.fg2)
            .child(SharedString::from("Reading the worktree…"))
            .into_any_element();
    };
    let main_branch = preview.main_branch.clone();
    let target_path = preview.target.clone();
    let mut card = div()
        .rounded(px(6.))
        .border_1()
        .border_color(theme.border)
        .p(px(8.))
        .flex()
        .flex_col()
        .gap(px(6.))
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(6.))
                .text_size(TEXT_SM)
                .text_color(theme.fg1)
                .child(SharedString::from(format!(
                    "{} · ↑{} ↓{} vs {}",
                    preview.main_branch,
                    preview.ahead,
                    preview.behind,
                    preview
                        .main
                        .file_name()
                        .map(|name| name.to_string_lossy().to_string())
                        .unwrap_or_else(|| preview.main.display().to_string())
                ))),
        );
    if preview.incoming.is_empty() {
        card = card.child(
            div()
                .text_size(TEXT_SM)
                .text_color(theme.fg2)
                .child(SharedString::from("Already up to date with main.")),
        );
    } else {
        let mut incoming = div()
            .id("git-wt-incoming")
            .max_h(px(120.))
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap(px(1.));
        for (index, (short, summary)) in preview.incoming.iter().take(20).enumerate() {
            incoming = incoming.child(
                div()
                    .id(("git-wt-incoming-row", index))
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .text_size(TEXT_SM)
                    .text_color(theme.fg1)
                    .child(
                        div()
                            .flex_none()
                            .text_color(theme.fg2)
                            .child(SharedString::from(short.clone())),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .child(SharedString::from(summary.clone())),
                    ),
            );
        }
        card = card
            .child(
                div()
                    .text_size(TEXT_XS)
                    .text_color(theme.fg2)
                    .child(SharedString::from("Incoming from main")),
            )
            .child(incoming);
    }
    let ff_enabled = preview.ahead == 0 && preview.behind > 0;
    let mut strategies = div().flex().flex_wrap().gap(px(6.));
    if preview.behind > 0 {
        for (id, label, strategy, enabled) in [
            ("git-wt-ff", "Fast-forward", "ff", ff_enabled),
            ("git-wt-rebase", "Rebase", "rebase", true),
            ("git-wt-merge", "Merge", "merge", true),
        ] {
            let target = target_path.clone();
            let branch = main_branch.clone();
            let strategy = strategy.to_string();
            strategies = strategies.child(detail_button(
                id,
                label,
                theme,
                !enabled || panel.busy,
                move |cx| {
                    cx.emit(GitPanelEvent::RunWorktreeSync {
                        target: target.clone(),
                        main_branch: branch.clone(),
                        strategy: strategy.clone(),
                    })
                },
                cx,
            ));
        }
    }
    strategies = strategies.child(detail_button(
        "git-wt-cancel",
        "Cancel",
        theme,
        false,
        |cx| cx.emit(GitPanelEvent::CancelWorktreeSync),
        cx,
    ));
    card.child(strategies).into_any_element()
}
