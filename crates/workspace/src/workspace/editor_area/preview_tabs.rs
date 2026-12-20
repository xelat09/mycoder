//! Preview tabs (O26, D02).
//!
//! A file single-clicked in the explorer opens in a **preview tab** (name in italics). The next single
//! click replaces that tab, so browsing around files does not pile up tabs.
//! A tab becomes normal (loses preview status) when: it was edited, double-clicked, reopened normally
//! via ⌘P etc., or pinned. Disable with the `preview_tabs` setting (on by default). Double-click in the explorer
//! opens in the OS default app (2026-09-30; files over SSH still open in a normal tab as before).
//! Previews are not saved in the window session (tabs restored after restart are normal tabs).

use crate::workspace::*;

impl Workspace {
    /// Single click in the explorer: open as a preview tab (or normally if the setting is off).
    pub(crate) fn open_file_preview(
        &mut self,
        path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let enabled = cx
            .try_global::<settings::SettingsGlobal>()
            .map(|global| global.settings().preview_tabs)
            .unwrap_or(true);
        self.open_file_as(path, enabled, window, cx);
    }

    /// Makes the newly added tab (`path`) the preview, replacing the previous preview in place if there was one.
    pub(crate) fn settle_preview_tab(
        &mut self,
        path: &Path,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(new_index) = self
            .active_session_mut()
            .editor_area
            .tabs
            .iter()
            .position(|tab| tab.path == path)
        else {
            return;
        };
        self.active_session_mut().editor_area.tabs[new_index].preview = true;
        let previous = self
            .active_session_mut()
            .editor_area
            .tabs
            .iter()
            .position(|tab| tab.preview && tab.path != path);
        if let Some(previous) = previous {
            if self.active_session_mut().editor_area.tabs[previous].is_dirty(cx) {
                // It should already have been cleared by editing, but just in case: keep tabs with unsaved changes open.
                self.active_session_mut().editor_area.tabs[previous].preview = false;
            } else if previous < new_index {
                // Move to the previous preview's position, then close the old one (so it appears at the same spot in the tab bar).
                self.reorder_tab(new_index, previous);
                self.close_tab_at(previous + 1, window, cx);
            } else {
                self.close_tab_at(previous, window, cx);
            }
        }
        self.sync_active_slot();
        self.save_state(cx);
        cx.notify();
    }

    /// Turns the tab at `index` into a normal tab (clears preview status).
    pub(crate) fn keep_preview_tab(&mut self, index: usize, cx: &mut Context<Self>) {
        if let Some(tab) = self
            .active_session_mut()
            .editor_area
            .tabs
            .get_mut(index)
            .filter(|tab| tab.preview)
        {
            tab.preview = false;
            cx.notify();
        }
    }

    /// Clears preview status for a tab where editing started (from `on_editor_changed`, when it becomes dirty).
    pub(crate) fn keep_edited_preview(
        &mut self,
        editor: &Entity<EditorView>,
        cx: &mut Context<Self>,
    ) {
        let Some(index) = self
            .active_session_mut()
            .editor_area
            .tabs
            .iter()
            .position(|tab| tab.preview && tab.editor() == Some(editor))
        else {
            return;
        };
        if editor.read(cx).buffer().is_dirty() {
            self.keep_preview_tab(index, cx);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn workspace_with_files<'a>(
        name: &str,
        files: &[&str],
        preview_tabs: bool,
        cx: &'a mut gpui::TestAppContext,
    ) -> (Entity<Workspace>, &'a mut gpui::VisualTestContext, PathBuf) {
        let root =
            std::env::temp_dir().join(format!("mycoder_preview_{name}_{}", std::process::id()));
        std::fs::remove_dir_all(&root).ok();
        let project = root.join("project");
        std::fs::create_dir_all(&project).expect("Could not create the working folder");
        for file in files {
            std::fs::write(project.join(file), format!("{file}\n"))
                .expect("Could not write the file");
        }
        let settings_path = root.join("settings.json");
        std::fs::write(
            &settings_path,
            format!(r#"{{"onboarded":true,"agent_prewarm":false,"preview_tabs":{preview_tabs}}}"#),
        )
        .expect("Could not write the settings");
        cx.update(|cx| settings::init(Some(settings_path), None, cx));
        let (workspace, cx) = cx.add_window_view(|_window, cx| {
            Workspace::new(vec![project.clone()], Theme::dark(), None, cx)
        });
        workspace.update_in(cx, |workspace, _window, _cx| {
            for session in workspace.project_sessions.sessions_mut() {
                session._watch = None;
                session._watch_pump = None;
            }
        });
        (workspace, cx, root)
    }

    /// Tab bar as "names (previews suffixed with ~)".
    fn tabs(workspace: &Entity<Workspace>, cx: &mut gpui::VisualTestContext) -> Vec<String> {
        workspace.read_with(cx, |workspace, _| {
            workspace
                .active_session()
                .editor_area
                .tabs
                .iter()
                .map(|tab| {
                    let name = tab
                        .path
                        .file_name()
                        .map(|name| name.to_string_lossy().to_string())
                        .unwrap_or_default();
                    if tab.preview {
                        format!("~{name}")
                    } else {
                        name
                    }
                })
                .collect()
        })
    }

    fn click(
        workspace: &Entity<Workspace>,
        path: PathBuf,
        preview: bool,
        cx: &mut gpui::VisualTestContext,
    ) {
        workspace.update_in(cx, |workspace, window, cx| {
            if preview {
                workspace.open_file_preview(path, window, cx);
            } else {
                workspace.open_file(path, window, cx);
            }
        });
        cx.run_until_parked();
    }

    #[gpui::test]
    fn single_clicks_reuse_one_preview_tab(cx: &mut gpui::TestAppContext) {
        let (workspace, cx, root) =
            workspace_with_files("reuse", &["a.txt", "b.txt", "c.txt", "d.txt"], true, cx);
        let project = root.join("project");
        click(&workspace, project.join("a.txt"), false, cx);
        click(&workspace, project.join("b.txt"), true, cx);
        assert_eq!(tabs(&workspace, cx), ["a.txt", "~b.txt"]);
        click(&workspace, project.join("c.txt"), true, cx);
        assert_eq!(
            tabs(&workspace, cx),
            ["a.txt", "~c.txt"],
            "The next single click replaces the preview"
        );

        // Editing makes it a normal tab, and the next preview opens separately.
        let editor = workspace.read_with(cx, |workspace, _| {
            workspace.active_session().editor_area.tabs[1]
                .editor()
                .cloned()
                .expect("editor")
        });
        editor.update(cx, |editor, cx| editor.insert_text("x", cx));
        cx.run_until_parked();
        click(&workspace, project.join("d.txt"), true, cx);
        assert_eq!(tabs(&workspace, cx), ["a.txt", "c.txt", "~d.txt"]);

        // Reopening normally (e.g. via ⌘P) clears preview status.
        click(&workspace, project.join("d.txt"), false, cx);
        assert_eq!(tabs(&workspace, cx), ["a.txt", "c.txt", "d.txt"]);

        // Another single click alone does not change the kind of the open tab.
        click(&workspace, project.join("b.txt"), true, cx);
        click(&workspace, project.join("b.txt"), true, cx);
        assert_eq!(tabs(&workspace, cx), ["a.txt", "c.txt", "d.txt", "~b.txt"]);

        // Pinning also clears it.
        workspace.update_in(cx, |workspace, _window, cx| {
            let index = workspace
                .active_session_mut()
                .editor_area
                .tabs
                .iter()
                .position(|tab| tab.path.ends_with("b.txt"))
                .expect("b.txt");
            workspace.toggle_tab_pin(index, cx);
        });
        assert_eq!(tabs(&workspace, cx), ["b.txt", "a.txt", "c.txt", "d.txt"]);
        std::fs::remove_dir_all(&root).ok();
    }

    #[gpui::test]
    fn a_double_click_while_loading_opens_a_normal_tab(cx: &mut gpui::TestAppContext) {
        let (workspace, cx, root) = workspace_with_files("double", &["a.txt"], true, cx);
        let path = root.join("project/a.txt");
        // The second (normal) open arrives before the first (preview) has finished loading.
        workspace.update_in(cx, |workspace, window, cx| {
            workspace.open_file_preview(path.clone(), window, cx);
            workspace.open_file(path.clone(), window, cx);
        });
        cx.run_until_parked();
        assert_eq!(tabs(&workspace, cx), ["a.txt"]);
        std::fs::remove_dir_all(&root).ok();
    }

    #[gpui::test]
    fn turning_preview_tabs_off_opens_normal_tabs(cx: &mut gpui::TestAppContext) {
        let (workspace, cx, root) = workspace_with_files("off", &["a.txt", "b.txt"], false, cx);
        let project = root.join("project");
        click(&workspace, project.join("a.txt"), true, cx);
        click(&workspace, project.join("b.txt"), true, cx);
        assert_eq!(tabs(&workspace, cx), ["a.txt", "b.txt"]);
        std::fs::remove_dir_all(&root).ok();
    }
}
