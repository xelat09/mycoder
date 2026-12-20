use crate::workspace::*;

/// An intent from the Git workspace that needs a `Window` (or a full workspace
/// context) to run. Panel events are window-less, so they are queued here and
/// drained by `process_pending_shell_effects`.
#[derive(Clone)]
pub(crate) enum PendingGitAction {
    Stage(PathBuf),
    Unstage(PathBuf),
    StageAll,
    UnstageAll,
    Discard {
        path: PathBuf,
        kind: StatusKind,
        untracked: bool,
    },
    Commit,
    CommitAndPush,
    Amend,
    Sync,
    Push,
    Pull,
    PullStrategy(String),
    PushForce,
    Fetch,
    ApplyHunk {
        patch: String,
        reverse: bool,
    },
    ResolveConflict {
        path: PathBuf,
        ours: bool,
    },
    CreateBranch(String),
    NewBranch,
    ShowBranches,
    SwitchBranch(String),
    DeleteBranch(String),
    CheckoutTag(String),
    DeleteTag(String),
    MergeBranch(String),
    RebaseBranch(String),
    CherryPick(String),
    CherryPickMany(Vec<String>),
    RevertMany(Vec<String>),
    ResetTo {
        oid: String,
        mode: String,
    },
    PushUpToCommit(String),
    CreateTag {
        name: String,
        oid: String,
    },
    PushTag(String),
    InteractiveRebase {
        upstream: String,
        todo: Vec<(String, String)>,
    },
    WorktreeSync {
        target: PathBuf,
        main_branch: String,
        strategy: String,
    },
    ResolveConflictContent {
        path: PathBuf,
        content: String,
    },
    AbortOperation(String),
    ContinueOperation(String),
    StashPush(Option<String>),
    StashApply(String),
    StashPop(String),
    StashDrop(String),
    SaveShelf(Option<String>),
    ApplyShelf {
        name: String,
        keep: bool,
    },
    DeleteShelf(String),
    AddRemote {
        name: String,
        url: String,
    },
    SetRemoteUrl {
        name: String,
        url: String,
    },
    RemoveRemote(String),
    AddWorktree {
        path: PathBuf,
        branch: String,
        create: bool,
    },
    RemoveWorktree(PathBuf),
    OpenPr,
    CreatePr,
    GenerateMessage,
}

impl PendingGitAction {
    /// Map a panel event to an action, or `None` when the workspace handles it
    /// immediately (reads, diff opening, toasts).
    pub(crate) fn from_event(event: &git_ui::GitPanelEvent) -> Option<Self> {
        use git_ui::GitPanelEvent as E;
        Some(match event {
            E::Stage(path) => Self::Stage(path.clone()),
            E::Unstage(path) => Self::Unstage(path.clone()),
            E::StageAll => Self::StageAll,
            E::UnstageAll => Self::UnstageAll,
            E::Discard {
                path,
                kind,
                untracked,
            } => Self::Discard {
                path: path.clone(),
                kind: *kind,
                untracked: *untracked,
            },
            E::Commit => Self::Commit,
            E::CommitAndPush => Self::CommitAndPush,
            E::Amend => Self::Amend,
            E::Sync => Self::Sync,
            E::Push => Self::Push,
            E::Pull => Self::Pull,
            E::PullStrategy(strategy) => Self::PullStrategy(strategy.clone()),
            E::PushForce => Self::PushForce,
            E::Fetch => Self::Fetch,
            E::CreateBranch(name) => Self::CreateBranch(name.clone()),
            E::NewBranch => Self::NewBranch,
            E::ShowBranches => Self::ShowBranches,
            E::ApplyHunk { patch, reverse } => Self::ApplyHunk {
                patch: patch.clone(),
                reverse: *reverse,
            },
            E::ResolveConflict { path, ours } => Self::ResolveConflict {
                path: path.clone(),
                ours: *ours,
            },
            E::SwitchBranch(name) => Self::SwitchBranch(name.clone()),
            E::DeleteBranch(name) => Self::DeleteBranch(name.clone()),
            E::CheckoutTag(name) => Self::CheckoutTag(name.clone()),
            E::DeleteTag(name) => Self::DeleteTag(name.clone()),
            E::MergeBranch(name) => Self::MergeBranch(name.clone()),
            E::RebaseBranch(name) => Self::RebaseBranch(name.clone()),
            E::CherryPick(oid) => Self::CherryPick(oid.clone()),
            E::CherryPickMany(oids) => Self::CherryPickMany(oids.clone()),
            E::RevertMany(oids) => Self::RevertMany(oids.clone()),
            E::ResetTo { oid, mode } => Self::ResetTo {
                oid: oid.clone(),
                mode: mode.clone(),
            },
            E::PushUpToCommit(oid) => Self::PushUpToCommit(oid.clone()),
            E::CreateTag { name, oid } => Self::CreateTag {
                name: name.clone(),
                oid: oid.clone(),
            },
            E::PushTag(name) => Self::PushTag(name.clone()),
            E::RunInteractiveRebase { upstream, todo } => Self::InteractiveRebase {
                upstream: upstream.clone(),
                todo: todo.clone(),
            },
            E::RunWorktreeSync {
                target,
                main_branch,
                strategy,
            } => Self::WorktreeSync {
                target: target.clone(),
                main_branch: main_branch.clone(),
                strategy: strategy.clone(),
            },
            E::ResolveConflictContent { path, content } => Self::ResolveConflictContent {
                path: path.clone(),
                content: content.clone(),
            },
            E::AbortOperation(operation) => Self::AbortOperation(operation.clone()),
            E::ContinueOperation(operation) => Self::ContinueOperation(operation.clone()),
            E::StashPush(message) => Self::StashPush(message.clone()),
            E::StashApply(selector) => Self::StashApply(selector.clone()),
            E::StashPop(selector) => Self::StashPop(selector.clone()),
            E::StashDrop(selector) => Self::StashDrop(selector.clone()),
            E::SaveShelf(name) => Self::SaveShelf(name.clone()),
            E::ApplyShelf { name, keep } => Self::ApplyShelf {
                name: name.clone(),
                keep: *keep,
            },
            E::DeleteShelf(name) => Self::DeleteShelf(name.clone()),
            E::AddRemote { name, url } => Self::AddRemote {
                name: name.clone(),
                url: url.clone(),
            },
            E::SetRemoteUrl { name, url } => Self::SetRemoteUrl {
                name: name.clone(),
                url: url.clone(),
            },
            E::RemoveRemote(name) => Self::RemoveRemote(name.clone()),
            E::AddWorktree {
                path,
                branch,
                create,
            } => Self::AddWorktree {
                path: path.clone(),
                branch: branch.clone(),
                create: *create,
            },
            E::RemoveWorktree(path) => Self::RemoveWorktree(path.clone()),
            E::OpenPr => Self::OpenPr,
            E::CreatePr => Self::CreatePr,
            E::GenerateMessage => Self::GenerateMessage,
            E::Refresh
            | E::ClearCommitSelection
            | E::ToggleBlame
            | E::ToggleFileHistory
            | E::ToggleDiffFind
            | E::MoreDiffContext
            | E::OpenRebasePlan(_)
            | E::PreparePushUp(_)
            | E::PrepareWorktreeSync(_)
            | E::CancelWorktreeSync
            | E::OpenPathAt { .. }
            | E::ToggleConflict
            | E::OpenDiff(_)
            | E::OpenWorktree { .. }
            | E::Toast { .. } => return None,
        })
    }
}

/// A shelf write queued from the Git workspace.
enum ShelfOp {
    Save(Option<String>),
    Apply { name: String, keep: bool },
    Delete(String),
}

impl Workspace {
    pub(crate) fn git_panel_open(&self, _cx: &App) -> bool {
        self.chrome.show_git
    }

    pub(crate) fn git_is_busy(&self, cx: &App) -> bool {
        self.active_session().git_panel.read(cx).busy
    }

    pub(crate) fn close_branch_menu(&self, cx: &mut Context<Self>) -> bool {
        self.active_session().git_panel.update(cx, |panel, cx| {
            let was_open = panel.branch_menu.take().is_some();
            if was_open {
                cx.notify();
            }
            was_open
        })
    }

    pub(crate) fn toggle_branch_menu(&mut self, cx: &mut Context<Self>) {
        if self.close_branch_menu(cx) {
            return;
        }
        let Some(worktree) = self.active_worktree() else {
            return;
        };
        let host = worktree.host().clone();
        let root = worktree.root().to_path_buf();
        let git_panel = self.active_session_mut().git_panel.clone();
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
                let worktrees = worktrees
                    .into_iter()
                    .map(|worktree| git_core::WorktreeEntry {
                        path: worktree.path,
                        head: None,
                        branch: worktree.branch,
                        bare: false,
                        detached: false,
                        prunable: None,
                    })
                    .collect();
                git_panel.update(cx, |panel, cx| {
                    panel.branch_menu = Some(BranchMenuState {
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
        let git_panel = self.active_session_mut().git_panel.clone();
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
        let git_panel = self.active_session_mut().git_panel.clone();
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

    /// Reloads the active project after a branch switch etc. (rebuilds the tree, rereads open files, refreshes git).
    pub(crate) fn reload_active_project(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.refresh_active_explorer(cx);
        // Reopens the tab list (only files that still exist). Collapses splits (they point at old contents).
        self.active_session_mut().editor_area.split_editor = None;
        self.open_slot_files(window, cx);
        self.refresh_git_status(cx);
        self.update_agent_destination(cx);
        cx.notify();
    }

    // ── git operations panel (M8: Source Control; commit / stage / push / pull / new branch) ──

    /// Toggles the full-width Git surface. It replaces the left dock and the editor
    /// (the rail stays), so Git gets the whole width instead of a sidebar or a tab.
    pub(crate) fn toggle_git_panel(
        &mut self,
        _: &ToggleGitPanel,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.chat_mode() {
            return;
        }
        if self.chrome.show_git {
            self.chrome.show_git = false;
            if let Some(editor) = self.active_editor() {
                let handle = editor.read(cx).focus_handle(cx);
                window.focus(&handle, cx);
            }
            cx.notify();
            return;
        }
        self.chrome.show_git = true;
        self.chrome.show_settings = false;
        self.chrome.fleet_mode = false;
        self.exit_agent_full_screen(cx);
        self.select_surface(SurfaceSelection::Editor);
        let panel = self.active_session_mut().git_panel.clone();
        let target = self
            .active_worktree()
            .map(|worktree| (worktree.host().clone(), worktree.root().to_path_buf()));
        panel.update(cx, |panel, cx| match target {
            Some((host, root)) => panel.set_repository(host, root, cx),
            None => panel.refresh(cx),
        });
        let handle = panel.read(cx).focus.clone();
        window.focus(&handle, cx);
        cx.notify();
    }

    /// The full-width Git surface: the session's GitPanel with the whole center
    /// (and the left dock's space) to itself. The bottom dock stays available so
    /// Git commands can be run in a terminal without leaving the surface.
    pub(crate) fn render_git_surface(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        div()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .h_full()
            .flex()
            .flex_col()
            .child(
                div().flex_1().min_h_0().flex().child(
                    self.active_session()
                        .git_panel
                        .clone()
                        .cached(StyleRefinement::default().size_full()),
                ),
            )
            .when(self.chrome.show_bottom, |element| {
                element.child(self.render_bottom_dock(cx))
            })
            .into_any_element()
    }

    /// Builds the Git workspace view. The commit message field is a flat `EditorView`
    /// (IME, ⌘V and undo work; Enter inserts a newline, ⌘⏎ commits).
    pub(crate) fn new_git_panel(
        theme: &Theme,
        accent: Hsla,
        host: Option<Arc<dyn host::Host>>,
        root: Option<PathBuf>,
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
        let service = cx.new(|_| git_service::GitService::default());
        PanelRegistry::bind_git_service(&service, cx);
        cx.new(|cx| GitPanel::new(message, service, theme.clone(), accent, host, root, cx))
    }

    /// Focuses the panel's input (the branch-name field if naming a branch, otherwise the commit message).
    pub(crate) fn focus_git_input(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let focus = {
            let panel = self.active_session_mut().git_panel.read(cx);
            panel
                .branch_name
                .as_ref()
                .unwrap_or(&panel.message)
                .read(cx)
                .focus_handle(cx)
        };
        window.focus(&focus, cx);
    }

    /// ⌘⏎ (`agent::SubmitPrompt`, bubbled from the input): create the branch if naming one, otherwise commit.
    pub(crate) fn submit_git_input(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self
            .active_session_mut()
            .git_panel
            .read(cx)
            .branch_name
            .is_some()
        {
            self.confirm_new_branch(window, cx);
        } else {
            self.git_commit(window, cx);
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
        let message_editor = self.active_session_mut().git_panel.read(cx).message.clone();
        let written = {
            let text = message_editor.read(cx).plain_text();
            let trimmed = text.trim().to_string();
            (!trimmed.is_empty()).then_some(trimmed)
        };
        let git_panel = self.active_session_mut().git_panel.clone();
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
        let git_panel = self.active_session_mut().git_panel.clone();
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
        let message_editor = self.active_session_mut().git_panel.read(cx).message.clone();
        let message = message_editor.read(cx).plain_text();
        if message.trim().is_empty() {
            return;
        }
        let git_panel = self.active_session_mut().git_panel.clone();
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
        self.active_session_mut()
            .git_panel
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
        self.active_session_mut()
            .git_panel
            .update(cx, |panel, cx| panel.disarm_discard(cx));
        let Some(worktree) = self.active_worktree() else {
            return;
        };
        let host = worktree.host().clone();
        let root = worktree.root().to_path_buf();
        let git_panel = self.active_session_mut().git_panel.clone();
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

    /// Push/pull with live progress streamed into the Git panel.
    pub(crate) fn run_git_remote(
        &mut self,
        is_push: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if is_push {
            self.run_streaming_remote(
                i18n::t!("git.push_failed"),
                "git push",
                false,
                |host, root, cancel, live| {
                    git_core::ops::push_live(host.as_ref(), &root, false, &cancel, &live)
                },
                window,
                cx,
            )
        } else {
            self.run_streaming_remote(
                i18n::t!("git.pull_failed"),
                "git pull",
                true,
                |host, root, cancel, live| {
                    git_core::ops::pull_live(host.as_ref(), &root, None, &cancel, &live)
                },
                window,
                cx,
            )
        }
    }

    /// Fetch with live progress (does not touch the working tree).
    pub(crate) fn git_fetch(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.run_streaming_remote(
            i18n::t!("git.pull_failed"),
            "git fetch",
            false,
            |host, root, cancel, live| {
                git_core::ops::fetch_live(host.as_ref(), &root, &cancel, &live)
            },
            window,
            cx,
        )
    }

    /// Pull with an explicit integration strategy (`ff`, `merge`, `rebase`).
    pub(crate) fn git_pull_with(
        &mut self,
        strategy: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.run_streaming_remote(
            i18n::t!("git.pull_failed"),
            "git pull",
            true,
            move |host, root, cancel, live| {
                git_core::ops::pull_live(
                    host.as_ref(),
                    &root,
                    Some(git_core::ops::PullStrategy::parse(&strategy)),
                    &cancel,
                    &live,
                )
            },
            window,
            cx,
        )
    }

    /// Force push guarded by `--force-with-lease`.
    pub(crate) fn git_push_force(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.run_streaming_remote(
            i18n::t!("git.push_failed"),
            "git push --force-with-lease",
            false,
            |host, root, cancel, live| {
                git_core::ops::push_live(host.as_ref(), &root, true, &cancel, &live)
            },
            window,
            cx,
        )
    }

    /// Shared remote operation: busy indicator, background command, reload
    /// when the operation can change files, failure toast.
    fn run_remote_operation(
        &mut self,
        headline: String,
        label: &'static str,
        reload: bool,
        operation: impl FnOnce(std::sync::Arc<dyn host::Host>, PathBuf) -> anyhow::Result<()>
            + Send
            + 'static,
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
        let git_panel = self.active_session_mut().git_panel.clone();
        git_panel.update(cx, |panel, cx| panel.set_busy(true, cx));
        cx.spawn(async move |_workspace, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { operation(host, root) })
                .await;
            let _ = handle.update(cx, |workspace, window, cx| {
                git_panel.update(cx, |panel, cx| panel.set_busy(false, cx));
                match result {
                    Ok(()) if reload => workspace.reload_active_project(window, cx),
                    Ok(()) => workspace.refresh_git_status(cx),
                    Err(error) => {
                        workspace.toast_git_failure(headline, label, &error, cx);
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
        let git_panel = self.active_session_mut().git_panel.clone();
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
        let git_panel = self.active_session_mut().git_panel.clone();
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
        self.active_session_mut().git_panel.update(cx, |panel, cx| {
            panel.branch_name = Some(editor);
            cx.notify();
        });
        self.focus_git_input(window, cx);
    }

    /// Creates and switches to the branch name being typed → reloads the project.
    pub(crate) fn confirm_new_branch(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let name = self
            .active_session_mut()
            .git_panel
            .read(cx)
            .branch_name
            .as_ref()
            .map(|editor| editor.read(cx).plain_text())
            .unwrap_or_default()
            .trim()
            .to_string();
        if name.is_empty() {
            self.active_session_mut().git_panel.update(cx, |panel, cx| {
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
                        workspace
                            .active_session_mut()
                            .git_panel
                            .update(cx, |panel, cx| {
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
        let git_panel = self.active_session_mut().git_panel.clone();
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

    /// Run one queued Git workspace intent now that a `Window` is available.
    pub(crate) fn run_pending_git_action(
        &mut self,
        action: PendingGitAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match action {
            PendingGitAction::Stage(path) => self.git_stage(path, cx),
            PendingGitAction::Unstage(path) => self.git_unstage(path, cx),
            PendingGitAction::StageAll => self.git_stage_all(cx),
            PendingGitAction::UnstageAll => self.run_git_operation(
                i18n::t!("git.unstage_failed"),
                "git restore --staged",
                |host, root| git_core::ops::unstage_all(host, root),
                cx,
            ),
            PendingGitAction::Discard {
                path,
                kind,
                untracked,
            } => {
                if untracked {
                    self.run_git_operation(
                        i18n::t!("git.discard_failed"),
                        "git clean",
                        move |host, root| git_core::ops::discard(host, root, &path, true),
                        cx,
                    )
                } else {
                    self.git_discard(path, kind, cx)
                }
            }
            PendingGitAction::ApplyHunk { patch, reverse } => {
                let patch = patch.into_bytes();
                self.run_git_operation(
                    i18n::t!("git.stage_failed"),
                    "git apply --cached",
                    move |host, root| {
                        if reverse {
                            git_core::ops::apply_to_index_reverse(host, root, &patch)
                        } else {
                            git_core::ops::apply_to_index(host, root, &patch)
                        }
                    },
                    cx,
                )
            }
            PendingGitAction::ResolveConflict { path, ours } => self.run_git_operation(
                i18n::t!("git.stage_failed"),
                "git checkout --ours/--theirs",
                move |host, root| {
                    git_core::ops::checkout_side(host, root, &path, ours)?;
                    git_core::ops::stage(host, root, std::slice::from_ref(&path))
                },
                cx,
            ),
            PendingGitAction::Commit => self.git_commit(window, cx),
            PendingGitAction::CommitAndPush => self.git_commit_and_push(window, cx),
            PendingGitAction::Amend => self.git_amend(window, cx),
            PendingGitAction::Sync => self.git_sync(window, cx),
            PendingGitAction::Push => self.git_push(window, cx),
            PendingGitAction::Pull => self.git_pull(window, cx),
            PendingGitAction::PullStrategy(strategy) => self.git_pull_with(strategy, window, cx),
            PendingGitAction::PushForce => self.git_push_force(window, cx),
            PendingGitAction::Fetch => self.git_fetch(window, cx),
            PendingGitAction::CreateBranch(name) => self.run_git_operation(
                i18n::t!("git.branch_create_failed"),
                "git switch -c",
                move |host, root| git_core::ops::create_and_switch_branch(host, root, &name),
                cx,
            ),
            PendingGitAction::NewBranch => self.start_new_branch(window, cx),
            PendingGitAction::ShowBranches => self.toggle_branch_menu(cx),
            PendingGitAction::SwitchBranch(name) => self.switch_branch_to(name, window, cx),
            PendingGitAction::DeleteBranch(name) => self.delete_git_branch(name, cx),
            PendingGitAction::CheckoutTag(name) => self.run_git_operation(
                i18n::t!("git.commit_failed"),
                "git switch --detach",
                move |host, root| git_core::ops::checkout_tag(host, root, &name),
                cx,
            ),
            PendingGitAction::DeleteTag(name) => self.run_git_operation(
                i18n::t!("git.commit_failed"),
                "git tag -d",
                move |host, root| git_core::ops::delete_tag(host, root, &name),
                cx,
            ),
            PendingGitAction::MergeBranch(name) => self.run_git_operation(
                i18n::t!("git.commit_failed"),
                "git merge",
                move |host, root| git_core::ops::merge(host, root, &name),
                cx,
            ),
            PendingGitAction::RebaseBranch(name) => self.run_git_operation(
                i18n::t!("git.commit_failed"),
                "git rebase",
                move |host, root| git_core::ops::rebase(host, root, &name),
                cx,
            ),
            PendingGitAction::CherryPick(oid) => self.run_git_operation(
                i18n::t!("git.commit_failed"),
                "git cherry-pick",
                move |host, root| git_core::ops::cherry_pick(host, root, &oid),
                cx,
            ),
            PendingGitAction::CherryPickMany(oids) => self.run_git_operation(
                i18n::t!("git.commit_failed"),
                "git cherry-pick",
                move |host, root| {
                    for oid in &oids {
                        git_core::ops::cherry_pick(host, root, oid)?;
                    }
                    Ok(())
                },
                cx,
            ),
            PendingGitAction::RevertMany(oids) => self.run_git_operation(
                i18n::t!("git.commit_failed"),
                "git revert",
                move |host, root| {
                    for oid in &oids {
                        git_core::ops::revert(host, root, oid)?;
                    }
                    Ok(())
                },
                cx,
            ),
            PendingGitAction::ResetTo { oid, mode } => self.run_git_operation(
                i18n::t!("git.commit_failed"),
                "git reset",
                move |host, root| {
                    git_core::ops::reset(host, root, &oid, git_core::ops::ResetMode::parse(&mode))
                },
                cx,
            ),
            PendingGitAction::PushUpToCommit(oid) => self.run_remote_operation(
                i18n::t!("git.push_failed"),
                "git push <commit>:upstream",
                false,
                move |host, root| git_core::ops::push_up_to(host.as_ref(), &root, &oid),
                window,
                cx,
            ),
            PendingGitAction::CreateTag { name, oid } => self.run_ref_operation(
                "git tag",
                move |host, root| git_core::ops::create_tag(host, root, &name, &oid),
                cx,
            ),
            PendingGitAction::PushTag(name) => self.run_remote_operation(
                i18n::t!("git.push_failed"),
                "git push <tag>",
                false,
                move |host, root| git_core::ops::push_tag(host.as_ref(), &root, &name),
                window,
                cx,
            ),
            PendingGitAction::InteractiveRebase { upstream, todo } => {
                self.run_interactive_rebase(upstream, todo, window, cx)
            }
            PendingGitAction::WorktreeSync {
                target,
                main_branch,
                strategy,
            } => self.run_worktree_sync(target, main_branch, strategy, cx),
            PendingGitAction::ResolveConflictContent { path, content } => self.run_git_operation(
                i18n::t!("git.stage_failed"),
                "write merged file + git add",
                move |host, root| {
                    host.write_file(&path, content.as_bytes(), host::WriteCondition::Any)?;
                    git_core::ops::stage(host, root, std::slice::from_ref(&path))
                },
                cx,
            ),
            PendingGitAction::AbortOperation(operation) => self.run_git_operation(
                i18n::t!("git.commit_failed"),
                "git --abort",
                move |host, root| git_core::ops::abort_operation(host, root, &operation),
                cx,
            ),
            PendingGitAction::ContinueOperation(operation) => self.run_git_operation(
                i18n::t!("git.commit_failed"),
                "git --continue",
                move |host, root| git_core::ops::continue_operation(host, root, &operation),
                cx,
            ),
            PendingGitAction::StashPush(message) => self.run_git_operation(
                i18n::t!("git.commit_failed"),
                "git stash push",
                move |host, root| git_core::ops::stash_push(host, root, message.as_deref()),
                cx,
            ),
            PendingGitAction::StashApply(selector) => self.run_git_operation(
                i18n::t!("git.commit_failed"),
                "git stash apply",
                move |host, root| git_core::ops::stash_apply(host, root, &selector),
                cx,
            ),
            PendingGitAction::StashPop(selector) => self.run_git_operation(
                i18n::t!("git.commit_failed"),
                "git stash pop",
                move |host, root| git_core::ops::stash_pop(host, root, &selector),
                cx,
            ),
            PendingGitAction::StashDrop(selector) => self.run_git_operation(
                i18n::t!("git.commit_failed"),
                "git stash drop",
                move |host, root| git_core::ops::stash_drop(host, root, &selector),
                cx,
            ),
            PendingGitAction::SaveShelf(name) => self.run_shelf_op(ShelfOp::Save(name), cx),
            PendingGitAction::ApplyShelf { name, keep } => {
                self.run_shelf_op(ShelfOp::Apply { name, keep }, cx)
            }
            PendingGitAction::DeleteShelf(name) => self.run_shelf_op(ShelfOp::Delete(name), cx),
            PendingGitAction::AddRemote { name, url } => self.run_ref_operation(
                "git remote add",
                move |host, root| git_core::remotes::add(host, root, &name, &url),
                cx,
            ),
            PendingGitAction::SetRemoteUrl { name, url } => self.run_ref_operation(
                "git remote set-url",
                move |host, root| git_core::remotes::set_url(host, root, &name, &url),
                cx,
            ),
            PendingGitAction::RemoveRemote(name) => self.run_ref_operation(
                "git remote remove",
                move |host, root| git_core::remotes::remove(host, root, &name),
                cx,
            ),
            PendingGitAction::AddWorktree {
                path,
                branch,
                create,
            } => {
                if create {
                    self.run_git_operation(
                        i18n::t!("git.branch_create_failed"),
                        "git worktree add",
                        move |host, root| {
                            git_core::ops::worktree_add(host, root, &path, &branch, true)
                        },
                        cx,
                    )
                } else {
                    self.open_branch_worktree(branch, cx)
                }
            }
            PendingGitAction::RemoveWorktree(path) => self.run_git_operation(
                i18n::t!("git.worktree_removed"),
                "git worktree remove",
                move |host, root| git_core::ops::worktree_remove(host, root, &path, false),
                cx,
            ),
            PendingGitAction::OpenPr => self.github_action(false, window, cx),
            PendingGitAction::CreatePr => self.github_action(true, window, cx),
            PendingGitAction::GenerateMessage => self.generate_commit_message(window, cx),
        }
    }

    /// Integrate the main worktree's branch into a linked worktree (runs in
    /// the target directory, then reloads its metadata).
    fn run_worktree_sync(
        &mut self,
        target: PathBuf,
        main_branch: String,
        strategy: String,
        cx: &mut Context<Self>,
    ) {
        if self.git_is_busy(cx) {
            return;
        }
        let Some(host) = self.active_host() else {
            return;
        };
        let git_panel = self.active_session_mut().git_panel.clone();
        git_panel.update(cx, |panel, cx| panel.set_busy(true, cx));
        cx.spawn(async move |workspace, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    git_core::worktrees::sync_apply(host.as_ref(), &target, &main_branch, &strategy)
                })
                .await;
            let _ = workspace.update(cx, |workspace, cx| {
                git_panel.update(cx, |panel, cx| panel.set_busy(false, cx));
                match result {
                    Ok(()) => workspace.push_toast(
                        SharedString::from("Worktree synced"),
                        workspace.accent(),
                        cx,
                    ),
                    Err(error) => workspace.toast_git_failure(
                        i18n::t!("git.pull_failed"),
                        "git worktree sync",
                        &error,
                        cx,
                    ),
                }
                workspace.refresh_git_status(cx);
                git_panel.update(cx, |panel, cx| {
                    panel.worktree_sync_target = None;
                    if let (Some(host), Some(root)) = (panel.host.clone(), panel.root.clone()) {
                        panel.service.update(cx, |service, cx| {
                            service.reload_metadata(host, root, cx);
                        });
                    }
                    cx.notify();
                });
                cx.notify();
            });
        })
        .detach();
    }

    /// Like [`Self::run_remote_operation`], but the command exposes a live output
    /// tail that is polled into the panel while it runs (Git writes transfer
    /// progress to stderr).
    fn run_streaming_remote(
        &mut self,
        headline: String,
        label: &'static str,
        reload: bool,
        operation: impl FnOnce(
                std::sync::Arc<dyn host::Host>,
                PathBuf,
                std::sync::Arc<std::sync::atomic::AtomicBool>,
                host::LiveOutput,
            ) -> anyhow::Result<()>
            + Send
            + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use std::sync::atomic::{AtomicBool, Ordering};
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
        let git_panel = self.active_session_mut().git_panel.clone();
        git_panel.update(cx, |panel, cx| {
            panel.set_busy(true, cx);
            panel.remote_progress = Some(label.to_string());
            cx.notify();
        });

        let cancel = std::sync::Arc::new(AtomicBool::new(false));
        let live = host::LiveOutput::default();
        let finished = std::sync::Arc::new(AtomicBool::new(false));

        // Git writes progress from its pipe threads; read the shared tail here.
        let poll_live = live.clone();
        let poll_finished = finished.clone();
        let poll_panel = git_panel.clone();
        cx.spawn(async move |workspace, cx| loop {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(80))
                .await;
            let tail = poll_live.tail();
            let done = poll_finished.load(Ordering::Acquire);
            if done {
                let _ = workspace.update(cx, |_workspace, cx| {
                    poll_panel.update(cx, |panel, cx| {
                        panel.remote_progress = None;
                        cx.notify();
                    });
                });
                break;
            }
            let text = progress_line(&tail);
            let _ = workspace.update(cx, |_workspace, cx| {
                poll_panel.update(cx, |panel, cx| {
                    if let Some(text) = text {
                        panel.remote_progress = Some(text);
                    }
                    cx.notify();
                });
            });
        })
        .detach();

        cx.spawn(async move |_workspace, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    let result = operation(host, root, cancel, live);
                    finished.store(true, Ordering::Release);
                    result
                })
                .await;
            let _ = handle.update(cx, |workspace, window, cx| {
                git_panel.update(cx, |panel, cx| {
                    panel.set_busy(false, cx);
                    panel.remote_progress = None;
                    cx.notify();
                });
                match result {
                    Ok(()) if reload => workspace.reload_active_project(window, cx),
                    Ok(()) => workspace.refresh_git_status(cx),
                    Err(error) => {
                        workspace.toast_git_failure(headline, label, &error, cx);
                        workspace.refresh_git_status(cx);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Ref-changing writes (tag creation, ...): run, refresh, reload metadata.
    fn run_ref_operation(
        &mut self,
        label: &'static str,
        operation: impl FnOnce(&dyn host::Host, &std::path::Path) -> anyhow::Result<()> + Send + 'static,
        cx: &mut Context<Self>,
    ) {
        if self.git_is_busy(cx) {
            return;
        }
        let Some(worktree) = self.active_worktree() else {
            return;
        };
        let host = worktree.host().clone();
        let root = worktree.root().to_path_buf();
        let git_panel = self.active_session_mut().git_panel.clone();
        git_panel.update(cx, |panel, cx| panel.set_busy(true, cx));
        cx.spawn(async move |workspace, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { operation(host.as_ref(), &root) })
                .await;
            let _ = workspace.update(cx, |workspace, cx| {
                git_panel.update(cx, |panel, cx| panel.set_busy(false, cx));
                if let Err(error) = result {
                    workspace.toast_git_failure(i18n::t!("git.commit_failed"), label, &error, cx);
                }
                workspace.refresh_git_status(cx);
                git_panel.update(cx, |panel, cx| {
                    if let (Some(host), Some(root)) = (panel.host.clone(), panel.root.clone()) {
                        panel.service.update(cx, |service, cx| {
                            service.reload_metadata(host, root, cx);
                        });
                    }
                    cx.notify();
                });
                cx.notify();
            });
        })
        .detach();
    }

    /// Shelf writes: save the current working patch, apply (keeping or dropping
    /// the entry) or delete. The shelf lives under the git dir, so the metadata
    /// cache is force-reloaded afterwards.
    fn run_shelf_op(&mut self, op: ShelfOp, cx: &mut Context<Self>) {
        if self.git_is_busy(cx) {
            return;
        }
        let Some(worktree) = self.active_worktree() else {
            return;
        };
        let host = worktree.host().clone();
        let root = worktree.root().to_path_buf();
        let git_panel = self.active_session_mut().git_panel.clone();
        git_panel.update(cx, |panel, cx| panel.set_busy(true, cx));
        cx.spawn(async move |workspace, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    match op {
                        ShelfOp::Save(name) => {
                            let patch = git_core::diff::working_patch(host.as_ref(), &root)?;
                            anyhow::ensure!(!patch.trim().is_empty(), "there is nothing to shelve");
                            let name = name.unwrap_or_else(|| "shelf".to_string());
                            git_core::shelf::save(host.as_ref(), &root, &name, &patch)?;
                            Ok(())
                        }
                        ShelfOp::Apply { name, keep } => {
                            git_core::shelf::apply(host.as_ref(), &root, &name, keep)
                        }
                        ShelfOp::Delete(name) => {
                            git_core::shelf::delete(host.as_ref(), &root, &name)
                        }
                    }
                })
                .await;
            let _ = workspace.update(cx, |workspace, cx| {
                git_panel.update(cx, |panel, cx| panel.set_busy(false, cx));
                if let Err(error) = result {
                    workspace.toast_git_failure(
                        i18n::t!("git.commit_failed"),
                        "git shelf",
                        &error,
                        cx,
                    );
                }
                workspace.refresh_git_status(cx);
                git_panel.update(cx, |panel, cx| {
                    if let (Some(host), Some(root)) = (panel.host.clone(), panel.root.clone()) {
                        panel.service.update(cx, |service, cx| {
                            service.reload_metadata(host, root, cx);
                        });
                    }
                    cx.notify();
                });
                cx.notify();
            });
        })
        .detach();
    }

    /// Interactive rebase: run the generated todo, then reload the project
    /// (it rewrites files). Conflicts leave the operation banner in charge.
    fn run_interactive_rebase(
        &mut self,
        upstream: String,
        todo: Vec<(String, String)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.git_is_busy(cx) {
            return;
        }
        let Some(worktree) = self.active_worktree() else {
            return;
        };
        let host = worktree.host().clone();
        let root = worktree.root().to_path_buf();
        let Some(handle) = window.window_handle().downcast::<Workspace>() else {
            return;
        };
        let git_panel = self.active_session_mut().git_panel.clone();
        git_panel.update(cx, |panel, cx| panel.set_busy(true, cx));
        cx.spawn(async move |_workspace, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    git_core::ops::interactive_rebase(host.as_ref(), &root, &upstream, &todo)
                })
                .await;
            let _ = handle.update(cx, |workspace, window, cx| {
                git_panel.update(cx, |panel, cx| panel.set_busy(false, cx));
                match result {
                    Ok(()) => workspace.reload_active_project(window, cx),
                    Err(error) => workspace.toast_git_failure(
                        i18n::t!("git.commit_failed"),
                        "git rebase -i",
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

    /// Shared background write: busy indicator, one Git command, failure toast,
    /// then a Git refresh (and a project reload when the operation can change files).
    fn run_git_operation(
        &mut self,
        failure: String,
        label: &'static str,
        operation: impl FnOnce(&dyn host::Host, &std::path::Path) -> anyhow::Result<()> + Send + 'static,
        cx: &mut Context<Self>,
    ) {
        if self.git_is_busy(cx) {
            return;
        }
        let Some(worktree) = self.active_worktree() else {
            return;
        };
        let host = worktree.host().clone();
        let root = worktree.root().to_path_buf();
        let git_panel = self.active_session_mut().git_panel.clone();
        git_panel.update(cx, |panel, cx| panel.set_busy(true, cx));
        cx.spawn(async move |workspace, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { operation(host.as_ref(), &root) })
                .await;
            let _ = workspace.update(cx, |workspace, cx| {
                git_panel.update(cx, |panel, cx| panel.set_busy(false, cx));
                if let Err(error) = result {
                    workspace.toast_git_failure(failure, label, &error, cx);
                }
                workspace.refresh_git_status(cx);
                cx.notify();
            });
        })
        .detach();
    }

    // Starts a language server matching the active file's language (if needed).
    // Rebinds when moving to another project or language. Does nothing for extensions with no registered server
    // (existing connections are preserved = diagnostics remain when you return to the other tab).
}

/// Flattens an error chain into one short line for the inline ✨ error under the input
/// (causes join with `·`; anything past 160 characters is cut).
/// Last meaningful line of Git's live output, ANSI stripped and capped.
fn progress_line(tail: &[u8]) -> Option<String> {
    let text = String::from_utf8_lossy(tail);
    let cleaned = strip_ansi(&text);
    let line = cleaned
        .split(['\r', '\n'])
        .map(str::trim)
        .rev()
        .find(|line| !line.is_empty())?;
    Some(line.chars().take(160).collect())
}

/// Drop ANSI CSI sequences (`ESC [ ... letter`) from terminal output.
fn strip_ansi(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\u{1b}' {
            if chars.peek() == Some(&'[') {
                chars.next();
                for next in chars.by_ref() {
                    if next.is_ascii_alphabetic() {
                        break;
                    }
                }
            }
        } else {
            out.push(ch);
        }
    }
    out
}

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
    fn progress_line_keeps_the_last_clean_line() {
        let raw = b"Enumerating objects: 5\rReceiving objects: 42% (\x1b[32m3/7\x1b[0m)\r";
        assert_eq!(
            progress_line(raw).as_deref(),
            Some("Receiving objects: 42% (3/7)")
        );
        assert_eq!(progress_line(b"\r\n"), None);
    }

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
            for session in workspace.project_sessions.sessions_mut() {
                session._watch = None;
                session._watch_pump = None;
                session
                    .terminal_dock
                    .update(cx, |dock, _| dock.use_test_terminals());
            }
            workspace.toggle_git_panel(&ToggleGitPanel, window, cx);
        });
        cx.run_until_parked();

        // Click a change row → its diff is loaded into the detail pane.
        let row = cx
            .debug_bounds("git-unstaged-0")
            .expect("Change rows are rendered in the Git workspace tab");
        cx.simulate_mouse_down(row.center(), MouseButton::Left, gpui::Modifiers::none());
        cx.run_until_parked();
        workspace.update_in(cx, |workspace, _window, cx| {
            let preview = workspace
                .active_session_mut()
                .git_panel
                .read(cx)
                .snapshot(cx)
                .and_then(|snapshot| snapshot.file_diff)
                .expect("the selected change has a diff preview");
            assert!(
                preview.patch.contains("-one") && preview.patch.contains("+two"),
                "{}",
                preview.patch
            );
        });

        // Line selection: click a row, shift-click to extend, ⌘C copies the text.
        let first = cx
            .debug_bounds("diff-row-2")
            .expect("diff rows are rendered");
        cx.simulate_mouse_down(first.center(), MouseButton::Left, gpui::Modifiers::none());
        let added = cx
            .debug_bounds("diff-row-3")
            .expect("the added row is rendered");
        cx.simulate_mouse_down(
            gpui::point(added.origin.x + gpui::px(110.), added.center().y),
            MouseButton::Left,
            gpui::Modifiers {
                shift: true,
                ..Default::default()
            },
        );
        cx.simulate_keystrokes("cmd-c");
        cx.run_until_parked();
        let copied = cx
            .read_from_clipboard()
            .and_then(|item| item.text())
            .unwrap_or_default();
        assert!(
            copied.starts_with("one\n") && "one\ntwo".starts_with(&copied),
            "the selected rows are copied: {copied:?}"
        );

        // Character-level selection: copy only part of the added line.
        // Set through the public state (the mouse mapping depends on real font
        // metrics, which the headless test environment does not have).
        workspace.update_in(cx, |workspace, _window, cx| {
            let panel = workspace.active_session_mut().git_panel.clone();
            panel.update(cx, |panel, cx| {
                panel.text_selection = Some(git_ui::TextSelection {
                    anchor: git_ui::TextPosition {
                        file: 0,
                        hunk: 0,
                        line: 1,
                        offset: 0,
                    },
                    cursor: git_ui::TextPosition {
                        file: 0,
                        hunk: 0,
                        line: 1,
                        offset: 2,
                    },
                });
                cx.notify();
            });
        });
        cx.simulate_keystrokes("cmd-c");
        cx.run_until_parked();
        let partial = cx
            .read_from_clipboard()
            .and_then(|item| item.text())
            .unwrap_or_default();
        assert_eq!(partial, "tw", "partial line copy");

        // Commit field: ⌘V (test clipboard), typing (same input path as IME), ⌘Z.
        workspace.update_in(cx, |workspace, window, cx| {
            workspace.focus_git_input(window, cx)
        });
        cx.write_to_clipboard(gpui::ClipboardItem::new_string("fix: pasted".to_string()));
        cx.simulate_keystrokes("cmd-v");
        cx.simulate_input(" typed");
        cx.run_until_parked();
        let message = |workspace: &Workspace, cx: &App| {
            workspace
                .active_session()
                .git_panel
                .read(cx)
                .message
                .read(cx)
                .plain_text()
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
            let editor = workspace
                .active_session_mut()
                .git_panel
                .read(cx)
                .message
                .clone();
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
            for session in workspace.project_sessions.sessions_mut() {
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

        // ── scrolling a long diff: wheel, PageDown and Home ──
        let long: String = (1..=200).map(|i| format!("line {i}\n")).collect();
        std::fs::write(repo.join("long.txt"), &long).unwrap();
        assert!(git(&["add", "long.txt"]) && git(&["commit", "-q", "--no-verify", "-m", "long"]));
        let edited: String = (1..=200)
            .map(|i| {
                if (50..=150).contains(&i) {
                    format!("line {i} changed\n")
                } else {
                    format!("line {i}\n")
                }
            })
            .collect();
        std::fs::write(repo.join("long.txt"), edited).unwrap();
        workspace.update_in(cx, |workspace, _window, cx| {
            workspace.refresh_git_status(cx);
            let panel = workspace.active_session_mut().git_panel.clone();
            panel.update(cx, |panel, cx| {
                panel.select_change(repo.join("long.txt"), false, false, cx);
            });
        });
        cx.run_until_parked();

        let y_of = |cx: &mut gpui::VisualTestContext| {
            cx.debug_bounds("diff-row-2")
                .map(|bounds| bounds.origin.y.as_f32())
        };
        // Click a row first: that focuses the Git panel, which owns the scroll keys.
        let row = cx
            .debug_bounds("diff-row-2")
            .expect("diff rows are laid out");
        cx.simulate_mouse_down(row.center(), MouseButton::Left, gpui::Modifiers::none());
        cx.run_until_parked();
        let start = y_of(cx).expect("diff rows are laid out");
        cx.simulate_keystrokes("end");
        cx.run_until_parked();
        let after_end = y_of(cx);
        assert!(
            after_end.is_none() || after_end.unwrap() < start,
            "End scrolls to the bottom: {after_end:?} vs {start}"
        );
        cx.simulate_keystrokes("home");
        cx.run_until_parked();
        assert!(
            (y_of(cx).unwrap_or(0.0) - start).abs() <= 20.0,
            "Home returns to the top: {:?} vs {start}",
            y_of(cx)
        );
        for _ in 0..4 {
            cx.simulate_keystrokes("pagedown");
        }
        cx.run_until_parked();
        let after_page = y_of(cx);
        assert!(
            after_page.is_none() || after_page.unwrap() < start,
            "PageDown scrolls: {after_page:?} vs {start}"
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
            for session in workspace.project_sessions.sessions_mut() {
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
            let editor = workspace
                .active_session_mut()
                .git_panel
                .read(cx)
                .message
                .clone();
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
            let editor = workspace
                .active_session_mut()
                .git_panel
                .read(cx)
                .message
                .clone();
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
