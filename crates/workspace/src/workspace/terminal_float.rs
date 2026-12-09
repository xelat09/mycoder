//! A terminal available from anywhere (O24, C13). A terminal not tied to a project floats above any
//! screen — Editor, Fleet or Chat (palette "Terminal: From Anywhere (Float)" / ⌃`).
//!
//! - Holds one `TerminalDock` per window, the same as the bottom dock (tabs, horizontal splits,
//!   ⌘T / ⌘W, quick commands), opened in the home folder (outside any project). No shell starts until first invoked.
//! - Hiding does not stop it (invoking again returns to the same shell). Closing the last terminal hides it; next time a new shell starts.
//! - ⌃` shows and focuses it when hidden, moves focus inside when visible but unfocused, and hides it and restores focus when already inside.
//! - Close/quit confirmation (O4) counts it like other terminals. Its theme changes with the window.

use crate::workspace::*;

/// One floating terminal per window.
pub(crate) struct FloatingTerminal {
    pub(crate) dock: Entity<TerminalDock>,
    pub(crate) visible: bool,
    /// What had focus before showing it (restored when hidden).
    previous_focus: Option<FocusHandle>,
    _events: Subscription,
}

impl Workspace {
    /// ⌃` / palette "Terminal: From Anywhere (Float)".
    pub(crate) fn toggle_floating_terminal(
        &mut self,
        _: &ToggleFloatingTerminal,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let focused_inside = self
            .chrome
            .floating_terminal
            .as_ref()
            .is_some_and(|floating| {
                floating.visible && floating.dock.read(cx).contains_focus(window, cx)
            });
        if focused_inside {
            self.hide_floating_terminal(window, cx);
        } else {
            self.show_floating_terminal(window, cx);
        }
    }

    /// The floating terminal's `TerminalDock` (create if absent; no shell started yet).
    pub(crate) fn floating_terminal_dock(
        &mut self,
        cx: &mut Context<Self>,
    ) -> Entity<TerminalDock> {
        if let Some(floating) = &self.chrome.floating_terminal {
            return floating.dock.clone();
        }
        // Open in the home folder. The default shell on Windows (prefer pwsh, §W4) is decided the same way as for a local project terminal.
        let home = paths::home_dir();
        let shell = home
            .as_deref()
            .and_then(|home| {
                host::LocalHost::shared()
                    .terminal_launch(home)
                    .ok()
                    .flatten()
            })
            .map(|launch| match launch {
                host::TerminalLaunch::Program(launch) => (launch.program, launch.args),
            });
        let launch = TerminalLaunch { cwd: home, shell };
        let theme = self.theme.clone();
        let accent = self.theme.fg2;
        let key = Self::shortcut_label_for("workspace::ToggleFloatingTerminal").unwrap_or_default();
        let tip = i18n::t!("terminal.float_hide_tip", "key" => key);
        let dock = cx.new(|_| {
            TerminalDock::new(launch, theme)
                .with_accent(accent)
                .with_close_tip(tip)
        });
        let events = cx.subscribe(&dock, Self::on_floating_terminal_event);
        self.chrome.floating_terminal = Some(FloatingTerminal {
            dock: dock.clone(),
            visible: false,
            previous_focus: None,
            _events: events,
        });
        dock
    }

    /// Show it and focus inside (starts the shell here for the first time if there is no terminal).
    pub(crate) fn show_floating_terminal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let dock = self.floating_terminal_dock(cx);
        let previous = window.focused(cx);
        if let Some(floating) = self.chrome.floating_terminal.as_mut() {
            floating.visible = true;
            floating.previous_focus = previous;
        }
        dock.update(cx, |dock, cx| dock.focus_active(window, cx));
        cx.notify();
    }

    /// Hide it (do not stop it). Return focus to where it was before showing (or to the window; do not leave keystrokes in a hidden terminal).
    pub(crate) fn hide_floating_terminal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let fallback = self.focus_handle.clone();
        let Some(floating) = self.chrome.floating_terminal.as_mut() else {
            return;
        };
        floating.visible = false;
        let previous = floating.previous_focus.take().unwrap_or(fallback);
        window.focus(&previous, cx);
        cx.notify();
    }

    /// Notifications from the floating terminal. Open paths relative to home and URLs as local ones. Hide when the last terminal closes.
    fn on_floating_terminal_event(
        &mut self,
        dock: Entity<TerminalDock>,
        event: &TerminalDockEvent,
        cx: &mut Context<Self>,
    ) {
        match event {
            // The "▾" on the floating terminal also opens the chosen shell in that floating terminal.
            TerminalDockEvent::ChooseShell => {
                self.chrome.pending_terminal_shell_menu = Some(dock.clone());
            }
            TerminalDockEvent::OpenPath { path, line } => {
                let resolved = if Path::new(path).is_absolute() {
                    PathBuf::from(path)
                } else {
                    let Some(home) = paths::home_dir() else {
                        return;
                    };
                    home.join(path.strip_prefix("~/").unwrap_or(path))
                };
                self.pending_navigation = Some((resolved, line.saturating_sub(1) as usize, 0));
            }
            TerminalDockEvent::OpenUrl(url) => self.open_url(url, cx),
            TerminalDockEvent::Dismissed => {
                // This is an event with no window, so restore focus on the next frame.
                let fallback = self.focus_handle.clone();
                if let Some(floating) = self.chrome.floating_terminal.as_mut() {
                    floating.visible = false;
                    self.chrome.focus_next_frame =
                        Some(floating.previous_focus.take().unwrap_or(fallback));
                }
            }
            TerminalDockEvent::RenameRequested(terminal) => {
                self.start_terminal_rename(terminal.clone(), cx)
            }
        }
        cx.notify();
    }

    /// The floating terminal (lower center of the screen, 76% wide, 48% high). Palettes and dialogs appear above it.
    /// Clicks do not pass through to the screen behind it (`occlude`), but clicking outside does not hide it (hide with ⌃` or ×).
    pub(crate) fn render_floating_terminal(
        &self,
        _cx: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
        let floating = self
            .chrome
            .floating_terminal
            .as_ref()
            .filter(|floating| floating.visible)?;
        let theme = &self.theme;
        Some(
            div()
                .id("floating-terminal")
                .absolute()
                .left(gpui::relative(0.12))
                .w(gpui::relative(0.76))
                .bottom(px(40.))
                .h(gpui::relative(0.48))
                .flex()
                .flex_col()
                .rounded(px(10.))
                .overflow_hidden()
                .border_1()
                .border_color(theme.border)
                .bg(theme.bg1)
                .shadow(vec![gpui::BoxShadow::new(
                    px(0.),
                    px(10.),
                    gpui::hsla(0., 0., 0., 0.45),
                )
                .blur_radius(px(28.))])
                .occlude()
                .child(floating.dock.clone())
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// O24, C13: ⌃` shows and focuses, pressing again hides and restores, showing again returns to the same shell. Closing the last terminal
    /// hides it. No PTY is started (terminal for tests).
    #[gpui::test]
    fn a_floating_terminal_comes_up_anywhere_and_keeps_its_shell(cx: &mut gpui::TestAppContext) {
        let root =
            std::env::temp_dir().join(format!("mycoder_floating_terminal_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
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
        let first = workspace.update_in(cx, |workspace, window, cx| {
            for session in &mut workspace.project_sessions.sessions {
                session._watch = None;
                session._watch_pump = None;
            }
            let dock = workspace.floating_terminal_dock(cx);
            dock.update(cx, |dock, _cx| dock.use_test_terminals());
            workspace.toggle_floating_terminal(&ToggleFloatingTerminal, window, cx);
            let floating = workspace
                .chrome
                .floating_terminal
                .as_ref()
                .expect("created");
            assert!(floating.visible);
            assert!(
                dock.read(cx).contains_focus(window, cx),
                "focus moves inside when shown"
            );
            let first = dock
                .read(cx)
                .active_terminal()
                .expect("terminal")
                .entity_id();

            workspace.toggle_floating_terminal(&ToggleFloatingTerminal, window, cx);
            assert!(!workspace.chrome.floating_terminal.as_ref().unwrap().visible);
            assert!(
                !dock.read(cx).contains_focus(window, cx),
                "focus returns outside when hidden"
            );

            // Also shows in Fleet (the same one on every screen). It was not stopped, so it is the same shell.
            workspace.chrome.fleet_mode = true;
            workspace.toggle_floating_terminal(&ToggleFloatingTerminal, window, cx);
            assert_eq!(
                dock.read(cx)
                    .active_terminal()
                    .map(|terminal| terminal.entity_id()),
                Some(first)
            );
            assert_eq!(
                workspace.running_work(cx).terminals,
                0,
                "do not count when not running"
            );
            first
        });
        // It can be painted. ⌘W inside closes the last terminal and hides it.
        cx.update(|window, cx| window.draw(cx).clear(cx));
        cx.dispatch_action(terminal_view::actions::CloseTab);
        cx.run_until_parked();
        workspace.update_in(cx, |workspace, window, cx| {
            let floating = workspace
                .chrome
                .floating_terminal
                .as_ref()
                .expect("remains");
            assert!(!floating.visible, "hides when the last terminal closes");
            assert!(floating.dock.read(cx).active_terminal().is_none());
            // Showing it next time starts a new shell.
            workspace.show_floating_terminal(window, cx);
            let dock = workspace
                .chrome
                .floating_terminal
                .as_ref()
                .unwrap()
                .dock
                .clone();
            assert_ne!(
                dock.read(cx)
                    .active_terminal()
                    .map(|terminal| terminal.entity_id()),
                Some(first)
            );
        });
        let _ = std::fs::remove_dir_all(&root);
    }
}
