//! Post-processing of child events that need a `Window`, batched at the end of an effect cycle.
//!
//! Child subscriptions receive no `Window`, so instead of setting a flag they queue a
//! [`ShellEffect`] on the workspace; [`Workspace::process_pending_shell_effects`] drains the queue
//! with one exhaustive `match`. There is no second list of conditions to keep in sync: whether
//! anything is pending is just "is the queue non-empty".

use crate::workspace::*;

/// Session a queued shell effect belongs to. Captured when the effect is queued: deferred work
/// used to wait in that session's fields until the session was on screen.
#[derive(Clone, PartialEq, Eq, Debug)]
pub(crate) enum SessionTarget {
    /// A rail slot, by stable `SpaceId` (survives rail removal and reordering).
    Slot(SpaceId),
    /// The Chat session (not a rail slot).
    Chat,
    /// The session of a workspace with no rail slot at all.
    Standalone,
}

/// A deferred action that needs a `Window`, queued by a child-event handler and applied on the
/// next effect cycle.
pub(crate) enum ShellEffect {
    // ── Workspace-level effects (applied to the shell itself) ──
    ChatPeekHandoff(Entity<AgentPanel>),
    FocusNextFrame(FocusHandle),
    CloseStaleConflictView,
    OpenFontPicker(&'static str),
    OpenShellPicker,
    OpenTerminalShellMenu(Entity<TerminalDock>),
    MoveFloatToDock,
    ToggleAgentFullScreen,
    OpenSettingsCommand {
        command: String,
        title: String,
    },
    OpenSettingsJson,
    OpenExternalPaths(Vec<PathBuf>),
    OpenExternalGoto {
        path: PathBuf,
        line: usize,
        column: usize,
    },
    SwitchProject(usize),
    EnterChatMode,
    // ── Session-level effects (applied to `target` once it is on screen) ──
    TransientTab {
        target: SessionTarget,
        title: PathBuf,
        /// Boxed: the buffer is by far the largest payload (keeps the enum small).
        buffer: Box<Buffer>,
    },
    OpenHistory {
        target: SessionTarget,
    },
    Navigation {
        target: SessionTarget,
        path: PathBuf,
        line: usize,
        column: usize,
    },
    /// A search-result click: open the file (preview tab when enabled) and reveal the hit.
    OpenSearchMatch {
        path: PathBuf,
        line: usize,
        column: usize,
        /// Ctrl+Enter / the row menu: show it in the right split pane instead.
        to_side: bool,
    },
    /// Esc in the search panel: leave the search tab for the nearest other one.
    LeaveSearchTab,
    CloseCleanTabs {
        target: SessionTarget,
    },
    Preview {
        target: SessionTarget,
        path: PathBuf,
        keeps_focus: bool,
    },
    OpenGitDiff {
        target: SessionTarget,
        path: PathBuf,
    },
    RunGitAction {
        target: SessionTarget,
        action: crate::workspace::git_controller::PendingGitAction,
    },
}

impl ShellEffect {
    /// Session this effect is bound to (`None` = workspace-level, applies immediately).
    fn target(&self) -> Option<&SessionTarget> {
        match self {
            ShellEffect::TransientTab { target, .. }
            | ShellEffect::OpenHistory { target }
            | ShellEffect::Navigation { target, .. }
            | ShellEffect::CloseCleanTabs { target }
            | ShellEffect::Preview { target, .. }
            | ShellEffect::OpenGitDiff { target, .. }
            | ShellEffect::RunGitAction { target, .. } => Some(target),
            _ => None,
        }
    }

    /// Effects the old code kept in a `Vec` (all entries applied, in order) instead of one field.
    fn appends(&self) -> bool {
        matches!(
            self,
            ShellEffect::OpenExternalPaths(_) | ShellEffect::OpenExternalGoto { .. }
        )
    }

    /// Whether queueing `self` replaces `other` instead of appending. The old single-valued
    /// fields (`Option`/`bool`) had "last write wins" semantics.
    fn replaces(&self, other: &Self) -> bool {
        !self.appends()
            && std::mem::discriminant(self) == std::mem::discriminant(other)
            && self.target() == other.target()
    }

    /// Whether the session (or shell) this effect targets is on screen right now. Effects for a
    /// background session stay queued until that session is viewed, exactly like the old fields.
    fn applies_now(&self, workspace: &Workspace) -> bool {
        let sessions = &workspace.project_sessions;
        match self.target() {
            None => true,
            Some(SessionTarget::Chat) => sessions.chat_active,
            Some(SessionTarget::Standalone) => {
                !sessions.chat_active && sessions.projects.is_empty()
            }
            Some(SessionTarget::Slot(space)) => {
                !sessions.chat_active
                    && sessions
                        .projects
                        .get(sessions.active)
                        .is_some_and(|slot| &slot.task_space.id == space)
            }
        }
    }

    /// Apply one effect. This match is exhaustive: a new variant does not compile until it is
    /// handled here, which is what the old hand-written `has_pending` chain could not guarantee.
    fn apply(self, workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
        match self {
            ShellEffect::ChatPeekHandoff(panel) => {
                workspace.hand_chat_peek_to_editor(panel, window, cx)
            }
            ShellEffect::FocusNextFrame(focus) => window.focus(&focus, cx),
            ShellEffect::CloseStaleConflictView => workspace.close_conflict_view(window, cx),
            ShellEffect::OpenFontPicker(key) => workspace.open_font_picker(key, window, cx),
            ShellEffect::OpenShellPicker => workspace.open_shell_picker(window, cx),
            ShellEffect::OpenTerminalShellMenu(dock) => {
                workspace.open_new_terminal_shell_picker(dock, window, cx)
            }
            ShellEffect::MoveFloatToDock => workspace.move_float_terminal_to_dock(window, cx),
            ShellEffect::ToggleAgentFullScreen => {
                workspace.toggle_agent_full_screen_state(window, cx)
            }
            ShellEffect::OpenSettingsCommand { command, title } => {
                workspace.open_command_terminal(&command, &title, window, cx)
            }
            ShellEffect::OpenSettingsJson => workspace.open_user_settings_json(window, cx),
            ShellEffect::OpenExternalPaths(paths) => {
                workspace.open_external_paths(paths, window, cx)
            }
            ShellEffect::OpenExternalGoto { path, line, column } => {
                workspace.open_file_then(path, window, cx, move |editor, cx| {
                    editor.reveal_position(line, column, cx);
                });
            }
            ShellEffect::SwitchProject(index) => workspace.switch_project(index, window, cx),
            ShellEffect::EnterChatMode => workspace.set_chat_mode(true, window, cx),
            ShellEffect::TransientTab { title, buffer, .. } => {
                workspace.open_transient_tab(title, *buffer, window, cx)
            }
            ShellEffect::OpenHistory { .. } => {
                workspace.open_thread_history(&ThreadHistory, window, cx)
            }
            ShellEffect::Navigation {
                path, line, column, ..
            } => {
                workspace.record_nav_position(cx);
                workspace.open_file_then(path, window, cx, move |editor, cx| {
                    editor.reveal_position(line, column, cx);
                });
            }
            ShellEffect::OpenSearchMatch {
                path,
                line,
                column,
                to_side,
            } => {
                if to_side {
                    // Open to the Side: the same buffer in the right split pane, revealed
                    // once it has loaded.
                    workspace.open_path_in_split(path.clone(), Some((line, column)), window, cx);
                } else {
                    workspace.record_nav_position(cx);
                    workspace.open_file_then(path.clone(), window, cx, move |editor, cx| {
                        editor.reveal_position(line, column, cx);
                    });
                    // Mark the tab preview (replaced by the next search-result click) when it
                    // already exists; a tab still loading opens normal and is kept.
                    workspace.settle_preview_tab(&path, window, cx);
                }
            }
            ShellEffect::LeaveSearchTab => {
                workspace.return_from_search_tab(window, cx);
            }
            ShellEffect::CloseCleanTabs { .. } => {
                // Chat: the viewed chat changed. Close the previous chat's artifacts (keep unsaved edits and pinned tabs).
                for index in (0..workspace.active_session().editor_area.tabs.len()).rev() {
                    let tab = &workspace.active_session().editor_area.tabs[index];
                    if !tab.is_dirty(cx) && !tab.pinned {
                        workspace.close_tab_at(index, window, cx);
                    }
                }
            }
            ShellEffect::Preview {
                path, keeps_focus, ..
            } => {
                workspace.record_nav_position(cx);
                let kind = chat_core::folder::preview_kind(&path);
                workspace.open_file_then(path, window, cx, move |editor, cx| {
                    if let Some(chat_core::folder::PreviewKind::Markdown) = kind {
                        editor.set_rendered_markdown(true, cx)
                    }
                });
                // When showing an agent-written artifact, do not steal focus from a partially typed input.
                if keeps_focus && workspace.chat_mode() {
                    let panel = workspace.active_session().agent_panel.clone();
                    workspace.select_surface(SurfaceSelection::Agent);
                    window.defer(cx, move |window, cx| {
                        panel.update(cx, |panel, cx| panel.focus_composer(window, cx));
                    });
                }
            }
            ShellEffect::OpenGitDiff { path, .. } => {
                workspace.open_diff_tab_for(path, None, project::DiffBase::Head, window, cx)
            }
            ShellEffect::RunGitAction { action, .. } => {
                workspace.run_pending_git_action(action, window, cx)
            }
        }
    }
}

impl Workspace {
    /// Target of a specific rail slot's session.
    pub(crate) fn slot_target(&self, index: usize) -> Option<SessionTarget> {
        self.project_sessions
            .projects
            .get(index)
            .map(|slot| SessionTarget::Slot(slot.task_space.id.clone()))
    }

    /// Target of effects produced on "the active session" right now.
    pub(crate) fn session_target(&self) -> SessionTarget {
        let sessions = &self.project_sessions;
        if sessions.chat_active {
            return SessionTarget::Chat;
        }
        match sessions.projects.get(sessions.active) {
            Some(slot) => SessionTarget::Slot(slot.task_space.id.clone()),
            None => SessionTarget::Standalone,
        }
    }

    /// Queue a deferred effect. Single-valued effects replace their predecessor (the old fields
    /// were `Option`/`bool`); list-valued ones append.
    pub(crate) fn queue_shell_effect(&mut self, effect: ShellEffect) {
        if let Some(queued) = self
            .pending_shell_effects
            .iter_mut()
            .find(|queued| queued.replaces(&effect))
        {
            *queued = effect;
        } else {
            self.pending_shell_effects.push_back(effect);
        }
    }

    /// Paths from IPC (a `Vec` in the old field): append to an already queued batch, keep order.
    pub(crate) fn queue_external_paths(&mut self, paths: Vec<PathBuf>) {
        if paths.is_empty() {
            return;
        }
        if let Some(ShellEffect::OpenExternalPaths(queued)) = self
            .pending_shell_effects
            .iter_mut()
            .find(|effect| matches!(effect, ShellEffect::OpenExternalPaths(_)))
        {
            queued.extend(paths);
        } else {
            self.pending_shell_effects
                .push_back(ShellEffect::OpenExternalPaths(paths));
        }
    }

    /// The old field was toggled, so two requests in one cycle cancel out.
    pub(crate) fn queue_agent_full_screen_toggle(&mut self) {
        if let Some(index) = self
            .pending_shell_effects
            .iter()
            .position(|effect| matches!(effect, ShellEffect::ToggleAgentFullScreen))
        {
            self.pending_shell_effects.remove(index);
        } else {
            self.pending_shell_effects
                .push_back(ShellEffect::ToggleAgentFullScreen);
        }
    }

    /// `pending_chat_mode = value`: queue the mode change, or cancel a queued one.
    pub(crate) fn set_pending_chat_mode(&mut self, enabled: bool) {
        if enabled {
            self.queue_shell_effect(ShellEffect::EnterChatMode);
        } else {
            self.pending_shell_effects
                .retain(|effect| !matches!(effect, ShellEffect::EnterChatMode));
        }
    }

    /// Forget deferred work aimed at a session that is going away (its old per-session fields would
    /// have been dropped with it).
    pub(crate) fn forget_session(&mut self, target: &SessionTarget) {
        self.pending_shell_effects
            .retain(|effect| effect.target() != Some(target));
    }

    /// Take a queued project switch (a caller with a `Window` completes it immediately).
    pub(crate) fn take_pending_project_switch(&mut self) -> Option<usize> {
        self.take_pending_effect(|effect| match effect {
            ShellEffect::SwitchProject(index) => Some(*index),
            _ => None,
        })
    }

    /// Take a queued focus move (a caller with a `Window` applies it immediately).
    pub(crate) fn take_pending_focus(&mut self) -> Option<FocusHandle> {
        self.take_pending_effect(|effect| match effect {
            ShellEffect::FocusNextFrame(focus) => Some(focus.clone()),
            _ => None,
        })
    }

    /// Remove the first queued effect `pick` recognizes and return its value.
    fn take_pending_effect<T>(&mut self, pick: impl Fn(&ShellEffect) -> Option<T>) -> Option<T> {
        let index = self
            .pending_shell_effects
            .iter()
            .position(|effect| pick(effect).is_some())?;
        let effect = self.pending_shell_effects.remove(index)?;
        pick(&effect)
    }

    /// Whether post-processing of child events requiring a Window is pending.
    ///
    /// A child subscription receives no `Window`, so it is not run during render; instead it is batched at the end
    /// of the current effect cycle. This keeps root Render free of state changes and I/O.
    pub(super) fn has_pending_shell_effects(&self) -> bool {
        // The stale conflict view is derived from editor state, not queued by a producer.
        self.conflict_view_is_stale()
            || self
                .pending_shell_effects
                .iter()
                .any(|effect| effect.applies_now(self))
    }

    pub(crate) fn process_pending_shell_effects(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Closing a stale conflict view is derived state, so queue it here (the apply match stays the only place
        // that knows how to close it).
        if self.conflict_view_is_stale() {
            self.queue_shell_effect(ShellEffect::CloseStaleConflictView);
        }
        // Drain in queue order. Effects queued by an applied effect (e.g. the chat handoff revealing a file)
        // are picked up in the same cycle.
        while let Some(index) = self
            .pending_shell_effects
            .iter()
            .position(|effect| effect.applies_now(self))
        {
            let effect = self
                .pending_shell_effects
                .remove(index)
                .expect("the position is in range");
            effect.apply(self, window, cx);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every variant constructed once, queued, and drained: each comes out exactly once. The list
    /// below covers the enum as of this test; a new variant is still caught at compile time by the
    /// exhaustive `match` in `apply`.
    #[gpui::test]
    fn every_shell_effect_variant_drains_exactly_once(cx: &mut gpui::TestAppContext) {
        let root = std::env::temp_dir().join(format!(
            "mycoder_shell_effects_{}_{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        std::fs::create_dir_all(&root).unwrap();
        let (workspace, cx) =
            cx.add_window_view(|_, cx| Workspace::new(vec![root.clone()], Theme::dark(), None, cx));
        workspace.update_in(cx, |workspace, _window, cx| {
            let agent = cx.new(|cx| AgentPanel::new(Theme::dark(), cx));
            let dock = cx.new(|_| {
                TerminalDock::new(
                    TerminalLaunch {
                        cwd: None,
                        shell: None,
                    },
                    Theme::dark(),
                )
            });
            let focus = cx.focus_handle();
            let target = workspace.session_target();
            let variants = vec![
                ShellEffect::ChatPeekHandoff(agent),
                ShellEffect::FocusNextFrame(focus),
                ShellEffect::CloseStaleConflictView,
                ShellEffect::OpenFontPicker("code_font_family"),
                ShellEffect::OpenShellPicker,
                ShellEffect::OpenTerminalShellMenu(dock),
                ShellEffect::MoveFloatToDock,
                ShellEffect::ToggleAgentFullScreen,
                ShellEffect::OpenSettingsCommand {
                    command: "settings".to_string(),
                    title: "Settings".to_string(),
                },
                ShellEffect::OpenSettingsJson,
                ShellEffect::OpenExternalPaths(vec![root.join("a.txt")]),
                ShellEffect::OpenExternalGoto {
                    path: root.join("a.txt"),
                    line: 1,
                    column: 2,
                },
                ShellEffect::SwitchProject(0),
                ShellEffect::EnterChatMode,
                ShellEffect::TransientTab {
                    target: target.clone(),
                    title: root.join("diff"),
                    buffer: Box::new(Buffer::new()),
                },
                ShellEffect::OpenHistory {
                    target: target.clone(),
                },
                ShellEffect::Navigation {
                    target: target.clone(),
                    path: root.join("a.txt"),
                    line: 3,
                    column: 0,
                },
                ShellEffect::CloseCleanTabs {
                    target: target.clone(),
                },
                ShellEffect::Preview {
                    target: target.clone(),
                    path: root.join("a.md"),
                    keeps_focus: true,
                },
                ShellEffect::OpenGitDiff {
                    target: target.clone(),
                    path: root.join("a.txt"),
                },
                ShellEffect::RunGitAction {
                    target,
                    action: crate::workspace::git_controller::PendingGitAction::StageAll,
                },
            ];
            let expected: Vec<_> = variants.iter().map(std::mem::discriminant).collect();
            for effect in variants {
                workspace.queue_shell_effect(effect);
            }
            let drained: Vec<_> = workspace.pending_shell_effects.drain(..).collect();
            let got: Vec<_> = drained.iter().map(std::mem::discriminant).collect();
            assert_eq!(
                got.len(),
                expected.len(),
                "every queued variant drains once"
            );
            for discriminant in expected {
                assert!(
                    got.contains(&discriminant),
                    "variant missing from the drain"
                );
            }
        });
        std::fs::remove_dir_all(&root).ok();
    }

    #[gpui::test]
    fn single_valued_effects_replace_and_lists_append(cx: &mut gpui::TestAppContext) {
        let root = std::env::temp_dir().join(format!(
            "mycoder_shell_effects_dedupe_{}_{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        std::fs::create_dir_all(&root).unwrap();
        let (workspace, cx) =
            cx.add_window_view(|_, cx| Workspace::new(vec![root.clone()], Theme::dark(), None, cx));
        workspace.update_in(cx, |workspace, _window, _cx| {
            workspace.queue_shell_effect(ShellEffect::SwitchProject(0));
            workspace.queue_shell_effect(ShellEffect::SwitchProject(1));
            assert_eq!(workspace.pending_shell_effects.len(), 1, "last switch wins");
            workspace.queue_shell_effect(ShellEffect::OpenExternalPaths(vec![root.join("a")]));
            workspace.queue_shell_effect(ShellEffect::OpenExternalPaths(vec![root.join("b")]));
            assert_eq!(workspace.pending_shell_effects.len(), 3, "paths append");
            workspace.queue_agent_full_screen_toggle();
            workspace.queue_agent_full_screen_toggle();
            assert!(
                !workspace
                    .pending_shell_effects
                    .iter()
                    .any(|effect| matches!(effect, ShellEffect::ToggleAgentFullScreen)),
                "two toggles cancel out"
            );
        });
        std::fs::remove_dir_all(&root).ok();
    }
}
