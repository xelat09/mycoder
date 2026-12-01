use crate::workspace::*;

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
    pub(crate) fn on_explorer_event(
        &mut self,
        explorer: Entity<Explorer>,
        event: &explorer::ExplorerEvent,
        cx: &mut Context<Self>,
    ) {
        let Some(session_index) = self
            .project_sessions
            .sessions
            .iter()
            .position(|session| session.explorer == explorer)
        else {
            return;
        };
        match event {
            explorer::ExplorerEvent::OpenPath(path) => {
                self.project_sessions.sessions[session_index].pending_navigation =
                    Some((path.clone(), 0, 0));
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
            .sessions
            .iter()
            .position(|session| session.git_panel == panel)
        else {
            return;
        };
        match event {
            git_ui::GitPanelEvent::RepositoryChanged => {
                self.refresh_git_status_for(session_index, cx)
            }
            git_ui::GitPanelEvent::OpenDiff(path) => {
                self.project_sessions.sessions[session_index].pending_open_git_diff =
                    Some(path.clone());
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
            git_ui::GitPanelEvent::StageHunk(hunk) => {
                self.project_sessions.sessions[session_index].pending_stage_hunk =
                    Some(hunk.clone());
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
            .sessions
            .iter()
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
                self.project_sessions.sessions[session_index].pending_navigation =
                    Some((resolved, line.saturating_sub(1) as usize, 0));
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
                self.chrome.pending_terminal_shell_menu = Some(dock.clone())
            }
        }
        cx.notify();
    }

    /// The **single entry point** for opening links from the terminal (URLs, scheme-less
    /// `localhost:3000`, OSC 8). Currently opens in the system's default browser (to open localhost
    /// in a mycoder preview instead, replace this spot). Reports failure with a toast.
    pub(crate) fn open_terminal_url(
        &mut self,
        session_index: usize,
        url: &str,
        cx: &mut Context<Self>,
    ) {
        // Open localhost dev servers in a mycoder web tab (everything else follows the same line
        // as the default browser / `open_url`).
        // A localhost seen in a terminal of an SSH project belongs to the remote host (R06).
        if webview_view::localhost::normalize(url).is_some() {
            self.open_url_from_session(session_index, url, cx);
            return;
        }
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
