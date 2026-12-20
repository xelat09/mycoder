//! Changes: file list, diff/blame/image detail, conflict resolver.

use super::*;

pub(super) fn changes_list(
    panel: &mut GitPanel,
    snapshot: &RepoSnapshot,
    focused: bool,
    cx: &mut Context<GitPanel>,
) -> AnyElement {
    let theme = panel.theme.clone();
    let accent = panel.accent;
    let filter = panel.changes_filter.to_lowercase();
    let matches = |change: &WorkingChange| {
        filter.is_empty()
            || change
                .path
                .to_string_lossy()
                .to_lowercase()
                .contains(&filter)
    };
    let (staged, unstaged) = GitPanel::change_groups(snapshot);
    let staged: Vec<WorkingChange> = staged
        .into_iter()
        .filter(|change| matches(change))
        .collect();
    let unstaged: Vec<WorkingChange> = unstaged
        .into_iter()
        .filter(|change| matches(change))
        .collect();
    let selected = panel.selected_change.clone();
    let selected_staged = panel.selected_change_staged;
    let discard_pending = panel.discard_pending.clone();
    let busy = panel.busy;
    let mut body = scroll_body();

    if snapshot.changes.is_empty() {
        body = body.child(empty_note(&theme, i18n::t!("git.no_changes")));
        return body.into_any_element();
    }
    body = body.child(changes_filter_box(panel, &theme, focused, cx));
    if staged.is_empty() && unstaged.is_empty() {
        body = body.child(empty_note(&theme, "No matching changes"));
        return body.into_any_element();
    }

    if !staged.is_empty() {
        body = body.child(group_header(
            &theme,
            i18n::t!("git.staged"),
            staged.len(),
            Some(
                icon_button(
                    "git-unstage-all",
                    "icons/x.svg",
                    i18n::t!("git.unstage"),
                    !busy,
                    &theme,
                    |cx| cx.emit(GitPanelEvent::UnstageAll),
                    cx,
                )
                .into_any_element(),
            ),
        ));
        for (index, change) in staged.iter().enumerate() {
            body = body.child(change_row(
                panel,
                index,
                change,
                true,
                selected.as_deref() == Some(change.path.as_path()) && selected_staged,
                discard_pending.as_deref() == Some(change.path.as_path()),
                accent,
                cx,
            ));
        }
    }
    if !unstaged.is_empty() {
        body = body.child(group_header(
            &theme,
            i18n::t!("git.changes"),
            unstaged.len(),
            None,
        ));
        for (index, change) in unstaged.iter().enumerate() {
            body = body.child(change_row(
                panel,
                index,
                change,
                false,
                selected.as_deref() == Some(change.path.as_path()) && !selected_staged,
                discard_pending.as_deref() == Some(change.path.as_path()),
                accent,
                cx,
            ));
        }
    }
    body.into_any_element()
}

fn changes_filter_box(
    panel: &mut GitPanel,
    theme: &Theme,
    focused: bool,
    cx: &mut Context<GitPanel>,
) -> AnyElement {
    let empty = panel.changes_filter.is_empty();
    let active = focused && !panel.diff_find_open;
    div()
        .flex_none()
        .mx(px(8.))
        .my(px(6.))
        .px(px(8.))
        .h(px(26.))
        .rounded(px(5.))
        .border_1()
        .border_color(if active { panel.accent } else { theme.border })
        .bg(theme.bg2)
        .flex()
        .items_center()
        .gap(px(5.))
        .text_size(TEXT_MD)
        .text_color(if empty { theme.fg2 } else { theme.fg0 })
        .child(
            svg()
                .path("icons/search.svg")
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
                .child(SharedString::from(if empty {
                    i18n::t!("git.filter_changes")
                } else {
                    panel.changes_filter.clone()
                })),
        )
        .when(!empty, |row| {
            row.child(
                div()
                    .id("git-changes-filter-clear")
                    .flex_none()
                    .cursor_pointer()
                    .text_color(theme.fg2)
                    .hover(|style| style.text_color(theme.fg0))
                    .child("×")
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, _window, cx| {
                            this.changes_filter.clear();
                            cx.notify();
                        }),
                    ),
            )
        })
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(|this, _, window, cx| {
                window.focus(&this.focus, cx);
                cx.notify();
            }),
        )
        .into_any_element()
}

pub(super) fn group_header(
    theme: &Theme,
    label: String,
    count: usize,
    action: Option<AnyElement>,
) -> AnyElement {
    div()
        .flex_none()
        .flex()
        .items_center()
        .gap(px(6.))
        .px(px(12.))
        .pt(px(10.))
        .pb(px(4.))
        .text_size(TEXT_XS)
        .font_weight(gpui::FontWeight::SEMIBOLD)
        .text_color(theme.fg2)
        .child(SharedString::from(format!("{label}  {count}")))
        .child(div().flex_1())
        .children(action)
        .into_any_element()
}

#[allow(clippy::too_many_arguments)]
fn change_row(
    panel: &mut GitPanel,
    index: usize,
    change: &WorkingChange,
    staged: bool,
    selected: bool,
    discard_armed: bool,
    accent: Hsla,
    cx: &mut Context<GitPanel>,
) -> AnyElement {
    let theme = panel.theme.clone();
    let path = change.path.clone();
    let viewed = panel.viewed_files.contains(&path);
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().to_string())
        .unwrap_or_else(|| path.display().to_string());
    let dir = path
        .parent()
        .map(|parent| {
            parent
                .file_name()
                .map(|name| name.to_string_lossy().to_string())
                .unwrap_or_default()
        })
        .unwrap_or_default();
    let kind = if staged {
        change.staged
    } else {
        change.unstaged
    }
    .unwrap_or(StatusKind::Modified);
    let untracked = kind == StatusKind::Untracked;
    let color = status_color(&theme, kind);
    let select_path = path.clone();
    let stage_path = path.clone();
    let discard_path = path.clone();
    let menu_path = path.clone();
    let viewed_path = path.clone();
    let discard_kind = kind;
    let viewed_id = index + if staged { 10_000 } else { 0 };

    div()
        .id((if staged { "git-staged" } else { "git-unstaged" }, index))
        .debug_selector(move || {
            format!(
                "{}-{index}",
                if staged { "git-staged" } else { "git-unstaged" }
            )
        })
        .flex()
        .items_center()
        .gap(px(6.))
        .mx(px(6.))
        .px(px(8.))
        .h(px(28.))
        .rounded(px(4.))
        .relative()
        .cursor_pointer()
        .text_size(TEXT_MD)
        .when(selected, |row| row.bg(theme.bg3))
        .when(viewed, |row| row.opacity(0.55))
        .hover(|style| style.bg(theme.bg3))
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, _, _window, cx| {
                this.select_change(select_path.clone(), staged, untracked, cx)
            }),
        )
        .on_mouse_down(
            MouseButton::Right,
            cx.listener(move |this, event: &MouseDownEvent, _window, cx| {
                this.change_menu = Some(crate::ChangeContextMenu {
                    position: event.position,
                    path: menu_path.clone(),
                    staged,
                    untracked,
                    kind: discard_kind,
                });
                cx.notify();
            }),
        )
        .child(
            div()
                .w(px(16.))
                .h(px(16.))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(3.))
                .bg(color.alpha(0.15))
                .text_color(color)
                .text_size(TEXT_XS)
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .child(SharedString::from(kind.label())),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .overflow_hidden()
                .whitespace_nowrap()
                .text_color(if viewed { theme.fg2 } else { theme.fg0 })
                .child(SharedString::from(name)),
        )
        .when(!dir.is_empty(), |row| {
            row.child(
                div()
                    .flex_none()
                    .max_w(px(90.))
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_size(TEXT_XS)
                    .text_color(theme.fg2)
                    .child(SharedString::from(dir)),
            )
        })
        .child(
            div()
                .id(("git-viewed", viewed_id))
                .flex()
                .items_center()
                .justify_center()
                .size(px(18.))
                .rounded(px(3.))
                .cursor_pointer()
                .text_color(if viewed { theme.ok } else { theme.fg2 })
                .hover(|style| style.bg(theme.bg2).text_color(theme.fg0))
                .child(
                    svg()
                        .path(if viewed {
                            "icons/square-check.svg"
                        } else {
                            "icons/square.svg"
                        })
                        .size(px(11.))
                        .flex_none()
                        .text_color(if viewed { theme.ok } else { theme.fg2 }),
                )
                .tooltip(Tooltip::text(
                    if viewed {
                        "Mark as unviewed"
                    } else {
                        "Mark as viewed"
                    },
                    theme.clone(),
                ))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, _window, cx| {
                        cx.stop_propagation();
                        this.toggle_viewed(viewed_path.clone(), cx);
                    }),
                ),
        )
        .child(icon_button(
            if staged { "git-unstage" } else { "git-stage" },
            if staged {
                "icons/minus.svg"
            } else {
                "icons/plus.svg"
            },
            if staged {
                i18n::t!("git.unstage")
            } else {
                i18n::t!("git.stage")
            },
            true,
            &theme,
            move |cx| {
                cx.stop_propagation();
                cx.emit(if staged {
                    GitPanelEvent::Unstage(stage_path.clone())
                } else {
                    GitPanelEvent::Stage(stage_path.clone())
                });
            },
            cx,
        ))
        .when(!staged, |row| {
            row.child(
                div()
                    .id("git-discard")
                    .flex()
                    .items_center()
                    .justify_center()
                    .size(px(18.))
                    .rounded(px(3.))
                    .cursor_pointer()
                    .text_size(TEXT_SM)
                    .text_color(if discard_armed { theme.err } else { theme.fg2 })
                    .when(discard_armed, |button| button.bg(theme.bg2))
                    .hover(|style| style.bg(theme.bg2).text_color(theme.err))
                    .child("⟲")
                    .tooltip(Tooltip::text(
                        if discard_armed {
                            i18n::t!("git.discard_confirm")
                        } else {
                            i18n::t!("git.discard")
                        },
                        theme.clone(),
                    ))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, _window, cx| {
                            cx.stop_propagation();
                            if this.discard_pending.as_deref() == Some(discard_path.as_path()) {
                                this.disarm_discard(cx);
                                cx.emit(GitPanelEvent::Discard {
                                    path: discard_path.clone(),
                                    kind: discard_kind,
                                    untracked,
                                });
                            } else {
                                this.toggle_discard_pending(&discard_path, cx);
                            }
                        }),
                    ),
            )
        })
        .when(selected, |row| {
            row.child(
                div()
                    .absolute()
                    .left(px(0.))
                    .top(px(7.))
                    .bottom(px(7.))
                    .w(px(2.))
                    .rounded(px(1.))
                    .bg(accent),
            )
        })
        .into_any_element()
}

pub(super) fn changes_detail(
    panel: &mut GitPanel,
    snapshot: &RepoSnapshot,
    cx: &mut Context<GitPanel>,
) -> AnyElement {
    let theme = panel.theme.clone();
    let Some(path) = panel.selected_change.clone() else {
        return empty_detail(&theme, i18n::t!("git.no_changes"));
    };
    let staged = panel.selected_change_staged;
    let preview = snapshot
        .file_diff
        .as_ref()
        .filter(|preview| preview.path == path && preview.staged == staged);
    let patch_text = preview
        .map(|preview| preview.patch.clone())
        .unwrap_or_default();
    let conflicted = snapshot.changes.iter().any(|change| {
        change.path == path
            && (if staged {
                change.staged
            } else {
                change.unstaged
            }) == Some(StatusKind::Conflicted)
    });
    let image_pair = snapshot
        .image_pair
        .as_ref()
        .filter(|pair| pair.path == path)
        .cloned();
    let is_image_file = crate::is_image(&path);

    let header = div()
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
                .child(SharedString::from(path.display().to_string())),
        )
        .child(icon_button(
            "git-detail-open",
            "icons/external-link.svg",
            i18n::t!("git.open_full_diff"),
            true,
            &theme,
            {
                let path = path.clone();
                move |cx| cx.emit(GitPanelEvent::OpenDiff(path.clone()))
            },
            cx,
        ))
        .child(icon_button(
            "git-detail-stage",
            if staged {
                "icons/minus.svg"
            } else {
                "icons/plus.svg"
            },
            if staged {
                i18n::t!("git.unstage")
            } else {
                i18n::t!("git.stage")
            },
            true,
            &theme,
            {
                let path = path.clone();
                move |cx| {
                    cx.emit(if staged {
                        GitPanelEvent::Unstage(path.clone())
                    } else {
                        GitPanelEvent::Stage(path.clone())
                    });
                }
            },
            cx,
        ))
        .when(!conflicted && !is_image_file, |header| {
            let copy_patch = patch_text.clone();
            header
                .child(detail_button(
                    "git-more-context",
                    "More context",
                    &theme,
                    false,
                    |cx| cx.emit(GitPanelEvent::MoreDiffContext),
                    cx,
                ))
                .child(detail_button(
                    "git-copy-diff",
                    "Copy",
                    &theme,
                    false,
                    move |cx| {
                        cx.write_to_clipboard(gpui::ClipboardItem::new_string(copy_patch.clone()))
                    },
                    cx,
                ))
                .child(detail_button(
                    "git-blame-toggle",
                    if panel.show_blame {
                        "Hide blame".to_string()
                    } else {
                        "Blame".to_string()
                    },
                    &theme,
                    false,
                    |cx| cx.emit(GitPanelEvent::ToggleBlame),
                    cx,
                ))
                .child(detail_button(
                    "git-diff-find",
                    "Find",
                    &theme,
                    false,
                    |cx| cx.emit(GitPanelEvent::ToggleDiffFind),
                    cx,
                ))
                .child(detail_button(
                    "git-file-history-toggle",
                    if panel.show_file_history {
                        "Hide history".to_string()
                    } else {
                        "History".to_string()
                    },
                    &theme,
                    false,
                    |cx| cx.emit(GitPanelEvent::ToggleFileHistory),
                    cx,
                ))
        })
        .when(conflicted, |header| {
            let ours_path = path.clone();
            let theirs_path = path.clone();
            header
                .child(detail_button(
                    "git-conflict-resolve",
                    if panel.show_conflict {
                        "Hide resolver"
                    } else {
                        "Resolve"
                    },
                    &theme,
                    panel.busy,
                    |cx| cx.emit(GitPanelEvent::ToggleConflict),
                    cx,
                ))
                .child(detail_button(
                    "git-conflict-ours",
                    "Ours",
                    &theme,
                    panel.busy,
                    move |cx| {
                        cx.emit(GitPanelEvent::ResolveConflict {
                            path: ours_path.clone(),
                            ours: true,
                        })
                    },
                    cx,
                ))
                .child(detail_button(
                    "git-conflict-theirs",
                    "Theirs",
                    &theme,
                    panel.busy,
                    move |cx| {
                        cx.emit(GitPanelEvent::ResolveConflict {
                            path: theirs_path.clone(),
                            ours: false,
                        })
                    },
                    cx,
                ))
        });

    let blame_lines = if panel.show_blame {
        snapshot
            .blame
            .as_ref()
            .filter(|blame| blame.path == path)
            .map(|blame| blame.lines.clone())
            .unwrap_or_default()
    } else {
        Vec::new()
    };
    let file_history = if panel.show_file_history {
        snapshot
            .file_history
            .as_ref()
            .filter(|history| history.path == path)
            .map(|history| history.commits.clone())
            .unwrap_or_default()
    } else {
        Vec::new()
    };
    let find_bar = if panel.diff_find_open {
        let count = panel.diff_find_rows.len();
        let current = if count == 0 {
            0
        } else {
            panel.diff_find_current.min(count - 1) + 1
        };
        let query = panel.diff_find.clone();
        let empty = query.is_empty();
        Some(
            div()
                .flex_none()
                .h(px(30.))
                .px(px(8.))
                .flex()
                .items_center()
                .gap(px(6.))
                .border_b_1()
                .border_color(theme.border)
                .child(
                    svg()
                        .path("icons/search.svg")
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
                        .text_size(TEXT_MD)
                        .text_color(if empty { theme.fg2 } else { theme.fg0 })
                        .child(SharedString::from(if empty {
                            "Find in diff".to_string()
                        } else {
                            query
                        })),
                )
                .child(
                    div()
                        .flex_none()
                        .text_size(TEXT_XS)
                        .text_color(theme.fg2)
                        .child(SharedString::from(format!("{current}/{count}"))),
                )
                .child(
                    div()
                        .id("diff-find-prev")
                        .flex()
                        .items_center()
                        .justify_center()
                        .size(px(18.))
                        .rounded(px(3.))
                        .cursor_pointer()
                        .text_color(theme.fg2)
                        .hover(|style| style.bg(theme.bg3).text_color(theme.fg0))
                        .child("↑")
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _, _window, cx| this.step_diff_match(false, cx)),
                        ),
                )
                .child(
                    div()
                        .id("diff-find-next")
                        .flex()
                        .items_center()
                        .justify_center()
                        .size(px(18.))
                        .rounded(px(3.))
                        .cursor_pointer()
                        .text_color(theme.fg2)
                        .hover(|style| style.bg(theme.bg3).text_color(theme.fg0))
                        .child("↓")
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _, _window, cx| this.step_diff_match(true, cx)),
                        ),
                )
                .child(
                    div()
                        .id("diff-find-close")
                        .flex()
                        .items_center()
                        .justify_center()
                        .size(px(18.))
                        .rounded(px(3.))
                        .cursor_pointer()
                        .text_color(theme.fg2)
                        .hover(|style| style.bg(theme.bg3).text_color(theme.fg0))
                        .child("×")
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _, _window, cx| this.close_diff_find(cx)),
                        ),
                )
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, window, cx| {
                        window.focus(&this.focus, cx);
                        cx.notify();
                    }),
                )
                .into_any_element(),
        )
    } else {
        None
    };
    div()
        .flex_1()
        .min_h_0()
        .flex()
        .flex_col()
        .child(header)
        .when_some(find_bar, |column, bar| column.child(bar))
        .child(if let Some(pair) = image_pair {
            image_compare(&theme, &pair, panel, cx)
        } else if panel.show_conflict {
            conflict_resolver(panel, snapshot, &theme, cx)
        } else if panel.show_file_history {
            file_history_list(&theme, &file_history, cx)
        } else if panel.show_blame {
            blame_body(&theme, &blame_lines, cx)
        } else {
            diff::patch_body(panel, &patch_text, Some((path.as_path(), staged)), cx)
        })
        .into_any_element()
}

fn blend_compare(
    theme: &Theme,
    format: ImageFormat,
    pair: &git_service::ImagePair,
    alpha: f32,
    cx: &mut Context<GitPanel>,
) -> AnyElement {
    let mut container = div()
        .id("git-image-blend")
        .flex_1()
        .min_h_0()
        .m(px(10.))
        .relative()
        .rounded(px(6.))
        .border_1()
        .border_color(theme.border)
        .overflow_hidden();
    if let Some(bytes) = pair.new.clone() {
        let image = std::sync::Arc::new(gpui::Image::from_bytes(format, bytes));
        container = container.child(
            div()
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .child(
                    img(image)
                        .max_w_full()
                        .max_h_full()
                        .object_fit(ObjectFit::Contain),
                ),
        );
    }
    if let Some(bytes) = pair.old.clone() {
        let image = std::sync::Arc::new(gpui::Image::from_bytes(format, bytes));
        container = container.child(
            div()
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .opacity(alpha)
                .child(
                    img(image)
                        .max_w_full()
                        .max_h_full()
                        .object_fit(ObjectFit::Contain),
                ),
        );
    }
    container
        .child(
            div()
                .absolute()
                .top(px(6.))
                .left(px(8.))
                .px(px(4.))
                .rounded(px(3.))
                .bg(theme.bg0)
                .text_size(TEXT_XS)
                .text_color(theme.fg2)
                .child(SharedString::from(format!(
                    "Before {}%",
                    (alpha * 100.0).round()
                ))),
        )
        .child(
            div()
                .absolute()
                .top(px(6.))
                .right(px(8.))
                .px(px(4.))
                .rounded(px(3.))
                .bg(theme.bg0)
                .text_size(TEXT_XS)
                .text_color(theme.fg2)
                .child(SharedString::from("After")),
        )
        .child(
            div()
                .absolute()
                .left(px(8.))
                .right(px(8.))
                .bottom(px(8.))
                .h(px(14.))
                .flex()
                .items_center()
                .child(
                    div()
                        .relative()
                        .flex_1()
                        .h(px(4.))
                        .rounded(px(2.))
                        .bg(theme.bg3)
                        .child(
                            div()
                                .id("git-blend-thumb")
                                .absolute()
                                .top(px(-4.))
                                .left(gpui::relative(alpha))
                                .w(px(12.))
                                .h(px(12.))
                                .rounded(px(6.))
                                .bg(theme.warn)
                                .cursor_col_resize()
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(|this, event: &MouseDownEvent, _window, cx| {
                                        this.image_blend_drag = Some((
                                            event.position.x.as_f32(),
                                            this.image_blend_alpha,
                                        ));
                                        cx.notify();
                                    }),
                                ),
                        ),
                ),
        )
        .into_any_element()
}

fn blame_body(
    theme: &Theme,
    lines: &[git_core::BlameLine],
    cx: &mut Context<GitPanel>,
) -> AnyElement {
    if lines.is_empty() {
        return empty_detail(theme, i18n::t!("git.no_blame"));
    }
    let code_font = ui::code_font(cx);
    let theme = theme.clone();
    let lines = lines.to_vec();
    let list = gpui::uniform_list(
        "git-blame",
        lines.len(),
        cx.processor(move |_this, range: std::ops::Range<usize>, _window, _cx| {
            range
                .map(|index| {
                    let line = &lines[index];
                    div()
                        .h(px(18.))
                        .flex()
                        .items_center()
                        .text_size(TEXT_MD)
                        .child(
                            div()
                                .w(px(42.))
                                .flex_none()
                                .flex()
                                .justify_end()
                                .pr(px(6.))
                                .text_size(TEXT_XS)
                                .text_color(theme.fg2)
                                .child(SharedString::from(line.line.to_string())),
                        )
                        .child(
                            div()
                                .w(px(68.))
                                .flex_none()
                                .text_color(theme.warn)
                                .child(SharedString::from(line.short.clone())),
                        )
                        .child(
                            div()
                                .w(px(110.))
                                .flex_none()
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .text_color(theme.fg2)
                                .child(SharedString::from(line.author.clone())),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.))
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .text_color(theme.fg1)
                                .child(SharedString::from(line.text.clone())),
                        )
                })
                .collect::<Vec<_>>()
        }),
    )
    .size_full();
    div()
        .flex_1()
        .min_h_0()
        .font_family(code_font)
        .child(list)
        .into_any_element()
}

fn image_compare(
    theme: &Theme,
    pair: &git_service::ImagePair,
    panel: &mut GitPanel,
    cx: &mut Context<GitPanel>,
) -> AnyElement {
    let format = crate::image_format(&pair.path).unwrap_or(ImageFormat::Png);
    let zoom = panel.image_zoom;

    let zoom_button =
        |label: &'static str, id: &'static str, factor: Option<f32>, cx: &mut Context<GitPanel>| {
            div()
                .id(id)
                .px(px(6.))
                .h(px(20.))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(4.))
                .text_size(TEXT_SM)
                .text_color(theme.fg2)
                .cursor_pointer()
                .hover(|style| style.bg(theme.bg3).text_color(theme.fg0))
                .child(SharedString::from(label))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, _window, cx| {
                        this.image_zoom = match factor {
                            Some(factor) => (this.image_zoom * factor).clamp(0.25, 4.0),
                            None => 1.0,
                        };
                        cx.notify();
                    }),
                )
                .into_any_element()
        };

    let blend = panel.image_blend;
    let blend_alpha = panel.image_blend_alpha;
    let mode_button = |label: &'static str,
                       id: &'static str,
                       active: bool,
                       blend_mode: bool,
                       cx: &mut Context<GitPanel>| {
        div()
            .id(id)
            .px(px(8.))
            .h(px(20.))
            .flex()
            .items_center()
            .rounded(px(4.))
            .text_size(TEXT_SM)
            .cursor_pointer()
            .when(active, |tab| tab.bg(theme.bg3).text_color(theme.fg0))
            .when(!active, |tab| {
                tab.text_color(theme.fg2)
                    .hover(|style| style.text_color(theme.fg0))
            })
            .child(SharedString::from(label))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, _window, _cx| {
                    this.image_blend = blend_mode;
                }),
            )
    };
    let header = div()
        .flex_none()
        .px(px(10.))
        .py(px(4.))
        .flex()
        .items_center()
        .gap(px(4.))
        .border_b_1()
        .border_color(theme.border)
        .child(mode_button(
            "Compare",
            "image-mode-compare",
            !blend,
            false,
            cx,
        ))
        .child(mode_button("Blend", "image-mode-blend", blend, true, cx))
        .child(div().flex_1())
        .when(!blend, |bar| {
            bar.child(zoom_button("−", "image-zoom-out", Some(0.8), cx))
        })
        .when(!blend, |bar| {
            bar.child(
                div()
                    .w(px(38.))
                    .text_size(TEXT_XS)
                    .text_color(theme.fg2)
                    .text_center()
                    .child(SharedString::from(format!("{}%", (zoom * 100.0).round()))),
            )
            .child(zoom_button("+", "image-zoom-in", Some(1.25), cx))
            .child(zoom_button("Fit", "image-zoom-fit", None, cx))
        });

    let body = if blend {
        blend_compare(theme, format, pair, blend_alpha, cx)
    } else {
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .gap(px(8.))
            .p(px(10.))
            .child(image_side(theme, "Before", format, pair.old.clone(), zoom))
            .child(image_side(theme, "After", format, pair.new.clone(), zoom))
            .into_any_element()
    };

    div()
        .flex_1()
        .min_h_0()
        .flex()
        .flex_col()
        .child(header)
        .child(body)
        .into_any_element()
}

fn image_side(
    theme: &Theme,
    label: &str,
    format: ImageFormat,
    bytes: Option<Vec<u8>>,
    zoom: f32,
) -> AnyElement {
    let mut side = div()
        .flex_1()
        .min_w(px(0.))
        .h_full()
        .flex()
        .flex_col()
        .rounded(px(6.))
        .border_1()
        .border_color(theme.border)
        .overflow_hidden()
        .child(
            div()
                .flex_none()
                .h(px(22.))
                .px(px(8.))
                .flex()
                .items_center()
                .bg(theme.bg2)
                .text_size(TEXT_XS)
                .text_color(theme.fg2)
                .child(SharedString::from(label.to_string())),
        );
    match bytes {
        Some(bytes) => {
            let image = std::sync::Arc::new(gpui::Image::from_bytes(format, bytes));
            side = side.child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .overflow_hidden()
                    .child(
                        div()
                            .w(gpui::relative(zoom))
                            .h(gpui::relative(zoom))
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(
                                img(image)
                                    .max_w_full()
                                    .max_h_full()
                                    .object_fit(ObjectFit::Contain),
                            ),
                    ),
            );
        }
        None => {
            side = side.child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(TEXT_MD)
                    .text_color(theme.fg2)
                    .child(SharedString::from("(absent)")),
            );
        }
    }
    side.into_any_element()
}

fn file_history_list(
    theme: &Theme,
    commits: &[GraphCommit],
    cx: &mut Context<GitPanel>,
) -> AnyElement {
    if commits.is_empty() {
        return empty_detail(theme, "No history for this file");
    }
    let mut list = div()
        .id("git-file-history")
        .flex_1()
        .min_h_0()
        .overflow_y_scroll()
        .flex()
        .flex_col()
        .py(px(4.));
    for (index, commit) in commits.iter().enumerate() {
        let oid = commit.oid.clone();
        list = list.child(
            div()
                .id(("git-file-history-row", index))
                .flex()
                .items_center()
                .gap(px(6.))
                .px(px(12.))
                .h(px(26.))
                .cursor_pointer()
                .text_size(TEXT_MD)
                .text_color(theme.fg1)
                .hover(|style| style.bg(theme.bg3))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, _window, cx| {
                        this.set_section(GitSection::History, cx);
                        this.select_commit(oid.clone(), cx);
                    }),
                )
                .child(
                    div()
                        .flex_none()
                        .text_size(TEXT_XS)
                        .text_color(theme.fg2)
                        .child(SharedString::from(commit.short_hash.clone())),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.))
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .child(SharedString::from(commit.summary.clone())),
                )
                .child(
                    div()
                        .flex_none()
                        .text_size(TEXT_XS)
                        .text_color(theme.fg2)
                        .child(SharedString::from(relative_time(commit.time_unix_secs))),
                ),
        );
    }
    list.into_any_element()
}

fn conflict_resolver(
    panel: &mut GitPanel,
    snapshot: &RepoSnapshot,
    theme: &Theme,
    cx: &mut Context<GitPanel>,
) -> AnyElement {
    use git_core::conflict::ConflictChoice;

    let Some(path) = panel.selected_change.clone() else {
        return empty_detail(theme, "Select a conflicted file");
    };
    if !snapshot
        .conflict
        .as_ref()
        .is_some_and(|data| data.path == path)
    {
        return empty_detail(theme, "Reading the conflict…");
    }
    let blocks = panel.conflict_blocks.clone();
    let choices = panel.conflict_choices.clone();

    let mut column = div().flex_1().min_h_0().flex().flex_col();
    let actions = div()
        .flex_none()
        .px(px(10.))
        .py(px(5.))
        .flex()
        .items_center()
        .flex_wrap()
        .gap(px(6.))
        .border_b_1()
        .border_color(theme.border)
        .child(
            div()
                .flex_1()
                .text_size(TEXT_SM)
                .text_color(theme.fg2)
                .child(SharedString::from(format!(
                    "{} conflict block(s) · edit the merged result below",
                    blocks.len()
                ))),
        )
        .child(conflict_chip(
            "conflict-choose-ours",
            "All ours",
            false,
            theme,
            move |this, cx| this.all_conflict_choices(ConflictChoice::Ours, cx),
            cx,
        ))
        .child(conflict_chip(
            "conflict-choose-theirs",
            "All theirs",
            false,
            theme,
            move |this, cx| this.all_conflict_choices(ConflictChoice::Theirs, cx),
            cx,
        ))
        .child(conflict_chip(
            "conflict-apply",
            "Apply",
            true,
            theme,
            |this, cx| this.apply_conflict(cx),
            cx,
        ));
    column = column.child(actions);

    let mut list = div()
        .id("conflict-blocks")
        .flex_1()
        .min_h_0()
        .overflow_y_scroll()
        .flex()
        .flex_col()
        .gap(px(8.))
        .p(px(10.));
    for (index, block) in blocks.iter().enumerate() {
        let current = choices.get(index).copied().unwrap_or(ConflictChoice::Ours);
        let mut choice_row = div().flex().items_center().gap(px(4.));
        for choice in [
            ConflictChoice::Ours,
            ConflictChoice::Theirs,
            ConflictChoice::Both,
            ConflictChoice::Base,
        ] {
            choice_row = choice_row.child(conflict_choice(
                index,
                choice,
                current,
                block.has_base,
                theme,
                cx,
            ));
        }
        list = list.child(
            div()
                .flex()
                .flex_col()
                .gap(px(5.))
                .rounded(px(6.))
                .border_1()
                .border_color(theme.border)
                .p(px(8.))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .text_size(TEXT_SM)
                        .text_color(theme.fg2)
                        .child(SharedString::from(format!("Conflict {}", index + 1)))
                        .child(SharedString::from(format!(
                            "ours: {} · theirs: {}",
                            block.ours_label, block.theirs_label
                        ))),
                )
                .child(
                    div()
                        .flex()
                        .gap(px(6.))
                        .child(conflict_side(theme, "Base", &block.base))
                        .child(conflict_side(theme, "Ours", &block.ours))
                        .child(conflict_side(theme, "Theirs", &block.theirs)),
                )
                .child(choice_row),
        );
    }
    column = column.child(list);

    if let Some(editor) = panel.conflict_editor.clone() {
        column = column.child(
            div()
                .flex_none()
                .h(px(190.))
                .border_t_1()
                .border_color(theme.border)
                .flex()
                .flex_col()
                .child(
                    div()
                        .flex_none()
                        .px(px(10.))
                        .py(px(3.))
                        .text_size(TEXT_XS)
                        .text_color(theme.fg2)
                        .child(SharedString::from("Merged result (editable)")),
                )
                .child(div().flex_1().min_h_0().child(editor)),
        );
    }
    column.into_any_element()
}

fn conflict_side(theme: &Theme, label: &str, lines: &[String]) -> AnyElement {
    let side = div()
        .flex_1()
        .min_w(px(0.))
        .flex()
        .flex_col()
        .gap(px(2.))
        .child(
            div()
                .text_size(TEXT_XS)
                .text_color(theme.fg2)
                .child(SharedString::from(label.to_string())),
        );
    let mut body = div()
        .rounded(px(4.))
        .bg(theme.bg2)
        .p(px(4.))
        .text_size(TEXT_SM)
        .text_color(theme.fg1)
        .overflow_hidden();
    for line in lines.iter().take(10) {
        body = body.child(
            div()
                .whitespace_nowrap()
                .overflow_hidden()
                .child(SharedString::from(line.clone())),
        );
    }
    if lines.len() > 10 {
        body = body.child(div().text_color(theme.fg2).child("…"));
    }
    side.child(body).into_any_element()
}

fn conflict_choice(
    index: usize,
    choice: git_core::conflict::ConflictChoice,
    current: git_core::conflict::ConflictChoice,
    has_base: bool,
    theme: &Theme,
    cx: &mut Context<GitPanel>,
) -> AnyElement {
    let active = choice == current;
    let enabled = choice != git_core::conflict::ConflictChoice::Base || has_base;
    div()
        .id(("conflict-choice", index * 4 + choice as usize))
        .px(px(6.))
        .py(px(2.))
        .rounded(px(3.))
        .text_size(TEXT_XS)
        .cursor_pointer()
        .when(active, |chip| {
            chip.bg(theme.ok.alpha(0.15)).text_color(theme.ok)
        })
        .when(!active, |chip| {
            chip.text_color(if enabled { theme.fg2 } else { theme.border })
                .hover(|style| style.bg(theme.bg3).text_color(theme.fg0))
        })
        .child(SharedString::from(choice.label()))
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, _, _window, cx| this.set_conflict_choice(index, choice, cx)),
        )
        .into_any_element()
}

fn conflict_chip(
    id: &'static str,
    label: &'static str,
    primary: bool,
    theme: &Theme,
    action: impl Fn(&mut GitPanel, &mut Context<GitPanel>) + 'static,
    cx: &mut Context<GitPanel>,
) -> AnyElement {
    div()
        .id(id)
        .px(px(8.))
        .h(px(22.))
        .flex()
        .items_center()
        .rounded(px(4.))
        .text_size(TEXT_MD)
        .when(primary, |chip| chip.bg(theme.ok).text_color(theme.bg0))
        .when(!primary, |chip| {
            chip.border_1()
                .border_color(theme.border)
                .text_color(theme.fg1)
                .hover(|style| style.bg(theme.bg3).text_color(theme.fg0))
        })
        .cursor_pointer()
        .child(SharedString::from(label))
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, _, _window, cx| action(this, cx)),
        )
        .into_any_element()
}
