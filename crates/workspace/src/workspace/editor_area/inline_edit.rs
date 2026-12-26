use crate::workspace::*;

impl Workspace {
    pub(crate) fn open_inline_edit(
        &mut self,
        _: &InlineEdit,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let terminal_focused = self
            .active_session_mut()
            .terminal_dock
            .read(cx)
            .is_any_focused(window, cx);
        let target = if terminal_focused {
            InlineEditTarget::Terminal
        } else {
            let Some(editor) = self.active_editor() else {
                return;
            };
            let (range, old_text, buffer_version) = {
                let view = editor.read(cx);
                let buffer = view.buffer();
                if buffer.is_read_only() {
                    return; // diff tabs etc. are not applicable.
                }
                let selection = buffer
                    .selections()
                    .first()
                    .copied()
                    .unwrap_or(Selection::cursor(0));
                let mut range = selection.range();
                let snapshot = buffer.snapshot();
                if range.is_empty() {
                    // If there is no selection, the entire current line (including line breaks) will be targeted.
                    let point = snapshot.byte_to_point(range.start);
                    let start = snapshot.point_to_byte(editor_core::Point::new(point.row, 0));
                    let end = if point.row + 1 < snapshot.line_count() {
                        snapshot.point_to_byte(editor_core::Point::new(point.row + 1, 0))
                    } else {
                        snapshot.len_bytes()
                    };
                    range = start..end;
                }
                (range.clone(), buffer.text_range(range), buffer.version())
            };
            if old_text.trim().is_empty() {
                self.push_toast(
                    SharedString::from(i18n::t!("inline.empty_target", "key" => keymap_core::keystroke_label("ctrl-i"))),
                    self.accent(),
                    cx,
                );
                return;
            }
            InlineEditTarget::Editor {
                range,
                old_text,
                buffer_version,
            }
        };
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        self.active_session_mut().editor_area.inline_edit = Some(InlineEditState {
            instruction: String::new(),
            focus,
            target,
            busy: false,
            proposal: None,
            generation: 0,
            error: None,
        });
        cx.notify();
    }

    pub(crate) fn close_inline_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(state) = self.active_session_mut().editor_area.inline_edit.take() else {
            return;
        };
        // Return focus to original location (editor/terminal).
        match state.target {
            InlineEditTarget::Editor { .. } => {
                if let Some(editor) = self.active_editor() {
                    let handle = editor.read(cx).focus_handle(cx);
                    window.focus(&handle, cx);
                }
            }
            InlineEditTarget::Terminal => {
                self.active_session_mut()
                    .terminal_dock
                    .update(cx, |dock, cx| dock.focus_active_if_present(window, cx));
            }
        }
        cx.notify();
    }

    /// Enter: send the instruction to the default agent's CLI (runs in the background with a generation guard).
    pub(crate) fn execute_inline_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(worktree) = self.active_worktree() else {
            return;
        };
        let helper = agent_panel::default_oneshot_or_reason(cx);
        let root = worktree.root().to_path_buf();
        let host = worktree.host().clone();
        let Some(handle) = window.window_handle().downcast::<Workspace>() else {
            return;
        };
        let Some(state) = self.active_session_mut().editor_area.inline_edit.as_mut() else {
            return;
        };
        if state.busy {
            return;
        }
        let instruction = state.instruction.trim().to_string();
        if instruction.is_empty() {
            return;
        }
        let helper = match helper {
            Ok(helper) => helper,
            Err(reason) => {
                state.error = Some(reason);
                cx.notify();
                return;
            }
        };
        state.busy = true;
        state.error = None;
        state.proposal = None;
        state.generation += 1;
        let generation = state.generation;
        let old_text = match &state.target {
            InlineEditTarget::Editor { old_text, .. } => Some(old_text.clone()),
            InlineEditTarget::Terminal => None,
        };
        cx.notify();
        cx.spawn(async move |_workspace, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    match old_text {
                        Some(old_text) => project::inline_rewrite_on(
                            host.as_ref(),
                            &root,
                            &instruction,
                            &old_text,
                            &helper.template,
                            helper.model.as_deref(),
                        ),
                        None => project::inline_command_on(
                            host.as_ref(),
                            &root,
                            &instruction,
                            &helper.template,
                            helper.model.as_deref(),
                        ),
                    }
                })
                .await;
            let _ = handle.update(cx, |workspace, _window, cx| {
                let Some(state) = workspace
                    .active_session_mut()
                    .editor_area
                    .inline_edit
                    .as_mut()
                else {
                    return; // Discard old results received after closing with Esc
                };
                if state.generation != generation {
                    return;
                }
                state.busy = false;
                match result {
                    Ok(text) => state.proposal = Some(text),
                    Err(error) => state.error = Some(format!("{error:#}")),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Apply suggestions. Editor = 1 Transaction Replacement (⌘Z returns at once, version mismatch is safely discarded).
    /// Terminal = Insert generated command into input line (leaving execution to user Enter).
    pub(crate) fn accept_inline_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(state) = self.active_session_mut().editor_area.inline_edit.take() else {
            return;
        };
        let Some(proposal) = state.proposal else {
            self.active_session_mut().editor_area.inline_edit = Some(state); // If I don't have a proposal and am called, I won't do anything.
            return;
        };
        match &state.target {
            InlineEditTarget::Editor {
                range,
                buffer_version,
                ..
            } => {
                let Some(editor) = self.active_editor() else {
                    return;
                };
                let applied = editor.update(cx, |view, cx| {
                    if view.buffer().version() != *buffer_version {
                        return false;
                    }
                    view.apply_lsp_edits(vec![(range.clone(), proposal)], cx);
                    true
                });
                if !applied {
                    self.push_toast(
                        SharedString::from(i18n::t!("inline.buffer_changed")),
                        self.accent(),
                        cx,
                    );
                }
                if let Some(editor) = self.active_editor() {
                    let handle = editor.read(cx).focus_handle(cx);
                    window.focus(&handle, cx);
                }
            }
            InlineEditTarget::Terminal => {
                self.active_session_mut()
                    .terminal_dock
                    .update(cx, |dock, cx| dock.insert_text(&proposal, window, cx));
            }
        }
        cx.notify();
    }

    pub(crate) fn on_inline_edit_key_down(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let has_proposal = self
            .active_session_mut()
            .editor_area
            .inline_edit
            .as_ref()
            .is_some_and(|state| state.proposal.is_some());
        match event.keystroke.key.as_str() {
            "escape" => self.close_inline_edit(window, cx),
            "enter" => {
                if has_proposal {
                    self.accept_inline_edit(window, cx);
                } else {
                    self.execute_inline_edit(window, cx);
                }
            }
            "backspace" => {
                if let Some(state) = self.active_session_mut().editor_area.inline_edit.as_mut() {
                    if state.proposal.is_some() {
                        // Editing while a proposal is shown means "fix the instruction and retry" = discard the proposal and return to input.
                        state.proposal = None;
                    }
                    state.instruction.pop();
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
                if text.is_empty() || text.chars().any(char::is_control) {
                    return;
                }
                if let Some(state) = self.active_session_mut().editor_area.inline_edit.as_mut() {
                    if state.proposal.is_some() {
                        state.proposal = None;
                    }
                    state.instruction.push_str(text);
                    cx.notify();
                }
            }
        }
    }

    /// The ⌘I overlay (input bar + status line + diff preview), centered at the top like rename.
    pub(crate) fn render_inline_edit(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let state = self.active_session().editor_area.inline_edit.as_ref()?;
        let theme = self.theme.clone();
        let accent = self.accent();
        let display: SharedString = SharedString::from(state.instruction.clone());
        let placeholder = state.instruction.is_empty();
        let input_row = div()
            .flex()
            .items_center()
            .gap(px(6.))
            .h(px(30.))
            .px(px(10.))
            .text_size(px(12.5))
            .text_color(theme.fg0)
            .child(
                div()
                    .flex_none()
                    .text_size(px(11.))
                    .text_color(accent)
                    .child(SharedString::from(match &state.target {
                        InlineEditTarget::Editor { .. } => i18n::t!("inline.title", "key" => keymap_core::keystroke_label("ctrl-i")),
                        InlineEditTarget::Terminal => i18n::t!("inline.title_terminal", "key" => keymap_core::keystroke_label("ctrl-i")),
                    })),
            )
            .child(
                div()
                    .flex_1()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .when(placeholder, |element| {
                        element
                            .text_color(theme.fg2)
                            .child(SharedString::from(i18n::t!(
                                "inline.instruction_placeholder"
                            )))
                    })
                    .when(!placeholder, |element| element.child(display)),
            )
            .child(div().flex_none().w(px(1.5)).h(px(14.)).bg(accent));
        let mut card = div()
            .w(px(560.))
            .flex()
            .flex_col()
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
            .track_focus(&state.focus)
            .on_key_down(cx.listener(Self::on_inline_edit_key_down))
            .child(input_row);
        if state.busy {
            card = card.child(
                div()
                    .px(px(10.))
                    .pb(px(8.))
                    .text_size(px(11.))
                    .text_color(theme.fg2)
                    .child(SharedString::from(i18n::t!("inline.busy"))),
            );
        }
        if let Some(error) = &state.error {
            card = card.child(
                div()
                    .px(px(10.))
                    .pb(px(8.))
                    .text_size(px(11.))
                    .text_color(theme.err)
                    .child(SharedString::from(error.clone())),
            );
        }
        if let Some(proposal) = &state.proposal {
            // Editor = inline diff (- old / + new, middle elided); terminal = one generated command line.
            let preview_lines = match &state.target {
                InlineEditTarget::Editor { old_text, .. } => {
                    inline_edit_diff_lines(old_text, proposal, 14)
                }
                InlineEditTarget::Terminal => vec![format!("$ {proposal}")],
            };
            let mut body = div()
                .flex()
                .flex_col()
                .px(px(10.))
                .py(px(6.))
                .border_t_1()
                .border_color(theme.border)
                // Diff uses the code font (it used to hard-code Menlo, which only exists on macOS, O27).
                .font_family(ui::code_font(cx))
                .text_size(px(11.))
                .max_h(px(240.))
                .overflow_hidden();
            for line in preview_lines {
                let color = match line.chars().next() {
                    Some('+') => theme.ok,
                    Some('-') => theme.err,
                    Some('$') => theme.fg0,
                    _ => theme.fg2,
                };
                body = body.child(
                    div()
                        .whitespace_nowrap()
                        .text_color(color)
                        .child(SharedString::from(line)),
                );
            }
            let actions = div()
                .flex()
                .items_center()
                .justify_end()
                .gap(px(8.))
                .px(px(10.))
                .py(px(7.))
                .border_t_1()
                .border_color(theme.border)
                .child(
                    div()
                        .id("inline-accept")
                        .px(px(10.))
                        .py(px(3.))
                        .rounded(px(5.))
                        .bg(accent)
                        .text_size(px(11.5))
                        .text_color(gpui::white())
                        .cursor_pointer()
                        .child(SharedString::from(i18n::t!("inline.accept", "key" => keymap_core::keystroke_label("enter"))))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _, window, cx| this.accept_inline_edit(window, cx)),
                        ),
                )
                .child(
                    div()
                        .id("inline-reject")
                        .px(px(10.))
                        .py(px(3.))
                        .rounded(px(5.))
                        .border_1()
                        .border_color(theme.border)
                        .text_size(px(11.5))
                        .text_color(theme.fg1)
                        .cursor_pointer()
                        .child(SharedString::from(i18n::t!("inline.reject")))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _, window, cx| this.close_inline_edit(window, cx)),
                        ),
                );
            card = card.child(body).child(actions);
        }
        Some(
            div()
                .absolute()
                .top(px(96.))
                .left_0()
                .w_full()
                .flex()
                .justify_center()
                .child(card)
                .into_any_element(),
        )
    }

    // ── Todo board (M12-10) ──

    // Rail ☑ / action: toggle the board. Loaded when opened; mutually exclusive with the git panel.
}
