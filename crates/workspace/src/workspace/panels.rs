use crate::workspace::git_controller::PendingGitAction;
use crate::workspace::*;
use git_service::{GitService, GitServiceEvent};

/// The single registration point that wires child panels' typed events to the Workspace shell.
pub(crate) struct PanelRegistry;

impl PanelRegistry {
    pub(crate) fn bind_session(
        agent: &Entity<AgentPanel>,
        explorer: &Entity<Explorer>,
        git: &Entity<GitPanel>,
        terminal: &Entity<TerminalDock>,
        tests: &Entity<TerminalDock>,
        todo: &Entity<TodoPanel>,
        cx: &mut Context<Workspace>,
    ) {
        cx.subscribe(agent, Workspace::on_panel_event).detach();
        cx.subscribe(explorer, Workspace::on_explorer_event)
            .detach();
        cx.subscribe(git, Workspace::on_git_panel_event).detach();
        cx.subscribe(terminal, Workspace::on_terminal_dock_event)
            .detach();
        cx.subscribe(tests, Workspace::on_terminal_dock_event)
            .detach();
        cx.subscribe(todo, Workspace::on_todo_panel_event).detach();
    }

    pub(crate) fn bind_review(review: &Entity<ReviewView>, cx: &mut Context<Workspace>) {
        cx.subscribe(review, Workspace::on_review_event).detach();
    }

    pub(crate) fn bind_git_service(service: &Entity<GitService>, cx: &mut Context<Workspace>) {
        cx.subscribe(service, Workspace::on_git_service_event)
            .detach();
    }

    pub(crate) fn bind_search(panel: &Entity<SearchPanel>, cx: &mut Context<Workspace>) {
        cx.subscribe(panel, Workspace::on_search_panel_event)
            .detach();
    }

    pub(crate) fn bind_settings(
        view: &Entity<settings::SettingsView>,
        cx: &mut Context<Workspace>,
    ) {
        cx.subscribe(view, Workspace::on_settings_view_event)
            .detach();
    }
}

impl Workspace {
    /// One repository snapshot arrived from the Git service: copy the cheap derived
    /// values (tree/tab colors, rail branch) into the session and repaint.
    pub(crate) fn on_git_service_event(
        &mut self,
        service: Entity<GitService>,
        _event: &GitServiceEvent,
        cx: &mut Context<Self>,
    ) {
        let Some(session_index) = self
            .project_sessions
            .sessions()
            .position(|session| session.git_panel.read(cx).service == service)
        else {
            return;
        };
        let Some(root) = self.project_sessions.projects[session_index]
            .session
            .git_panel
            .read(cx)
            .root
            .clone()
        else {
            return;
        };
        let Some(snapshot) = service.read(cx).snapshot_at(&root).cloned() else {
            return;
        };
        let session = self
            .project_sessions
            .session_mut(session_index)
            .expect("session index");
        session.repository.status = snapshot
            .changes
            .iter()
            .map(|change| {
                (
                    change.path.clone(),
                    change
                        .staged
                        .or(change.unstaged)
                        .unwrap_or(StatusKind::Modified),
                )
            })
            .collect();
        if let Some(slot) = self.project_sessions.projects.get_mut(session_index) {
            slot.branch = snapshot.branch.head.clone();
        }
        cx.notify();
    }

    pub(crate) fn on_explorer_event(
        &mut self,
        explorer: Entity<Explorer>,
        event: &explorer::ExplorerEvent,
        cx: &mut Context<Self>,
    ) {
        let Some(session_index) = self
            .project_sessions
            .sessions()
            .position(|session| session.explorer == explorer)
        else {
            return;
        };
        match event {
            explorer::ExplorerEvent::OpenPath(path) => {
                let target = SessionTarget::Slot(
                    self.project_sessions.projects[session_index]
                        .task_space
                        .id
                        .clone(),
                );
                self.queue_shell_effect(ShellEffect::Navigation {
                    target,
                    path: path.clone(),
                    line: 0,
                    column: 0,
                });
            }
            explorer::ExplorerEvent::FilesChanged => {
                self.refresh_explorer_for(session_index, cx);
                self.refresh_git_status_for(session_index, cx);
            }
            explorer::ExplorerEvent::Focus if session_index == self.project_sessions.active => {
                self.chrome.show_left = true;
            }
            explorer::ExplorerEvent::Focus => {}
        }
        cx.notify();
    }

    pub(crate) fn on_git_panel_event(
        &mut self,
        panel: Entity<GitPanel>,
        event: &git_ui::GitPanelEvent,
        cx: &mut Context<Self>,
    ) {
        let Some(session_index) = self
            .project_sessions
            .sessions()
            .position(|session| session.git_panel == panel)
        else {
            return;
        };
        match event {
            git_ui::GitPanelEvent::Refresh => self.refresh_git_status_for(session_index, cx),
            git_ui::GitPanelEvent::OpenDiff(path) => {
                let target = SessionTarget::Slot(
                    self.project_sessions.projects[session_index]
                        .task_space
                        .id
                        .clone(),
                );
                self.queue_shell_effect(ShellEffect::OpenGitDiff {
                    target,
                    path: path.clone(),
                });
                // The Git surface covers the editor: step out of it so the diff is visible.
                self.chrome.show_git = false;
            }
            git_ui::GitPanelEvent::OpenWorktree { path, branch } => {
                let host = self
                    .project_sessions
                    .projects
                    .get(session_index)
                    .map(|slot| slot.worktree.host().clone())
                    .unwrap_or_else(host::LocalHost::shared);
                self.open_folder_in_rail(host, path.clone(), branch.clone(), cx);
            }
            git_ui::GitPanelEvent::Toast { message } => {
                let color = self
                    .project_sessions
                    .projects
                    .get(session_index)
                    .map(|slot| slot.color)
                    .unwrap_or_else(|| project_color(0));
                self.push_toast(message.clone(), color, cx);
            }
            git_ui::GitPanelEvent::ClearCommitSelection => {
                self.active_session_mut()
                    .git_panel
                    .update(cx, |panel, cx| panel.clear_commit_selection(cx));
            }
            git_ui::GitPanelEvent::ToggleBlame => {
                self.active_session_mut()
                    .git_panel
                    .update(cx, |panel, cx| panel.toggle_blame(cx));
            }
            git_ui::GitPanelEvent::ToggleFileHistory => {
                self.active_session_mut()
                    .git_panel
                    .update(cx, |panel, cx| panel.toggle_file_history(cx));
            }
            git_ui::GitPanelEvent::ToggleDiffFind => {
                self.active_session_mut()
                    .git_panel
                    .update(cx, |panel, cx| panel.toggle_diff_find(cx));
            }
            git_ui::GitPanelEvent::MoreDiffContext => {
                self.active_session_mut()
                    .git_panel
                    .update(cx, |panel, cx| panel.more_diff_context(cx));
            }
            git_ui::GitPanelEvent::OpenRebasePlan(name) => {
                self.active_session_mut().git_panel.update(cx, |panel, cx| {
                    panel.start_interactive_rebase(name.clone(), cx)
                });
            }
            git_ui::GitPanelEvent::PreparePushUp(oid) => {
                self.active_session_mut().git_panel.update(cx, |panel, cx| {
                    panel.push_up_confirm = Some(oid.clone());
                    cx.notify();
                });
            }
            git_ui::GitPanelEvent::ToggleConflict => {
                self.active_session_mut()
                    .git_panel
                    .update(cx, |panel, cx| panel.toggle_conflict(cx));
            }
            git_ui::GitPanelEvent::OpenPathAt { path, line } => {
                let target = SessionTarget::Slot(
                    self.project_sessions.projects[session_index]
                        .task_space
                        .id
                        .clone(),
                );
                self.queue_shell_effect(ShellEffect::Navigation {
                    target,
                    path: path.clone(),
                    line: line.saturating_sub(1),
                    column: 0,
                });
                // The Git surface covers the editor: step out of it so the file is visible.
                self.chrome.show_git = false;
            }
            git_ui::GitPanelEvent::PrepareWorktreeSync(path) => {
                self.active_session_mut()
                    .git_panel
                    .update(cx, |panel, cx| panel.start_worktree_sync(path.clone(), cx));
            }
            git_ui::GitPanelEvent::CancelWorktreeSync => {
                self.active_session_mut()
                    .git_panel
                    .update(cx, |panel, cx| panel.cancel_worktree_sync(cx));
            }
            other => {
                if let Some(action) = PendingGitAction::from_event(other) {
                    let target = SessionTarget::Slot(
                        self.project_sessions.projects[session_index]
                            .task_space
                            .id
                            .clone(),
                    );
                    self.queue_shell_effect(ShellEffect::RunGitAction { target, action });
                }
            }
        }
        cx.notify();
    }

    pub(crate) fn on_terminal_dock_event(
        &mut self,
        dock: Entity<TerminalDock>,
        event: &TerminalDockEvent,
        cx: &mut Context<Self>,
    ) {
        let session_index = self
            .project_sessions
            .sessions()
            .position(|session| session.terminal_dock == dock || session.tests_dock == dock)
            .unwrap_or(self.project_sessions.active);
        match event {
            TerminalDockEvent::OpenPath { path, line } => {
                let resolved = if std::path::Path::new(path).is_absolute() {
                    PathBuf::from(path)
                } else if let Some(stripped) = path.strip_prefix("~/") {
                    paths::home_dir()
                        .map(|home| home.join(stripped))
                        .unwrap_or_else(|| PathBuf::from(path))
                } else {
                    let Some(worktree) = self
                        .project_sessions
                        .projects
                        .get(session_index)
                        .map(|slot| &slot.worktree)
                    else {
                        return;
                    };
                    worktree.root().join(path)
                };
                let target = SessionTarget::Slot(
                    self.project_sessions.projects[session_index]
                        .task_space
                        .id
                        .clone(),
                );
                self.queue_shell_effect(ShellEffect::Navigation {
                    target,
                    path: resolved,
                    line: line.saturating_sub(1) as usize,
                    column: 0,
                });
            }
            TerminalDockEvent::OpenUrl(url) => self.open_terminal_url(session_index, url, cx),
            TerminalDockEvent::Dismissed if session_index == self.project_sessions.active => {
                self.chrome.show_bottom = false
            }
            TerminalDockEvent::Dismissed => {}
            TerminalDockEvent::RenameRequested(terminal) => {
                self.start_terminal_rename(terminal.clone(), cx)
            }
            // The picker needs a window, so open it in a deferred step (`process_pending_shell_effects`).
            TerminalDockEvent::ChooseShell => {
                self.queue_shell_effect(ShellEffect::OpenTerminalShellMenu(dock.clone()))
            }
            // Floating-terminal-only events: the project dock never renders that chrome (the
            // buttons exist only behind `with_float_chrome`), so these cannot arrive here.
            TerminalDockEvent::FloatMaximize
            | TerminalDockEvent::FloatMoveToDock
            | TerminalDockEvent::ChooseFolder => {}
        }
        cx.notify();
    }

    /// The **single entry point** for opening links from the terminal (URLs, scheme-less
    /// `localhost:3000`, OSC 8). Opens in the system's default browser. Reports failure with a toast.
    pub(crate) fn open_terminal_url(
        &mut self,
        session_index: usize,
        url: &str,
        cx: &mut Context<Self>,
    ) {
        if let Err(error) = crate::crash::open_url(url) {
            eprintln!("Could not open URL: {error:#}");
            let color = self
                .project_sessions
                .projects
                .get(session_index)
                .map(|slot| slot.color)
                .unwrap_or_else(|| project_color(0));
            self.push_toast(
                i18n::t!("link.open_failed", "target" => url).into(),
                color,
                cx,
            );
        }
    }
}
