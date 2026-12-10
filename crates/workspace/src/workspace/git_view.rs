use crate::workspace::*;

/// Height of one line in the Source Control panel's input field (same as EditorView's line height of 23).
const GIT_INPUT_LINE_HEIGHT: f32 = 23.;

impl Workspace {
    pub(crate) fn render_git_panel(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let theme = self.theme.clone();
        let (bg0, bg1, bg2, border, fg0, fg1, fg2) = (
            theme.bg0,
            theme.bg1,
            theme.bg2,
            theme.border,
            theme.fg0,
            theme.fg1,
            theme.fg2,
        );
        if !self.git_panel.read(cx).open {
            return div()
                .w(px(self.chrome.explorer_width))
                .h_full()
                .flex_none()
                .bg(bg1)
                .into_any_element();
        }
        let (focus, message_editor, branch_editor, busy, snapshot, generation_error) = {
            let panel = self.git_panel.read(cx);
            (
                panel.focus.clone(),
                panel.message.clone(),
                panel.branch_name.clone(),
                panel.busy,
                panel.snapshot(),
                panel.generation_error.clone(),
            )
        };
        let accent = self
            .active_slot()
            .map(|slot| slot.color)
            .unwrap_or_else(|| project_color(0));
        if self.active_slot().is_none() {
            return div()
                .w(px(self.chrome.explorer_width))
                .h_full()
                .flex_none()
                .bg(bg1)
                .border_r_1()
                .border_color(border)
                .track_focus(&focus)
                .on_key_down(cx.listener(Self::on_git_key_down))
                .child(
                    div()
                        .p(px(12.))
                        .text_size(px(11.5))
                        .text_color(fg2)
                        .child(SharedString::from(i18n::t!("git.no_project"))),
                )
                .into_any_element();
        }
        let branch = self.active_slot().and_then(|slot| slot.branch.clone());
        let changes = &snapshot.changes;
        let naming = branch_editor.is_some();

        // ── header (title + branch + ahead/behind chips + PR + new branch + close) ──
        let header = div()
            .flex()
            .items_center()
            .gap(px(6.))
            .h(px(34.))
            .px(px(10.))
            .flex_none()
            .bg(bg0)
            .border_b_1()
            .border_color(border)
            .child(
                div()
                    .text_size(px(11.5))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(fg1)
                    .child(SharedString::from(i18n::t!("git.title"))),
            )
            .child(div().flex_1())
            .when_some(branch.clone(), |element, branch| {
                let mut pill = element.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(3.))
                        .max_w(px(110.))
                        .child(
                            svg()
                                .path("icons/git-branch.svg")
                                .size(px(12.))
                                .flex_none()
                                .text_color(accent),
                        )
                        .child(
                            div()
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .text_size(px(11.))
                                .text_color(fg2)
                                .child(SharedString::from(branch)),
                        ),
                );
                // Dirty worktree = a subtle dot after the branch name (identification only, no action).
                if snapshot.dirty {
                    pill = pill.child(
                        div()
                            .flex_none()
                            .w(px(4.))
                            .h(px(4.))
                            .rounded(px(2.))
                            .bg(fg2),
                    );
                }
                // Push / pull as counted ghost icons (↑2 / ↓1) — the one place to sync from.
                // Dimmed when there is nothing to do; running state grays them out.
                pill = pill
                    .child(self.git_remote_ghost(
                        "git-push-ghost",
                        "icons/arrow-up-to-line.svg",
                        snapshot.ahead,
                        if snapshot.ahead > 0 {
                            i18n::t!("git.ahead_tip", "count" => snapshot.ahead)
                        } else {
                            i18n::t!("git.push_tip")
                        },
                        true,
                        cx,
                    ))
                    .child(self.git_remote_ghost(
                        "git-pull-ghost",
                        "icons/arrow-down-to-line.svg",
                        snapshot.behind,
                        if snapshot.behind > 0 {
                            i18n::t!("git.behind_tip", "count" => snapshot.behind)
                        } else {
                            i18n::t!("git.pull_tip")
                        },
                        false,
                        cx,
                    ));
                pill
            })
            // GitHub integration (github.com and GitHub Enterprise hosts: create PR / open PR or repository)
            .when(snapshot.github_slug.is_some(), |element| {
                element
                    .child(self.git_header_icon_button(
                        "git-pr-create",
                        "icons/git-pull-request.svg",
                        SharedString::from(i18n::t!("git.pr_create_tip")),
                        cx,
                        |this, _, window, cx| this.github_action(true, window, cx),
                    ))
                    .child(self.git_header_icon_button(
                        "git-pr-open",
                        "icons/external-link.svg",
                        SharedString::from(i18n::t!("git.pr_open_tip")),
                        cx,
                        |this, _, window, cx| this.github_action(false, window, cx),
                    ))
            })
            .child(self.git_header_icon_button(
                "git-new-branch",
                "icons/plus.svg",
                SharedString::from(i18n::t!("git.new_branch_tip")),
                cx,
                |this, _, window, cx| this.start_new_branch(window, cx),
            ))
            .child(self.git_header_icon_button(
                "git-close",
                "icons/x.svg",
                SharedString::from(i18n::t!(
                    "git.close_tip",
                    "key" => keymap_core::keystroke_label("ctrl-shift-g")
                )),
                cx,
                |this, _, window, cx| this.toggle_git_panel(&ToggleGitPanel, window, cx),
            ));

        // ── input row (commit message / branch name). Flat EditorView with proper IME ──
        // The commit message grows from 1 to 6 lines to fit its content (same auto-grow as the composer).
        let placeholder = if naming {
            i18n::t!("git.branch_placeholder", "key" => keymap_core::keystroke_label("enter"))
        } else {
            i18n::t!("git.message_placeholder", "key" => keymap_core::keystroke_label("cmd-enter"))
        };
        let input_editor = branch_editor
            .clone()
            .unwrap_or_else(|| message_editor.clone());
        let (input_empty, input_height) = {
            let editor = input_editor.read(cx);
            let one_line = GIT_INPUT_LINE_HEIGHT;
            let height = if naming {
                one_line
            } else {
                f32::from(editor.content_height()).clamp(one_line, one_line * 6.)
            };
            (editor.buffer().len_bytes() == 0, height)
        };
        // Overlay the placeholder only while empty (clicks pass through to the EditorView below).
        let input_field =
            div()
                .relative()
                .size_full()
                .child(input_editor)
                .when(input_empty, |field| {
                    field.child(
                        div()
                            .absolute()
                            .top(px(3.))
                            .left(px(2.))
                            .text_color(fg2)
                            .child(SharedString::from(placeholder)),
                    )
                });
        let input_row = div()
            .id("git-input")
            .m(px(8.))
            .px(px(8.))
            .py(px(6.))
            .h(px(input_height + 12.))
            .bg(bg2)
            .border_1()
            .border_color(if naming { accent } else { border })
            .rounded(px(6.))
            .text_size(px(12.))
            .flex()
            .items_start()
            .gap(px(4.))
            // `.h_full()`: the editor element requests `height: 100%`, so every wrapper between the
            // row's definite height and the editor must be definite too — without it the chain
            // collapses to 0px and the editor paints no glyphs at all (field grows, text invisible,
            // 2026-12-10; broken since the ✨ move into the field, 42b5ad5).
            .child(div().flex_1().min_w_0().h_full().child(input_field))
            // ✨ Generate a commit message with AI — lives inside the field (ghost icon), not in
            // the action row. Only for commit messages, not branch names. Hidden while busy.
            .when(!naming, |row| {
                row.child(
                    div()
                        .id("git-ai-message")
                        .flex_none()
                        .flex()
                        .items_center()
                        .justify_center()
                        .size(px(20.))
                        .mt(px(1.))
                        .rounded(px(5.))
                        .text_color(if busy { fg2 } else { fg1 })
                        .when(!busy, |element| {
                            element
                                .cursor_pointer()
                                .hover(|style| style.bg(theme.bg3).text_color(fg0))
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(|this, _, window, cx| {
                                        this.generate_commit_message(window, cx)
                                    }),
                                )
                        })
                        .child(
                            svg()
                                .path("icons/sparkles.svg")
                                .size(px(12.))
                                .flex_none()
                                .text_color(if busy { fg2 } else { fg1 }),
                        )
                        .tooltip(Tooltip::text(i18n::t!("git.ai_message_tip"), theme.clone())),
                )
            });

        // ── action row (single split button: Commit ▾). Hidden in branch-name mode. ✨ lives in
        // the input row, push/pull live in the header as counted ghost icons ──
        let actions = self.git_commit_split_button(cx);

        // ── Review changes (all files' diffs on one screen, same as the palette command "Git: Review Changes") ──
        let review_button = div()
            .id("git-review")
            .mx(px(8.))
            .mb(px(8.))
            .h(px(26.))
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .gap(px(6.))
            .rounded(px(6.))
            .border_1()
            .border_color(border)
            .text_size(px(12.))
            .text_color(fg1)
            .cursor_pointer()
            .hover(|style| style.bg(theme.bg3).text_color(fg0))
            .child(
                svg()
                    .path("icons/git-compare.svg")
                    .size(px(12.))
                    .flex_none()
                    .text_color(fg1),
            )
            .child(SharedString::from(i18n::t!("git.review_changes")))
            .tooltip(Tooltip::text(
                i18n::t!("git.review_changes_tip"),
                theme.clone(),
            ))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| this.open_review_tab(&OpenReview, window, cx)),
            );

        // ── change list (staged / unstaged). Keep it short so history sits below ──
        let mut body = div()
            .flex_none()
            .max_h(px(240.))
            .flex()
            .flex_col()
            .overflow_hidden()
            .pb(px(6.));
        let staged_count = changes
            .iter()
            .filter(|change| change.staged.is_some())
            .count();
        let unstaged_count = changes
            .iter()
            .filter(|change| change.unstaged.is_some())
            .count();
        if staged_count > 0 {
            body = body.child(self.git_section_header(
                &i18n::t!("git.staged"),
                staged_count,
                false,
                cx,
            ));
            for (index, change) in changes
                .iter()
                .filter(|change| change.staged.is_some())
                .enumerate()
            {
                if let Some(kind) = change.staged {
                    body =
                        body.child(self.git_change_row(change.path.clone(), kind, true, index, cx));
                }
            }
        }
        if unstaged_count > 0 {
            body = body.child(self.git_section_header(
                &i18n::t!("git.changes"),
                unstaged_count,
                true,
                cx,
            ));
            for (index, change) in changes
                .iter()
                .filter(|change| change.unstaged.is_some())
                .enumerate()
            {
                if let Some(kind) = change.unstaged {
                    body = body.child(self.git_change_row(
                        change.path.clone(),
                        kind,
                        false,
                        index,
                        cx,
                    ));
                }
            }
        }
        if staged_count == 0 && unstaged_count == 0 {
            body = body.child(
                div()
                    .px(px(12.))
                    .py(px(8.))
                    .text_size(px(11.5))
                    .text_color(fg2)
                    .child(SharedString::from(i18n::t!("git.no_changes"))),
            );
        }

        div()
            .w(px(self.chrome.explorer_width))
            .h_full()
            .flex()
            .flex_col()
            .flex_none()
            .relative() // positioning baseline for the absolute resize handle
            .bg(bg1)
            .border_r_1()
            .border_color(border)
            .track_focus(&focus)
            .on_key_down(cx.listener(Self::on_git_key_down))
            // Esc / ⌘⏎ in the input field are forwarded by EditorView to the parent as actions.
            .on_action(cx.listener(|this, _: &editor_view::Cancel, window, cx| {
                this.cancel_git_input(window, cx)
            }))
            .on_action(
                cx.listener(|this, _: &agent_panel::SubmitPrompt, window, cx| {
                    this.submit_git_input(window, cx)
                }),
            )
            .child(header)
            .child(input_row)
            .when(!naming, |element| {
                element
                    // ✨ failure stays visible under the input (the toast vanishes after 12 s).
                    .when_some(generation_error, |element, error| {
                        element.child(
                            div()
                                .mx(px(8.))
                                .mb(px(4.))
                                .text_size(px(11.))
                                .text_color(fg1)
                                .child(SharedString::from(error)),
                        )
                    })
                    .child(actions)
                    .child(review_button)
            })
            .child(body)
            .child(div().h(px(1.)).flex_none().bg(border))
            .child(self.render_git_history(&snapshot.history))
            .child(self.left_dock_resize_handle(cx))
            .into_any_element()
    }

    /// Push / pull as a ghost icon button with a count (`↑2`), next to the branch name. Dim when
    /// there is nothing to do (count 0 — still shown, so sync lives in one place); grayed while a
    /// git op runs; tinted with the project color when there is something to do.
    pub(crate) fn git_remote_ghost(
        &self,
        id: &'static str,
        icon: &'static str,
        count: usize,
        tip: String,
        is_push: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = self.theme.clone();
        let accent = self.accent();
        let disabled = self.git_is_busy(cx);
        let actionable = count > 0 && !disabled;
        div()
            .id(id)
            .flex_none()
            .flex()
            .items_center()
            .gap(px(2.))
            .px(px(3.))
            .py(px(2.))
            .rounded(px(4.))
            .text_size(px(10.))
            .text_color(if disabled {
                theme.fg2
            } else if actionable {
                accent
            } else {
                theme.fg2
            })
            .when(actionable, |element| {
                element
                    .cursor_pointer()
                    .hover(|style| style.bg(theme.bg2))
                    .on_mouse_down(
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
                    .size(px(11.))
                    .flex_none()
                    .text_color(if disabled {
                        theme.fg2
                    } else if actionable {
                        accent
                    } else {
                        theme.fg2
                    }),
            )
            .when(count > 0, |element| {
                element.child(SharedString::from(count.to_string()))
            })
            .tooltip(Tooltip::text(SharedString::from(tip), theme.clone()))
    }

    /// Small icon button for the panel header (PR / new branch / close).
    pub(crate) fn git_header_icon_button(
        &self,
        id: &'static str,
        icon: &'static str,
        tip: SharedString,
        cx: &mut Context<Self>,
        handler: impl Fn(&mut Self, &MouseDownEvent, &mut Window, &mut Context<Self>) + 'static,
    ) -> impl IntoElement {
        let theme = self.theme.clone();
        div()
            .id(id)
            .flex_none()
            .p(px(4.))
            .rounded(px(4.))
            .cursor_pointer()
            .hover(|style| style.bg(theme.bg2).text_color(theme.fg0))
            .child(
                svg()
                    .path(icon)
                    .size(px(12.))
                    .flex_none()
                    .text_color(theme.fg2),
            )
            .tooltip(Tooltip::text(tip, theme.clone()))
            .on_mouse_down(MouseButton::Left, cx.listener(handler))
    }

    /// The single commit action: a full-width split button. Click = commit (⌘⏎); the `▾` segment
    /// opens the ways-to-commit menu (Commit & Push / Amend / Sync). Accent while a message is
    /// written and no git op runs; the ▾ segment stays clickable without a message (amend and sync
    /// don't need one).
    pub(crate) fn git_commit_split_button(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme.clone();
        let accent = self.accent();
        let busy = self.git_is_busy(cx);
        let message = self.git_panel.read(cx).message.read(cx).plain_text();
        let ready = !message.trim().is_empty() && !busy;
        let main = div()
            .id("git-commit-main")
            .flex_1()
            .min_w_0()
            .flex()
            .items_center()
            .justify_center()
            .gap(px(5.))
            .h(px(24.))
            .text_size(px(11.5))
            .when(ready, |element| {
                element
                    .bg(accent)
                    .text_color(theme.bg0)
                    .cursor_pointer()
                    .hover(|style| style.opacity(0.9))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, window, cx| this.git_commit(window, cx)),
                    )
            })
            .when(!ready, |element| {
                element.bg(theme.bg2).text_color(theme.fg2)
            })
            .child(
                svg()
                    .path("icons/check.svg")
                    .size(px(11.))
                    .flex_none()
                    .text_color(if ready { theme.bg0 } else { theme.fg2 }),
            )
            .child(SharedString::from(i18n::t!("git.commit")))
            .tooltip(Tooltip::text(
                i18n::t!("git.message_placeholder", "key" => keymap_core::keystroke_label("cmd-enter")),
                theme.clone(),
            ));
        let menu = div()
            .id("git-commit-menu")
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .w(px(20.))
            .h(px(24.))
            .border_l_1()
            .border_color(if ready { theme.bg1 } else { theme.border })
            .text_color(if busy { theme.fg2 } else { theme.fg1 })
            .when(!busy, |element| {
                element
                    .cursor_pointer()
                    .hover(|style| style.bg(theme.bg3).text_color(theme.fg0))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, event: &MouseDownEvent, _, cx| {
                            cx.stop_propagation();
                            this.toggle_commit_menu(event.position, cx);
                        }),
                    )
            })
            .child(
                svg()
                    .path("icons/chevron-down.svg")
                    .size(px(10.))
                    .flex_none()
                    .text_color(if busy { theme.fg2 } else { theme.fg1 }),
            )
            .tooltip(Tooltip::text(
                i18n::t!("git.commit_menu_tip"),
                theme.clone(),
            ));
        div()
            .id("git-commit-split")
            .mx(px(8.))
            .mb(px(8.))
            .flex_none()
            .flex()
            .rounded(px(6.))
            .overflow_hidden()
            .border_1()
            .border_color(if ready { accent } else { theme.border })
            .when(ready, |element| element.cursor_pointer())
            .child(main)
            .child(menu)
    }

    /// The commit button's ▾ menu (Commit & Push / Amend / Sync). Window-coordinate overlay like
    /// the branch menu; opens upward-agnostic at the ▾ position and closes on any outside click.
    pub(crate) fn render_commit_menu(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let position = self.git_panel.read(cx).commit_menu?;
        let theme = self.theme.clone();
        let busy = self.git_is_busy(cx);
        let message = self.git_panel.read(cx).message.read(cx).plain_text();
        let commit_ready = !message.trim().is_empty() && !busy;
        let (bg2, bg3, border, fg0, fg2) =
            (theme.bg2, theme.bg3, theme.border, theme.fg0, theme.fg2);
        let item = |id: &'static str,
                    icon: &'static str,
                    label: String,
                    enabled: bool,
                    run: fn(&mut Self, &mut Window, &mut Context<Self>)| {
            div()
                .id(id)
                .flex()
                .items_center()
                .gap(px(7.))
                .px(px(8.))
                .py(px(5.))
                .rounded(px(5.))
                .text_size(px(12.))
                .text_color(if enabled { fg0 } else { fg2 })
                .when(enabled, |element| {
                    element
                        .cursor_pointer()
                        .hover(|style| style.bg(bg3))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, _, window, cx| {
                                this.hide_commit_menu(cx);
                                run(this, window, cx);
                            }),
                        )
                })
                .child(
                    svg()
                        .path(icon)
                        .size(px(12.))
                        .flex_none()
                        .text_color(if enabled { fg0 } else { fg2 }),
                )
                .child(SharedString::from(label))
        };
        Some(
            div()
                .id("git-commit-menu-box")
                .absolute()
                .left(position.x)
                .top(position.y)
                .w(px(190.))
                .bg(bg2)
                .border_1()
                .border_color(border)
                .rounded(px(8.))
                .p(px(4.))
                .shadow(vec![gpui::BoxShadow::new(
                    px(0.),
                    px(6.),
                    gpui::hsla(0., 0., 0., 0.4),
                )
                .blur_radius(px(16.))])
                .child(item(
                    "git-menu-commit-push",
                    "icons/arrow-up-to-line.svg",
                    i18n::t!("git.commit_push_menu"),
                    commit_ready,
                    Self::git_commit_and_push,
                ))
                .child(item(
                    "git-menu-amend",
                    "icons/undo-2.svg",
                    i18n::t!("git.amend_menu"),
                    !busy,
                    Self::git_amend,
                ))
                .child(item(
                    "git-menu-sync",
                    "icons/refresh-cw.svg",
                    i18n::t!("git.sync_menu"),
                    !busy,
                    Self::git_sync,
                ))
                .on_mouse_down_out(cx.listener(|this, _, _window, cx| {
                    this.hide_commit_menu(cx);
                }))
                .into_any_element(),
        )
    }

    /// Section heading of the change list ("Staged"/"Changes" + count. The "Changes" side has "Stage All").
    pub(crate) fn git_section_header(
        &self,
        title: &str,
        count: usize,
        stage_all: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = self.theme.clone();
        div()
            .flex()
            .items_center()
            .gap(px(6.))
            .px(px(10.))
            .py(px(3.))
            .pt(px(6.))
            .flex_none()
            .child(
                div()
                    .text_size(px(10.5))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.fg2)
                    .child(format!("{title}  {count}")),
            )
            .child(div().flex_1())
            .when(stage_all, |element| {
                element.child(
                    div()
                        .id("git-stage-all")
                        .p(px(3.))
                        .rounded(px(4.))
                        .text_size(px(13.))
                        .text_color(theme.fg2)
                        .cursor_pointer()
                        .hover(|style| style.bg(theme.bg2).text_color(theme.fg0))
                        .child(
                            svg()
                                .path("icons/plus.svg")
                                .size(px(11.))
                                .flex_none()
                                .text_color(theme.fg2),
                        )
                        .tooltip(Tooltip::text(i18n::t!("git.stage_all_tip"), theme.clone()))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _, _window, cx| this.git_stage_all(cx)),
                        ),
                )
            })
    }

    /// One change row (colored letter + directory + filename + stage/unstage/discard buttons). Clicking the row opens
    /// the diff against HEAD in a tab (± / discard only act on their buttons; the click does not propagate to the row).
    /// The parent directory is shown dimmed before the filename so same-named files are distinguishable.
    pub(crate) fn git_change_row(
        &self,
        path: PathBuf,
        kind: StatusKind,
        staged: bool,
        index: usize,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let theme = self.theme.clone();
        let tint = Self::git_tint(&theme, kind);
        let letter = Self::git_letter(kind);
        let name = path
            .file_name()
            .map(|name| name.to_string_lossy().to_string())
            .unwrap_or_default();
        let dir = path
            .parent()
            .map(|dir| dir.to_string_lossy().to_string())
            .unwrap_or_default();
        let row_id = if staged { "git-staged" } else { "git-unstaged" };
        let act_id = if staged { "git-unstage" } else { "git-stage" };
        let action_path = path.clone();
        let discard_path = path.clone();
        // Discard lives on unstaged rows only (staged rows have −); it arms red on the first click.
        let discard_armed =
            !staged && self.git_panel.read(cx).discard_pending.as_deref() == Some(path.as_path());
        div()
            .id((row_id, index))
            .debug_selector(move || format!("{row_id}-{index}"))
            .flex()
            .items_center()
            .gap(px(6.))
            .px(px(10.))
            .py(px(3.))
            .text_size(px(12.))
            .cursor_pointer()
            .hover(|style| style.bg(theme.bg3))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, _window, cx| this.request_git_diff(path.clone(), cx)),
            )
            .child(
                div()
                    .w(px(12.))
                    .flex_none()
                    .text_size(px(11.))
                    .text_color(tint)
                    .child(letter),
            )
            .child(
                div()
                    .flex_1()
                    .flex()
                    .items_center()
                    .gap(px(3.))
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .when(!dir.is_empty(), |element| {
                        element.child(
                            div()
                                .flex_none()
                                .max_w(px(90.))
                                .overflow_hidden()
                                .text_size(px(10.5))
                                .text_color(theme.fg2)
                                .child(SharedString::from(format!("{dir}/"))),
                        )
                    })
                    .child(
                        div()
                            .flex_none()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_color(theme.fg1)
                            .child(SharedString::from(name)),
                    ),
            )
            .child(
                div()
                    .id((act_id, index))
                    .flex_none()
                    .p(px(3.))
                    .rounded(px(4.))
                    .text_size(px(13.))
                    .text_color(theme.fg2)
                    .cursor_pointer()
                    .hover(|style| style.bg(theme.bg2).text_color(theme.fg0))
                    .child(if staged {
                        svg()
                            .path("icons/minus.svg")
                            .size(px(11.))
                            .flex_none()
                            .text_color(theme.fg2)
                    } else {
                        svg()
                            .path("icons/plus.svg")
                            .size(px(11.))
                            .flex_none()
                            .text_color(theme.fg2)
                    })
                    .tooltip(Tooltip::text(
                        SharedString::from(if staged {
                            i18n::t!("git.unstage")
                        } else {
                            i18n::t!("git.stage")
                        }),
                        theme.clone(),
                    ))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, _window, cx| {
                            cx.stop_propagation();
                            if staged {
                                this.git_unstage(action_path.clone(), cx)
                            } else {
                                this.git_stage(action_path.clone(), cx)
                            }
                        }),
                    ),
            )
            .when(!staged, |element| {
                element.child(
                    div()
                        .id(("git-discard", index))
                        .flex_none()
                        .p(px(3.))
                        .rounded(px(4.))
                        .cursor_pointer()
                        .hover(|style| {
                            style.bg(theme.bg2).text_color(if discard_armed {
                                theme.err
                            } else {
                                theme.fg0
                            })
                        })
                        .text_color(if discard_armed { theme.err } else { theme.fg2 })
                        .child(
                            svg()
                                .path("icons/undo-2.svg")
                                .size(px(11.))
                                .flex_none()
                                .text_color(if discard_armed { theme.err } else { theme.fg2 }),
                        )
                        .tooltip(Tooltip::text(
                            SharedString::from(if discard_armed {
                                i18n::t!("git.discard_confirm")
                            } else {
                                i18n::t!("git.discard")
                            }),
                            theme.clone(),
                        ))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, _, _window, cx| {
                                cx.stop_propagation();
                                if discard_armed {
                                    this.git_discard(discard_path.clone(), kind, cx)
                                } else {
                                    this.toggle_git_discard(discard_path.clone(), cx)
                                }
                            }),
                        ),
                )
            })
            .into_any_element()
    }

    /// A diff request from a row in the Source Control panel. Raised as the panel's typed event (`GitPanelEvent::OpenDiff`) and
    /// opened at the end of an effect cycle that has a Window (`pending_open_git_diff`).
    pub(crate) fn request_git_diff(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        self.git_panel
            .update(cx, |panel, cx| panel.disarm_discard(cx));
        self.git_panel.update(cx, |_panel, cx| {
            cx.emit(git_ui::GitPanelEvent::OpenDiff(path))
        });
    }

    /// git history (commit graph, M8). Lane lines are drawn as rectangles (railway style), with colors taken from the project color
    /// palette (branch = color, "orientation by color"). Dots / lines / connectors are absolutely positioned divs.
    pub(crate) fn render_git_history(&self, commits: &[GraphCommit]) -> impl IntoElement {
        let theme = self.theme.clone();
        let accent = self.accent();
        // Maximum lane count used to compute the drawing width.
        let max_lane = commits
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
        let lane_w = 14.0_f32;
        let row_h = 22.0_f32;
        let mid = row_h / 2.0;
        let thick = 1.5_f32;
        let dot_r = 3.0_f32;
        let cell_w = (max_lane as f32 + 1.0) * lane_w;
        let lane_x = |lane: usize| lane as f32 * lane_w + lane_w / 2.0;

        let mut list = div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .overflow_hidden()
            .child(
                div()
                    .flex_none()
                    .px(px(10.))
                    .py(px(3.))
                    .pt(px(6.))
                    .text_size(px(10.5))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.fg2)
                    .child(SharedString::from(i18n::t!("git.history"))),
            );

        for commit in commits {
            // ── graph cell (dot + vertical lane + horizontal connector) ──
            let mut cell = div().relative().flex_none().h(px(row_h)).w(px(cell_w));
            for &lane in &commit.lanes_in {
                cell = cell.child(
                    div()
                        .absolute()
                        .left(px(lane_x(lane) - thick / 2.0))
                        .top(px(0.))
                        .w(px(thick))
                        .h(px(mid))
                        .bg(project_color(lane)),
                );
            }
            for &lane in &commit.lanes_out {
                cell = cell.child(
                    div()
                        .absolute()
                        .left(px(lane_x(lane) - thick / 2.0))
                        .top(px(mid))
                        .w(px(thick))
                        .h(px(row_h - mid))
                        .bg(project_color(lane)),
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
                        .bg(project_color(commit.dot_lane)),
                );
            }
            cell = cell.child(
                div()
                    .absolute()
                    .left(px(lane_x(commit.dot_lane) - dot_r))
                    .top(px(mid - dot_r))
                    .w(px(dot_r * 2.0))
                    .h(px(dot_r * 2.0))
                    .rounded(px(dot_r))
                    .bg(project_color(commit.dot_lane)),
            );

            // ── text (ref chip + summary + hash) ──
            let mut text = div()
                .flex_1()
                .flex()
                .items_center()
                .gap(px(6.))
                .overflow_hidden()
                .whitespace_nowrap();
            for reference in &commit.refs {
                let is_head = reference.contains("HEAD");
                let label = reference.trim_start_matches("HEAD -> ").to_string();
                text = text.child(
                    div()
                        .flex_none()
                        .px(px(4.))
                        .rounded(px(3.))
                        .text_size(px(9.5))
                        .bg(theme.bg2)
                        .text_color(if is_head { accent } else { theme.fg2 })
                        .child(SharedString::from(label)),
                );
            }
            text = text
                .child(
                    div()
                        .flex_1()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_size(px(11.5))
                        .text_color(theme.fg1)
                        .child(SharedString::from(commit.summary.clone())),
                )
                .child(
                    div()
                        .flex_none()
                        .text_size(px(10.))
                        .text_color(theme.fg2)
                        .child(SharedString::from(Self::git_relative_time(
                            commit.time_unix_secs,
                        ))),
                )
                .child(
                    div()
                        .flex_none()
                        .text_size(px(10.))
                        .text_color(theme.fg2)
                        .child(SharedString::from(commit.short_hash.clone())),
                );

            list = list.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .px(px(10.))
                    .h(px(row_h))
                    .child(cell)
                    .child(text),
            );
        }
        if commits.is_empty() {
            list = list.child(
                div()
                    .px(px(12.))
                    .py(px(6.))
                    .text_size(px(11.))
                    .text_color(theme.fg2)
                    .child(SharedString::from(i18n::t!("git.no_commits"))),
            );
        }
        list
    }

    pub(crate) fn render_branch_menu(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let menu = self.git_panel.read(cx).branch_menu.clone()?;
        let position = menu.position;
        let slot = self.active_slot()?;
        let theme = self.theme.clone();
        let accent = slot.color;
        let current = menu.current.clone();
        let branches = menu.branches.clone();
        let worktrees = menu.worktrees.clone();

        let (bg2, bg3, border, fg0, fg1, fg2) = (
            theme.bg2,
            theme.bg3,
            theme.border,
            theme.fg0,
            theme.fg1,
            theme.fg2,
        );

        let mut menu_box = div()
            .absolute()
            .left(position.x)
            .top(position.y)
            .w(px(280.))
            .bg(bg2)
            .border_1()
            .border_color(border)
            .rounded(px(8.))
            .p(px(4.))
            .shadow(vec![gpui::BoxShadow::new(
                px(0.),
                px(6.),
                gpui::hsla(0., 0., 0., 0.4),
            )
            .blur_radius(px(16.))])
            .child(
                div()
                    .px(px(8.))
                    .py(px(4.))
                    .text_size(px(10.5))
                    .text_color(fg2)
                    .child(SharedString::from(i18n::t!("git.branches"))),
            );

        for (index, branch) in branches.into_iter().enumerate() {
            let is_current = current.as_deref() == Some(branch.as_str());
            let switch_branch = branch.clone();
            let worktree_branch = branch.clone();
            let delete_branch_name = branch.clone();
            menu_box = menu_box.child(
                div()
                    .id(("branch", index))
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .px(px(8.))
                    .py(px(4.))
                    .rounded(px(5.))
                    .text_size(px(12.))
                    .cursor_pointer()
                    .hover(|style| style.bg(bg3))
                    .child(
                        div()
                            .w(px(10.))
                            .flex_none()
                            .text_color(accent)
                            .child(if is_current { "●" } else { "" }),
                    )
                    .child(
                        div()
                            .flex_1()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_color(if is_current { fg0 } else { fg1 })
                            .child(SharedString::from(branch.clone())),
                    )
                    // Row click = switch in place (disabled for the current branch)
                    .when(!is_current, |element| {
                        element.on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, _, window, cx| {
                                this.switch_branch_to(switch_branch.clone(), window, cx)
                            }),
                        )
                    })
                    // ⧉ = open in a new window as a worktree (original vision)
                    .child(
                        div()
                            .id(("branch-wt", index))
                            .flex_none()
                            .p(px(3.))
                            .rounded(px(4.))
                            .text_size(px(11.))
                            .text_color(fg2)
                            .hover(|style| style.bg(bg2).text_color(fg0))
                            .child(
                                svg()
                                    .path("icons/columns-2.svg")
                                    .size(px(11.))
                                    .flex_none()
                                    .text_color(fg2),
                            )
                            .tooltip(Tooltip::text(
                                i18n::t!("git.worktree_open_tip"),
                                theme.clone(),
                            ))
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |this, _, _window, cx| {
                                    cx.stop_propagation();
                                    this.open_branch_worktree(worktree_branch.clone(), cx)
                                }),
                            ),
                    )
                    // 🗑 = delete branch (not the current branch; git rejects unmerged ones with -d, the safe side)
                    .when(!is_current, |element| {
                        let delete_branch_name = delete_branch_name.clone();
                        element.child(
                            div()
                                .id(("branch-del", index))
                                .flex_none()
                                .p(px(3.))
                                .rounded(px(4.))
                                .text_size(px(11.))
                                .text_color(fg2)
                                .hover(|style| style.bg(bg2).text_color(theme.err))
                                .child(
                                    svg()
                                        .path("icons/trash-2.svg")
                                        .size(px(11.))
                                        .flex_none()
                                        .text_color(fg2),
                                )
                                .tooltip(Tooltip::text(
                                    i18n::t!("git.delete_branch_tip"),
                                    theme.clone(),
                                ))
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(move |this, _, _window, cx| {
                                        cx.stop_propagation();
                                        this.delete_git_branch(delete_branch_name.clone(), cx)
                                    }),
                                ),
                        )
                    }),
            );
        }

        // worktree section (excluding the current worktree).
        let root = slot.worktree.root();
        let others: Vec<_> = worktrees
            .into_iter()
            .filter(|worktree| worktree.path != root)
            .collect();
        if !others.is_empty() {
            menu_box = menu_box.child(div().h(px(1.)).bg(border).my(px(3.))).child(
                div()
                    .px(px(8.))
                    .py(px(4.))
                    .text_size(px(10.5))
                    .text_color(fg2)
                    .child("worktree"),
            );
            for (index, worktree) in others.into_iter().enumerate() {
                let label = worktree.branch.clone().unwrap_or_else(|| {
                    worktree
                        .path
                        .file_name()
                        .map(|name| name.to_string_lossy().to_string())
                        .unwrap_or_default()
                });
                let path = worktree.path.clone();
                let branch = worktree.branch.clone();
                menu_box = menu_box.child(
                    div()
                        .id(("worktree", index))
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .px(px(8.))
                        .py(px(4.))
                        .rounded(px(5.))
                        .text_size(px(12.))
                        .cursor_pointer()
                        .hover(|style| style.bg(bg3))
                        .child(
                            svg()
                                .path("icons/git-branch.svg")
                                .size(px(11.))
                                .flex_none()
                                .text_color(fg2),
                        )
                        .child(
                            div()
                                .flex_1()
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .text_color(fg1)
                                .child(SharedString::from(label)),
                        )
                        .child(
                            div()
                                .flex_none()
                                .text_size(px(10.))
                                .text_color(fg2)
                                .child(SharedString::from(i18n::t!("git.window_chip"))),
                        )
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, _, _window, cx| {
                                this.open_worktree_window(path.clone(), branch.clone(), cx)
                            }),
                        ),
                );
            }
        }

        Some(
            div()
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, _window, cx| this.hide_branch_menu(cx)),
                )
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(|this, _, _window, cx| this.hide_branch_menu(cx)),
                )
                .child(menu_box)
                .into_any_element(),
        )
    }

    /// Compact relative time for the history rows ("now" / `2m` / `5h` / `3d` / `2w` / `4mo` / `1y`).
    /// Units are language-neutral so the narrow graph row fits; `0` / negative = unknown ("—").
    pub(crate) fn git_relative_time(unix_secs: i64) -> String {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_secs() as i64)
            .unwrap_or(0);
        Self::git_relative_time_from(unix_secs, now)
    }

    /// Pure core of [`Self::git_relative_time`] (takes `now` so tests don't race the clock).
    fn git_relative_time_from(unix_secs: i64, now_secs: i64) -> String {
        if unix_secs <= 0 {
            return "—".to_string();
        }
        let minutes = (now_secs - unix_secs).max(0) / 60;
        match minutes {
            0 => "now".to_string(),
            m if m < 60 => format!("{m}m"),
            h if h < 60 * 24 => format!("{}h", h / 60),
            d if d < 60 * 24 * 7 => format!("{}d", d / (60 * 24)),
            w if w < 60 * 24 * 30 => format!("{}w", w / (60 * 24 * 7)),
            mo if mo < 60 * 24 * 365 => format!("{}mo", mo / (60 * 24 * 30)),
            y => format!("{}y", y / (60 * 24 * 365)),
        }
    }

    // Active project color (or the first palette color if none). Fed to the titlebar pill's left edge and the tab's top line.
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Minute = the unit boundary: a commit 59s old reads "now", 61s reads "1m"; larger steps keep
    /// the compact unit ladder (the panel row is ~250px wide, so "2 hours ago" would not fit).
    #[test]
    fn git_relative_time_is_compact() {
        let now = 1_800_000_000;
        let mins = |minutes: i64| now - minutes * 60;
        assert_eq!(Workspace::git_relative_time_from(now, now), "now");
        assert_eq!(Workspace::git_relative_time_from(now - 59, now), "now");
        assert_eq!(Workspace::git_relative_time_from(mins(1), now), "1m");
        assert_eq!(Workspace::git_relative_time_from(mins(59), now), "59m");
        assert_eq!(Workspace::git_relative_time_from(mins(60), now), "1h");
        assert_eq!(Workspace::git_relative_time_from(mins(60 * 23), now), "23h");
        assert_eq!(Workspace::git_relative_time_from(mins(60 * 24), now), "1d");
        assert_eq!(
            Workspace::git_relative_time_from(mins(60 * 24 * 6), now),
            "6d"
        );
        assert_eq!(
            Workspace::git_relative_time_from(mins(60 * 24 * 7), now),
            "1w"
        );
        assert_eq!(
            Workspace::git_relative_time_from(mins(60 * 24 * 45), now),
            "1mo"
        );
        assert_eq!(
            Workspace::git_relative_time_from(mins(60 * 24 * 400), now),
            "1y"
        );
        assert_eq!(Workspace::git_relative_time_from(0, now), "—");
        assert_eq!(Workspace::git_relative_time_from(-5, now), "—");
    }
}
