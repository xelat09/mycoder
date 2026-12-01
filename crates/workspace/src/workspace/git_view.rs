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
        let (focus, message_editor, branch_editor, busy, snapshot) = {
            let panel = self.git_panel.read(cx);
            (
                panel.focus.clone(),
                panel.message.clone(),
                panel.branch_name.clone(),
                panel.busy,
                panel.snapshot(),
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

        // ── header (title + branch + + + ×) ──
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
                element.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(3.))
                        .max_w(px(120.))
                        .child(
                            div()
                                .flex_none()
                                .text_size(px(10.5))
                                .text_color(accent)
                                .child("⎇"),
                        )
                        .child(
                            div()
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .text_size(px(11.))
                                .text_color(fg2)
                                .child(SharedString::from(branch)),
                        ),
                )
            })
            // GitHub integration (only when origin is GitHub: create PR / open PR or repository)
            .when(snapshot.github_slug.is_some(), |element| {
                element
                    .child(
                        div()
                            .id("git-pr-create")
                            .flex_none()
                            .px(px(5.))
                            .rounded(px(4.))
                            .text_size(px(10.5))
                            .text_color(fg2)
                            .cursor_pointer()
                            .hover(|style| style.bg(bg2).text_color(fg0))
                            .child("PR")
                            .tooltip(Tooltip::text(i18n::t!("git.pr_create_tip"), theme.clone()))
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, _, window, cx| {
                                    this.github_action(true, window, cx)
                                }),
                            ),
                    )
                    .child(
                        div()
                            .id("git-pr-open")
                            .flex_none()
                            .px(px(5.))
                            .rounded(px(4.))
                            .text_size(px(12.))
                            .text_color(fg2)
                            .cursor_pointer()
                            .hover(|style| style.bg(bg2).text_color(fg0))
                            .child("↗")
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
                    .id("git-new-branch")
                    .flex_none()
                    .px(px(5.))
                    .rounded(px(4.))
                    .text_size(px(13.))
                    .text_color(fg2)
                    .cursor_pointer()
                    .hover(|style| style.bg(bg2).text_color(fg0))
                    .child("＋")
                    .tooltip(Tooltip::text(i18n::t!("git.new_branch_tip"), theme.clone()))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, window, cx| this.start_new_branch(window, cx)),
                    ),
            )
            .child(
                div()
                    .id("git-close")
                    .flex_none()
                    .px(px(5.))
                    .rounded(px(4.))
                    .text_size(px(13.))
                    .text_color(fg2)
                    .cursor_pointer()
                    .hover(|style| style.bg(bg2).text_color(fg0))
                    .child("×")
                    .tooltip(Tooltip::text(i18n::t!("git.close_tip", "key" => keymap_core::keystroke_label("ctrl-shift-g")), theme.clone()))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, window, cx| {
                            this.toggle_git_panel(&ToggleGitPanel, window, cx)
                        }),
                    ),
            );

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
            .child(input_field);

        // ── action row (commit / push / pull). Hidden in branch-name mode ──
        let commit_ready = !message_editor.read(cx).plain_text().trim().is_empty();
        let actions = div()
            .flex()
            .items_center()
            .gap(px(6.))
            .px(px(8.))
            .pb(px(8.))
            .flex_none()
            // ✨ Generate a commit message with AI (pass the diff to the Claude Code CLI)
            .child(
                div()
                    .id("git-ai-message")
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_center()
                    .w(px(26.))
                    .h(px(26.))
                    .rounded(px(6.))
                    .bg(bg2)
                    .text_size(px(13.))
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
                    .child("✨")
                    .tooltip(Tooltip::text(i18n::t!("git.ai_message_tip"), theme.clone())),
            )
            .child(
                div()
                    .id("git-commit")
                    .flex_1()
                    .flex()
                    .items_center()
                    .justify_center()
                    .h(px(26.))
                    .rounded(px(6.))
                    .text_size(px(12.))
                    .when(commit_ready, |element| {
                        element
                            .bg(accent)
                            .text_color(theme.bg0)
                            .cursor_pointer()
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, _, window, cx| this.git_commit(window, cx)),
                            )
                    })
                    .when(!commit_ready, |element| element.bg(bg2).text_color(fg2))
                    .child(SharedString::from(i18n::t!("git.commit"))),
            )
            .child(self.git_remote_button("git-push", "↑", "push", true, cx))
            .child(self.git_remote_button("git-pull", "↓", "pull", false, cx))
            .when(busy, |element| {
                element.child(div().text_size(px(11.)).text_color(fg2).child("…"))
            });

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
            .child("⇄")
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
                element.child(actions).child(review_button)
            })
            .child(body)
            .child(div().h(px(1.)).flex_none().bg(border))
            .child(self.render_git_history(&snapshot.history))
            .child(self.left_dock_resize_handle(cx))
            .into_any_element()
    }

    /// Round button for push/pull (shown disabled while running in the background).
    pub(crate) fn git_remote_button(
        &self,
        id: &'static str,
        glyph: &'static str,
        label: &'static str,
        is_push: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = self.theme.clone();
        let disabled = self.git_is_busy(cx);
        div()
            .id(id)
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .w(px(26.))
            .h(px(26.))
            .rounded(px(6.))
            .bg(theme.bg2)
            .text_size(px(13.))
            .text_color(if disabled { theme.fg2 } else { theme.fg1 })
            .when(!disabled, |element| {
                element
                    .cursor_pointer()
                    .hover(|style| style.bg(theme.bg3).text_color(theme.fg0))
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
            .child(glyph)
            .tooltip(Tooltip::text(label, theme.clone()))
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
                        .px(px(5.))
                        .rounded(px(4.))
                        .text_size(px(13.))
                        .text_color(theme.fg2)
                        .cursor_pointer()
                        .hover(|style| style.bg(theme.bg2).text_color(theme.fg0))
                        .child("＋")
                        .tooltip(Tooltip::text(i18n::t!("git.stage_all_tip"), theme.clone()))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _, _window, cx| this.git_stage_all(cx)),
                        ),
                )
            })
    }

    /// One change row (colored letter + filename + stage/unstage button). Clicking the row opens the diff against HEAD
    /// in a tab (± only stages / unstages; the click does not propagate to the row).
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
        let row_id = if staged { "git-staged" } else { "git-unstaged" };
        let act_id = if staged { "git-unstage" } else { "git-stage" };
        let action_path = path.clone();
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
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_color(theme.fg1)
                    .child(SharedString::from(name)),
            )
            .child(
                div()
                    .id((act_id, index))
                    .flex_none()
                    .px(px(5.))
                    .rounded(px(4.))
                    .text_size(px(13.))
                    .text_color(theme.fg2)
                    .cursor_pointer()
                    .hover(|style| style.bg(theme.bg2).text_color(theme.fg0))
                    .child(if staged { "−" } else { "＋" })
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
            .into_any_element()
    }

    /// A diff request from a row in the Source Control panel. Raised as the panel's typed event (`GitPanelEvent::OpenDiff`) and
    /// opened at the end of an effect cycle that has a Window (`pending_open_git_diff`).
    pub(crate) fn request_git_diff(&mut self, path: PathBuf, cx: &mut Context<Self>) {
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
                            .px(px(4.))
                            .rounded(px(4.))
                            .text_size(px(11.))
                            .text_color(fg2)
                            .hover(|style| style.bg(bg2).text_color(fg0))
                            .child("⧉")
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
                                .px(px(4.))
                                .rounded(px(4.))
                                .text_size(px(11.))
                                .text_color(fg2)
                                .hover(|style| style.bg(bg2).text_color(theme.err))
                                .child("🗑")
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
                        .child(div().flex_none().text_color(fg2).child("⎇"))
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

    // Active project color (or the first palette color if none). Fed to the titlebar pill's left edge and the tab's top line.
}
