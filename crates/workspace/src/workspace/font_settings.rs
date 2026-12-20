//! Pass font settings (O27) from settings.json into the `ui::FontFamilies` global.
//!
//! Consumers (the editor, Agent panel, diffs, the terminal search field, etc.) fetch fonts via
//! `ui::ui_font` / `ui::code_font`, so replacing the global here takes effect on the next draw.
//! The terminal body gets its appearance from the same setting (`code_font_family`) via
//! `terminal_settings`.

use crate::workspace::*;

/// Build the font families from settings (empty means the bundled defaults).
pub(crate) fn font_families_from(settings: &settings::Settings) -> ui::FontFamilies {
    ui::FontFamilies::new(&settings.ui_font_family, &settings.code_font_family)
}

/// Hook up once at startup (called from main): install the current settings and replace them
/// whenever the settings change.
pub fn install_font_settings(cx: &mut App) {
    refresh_font_settings(cx);
    cx.observe_global::<settings::SettingsGlobal>(refresh_font_settings)
        .detach();
}

/// Rebuild from settings. Do not install if unchanged (so unrelated setting changes do not force
/// a redraw of everything). Row density (`density`, O27) is set at the same time (both are
/// appearance settings read on every draw).
fn refresh_font_settings(cx: &mut App) {
    let Some((next, density)) = cx.try_global::<settings::SettingsGlobal>().map(|global| {
        let settings = global.settings();
        let density = match settings.density {
            settings::Density::Compact => ui::RowDensity::Compact,
            settings::Density::Cozy => ui::RowDensity::Cozy,
        };
        (font_families_from(settings), density)
    }) else {
        return;
    };
    let fonts_changed = cx.try_global::<ui::FontFamilies>() != Some(&next);
    let density_changed = cx.try_global::<ui::RowDensity>() != Some(&density);
    if !fonts_changed && !density_changed {
        return;
    }
    cx.set_global(next);
    cx.set_global(density);
    // Fonts and row heights are read on every draw, so redraw all open windows.
    cx.refresh_windows();
}

impl Workspace {
    /// Open the font picker (O27). First entry = restore the default, followed by the available
    /// fonts (from the OS list, sorted by name). The chosen font is written to `key`
    /// (`ui_font_family` / `code_font_family` / `terminal_font_family`).
    pub(crate) fn open_font_picker(
        &mut self,
        key: &'static str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let fonts: Vec<String> = cx
            .text_system()
            .all_font_names()
            .into_iter()
            .filter(|name| !name.starts_with('.'))
            .collect();
        let current = {
            let settings = settings::get(cx);
            match key {
                "ui_font_family" => settings.ui_font_family.clone(),
                "code_font_family" => settings.code_font_family.clone(),
                "terminal_font_family" => settings.terminal_font_family.clone(),
                _ => String::new(),
            }
        };
        let mut items = vec![PickerItem::new(0, i18n::t!("settings.font_picker_default"))];
        items.extend(fonts.iter().enumerate().map(|(index, name)| {
            let item = PickerItem::new(index + 1, name.clone());
            if *name == current {
                item.with_accent(self.accent())
            } else {
                item
            }
        }));
        self.overlays.picker_fonts = fonts;
        self.overlays.picker_font_key = key;
        self.open_picker(
            PickerMode::Fonts,
            i18n::t!("settings.font_picker_placeholder"),
            items,
            window,
            cx,
        );
    }

    /// Write the font chosen in the picker to settings (id 0 = empty = default). Report an error
    /// if writing fails.
    pub(crate) fn commit_font(&mut self, id: usize, cx: &mut Context<Self>) {
        let key = self.overlays.picker_font_key;
        if key.is_empty() {
            return;
        }
        let value = match id {
            0 => String::new(),
            index => match self.overlays.picker_fonts.get(index - 1) {
                Some(name) => name.clone(),
                None => return,
            },
        };
        let result = settings::set_user_value(cx, key, serde_json::Value::String(value));
        self.report_settings_save(result, cx);
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    /// O27: row density follows the setting (cozy = 4px taller; can be switched back to compact).
    #[gpui::test]
    fn row_density_follows_the_setting(cx: &mut gpui::TestAppContext) {
        let path =
            std::env::temp_dir().join(format!("mycoder_density_{}.json", std::process::id()));
        std::fs::write(&path, r#"{"onboarded":true,"density":"cozy"}"#).unwrap();
        cx.update(|cx| {
            settings::init(Some(path.clone()), None, cx);
            install_font_settings(cx);
            assert_eq!(ui::row_height(cx, 23.), px(27.));
            assert_eq!(ui::row_padding(cx, 4.), px(6.));
        });
        // The observer becomes active after the effect that installs it finishes (the app
        // installs it at startup).
        cx.update(|cx| {
            settings::set_user_value(cx, "density", serde_json::json!("compact")).unwrap();
        });
        cx.run_until_parked();
        cx.update(|cx| assert_eq!(ui::row_height(cx, 23.), px(23.)));
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn settings_become_the_font_families() {
        assert_eq!(
            font_families_from(&settings::Settings::default()),
            ui::FontFamilies::default(),
            "the default is the bundled font"
        );
        let settings = settings::Settings {
            ui_font_family: "Inter".to_string(),
            code_font_family: "JetBrains Mono".to_string(),
            ..settings::Settings::default()
        };
        let fonts = font_families_from(&settings);
        assert_eq!(fonts.ui.as_ref(), "Inter");
        assert_eq!(fonts.code.as_ref(), "JetBrains Mono");
        // With no explicit font, the terminal uses the code font.
        assert_eq!(
            super::super::terminal_settings::terminal_appearance_from(&settings)
                .font_family
                .as_ref(),
            "JetBrains Mono"
        );
    }

    #[gpui::test]
    fn the_font_picker_writes_the_chosen_font(cx: &mut gpui::TestAppContext) {
        let root = std::env::temp_dir().join(format!("mycoder_font_picker_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let settings_path = root.join("settings.json");
        std::fs::write(
            &settings_path,
            r#"{"onboarded":true,"agent_prewarm":false}"#,
        )
        .unwrap();
        cx.update(|cx| settings::init(Some(settings_path), None, cx));
        let (workspace, cx) = cx.add_window_view(|_window, cx| {
            Workspace::new(vec![root.clone()], Theme::dark(), None, cx)
        });
        // Same entry point as "Choose..." in settings (opens via a window-dependent post-step).
        workspace.update_in(cx, |workspace, _window, cx| {
            for session in workspace.project_sessions.sessions_mut() {
                session._watch = None;
                session._watch_pump = None;
            }
            workspace.queue_shell_effect(ShellEffect::OpenFontPicker("code_font_family"));
            cx.notify();
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        workspace.update_in(cx, |workspace, _window, cx| {
            assert!(workspace.overlays.picker.is_some(), "picker opens");
            assert!(workspace.overlays.picker_mode == PickerMode::Fonts);
            assert_eq!(workspace.overlays.picker_font_key, "code_font_family");
            // The list depends on the OS, so fix the font to choose here.
            workspace.overlays.picker_fonts = vec!["Test Mono".to_string()];
            workspace.commit_font(1, cx);
            assert_eq!(settings::get(cx).code_font_family, "Test Mono");
            workspace.commit_font(0, cx);
            assert_eq!(
                settings::get(cx).code_font_family,
                "",
                "first entry = restore default"
            );
        });
        let _ = std::fs::remove_dir_all(&root);
    }
}
