use crate::workspace::*;

/// Display time of the project-switch flash (appear → hold → fade out, total ms).
const PROJECT_FLASH_TOTAL_MS: u64 = 1000;
/// Point within the total when the fade-out starts (0..1). Opaque and held until then.
const PROJECT_FLASH_HOLD_RATIO: f32 = 0.6;

impl Workspace {
    pub(crate) fn close_hover(&mut self, cx: &mut Context<Self>) {
        if self.session_mut().editor_area.hover.take().is_some() {
            // Also invalidate any in-flight response.
            let generation = &mut self.session_mut().editor_area.hover_generation;
            *generation = generation.wrapping_add(1);
            cx.notify();
        }
    }

    /// Committed editor input ([`EditorInputEvent::Typed`]) → automatic completion trigger (M10).
    /// Identifier character = filter if open, new-word popup if closed. `.` / `::` = new request.
    /// Anything else = close. A word dismissed with Esc isn't shown again until its first character changes.
    pub(crate) fn on_editor_typed(
        &mut self,
        editor: &Entity<EditorView>,
        event: &EditorInputEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let text = match event {
            EditorInputEvent::Typed(text) => {
                // Typed in the editor = focus left the explorer (⌥⌘C returns to `path:line`).
                self.chrome.explorer_clicked_file = None;
                text
            }
            EditorInputEvent::HunkClicked { hunk, position } => {
                if self.active_editor().as_ref() == Some(editor) {
                    self.on_hunk_clicked(hunk.clone(), *position, cx);
                }
                return;
            }
            EditorInputEvent::CaretJumped { from } => {
                // Long-distance click → add the pre-move position to navigation history (M10-11).
                if self.active_editor().as_ref() == Some(editor) {
                    if let Some(path) = self.active_tab_path() {
                        let position = (path, *from);
                        let area = self.session_mut();
                        if area.editor_area.nav_back.last() != Some(&position) {
                            area.editor_area.nav_back.push(position);
                            if area.editor_area.nav_back.len() > 100 {
                                area.editor_area.nav_back.remove(0);
                            }
                            area.editor_area.nav_forward.clear();
                        }
                    }
                }
                return;
            }
        };
        // Do nothing for non-active tabs (e.g., the comparison view).
        if self.active_editor().as_ref() != Some(editor) {
            return;
        }
        // Clear hover when typing.
        self.close_hover(cx);
        // `/` at the start of a Markdown line = slash menu (O29; choose and insert a heading, list, code block, table, etc.).
        if text == "/" && self.session().editor_area.completion.is_none() {
            let starts_line = {
                let view = editor.read(cx);
                view.is_markdown() && view.line_before_caret().trim_start() == "/"
            };
            if starts_line {
                self.show_slash_menu(window, cx);
                return;
            }
        }
        let (before, word_start) = {
            let view = editor.read(cx);
            (
                view.text_before_caret(4),
                view.identifier_prefix_at_caret().0,
            )
        };
        match classify_completion_trigger(text, &before) {
            CompletionTrigger::Identifier => {
                if let Some(state) = self.session_mut().editor_area.completion.as_mut() {
                    // Open → filter client-side (no new LSP request).
                    if let Some(last) = text.chars().last() {
                        state.prefix.push(last);
                        state.selected = 0;
                        if state.filtered().is_empty() {
                            self.close_completion(window, cx);
                        }
                    }
                    cx.notify();
                    return;
                }
                // Closed → auto-popup unless the word was dismissed with Esc.
                if self.session().editor_area.completion_suppressed_word == Some(word_start) {
                    return;
                }
                self.session_mut().editor_area.completion_suppressed_word = None;
                self.request_completion(window, cx);
            }
            CompletionTrigger::Fresh => {
                // `.` / `::` request member/path completion anew (also clears the Esc suppression).
                self.session_mut().editor_area.completion_suppressed_word = None;
                if self.session().editor_area.completion.is_some() {
                    self.close_completion(window, cx);
                }
                self.request_completion(window, cx);
            }
            CompletionTrigger::None => {
                if self.session().editor_area.completion.is_some() {
                    self.close_completion(window, cx);
                }
            }
        }
    }

    pub(crate) fn switch_project(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Thread history belongs to the project that was open when it started (O15). Close it when switching with ⌘1..9 etc.
        // (so it doesn't open against the previous project's panel).
        if self.overlays.thread_history.take().is_some() {
            cx.notify();
        }
        // Selecting a project from Chat leaves Chat (even for the same project, it "returns there").
        if self.chat_mode() {
            self.set_chat_mode(false, window, cx);
        }
        let Some(active) = active_index_after_switch(
            self.project_sessions.active,
            index,
            self.project_sessions.projects.len(),
        ) else {
            return;
        };
        // ── Determine focus following (read before switching, while the old session is still rendered) ──
        // If the user was on an old session's surface (composer/terminal/editor), switching removes that element from the render tree,
        // and GPUI falls back to dispatching keys to the window root = all of Workspace's
        // on_action handlers are bypassed and shortcuts die (a "can't go back" report with ⌃⌘↑↓, 2026-08-17).
        // Remember which surface was active and reattach to the same surface in the new session after switching.
        let agent_had_focus = self
            .session()
            .agent_panel
            .read(cx)
            .contains_focus(window, cx);
        let terminal_had_focus = self
            .session()
            .terminal_dock
            .read(cx)
            .contains_focus(window, cx);
        // In fleet formation mode, every session's panel keeps rendering (focus doesn't get lost), so leave it alone.
        let follow_focus = !self.chrome.fleet_mode && !self.chrome_owns_focus(window);
        self.project_sessions.active = active;
        self.load_active_slot(window, cx);
        // A formation belongs to "this repository"; when crossing repos, swap the grid for the destination's.
        if self.chrome.fleet_mode {
            self.seed_fleet_cells(cx);
        }
        if follow_focus {
            self.focus_session_surface(agent_had_focus, terminal_had_focus, window, cx);
        }
        self.save_state(cx);
        cx.notify();
    }

    /// Entry point for keyboard switching only (⌃⌘↑↓ / ⌘1..9): on success, flash the destination name in the center.
    /// Rail clicks and the ⌘O picker don't show it (the destination is visible; they don't use this entry point).
    pub(crate) fn switch_project_flashed(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let before = self.project_sessions.active;
        self.switch_project(index, window, cx);
        if self.project_sessions.active != before {
            self.flash_project_name(cx);
        }
    }

    /// ⌘1..9: switch to the `position`-th project from the top of the rail (0-based). Task worktrees not shown on the rail aren't counted
    /// ([`Self::rail_slots`]). If that slot doesn't exist, do nothing.
    pub(crate) fn switch_rail_project_flashed(
        &mut self,
        position: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(index) = self.rail_slots().get(position).copied() else {
            return;
        };
        self.switch_project_flashed(index, window, cx);
    }

    /// Cyclic switching along the rail (⌃⌘↑↓, and ↑/↓ after focusing the rail). `step` +1 moves down (next),
    /// -1 moves up (previous). Only **projects on the rail** cycle; Task worktrees created by Captain or ＋ Task
    /// (slots not on the rail) are skipped. Previously all slots cycled, so it was easy to land on a Task appended at the end
    /// while the rail highlight stayed put (reported by the user on 2026-10-07).
    /// While in a Task, count from that repository's highlighted rail slot. Since this key switch doesn't show the destination,
    /// flash the destination name in the center.
    pub(crate) fn switch_adjacent_project(
        &mut self,
        step: isize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let rail = self.rail_slots();
        let anchor = self.rail_anchor(self.project_sessions.active);
        if let Some(target) = adjacent_rail_slot(&rail, anchor, step) {
            self.switch_project_flashed(target, window, cx);
        }
    }

    /// Indices of slots that have a rail entry (top to bottom). The rail is per repository; Task worktrees are
    /// excluded (`render_rail`). Rail key operations (⌘1..9, ⌃⌘↑↓, ↑/↓) count only entries listed here.
    pub(crate) fn rail_slots(&self) -> Vec<usize> {
        self.project_sessions
            .projects
            .iter()
            .enumerate()
            .filter(|(_, slot)| slot.task_space.is_integration())
            .map(|(index, _)| index)
            .collect()
    }

    /// Which rail slot a slot corresponds to (index into `projects`). For an integration slot, it's that slot itself; for a Task,
    /// it's the integration slot of the same repository (the main worktree — [`Self::integration_slot_for`]). `None` if there is none.
    fn rail_anchor(&self, index: usize) -> Option<usize> {
        let slot = self.project_sessions.projects.get(index)?;
        if slot.task_space.is_integration() {
            return Some(index);
        }
        self.integration_slot_for(slot.repository_key())
    }

    /// Flash the active project's name large in the center (auto-hides after about one second).
    /// A sense-of-direction aid that confirms "which project am I in" by name in addition to the color rail.
    pub(crate) fn flash_project_name(&mut self, cx: &mut Context<Self>) {
        let Some(slot) = self.active_slot() else {
            return;
        };
        let name = slot.name.clone();
        let branch = slot
            .branch
            .clone()
            .or_else(|| slot.worktree_branch.clone())
            .map(SharedString::from);
        let color = slot.color;
        self.overlays.project_flash_gen = self.overlays.project_flash_gen.wrapping_add(1);
        let generation = self.overlays.project_flash_gen;
        self.overlays.project_flash = Some(ProjectFlash {
            name,
            branch,
            color,
            generation,
        });
        cx.notify();
        cx.spawn(async move |workspace, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(PROJECT_FLASH_TOTAL_MS))
                .await;
            let _ = workspace.update(cx, |workspace, cx| {
                // During rapid switches, only the newest generation owns the display (an old timer must not clear the new flash).
                if workspace
                    .overlays
                    .project_flash
                    .as_ref()
                    .is_some_and(|flash| flash.generation == generation)
                {
                    workspace.overlays.project_flash = None;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Render the project-switch flash (centered, topmost). Doesn't accept mouse input (no element with a listener
    /// is placed = it won't block interactions with surfaces below). The fade uses a single with_animation to respect the idle budget.
    pub(crate) fn render_project_flash(&self, _cx: &Context<Self>) -> Option<gpui::AnyElement> {
        let flash = self.overlays.project_flash.as_ref()?;
        let theme = self.theme.clone();
        let hold = PROJECT_FLASH_HOLD_RATIO;
        Some(
            div()
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .justify_center()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(20.))
                        .px(px(40.))
                        .py(px(24.))
                        .bg(theme.bg2)
                        .border_1()
                        .border_color(theme.border)
                        .rounded(px(12.))
                        .shadow(vec![gpui::BoxShadow::new(
                            px(0.),
                            px(8.),
                            gpui::hsla(0., 0., 0., 0.4),
                        )
                        .blur_radius(px(24.))])
                        // Left color bar = project color (identity is consolidated there, UI-SPEC §1.3; don't fill the surface).
                        .child(
                            div()
                                .flex_none()
                                .w(px(5.))
                                .h(px(64.))
                                .rounded(px(2.))
                                .bg(flash.color),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .gap(px(2.))
                                .child(
                                    div()
                                        .text_size(px(44.))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(theme.fg0)
                                        .child(flash.name.clone()),
                                )
                                .children(flash.branch.clone().map(|branch| {
                                    div()
                                        .text_size(px(17.))
                                        .text_color(theme.fg2)
                                        .child(SharedString::from(format!("⎇ {branch}")))
                                })),
                        )
                        .with_animation(
                            ("project-flash", flash.generation as usize),
                            Animation::new(std::time::Duration::from_millis(
                                PROJECT_FLASH_TOTAL_MS,
                            )),
                            // Split the linear delta ourselves (no easing):
                            // fade in (first 15% = 150ms), hold, then fade out over the last 40%.
                            move |element, delta| {
                                let opacity = if delta < 0.15 {
                                    delta / 0.15
                                } else if delta < hold {
                                    1.0
                                } else {
                                    1.0 - (delta - hold) / (1.0 - hold)
                                };
                                element.opacity(opacity)
                            },
                        ),
                )
                .into_any_element(),
        )
    }

    /// Whether a persistent workspace surface that keeps rendering after switching (picker overlays, control, herd rename, the app itself)
    /// has focus. While it does, don't steal focus by following the switch (don't break overlay interaction).
    fn chrome_owns_focus(&self, window: &Window) -> bool {
        self.overlays.picker.is_some()
            || self.overlays.thread_history.is_some()
            || self.overlays.color_picker.is_some()
            || self.overlays.worktree_delete.is_some()
            || self.overlays.rail_menu.is_some()
            || self.overlays.add_project_dialog_open
            || self.chrome.task_renaming.is_some()
            || self.chrome.terminal_renaming.is_some()
            || self.chrome.control_focus.is_focused(window)
            // Don't jump to the destination while the rail has focus. Doing so makes the first ↑ leave for the editor,
            // and the second ↑ moves the caret, preventing repeated switching (2026-09-12).
            || self.chrome.rail_focus.is_focused(window)
            || self.chrome.threads_focus.is_focused(window)
            || self.focus_handle.is_focused(window)
    }

    /// After switching projects, move focus to the corresponding surface in the new session.
    /// Agent → composer / Terminal → active terminal / everything else (editor, left dock, etc.) → active
    /// editor (or the workspace itself if no tabs). Every branch must land on a rendered element.
    pub(crate) fn focus_session_surface(
        &mut self,
        agent_had_focus: bool,
        terminal_had_focus: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if agent_had_focus {
            let panel = self.session().agent_panel.clone();
            panel.update(cx, |panel, cx| panel.focus_composer(window, cx));
            return;
        }
        if terminal_had_focus {
            if let Some(terminal) = self.session().terminal_dock.read(cx).active_terminal() {
                let handle = terminal.read(cx).focus_handle();
                window.focus(&handle, cx);
                return;
            }
        }
        match self.active_editor() {
            Some(editor) => {
                let handle = editor.read(cx).focus_handle(cx);
                window.focus(&handle, cx);
            }
            None => window.focus(&self.focus_handle, cx),
        }
    }

    /// Make the active session the displayed one. Don't discard existing entities/processes; restore tabs only on first use.
    pub(crate) fn load_active_slot(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.session().editor_area.loaded {
            self.open_slot_files(window, cx);
            self.session_mut().editor_area.loaded = true;
        }
        self.refresh_git_status(cx);
        // Project settings (`.mycoder/settings.json`) follow the active rail slot. Without this,
        // only the project that was open at startup ever contributes its settings, so agents
        // enabled/configured in a newly opened project stay invisible to its agent panel.
        settings::set_project_dir(
            self.project_sessions
                .projects
                .get(self.project_sessions.active)
                .map(|slot| slot.worktree.root().to_path_buf()),
            cx,
        );
        self.update_agent_destination(cx);
        self.sync_agent_on_screen(cx);
        if self.session()._watch.is_none() {
            self.start_watcher(cx);
        }
        if self.chrome.show_bottom {
            self.session().terminal_dock.update(cx, |dock, cx| {
                dock.ensure_active(cx);
            });
        }
    }

    /// Distribute which panels a human is viewing. Pre-start agents only for panels being viewed (don't start agents for every
    /// rail project at startup). Other Fleet cells start agents on send even when visible.
    pub(crate) fn sync_agent_on_screen(&self, cx: &mut Context<Self>) {
        let chat_active = self.project_sessions.chat_active;
        let active = self.project_sessions.active;
        // The Editor thread open to the right of Chat is also visible.
        let peek = self.chrome.chat_peek.as_ref().filter(|_| chat_active);
        for (index, session) in self.project_sessions.sessions().enumerate() {
            let project_on_screen = !chat_active && index == active;
            for panel in &session.fleet_agents {
                let on_screen = project_on_screen || peek == Some(panel);
                panel.update(cx, |panel, cx| panel.set_on_screen(on_screen, cx));
            }
        }
        if let Some(chat) = self.chat_session() {
            for panel in &chat.fleet_agents {
                panel.update(cx, |panel, cx| panel.set_on_screen(chat_active, cx));
            }
        }
    }

    /// Reflect the active project name and branch in the Agent panel's destination chip.
    pub(crate) fn update_agent_destination(&self, cx: &mut Context<Self>) {
        self.update_agent_destination_for(self.project_sessions.active, cx);
    }

    /// In Fleet, non-active TaskSpace composers can be used at the same time, so each AgentPanel gets
    /// its own host/cwd/context baked in. Don't rely on the active session at access time.
    ///
    /// The destination chip (name, branch, host, cwd) is determined solely by in-memory values, so update it immediately.
    /// The ＋context candidate file list needs a directory scan, so it's split out into
    /// [`Self::refresh_context_files_for`] and filled in the background.
    pub(crate) fn update_agent_destination_for(&self, index: usize, cx: &mut Context<Self>) {
        let (name, branch, host, cwd) = match self.project_sessions.projects.get(index) {
            Some(slot) => (
                slot.name.clone(),
                slot.branch
                    .clone()
                    .or_else(|| slot.worktree_branch.clone())
                    .map(SharedString::from),
                slot.worktree.host().clone(),
                Some(slot.worktree.root().to_path_buf()),
            ),
            None => (
                SharedString::from("—"),
                None,
                host::LocalHost::shared(),
                None,
            ),
        };
        if let Some(session) = self.project_sessions.session(index) {
            for panel in &session.fleet_agents {
                panel.update(cx, |panel, cx| {
                    panel.set_destination(
                        name.clone(),
                        branch.clone(),
                        host.clone(),
                        cwd.clone(),
                        cx,
                    )
                });
            }
        }
        self.refresh_context_files_for(index, cx);
    }

    /// Collect ＋context candidate files (up to 2000 relative paths directly under the project) **in the background** and stream them in.
    ///
    /// This used to run synchronously inside `update_agent_destination_for`. Enumerating files directly under a project
    /// isn't cheap, so don't run it on the UI thread (hang report from 2026-09-05).
    pub(crate) fn refresh_context_files_for(&self, index: usize, cx: &mut Context<Self>) {
        let Some(slot) = self.project_sessions.projects.get(index) else {
            return;
        };
        let host = slot.worktree.host().clone();
        let root = slot.worktree.root().to_path_buf();
        let host_id = host.id().to_string();
        let scan_host = host.clone();
        let scan_root = root.clone();
        cx.spawn(async move |workspace, cx| {
            let files: Vec<SharedString> = cx
                .background_executor()
                .spawn(async move {
                    let mut listed = project::all_files_on(scan_host.as_ref(), &scan_root, 2000);
                    // Like the second ⌘P pass, include files hidden by gitignore (D19).
                    // Users sometimes want build outputs or .env attached, so prioritize the first pass but append these afterwards.
                    if scan_host.id() == host::LocalHost::shared().id() {
                        let seen: std::collections::HashSet<std::path::PathBuf> =
                            listed.iter().map(|(path, _)| path.clone()).collect();
                        listed.extend(project::ignored_files_local(&scan_root, &seen, 500));
                    }
                    listed
                        .into_iter()
                        .map(|(_, relative)| SharedString::from(relative))
                        .collect::<Vec<_>>()
                })
                .await;
            let _ = workspace.update(cx, |workspace, cx| {
                // Discard the result if the rail was reordered or the active project changed during enumeration.
                // Use the destination itself (host + root) for identity, so no generation counter is needed.
                let still_same =
                    workspace
                        .project_sessions
                        .projects
                        .get(index)
                        .is_some_and(|slot| {
                            slot.worktree.root() == root && slot.worktree.host().id() == host_id
                        });
                if !still_same {
                    return;
                }
                if let Some(session) = workspace.project_sessions.session(index) {
                    for panel in &session.fleet_agents {
                        panel.update(cx, |panel, cx| panel.set_context_files(files.clone(), cx));
                    }
                }
            });
        })
        .detach();
    }

    // ── Tab/thread shortcuts (⌘W / ⌘⇧A) ──
}

/// Destination before/after on the rail (index into `projects`). `rail` is the index of a rail slot (top to bottom);
/// `anchor` is the current slot. With no slot (in a Task without an integration slot), start from the top for ↓ or the bottom for ↑.
/// If there's no destination other than the current slot, return `None` (do nothing).
fn adjacent_rail_slot(rail: &[usize], anchor: Option<usize>, step: isize) -> Option<usize> {
    let position = anchor.and_then(|anchor| rail.iter().position(|&index| index == anchor));
    let Some(position) = position else {
        return if step >= 0 { rail.first() } else { rail.last() }.copied();
    };
    if rail.len() < 2 {
        return None;
    }
    let target = (position as isize + step).rem_euclid(rail.len() as isize) as usize;
    rail.get(target).copied()
}

#[cfg(test)]
mod tests {
    use super::adjacent_rail_slot;

    /// At startup, the project file list reaches the Agents panel (candidates for ＋context / `@`).
    /// If it's empty, no candidates appear even when text is typed in the search field.
    #[gpui::test]
    fn agent_panel_gets_project_files_for_context_picker(cx: &mut gpui::TestAppContext) {
        let root =
            std::env::temp_dir().join(format!("mycoder_context_files_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("src")).unwrap();
        std::fs::write(root.join("src/main.rs"), "fn main() {}").unwrap();
        std::fs::write(root.join("README.md"), "hi").unwrap();
        let settings_path = root.join("settings.json");
        std::fs::write(
            &settings_path,
            r#"{"onboarded":true,"agent_prewarm":false}"#,
        )
        .unwrap();
        cx.update(|cx| settings::init(Some(settings_path), None, cx));
        let (workspace, cx) = cx.add_window_view(|_window, cx| {
            super::super::Workspace::new(vec![root.clone()], theme_core::Theme::dark(), None, cx)
        });
        cx.run_until_parked();
        let files = workspace.read_with(cx, |workspace, cx| {
            workspace.project_sessions.projects[0]
                .session
                .agent_panel
                .read(cx)
                .context_files()
                .to_vec()
        });
        assert!(
            files.iter().any(|path| path.as_ref() == "src/main.rs"),
            "src/main.rs is among the candidates (actual: {files:?})"
        );
        assert!(files.iter().any(|path| path.as_ref() == "README.md"));
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Rail = [0, 1, 4] (2 and 3 are Task worktrees appended at the end and not shown on the rail).
    #[test]
    fn adjacent_rail_slot_skips_slots_that_are_not_on_the_rail() {
        let rail = [0, 1, 4];
        assert_eq!(
            adjacent_rail_slot(&rail, Some(1), 1),
            Some(4),
            "skip the Task"
        );
        assert_eq!(
            adjacent_rail_slot(&rail, Some(4), 1),
            Some(0),
            "from the end to the start"
        );
        assert_eq!(
            adjacent_rail_slot(&rail, Some(0), -1),
            Some(4),
            "from the start to the end"
        );
        assert_eq!(adjacent_rail_slot(&rail, Some(4), -1), Some(1));
    }

    #[test]
    fn adjacent_rail_slot_without_a_place_on_the_rail_enters_from_the_edge() {
        let rail = [0, 1, 4];
        assert_eq!(adjacent_rail_slot(&rail, None, 1), Some(0));
        assert_eq!(adjacent_rail_slot(&rail, None, -1), Some(4));
        assert_eq!(adjacent_rail_slot(&[3], None, 1), Some(3));
        assert_eq!(adjacent_rail_slot(&[], None, 1), None);
    }

    #[test]
    fn adjacent_rail_slot_with_one_project_stays() {
        assert_eq!(adjacent_rail_slot(&[0], Some(0), 1), None);
        assert_eq!(adjacent_rail_slot(&[0], Some(0), -1), None);
    }
}
