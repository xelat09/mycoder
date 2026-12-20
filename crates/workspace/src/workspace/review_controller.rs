//! Wiring for change reviews. One `ReviewView` per session is placed in an editor tab (from the palette
//! "Git: Review Changes" or a Source Control panel button) and in the Changes tab of a Fleet task card.
//! Editor and Fleet are never drawn at the same time, so the same Entity is reused on both surfaces (expanded folds and seen marks stay in sync).
//!
//! This module owns the list of note (line comment) recipients and sending (the view knows nothing about AI). Notes are sent
//! via `AgentPanel::send_user_prompt_to`: as a human utterance, without stealing the visible tab, and queued if an agent is running.
use crate::workspace::*;
use review_view::SendTarget;

/// Path that identifies a change-review tab (a nonexistent name; the tab title comes separately from i18n).
const REVIEW_TAB_NAME: &str = "⇄ review";

impl Workspace {
    /// Give a session's change review the what and where of the comparison, and load it if not yet loaded.
    /// A task's base arrives later when the ledger is restored, so pass it again on every display.
    pub(crate) fn activate_review(
        &mut self,
        session_index: usize,
        cx: &mut Context<Self>,
    ) -> Option<Entity<ReviewView>> {
        let slot = self.project_sessions.projects.get(session_index)?;
        let context = ReviewContext {
            host: slot.worktree.host().clone(),
            root: slot.worktree.root().to_path_buf(),
            task_base: (!slot.task_space.is_integration())
                .then(|| slot.task_space.base_oid.clone())
                .flatten(),
            accent: slot.color,
            storage: self.persistence.storage.clone(),
            // Grouping unit for notes: Fleet = task, Editor = project (both use the TaskSpace id).
            scope: slot.task_space.id.0.clone(),
        };
        let review = self
            .project_sessions
            .session(session_index)?
            .review
            .clone()?;
        review.update(cx, |review, cx| {
            review.set_context(context, cx);
            review.activate(cx);
        });
        Some(review)
    }

    /// The palette "Git: Review Changes" / Source Control panel "Review Changes".
    /// In the Editor, open as a tab (select it if already open); in Fleet, use the Changes tab of the selected task card.
    pub(crate) fn open_review_tab(
        &mut self,
        _: &OpenReview,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.chat_mode() {
            return;
        }
        let session_index = self.project_sessions.active;
        let Some(review) = self.activate_review(session_index, cx) else {
            return;
        };
        if self.chrome.fleet_mode {
            let space = self.project_sessions.projects[session_index]
                .task_space
                .id
                .clone();
            self.chrome
                .stage_tabs
                .insert(space.clone(), FleetPane::Diff { space });
            cx.notify();
            return;
        }
        self.exit_agent_full_screen(cx);
        self.chrome.show_settings = false;
        self.select_surface(SurfaceSelection::Editor);
        if let Some(index) = self
            .active_session_mut()
            .editor_area
            .tabs
            .iter()
            .position(EditorTab::is_review)
        {
            self.select_tab(index, window, cx);
            return;
        }
        let Some(root) = self
            .project_sessions
            .projects
            .get(session_index)
            .map(|slot| slot.worktree.root().to_path_buf())
        else {
            return;
        };
        self.dismiss_buffer_search(cx);
        self.close_hover(cx);
        let handle = review.read(cx).focus_handle(cx);
        window.focus(&handle, cx);
        self.active_session_mut().editor_area.tabs.push(EditorTab {
            path: root.join(REVIEW_TAB_NAME),
            content: TabContent::Review(review),
            transient: true,
            pinned: false,
            preview: false,
        });
        self.active_session_mut().editor_area.active_tab =
            self.active_session_mut().editor_area.tabs.len() - 1;
        self.select_surface(SurfaceSelection::Editor);
        cx.notify();
    }

    pub(crate) fn on_review_event(
        &mut self,
        review: Entity<ReviewView>,
        event: &ReviewEvent,
        cx: &mut Context<Self>,
    ) {
        let Some(session_index) = self
            .project_sessions
            .sessions()
            .position(|session| session.review.as_ref() == Some(&review))
        else {
            return;
        };
        match event {
            ReviewEvent::OpenFile { path, line } => {
                // Fleet has no editor of its own (same pattern as the Files tab): go out to the Editor to open it.
                self.chrome.fleet_mode = false;
                if session_index != self.project_sessions.active {
                    self.queue_shell_effect(ShellEffect::SwitchProject(session_index));
                }
                let row = line.map_or(0, |line| line.saturating_sub(1) as usize);
                let target = SessionTarget::Slot(
                    self.project_sessions.projects[session_index]
                        .task_space
                        .id
                        .clone(),
                );
                self.queue_shell_effect(ShellEffect::Navigation {
                    target,
                    path: path.clone(),
                    line: row,
                    column: 0,
                });
            }
            ReviewEvent::SendMenuRequested { resend } => {
                let targets = self.review_send_targets(session_index, cx);
                let resend = *resend;
                review.update(cx, |review, cx| review.show_send_menu(targets, resend, cx));
            }
            ReviewEvent::SendNotes {
                target,
                prompt,
                note_ids,
                resend,
            } => self.send_review_notes(
                session_index,
                &review,
                target,
                prompt,
                note_ids,
                *resend,
                cx,
            ),
        }
        cx.notify();
    }

    /// List of note recipients. Starts with the default (Fleet = the task card's action target, Editor = the active thread),
    /// then lists all threads in the session and "send in a new thread". Recipients are held as the panel Entity id and
    /// the persistent thread id (R07; indices can shift while the menu is open).
    fn review_send_targets(&self, session_index: usize, cx: &App) -> Vec<SendTarget> {
        let Some(session) = self.project_sessions.session(session_index) else {
            return Vec::new();
        };
        let mut targets = Vec::new();
        for panel_entity in &session.fleet_agents {
            let current = *panel_entity == session.agent_panel;
            let panel = panel_entity.read(cx);
            let active = panel.active_thread();
            for (thread_index, status) in panel.statuses().into_iter().enumerate() {
                let Some(thread_id) = panel.thread_id(thread_index) else {
                    continue;
                };
                targets.push(SendTarget {
                    panel: panel_entity.entity_id(),
                    thread: Some(thread_id),
                    label: status.name.clone(),
                    detail: SharedString::from(format!(
                        "{} · {}",
                        status.agent,
                        activity_label(status.activity)
                    )),
                    color: status.color,
                    is_default: current && thread_index == active,
                });
            }
        }
        targets.sort_by_key(|target| !target.is_default);
        if let Some(panel) = session
            .fleet_agents
            .iter()
            .find(|panel| **panel == session.agent_panel)
            .or(session.fleet_agents.first())
        {
            targets.push(SendTarget {
                panel: panel.entity_id(),
                thread: None,
                label: SharedString::from(i18n::t!("review.send_new_thread")),
                detail: SharedString::default(),
                color: self.theme.fg2,
                is_default: targets.is_empty(),
            });
        }
        targets
    }

    /// Send notes as one prompt (as a human utterance, without stealing the visible tab).
    ///
    /// Re-resolve the recipient by id (R07). If the panel or thread is gone, do not send; leave the notes unsent
    /// and reopen the recipient menu (do not mark undelivered notes as sent).
    #[allow(clippy::too_many_arguments)]
    fn send_review_notes(
        &mut self,
        session_index: usize,
        review: &Entity<ReviewView>,
        target: &SendTarget,
        prompt: &str,
        note_ids: &[String],
        resend: bool,
        cx: &mut Context<Self>,
    ) {
        let panel = self
            .project_sessions
            .session(session_index)
            .and_then(|session| {
                session
                    .fleet_agents
                    .iter()
                    .find(|panel| panel.entity_id() == target.panel)
                    .cloned()
            });
        let delivered = panel.and_then(|panel| {
            let thread = match &target.thread {
                Some(thread_id) => panel.read(cx).thread_position(thread_id)?,
                None => panel.update(cx, |panel, cx| panel.new_thread_index(cx)),
            };
            let sent = panel.update(cx, |panel, cx| {
                panel.send_user_prompt_to(thread, prompt.to_string(), cx)
            });
            let status = panel.read(cx).statuses().into_iter().nth(thread);
            sent.then_some(status).flatten()
        });
        match delivered {
            Some(status) => {
                review.update(cx, |review, cx| review.mark_notes_sent(note_ids, cx));
                let message = i18n::t!(
                    "review.sent_toast",
                    "count" => note_ids.len(),
                    "thread" => status.name
                );
                self.push_toast(message.into(), status.color, cx);
            }
            None => {
                let color = self
                    .project_sessions
                    .projects
                    .get(session_index)
                    .map(|slot| slot.color)
                    .unwrap_or_else(|| project_color(0));
                self.push_toast(i18n::t!("review.send_target_gone").into(), color, cx);
                // Reopen with the current recipient so it can be chosen again (notes remain unsent).
                let targets = self.review_send_targets(session_index, cx);
                review.update(cx, |review, cx| review.show_send_menu(targets, resend, cx));
            }
        }
    }

    /// A change-review tab disappeared (closed, or the whole tab list was replaced by a rail/branch switch): stop the
    /// background load (R02; keep what was read and the marks, and continue reading next time it is shown).
    /// If the Changes tab is still selected on a Fleet task card, do not stop it, since it is visible again when returning to Fleet.
    pub(crate) fn review_tab_closed(
        &mut self,
        review: &Entity<ReviewView>,
        cx: &mut Context<Self>,
    ) {
        if !self.review_shown_in_fleet(review) {
            review.update(cx, |review, cx| review.deactivate(cx));
        }
    }

    /// Whether this change review is still selected as the Changes tab on a Fleet task card (returning to Fleet shows it without
    /// going through the load entry [`Self::activate_review`]).
    fn review_shown_in_fleet(&self, review: &Entity<ReviewView>) -> bool {
        self.project_sessions
            .sessions()
            .zip(&self.project_sessions.projects)
            .any(|(session, slot)| {
                session.review.as_ref() == Some(review)
                    && matches!(
                        self.chrome.stage_tabs.get(&slot.task_space.id),
                        Some(FleetPane::Diff { .. })
                    )
            })
    }

    /// The working tree changed (file watcher): show "There are new changes" in the open change review.
    pub(crate) fn mark_review_outdated(&mut self, session_index: usize, cx: &mut Context<Self>) {
        let review = self
            .project_sessions
            .session(session_index)
            .and_then(|session| session.review.clone());
        if let Some(review) = review {
            review.update(cx, |review, cx| review.mark_outdated(cx));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// R07: recipients are held by persistent thread id. Even if a previous thread is closed after the menu opens and indices
    /// shift, the notes reach the chosen thread. If the chosen thread itself was closed, do not send; keep the notes unsent
    /// and reopen the recipient menu.
    #[gpui::test]
    fn review_notes_follow_the_chosen_thread_not_its_index(cx: &mut gpui::TestAppContext) {
        let root = std::env::temp_dir().join(format!("mycoder_review_send_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let project = root.join("project");
        std::fs::create_dir_all(&project).unwrap();
        let settings_path = root.join("settings.json");
        std::fs::write(
            &settings_path,
            r#"{"onboarded":true,"agent_prewarm":false}"#,
        )
        .unwrap();
        cx.update(|cx| settings::init(Some(settings_path), None, cx));
        let (workspace, cx) = cx.add_window_view(|_window, cx| {
            Workspace::new(vec![project.clone()], Theme::dark(), None, cx)
        });
        cx.run_until_parked();
        workspace.update_in(cx, |workspace, _window, cx| {
            let panel = workspace.project_sessions.projects[0]
                .session
                .agent_panel
                .clone();
            // Use five threads so index 4 is the running one (`debug_set_activities` marks index % 4 == 0 as
            // Working). Sending to a running thread only queues the message and does not start an agent.
            panel.update(cx, |panel, cx| {
                while panel.statuses().len() < 5 {
                    panel.new_thread_index(cx);
                }
                panel.debug_set_activities(cx);
            });
            let chosen_name = panel.read(cx).statuses()[4].name.clone();
            let chosen = workspace
                .review_send_targets(0, cx)
                .into_iter()
                .find(|target| target.label == chosen_name)
                .expect("there is a fifth recipient");
            let review = workspace.project_sessions.projects[0]
                .session
                .review
                .clone()
                .expect("the session has a change review");

            // Close an earlier thread after opening the menu → the chosen thread's index shifts from 4 to 3.
            panel.update(cx, |panel, cx| panel.close_thread(1, cx));
            workspace.send_review_notes(0, &review, &chosen, "note", &[], false, cx);
            let toast = workspace
                .notifications
                .toasts
                .last()
                .map(|toast| toast.text.to_string())
                .unwrap_or_default();
            assert!(
                toast.contains(chosen_name.as_ref()),
                "reaches the chosen thread: {toast}"
            );
            assert!(!review.read(cx).send_menu_open());

            // Closing the chosen thread itself means no send; reopen the menu so it can be chosen again.
            let thread_id = chosen
                .thread
                .clone()
                .expect("recipient with an existing thread");
            let index = panel
                .read(cx)
                .thread_position(&thread_id)
                .expect("still open");
            panel.update(cx, |panel, cx| panel.close_thread(index, cx));
            workspace.send_review_notes(0, &review, &chosen, "note", &[], false, cx);
            assert!(
                review.read(cx).send_menu_open(),
                "if not delivered, reopen the recipient menu"
            );
        });
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Close a change-review tab via the same entry point as the × button.
    fn close_review_tab(
        workspace: &mut Workspace,
        window: &mut Window,
        cx: &mut Context<Workspace>,
    ) {
        let index = workspace
            .active_session_mut()
            .editor_area
            .tabs
            .iter()
            .position(EditorTab::is_review)
            .expect("change review tab");
        workspace.close_tab_now(index, window, cx);
    }

    /// R02: closing a change-review tab stops the background load (reload next time it is opened). Replacing the whole tab list
    /// via a rail/branch switch does the same. If the Changes tab is still selected on a Fleet task card,
    /// do not stop it, since it is visible again when returning to Fleet.
    #[gpui::test]
    fn closing_the_review_tab_stops_its_load_unless_fleet_shows_it(cx: &mut gpui::TestAppContext) {
        let root =
            std::env::temp_dir().join(format!("mycoder_review_close_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let project = root.join("project");
        std::fs::create_dir_all(&project).unwrap();
        let settings_path = root.join("settings.json");
        std::fs::write(
            &settings_path,
            r#"{"onboarded":true,"agent_prewarm":false}"#,
        )
        .unwrap();
        cx.update(|cx| settings::init(Some(settings_path), None, cx));
        let (workspace, cx) = cx.add_window_view(|_window, cx| {
            Workspace::new(vec![project.clone()], Theme::dark(), None, cx)
        });
        cx.run_until_parked();
        workspace.update_in(cx, |workspace, window, cx| {
            let review = workspace.project_sessions.projects[0]
                .session
                .review
                .clone()
                .expect("the session has a change review");
            workspace.open_review_tab(&OpenReview, window, cx);
            assert_eq!(review.read(cx).load_progress().0, "loading");
            close_review_tab(workspace, window, cx);
            assert_eq!(
                review.read(cx).load_progress().0,
                "idle",
                "closing stops loading (reload next time it is opened)"
            );

            workspace.open_review_tab(&OpenReview, window, cx);
            assert_eq!(review.read(cx).load_progress().0, "loading");
            workspace.open_slot_files(window, cx);
            assert!(!workspace
                .active_session_mut()
                .editor_area
                .tabs
                .iter()
                .any(EditorTab::is_review));
            assert_eq!(
                review.read(cx).load_progress().0,
                "idle",
                "stops when the tab list is replaced and it disappears"
            );

            let space = workspace.project_sessions.projects[0].task_space.id.clone();
            workspace
                .chrome
                .stage_tabs
                .insert(space.clone(), FleetPane::Diff { space });
            workspace.open_review_tab(&OpenReview, window, cx);
            assert_eq!(review.read(cx).load_progress().0, "loading");
            close_review_tab(workspace, window, cx);
            assert_eq!(
                review.read(cx).load_progress().0,
                "loading",
                "shown in Fleet Changes tab, so keep loading"
            );
        });
        let _ = std::fs::remove_dir_all(&root);
    }
}
