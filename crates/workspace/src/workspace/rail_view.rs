use crate::workspace::*;

impl Workspace {
    pub(crate) fn open_file_from_launcher(&mut self, cx: &mut Context<Self>) {
        let receiver = cx.prompt_for_paths(gpui::PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(SharedString::from(i18n::t!("launcher.open_file"))),
        });
        cx.spawn(async move |workspace, cx| {
            let result = receiver.await;
            let _ = workspace.update(cx, |workspace, cx| {
                if let Ok(Ok(Some(paths))) = result {
                    if let Some(path) = paths.into_iter().next() {
                        workspace.pending_navigation = Some((path, 0, 0));
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }

    pub(crate) fn rail_icon(
        &self,
        id: &'static str,
        icon: &'static str,
        tooltip: impl Into<SharedString>,
        color: Hsla,
    ) -> Stateful<Div> {
        let theme = self.theme.clone();
        div()
            .id(id)
            .size(px(30.))
            .rounded(px(8.))
            .flex()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .hover(|style| style.bg(theme.bg2))
            .child(svg().path(icon).size(px(17.)).text_color(color))
            .tooltip(Tooltip::text(tooltip, theme.clone()))
    }

    /// Keys handled while the rail has focus (bubble from the root div carrying `chrome.rail_focus`).
    /// ↑/↓ cycle through previous/next projects; Escape returns to the working surface.
    ///
    /// **Why handle this here rather than in the keymap**: gpui resolves context-less bindings as deepest, so
    /// (`Keymap::binding_enabled`), and adding bare ↑/↓ to the keymap would kill caret movement in the editor everywhere.
    /// Adding it to the Workspace context makes it shallower than the Editor context, so it loses. While focus is on the rail,
    /// the editor leaves the dispatch path, so handling it here causes no conflict (2026-09-12).
    ///
    /// ⌃⌘↑↓ (NextProject / PrevProject) stays in the keymap as before and works regardless of focus.
    pub(crate) fn on_rail_key_down(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Let modified keys pass through (do not intercept ⌃⌘↑↓ or ⌘{ / ⌘}).
        if event.keystroke.modifiers.modified() {
            return;
        }
        match event.keystroke.key.as_str() {
            "down" => self.switch_adjacent_project(1, window, cx),
            "up" => self.switch_adjacent_project(-1, window, cx),
            // Staying on the rail would block Editor-context keys, so provide a way out without
            // moving the hand back to the mouse. Destination is the workspace itself when there are no tabs — always a painted element.
            "escape" => self.focus_session_surface(false, false, window, cx),
            _ => return,
        }
        cx.stop_propagation();
    }

    /// Icons for project-owned features (search, Git, Todo, AI dock, terminal) while in Chat mode.
    /// **Keep their positions** and only dim them; clicking does nothing (Chat has no target).
    fn rail_icon_inert(&self, id: &'static str, icon: &'static str) -> impl IntoElement {
        div()
            .id(id)
            .w(px(30.))
            .h(px(30.))
            .flex()
            .items_center()
            .justify_center()
            .opacity(0.32)
            .child(
                gpui::svg()
                    .path(icon)
                    .size(px(17.))
                    .text_color(self.theme.fg2),
            )
    }

    pub(crate) fn render_rail(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme.clone();
        let active = self.project_sessions.active;
        let chat_mode = self.chat_mode();
        let accent = self.accent();
        let rail = settings::get(cx).rail; // icon visibility (reactive to settings)
        let rail_focus = self.chrome.rail_focus.clone();
        let focused_surface = theme.bg2;
        // Destinations for the row selected with ⌘O (only while open, overlays' `switcher_rail_slots`).
        let switcher_lit = self.switcher_rail_slots(cx);
        div()
            .id("rail")
            // Make the rail a real key target. Without this, the rail is not on the dispatch path and
            // `on_key_down` is never called (bare ↑/↓ cannot be received; `chrome.rail_focus`).
            .track_focus(&rail_focus)
            .flex()
            .flex_col()
            .items_center()
            .gap_2()
            .w(px(RAIL_WIDTH))
            .h_full()
            .flex_none()
            .bg(theme.bg0)
            // While focus is on the rail, raise the surface to bg2 to show that ↑/↓ target here
            // (no hue, §1.3). bg1 was too close to bg0 to be clear on real hardware, so
            // use a slightly stronger neutral surface.
            .focus(move |style| style.bg(focused_surface))
            .border_r_1()
            .border_color(theme.border)
            .pt_2()
            // Clicking anywhere on the rail (item or empty space) gives focus to the rail. The root's
            // capture listener returns to the working surface first, then this bubble listener puts it back — only a click
            // outside the rail actually leaves it. Afterwards ↑/↓ can cycle projects (user request).
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    let handle = this.chrome.rail_focus.clone();
                    window.focus(&handle, cx);
                    cx.notify();
                }),
            )
            .on_key_down(cx.listener(Self::on_rail_key_down))
            .children(
                {
                    // The rail is per project (repository). **Do not put Task worktrees on the rail**
                    // (the same repo appearing in different colors breaks the "color as orientation" idea; user feedback 2026-07-24).
                    // Tasks live in fleet mode (cell/herd), not on the rail. When the active slot is a Task,
                    // light up the Integration slot for the same repository (preserving the current project).
                    let active_slot_is_task = self
                        .project_sessions
                        .projects
                        .get(active)
                        .is_some_and(|slot| !slot.task_space.is_integration());
                    let active_repository = self
                        .project_sessions
                        .projects
                        .get(active)
                        .map(|slot| slot.task_space.repository_id.clone());
                    // The slots shown use the same `rail_slots` as key navigation (⌘1..9, ⌃⌘↑↓, ↑/↓). Filtering only at paint time would
                    // let key navigation land on a Task that is not visible (2026-10-07).
                    let projects = &self.project_sessions.projects;
                    self.rail_slots()
                        .into_iter()
                        .filter_map(|index| projects.get(index).map(|slot| (index, slot)))
                        .map(move |(index, slot)| {
                            (index, slot, active_slot_is_task, active_repository.clone())
                        })
                }
                .map(|(index, slot, active_slot_is_task, active_repository)| {
                    let color = slot.color;
                    // Chat belongs to no project, so no slot is shown selected (clicking returns to it).
                    let is_active = !chat_mode
                        && (index == active
                            || (active_slot_is_task
                                && active_repository.as_deref()
                                    == Some(slot.task_space.repository_id.as_str())));
                    // Destination of the row selected with ⌘O: light the slot with the hover color and show a vertical bar at the rail's left edge
                    // (visually connect a name-picked item to its rail position; user request 2026-10-01).
                    let is_switcher_target = switcher_lit.contains(&index);
                    let monogram = slot
                        .icon
                        .as_ref()
                        .map(|icon| icon.to_string())
                        .unwrap_or_else(|| slot.name.chars().next().unwrap_or('•').to_string());
                    // Image icon (e.g. `.mycoder/icon.png`, UI-SPEC §3), preferred over the monogram.
                    // Keep the colored slot: identification is by color; the image is decoration (do not break §1.3).
                    let icon_image = slot.icon_image.clone();
                    let name = slot.name.clone();
                    div()
                        .id(("rail-project", index))
                        .on_mouse_down(
                            MouseButton::Right,
                            cx.listener(move |this, event: &MouseDownEvent, _window, cx| {
                                this.open_rail_menu(index, event.position, cx);
                            }),
                        )
                        .size(px(30.))
                        .relative() // base for the switcher bar (absolutely positioned)
                        .rounded(px(8.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_color(theme.fg0)
                        .bg(color.alpha(if is_switcher_target { 0.24 } else { 0.14 }))
                        .border_2()
                        .border_color(if is_active || is_switcher_target {
                            color
                        } else {
                            color.alpha(0.35)
                        })
                        .cursor_pointer()
                        // Inactive slots darken on hover to signal clickability (the Zed feel)
                        .hover(|style| style.bg(color.alpha(0.24)).border_color(color))
                        .child(match icon_image {
                            Some(path) => div()
                                .size_full()
                                .rounded(px(6.)) // align inside the 30px slot / 8px corner − border2
                                .overflow_hidden()
                                .child(
                                    gpui::img(path)
                                        .size_full()
                                        .object_fit(gpui::ObjectFit::Cover),
                                )
                                .into_any_element(),
                            None => monogram.into_any_element(),
                        })
                        .when(is_switcher_target, |element| {
                            element.child(rail_switcher_bar(index, color))
                        })
                        // Pending-approval badge (top right, UI-SPEC §8). Task worktrees are not on the rail, so
                        // add one for the same repository. Do not show it while generating.
                        .children(self.attention_mark(
                            self.repository_attention(slot.repository_key(), cx),
                        ))
                        .tooltip(Tooltip::text(name, theme.clone()))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                                // Click = switch (committed on mouse-down as before). Also start drag tracking;
                                // releasing outside the window acts as a pseudo tear-off = a new window there (rail.rs).
                                this.chrome.rail_drag = Some((index, event.position, false));
                                this.switch_project(index, window, cx)
                            }),
                        )
                }),
            )
            // ＋ = unified open (folders/files + recents in one fuzzy surface, open_launcher)
            .child(
                div()
                    .id("rail-add")
                    .size(px(30.))
                    .rounded(px(8.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_color(theme.fg2)
                    .border_1()
                    .border_color(theme.border)
                    .cursor_pointer()
                    .child("＋")
                    .hover(|style| {
                        style
                            .text_color(theme.fg0)
                            .border_color(theme.fg2)
                            .bg(theme.bg2)
                    })
                    .tooltip(Tooltip::text(i18n::t!("rail.add_tip", "key" => keymap_core::keystroke_label("cmd-o")), theme.clone()))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, window, cx| this.open_launcher(window, cx)),
                    ),
            )
            .child(div().flex_1())
            // ── Activity icons (individually shown/hidden via settings.rail, Lucide SVG) ──
            .when(rail.threads, |element| {
                if chat_mode {
                    // Clicking from Chat returns to the Editor that showed the thread list (user request 2026-11-12).
                    return element.child(
                        self.rail_icon(
                            "rail-threads",
                            "icons/inbox.svg",
                            i18n::t!("rail.threads_from_chat"),
                            theme.fg2,
                        )
                        .relative()
                        .children(self.attention_count_mark(self.attention_totals(cx)))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _, window, cx| {
                                this.show_threads_from_chat(window, cx)
                            }),
                        ),
                    );
                }
                // Thread list (herd). Overall pending-approval badge at top right (UI-SPEC §8). During Fleet, this slot is
                // the Fleet sidebar, so only change the label.
                element.child(
                    self.rail_icon(
                        "rail-threads",
                        "icons/inbox.svg",
                        if self.chrome.fleet_mode {
                            i18n::t!("rail.fleet_sidebar")
                        } else {
                            i18n::t!("rail.threads")
                        },
                        if self.herd_column_visible(cx) {
                            accent
                        } else {
                            theme.fg2
                        },
                    )
                    .relative()
                    .children(self.attention_count_mark(self.attention_totals(cx)))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, _window, cx| this.toggle_herd_sidebar(cx)),
                    ),
                )
            })
            .when(rail.explorer, |element| {
                element.child(
                    self.rail_icon(
                        "rail-explorer",
                        "icons/panel-left.svg",
                        i18n::t!("rail.explorer"),
                        // Use the project color when active (left dock showing Explorer), otherwise a faint color (VSCode style).
                        if self.chrome.show_left
                            && !self.chrome.show_herd
                            && !self.todo_panel.read(cx).open
                            && !self.git_panel_open(cx)
                        {
                            accent
                        } else {
                            theme.fg2
                        },
                    )
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, _window, cx| {
                            // Explorer (file browser) is the rail's default view.
                            // If Todo/git is showing, **clear it** and return to Explorer
                            // (previously only toggled show_left, leaving Todo stuck — the "opens to Todo" problem).
                            // If already on Explorer, toggle visibility as before.
                            if this.todo_panel.read(cx).open
                                || this.git_panel_open(cx)
                                || this.chrome.show_herd
                            {
                                this.todo_panel
                                    .update(cx, |panel, cx| panel.set_open(false, cx));
                                this.git_panel
                                    .update(cx, |panel, cx| panel.set_open(false, cx));
                                this.chrome.show_herd = false;
                                this.chrome.show_left = true;
                            } else {
                                this.chrome.show_left = !this.chrome.show_left;
                            }
                            cx.notify();
                        }),
                    ),
                )
            })
            .when(rail.search, |element| {
                if chat_mode {
                    return element.child(self.rail_icon_inert("rail-search", "icons/search.svg"));
                }
                element.child(
                    self.rail_icon(
                        "rail-search",
                        "icons/search.svg",
                        i18n::t!("rail.search", "key" => keymap_core::keystroke_label("cmd-shift-f")),
                        if self.search_panel.is_some() {
                            accent
                        } else {
                            theme.fg2
                        },
                    )
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, window, cx| {
                            this.open_project_search(&ProjectSearch, window, cx)
                        }),
                    ),
                )
            })
            // Fleet mode entry moved to the "Multi Agent" toggle at the top right of the title bar (rail ⚡ removed, M14).
            .when(rail.git, |element| {
                if chat_mode {
                    return element.child(self.rail_icon_inert("rail-git", "icons/git-branch.svg"));
                }
                element.child(
                    self.rail_icon(
                        "rail-git",
                        "icons/git-branch.svg",
                        i18n::t!("rail.git", "key" => keymap_core::keystroke_label("ctrl-shift-g")),
                        if self.git_panel_open(cx) {
                            accent
                        } else {
                            theme.fg2
                        },
                    )
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, window, cx| {
                            this.toggle_git_panel(&ToggleGitPanel, window, cx)
                        }),
                    ),
                )
            })
            .when(rail.todos, |element| {
                if chat_mode {
                    return element
                        .child(self.rail_icon_inert("rail-todos", "icons/square-check.svg"));
                }
                // Todo board (.mycoder/todos.md, M12-10). Project color while shown (active).
                let color = if self.todo_panel.read(cx).open {
                    accent
                } else {
                    theme.fg2
                };
                element.child(
                    self.rail_icon(
                        "rail-todos",
                        "icons/square-check.svg",
                        i18n::t!("rail.todos"),
                        color,
                    )
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, window, cx| {
                            this.toggle_todo_board(&ToggleTodoBoard, window, cx)
                        }),
                    ),
                )
            })
            .when(rail.fleet, |element| {
                // Fleet entry (FLEET §3.0). **Switch the whole surface rather than opening the herd sidebar**.
                // Show an activity dot below the icon when there are running Tasks (following existing rail convention).
                element.child(
                    self.rail_icon(
                        "rail-fleet",
                        "icons/layout-grid.svg",
                        i18n::t!("rail.fleet"),
                        if self.chrome.fleet_mode {
                            accent
                        } else {
                            theme.fg2
                        },
                    )
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, window, cx| {
                            this.toggle_fleet_mode(&ToggleFleet, window, cx)
                        }),
                    ),
                )
            })
            .when(rail.chat, |element| {
                // Chat entry (`docs/CHAT.md`). Switch to the surface for conversations not tied to a project.
                element.child(
                    self.rail_icon(
                        "rail-chat",
                        "icons/message-square.svg",
                        i18n::t!("rail.chat"),
                        if self.chat_mode() {
                            theme.fg0
                        } else {
                            theme.fg2
                        },
                    )
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, window, cx| {
                            this.toggle_chat_mode(&ToggleChat, window, cx)
                        }),
                    ),
                )
            })
            .when(rail.agent, |element| {
                if chat_mode {
                    return element.child(self.rail_icon_inert("rail-agent", "icons/sparkles.svg"));
                }
                element.child(
                    self.rail_icon(
                        "rail-agent",
                        "icons/sparkles.svg",
                        i18n::t!("rail.agent"),
                        // Project color while the Agents tab is selected, otherwise a faint color.
                        if self.agent_active {
                            accent
                        } else {
                            theme.fg2
                        },
                    )
                    // The right-dock toggle is gone. Select the permanent Agents tab to move to the composer.
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, window, cx| {
                            this.activate_agent_tab(window, cx)
                        }),
                    ),
                )
            })
            .when(rail.terminal, |element| {
                if chat_mode {
                    return element
                        .child(self.rail_icon_inert("rail-terminal", "icons/square-terminal.svg"));
                }
                element.child(
                    self.rail_icon(
                        "rail-terminal",
                        "icons/square-terminal.svg",
                        i18n::t!("rail.terminal", "key" => keymap_core::keystroke_label("cmd-j")),
                        // In fleet mode, light up when the lower tab is Terminal (in solo mode, toggles the bottom dock).
                        if if self.chrome.fleet_mode {
                            self.chrome.fleet_bottom_view == FleetBottomView::Terminal
                        } else {
                            self.chrome.show_bottom
                        } {
                            accent
                        } else {
                            theme.fg2
                        },
                    )
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, window, cx| {
                            this.toggle_terminal(&ToggleTerminal, window, cx)
                        }),
                    ),
                )
            })
            // ⚙ Settings home (opens in the center; entry to Agents setup, always shown).
            .child(
                self.rail_icon(
                    "rail-settings",
                    "icons/settings.svg",
                    i18n::t!("rail.settings"),
                    if self.chrome.show_settings {
                        accent
                    } else {
                        theme.fg2
                    },
                )
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, window, cx| {
                        this.chrome.show_settings = !this.chrome.show_settings;
                        if this.chrome.show_settings {
                            this.exit_agent_full_screen(cx); // settings do not appear while fullscreen
                            this.refresh_settings_view(cx);
                            this.focus_settings_view(window, cx);
                        }
                        cx.notify();
                    }),
                ),
            )
            .child(div().h(px(6.)))
    }
}

/// Side length of a rail project slot (`size(px(30.))` in `render_rail`) and its border (`border_2`).
const RAIL_SLOT_SIZE: f32 = 30.0;
const RAIL_SLOT_BORDER: f32 = 2.0;

/// Vertical bar at the rail's left edge next to the slot targeted by the ⌘O selection (project color, selection left bar §1.3).
/// Positioned absolutely as a child of the slot. The origin is inside the border, so shift left by the distance to the rail's left edge (centering margin +
/// border). The rail has a 1px boundary on the right, so the content width is `RAIL_WIDTH − 1`.
/// Each appearance grows from a short bar to full length (160 ms, once only to respect the idle budget).
fn rail_switcher_bar(index: usize, color: Hsla) -> impl IntoElement {
    const WIDTH: f32 = 3.0;
    const HEIGHT: f32 = 18.0;
    let inner = RAIL_SLOT_SIZE - 2.0 * RAIL_SLOT_BORDER;
    let left = -((RAIL_WIDTH - 1.0 - RAIL_SLOT_SIZE) / 2.0 + RAIL_SLOT_BORDER);
    div()
        .absolute()
        .left(px(left))
        .w(px(WIDTH))
        .rounded_r(px(WIDTH / 2.0))
        .bg(color)
        .with_animation(
            ("rail-switcher-bar", index),
            Animation::new(std::time::Duration::from_millis(160))
                .with_easing(gpui::ease_out_quint()),
            move |bar, delta| {
                let height = HEIGHT * (0.4 + 0.6 * delta);
                bar.top(px((inner - height) / 2.0))
                    .h(px(height))
                    .opacity(delta)
            },
        )
}
