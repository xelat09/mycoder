use super::helpers::*;
use crate::workspace::*;

/// Even during AI full-screen, operations that bring the editor area forward (open settings, open a file) must work.
/// Full-screen replaces the center with the Agent, so without folding it, "opening" would appear to do nothing.
#[gpui::test]
fn opening_a_surface_while_the_agent_is_maximized_unmaximizes_it(cx: &mut gpui::TestAppContext) {
    let root =
        std::env::temp_dir().join(format!("mycoder_agent_unmaximize_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    let file = root.join("a.txt");
    std::fs::write(&file, "x\n").unwrap();
    let settings_path = root.join("settings.json");
    std::fs::write(&settings_path, r#"{}"#).unwrap();
    cx.update(|cx| settings::init(Some(settings_path), None, cx));

    let (workspace, cx) = cx
        .add_window_view(|_window, cx| Workspace::new(vec![root.clone()], Theme::dark(), None, cx));
    workspace.update_in(cx, |workspace, window, cx| {
        for session in workspace.project_sessions.sessions_mut() {
            session._watch = None;
            session._watch_pump = None;
        }

        // Open settings with ⌘,.
        workspace.toggle_agent_full_screen_state(window, cx);
        assert!(workspace.chrome.agent_full_screen);
        workspace.open_settings_action(&OpenSettings, window, cx);
        assert!(workspace.chrome.show_settings);
        assert!(
            !workspace.chrome.agent_full_screen,
            "Opening settings folds full-screen (settings cannot be seen while the center is the Agent)"
        );
        assert!(workspace.selected_surface().is_agent(), "AI remains after returning");

        // File-opening paths (⌘P, tree, search jump).
        workspace.toggle_agent_full_screen_state(window, cx);
        assert!(workspace.chrome.agent_full_screen);
        workspace.open_file(file.clone(), window, cx);
        assert!(
            !workspace.chrome.agent_full_screen,
            "Opening a file folds full-screen"
        );

        // A transcript link (reported 2026-11-12: clicking in full-screen showed nothing).
        workspace.toggle_agent_full_screen_state(window, cx);
        assert!(workspace.chrome.agent_full_screen);
        let active = workspace.project_sessions.active;
        workspace.open_transcript_path(active, file.clone(), Some(1), None, cx);
        assert!(
            !workspace.chrome.agent_full_screen,
            "Clicking a transcript link folds full-screen"
        );
    });
    let _ = std::fs::remove_dir_all(&root);
}

#[gpui::test]
fn agent_full_screen_keeps_thread_tab_keys(cx: &mut gpui::TestAppContext) {
    let root = std::env::temp_dir().join(format!(
        "mycoder_agent_fullscreen_keys_{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    let settings_path = root.join("settings.json");
    std::fs::write(&settings_path, r#"{}"#).unwrap();
    cx.update(|cx| {
        settings::init(Some(settings_path), None, cx);
        let bindings = keymap_core::load_bindings(keymap_core::DEFAULT_KEYMAP_JSON, cx)
            .expect("Could load the default keymap");
        cx.bind_keys(bindings);
    });

    let (workspace, cx) = cx
        .add_window_view(|_window, cx| Workspace::new(vec![root.clone()], Theme::dark(), None, cx));
    workspace.update_in(cx, |workspace, window, cx| {
        // If the notify watcher's real thread wakes a test-scheduler task, the test is judged "non-deterministic" and
        // panics, so drop unnecessary watchers at the start of key-delivery tests.
        for session in workspace.project_sessions.sessions_mut() {
            session._watch = None;
            session._watch_pump = None;
        }
        workspace
            .active_session_mut()
            .agent_panel
            .update(cx, |panel, cx| panel.new_thread(cx));
        workspace.toggle_agent_full_screen_state(window, cx);
    });
    cx.run_until_parked();
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
    cx.run_until_parked();

    let before = workspace.read_with(cx, |workspace, cx| {
        workspace
            .active_session()
            .agent_panel
            .read(cx)
            .statuses()
            .len()
    });
    assert_eq!(before, 2, "Assumes two threads");

    // Touching the left dock (explorer etc.) during full-screen sets agent_active to false.
    // ⌘W must still act on the thread tab afterwards (the real bug's reproduction condition).
    workspace.update_in(cx, |workspace, _window, _cx| {
        workspace.select_surface(SurfaceSelection::Editor);
    });
    cx.simulate_keystrokes("ctrl-w");
    let after = workspace.read_with(cx, |workspace, cx| {
        workspace
            .active_session()
            .agent_panel
            .read(cx)
            .statuses()
            .len()
    });
    assert_eq!(after, 1, "⌘W closes the thread tab even in AI full-screen");

    workspace.update_in(cx, |workspace, _window, _cx| {
        for session in workspace.project_sessions.sessions_mut() {
            session._watch = None;
            session._watch_pump = None;
        }
    });
    let _ = std::fs::remove_dir_all(root);
}

/// ⌘T in the Agent tab's input = new thread (the counterpart of ⌘W closing). Since the input is an Editor,
/// verify with real key delivery that it is not taken by the editor's ⌘T (workspace symbol search).
#[gpui::test]
fn cmd_t_in_the_agent_composer_opens_a_new_thread(cx: &mut gpui::TestAppContext) {
    let root = std::env::temp_dir().join(format!("mycoder_agent_cmd_t_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    let settings_path = root.join("settings.json");
    std::fs::write(&settings_path, r#"{"agent_prewarm":false}"#).unwrap();
    cx.update(|cx| {
        settings::init(Some(settings_path), None, cx);
        let bindings = keymap_core::load_bindings(keymap_core::DEFAULT_KEYMAP_JSON, cx)
            .expect("Could load the default keymap");
        cx.bind_keys(bindings);
    });
    let (workspace, cx) = cx
        .add_window_view(|_window, cx| Workspace::new(vec![root.clone()], Theme::dark(), None, cx));
    workspace.update_in(cx, |workspace, _window, _cx| {
        for session in workspace.project_sessions.sessions_mut() {
            session._watch = None;
            session._watch_pump = None;
        }
        // Agents is a permanent tab. Tab selection, not the right dock, determines what is shown, so
        // select the Agents tab before focusing the composer.
        workspace.select_surface(SurfaceSelection::Agent);
    });
    cx.run_until_parked();
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
    workspace.update_in(cx, |workspace, window, cx| {
        workspace
            .active_session_mut()
            .agent_panel
            .update(cx, |panel, cx| panel.focus_composer(window, cx));
    });
    cx.run_until_parked();
    let threads = |workspace: &Entity<Workspace>, cx: &mut gpui::VisualTestContext| {
        workspace.read_with(cx, |workspace, cx| {
            workspace
                .active_session()
                .agent_panel
                .read(cx)
                .statuses()
                .len()
        })
    };
    let before = threads(&workspace, cx);

    cx.simulate_keystrokes("ctrl-t");
    assert_eq!(
        threads(&workspace, cx),
        before + 1,
        "⌘T in the input opens a new thread"
    );
    assert!(
        workspace.read_with(cx, |workspace, _| workspace.overlays.picker.is_none()),
        "The symbol-search picker does not open"
    );

    workspace.update_in(cx, |workspace, _window, _cx| {
        for session in workspace.project_sessions.sessions_mut() {
            session._watch = None;
            session._watch_pump = None;
        }
    });
    let _ = std::fs::remove_dir_all(root);
}

/// Exactly one of the permanent Agents surface and file tabs is selected. Through open, click or close,
/// `selected_surface` is the source of truth and `agent_active` follows it (A7–A18).
#[gpui::test]
fn one_authoritative_surface_across_open_select_and_close(cx: &mut gpui::TestAppContext) {
    let (root, workspace, cx) = chat_workspace(cx, "single_surface");
    let first = root.join("project/a.txt");
    let second = root.join("project/b.txt");
    std::fs::write(&first, "a\n").unwrap();
    std::fs::write(&second, "b\n").unwrap();
    workspace.update_in(cx, |workspace, window, cx| {
        // At startup the permanent Agents surface is selected (full pane).
        assert_eq!(workspace.selected_surface(), SurfaceSelection::Agent);
        assert!(workspace.active_session_mut().agent_active);

        // Opening a file moves to the editor surface. active_tab holds the index; surface selection does not depend on it.
        workspace.open_file_sync(first.clone(), window, cx);
        assert_eq!(workspace.selected_surface(), SurfaceSelection::Editor);
        assert!(!workspace.active_session_mut().agent_active);
        assert_eq!(workspace.active_session_mut().editor_area.active_tab, 0);

        workspace.open_file_sync(second.clone(), window, cx);
        assert_eq!(workspace.selected_surface(), SurfaceSelection::Editor);
        assert_eq!(workspace.active_session_mut().editor_area.active_tab, 1);

        // Clicking the Agents tab keeps the files and only returns selection to the Agent.
        workspace.activate_agent_tab(window, cx);
        assert_eq!(workspace.selected_surface(), SurfaceSelection::Agent);
        assert!(workspace.active_session_mut().agent_active);
        assert_eq!(
            workspace.active_session_mut().editor_area.tabs.len(),
            2,
            "Must not close files"
        );

        // Clicking a file tab returns to that file.
        workspace.select_tab(0, window, cx);
        assert_eq!(workspace.selected_surface(), SurfaceSelection::Editor);
        assert_eq!(workspace.active_session_mut().editor_area.active_tab, 0);

        // Closing the selected tab leaves the remaining one selected.
        workspace.close_tab_now(0, window, cx);
        assert_eq!(workspace.selected_surface(), SurfaceSelection::Editor);
        assert_eq!(workspace.active_session_mut().editor_area.active_tab, 0);

        // Closing the last tab returns to Agents.
        workspace.close_tab_now(0, window, cx);
        assert_eq!(workspace.selected_surface(), SurfaceSelection::Agent);
        assert!(workspace.active_session_mut().agent_active);
        assert!(workspace.active_session_mut().editor_area.tabs.is_empty());
    });
    let _ = std::fs::remove_dir_all(root);
}

/// The selected surface is restored after a restart (A6/A30). Even if tab restore briefly moves to Editor, the saved value wins,
/// and `agent_active` is derived from the same value (no stale flag remains).
#[gpui::test]
fn selected_surface_survives_a_restart(cx: &mut gpui::TestAppContext) {
    let (root, workspace, cx) = chat_workspace(cx, "surface_restart");
    let file = root.join("project/a.txt");
    std::fs::write(&file, "a\n").unwrap();
    let (agent_payload, editor_payload) = workspace.update_in(cx, |workspace, window, cx| {
        workspace.open_file_sync(file.clone(), window, cx);
        assert_eq!(workspace.selected_surface(), SurfaceSelection::Editor);
        workspace.activate_agent_tab(window, cx);
        let agent_payload = serde_json::to_string(&workspace.persisted_state()).unwrap();

        workspace.select_tab(0, window, cx);
        assert_eq!(workspace.selected_surface(), SurfaceSelection::Editor);
        let editor_payload = serde_json::to_string(&workspace.persisted_state()).unwrap();
        (agent_payload, editor_payload)
    });
    assert!(agent_payload.contains("\"selected_surface_agent\":true"));
    assert!(editor_payload.contains("\"selected_surface_agent\":false"));

    let (reopened, cx) = cx.add_window_view(|_, cx| {
        Workspace::new(vec![root.join("project")], Theme::dark(), None, cx)
    });
    reopened.update_in(cx, |workspace, window, cx| {
        for session in workspace.project_sessions.sessions_mut() {
            session._watch = None;
            session._watch_pump = None;
        }
        // Reproduce startup order: opening saved tabs moves selection to Editor.
        workspace.restore_open_file(
            &[RestoredTabs {
                files: vec![file.clone()],
                active: 0,
                pinned: Vec::new(),
            }],
            window,
            cx,
        );
        assert_eq!(workspace.selected_surface(), SurfaceSelection::Editor);

        // Applying the saved value there makes Agents win (without closing the file).
        workspace.restore_window_state(&agent_payload, cx);
        assert_eq!(workspace.selected_surface(), SurfaceSelection::Agent);
        assert!(workspace.active_session_mut().agent_active);
        assert_eq!(
            workspace.active_session_mut().editor_area.tabs.len(),
            1,
            "The file tab remains"
        );

        // Conversely, if a file was selected and then closed, Editor returns.
        workspace.select_surface(SurfaceSelection::Agent);
        workspace.restore_window_state(&editor_payload, cx);
        assert_eq!(workspace.selected_surface(), SurfaceSelection::Editor);
        assert!(!workspace.active_session_mut().agent_active);
    });
    let _ = std::fs::remove_dir_all(root);
}

/// The Agents tab's contents use the whole main pane, not a fixed-width strip (A1/A19/A31/A32).
/// Widening the window grows it; it is much wider than the old fixed 380px. There is no resize handle.
#[gpui::test]
fn agent_tab_content_fills_and_follows_the_main_pane(cx: &mut gpui::TestAppContext) {
    let (root, workspace, cx) = chat_workspace(cx, "agent_full_width");
    workspace.update_in(cx, |workspace, _window, _cx| {
        assert_eq!(workspace.selected_surface(), SurfaceSelection::Agent);
    });

    let draw = |cx: &mut gpui::VisualTestContext| {
        cx.update(|window, cx| window.draw(cx).clear(cx));
    };

    // Narrow window: a width the old 380px strip could never reach.
    cx.simulate_resize(gpui::size(px(900.), px(700.)));
    cx.run_until_parked();
    draw(cx);
    draw(cx);
    let narrow = cx
        .debug_bounds("agent-tab-content")
        .expect("Agents tab contents are rendered");
    assert!(
        narrow.size.width > px(500.),
        "Has not reverted to the old fixed-width strip: {narrow:?}"
    );

    // Widening the window widens the contents = follows the pane, not a saved fixed width.
    cx.simulate_resize(gpui::size(px(1600.), px(900.)));
    cx.run_until_parked();
    draw(cx);
    draw(cx);
    let wide = cx
        .debug_bounds("agent-tab-content")
        .expect("Agents tab contents are rendered (after resize)");
    assert!(
        wide.size.width > narrow.size.width + px(300.),
        "Agents contents do not follow the widened pane: {narrow:?} -> {wide:?}"
    );

    let _ = std::fs::remove_dir_all(root);
}

/// ⌘, (⌃, on Linux / Windows) toggles Settings: the second press closes it again, like the
/// rail's ⚙ and Esc.
#[gpui::test]
fn open_settings_shortcut_toggles_settings(cx: &mut gpui::TestAppContext) {
    let (root, workspace, cx) = chat_workspace(cx, "settings_toggle");
    cx.update(|_window, cx| {
        let bindings = keymap_core::load_bindings(keymap_core::DEFAULT_KEYMAP_JSON, cx)
            .expect("Default keymap can be loaded");
        cx.bind_keys(bindings);
    });
    workspace.update_in(cx, |workspace, window, cx| {
        window.focus(&workspace.focus_handle, cx);
    });
    cx.simulate_keystrokes("ctrl-,");
    assert!(
        workspace.read_with(cx, |workspace, _| workspace.chrome.show_settings),
        "⌘, opens Settings"
    );
    cx.simulate_keystrokes("ctrl-,");
    assert!(
        !workspace.read_with(cx, |workspace, _| workspace.chrome.show_settings),
        "⌘, again closes it"
    );
    // Esc on the Settings surface closes it too (the view emits Close to the shell).
    cx.simulate_keystrokes("ctrl-,");
    assert!(workspace.read_with(cx, |workspace, _| workspace.chrome.show_settings));
    cx.update(|window, cx| window.draw(cx).clear(cx));
    cx.simulate_keystrokes("escape");
    assert!(
        !workspace.read_with(cx, |workspace, _| workspace.chrome.show_settings),
        "Esc closes Settings"
    );
    let _ = std::fs::remove_dir_all(root);
}

/// Switching surfaces by clicking the center etc. does not close settings. It closes only when the Agents tab is
/// explicitly pressed (the settings-home contract in UI-SPEC).
#[gpui::test]
fn settings_survive_surface_selection_until_the_agents_tab_is_pressed(
    cx: &mut gpui::TestAppContext,
) {
    let (root, workspace, cx) = chat_workspace(cx, "settings_surface");
    let file = root.join("project/note.txt");
    std::fs::write(&file, "x\n").unwrap();
    workspace.update_in(cx, |workspace, window, cx| {
        workspace.open_file_sync(file, window, cx);
        workspace.chrome.show_settings = true;

        // Clicking a file tab leaves settings open.
        workspace.select_tab(0, window, cx);
        assert!(workspace.chrome.show_settings);

        // Settings retreat only when the Agents tab is pressed.
        workspace.activate_agent_tab(window, cx);
        assert!(!workspace.chrome.show_settings);
    });
    let _ = std::fs::remove_dir_all(root);
}
