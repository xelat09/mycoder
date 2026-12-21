use super::*;

impl SettingsView {
    /// One token row: swatch + name + hex + "Reset" (if overridden). Clicking toggles the picker.
    pub(crate) fn token_row(
        &self,
        token: ThemeToken,
        is_overridden: bool,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let theme = self.theme.clone();
        let swatch_color = token.effective(&theme);
        let editing = self
            .color_editor
            .as_ref()
            .is_some_and(|editor| editor.token == token);
        let label = format!(
            "{} {}",
            token_label(token),
            theme_core::hex_string(swatch_color)
        );
        let row_focused =
            self.focus_run(move |view, window, cx| view.toggle_color_editor(token, window, cx));
        let reset_focused =
            is_overridden && self.focus_run(move |view, _, cx| view.reset_color(token, cx));
        self.focus_ring(
            row_focused,
            div()
                .id(("theme-token", token as usize))
                .role(Role::Button)
                .aria_label(label)
                .flex()
                .items_center()
                .gap(px(8.))
                .px(px(6.))
                .py(px(3.))
                .rounded(px(5.))
                .cursor_pointer()
                .when(editing, |element| element.bg(theme.bg3))
                .hover(|style| style.bg(theme.bg3))
                .child(
                    div()
                        .size(px(16.))
                        .flex_none()
                        .rounded(px(4.))
                        .border_1()
                        .border_color(theme.border)
                        .bg(swatch_color),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_size(px(12.))
                        .text_color(theme.fg0)
                        .child(SharedString::from(token_label(token))),
                )
                .child(
                    div()
                        .w(px(70.))
                        .flex_none()
                        .text_size(px(11.))
                        .font_family(ui::code_font(cx))
                        .text_color(theme.fg2)
                        .child(SharedString::from(theme_core::hex_string(swatch_color))),
                )
                // Keep the Reset column empty on non-overridden rows too (so hex doesn't shift when it appears/disappears).
                .child(
                    self.focus_ring(
                        reset_focused,
                        div()
                            .id(("theme-token-reset", token as usize))
                            .role(Role::Button)
                            .aria_label(i18n::t!("settings.theme_reset_one"))
                            .w(px(52.))
                            .flex_none()
                            .flex()
                            .justify_center()
                            .py(px(1.))
                            .rounded(px(4.))
                            .text_size(px(10.5))
                            .when(is_overridden, |element| {
                                element
                                    .text_color(theme.fg1)
                                    .hover(|style| style.bg(theme.bg2).text_color(theme.fg0))
                                    .child(SharedString::from(i18n::t!("settings.theme_reset_one")))
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(move |view, _, _window, cx| {
                                            cx.stop_propagation();
                                            view.reset_color(token, cx);
                                        }),
                                    )
                            }),
                    ),
                )
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |view, _, window, cx| {
                        view.toggle_color_editor(token, window, cx)
                    }),
                ),
        )
        .into_any_element()
    }

    /// Open a token's picker (click the same row again to close). Focus the hex input.
    pub(crate) fn toggle_color_editor(
        &mut self,
        token: ThemeToken,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self
            .color_editor
            .as_ref()
            .is_some_and(|editor| editor.token == token)
        {
            self.color_editor = None;
            cx.notify();
            return;
        }
        // Theme with just this token reset. A chat token's "don't paint" setting is represented by the chat surface color
        // with other overrides applied, so don't read it from the unoverridden theme.
        let mut restored = self.theme.clone();
        token.restore(&self.theme_base, &mut restored);
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        self.color_editor = Some(ColorEditor::new(
            token,
            token.effective(&self.theme),
            token.effective(&restored),
            focus,
        ));
        cx.notify();
    }

    /// Close the color editor (its ×, Esc in the hex field, and the keyboard stop share this).
    pub(crate) fn close_color_editor(&mut self, cx: &mut Context<Self>) {
        if self.color_editor.take().is_some() {
            cx.notify();
        }
    }

    /// Picker body (bordered card): saturation/value square + hue bar + preview (left = theme default,
    /// right = current color) + hex input + × in the top-right.
    pub(crate) fn render_color_editor(
        &self,
        editor: &ColorEditor,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let theme = self.theme.clone();
        let pure_hue = gpui::hsla(editor.hue, 1., 0.5, 1.);
        let white = gpui::hsla(0., 0., 1., 1.);
        let black = gpui::hsla(0., 0., 0., 1.);
        let square_bounds = editor.square_bounds.clone();
        let hue_bounds = editor.hue_bounds.clone();
        let marker_x = editor.saturation * SQUARE_WIDTH;
        let marker_y = (1. - editor.value) * SQUARE_HEIGHT;
        let hue_x = editor.hue * SQUARE_WIDTH;
        let dragging = editor.dragging.is_some();
        let view = cx.entity();
        // Only during a drag do we receive mouse move/up across the whole window. An element's on_mouse_move fires only
        // when that element is judged to be under the mouse, so the settings pane couldn't receive moves.
        let drag_listener = canvas(
            |_, _, _| {},
            move |_, _, window, _| {
                if !dragging {
                    return;
                }
                let move_view = view.clone();
                window.on_mouse_event(move |event: &MouseMoveEvent, phase, _window, cx| {
                    if phase == DispatchPhase::Bubble {
                        move_view.update(cx, |view, cx| view.on_color_drag_move(event, cx));
                    }
                });
                window.on_mouse_event(move |event: &MouseUpEvent, phase, _window, cx| {
                    if phase == DispatchPhase::Bubble && event.button == MouseButton::Left {
                        view.update(cx, |view, cx| view.finish_color_drag(cx));
                    }
                });
            },
        )
        .absolute()
        .size_0();
        let square = div()
            .id("theme-color-square")
            .role(Role::ColorWell)
            .aria_label(format!(
                "{} {}",
                token_label(editor.token),
                theme_core::hex_string(editor.color())
            ))
            .relative()
            .w(px(SQUARE_WIDTH))
            .h(px(SQUARE_HEIGHT))
            .rounded(px(4.))
            .overflow_hidden()
            .bg(pure_hue)
            .cursor_pointer()
            // Left → right: white to pure color; top → bottom: transparent to black (HSV saturation and value).
            .child(div().absolute().size_full().bg(linear_gradient(
                90.,
                linear_color_stop(white, 0.),
                linear_color_stop(white.alpha(0.), 1.),
            )))
            .child(div().absolute().size_full().bg(linear_gradient(
                180.,
                linear_color_stop(black.alpha(0.), 0.),
                linear_color_stop(black, 1.),
            )))
            .child(
                canvas(
                    move |bounds, _, _| square_bounds.set(Some(bounds)),
                    |_, _, _, _| {},
                )
                .absolute()
                .size_full(),
            )
            .child(
                div()
                    .absolute()
                    .left(px(marker_x - 5.))
                    .top(px(marker_y - 5.))
                    .size(px(10.))
                    .rounded(px(5.))
                    .border_2()
                    .border_color(white),
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|view, event: &gpui::MouseDownEvent, _window, cx| {
                    cx.stop_propagation();
                    view.start_color_drag(DragTarget::Square, event.position, cx);
                }),
            );
        // The hue bar joins six two-color gradient segments (gpui linear gradients support only two colors).
        let mut hue_bar = div()
            .id("theme-color-hue")
            .role(Role::ColorWell)
            .aria_label(format!(
                "{} {}",
                token_label(editor.token),
                theme_core::hex_string(editor.color())
            ))
            .relative()
            .flex()
            .w(px(SQUARE_WIDTH))
            .h(px(HUE_HEIGHT))
            .rounded(px(3.))
            .overflow_hidden()
            .cursor_pointer();
        for segment in 0..6 {
            let from = gpui::hsla(segment as f32 / 6., 1., 0.5, 1.);
            let to = gpui::hsla(((segment + 1) as f32 / 6.).min(0.9999), 1., 0.5, 1.);
            hue_bar = hue_bar.child(div().flex_1().h_full().bg(linear_gradient(
                90.,
                linear_color_stop(from, 0.),
                linear_color_stop(to, 1.),
            )));
        }
        let hue_bar = hue_bar
            .child(
                canvas(
                    move |bounds, _, _| hue_bounds.set(Some(bounds)),
                    |_, _, _, _| {},
                )
                .absolute()
                .size_full(),
            )
            .child(
                div()
                    .absolute()
                    .left(px(hue_x - 2.))
                    .top(px(-1.))
                    .w(px(4.))
                    .h(px(HUE_HEIGHT + 2.))
                    .rounded(px(2.))
                    .border_1()
                    .border_color(white),
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|view, event: &gpui::MouseDownEvent, _window, cx| {
                    cx.stop_propagation();
                    view.start_color_drag(DragTarget::Hue, event.position, cx);
                }),
            );
        // While not typing, show the current color dimmed (replaced from the first typed digit).
        let (hex_text, hex_color) = if editor.typed.is_empty() {
            let current = theme_core::hex_string(editor.color());
            (current.trim_start_matches('#').to_string(), theme.fg2)
        } else {
            (editor.typed.clone(), theme.fg0)
        };
        let hex_focus = editor.focus.clone();
        let hex_focused = self.focus_run(move |_view, window, cx| window.focus(&hex_focus, cx));
        let hex_field = div()
            .id("theme-color-hex")
            .role(Role::TextInput)
            .aria_label(i18n::t!("color.hex_placeholder"))
            .aria_placeholder(i18n::t!("color.hex_placeholder"))
            .track_focus(&editor.focus)
            .on_key_down(cx.listener(Self::on_color_editor_key_down))
            .flex()
            .items_center()
            .w(px(SIDE_WIDTH))
            .h(px(26.))
            .px(px(8.))
            .rounded(px(6.))
            .bg(theme.bg0)
            .border_1()
            .border_color(theme.border)
            .font_family(ui::code_font(cx))
            .text_size(px(12.))
            .child(div().text_color(theme.fg2).child("#"))
            .when(!editor.typed.is_empty(), |field| {
                field.child(
                    div()
                        .text_color(hex_color)
                        .child(SharedString::from(hex_text.clone())),
                )
            })
            .child(div().w(px(1.)).h(px(13.)).bg(self.accent))
            .when(editor.typed.is_empty(), |field| {
                field.child(
                    div()
                        .text_color(hex_color)
                        .child(SharedString::from(hex_text)),
                )
            });
        let hex_field = self.focus_ring(hex_focused, hex_field);
        // Split the preview in two: left = theme default (click to reset), right = current color.
        let token = editor.token;
        let default_focused = self.focus_run(move |view, _, cx| view.reset_color(token, cx));
        let preview = div()
            .flex()
            .w(px(SIDE_WIDTH))
            .h(px(36.))
            .rounded(px(6.))
            .overflow_hidden()
            .border_1()
            .border_color(theme.border)
            .child(
                self.focus_ring(
                    default_focused,
                    div()
                        .id("theme-color-default")
                        .role(Role::Button)
                        .aria_label(i18n::t!("settings.theme_color_default"))
                        .flex_1()
                        .h_full()
                        .bg(editor.default)
                        .cursor_pointer()
                        .tooltip(ui::Tooltip::text(
                            i18n::t!("settings.theme_color_default"),
                            theme.clone(),
                        ))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |view, _, _window, cx| view.reset_color(token, cx)),
                        ),
                ),
            )
            .child(div().flex_1().h_full().bg(editor.color()));
        let close_focused = self.focus_run(|view, _, cx| view.close_color_editor(cx));
        let close = self.focus_ring(
            close_focused,
            div()
                .id("theme-color-close")
                .role(Role::Button)
                .aria_label(i18n::t!("settings.theme_color_close"))
                .absolute()
                .top(px(6.))
                .right(px(6.))
                .size(px(20.))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(4.))
                .group("theme-color-close")
                .cursor_pointer()
                .hover(|style| style.bg(theme.bg3))
                .tooltip(ui::Tooltip::text(
                    i18n::t!("settings.theme_color_close"),
                    theme.clone(),
                ))
                // SVG doesn't inherit the parent's text color (it won't draw without its own text_color).
                .child(
                    svg()
                        .path("icons/x.svg")
                        .size(px(12.))
                        .text_color(theme.fg2)
                        .group_hover("theme-color-close", |style| style.text_color(theme.fg0)),
                )
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|view, _, _window, cx| view.close_color_editor(cx)),
                ),
        );
        div()
            .relative()
            .flex()
            // When narrow, wrap the preview and hex input below the square.
            .flex_wrap()
            .gap_x(px(14.))
            .gap_y(px(10.))
            .ml(px(30.))
            .mt(px(4.))
            .mb(px(8.))
            .p(px(12.))
            .pr(px(36.))
            .rounded(px(8.))
            .bg(theme.bg1)
            .border_1()
            .border_color(theme.border)
            .child(drag_listener)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(10.))
                    .child(square)
                    .child(hue_bar),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(preview)
                    .child(hex_field),
            )
            .child(close)
            .into_any_element()
    }

    fn start_color_drag(
        &mut self,
        target: DragTarget,
        position: Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        if let Some(editor) = self.color_editor.as_mut() {
            editor.dragging = Some(target);
            editor.pick_at(target, position);
            cx.notify();
        }
    }

    /// Movement during a drag (received across the whole window = follows even outside the square). Move only the preview and
    /// save once on release (don't write settings.json on every move).
    fn on_color_drag_move(&mut self, event: &MouseMoveEvent, cx: &mut Context<Self>) {
        let Some(target) = self
            .color_editor
            .as_ref()
            .and_then(|editor| editor.dragging)
        else {
            return;
        };
        // A move arriving after release outside the window is treated as a release.
        if event.pressed_button != Some(MouseButton::Left) {
            self.finish_color_drag(cx);
            return;
        }
        if let Some(editor) = self.color_editor.as_mut() {
            editor.pick_at(target, event.position);
            cx.notify();
        }
    }

    /// End of a drag (delivered wherever in the window the button is released). Save the resulting color.
    fn finish_color_drag(&mut self, cx: &mut Context<Self>) {
        let dragging = self
            .color_editor
            .as_mut()
            .and_then(|editor| editor.dragging.take())
            .is_some();
        if dragging {
            self.commit_color(cx);
        }
    }

    /// Keys for the hex field: hex digits up to 8, ⌘V to paste, Enter to save, Esc to close.
    fn on_color_editor_key_down(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(editor) = self.color_editor.as_mut() else {
            return;
        };
        let modifiers = event.keystroke.modifiers;
        match event.keystroke.key.as_str() {
            "escape" => {
                self.close_color_editor(cx);
                // The field is about to disappear: keep keyboard navigation on the pane.
                window.focus(&self.focus_handle, cx);
            }
            "enter" => {
                // Save only when 6 or 8 digits are complete (don't accept 3-digit shorthand or partial input).
                if let Some(color) = editor.typed_color() {
                    editor.show_color(color);
                    self.commit_color(cx);
                }
            }
            "backspace" => {
                editor.typed.pop();
            }
            "v" if modifiers.secondary(cx) => {
                if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
                    editor.typed.clear();
                    editor.type_digits(&text);
                }
            }
            _ => {
                if modifiers.platform || modifiers.control || modifiers.function {
                    return;
                }
                // Keystrokes without key_char (e.g., synthetic test keystrokes) treat a one-character key name as the character.
                let text = match &event.keystroke.key_char {
                    Some(text) => text.clone(),
                    None if event.keystroke.key.chars().count() == 1 => event.keystroke.key.clone(),
                    None => return,
                };
                editor.type_digits(&text);
            }
        }
        cx.stop_propagation();
        cx.notify();
    }

    /// Save the picker color to `theme_overrides.<theme name>.<token>` (applies to all views immediately).
    /// If it matches the theme default, remove the override (don't leave a "Reset" for an identical color).
    fn commit_color(&mut self, cx: &mut Context<Self>) {
        let Some(editor) = self.color_editor.as_mut() else {
            return;
        };
        editor.typed.clear();
        let color = theme_core::hex_string(editor.color());
        let value = (color != theme_core::hex_string(editor.default)).then_some(color);
        let key = editor.token.key();
        let theme_name = self.theme.name.to_string();
        let result = set_theme_override(cx, &theme_name, key, value.as_deref());
        self.report_save(result, cx);
        cx.notify();
    }

    /// Reset one token to the theme default. If that token's picker is open, align it with the default color.
    fn reset_color(&mut self, token: ThemeToken, cx: &mut Context<Self>) {
        let theme_name = self.theme.name.to_string();
        let result = set_theme_override(cx, &theme_name, token.key(), None);
        self.report_save(result, cx);
        if let Some(editor) = self
            .color_editor
            .as_mut()
            .filter(|editor| editor.token == token)
        {
            let default = editor.default;
            editor.show_color(default);
        }
        cx.notify();
    }

    /// Reset all colors of the selected theme to their defaults.
    pub(crate) fn reset_all_colors(&mut self, cx: &mut Context<Self>) {
        let theme_name = self.theme.name.to_string();
        let result = forget_theme_overrides(cx, &theme_name);
        self.report_save(result, cx);
        self.color_editor = None;
        cx.notify();
    }
}
