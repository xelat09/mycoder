use super::*;

/// O24·C03: Drag a tab to the right and drop it to arrange the files in the right split pane (main pane
/// Tabs and selections remain as they are (if open, override). Notify tabs that are not files without arranging them.
#[gpui::test]
fn a_dragged_tab_opens_on_the_right(cx: &mut gpui::TestAppContext) {
    let root = std::env::temp_dir().join(format!("mycoder_split_drop_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    let settings_path = root.join("settings.json");
    std::fs::write(&settings_path, r#"{"agent_prewarm":false}"#).unwrap();
    std::fs::write(root.join("a.txt"), "alpha\n").unwrap();
    std::fs::write(root.join("b.txt"), "beta\n").unwrap();
    cx.update(|cx| settings::init(Some(settings_path), None, cx));
    let (workspace, cx) = cx
        .add_window_view(|_window, cx| Workspace::new(vec![root.clone()], Theme::dark(), None, cx));
    workspace.update_in(cx, |workspace, window, cx| {
        for session in workspace.project_sessions.sessions_mut() {
            session._watch = None;
            session._watch_pump = None;
        }
        workspace.open_file_sync(root.join("a.txt"), window, cx);
        workspace.open_file_sync(root.join("b.txt"), window, cx);
        assert_eq!(workspace.active_session_mut().editor_area.active_tab, 1);
        let split_text = |workspace: &Workspace, cx: &App| {
            workspace
                .active_session()
                .editor_area
                .split_editor
                .as_ref()
                .map(|split| split.read(cx).plain_text())
        };

        workspace.split_dragged_tab(0, window, cx);
        assert_eq!(split_text(workspace, cx).as_deref(), Some("alpha\n"));
        assert_eq!(
            workspace.active_session_mut().editor_area.tabs.len(),
            2,
            "The tabs in the main pane remain the same."
        );
        assert_eq!(workspace.active_session_mut().editor_area.active_tab, 1);

        workspace.split_dragged_tab(1, window, cx);
        assert_eq!(
            split_text(workspace, cx).as_deref(),
            Some("beta\n"),
            "overrideru"
        );

        workspace
            .active_session_mut()
            .terminal_dock
            .update(cx, |dock, _cx| dock.use_test_terminals());
        workspace.new_terminal_tab(&NewTerminalTab, window, cx);
        workspace.split_dragged_tab(2, window, cx);
        assert_eq!(split_text(workspace, cx).as_deref(), Some("beta\n"));
        assert!(workspace
            .notifications
            .toasts
            .iter()
            .any(|toast| toast.text.as_ref() == i18n::t!("tabs.split_needs_file")));
    });
    let _ = std::fs::remove_dir_all(&root);
}
