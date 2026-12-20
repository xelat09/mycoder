//! Key-binding editor (O27, D23 / H09). In the ⌘K ⌘S shortcut list, pressing a row's key rebinds it
//! to the next key you press; ↺ restores the default. Writes only the user's keymap.json (never the default keymap).
//! After writing, the app's keymap watcher rebuilds all bindings (removed bindings also go away; `mycoder`'s main).
//!
//! Keys are received via `cx.intercept_keystrokes`: with `on_key_down` on the list, already-bound keys like ⌘P
//! would turn into actions before reaching us. Listen only while waiting, and cancel with Esc.
//! If the key is used by another action, ask before replacing it (never silently steal it).

use crate::workspace::*;
use keymap_core::user_keymap::{self, ActionBinding};
use keymap_core::KeymapSection;

/// Editing state while the list is open.
pub(crate) struct KeymapEditing {
    /// The user's keymap.json (next to the settings directory; `None` = location unknown = cannot write).
    pub(crate) path: Option<PathBuf>,
    /// The user's keymap as read; updated here after writing.
    pub(crate) user: Vec<KeymapSection>,
    /// Rows merged with the defaults (rebuilt on read and write, not on every render).
    pub(crate) rows: Vec<ActionBinding>,
    /// Reason it could not be read. A broken keymap.json is never rewritten (bindings cannot change until fixed).
    pub(crate) unreadable: Option<String>,
    /// The row waiting for a key (context, action).
    pub(crate) capturing: Option<(String, String)>,
    /// A key used by another action was chosen (asking whether to replace it).
    pub(crate) pending: Option<PendingRebind>,
    /// The listener that exists only while waiting for a key (dropped = stops listening).
    interceptor: Option<gpui::Subscription>,
}

/// The binding for which we are asking whether to replace.
pub(crate) struct PendingRebind {
    pub(crate) context: String,
    pub(crate) action: String,
    pub(crate) keystroke: String,
    /// The row currently using that key (context, action).
    pub(crate) taken: Vec<(String, String)>,
}

impl KeymapEditing {
    /// Reads keymap.json (absent = empty. If unreadable/broken, records the reason and writes nothing).
    pub(crate) fn load(path: Option<PathBuf>) -> Self {
        let (user, unreadable) = match path.as_ref().map(std::fs::read_to_string) {
            None => (Vec::new(), None),
            Some(Err(error)) if error.kind() == std::io::ErrorKind::NotFound => (Vec::new(), None),
            Some(Err(error)) => (Vec::new(), Some(error.to_string())),
            Some(Ok(text)) => match user_keymap::parse_user(&text) {
                Ok(user) => (user, None),
                Err(error) => (Vec::new(), Some(format!("{error:#}"))),
            },
        };
        let rows = user_keymap::effective_bindings(&default_sections(), &user);
        Self {
            path,
            user,
            rows,
            unreadable,
            capturing: None,
            pending: None,
            interceptor: None,
        }
    }
}

/// The default keymap for this platform (list of sections).
pub(crate) fn default_sections() -> Vec<KeymapSection> {
    keymap_core::parse(&keymap_core::default_keymap_json(
        keymap_core::KeymapPlatform::current(),
    ))
    .unwrap_or_default()
}

/// Converts a key received while waiting into keymap notation (`cmd-shift-p`). Modifier-only presses yield `None`
/// (keep waiting for the next key).
pub(crate) fn keystroke_text(keystroke: &gpui::Keystroke) -> Option<String> {
    const MODIFIER_KEYS: [&str; 12] = [
        "shift", "control", "ctrl", "alt", "option", "platform", "cmd", "command", "super", "win",
        "function", "fn",
    ];
    let key = keystroke.key.as_str();
    if key.is_empty() || MODIFIER_KEYS.contains(&key) {
        return None;
    }
    Some(user_keymap::keystroke_text(keystroke))
}

impl Workspace {
    /// Currently effective bindings (defaults + user's keymap.json). The rows of the list.
    pub(crate) fn keymap_rows(&self) -> Vec<ActionBinding> {
        match self.overlays.keymap_editing.as_ref() {
            Some(editing) => editing.rows.clone(),
            None => user_keymap::effective_bindings(&default_sections(), &[]),
        }
    }

    /// Pressed a row's key: wait for the next key.
    pub(crate) fn start_key_capture(
        &mut self,
        context: String,
        action: String,
        cx: &mut Context<Self>,
    ) {
        let workspace = cx.entity().downgrade();
        let Some(editing) = self.overlays.keymap_editing.as_mut() else {
            return;
        };
        if editing.unreadable.is_some() || editing.path.is_none() {
            return;
        }
        editing.pending = None;
        editing.capturing = Some((context, action));
        editing.interceptor = Some(cx.intercept_keystrokes(move |event, _window, cx| {
            let keystroke = event.keystroke.clone();
            workspace
                .update(cx, |workspace, cx| {
                    workspace.capture_keystroke(&keystroke, cx)
                })
                .ok();
            // Don't turn keys into actions while waiting (avoids opening file search when trying to bind ⌘P).
            cx.stop_propagation();
        }));
        cx.notify();
    }

    /// Cancel waiting (Esc, another row pressed, or the list closed).
    pub(crate) fn cancel_key_capture(&mut self, cx: &mut Context<Self>) {
        if let Some(editing) = self.overlays.keymap_editing.as_mut() {
            editing.capturing = None;
            editing.interceptor = None;
            cx.notify();
        }
    }

    /// A key received while waiting. Assign if free; if used elsewhere, ask whether to replace.
    pub(crate) fn capture_keystroke(
        &mut self,
        keystroke: &gpui::Keystroke,
        cx: &mut Context<Self>,
    ) {
        let Some((context, action)) = self
            .overlays
            .keymap_editing
            .as_ref()
            .and_then(|editing| editing.capturing.clone())
        else {
            return;
        };
        if keystroke.key == "escape" && !keystroke.modifiers.modified() {
            self.cancel_key_capture(cx);
            return;
        }
        let Some(text) = keystroke_text(keystroke) else {
            return;
        };
        self.cancel_key_capture(cx);
        let rows = self.keymap_rows();
        let taken: Vec<(String, String)> =
            user_keymap::conflicts(&rows, &text, (&context, &action))
                .into_iter()
                .map(|row| (row.context.clone(), row.action.clone()))
                .collect();
        if taken.is_empty() {
            self.apply_rebind(&context, &action, &text, cx);
        } else if let Some(editing) = self.overlays.keymap_editing.as_mut() {
            editing.pending = Some(PendingRebind {
                context,
                action,
                keystroke: text,
                taken,
            });
            cx.notify();
        }
    }

    /// Answer to the replace prompt (`true` = replace).
    pub(crate) fn answer_pending_rebind(&mut self, replace: bool, cx: &mut Context<Self>) {
        let Some(pending) = self
            .overlays
            .keymap_editing
            .as_mut()
            .and_then(|editing| editing.pending.take())
        else {
            return;
        };
        if replace {
            self.apply_rebind(&pending.context, &pending.action, &pending.keystroke, cx);
        }
        cx.notify();
    }

    fn apply_rebind(
        &mut self,
        context: &str,
        action: &str,
        keystroke: &str,
        cx: &mut Context<Self>,
    ) {
        self.edit_user_keymap(cx, |user| {
            user_keymap::rebind(user, &default_sections(), context, action, keystroke)
        });
        // Even if the key arrives, notify if it is an OS default shortcut (it arrives if removed on the OS side; O27 / H26).
        let os = keymap_core::os_shortcuts::Os::current();
        if let Some(name) = keymap_core::os_shortcuts::os_shortcut(os, keystroke) {
            let text = i18n::t!(
                "key.os_bound",
                "keys" => keymap_core::pretty_keystroke_for(os.keymap_platform(), keystroke),
                "feature" => i18n::t!(&format!("key.os.{name}"))
            );
            let color = self.accent();
            self.push_toast(SharedString::from(text), color, cx);
        }
    }

    /// Row's ↺: restore the default.
    pub(crate) fn reset_key_binding(
        &mut self,
        context: &str,
        action: &str,
        cx: &mut Context<Self>,
    ) {
        self.edit_user_keymap(cx, |user| {
            user_keymap::reset(user, &default_sections(), context, action)
        });
    }

    /// Update the user's keymap and write it to keymap.json. If writing fails, notify and leave it unchanged.
    fn edit_user_keymap(
        &mut self,
        cx: &mut Context<Self>,
        edit: impl FnOnce(&mut Vec<KeymapSection>),
    ) {
        let Some(editing) = self.overlays.keymap_editing.as_mut() else {
            return;
        };
        let (Some(path), None) = (editing.path.clone(), editing.unreadable.as_ref()) else {
            return;
        };
        let mut user = editing.user.clone();
        edit(&mut user);
        let written = path
            .parent()
            .map_or(Ok(()), std::fs::create_dir_all)
            .and_then(|()| std::fs::write(&path, user_keymap::to_json(&user)));
        match written {
            Ok(()) => {
                editing.rows = user_keymap::effective_bindings(&default_sections(), &user);
                editing.user = user;
            }
            Err(error) => {
                let text = i18n::t!(
                    "key.write_failed",
                    "path" => path.display(),
                    "error" => error
                );
                self.push_failure_toast(SharedString::from(text), None, cx);
            }
        }
        cx.notify();
    }

    /// Open keymap.json in an editor tab (create an empty array if absent). Close the list.
    pub(crate) fn open_user_keymap(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(path) = self
            .overlays
            .keymap_editing
            .as_ref()
            .and_then(|editing| editing.path.clone())
        else {
            return;
        };
        if !path.exists() {
            let created = path
                .parent()
                .map_or(Ok(()), std::fs::create_dir_all)
                .and_then(|()| std::fs::write(&path, "[]\n"));
            if let Err(error) = created {
                let text = i18n::t!(
                    "key.write_failed",
                    "path" => path.display(),
                    "error" => error
                );
                self.push_failure_toast(SharedString::from(text), None, cx);
                return;
            }
        }
        self.close_shortcut_sheet(cx);
        self.open_file(path, window, cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keystroke(text: &str) -> gpui::Keystroke {
        gpui::Keystroke::parse_with_os(text, gpui::OperatingSystem::Linux).expect("key")
    }

    /// Rebind a key from the list, ask about replacements, and restore defaults. Writes only the keymap.json next to the settings.
    #[gpui::test]
    fn keys_are_rebound_from_the_sheet(cx: &mut gpui::TestAppContext) {
        let root =
            std::env::temp_dir().join(format!("mycoder_keymap_editing_{}", std::process::id()));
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
        let keymap_path = root.join("keymap.json");
        workspace.update_in(cx, |workspace, window, cx| {
            for session in workspace.project_sessions.sessions_mut() {
                session._watch = None;
                session._watch_pump = None;
            }
            workspace.open_shortcut_sheet(&ShortcutSheet, window, cx);
            let editing = workspace
                .overlays
                .keymap_editing
                .as_ref()
                .expect("editing state");
            assert_eq!(editing.path.as_deref(), Some(keymap_path.as_path()));
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));

        // Free key → assign it directly (modifier-only presses keep waiting).
        workspace.update_in(cx, |workspace, _window, cx| {
            workspace.start_key_capture(
                "Editor".to_string(),
                "editor::DuplicateLineDown".to_string(),
                cx,
            );
            let shift_alone = gpui::Keystroke {
                modifiers: gpui::Modifiers::shift(),
                key: "shift".to_string(),
                key_char: None,
            };
            workspace.capture_keystroke(&shift_alone, cx);
            assert!(workspace
                .overlays
                .keymap_editing
                .as_ref()
                .is_some_and(|editing| editing.capturing.is_some()));
            workspace.capture_keystroke(&keystroke("ctrl-alt-shift-f9"), cx);
            let rows = workspace.keymap_rows();
            let row = rows
                .iter()
                .find(|row| row.action == "editor::DuplicateLineDown")
                .expect("rows");
            assert_eq!(row.keys, vec!["ctrl-alt-shift-f9".to_string()]);
            assert!(row.customized);
        });
        let written = std::fs::read_to_string(&keymap_path).expect("Wrote keymap.json");
        assert!(written.contains("ctrl-alt-shift-f9"), "{written}");

        // Real keys come in through the listener (intercept_keystrokes).
        workspace.update_in(cx, |workspace, _window, cx| {
            workspace.start_key_capture("Editor".to_string(), "editor::Undo".to_string(), cx);
        });
        cx.simulate_keystrokes("ctrl-alt-shift-f8");
        workspace.update_in(cx, |workspace, _window, cx| {
            let row = workspace
                .keymap_rows()
                .into_iter()
                .find(|row| row.context == "Editor" && row.action == "editor::Undo")
                .expect("rows");
            assert_eq!(row.keys, vec!["ctrl-alt-shift-f8".to_string()]);
            workspace.reset_key_binding("Editor", "editor::Undo", cx);
        });

        // Used key → ask whether to replace; if "cancel", leave it unchanged.
        workspace.update_in(cx, |workspace, _window, cx| {
            let taken = workspace
                .keymap_rows()
                .into_iter()
                .find(|row| row.action == "editor::DuplicateLineUp")
                .and_then(|row| row.keys.first().cloned())
                .expect("Has a default key");
            workspace.start_key_capture(
                "Editor".to_string(),
                "editor::DuplicateLineDown".to_string(),
                cx,
            );
            workspace.capture_keystroke(&keystroke(&taken), cx);
            assert!(workspace
                .overlays
                .keymap_editing
                .as_ref()
                .is_some_and(|editing| editing.pending.is_some()));
            workspace.answer_pending_rebind(false, cx);
            let row = workspace
                .keymap_rows()
                .into_iter()
                .find(|row| row.action == "editor::DuplicateLineDown")
                .expect("rows");
            assert_eq!(row.keys, vec!["ctrl-alt-shift-f9".to_string()], "Unchanged");

            // Keys the OS grabs first (O27, H26): still assign them (they arrive if removed on the OS side), but notify.
            let reserved = match keymap_core::os_shortcuts::Os::current() {
                keymap_core::os_shortcuts::Os::MacOs => "cmd-ctrl-q",
                keymap_core::os_shortcuts::Os::Windows => "alt-space",
                keymap_core::os_shortcuts::Os::Linux => "ctrl-alt-t",
            };
            workspace.start_key_capture(
                "Editor".to_string(),
                "editor::DuplicateLineDown".to_string(),
                cx,
            );
            workspace.capture_keystroke(&keystroke(reserved), cx);
            let row = workspace
                .keymap_rows()
                .into_iter()
                .find(|row| row.action == "editor::DuplicateLineDown")
                .expect("rows");
            assert_eq!(row.keys, vec![reserved.to_string()]);
            let os = keymap_core::os_shortcuts::Os::current();
            let name = keymap_core::os_shortcuts::os_shortcut(os, reserved).expect("OS key");
            let expected = i18n::t!(
                "key.os_bound",
                "keys" => keymap_core::pretty_keystroke_for(os.keymap_platform(), reserved),
                "feature" => i18n::t!(&format!("key.os.{name}"))
            );
            assert!(workspace
                .notifications
                .toasts
                .iter()
                .any(|toast| toast.text.as_ref() == expected));

            // Esc cancels. ↺ restores the default.
            workspace.start_key_capture(
                "Editor".to_string(),
                "editor::DuplicateLineDown".to_string(),
                cx,
            );
            workspace.capture_keystroke(&keystroke("escape"), cx);
            assert!(workspace
                .overlays
                .keymap_editing
                .as_ref()
                .is_some_and(|editing| editing.capturing.is_none()));
            workspace.reset_key_binding("Editor", "editor::DuplicateLineDown", cx);
            assert!(!workspace
                .keymap_rows()
                .into_iter()
                .any(|row| row.action == "editor::DuplicateLineDown" && row.customized));
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        assert_eq!(
            std::fs::read_to_string(&keymap_path)
                .expect("Readable")
                .trim(),
            "[]",
            "Nothing remains after restoring"
        );

        // A broken keymap.json is not rewritten.
        std::fs::write(&keymap_path, "{ broken").unwrap();
        workspace.update_in(cx, |workspace, window, cx| {
            workspace.open_shortcut_sheet(&ShortcutSheet, window, cx);
            assert!(workspace
                .overlays
                .keymap_editing
                .as_ref()
                .is_some_and(|editing| editing.unreadable.is_some()));
            workspace.reset_key_binding("Editor", "editor::Undo", cx);
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        assert_eq!(
            std::fs::read_to_string(&keymap_path).expect("Readable"),
            "{ broken"
        );
        let _ = std::fs::remove_dir_all(&root);
    }
}
