use crate::workspace::*;

impl Workspace {
    // ── Pseudo tear-off (M13): Drag and drop a rail item outside the window → new window at that location ──
    //
    // A real tear-off (Chrome-style where a window follows while dragging) is a cross-window on gpui.
    // Not adopted because there is no drag and it is fork class. The pressed window cannot be moved with the mouse while dragging.
    // Continue capturing = Use mouse-up released outside the frame to reach this window.

    /// root on_mouse_move. If the threshold (24px) is exceeded, it will be promoted to "drug with intent."
    pub(crate) fn on_rail_drag_move(
        &mut self,
        event: &MouseMoveEvent,
        _: &mut Window,
        _cx: &mut Context<Self>,
    ) {
        if let Some((_, start, moved)) = &mut self.chrome.rail_drag {
            if !*moved {
                let dx = f32::from(event.position.x - start.x).abs();
                let dy = f32::from(event.position.y - start.y).abs();
                if dx > 24.0 || dy > 24.0 {
                    *moved = true;
                }
            }
        }
    }

    /// root on_mouse_up. Dragged + released outside viewport → tear-off.
    pub(crate) fn on_rail_drag_end(
        &mut self,
        event: &MouseUpEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((index, _start, moved)) = self.chrome.rail_drag.take() else {
            return;
        };
        let viewport = window.viewport_size();
        let outside = event.position.x < px(0.)
            || event.position.y < px(0.)
            || event.position.x > viewport.width
            || event.position.y > viewport.height;
        if moved && outside {
            self.tear_off_rail_item(index, event.position, window, cx);
        }
    }

    /// Open the corresponding project in a new window at the drop location and remove it from the rail (do not remove it if it is the last one).
    pub(crate) fn tear_off_rail_item(
        &mut self,
        index: usize,
        release: Point<gpui::Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(slot) = self.project_sessions.projects.get(index) else {
            return;
        };
        let path = slot.worktree.root().to_path_buf();
        let host = slot.worktree.host().clone();
        // Screen coordinates = window origin + window coordinates (move back a little so that the titlebar of the new window is at the grabbed position).
        let frame = window.bounds();
        let origin = point(
            frame.origin.x + release.x - px(80.),
            frame.origin.y + release.y - px(20.),
        );
        let source = ProjectSource::new(host, path);
        self.open_source_as_window_at(source, Some(origin), cx);
        if self.project_sessions.projects.len() > 1 {
            self.remove_project_slot(index, window, cx);
        }
    }

    pub(crate) fn apply_project_color(
        &mut self,
        project_index: usize,
        color: Hsla,
        hex: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.close_color_picker(window, cx);
        let Some(slot) = self.project_sessions.projects.get_mut(project_index) else {
            return;
        };
        slot.color = color;
        // Also write to `.mycoder/settings.json` (repository sharing/team friendly). Also burn to local DB below
        // (restored on reboot).
        slot.identity_color = Some(color);
        let settings_path = slot.worktree.root().join(".mycoder/settings.json");
        let result = settings_core::persist_user_value(
            &settings_path,
            "color",
            serde_json::Value::String(hex.to_string()),
        );
        if let Err(error) = &result {
            eprintln!("Failed to save color to .mycoder: {error:#}");
        }
        self.report_settings_save(result, cx);
        self.persist_project_color(project_index);
        // The frame and caret in the search field of the terminal are also the same color (only for the terminal of that project).
        if let Some(session) = self.project_sessions.session(project_index) {
            for dock in [session.terminal_dock.clone(), session.tests_dock.clone()] {
                dock.update(cx, |dock, cx| dock.set_accent(color, cx));
            }
        }
        // If active, spreads to accents such as caret of all panes (tab + split).
        // Since the rail/tab reads slot.color when rendering, follow it with notify (only the caret requires explicit propagation).
        if project_index == self.project_sessions.active {
            let session = self.active_session();
            let editors: Vec<Entity<EditorView>> = session
                .editor_area
                .tabs
                .iter()
                .filter_map(|tab| tab.editor().cloned())
                .chain(session.editor_area.split_editor.clone())
                .chain(std::iter::once(session.git_panel.read(cx).message.clone()))
                .collect();
            for editor in editors {
                editor.update(cx, |view, cx| view.set_accent(color, cx));
            }
        }
        cx.notify();
    }

    /// Open the color picker (right-click position or anchor position when keyboard is activated). Focus on hex input.
    pub(crate) fn open_color_picker(
        &mut self,
        project_index: usize,
        position: Point<gpui::Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        self.overlays.color_picker = Some(ColorPickerState {
            project_index,
            position,
            hex: String::new(),
            focus,
        });
        cx.notify();
    }

    /// Closes the color picker and returns focus to the active editor (same type as rename).
    pub(crate) fn close_color_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.overlays.color_picker.take().is_some() {
            if let Some(editor) = self.active_editor() {
                let handle = editor.read(cx).focus_handle(cx);
                window.focus(&handle, cx);
            }
            cx.notify();
        }
    }

    /// ⌘K⌘C / Open the active project's color picker from the command palette.
    /// Since there is no mouse position, anchor to the active rail item position (pt_2 8px + index*38).
    pub(crate) fn open_project_color(
        &mut self,
        _: &ProjectColor,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let anchor = gpui::point(
            px(RAIL_WIDTH),
            px(8. + self.project_sessions.active as f32 * 38. + 4.),
        );
        self.open_color_picker(self.project_sessions.active, anchor, window, cx);
    }

    /// Color picker hex input key handling (isomorphic to rename + hex filter).
    pub(crate) fn on_color_key_down(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event.keystroke.key.as_str() {
            "escape" => self.close_color_picker(window, cx),
            "enter" => {
                let Some(state) = self.overlays.color_picker.as_ref() else {
                    return;
                };
                let project_index = state.project_index;
                let candidate = format!("#{}", state.hex);
                // Only applied when 6 digits are present (parse_hex_color requires len==6). Ignore unfinished or incorrect information.
                if let Some(color) = parse_hex_color(&candidate) {
                    self.apply_project_color(project_index, color, &candidate, window, cx);
                }
            }
            "backspace" => {
                if let Some(state) = self.overlays.color_picker.as_mut() {
                    state.hex.pop();
                    cx.notify();
                }
            }
            _ => {
                let modifiers = event.keystroke.modifiers;
                if modifiers.platform || modifiers.control || modifiers.function {
                    return;
                }
                let Some(text) = &event.keystroke.key_char else {
                    return;
                };
                if let Some(state) = self.overlays.color_picker.as_mut() {
                    // Up to 6 hexadecimal digits (`#` is output as a label, so do not import it).
                    for ch in text.chars().filter(|ch| ch.is_ascii_hexdigit()) {
                        if state.hex.len() >= 6 {
                            break;
                        }
                        state.hex.push(ch);
                    }
                    cx.notify();
                }
            }
        }
    }

    /// Color picker (selected swatches for identification + arbitrary hex input/M12-11 / Peacock extension).
    pub(crate) fn render_color_picker(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let state = self.overlays.color_picker.as_ref()?;
        let project_index = state.project_index;
        let position = state.position;
        let theme = self.theme.clone();
        // Use the current color of the target project as the caret color of the hex input (context hint).
        let anchor_color = self
            .project_sessions
            .projects
            .get(project_index)
            .map(|slot| slot.color)
            .unwrap_or_else(|| self.accent());
        let hex_display: SharedString = SharedString::from(state.hex.clone());
        let hex_empty = state.hex.is_empty();
        Some(
            div()
                .absolute()
                .inset_0()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, window, cx| this.close_color_picker(window, cx)),
                )
                .child(
                    div()
                        .absolute()
                        .left(position.x + px(8.))
                        .top(position.y)
                        .w(px(168.))
                        .flex()
                        .flex_col()
                        .gap(px(8.))
                        .p(px(8.))
                        .bg(theme.bg2)
                        .border_1()
                        .border_color(theme.border)
                        .rounded(px(8.))
                        .shadow(vec![gpui::BoxShadow::new(
                            px(0.),
                            px(6.),
                            gpui::hsla(0., 0., 0., 0.4),
                        )
                        .blur_radius(px(16.))])
                        .track_focus(&state.focus)
                        .on_key_down(cx.listener(Self::on_color_key_down))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .child(div().flex().flex_wrap().gap(px(6.)).children(
                            theme_core::IDENTITY_PALETTE_HEXES.iter().enumerate().map(
                                |(swatch_index, &value)| {
                                    let hex = format!("#{value:06x}");
                                    let color = parse_hex_color(&hex)
                                        .unwrap_or_else(|| project_color(swatch_index));
                                    div()
                                        .id(("color-swatch", swatch_index))
                                        .size(px(22.))
                                        .rounded(px(6.))
                                        .bg(color)
                                        .cursor_pointer()
                                        .hover(|style| style.border_2().border_color(gpui::white()))
                                        .on_mouse_down(
                                            MouseButton::Left,
                                            cx.listener(move |this, _, window, cx| {
                                                this.apply_project_color(
                                                    project_index,
                                                    color,
                                                    &hex,
                                                    window,
                                                    cx,
                                                )
                                            }),
                                        )
                                },
                            ),
                        ))
                        .child(
                            // Optional hex input line (escape hatch that allows colors outside the allowed list; UI-SPEC §1.2).
                            div()
                                .flex()
                                .items_center()
                                .gap(px(4.))
                                .h(px(24.))
                                .px(px(6.))
                                .bg(theme.bg1)
                                .border_1()
                                .border_color(theme.border)
                                .rounded(px(6.))
                                .text_size(px(12.))
                                .text_color(theme.fg0)
                                .child(
                                    div()
                                        .flex_none()
                                        .text_color(theme.fg2)
                                        .child(SharedString::from("#")),
                                )
                                .child(
                                    div()
                                        .flex_1()
                                        .overflow_hidden()
                                        .whitespace_nowrap()
                                        .when(hex_empty, |element| element.text_color(theme.fg2))
                                        .child(if hex_empty {
                                            SharedString::from(i18n::t!("color.hex_placeholder"))
                                        } else {
                                            hex_display
                                        }),
                                )
                                .child(div().flex_none().w(px(1.5)).h(px(12.)).bg(anchor_color)),
                        ),
                )
                .into_any_element(),
        )
    }

    /// Right-click menu for rail items (M10-2). Color swatch + new window / removed from rail /
    /// (For worktree tab) Delete worktree/branch. Destructive operations are double-checked.
    /// Copy characters from the rails menu (path, branch name, O21). Close it and reveal what you photographed.
    pub(crate) fn copy_from_rail_menu(&mut self, text: String, cx: &mut Context<Self>) {
        cx.write_to_clipboard(ClipboardItem::new_string(text.clone()));
        self.close_rail_menu(cx);
        let color = self.accent();
        self.push_toast(i18n::t!("rail.copied", "text" => text).into(), color, cx);
    }

    pub(crate) fn render_rail_menu(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let menu = self.overlays.rail_menu.as_ref()?;
        let index = menu.project_index;
        let position = menu.position;
        let theme = self.theme.clone();
        let slot = self.project_sessions.projects.get(index)?;
        let is_worktree = slot.worktree_branch.is_some();
        let slot_root = slot.worktree.root().to_path_buf();
        let branch = slot.branch.clone().or_else(|| slot.worktree_branch.clone());
        // If it is a Task (not an integration destination/there is a branch), you can cut the child Task from there (O21/A07).
        let can_branch_task = !slot.task_space.is_integration() && branch.is_some();
        let (bg2, bg3, border, fg0, fg1, fg2, err) = (
            theme.bg2,
            theme.bg3,
            theme.border,
            theme.fg0,
            theme.fg1,
            theme.fg2,
            theme.err,
        );

        // Regular menu line (icon + label). danger=true is a deletion type (hover is red, armed is a confirmation text).
        let make_row = move |row_id: &'static str,
                             icon: &'static str,
                             label: SharedString,
                             danger: bool,
                             armed: bool| {
            let base = if armed { err } else { fg1 };
            div()
                .id(row_id)
                .flex()
                .items_center()
                .gap(px(8.))
                .px(px(8.))
                .py(px(5.))
                .rounded(px(5.))
                .text_size(px(12.))
                .text_color(base)
                .cursor_pointer()
                .hover(move |style| {
                    if danger {
                        style.bg(bg3).text_color(err)
                    } else {
                        style.bg(bg3).text_color(fg0)
                    }
                })
                .child(
                    div()
                        .w(px(14.))
                        .flex_none()
                        .text_color(if armed { err } else { fg2 })
                        .child(icon),
                )
                .child(
                    div()
                        .flex_1()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .child(label),
                )
        };

        let mut menu_box = div()
            .absolute()
            .left(position.x + px(8.))
            .top(position.y)
            .w(px(228.))
            .flex()
            .flex_col()
            .gap(px(2.))
            .p(px(4.))
            .bg(bg2)
            .border_1()
            .border_color(border)
            .rounded(px(8.))
            .shadow(vec![gpui::BoxShadow::new(
                px(0.),
                px(6.),
                gpui::hsla(0., 0., 0., 0.4),
            )
            .blur_radius(px(16.))])
            // Clicks inside the menu are not transmitted to the backdrop behind it (prevents closing/accidental explosion).
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
            // Color swatch column (fast color change; hexes outside the allowed list go to "Other colors...").
            .child(div().flex().flex_wrap().gap(px(5.)).p(px(4.)).children(
                theme_core::IDENTITY_PALETTE_HEXES.iter().enumerate().map(
                    |(swatch_index, &value)| {
                        let hex = format!("#{value:06x}");
                        let color =
                            parse_hex_color(&hex).unwrap_or_else(|| project_color(swatch_index));
                        div()
                            .id(("rail-swatch", swatch_index))
                            .size(px(20.))
                            .rounded(px(6.))
                            .bg(color)
                            .cursor_pointer()
                            .hover(|style| style.border_2().border_color(gpui::white()))
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |this, _, window, cx| {
                                    this.apply_project_color(index, color, &hex, window, cx);
                                    this.close_rail_menu(cx);
                                }),
                            )
                    },
                ),
            ))
            // "Other colors..." = Go to full color picker with hex input (escape hatch).
            .child(
                make_row(
                    "rail-more-colors",
                    "🎨",
                    SharedString::from(i18n::t!("rail.menu_more_colors")),
                    false,
                    false,
                )
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, window, cx| {
                        this.close_rail_menu(cx);
                        this.open_color_picker(index, position, window, cx);
                    }),
                ),
            )
            .child(div().h(px(1.)).bg(border).my(px(2.)))
            // Open in a new window (downgrades old/default behavior to explicit operation).
            .child({
                let path = slot_root.clone();
                make_row(
                    "rail-new-window",
                    "⧉",
                    SharedString::from(i18n::t!("rail.menu_new_window")),
                    false,
                    false,
                )
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, _window, cx| {
                        this.close_rail_menu(cx);
                        this.open_folder_as_window(path.clone(), cx);
                    }),
                )
            })
            // Details (O21/A12): Branch, starting point, location, time of creation, thread, and last request in one sheet.
            .child(
                make_row(
                    "rail-details",
                    "ⓘ",
                    SharedString::from(i18n::t!("rail.menu_details")),
                    false,
                    false,
                )
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, _window, cx| this.show_task_details(index, cx)),
                ),
            )
            // New Task (O21, A07) from this Task: Put the branch of this Task as the starting point and open + Task.
            // The created Task will appear below this Task in the sidebar.
            .when(can_branch_task, |menu| {
                menu.child(
                    make_row(
                        "rail-new-child-task",
                        "↳",
                        SharedString::from(i18n::t!("rail.menu_new_child_task")),
                        false,
                        false,
                    )
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, window, cx| {
                            this.close_rail_menu(cx);
                            this.open_new_task_from(index, window, cx);
                        }),
                    ),
                )
            })
            // Copy path/branch name (move O21/Task to terminal or another tool).
            .child({
                let text = slot_root.display().to_string();
                make_row(
                    "rail-copy-path",
                    "📋",
                    SharedString::from(i18n::t!("rail.menu_copy_path")),
                    false,
                    false,
                )
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, _window, cx| {
                        this.copy_from_rail_menu(text.clone(), cx);
                    }),
                )
            })
            .when_some(branch, |menu, branch| {
                menu.child(
                    make_row(
                        "rail-copy-branch",
                        "⎇",
                        SharedString::from(i18n::t!("rail.menu_copy_branch")),
                        false,
                        false,
                    )
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, _window, cx| {
                            this.copy_from_rail_menu(branch.clone(), cx);
                        }),
                    ),
                )
            })
            .child(div().h(px(1.)).bg(border).my(px(2.)))
            // Remove from the rail (safety = disk intact. Erase only the display).
            .child(
                make_row(
                    "rail-remove",
                    "✕",
                    SharedString::from(i18n::t!("rail.menu_remove")),
                    false,
                    false,
                )
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, window, cx| {
                        this.remove_project_slot(index, window, cx)
                    }),
                ),
            );

        // Worktree tab only: Delete worktree / Delete branch along with worktree.
        // Confirmation has been unified into a dialog that counts and shows "what you have to lose" (2026-07-27).
        // Old: Double confirmation that forces you to press the same line again — obsolete as it adds no meaningful information.
        if is_worktree {
            menu_box = menu_box.child(
                make_row(
                    "rail-remove-worktree",
                    "🗂",
                    SharedString::from(i18n::t!("rail.menu_remove_worktree")),
                    true,
                    false,
                )
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, window, cx| {
                        this.request_worktree_delete(index, false, window, cx);
                    }),
                ),
            );
            menu_box = menu_box.child(
                make_row(
                    "rail-delete-branch",
                    "🗑",
                    SharedString::from(i18n::t!("rail.menu_delete_branch")),
                    true,
                    false,
                )
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, window, cx| {
                        this.request_worktree_delete(index, true, window, cx);
                    }),
                ),
            );
        }

        Some(
            div()
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, _window, cx| this.close_rail_menu(cx)),
                )
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(|this, _, _window, cx| this.close_rail_menu(cx)),
                )
                .child(menu_box)
                .into_any_element(),
        )
    }

    // ── Agent panel cooperation (toast, color link, live broadcast, M12-3/4/5) ──
}

#[cfg(test)]
mod tests {
    use super::*;

    /// "Copy path" and "Copy branch name" (O21) in the rail menu: Copy, close, and show what was copied.
    #[gpui::test]
    fn copying_from_the_rail_menu_fills_the_clipboard(cx: &mut gpui::TestAppContext) {
        let root = std::env::temp_dir().join(format!("mycoder_rail_copy_{}", std::process::id()));
        std::fs::remove_dir_all(&root).ok();
        let project = root.join("project");
        std::fs::create_dir_all(&project).expect("You can create a working folder");
        let settings_path = root.join("settings.json");
        std::fs::write(
            &settings_path,
            r#"{"onboarded":true,"agent_prewarm":false}"#,
        )
        .expect("Can write settings");
        cx.update(|cx| settings::init(Some(settings_path), None, cx));
        let (workspace, cx) = cx.add_window_view(|_window, cx| {
            Workspace::new(vec![project.clone()], Theme::dark(), None, cx)
        });
        workspace.update_in(cx, |workspace, _window, cx| {
            for session in workspace.project_sessions.sessions_mut() {
                session._watch = None;
                session._watch_pump = None;
            }
            workspace.open_rail_menu(0, gpui::point(px(10.), px(10.)), cx);
            workspace.copy_from_rail_menu(project.display().to_string(), cx);
            assert!(
                workspace.overlays.rail_menu.is_none(),
                "Close after photographing"
            );
            let toast = workspace
                .notifications
                .toasts
                .last()
                .map(|toast| toast.text.to_string())
                .unwrap_or_default();
            assert!(
                toast.contains(&project.display().to_string()),
                "\u{4f55}\u{3092}\u{5199}\u{3057}\u{305f}\u{304b}\u{3092}\u{51fa}\u{3059}: {toast}"
            );
        });
        assert_eq!(
            cx.read_from_clipboard()
                .and_then(|item| item.text())
                .as_deref(),
            Some(project.display().to_string().as_str())
        );
        std::fs::remove_dir_all(&root).ok();
    }

    /// The destination of the line selected with ⌘O will be highlighted by the frame of the rail (requested by the person / 2026-10-01): Only while it is open.
    /// It comes with filtering and ↑↓ - Even if the worktree line arrives in the background, it does not move from the selected item -
    /// The worktree line is a frame for the projects lined up below it, and the Task line is a frame for the integration target of the same repository.
    #[gpui::test]
    fn the_rail_lights_the_project_chosen_in_the_switcher(cx: &mut gpui::TestAppContext) {
        let root =
            std::env::temp_dir().join(format!("mycoder_rail_switcher_{}", std::process::id()));
        std::fs::remove_dir_all(&root).ok();
        let projects: Vec<PathBuf> = ["alpha", "beta", "gamma"]
            .iter()
            .map(|name| root.join(name))
            .collect();
        for project in &projects {
            std::fs::create_dir_all(project).expect("You can create a working folder");
        }
        let settings_path = root.join("settings.json");
        std::fs::write(
            &settings_path,
            r#"{"onboarded":true,"agent_prewarm":false}"#,
        )
        .expect("Can write settings");
        cx.update(|cx| {
            settings::init(Some(settings_path), None, cx);
            // ↑↓, esc arrives as a bunch of input fields (Editor context) (default keymap same as production).
            let bindings = keymap_core::load_bindings(keymap_core::DEFAULT_KEYMAP_JSON, cx)
                .expect("Default keymap can be loaded");
            cx.bind_keys(bindings);
        });
        let (workspace, cx) = cx.add_window_view(|_window, cx| {
            Workspace::new(projects.clone(), Theme::dark(), None, cx)
        });
        let lit = |cx: &mut gpui::VisualTestContext| {
            workspace.read_with(cx, |workspace, cx| workspace.switcher_rail_slots(cx))
        };
        let set_query = |query: &str, cx: &mut gpui::VisualTestContext| {
            workspace.update(cx, |workspace, cx| {
                let picker = workspace.overlays.picker.clone().expect("⌘O is open");
                picker.update(cx, |picker, cx| picker.set_query(query, cx));
            })
        };
        workspace.update_in(cx, |workspace, _window, _cx| {
            for session in workspace.project_sessions.sessions_mut() {
                session._watch = None;
                session._watch_pump = None;
            }
        });
        assert!(lit(cx).is_empty(), "It won't light up until you open ⌘O");

        workspace.update_in(cx, |workspace, window, cx| {
            workspace.open_project_switcher(&ProjectSwitcher, window, cx)
        });
        cx.run_until_parked(); // Run up to the background worktree collection (0 lines since it is not git)
        assert_eq!(lit(cx), vec![0], "First candidate when opened");
        cx.simulate_keystrokes("down");
        assert_eq!(lit(cx), vec![1], "It comes with ↓");

        // Even if the worktree line is inserted under alpha in the background, it does not move from the selected beta.
        let feature = root.join("alpha-feature");
        workspace.update(cx, |workspace, cx| {
            let collected = vec![(
                0,
                vec![(
                    project::GitWorktree {
                        path: feature.clone(),
                        branch: Some("feature".to_string()),
                    },
                    project::WorktreeStatus::default(),
                )],
            )];
            let (items, rows) = workspace.build_switcher_items(&collected, cx);
            workspace.active_session_mut().picker_worktree_rows = rows;
            let picker = workspace.overlays.picker.clone().expect("⌘O is open");
            picker.update(cx, |picker, cx| picker.set_items(items, cx));
        });
        assert_eq!(
            lit(cx),
            vec![1],
            "Remains selected even if rows are inserted"
        );

        set_query("gam", cx);
        assert_eq!(lit(cx), vec![2], "It comes at the beginning of filters");
        set_query("feature", cx);
        assert_eq!(
            lit(cx),
            vec![0],
            "\u{958b}\u{3044}\u{3066}\u{3044}\u{306a}\u{3044} worktree \u{306e}\u{884c}\u{306f}\u{3001}\u{305d}\u{306e}\u{4e0b}\u{306b}\u{4e26}\u{3076}\u{30d7}\u{30ed}\u{30b8}\u{30a7}\u{30af}\u{30c8}\u{306e}\u{67a0}"
        );

        // Make gamma a Task in alpha's repository (there is no Task frame on the rails).
        workspace.update(cx, |workspace, _cx| {
            let repository = "repository-alpha".to_string();
            workspace.project_sessions.projects[0]
                .task_space
                .repository_id = repository.clone();
            let gamma = &mut workspace.project_sessions.projects[2].task_space;
            gamma.kind = SpaceKind::Task;
            gamma.repository_id = repository;
        });
        set_query("gam", cx);
        assert_eq!(
            lit(cx),
            vec![0],
            "Task row is a frame for integrating the same repository"
        );

        cx.simulate_keystrokes("escape");
        assert!(lit(cx).is_empty(), "It disappears when you close it.");
        std::fs::remove_dir_all(&root).ok();
    }
    /// Input field for "+"/"Open recently used items..." (Requested by the person / 2026-10-19): When opened, the focus is on the input field.
    /// Yes, narrow down the search from both the name and path using the typed characters. Select with ↓, confirm with ⏎, and close with esc.
    #[gpui::test]
    fn the_launcher_filters_recent_projects_as_you_type(cx: &mut gpui::TestAppContext) {
        let root =
            std::env::temp_dir().join(format!("mycoder_rail_launcher_{}", std::process::id()));
        std::fs::remove_dir_all(&root).ok();
        let project = root.join("current");
        std::fs::create_dir_all(&project).expect("You can create a working folder");
        let settings_path = root.join("settings.json");
        std::fs::write(
            &settings_path,
            r#"{"onboarded":true,"agent_prewarm":false}"#,
        )
        .expect("Can write settings");
        cx.update(|cx| {
            settings::init(Some(settings_path), None, cx);
            let bindings = keymap_core::load_bindings(keymap_core::DEFAULT_KEYMAP_JSON, cx)
                .expect("Default keymap can be loaded");
            cx.bind_keys(bindings);
        });
        let (workspace, cx) = cx.add_window_view(|_window, cx| {
            Workspace::new(vec![project.clone()], Theme::dark(), None, cx)
        });
        workspace.update_in(cx, |workspace, _window, _cx| {
            for session in workspace.project_sessions.sessions_mut() {
                session._watch = None;
                session._watch_pump = None;
            }
        });
        // Latest 3 (direct rows instead of storage).
        let recents = [
            ("mycoder", "/Users/me/Work/mycoder"),
            ("api", "/Users/me/Work/mycoder-api"),
            ("notes", "/Users/me/Documents/notes"),
        ];
        workspace.update_in(cx, |workspace, window, cx| {
            let items = recents
                .iter()
                .enumerate()
                .map(|(id, (name, path))| {
                    PickerItem::new(id, *name)
                        .with_detail(*path)
                        .with_match_detail()
                })
                .collect();
            workspace.active_session_mut().picker_open_rows = recents
                .iter()
                .map(|(_, path)| OpenRow::RecentLocal(PathBuf::from(path)))
                .collect();
            workspace.open_picker(PickerMode::OpenLauncher, String::new(), items, window, cx);
        });
        let matched = |cx: &mut gpui::VisualTestContext| {
            workspace.read_with(cx, |workspace, cx| {
                let picker = workspace.overlays.picker.clone().expect("Launcher is open");
                picker.read(cx).matched_ids()
            })
        };
        let selected = |cx: &mut gpui::VisualTestContext| {
            workspace.read_with(cx, |workspace, cx| {
                let picker = workspace.overlays.picker.clone().expect("Launcher is open");
                picker.read(cx).selected_id()
            })
        };
        let input_focused = workspace.update_in(cx, |workspace, window, cx| {
            let input = workspace
                .overlays
                .picker_input
                .clone()
                .expect("There is an input field");
            input.read(cx).focus_handle(cx).is_focused(window)
        });
        assert!(input_focused, "You can hit from the moment it opens.");

        cx.simulate_input("myc");
        cx.run_until_parked();
        assert_eq!(
            matched(cx),
            vec![0, 1],
            "\u{540d}\u{524d}\u{306e}\u{4e00}\u{81f4}\u{304c}\u{4e0a}\u{30fb}\u{30d1}\u{30b9}\u{3060}\u{3051}\u{306e}\u{4e00}\u{81f4}\u{304c}\u{4e0b}"
        );
        cx.simulate_input("oder-");
        cx.run_until_parked();
        assert_eq!(
            matched(cx),
            vec![1],
            "You can narrow it down even in the middle of a pass."
        );
        cx.simulate_keystrokes("backspace backspace backspace backspace backspace");
        cx.run_until_parked();
        assert_eq!(
            matched(cx),
            vec![0, 1],
            "If you delete it, it will come back"
        );

        cx.simulate_keystrokes("down");
        assert_eq!(
            selected(cx),
            Some(1),
            "\u{2193} \u{306f}\u{5165}\u{529b}\u{6b04}\u{306e}\u{30ad}\u{30e3}\u{30ec}\u{30c3}\u{30c8}\u{3067}\u{306f}\u{306a}\u{304f}\u{9078}\u{629e}\u{3092}\u{52d5}\u{304b}\u{3059}"
        );
        cx.simulate_keystrokes("escape");
        let open = workspace.read_with(cx, |workspace, _| workspace.overlays.picker.is_some());
        assert!(!open, "Close with esc");
        std::fs::remove_dir_all(&root).ok();
    }
}
