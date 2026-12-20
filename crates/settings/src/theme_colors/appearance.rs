use super::*;
use crate::set_user_value;
use crate::Density;
use gpui::FontWeight;

impl SettingsView {
    /// "Appearance" section. Themes are shown as a row of chips; clicking applies immediately and
    /// saves to settings.json. Applying (propagating to all views) needs the shell's apply_theme, so
    /// raise [`SettingsViewEvent::SelectTheme`].
    pub(crate) fn appearance_section(&self, settings: &Settings, cx: &mut Context<Self>) -> Div {
        let theme = self.theme.clone();
        let (user_font_size, agent_font_size) = settings.agent_font_sizes();
        let accent = self.accent;
        let current = settings.theme.as_str();
        let mut chips = div().flex().flex_wrap().gap(px(4.));
        for (index, (display, source)) in self.themes.iter().enumerate() {
            // settings.json stores the id for built-ins (e.g. mycoder-dark) and the display name
            // for bundled/user themes. resolve accepts either, so match both when checking which is
            // selected.
            let selected = current == display.as_ref()
                || matches!(source, theme_core::ThemeSource::BuiltIn(id) if current == *id);
            let source = source.clone();
            chips = chips.child(
                div()
                    .id(("theme-chip", index))
                    .px(px(9.))
                    .py(px(3.))
                    .rounded(px(5.))
                    .text_size(px(11.5))
                    .when(selected, |element| {
                        element.bg(accent.alpha(0.16)).text_color(accent)
                    })
                    .when(!selected, |element| {
                        element
                            .text_color(theme.fg2)
                            .cursor_pointer()
                            .hover(|style| style.bg(theme.bg3).text_color(theme.fg0))
                    })
                    .child(display.clone())
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |_, _, _window, cx| {
                            cx.emit(SettingsViewEvent::SelectTheme(source.clone()))
                        }),
                    ),
            );
        }
        let open_json = div()
            .id("open-settings-json")
            .px(px(8.))
            .py(px(3.))
            .rounded(px(5.))
            .border_1()
            .border_color(theme.border)
            .text_size(px(11.))
            .text_color(theme.fg1)
            .cursor_pointer()
            .hover(|style| style.bg(theme.bg3).text_color(theme.fg0))
            .child(SharedString::from(i18n::t!("settings.open_json_button")))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|_, _, _window, cx| cx.emit(SettingsViewEvent::OpenSettingsJson)),
            )
            .into_any_element();
        div()
            .flex()
            .flex_col()
            .gap(px(6.))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(3.))
                    .child(
                        div()
                            .text_size(px(13.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.fg1)
                            .child(SharedString::from(i18n::t!("settings.appearance_heading"))),
                    )
                    // While searching, the results pane shows the page name, so omit the page
                    // heading (O27).
                    .when(self.searching(), |heading| heading.hidden()),
            )
            // There is one chip per theme, so they won't fit in a right column. Use a two-tier
            // container. Below the chips, put "Customize Colors" for editing the selected theme's
            // colors one by one (hidden while searching).
            .child(
                self.pref_stack(
                    i18n::t!("settings.theme_label"),
                    None,
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(10.))
                        .child(chips)
                        .when(!self.searching(), |element| {
                            element.child(self.theme_details(settings, cx))
                        })
                        .into_any_element(),
                ),
            )
            // Fonts (O27): choose from installed fonts. Empty = bundled default (the terminal uses
            // the code font).
            .child(self.font_row(
                "ui_font_family",
                i18n::t!("settings.font_ui"),
                &settings.ui_font_family,
                i18n::t!("settings.font_default"),
                cx,
            ))
            .child(self.font_row(
                "code_font_family",
                i18n::t!("settings.font_code"),
                &settings.code_font_family,
                i18n::t!("settings.font_default"),
                cx,
            ))
            .child(self.font_row(
                "terminal_font_family",
                i18n::t!("settings.font_terminal"),
                &settings.terminal_font_family,
                i18n::t!("settings.font_terminal_default"),
                cx,
            ))
            .child(self.stepper_row(
                "agent_user_font_size",
                i18n::t!("settings.pref_agent_user_font_size"),
                f64::from(user_font_size),
                8.0,
                32.0,
                1.0,
                false,
                cx,
            ))
            .child(self.stepper_row(
                "agent_font_size",
                i18n::t!("settings.pref_agent_font_size"),
                f64::from(agent_font_size),
                8.0,
                32.0,
                1.0,
                false,
                cx,
            ))
            // Row density (O27): row height of the Explorer, pickers, search results, and Fleet
            // tasks.
            .child(self.segmented_row_with(
                "density",
                i18n::t!("settings.density_label"),
                None,
                &[
                    ("compact", i18n::t!("settings.density_compact")),
                    ("cozy", i18n::t!("settings.density_cozy")),
                ],
                match settings.density {
                    Density::Compact => "compact",
                    Density::Cozy => "cozy",
                },
                false,
                cx,
            ))
            .child(self.pref_row(i18n::t!("settings.open_json"), None, open_json))
    }

    /// One font row (O27): the subtitle shows the current font (or a default description if empty);
    /// on the right are "Choose..." (the shell's picker) and "Reset to Default" (only when a setting
    /// is present).
    fn font_row(
        &self,
        key: &'static str,
        label: String,
        current: &str,
        default_sub: String,
        cx: &mut Context<Self>,
    ) -> Div {
        let theme = self.theme.clone();
        let small_button = |id: String, label: String| {
            div()
                .id(SharedString::from(id))
                .px(px(8.))
                .py(px(3.))
                .rounded(px(5.))
                .border_1()
                .border_color(theme.border)
                .text_size(px(11.))
                .text_color(theme.fg1)
                .cursor_pointer()
                .hover(|style| style.bg(theme.bg3).text_color(theme.fg0))
                .child(SharedString::from(label))
        };
        let current = current.trim().to_string();
        let control = div()
            .flex()
            .items_center()
            .gap(px(6.))
            .child(
                small_button(format!("font-pick-{key}"), i18n::t!("settings.font_pick"))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |_, _, _window, cx| {
                            cx.emit(SettingsViewEvent::PickFont { key })
                        }),
                    ),
            )
            .when(!current.is_empty(), |row| {
                row.child(
                    small_button(format!("font-reset-{key}"), i18n::t!("settings.font_reset"))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |view, _, _window, cx| {
                                let result = set_user_value(
                                    cx,
                                    key,
                                    serde_json::Value::String(String::new()),
                                );
                                view.report_save(result, cx);
                                cx.notify();
                            }),
                        ),
                )
            })
            .into_any_element();
        let sub = if current.is_empty() {
            default_sub
        } else {
            current
        };
        self.pref_row_with_keywords(&[key, "font"], label, Some(sub), control)
    }
}
