//! Confirmation dialog for worktree deletion (2026-07-27, user request).
//!
//! **Core design**: "Are you sure you want to delete?" conveys no information and is of little value. What should be shown is
//! **what will be lost** (uncommitted changes, commits that will exist nowhere else), which can be learned by asking git.
//! So the confirmation counts and displays the actual loss, and the two-step click (click again to delete) was removed.
//!
//! "Don't ask again" applies **only to recoverable deletions**. Uncommitted changes remain neither in git nor
//! in the reflog, so we do not allow silencing that with a single checkbox
//! (see the docs for the `confirm_worktree_delete` setting and DECISIONS).

use crate::workspace::*;

/// State of the confirmation dialog. While `stakes` is `None`, show "Checking…" (git is called in the background).
pub(crate) struct WorktreeDeleteConfirm {
    /// Index of the target rail.
    pub(crate) index: usize,
    /// Whether to delete the branch too (which menu entry it came from).
    pub(crate) also_branch: bool,
    pub(crate) name: SharedString,
    pub(crate) path: SharedString,
    pub(crate) branch: Option<SharedString>,
    /// What will be lost, as reported by git. `None` = still gathering.
    pub(crate) stakes: Option<WorktreeStakes>,
    /// Checked state of "Don't ask again" (committed by writing to settings when the Delete button is pressed).
    pub(crate) skip_next: bool,
}

/// What would be lost by deleting. 0/0 means it **can be recreated from the same branch**, i.e. recoverable.
#[derive(Clone, Copy, Default)]
pub(crate) struct WorktreeStakes {
    /// Number of files with uncommitted changes (**not retained in git** — the most serious loss).
    pub(crate) dirty_files: usize,
    /// Number of commits not integrated into the target (`None` = no comparison base, could not count).
    pub(crate) unmerged_commits: Option<usize>,
}

impl WorktreeStakes {
    /// Nothing will be lost (clean and zero unintegrated commits). Only then does "Don't ask again" apply.
    pub(crate) fn is_recoverable(self) -> bool {
        self.dirty_files == 0 && self.unmerged_commits == Some(0)
    }
}

impl Workspace {
    /// Entry point for the delete menu. **First count what will be lost**, then decide whether to show the dialog or act immediately.
    /// Even with `confirm_worktree_delete = false`, always confirm if something would be lost.
    pub(crate) fn request_worktree_delete(
        &mut self,
        index: usize,
        also_branch: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.overlays.rail_menu = None;
        self.chrome.fleet_cell_menu = None;
        let Some(slot) = self.project_sessions.projects.get(index) else {
            return;
        };
        // The last rail refuses deletion entirely (as before). Reject here before showing the dialog.
        if self.project_sessions.projects.len() <= 1 {
            let accent = self.accent();
            self.push_toast(
                SharedString::from(i18n::t!("rail.cannot_remove_last")),
                accent,
                cx,
            );
            return;
        }
        let host = slot.worktree.host().clone();
        let root = slot.worktree.root().to_path_buf();
        let branch = slot
            .branch
            .clone()
            .or_else(|| slot.worktree_branch.clone())
            .filter(|branch| !branch.is_empty());
        self.overlays.worktree_delete = Some(WorktreeDeleteConfirm {
            index,
            also_branch,
            name: slot.task_space.title.clone(),
            path: SharedString::from(root.display().to_string()),
            branch: branch.clone().map(SharedString::from),
            stakes: None,
            skip_next: false,
        });
        cx.notify();

        // Comparison base = the branch of an IntegrationSpace in the same repository (fall back to main / master).
        let base_candidates: Vec<String> = self
            .project_sessions
            .projects
            .iter()
            .find(|other| {
                other.task_space.repository_id == slot.task_space.repository_id
                    && other.task_space.is_integration()
            })
            .and_then(|integration| integration.branch.clone())
            .into_iter()
            .chain(["main".to_string(), "master".to_string()])
            .collect();
        let Some(handle) = window.window_handle().downcast::<Workspace>() else {
            return;
        };
        cx.spawn(async move |_workspace, cx| {
            let stakes = cx
                .background_executor()
                .spawn(async move {
                    let dirty_files = project::git_status_on(host.as_ref(), &root).len();
                    // Count using the base resolved earlier (it may carry a branch name that has since disappeared).
                    let unmerged_commits = base_candidates.iter().find_map(|base| {
                        project::git_unmerged_count_on(host.as_ref(), &root, base)
                    });
                    WorktreeStakes {
                        dirty_files,
                        unmerged_commits,
                    }
                })
                .await;
            handle
                .update(cx, |workspace, window, cx| {
                    let Some(confirm) = workspace.overlays.worktree_delete.as_mut() else {
                        return; // closed while gathering
                    };
                    if confirm.index != index {
                        return; // switched to a different target
                    }
                    confirm.stakes = Some(stakes);
                    // If the deletion is recoverable and confirmation is disabled, do it silently.
                    if stakes.is_recoverable() && !settings::get(cx).confirm_worktree_delete {
                        let also_branch = confirm.also_branch;
                        workspace.overlays.worktree_delete = None;
                        workspace.delete_slot_worktree_impl(index, also_branch, window, cx);
                    }
                    cx.notify();
                })
                .ok();
        })
        .detach();
    }

    pub(crate) fn dismiss_worktree_delete(&mut self, cx: &mut Context<Self>) {
        if self.overlays.worktree_delete.take().is_some() {
            cx.notify();
        }
    }

    /// The dialog's "Delete" action. If checked, write to settings before deleting.
    fn confirm_worktree_delete(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(confirm) = self.overlays.worktree_delete.take() else {
            return;
        };
        if confirm.skip_next {
            let result = settings::set_user_value(
                cx,
                "confirm_worktree_delete",
                serde_json::Value::Bool(false),
            );
            self.report_settings_save(result, cx);
        }
        self.delete_slot_worktree_impl(confirm.index, confirm.also_branch, window, cx);
    }

    fn toggle_worktree_delete_skip(&mut self, cx: &mut Context<Self>) {
        if let Some(confirm) = self.overlays.worktree_delete.as_mut() {
            confirm.skip_next = !confirm.skip_next;
            cx.notify();
        }
    }

    /// Centered modal. The star is **counting and showing what will be lost**; the buttons are secondary.
    pub(crate) fn render_worktree_delete_dialog(
        &self,
        cx: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
        let confirm = self.overlays.worktree_delete.as_ref()?;
        let theme = self.theme.clone();
        let stakes = confirm.stakes;
        let recoverable = stakes.is_some_and(WorktreeStakes::is_recoverable);

        // The "what will be lost" rows. Hide zero counts (listing zeros is just noise).
        let mut losses = div().flex().flex_col().gap(px(4.));
        match stakes {
            None => {
                losses = losses.child(
                    div()
                        .text_size(px(11.5))
                        .text_color(theme.fg2)
                        .child(SharedString::from(i18n::t!("worktree_delete.counting"))),
                );
            }
            Some(stakes) => {
                let loss_row =
                    |icon: &'static str, text: SharedString, danger: bool, theme: &Theme| {
                        div()
                            .flex()
                            .items_start()
                            .gap(px(7.))
                            .text_size(px(11.5))
                            .text_color(if danger { theme.err } else { theme.fg1 })
                            .child(div().flex_none().w(px(12.)).child(icon))
                            .child(div().flex_1().min_w_0().child(text))
                    };
                if stakes.dirty_files > 0 {
                    losses = losses.child(loss_row(
                        "⚠",
                        SharedString::from(i18n::t!(
                            "worktree_delete.dirty",
                            "n" => stakes.dirty_files
                        )),
                        true,
                        &theme,
                    ));
                }
                match stakes.unmerged_commits {
                    Some(count) if count > 0 => {
                        losses = losses.child(loss_row(
                            "⚠",
                            SharedString::from(i18n::t!(
                                "worktree_delete.unmerged",
                                "n" => count
                            )),
                            true,
                            &theme,
                        ));
                    }
                    None => {
                        losses = losses.child(loss_row(
                            "?",
                            SharedString::from(i18n::t!("worktree_delete.unknown_base")),
                            false,
                            &theme,
                        ));
                    }
                    _ => {}
                }
                if confirm.also_branch {
                    losses = losses.child(loss_row(
                        "⚠",
                        SharedString::from(i18n::t!(
                            "worktree_delete.branch_too",
                            "branch" => confirm.branch.clone().unwrap_or_default()
                        )),
                        true,
                        &theme,
                    ));
                }
                if recoverable && !confirm.also_branch {
                    losses = losses.child(loss_row(
                        "✓",
                        SharedString::from(i18n::t!("worktree_delete.safe")),
                        false,
                        &theme,
                    ));
                }
            }
        }

        let button = |id: &'static str, label: SharedString, danger: bool, theme: &Theme| {
            let (border, text) = if danger {
                (theme.err.alpha(0.7), theme.err)
            } else {
                (theme.border, theme.fg1)
            };
            div()
                .id(id)
                .px(px(14.))
                .py(px(5.))
                .rounded(px(6.))
                .border_1()
                .border_color(border)
                .text_size(px(12.))
                .text_color(text)
                .cursor_pointer()
                .hover(move |style| style.bg(theme.bg3))
                .child(label)
        };

        // "Don't ask again" applies only to recoverable deletions — the label says so explicitly.
        let skip_row = div()
            .id("worktree-delete-skip")
            .flex()
            .items_center()
            .gap(px(7.))
            .cursor_pointer()
            .text_size(px(11.))
            .text_color(theme.fg2)
            .hover(|style| style.text_color(theme.fg1))
            .child(
                div()
                    .flex_none()
                    .size(px(13.))
                    .rounded(px(3.))
                    .border_1()
                    .border_color(if confirm.skip_next {
                        self.accent()
                    } else {
                        theme.border
                    })
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(px(9.))
                    .text_color(self.accent())
                    .when(confirm.skip_next, |element| element.child("✓")),
            )
            .child(SharedString::from(i18n::t!("worktree_delete.skip_next")))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _window, cx| this.toggle_worktree_delete_skip(cx)),
            );

        let card = div()
            .w(px(420.))
            .flex()
            .flex_col()
            .gap(px(12.))
            .p(px(16.))
            .rounded(px(10.))
            .bg(theme.bg2)
            .border_1()
            .border_color(theme.border)
            .shadow(vec![gpui::BoxShadow::new(
                px(0.),
                px(12.),
                gpui::hsla(0., 0., 0., 0.5),
            )
            .blur_radius(px(28.))])
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .text_size(px(13.5))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.fg0)
                    .child(SharedString::from(if confirm.also_branch {
                        i18n::t!("worktree_delete.title_branch")
                    } else {
                        i18n::t!("worktree_delete.title")
                    })),
            )
            // The target (name ⎇ branch / path). A row to avoid mistaking **which one is being deleted**.
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .child(
                        div()
                            .flex()
                            .items_baseline()
                            .gap(px(7.))
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .text_color(theme.fg0)
                                    .child(confirm.name.clone()),
                            )
                            .when_some(confirm.branch.clone(), |element, branch| {
                                element.child(
                                    div()
                                        .text_size(px(10.5))
                                        .text_color(theme.fg2)
                                        .child(SharedString::from(format!("⎇ {branch}"))),
                                )
                            }),
                    )
                    .child(
                        div()
                            .text_size(px(10.))
                            .text_color(theme.fg2)
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .child(confirm.path.clone()),
                    ),
            )
            .child(div().h(px(1.)).bg(theme.border))
            .child(losses)
            .child(skip_row)
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_end()
                    .gap(px(8.))
                    .child(
                        button(
                            "worktree-delete-cancel",
                            SharedString::from(i18n::t!("worktree_delete.cancel")),
                            false,
                            &theme,
                        )
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _, _window, cx| this.dismiss_worktree_delete(cx)),
                        ),
                    )
                    .child(
                        button(
                            "worktree-delete-go",
                            SharedString::from(i18n::t!("worktree_delete.confirm")),
                            true,
                            &theme,
                        )
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _, window, cx| {
                                this.confirm_worktree_delete(window, cx)
                            }),
                        ),
                    ),
            );

        Some(
            div()
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .bg(gpui::hsla(0., 0., 0., 0.45))
                // Cancel on background click (a destructive action must never execute when clicking away).
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, _window, cx| this.dismiss_worktree_delete(cx)),
                )
                .child(card)
                .into_any_element(),
        )
    }
}
