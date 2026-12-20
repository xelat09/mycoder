use crate::workspace::*;

/// While the rail has focus, plain ↑/↓ switch projects, and **focus stays on the rail after switching** —
/// so you can press repeatedly. Escape exits to the work surface; ⌘{ ⌘} always remains tab switching (2026-09-12).
#[gpui::test]
fn rail_focus_routes_arrow_keys_to_projects(cx: &mut gpui::TestAppContext) {
    fn key(stroke: &str) -> KeyDownEvent {
        KeyDownEvent {
            keystroke: gpui::Keystroke::parse_with_os(stroke, gpui::OperatingSystem::Linux)
                .unwrap(),
            is_held: false,
            prefer_character_input: false,
        }
    }

    let root =
        std::env::temp_dir().join(format!("mycoder_rail_arrow_switch_{}", std::process::id()));
    let project_a = root.join("a");
    let project_b = root.join("b");
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&project_a).unwrap();
    std::fs::create_dir_all(&project_b).unwrap();
    let settings_path = root.join("settings.json");
    std::fs::write(&settings_path, r#"{"onboarded":true}"#).unwrap();
    cx.update(|cx| settings::init(Some(settings_path), None, cx));

    let (workspace, cx) = cx.add_window_view(|_window, cx| {
        Workspace::new(
            vec![project_a.clone(), project_b.clone()],
            Theme::dark(),
            None,
            cx,
        )
    });
    workspace.update_in(cx, |workspace, window, cx| {
        for session in workspace.project_sessions.sessions_mut() {
            session._watch = None;
            session._watch_pump = None;
        }
        assert_eq!(workspace.project_sessions.active, 0);

        // Press the rail to put focus there.
        let rail = workspace.chrome.rail_focus.clone();
        window.focus(&rail, cx);

        workspace.on_rail_key_down(&key("down"), window, cx);
        assert_eq!(
            workspace.project_sessions.active, 1,
            "↓ goes to the next project"
        );
        assert!(
            workspace.chrome.rail_focus.is_focused(window),
            "Unless focus stays on the rail after switching, the second ↑↓ has no effect"
        );

        workspace.on_rail_key_down(&key("down"), window, cx);
        assert_eq!(
            workspace.project_sessions.active, 0,
            "Wraps from the end to the start"
        );
        workspace.on_rail_key_down(&key("up"), window, cx);
        assert_eq!(
            workspace.project_sessions.active, 1,
            "↑ goes to the previous project (wrapping)"
        );

        // Do not intercept modified keys (⌃⌘↑↓ is handled by the keymap).
        workspace.on_rail_key_down(&key("ctrl-cmd-down"), window, cx);
        assert_eq!(
            workspace.project_sessions.active, 1,
            "Modified keys are not handled here"
        );

        // ⌘{ ⌘} stays tab switching even with rail focus (the override was removed).
        workspace.select_next_tab(&SelectNextTab, window, cx);
        workspace.select_prev_tab(&SelectPrevTab, window, cx);
        assert_eq!(
            workspace.project_sessions.active, 1,
            "⌘{{ ⌘}} does not move projects"
        );

        // Escape returns to the work surface = subsequent ↑/↓ no longer reach the rail.
        workspace.on_rail_key_down(&key("escape"), window, cx);
        assert!(
            !workspace.chrome.rail_focus.is_focused(window),
            "Escape removes focus from the rail"
        );
    });
    let _ = std::fs::remove_dir_all(&root);
}

/// Rail key operations (↑/↓, ⌃⌘↑↓, ⌘1..9) count **only slots shown on the rail**. Captain and
/// Task worktrees created by Captain or ＋ Task are appended to the slots but are not shown on the rail, so they are
/// not included (user pointed out 2026-10-07: navigation had included worktrees).
#[gpui::test]
fn rail_keys_skip_task_worktrees(cx: &mut gpui::TestAppContext) {
    fn key(stroke: &str) -> KeyDownEvent {
        KeyDownEvent {
            keystroke: gpui::Keystroke::parse_with_os(stroke, gpui::OperatingSystem::Linux)
                .unwrap(),
            is_held: false,
            prefer_character_input: false,
        }
    }

    let root = std::env::temp_dir().join(format!(
        "mycoder_rail_skips_tasks_{}_{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    // Slot order = a / b / two Tasks of a / c (c was opened after creating the Tasks).
    // Only three slots appear on the rail: a, b, c.
    let roots: Vec<PathBuf> = ["a", "b", "a-task-1", "a-task-2", "c"]
        .iter()
        .map(|name| root.join(name))
        .collect();
    for path in &roots {
        std::fs::create_dir_all(path).unwrap();
    }
    let settings_path = root.join("settings.json");
    std::fs::write(
        &settings_path,
        r#"{"onboarded":true,"agent_prewarm":false}"#,
    )
    .unwrap();
    cx.update(|cx| settings::init(Some(settings_path), None, cx));

    let (workspace, cx) =
        cx.add_window_view(|_window, cx| Workspace::new(roots.clone(), Theme::dark(), None, cx));
    workspace.update_in(cx, |workspace, window, cx| {
        for session in workspace.project_sessions.sessions_mut() {
            session._watch = None;
            session._watch_pump = None;
        }
        for (index, repository) in ["repo-a", "repo-b", "repo-a", "repo-a", "repo-c"]
            .iter()
            .enumerate()
        {
            workspace.project_sessions.projects[index]
                .task_space
                .repository_id = repository.to_string();
        }
        for index in [2, 3] {
            workspace.project_sessions.projects[index].task_space.kind = SpaceKind::Task;
        }
        assert_eq!(workspace.rail_slots(), vec![0, 1, 4]);
        assert_eq!(workspace.project_sessions.active, 0);

        let rail = workspace.chrome.rail_focus.clone();
        window.focus(&rail, cx);
        workspace.on_rail_key_down(&key("down"), window, cx);
        assert_eq!(workspace.project_sessions.active, 1, "a → b");
        workspace.on_rail_key_down(&key("down"), window, cx);
        assert_eq!(
            workspace.project_sessions.active, 4,
            "After b comes c; the intervening Task worktrees are skipped"
        );
        workspace.on_rail_key_down(&key("down"), window, cx);
        assert_eq!(
            workspace.project_sessions.active, 0,
            "Wraps from the end to the start"
        );
        workspace.on_rail_key_down(&key("up"), window, cx);
        assert_eq!(workspace.project_sessions.active, 4, "↑ also skips Tasks");

        // ⌃⌘↑↓ cycles the same way. When on a Task, count from the lit a slot on the rail.
        workspace.switch_project(2, window, cx);
        assert_eq!(workspace.project_sessions.active, 2);
        workspace.switch_adjacent_project(1, window, cx);
        assert_eq!(
            workspace.project_sessions.active, 1,
            "After a's Task comes b"
        );
        workspace.switch_project(3, window, cx);
        workspace.switch_adjacent_project(-1, window, cx);
        assert_eq!(workspace.project_sessions.active, 4, "Before a's Task is c");

        // ⌘1..9 addresses the nth rail slot. ⌘3 = c (not the third slot's Task); ⌘4 has no slot.
        workspace.switch_rail_project_flashed(0, window, cx);
        assert_eq!(workspace.project_sessions.active, 0);
        workspace.switch_rail_project_flashed(2, window, cx);
        assert_eq!(
            workspace.project_sessions.active, 4,
            "⌘3 is c, the third rail slot"
        );
        workspace.switch_rail_project_flashed(3, window, cx);
        assert_eq!(
            workspace.project_sessions.active, 4,
            "⌘4 does nothing because there is no fourth rail slot (does not go to a Task)"
        );
    });
    let _ = std::fs::remove_dir_all(&root);
}

/// While repeatedly pressing ↑/↓ on the rail, landing on a **not-yet-open project** and
/// triggering tab restore must not move the key target off the rail. Restore moves focus to the editor for each tab,
/// so unless it is returned, ↑/↓ becomes caret movement from that moment and repeated presses stop
/// (appearing to stop when an HTML tab shows up; user report 2026-09-19).
#[gpui::test]
fn restoring_a_projects_tabs_does_not_steal_the_rails_keys(cx: &mut gpui::TestAppContext) {
    fn key(stroke: &str) -> KeyDownEvent {
        KeyDownEvent {
            keystroke: gpui::Keystroke::parse_with_os(stroke, gpui::OperatingSystem::Linux)
                .unwrap(),
            is_held: false,
            prefer_character_input: false,
        }
    }

    let root =
        std::env::temp_dir().join(format!("mycoder_rail_restore_focus_{}", std::process::id()));
    let project_a = root.join("a");
    let project_b = root.join("b");
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&project_a).unwrap();
    std::fs::create_dir_all(&project_b).unwrap();
    let page = project_b.join("index.html");
    std::fs::write(&page, "<h1>hi</h1>\n").unwrap();
    let settings_path = root.join("settings.json");
    std::fs::write(&settings_path, r#"{"onboarded":true}"#).unwrap();
    cx.update(|cx| settings::init(Some(settings_path), None, cx));

    let (workspace, cx) = cx.add_window_view(|_window, cx| {
        Workspace::new(
            vec![project_a.clone(), project_b.clone()],
            Theme::dark(),
            None,
            cx,
        )
    });
    workspace.update_in(cx, |workspace, window, cx| {
        for session in workspace.project_sessions.sessions_mut() {
            session._watch = None;
            session._watch_pump = None;
        }
        // Make b "not yet opened, with one HTML tab" (so landing triggers restore).
        workspace.project_sessions.projects[1].open_files = vec![page.clone()];
        workspace.project_sessions.projects[1].active_file = 0;
        workspace.project_sessions.projects[1]
            .session
            .editor_area
            .loaded = false;

        let rail = workspace.chrome.rail_focus.clone();
        window.focus(&rail, cx);
        workspace.on_rail_key_down(&key("down"), window, cx);
        assert_eq!(workspace.project_sessions.active, 1, "↓ goes to b");
        assert_eq!(
            workspace.active_session_mut().editor_area.tabs.len(),
            1,
            "b's tab is restored"
        );
        assert!(
            workspace.chrome.rail_focus.is_focused(window),
            "Tab restore stole the key target from the rail (repeated ↑/↓ stopped)"
        );

        // Repeated presses continue (if they had stopped, active would not change here).
        workspace.on_rail_key_down(&key("down"), window, cx);
        assert_eq!(
            workspace.project_sessions.active, 0,
            "↑/↓ still works after restore"
        );

        for session in workspace.project_sessions.sessions_mut() {
            session._watch = None;
            session._watch_pump = None;
        }
    });
    let _ = std::fs::remove_dir_all(&root);
}

/// Rail's "AI thread list": in Editor, switches the left column to herd (exclusive with Todo/git); pressing again
/// returns to the explorer. In Fleet, the same icon becomes the way back to the Fleet sidebar.
#[gpui::test]
fn the_rail_threads_icon_switches_the_left_column(cx: &mut gpui::TestAppContext) {
    let root = std::env::temp_dir().join(format!(
        "mycoder_rail_threads_{}_{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&root).unwrap();
    let settings_path = root.join("settings.json");
    std::fs::write(
        &settings_path,
        r#"{"onboarded":true,"agent_prewarm":false}"#,
    )
    .unwrap();
    cx.update(|cx| settings::init(Some(settings_path), None, cx));
    let (workspace, cx) =
        cx.add_window_view(|_, cx| Workspace::new(vec![root.clone()], Theme::dark(), None, cx));
    workspace.update_in(cx, |workspace, window, cx| {
        for session in workspace.project_sessions.sessions_mut() {
            session._watch = None;
            session._watch_pump = None;
        }
        assert!(!workspace.herd_column_visible(cx));

        // Even if Todo is shown, the list takes over (the left column is exclusive).
        workspace
            .active_session_mut()
            .todo_panel
            .update(cx, |panel, cx| panel.set_open(true, cx));
        workspace.toggle_herd_sidebar(cx);
        assert!(workspace.herd_column_visible(cx));
        assert!(
            !workspace.active_session_mut().todo_panel.read(cx).open,
            "Todo is folded"
        );

        // Press again to return to the explorer (the left column stays open).
        workspace.toggle_herd_sidebar(cx);
        assert!(!workspace.herd_column_visible(cx));
        assert!(workspace.chrome.show_left && !workspace.chrome.show_herd);

        // Fleet defaults to the Fleet sidebar. Even after switching to the explorer, the same icon returns there.
        workspace.toggle_fleet_mode(&ToggleFleet, window, cx);
        assert!(workspace.herd_column_visible(cx));
        workspace.toggle_herd_sidebar(cx);
        assert!(!workspace.herd_column_visible(cx), "To the explorer");
        workspace.toggle_herd_sidebar(cx);
        assert!(
            workspace.herd_column_visible(cx),
            "Back to the Fleet sidebar"
        )
    });
    let _ = std::fs::remove_dir_all(root);
}
