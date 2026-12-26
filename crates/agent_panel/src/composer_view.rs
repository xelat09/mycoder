use super::*;

use gpui::Role;

#[cfg(test)]
mod a11y_tests;
#[cfg(test)]
mod drag_test;
mod popups;

impl AgentPanel {
    /// Splitter above the input card: drag to pin the composer height (moving
    /// up makes it taller; the pinned height is the minimum, content auto-grows
    /// past it). Visible at rest, and routed through window-level handlers that
    /// target the strip's recorded paint bounds: its hitbox does not reliably
    /// receive real pointer events, and a mid-drag pointer must keep
    /// controlling the height wherever it goes, regardless of hover.
    pub(crate) fn composer_resize_strip(&self, cx: &mut Context<Self>) -> AnyElement {
        let entity = cx.entity();
        let strip_bounds = self.composer_strip_bounds.clone();
        div()
            .id("composer-resize")
            .debug_selector(|| "composer-resize".to_string())
            .role(Role::Splitter)
            .aria_orientation(gpui::Orientation::Vertical)
            .w_full()
            .h(px(5.))
            .flex_none()
            .cursor(CursorStyle::ResizeUpDown)
            .bg(gpui::hsla(0., 0., 1., 0.04))
            .hover(|style| style.bg(gpui::hsla(0., 0., 1., 0.08)))
            .child(
                canvas(
                    move |bounds, _, _| *strip_bounds.borrow_mut() = Some(bounds),
                    move |_, _, window, cx| {
                        // Press within the recorded strip bounds starts the drag;
                        // while it is active, move/up follow the pointer anywhere
                        // in the window. Registered per frame from paint, like
                        // editor_view's selection-drag handlers.
                        let down = entity.clone();
                        window.on_mouse_event(move |event: &MouseDownEvent, phase, _window, cx| {
                            if phase != gpui::DispatchPhase::Bubble {
                                return;
                            }
                            down.update(cx, |panel, cx| {
                                if panel.resizing_composer {
                                    return;
                                }
                                let within =
                                    panel.composer_strip_bounds.borrow().as_ref().is_some_and(
                                        |bounds| {
                                            event.position.x >= bounds.origin.x - px(2.)
                                                && event.position.x <= bounds.right() + px(2.)
                                                && event.position.y >= bounds.origin.y - px(2.)
                                                && event.position.y <= bounds.bottom() + px(2.)
                                        },
                                    );
                                if within {
                                    panel.resizing_composer = true;
                                    panel.composer_resize_start_y = f32::from(event.position.y);
                                    panel.composer_resize_start_height = panel.composer_height;
                                    cx.notify();
                                }
                            });
                        });
                        if entity.read(cx).resizing_composer {
                            let move_entity = entity.clone();
                            window.on_mouse_event(
                                move |event: &MouseMoveEvent, phase, _window, cx| {
                                    if phase != gpui::DispatchPhase::Bubble {
                                        return;
                                    }
                                    move_entity.update(cx, |panel, cx| {
                                        if !panel.resizing_composer {
                                            return;
                                        }
                                        // A move received with the button already
                                        // released (up outside the frame) ends the drag.
                                        if event.pressed_button != Some(MouseButton::Left) {
                                            panel.resizing_composer = false;
                                            cx.notify();
                                            return;
                                        }
                                        let dy = f32::from(event.position.y)
                                            - panel.composer_resize_start_y;
                                        // Moving the splitter up (negative dy) makes it taller.
                                        panel.composer_height =
                                            (panel.composer_resize_start_height - dy)
                                                .clamp(COMPOSER_INPUT_MIN, COMPOSER_INPUT_MAX);
                                        cx.notify();
                                    });
                                },
                            );
                            let up = entity;
                            window.on_mouse_event(move |_: &MouseUpEvent, phase, _window, cx| {
                                if phase != gpui::DispatchPhase::Bubble {
                                    return;
                                }
                                up.update(cx, |panel, cx| {
                                    if panel.resizing_composer {
                                        panel.resizing_composer = false;
                                        cx.notify();
                                    }
                                });
                            });
                        }
                    },
                )
                .w_full()
                .h_full(),
            )
            // Secondary path: when the strip's hitbox does receive the press,
            // start the same drag directly.
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &MouseDownEvent, _window, cx| {
                    this.resizing_composer = true;
                    this.composer_resize_start_y = f32::from(event.position.y);
                    this.composer_resize_start_height = this.composer_height;
                    cx.notify();
                }),
            )
            .into_any_element()
    }

    /// Relayout the composer's EditorElement when the parent Agent dock width changes.
    /// EditorView computes the wrap width from the actual prepaint bounds, so an explicit notify on width change
    /// prevents it from reusing a wrap map built for the old dock width.
    pub fn parent_width_changed(&mut self, cx: &mut Context<Self>) {
        self.composer.update(cx, |_composer, cx| cx.notify());
        cx.notify();
    }

    pub(crate) fn render_composer(
        &self,
        composer_focused: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = self.theme.clone();
        // "Write: folder + attachments" is only true for the default mode where the agent asks.
        let chat_scope_applies = self.chat_mode
            && self.threads.get(self.active).is_some_and(|thread| {
                thread.permission_mode.as_ref() == chat_core::preset::PERMISSION_MODE
            });
        let color = self.active_color();
        // While the body is `!`, show the "goes to shell" look (border, destination, run button in syn-mac, #37).
        let shell_mode = self.shell_input;
        let shell_color = theme.syntax.macro_;
        let drop_glow = color.alpha(0.14); // highlight while dragging and dropping a file
        let activity = self
            .threads
            .get(self.active)
            .map(|thread| thread.activity())
            .unwrap_or(ThreadActivity::Idle);
        // The thread name is on the thread tab, so do not repeat it here. Show only the branch on the destination chip
        // (or the project name if absent); put the full `project ⎇ branch` in the tooltip.
        let (destination_label, destination_detail): (SharedString, String) =
            match &self.dest_branch {
                Some(branch) => (
                    format!("⎇ {branch}").into(),
                    format!("{} ⎇ {branch}", self.dest_project),
                ),
                None => (self.dest_project.clone(), self.dest_project.to_string()),
            };
        // Material for the working line (drawn only while running). The digest uses the P1 live composition as-is.
        let running = matches!(activity, ThreadActivity::Working);
        let active_thread = self.threads.get(self.active);
        let running_elapsed = active_thread
            .and_then(|thread| thread.turn_started_at)
            .map(|started| started.elapsed().as_secs());
        let running_tokens = active_thread.map(|thread| thread.tokens_used).unwrap_or(0);
        let running_digest = active_thread.and_then(|thread| thread.live_digest());

        div()
            .id("composer-drop")
            .relative() // anchor for popup positioning (the wrapper below is relative too)
            .flex()
            .flex_col()
            .justify_center()
            .flex_none()
            .w_full()
            .min_w_0()
            .px(px(10.))
            .py(px(8.))
            .bg(theme.bg1)
            .border_t_1()
            .border_color(theme.border)
            // File drag-and-drop → @mention reference. Handles both Finder (ExternalPaths) and Explorer (DraggedFile).
            .drag_over::<ExternalPaths>(move |style, _, _, _| style.bg(drop_glow))
            .drag_over::<DraggedFile>(move |style, _, _, _| style.bg(drop_glow))
            .on_drop(cx.listener(|this, paths: &ExternalPaths, _window, cx| {
                for path in paths.paths() {
                    this.add_context_path(path, cx);
                }
            }))
            .on_drop(cx.listener(|this, dragged: &DraggedFile, _window, cx| {
                this.add_context(dragged.path.clone(), cx);
            }))
            // One notice stack directly above the input (never scattered). Kept outside the
            // relative wrapper below so `/` and `@` popups stay anchored to the top of the card.
            .children(self.render_composer_notices(cx))
            // Splitter above the input card: drag to pin the composer height
            // (see `composer_resize_strip` for why it routes through the window).
            .child(self.composer_resize_strip(cx))
            // Input card spans the panel width;
            // `relative` makes absolutely positioned completion popups align to the card's width.
            .child(
                div()
                    .relative()
                    .w_full()
                    .children(self.render_slash_popup(composer_focused, cx))
                    .children(self.render_mention_popup(composer_focused, cx))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .w_full()
                            .min_w_0()
                            .rounded(px(9.))
                    .bg(theme.bg0)
                    .border_1()
                    .border_color(if shell_mode {
                        shell_color
                    } else {
                        color.alpha(0.5)
                    })
                    .px(px(11.))
                    .py(px(8.))
                    // Destination chip: state dot + branch (or project name if absent) only.
                    // Full destination goes in the tooltip; the thread name is left to the thread tab.
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .pb(px(6.))
                            .text_size(px(10.5))
                            .text_color(theme.fg1)
                            .child(activity_dot("dest-dot", 8.0, color, activity))
                            .when(!shell_mode, |row| {
                                row.child(
                                    div()
                                        .id("dest-label")
                                        .role(Role::Label)
                                        .aria_label(destination_detail.clone())
                                        .min_w_0()
                                        .overflow_hidden()
                                        .whitespace_nowrap()
                                        .text_color(theme.fg2)
                                        .child(destination_label)
                                        .tooltip(Tooltip::text(destination_detail, theme.clone())),
                                )
                            })
                            // Shell mode: show where it runs (prevents accidentally running on a remote host).
                            .when(shell_mode, |row| {
                                row.child(self.render_shell_badge()).children(
                                    self.shell_place().map(|place| {
                                        div()
                                            .min_w_0()
                                            .overflow_hidden()
                                            .whitespace_nowrap()
                                            .font_family(ui::code_font(cx))
                                            .text_color(theme.fg2)
                                            .child(SharedString::from(format!("$ {place}")))
                                    }),
                                )
                            }),
                    )
                    // Attachment chips (＋ context) and `!` result chips moved to the Workbench gutter
                    // (Context section). Only the destination chip stays here
                    // (spec "work side gutter"; file-drop handling is done by composer-drop below).
                    // Composer body (flat EditorView; Enter=newline / ⌘Enter=send; IME-confirm Enter does not send)
                    // Height auto-grows with content: baseline composer_height
                    // (variable via the top-edge handle, acting as the minimum) up to COMPOSER_INPUT_MAX.
                    // Text beyond the cap uses EditorView's internal scrolling plus caret following.
                    .child(
                        div()
                            .id("composer-input")
                            .role(Role::MultilineTextInput)
                            .aria_label(i18n::t!("tools.input_label"))
                            .relative() // anchor for the empty-state placeholder
                            .w_full()
                            .min_w_0()
                            .h(px({
                                let content_height =
                                    f32::from(self.composer.read(cx).content_height());
                                // Embedded in a Fleet work pane, the vertical split can make this low.
                                // An empty input taking 86px would push the whole composer down and clip it,
                                // so lower the baseline height to the minimum (it grows via auto-grow when typed into).
                                let base = if self.embedded {
                                    self.composer_height.min(COMPOSER_INPUT_MIN)
                                } else {
                                    self.composer_height
                                };
                                (content_height + COMPOSER_INPUT_GROW_SLACK)
                                    .clamp(base, COMPOSER_INPUT_MAX)
                            }))
                            .overflow_hidden()
                            // Intercept ↑↓ / Enter, Tab / Esc only while `/` completion is open (O2).
                            // Capture before the composer's Editor actions; when closed or during IME composition,
                            // do nothing and let them flow to the composer.
                            .capture_action(cx.listener(|this, _: &editor_view::MoveUp, _, cx| {
                                this.on_completion_key(CompletionKey::Up, cx)
                            }))
                            .capture_action(cx.listener(
                                |this, _: &editor_view::MoveDown, _, cx| {
                                    this.on_completion_key(CompletionKey::Down, cx)
                                },
                            ))
                            .capture_action(cx.listener(|this, _: &editor_view::Newline, _, cx| {
                                this.on_completion_key(CompletionKey::Accept, cx)
                            }))
                            .capture_action(cx.listener(
                                |this, _: &editor_view::TabIndent, _, cx| {
                                    this.on_completion_key(CompletionKey::Accept, cx)
                                },
                            ))
                            .capture_action(cx.listener(|this, _: &editor_view::Cancel, _, cx| {
                                this.on_completion_key(CompletionKey::Dismiss, cx)
                            }))
                            .child(self.composer.clone())
                            // Placeholder while the draft is empty (the input used to be a blank
                            // void; a plain div has no hit target, so clicks reach the editor).
                            .when(
                                self.composer.read(cx).plain_text().is_empty(),
                                |input| {
                                    input.child(
                                        div()
                                            .absolute()
                                            .top(px(6.))
                                            .left(px(2.))
                                            .text_size(px(13.))
                                            .text_color(theme.fg2)
                                            .child(SharedString::from(i18n::t!(
                                                "agent.composer_placeholder",
                                                "name" => self
                                                    .threads
                                                    .get(self.active)
                                                    .map(|thread| thread.name.clone())
                                                    .unwrap_or_default()
                                            ))),
                                    )
                                },
                            ),
                    )
                    // While the body starts with `!`: one line saying it runs in a shell (or why it cannot) (#37).
                    .children(self.render_shell_hint(cx))
                    // Zed-style bottom control row: agent / permission mode / model / effort
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap(px(6.))
                            .pt(px(6.))
                            .child(self.render_selector_pill(Selector::Agent, cx))
                            .child(self.render_selector_pill(Selector::Mode, cx))
                            // While in the default mode, show what can be written
                            // (inside the folder is auto-allowed, passed files are confirmed once, everything else is denied).
                            .when(chat_scope_applies, |row| {
                                row.child(
                                    div()
                                        .id("chat-write-scope")
                                        .role(Role::Label)
                                        .aria_label(i18n::t!("chat.write_scope_tip"))
                                        .px(px(6.))
                                        .text_size(px(10.5))
                                        .text_color(theme.fg2)
                                        .child(SharedString::from(i18n::t!("chat.write_scope")))
                                        .tooltip(ui::Tooltip::text(
                                            SharedString::from(i18n::t!("chat.write_scope_tip")),
                                            theme.clone(),
                                        )),
                                )
                            })
                            .child(self.render_selector_pill(Selector::Model, cx))
                            .child(self.render_selector_pill(Selector::Effort, cx)),
                    )
                    // Send row: [Enter-behavior toggle] … [Send button with current hint]
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .pt(px(6.))
                            // Enter-behavior toggle (prevents accidental sends with Japanese IME; persisted in settings).
                            .child(
                                div()
                                    .id("enter-toggle")
                                    .role(Role::Button)
                                    .aria_label(i18n::t!("agent.ime_tip"))
                                    .aria_toggled(if self.submit_on_enter {
                                        gpui::Toggled::True
                                    } else {
                                        gpui::Toggled::False
                                    })
                                    .flex()
                                    .items_center()
                                    .gap(px(4.))
                                    .px(px(7.))
                                    .py(px(2.))
                                    .rounded(px(6.))
                                    .text_size(px(11.))
                                    .text_color(theme.fg2)
                                    .cursor_pointer()
                                    .hover(|style| style.text_color(theme.fg0).bg(theme.bg3))
                                    .child(if self.submit_on_enter {
                                        SharedString::from(i18n::t!(
                                            "agent.hint_submit_enter",
                                            "send" => keymap_core::keystroke_label("enter"),
                                            "newline" => keymap_core::keystroke_label("shift-enter"),
                                        ))
                                    } else {
                                        SharedString::from(i18n::t!(
                                            "agent.hint_submit_cmd",
                                            "newline" => keymap_core::keystroke_label("enter"),
                                            "send" => keymap_core::keystroke_label("ctrl-enter"),
                                        ))
                                    })
                                    .tooltip(Tooltip::text(
                                        i18n::t!("agent.ime_tip"),
                                        theme.clone(),
                                    ))
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(|this, _, _window, cx| {
                                            this.toggle_submit_on_enter(cx)
                                        }),
                                    ),
                            )
                            .child(div().flex_1())
                            .child(if shell_mode {
                                // Run shell-mode commands even while the agent is generating (execute immediately, do not queue).
                                let run_hint: SharedString = if self.submit_on_enter {
                                    i18n::t!("agent.shell_run_enter", "key" => keymap_core::keystroke_label("enter")).into()
                                } else {
                                    i18n::t!("agent.shell_run_cmd", "key" => keymap_core::keystroke_label("ctrl-enter")).into()
                                };
                                div()
                                    .id("shell-run-button")
                                    .role(Role::Button)
                                    .aria_label(run_hint.clone())
                                    .px(px(12.))
                                    .py(px(3.))
                                    .rounded(px(6.))
                                    .bg(shell_color)
                                    .cursor_pointer()
                                    .hover(|style| style.opacity(0.85))
                                    .text_size(px(12.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme.bg0)
                                    .child(run_hint)
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(|this, _, _window, cx| this.submit(cx)),
                                    )
                            } else if running {
                                // While running, replace the Send button with **Stop** (stops the turn like Esc).
                                // `!` commands stop via the row's "Stop" or Esc, so this button is turn-only).
                                // Use an outline rather than a neutral warning color, so identity-color meaning is not diluted (§1.3).
                                div()
                                    .id("stop-button")
                                    .role(Role::Button)
                                    .aria_label(i18n::t!("agent.stop"))
                                    .px(px(12.))
                                    .py(px(2.))
                                    .rounded(px(6.))
                                    .border_1()
                                    .border_color(theme.fg2)
                                    .cursor_pointer()
                                    .hover(|style| style.bg(theme.bg3).text_color(theme.fg0))
                                    .text_size(px(12.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme.fg1)
                                    .child(SharedString::from(i18n::t!("agent.stop")))
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(|this, _, _window, cx| {
                                            this.cancel_turn(this.active, cx)
                                        }),
                                    )
                            } else {
                                // Zed-style instant hover (no reversible transition; snappy, idle 0%).
                                // The key lives only in the hint line on the left: the button used to
                                // repeat it ("Send Ctrl+Enter"), printing every shortcut twice.
                                let send_hint: SharedString = if self.submit_on_enter {
                                    i18n::t!("agent.send_enter", "key" => keymap_core::keystroke_label("enter")).into()
                                } else {
                                    i18n::t!("agent.send_cmd", "key" => keymap_core::keystroke_label("ctrl-enter")).into()
                                };
                                div()
                                    .id("send-button")
                                    .role(Role::Button)
                                    .aria_label(send_hint.clone())
                                    .px(px(14.))
                                    .py(px(4.))
                                    .rounded(px(6.))
                                    .bg(color)
                                    .cursor_pointer()
                                    .hover(|style| style.opacity(0.85))
                                    .text_size(px(12.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme.bg0)
                                    .child(SharedString::from(i18n::t!("agent.send")))
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(|this, _, _window, cx| this.submit(cx)),
                                    )
                            }),
                    )
                    // Working line: static braille + elapsed seconds + tokens + live digest + "esc to interrupt".
                    // This corresponds to Claude Code's spinner, but **no clever verb** — put the live digest
                    // (actually running tool + in-progress plan items) there instead, which is more informative.
                    // Personality belongs to the mascot (do not split the outlets). DECISIONS / UI-SPEC §11.
                    .when(running, |parent| {
                        let running_label = running_digest
                            .unwrap_or_else(|| SharedString::from(i18n::t!("agent.running_thinking")));
                        parent.child(
                            div()
                                .id("composer-running")
                                .role(Role::Status)
                                .aria_label(running_label.clone())
                                .flex()
                                .items_center()
                                .gap(px(6.))
                                .pt(px(6.))
                                .text_size(px(10.5))
                                .text_color(theme.fg2)
                                .child(
                                    self.composer_spinner
                                        .clone()
                                        .cached(StyleRefinement::default().size(px(15.))),
                                )
                                .child(SharedString::from(
                                    running_elapsed.map(human_elapsed).unwrap_or_default(),
                                ))
                                // Do not show tokens when 0 (a "0" right after turn start carries no information).
                                // The band's token cluster has a used/max meter, which is authoritative.
                                .children(
                                    (running_tokens > 0)
                                        .then(|| SharedString::from(human_tokens(running_tokens))),
                                )
                                .child(
                                    // A turn with no digest (just launched, thinking only) is filled with a neutral phrase.
                                    div().flex_1().truncate().text_color(theme.fg1).child(running_label),
                                )
                                .child(SharedString::from(i18n::t!("agent.running_hint"))),
                        )
                    }),
                    )
            )
    }
}
