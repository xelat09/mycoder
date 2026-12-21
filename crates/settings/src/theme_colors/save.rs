use super::*;

impl SettingsView {
    /// Open / close "Change individual colors" (the toggle and its keyboard stop share this).
    pub(crate) fn toggle_theme_details(&mut self, cx: &mut Context<Self>) {
        self.theme_details_open = !self.theme_details_open;
        if !self.theme_details_open {
            self.color_editor = None;
            self.theme_save = None;
        }
        cx.notify();
    }

    /// "Change individual colors" placed under the theme chip. When open, shows the selected theme's colors grouped by category.
    pub(crate) fn theme_details(&self, settings: &Settings, cx: &mut Context<Self>) -> Div {
        let theme = self.theme.clone();
        let open = self.theme_details_open;
        let overridden: Vec<String> = settings
            .theme_override_pairs(theme.name.as_ref())
            .into_iter()
            .map(|(key, _)| key)
            .collect();
        let toggle_label = i18n::t!("settings.theme_details");
        let toggle_focused = self.focus_run(|view, _, cx| view.toggle_theme_details(cx));
        let toggle = div()
            .id("theme-details-toggle")
            .role(Role::Button)
            .aria_label(toggle_label.clone())
            .aria_expanded(open)
            .flex()
            .items_center()
            .gap(px(4.))
            .text_size(px(11.5))
            .text_color(theme.fg1)
            .cursor_pointer()
            .hover(|style| style.text_color(theme.fg0))
            // ▸ and ▾ have different advance widths, so text shifts when toggling. Use fixed-width icons.
            .child(
                svg()
                    .path(if open {
                        "icons/chevron-down.svg"
                    } else {
                        "icons/chevron-right.svg"
                    })
                    .size(px(12.))
                    .flex_none()
                    .text_color(theme.fg2),
            )
            .child(SharedString::from(toggle_label))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|view, _, _window, cx| view.toggle_theme_details(cx)),
            );
        let toggle = self.focus_ring(toggle_focused, toggle);
        let mut details = div().flex().flex_col().gap(px(8.)).child(toggle);
        if !open {
            return details;
        }
        for group in GROUPS {
            let mut rows = div().flex().flex_col().gap(px(2.)).child(
                div()
                    .text_size(px(10.5))
                    .text_color(theme.fg2)
                    .child(SharedString::from(group_label(group))),
            );
            for token in ThemeToken::ALL
                .into_iter()
                .filter(|token| token_group(*token) == group)
            {
                let is_overridden = overridden.iter().any(|key| key == token.key());
                rows = rows.child(self.token_row(token, is_overridden, cx));
                if let Some(editor) = self
                    .color_editor
                    .as_ref()
                    .filter(|editor| editor.token == token)
                {
                    rows = rows.child(self.render_color_editor(editor, cx));
                }
            }
            details = details.child(rows);
        }
        let reset_all_label = i18n::t!("settings.theme_reset_all");
        let reset_all_focused =
            !overridden.is_empty() && self.focus_run(|view, _, cx| view.reset_all_colors(cx));
        let reset_all = self.focus_ring(
            reset_all_focused,
            div()
                .id("theme-reset-all")
                .role(Role::Button)
                .aria_label(reset_all_label.clone())
                .aria_disabled(overridden.is_empty())
                .px(px(8.))
                .py(px(3.))
                .rounded(px(5.))
                .border_1()
                .border_color(theme.border)
                .text_size(px(11.))
                .when(overridden.is_empty(), |element| {
                    element.text_color(theme.fg2)
                })
                .when(!overridden.is_empty(), |element| {
                    element
                        .text_color(theme.fg1)
                        .cursor_pointer()
                        .hover(|style| style.bg(theme.bg3).text_color(theme.fg0))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|view, _, _window, cx| view.reset_all_colors(cx)),
                        )
                })
                .child(SharedString::from(reset_all_label)),
        );
        let saving = self.theme_save.is_some();
        let save_as_label = i18n::t!("settings.theme_save_as");
        let save_as_focused = self.focus_run(|view, window, cx| view.toggle_theme_save(window, cx));
        let save_as = self.focus_ring(
            save_as_focused,
            div()
                .id("theme-save-as")
                .role(Role::Button)
                .aria_label(save_as_label.clone())
                .aria_expanded(saving)
                .px(px(8.))
                .py(px(3.))
                .rounded(px(5.))
                .border_1()
                .border_color(theme.border)
                .text_size(px(11.))
                .text_color(if saving { theme.fg0 } else { theme.fg1 })
                .when(saving, |element| element.bg(theme.bg3))
                .cursor_pointer()
                .hover(|style| style.bg(theme.bg3).text_color(theme.fg0))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|view, _, window, cx| view.toggle_theme_save(window, cx)),
                )
                .child(SharedString::from(save_as_label)),
        );
        details = details.child(div().flex().gap(px(6.)).child(save_as).child(reset_all));
        if let Some(form) = self.theme_save.as_ref() {
            details = details.child(self.render_theme_save(form, cx));
        }
        details
    }

    /// Chip for the current theme (display name, source). Built-ins use the id; for others the display name equals the theme name.
    fn current_theme_entry(&self) -> Option<(SharedString, ThemeSource)> {
        let name = self.theme_base.name.as_ref();
        self.themes
            .iter()
            .find(|(display, source)| {
                display.as_ref() == name
                    || matches!(source, ThemeSource::BuiltIn(id) if *id == name)
            })
            .cloned()
    }

    /// Close the "Save as My Theme" name input (its Cancel button, Esc and the keyboard stop share this).
    pub(crate) fn close_theme_save(&mut self, cx: &mut Context<Self>) {
        if self.theme_save.take().is_some() {
            cx.notify();
        }
    }

    /// Open the "Save as My Theme" name input (press again to close). When using one of your own themes,
    /// start with that name (saving as-is rewrites that theme). Otherwise start with "<theme name> Custom".
    pub(crate) fn toggle_theme_save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.theme_save.take().is_some() {
            cx.notify();
            return;
        }
        let initial = match self.current_theme_entry() {
            Some((display, ThemeSource::User(_))) => display.to_string(),
            Some((display, ThemeSource::BuiltIn(_))) => {
                i18n::t!("settings.theme_save_default_name", "name" => display.as_ref())
            }
            None => i18n::t!(
                "settings.theme_save_default_name",
                "name" => self.theme_base.name.as_ref()
            ),
        };
        let theme = self.theme.clone();
        let accent = self.accent;
        let name = cx.new(|cx| {
            let mut input = EditorView::plain(theme, accent, true, cx);
            input.set_plain_text(&initial, cx);
            input
        });
        cx.subscribe(&name, |view, _input, event, cx| {
            if matches!(event, ComposerEvent::Submit) {
                view.save_theme_as(cx);
            }
        })
        .detach();
        window.focus(&name.read(cx).focus_handle(cx), cx);
        self.theme_save = Some(ThemeSaveForm { name, error: None });
        cx.notify();
    }

    /// Name input row: field + Save + Cancel (Enter saves, Esc closes). If the name is unusable, show the reason below.
    fn render_theme_save(&self, form: &ThemeSaveForm, cx: &mut Context<Self>) -> gpui::AnyElement {
        let theme = self.theme.clone();
        let accent = self.accent;
        let button = |id: &'static str, text: String, primary: bool| {
            div()
                .id(id)
                .role(Role::Button)
                .aria_label(text.clone())
                .px(px(10.))
                .py(px(3.))
                .rounded(px(5.))
                .border_1()
                .border_color(if primary { accent } else { theme.border })
                .when(primary, |element| element.bg(accent.alpha(0.16)))
                .text_size(px(11.))
                .text_color(if primary { accent } else { theme.fg1 })
                .cursor_pointer()
                .hover(|style| style.bg(theme.bg3))
                .child(SharedString::from(text))
        };
        let field = div()
            .w(px(240.))
            .h(px(30.))
            .px(px(8.))
            .py(px(4.))
            .rounded(px(6.))
            .border_1()
            .border_color(theme.border)
            .bg(theme.bg0)
            .overflow_hidden()
            .child(form.name.clone());
        div()
            .flex()
            .flex_col()
            .gap(px(4.))
            .capture_key_down(cx.listener(|view, event: &KeyDownEvent, _window, cx| {
                if event.keystroke.key == "escape" {
                    view.close_theme_save(cx);
                    cx.stop_propagation();
                }
            }))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .child(field)
                    .child({
                        let focused = self.focus_run(|view, _, cx| view.save_theme_as(cx));
                        self.focus_ring(
                            focused,
                            button(
                                "theme-save-confirm",
                                i18n::t!("settings.theme_save_confirm"),
                                true,
                            ),
                        )
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|view, _, _window, cx| view.save_theme_as(cx)),
                        )
                    })
                    .child({
                        let focused = self.focus_run(|view, _, cx| view.close_theme_save(cx));
                        self.focus_ring(
                            focused,
                            button(
                                "theme-save-cancel",
                                i18n::t!("settings.theme_save_cancel"),
                                false,
                            ),
                        )
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|view, _, _window, cx| view.close_theme_save(cx)),
                        )
                    }),
            )
            .when_some(form.error.clone(), |element, error| {
                element.child(
                    div()
                        .text_size(px(11.))
                        .text_color(theme.err)
                        .child(SharedString::from(error)),
                )
            })
            .into_any_element()
    }

    /// Write the current colors (theme with overrides) to themes/ as a user theme with the entered name and switch to it.
    /// Remove the overrides on the original theme (don't keep the same colors in two places; restore the original theme's colors). The name must not
    /// duplicate another theme. If it matches the current user theme's name, rewrite that file.
    pub(crate) fn save_theme_as(&mut self, cx: &mut Context<Self>) {
        let Some(form) = self.theme_save.as_ref() else {
            return;
        };
        let name = form.name.read(cx).plain_text().trim().to_string();
        if name.is_empty() {
            self.show_theme_save_error(i18n::t!("settings.theme_save_name_empty"), cx);
            return;
        }
        let Some(dir) = user_themes_dir(cx) else {
            return;
        };
        let mut theme = self.theme.clone();
        theme.name = name.clone().into();
        let result = match self.current_theme_entry() {
            Some((display, ThemeSource::User(path))) if display.as_ref() == name => {
                theme_core::write_user_theme(&path, &theme).map(|()| path)
            }
            _ if theme_core::theme_name_taken(&name, Some(&dir)) => {
                self.show_theme_save_error(i18n::t!("settings.theme_save_name_taken"), cx);
                return;
            }
            _ => theme_core::save_new_user_theme(&dir, &theme),
        };
        let path = match result {
            Ok(path) => path,
            Err(error) => {
                cx.emit(SettingsViewEvent::SaveFailed(save_failure_message(&error)));
                return;
            }
        };
        let previous = self.theme.name.to_string();
        let forgotten = forget_theme_overrides(cx, &previous);
        self.report_save(forgotten, cx);
        self.theme_save = None;
        self.color_editor = None;
        self.themes = theme_core::available_themes(Some(&dir));
        cx.emit(SettingsViewEvent::SelectTheme(ThemeSource::User(path)));
        cx.notify();
    }

    /// For development (isolated offscreen capture): on the Appearance page, open "Change individual colors" and the name input, then enter `name`.
    #[cfg(debug_assertions)]
    pub fn debug_open_theme_save(
        &mut self,
        name: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.select_page(crate::SettingsPage::Appearance, cx);
        self.theme_details_open = true;
        self.theme_save = None;
        self.toggle_theme_save(window, cx);
        if !name.is_empty() {
            if let Some(form) = self.theme_save.as_ref() {
                form.name
                    .update(cx, |input, cx| input.set_plain_text(name, cx));
            }
        }
        self.page_scroll.scroll_to_bottom();
    }

    /// For development (isolated offscreen capture): press "Save" in the name input.
    #[cfg(debug_assertions)]
    pub fn debug_submit_theme_save(&mut self, cx: &mut Context<Self>) {
        self.save_theme_as(cx);
    }

    fn show_theme_save_error(&mut self, error: String, cx: &mut Context<Self>) {
        if let Some(form) = self.theme_save.as_mut() {
            form.error = Some(error);
        }
        cx.notify();
    }
}
