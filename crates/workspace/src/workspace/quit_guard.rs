//! Quit confirmation (O4 — don't kill running agents with ⌘Q or window close).
//!
//! Both agents (ACP child processes) and terminals (PTYs) are children of the app, so ⌘Q or closing the last window
//! stops them too. A full daemon is a separate task; this is the cheap effective approach: **only when something is running**
//! ask "Hide & keep running / Quit / Cancel". If nothing is running, quit immediately as before.
//!
//! What we count (all windows, all projects, including Chat): Working threads and Blocked threads (awaiting approval or a
//! question), and terminals with a foreground process other than a shell (`TerminalView::has_foreground_process`).
//!
//! Three entry points: [`request_quit`] (⌘Q, the Quit menu item, and macOS Dock / AppleScript Quit are
//! routed here by a hook in main), OS-driven window close (`install_window_close_hook`), and our custom titlebar's ×.

use crate::persistence::{is_quitting, mark_quitting};
use crate::workspace::*;
use gpui::WindowHandle;
use settings_core::QuitConfirmation;

/// DB shared by the whole app (set by main at startup). Two places need it without going through a window —
/// ⌘Q when no windows exist (window session cleanup) and reopening from the Dock.
pub struct AppStorage(pub Option<storage::Storage>);

impl gpui::Global for AppStorage {}

/// What's running now (used for the confirmation dialog's text and to decide whether to ask).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct RunningWork {
    /// Working threads.
    pub(crate) working: usize,
    /// Blocked threads (awaiting approval or a question).
    pub(crate) waiting: usize,
    /// Terminals with a foreground process.
    pub(crate) terminals: usize,
}

impl RunningWork {
    pub(crate) fn is_idle(&self) -> bool {
        self.working == 0 && self.waiting == 0 && self.terminals == 0
    }

    fn add(&mut self, other: RunningWork) {
        self.working += other.working;
        self.waiting += other.waiting;
        self.terminals += other.terminals;
    }
}

/// Whether confirmation is needed. Don't ask if disabled in settings or if nothing is running (quit immediately as before).
pub(crate) fn quit_needs_confirmation(confirmation: QuitConfirmation, work: RunningWork) -> bool {
    confirmation == QuitConfirmation::WhenRunning && !work.is_idle()
}

/// What the user was trying to do when stopped (changes the wording and behavior of the "Stop" button).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum QuitReason {
    /// ⌘Q (quit the app).
    Quit,
    /// Closing the last window (closing it stops its agents and terminals).
    CloseLastWindow,
    /// Closing a window with running work while other windows remain (R04). Only this window's work stops,
    /// and "Keep running" minimizes just this window instead of hiding the whole app.
    CloseWindow,
}

/// Confirmation dialog state (`Some` only while open). `focus` receives ⏎ / Esc.
pub(crate) struct QuitConfirmState {
    reason: QuitReason,
    work: RunningWork,
    focus: FocusHandle,
}

#[derive(Clone, Copy)]
enum QuitChoice {
    /// Default (⏎). Hide the app on macOS, minimize windows elsewhere. Neither stops processes.
    KeepRunning,
    /// Quit on ⌘Q, close the window on window-close (running work stops).
    Stop,
    Cancel,
}

/// Quit entry point (⌘Q, menu, Dock "Quit"). If something is running and confirmation is enabled,
/// show the confirmation dialog on the front window. Otherwise, quit immediately.
pub fn request_quit(cx: &mut App) {
    // If already confirming, just bring that window forward (repeated ⌘Q doesn't open a second dialog).
    for handle in workspace_windows(cx) {
        let confirming = handle
            .read(cx)
            .is_ok_and(|workspace| workspace.overlays.quit_confirm.is_some());
        if confirming {
            cx.activate(true);
            if let Err(error) = handle.update(cx, |_, window, _| window.activate_window()) {
                eprintln!("Could not bring the quit confirmation forward: {error:#}");
            }
            return;
        }
    }
    let work = running_work_in_all_windows(cx);
    if !quit_needs_confirmation(settings::get(cx).quit_confirmation(), work) {
        quit_now(cx);
        return;
    }
    let target = cx
        .active_window()
        .and_then(|window| window.downcast::<Workspace>())
        .or_else(|| workspace_windows(cx).into_iter().last());
    let Some(target) = target else {
        quit_now(cx);
        return;
    };
    // When hidden (Dock "Quit" after "Hide & keep running"), bring it forward so the confirmation is visible.
    cx.activate(true);
    let opened = target.update(cx, |workspace, window, cx| {
        workspace.open_quit_confirm(QuitReason::Quit, work, window, cx);
        window.activate_window();
    });
    if let Err(error) = opened {
        // If we can't show the dialog but also block quitting, ⌘Q becomes useless. Quit as requested.
        eprintln!("Could not show the quit confirmation (quitting anyway): {error:#}");
        quit_now(cx);
    }
}

/// Actually quit (confirmed or no confirmation needed). Clean up hot exit, mark the currently open windows in the window session as
/// "alive", treat other alive rows (old windows left from a command-line launch) as closed, then
/// ask the OS to quit = the next restore uses "the set of windows at the last quit".
pub fn quit_now(cx: &mut App) {
    // Quitting flushes the window session and discards hot exit: blocking writes are the point,
    // so allow them on the UI thread for this scope (§9 exception).
    let _blocking = storage::AllowBlockingStorage::new();
    mark_quitting();
    let mut live_ids = Vec::new();
    for handle in workspace_windows(cx) {
        match handle.update(cx, |workspace, _window, _cx| {
            workspace.prepare_quit();
            workspace.window_session_id()
        }) {
            Ok(window_id) => live_ids.extend(window_id),
            Err(error) => eprintln!("A window couldn't be cleaned up before quitting: {error:#}"),
        }
    }
    let storage = cx
        .try_global::<AppStorage>()
        .and_then(|global| global.0.clone());
    if let Some(storage) = storage {
        if let Err(error) = storage.retain_window_sessions(&live_ids) {
            eprintln!("Failed to clean up window sessions: {error:#}");
        }
    }
    cx.quit();
}

/// Checkpoint for OS-driven window close (red button, Windows ×, etc.). If something is running **in this window**,
/// show the confirmation instead of closing and return `true` (= blocked the close). Whether other windows are open only
/// changes the wording, not whether we ask (R04: passing through just because another window exists would let
/// a running window be closed without confirmation).
///
/// Call from within `on_window_should_close` (this window is being updated; Workspace itself isn't borrowed).
pub(crate) fn intercept_window_close(window: &mut Window, cx: &mut App) -> bool {
    let Some(Some(workspace)) = window.root::<Workspace>() else {
        return false;
    };
    workspace.update(cx, |workspace, cx| workspace.guard_window_close(window, cx))
}

fn workspace_windows(cx: &App) -> Vec<WindowHandle<Workspace>> {
    cx.windows()
        .into_iter()
        .filter_map(|window| window.downcast::<Workspace>())
        .collect()
}

fn running_work_in_all_windows(cx: &App) -> RunningWork {
    let mut total = RunningWork::default();
    for handle in workspace_windows(cx) {
        if let Ok(workspace) = handle.read(cx) {
            total.add(workspace.running_work(cx));
        }
    }
    total
}

/// The "Keep running" action. Minimize all windows (restore from the taskbar). Doesn't stop processes.
fn keep_running_out_of_sight(cx: &mut App) {
    for handle in workspace_windows(cx) {
        if let Err(error) = handle.update(cx, |_, window, _| window.minimize_window()) {
            eprintln!("Could not minimize windows: {error:#}");
        }
    }
}

impl Workspace {
    /// What's running in this window (all projects + Chat, including agents and terminals added by Fleet).
    pub(crate) fn running_work(&self, cx: &App) -> RunningWork {
        let mut work = RunningWork::default();
        let sessions = self
            .project_sessions
            .sessions()
            .chain(self.project_sessions.chat.as_ref());
        for session in sessions {
            for panel in &session.fleet_agents {
                for (_, _, activity) in panel.read(cx).beacons() {
                    match activity {
                        agent_panel::ThreadActivity::Working => work.working += 1,
                        agent_panel::ThreadActivity::Blocked => work.waiting += 1,
                        _ => {}
                    }
                }
            }
            for dock in [&session.terminal_dock, &session.tests_dock] {
                work.terminals += dock.read(cx).busy_terminal_count(cx);
            }
        }
        // Terminals reachable from anywhere (O24, C13 — they keep running even when hidden).
        if let Some(floating) = &self.chrome.floating_terminal {
            work.terminals += floating.dock.read(cx).busy_terminal_count(cx);
        }
        work
    }

    /// Checkpoint before closing a window (shared by OS close and our titlebar ×). If something is running **in this window**,
    /// show the confirmation and return `true` (the caller doesn't close). We count only this window, so
    /// a window with nothing running closes without confirmation, no matter what other windows are doing.
    pub(crate) fn guard_window_close(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if is_quitting() {
            return false;
        }
        let work = self.running_work(cx);
        if !quit_needs_confirmation(settings::get(cx).quit_confirmation(), work) {
            return false;
        }
        let this_window = window.window_handle();
        let other_windows = cx
            .windows()
            .into_iter()
            .any(|other| other != this_window && other.downcast::<Workspace>().is_some());
        let reason = if other_windows {
            QuitReason::CloseWindow
        } else {
            QuitReason::CloseLastWindow
        };
        self.open_quit_confirm(reason, work, window, cx);
        true
    }

    pub(crate) fn open_quit_confirm(
        &mut self,
        reason: QuitReason,
        work: RunningWork,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let focus = cx.focus_handle();
        focus.focus(window, cx);
        self.overlays.quit_confirm = Some(QuitConfirmState {
            reason,
            work,
            focus,
        });
        cx.notify();
    }

    fn choose_quit(&mut self, choice: QuitChoice, window: &mut Window, cx: &mut Context<Self>) {
        let Some(state) = self.overlays.quit_confirm.take() else {
            return;
        };
        cx.notify();
        match (choice, state.reason) {
            (QuitChoice::Cancel, _) => {}
            // Other windows stay visible, so minimize only this window instead of hiding the whole app.
            (QuitChoice::KeepRunning, QuitReason::CloseWindow) => window.minimize_window(),
            // It touches all windows, so do it after leaving this window's update.
            (QuitChoice::KeepRunning, _) => cx.defer(keep_running_out_of_sight),
            (QuitChoice::Stop, QuitReason::Quit) => cx.defer(quit_now),
            (QuitChoice::Stop, QuitReason::CloseLastWindow | QuitReason::CloseWindow) => {
                self.mark_window_closed();
                window.remove_window();
            }
        }
    }

    fn on_quit_confirm_key_down(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event.keystroke.key.as_str() {
            "enter" => self.choose_quit(QuitChoice::KeepRunning, window, cx),
            "escape" => self.choose_quit(QuitChoice::Cancel, window, cx),
            _ => return,
        }
        cx.stop_propagation();
    }

    /// Center modal. Its main job is to **show counts of what will stop** (same container as the worktree-delete confirmation).
    /// Default (⏎) is "Keep running" — the side that loses nothing on an accidental ⌘Q.
    pub(crate) fn render_quit_confirm(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let state = self.overlays.quit_confirm.as_ref()?;
        let theme = self.theme.clone();

        let mut rows = div().flex().flex_col().gap(px(4.));
        for (count, key) in [
            (state.work.working, "quit_confirm.working"),
            (state.work.waiting, "quit_confirm.waiting"),
            (state.work.terminals, "quit_confirm.terminals"),
        ] {
            if count == 0 {
                continue;
            }
            rows = rows.child(
                div()
                    .flex()
                    .items_start()
                    .gap(px(7.))
                    .text_size(px(11.5))
                    .text_color(theme.fg1)
                    .child(div().flex_none().w(px(12.)).child("●"))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(SharedString::from(i18n::t!(key, "n" => count))),
                    ),
            );
        }
        let detail = match state.reason {
            QuitReason::Quit => i18n::t!("quit_confirm.detail_quit_minimize"),
            QuitReason::CloseLastWindow => i18n::t!("quit_confirm.detail_close_minimize"),
            QuitReason::CloseWindow => i18n::t!("quit_confirm.detail_close_window"),
        };
        // When closing just this window, the button says "Minimize this window" (don't hide the app).
        let keep_label = i18n::t!("quit_confirm.keep_running_minimize");
        let stop_label = match state.reason {
            QuitReason::Quit => i18n::t!("quit_confirm.quit"),
            QuitReason::CloseLastWindow | QuitReason::CloseWindow => i18n::t!("quit_confirm.close"),
        };

        // Only the default button gets a surface (no hue — §1.3). The stopping side uses the same err color as worktree deletion.
        let button = |id: &'static str, label: String, kind: QuitChoice, theme: &Theme| {
            let (border, text, fill) = match kind {
                QuitChoice::KeepRunning => (theme.fg2, theme.fg0, Some(theme.bg3)),
                QuitChoice::Stop => (theme.err.alpha(0.7), theme.err, None),
                QuitChoice::Cancel => (theme.border, theme.fg1, None),
            };
            let hover = theme.bg3;
            div()
                .id(id)
                .px(px(14.))
                .py(px(5.))
                .rounded(px(6.))
                .border_1()
                .border_color(border)
                .when_some(fill, |element, fill| element.bg(fill))
                .text_size(px(12.))
                .text_color(text)
                .cursor_pointer()
                .hover(move |style| style.bg(hover))
                .child(SharedString::from(label))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, window, cx| {
                        cx.stop_propagation();
                        this.choose_quit(kind, window, cx);
                    }),
                )
        };

        let card = div()
            .w(px(440.))
            .flex()
            .flex_col()
            .gap(px(12.))
            .p(px(16.))
            .rounded(px(10.))
            .bg(theme.bg2)
            .border_1()
            .border_color(theme.border)
            .shadow(vec![gpui::BoxShadow::new(
                px(0.),
                px(12.),
                gpui::hsla(0., 0., 0., 0.5),
            )
            .blur_radius(px(28.))])
            .track_focus(&state.focus)
            .on_key_down(cx.listener(Self::on_quit_confirm_key_down))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .text_size(px(13.5))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.fg0)
                    .child(SharedString::from(i18n::t!("quit_confirm.title"))),
            )
            .child(rows)
            .child(
                div()
                    .text_size(px(11.))
                    .text_color(theme.fg2)
                    .child(SharedString::from(detail)),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_end()
                    .gap(px(8.))
                    .child(button(
                        "quit-confirm-cancel",
                        i18n::t!("quit_confirm.cancel"),
                        QuitChoice::Cancel,
                        &theme,
                    ))
                    .child(button(
                        "quit-confirm-stop",
                        stop_label,
                        QuitChoice::Stop,
                        &theme,
                    ))
                    .child(button(
                        "quit-confirm-keep",
                        format!("{keep_label}  ⏎"),
                        QuitChoice::KeepRunning,
                        &theme,
                    )),
            )
            .child(
                div()
                    .text_size(px(10.))
                    .text_color(theme.fg2)
                    .child(SharedString::from(i18n::t!("quit_confirm.setting_hint"))),
            );

        Some(
            div()
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .bg(gpui::hsla(0., 0., 0., 0.45))
                // A background click cancels (don't execute the destructive action by clicking outside and then pressing).
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, window, cx| {
                        this.choose_quit(QuitChoice::Cancel, window, cx)
                    }),
                )
                .child(card)
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn work(working: usize, waiting: usize, terminals: usize) -> RunningWork {
        RunningWork {
            working,
            waiting,
            terminals,
        }
    }

    #[test]
    fn nothing_running_quits_without_asking() {
        assert!(!quit_needs_confirmation(
            QuitConfirmation::WhenRunning,
            RunningWork::default()
        ));
    }

    #[test]
    fn any_running_agent_or_terminal_asks_first() {
        for running in [work(1, 0, 0), work(0, 1, 0), work(0, 0, 1), work(2, 1, 3)] {
            assert!(
                quit_needs_confirmation(QuitConfirmation::WhenRunning, running),
                "{running:?} should ask"
            );
        }
    }

    #[test]
    fn turning_the_setting_off_never_asks() {
        assert!(!quit_needs_confirmation(
            QuitConfirmation::Never,
            work(3, 2, 1)
        ));
    }

    #[test]
    fn running_work_adds_up_across_windows() {
        let mut total = work(1, 0, 2);
        total.add(work(0, 1, 1));
        assert_eq!(total, work(1, 1, 3));
        assert!(!total.is_idle());
    }

    /// One window plus settings (add `extra` to settings.json). No pre-started agents (no real processes).
    fn workspace_window<'a>(
        name: &str,
        extra: &str,
        cx: &'a mut gpui::TestAppContext,
    ) -> (Entity<Workspace>, &'a mut gpui::VisualTestContext, PathBuf) {
        let root =
            std::env::temp_dir().join(format!("mycoder_quit_guard_{name}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let project = root.join("project");
        std::fs::create_dir_all(&project).unwrap();
        let settings_path = root.join("settings.json");
        std::fs::write(
            &settings_path,
            format!(r#"{{"agent_prewarm":false{extra}}}"#),
        )
        .unwrap();
        cx.update(|cx| settings::init(Some(settings_path), None, cx));
        let (workspace, cx) = cx.add_window_view(|_window, cx| {
            Workspace::new(vec![project.clone()], Theme::dark(), None, cx)
        });
        cx.run_until_parked();
        (workspace, cx, root)
    }

    fn start_an_agent(workspace: &Entity<Workspace>, cx: &mut gpui::VisualTestContext) {
        workspace.update_in(cx, |workspace, _window, cx| {
            let panel = workspace.project_sessions.projects[0]
                .session
                .agent_panel
                .clone();
            // Make the first thread Working.
            panel.update(cx, |panel, cx| panel.debug_set_activities(cx));
        });
    }

    /// ⌘Q in a window with a running thread → don't quit; open the confirmation with counts. Cancel closes it.
    #[gpui::test]
    fn quitting_with_a_running_agent_opens_the_confirm(cx: &mut gpui::TestAppContext) {
        let (workspace, cx, root) = workspace_window("running", "", cx);
        start_an_agent(&workspace, cx);

        cx.cx.update(request_quit);
        let opened = workspace.read_with(cx, |workspace, _| {
            workspace
                .overlays
                .quit_confirm
                .as_ref()
                .map(|state| (state.reason, state.work))
        });
        let (reason, running) = opened.expect("confirmation opens because a thread is running");
        assert_eq!(reason, QuitReason::Quit);
        assert_eq!(running.working, 1, "{running:?}");
        assert!(!is_quitting(), "not quitting while confirming");

        // Another ⌘Q doesn't open a second dialog (state stays the same).
        cx.cx.update(request_quit);
        assert!(workspace.read_with(cx, |workspace, _| workspace.overlays.quit_confirm.is_some()));

        workspace.update_in(cx, |workspace, window, cx| {
            workspace.choose_quit(QuitChoice::Cancel, window, cx)
        });
        assert!(workspace.read_with(cx, |workspace, _| workspace.overlays.quit_confirm.is_none()));
        assert!(!is_quitting());
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Closing the last window uses the same checkpoint. If something is running, don't close; confirm (reason: "Close Window"),
    /// otherwise pass through (close as before).
    #[gpui::test]
    fn closing_the_last_window_is_guarded_only_while_something_runs(cx: &mut gpui::TestAppContext) {
        let (workspace, cx, root) = workspace_window("close", "", cx);
        let blocked = workspace.update_in(cx, |workspace, window, cx| {
            workspace.guard_window_close(window, cx)
        });
        assert!(
            !blocked,
            "a window with nothing running closes without confirmation"
        );

        start_an_agent(&workspace, cx);
        let blocked = workspace.update_in(cx, |workspace, window, cx| {
            workspace.guard_window_close(window, cx)
        });
        assert!(
            blocked,
            "a running window shows confirmation instead of closing"
        );
        assert_eq!(
            workspace.read_with(cx, |workspace, _| workspace
                .overlays
                .quit_confirm
                .as_ref()
                .map(|state| state.reason)),
            Some(QuitReason::CloseLastWindow)
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    /// R04: even with other windows open, closing a running window asks for confirmation (wording refers to "this window").
    /// a window with nothing running closes without confirmation, no matter what other windows are doing.
    #[gpui::test]
    fn closing_a_running_window_is_guarded_even_with_other_windows_open(
        cx: &mut gpui::TestAppContext,
    ) {
        let root =
            std::env::temp_dir().join(format!("mycoder_quit_guard_multi_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let projects = [root.join("a"), root.join("b")];
        for project in &projects {
            std::fs::create_dir_all(project).unwrap();
        }
        let settings_path = root.join("settings.json");
        std::fs::write(&settings_path, r#"{"agent_prewarm":false}"#).unwrap();
        cx.update(|cx| settings::init(Some(settings_path), None, cx));
        let running = cx.add_window(|_window, cx| {
            Workspace::new(vec![projects[0].clone()], Theme::dark(), None, cx)
        });
        let idle = cx.add_window(|_window, cx| {
            Workspace::new(vec![projects[1].clone()], Theme::dark(), None, cx)
        });
        cx.run_until_parked();
        running
            .update(cx, |workspace, _window, cx| {
                let panel = workspace.project_sessions.projects[0]
                    .session
                    .agent_panel
                    .clone();
                panel.update(cx, |panel, cx| panel.debug_set_activities(cx));
            })
            .unwrap();

        let blocked = idle
            .update(cx, |workspace, window, cx| {
                workspace.guard_window_close(window, cx)
            })
            .unwrap();
        assert!(
            !blocked,
            "a window with nothing running closes without confirmation even if other windows are running"
        );

        let blocked = running
            .update(cx, |workspace, window, cx| {
                workspace.guard_window_close(window, cx)
            })
            .unwrap();
        assert!(
            blocked,
            "even with other windows open, a running window shows confirmation instead of closing"
        );
        let reason = running
            .update(cx, |workspace, _window, _cx| {
                workspace
                    .overlays
                    .quit_confirm
                    .as_ref()
                    .map(|state| state.reason)
            })
            .unwrap();
        assert_eq!(
            reason,
            Some(QuitReason::CloseWindow),
            "only this window's work stops"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    /// If disabled in settings, don't ask even when something is running (window-close checkpoint passes through too).
    #[gpui::test]
    fn the_setting_turns_the_guard_off(cx: &mut gpui::TestAppContext) {
        let (workspace, cx, root) = workspace_window("never", r#","confirm_quit":"never""#, cx);
        start_an_agent(&workspace, cx);
        let blocked = workspace.update_in(cx, |workspace, window, cx| {
            workspace.guard_window_close(window, cx)
        });
        assert!(!blocked);
        assert!(workspace.read_with(cx, |workspace, _| workspace.overlays.quit_confirm.is_none()));
        let _ = std::fs::remove_dir_all(&root);
    }
}
