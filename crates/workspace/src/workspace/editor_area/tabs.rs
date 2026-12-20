use crate::workspace::*;

impl Workspace {
    /// Current selection state. Agents Permanent tabs and file tabs are exclusive, so this 1 value is the truth source.
    pub(crate) fn selected_surface(&self) -> SurfaceSelection {
        self.project_sessions.active_session().selected_surface
    }

    /// The only entrance to change your choices. Open/close file/press tab/switch mode —
    /// All routes pass through here. Applies to the latest project (Chat in Chat mode).
    /// `agent_active` and `active_tab` are mirrors derived from this, so do not rewrite them individually.
    pub(crate) fn select_surface(&mut self, selection: SurfaceSelection) {
        // Do not create a "select file" state when there are no files. Return to the permanent Agents side.
        let selection = match selection {
            SurfaceSelection::Editor if self.active_session_mut().editor_area.tabs.is_empty() => {
                SurfaceSelection::Agent
            }
            other => other,
        };
        self.project_sessions.active_session_mut().selected_surface = selection;
        self.project_sessions.active_session_mut().agent_active = selection.is_agent();
        // We will not touch on opening and closing the settings here. If the setting closes when you click the center, it cannot be used.
        // Only the entrance (activate_agent_tab) where the Agents tab is explicitly pressed will retract the settings.
    }

    /// Is destination of ⌘W / ⌘⇧T / ⌃Tab a thread tab (distribution/common judgment with editor tab)?
    /// Since it is calculated from the main pane that is drawn, the old `agent_active` remains and the key does not jump to AI.
    /// AI Since the editor is invisible during full screen, it is always addressed to AI. Formation mode is excluded because it does not draw the entire screen.
    pub(crate) fn agent_surface_active(&self) -> bool {
        if self.chrome.agent_full_screen && !self.chrome.fleet_mode {
            return true;
        }
        // Chat can always see the conversation. However, while looking at the Editor thread on the right,
        // After pressing the file tab and moving to the editor side, it is addressed to the editor.
        let editor_in_front = self.chrome.chat_peek_active || !self.selected_surface().is_agent();
        !editor_in_front
    }

    /// Select the permanent Agents tab (fix destination such as ⌘W to Agent and focus on composer).
    /// The entrances to the Agents plane are concentrated in this one.
    pub(crate) fn activate_agent_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.select_surface(SurfaceSelection::Agent);
        // The settings are only retreated when moving from the settings screen to the Agents tab (middle click general does not retreat).
        self.chrome.show_settings = false;
        let panel = self.active_session_mut().agent_panel.clone();
        window.defer(cx, move |window, cx| {
            panel.update(cx, |panel, cx| panel.focus_composer(window, cx));
        });
        cx.notify();
    }

    pub(crate) fn close_tab(&mut self, _: &CloseTab, window: &mut Window, cx: &mut Context<Self>) {
        // If you last touched the thread Editor opened to the right of Chat, close it (the thread itself is not closed).
        if self.chat_mode() && self.chrome.chat_peek.is_some() && self.chrome.chat_peek_active {
            self.close_chat_peek(window, cx);
            return;
        }
        // If the last surface touched was Agent, close the AI thread tab, otherwise close the editor tab.
        // gpui resolves the no-context binding at the deepest level (it cannot be separated with keymap), so it is distributed here.
        // If it is focus dependent, transcript will be canceled by clicking, so use agent_active which is confirmed by clicking.
        if self.agent_surface_active() {
            self.active_session_mut()
                .agent_panel
                .update(cx, |panel, cx| panel.close_active_thread(cx));
            return;
        }
        self.close_active_editor(window, cx);
    }

    /// Go to the next editor tab (⌘} = ⌘⇧]. Go to the beginning at the end).
    /// **Always switch tabs**. In the past, it was only possible to switch projects after pressing the rail, but depending on the pressing history
    /// It has been abolished because it is a hidden mode that changes the meaning of the keys. To move the project, use ⌃⌘↑↓ or to the rails.
    /// ↑/↓ (`on_rail_key_down`·2026-09-12) after passing the focus.
    pub(crate) fn select_next_tab(
        &mut self,
        _: &SelectNextTab,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let count = self.active_session().editor_area.tabs.len();
        if count > 1 {
            self.select_tab(
                (self.active_session().editor_area.active_tab + 1) % count,
                window,
                cx,
            );
        }
    }

    /// Go to previous editor tab (⌘{ = ⌘⇧[. Go to the end at the beginning). This also always switches tabs (same as above).
    pub(crate) fn select_prev_tab(
        &mut self,
        _: &SelectPrevTab,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let count = self.active_session().editor_area.tabs.len();
        if count > 1 {
            self.select_tab(
                (self.active_session().editor_area.active_tab + count - 1) % count,
                window,
                cx,
            );
        }
    }

    /// Restore the most recently closed tab (⌘⇧T in Chrome). Similar to ⌘W, it is sorted by the side touched last.
    pub(crate) fn restore_closed_tab(
        &mut self,
        _: &RestoreClosedTab,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.agent_surface_active() {
            self.active_session_mut()
                .agent_panel
                .update(cx, |panel, cx| panel.restore_closed_thread(cx));
            return;
        }
        if let Some(path) = self
            .active_session_mut()
            .editor_area
            .recently_closed_files
            .pop()
        {
            self.open_file(path, window, cx);
        }
    }

    pub(crate) fn new_agent_thread(
        &mut self,
        _: &NewThread,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Since the right dock has disappeared, when you publish a thread, select the Agents tab (same as the old "Open right dock").
        self.select_surface(SurfaceSelection::Agent);
        self.active_session_mut()
            .agent_panel
            .update(cx, |panel, cx| panel.new_thread(cx));
        cx.notify();
    }

    /// Immediately after the initial guide: If you have an agent to use, open the right panel and attach an empty thread to that agent.
    /// (create a new one if it's not empty) and put focus on the input field = you can type it as is. If it's not there, I won't do anything
    /// (Don't impose empty panels on people who started without AI).
    pub(crate) fn open_first_thread(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(agent) = settings::default_agent(cx) else {
            return;
        };
        self.select_surface(SurfaceSelection::Agent);
        let label = agent.label().to_string();
        let panel = self.active_session_mut().agent_panel.clone();
        panel.update(cx, |panel, cx| panel.start_first_thread(&label, cx));
        window.defer(cx, move |window, cx| {
            panel.update(cx, |panel, cx| panel.focus_composer(window, cx));
        });
        cx.notify();
    }

    /// Decide on an agent and create a new thread (B28). If you decide not to use the agent (O16), notify it without opening it.
    /// (When it came from the key I left at keymap.json).
    pub(crate) fn new_agent_thread_with(&mut self, agent: &str, cx: &mut Context<Self>) {
        if !settings::agent_label_enabled(cx, agent) {
            self.push_toast(
                SharedString::from(i18n::t!("agent.disabled_agent", "agent" => agent)),
                self.accent(),
                cx,
            );
            return;
        }
        // Since the right dock has disappeared, when you publish a thread, select the Agents tab (same as the old "Open right dock").
        self.select_surface(SurfaceSelection::Agent);
        self.active_session_mut()
            .agent_panel
            .update(cx, |panel, cx| panel.new_thread_with_agent(agent, cx));
        cx.notify();
    }

    /// Go to the next tab (Chrome style. ⌘⌥→ / ⌃Tab). Same as ⌘W **Distributed by the last surface touched**:
    /// If it is Agent, send the thread tab, otherwise send the editor file tab (agent_active).
    pub(crate) fn select_next_thread(
        &mut self,
        _: &SelectNextThread,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.agent_surface_active() {
            self.select_next_tab(&SelectNextTab, window, cx);
            return;
        }
        self.active_session_mut()
            .agent_panel
            .update(cx, |panel, cx| panel.select_next_thread(cx));
        cx.notify();
    }

    /// Go to previous tab (Chrome style. ⌘⌥← / ⌃⇧Tab). The distribution is the same as [`Self::select_next_thread`].
    pub(crate) fn select_prev_thread(
        &mut self,
        _: &SelectPrevThread,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.agent_surface_active() {
            self.select_prev_tab(&SelectPrevTab, window, cx);
            return;
        }
        self.active_session_mut()
            .agent_panel
            .update(cx, |panel, cx| panel.select_prev_thread(cx));
        cx.notify();
    }

    /// AI Switch full screen (⌃⌘⏎ / Palette "Display: AI full screen"/2026-07-27).
    /// **Just change the middle editor to Agent and override**, and the left dock (file browser) and bottom dock (terminal) are
    /// Follow your own ON/OFF (revised 2026-08-08/full screen does not erase everything). The layout is `Workspace::render`.
    /// Exclusive to formation mode - both are screens that "use the entire window", so AI If you go full screen, the formation will collapse.
    pub(crate) fn toggle_agent_full_screen(
        &mut self,
        _: &ToggleAgentFullScreen,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.toggle_agent_full_screen_state(window, cx);
    }

    /// Full screen switching common to buttons and key bindings. Since this is an operation to move AgentPanel to another parent,
    /// Widths invalidation and focus must be restored using the same transaction.
    pub(crate) fn toggle_agent_full_screen_state(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // In Chat, the conversation is in the center from the beginning (there is nothing to make it full screen).
        if self.chat_mode() {
            return;
        }
        self.chrome.agent_full_screen = !self.chrome.agent_full_screen;
        if self.chrome.agent_full_screen {
            self.chrome.fleet_mode = false;
        }
        self.select_surface(SurfaceSelection::Agent); // ⌘W / thread navigation's destination is fixed to AI
        self.active_session_mut()
            .agent_panel
            .update(cx, |panel, cx| panel.parent_width_changed(cx));
        // Reserve focus after notify of state. In the next frame, AgentPanel is on the right dock / center
        // No matter which way you move, the same composer FocusHandle will appear in the new dispatch tree.
        let panel = self.active_session_mut().agent_panel.clone();
        window.defer(cx, move |window, cx| {
            panel.update(cx, |panel, cx| panel.focus_composer(window, cx));
        });
        cx.notify();
    }

    /// AI Collapses the entire screen (does nothing if it is already in the normal layout).
    ///
    /// During full screen, **the entire center is replaced with Agent**, so even if you open a tab or go to the settings home,
    /// It doesn't appear on the screen = it looks like "I opened it but nothing happened" (reported by 2026-09-11). editor area
    /// The previous interactive operations (open file, open settings, diff tab) must pass through here.
    /// Restoration, monitoring, etc. **Do not call from a route that is not the user's intention** (because the entire screen can be solved without permission).
    pub(crate) fn exit_agent_full_screen(&mut self, cx: &mut Context<Self>) {
        if !self.chrome.agent_full_screen {
            return;
        }
        self.chrome.agent_full_screen = false;
        self.select_surface(SurfaceSelection::Editor); // The editor side I'm going to show you is destination of ⌘W
        self.active_session_mut()
            .agent_panel
            .update(cx, |panel, cx| panel.parent_width_changed(cx));
        cx.notify();
    }

    /// Open active project in **new window** (⌘⇧N. Window model §5).
    pub(crate) fn new_window(&mut self, _: &NewWindow, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(slot) = self.active_slot() {
            let root = slot.worktree.root().to_path_buf();
            self.open_folder_as_window(root, cx);
        }
    }

    // ─ Variable width of dock (edge drag). Explorer = right edge. Agents The tab is full width, so it does not have width drag ──

    pub(crate) fn on_resize_move(
        &mut self,
        event: &MouseMoveEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if (self.chrome.resizing_explorer
            || self.chrome.resizing_bottom
            || self.chrome.resizing_side.is_some())
            && event.pressed_button != Some(MouseButton::Left)
        {
            // Even if I release mouse-up outside the window and release the event missed item, the first one that comes back
            // Be sure to cancel with move. Do not create a situation where sticky resize cannot return to normal operation.
            self.chrome.resizing_explorer = false;
            self.chrome.resizing_bottom = false;
            self.chrome.resizing_side = None;
            cx.notify();
            return;
        }
        let dx = f32::from(event.position.x) - self.chrome.resize_start_x;
        if self.chrome.resizing_explorer {
            // Moving the right edge to the right widens it (dx positive → width increases).
            self.chrome.explorer_width =
                (self.chrome.resize_start_width + dx).clamp(DOCK_MIN, DOCK_MAX);
            cx.notify();
        } else if let Some((start_ratio, card_width)) = self.chrome.resizing_side {
            // If you move the border to the left, the side pane will expand (dx negative → percentage increase). Keep the conversation and side within a range that doesn't collapse.
            self.chrome.side_pane_ratio = (start_ratio - dx / card_width.max(1.)).clamp(0.25, 0.65);
            cx.notify();
        } else if self.chrome.resizing_bottom {
            // Moving the upper edge upward increases the height (dy negative → height increase).
            let dy = f32::from(event.position.y) - self.chrome.resize_start_y;
            self.chrome.bottom_height =
                (self.chrome.resize_start_height - dy).clamp(BOTTOM_DOCK_MIN, BOTTOM_DOCK_MAX);
            cx.notify();
        }
    }

    pub(crate) fn on_resize_end(
        &mut self,
        _: &MouseUpEvent,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.chrome.resizing_explorer
            || self.chrome.resizing_bottom
            || self.chrome.resizing_side.is_some()
        {
            // The width of the left dock is left as a window (the same width when opened next time).
            let save_width = self.chrome.resizing_explorer;
            self.chrome.resizing_explorer = false;
            self.chrome.resizing_bottom = false;
            self.chrome.resizing_side = None;
            if save_width {
                self.save_state(cx);
            }
            cx.notify();
        }
    }

    /// Top edge handle (height drag) of lower dock. Shared with the lower tier of the formation and the solo terminal.
    pub(crate) fn render_bottom_resize_handle(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme.clone();
        div()
            .id("bottom-resize")
            .h(px(RESIZE_HANDLE_WIDTH))
            .w_full()
            .flex_none()
            .cursor(CursorStyle::ResizeUpDown)
            .hover(|style| style.bg(theme.border))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &MouseDownEvent, _window, cx| {
                    this.chrome.resizing_bottom = true;
                    this.chrome.resize_start_y = f32::from(event.position.y);
                    this.chrome.resize_start_height = this.chrome.bottom_height;
                    cx.notify();
                }),
            )
    }

    /// Agents Tab contents: Draw a Agent panel using the full width and height of the tab body.
    /// Fixed width container and left edge resizing handle have been abolished (Agents is a permanent main pane,
    /// (Like a file tab, it occupies the entire pane at a given time.)
    pub(crate) fn render_agent_tab(&self, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .id("agent-tab-content")
            .debug_selector(|| "agent-tab-content".to_string())
            .flex_1()
            .min_w_0()
            .h_full()
            .overflow_hidden()
            // Agent touched the side → ⌘W's destination to Agent thread (click to confirm).
            // This content is inside `render_center`, so go to the parent's "editor side touched" process.
            // Do not propagate (if propagated, the selection will immediately return to the editor).
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _window, cx| {
                    cx.stop_propagation();
                    this.select_surface(SurfaceSelection::Agent);
                    cx.notify();
                }),
            )
            .child(
                self.active_session()
                    .agent_panel
                    .clone()
                    .cached(StyleRefinement::default().flex().flex_col().size_full()),
            )
    }

    pub(crate) fn toggle_dock(&mut self, dock: Dock, cx: &mut Context<Self>) {
        match dock {
            Dock::Left => self.chrome.show_left = !self.chrome.show_left,
            Dock::Bottom => self.chrome.show_bottom = !self.chrome.show_bottom,
        }
        cx.notify();
    }

    // ── Lower dock terminal (M8) ──

    /// Resolve Host setting of project to launch spec which can be handled by TerminalDock.
    pub(crate) fn terminal_launch_for(worktree: Option<&Worktree>) -> TerminalLaunch {
        let (cwd, shell) = worktree
            .map(|worktree| {
                let root = worktree.root().to_path_buf();
                match worktree.host().terminal_launch(&root) {
                    // launch is returned by the default shell specification (§W4) of Windows.
                    // If you do not pass cwd, it will not open with project root.
                    Ok(Some(host::TerminalLaunch::Program(launch))) => {
                        (Some(root), Some((launch.program, launch.args)))
                    }
                    Ok(None) => (Some(root), None),
                    Err(error) => {
                        eprintln!("Unable to start terminal: {error:#}");
                        (None, None)
                    }
                }
            })
            .unwrap_or((None, None));
        // For development: MYCODER_TERM_ECHO="text" to display text at startup, then to shell
        // (file:line Hook for off-screen verification of link underlining M13).
        let shell = match std::env::var("MYCODER_TERM_ECHO") {
            Ok(text) if !text.is_empty() && shell.is_none() => Some((
                "/bin/sh".to_string(),
                vec!["-c".to_string(), format!("echo '{text}'; exec zsh -f")],
            )),
            _ => shell,
        };
        // For development (debug only): MYCODER_TERM_SCRIPT="<statement of sh>" to execute the statement at startup and then
        // Do not read rc Go to zsh (hook for capturing terminal drawings such as underlining, colors, links, etc. with offscreen).
        #[cfg(debug_assertions)]
        let shell = match std::env::var("MYCODER_TERM_SCRIPT") {
            Ok(script) if !script.is_empty() && shell.is_none() => Some((
                "/bin/sh".to_string(),
                vec!["-c".to_string(), format!("{script}; exec zsh -f")],
            )),
            _ => shell,
        };
        TerminalLaunch { cwd, shell }
    }

    /// Focus on the active terminal (receive keystrokes).
    pub(crate) fn focus_active_terminal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.active_session_mut()
            .terminal_dock
            .update(cx, |dock, cx| dock.focus_active(window, cx));
    }

    /// Open and close the lower dock (terminal). Generate + focus (receives key input) when opening.
    pub(crate) fn toggle_terminal(
        &mut self,
        _: &ToggleTerminal,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // In formation, there is no separate lower dock, and you can switch between the permanent lower (News/Terminal) tabs.
        // The ⌘ terminal icon on rails now has the same meaning in both modes (2026-07-27).
        if self.chrome.fleet_mode {
            let view = if self.chrome.fleet_bottom_view == FleetBottomView::Terminal {
                FleetBottomView::News
            } else {
                FleetBottomView::Terminal
            };
            self.set_fleet_bottom_view(view, cx);
            if view == FleetBottomView::Terminal {
                self.focus_active_terminal(window, cx);
            }
            return;
        }
        self.chrome.show_bottom = !self.chrome.show_bottom;
        if self.chrome.show_bottom {
            self.focus_active_terminal(window, cx);
        }
        cx.notify();
    }

    /// Close the active editor tab and move to the next one (⌘W). Notify pinned tabs without closing them (O26).
    pub(crate) fn close_active_editor(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self
            .active_session()
            .editor_area
            .tabs
            .get(self.active_session().editor_area.active_tab)
        else {
            return;
        };
        if tab.pinned {
            let color = self.accent();
            self.push_toast(
                i18n::t!("tabs.pinned_kept", "key" => keymap_core::keystroke_label("cmd-w")).into(),
                color,
                cx,
            );
            return;
        }
        self.close_tab_at(self.active_session().editor_area.active_tab, window, cx);
    }

    /// `index` Close tab. If the tab is for a terminal with a process running in the foreground, check it first (O24·
    /// `terminal_tabs`).
    pub(crate) fn close_tab_at(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.close_tabs_asking(vec![index], window, cx);
    }

    /// `index` Close the tab without checking it and move the active one next to it. Closed files go to history for ⌘⇧T
    /// Load it and send didClose to LSP. The terminal tab also closes the terminal. When you close the last one, it will be empty (the divisions will also be folded).
    pub(crate) fn close_tab_now(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if index >= self.active_session_mut().editor_area.tabs.len() {
            return;
        }
        // To close the active tab, collapse the ⌘F bar/hover (the target editor disappears).
        if index == self.active_session_mut().editor_area.active_tab {
            self.dismiss_buffer_search(cx);
            self.close_hover(cx);
        }
        let tab = self.active_session_mut().editor_area.tabs.remove(index);
        // Change reviews remain in session (shared with Fleet's Changes tab). Stop loading when closed (R02).
        if let TabContent::Review(review) = &tab.content {
            self.review_tab_closed(review, cx);
        }
        if !tab.transient {
            self.active_session_mut()
                .editor_area
                .recently_closed_files
                .push(tab.path.clone());
            // The image tab does not send didOpen, so it does not send didClose either.
            if tab.editor().is_some() {
                self.lsp_did_close(&tab.path);
            }
        }
        // Terminal tab: Remove from dock id = This tab will be the last owner and will fall down with the tab.
        // The terminal moved to the lower dock has already been removed from `detached`, so it does not stop.
        if let Some((_, session)) = tab.terminal() {
            self.active_session_mut()
                .terminal_dock
                .update(cx, |dock, cx| dock.terminate_session(session, cx));
        }
        // hot exit: Closing the tab = discarding unsaved edits (current specifications), so the snapshot will also be deleted.
        if let Some(storage) = self.persistence.storage.clone() {
            let scope = self.active_hot_exit_scope();
            let path = tab.path.clone();
            cx.background_executor()
                .spawn(async move {
                    let _ = storage.remove_hot_exit(&scope, &path);
                })
                .detach();
        }
        // Move active into the scope.
        if self.active_session_mut().editor_area.tabs.is_empty() {
            self.active_session_mut().editor_area.active_tab = 0;
            self.active_session_mut().editor_area.split_editor = None; // If there is nothing, collapse the split (comparison view) as well.
                                                                       // Even after closing the last file, the permanent Agents tab remains (switch the tab row to the Agent side).
            self.select_surface(SurfaceSelection::Agent);
            let panel = self.active_session_mut().agent_panel.clone();
            window.defer(cx, move |window, cx| {
                panel.update(cx, |panel, cx| panel.focus_composer(window, cx));
            });
        } else if index < self.active_session_mut().editor_area.active_tab {
            self.active_session_mut().editor_area.active_tab -= 1;
        } else if index == self.active_session().editor_area.active_tab {
            let area = self.editor_area_mut();
            area.active_tab = area.active_tab.min(area.tabs.len() - 1);
        }
        // Synchronize the truth sources so that the selection does not continue to point to the next subscript even if you close it in another tab.
        // Agents When the side is selected, leave it as is (just close the file on the back).
        if !self.active_session_mut().editor_area.tabs.is_empty()
            && !self.selected_surface().is_agent()
        {
            self.select_surface(SurfaceSelection::Editor);
        }
        // Focus on new active tab + reflect diagnosis.
        if let Some(tab) = self
            .active_session()
            .editor_area
            .tabs
            .get(self.active_session().editor_area.active_tab)
        {
            if let Some(editor) = tab.editor().cloned() {
                let handle = editor.read(cx).focus_handle(cx);
                window.focus(&handle, cx);
            } else {
                let handle = tab.focus_handle(cx);
                window.focus(&handle, cx);
            }
        }
        let selected = self
            .active_session()
            .editor_area
            .tabs
            .get(self.active_session().editor_area.active_tab)
            .map(|tab| tab.path.clone());
        let active = self.project_sessions.active;
        if let Some(slot) = self.project_sessions.slot_mut(active) {
            slot.explorer.selected = selected;
        }
        self.sync_active_slot();
        self.push_active_diagnostics(cx);
        self.refresh_git_status(cx);
        self.save_state(cx);
        cx.notify();
    }

    /// Close all but `index` (tab menu). Leave the pins (O26). close from behind
    /// Avoid misaligned subscripts.
    pub(crate) fn close_other_tabs(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if index >= self.active_session_mut().editor_area.tabs.len() {
            return;
        }
        let targets: Vec<usize> = (0..self.active_session_mut().editor_area.tabs.len())
            .filter(|target| {
                *target != index && !self.active_session_mut().editor_area.tabs[*target].pinned
            })
            .collect();
        self.close_tabs_asking(targets, window, cx);
    }

    /// Close all tabs to the right of `index` (tab menu). Leave the pins (O26).
    pub(crate) fn close_tabs_to_right(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if index >= self.active_session_mut().editor_area.tabs.len() {
            return;
        }
        let targets: Vec<usize> = ((index + 1)..self.active_session_mut().editor_area.tabs.len())
            .filter(|target| !self.active_session_mut().editor_area.tabs[*target].pinned)
            .collect();
        self.close_tabs_asking(targets, window, cx);
    }

    /// Activate the `index`th tab (tab click, ⌘{ / ⌘}, duplicate open).
    pub(crate) fn select_tab(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        if index >= self.active_session_mut().editor_area.tabs.len() {
            return;
        }
        // If you want to move to another tab, collapse the ⌘F bar/hover (state for each editor).
        if index != self.active_session_mut().editor_area.active_tab {
            self.dismiss_buffer_search(cx);
            self.close_hover(cx);
        }
        let Some((handle, path, editor, terminal, transient)) = self
            .active_session_mut()
            .editor_area
            .tabs
            .get(index)
            .map(|tab| {
                (
                    tab.focus_handle(cx),
                    tab.path.clone(),
                    tab.editor().cloned(),
                    tab.is_terminal(),
                    tab.transient,
                )
            })
        else {
            return;
        };
        // Moved to file tab = Agents Leaves permanent tab. Since the subscript is active_tab,
        // After matching them here, update the surface selection with this one line.
        self.active_session_mut().editor_area.active_tab = index;
        self.select_surface(SurfaceSelection::Editor);
        // Count the collision marks in the editor you moved to (O19, E05, and immediately display the obi).
        if let Some(editor) = editor.as_ref() {
            self.refresh_conflicts(editor, cx);
        }
        window.focus(&handle, cx);
        let active = self.project_sessions.active;
        let file_position = self.file_position_of_tab(index);
        if let Some(slot) = self.project_sessions.slot_mut(active) {
            if !terminal {
                slot.explorer.note_opened(&path); // ⌘Go to the top of "Recently opened" for P (D19)
                slot.explorer.selected = Some(path.clone());
            }
            // Not the position in the tab row, but the position in the file list (not counting terminal tabs - O24).
            slot.active_file = file_position;
        }
        // A server is not necessarily started when a tab is opened: restored and already-open
        // tabs only come through here. Ensure it before LSP-driven actions are used.
        let has_language_server = self
            .active_editor()
            .and_then(|editor| {
                editor
                    .read(cx)
                    .buffer()
                    .path()
                    .map(|path| language_server_for(path).is_some())
            })
            .unwrap_or(false);
        if has_language_server {
            self.ensure_lsp(cx);
            if self.active_session_mut().editor_area.lsp_initialized {
                self.lsp_did_open_active(cx);
            }
        }
        self.push_active_diagnostics(cx);
        // Keep the Explorer in step with the editor (tab clicks, ⌘{ / ⌘}, restored tab). Terminal and
        // transient tabs have no file in the tree; the reveal also does not steal keyboard focus.
        if !terminal && !transient {
            self.reveal_in_explorer(&path, cx);
        }
        self.save_state(cx);
        cx.notify();
    }

    /// Move tab from `from` to `to` (drag reordering; active continues to point to the same tab).
    /// Do not cross the pinning divider (Pinned tabs are inside the pinned tabs, other tabs are placed outside of the pinned tabs, O26).
    pub(crate) fn move_tab(&mut self, from: usize, to: usize, cx: &mut Context<Self>) {
        let count = self.active_session_mut().editor_area.tabs.len();
        if from >= count || to >= count || from == to {
            return;
        }
        let to = self.clamp_tab_move(from, to);
        self.reorder_tab(from, to);
        self.sync_active_slot();
        self.save_state(cx);
        cx.notify();
    }

    /// Open and close the right split pane (⌘\). When opening, duplicate the open file in the main pane in an independent editor
    /// (Subview for comparison/reference. Integration of LSP/save is handled by the main pane = editor).
    pub(crate) fn toggle_split(
        &mut self,
        _: &SplitRight,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.active_session_mut().editor_area.split_editor.is_some() {
            self.close_split(window, cx);
            return;
        }
        // Image tabs are not subject to split duplication (does not have Buffer).
        if self.active_editor().is_none() {
            return;
        }
        let Some(path) = self.active_tab_path() else {
            return;
        };
        self.open_path_in_split(path, window, cx);
    }

    /// Drag a tab to the right and drop it (O24·C03): Arrange the files of that tab in the split pane on the right
    /// (If the split is open, override the contents/main pane tabs remain the same). Non-editor tabs
    /// (Temporary tabs for images, PDF, Web, terminal, change review, diff) cannot be arranged, so please let me know.
    pub(crate) fn split_dragged_tab(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(path) = self
            .active_session_mut()
            .editor_area
            .tabs
            .get(index)
            .filter(|tab| tab.editor().is_some() && !tab.transient)
            .map(|tab| tab.path.clone())
        else {
            let color = self.accent();
            self.push_toast(i18n::t!("tabs.split_needs_file").into(), color, cx);
            return;
        };
        self.active_session_mut().editor_area.split_editor = None;
        self.open_path_in_split(path, window, cx);
    }

    /// Read `path` and open it in the right split pane.
    fn open_path_in_split(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let Some(worktree) = self.active_worktree() else {
            return;
        };
        match Buffer::from_host(worktree.host().clone(), &path) {
            Ok(buffer) => self.open_split_editor(buffer, window, cx),
            Err(error) => eprintln!("Unable to open split pane: {error:#}"),
        }
    }

    /// Open and focus the right split pane in the buffer that has been read (second half of `toggle_split`).
    fn open_split_editor(&mut self, buffer: Buffer, window: &mut Window, cx: &mut Context<Self>) {
        let theme = self.theme.clone();
        let accent = self
            .active_slot()
            .map(|slot| slot.color)
            .unwrap_or_else(|| project_color(0));
        let split = cx.new(|cx| EditorView::new(buffer, theme, accent, cx));
        let handle = split.read(cx).focus_handle(cx);
        window.focus(&handle, cx);
        self.active_session_mut().editor_area.split_editor = Some(split);
        cx.notify();
    }

    pub(crate) fn close_split(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // Cancels unfinished divisions (does not open after closing).
        self.active_session_mut().editor_area.split_generation = self
            .active_session_mut()
            .editor_area
            .split_generation
            .wrapping_add(1);
        if self
            .active_session_mut()
            .editor_area
            .split_editor
            .take()
            .is_none()
        {
            return;
        }
        if let Some(editor) = self.active_editor() {
            let handle = editor.read(cx).focus_handle(cx);
            window.focus(&handle, cx);
        }
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// O24·C03: Drag a tab to the right and drop it to arrange the files in the right split pane (main pane
    /// Tabs and selections remain as they are (if open, override). Notify tabs that are not files without arranging them.
    #[gpui::test]
    fn a_dragged_tab_opens_on_the_right(cx: &mut gpui::TestAppContext) {
        let root = std::env::temp_dir().join(format!("mycoder_split_drop_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let settings_path = root.join("settings.json");
        std::fs::write(
            &settings_path,
            r#"{"onboarded":true,"agent_prewarm":false}"#,
        )
        .unwrap();
        std::fs::write(root.join("a.txt"), "alpha\n").unwrap();
        std::fs::write(root.join("b.txt"), "beta\n").unwrap();
        cx.update(|cx| settings::init(Some(settings_path), None, cx));
        let (workspace, cx) = cx.add_window_view(|_window, cx| {
            Workspace::new(vec![root.clone()], Theme::dark(), None, cx)
        });
        workspace.update_in(cx, |workspace, window, cx| {
            for session in workspace.project_sessions.sessions_mut() {
                session._watch = None;
                session._watch_pump = None;
            }
            workspace.open_file_sync(root.join("a.txt"), window, cx);
            workspace.open_file_sync(root.join("b.txt"), window, cx);
            assert_eq!(workspace.active_session_mut().editor_area.active_tab, 1);
            let split_text = |workspace: &Workspace, cx: &App| {
                workspace
                    .active_session()
                    .editor_area
                    .split_editor
                    .as_ref()
                    .map(|split| split.read(cx).plain_text())
            };

            workspace.split_dragged_tab(0, window, cx);
            assert_eq!(split_text(workspace, cx).as_deref(), Some("alpha\n"));
            assert_eq!(
                workspace.active_session_mut().editor_area.tabs.len(),
                2,
                "The tabs in the main pane remain the same."
            );
            assert_eq!(workspace.active_session_mut().editor_area.active_tab, 1);

            workspace.split_dragged_tab(1, window, cx);
            assert_eq!(
                split_text(workspace, cx).as_deref(),
                Some("beta\n"),
                "overrideru"
            );

            workspace
                .active_session_mut()
                .terminal_dock
                .update(cx, |dock, _cx| dock.use_test_terminals());
            workspace.new_terminal_tab(&NewTerminalTab, window, cx);
            workspace.split_dragged_tab(2, window, cx);
            assert_eq!(split_text(workspace, cx).as_deref(), Some("beta\n"));
            assert!(workspace
                .notifications
                .toasts
                .iter()
                .any(|toast| toast.text.as_ref() == i18n::t!("tabs.split_needs_file")));
        });
        let _ = std::fs::remove_dir_all(&root);
    }
}
