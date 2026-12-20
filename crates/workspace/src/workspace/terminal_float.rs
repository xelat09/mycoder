//! A terminal available from anywhere (O24, C13). A terminal not tied to a project floats above any
//! screen — Editor, Fleet or Chat (palette "Terminal: From Anywhere (Float)" / ⌃`).
//!
//! - Holds one `TerminalDock` per window, the same as the bottom dock (tabs, splits in both
//!   directions, ⌘T / ⌘W, quick commands). No shell starts until first invoked. New tabs open in
//!   the frontmost file's folder, else the active project, else home (the dock default is
//!   refreshed on every show, feature "open in the right directory").
//! - Hiding does not stop it (invoking again returns to the same shell). Closing the last terminal hides it; next time a new shell starts.
//! - ⌃` shows and focuses it when hidden, moves focus inside when visible but unfocused, and hides it and restores focus when already inside.
//! - **Movable and resizable** (O24): drag the header grip to move, drag an edge or corner to
//!   resize, double-click the grip (or the ⤢ button) to toggle maximize (full window). The
//!   geometry is remembered in settings (`terminal_float_geometry`) and restored next start,
//!   clamped to the window (a saved size from a bigger screen never opens a panel sticking out).
//! - **Auto-hide** (opt-in, `terminal_float_auto_hide`): when focus leaves the panel it hides
//!   itself and lets the other surface keep focus (⌃` brings it back).
//! - Close/quit confirmation (O4) counts it like other terminals. Its theme changes with the window.

use crate::workspace::*;
use gpui::{px, Context, Window};

/// Where the panel may sit / how small it may get. Keeps a sliver of the title area visible so the
/// panel can always be grabbed again.
const MIN_FLOAT_W: f32 = 320.0;
const MIN_FLOAT_H: f32 = 200.0;
const MIN_FLOAT_X: f32 = 0.0;
const MIN_FLOAT_Y: f32 = 0.0;

/// Resize grip thickness (px; corners are square hits of the same size).
const RESIZE_GRIP: f32 = 7.0;

/// Edge flags of a resize grip (`N | E` = the top-right corner, and so on).
pub(crate) const EDGE_N: u8 = 1;
pub(crate) const EDGE_E: u8 = 2;
pub(crate) const EDGE_S: u8 = 4;
pub(crate) const EDGE_W: u8 = 8;

/// Drag payload of a resize grip. The ghost renders nothing — the panel itself is the preview.
#[derive(Clone, Copy)]
pub(crate) struct FloatResizeDrag {
    pub(crate) edge: u8,
}

impl Render for FloatResizeDrag {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
    }
}

/// Panel placement in window pixels (top-left based; the old bottom-center default is computed
/// from the window on first show).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct FloatGeometry {
    x: f32,
    y: f32,
    w: f32,
    h: f32,
}

impl FloatGeometry {
    /// The old default placement: lower center (left 12%, 76% wide, 48% high, 40px off the bottom).
    fn default_for(viewport: gpui::Size<gpui::Pixels>) -> Self {
        let (vw, vh) = (f32::from(viewport.width), f32::from(viewport.height));
        Self {
            x: (vw * 0.12).max(MIN_FLOAT_X),
            y: (vh - vh * 0.48 - 40.0).max(MIN_FLOAT_Y),
            w: (vw * 0.76).clamp(MIN_FLOAT_W, vw),
            h: (vh * 0.48).clamp(MIN_FLOAT_H, vh),
        }
    }

    /// From the saved setting (`{"x":…,"y":…,"w":…,"h":…}`); `None`/garbage = the default.
    fn from_setting(value: Option<&serde_json::Value>) -> Option<Self> {
        let value = value?;
        let number = |key: &str| value.get(key).and_then(serde_json::Value::as_f64);
        Some(Self {
            x: number("x")? as f32,
            y: number("y")? as f32,
            w: number("w")? as f32,
            h: number("h")? as f32,
        })
        .filter(|geometry| geometry.w >= MIN_FLOAT_W && geometry.h >= MIN_FLOAT_H)
    }

    fn to_setting(self) -> serde_json::Value {
        serde_json::json!({ "x": self.x, "y": self.y, "w": self.w, "h": self.h })
    }

    /// Keep the panel on the screen (after a window shrink or a saved size from a bigger display).
    fn clamp_to(&mut self, viewport: gpui::Size<gpui::Pixels>) {
        let (vw, vh) = (f32::from(viewport.width), f32::from(viewport.height));
        self.w = self.w.clamp(MIN_FLOAT_W, vw.max(MIN_FLOAT_W));
        self.h = self.h.clamp(MIN_FLOAT_H, vh.max(MIN_FLOAT_H));
        self.x = self.x.clamp(MIN_FLOAT_X, (vw - self.w).max(MIN_FLOAT_X));
        self.y = self.y.clamp(MIN_FLOAT_Y, (vh - self.h).max(MIN_FLOAT_Y));
    }
}

/// One floating terminal per window.
pub(crate) struct FloatingTerminal {
    pub(crate) dock: Entity<TerminalDock>,
    pub(crate) visible: bool,
    /// Panel placement (window pixels). Maximized is a flag, not a size: the normal placement is
    /// kept for restore.
    pub(crate) geometry: FloatGeometry,
    pub(crate) maximized: bool,
    /// Last pointer position of the running move/resize drag (`None` = not dragging; the first
    /// event only anchors, so the panel never jumps).
    drag_last: Option<gpui::Point<gpui::Pixels>>,
    /// Whether the dock had keyboard focus at the last render (auto-hide edge detection: hide only
    /// on the inside → outside transition, not while the panel was never focused).
    had_focus: bool,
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
            self.hide_floating_terminal(true, window, cx);
        } else {
            self.show_floating_terminal(window, cx);
        }
    }

    /// The floating terminal's `TerminalDock` (create if absent; no shell started yet).
    pub(crate) fn floating_terminal_dock(
        &mut self,
        window: &mut Window,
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
        let opacity = settings::get(cx).terminal_float_opacity as f32;
        let key = Self::shortcut_label_for("workspace::ToggleFloatingTerminal").unwrap_or_default();
        let tip = i18n::t!("terminal.float_hide_tip", "key" => key);
        let geometry =
            FloatGeometry::from_setting(settings::get(cx).terminal_float_geometry.as_ref())
                .unwrap_or_else(|| FloatGeometry::default_for(window.viewport_size()));
        let dock = cx.new(|_| {
            TerminalDock::new(launch, theme)
                .with_accent(accent)
                .with_close_tip(tip)
                .with_float_chrome()
                .with_background_alpha(opacity)
        });
        let events = cx.subscribe(&dock, Self::on_floating_terminal_event);
        self.chrome.floating_terminal = Some(FloatingTerminal {
            dock: dock.clone(),
            visible: false,
            geometry,
            maximized: false,
            drag_last: None,
            had_focus: false,
            previous_focus: None,
            _events: events,
        });
        dock
    }

    /// Show it and focus inside (starts the shell here for the first time if there is no terminal).
    pub(crate) fn show_floating_terminal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let dock = self.floating_terminal_dock(window, cx);
        let previous = window.focused(cx);
        // Open in the right directory (feature 8): the frontmost file's folder, else the active
        // project, else the launch default (home). Only affects terminals opened from now on.
        let cwd = self.float_terminal_cwd();
        dock.update(cx, |dock, cx| dock.set_default_cwd(cwd, cx));
        // Live opacity (the setting may have changed since the last show; the settings observer
        // covers the panel while it is open, this covers it while hidden).
        let opacity = settings::get(cx).terminal_float_opacity as f32;
        if (dock.read(cx).background_alpha() - opacity).abs() > 0.001 {
            dock.update(cx, |dock, cx| dock.set_background_alpha(opacity, cx));
        }
        // Re-clamp (the window may have shrunk while the panel was hidden).
        if let Some(floating) = self.chrome.floating_terminal.as_mut() {
            floating.visible = true;
            floating.previous_focus = previous;
            floating.geometry.clamp_to(window.viewport_size());
        }
        dock.update(cx, |dock, cx| dock.focus_active(window, cx));
        cx.notify();
    }

    /// Hide it (do not stop it). `restore_focus` = give focus back to what was in front before
    /// showing (⌃` and ×). The auto-hide passes `false` — focus already moved somewhere else and
    /// must not be yanked back.
    pub(crate) fn hide_floating_terminal(
        &mut self,
        restore_focus: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let fallback = self.focus_handle.clone();
        let Some(floating) = self.chrome.floating_terminal.as_mut() else {
            return;
        };
        floating.visible = false;
        floating.drag_last = None;
        let previous = floating.previous_focus.take().unwrap_or(fallback);
        if restore_focus {
            window.focus(&previous, cx);
        }
        cx.notify();
    }

    /// Maximize toggle (double-click on the grip or the ⤢ button): full window, the normal
    /// placement is kept for restore.
    pub(crate) fn toggle_float_maximize(&mut self, cx: &mut Context<Self>) {
        let Some(floating) = self.chrome.floating_terminal.as_mut() else {
            return;
        };
        floating.maximized = !floating.maximized;
        self.persist_float_geometry(cx);
        cx.notify();
    }

    /// Move the front floating terminal into the project's bottom dock (PTY keeps running). The
    /// counterpart of "Move to Editor Area"; runs via the pending-effects queue (needs a Window).
    pub(crate) fn move_float_terminal_to_dock(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.chat_mode() {
            let color = self.accent();
            self.push_toast(i18n::t!("terminal.tab_needs_project").into(), color, cx);
            return;
        }
        let Some(floating) = self.chrome.floating_terminal.as_ref() else {
            return;
        };
        let float_dock = floating.dock.clone();
        if !float_dock.read(cx).has_tabs() {
            return;
        }
        let session = self.allocate_terminal_id();
        float_dock.update(cx, |dock, cx| dock.detach_active(session, cx));
        let float_now_empty = !float_dock.read(cx).has_tabs();
        if float_now_empty {
            // Hide first (without stealing focus back) so the receiving dock can take it.
            self.hide_floating_terminal(false, window, cx);
        }
        self.active_session_mut()
            .terminal_dock
            .update(cx, |dock, cx| dock.attach_session(session, window, cx));
        self.chrome.show_bottom = true;
        cx.notify();
    }

    /// "New tab in folder…" (floating terminal header): pick a folder, open the shell there.
    pub(crate) fn open_float_folder_picker(
        &mut self,
        dock: Entity<TerminalDock>,
        cx: &mut Context<Self>,
    ) {
        let receiver = cx.prompt_for_paths(gpui::PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some(SharedString::from(i18n::t!("terminal.float_folder_prompt"))),
        });
        cx.spawn(async move |workspace, cx| {
            let result = receiver.await;
            let opened = workspace.update_in(cx, |_workspace, window, cx| {
                if let Ok(Ok(Some(paths))) = result {
                    if let Some(folder) = paths.into_iter().next() {
                        dock.update(cx, |dock, cx| dock.add_with_cwd(folder, window, cx));
                    }
                }
            });
            if let Err(error) = opened {
                eprintln!("could not open the picked folder (window already gone): {error:#}");
            }
        })
        .detach();
    }

    /// Working directory for new floating-terminal tabs: the frontmost file tab's folder, else the
    /// active project root, else `None` (= the launch default, home). Chat has no project and
    /// returns `None`.
    fn float_terminal_cwd(&self) -> Option<PathBuf> {
        // A file tab in front: its folder wins (usually what "a terminal next to this file" means).
        if let Some(path) = self
            .active_session()
            .editor_area
            .tabs
            .get(self.active_session().editor_area.active_tab)
            .filter(|tab| tab.editor().is_some())
            .map(|tab| tab.path.clone())
        {
            return path.parent().map(|folder| folder.to_path_buf());
        }
        self.active_slot()
            .map(|slot| slot.worktree.root().to_path_buf())
    }

    /// Move-drag tick (from the workspace root's `on_drag_move::<FloatTerminalDrag>`). The first
    /// event anchors; the panel follows by the pointer delta afterwards.
    pub(crate) fn float_drag_move(
        &mut self,
        position: gpui::Point<gpui::Pixels>,
        cx: &mut Context<Self>,
    ) {
        let Some(floating) = self.chrome.floating_terminal.as_mut() else {
            return;
        };
        if !floating.visible {
            return;
        }
        let last = match floating.drag_last.replace(position) {
            Some(last) => last,
            None => return,
        };
        floating.geometry.x += f32::from(position.x - last.x);
        floating.geometry.y += f32::from(position.y - last.y);
        cx.notify();
    }

    /// Resize-drag tick (from the workspace root's `on_drag_move::<FloatResizeDrag>`). The grabbed
    /// edges follow the pointer; the opposite corner stays fixed; size and screen bounds are kept.
    pub(crate) fn float_resize_move(
        &mut self,
        drag: FloatResizeDrag,
        position: gpui::Point<gpui::Pixels>,
        cx: &mut Context<Self>,
    ) {
        let Some(floating) = self.chrome.floating_terminal.as_mut() else {
            return;
        };
        if !floating.visible {
            return;
        }
        let last = match floating.drag_last.replace(position) {
            Some(last) => last,
            None => return,
        };
        let dx = f32::from(position.x - last.x);
        let dy = f32::from(position.y - last.y);
        let geometry = &mut floating.geometry;
        if drag.edge & EDGE_E != 0 {
            geometry.w = (geometry.w + dx).max(MIN_FLOAT_W);
        }
        if drag.edge & EDGE_S != 0 {
            geometry.h = (geometry.h + dy).max(MIN_FLOAT_H);
        }
        if drag.edge & EDGE_W != 0 {
            let width = (geometry.w - dx).max(MIN_FLOAT_W);
            geometry.x += geometry.w - width;
            geometry.w = width;
        }
        if drag.edge & EDGE_N != 0 {
            let height = (geometry.h - dy).max(MIN_FLOAT_H);
            geometry.y += geometry.h - height;
            geometry.h = height;
        }
        cx.notify();
    }

    /// Drag finished (mouse released): remember the placement in settings.json.
    pub(crate) fn end_float_drag(&mut self, cx: &mut Context<Self>) {
        let Some(floating) = self.chrome.floating_terminal.as_mut() else {
            return;
        };
        if floating.drag_last.take().is_none() {
            return;
        }
        self.persist_float_geometry(cx);
        cx.notify();
    }

    /// Write the current placement to `terminal_float_geometry` (skipped in tests, which have no
    /// settings file).
    fn persist_float_geometry(&self, cx: &mut Context<Self>) {
        let Some(floating) = self.chrome.floating_terminal.as_ref() else {
            return;
        };
        let mut value = floating.geometry.to_setting();
        if floating.maximized {
            value["maximized"] = serde_json::Value::Bool(true);
        }
        let result = settings::set_user_value(cx, "terminal_float_geometry", value);
        if let Err(error) = result {
            eprintln!("could not save the floating terminal placement: {error:#}");
        }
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
                self.queue_shell_effect(ShellEffect::OpenTerminalShellMenu(dock.clone()));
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
                self.queue_shell_effect(ShellEffect::Navigation {
                    target: self.session_target(),
                    path: resolved,
                    line: line.saturating_sub(1) as usize,
                    column: 0,
                });
            }
            TerminalDockEvent::OpenUrl(url) => self.open_url(url, cx),
            TerminalDockEvent::Dismissed => {
                // This is an event with no window, so restore focus on the next frame.
                let fallback = self.focus_handle.clone();
                let focus = self.chrome.floating_terminal.as_mut().map(|floating| {
                    floating.visible = false;
                    floating.drag_last = None;
                    floating.previous_focus.take().unwrap_or(fallback)
                });
                if let Some(focus) = focus {
                    self.queue_shell_effect(ShellEffect::FocusNextFrame(focus));
                }
            }
            TerminalDockEvent::RenameRequested(terminal) => {
                self.start_terminal_rename(terminal.clone(), cx)
            }
            TerminalDockEvent::FloatMaximize => self.toggle_float_maximize(cx),
            // Needs a Window (the receiving dock focuses the terminal) — run in post-processing.
            TerminalDockEvent::FloatMoveToDock => {
                self.queue_shell_effect(ShellEffect::MoveFloatToDock)
            }
            TerminalDockEvent::ChooseFolder => self.open_float_folder_picker(dock.clone(), cx),
        }
        cx.notify();
    }

    /// The floating terminal (user-placed, maximized = full window). Palettes and dialogs appear
    /// above it. Clicks do not pass through to the screen behind it (`occlude`), but clicking
    /// outside does not hide it (hide with ⌃` or ×, or the auto-hide setting).
    pub(crate) fn render_floating_terminal(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
        // Auto-hide (opt-in): hide on the inside → outside focus transition. Runs before borrowing
        // the panel (hiding needs `&mut self`). Focus changes trigger a redraw, so this sees the
        // transition on the frame after it happened.
        let auto_hide = settings::get(cx).terminal_float_auto_hide;
        let should_hide = auto_hide
            && self
                .chrome
                .floating_terminal
                .as_ref()
                .is_some_and(|floating| {
                    floating.visible
                        && floating.had_focus
                        && !floating.dock.read(cx).contains_focus(window, cx)
                });
        if should_hide {
            self.hide_floating_terminal(false, window, cx);
        }
        let focused_inside = self
            .chrome
            .floating_terminal
            .as_ref()
            .is_some_and(|floating| floating.dock.read(cx).contains_focus(window, cx));
        if let Some(floating) = self.chrome.floating_terminal.as_mut() {
            floating.had_focus = focused_inside;
        }

        let floating = self
            .chrome
            .floating_terminal
            .as_ref()
            .filter(|floating| floating.visible)?;
        let theme = &self.theme;
        let viewport = window.viewport_size();
        let (vw, vh) = (f32::from(viewport.width), f32::from(viewport.height));
        let maximized = floating.maximized;
        // A maximized panel covers the window; otherwise clamp the saved/dragged placement to it.
        let (x, y, w, h) = if maximized {
            (0.0, 0.0, vw, vh)
        } else {
            let mut geometry = floating.geometry;
            geometry.clamp_to(viewport);
            (geometry.x, geometry.y, geometry.w, geometry.h)
        };
        let border = if focused_inside {
            self.accent()
        } else {
            theme.border
        };
        // A resize grip: a thin strip on one edge / corner of the panel. Starts a FloatResizeDrag;
        // the workspace follows it on the window root (`float_resize_move`).
        let resize_grip = |id: &'static str, edge: u8| {
            let horizontal = edge & (EDGE_E | EDGE_W) != 0;
            let vertical = edge & (EDGE_N | EDGE_S) != 0;
            let corner = horizontal && vertical;
            let grip = px(if corner {
                RESIZE_GRIP * 2.0
            } else {
                RESIZE_GRIP
            });
            div()
                .id(id)
                .absolute()
                .cursor(match (horizontal, vertical) {
                    (true, true) => {
                        if edge & EDGE_N != 0 {
                            gpui::CursorStyle::ResizeUpRightDownLeft
                        } else {
                            gpui::CursorStyle::ResizeUpLeftDownRight
                        }
                    }
                    (true, false) => gpui::CursorStyle::ResizeLeftRight,
                    _ => gpui::CursorStyle::ResizeUpDown,
                })
                .on_drag(FloatResizeDrag { edge }, |_drag, _offset, _window, cx| {
                    cx.new(|_| FloatResizeDrag { edge: 0 })
                })
                .when(edge & EDGE_N != 0, |element| element.top(px(0.)))
                .when(edge & EDGE_S != 0, |element| element.bottom(px(0.)))
                .when(edge & EDGE_W != 0, |element| element.left(px(0.)))
                .when(edge & EDGE_E != 0, |element| element.right(px(0.)))
                .when(horizontal && !corner, |element| element.w(grip).h_full())
                .when(vertical && !corner, |element| element.h(grip).w_full())
                .when(corner, |element| element.size(grip))
        };
        Some(
            div()
                .id("floating-terminal")
                .absolute()
                .left(px(x))
                .top(px(y))
                .w(px(w))
                .h(px(h))
                .flex()
                .flex_col()
                .rounded(px(10.))
                .overflow_hidden()
                .border_1()
                .border_color(border)
                .when(focused_inside, |element| {
                    element.shadow(vec![gpui::BoxShadow::new(
                        px(0.),
                        px(14.),
                        gpui::hsla(0., 0., 0., 0.5),
                    )
                    .blur_radius(px(32.))])
                })
                .shadow(vec![gpui::BoxShadow::new(
                    px(0.),
                    px(10.),
                    gpui::hsla(0., 0., 0., 0.45),
                )
                .blur_radius(px(28.))])
                .occlude()
                .child(
                    floating
                        .dock
                        .clone()
                        .cached(StyleRefinement::default().flex().flex_col().size_full()),
                )
                // Resize grips (not while maximized). Corners on top of the edges (rendered later).
                .when(!maximized, |panel| {
                    panel
                        .child(resize_grip("float-resize-n", EDGE_N))
                        .child(resize_grip("float-resize-s", EDGE_S))
                        .child(resize_grip("float-resize-w", EDGE_W))
                        .child(resize_grip("float-resize-e", EDGE_E))
                        .child(resize_grip("float-resize-nw", EDGE_N | EDGE_W))
                        .child(resize_grip("float-resize-ne", EDGE_N | EDGE_E))
                        .child(resize_grip("float-resize-sw", EDGE_S | EDGE_W))
                        .child(resize_grip("float-resize-se", EDGE_S | EDGE_E))
                })
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Test fixture: one window with a project-free workspace and test terminals (no PTY).
    fn fixture(
        cx: &mut gpui::TestAppContext,
    ) -> (gpui::Entity<Workspace>, &mut gpui::VisualTestContext) {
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
        workspace.update_in(cx, |workspace, _window, _cx| {
            for session in workspace.project_sessions.sessions_mut() {
                session._watch = None;
                session._watch_pump = None;
            }
        });
        (workspace, cx)
    }

    /// O24, C13: ⌃` shows and focuses, pressing again hides and restores, showing again returns to the same shell. Closing the last terminal
    /// hides it. No PTY is started (terminal for tests).
    #[gpui::test]
    fn a_floating_terminal_comes_up_anywhere_and_keeps_its_shell(cx: &mut gpui::TestAppContext) {
        let (workspace, cx) = fixture(cx);
        let first = workspace.update_in(cx, |workspace, window, cx| {
            let dock = workspace.floating_terminal_dock(window, cx);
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
    }

    /// The placement is clamped to the window; a maximized panel covers the whole window and ⤢
    /// toggles it back keeping the normal placement for restore.
    #[gpui::test]
    fn geometry_clamps_and_maximize_toggles(cx: &mut gpui::TestAppContext) {
        let (workspace, cx) = fixture(cx);
        workspace.update_in(cx, |workspace, window, cx| {
            let dock = workspace.floating_terminal_dock(window, cx);
            dock.update(cx, |dock, _cx| dock.use_test_terminals());
            workspace.show_floating_terminal(window, cx);
            let floating = workspace.chrome.floating_terminal.as_mut().unwrap();
            // A placement far outside the window is pulled back inside.
            floating.geometry = FloatGeometry {
                x: 10_000.0,
                y: -50.0,
                w: 4_000.0,
                h: 5_000.0,
            };
            let viewport = window.viewport_size();
            let (vw, vh) = (f32::from(viewport.width), f32::from(viewport.height));
            floating.geometry.clamp_to(viewport);
            assert!(
                floating.geometry.x + floating.geometry.w <= vw + 0.001,
                "right edge inside the window"
            );
            assert!(floating.geometry.y >= 0.0, "top edge inside the window");
            assert!(floating.geometry.w <= vw, "not wider than the window");
            assert!(floating.geometry.h <= vh, "not taller than the window");

            // Maximize: flag flips, the normal placement is kept for restore.
            let normal = floating.geometry;
            workspace.toggle_float_maximize(cx);
            let floating = workspace.chrome.floating_terminal.as_ref().unwrap();
            assert!(floating.maximized);
            assert_eq!(floating.geometry, normal, "the restore placement is kept");
            workspace.toggle_float_maximize(cx);
            let floating = workspace.chrome.floating_terminal.as_ref().unwrap();
            assert!(!floating.maximized);
        });
    }

    /// Auto-hide (opt-in): when focus leaves the panel, the next frame hides it without yanking
    /// focus back. With the setting off (default) the panel stays.
    #[gpui::test]
    fn auto_hide_hides_when_focus_leaves(cx: &mut gpui::TestAppContext) {
        let (workspace, cx) = fixture(cx);
        workspace.update_in(cx, |workspace, window, cx| {
            let dock = workspace.floating_terminal_dock(window, cx);
            dock.update(cx, |dock, _cx| dock.use_test_terminals());
            workspace.show_floating_terminal(window, cx);
            assert!(workspace.chrome.floating_terminal.as_ref().unwrap().visible);
        });

        // Off (default): focus moves to the workspace, the panel stays.
        workspace.update_in(cx, |workspace, window, cx| {
            window.focus(&workspace.focus_handle, cx);
        });
        workspace.update_in(cx, |workspace, window, cx| {
            workspace.render_floating_terminal(window, cx).unwrap();
            assert!(
                workspace.chrome.floating_terminal.as_ref().unwrap().visible,
                "default keeps the panel open"
            );
        });

        // On: focus inside (arm `had_focus`) → outside hides on the next frame.
        cx.update(|_window, cx| {
            settings::set_user_value(cx, "terminal_float_auto_hide", serde_json::json!(true))
                .expect("saved");
        });
        workspace.update_in(cx, |workspace, window, cx| {
            let dock = workspace
                .chrome
                .floating_terminal
                .as_ref()
                .unwrap()
                .dock
                .clone();
            dock.update(cx, |dock, cx| dock.focus_active(window, cx));
        });
        workspace.update_in(cx, |workspace, window, cx| {
            workspace.render_floating_terminal(window, cx).unwrap();
        });
        workspace.update_in(cx, |workspace, window, cx| {
            window.focus(&workspace.focus_handle, cx);
        });
        workspace.update_in(cx, |workspace, window, cx| {
            // The panel hid itself during this render (auto-hide) → nothing to draw.
            assert!(
                workspace.render_floating_terminal(window, cx).is_none(),
                "focus leaving hides the panel"
            );
            assert!(
                !workspace.chrome.floating_terminal.as_ref().unwrap().visible,
                "the panel is hidden"
            );
        });
    }

    /// Regression: the floating panel must actually lay out its terminal grid (⌃` showed the tab
    /// header but an empty body when the dock was hosted as a measured/uncached view). After
    /// drawing the window, the grid element must have a real frame inside the panel.
    #[gpui::test]
    fn floating_terminal_grid_gets_laid_out(cx: &mut gpui::TestAppContext) {
        let (workspace, cx) = fixture(cx);
        // Draw a few frames BEFORE the panel ever exists — in the real app ⌃` is pressed after
        // the window has rendered many frames, and the retained-view machinery may reuse layouts.
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
        });
        workspace.update_in(cx, |workspace, window, cx| {
            let dock = workspace.floating_terminal_dock(window, cx);
            dock.update(cx, |dock, _cx| dock.use_test_terminals());
            workspace.show_floating_terminal(window, cx);
        });
        // Draw: layout + paint run, so the grid element's prepaint stores its frame.
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
        });
        workspace.update_in(cx, |workspace, window, cx| {
            let floating = workspace
                .chrome
                .floating_terminal
                .as_ref()
                .expect("created");
            assert!(floating.visible);
            let dock = floating.dock.clone();
            let terminal = dock
                .read(cx)
                .active_terminal()
                .expect("a tab was created on show");
            let frame = terminal.read(cx).debug_grid_frame();
            let (columns, lines) = terminal.read(cx).debug_grid_size();
            let viewport = window.viewport_size();
            println!(
                "float grid frame {frame:?}, grid {columns}x{lines}, viewport {}x{}",
                f32::from(viewport.width),
                f32::from(viewport.height)
            );
            let Some((x, y, cell_width, line_height)) = frame else {
                panic!("the floating terminal's grid element was never laid out");
            };
            assert!(cell_width > 0.0 && line_height > 0.0, "cell size is zero");
            assert!(
                x >= 0.0 && y >= 0.0,
                "grid origin ({x},{y}) outside the panel"
            );
            // The regression this guards against: a container in the chain collapses and the grid
            // falls back to its 1-row minimum while keeping full width.
            assert!(
                lines > 5,
                "grid collapsed to {lines} rows — the body is not giving the terminal height"
            );
        });
    }

    /// Saved geometry parses from the settings shape and rejects garbage.
    #[test]
    fn geometry_from_setting_is_typed_and_safe() {
        let good = serde_json::json!({ "x": 40.0, "y": 20.0, "w": 800.0, "h": 500.0 });
        let parsed = FloatGeometry::from_setting(Some(&good)).expect("valid");
        assert_eq!(
            parsed,
            FloatGeometry {
                x: 40.0,
                y: 20.0,
                w: 800.0,
                h: 500.0
            }
        );
        assert!(FloatGeometry::from_setting(None).is_none());
        assert!(FloatGeometry::from_setting(Some(&serde_json::json!(null))).is_none());
        // Too small to be usable (dropped, the default placement applies instead).
        assert!(FloatGeometry::from_setting(Some(&serde_json::json!({
            "x": 0.0, "y": 0.0, "w": 100.0, "h": 50.0
        })))
        .is_none());
    }
}
