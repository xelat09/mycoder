//! Rendering for the Git workspace.
//!
//! The shell owns the view tabs, the per-view column layouts, the change lists
//! and the detail panes; the `diff` submodule renders patches from the
//! `diff_view` document model. Everything reads the cached [`RepoSnapshot`];
//! nothing here spawns Git.

use crate::patch;
use crate::tokens::*;
use crate::{BranchMenu, GitPanel, GitPanelEvent, GitSection};
use diff_view::DiffDocument;
use git_core::{CommitDetail, GraphCommit, StashEntry, StatusKind, WorkingChange, WorktreeEntry};
use git_service::RepoSnapshot;
use gpui::{
    div, img, prelude::*, px, svg, AnyElement, Context, Focusable, Hsla, ImageFormat, IntoElement,
    MouseButton, MouseDownEvent, ObjectFit, SharedString, Window,
};
use std::path::{Path, PathBuf};
use theme_core::Theme;
use ui::Tooltip;

mod branches;
mod changes;
mod composer;
mod diff;
mod history;
mod menu;
mod rebase;
mod remotes;
mod stashes;
mod worktrees;

use branches::{branch_detail, branches_list};
use changes::{changes_detail, changes_list};
use composer::{branch_input_bar, commit_box, remote_input_bar, tag_input_bar};
pub(crate) use diff::{
    build_rows, code_cell_width, find_rows, position_at, row_open_target, row_text, DiffCache,
    DiffRow,
};
use history::{commit_detail, history_list, history_refs};
use menu::change_context_menu;
use rebase::rebase_overlay;
use remotes::{remotes_detail, remotes_list};
use stashes::{stash_detail, stashes_list};
use worktrees::{worktree_detail, worktrees_list};

/// Graph row height (matches the editor tab strip rhythm).
const GRAPH_ROW_H: f32 = 26.;

pub(super) fn render(
    panel: &mut GitPanel,
    window: &mut Window,
    cx: &mut Context<GitPanel>,
) -> AnyElement {
    let focused = panel.focus.is_focused(window);
    let theme = panel.theme.clone();
    let snapshot = panel.snapshot(cx).unwrap_or_default();

    div()
        .id("git-workspace")
        .size_full()
        .flex()
        .flex_col()
        .min_h_0()
        .relative()
        .bg(theme.bg1)
        .text_color(theme.fg0)
        .track_focus(&panel.focus)
        .on_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, window, cx| {
            if this.focus.is_focused(window) && event.keystroke.modifiers.platform {
                match event.keystroke.key.as_str() {
                    "f" => {
                        cx.stop_propagation();
                        this.toggle_diff_find(cx);
                        return;
                    }
                    "1" | "2" | "3" | "4" | "5" | "6" => {
                        cx.stop_propagation();
                        let section = match event.keystroke.key.as_str() {
                            "1" => GitSection::Changes,
                            "2" => GitSection::History,
                            "3" => GitSection::Branches,
                            "4" => GitSection::Worktrees,
                            "5" => GitSection::Stashes,
                            _ => GitSection::Remotes,
                        };
                        this.set_section(section, cx);
                        return;
                    }
                    _ => {}
                }
            }
            if this.diff_find_open && this.focus.is_focused(window) {
                let key = event.keystroke.key.as_str();
                match key {
                    "escape" => {
                        this.close_diff_find(cx);
                        return;
                    }
                    "enter" => {
                        this.step_diff_match(!event.keystroke.modifiers.shift, cx);
                        return;
                    }
                    "backspace" => {
                        this.diff_find.pop();
                        this.recompute_diff_matches(cx);
                        cx.notify();
                        return;
                    }
                    _ if key.chars().count() == 1
                        && !event.keystroke.modifiers.control
                        && !event.keystroke.modifiers.alt
                        && !event.keystroke.modifiers.platform =>
                    {
                        this.diff_find.push_str(key);
                        this.recompute_diff_matches(cx);
                        cx.notify();
                        return;
                    }
                    _ => {}
                }
            }
            if !this.diff_find_open && this.focus.is_focused(window) {
                let extend = event.keystroke.modifiers.shift;
                match event.keystroke.key.as_str() {
                    "down" => {
                        this.move_diff_selection(1, extend, cx);
                        return;
                    }
                    "up" => {
                        this.move_diff_selection(-1, extend, cx);
                        return;
                    }
                    "pagedown" => {
                        this.move_diff_selection(20, extend, cx);
                        return;
                    }
                    "pageup" => {
                        this.move_diff_selection(-20, extend, cx);
                        return;
                    }
                    "home" => {
                        this.jump_diff_selection(false, cx);
                        return;
                    }
                    "end" => {
                        this.jump_diff_selection(true, cx);
                        return;
                    }
                    "j" if this.diff_selection.is_some() => {
                        this.move_diff_selection(1, extend, cx);
                        return;
                    }
                    "k" if this.diff_selection.is_some() => {
                        this.move_diff_selection(-1, extend, cx);
                        return;
                    }
                    "c" if event.keystroke.modifiers.platform
                        || event.keystroke.modifiers.control =>
                    {
                        this.copy_text_selection(cx);
                        return;
                    }
                    _ => {}
                }
            }
            if this.handle_history_filter_key(event, window, cx) {
                return;
            }
            if this.focus.is_focused(window) && !this.diff_find_open {
                match event.keystroke.key.as_str() {
                    "n" => {
                        this.step_diff_hunk(true, cx);
                        return;
                    }
                    "N" => {
                        this.step_diff_hunk(false, cx);
                        return;
                    }
                    _ => {}
                }
            }
            if event.keystroke.key == "escape" {
                if this.rebase_plan.is_some() {
                    this.close_rebase(cx);
                    return;
                }
                if this.change_menu.take().is_some() {
                    cx.notify();
                    return;
                }
                if this.branch_menu.take().is_some()
                    || this.remote_menu
                    || this.commit_menu
                    || this.message_history_open
                {
                    this.remote_menu = false;
                    this.commit_menu = false;
                    this.message_history_open = false;
                    cx.notify();
                    return;
                }
                this.disarm_discard(cx);
                this.tag_target = None;
                this.remote_input = None;
                this.remote_input_kind = None;
                if this.branch_name.take().is_some() || this.tag_name.take().is_some() {
                    cx.notify();
                }
            } else if event.keystroke.key == "enter" && event.keystroke.modifiers.control {
                cx.stop_propagation();
                if this.submit_remote_input(window, cx) {
                } else if this.tag_name.is_some() {
                    if let Some(editor) = this.tag_name.clone() {
                        let name = editor.read(cx).plain_text().trim().to_string();
                        if let (false, Some(oid)) = (name.is_empty(), this.tag_target.clone()) {
                            cx.emit(GitPanelEvent::CreateTag { name, oid });
                        }
                    }
                    this.tag_name = None;
                    this.tag_target = None;
                    cx.notify();
                } else if this.branch_name.is_some() {
                    if let Some(editor) = this.branch_name.clone() {
                        let name = editor.read(cx).plain_text().trim().to_string();
                        if !name.is_empty() {
                            cx.emit(GitPanelEvent::CreateBranch(name));
                        }
                    }
                    this.branch_name = None;
                    cx.notify();
                } else {
                    this.remember_message(cx);
                    cx.emit(GitPanelEvent::Commit);
                }
            }
        }))
        .on_action(cx.listener(|this, _: &editor_view::Cancel, _window, cx| {
            this.disarm_discard(cx);
            this.branch_menu = None;
            this.remote_menu = false;
            this.commit_menu = false;
            this.message_history_open = false;
            this.branch_name = None;
            cx.notify();
        }))
        .on_mouse_move(
            cx.listener(|this, event: &gpui::MouseMoveEvent, window, cx| {
                let x = event.position.x.as_f32();
                let y = event.position.y.as_f32();
                let mut changed = false;
                if let Some((start_x, start_width)) = this.resizing_list {
                    this.list_width = (start_width + x - start_x).clamp(240., 640.);
                    changed = true;
                }
                if let Some((start_y, start_height)) = this.resizing_detail {
                    this.detail_height = (start_height - (y - start_y)).clamp(160., 640.);
                    changed = true;
                }
                if let Some((start_x, start_alpha)) = this.image_blend_drag {
                    this.image_blend_alpha = (start_alpha + (x - start_x) / 700.0).clamp(0.0, 1.0);
                    changed = true;
                }
                if this.dragging_text {
                    if let Some(position) = this.autoscroll_text_drag(event.position, window, cx) {
                        if let Some(selection) = this.text_selection.as_mut() {
                            selection.cursor = position;
                        }
                        changed = true;
                    }
                }
                if changed {
                    cx.notify();
                }
            }),
        )
        .on_mouse_up(
            MouseButton::Left,
            cx.listener(|this, _: &gpui::MouseUpEvent, _window, cx| {
                this.dragging_text = false;
                this.image_blend_drag = None;
                if this.resizing_list.take().is_some() || this.resizing_detail.take().is_some() {
                    this.save_layout();
                    cx.notify();
                }
            }),
        )
        .on_mouse_up_out(
            MouseButton::Left,
            cx.listener(|this, _: &gpui::MouseUpEvent, _window, cx| {
                this.dragging_text = false;
                this.image_blend_drag = None;
                if this.resizing_list.take().is_some() || this.resizing_detail.take().is_some() {
                    this.save_layout();
                    cx.notify();
                }
            }),
        )
        .on_action(
            cx.listener(|this, _: &agent_panel::SubmitPrompt, window, cx| {
                if this.submit_remote_input(window, cx) {
                } else if this.tag_name.is_some() {
                    if let Some(editor) = this.tag_name.clone() {
                        let name = editor.read(cx).plain_text().trim().to_string();
                        if let (false, Some(oid)) = (name.is_empty(), this.tag_target.clone()) {
                            cx.emit(GitPanelEvent::CreateTag { name, oid });
                        }
                    }
                    this.tag_name = None;
                    this.tag_target = None;
                    cx.notify();
                } else if this.branch_name.is_some() {
                    if let Some(editor) = this.branch_name.clone() {
                        let name = editor.read(cx).plain_text().trim().to_string();
                        if !name.is_empty() {
                            cx.emit(GitPanelEvent::CreateBranch(name));
                        }
                    }
                    this.branch_name = None;
                    cx.notify();
                } else {
                    this.remember_message(cx);
                    cx.emit(GitPanelEvent::Commit);
                }
            }),
        )
        .child(view_tabs(panel, &snapshot, cx))
        .when_some(panel.remote_progress.clone(), |root, text| {
            root.child(
                div()
                    .flex_none()
                    .h(px(20.))
                    .px(px(12.))
                    .flex()
                    .items_center()
                    .bg(theme.bg2)
                    .border_b_1()
                    .border_color(theme.border)
                    .text_size(TEXT_XS)
                    .text_color(theme.fg2)
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .child(SharedString::from(text)),
            )
        })
        .when_some(snapshot.operation, |root, operation| {
            root.child(operation_banner(operation, &theme, panel.busy, cx))
        })
        .when(panel.branch_name.is_some(), |root| {
            root.child(branch_input_bar(panel, cx))
        })
        .when(panel.tag_name.is_some(), |root| {
            root.child(tag_input_bar(panel, cx))
        })
        .when(panel.remote_input.is_some(), |root| {
            root.child(remote_input_bar(panel, cx))
        })
        .child(view_body(panel, &snapshot, focused, cx))
        // Menus float above the body, anchored under the tab strip.
        .when_some(panel.branch_menu.clone(), |root, menu| {
            root.child(branch_menu_popover(menu, &theme, panel.accent, cx))
        })
        .when(panel.rebase_plan.is_some(), |root| {
            root.child(rebase_overlay(panel, cx))
        })
        .when_some(change_context_menu(panel, cx), |root, menu| {
            root.child(menu)
        })
        .into_any_element()
}

/// Top view switcher (Changes / History / Branches / Worktrees / Stash).
fn view_tabs(
    panel: &mut GitPanel,
    snapshot: &RepoSnapshot,
    cx: &mut Context<GitPanel>,
) -> AnyElement {
    let theme = panel.theme.clone();
    let accent = panel.accent;
    let counts = [
        (GitSection::Changes, snapshot.changes.len()),
        (GitSection::History, snapshot.history.len()),
        (GitSection::Branches, snapshot.branches.len()),
        (GitSection::Worktrees, snapshot.worktrees.len()),
        (GitSection::Stashes, snapshot.stashes.len()),
        (GitSection::Remotes, snapshot.remotes.len()),
    ];
    let mut tabs = div()
        .flex_none()
        .h(px(36.))
        .px(px(8.))
        .flex()
        .items_stretch()
        .gap(px(2.))
        .bg(theme.bg0)
        .border_b_1()
        .border_color(theme.border);
    for (section, count) in counts {
        let active = panel.section == section;
        let (icon, label) = section_parts(section);
        tabs = tabs.child(
            div()
                .id(("git-view-tab", section as usize))
                .flex()
                .items_center()
                .gap(px(6.))
                .px(px(10.))
                .cursor_pointer()
                .text_size(TEXT_MD)
                .when(active, |tab| {
                    tab.bg(theme.bg2)
                        .text_color(theme.fg0)
                        .border_b_2()
                        .border_color(accent)
                })
                .when(!active, |tab| {
                    tab.text_color(theme.fg1)
                        .hover(|style| style.bg(theme.bg2).text_color(theme.fg0))
                })
                .child(
                    svg()
                        .path(icon)
                        .size(px(12.))
                        .flex_none()
                        .text_color(if active { accent } else { theme.fg2 }),
                )
                .child(SharedString::from(label))
                .when(count > 0, |tab| {
                    tab.child(
                        div()
                            .min_w(px(16.))
                            .px(px(4.))
                            .rounded(px(8.))
                            .bg(theme.bg3)
                            .text_size(TEXT_XS)
                            .text_color(theme.fg1)
                            .text_center()
                            .child(SharedString::from(count.to_string())),
                    )
                })
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, _window, cx| this.set_section(section, cx)),
                ),
        );
    }
    tabs.child(div().flex_1())
        .child({
            let mut wrap = div().relative().child(
                div()
                    .id("git-remote-more")
                    .flex()
                    .items_center()
                    .justify_center()
                    .w(px(22.))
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
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, _window, cx| {
                            this.remote_menu = !this.remote_menu;
                            cx.notify();
                        }),
                    ),
            );
            if panel.remote_menu {
                wrap = wrap.child(remote_menu_popover(&theme, cx));
            }
            wrap
        })
        .into_any_element()
}

/// Body of the selected view. Each view owns its columns.
fn view_body(
    panel: &mut GitPanel,
    snapshot: &RepoSnapshot,
    focused: bool,
    cx: &mut Context<GitPanel>,
) -> AnyElement {
    match panel.section {
        GitSection::Changes if panel.detail_below => div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .child(list_column(panel, snapshot, true, focused, cx)),
            )
            .child(resize_handle_h(cx))
            .child(
                div()
                    .flex_none()
                    .h(px(panel.detail_height))
                    .flex()
                    .child(detail_column(panel, snapshot, cx)),
            )
            .child(commit_box(panel, cx))
            .into_any_element(),
        GitSection::Changes => div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .child(list_column(panel, snapshot, false, focused, cx))
                    .child(resize_handle_v(cx))
                    .child(detail_column(panel, snapshot, cx)),
            )
            .child(commit_box(panel, cx))
            .into_any_element(),
        GitSection::History if panel.detail_below => div()
            .flex_1()
            .min_h_0()
            .flex()
            .child(history_refs(panel, snapshot, cx))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .child(list_column(panel, snapshot, true, focused, cx))
                    .child(resize_handle_h(cx))
                    .child(
                        div()
                            .flex_none()
                            .h(px(panel.detail_height))
                            .flex()
                            .child(detail_column(panel, snapshot, cx)),
                    ),
            )
            .into_any_element(),
        GitSection::History => div()
            .flex_1()
            .min_h_0()
            .flex()
            .child(history_refs(panel, snapshot, cx))
            .child(list_column(panel, snapshot, false, focused, cx))
            .child(resize_handle_v(cx))
            .child(detail_column(panel, snapshot, cx))
            .into_any_element(),
        _ => div()
            .flex_1()
            .min_h_0()
            .flex()
            .child(list_column(panel, snapshot, false, focused, cx))
            .child(detail_column(panel, snapshot, cx))
            .into_any_element(),
    }
}

fn branch_menu_popover(
    menu: BranchMenu,
    theme: &Theme,
    accent: Hsla,
    cx: &mut Context<GitPanel>,
) -> AnyElement {
    let mut box_ = div()
        .id("git-branch-popover")
        .absolute()
        .top(px(28.))
        .left(px(0.))
        .w(px(300.))
        .max_h(px(320.))
        .overflow_y_scroll()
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
    box_ = box_.child(
        div()
            .px(px(8.))
            .py(px(3.))
            .text_size(TEXT_SM)
            .text_color(theme.fg2)
            .child(SharedString::from(i18n::t!("git.branches"))),
    );
    if menu.branches.is_empty() {
        box_ = box_.child(
            div()
                .px(px(8.))
                .py(px(4.))
                .text_size(TEXT_MD)
                .text_color(theme.fg2)
                .child(SharedString::from(i18n::t!("git.idle"))),
        );
    }
    for (index, branch) in menu.branches.iter().enumerate() {
        let is_current = menu.current.as_deref() == Some(branch.as_str());
        let name = branch.clone();
        box_ = box_.child(
            div()
                .id(("git-branch-row", index))
                .flex()
                .items_center()
                .gap(px(6.))
                .px(px(8.))
                .py(px(4.))
                .rounded(px(4.))
                .text_size(TEXT_MD)
                .cursor_pointer()
                .hover(|style| style.bg(theme.bg3))
                .child(
                    div()
                        .w(px(8.))
                        .flex_none()
                        .text_color(accent)
                        .child(if is_current { "●" } else { "" }),
                )
                .child(
                    div()
                        .flex_1()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_color(if is_current { theme.fg0 } else { theme.fg1 })
                        .child(SharedString::from(branch.clone())),
                )
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, _window, cx| {
                        this.branch_menu = None;
                        if !is_current {
                            cx.emit(GitPanelEvent::SwitchBranch(name.clone()));
                        }
                        cx.notify();
                    }),
                ),
        );
    }
    if !menu.worktrees.is_empty() {
        box_ = box_.child(
            div()
                .px(px(8.))
                .py(px(3.))
                .pt(px(6.))
                .text_size(TEXT_SM)
                .text_color(theme.fg2)
                .child(SharedString::from(i18n::t!("git.worktrees"))),
        );
        for (index, worktree) in menu.worktrees.iter().enumerate() {
            let path = worktree.path.clone();
            let branch = worktree.branch.clone();
            let label = worktree
                .branch
                .clone()
                .unwrap_or_else(|| worktree.path.display().to_string());
            box_ = box_.child(
                div()
                    .id(("git-worktree-row", index))
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .px(px(8.))
                    .py(px(4.))
                    .rounded(px(4.))
                    .text_size(TEXT_MD)
                    .text_color(theme.fg1)
                    .cursor_pointer()
                    .hover(|style| style.bg(theme.bg3))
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
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .child(SharedString::from(label)),
                    )
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, _window, cx| {
                            this.branch_menu = None;
                            cx.emit(GitPanelEvent::OpenWorktree {
                                path: path.clone(),
                                branch: branch.clone(),
                            });
                            cx.notify();
                        }),
                    ),
            );
        }
    }
    box_.into_any_element()
}

fn remote_menu_popover(theme: &Theme, cx: &mut Context<GitPanel>) -> AnyElement {
    let entries: Vec<(String, GitPanelEvent)> = vec![
        ("Fetch".to_string(), GitPanelEvent::Fetch),
        (i18n::t!("git.pull_tip"), GitPanelEvent::Pull),
        (
            "Pull (ff-only)".to_string(),
            GitPanelEvent::PullStrategy("ff".to_string()),
        ),
        (
            "Pull (merge)".to_string(),
            GitPanelEvent::PullStrategy("merge".to_string()),
        ),
        (
            "Pull (rebase)".to_string(),
            GitPanelEvent::PullStrategy("rebase".to_string()),
        ),
        (i18n::t!("git.push_tip"), GitPanelEvent::Push),
        ("Force push (lease)".to_string(), GitPanelEvent::PushForce),
    ];
    let mut menu = div()
        .id("git-remote-popover")
        .absolute()
        .top(px(22.))
        .right(px(0.))
        .w(px(180.))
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
    for (index, (label, event)) in entries.into_iter().enumerate() {
        menu = menu.child(
            div()
                .id(("git-remote-item", index))
                .px(px(8.))
                .py(px(4.))
                .rounded(px(4.))
                .text_size(TEXT_MD)
                .text_color(theme.fg1)
                .cursor_pointer()
                .hover(|style| style.bg(theme.bg3).text_color(theme.fg0))
                .child(SharedString::from(label))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, _window, cx| {
                        this.remote_menu = false;
                        cx.emit(event.clone());
                        cx.notify();
                    }),
                ),
        );
    }
    menu.into_any_element()
}

/// Banner for a merge / rebase / cherry-pick / revert waiting on conflicts.
fn operation_banner(
    operation: git_core::stamp::Operation,
    theme: &Theme,
    busy: bool,
    cx: &mut Context<GitPanel>,
) -> AnyElement {
    let command = operation.command().to_string();
    let abort_command = command.clone();
    div()
        .flex_none()
        .px(px(10.))
        .py(px(5.))
        .flex()
        .items_center()
        .gap(px(8.))
        .bg(theme.bg2)
        .border_b_1()
        .border_color(theme.border)
        .child(
            div()
                .flex_1()
                .text_size(TEXT_MD)
                .text_color(theme.warn)
                .child(SharedString::from(i18n::t!(
                    "git.operation_in_progress",
                    "operation" => operation.label()
                ))),
        )
        .child(detail_button(
            "git-operation-continue",
            i18n::t!("git.continue_op"),
            theme,
            busy,
            move |cx| cx.emit(GitPanelEvent::ContinueOperation(command.clone())),
            cx,
        ))
        .child(detail_button(
            "git-operation-abort",
            i18n::t!("git.abort_op"),
            theme,
            busy,
            move |cx| cx.emit(GitPanelEvent::AbortOperation(abort_command.clone())),
            cx,
        ))
        .into_any_element()
}

// ── sidebar ──
fn section_parts(section: GitSection) -> (&'static str, String) {
    match section {
        GitSection::Changes => ("icons/git-compare.svg", i18n::t!("git.changes")),
        GitSection::History => ("icons/rows-2.svg", i18n::t!("git.history")),
        GitSection::Branches => ("icons/git-branch.svg", i18n::t!("git.branches")),
        GitSection::Worktrees => ("icons/columns-2.svg", i18n::t!("git.worktrees")),
        GitSection::Stashes => ("icons/inbox.svg", i18n::t!("git.stashes")),
        GitSection::Remotes => ("icons/server.svg", "Remotes".to_string()),
    }
}

// ── middle list ──

fn list_column(
    panel: &mut GitPanel,
    snapshot: &RepoSnapshot,
    wide: bool,
    focused: bool,
    cx: &mut Context<GitPanel>,
) -> AnyElement {
    let theme = panel.theme.clone();
    let section = panel.section;
    let (title, action): (String, Option<AnyElement>) = match section {
        GitSection::Changes => {
            let shelf_name = {
                let text = panel.message.read(cx).plain_text().trim().to_string();
                (!text.is_empty()).then_some(text)
            };
            (
                i18n::t!("git.changes"),
                Some(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(2.))
                        .child(icon_button(
                            "git-shelve",
                            "icons/inbox.svg",
                            "Shelve changes",
                            !panel.busy,
                            &theme,
                            move |cx| cx.emit(GitPanelEvent::SaveShelf(shelf_name.clone())),
                            cx,
                        ))
                        .child(icon_button(
                            "git-stage-all",
                            "icons/check.svg",
                            i18n::t!("git.stage_all_tip"),
                            !panel.busy,
                            &theme,
                            |cx| cx.emit(GitPanelEvent::StageAll),
                            cx,
                        ))
                        .into_any_element(),
                ),
            )
        }
        GitSection::History => (
            i18n::t!("git.history"),
            snapshot.history_scope.as_ref().map(|scope| {
                let scope = scope.clone();
                div()
                    .flex()
                    .items_center()
                    .gap(px(4.))
                    .px(px(6.))
                    .h(px(18.))
                    .rounded(px(9.))
                    .bg(theme.bg3)
                    .text_size(TEXT_XS)
                    .text_color(theme.fg1)
                    .child(SharedString::from(scope))
                    .child(
                        div()
                            .id("git-scope-clear")
                            .cursor_pointer()
                            .hover(|style| style.text_color(theme.fg0))
                            .child("×")
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, _, _window, cx| this.scope_history(None, cx)),
                            ),
                    )
                    .into_any_element()
            }),
        ),
        GitSection::Branches => (
            i18n::t!("git.branches"),
            Some(
                icon_button(
                    "git-new-branch",
                    "icons/plus.svg",
                    i18n::t!("git.new_branch_tip"),
                    !panel.busy,
                    &theme,
                    |cx| cx.emit(GitPanelEvent::NewBranch),
                    cx,
                )
                .into_any_element(),
            ),
        ),
        GitSection::Worktrees => (i18n::t!("git.worktrees"), None),
        GitSection::Stashes => (
            i18n::t!("git.stashes"),
            Some(
                icon_button(
                    "git-stash-push",
                    "icons/plus.svg",
                    i18n::t!("git.stash_changes"),
                    !panel.busy,
                    &theme,
                    |cx| cx.emit(GitPanelEvent::StashPush(None)),
                    cx,
                )
                .into_any_element(),
            ),
        ),
        GitSection::Remotes => (
            "Remotes".to_string(),
            Some(
                div()
                    .id("git-remote-add")
                    .flex()
                    .items_center()
                    .justify_center()
                    .size(px(18.))
                    .rounded(px(3.))
                    .cursor_pointer()
                    .text_color(theme.fg2)
                    .hover(|style| style.bg(theme.bg3).text_color(theme.fg0))
                    .child("+")
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, window, cx| {
                            this.start_remote_input(crate::RemoteInputKind::AddName, window, cx)
                        }),
                    )
                    .into_any_element(),
            ),
        ),
    };

    let mut column = div()
        .h_full()
        .flex()
        .flex_col()
        .when(wide, |column| column.flex_1().min_w_0())
        .when(!wide, |column| column.w(px(panel.list_width)).flex_none())
        .border_r_1()
        .border_color(theme.border)
        .child(
            div()
                .flex_none()
                .h(px(36.))
                .px(px(12.))
                .flex()
                .items_center()
                .gap(px(6.))
                .border_b_1()
                .border_color(theme.border)
                .child(
                    div()
                        .flex_1()
                        .text_size(TEXT_MD)
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(theme.fg1)
                        .child(SharedString::from(title)),
                )
                .children(action),
        );

    if section == GitSection::History {
        column = column.child(
            div()
                .flex_none()
                .mx(px(8.))
                .my(px(6.))
                .px(px(8.))
                .h(px(26.))
                .rounded(px(5.))
                .border_1()
                .border_color(theme.border)
                .bg(theme.bg2)
                .flex()
                .items_center()
                .gap(px(5.))
                .text_size(TEXT_MD)
                .text_color(if panel.history_filter.is_empty() {
                    theme.fg2
                } else {
                    theme.fg0
                })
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
                        .min_w_0()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .child(SharedString::from(if panel.history_filter.is_empty() {
                            i18n::t!("git.filter_commits")
                        } else {
                            panel.history_filter.clone()
                        })),
                )
                .when(!panel.history_filter.is_empty(), |row| {
                    row.child(
                        div()
                            .id("git-filter-clear")
                            .flex_none()
                            .cursor_pointer()
                            .text_color(theme.fg2)
                            .hover(|style| style.text_color(theme.fg0))
                            .child("×")
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, _, _window, cx| {
                                    this.history_filter.clear();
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
                ),
        );
    }

    let rows = match section {
        GitSection::Changes => changes_list(panel, snapshot, focused, cx),
        GitSection::History => history_list(panel, snapshot, cx),
        GitSection::Branches => branches_list(panel, snapshot, cx),
        GitSection::Worktrees => worktrees_list(panel, snapshot, cx),
        GitSection::Stashes => stashes_list(panel, snapshot, cx),
        GitSection::Remotes => remotes_list(panel, snapshot, cx),
    };
    column = column.child(rows);

    column.into_any_element()
}

fn scroll_body() -> gpui::Stateful<gpui::Div> {
    div()
        .id("git-list-scroll")
        .flex_1()
        .min_h_0()
        .flex()
        .flex_col()
        .overflow_y_scroll()
}

// ── detail column ──

fn detail_column(
    panel: &mut GitPanel,
    snapshot: &RepoSnapshot,
    cx: &mut Context<GitPanel>,
) -> AnyElement {
    let body = match panel.section {
        GitSection::Changes => changes_detail(panel, snapshot, cx),
        GitSection::History => commit_detail(panel, snapshot, cx),
        GitSection::Branches => branch_detail(panel, snapshot, cx),
        GitSection::Worktrees => worktree_detail(panel, snapshot, cx),
        GitSection::Stashes => stash_detail(panel, snapshot, cx),
        GitSection::Remotes => remotes_detail(panel, snapshot, cx),
    };
    div()
        .flex_1()
        .min_w_0()
        .h_full()
        .flex()
        .flex_col()
        .child(body)
        .into_any_element()
}

// ── small pieces ──

// ── interactive rebase planner ──

// ── change row context menu ──

// ── small pieces ──

fn empty_detail(theme: &Theme, text: impl Into<String>) -> AnyElement {
    div()
        .flex_1()
        .min_h_0()
        .flex()
        .items_center()
        .justify_center()
        .text_size(TEXT_MD)
        .text_color(theme.fg2)
        .child(SharedString::from(text.into()))
        .into_any_element()
}

fn empty_note(theme: &Theme, text: impl Into<String>) -> AnyElement {
    div()
        .px(px(12.))
        .py(px(8.))
        .text_size(TEXT_MD)
        .text_color(theme.fg2)
        .child(SharedString::from(text.into()))
        .into_any_element()
}

fn status_color(theme: &Theme, kind: StatusKind) -> Hsla {
    match kind {
        StatusKind::Untracked | StatusKind::Added => theme.ok,
        StatusKind::Modified => theme.warn,
        StatusKind::Deleted | StatusKind::Conflicted => theme.err,
    }
}

/// Project palette equivalent for graph lanes (deterministic per lane).
fn lane_color(lane: usize) -> Hsla {
    const COLORS: [u32; 8] = [
        0x61afef, 0xe5c07b, 0x98c379, 0xc678dd, 0x56b6c2, 0xe06c75, 0xd19a66, 0x7bc96f,
    ];
    let value = COLORS[lane % COLORS.len()];
    gpui::hsla(
        ((value >> 16) & 0xff) as f32 / 255.0,
        ((value >> 8) & 0xff) as f32 / 255.0,
        (value & 0xff) as f32 / 255.0,
        1.0,
    )
}

fn relative_time(unix_secs: i64) -> String {
    if unix_secs <= 0 {
        return String::new();
    }
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_secs() as i64)
        .unwrap_or(unix_secs);
    let delta = (now - unix_secs).max(0);
    match delta {
        0..=59 => "now".to_string(),
        60..=3599 => format!("{}m", delta / 60),
        3600..=86_399 => format!("{}h", delta / 3600),
        86_400..=2_591_999 => format!("{}d", delta / 86_400),
        _ => format!("{}mo", delta / 2_592_000),
    }
}

fn detail_button(
    id: &'static str,
    label: impl Into<gpui::SharedString>,
    theme: &Theme,
    disabled: bool,
    action: impl Fn(&mut Context<GitPanel>) + 'static,
    cx: &mut Context<GitPanel>,
) -> AnyElement {
    div()
        .id(id)
        .px(px(8.))
        .h(px(22.))
        .flex()
        .items_center()
        .rounded(px(4.))
        .border_1()
        .border_color(theme.border)
        .text_size(TEXT_MD)
        .text_color(if disabled { theme.fg2 } else { theme.fg1 })
        .when(!disabled, |button| {
            button
                .cursor_pointer()
                .hover(|style| style.bg(theme.bg3).text_color(theme.fg0))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |_this, _, _window, cx| action(cx)),
                )
        })
        .child(label.into())
        .into_any_element()
}

#[allow(clippy::too_many_arguments)]
fn icon_button(
    id: &'static str,
    icon: &'static str,
    tip: impl Into<gpui::SharedString>,
    enabled: bool,
    theme: &Theme,
    action: impl Fn(&mut Context<GitPanel>) + 'static,
    cx: &mut Context<GitPanel>,
) -> AnyElement {
    div()
        .id(id)
        .flex()
        .items_center()
        .justify_center()
        .size(px(20.))
        .rounded(px(4.))
        .text_color(if enabled { theme.fg2 } else { theme.border })
        .when(enabled, |button| {
            button
                .cursor_pointer()
                .hover(|style| style.bg(theme.bg3).text_color(theme.fg0))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |_this, _: &MouseDownEvent, _window, cx| action(cx)),
                )
        })
        .child(
            svg()
                .path(icon)
                .size(px(12.))
                .flex_none()
                .text_color(if enabled { theme.fg2 } else { theme.border }),
        )
        .tooltip(Tooltip::text(tip.into(), theme.clone()))
        .into_any_element()
}

/// 5px drag bar between the list and the detail dock (horizontal resize).
fn resize_handle_v(cx: &mut Context<GitPanel>) -> AnyElement {
    div()
        .w(px(5.))
        .h_full()
        .flex_none()
        .cursor_col_resize()
        .hover(|style| style.bg(theme_border_hint()))
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(|this, event: &MouseDownEvent, _window, cx| {
                this.resizing_list = Some((event.position.x.as_f32(), this.list_width));
                cx.notify();
            }),
        )
        .into_any_element()
}

/// 5px drag bar above the detail dock when it is below (vertical resize).
fn resize_handle_h(cx: &mut Context<GitPanel>) -> AnyElement {
    div()
        .h(px(5.))
        .w_full()
        .flex_none()
        .cursor_row_resize()
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(|this, event: &MouseDownEvent, _window, cx| {
                this.resizing_detail = Some((event.position.y.as_f32(), this.detail_height));
                cx.notify();
            }),
        )
        .into_any_element()
}

/// Hover tint for resize handles (no theme is threaded into the helper).
fn theme_border_hint() -> Hsla {
    gpui::hsla(0., 0., 1., 0.08)
}
