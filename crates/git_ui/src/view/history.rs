//! History: commit graph, ref tree and commit detail.

use super::*;

pub(super) fn history_list(
    panel: &mut GitPanel,
    snapshot: &RepoSnapshot,
    cx: &mut Context<GitPanel>,
) -> AnyElement {
    let theme = panel.theme.clone();
    let accent = panel.accent;
    let rows = panel.history_rows(snapshot);
    let selected = panel.selected_commits.clone();
    if rows.is_empty() {
        return scroll_body()
            .child(empty_note(&theme, i18n::t!("git.no_commits")))
            .into_any_element();
    }
    let max_lane = rows
        .iter()
        .map(|commit| {
            commit
                .lanes_in
                .iter()
                .chain(&commit.lanes_out)
                .chain(&commit.connectors)
                .copied()
                .fold(commit.dot_lane, usize::max)
        })
        .max()
        .unwrap_or(0);
    let lane_w = 12.0_f32;
    let cell_w = (max_lane as f32 + 1.0) * lane_w;
    let mid = GRAPH_ROW_H / 2.0;
    let thick = 1.5_f32;

    let mut body = scroll_body();
    for (index, commit) in rows.iter().enumerate() {
        let oid = commit.oid.clone();
        let is_selected = selected.iter().any(|selected| selected == &oid);
        let mut cell = div()
            .relative()
            .flex_none()
            .h(px(GRAPH_ROW_H))
            .w(px(cell_w.max(10.)));
        let lane_x = |lane: usize| lane as f32 * lane_w + lane_w / 2.0;
        for &lane in &commit.lanes_in {
            cell = cell.child(
                div()
                    .absolute()
                    .left(px(lane_x(lane) - thick / 2.0))
                    .top(px(0.))
                    .w(px(thick))
                    .h(px(mid))
                    .bg(lane_color(lane)),
            );
        }
        for &lane in &commit.lanes_out {
            cell = cell.child(
                div()
                    .absolute()
                    .left(px(lane_x(lane) - thick / 2.0))
                    .top(px(mid))
                    .w(px(thick))
                    .h(px(GRAPH_ROW_H - mid))
                    .bg(lane_color(lane)),
            );
        }
        for &lane in &commit.connectors {
            let start = lane_x(commit.dot_lane).min(lane_x(lane));
            let end = lane_x(commit.dot_lane).max(lane_x(lane));
            cell = cell.child(
                div()
                    .absolute()
                    .left(px(start))
                    .top(px(mid - thick / 2.0))
                    .w(px(end - start))
                    .h(px(thick))
                    .bg(lane_color(commit.dot_lane)),
            );
        }
        cell = cell.child(
            div()
                .absolute()
                .left(px(lane_x(commit.dot_lane) - 2.5))
                .top(px(mid - 2.5))
                .w(px(5.))
                .h(px(5.))
                .rounded(px(2.5))
                .bg(lane_color(commit.dot_lane)),
        );

        let mut text = div()
            .flex_1()
            .min_w_0()
            .flex()
            .items_center()
            .gap(px(5.))
            .overflow_hidden()
            .whitespace_nowrap();
        for reference in commit.refs.iter().take(2) {
            let is_head = reference.contains("HEAD");
            text = text.child(
                div()
                    .flex_none()
                    .px(px(3.))
                    .rounded(px(3.))
                    .bg(theme.bg2)
                    .text_size(TEXT_XS)
                    .text_color(if is_head { accent } else { theme.fg2 })
                    .child(SharedString::from(
                        reference.trim_start_matches("HEAD -> ").to_string(),
                    )),
            );
        }
        text = text
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_size(TEXT_MD)
                    .text_color(theme.fg1)
                    .child(SharedString::from(commit.summary.clone())),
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
                    .flex_none()
                    .w(px(36.))
                    .flex()
                    .justify_end()
                    .text_size(TEXT_XS)
                    .text_color(theme.fg2)
                    .child(SharedString::from(relative_time(commit.time_unix_secs))),
            );

        body = body.child(
            div()
                .id(("git-commit-row", index))
                .flex()
                .items_center()
                .gap(px(4.))
                .h(px(GRAPH_ROW_H))
                .mx(px(4.))
                .px(px(6.))
                .rounded(px(4.))
                .relative()
                .cursor_pointer()
                .when(is_selected, |row| row.bg(theme.bg3))
                .hover(|style| style.bg(theme.bg3))
                .when(is_selected, |row| {
                    row.child(
                        div()
                            .absolute()
                            .left(px(0.))
                            .top(px(6.))
                            .bottom(px(6.))
                            .w(px(2.))
                            .rounded(px(1.))
                            .bg(accent),
                    )
                })
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, event: &MouseDownEvent, _window, cx| {
                        this.click_commit(oid.clone(), event.modifiers, cx)
                    }),
                )
                .child(cell)
                .child(text),
        );
    }
    body.into_any_element()
}

pub(super) fn history_refs(
    panel: &mut GitPanel,
    snapshot: &RepoSnapshot,
    cx: &mut Context<GitPanel>,
) -> AnyElement {
    let theme = panel.theme.clone();
    let accent = panel.accent;
    let scope = snapshot.history_scope.clone();
    let favorites = panel.favorites.clone();

    let row = |id: usize,
               label: String,
               meta: Option<String>,
               active: bool,
               revision: Option<String>,
               pin: Option<String>,
               favorite: bool,
               theme: &Theme,
               cx: &mut Context<GitPanel>|
     -> AnyElement {
        let pin = pin.clone();
        div()
            .id(("git-ref-row", id))
            .flex()
            .items_center()
            .gap(px(6.))
            .mx(px(8.))
            .px(px(8.))
            .h(px(26.))
            .rounded(px(4.))
            .cursor_pointer()
            .text_size(TEXT_MD)
            .when(active, |row| row.bg(theme.bg2).text_color(theme.fg0))
            .when(!active, |row| {
                row.text_color(theme.fg1)
                    .hover(|style| style.bg(theme.bg2).text_color(theme.fg0))
            })
            .child(
                div()
                    .w(px(6.))
                    .h(px(6.))
                    .flex_none()
                    .rounded(px(3.))
                    .bg(if active { accent } else { theme.fg2 }),
            )
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .child(SharedString::from(label)),
            )
            .when_some(meta, |row, meta| {
                row.child(
                    div()
                        .flex_none()
                        .text_size(TEXT_XS)
                        .text_color(theme.fg2)
                        .child(SharedString::from(meta)),
                )
            })
            .when_some(pin, |row, name| {
                row.child(ref_pin(id, name, favorite, theme, cx))
            })
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, _window, cx| this.scope_history(revision.clone(), cx)),
            )
            .into_any_element()
    };

    let group = |label: String, theme: &Theme| {
        div()
            .px(px(16.))
            .pt(px(10.))
            .pb(px(3.))
            .text_size(TEXT_XS)
            .font_weight(gpui::FontWeight::SEMIBOLD)
            .text_color(theme.fg2)
            .child(SharedString::from(label))
    };

    let mut column = div()
        .w(px(220.))
        .flex_none()
        .h_full()
        .flex()
        .flex_col()
        .bg(theme.bg0)
        .border_r_1()
        .border_color(theme.border)
        .py(px(6.));
    let head = snapshot
        .branch
        .head
        .clone()
        .unwrap_or_else(|| "HEAD".to_string());
    column = column.child(row(
        0,
        "HEAD".to_string(),
        Some(head),
        scope.is_none(),
        None,
        None,
        false,
        &theme,
        cx,
    ));
    if !favorites.is_empty() {
        column = column.child(group("Pinned".to_string(), &theme));
        for (index, name) in favorites.iter().enumerate() {
            column = column.child(row(
                900 + index,
                name.clone(),
                None,
                scope.as_deref() == Some(name.as_str()),
                Some(name.clone()),
                Some(name.clone()),
                true,
                &theme,
                cx,
            ));
        }
    }
    if !snapshot.branches.is_empty() {
        column = column.child(group(i18n::t!("git.branches"), &theme));
        for (index, branch) in snapshot.branches.iter().enumerate() {
            let active = scope.as_deref() == Some(branch.name.as_str());
            let favorite = panel.is_favorite(&branch.name);
            column = column.child(row(
                2_000 + index,
                branch.name.clone(),
                branch.upstream.clone(),
                active,
                Some(branch.name.clone()),
                Some(branch.name.clone()),
                favorite,
                &theme,
                cx,
            ));
        }
    }
    if !snapshot.tags.is_empty() {
        column = column.child(group("Tags".to_string(), &theme));
        for (index, tag) in snapshot.tags.iter().enumerate() {
            let active = scope.as_deref() == Some(tag.name.as_str());
            let favorite = panel.is_favorite(&tag.name);
            column = column.child(row(
                3_000 + index,
                tag.name.clone(),
                None,
                active,
                Some(tag.name.clone()),
                Some(tag.name.clone()),
                favorite,
                &theme,
                cx,
            ));
        }
    }
    column.into_any_element()
}

fn ref_pin(
    id: usize,
    name: String,
    favorite: bool,
    theme: &Theme,
    cx: &mut Context<GitPanel>,
) -> AnyElement {
    div()
        .id(("git-ref-pin", id))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .size(px(16.))
        .rounded(px(3.))
        .hover(|style| style.bg(theme.bg3))
        .child(
            svg()
                .path("icons/pin.svg")
                .size(px(10.))
                .flex_none()
                .text_color(if favorite { theme.warn } else { theme.fg2 }),
        )
        .tooltip(Tooltip::text(
            if favorite { "Unpin" } else { "Pin to the top" },
            theme.clone(),
        ))
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, _, _window, cx| {
                cx.stop_propagation();
                this.toggle_favorite(name.clone(), cx);
            }),
        )
        .into_any_element()
}

fn batch_commit_detail(
    panel: &mut GitPanel,
    snapshot: &RepoSnapshot,
    cx: &mut Context<GitPanel>,
) -> AnyElement {
    let theme = panel.theme.clone();
    let selected: Vec<&GraphCommit> = snapshot
        .history
        .iter()
        .filter(|commit| panel.selected_commits.contains(&commit.oid))
        .collect();
    let count = selected.len();
    let patch_text = snapshot
        .batch_patch
        .as_ref()
        .map(|patch| patch.to_string())
        .unwrap_or_default();
    // Oldest first for cherry-pick, newest first for revert.
    let cherry: Vec<String> = selected
        .iter()
        .rev()
        .map(|commit| commit.oid.clone())
        .collect();
    let revert: Vec<String> = selected.iter().map(|commit| commit.oid.clone()).collect();

    let mut header = div()
        .flex_none()
        .px(px(12.))
        .py(px(8.))
        .flex()
        .flex_col()
        .gap(px(6.))
        .border_b_1()
        .border_color(theme.border)
        .child(
            div()
                .text_size(TEXT_LG)
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .text_color(theme.fg0)
                .child(SharedString::from(format!("{count} commits selected"))),
        )
        .child(
            div()
                .flex()
                .flex_wrap()
                .gap(px(6.))
                .child(detail_button(
                    "git-batch-cherry",
                    i18n::t!("git.cherry_pick"),
                    &theme,
                    panel.busy,
                    move |cx| cx.emit(GitPanelEvent::CherryPickMany(cherry.clone())),
                    cx,
                ))
                .child(detail_button(
                    "git-batch-revert",
                    "Revert",
                    &theme,
                    panel.busy,
                    move |cx| cx.emit(GitPanelEvent::RevertMany(revert.clone())),
                    cx,
                ))
                .child(detail_button(
                    "git-batch-clear",
                    "Clear",
                    &theme,
                    false,
                    |cx| cx.emit(GitPanelEvent::ClearCommitSelection),
                    cx,
                )),
        );

    let mut list = div()
        .id("git-batch-list")
        .flex_none()
        .max_h(px(170.))
        .overflow_y_scroll()
        .flex()
        .flex_col()
        .py(px(4.));
    for (index, commit) in selected.iter().enumerate() {
        list = list.child(
            div()
                .id(("git-batch-row", index))
                .flex()
                .items_center()
                .gap(px(6.))
                .px(px(12.))
                .h(px(20.))
                .text_size(TEXT_SM)
                .text_color(theme.fg1)
                .overflow_hidden()
                .whitespace_nowrap()
                .child(
                    div()
                        .flex_none()
                        .text_color(theme.fg2)
                        .child(SharedString::from(commit.short_hash.clone())),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .child(SharedString::from(commit.summary.clone())),
                ),
        );
    }
    header = header.child(list);

    div()
        .flex_1()
        .min_h_0()
        .flex()
        .flex_col()
        .child(header)
        .child(diff::patch_body(panel, &patch_text, None, cx))
        .into_any_element()
}

pub(super) fn commit_detail(
    panel: &mut GitPanel,
    snapshot: &RepoSnapshot,
    cx: &mut Context<GitPanel>,
) -> AnyElement {
    if panel.selected_commits.len() > 1 {
        return batch_commit_detail(panel, snapshot, cx);
    }
    let theme = panel.theme.clone();
    let Some(commit) = snapshot.commit.clone() else {
        return empty_detail(&theme, i18n::t!("git.select_commit"));
    };
    let selected_file = panel.selected_file.clone();
    let patch_text = snapshot
        .commit_patch
        .as_ref()
        .map(|patch| patch.to_string())
        .unwrap_or_default();
    let patch_text = match &selected_file {
        Some(file) => {
            let document = diff_view::parse(&patch_text);
            document
                .files
                .iter()
                .find(|entry| {
                    Path::new(&entry.path).ends_with(file) || file.ends_with(Path::new(&entry.path))
                })
                .map(|entry| entry.patch())
                .unwrap_or_default()
        }
        None => patch_text,
    };

    let mut header = div()
        .flex_none()
        .px(px(10.))
        .py(px(8.))
        .flex()
        .flex_col()
        .gap(px(4.))
        .border_b_1()
        .border_color(theme.border)
        .child(
            div()
                .text_size(TEXT_LG)
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .text_color(theme.fg0)
                .child(SharedString::from(commit.summary.clone())),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(6.))
                .text_size(TEXT_SM)
                .text_color(theme.fg2)
                .child(SharedString::from(format!(
                    "{} · {} · {}",
                    commit.short_oid,
                    commit.author,
                    relative_time(commit.time_unix_secs)
                )))
                .child(
                    div()
                        .text_color(theme.ok)
                        .child(SharedString::from(format!("+{}", commit.added()))),
                )
                .child(
                    div()
                        .text_color(theme.err)
                        .child(SharedString::from(format!("−{}", commit.deleted()))),
                ),
        );
    if !commit.body.is_empty() {
        header = header.child(
            div()
                .text_size(TEXT_MD)
                .text_color(theme.fg1)
                .child(SharedString::from(commit.body.clone())),
        );
    }
    header = header.child(files_strip(
        &theme,
        &commit,
        selected_file.as_deref(),
        panel,
        cx,
    ));
    let action_oid = commit.oid.clone();
    header = header.child(
        div()
            .flex()
            .items_center()
            .flex_wrap()
            .gap(px(6.))
            .child(detail_button(
                "git-cherry-pick",
                i18n::t!("git.cherry_pick"),
                &theme,
                panel.busy,
                {
                    let oid = action_oid.clone();
                    move |cx| cx.emit(GitPanelEvent::CherryPick(oid.clone()))
                },
                cx,
            ))
            .child(detail_button(
                "git-revert",
                "Revert",
                &theme,
                panel.busy,
                {
                    let oid = action_oid.clone();
                    move |cx| cx.emit(GitPanelEvent::RevertMany(vec![oid.clone()]))
                },
                cx,
            ))
            .child(
                div()
                    .pl(px(4.))
                    .text_size(TEXT_XS)
                    .text_color(theme.fg2)
                    .child(SharedString::from("Reset")),
            )
            .child(detail_button(
                "git-reset-soft",
                "Soft",
                &theme,
                panel.busy,
                {
                    let oid = action_oid.clone();
                    move |cx| {
                        cx.emit(GitPanelEvent::ResetTo {
                            oid: oid.clone(),
                            mode: "soft".to_string(),
                        })
                    }
                },
                cx,
            ))
            .child(detail_button(
                "git-reset-mixed",
                "Mixed",
                &theme,
                panel.busy,
                {
                    let oid = action_oid.clone();
                    move |cx| {
                        cx.emit(GitPanelEvent::ResetTo {
                            oid: oid.clone(),
                            mode: "mixed".to_string(),
                        })
                    }
                },
                cx,
            ))
            .child(detail_button(
                "git-reset-hard",
                "Hard",
                &theme,
                panel.busy,
                move |cx| {
                    cx.emit(GitPanelEvent::ResetTo {
                        oid: action_oid.clone(),
                        mode: "hard".to_string(),
                    })
                },
                cx,
            ))
            .child(detail_button(
                "git-push-up-to",
                "Push up to here",
                &theme,
                panel.busy,
                {
                    let oid = commit.oid.clone();
                    move |cx| cx.emit(GitPanelEvent::PreparePushUp(oid.clone()))
                },
                cx,
            ))
            .child(
                div()
                    .id("git-create-tag")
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
                    .child(SharedString::from("Tag"))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener({
                            let oid = commit.oid.clone();
                            move |this, _, window, cx| this.start_tag(oid.clone(), window, cx)
                        }),
                    ),
            ),
    );

    if panel.push_up_confirm.as_deref() == Some(commit.oid.as_str()) {
        let push_oid = commit.oid.clone();
        header = header.child(
            div()
                .flex()
                .items_center()
                .gap(px(6.))
                .px(px(6.))
                .py(px(4.))
                .rounded(px(5.))
                .bg(theme.bg2)
                .text_size(TEXT_SM)
                .text_color(theme.warn)
                .child(div().flex_1().child(SharedString::from(format!(
                    "Fast-forward the upstream branch to {}?",
                    commit.short_oid
                ))))
                .child(
                    div()
                        .id("git-push-up-cancel")
                        .px(px(6.))
                        .py(px(2.))
                        .rounded(px(3.))
                        .border_1()
                        .border_color(theme.border)
                        .cursor_pointer()
                        .text_color(theme.fg1)
                        .hover(|style| style.bg(theme.bg3).text_color(theme.fg0))
                        .child(SharedString::from("Cancel"))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _, _window, cx| {
                                this.push_up_confirm = None;
                                cx.notify();
                            }),
                        ),
                )
                .child(
                    div()
                        .id("git-push-up-go")
                        .px(px(6.))
                        .py(px(2.))
                        .rounded(px(3.))
                        .bg(theme.warn)
                        .text_color(theme.bg0)
                        .cursor_pointer()
                        .child(SharedString::from("Push"))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, _, _window, cx| {
                                this.push_up_confirm = None;
                                cx.emit(GitPanelEvent::PushUpToCommit(push_oid.clone()));
                                cx.notify();
                            }),
                        ),
                ),
        );
    }

    div()
        .flex_1()
        .min_h_0()
        .flex()
        .flex_col()
        .child(header)
        .child(diff::patch_body(panel, &patch_text, None, cx))
        .into_any_element()
}

fn files_strip(
    theme: &Theme,
    commit: &CommitDetail,
    selected: Option<&Path>,
    panel: &mut GitPanel,
    cx: &mut Context<GitPanel>,
) -> AnyElement {
    let mut strip = div()
        .flex()
        .flex_wrap()
        .gap(px(4.))
        .pt(px(2.))
        .id("git-commit-files")
        .max_h(px(96.))
        .overflow_y_scroll();
    for (index, file) in commit.files.iter().take(80).enumerate() {
        let path = file.path.clone();
        let is_selected = selected == Some(path.as_path());
        let select_path = path.clone();
        strip = strip.child(
            div()
                .id(("git-commit-file", index))
                .flex()
                .items_center()
                .gap(px(4.))
                .px(px(5.))
                .py(px(2.))
                .rounded(px(4.))
                .text_size(TEXT_SM)
                .cursor_pointer()
                .when(is_selected, |row| row.bg(theme.bg3))
                .hover(|style| style.bg(theme.bg3))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, _window, cx| {
                        this.selected_file =
                            if this.selected_file.as_deref() == Some(select_path.as_path()) {
                                None
                            } else {
                                Some(select_path.clone())
                            };
                        cx.notify();
                    }),
                )
                .child(
                    div()
                        .text_color(status_color(theme, file.kind))
                        .child(SharedString::from(file.kind.label())),
                )
                .child(
                    div().text_color(theme.fg1).child(SharedString::from(
                        path.file_name()
                            .map(|name| name.to_string_lossy().to_string())
                            .unwrap_or_else(|| path.display().to_string()),
                    )),
                ),
        );
    }
    let _ = panel;
    strip.into_any_element()
}
