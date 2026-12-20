//! Auto-save (O26, D01). Setting `auto_save` (default `"off"` = only ⌘S).
//!
//! - **On moving away** (`focus_change` and `after_delay`): when focus leaves an editor tab,
//!   save that tab; when leaving the window (another window or app), save this window's unsaved tabs.
//! - **After a pause** (`after_delay`): if nothing is typed for [`AUTO_SAVE_DELAY`] after the last edit, save this window's
//!   unsaved tabs.
//!
//! Not saved: untitled, read-only, temporary tabs (diff, etc.), and **tabs with an external-change warning**
//! (a human decides whether to overwrite; the save itself is also rejected if the revision no longer matches).
//! Pause-based saves skip config files that mycoder rereads (inside the settings folder and `.mycoder/`) —
//! saving half-written JSON would reset the reread settings to defaults (moving away still saves them).
//! Auto-save doesn't format (it won't move lines being typed; ⌘S `format_on_save` is separate).

use crate::workspace::*;
use settings_core::AutoSave;

/// Delay from the last edit to the save.
pub(crate) const AUTO_SAVE_DELAY: std::time::Duration = std::time::Duration::from_millis(1000);

/// What triggers a save.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AutoSaveTrigger {
    /// Moved away (focus left the editor, or the window was left).
    FocusChange,
    /// Typing paused.
    Pause,
}

/// Whether this setting saves on this trigger.
pub(crate) fn auto_save_applies(mode: AutoSave, trigger: AutoSaveTrigger) -> bool {
    match mode {
        AutoSave::Off => false,
        AutoSave::OnFocusChange => trigger == AutoSaveTrigger::FocusChange,
        AutoSave::AfterDelay => true,
    }
}

/// Whether a file may be saved after a pause. Config files that mycoder rereads (inside the settings folder or
/// `.mycoder/`) are excluded.
pub(crate) fn saves_on_pause(path: &Path, config_dir: Option<&Path>) -> bool {
    let in_config_dir = config_dir.is_some_and(|dir| path.starts_with(dir));
    let in_project_config = path
        .components()
        .any(|component| component.as_os_str() == ".mycoder");
    !in_config_dir && !in_project_config
}

/// Current auto-save settings (read on every edit, so don't clone the whole settings object).
fn auto_save_mode(cx: &App) -> AutoSave {
    cx.try_global::<settings::SettingsGlobal>()
        .map(|global| global.settings().auto_save_mode())
        .unwrap_or(AutoSave::Off)
}

impl EditorTab {
    /// Whether a tab is auto-savable: dirty, has a file, not read-only, not temporary, and no external-change
    /// warning (and, after a pause, not a config file).
    fn wants_auto_save(
        &self,
        trigger: AutoSaveTrigger,
        config_dir: Option<&Path>,
        cx: &App,
    ) -> bool {
        if self.transient {
            return false;
        }
        let Some(editor) = self.editor() else {
            return false;
        };
        let view = editor.read(cx);
        let buffer = view.buffer();
        let Some(path) = buffer.path() else {
            return false;
        };
        buffer.is_dirty()
            && !buffer.is_read_only()
            && !view.is_externally_changed()
            && (trigger == AutoSaveTrigger::FocusChange || saves_on_pause(path, config_dir))
    }
}

impl Workspace {
    /// Called on every edit (when a file buffer's version changes): reschedule the pause-based save.
    pub(crate) fn schedule_auto_save(&mut self, cx: &mut Context<Self>) {
        if !auto_save_applies(auto_save_mode(cx), AutoSaveTrigger::Pause) {
            return;
        }
        self.auto_save_generation = self.auto_save_generation.wrapping_add(1);
        let generation = self.auto_save_generation;
        cx.spawn(async move |workspace, cx| {
            cx.background_executor().timer(AUTO_SAVE_DELAY).await;
            // Err = the window closed while waiting (there's no tab to save anymore).
            workspace
                .update(cx, |workspace, cx| {
                    // A later edit arrived — let that one handle the save.
                    if workspace.auto_save_generation == generation {
                        workspace.auto_save_all(AutoSaveTrigger::Pause, cx);
                    }
                })
                .ok();
        })
        .detach();
    }

    /// Subscription that auto-saves when focus leaves a tab's editor (held per tab).
    pub(crate) fn auto_save_on_blur(
        &mut self,
        editor: &Entity<EditorView>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Subscription {
        let handle = editor.read(cx).focus_handle(cx);
        let editor = editor.downgrade();
        cx.on_blur(&handle, window, move |workspace, _window, cx| {
            if let Some(editor) = editor.upgrade() {
                workspace.auto_save_blurred(&editor, cx);
            }
        })
    }

    /// Focus left an editor tab: save that tab (moving away).
    fn auto_save_blurred(&mut self, editor: &Entity<EditorView>, cx: &mut Context<Self>) {
        if !auto_save_applies(auto_save_mode(cx), AutoSaveTrigger::FocusChange) {
            return;
        }
        let config_dir = paths::config_dir();
        let wants = self
            .all_editor_tabs()
            .find(|tab| tab.editor() == Some(editor))
            .is_some_and(|tab| {
                tab.wants_auto_save(AutoSaveTrigger::FocusChange, config_dir.as_deref(), cx)
            });
        if wants {
            editor.update(cx, |view, cx| view.save_now(cx));
        }
    }

    /// Left the window (for another window or app): save this window's unsaved tabs (moving away).
    pub(crate) fn auto_save_window_left(&mut self, cx: &mut Context<Self>) {
        self.auto_save_all(AutoSaveTrigger::FocusChange, cx);
    }

    /// Save all auto-savable tabs across every session in this window.
    fn auto_save_all(&mut self, trigger: AutoSaveTrigger, cx: &mut Context<Self>) {
        if !auto_save_applies(auto_save_mode(cx), trigger) {
            return;
        }
        let config_dir = paths::config_dir();
        let editors: Vec<Entity<EditorView>> = self
            .all_editor_tabs()
            .filter(|tab| tab.wants_auto_save(trigger, config_dir.as_deref(), cx))
            .filter_map(|tab| tab.editor().cloned())
            .collect();
        for editor in editors {
            editor.update(cx, |view, cx| view.save_now(cx));
        }
    }

    /// Tabs of all sessions in this window (rail projects and Chat).
    fn all_editor_tabs(&self) -> impl Iterator<Item = &EditorTab> {
        self.project_sessions
            .sessions()
            .chain(self.project_sessions.chat.iter())
            .flat_map(|session| session.editor_area.tabs.iter())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn each_mode_saves_on_its_own_triggers() {
        use AutoSaveTrigger::{FocusChange, Pause};
        assert!(!auto_save_applies(AutoSave::Off, FocusChange));
        assert!(!auto_save_applies(AutoSave::Off, Pause));
        assert!(auto_save_applies(AutoSave::OnFocusChange, FocusChange));
        assert!(!auto_save_applies(AutoSave::OnFocusChange, Pause));
        assert!(auto_save_applies(AutoSave::AfterDelay, FocusChange));
        assert!(auto_save_applies(AutoSave::AfterDelay, Pause));
    }

    #[test]
    fn settings_files_are_not_saved_mid_edit() {
        let config = Path::new("/home/me/.config/mycoder");
        assert!(saves_on_pause(
            Path::new("/work/app/src/main.rs"),
            Some(config)
        ));
        assert!(!saves_on_pause(
            Path::new("/home/me/.config/mycoder/settings.json"),
            Some(config)
        ));
        assert!(!saves_on_pause(
            Path::new("/work/app/.mycoder/settings.json"),
            Some(config)
        ));
        assert!(saves_on_pause(Path::new("/work/app/settings.json"), None));
    }

    /// Open `files` (each containing "one\n") in a window with `auto_save` set to `mode`.
    fn auto_save_workspace<'a>(
        name: &str,
        mode: &str,
        files: &[&str],
        cx: &'a mut gpui::TestAppContext,
    ) -> (Entity<Workspace>, &'a mut gpui::VisualTestContext, PathBuf) {
        let root =
            std::env::temp_dir().join(format!("mycoder_auto_save_{name}_{}", std::process::id()));
        std::fs::remove_dir_all(&root).ok();
        let project = root.join("project");
        std::fs::create_dir_all(&project).expect("can create the working folder");
        for file in files {
            std::fs::write(project.join(file), "one\n").expect("can write the file");
        }
        let settings_path = root.join("settings.json");
        std::fs::write(
            &settings_path,
            format!(r#"{{"onboarded":true,"agent_prewarm":false,"auto_save":"{mode}"}}"#),
        )
        .expect("can write settings");
        cx.update(|cx| settings::init(Some(settings_path), None, cx));
        let (workspace, cx) = cx.add_window_view(|_window, cx| {
            Workspace::new(vec![project.clone()], Theme::dark(), None, cx)
        });
        workspace.update_in(cx, |workspace, window, cx| {
            for session in workspace.project_sessions.sessions_mut() {
                session._watch = None;
                session._watch_pump = None;
            }
            for file in files {
                // Synchronous open keeps the tab order deterministic; the test
                // relies on "the last opened file is at the front".
                workspace.open_file_sync(project.join(file), window, cx);
            }
        });
        // The test window isn't frontmost (a background window doesn't get focus in/out events).
        cx.update(|window, _cx| window.activate_window());
        cx.run_until_parked();
        (workspace, cx, root)
    }

    fn editor_for(
        workspace: &Entity<Workspace>,
        name: &str,
        cx: &mut gpui::VisualTestContext,
    ) -> Entity<EditorView> {
        workspace.read_with(cx, |workspace, _| {
            workspace
                .active_session()
                .editor_area
                .tabs
                .iter()
                .find(|tab| tab.path.ends_with(name))
                .and_then(|tab| tab.editor().cloned())
                .expect("the editor tab for that file")
        })
    }

    fn on_disk(root: &Path, name: &str) -> String {
        std::fs::read_to_string(root.join("project").join(name)).expect("can read the file")
    }

    #[gpui::test]
    fn a_pause_in_typing_saves_the_file(cx: &mut gpui::TestAppContext) {
        let (workspace, cx, root) = auto_save_workspace("pause", "after_delay", &["a.txt"], cx);
        let editor = editor_for(&workspace, "a.txt", cx);
        editor.update(cx, |editor, cx| editor.insert_text("two ", cx));
        cx.run_until_parked();
        assert_eq!(
            on_disk(&root, "a.txt"),
            "one\n",
            "don't write immediately after typing"
        );

        cx.executor().advance_clock(AUTO_SAVE_DELAY / 2);
        editor.update(cx, |editor, cx| editor.insert_text("three ", cx));
        cx.executor()
            .advance_clock(AUTO_SAVE_DELAY / 2 + Duration::from_millis(100));
        cx.run_until_parked();
        assert_eq!(
            on_disk(&root, "a.txt"),
            "one\n",
            "don't write while typing continues"
        );

        cx.executor().advance_clock(AUTO_SAVE_DELAY);
        cx.run_until_parked();
        assert_eq!(on_disk(&root, "a.txt"), "two three one\n");
        assert!(!editor.read_with(cx, |editor, _| editor.buffer().is_dirty()));
        std::fs::remove_dir_all(&root).ok();
    }

    #[gpui::test]
    fn leaving_a_tab_or_the_window_saves_what_was_left(cx: &mut gpui::TestAppContext) {
        let (workspace, cx, root) =
            auto_save_workspace("focus", "focus_change", &["a.txt", "b.txt", "c.txt"], cx);
        let a = editor_for(&workspace, "a.txt", cx);
        let b = editor_for(&workspace, "b.txt", cx);
        let c = editor_for(&workspace, "c.txt", cx);
        // c.txt is at the front (opened last).
        c.update(cx, |editor, cx| editor.insert_text("c ", cx));
        cx.executor().advance_clock(AUTO_SAVE_DELAY * 3);
        cx.run_until_parked();
        assert_eq!(
            on_disk(&root, "c.txt"),
            "one\n",
            "with focus_change only, pausing doesn't write"
        );

        // Moving to a.txt = leaving c.txt.
        cx.update(|window, cx| {
            let handle = a.read(cx).focus_handle(cx);
            window.focus(&handle, cx);
        });
        cx.run_until_parked();
        assert_eq!(
            on_disk(&root, "c.txt"),
            "c one\n",
            "save the tab that was left"
        );
        assert_eq!(
            on_disk(&root, "a.txt"),
            "one\n",
            "don't write untouched tabs"
        );

        // Rewrite b.txt (without bringing it to front), type into a.txt, then leave the window = save both.
        b.update(cx, |editor, cx| editor.insert_text("b ", cx));
        a.update(cx, |editor, cx| editor.insert_text("a ", cx));
        cx.deactivate_window();
        cx.run_until_parked();
        assert_eq!(on_disk(&root, "a.txt"), "a one\n");
        assert_eq!(
            on_disk(&root, "b.txt"),
            "b one\n",
            "save background tabs too when leaving the window"
        );
        for editor in [&a, &b, &c] {
            assert!(!editor.read_with(cx, |editor, _| editor.buffer().is_dirty()));
        }
        std::fs::remove_dir_all(&root).ok();
    }

    #[gpui::test]
    fn files_changed_outside_are_not_overwritten(cx: &mut gpui::TestAppContext) {
        let (workspace, cx, root) = auto_save_workspace("outside", "after_delay", &["a.txt"], cx);
        let editor = editor_for(&workspace, "a.txt", cx);
        editor.update(cx, |editor, cx| editor.insert_text("mine ", cx));
        // While typing, an external writer (agent or another editor) changed the file.
        std::fs::write(root.join("project/a.txt"), "theirs, longer\n").expect("can write");
        editor.update(cx, |editor, cx| editor.handle_external_change(cx));
        assert!(editor.read_with(cx, |editor, _| editor.is_externally_changed()));

        cx.executor().advance_clock(AUTO_SAVE_DELAY * 2);
        cx.run_until_parked();
        cx.deactivate_window();
        cx.run_until_parked();
        assert_eq!(
            on_disk(&root, "a.txt"),
            "theirs, longer\n",
            "never overwrite a tab with an external-change warning, regardless of trigger"
        );
        assert!(editor.read_with(cx, |editor, _| editor.buffer().is_dirty()));
        std::fs::remove_dir_all(&root).ok();
    }

    #[gpui::test(iterations = 10)]
    fn a_save_asked_while_writing_waits_for_the_first(cx: &mut gpui::TestAppContext) {
        // Pause-save, window-leave save, and repeated ⌘S can overlap. When two write at once, the later one
        // tries to write with a stale revision and is rejected, leaving the tab unsaved.
        let (workspace, cx, root) = auto_save_workspace("twice", "off", &["a.txt"], cx);
        let editor = editor_for(&workspace, "a.txt", cx);
        editor.update(cx, |editor, cx| {
            editor.insert_text("x", cx);
            editor.save_now(cx);
            editor.insert_text("y", cx);
            editor.save_now(cx);
        });
        cx.run_until_parked();
        let text = editor.read_with(cx, |editor, _| editor.buffer().text());
        assert_eq!(text, "xyone\n");
        assert_eq!(
            on_disk(&root, "a.txt"),
            text,
            "the later request is written too"
        );
        assert!(!editor.read_with(cx, |editor, _| editor.buffer().is_dirty()));
        std::fs::remove_dir_all(&root).ok();
    }

    #[gpui::test]
    fn off_never_writes(cx: &mut gpui::TestAppContext) {
        let (workspace, cx, root) = auto_save_workspace("off", "off", &["a.txt", "b.txt"], cx);
        let a = editor_for(&workspace, "a.txt", cx);
        let b = editor_for(&workspace, "b.txt", cx);
        b.update(cx, |editor, cx| editor.insert_text("b ", cx));
        cx.executor().advance_clock(AUTO_SAVE_DELAY * 3);
        cx.update(|window, cx| {
            let handle = a.read(cx).focus_handle(cx);
            window.focus(&handle, cx);
        });
        cx.deactivate_window();
        cx.run_until_parked();
        assert_eq!(on_disk(&root, "b.txt"), "one\n");
        assert!(b.read_with(cx, |editor, _| editor.buffer().is_dirty()));
        std::fs::remove_dir_all(&root).ok();
    }
}
