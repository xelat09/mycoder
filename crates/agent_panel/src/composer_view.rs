use super::*;

use gpui::Role;

#[cfg(test)]
mod a11y_tests;

impl AgentPanel {
    /// Called while dragging the composer height (root's on_mouse_move). Moving up makes it taller.
    pub(crate) fn on_composer_resize_move(
        &mut self,
        event: &MouseMoveEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.resizing_composer {
            return;
        }
        // Treat a move received with the left button released (e.g. an up outside the frame) as the end.
        if event.pressed_button != Some(MouseButton::Left) {
            self.resizing_composer = false;
            cx.notify();
            return;
        }
        let dy = f32::from(event.position.y) - self.composer_resize_start_y;
        // Moving the top-edge handle up (negative dy) makes it taller.
        self.composer_height =
            (self.composer_resize_start_height - dy).clamp(COMPOSER_INPUT_MIN, COMPOSER_INPUT_MAX);
        cx.notify();
    }

    /// End of composer-height drag (root's on_mouse_up).
    pub(crate) fn on_composer_resize_end(
        &mut self,
        _event: &MouseUpEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.resizing_composer {
            self.resizing_composer = false;
            cx.notify();
        }
    }

    /// Relayout the composer's EditorElement when the parent Agent dock width changes.
    /// EditorView computes the wrap width from the actual prepaint bounds, so an explicit notify on width change
    /// prevents it from reusing a wrap map built for the old dock width.
    pub fn parent_width_changed(&mut self, cx: &mut Context<Self>) {
        self.composer.update(cx, |_composer, cx| cx.notify());
        cx.notify();
    }

    /// Composer `/` completion (O2), overlaid just above the composer. Surface matches the ＋context and selector-pill menus
    /// (bg2, 1px border, radius 8, shadow), with **neutral colors** (selected row bg3, no identity color, §1.3).
    /// While typing a command name, show candidates (name, argument hint, description); once `/name ` is typed with the argument
    /// still empty, show only that command's argument hint on one line.
    pub(crate) fn render_slash_popup(
        &self,
        composer_focused: bool,
        cx: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
        if !composer_focused || self.slash.input == SlashInput::Inactive {
            return None;
        }
        let theme = self.theme.clone();
        let commands = self.slash_commands(cx);
        let display_name = |name: &str| -> SharedString {
            if name.starts_with('$') {
                SharedString::from(name.to_string())
            } else {
                SharedString::from(format!("/{name}"))
            }
        };
        let card = || {
            div()
                .id("slash-popup")
                .role(Role::ListBox)
                .flex()
                .flex_col()
                .w_full()
                .bg(theme.bg2)
                .border_1()
                .border_color(theme.border)
                .rounded(px(8.))
                .p(px(4.))
                .shadow(vec![gpui::BoxShadow::new(
                    px(0.),
                    px(6.),
                    gpui::hsla(0., 0., 0., 0.4),
                )
                .blur_radius(px(16.))])
                // Do not pass clicks or wheel events through to the transcript below.
                .occlude()
        };
        let body = match &self.slash.input {
            SlashInput::Query(_) => {
                let items = self.slash_popup_items(cx);
                if items.is_empty() {
                    return None;
                }
                let selected = self.slash.selected.min(items.len() - 1);
                // Scroll the window so the selected row is always visible.
                let start = selected.saturating_sub(SLASH_POPUP_ROWS - 1);
                let rows = items
                    .iter()
                    .enumerate()
                    .skip(start)
                    .take(SLASH_POPUP_ROWS)
                    .filter_map(|(position, &command_index)| {
                        let command = commands.get(command_index)?;
                        let is_selected = position == selected;
                        let name = display_name(&command.name);
                        Some(
                            div()
                                .id(("slash-command", position))
                                .role(Role::ListBoxOption)
                                .aria_label(name.clone())
                                .aria_selected(is_selected)
                                .aria_position_in_set(position + 1)
                                .aria_size_of_set(items.len())
                                .flex()
                                .items_center()
                                .gap(px(8.))
                                .px(px(9.))
                                .py(px(4.))
                                .rounded(px(5.))
                                .cursor_pointer()
                                .when(is_selected, |row| row.bg(theme.bg3))
                                .hover(|style| style.bg(theme.bg3))
                                .child(
                                    div()
                                        .flex_none()
                                        .text_size(px(12.))
                                        .text_color(if is_selected { theme.fg0 } else { theme.fg1 })
                                        .child(name),
                                )
                                // Italicize the argument hint to distinguish it from the description (both fg2; no new colors).
                                .children(command.hint.clone().map(|hint| {
                                    div()
                                        .flex_none()
                                        .max_w(px(200.))
                                        .truncate()
                                        .italic()
                                        .text_size(px(11.))
                                        .text_color(theme.fg2)
                                        .child(hint)
                                }))
                                // Cut the description to one line in the remaining width (wrapping body in a flex row uses flex_1 + min_w_0).
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .truncate()
                                        .text_size(px(11.))
                                        .text_color(theme.fg2)
                                        .child(command.description.clone()),
                                )
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(move |this, _, _window, cx| {
                                        this.accept_slash_command(command_index, cx);
                                        cx.notify();
                                    }),
                                ),
                        )
                    })
                    .collect::<Vec<_>>();
                card().children(rows).child(
                    div()
                        .mt(px(2.))
                        .px(px(9.))
                        .pt(px(4.))
                        .pb(px(2.))
                        .border_t_1()
                        .border_color(theme.border)
                        .text_size(px(10.))
                        .text_color(theme.fg2)
                        .child(SharedString::from(i18n::t!(
                            "agent.slash_footer",
                            "count" => items.len()
                        ))),
                )
            }
            SlashInput::AwaitingArgs(name) => {
                let hint = commands
                    .iter()
                    .find(|command| command.name == *name)
                    .and_then(|command| command.hint.clone())?;
                card().child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .px(px(9.))
                        .py(px(4.))
                        .child(
                            div()
                                .flex_none()
                                .text_size(px(12.))
                                .text_color(theme.fg1)
                                .child(display_name(name)),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .italic()
                                .text_size(px(11.))
                                .text_color(theme.fg2)
                                .child(hint),
                        ),
                )
            }
            SlashInput::Inactive => return None,
        };
        Some(
            div()
                .absolute()
                .left(px(12.))
                .right(px(12.))
                // Attach to the top of the composer (which auto-grows, so do not fix in px). Float 4px above.
                .bottom(relative(1.))
                .pb(px(4.))
                .child(body)
                .into_any_element(),
        )
    }

    /// Composer `@` completion. Uses the same candidates and order as the ＋context modal picker (`file_candidates`),
    /// with rows styled as filename + folder. The input is the composer itself, so completion is inline.
    pub(crate) fn render_mention_popup(
        &self,
        composer_focused: bool,
        cx: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
        if !composer_focused || !self.mention.open() {
            return None;
        }
        let theme = self.theme.clone();
        let accent = self.active_color();
        let selected = self
            .mention
            .selected
            .min(self.mention.candidates.len().saturating_sub(1));
        let attached: Vec<SharedString> = self
            .threads
            .get(self.active)
            .map(|thread| thread.context.clone())
            .unwrap_or_default();
        let candidate_count = self.mention.candidates.len();
        let rows = self
            .mention
            .candidates
            .iter()
            .enumerate()
            .map(|(index, path)| {
                let (name, directory) = split_file_label(path);
                let is_selected = index == selected;
                let already = attached.contains(path);
                div()
                    .id(("mention-file", index))
                    .role(Role::ListBoxOption)
                    .aria_label(name.clone())
                    .aria_description(directory.clone())
                    .aria_selected(is_selected)
                    .aria_position_in_set(index + 1)
                    .aria_size_of_set(candidate_count)
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .px(px(9.))
                    .py(px(4.))
                    .rounded(px(5.))
                    .cursor_pointer()
                    .when(is_selected, |row| row.bg(theme.bg3))
                    .hover(|style| style.bg(theme.bg3))
                    .child(
                        div()
                            .flex_none()
                            .text_size(px(11.))
                            .text_color(if already {
                                accent
                            } else if is_selected {
                                theme.fg0
                            } else {
                                theme.fg1
                            })
                            .child(if already { "✓" } else { "↗" }),
                    )
                    .child(
                        div()
                            .flex_none()
                            .text_size(px(12.))
                            .text_color(if is_selected { theme.fg0 } else { theme.fg1 })
                            .child(name),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(11.))
                            .text_color(theme.fg2)
                            .child(directory),
                    )
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, _, cx| {
                            this.accept_mention(index, cx);
                            cx.notify();
                        }),
                    )
            });
        Some(
            div()
                .absolute()
                .left(px(12.))
                .right(px(12.))
                // Attach to the top of the composer like `/` completion (which auto-grows, so do not fix in px).
                .bottom(relative(1.))
                .pb(px(4.))
                .child(
                    div()
                        .id("mention-popup")
                        .role(Role::ListBox)
                        .flex()
                        .flex_col()
                        .w_full()
                        .bg(theme.bg2)
                        .border_1()
                        .border_color(theme.border)
                        .rounded(px(8.))
                        .p(px(4.))
                        .shadow(vec![gpui::BoxShadow::new(
                            px(0.),
                            px(6.),
                            gpui::hsla(0., 0., 0., 0.4),
                        )
                        .blur_radius(px(16.))])
                        .occlude()
                        .children(rows)
                        .child(
                            div()
                                .mt(px(2.))
                                .px(px(9.))
                                .pt(px(4.))
                                .pb(px(2.))
                                .border_t_1()
                                .border_color(theme.border)
                                .text_size(px(10.))
                                .text_color(theme.fg2)
                                .child(SharedString::from(i18n::t!("agent.mention_footer"))),
                        ),
                )
                .into_any_element(),
        )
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
                    // Top-edge resize handle: grab and drag up/down to change the input height (fixes the old fixed 68px).
                    .child(
                        div()
                            .id("composer-resize")
                            .role(Role::Splitter)
                            .aria_orientation(gpui::Orientation::Vertical)
                            .w_full()
                            .h(px(7.))
                            .flex_none()
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor(CursorStyle::ResizeUpDown)
                            .child(
                                div()
                                    .w(px(26.))
                                    .h(px(2.))
                                    .rounded_full()
                                    .bg(theme.fg2.alpha(0.45)),
                            )
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, event: &MouseDownEvent, _window, cx| {
                                    this.resizing_composer = true;
                                    this.composer_resize_start_y = f32::from(event.position.y);
                                    this.composer_resize_start_height = this.composer_height;
                                    cx.notify();
                                }),
                            ),
                    )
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
                            .child(self.composer.clone()),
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
                                    .text_size(px(10.))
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
                                    .text_size(px(11.5))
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
                                    .text_size(px(11.5))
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
                                let send_hint: SharedString = if self.submit_on_enter {
                                    i18n::t!("agent.send_enter", "key" => keymap_core::keystroke_label("enter")).into()
                                } else {
                                    i18n::t!("agent.send_cmd", "key" => keymap_core::keystroke_label("ctrl-enter")).into()
                                };
                                div()
                                    .id("send-button")
                                    .role(Role::Button)
                                    .aria_label(send_hint.clone())
                                    .px(px(12.))
                                    .py(px(3.))
                                    .rounded(px(6.))
                                    .bg(color)
                                    .cursor_pointer()
                                    .hover(|style| style.opacity(0.85))
                                    .text_size(px(11.5))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme.bg0)
                                    .child(send_hint)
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
