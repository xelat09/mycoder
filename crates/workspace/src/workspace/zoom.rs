//! Text-only zoom (Ctrl+Alt+= / Ctrl+Alt+- / Ctrl+Alt+0).
//!
//! The layout is px-based (there are no rems), so scaling the whole UI would mean touching
//! thousands of hard-coded sizes. Text zoom scales the four text settings instead - editor, AI
//! conversation, AI replies and terminal - while spacing, rail/dock widths and row heights stay
//! exactly as they are.
//!
//! The keys are bound at runtime (the default keymap in keymap_core is frozen): a user
//! keymap.json binding for the same action still wins, because binding is skipped once any
//! binding for the action exists.

use crate::workspace::*;
use gpui::KeyBinding;

/// Smallest text size zoom goes down to (the same 8-32 range the editor, agent panel and
/// terminal clamp hand-edited values to).
pub(crate) const ZOOM_MIN: f32 = 8.0;
/// Largest text size zoom goes up to.
pub(crate) const ZOOM_MAX: f32 = 32.0;
/// One press changes every text size by this many logical px.
pub(crate) const ZOOM_STEP: f32 = 1.0;

/// The four text settings zoom scales (defaults live in the settings crate:
/// `font_size` 13, `agent_user_font_size` 15, `agent_font_size` 13, `terminal_font_size` 12.5).
pub(crate) const TEXT_SIZE_KEYS: [&str; 4] = [
    "font_size",
    "agent_user_font_size",
    "agent_font_size",
    "terminal_font_size",
];

/// Read one of the zoomed text sizes from resolved settings.
fn text_size(settings: &settings::Settings, key: &str) -> f32 {
    match key {
        "agent_user_font_size" => settings.agent_user_font_size,
        "agent_font_size" => settings.agent_font_size,
        "terminal_font_size" => settings.terminal_font_size,
        _ => settings.font_size,
    }
}

/// Bind the zoom keys at runtime. Idempotent: render calls it every frame, and a keymap reload
/// clears the bindings. Skipped while any binding for the action exists (so the user's own wins).
pub(crate) fn install_bindings(cx: &mut App) {
    let already_bound = {
        let keymap = cx.key_bindings();
        let keymap = keymap.borrow();
        let bound = keymap.bindings_for_action(&ZoomIn).next().is_some();
        bound
    };
    if already_bound {
        return;
    }
    cx.bind_keys([
        KeyBinding::new("ctrl-alt-=", ZoomIn, Some("Workspace")),
        KeyBinding::new("ctrl-alt-+", ZoomIn, Some("Workspace")),
        KeyBinding::new("ctrl-alt--", ZoomOut, Some("Workspace")),
        KeyBinding::new("ctrl-alt-0", ZoomReset, Some("Workspace")),
    ]);
}

impl Workspace {
    pub(crate) fn zoom_in(&mut self, _: &ZoomIn, _: &mut Window, cx: &mut Context<Self>) {
        self.step_text_zoom(ZOOM_STEP, cx);
    }

    pub(crate) fn zoom_out(&mut self, _: &ZoomOut, _: &mut Window, cx: &mut Context<Self>) {
        self.step_text_zoom(-ZOOM_STEP, cx);
    }

    /// Ctrl+Alt+0: remove the user's size overrides, so the defaults (and the project layer, as for
    /// every setting) apply again. Nothing is written when they are already at their defaults.
    pub(crate) fn zoom_reset(&mut self, _: &ZoomReset, _: &mut Window, cx: &mut Context<Self>) {
        let settings = settings::get(cx);
        let defaults = settings::Settings::default();
        let values: Vec<(&'static str, serde_json::Value)> = TEXT_SIZE_KEYS
            .iter()
            .filter(|key| text_size(&settings, key) != text_size(&defaults, key))
            .map(|key| (*key, serde_json::Value::Null))
            .collect();
        self.apply_text_sizes(values, cx);
    }

    /// Move every text size by `step`, clamping each one to [`ZOOM_MIN`]..=[`ZOOM_MAX`].
    /// A hand-edited out-of-range value is first clamped, so one press always lands in range.
    fn step_text_zoom(&mut self, step: f32, cx: &mut Context<Self>) {
        let settings = settings::get(cx);
        let values: Vec<(&'static str, serde_json::Value)> = TEXT_SIZE_KEYS
            .iter()
            .filter_map(|key| {
                let current = text_size(&settings, key).clamp(ZOOM_MIN, ZOOM_MAX);
                let next = (current + step).clamp(ZOOM_MIN, ZOOM_MAX);
                (next != current).then(|| (*key, serde_json::json!(next)))
            })
            .collect();
        self.apply_text_sizes(values, cx);
    }

    /// Write the sizes through the settings API (one write + reload, so the SettingsGlobal
    /// observers of the editor, Agent panel and terminal re-read them) and repaint this window.
    /// No write when nothing changed (already at a bound).
    fn apply_text_sizes(
        &mut self,
        values: Vec<(&'static str, serde_json::Value)>,
        cx: &mut Context<Self>,
    ) {
        if values.is_empty() {
            return;
        }
        let result = settings::set_user_values(cx, values);
        self.report_settings_save(result, cx);
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Temp project + settings file and a workspace window; watchers are dropped so the test
    /// scheduler stays deterministic.
    fn zoom_fixture<'a>(
        cx: &'a mut gpui::TestAppContext,
        label: &str,
    ) -> (
        PathBuf,
        gpui::Entity<Workspace>,
        &'a mut gpui::VisualTestContext,
    ) {
        let root = std::env::temp_dir().join(format!(
            "mycoder_zoom_{label}_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|elapsed| elapsed.as_nanos())
                .unwrap_or_default()
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).expect("can create the project folder");
        std::fs::write(root.join("settings.json"), r#"{"agent_prewarm":false}"#)
            .expect("can write settings");
        cx.update(|cx| settings::init(Some(root.join("settings.json")), None, cx));
        let (workspace, cx) = cx.add_window_view(|_window, cx| {
            Workspace::new(vec![root.clone()], Theme::dark(), None, cx)
        });
        workspace.update_in(cx, |workspace, _window, _cx| {
            for session in workspace.project_sessions.sessions_mut() {
                session._watch = None;
                session._watch_pump = None;
            }
        });
        (root, workspace, cx)
    }

    fn text_sizes(cx: &mut gpui::VisualTestContext) -> (f32, f32, f32, f32) {
        cx.update(|_window, cx| {
            let settings = settings::get(cx);
            (
                settings.font_size,
                settings.agent_user_font_size,
                settings.agent_font_size,
                settings.terminal_font_size,
            )
        })
    }

    #[gpui::test]
    fn zoom_in_raises_every_text_size_and_persists(cx: &mut gpui::TestAppContext) {
        let (root, workspace, cx) = zoom_fixture(cx, "in");
        assert_eq!(text_sizes(cx), (13.0, 15.0, 13.0, 12.5));

        workspace.update_in(cx, |workspace, window, cx| {
            workspace.zoom_in(&ZoomIn, window, cx)
        });
        assert_eq!(
            text_sizes(cx),
            (14.0, 16.0, 14.0, 13.5),
            "every text size grows by one step"
        );
        // Written to the user settings file, so it survives a restart.
        let saved: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(root.join("settings.json")).unwrap())
                .unwrap();
        assert_eq!(saved["font_size"], serde_json::json!(14.0));
        assert_eq!(saved["terminal_font_size"], serde_json::json!(13.5));

        workspace.update_in(cx, |workspace, window, cx| {
            workspace.zoom_out(&ZoomOut, window, cx)
        });
        assert_eq!(text_sizes(cx), (13.0, 15.0, 13.0, 12.5));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[gpui::test]
    fn zoom_reset_restores_the_defaults(cx: &mut gpui::TestAppContext) {
        let (root, workspace, cx) = zoom_fixture(cx, "reset");
        workspace.update_in(cx, |workspace, window, cx| {
            workspace.zoom_in(&ZoomIn, window, cx);
            workspace.zoom_in(&ZoomIn, window, cx);
        });
        assert_eq!(text_sizes(cx), (15.0, 17.0, 15.0, 14.5));

        workspace.update_in(cx, |workspace, window, cx| {
            workspace.zoom_reset(&ZoomReset, window, cx)
        });
        assert_eq!(text_sizes(cx), (13.0, 15.0, 13.0, 12.5));
        // Reset removes the overrides rather than pinning today's default values.
        let saved: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(root.join("settings.json")).unwrap())
                .unwrap();
        for key in [
            "font_size",
            "agent_user_font_size",
            "agent_font_size",
            "terminal_font_size",
        ] {
            assert!(
                saved.get(key).is_none(),
                "{key} is left to the default layer"
            );
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    #[gpui::test]
    fn zoom_clamps_at_the_bounds(cx: &mut gpui::TestAppContext) {
        let (root, workspace, cx) = zoom_fixture(cx, "clamp");
        cx.update(|_window, cx| {
            settings::set_user_values(
                cx,
                vec![
                    ("font_size", serde_json::json!(31.5)),
                    ("agent_user_font_size", serde_json::json!(31.5)),
                    ("agent_font_size", serde_json::json!(31.5)),
                    ("terminal_font_size", serde_json::json!(31.5)),
                ],
            )
            .unwrap();
        });
        workspace.update_in(cx, |workspace, window, cx| {
            workspace.zoom_in(&ZoomIn, window, cx)
        });
        assert_eq!(text_sizes(cx), (32.0, 32.0, 32.0, 32.0));
        workspace.update_in(cx, |workspace, window, cx| {
            workspace.zoom_in(&ZoomIn, window, cx)
        });
        assert_eq!(text_sizes(cx), (32.0, 32.0, 32.0, 32.0), "clamped at max");

        cx.update(|_window, cx| {
            settings::set_user_values(
                cx,
                vec![
                    ("font_size", serde_json::json!(8.5)),
                    ("agent_user_font_size", serde_json::json!(8.5)),
                    ("agent_font_size", serde_json::json!(8.5)),
                    ("terminal_font_size", serde_json::json!(8.5)),
                ],
            )
            .unwrap();
        });
        workspace.update_in(cx, |workspace, window, cx| {
            workspace.zoom_out(&ZoomOut, window, cx)
        });
        assert_eq!(text_sizes(cx), (8.0, 8.0, 8.0, 8.0));
        workspace.update_in(cx, |workspace, window, cx| {
            workspace.zoom_out(&ZoomOut, window, cx)
        });
        assert_eq!(text_sizes(cx), (8.0, 8.0, 8.0, 8.0), "clamped at min");
        let _ = std::fs::remove_dir_all(&root);
    }

    /// The keys are bound at runtime by render (they are not in the default keymap) and dispatch
    /// to the workspace handlers.
    #[gpui::test]
    fn zoom_keys_are_bound_at_runtime(cx: &mut gpui::TestAppContext) {
        let (root, workspace, cx) = zoom_fixture(cx, "keys");
        // Drawing runs the Render impl, which installs the bindings once.
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
        });
        workspace.update_in(cx, |workspace, window, cx| {
            window.focus(&workspace.focus_handle, cx);
        });
        cx.simulate_keystrokes("ctrl-alt-=");
        assert_eq!(
            text_sizes(cx),
            (14.0, 16.0, 14.0, 13.5),
            "Ctrl+Alt+= zooms in"
        );
        cx.simulate_keystrokes("ctrl-alt--");
        assert_eq!(
            text_sizes(cx),
            (13.0, 15.0, 13.0, 12.5),
            "Ctrl+Alt+- zooms out"
        );
        cx.simulate_keystrokes("ctrl-alt-=");
        cx.simulate_keystrokes("ctrl-alt-0");
        assert_eq!(
            text_sizes(cx),
            (13.0, 15.0, 13.0, 12.5),
            "Ctrl+Alt+0 resets"
        );
        let _ = std::fs::remove_dir_all(&root);
    }
}
