//! Git controls embedded in the titlebar while the Git surface is open: the
//! section switcher, sync counters, remote actions, PR and layout toggles.
//! Split from `chrome` so each file stays on its loq baseline; this is what
//! lets the Git surface drop its own second toolbar.

#![cfg_attr(
    not(test),
    deny(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)
)]

use crate::workspace::git_controller::PendingGitAction;
use crate::workspace::*;

impl Workspace {
    /// Sync counters, section switcher, remote actions, PR and layout toggles
    /// (see the module doc for why these live in the titlebar).
    pub(crate) fn render_git_titlebar_controls(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let theme = self.theme.clone();
        let accent = self.accent();
        let busy = self.git_is_busy(cx);
        let (ahead, behind, slug, detail_below, split_diff, section, counts) = {
            let panel = self.active_session().git_panel.read(cx);
            let snapshot = panel.snapshot(cx);
            let counts = git_ui::GitSection::ALL.map(|section: git_ui::GitSection| -> usize {
                let Some(snapshot) = snapshot.as_ref() else {
                    return 0;
                };
                match section {
                    git_ui::GitSection::Changes => snapshot.changes.len(),
                    git_ui::GitSection::History => snapshot.history.len(),
                    git_ui::GitSection::Branches => snapshot.branches.len(),
                    git_ui::GitSection::Worktrees => snapshot.worktrees.len(),
                    git_ui::GitSection::Stashes => snapshot.stashes.len(),
                    git_ui::GitSection::Remotes => snapshot.remotes.len(),
                }
            });
            (
                snapshot
                    .as_ref()
                    .map(|snapshot| snapshot.branch.ahead)
                    .unwrap_or(0),
                snapshot
                    .as_ref()
                    .map(|snapshot| snapshot.branch.behind)
                    .unwrap_or(0),
                snapshot
                    .as_ref()
                    .and_then(|snapshot| snapshot.github_slug.clone()),
                panel.detail_below,
                panel.split_diff,
                panel.section,
                counts,
            )
        };

        let text_button = |id: &'static str, label: &'static str, theme: &Theme| {
            div()
                .id(id)
                .h(px(22.))
                .px(px(7.))
                .rounded(px(4.))
                .flex()
                .items_center()
                .text_size(px(10.5))
                .text_color(theme.fg1)
                .cursor_pointer()
                .hover(|style| style.bg(theme.bg3).text_color(theme.fg0))
                .child(SharedString::from(label))
        };

        // Section switcher: the Git surface's views live here so the surface
        // itself needs no second tab strip (Ctrl+1–6 switches too).
        let panel_for_sections = self.active_session().git_panel.clone();
        let mut switcher = div().flex().items_center().gap(px(1.));
        for (sec, &count) in git_ui::GitSection::ALL.iter().zip(counts.iter()) {
            let active = *sec == section;
            let panel_for_section = panel_for_sections.clone();
            switcher = switcher.child(
                div()
                    .id(("git-title-section", *sec as usize))
                    .flex()
                    .items_center()
                    .gap(px(3.))
                    .h(px(22.))
                    .px(px(6.))
                    .rounded(px(4.))
                    .text_size(px(10.5))
                    .cursor_pointer()
                    .when(active, |seg| seg.bg(theme.bg2).text_color(theme.fg0))
                    .when(!active, |seg| {
                        seg.text_color(theme.fg1)
                            .hover(|style| style.bg(theme.bg3).text_color(theme.fg0))
                    })
                    .child(
                        svg()
                            .path(sec.icon())
                            .size(px(10.))
                            .flex_none()
                            .text_color(if active { accent } else { theme.fg2 }),
                    )
                    .child(SharedString::from(sec.label()))
                    .when(count > 0, |seg| {
                        seg.child(
                            div()
                                .text_size(px(9.))
                                .text_color(theme.fg2)
                                .child(SharedString::from(count.to_string())),
                        )
                    })
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |_, _, _window, cx| {
                            panel_for_section.update(cx, |panel, cx| {
                                panel.set_section(*sec, cx);
                            });
                            cx.notify();
                        }),
                    ),
            );
        }

        let mut bar = div()
            .flex()
            .items_center()
            .gap(px(4.))
            .pl(px(4.))
            .child(switcher)
            .child(div().w(px(1.)).h(px(18.)).bg(theme.border));

        for (id, icon, count, is_push) in [
            ("git-title-ahead", "icons/arrow-up-to-line.svg", ahead, true),
            (
                "git-title-behind",
                "icons/arrow-down-to-line.svg",
                behind,
                false,
            ),
        ] {
            let actionable = count > 0 && !busy;
            bar = bar.child(
                div()
                    .id(id)
                    .flex()
                    .items_center()
                    .gap(px(1.))
                    .text_size(px(10.))
                    .text_color(if actionable { accent } else { theme.fg2 })
                    .when(actionable, |chip| {
                        chip.cursor_pointer().on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, _, window, cx| {
                                if is_push {
                                    this.git_push(window, cx)
                                } else {
                                    this.git_pull(window, cx)
                                }
                            }),
                        )
                    })
                    .child(
                        svg()
                            .path(icon)
                            .size(px(10.))
                            .flex_none()
                            .text_color(if actionable { accent } else { theme.fg2 }),
                    )
                    .when(count > 0, |chip| {
                        chip.child(SharedString::from(count.to_string()))
                    }),
            );
        }

        let dock_icon = if detail_below {
            "icons/panel-left.svg"
        } else {
            "icons/panel-bottom.svg"
        };
        let split_icon = if split_diff {
            "icons/columns-2.svg"
        } else {
            "icons/rows-2.svg"
        };
        let panel_for_dock = self.active_session().git_panel.clone();
        let panel_for_split = self.active_session().git_panel.clone();

        bar = bar
            .child(
                text_button("git-title-fetch", "Fetch", &theme).on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, window, cx| {
                        this.run_pending_git_action(PendingGitAction::Fetch, window, cx)
                    }),
                ),
            )
            .child(text_button("git-title-pull", "Pull", &theme).on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| this.git_pull(window, cx)),
            ))
            .child(text_button("git-title-push", "Push", &theme).on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| this.git_push(window, cx)),
            ))
            .child({
                let mut wrap = div().relative().child(
                    div()
                        .id("git-title-remote-menu")
                        .flex()
                        .items_center()
                        .justify_center()
                        .size(px(22.))
                        .rounded(px(4.))
                        .cursor_pointer()
                        .text_color(theme.fg2)
                        .hover(|style| style.bg(theme.bg3).text_color(theme.fg0))
                        .child(
                            svg()
                                .path("icons/chevron-down.svg")
                                .size(px(10.))
                                .flex_none()
                                .text_color(theme.fg2),
                        )
                        .tooltip(Tooltip::text(
                            i18n::t!("git.remote_menu_tip"),
                            theme.clone(),
                        ))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _, _window, cx| {
                                this.chrome.git_menu_open = !this.chrome.git_menu_open;
                                cx.notify();
                            }),
                        ),
                );
                if self.chrome.git_menu_open {
                    wrap = wrap.child(self.git_remote_menu_popover(&theme, cx));
                }
                wrap
            })
            .when(slug.is_some(), |bar| {
                bar.child(
                    div()
                        .id("git-title-pr")
                        .flex()
                        .items_center()
                        .justify_center()
                        .size(px(22.))
                        .rounded(px(4.))
                        .cursor_pointer()
                        .text_color(theme.fg2)
                        .hover(|style| style.bg(theme.bg3).text_color(theme.fg0))
                        .child(
                            svg()
                                .path("icons/git-pull-request.svg")
                                .size(px(12.))
                                .flex_none()
                                .text_color(theme.fg2),
                        )
                        .tooltip(Tooltip::text(i18n::t!("git.pr_open_tip"), theme.clone()))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _, window, cx| {
                                this.github_action(false, window, cx)
                            }),
                        ),
                )
            })
            .child(
                div()
                    .id("git-title-refresh")
                    .flex()
                    .items_center()
                    .justify_center()
                    .size(px(22.))
                    .rounded(px(4.))
                    .cursor_pointer()
                    .text_color(theme.fg2)
                    .hover(|style| style.bg(theme.bg3).text_color(theme.fg0))
                    .child(
                        svg()
                            .path("icons/refresh-cw.svg")
                            .size(px(12.))
                            .flex_none()
                            .text_color(theme.fg2),
                    )
                    .tooltip(Tooltip::text(
                        i18n::t!("explorer.refresh_tip"),
                        theme.clone(),
                    ))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, _window, cx| this.refresh_git_status(cx)),
                    ),
            )
            .child(
                div()
                    .id("git-title-dock")
                    .flex()
                    .items_center()
                    .justify_center()
                    .size(px(22.))
                    .rounded(px(4.))
                    .cursor_pointer()
                    .text_color(if detail_below { accent } else { theme.fg2 })
                    .hover(|style| style.bg(theme.bg3).text_color(theme.fg0))
                    .child(
                        svg()
                            .path(dock_icon)
                            .size(px(12.))
                            .flex_none()
                            .text_color(if detail_below { accent } else { theme.fg2 }),
                    )
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |_this, _, _window, cx| {
                            panel_for_dock.update(cx, |panel, cx| {
                                panel.detail_below = !panel.detail_below;
                                panel.save_layout();
                                cx.notify();
                            });
                        }),
                    ),
            )
            .child(
                div()
                    .id("git-title-split")
                    .flex()
                    .items_center()
                    .justify_center()
                    .size(px(22.))
                    .rounded(px(4.))
                    .cursor_pointer()
                    .text_color(if split_diff { accent } else { theme.fg2 })
                    .hover(|style| style.bg(theme.bg3).text_color(theme.fg0))
                    .child(
                        svg()
                            .path(split_icon)
                            .size(px(12.))
                            .flex_none()
                            .text_color(if split_diff { accent } else { theme.fg2 }),
                    )
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |_this, _, _window, cx| {
                            panel_for_split.update(cx, |panel, cx| {
                                panel.split_diff = !panel.split_diff;
                                panel.diff_selection = None;
                                panel.save_layout();
                                cx.notify();
                            });
                        }),
                    ),
            );
        bar.into_any_element()
    }

    /// Git ▾ menu of the titlebar: pull strategies and force push (the plain
    /// Fetch / Pull / Push buttons sit next to it). Closing happens on pick or
    /// on re-click, mirroring the old surface popover's toggle behavior.
    fn git_remote_menu_popover(&self, theme: &Theme, cx: &mut Context<Self>) -> gpui::AnyElement {
        let mut menu = div()
            .id("git-title-remote-popover")
            .absolute()
            .top(px(24.))
            .right(px(0.))
            .min_w(px(150.))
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
            .blur_radius(px(16.))]);
        let strategies = [
            ("git-title-pull-ff", i18n::t!("git.pull_ff_menu"), "ff"),
            (
                "git-title-pull-merge",
                i18n::t!("git.pull_merge_menu"),
                "merge",
            ),
            (
                "git-title-pull-rebase",
                i18n::t!("git.pull_rebase_menu"),
                "rebase",
            ),
        ];
        for (id, label, strategy) in strategies {
            menu = menu.child(
                div()
                    .id(id)
                    .px(px(8.))
                    .py(px(4.))
                    .rounded(px(4.))
                    .text_size(px(10.5))
                    .text_color(theme.fg1)
                    .cursor_pointer()
                    .hover(|style| style.bg(theme.bg3).text_color(theme.fg0))
                    .child(SharedString::from(label))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, window, cx| {
                            this.chrome.git_menu_open = false;
                            this.git_pull_with(strategy.to_string(), window, cx);
                        }),
                    ),
            );
        }
        menu.child(
            div()
                .id("git-title-push-force")
                .px(px(8.))
                .py(px(4.))
                .rounded(px(4.))
                .text_size(px(10.5))
                .text_color(theme.fg1)
                .cursor_pointer()
                .hover(|style| style.bg(theme.bg3).text_color(theme.fg0))
                .child(SharedString::from(i18n::t!("git.push_force_menu")))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, window, cx| {
                        this.chrome.git_menu_open = false;
                        this.git_push_force(window, cx);
                    }),
                ),
        )
        .into_any_element()
    }
}
