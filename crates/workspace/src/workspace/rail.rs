use crate::workspace::*;

use gpui::Role;

mod rail_menu;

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
        self.persist_project_color(project_index, cx);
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
                        .id("rail-color-picker")
                        .role(Role::Dialog)
                        .aria_label(i18n::t!("rail.menu_more_colors"))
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
                                        .role(Role::Button)
                                        .aria_label(hex.clone())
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
                                .id("rail-hex-input")
                                .role(Role::TextInput)
                                .aria_label(i18n::t!("color.hex_placeholder"))
                                .aria_placeholder(i18n::t!("color.hex_placeholder"))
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
        std::fs::write(&settings_path, r#"{"agent_prewarm":false}"#).expect("Can write settings");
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
        std::fs::write(&settings_path, r#"{"agent_prewarm":false}"#).expect("Can write settings");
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
        std::fs::write(&settings_path, r#"{"agent_prewarm":false}"#).expect("Can write settings");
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
