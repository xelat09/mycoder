//! Preferences rows for the terminal (color scheme, shell, Ghostty import) and folder pickers.

use super::*;
use gpui::{Div, MouseButton, Role};

impl SettingsView {
    /// Terminal color-scheme file (O25): "Choose..." / "Reset to Default". The subtitle shows the
    /// current filename (or a default description).
    pub(crate) fn terminal_color_scheme_row(
        &self,
        settings: &Settings,
        cx: &mut Context<Self>,
    ) -> Div {
        let theme = self.theme.clone();
        let small_button = |id: &'static str, label: String| {
            div()
                .id(id)
                .role(Role::Button)
                .aria_label(label.clone())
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
        let current = settings.terminal_color_scheme.trim().to_string();
        let pick_focused = self.focus_run(|view, _, cx| view.pick_terminal_color_scheme(cx));
        let reset_focused = !current.is_empty()
            && self
                .focus_run(|view, _, cx| view.reset_terminal_setting("terminal_color_scheme", cx));
        let control = div()
            .flex()
            .items_center()
            .gap(px(6.))
            .child(
                self.focus_ring(
                    pick_focused,
                    small_button(
                        "terminal-color-scheme-pick",
                        i18n::t!("settings.terminal_color_scheme_pick"),
                    ),
                )
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|view, _, _window, cx| view.pick_terminal_color_scheme(cx)),
                ),
            )
            .when(!current.is_empty(), |row| {
                row.child(
                    self.focus_ring(
                        reset_focused,
                        small_button(
                            "terminal-color-scheme-reset",
                            i18n::t!("settings.terminal_color_scheme_reset"),
                        ),
                    )
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|view, _, _window, cx| {
                            view.reset_terminal_setting("terminal_color_scheme", cx);
                        }),
                    ),
                )
            })
            .into_any_element();
        let sub = if current.is_empty() {
            i18n::t!("settings.terminal_color_scheme_default")
        } else {
            std::path::Path::new(&current)
                .file_name()
                .map(|name| name.to_string_lossy().to_string())
                .unwrap_or(current)
        };
        self.pref_row_with_keywords(
            &[
                "terminal_color_scheme",
                "ghostty",
                "iterm",
                "windows terminal",
            ],
            i18n::t!("settings.pref_terminal_color_scheme"),
            Some(sub),
            control,
        )
    }

    /// Import from Ghostty (O45, H14): copy Ghostty's font, size, cursor, and colors into the
    /// terminal settings.
    pub(crate) fn ghostty_import_row(&self, cx: &mut Context<Self>) -> Div {
        let theme = self.theme.clone();
        let label = i18n::t!("settings.ghostty_import");
        let focused = self.focus_run(|view, _, cx| view.import_ghostty(cx));
        let control = self
            .focus_ring(
                focused,
                div()
                    .id("terminal-ghostty-import")
                    .role(Role::Button)
                    .aria_label(label.clone())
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
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|view, _, _window, cx| view.import_ghostty(cx)),
                    ),
            )
            .into_any_element();
        self.pref_row_with_keywords(
            &[
                "ghostty",
                "import",
                "terminal_font_family",
                "terminal_color_scheme",
            ],
            i18n::t!("settings.pref_ghostty_import"),
            Some(i18n::t!("settings.pref_ghostty_import_sub")),
            control,
        )
    }

    /// Read the Ghostty config and write only the values found there into the user's settings.json
    /// (O45, H14).
    fn import_ghostty(&mut self, cx: &mut Context<Self>) {
        let imported = settings_core::ghostty::read().map(|(_, imported)| imported);
        self.apply_ghostty_import(imported, cx);
    }

    /// Write everything read in one pass and report what was imported (`None` = no config found).
    pub(crate) fn apply_ghostty_import(
        &mut self,
        imported: Option<settings_core::ghostty::GhosttyTerminal>,
        cx: &mut Context<Self>,
    ) {
        let Some(imported) = imported else {
            cx.emit(SettingsViewEvent::Notice(
                i18n::t!("settings.ghostty_not_found").into(),
            ));
            return;
        };
        let mut values = Vec::new();
        let mut items = Vec::new();
        if let Some(family) = imported.font_family {
            values.push(("terminal_font_family", serde_json::Value::String(family)));
            items.push(i18n::t!("settings.ghostty_item_font"));
        }
        if let Some(size) = imported.font_size {
            values.push(("terminal_font_size", serde_json::json!(size)));
            items.push(i18n::t!("settings.ghostty_item_size"));
        }
        if let Some(cursor) = imported.cursor {
            values.push((
                "terminal_cursor",
                serde_json::Value::String(cursor.to_string()),
            ));
            items.push(i18n::t!("settings.ghostty_item_cursor"));
        }
        if let Some(scheme) = imported.color_scheme {
            values.push((
                "terminal_color_scheme",
                serde_json::Value::String(scheme.display().to_string()),
            ));
            items.push(i18n::t!("settings.ghostty_item_colors"));
        }
        if values.is_empty() {
            cx.emit(SettingsViewEvent::Notice(
                i18n::t!("settings.ghostty_nothing").into(),
            ));
            return;
        }
        match set_user_values(cx, values) {
            Ok(()) => cx.emit(SettingsViewEvent::Notice(
                i18n::t!("settings.ghostty_imported", "items" => items.join("·")).into(),
            )),
            Err(error) => cx.emit(SettingsViewEvent::SaveFailed(save_failure_message(&error))),
        }
        cx.notify();
    }

    /// Local terminal shell (O25): "Choose..." (shell's picker) / "Reset to Default". The subtitle
    /// shows the current shell.
    pub(crate) fn terminal_shell_row(&self, settings: &Settings, cx: &mut Context<Self>) -> Div {
        let theme = self.theme.clone();
        let small_button = |id: &'static str, label: String| {
            div()
                .id(id)
                .role(Role::Button)
                .aria_label(label.clone())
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
        let current = settings.terminal_shell.trim().to_string();
        let pick_focused = self.focus_run(|_view, _, cx| cx.emit(SettingsViewEvent::PickShell));
        let reset_focused = !current.is_empty()
            && self.focus_run(|view, _, cx| view.reset_terminal_setting("terminal_shell", cx));
        let control = div()
            .flex()
            .items_center()
            .gap(px(6.))
            .child(
                self.focus_ring(
                    pick_focused,
                    small_button(
                        "terminal-shell-pick",
                        i18n::t!("settings.terminal_shell_pick"),
                    ),
                )
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|_, _, _window, cx| cx.emit(SettingsViewEvent::PickShell)),
                ),
            )
            .when(!current.is_empty(), |row| {
                row.child(
                    self.focus_ring(
                        reset_focused,
                        small_button(
                            "terminal-shell-reset",
                            i18n::t!("settings.terminal_shell_reset"),
                        ),
                    )
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|view, _, _window, cx| {
                            view.reset_terminal_setting("terminal_shell", cx);
                        }),
                    ),
                )
            })
            .into_any_element();
        let sub = if current.is_empty() {
            i18n::t!("settings.terminal_shell_default")
        } else {
            current
        };
        self.pref_row_with_keywords(
            &["terminal_shell", "shell", "zsh", "bash", "fish", "pwsh"],
            i18n::t!("settings.pref_terminal_shell"),
            Some(sub),
            control,
        )
    }

    /// Choose a terminal color-scheme file (Ghostty theme, Windows Terminal JSON, or `.itermcolors`).
    fn pick_terminal_color_scheme(&mut self, cx: &mut Context<Self>) {
        let receiver = cx.prompt_for_paths(gpui::PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(SharedString::from(i18n::t!(
                "settings.terminal_color_scheme_pick"
            ))),
        });
        cx.spawn(async move |view, cx| {
            let Ok(Ok(Some(paths))) = receiver.await else {
                return;
            };
            let Some(path) = paths.into_iter().next() else {
                return;
            };
            let updated = view.update(cx, |view, cx| {
                let result = set_user_value(
                    cx,
                    "terminal_color_scheme",
                    serde_json::Value::String(path.display().to_string()),
                );
                view.report_save(result, cx);
                cx.notify();
            });
            if let Err(error) = updated {
                eprintln!("could not save terminal colors: {error:#}");
            }
        })
        .detach();
    }

    /// Clear a terminal setting back to its default (mouse and keyboard share this).
    fn reset_terminal_setting(&mut self, key: &str, cx: &mut Context<Self>) {
        let result = set_user_value(cx, key, serde_json::Value::String(String::new()));
        self.report_save(result, cx);
        cx.notify();
    }

    /// Choose the chat storage folder with a folder picker. Don't move existing chats (only newly
    /// created chats use the new location).
    pub(crate) fn pick_chat_directory(&mut self, cx: &mut Context<Self>) {
        let receiver = cx.prompt_for_paths(gpui::PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some(SharedString::from(i18n::t!("settings.chat_directory_pick"))),
        });
        cx.spawn(async move |view, cx| {
            if let Ok(Ok(Some(paths))) = receiver.await {
                if let Some(path) = paths.into_iter().next() {
                    let _ = view.update(cx, |view, cx| {
                        let result = set_nested_user_value(
                            cx,
                            "chat",
                            "directory",
                            serde_json::Value::String(path.display().to_string()),
                        );
                        view.report_save(result, cx);
                        cx.notify();
                    });
                }
            }
        })
        .detach();
    }
}
