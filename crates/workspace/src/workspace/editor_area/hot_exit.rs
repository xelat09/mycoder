use crate::workspace::*;

impl Workspace {
    /// Hot-exit scope key = host identifier of the active worktree.
    /// Prevents collisions between identical absolute paths on different hosts from restoring into the wrong place.
    pub(crate) fn active_hot_exit_scope(&self) -> String {
        self.active_worktree()
            .map(|worktree| worktree.host().id().to_string())
            .unwrap_or_else(|| "local".to_string())
    }

    pub(crate) fn schedule_hot_exit_snapshot(&mut self, cx: &mut Context<Self>) {
        let debug = std::env::var_os("MYCODER_HOTEXIT_DEBUG").is_some();
        let Some(storage) = self.persistence.storage.clone() else {
            if debug {
                eprintln!("hotexit: skipping because storage=None");
            }
            return;
        };
        self.active_session_mut().editor_area.hot_exit_gen = self
            .active_session_mut()
            .editor_area
            .hot_exit_gen
            .wrapping_add(1);
        let generation = self.active_session_mut().editor_area.hot_exit_gen;
        if debug {
            eprintln!("hotexit: scheduled gen={generation}");
        }
        cx.spawn(async move |workspace, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_secs(2))
                .await;
            // scope = identifier of the active host. Keeps identical absolute paths on different hosts separate.
            let (scope, snapshot): (String, Vec<(PathBuf, String, bool)>) =
                match workspace.update(cx, |workspace, cx| {
                    if workspace.active_session_mut().editor_area.hot_exit_gen != generation {
                        return (String::new(), Vec::new()); // A later edit is pending — leave it to that one
                    }
                    if workspace
                        .active_session_mut()
                        .editor_area
                        .hot_exit_pending
                        .is_some()
                    {
                        // While restore/discard is undecided, neither write nor delete (would erase the candidate row).
                        return (String::new(), Vec::new());
                    }
                    let scope = workspace.active_hot_exit_scope();
                    let snapshot = workspace
                        .active_session_mut()
                        .editor_area
                        .tabs
                        .iter()
                        .filter_map(|tab| {
                            // Image tabs are not editable = can't be dirty, so exclude them.
                            let view = tab.editor()?.read(cx);
                            let dirty = view.buffer().is_dirty();
                            let text = if dirty {
                                view.buffer().text()
                            } else {
                                String::new()
                            };
                            Some((tab.path.clone(), text, dirty))
                        })
                        .collect();
                    (scope, snapshot)
                }) {
                    Ok(result) => result,
                    Err(_) => return,
                };
            if std::env::var_os("MYCODER_HOTEXIT_DEBUG").is_some() {
                eprintln!(
                    "hotexit: tick gen={generation} snapshot={} items",
                    snapshot.len()
                );
            }
            if snapshot.is_empty() {
                return;
            }
            cx.background_executor()
                .spawn(async move {
                    for (path, text, dirty) in snapshot {
                        let result = if dirty {
                            storage.save_hot_exit(&scope, &path, &text)
                        } else {
                            storage.remove_hot_exit(&scope, &path)
                        };
                        if let Err(error) = result {
                            eprintln!("Failed to snapshot hot exit: {error:#}");
                        }
                    }
                })
                .await;
        })
        .detach();
    }

    /// At startup, looks for the previous session's unsaved snapshot and shows a restore/discard bar if found (called from main).
    pub fn check_hot_exit_restore(&mut self, cx: &mut Context<Self>) {
        let Some(storage) = self.persistence.storage.clone() else {
            return;
        };
        cx.spawn(async move |workspace, cx| {
            let rows = cx
                .background_executor()
                .spawn(async move { storage.load_hot_exit_all() })
                .await;
            let Ok(rows) = rows else { return };
            if rows.is_empty() {
                return;
            }
            let _ = workspace.update(cx, |workspace, cx| {
                // Restore only candidates matching the active host's scope (don't restore into the wrong place).
                let scope = workspace.active_hot_exit_scope();
                let mine: Vec<(PathBuf, String)> = rows
                    .into_iter()
                    .filter(|(row_scope, _, _)| row_scope == &scope)
                    .map(|(_, path, content)| (path, content))
                    .collect();
                if mine.is_empty() {
                    return;
                }
                if std::env::var_os("MYCODER_HOTEXIT_DEBUG").is_some() {
                    eprintln!(
                        "hotexit: {} restore candidates (scope={scope}, showing bar)",
                        mine.len()
                    );
                }
                workspace.active_session_mut().editor_area.hot_exit_pending = Some(mine);
                cx.notify();
            });
        })
        .detach();
    }

    /// "Restore" on the bar: pours the snapshot into each buffer (opening files if needed).
    /// The replacement is a single transaction, so undo returns to the pre-restore state. After restore the buffer is dirty = resnapshotted on the next tick.
    pub(crate) fn restore_hot_exit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(rows) = self
            .active_session_mut()
            .editor_area
            .hot_exit_pending
            .take()
        else {
            return;
        };
        for (path, content) in rows {
            // Open synchronously so tab order matches restore order.
            if !self
                .active_session_mut()
                .editor_area
                .tabs
                .iter()
                .any(|tab| tab.path == path)
            {
                self.open_file_sync(path.clone(), window, cx);
            }
            if let Some(editor) = self
                .active_session_mut()
                .editor_area
                .tabs
                .iter()
                .find(|tab| tab.path == path)
                .and_then(|tab| tab.editor().cloned())
            {
                editor.update(cx, |view, cx| view.replace_all_text(&content, cx));
            } else {
                eprintln!(
                    "hot exit: could not open restore target (skipping): {}",
                    path.display()
                );
            }
        }
        cx.notify();
    }

    /// "Discard" on the bar: deletes the snapshot and closes the bar.
    pub(crate) fn discard_hot_exit(&mut self, cx: &mut Context<Self>) {
        self.active_session_mut().editor_area.hot_exit_pending = None;
        if let Some(storage) = self.persistence.storage.clone() {
            cx.background_executor()
                .spawn(async move {
                    if let Err(error) = storage.clear_hot_exit() {
                        eprintln!("Failed to discard hot exit: {error:#}");
                    }
                })
                .detach();
        }
        cx.notify();
    }

    /// Cleanup on a normal exit (from the Quit action). Discards the snapshot (spec: discard on normal exit).
    pub fn prepare_quit(&mut self) {
        self.flush_window_session_for_quit();
        if let Some(storage) = &self.persistence.storage {
            if let Err(error) = storage.clear_hot_exit() {
                eprintln!("Failed to clear hot exit: {error:#}");
            }
        }
    }

    // ── ⌃G line jump (M10-12) ──

    pub(crate) fn open_goto_line(
        &mut self,
        _: &GoToLine,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.active_editor().is_none() {
            return;
        }
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        self.active_session_mut().editor_area.goto_line = Some((String::new(), focus));
        cx.notify();
    }

    pub(crate) fn close_goto_line(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self
            .active_session_mut()
            .editor_area
            .goto_line
            .take()
            .is_some()
        {
            if let Some(editor) = self.active_editor() {
                let handle = editor.read(cx).focus_handle(cx);
                window.focus(&handle, cx);
            }
            cx.notify();
        }
    }

    pub(crate) fn on_goto_line_key_down(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event.keystroke.key.as_str() {
            "escape" => self.close_goto_line(window, cx),
            "enter" => {
                let line = self
                    .active_session_mut()
                    .editor_area
                    .goto_line
                    .as_ref()
                    .and_then(|(value, _)| value.trim().parse::<usize>().ok());
                self.close_goto_line(window, cx);
                if let (Some(line), Some(editor)) = (line, self.active_editor()) {
                    self.record_nav_position(cx); // line jumps also go into navigation history
                    editor.update(cx, |view, cx| {
                        view.reveal_position(line.saturating_sub(1), 0, cx)
                    });
                }
            }
            "backspace" => {
                if let Some((value, _)) = self.active_session_mut().editor_area.goto_line.as_mut() {
                    value.pop();
                    cx.notify();
                }
            }
            _ => {
                let Some(text) = &event.keystroke.key_char else {
                    return;
                };
                if text.chars().all(|c| c.is_ascii_digit()) && !text.is_empty() {
                    if let Some((value, _)) =
                        self.active_session_mut().editor_area.goto_line.as_mut()
                    {
                        if value.len() < 9 {
                            value.push_str(text);
                            cx.notify();
                        }
                    }
                }
            }
        }
    }

    /// ⌃G mini input (small box at the top center).
    pub(crate) fn render_goto_line(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let (value, focus) = self.active_session().editor_area.goto_line.as_ref()?;
        let theme = self.theme.clone();
        let accent = self.accent();
        let display: SharedString = if value.is_empty() {
            SharedString::from(i18n::t!("goto.placeholder"))
        } else {
            SharedString::from(value.clone())
        };
        let color = if value.is_empty() {
            theme.fg2
        } else {
            theme.fg0
        };
        Some(
            div()
                .absolute()
                .top(px(96.))
                .left_0()
                .w_full()
                .flex()
                .justify_center()
                .child(
                    div()
                        .w(px(220.))
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .h(px(30.))
                        .px(px(10.))
                        .bg(theme.bg2)
                        .border_1()
                        .border_color(accent)
                        .rounded(px(8.))
                        .shadow(vec![gpui::BoxShadow::new(
                            px(0.),
                            px(6.),
                            gpui::hsla(0., 0., 0., 0.4),
                        )
                        .blur_radius(px(16.))])
                        .track_focus(focus)
                        .on_key_down(cx.listener(Self::on_goto_line_key_down))
                        .text_size(px(12.5))
                        .text_color(color)
                        .child(div().flex_none().text_color(theme.fg2).child(":"))
                        .child(
                            div()
                                .flex_1()
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .child(display),
                        )
                        .child(div().flex_none().w(px(1.5)).h(px(14.)).bg(accent)),
                )
                .into_any_element(),
        )
    }

    // ── Navigation history (M10-11: ⌃- back / ⌃⇧- forward) ──

    /// Current position (active tab's path + caret byte offset).
    pub(crate) fn current_nav_position(&self, cx: &App) -> Option<(PathBuf, usize)> {
        let editor = self.active_editor()?;
        let path = self.active_tab_path()?;
        let offset = editor
            .read(cx)
            .buffer()
            .selections()
            .first()
            .map(|s| s.head)
            .unwrap_or(0);
        Some((path, offset))
    }

    /// Call **immediately before** a jump-like move: push the current position onto "back" and clear "forward".
    pub(crate) fn record_nav_position(&mut self, cx: &App) {
        let Some(position) = self.current_nav_position(cx) else {
            return;
        };
        if self.active_session_mut().editor_area.nav_back.last() == Some(&position) {
            return; // don't push consecutive identical positions
        }
        self.active_session_mut()
            .editor_area
            .nav_back
            .push(position);
        if self.active_session_mut().editor_area.nav_back.len() > 100 {
            self.active_session_mut().editor_area.nav_back.remove(0);
        }
        self.active_session_mut().editor_area.nav_forward.clear();
    }

    pub(crate) fn navigate_back(
        &mut self,
        _: &NavigateBack,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(target) = self.active_session_mut().editor_area.nav_back.pop() else {
            return;
        };
        if let Some(current) = self.current_nav_position(cx) {
            self.active_session_mut()
                .editor_area
                .nav_forward
                .push(current);
        }
        self.navigate_to(target, window, cx);
    }

    pub(crate) fn navigate_forward(
        &mut self,
        _: &NavigateForward,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(target) = self.active_session_mut().editor_area.nav_forward.pop() else {
            return;
        };
        if let Some(current) = self.current_nav_position(cx) {
            self.active_session_mut().editor_area.nav_back.push(current);
        }
        self.navigate_to(target, window, cx);
    }

    /// Moves to one point in the history (reopens closed files).
    pub(crate) fn navigate_to(
        &mut self,
        target: (PathBuf, usize),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (path, offset) = target;
        if self.active_tab_path().as_ref() == Some(&path) {
            if let Some(editor) = self.active_editor() {
                editor.update(cx, |view, cx| view.select_byte_range(offset..offset, cx));
            }
            return;
        }
        // Different file: open it (or just switch if already open), then land. open_file loads in the background, so
        // join it ourselves so we can reveal after completion.
        if let Some(index) = self
            .active_session_mut()
            .editor_area
            .tabs
            .iter()
            .position(|tab| tab.path == path)
        {
            self.select_tab(index, window, cx);
            if let Some(editor) = self.active_editor() {
                editor.update(cx, |view, cx| view.select_byte_range(offset..offset, cx));
            }
            return;
        }
        let Some(worktree) = self.active_worktree() else {
            return;
        };
        let Some(handle) = window.window_handle().downcast::<Workspace>() else {
            return;
        };
        let host = worktree.host().clone();
        let read_path = path.clone();
        cx.spawn(async move |_workspace, cx| {
            let content = cx
                .background_executor()
                .spawn(async move { host.read_file(&read_path) })
                .await;
            let _ = handle.update(cx, |workspace, window, cx| match content {
                Ok(content) => {
                    workspace.open_loaded_file(path, content, window, cx);
                    if let Some(editor) = workspace.active_editor() {
                        editor.update(cx, |view, cx| view.select_byte_range(offset..offset, cx));
                    }
                }
                Err(error) => eprintln!("Could not open the history file: {error:#}"),
            });
        })
        .detach();
    }

    // Close the hover popup (called on typing, clicking, tab switch, or a new dwell).
}
