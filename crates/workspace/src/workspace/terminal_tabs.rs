//! Terminal tabs in the editor area (O24, C03 "mixing different tab kinds"). Open the same
//! terminals as the bottom dock in the same row as file tabs (like VSCode's "Create Terminal in
//! Editor Area" / "Move Terminal into Editor Area").
//!
//! - The session's `terminal_dock` owns the PTY by id (same `TerminalDock::start_session` /
//!   `detach_active` as terminals placed on Fleet tasks). Theme, project color, link clicks, and
//!   ⌘Q confirmation (O4) work just like bottom-dock terminals; tabs only control presentation.
//! - Transient tabs (not saved in the window session, not restored with ⌘⇧T). Terminal tabs survive
//!   switching branches and reopening file tabs (the shell keeps running).
//! - Closing a tab also ends its terminal. If a process is running in the foreground, confirm
//!   before closing (once, no matter how many tabs are closed at once).
//! - ⌘W / ⌘T inside a terminal closes this tab / opens a new terminal in the editor area (handled
//!   by the main pane). ⌘\ (split) is a bottom-dock feature, so the editor area only shows a hint.

use crate::workspace::*;
use gpui::{PromptButton, PromptLevel};
use terminal_view::TerminalEvent;

/// Maximum characters shown in a terminal tab name (shell titles can be long).
const TAB_LABEL_MAX_CHARS: usize = 32;

fn truncate_label(label: &str, max_chars: usize) -> String {
    if label.chars().count() <= max_chars {
        return label.to_string();
    }
    let mut truncated: String = label.chars().take(max_chars.saturating_sub(1)).collect();
    truncated.push('…');
    truncated
}

/// Key for a terminal tab (used for tab identity). Never collides with a file path.
pub(crate) fn terminal_tab_key(session: u64) -> PathBuf {
    PathBuf::from(format!("mycoder-terminal://{session}"))
}

impl Workspace {
    /// Palette "Terminal: Open New in Editor Area" and ⌘T inside a terminal in the editor area.
    pub(crate) fn new_terminal_tab(
        &mut self,
        _: &NewTerminalTab,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.prepare_terminal_tab(cx) {
            return;
        }
        let session = self.allocate_terminal_id();
        let view = self
            .active_session_mut()
            .terminal_dock
            .update(cx, |dock, cx| dock.start_session(session, cx));
        self.push_terminal_tab(view, session, window, cx);
    }

    /// Palette "Terminal: Move to Editor Area": turn the front terminal in the bottom dock into an
    /// editor-area tab (without stopping it). Open a new one if the bottom dock has no terminals.
    /// Collapse the bottom dock when the last one is moved.
    pub(crate) fn move_terminal_to_editor(
        &mut self,
        _: &MoveTerminalToEditor,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.prepare_terminal_tab(cx) {
            return;
        }
        let session = self.allocate_terminal_id();
        let (view, dock_has_tabs) =
            self.active_session_mut()
                .terminal_dock
                .update(cx, |dock, cx| {
                    let view = dock.detach_active(session, cx);
                    (view, dock.has_tabs())
                });
        if !dock_has_tabs {
            self.chrome.show_bottom = false;
        }
        self.push_terminal_tab(view, session, window, cx);
    }

    /// Tab right-click "Move to Bottom Dock": return the terminal to a bottom-dock tab without
    /// stopping it, and open the bottom dock.
    pub(crate) fn move_terminal_tab_to_dock(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((_, session)) = self
            .active_session_mut()
            .editor_area
            .tabs
            .get(index)
            .and_then(EditorTab::terminal)
        else {
            return;
        };
        // Return it to the dock first (leaving `detached`) so closing the tab doesn't stop the
        // terminal.
        self.active_session_mut()
            .terminal_dock
            .update(cx, |dock, cx| dock.attach_session(session, window, cx));
        self.close_tab_now(index, window, cx);
        self.chrome.show_bottom = true;
        self.focus_active_terminal(window, cx);
        cx.notify();
    }

    /// Terminal tab label: user-given name → shell title (OSC 0 / 2) → "Terminal N"
    /// (N is the position among editor-area terminal tabs).
    pub(crate) fn terminal_tab_label(&self, index: usize, cx: &App) -> String {
        let Some((view, _)) = self
            .active_session()
            .editor_area
            .tabs
            .get(index)
            .and_then(EditorTab::terminal)
        else {
            return String::new();
        };
        if let Some(title) = view.read(cx).display_title() {
            return truncate_label(title, TAB_LABEL_MAX_CHARS);
        }
        let number = self.active_session().editor_area.tabs[..index]
            .iter()
            .filter(|tab| tab.is_terminal())
            .count()
            + 1;
        i18n::t!("terminal.tab_title", "n" => number)
    }

    /// Close tabs (⌘W, ×, tab menu). Tabs whose terminal has a foreground process are confirmed
    /// before closing (once, regardless of count, using the same OS dialog as the bottom dock);
    /// everything else closes immediately. Remember terminals to confirm by id rather than index,
    /// so reordering while waiting for an answer is safe.
    pub(crate) fn close_tabs_asking(
        &mut self,
        mut indices: Vec<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        indices.sort_unstable();
        indices.dedup();
        let mut busy: Vec<(u64, String)> = Vec::new();
        // Close from the back so indices of earlier tabs (and terminal numbers) stay stable.
        for index in indices.into_iter().rev() {
            let Some(tab) = self.active_session_mut().editor_area.tabs.get(index) else {
                continue;
            };
            match tab.terminal() {
                Some((view, session)) if view.read(cx).has_foreground_process() => {
                    busy.push((session, self.terminal_tab_label(index, cx)));
                }
                _ => self.close_tab_now(index, window, cx),
            }
        }
        if busy.is_empty() {
            return;
        }
        let message = match busy.as_slice() {
            [(_, name)] => i18n::t!("terminal.close_busy_named_title", "name" => name),
            _ => i18n::t!("terminal.close_busy_many_title", "n" => busy.len()),
        };
        let detail = i18n::t!("terminal.close_busy_detail");
        let answer = window.prompt(
            PromptLevel::Warning,
            &message,
            Some(&detail),
            &[
                PromptButton::ok(i18n::t!("terminal.close_busy_confirm")),
                PromptButton::cancel(i18n::t!("terminal.close_busy_cancel")),
            ],
            cx,
        );
        let sessions: Vec<u64> = busy.into_iter().map(|(session, _)| session).collect();
        cx.spawn_in(window, async move |workspace, cx| {
            if answer.await != Ok(0) {
                return;
            }
            let closed = workspace.update_in(cx, |workspace, window, cx| {
                workspace.close_terminal_tabs_now(&sessions, window, cx)
            });
            if let Err(error) = closed {
                eprintln!("could not close terminal tab (window already gone): {error:#}");
            }
        })
        .detach();
    }

    /// Close the tabs of the given terminal ids without asking (after confirmation).
    fn close_terminal_tabs_now(
        &mut self,
        sessions: &[u64],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        for index in (0..self.active_session_mut().editor_area.tabs.len()).rev() {
            if self.active_session_mut().editor_area.tabs[index]
                .terminal()
                .is_some_and(|(_, session)| sessions.contains(&session))
            {
                self.close_tab_now(index, window, cx);
            }
        }
    }

    /// ⌘\ (split) inside a terminal. Splitting is a bottom-dock feature, so explain how to move
    /// the terminal there.
    pub(crate) fn explain_terminal_tab_split(&mut self, cx: &mut Context<Self>) {
        let color = self.accent();
        self.push_toast(i18n::t!("terminal.tab_split_hint").into(), color, cx);
    }

    /// Preparation before opening a terminal tab. Chat has no project (so the terminal's working
    /// directory is undecided) and is refused. Settings, AI full-screen, and Fleet are collapsed
    /// and the editor area is brought to the front (same as for file opens).
    fn prepare_terminal_tab(&mut self, cx: &mut Context<Self>) -> bool {
        if self.chat_mode() {
            let color = self.accent();
            self.push_toast(i18n::t!("terminal.tab_needs_project").into(), color, cx);
            return false;
        }
        self.chrome.show_settings = false;
        self.exit_agent_full_screen(cx);
        self.chrome.fleet_mode = false;
        self.select_surface(SurfaceSelection::Editor);
        self.dismiss_buffer_search(cx);
        self.close_hover(cx);
        true
    }

    fn push_terminal_tab(
        &mut self,
        view: Entity<TerminalView>,
        session: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Only redraw the tab row when the title changes (don't redraw the whole window on every
        // output).
        let title = cx.subscribe(&view, |_, _, event: &TerminalEvent, cx| {
            if matches!(event, TerminalEvent::TitleChanged) {
                cx.notify();
            }
        });
        self.active_session_mut().editor_area.tabs.push(EditorTab {
            path: terminal_tab_key(session),
            content: TabContent::Terminal {
                view: view.clone(),
                session,
                _title: title,
            },
            transient: true,
            pinned: false,
            preview: false,
        });
        self.active_session_mut().editor_area.active_tab =
            self.active_session_mut().editor_area.tabs.len() - 1;
        self.select_surface(SurfaceSelection::Editor);
        let handle = view.read(cx).focus_handle();
        window.focus(&handle, cx);
        self.sync_active_slot();
        self.save_state(cx);
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// O24: open a terminal as an editor-area tab alongside file tabs. ⌘T / ⌘W / ⌘\ inside the
    /// terminal are handled by the main pane, and terminals move to and from the bottom dock
    /// without stopping. They survive reopening tabs (switching branches).
    /// O24: even when a terminal tab is in front, the selected file tab stays selected after a
    /// branch switch (file-tab reopen). Remember the position within the file order, without
    /// counting terminals twice.
    #[gpui::test]
    fn the_selected_file_is_kept_when_tabs_reopen_behind_terminals(cx: &mut gpui::TestAppContext) {
        let root =
            std::env::temp_dir().join(format!("mycoder_terminal_tab_order_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let a = root.join("a.txt");
        let b = root.join("b.txt");
        std::fs::write(&a, "a\n").unwrap();
        std::fs::write(&b, "b\n").unwrap();
        let settings_path = root.join("settings.json");
        std::fs::write(
            &settings_path,
            r#"{"onboarded":true,"agent_prewarm":false}"#,
        )
        .unwrap();
        cx.update(|cx| settings::init(Some(settings_path), None, cx));
        let (workspace, cx) = cx.add_window_view(|_window, cx| {
            Workspace::new(vec![root.clone()], Theme::dark(), None, cx)
        });
        workspace.update_in(cx, |workspace, window, cx| {
            for session in workspace.project_sessions.sessions_mut() {
                session._watch = None;
                session._watch_pump = None;
            }
            workspace
                .active_session_mut()
                .terminal_dock
                .update(cx, |dock, _cx| dock.use_test_terminals());
            workspace.open_file_sync(a.clone(), window, cx);
            workspace.open_file_sync(b.clone(), window, cx);
            for terminals in 1..=2 {
                workspace.new_terminal_tab(&NewTerminalTab, window, cx);
                // After reopening, terminal tabs come first and files follow ([terminals..., a, b]).
                workspace.open_slot_files(window, cx);
                assert_eq!(
                    workspace.active_session_mut().editor_area.tabs.len(),
                    terminals + 2
                );
                let position_of_a = workspace
                    .active_session_mut()
                    .editor_area
                    .tabs
                    .iter()
                    .position(|tab| tab.path == a)
                    .expect("a's tab");
                workspace.select_tab(position_of_a, window, cx);
                assert_eq!(
                    workspace.active_slot().map(|slot| slot.active_file),
                    Some(0),
                    "position within the file order"
                );
                workspace.open_slot_files(window, cx);
                let active_tab = workspace.active_session().editor_area.active_tab;
                assert_eq!(
                    workspace.active_session().editor_area.tabs[active_tab].path,
                    a,
                    "returns to a even with {terminals} terminals"
                );
                workspace.sync_active_slot();
                assert_eq!(
                    workspace.active_slot().map(|slot| slot.active_file),
                    Some(0)
                );
            }
        });
        let _ = std::fs::remove_dir_all(&root);
    }

    #[gpui::test]
    fn terminals_open_as_editor_tabs_and_move_to_and_from_the_dock(cx: &mut gpui::TestAppContext) {
        let root =
            std::env::temp_dir().join(format!("mycoder_terminal_tabs_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("notes.txt"), "hello\n").unwrap();
        let settings_path = root.join("settings.json");
        std::fs::write(
            &settings_path,
            r#"{"onboarded":true,"agent_prewarm":false}"#,
        )
        .unwrap();
        cx.update(|cx| settings::init(Some(settings_path), None, cx));
        let (workspace, cx) = cx.add_window_view(|_window, cx| {
            Workspace::new(vec![root.clone()], Theme::dark(), None, cx)
        });
        let notes = root.join("notes.txt");
        let (terminal, session) = workspace.update_in(cx, |workspace, window, cx| {
            for session in workspace.project_sessions.sessions_mut() {
                session._watch = None;
                session._watch_pump = None;
            }
            workspace
                .active_session_mut()
                .terminal_dock
                .update(cx, |dock, _cx| dock.use_test_terminals());
            workspace.open_file_sync(notes.clone(), window, cx);
            workspace.new_terminal_tab(&NewTerminalTab, window, cx);
            assert_eq!(
                workspace.active_session_mut().editor_area.tabs.len(),
                2,
                "sits alongside the file tab"
            );
            assert_eq!(workspace.active_session_mut().editor_area.active_tab, 1);
            let (terminal, session) = workspace.active_session_mut().editor_area.tabs[1]
                .terminal()
                .map(|(view, session)| (view.clone(), session))
                .expect("terminal tab");
            assert!(
                terminal.read(cx).focus_handle().is_focused(window),
                "keystrokes go to the opened terminal"
            );
            assert_eq!(
                workspace
                    .active_session_mut()
                    .terminal_dock
                    .read(cx)
                    .session(session)
                    .map(|view| view.entity_id()),
                Some(terminal.entity_id()),
                "the dock owns the PTY"
            );
            assert_eq!(
                workspace.terminal_tab_label(1, cx),
                i18n::t!("terminal.tab_title", "n" => 1)
            );
            workspace.select_tab(0, window, cx);
            workspace.select_tab(1, window, cx);
            let slot = workspace.active_slot().expect("project");
            assert!(
                !slot
                    .explorer
                    .recent_files()
                    .contains(&terminal_tab_key(session)),
                "don't show in ⌘P recent files"
            );
            assert_eq!(
                slot.open_files,
                vec![notes.clone()],
                "don't keep in the window session"
            );
            (terminal, session)
        });

        // ⌘T inside a terminal = another one in the editor area (none opens in the bottom dock).
        cx.update(|window, cx| window.draw(cx).clear(cx));
        cx.dispatch_action(terminal_view::actions::NewTab);
        let second = workspace.update_in(cx, |workspace, _window, cx| {
            assert_eq!(workspace.active_session_mut().editor_area.tabs.len(), 3);
            assert!(!workspace
                .active_session_mut()
                .terminal_dock
                .read(cx)
                .has_tabs());
            assert_eq!(
                workspace.terminal_tab_label(2, cx),
                i18n::t!("terminal.tab_title", "n" => 2)
            );
            workspace.active_session_mut().editor_area.tabs[2]
                .terminal()
                .map(|(_, id)| id)
                .expect("terminal")
        });
        // ⌘\ shows a hint instead of splitting. ⌘W closes the front terminal tab and ends the
        // terminal.
        cx.update(|window, cx| window.draw(cx).clear(cx));
        cx.dispatch_action(terminal_view::actions::Split);
        cx.dispatch_action(terminal_view::actions::CloseTab);
        cx.run_until_parked();
        workspace.update_in(cx, |workspace, window, cx| {
            assert_eq!(
                workspace.active_session_mut().editor_area.tabs.len(),
                2,
                "closes with ⌘W (no prompt if nothing is running)"
            );
            assert!(
                workspace
                    .active_session_mut()
                    .terminal_dock
                    .read(cx)
                    .session(second)
                    .is_none(),
                "the terminal also ends"
            );
            assert!(workspace
                .notifications
                .toasts
                .iter()
                .any(|toast| toast.text.as_ref() == i18n::t!("terminal.tab_split_hint")));

            // Move to the bottom dock = into a dock tab without stopping.
            workspace.move_terminal_tab_to_dock(1, window, cx);
            assert_eq!(workspace.active_session_mut().editor_area.tabs.len(), 1);
            assert!(workspace.chrome.show_bottom);
            let dock = workspace.active_session_mut().terminal_dock.read(cx);
            assert_eq!(
                dock.active_terminal().map(|view| view.entity_id()),
                Some(terminal.entity_id()),
                "the same terminal moves to the dock"
            );
            assert!(dock.session(session).is_none());

            // Move the front terminal from the dock into the editor area. Collapse the dock if it
            // was the last one.
            workspace.move_terminal_to_editor(&MoveTerminalToEditor, window, cx);
            assert_eq!(workspace.active_session_mut().editor_area.tabs.len(), 2);
            assert_eq!(
                workspace.active_session_mut().editor_area.tabs[1]
                    .terminal()
                    .map(|(view, _)| view.entity_id()),
                Some(terminal.entity_id()),
                "the same terminal comes back"
            );
            assert!(!workspace
                .active_session_mut()
                .terminal_dock
                .read(cx)
                .has_tabs());
            assert!(!workspace.chrome.show_bottom);

            // Terminal tabs survive reopening file tabs (switching branches).
            workspace.open_slot_files(window, cx);
            assert_eq!(workspace.active_session_mut().editor_area.tabs.len(), 2);
            assert!(workspace
                .active_session_mut()
                .editor_area
                .tabs
                .iter()
                .any(|tab| {
                    tab.terminal()
                        .is_some_and(|(view, _)| view.entity_id() == terminal.entity_id())
                }));
            assert!(workspace
                .active_session_mut()
                .editor_area
                .tabs
                .iter()
                .any(|tab| tab.path == notes));
        });
        let _ = std::fs::remove_dir_all(&root);
    }
}
