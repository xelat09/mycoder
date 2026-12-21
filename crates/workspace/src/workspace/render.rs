//! The root view: one frame of the whole workspace window.

use crate::workspace::*;

impl Render for Workspace {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // Text-zoom keys are runtime defaults (not in the frozen keymap file); bind them once.
        crate::workspace::zoom::install_bindings(cx);
        self.chrome.stage_width = f32::from(window.viewport_size().width)
            - 70.
            - if self.chrome.show_left {
                self.chrome.explorer_width
            } else {
                0.
            };
        if !self.focus_recovery_installed {
            self.focus_recovery_installed = true;
            // Left the window (another window/app) = auto-save on moving away (O26).
            cx.observe_window_activation(window, |this, window, cx| {
                if !window.is_window_active() {
                    this.auto_save_window_left(cx);
                }
            })
            .detach();
            cx.on_focus_lost(window, |this, window, cx| {
                if let Some(handle) = window.focus_lost_restore_target(cx) {
                    window.focus(&handle, cx);
                    return;
                }
                // Even if a layout switch moves the focused Entity, keep the dispatch path from being
                // orphaned at the window root. Always land on the last operated visible surface.
                let agent_visible = this.agent_surface_active();
                this.focus_session_surface(agent_visible, false, window, cx);
            })
            .detach();
            // Mirror the OS key-window state (lost when hidden, switching apps or windows) without waiting for render.
            // While hidden, rendering stops (display link stops), so relying only on the update in render below
            // would leave "is watching" set and fail to post OS notifications (O12) (R15).
            cx.observe_window_activation(window, |this, window, _cx| {
                this.set_window_active(window.is_window_active());
            })
            .detach();
        }
        // Decision to stop "motion" such as the awaiting-approval pulse (also mirrored in the notification above).
        self.set_window_active(window.is_window_active());
        if self.chrome.fleet_mode {
            self.ensure_fleet_worktrees(cx);
        }
        self.window_handle = Some(window.window_handle());
        if self.window_active && self.active_session_mut().waiting_thread.is_some() {
            self.ensure_visual_ticker(cx);
        }
        if self.window_active && (self.chrome.fleet_mode || self.chrome.show_herd) {
            self.ensure_fleet_clock(cx);
        }
        // Sync the Agent panel's chrome when entering/leaving a work surface (there are several entry points for switching surfaces,
        // so gather it in one place every render instead of relying on callers).
        self.sync_embedded_panels(cx);

        if self.has_pending_shell_effects() {
            let workspace = cx.entity();
            window.defer(cx, move |window, cx| {
                workspace.update(cx, |workspace, cx| {
                    workspace.process_pending_shell_effects(window, cx);
                });
            });
        }
        let theme = self.theme.clone();
        // Project-colored window border (orientation, Peacock equivalent. No face fill, only a 2px edge line = UI-SPEC §1.3).
        // For remote use, it is a per-window signal showing at a glance which machine you are on.
        div()
            .key_context("Workspace")
            .track_focus(&self.focus_handle)
            .capture_any_mouse_down(cx.listener(|this, _event, _window, _cx| {
                // If the press was on an explorer file, that click (on release) re-establishes focus.
                this.chrome.explorer_clicked_file = None;
            }))
            .on_action(cx.listener(|this, _: &NewTask, window, cx| {
                // ⌘N has a per-surface meaning: Chat = new chat / Fleet = ＋ Task.
                if this.chat_mode() {
                    this.new_chat(&NewChat, window, cx);
                } else if this.chrome.fleet_mode {
                    this.open_new_task(window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &StageOne, _, cx| {
                if this.chrome.fleet_mode {
                    this.chrome.stage_columns = 1;
                    cx.notify();
                }
            }))
            .on_action(cx.listener(|this, _: &StageTwo, _, cx| {
                if this.chrome.fleet_mode {
                    this.chrome.stage_columns = 2;
                    cx.notify();
                }
            }))
            .on_action(cx.listener(|this, _: &StageThree, _, cx| {
                if this.chrome.fleet_mode {
                    this.chrome.stage_columns = 3;
                    cx.notify();
                }
            }))
            .on_action(cx.listener(|this, _: &ToggleLineage, window, cx| {
                if this.chrome.fleet_mode {
                    this.toggle_formation(window, cx);
                }
            }))
            .on_action(cx.listener(Self::open_file_finder))
            .on_action(cx.listener(Self::open_project_switcher))
            .on_action(cx.listener(Self::open_project_search))
            .on_action(cx.listener(Self::next_search_match))
            .on_action(cx.listener(Self::prev_search_match))
            .on_action(cx.listener(Self::open_buffer_search))
            .on_action(cx.listener(Self::open_buffer_replace))
            .on_action(cx.listener(Self::open_theme_selector))
            .on_action(cx.listener(Self::open_project_color))
            .on_action(cx.listener(Self::review_pulls_requested))
            .on_action(cx.listener(Self::review_pulls_assigned))
            .on_action(cx.listener(Self::review_pulls_authored))
            .on_action(cx.listener(Self::toggle_terminal))
            .on_action(cx.listener(Self::new_terminal_tab))
            .on_action(cx.listener(Self::move_terminal_to_editor))
            .on_action(cx.listener(Self::toggle_floating_terminal))
            .on_action(cx.listener(|this, _: &ResolveConflictOurs, _window, cx| {
                this.resolve_conflict(conflicts::ConflictSide::Ours, cx)
            }))
            .on_action(cx.listener(|this, _: &ResolveConflictTheirs, _window, cx| {
                this.resolve_conflict(conflicts::ConflictSide::Theirs, cx)
            }))
            .on_action(cx.listener(|this, _: &ResolveConflictBoth, _window, cx| {
                this.resolve_conflict(conflicts::ConflictSide::Both, cx)
            }))
            .on_action(cx.listener(|this, _: &NextConflict, _window, cx| this.next_conflict(cx)))
            .on_action(cx.listener(Self::abort_merge_or_rebase))
            .on_action(cx.listener(Self::show_conflict_side_by_side))
            .on_action(cx.listener(Self::go_to_definition))
            .on_action(cx.listener(Self::trigger_completion))
            .on_action(cx.listener(Self::show_hover_at_caret))
            .on_action(cx.listener(Self::navigate_back))
            .on_action(cx.listener(Self::navigate_forward))
            .on_action(cx.listener(Self::open_goto_line))
            .on_action(cx.listener(Self::format_document))
            .on_action(cx.listener(Self::save_active))
            .on_action(cx.listener(Self::open_rename))
            .on_action(cx.listener(Self::open_inline_edit))
            .on_action(cx.listener(Self::toggle_todo_board))
            .on_action(cx.listener(Self::toggle_fleet_mode))
            .on_action(cx.listener(Self::toggle_chat_mode))
            .on_action(cx.listener(Self::new_chat))
            .on_action(cx.listener(Self::focus_captain))
            .on_action(cx.listener(Self::toggle_agent_full_screen))
            .on_action(cx.listener(Self::control_next))
            .on_action(cx.listener(Self::open_command_palette))
            .on_action(cx.listener(Self::open_shortcut_sheet))
            .on_action(cx.listener(Self::report_bug_action))
            .on_action(cx.listener(Self::open_logs_action))
            .on_action(cx.listener(Self::open_settings_action))
            .on_action(cx.listener(Self::open_settings_json_action))
            .on_action(cx.listener(Self::about_action))
            .on_action(cx.listener(Self::open_usage_stats))
            .on_action(cx.listener(Self::show_usage_limits))
            .on_action(cx.listener(Self::copy_path_with_line))
            .on_action(cx.listener(Self::quote_selection_in_thread))
            .on_action(cx.listener(Self::close_all_tabs))
            .on_action(cx.listener(Self::toggle_pin_active_tab))
            .on_action(cx.listener(Self::open_in_vs_code))
            .on_action(cx.listener(Self::open_in_cursor))
            .on_action(cx.listener(Self::open_in_zed))
            .on_action(cx.listener(Self::open_in_terminal))
            .on_action(cx.listener(Self::show_ports))
            .on_action(cx.listener(Self::toggle_inbox))
            .on_action(cx.listener(Self::show_resources))
            .on_action(cx.listener(Self::show_cleanup))
            .on_action(cx.listener(Self::cleanup_task_action))
            .on_action(cx.listener(Self::open_recent_action))
            .on_action(cx.listener(Self::open_dialog_action))
            .on_action(cx.listener(Self::undo_file_operation))
            // Standard macOS app/window actions (menu bar, M13). cx derefs to App.
            .on_action(cx.listener(|_, _: &Hide, _window, cx| cx.hide()))
            .on_action(cx.listener(|_, _: &HideOthers, _window, cx| cx.hide_other_apps()))
            .on_action(cx.listener(|_, _: &ShowAll, _window, cx| cx.unhide_other_apps()))
            .on_action(cx.listener(|_, _: &Minimize, window, _| window.minimize_window()))
            .on_action(cx.listener(|_, _: &Zoom, window, _| window.zoom_window()))
            // Text-only zoom (layout spacing does not scale).
            .on_action(cx.listener(Self::zoom_in))
            .on_action(cx.listener(Self::zoom_out))
            .on_action(cx.listener(Self::zoom_reset))
            .on_action(cx.listener(Self::open_thread_history))
            .on_action(cx.listener(Self::continue_in_new_session))
            .on_action(cx.listener(Self::open_tools_launcher_action))
            .on_action(cx.listener(Self::find_references))
            .on_action(cx.listener(Self::open_diff_tab))
            .on_action(cx.listener(Self::open_review_tab))
            .on_action(cx.listener(|this, _: &NextHunk, _window, cx| this.step_hunk_header(1, cx)))
            .on_action(cx.listener(|this, _: &PrevHunk, _window, cx| this.step_hunk_header(-1, cx)))
            .on_action(cx.listener(Self::open_outline))
            .on_action(cx.listener(Self::open_workspace_symbols))
            .on_action(cx.listener(Self::next_diagnostic))
            .on_action(cx.listener(Self::prev_diagnostic))
            .on_action(cx.listener(Self::open_diagnostics_panel))
            .on_action(cx.listener(Self::toggle_split))
            .on_action(cx.listener(Self::toggle_git_panel))
            .on_action(cx.listener(Self::close_tab))
            .on_action(cx.listener(Self::restore_closed_tab))
            .on_action(cx.listener(Self::select_next_tab))
            .on_action(cx.listener(Self::select_prev_tab))
            .on_action(cx.listener(Self::new_agent_thread))
            .on_action(cx.listener(|this, _: &NewThreadClaudeCode, _, cx| {
                this.new_agent_thread_with(editor_area::AGENT_THREAD_LABELS[0], cx)
            }))
            .on_action(cx.listener(|this, _: &NewThreadCodex, _, cx| {
                this.new_agent_thread_with(editor_area::AGENT_THREAD_LABELS[1], cx)
            }))
            .on_action(cx.listener(|this, _: &NewThreadCopilot, _, cx| {
                this.new_agent_thread_with(editor_area::AGENT_THREAD_LABELS[2], cx)
            }))
            .on_action(cx.listener(|this, _: &NewThreadQwenCode, _, cx| {
                this.new_agent_thread_with(editor_area::AGENT_THREAD_LABELS[3], cx)
            }))
            .on_action(cx.listener(|this, _: &NewThreadOpenCode, _, cx| {
                this.new_agent_thread_with(editor_area::AGENT_THREAD_LABELS[4], cx)
            }))
            .on_action(cx.listener(|this, _: &NewThreadKimi, _, cx| {
                this.new_agent_thread_with(editor_area::AGENT_THREAD_LABELS[5], cx)
            }))
            .on_action(cx.listener(|this, _: &NewThreadGrok, _, cx| {
                this.new_agent_thread_with(editor_area::AGENT_THREAD_LABELS[6], cx)
            }))
            .on_action(cx.listener(Self::select_next_thread))
            .on_action(cx.listener(Self::select_prev_thread))
            .on_action(cx.listener(Self::new_window))
            // ⌘1..9 = switch to project N on the rail (within-window switching, window model §5). Count only
            // slots shown on the rail (do not count Task worktrees; `switch_rail_project_flashed`).
            .on_action(cx.listener(|this, _: &ActivateProject1, window, cx| {
                this.switch_rail_project_flashed(0, window, cx)
            }))
            .on_action(cx.listener(|this, _: &ActivateProject2, window, cx| {
                this.switch_rail_project_flashed(1, window, cx)
            }))
            .on_action(cx.listener(|this, _: &ActivateProject3, window, cx| {
                this.switch_rail_project_flashed(2, window, cx)
            }))
            .on_action(cx.listener(|this, _: &ActivateProject4, window, cx| {
                this.switch_rail_project_flashed(3, window, cx)
            }))
            .on_action(cx.listener(|this, _: &ActivateProject5, window, cx| {
                this.switch_rail_project_flashed(4, window, cx)
            }))
            .on_action(cx.listener(|this, _: &ActivateProject6, window, cx| {
                this.switch_rail_project_flashed(5, window, cx)
            }))
            .on_action(cx.listener(|this, _: &ActivateProject7, window, cx| {
                this.switch_rail_project_flashed(6, window, cx)
            }))
            .on_action(cx.listener(|this, _: &ActivateProject8, window, cx| {
                this.switch_rail_project_flashed(7, window, cx)
            }))
            .on_action(cx.listener(|this, _: &ActivateProject9, window, cx| {
                this.switch_rail_project_flashed(8, window, cx)
            }))
            // Circular switching up/down the rail (⌃⌘↑↓). Move to a neighbor without remembering numbers (⌘1..9).
            // Since this key switches without showing the destination, flash the landing name in the center.
            .on_action(cx.listener(|this, _: &NextProject, window, cx| {
                this.switch_adjacent_project(1, window, cx);
            }))
            .on_action(cx.listener(|this, _: &PrevProject, window, cx| {
                this.switch_adjacent_project(-1, window, cx);
            }))
            // If something is clicked while the rail has focus, return focus to the work surface. This is capture-phase,
            // so it runs before the rail's own bubble listener (rail_view.rs, which refocuses the rail) —
            // clicking inside the rail returns to it; only clicking outside actually leaves.
            // Editors, terminals and the composer take focus themselves, so they would leave without this too; but
            // this prevents ↑/↓ from continuing to move projects after clicking a surface that is clickable but does not take focus
            // (e.g. the statusbar or empty space in the tab bar) — no lost focus.
            .capture_any_mouse_down(cx.listener(|this, _, window, cx| {
                if this.chrome.rail_focus.is_focused(window)
                    || this.chrome.threads_focus.is_focused(window)
                {
                    this.focus_session_surface(false, false, window, cx);
                    cx.notify(); // Restore the rail surface (bg2)
                }
            }))
            .on_mouse_move(cx.listener(Self::on_resize_move))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::on_resize_end))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::on_resize_end))
            // Pseudo tear-off of a rail item (drop outside the slot → new window, M13). A listener independent of resize.
            .on_mouse_move(cx.listener(Self::on_rail_drag_move))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::on_rail_drag_end))
            .flex()
            .flex_col()
            .size_full()
            .bg(theme.bg0)
            .border_2()
            .border_color(self.frame_accent())
            // Fit the border to the window's 10px corner radius (UI-SPEC §1.4). A square border gets clipped at the corners and looks thin.
            .rounded(px(10.))
            .text_color(theme.fg0)
            .font_family(ui::ui_font(cx)) // UI font (default IBM Plex Sans JP, bundled in the binary; setting `ui_font_family`)
            .text_size(px(12.5))
            .child(self.render_titlebar(cx))
            .child(if self.chat_mode() {
                // Chat mode: list + conversation + the existing editor area (`chat_view.rs`).
                self.render_chat(cx).into_any_element()
            } else if self.chrome.fleet_mode {
                // Fleet mode (mock "Fleet" view, M14): replaces the normal center/right dock entirely.
                if self.chrome.fleet_repository.is_none() {
                    self.seed_fleet_cells(cx); // On first use (including the startup probe), auto-layout from lanes
                                               // Dev: MYCODER_FLEET_ADD=n presses ＋Agent n times (to verify that starting new threads does not duplicate them).
                    if let Ok(n) = std::env::var("MYCODER_FLEET_ADD")
                        .unwrap_or_default()
                        .parse::<usize>()
                    {
                        for _ in 0..n {
                            self.add_fleet_agent(cx);
                        }
                    }
                }
                self.render_fleet(window, cx).into_any_element()
            } else {
                // Normal layout. **AI full-screen (`agent_full_screen`) only replaces the center editor with the Agent**
                // — nothing more. The left dock (file browser) and bottom dock (terminal) follow
                // their own ON/OFF. The Agent lives in the permanent Agents tab, not the right dock, so
                // no extra dock is reserved here (keeping the policy that "full screen does not erase everything").
                div()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .child(self.render_rail(cx))
                    .child(if self.chrome.show_git {
                        // Full-width Git surface: the left dock and the editor are both replaced.
                        self.render_git_surface(cx)
                    } else {
                        div()
                            .flex()
                            .flex_1()
                            .min_h_0()
                            .min_w_0()
                            .when(self.chrome.show_left, |element| {
                                // The left column switches between herd / Todo board / explorer (mutually exclusive).
                                let column = if self.chrome.show_herd {
                                    self.render_herd_sidebar(window, cx)
                                } else if self.active_session_mut().todo_panel.read(cx).open {
                                    self.render_todo_board(cx)
                                } else {
                                    self.render_explorer(window, cx).into_any_element()
                                };
                                element.child(column)
                            })
                            .child(if self.chrome.agent_full_screen {
                                self.render_agent_full_center(cx).into_any_element()
                            } else {
                                self.render_center(cx).into_any_element()
                            })
                            .into_any_element()
                    })
                    .into_any_element()
            })
            .child(self.render_statusbar(cx))
            // Overlays (frontmost)
            // Callable-from-anywhere terminal (O24, C13). Palettes and dialogs are drawn above it.
            .children(self.render_floating_terminal(window, cx))
            // Floating-terminal window chrome: while its header grip or a resize grip is dragged,
            // follow the pointer wherever it goes in the window (the drag Move handler lives on the
            // root so the panel keeps moving outside its own bounds). Release persists the
            // placement in settings.
            .on_drag_move::<terminal_view::FloatTerminalDrag>(cx.listener(
                |this, event: &gpui::DragMoveEvent<terminal_view::FloatTerminalDrag>, _, cx| {
                    this.float_drag_move(event.event.position, cx);
                },
            ))
            .on_drag_move::<terminal_float::FloatResizeDrag>(cx.listener(
                |this, event: &gpui::DragMoveEvent<terminal_float::FloatResizeDrag>, _, cx| {
                    this.float_resize_move(*event.drag(cx), event.event.position, cx);
                },
            ))
            .on_drop(
                cx.listener(|this, _: &terminal_view::FloatTerminalDrag, _, cx| {
                    this.end_float_drag(cx)
                }),
            )
            .on_drop(
                cx.listener(|this, _: &terminal_float::FloatResizeDrag, _, cx| {
                    this.end_float_drag(cx)
                }),
            )
            .when_some(self.overlays.picker.clone(), |this, picker| {
                this.child(self.render_picker(picker, cx))
            })
            .children(self.render_completion(cx))
            .children(self.render_hover(cx))
            .children(self.render_goto_line(cx))
            .children(self.render_rename_input(cx))
            .children(self.render_terminal_rename(cx))
            .children(self.render_statusbar_menu(cx))
            .children(self.render_task_details(cx))
            .children(self.render_conflict_view(cx))
            .children(self.render_inline_edit(cx))
            .children(self.render_tool_modal(cx))
            .children(self.render_tools_launcher(cx))
            .children(self.render_shortcut_sheet(cx))
            .children(self.render_about_modal(cx))
            .children(self.render_usage_popover(cx))
            .children(self.render_ports(cx))
            .children(self.render_inbox(cx))
            .children(self.render_resources(cx))
            .children(self.render_cleanup(cx))
            .children(self.render_usage_stats(cx))
            .children(self.render_thread_history(cx))
            .children(self.render_new_task_dialog(cx))
            .children(self.render_hunk_menu(cx))
            .children(self.render_toasts(cx))
            .children(self.render_color_picker(cx))
            .children(self.render_rail_menu(cx))
            .children(self.render_fleet_cell_menu(cx))
            .children(self.render_worktree_delete_dialog(cx))
            .children(self.render_quit_confirm(cx))
            .children(self.render_tab_menu(cx))
            .children(self.render_chat_menu(cx))
            .children(self.render_chat_delete_confirm(cx))
            .children(self.render_explorer_context_menu(cx))
            .children(self.render_explorer_discard_confirm(cx))
            .children(self.render_project_flash(cx)) // Flash of the destination name for keyboard switching
    }
}
