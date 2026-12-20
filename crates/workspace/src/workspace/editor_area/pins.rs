//! Tab pinning (O26, D28).
//!
//! Pinned tabs always gather at the left end of the tab strip (`tabs[..pinned_tab_count()]`). A pin replaces the ×;
//! clicking it unpins. Bulk close actions (Close Others, Close to the Right, Close All) and ⌘W
//! don't close them (same as the VS Code and Zed defaults; unpin first to close, though the tab menu's "Close Tab" does close them).
//! They are kept in the window session's `pinned_files` and survive restarts and rail switches.
//!
//! Temporary tabs (diff, change review) can't be pinned (they aren't kept in the window session, so they'd disappear next time).

use crate::workspace::*;

impl Workspace {
    /// Number of pinned tabs. That many tabs from the left end are pinned.
    pub(crate) fn pinned_tab_count(&self) -> usize {
        self.active_session()
            .editor_area
            .tabs
            .iter()
            .take_while(|tab| tab.pinned)
            .count()
    }

    /// ⌘K ⇧⏎ / palette: pin or unpin the active tab.
    pub(crate) fn toggle_pin_active_tab(
        &mut self,
        _: &TogglePinTab,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let index = self.active_session().editor_area.active_tab;
        self.toggle_tab_pin(index, cx);
    }

    /// Pin or unpin the tab at `index`. When pinning, move it to the end of the pinned group; when unpinning, move it to
    /// the start of the unpinned group (both keep the left-edge grouping intact).
    pub(crate) fn toggle_tab_pin(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(tab) = self.active_session().editor_area.tabs.get(index) else {
            return;
        };
        if tab.transient {
            return;
        }
        let pin = !tab.pinned;
        let pinned_count = self.pinned_tab_count();
        self.active_session_mut().editor_area.tabs[index].pinned = pin;
        // Pinned tabs also stop being preview tabs (they won't be replaced and vanish).
        self.active_session_mut().editor_area.tabs[index].preview = false;
        let target = if pin {
            pinned_count
        } else {
            pinned_count.saturating_sub(1)
        };
        self.reorder_tab(index, target);
        self.sync_active_slot();
        self.save_state(cx);
        cx.notify();
    }

    /// Move a tab from `from` to `to` (the pinned boundary isn't checked — the caller enforces it). The active tab
    /// keeps pointing at the same tab.
    pub(crate) fn reorder_tab(&mut self, from: usize, to: usize) {
        let count = self.active_session_mut().editor_area.tabs.len();
        if from >= count || to >= count || from == to {
            return;
        }
        let tab = self.active_session_mut().editor_area.tabs.remove(from);
        self.active_session_mut().editor_area.tabs.insert(to, tab);
        // Keep the active pointer following its tab (correct the index shift from remove→insert).
        self.active_session_mut().editor_area.active_tab =
            if self.active_session_mut().editor_area.active_tab == from {
                to
            } else {
                let mut active = self.active_session_mut().editor_area.active_tab;
                if from < active {
                    active -= 1;
                }
                if to <= active {
                    active += 1;
                }
                active
            };
    }

    /// Clamp a drag target: pinned tabs stay within the pinned group, unpinned tabs stay outside it.
    pub(crate) fn clamp_tab_move(&self, from: usize, to: usize) -> usize {
        let pinned_count = self.pinned_tab_count();
        match self.active_session().editor_area.tabs.get(from) {
            Some(tab) if tab.pinned => to.min(pinned_count.saturating_sub(1)),
            Some(_) => to.max(pinned_count),
            None => to,
        }
    }

    /// Restore pins in a restored tab strip (tabs whose paths are in `pinned`). Regroup pins at the left edge and
    /// keep the active tab unchanged.
    pub(crate) fn restore_tab_pins(&mut self, pinned: &[PathBuf]) {
        if pinned.is_empty() {
            return;
        }
        let active_tab = self.active_session().editor_area.active_tab;
        let active_path = self
            .active_session()
            .editor_area
            .tabs
            .get(active_tab)
            .map(|tab| tab.path.clone());
        for tab in self.active_session_mut().editor_area.tabs.iter_mut() {
            tab.pinned = !tab.transient && pinned.contains(&tab.path);
        }
        // Stable partition (pins first, preserving order within each group).
        let tabs = std::mem::take(&mut self.active_session_mut().editor_area.tabs);
        let (mut front, back): (Vec<EditorTab>, Vec<EditorTab>) =
            tabs.into_iter().partition(|tab| tab.pinned);
        front.extend(back);
        self.active_session_mut().editor_area.tabs = front;
        if let Some(index) = active_path.and_then(|path| {
            self.active_session_mut()
                .editor_area
                .tabs
                .iter()
                .position(|tab| tab.path == path)
        }) {
            self.active_session_mut().editor_area.active_tab = index;
        }
        self.sync_active_slot();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn workspace_with_tabs<'a>(
        name: &str,
        files: &[&str],
        cx: &'a mut gpui::TestAppContext,
    ) -> (Entity<Workspace>, &'a mut gpui::VisualTestContext, PathBuf) {
        let root = std::env::temp_dir().join(format!("mycoder_pins_{name}_{}", std::process::id()));
        std::fs::remove_dir_all(&root).ok();
        let project = root.join("project");
        std::fs::create_dir_all(&project).expect("can create the working folder");
        for file in files {
            std::fs::write(project.join(file), format!("{file}\n")).expect("can write the file");
        }
        let settings_path = root.join("settings.json");
        std::fs::write(
            &settings_path,
            r#"{"onboarded":true,"agent_prewarm":false}"#,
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
                // Synchronous open keeps the tab order deterministic (the async
                // path completes in read order, which the executor may reorder).
                workspace.open_file_sync(project.join(file), window, cx);
            }
        });
        cx.run_until_parked();
        (workspace, cx, root)
    }

    fn names(workspace: &Workspace) -> Vec<String> {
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
                if tab.pinned {
                    format!("📌{name}")
                } else {
                    name
                }
            })
            .collect()
    }

    fn index_of(workspace: &Workspace, name: &str) -> usize {
        workspace
            .active_session()
            .editor_area
            .tabs
            .iter()
            .position(|tab| tab.path.ends_with(name))
            .expect("that tab")
    }

    #[gpui::test]
    fn pinned_tabs_stay_left_and_survive_bulk_closes(cx: &mut gpui::TestAppContext) {
        let (workspace, cx, root) =
            workspace_with_tabs("bulk", &["a.txt", "b.txt", "c.txt", "d.txt"], cx);
        workspace.update_in(cx, |workspace, window, cx| {
            let c = index_of(workspace, "c.txt");
            workspace.toggle_tab_pin(c, cx);
            let a = index_of(workspace, "a.txt");
            workspace.toggle_tab_pin(a, cx);
            assert_eq!(
                names(workspace),
                ["📌c.txt", "📌a.txt", "b.txt", "d.txt"],
                "pinned tabs gather at the end in pinning order"
            );
            assert_eq!(
                workspace.active_slot().map(|slot| slot.pinned_files.len()),
                Some(2),
                "also included in the slot passed to the window session"
            );

            // Dragging can't move an unpinned tab into the pinned group, or a pinned tab out of it.
            let d = index_of(workspace, "d.txt");
            let to = workspace.clamp_tab_move(d, 0);
            workspace.move_tab(d, to, cx);
            assert_eq!(names(workspace), ["📌c.txt", "📌a.txt", "d.txt", "b.txt"]);
            let to = workspace.clamp_tab_move(0, 3);
            workspace.move_tab(0, to, cx);
            assert_eq!(names(workspace), ["📌a.txt", "📌c.txt", "d.txt", "b.txt"]);

            // Close Others / Close to the Right / Close All don't close pinned tabs.
            let d = index_of(workspace, "d.txt");
            workspace.close_other_tabs(d, window, cx);
            assert_eq!(names(workspace), ["📌a.txt", "📌c.txt", "d.txt"]);
            workspace.close_tabs_to_right(0, window, cx);
            assert_eq!(names(workspace), ["📌a.txt", "📌c.txt"]);
            workspace.close_saved_tabs(window, cx);
            assert_eq!(names(workspace), ["📌a.txt", "📌c.txt"]);

            // ⌘W doesn't close them either (it notifies). Unpinning allows closing.
            workspace.select_tab(0, window, cx);
            workspace.close_active_editor(window, cx);
            assert_eq!(names(workspace), ["📌a.txt", "📌c.txt"]);
            let toast = workspace
                .notifications
                .toasts
                .last()
                .map(|toast| toast.text.to_string())
                .unwrap_or_default();
            assert!(
                !toast.is_empty(),
                "notify instead of silently doing nothing"
            );
            workspace.toggle_tab_pin(0, cx);
            assert_eq!(names(workspace), ["📌c.txt", "a.txt"]);
            let a = index_of(workspace, "a.txt");
            workspace.select_tab(a, window, cx);
            workspace.close_active_editor(window, cx);
            assert_eq!(names(workspace), ["📌c.txt"]);
        });
        std::fs::remove_dir_all(&root).ok();
    }

    #[gpui::test]
    fn pins_come_back_with_the_restored_tabs(cx: &mut gpui::TestAppContext) {
        let (workspace, cx, root) = workspace_with_tabs("restore", &["a.txt", "b.txt"], cx);
        let project = root.join("project");
        workspace.update_in(cx, |workspace, window, cx| {
            let b = index_of(workspace, "b.txt");
            workspace.toggle_tab_pin(b, cx);
            let state = workspace.persisted_state();
            assert_eq!(state.projects[0].pinned_files, vec![project.join("b.txt")]);
            // Reopen the tab strip in the same window (same path as a rail switch or restart restore).
            workspace.restore_open_file(
                &[RestoredTabs {
                    files: vec![project.join("a.txt"), project.join("b.txt")],
                    active: 0,
                    pinned: vec![project.join("b.txt")],
                }],
                window,
                cx,
            );
            assert_eq!(names(workspace), ["📌b.txt", "a.txt"]);
            let active_tab = workspace.active_session().editor_area.active_tab;
            assert!(workspace.active_session().editor_area.tabs[active_tab]
                .path
                .ends_with("a.txt"));
        });
        std::fs::remove_dir_all(&root).ok();
    }
}
