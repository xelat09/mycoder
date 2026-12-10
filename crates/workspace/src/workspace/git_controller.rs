use crate::workspace::*;

impl Workspace {
    pub(crate) fn git_panel_open(&self, cx: &App) -> bool {
        self.git_panel.read(cx).open
    }

    pub(crate) fn git_is_busy(&self, cx: &App) -> bool {
        self.git_panel.read(cx).busy
    }

    pub(crate) fn close_branch_menu(&self, cx: &mut Context<Self>) -> bool {
        self.git_panel.update(cx, |panel, cx| {
            let was_open = panel.branch_menu.take().is_some();
            if was_open {
                cx.notify();
            }
            was_open
        })
    }

    pub(crate) fn toggle_branch_menu(
        &mut self,
        position: Point<gpui::Pixels>,
        cx: &mut Context<Self>,
    ) {
        if self.close_branch_menu(cx) {
            return;
        }
        let Some(worktree) = self.active_worktree() else {
            return;
        };
        let host = worktree.host().clone();
        let root = worktree.root().to_path_buf();
        let git_panel = self.git_panel.clone();
        cx.spawn(async move |workspace, cx| {
            let (current, branches, worktrees) = cx
                .background_executor()
                .spawn(async move {
                    (
                        project::git_current_branch_on(host.as_ref(), &root),
                        project::git_branches_on(host.as_ref(), &root),
                        project::git_worktrees_on(host.as_ref(), &root),
                    )
                })
                .await;
            let _ = workspace.update(cx, |_workspace, cx| {
                git_panel.update(cx, |panel, cx| {
                    panel.branch_menu = Some(BranchMenuState {
                        position,
                        current,
                        branches,
                        worktrees,
                    });
                    cx.notify();
                });
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn hide_branch_menu(&mut self, cx: &mut Context<Self>) {
        if self.close_branch_menu(cx) {
            cx.notify();
        }
    }

    /// Switches the branch in place (git switch) → reloads the project. On failure due to dirty files, only logs.
    pub(crate) fn switch_branch_to(
        &mut self,
        branch: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.close_branch_menu(cx);
        let Some(worktree) = self.active_worktree() else {
            return;
        };
        let Some(handle) = window.window_handle().downcast::<Workspace>() else {
            return;
        };
        // checkout can take seconds in a large repository → background + busy indicator.
        let git_panel = self.git_panel.clone();
        git_panel.update(cx, |panel, cx| panel.set_busy(true, cx));
        let host = worktree.host().clone();
        let root = worktree.root().to_path_buf();
        let branch_for_open = branch.clone(); // saved before it moves into the background closure (used as the worktree branch when opening)
        cx.spawn(async move |_workspace, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    // git refuses to switch to a branch already checked out in another worktree.
                    // In that case, don't fail: fall back to **opening that worktree** (the right path for parallel branches).
                    if let Some(existing) = project::git_worktrees_on(host.as_ref(), &root)
                        .into_iter()
                        .find(|worktree| worktree.branch.as_deref() == Some(branch.as_str()))
                    {
                        if existing.path == root {
                            return Ok(None); // already on this branch
                        }
                        return Ok(Some(existing.path));
                    }
                    project::switch_branch_on(host.as_ref(), &root, &branch).map(|_| None)
                })
                .await;
            let _ = handle.update(cx, |workspace, window, cx| {
                git_panel.update(cx, |panel, cx| panel.set_busy(false, cx));
                match result {
                    Ok(Some(worktree_path)) => {
                        // If it is on the rail, switch to it; otherwise open it on the rail (same path as ⌘O's worktree row).
                        workspace.open_worktree_target(
                            worktree_path,
                            Some(branch_for_open),
                            window,
                            cx,
                        );
                    }
                    Ok(None) => workspace.reload_active_project(window, cx),
                    Err(error) => workspace.push_toast(
                        SharedString::from(format!("{error:#}")),
                        workspace.accent(),
                        cx,
                    ),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Opens a branch as a worktree **on this window's rail** (parallel branches × colored tabs, M10-2).
    /// Uses an existing worktree, or creates one at `<repo parent>/<repo name>-<branch>` and opens it. A new window requires an explicit right-click.
    pub(crate) fn open_branch_worktree(&mut self, branch: String, cx: &mut Context<Self>) {
        self.close_branch_menu(cx);
        let Some(worktree) = self.active_worktree() else {
            return;
        };
        let root = worktree.root().to_path_buf();
        let repo_name = root
            .file_name()
            .map(|name| name.to_string_lossy().to_string())
            .unwrap_or_else(|| "repo".to_string());
        let Some(parent) = root.parent().map(Path::to_path_buf) else {
            self.push_failure_toast(i18n::t!("git.worktree_no_parent").into(), None, cx);
            return;
        };
        // Both enumeration and `git worktree add` (heavy, like checkout) run in the background, with a busy indicator.
        let git_panel = self.git_panel.clone();
        git_panel.update(cx, |panel, cx| panel.set_busy(true, cx));
        let host = worktree.host().clone();
        let host_for_open = host.clone(); // for the opening side (update closure), saved before host moves into the background spawn
        let branch_for_open = branch.clone();
        let root_for_open = root.clone();
        cx.spawn(async move |workspace, cx| {
            let target = cx
                .background_executor()
                .spawn(async move {
                    if let Some(existing) = project::git_worktrees_on(host.as_ref(), &root)
                        .into_iter()
                        .find(|worktree| worktree.branch.as_deref() == Some(branch.as_str()))
                    {
                        return Ok(existing.path);
                    }
                    let sanitized = branch.replace('/', "-");
                    let target = parent.join(format!("{repo_name}-{sanitized}"));
                    project::add_worktree_on(host.as_ref(), &root, &target, &branch)?;
                    Ok::<PathBuf, anyhow::Error>(target)
                })
                .await;
            let _ = workspace.update(cx, |workspace, cx| {
                git_panel.update(cx, |panel, cx| panel.set_busy(false, cx));
                match target {
                    // ⧉ on the currently checked-out branch = the target is itself. If we silently did nothing,
                    // it would look like "clicking does nothing" (a user actually hit this on 2026-08-30), so respond with a message.
                    Ok(target) if target == root_for_open => workspace.push_toast(
                        SharedString::from(
                            i18n::t!("git.worktree_is_current", "branch" => &branch_for_open),
                        ),
                        workspace.accent(),
                        cx,
                    ),
                    Ok(target) => workspace.open_folder_in_rail(
                        host_for_open,
                        target,
                        Some(branch_for_open),
                        cx,
                    ),
                    Err(error) => workspace.push_toast(
                        SharedString::from(format!("{error:#}")),
                        workspace.accent(),
                        cx,
                    ),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Opens a worktree path on this window's rail (the worktree row of the ⎇ menu).
    pub(crate) fn open_worktree_window(
        &mut self,
        path: PathBuf,
        branch: Option<String>,
        cx: &mut Context<Self>,
    ) {
        self.close_branch_menu(cx);
        let host = match self.active_worktree() {
            Some(worktree) => worktree.host().clone(),
            None => host::LocalHost::shared(),
        };
        self.open_folder_in_rail(host, path, branch, cx);
    }

    /// Reloads the active project after a branch switch etc. (rebuilds the tree, rereads open files, refreshes git).
    pub(crate) fn reload_active_project(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.refresh_active_explorer(cx);
        // Reopens the tab list (only files that still exist). Collapses splits (they point at old contents).
        self.split_editor = None;
        self.open_slot_files(window, cx);
        self.refresh_git_status(cx);
        self.update_agent_destination(cx);
        cx.notify();
    }

    // ── git operations panel (M8: Source Control; commit / stage / push / pull / new branch) ──

    /// Toggles the git operations panel with the explorer (⌃⇧G). When open, it occupies the left column and takes focus.
    pub(crate) fn toggle_git_panel(
        &mut self,
        _: &ToggleGitPanel,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let was_open = self.git_panel_open(cx);
        self.git_panel
            .update(cx, |panel, cx| panel.set_open(!was_open, cx));
        if was_open {
            // Closing → return focus to the editor if there is one.
            if let Some(editor) = self.active_editor() {
                let handle = editor.read(cx).focus_handle(cx);
                window.focus(&handle, cx);
            }
        } else {
            self.chrome.show_left = true;
            self.chrome.show_herd = false;
            self.todo_panel
                .update(cx, |panel, cx| panel.set_open(false, cx));
            self.focus_git_input(window, cx);
            self.refresh_git_status(cx);
        }
        cx.notify();
    }

    /// Builds the Source Control panel. The commit message field is a flat `EditorView` (IME, ⌘V and undo work;
    /// Enter inserts a newline, ⌘⏎ commits). The field grows with input (same auto-grow as the composer).
    pub(crate) fn new_git_panel(
        theme: &Theme,
        accent: Hsla,
        cx: &mut Context<Self>,
    ) -> Entity<GitPanel> {
        let message = cx.new(|cx| EditorView::plain(theme.clone(), accent, false, cx));
        cx.subscribe(
            &message,
            |_workspace, _editor, event: &ComposerEvent, cx| {
                if matches!(event, ComposerEvent::ContentHeightChanged) {
                    cx.notify();
                }
            },
        )
        .detach();
        cx.new(|cx| GitPanel::new(message, cx))
    }

    /// Focuses the panel's input (the branch-name field if naming a branch, otherwise the commit message).
    pub(crate) fn focus_git_input(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let focus = {
            let panel = self.git_panel.read(cx);
            panel
                .branch_name
                .as_ref()
                .unwrap_or(&panel.message)
                .read(cx)
                .focus_handle(cx)
        };
        window.focus(&focus, cx);
    }

    /// Esc (`editor::Cancel` bubbled up from the input, or the panel itself has focus).
    /// While naming a branch, collapse only the input; otherwise close the panel.
    pub(crate) fn cancel_git_input(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let was_naming = self.git_panel.update(cx, |panel, cx| {
            let was_naming = panel.branch_name.take().is_some();
            if was_naming {
                cx.notify();
            }
            was_naming
        });
        if was_naming {
            self.focus_git_input(window, cx);
            return;
        }
        self.toggle_git_panel(&ToggleGitPanel, window, cx);
    }

    /// ⌘⏎ (`agent::SubmitPrompt`, bubbled from the input): create the branch if naming one, otherwise commit.
    pub(crate) fn submit_git_input(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.git_panel.read(cx).branch_name.is_some() {
            self.confirm_new_branch(window, cx);
        } else {
            self.git_commit(window, cx);
        }
    }

    /// Keys not bound in the keymap (also arrive from inside the input). Esc cancels when the panel itself
    /// has focus; ⌃⏎ commits as before (⌘⏎ arrives via the default keymap's
    /// `agent::SubmitPrompt`; Windows Ctrl+Enter goes there too).
    pub(crate) fn on_git_key_down(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event.keystroke.key.as_str() {
            "escape" => self.cancel_git_input(window, cx),
            "enter" if event.keystroke.modifiers.control => {
                cx.stop_propagation();
                self.submit_git_input(window, cx);
            }
            _ => {}
        }
    }

    /// Commits (stages everything first if nothing is staged). git hooks can take a while → background + busy.
    /// Failures (e.g. a hook blocked the commit) are shown as a toast with the reason.
    pub(crate) fn git_commit(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        self.commit_then_maybe_push(false, cx);
    }

    /// Commit & Push button: commits, then pushes when the commit succeeded.
    pub(crate) fn git_commit_and_push(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        self.commit_then_maybe_push(true, cx);
    }

    /// Commit ▾ → Amend: folds the staged changes (or just the reword, with an empty input) into
    /// the last commit. A written message replaces the last commit's message (`--amend -m`); an
    /// empty input keeps it (`--amend --no-edit`). Nothing is auto-staged, unlike commit — amend
    /// with nothing staged is the reword case, and surprise-staging is not what "amend" promises.
    pub(crate) fn git_amend(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        if self.git_is_busy(cx) {
            return;
        }
        let Some(worktree) = self.active_worktree() else {
            return;
        };
        let message_editor = self.git_panel.read(cx).message.clone();
        let written = {
            let text = message_editor.read(cx).plain_text();
            let trimmed = text.trim().to_string();
            (!trimmed.is_empty()).then_some(trimmed)
        };
        let git_panel = self.git_panel.clone();
        git_panel.update(cx, |panel, cx| {
            panel.disarm_discard(cx);
            panel.set_busy(true, cx);
        });
        let host = worktree.host().clone();
        let root = worktree.root().to_path_buf();
        let wrote_message = written.is_some();
        cx.spawn(async move |workspace, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { project::amend_on(host.as_ref(), &root, written.as_deref()) })
                .await;
            let _ = workspace.update(cx, |workspace, cx| {
                git_panel.update(cx, |panel, cx| panel.set_busy(false, cx));
                match result {
                    Ok(()) => {
                        // A reword via the empty input keeps the input empty; a written message
                        // was consumed by the amend.
                        if wrote_message {
                            message_editor.update(cx, |editor, cx| editor.clear(cx));
                        }
                    }
                    Err(error) => workspace.toast_git_failure(
                        i18n::t!("git.amend_failed"),
                        "git commit --amend",
                        &error,
                        cx,
                    ),
                }
                workspace.refresh_git_status(cx);
                cx.notify();
            });
        })
        .detach();
    }

    /// Commit ▾ → Sync: pull (fast-forward only) then push in one go. A pull failure stops the
    /// sync (pushing on top of a failed pull would diverge further); a push failure is toasted as
    /// such (the pull landed and reloading picks it up).
    pub(crate) fn git_sync(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.git_is_busy(cx) {
            return;
        }
        let Some(worktree) = self.active_worktree() else {
            return;
        };
        let root = worktree.root().to_path_buf();
        let host = worktree.host().clone();
        let Some(handle) = window.window_handle().downcast::<Workspace>() else {
            return;
        };
        let git_panel = self.git_panel.clone();
        git_panel.update(cx, |panel, cx| panel.set_busy(true, cx));
        // `Err((true, _))` = the **push** failed (the pull landed); `(false, _)` = the pull failed.
        cx.spawn(async move |_workspace, cx| {
            let result: Result<(), (bool, anyhow::Error)> = cx
                .background_executor()
                .spawn(async move {
                    project::pull_on(host.as_ref(), &root).map_err(|error| (false, error))?;
                    project::push_on(host.as_ref(), &root).map_err(|error| (true, error))?;
                    Ok(())
                })
                .await;
            let _ = handle.update(cx, |workspace, window, cx| {
                git_panel.update(cx, |panel, cx| panel.set_busy(false, cx));
                match result {
                    Ok(()) => {
                        workspace.reload_active_project(window, cx);
                        workspace.refresh_git_status(cx);
                    }
                    Err((push_failed, error)) => {
                        let (headline, command) = if push_failed {
                            (i18n::t!("git.push_failed"), "git push")
                        } else {
                            (i18n::t!("git.pull_failed"), "git pull")
                        };
                        workspace.toast_git_failure(headline, command, &error, cx);
                        workspace.refresh_git_status(cx);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Commit button's ▾ menu (window coordinates; like the branch menu, rendered as a workspace overlay).
    pub(crate) fn toggle_commit_menu(
        &mut self,
        position: Point<gpui::Pixels>,
        cx: &mut Context<Self>,
    ) {
        self.git_panel.update(cx, |panel, cx| {
            panel.commit_menu = match panel.commit_menu {
                Some(_) => None,
                None => Some(position),
            };
            cx.notify();
        });
        cx.notify();
    }

    pub(crate) fn hide_commit_menu(&mut self, cx: &mut Context<Self>) {
        self.git_panel.update(cx, |panel, cx| {
            if panel.commit_menu.take().is_some() {
                cx.notify();
            }
        });
        cx.notify();
    }

    /// Shared commit path. With `push`, chains `git push` after a successful commit; a push failure is
    /// toasted as such (the commit landed and the composer is cleared anyway). A pull is **not** chained
    /// (it can change files and reload the project — an explicit pull stays a deliberate act).
    fn commit_then_maybe_push(&mut self, push: bool, cx: &mut Context<Self>) {
        if self.git_is_busy(cx) {
            return;
        }
        let Some(worktree) = self.active_worktree() else {
            return;
        };
        let message_editor = self.git_panel.read(cx).message.clone();
        let message = message_editor.read(cx).plain_text();
        if message.trim().is_empty() {
            return;
        }
        let git_panel = self.git_panel.clone();
        git_panel.update(cx, |panel, cx| {
            panel.disarm_discard(cx);
            panel.set_busy(true, cx);
        });
        let host = worktree.host().clone();
        let root = worktree.root().to_path_buf();
        // `Err((true, _))` = the **push** failed (the commit landed); `(false, _)` = the commit failed.
        cx.spawn(async move |workspace, cx| {
            let result: Result<(), (bool, anyhow::Error)> = cx
                .background_executor()
                .spawn(async move {
                    let changes = project::git_changes_on(host.as_ref(), &root);
                    if changes.is_empty() {
                        return Err((
                            false,
                            anyhow::anyhow!("{}", i18n::t!("git.no_commit_changes")),
                        ));
                    }
                    if !changes.iter().any(|change| change.staged.is_some()) {
                        project::stage_all_on(host.as_ref(), &root)
                            .map_err(|error| (false, error))?;
                    }
                    project::commit_on(host.as_ref(), &root, &message)
                        .map_err(|error| (false, error))?;
                    if push {
                        project::push_on(host.as_ref(), &root).map_err(|error| (true, error))?;
                    }
                    Ok(())
                })
                .await;
            let _ = workspace.update(cx, |workspace, cx| {
                git_panel.update(cx, |panel, cx| panel.set_busy(false, cx));
                match result {
                    Ok(()) => message_editor.update(cx, |editor, cx| editor.clear(cx)),
                    Err((push_failed, error)) => {
                        if push_failed {
                            message_editor.update(cx, |editor, cx| editor.clear(cx));
                            workspace.toast_git_failure(
                                i18n::t!("git.push_failed"),
                                "git push",
                                &error,
                                cx,
                            );
                        } else {
                            workspace.toast_git_failure(
                                i18n::t!("git.commit_failed"),
                                "git commit",
                                &error,
                                cx,
                            );
                        }
                    }
                }
                workspace.refresh_git_status(cx);
                cx.notify();
            });
        })
        .detach();
    }

    /// Reports git / gh failures. The toast shows a headline + a gist of the reason (first few lines with `hint:` lines removed);
    /// output that does not fit (e.g. hook output) can be read in full by clicking through to the `<command> output` tab.
    pub(crate) fn toast_git_failure(
        &mut self,
        headline: String,
        command: &str,
        error: &anyhow::Error,
        cx: &mut Context<Self>,
    ) {
        eprintln!("{headline}: {error:#}");
        let output = project::failure_output(error);
        let (gist, truncated) = failure_gist(&output);
        let text = if gist.is_empty() {
            headline
        } else {
            format!("{headline}\n{gist}")
        };
        let details = truncated.then(|| {
            (
                SharedString::from(i18n::t!("git.output_title", "command" => command)),
                output,
            )
        });
        self.push_failure_toast(SharedString::from(text), details, cx);
    }

    /// Common helper that runs stage/unstage operations in the background and refreshes git state afterwards.
    /// Failures are toasted with `headline` (an already-translated headline) and the `command` output.
    pub(crate) fn run_git_index_op(
        &mut self,
        headline: String,
        command: &'static str,
        operation: impl FnOnce(Arc<dyn Host>, PathBuf) -> anyhow::Result<()> + Send + 'static,
        cx: &mut Context<Self>,
    ) {
        let Some(worktree) = self.active_worktree() else {
            return;
        };
        let host = worktree.host().clone();
        let root = worktree.root().to_path_buf();
        self.git_panel
            .update(cx, |panel, cx| panel.disarm_discard(cx));
        cx.spawn(async move |workspace, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { operation(host, root) })
                .await;
            let _ = workspace.update(cx, |workspace, cx| {
                if let Err(error) = result {
                    workspace.toast_git_failure(headline, command, &error, cx);
                }
                workspace.refresh_git_status(cx);
                cx.notify();
            });
        })
        .detach();
    }

    /// Stages one file.
    pub(crate) fn git_stage(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        self.run_git_index_op(
            i18n::t!("git.stage_failed"),
            "git add",
            move |host, root| project::stage_path_on(host.as_ref(), &root, &path),
            cx,
        );
    }

    /// Unstages one file.
    pub(crate) fn git_unstage(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        self.run_git_index_op(
            i18n::t!("git.unstage_failed"),
            "git restore --staged",
            move |host, root| project::unstage_path_on(host.as_ref(), &root, &path),
            cx,
        );
    }

    /// Stages all changes.
    pub(crate) fn git_stage_all(&mut self, cx: &mut Context<Self>) {
        self.run_git_index_op(
            i18n::t!("git.stage_failed"),
            "git add -A",
            |host, root| project::stage_all_on(host.as_ref(), &root),
            cx,
        );
    }

    /// Arms / disarms the two-step discard confirm on an unstaged row (first click arms red, the
    /// second one discards). The confirm state lives on the panel (`discard_pending`).
    pub(crate) fn toggle_git_discard(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        self.git_panel
            .update(cx, |panel, cx| panel.toggle_discard_pending(&path, cx));
    }

    /// Discards one file's changes (unstaged rows; [`project::discard_path_on`] = restore to HEAD).
    /// Untracked files are never deleted here (an agent may have just created them) — a toast points
    /// to the explorer instead.
    pub(crate) fn git_discard(&mut self, path: PathBuf, kind: StatusKind, cx: &mut Context<Self>) {
        if kind == StatusKind::Untracked {
            self.push_toast(
                SharedString::from(i18n::t!("git.discard_untracked")),
                self.accent(),
                cx,
            );
            return;
        }
        self.git_panel
            .update(cx, |panel, cx| panel.disarm_discard(cx));
        let Some(worktree) = self.active_worktree() else {
            return;
        };
        let host = worktree.host().clone();
        let root = worktree.root().to_path_buf();
        let git_panel = self.git_panel.clone();
        git_panel.update(cx, |panel, cx| panel.set_busy(true, cx));
        cx.spawn(async move |workspace, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { project::discard_path_on(host.as_ref(), &root, &path) })
                .await;
            let _ = workspace.update(cx, |workspace, cx| {
                git_panel.update(cx, |panel, cx| panel.set_busy(false, cx));
                match result {
                    Ok(project::DiscardOutcome::Restored) => {}
                    Ok(project::DiscardOutcome::Untracked) => {
                        workspace.push_toast(
                            SharedString::from(i18n::t!("git.discard_untracked")),
                            workspace.accent(),
                            cx,
                        );
                    }
                    Err(error) => workspace.toast_git_failure(
                        i18n::t!("git.discard_failed"),
                        "git restore",
                        &error,
                        cx,
                    ),
                }
                workspace.refresh_git_status(cx);
                cx.notify();
            });
        })
        .detach();
    }

    /// Pushes (in the background). Does not block the UI.
    pub(crate) fn git_push(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.run_git_remote(true, window, cx);
    }

    /// Pulls (in the background). Reloads the project afterwards (fast-forward can change files).
    pub(crate) fn git_pull(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.run_git_remote(false, window, cx);
    }

    /// Runs push/pull on the background executor and refreshes git state when done.
    pub(crate) fn run_git_remote(
        &mut self,
        is_push: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.git_is_busy(cx) {
            return;
        }
        let Some(worktree) = self.active_worktree() else {
            return;
        };
        let root = worktree.root().to_path_buf();
        let host = worktree.host().clone();
        let Some(handle) = window.window_handle().downcast::<Workspace>() else {
            return;
        };
        let git_panel = self.git_panel.clone();
        git_panel.update(cx, |panel, cx| panel.set_busy(true, cx));
        cx.spawn(async move |_workspace, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    if is_push {
                        project::push_on(host.as_ref(), &root)
                    } else {
                        project::pull_on(host.as_ref(), &root)
                    }
                })
                .await;
            let _ = handle.update(cx, |workspace, window, cx| {
                git_panel.update(cx, |panel, cx| panel.set_busy(false, cx));
                match result {
                    Ok(()) if !is_push => workspace.reload_active_project(window, cx),
                    Ok(()) => workspace.refresh_git_status(cx),
                    Err(error) => {
                        let (headline, command) = if is_push {
                            (i18n::t!("git.push_failed"), "git push")
                        } else {
                            (i18n::t!("git.pull_failed"), "git pull")
                        };
                        workspace.toast_git_failure(headline, command, &error, cx);
                        workspace.refresh_git_status(cx);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// GitHub PR operations (`gh`, in the background). `create=true` opens the PR creation page; false opens the PR/repository.
    /// Runs on the same host as git, so it works for remote projects too (browser handling is delegated to gh).
    pub(crate) fn github_action(
        &mut self,
        create: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.git_is_busy(cx) {
            return;
        }
        let Some(worktree) = self.active_worktree() else {
            return;
        };
        let root = worktree.root().to_path_buf();
        let host = worktree.host().clone();
        let Some(handle) = window.window_handle().downcast::<Workspace>() else {
            return;
        };
        let git_panel = self.git_panel.clone();
        git_panel.update(cx, |panel, cx| panel.set_busy(true, cx));
        cx.spawn(async move |_workspace, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    if create {
                        project::create_pr_on(host.as_ref(), &root)
                    } else {
                        project::open_pr_web_on(host.as_ref(), &root)
                    }
                })
                .await;
            let _ = handle.update(cx, |workspace, _window, cx| {
                git_panel.update(cx, |panel, cx| panel.set_busy(false, cx));
                if let Err(error) = result {
                    let (headline, command) = if create {
                        (i18n::t!("git.pr_create_failed"), "gh pr create")
                    } else {
                        (i18n::t!("git.pr_open_failed"), "gh pr view")
                    };
                    workspace.toast_git_failure(headline, command, &error, cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Generates a commit message with AI (passes the diff to the default agent's CLI, in the background).
    /// On success, pours it into the composer input. An AI-agent-native git experience. Failures also
    /// stay as an inline line under the input ([`GitPanel::set_generation_error`]) — the toast alone
    /// disappears after 12 s, which reads as "the button did nothing".
    pub(crate) fn generate_commit_message(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.git_is_busy(cx) {
            eprintln!("[git-ai] ignored: a git operation is already running");
            return;
        }
        let template = match agent_panel::default_oneshot_or_reason(cx) {
            Ok(template) => template,
            Err(reason) => {
                eprintln!("[git-ai] no usable default agent: {reason}");
                let accent = self.accent();
                self.push_toast(SharedString::from(reason), accent, cx);
                return;
            }
        };
        // Instruction: the `commit_message_prompt` setting, or the built-in Conventional Commits text.
        let prompt =
            project::commit_message_prompt(&settings::get(cx).commit_message_prompt).to_string();
        let Some(worktree) = self.active_worktree() else {
            eprintln!("[git-ai] ignored: no active project");
            return;
        };
        let root = worktree.root().to_path_buf();
        let host = worktree.host().clone();
        let Some(handle) = window.window_handle().downcast::<Workspace>() else {
            return;
        };
        let git_panel = self.git_panel.clone();
        git_panel.update(cx, |panel, cx| {
            panel.set_generation_error(None, cx);
            panel.set_busy(true, cx);
        });
        eprintln!("[git-ai] generating (root {})", root.display());
        let started = std::time::Instant::now();
        cx.spawn(async move |_workspace, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    project::ai_commit_message_on(host.as_ref(), &root, &template, &prompt)
                })
                .await;
            let _ = handle.update(cx, |workspace, _window, cx| {
                git_panel.update(cx, |panel, cx| panel.set_busy(false, cx));
                match result {
                    Ok(message) => {
                        eprintln!(
                            "[git-ai] done in {:.1?} ({} chars)",
                            started.elapsed(),
                            message.len()
                        );
                        let editor = git_panel.read(cx).message.clone();
                        editor.update(cx, |editor, cx| editor.set_plain_text(&message, cx));
                    }
                    Err(error) => {
                        eprintln!("[git-ai] failed after {:.1?}: {error:#}", started.elapsed());
                        let one_line = one_line_error(&error);
                        git_panel.update(cx, |panel, cx| {
                            panel.set_generation_error(Some(one_line), cx)
                        });
                        workspace.toast_git_failure(
                            i18n::t!("git.ai_message_failed"),
                            "AI",
                            &error,
                            cx,
                        );
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Puts the git panel's input row into "new branch name" mode (＋ button). The field is a proper IME-aware
    /// single-line `EditorView` (⏎ creates, Esc cancels).
    pub(crate) fn start_new_branch(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let accent = self.accent();
        let editor = cx.new(|cx| EditorView::plain(self.theme.clone(), accent, true, cx));
        cx.subscribe_in(
            &editor,
            window,
            |workspace, _editor, event: &ComposerEvent, window, cx| {
                if matches!(event, ComposerEvent::Submit) {
                    workspace.confirm_new_branch(window, cx);
                }
            },
        )
        .detach();
        self.git_panel.update(cx, |panel, cx| {
            panel.branch_name = Some(editor);
            cx.notify();
        });
        self.focus_git_input(window, cx);
    }

    /// Creates and switches to the branch name being typed → reloads the project.
    pub(crate) fn confirm_new_branch(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let name = self
            .git_panel
            .read(cx)
            .branch_name
            .as_ref()
            .map(|editor| editor.read(cx).plain_text())
            .unwrap_or_default()
            .trim()
            .to_string();
        if name.is_empty() {
            self.git_panel.update(cx, |panel, cx| {
                panel.branch_name = None;
                cx.notify();
            });
            self.focus_git_input(window, cx);
            return;
        }
        let Some(worktree) = self.active_worktree() else {
            return;
        };
        let Some(handle) = window.window_handle().downcast::<Workspace>() else {
            return;
        };
        let host = worktree.host().clone();
        let root = worktree.root().to_path_buf();
        cx.spawn(async move |_workspace, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { project::create_branch_on(host.as_ref(), &root, &name) })
                .await;
            let _ = handle.update(cx, |workspace, window, cx| {
                match result {
                    Ok(()) => {
                        workspace.git_panel.update(cx, |panel, cx| {
                            panel.branch_name = None;
                            cx.notify();
                        });
                        workspace.reload_active_project(window, cx);
                        workspace.focus_git_input(window, cx);
                    }
                    Err(error) => workspace.toast_git_failure(
                        i18n::t!("git.branch_create_failed"),
                        "git switch -c",
                        &error,
                        cx,
                    ),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Deletes a branch from the ⎇ menu (git refuses unmerged branches with `-d` = the safe side).
    /// git also refuses a branch checked out in another worktree → detect this up front and guide with a **clear toast**
    /// (the old implementation let the failure disappear into eprintln). Both success and failure are shown via push_toast.
    pub(crate) fn delete_git_branch(&mut self, branch: String, cx: &mut Context<Self>) {
        self.close_branch_menu(cx);
        let Some(worktree) = self.active_worktree() else {
            return;
        };
        let host = worktree.host().clone();
        let root = worktree.root().to_path_buf();
        let branch_for_msg = branch.clone();
        let git_panel = self.git_panel.clone();
        git_panel.update(cx, |panel, cx| panel.set_busy(true, cx));
        cx.spawn(async move |workspace, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    // git refuses to delete a branch checked out in another worktree → stop with a clear message first.
                    if project::git_worktrees_on(host.as_ref(), &root)
                        .into_iter()
                        .any(|worktree| worktree.branch.as_deref() == Some(branch.as_str()))
                    {
                        anyhow::bail!(
                            "{}",
                            i18n::t!("git.branch_used_by_worktree", "branch" => branch.clone())
                        );
                    }
                    project::delete_branch_on(host.as_ref(), &root, &branch, false)
                })
                .await;
            let _ = workspace.update(cx, |workspace, cx| {
                git_panel.update(cx, |panel, cx| panel.set_busy(false, cx));
                match result {
                    Ok(()) => {
                        workspace.push_toast(
                            SharedString::from(
                                i18n::t!("git.branch_deleted", "branch" => branch_for_msg),
                            ),
                            workspace.accent(),
                            cx,
                        );
                        workspace.refresh_git_status(cx);
                    }
                    Err(error) => workspace.push_toast(
                        SharedString::from(format!("{error:#}")),
                        workspace.accent(),
                        cx,
                    ),
                }
                cx.notify();
            });
        })
        .detach();
    }

    // ── LSP (language servers, M7; extension → server registry) ──

    // Starts a language server matching the active file's language (if needed).
    // Rebinds when moving to another project or language. Does nothing for extensions with no registered server
    // (existing connections are preserved = diagnostics remain when you return to the other tab).
}

/// Flattens an error chain into one short line for the inline ✨ error under the input
/// (causes join with `·`; anything past 160 characters is cut).
fn one_line_error(error: &anyhow::Error) -> String {
    let mut line = format!("{error:#}").replace(['\n', '\r'], " · ");
    line = line.trim().to_string();
    if line.chars().count() > 160 {
        let mut cut: String = line.chars().take(160).collect();
        cut.push('…');
        line = cut;
    }
    line
}

/// Gist of a failure's output (enough for one toast). Drops git's `hint:` lines and blank lines, keeping the first 3 lines and up to 240 characters.
/// True if any lines/characters were dropped (the full text is read in another tab).
fn failure_gist(output: &str) -> (String, bool) {
    const MAX_LINES: usize = 3;
    const MAX_CHARS: usize = 240;
    let lines: Vec<&str> = output
        .lines()
        .map(str::trim_end)
        .filter(|line| !line.trim().is_empty())
        .collect();
    let kept: Vec<&str> = lines
        .iter()
        .copied()
        .filter(|line| !line.starts_with("hint:"))
        .take(MAX_LINES)
        .collect();
    let mut truncated = kept.len() < lines.len();
    let mut gist = kept.join("\n");
    if gist.chars().count() > MAX_CHARS {
        gist = format!("{}…", gist.chars().take(MAX_CHARS).collect::<String>());
        truncated = true;
    }
    (gist, truncated)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failure_gist_keeps_short_output_whole() {
        let (gist, truncated) = failure_gist("fatal: not a git repository\n");
        assert_eq!(gist, "fatal: not a git repository");
        assert!(!truncated);
    }

    #[test]
    fn failure_gist_drops_hints_and_offers_the_rest() {
        let push =
            "To github.com:owner/repo.git\n ! [rejected]        main -> main (fetch first)\n\
            error: failed to push some refs to 'github.com:owner/repo.git'\n\
            hint: Updates were rejected because the remote contains work that you do not\n\
            hint: have locally.\n";
        let (gist, truncated) = failure_gist(push);
        assert_eq!(gist.lines().count(), 3);
        assert!(gist.contains("[rejected]") && gist.contains("error: failed to push"));
        assert!(!gist.contains("hint:"));
        assert!(
            truncated,
            "Dropping hints should allow reading the full text"
        );

        // Long hook output is truncated to the beginning (full text in another tab).
        let hook: String = (1..=10)
            .map(|line| format!("lint error {line}\n"))
            .collect();
        let (gist, truncated) = failure_gist(&hook);
        assert_eq!(gist, "lint error 1\nlint error 2\nlint error 3");
        assert!(truncated);
    }

    /// Source Control panel (acceptance): clicking a change row opens a diff tab. The commit field supports ⌘V, typing and undo;
    /// if a ⌘⏎ commit is stopped by a pre-commit hook, a toast with the hook output (and full text) appears
    /// and the message is preserved.
    #[cfg(unix)]
    #[gpui::test]
    fn git_panel_rows_open_diffs_and_hook_failures_reach_a_toast(cx: &mut gpui::TestAppContext) {
        use std::os::unix::fs::PermissionsExt as _;
        let root = std::env::temp_dir().join(format!(
            "mycoder_git_panel_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|elapsed| elapsed.as_nanos())
                .unwrap_or(0)
        ));
        let repo = root.join("repo");
        std::fs::create_dir_all(repo.join("hooks")).unwrap();
        let git = |args: &[&str]| {
            child_process::command("git")
                .current_dir(&repo)
                .args(args)
                .output()
                .map(|output| output.status.success())
                .unwrap_or(false)
        };
        if !git(&["init", "-q"]) {
            return; // skip in environments without git
        }
        for (key, value) in [
            ("user.email", "t@example.com"),
            ("user.name", "tester"),
            ("commit.gpgsign", "false"),
            ("core.hooksPath", "hooks"),
        ] {
            assert!(git(&["config", key, value]));
        }
        std::fs::write(repo.join("a.txt"), "one\n").unwrap();
        assert!(git(&["add", "-A"]) && git(&["commit", "-q", "-m", "init"]));
        std::fs::write(repo.join("a.txt"), "two\n").unwrap();
        let hook = repo.join("hooks").join("pre-commit");
        std::fs::write(
            &hook,
            "#!/bin/sh\nfor n in 1 2 3 4 5; do echo \"pre-commit: lint error $n\" >&2; done\nexit 1\n",
        )
        .unwrap();
        std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();

        let settings_path = root.join("settings.json");
        std::fs::write(
            &settings_path,
            r#"{"onboarded":true,"agent_prewarm":false}"#,
        )
        .unwrap();
        cx.update(|cx| {
            settings::init(Some(settings_path), None, cx);
            // Install the default keymap so ⌘V / ⌘Z / ⌘⏎ go through as real keystrokes.
            let bindings = keymap_core::load_bindings(keymap_core::DEFAULT_KEYMAP_JSON, cx)
                .expect("Could load the default keymap");
            cx.bind_keys(bindings);
        });
        let (workspace, cx) =
            cx.add_window_view(|_, cx| Workspace::new(vec![repo.clone()], Theme::dark(), None, cx));
        workspace.update_in(cx, |workspace, window, cx| {
            for session in &mut workspace.project_sessions.sessions {
                session._watch = None;
                session._watch_pump = None;
                session
                    .terminal_dock
                    .update(cx, |dock, _| dock.use_test_terminals());
            }
            workspace.toggle_git_panel(&ToggleGitPanel, window, cx);
        });
        cx.run_until_parked();

        // Click a change row → diff tab against HEAD.
        let row = cx
            .debug_bounds("git-unstaged-0")
            .expect("Change rows are rendered in the Source Control panel");
        cx.simulate_mouse_down(row.center(), MouseButton::Left, gpui::Modifiers::none());
        cx.run_until_parked();
        workspace.update_in(cx, |workspace, _window, cx| {
            let tab = &workspace.tabs[workspace.active_tab];
            assert_eq!(
                tab.path.file_name().and_then(|name| name.to_str()),
                Some("a.txt ⇄ HEAD")
            );
            let text = tab
                .editor()
                .map(|editor| editor.read(cx).plain_text())
                .unwrap_or_default();
            assert!(text.contains("-one") && text.contains("+two"), "{text}");
        });

        // Commit field: ⌘V (test clipboard), typing (same input path as IME), ⌘Z.
        workspace.update_in(cx, |workspace, window, cx| {
            workspace.focus_git_input(window, cx)
        });
        cx.write_to_clipboard(gpui::ClipboardItem::new_string("fix: pasted".to_string()));
        cx.simulate_keystrokes("cmd-v");
        cx.simulate_input(" typed");
        cx.run_until_parked();
        let message = |workspace: &Workspace, cx: &App| {
            workspace.git_panel.read(cx).message.read(cx).plain_text()
        };
        workspace.update_in(cx, |workspace, _window, cx| {
            assert_eq!(message(workspace, cx), "fix: pasted typed");
        });
        // ⌘Z undoes the typing (at the buffer's undo granularity). It does not undo the paste.
        cx.simulate_keystrokes("cmd-z");
        cx.run_until_parked();
        workspace.update_in(cx, |workspace, _window, cx| {
            let undone = message(workspace, cx);
            assert!(
                undone.len() < "fix: pasted typed".len() && undone.starts_with("fix: pasted"),
                "⌘Z did not undo the typing: {undone}"
            );
            let editor = workspace.git_panel.read(cx).message.clone();
            editor.update(cx, |editor, cx| editor.set_plain_text("fix: pasted", cx));
        });

        // ⌘⏎ commits → pre-commit blocks → toast with hook output. The message remains.
        cx.simulate_keystrokes("cmd-enter");
        cx.run_until_parked();
        workspace.update_in(cx, |workspace, _window, cx| {
            let toasts = workspace.toast_snapshot();
            let (text, has_details) = toasts.last().cloned().expect("A failure toast appears");
            assert!(text.contains("pre-commit: lint error 1"), "{text}");
            assert!(
                has_details,
                "Five lines of output don't fit the gist, so full text is available"
            );
            assert_eq!(
                message(workspace, cx),
                "fix: pasted",
                "Does not clear the message on failure"
            );
        });
        // ⌃⏎ also attempts a commit as before (no newline inserted).
        cx.simulate_keystrokes("ctrl-enter");
        cx.run_until_parked();
        workspace.update_in(cx, |workspace, _window, cx| {
            assert_eq!(
                workspace.toast_snapshot().len(),
                2,
                "⌃⏎ also attempts a commit"
            );
            assert_eq!(
                message(workspace, cx),
                "fix: pasted",
                "⌃⏎ inserted a newline"
            );
            for session in workspace.project_sessions.sessions.iter_mut() {
                session._watch = None;
                session._watch_pump = None;
            }
        });
        let count = child_process::command("git")
            .current_dir(&repo)
            .args(["rev-list", "--count", "HEAD"])
            .output()
            .unwrap();
        assert_eq!(
            String::from_utf8_lossy(&count.stdout).trim(),
            "1",
            "The hook blocked it, so no new commit"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn failure_gist_clips_long_lines() {
        let (gist, truncated) = failure_gist(&"x".repeat(500));
        assert_eq!(gist.chars().count(), 241, "240 characters + …");
        assert!(gist.ends_with('…') && truncated);
    }

    /// The commit ▾ menu's Amend: folds staged changes into the last commit (message replaced and
    /// the input cleared), rewords with an empty input (message kept), and Sync without a remote
    /// stops at the pull with a "Couldn't pull" toast.
    #[cfg(unix)]
    #[gpui::test]
    fn amend_folds_staged_changes_and_sync_reports_a_missing_remote(cx: &mut gpui::TestAppContext) {
        let root = std::env::temp_dir().join(format!(
            "mycoder_git_amend_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|elapsed| elapsed.as_nanos())
                .unwrap_or(0)
        ));
        let repo = root.join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        let git = |args: &[&str]| {
            child_process::command("git")
                .current_dir(&repo)
                .args(args)
                .status()
                .map(|status| status.success())
                .unwrap_or(false)
        };
        let git_out = |args: &[&str]| {
            child_process::command("git")
                .current_dir(&repo)
                .args(args)
                .output()
                .map(|output| String::from_utf8_lossy(&output.stdout).trim().to_string())
                .unwrap_or_default()
        };
        if !git(&["init", "-q"]) {
            return; // skip in environments without git
        }
        for (key, value) in [
            ("user.email", "t@example.com"),
            ("user.name", "tester"),
            ("commit.gpgsign", "false"),
        ] {
            assert!(git(&["config", key, value]), "git config {key}");
        }
        std::fs::write(repo.join("a.txt"), "one\n").unwrap();
        assert!(git(&["add", "-A"]));
        assert!(git(&["commit", "-q", "-m", "init"]));

        let settings_path = root.join("settings.json");
        std::fs::write(
            &settings_path,
            r#"{"onboarded":true,"agent_prewarm":false}"#,
        )
        .unwrap();
        cx.update(|cx| settings::init(Some(settings_path), None, cx));
        let (workspace, cx) =
            cx.add_window_view(|_, cx| Workspace::new(vec![repo.clone()], Theme::dark(), None, cx));
        workspace.update_in(cx, |workspace, _window, _cx| {
            for session in &mut workspace.project_sessions.sessions {
                session._watch = None;
                session._watch_pump = None;
            }
        });
        cx.run_until_parked();

        // Amend with a written message: the staged change folds into the last commit, the message
        // is replaced, the input clears, and no new commit appears.
        std::fs::write(repo.join("a.txt"), "two\n").unwrap();
        assert!(git(&["add", "-A"]));
        workspace.update_in(cx, |workspace, window, cx| {
            let editor = workspace.git_panel.read(cx).message.clone();
            editor.update(cx, |editor, cx| editor.set_plain_text("amended!", cx));
            workspace.git_amend(window, cx);
        });
        cx.run_until_parked();
        assert_eq!(
            git_out(&["rev-list", "--count", "HEAD"]),
            "1",
            "amend does not add a commit"
        );
        assert_eq!(git_out(&["log", "-1", "--format=%s"]), "amended!");
        assert_eq!(
            std::fs::read_to_string(repo.join("a.txt")).unwrap(),
            "two\n",
            "the staged change is in the amended commit"
        );
        workspace.update_in(cx, |workspace, _window, cx| {
            let editor = workspace.git_panel.read(cx).message.clone();
            assert_eq!(
                editor.read(cx).plain_text(),
                "",
                "a written message is consumed by the amend"
            );
        });

        // Amend with an empty input = reword (`--no-edit` keeps the last message, no error).
        workspace.update_in(cx, |workspace, window, cx| {
            workspace.git_amend(window, cx);
        });
        cx.run_until_parked();
        assert_eq!(git_out(&["log", "-1", "--format=%s"]), "amended!");
        assert_eq!(git_out(&["rev-list", "--count", "HEAD"]), "1");

        // Sync without a remote: the pull half fails → "Couldn't pull" toast (and no push attempt).
        workspace.update_in(cx, |workspace, window, cx| {
            workspace.git_sync(window, cx);
        });
        cx.run_until_parked();
        workspace.update_in(cx, |workspace, _window, _cx| {
            let (text, _) = workspace
                .toast_snapshot()
                .last()
                .cloned()
                .expect("the failed pull is toasted");
            assert!(text.contains("Couldn't pull"), "{text}");
        });
        let _ = std::fs::remove_dir_all(&root);
    }
}
