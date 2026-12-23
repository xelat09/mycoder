use crate::workspace::*;

/// The dialog opened by **clicking** ＋ Task in the Fleet sidebar must have focus on the input
/// (user report 2026-09-23: "sometimes cannot type"). The button's parent (sidebar) mouse-down
/// took back `control_focus` via the same click's bubbling, so typing worked with ⌘N but not with a click.
#[gpui::test]
fn clicking_add_task_leaves_the_dialog_input_focused(cx: &mut gpui::TestAppContext) {
    let root = std::env::temp_dir().join(format!(
        "mycoder_add_task_focus_{}_{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&root).unwrap();
    let settings_path = root.join("settings.json");
    std::fs::write(&settings_path, r#"{"agent_prewarm":false}"#).unwrap();
    cx.update(|cx| {
        settings::init(Some(settings_path), None, cx);
        // Install the default keymap so Esc (`editor::Cancel`) goes through as a real key.
        let bindings = keymap_core::load_bindings(keymap_core::DEFAULT_KEYMAP_JSON, cx)
            .expect("Could load the default keymap");
        cx.bind_keys(bindings);
    });
    let (workspace, cx) =
        cx.add_window_view(|_, cx| Workspace::new(vec![root.clone()], Theme::dark(), None, cx));
    workspace.update_in(cx, |workspace, _window, cx| {
        for session in workspace.project_sessions.sessions_mut() {
            session._watch = None;
            session._watch_pump = None;
            session
                .terminal_dock
                .update(cx, |dock, _| dock.use_test_terminals());
        }
        workspace.chrome.fleet_mode = true;
        // Make the left column the Fleet sidebar (if the explorer is open, that is shown instead).
        workspace.chrome.show_left = true;
        workspace.chrome.show_herd = true;
        workspace.seed_fleet_cells(cx);
        cx.notify();
    });
    cx.run_until_parked();
    // Before pressing ＋ Task we are on the sidebar (used to check the Esc return target).
    workspace.update_in(cx, |workspace, window, cx| {
        let sidebar = workspace.chrome.control_focus.clone();
        window.focus(&sidebar, cx);
    });
    cx.run_until_parked();

    let button = cx
        .debug_bounds("fleet-add-task")
        .expect("＋ Task is rendered in the Fleet sidebar");
    cx.simulate_mouse_down(button.center(), MouseButton::Left, gpui::Modifiers::none());
    cx.run_until_parked();

    workspace.update_in(cx, |workspace, window, cx| {
        assert!(
            workspace.chrome.new_task.is_some(),
            "Clicking ＋ Task opens the dialog"
        );
        assert!(
            workspace.new_task_input_focused(window, cx),
            "The dialog is open but the input has no focus = typing goes to the background"
        );
    });

    // Not just focus: typed characters actually enter the field (same input path as IME).
    cx.simulate_input("fix login");
    cx.run_until_parked();
    workspace.update_in(cx, |workspace, _window, cx| {
        assert_eq!(
            workspace.new_task_input_text(cx).as_deref(),
            Some("fix login"),
            "Typing does not enter the ＋ Task input"
        );
    });

    // Clicking outside the input (the dialog margin) keeps focus there. Without a background occluder,
    // a margin click reaches the sidebar / Task card behind and takes focus.
    let input_row = cx
        .debug_bounds("new-task-dialog")
        .expect("The ＋ Task dialog is rendered");
    cx.simulate_mouse_down(
        point(input_row.origin.x + px(4.), input_row.origin.y + px(4.)),
        MouseButton::Left,
        gpui::Modifiers::none(),
    );
    cx.run_until_parked();
    workspace.update_in(cx, |workspace, window, cx| {
        assert!(
            workspace.new_task_input_focused(window, cx),
            "A margin click moved focus out of the input"
        );
    });

    // Esc closes it and returns focus to the sidebar we were on before pressing (UI-SPEC §7).
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    workspace.update_in(cx, |workspace, window, _cx| {
        assert!(
            workspace.chrome.new_task.is_none(),
            "Esc does not close the ＋ Task dialog"
        );
        assert!(
            workspace.chrome.control_focus.is_focused(window),
            "After cancel, focus does not return to the sidebar we were on"
        );
        for session in workspace.project_sessions.sessions_mut() {
            session._watch = None;
            session._watch_pump = None;
        }
    });
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn fleet_panes_keep_their_threads(cx: &mut gpui::TestAppContext) {
    let root = std::env::temp_dir().join(format!(
        "mycoder_fleet_panes_{}_{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&root).unwrap();
    let settings_path = root.join("settings.json");
    std::fs::write(&settings_path, r#"{"agent_prewarm":false}"#).unwrap();
    cx.update(|cx| settings::init(Some(settings_path), None, cx));
    let (workspace, cx) =
        cx.add_window_view(|_, cx| Workspace::new(vec![root.clone()], Theme::dark(), None, cx));
    workspace.update_in(cx, |workspace, window, cx| {
        for session in workspace.project_sessions.sessions_mut() {
            session._watch = None;
            session._watch_pump = None;
            // Create terminals without PTYs. Starting a real shell makes its reader thread
            // interrupt the `gpui::test` scheduler and fail with "not deterministic"
            // (frequent on slow CI machines, 2026-09-18).
            session
                .terminal_dock
                .update(cx, |dock, _| dock.use_test_terminals());
        }
        workspace.chrome.fleet_mode = true;
        workspace.seed_fleet_cells(cx);
        let original = workspace.fleet_cell_agent(0).unwrap();
        original.update(cx, |panel, cx| {
            panel.ensure_named_thread("original", &[], "Claude Code", cx);
        });
        workspace.add_fleet_agent(cx);
        let added = workspace.fleet_cell_agent(1).unwrap();
        added.update(cx, |panel, cx| {
            panel.ensure_named_thread("added", &[], "Claude Code", cx);
        });
        workspace.add_fleet_agent(cx);
        assert_eq!(workspace.chrome.fleet_cells.len(), 3);
        assert_eq!(workspace.fleet_cell_agent(0).unwrap(), original);
        assert_eq!(workspace.fleet_cell_agent(1).unwrap(), added);
        assert_ne!(original, added);
        assert_eq!(
            original.read(cx).active_thread_name().as_deref(),
            Some("original")
        );

        workspace.close_fleet_cell(1, cx);
        assert_eq!(
            workspace.project_sessions.projects[0]
                .session
                .fleet_agents
                .len(),
            3
        );
        workspace.project_sessions.projects[0].session.agent_panel = added.clone();
        workspace.reveal_agent_in_fleet(0, added.read(cx).active_thread(), window, cx);
        assert_eq!(workspace.chrome.fleet_cells.len(), 3);
        assert_eq!(workspace.fleet_cell_agent(2).unwrap(), added);

        // Stage (F2): however many cells there are, there is one Task card per Task. Pinning the same Task does not
        // duplicate it, and if the width cannot fit 420px × columns, reduce the columns (FLEET §3.4).
        let space = workspace.project_sessions.projects[0].task_space.id.clone();
        workspace.chrome.stage_width = 1500.;
        assert_eq!(workspace.stage_cards().len(), 1);
        workspace.toggle_stage_pin(space.clone(), cx);
        assert_eq!(
            workspace.chrome.stage_columns, 2,
            "Pinning expands to two or more columns"
        );
        assert_eq!(
            workspace.stage_cards().len(),
            1,
            "One card if the pin and selection are the same Task"
        );
        // Pins and column count are kept in the window session and restored (O21).
        let saved = workspace.persisted_state();
        assert_eq!(saved.stage_pinned, vec![space.as_str().to_string()]);
        assert_eq!(saved.stage_columns, 2);
        let payload = serde_json::to_string(&saved).unwrap();
        workspace.chrome.stage_pinned.clear();
        workspace.chrome.stage_columns = 1;
        workspace.restore_window_state(&payload, cx);
        assert_eq!(
            workspace.chrome.stage_pinned,
            vec![space.clone()],
            "Pins survive a restart"
        );
        assert_eq!(workspace.chrome.stage_columns, 2);
        workspace.chrome.stage_columns = 3;
        workspace.chrome.stage_width = 800.;
        assert!(
            workspace.stage_cards().len() <= 1,
            "Reduce columns when width is insufficient"
        );
        workspace.toggle_stage_pin(space, cx);
        assert!(
            workspace.chrome.stage_pinned.is_empty(),
            "Pressing ◫ again removes the pin"
        );
        // Tabs inside a Task (F2): the selected surface is remembered per Task, and cards do not multiply.
        let cells_before = workspace.chrome.fleet_cells.len();
        workspace.add_terminal_to_selected_task(cx);
        assert_eq!(
            workspace.chrome.fleet_cells.len(),
            cells_before + 1,
            "The terminal remains an entity in fleet_cells"
        );
        assert_eq!(
            workspace.stage_cards().len(),
            1,
            "But the stage still has one card"
        );
        // Side pane (§3.5): adding a terminal opens it alongside. The conversation partner does not change, and closing returns to the conversation.
        let space = workspace.project_sessions.projects[0].task_space.id.clone();
        assert!(matches!(
            workspace.stage_side(&space),
            Some(FleetPane::Shell { .. })
        ));
        assert!(
            workspace.conversation_panel(0) == added,
            "Opening the side pane keeps the operation target"
        );
        workspace.chrome.stage_width = 1500.;
        assert!(
            workspace.stage_card_is_wide(),
            "One 1500px card can split with the conversation"
        );
        workspace.chrome.stage_width = 800.;
        assert!(
            !workspace.stage_card_is_wide(),
            "A narrow card makes the side pane fill it"
        );
        workspace.set_stage_side(0, None, cx);
        assert!(workspace.stage_side(&space).is_none());
        assert_eq!(workspace.conversation_panel(0), added);
    });
    cx.run_until_parked();
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
    cx.run_until_parked();
    workspace.update_in(cx, |workspace, _, _| {
        for session in workspace.project_sessions.sessions_mut() {
            session._watch = None;
            session._watch_pump = None;
        }
    });
    let _ = std::fs::remove_dir_all(root);
}

/// An answer entry point ("Answer" on a Task header / "Open to answer" on an Attention card) gives
/// the pane maximum room: the stage drops to one column and the bottom dock collapses, so a
/// waiting question fits instead of needing a scroll. Both restore with one click.
#[gpui::test]
fn answering_a_question_gives_the_pane_room(cx: &mut gpui::TestAppContext) {
    let root = std::env::temp_dir().join(format!(
        "mycoder_answer_room_{}_{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&root).unwrap();
    let settings_path = root.join("settings.json");
    std::fs::write(&settings_path, r#"{"agent_prewarm":false}"#).unwrap();
    cx.update(|cx| settings::init(Some(settings_path), None, cx));
    let (workspace, cx) =
        cx.add_window_view(|_, cx| Workspace::new(vec![root.clone()], Theme::dark(), None, cx));
    workspace.update(cx, |workspace, cx| {
        workspace.chrome.stage_columns = 3;
        workspace.chrome.bottom_height = crate::workspace::BOTTOM_DOCK_HEIGHT;
        workspace.give_answer_room(cx);
        assert_eq!(
            workspace.chrome.stage_columns, 1,
            "one column while answering"
        );
        assert!(
            workspace.chrome.bottom_height <= crate::workspace::BOTTOM_DOCK_MIN,
            "the dock collapses while answering"
        );
        // Idempotent: pressing Answer again does not shuffle the layout further.
        workspace.give_answer_room(cx);
        assert_eq!(workspace.chrome.stage_columns, 1);
    });
    let _ = std::fs::remove_dir_all(root);
}
