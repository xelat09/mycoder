use super::helpers::*;
use crate::workspace::*;

/// Tabs closed with ⌘W / × do not come back after a restart. Verified by round-tripping the window-session row (mycoder.db).
/// Reproduces the report "closed tabs come back" (2026-09-10).
#[gpui::test]
fn closed_tabs_do_not_come_back_after_restart(cx: &mut gpui::TestAppContext) {
    let root =
        std::env::temp_dir().join(format!("mycoder_tab_close_persist_{}", std::process::id()));
    let project_a = root.join("a");
    let project_b = root.join("b");
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&project_a).unwrap();
    std::fs::create_dir_all(&project_b).unwrap();
    let a1 = project_a.join("a1.txt");
    let a2 = project_a.join("a2.txt");
    let a3 = project_a.join("a3.txt");
    let b1 = project_b.join("b1.txt");
    let b2 = project_b.join("b2.txt");
    for path in [&a1, &a2, &a3, &b1, &b2] {
        std::fs::write(path, "x\n").unwrap();
    }
    let settings_path = root.join("settings.json");
    std::fs::write(&settings_path, r#"{"onboarded":true}"#).unwrap();
    cx.update(|cx| settings::init(Some(settings_path), None, cx));

    let storage = storage::Storage::open(&root.join("mycoder.db")).unwrap();
    let persistence = WindowPersistence {
        storage: Some(storage.clone()),
        window_id: Some("w1".to_string()),
    };
    let (workspace, cx) = cx.add_window_view(|_window, cx| {
        Workspace::new(
            vec![project_a.clone(), project_b.clone()],
            Theme::dark(),
            Some(persistence),
            cx,
        )
    });
    workspace.update_in(cx, |workspace, window, cx| {
        for session in workspace.project_sessions.sessions_mut() {
            session._watch = None;
            session._watch_pump = None;
        }
        workspace.restore_open_file(
            &[
                RestoredTabs {
                    files: vec![a1.clone(), a2.clone(), a3.clone()],
                    active: 0,
                    pinned: Vec::new(),
                },
                RestoredTabs {
                    files: vec![b1.clone(), b2.clone()],
                    active: 0,
                    pinned: Vec::new(),
                },
            ],
            window,
            cx,
        );
        assert_eq!(
            workspace.active_session_mut().editor_area.tabs.len(),
            3,
            "Three tabs open in A"
        );

        // Close the middle tab of A.
        workspace.close_tab_at(1, window, cx);
        assert_eq!(workspace.active_session_mut().editor_area.tabs.len(), 2);

        // Switch to B (lazy restore) → close one tab → return to A.
        workspace.switch_project(1, window, cx);
        assert_eq!(
            workspace.active_session_mut().editor_area.tabs.len(),
            2,
            "B's tabs are restored lazily"
        );
        workspace.close_tab_at(0, window, cx);
        workspace.switch_project(0, window, cx);

        // Equivalent of ⌘Q (synchronous flush).
        workspace.flush_window_session_for_quit();
    });

    let rows = storage.claim_window_sessions().unwrap();
    assert_eq!(rows.len(), 1, "One window-session row");
    let (projects, _active) =
        crate::persistence::decode_window_session(&rows[0].1).expect("Decodable");
    assert_eq!(
        projects[0].open_files,
        vec![a1, a3],
        "A: closed tabs must not remain in the window session"
    );
    assert_eq!(
        projects[1].open_files,
        vec![b2],
        "B: closed tabs must not remain in the window session"
    );

    workspace.update_in(cx, |workspace, _window, _cx| {
        for session in workspace.project_sessions.sessions_mut() {
            session._watch = None;
            session._watch_pump = None;
        }
    });
    drop(storage);
    let _ = std::fs::remove_dir_all(&root);
}

/// The tab menu's "Close other tabs" / "Close tabs to the right" keep the clicked tab.
/// Closing from the back keeps indices stable — if this breaks, a different file gets closed.
#[gpui::test]
fn the_tab_menu_closes_the_tabs_it_names(cx: &mut gpui::TestAppContext) {
    let root = std::env::temp_dir().join(format!("mycoder_tab_menu_close_{}", std::process::id()));
    let project = root.join("a");
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&project).unwrap();
    let files: Vec<PathBuf> = (1..=4)
        .map(|index| project.join(format!("f{index}.txt")))
        .collect();
    for path in &files {
        std::fs::write(path, "x\n").unwrap();
    }
    let settings_path = root.join("settings.json");
    std::fs::write(&settings_path, r#"{"onboarded":true}"#).unwrap();
    cx.update(|cx| settings::init(Some(settings_path), None, cx));

    let (workspace, cx) = cx.add_window_view(|_window, cx| {
        Workspace::new(vec![project.clone()], Theme::dark(), None, cx)
    });
    workspace.update_in(cx, |workspace, window, cx| {
        for session in workspace.project_sessions.sessions_mut() {
            session._watch = None;
            session._watch_pump = None;
        }
        workspace.restore_open_file(
            &[RestoredTabs {
                files: files.clone(),
                active: 0,
                pinned: Vec::new(),
            }],
            window,
            cx,
        );
        assert_eq!(workspace.active_session_mut().editor_area.tabs.len(), 4);

        // Close to the right of the second tab (index 1) → f1, f2 remain.
        workspace.close_tabs_to_right(1, window, cx);
        let left: Vec<PathBuf> = workspace
            .active_session_mut()
            .editor_area
            .tabs
            .iter()
            .map(|tab| tab.path.clone())
            .collect();
        assert_eq!(left, vec![files[0].clone(), files[1].clone()]);

        // Keep only the remaining second tab → only f2, and it is active.
        workspace.close_other_tabs(1, window, cx);
        let left: Vec<PathBuf> = workspace
            .active_session_mut()
            .editor_area
            .tabs
            .iter()
            .map(|tab| tab.path.clone())
            .collect();
        assert_eq!(left, vec![files[1].clone()]);
        assert_eq!(workspace.active_session_mut().editor_area.active_tab, 0);

        for session in workspace.project_sessions.sessions_mut() {
            session._watch = None;
            session._watch_pump = None;
        }
    });
    let _ = std::fs::remove_dir_all(&root);
}

/// Even immediately after clicking the window's ×, the save of a just-closed tab is not lost.
#[gpui::test]
fn closing_the_window_does_not_drop_the_pending_tab_save(cx: &mut gpui::TestAppContext) {
    let root =
        std::env::temp_dir().join(format!("mycoder_tab_close_window_{}", std::process::id()));
    let project_a = root.join("a");
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&project_a).unwrap();
    let a1 = project_a.join("a1.txt");
    let a2 = project_a.join("a2.txt");
    let a3 = project_a.join("a3.txt");
    for path in [&a1, &a2, &a3] {
        std::fs::write(path, "x\n").unwrap();
    }
    let settings_path = root.join("settings.json");
    std::fs::write(&settings_path, r#"{"onboarded":true}"#).unwrap();
    cx.update(|cx| settings::init(Some(settings_path), None, cx));

    let storage = storage::Storage::open(&root.join("mycoder.db")).unwrap();
    let persistence = WindowPersistence {
        storage: Some(storage.clone()),
        window_id: Some("w1".to_string()),
    };
    let (workspace, cx) = cx.add_window_view(|_window, cx| {
        Workspace::new(
            vec![project_a.clone()],
            Theme::dark(),
            Some(persistence),
            cx,
        )
    });
    workspace.update_in(cx, |workspace, window, cx| {
        for session in workspace.project_sessions.sessions_mut() {
            session._watch = None;
            session._watch_pump = None;
        }
        workspace.restore_open_file(
            &[RestoredTabs {
                files: vec![a1.clone(), a2.clone(), a3.clone()],
                active: 0,
                pinned: Vec::new(),
            }],
            window,
            cx,
        );
    });
    cx.run_until_parked(); // the three-tab state is written to the DB

    // Close a tab, then click the window's × before the writer runs.
    workspace.update_in(cx, |workspace, window, cx| {
        workspace.close_tab_at(1, window, cx);
        workspace.mark_window_closed();
    });
    cx.run_until_parked();

    let rows = storage.claim_window_sessions().unwrap();
    let (projects, _active) =
        crate::persistence::decode_window_session(&rows[0].1).expect("Decodable");
    assert_eq!(
        projects[0].open_files,
        vec![a1, a3],
        "The tab operation just before closing the window was not saved"
    );

    drop(storage);
    let _ = std::fs::remove_dir_all(&root);
}

/// Even if an unopenable project (e.g. a vanished worktree) is mixed in,
/// the tab list must not be restored shifted onto a different project.
#[gpui::test]
fn a_missing_project_does_not_shift_restored_tabs(cx: &mut gpui::TestAppContext) {
    let root =
        std::env::temp_dir().join(format!("mycoder_tab_restore_shift_{}", std::process::id()));
    let project_a = root.join("a");
    let project_c = root.join("c");
    let missing = root.join("gone");
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&project_a).unwrap();
    std::fs::create_dir_all(&project_c).unwrap();
    let a1 = project_a.join("a1.txt");
    let c1 = project_c.join("c1.txt");
    std::fs::write(&a1, "x\n").unwrap();
    std::fs::write(&c1, "x\n").unwrap();
    let settings_path = root.join("settings.json");
    std::fs::write(&settings_path, r#"{"onboarded":true}"#).unwrap();
    cx.update(|cx| settings::init(Some(settings_path), None, cx));

    let (workspace, cx) = cx.add_window_view(|_window, cx| {
        Workspace::new_sources_with_active(
            vec![
                ProjectSource::local(project_a.clone()),
                ProjectSource::local(missing.clone()),
                ProjectSource::local(project_c.clone()),
            ],
            2, // active is c (by source)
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
        assert_eq!(
            workspace.project_sessions.projects.len(),
            2,
            "Vanished projects are skipped"
        );
        assert_eq!(
            workspace.project_sessions.active, 1,
            "Map active into the compacted order"
        );
        workspace.restore_open_file(
            &[
                RestoredTabs::single(a1.clone()),
                RestoredTabs::single(missing.join("gone.txt")),
                RestoredTabs::single(c1.clone()),
            ],
            window,
            cx,
        );
        assert_eq!(
            workspace.project_sessions.projects[1].open_files,
            vec![c1.clone()],
            "c's tab list was swapped with another project's"
        );
    });
    let _ = std::fs::remove_dir_all(&root);
}

/// Permanent Agents tab: exactly one per session, placed outside `self.tabs`, so it
/// survives any close operation (spec A1/A2/A5/A6). Chat sessions have one too.
#[gpui::test]
fn agents_tab_is_permanent_and_outside_the_closable_tabs(cx: &mut gpui::TestAppContext) {
    let (root, workspace, cx) = chat_workspace(cx, "permanent_agents_tab");
    let file = root.join("project/note.txt");
    std::fs::write(&file, "x\n").unwrap();
    workspace.update_in(cx, |workspace, window, cx| {
        let agent_path = PathBuf::from("agents://panel");
        // Project session: one permanent tab, bound to agent_panel, absent from the closable tabs.
        assert_eq!(workspace.project_sessions.projects.len(), 1);
        for session in workspace.project_sessions.sessions() {
            assert_eq!(session.agent_tab.path, agent_path);
            assert!(matches!(session.agent_tab.content, TabContent::Agent(_)));
            assert!(!session
                .editor_area
                .tabs
                .iter()
                .any(|tab| tab.path == agent_path));
        }

        // Opening a file still does not count the Agents tab among closable tabs.
        workspace.open_file_sync(file.clone(), window, cx);
        assert_eq!(workspace.active_session_mut().editor_area.tabs.len(), 1);

        // Closing everything leaves the Agents tab and returns selection to the Agent side.
        workspace.close_all_tabs(&CloseAllTabs, window, cx);
        assert!(workspace.active_session_mut().editor_area.tabs.is_empty());
        assert!(
            workspace.active_session_mut().agent_active,
            "Closing the last file goes to the Agents tab"
        );

        // A Chat session also has one permanent Agents tab, bound to the Chat panel.
        workspace.set_chat_mode(true, window, cx);
        let chat = workspace
            .project_sessions
            .chat
            .as_ref()
            .expect("A Chat session is created");
        assert_eq!(chat.agent_tab.path, agent_path);
        assert!(matches!(chat.agent_tab.content, TabContent::Agent(_)));
        assert!(!chat
            .editor_area
            .tabs
            .iter()
            .any(|tab| tab.path == agent_path));
    });
    let _ = std::fs::remove_dir_all(root);
}
