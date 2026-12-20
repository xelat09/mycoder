use super::helpers::*;
use crate::workspace::*;

/// A folder `git init`-ed after opening: re-reading git state aligns the repository ID with git's value
/// (if the root placeholder remains, later Tasks are treated as a different repository and drop out of the lineage).
/// Allow pre-staging only for the one panel being viewed, not all per-project panels. Allowing all would start
/// one agent per rail slot on every launch (2026-11-04: 13 projects → 13 agents, about 5GB).
#[gpui::test]
fn only_the_visible_project_panel_may_prewarm(cx: &mut gpui::TestAppContext) {
    let root = std::env::temp_dir().join(format!(
        "mycoder_workspace_on_screen_{}_{}",
        std::process::id(),
        agent_panel::now_unix_ms()
    ));
    let roots: Vec<PathBuf> = ["a", "b", "c"].iter().map(|name| root.join(name)).collect();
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
        let on_screen = |workspace: &Workspace, cx: &App| -> Vec<bool> {
            workspace
                .project_sessions
                .sessions()
                .map(|session| session.agent_panel.read(cx).is_on_screen())
                .collect()
        };
        assert_eq!(
            on_screen(workspace, cx),
            vec![true, false, false],
            "Only active right after startup"
        );
        workspace.switch_project(2, window, cx);
        assert_eq!(
            on_screen(workspace, cx),
            vec![false, false, true],
            "Only the destination after switching"
        );
        workspace.set_chat_mode(true, window, cx);
        assert_eq!(
            on_screen(workspace, cx),
            vec![false, false, false],
            "No project panels are visible while in Chat"
        );
        workspace.set_chat_mode(false, window, cx);
        assert_eq!(
            on_screen(workspace, cx),
            vec![false, false, true],
            "Return after leaving Chat"
        );
    });
    std::fs::remove_dir_all(&root).ok();
}

#[gpui::test]
fn repository_id_follows_git_init_after_opening(cx: &mut gpui::TestAppContext) {
    let base = std::env::temp_dir().join(format!(
        "mycoder_repository_after_init_{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&base);
    let project = base.join("project");
    std::fs::create_dir_all(&project).unwrap();
    let settings_path = base.join("settings.json");
    std::fs::write(
        &settings_path,
        r#"{"onboarded":true,"agent_prewarm":false}"#,
    )
    .unwrap();
    cx.update(|cx| settings::init(Some(settings_path), None, cx));
    let (workspace, cx) =
        cx.add_window_view(|_, cx| Workspace::new(vec![project.clone()], Theme::dark(), None, cx));
    cx.run_until_parked();
    let before = workspace.read_with(cx, |workspace, _| {
        workspace.project_sessions.projects[0]
            .task_space
            .repository_id
            .clone()
    });

    let git = |args: &[&str]| {
        child_process::command("git")
            .current_dir(&project)
            .args(args)
            .output()
            .expect("Ran git")
    };
    if !git(&["init", "-q", "-b", "main"]).status.success() {
        return; // skip in environments without git
    }
    let expected = workspace.read_with(cx, |workspace, _| {
        let worktree = &workspace.project_sessions.projects[0].worktree;
        project::repository_id_on(worktree.host().as_ref(), worktree.root())
    });
    assert_ne!(before, expected, "The value at open time was not git's");

    workspace.update(cx, |workspace, cx| workspace.refresh_git_status_for(0, cx));
    cx.run_until_parked();
    workspace.read_with(cx, |workspace, _| {
        assert_eq!(
            workspace.project_sessions.projects[0]
                .task_space
                .repository_id,
            expected
        );
    });

    let _ = std::fs::remove_dir_all(&base);
}

/// **The project-switch handler performs zero host round trips** (to prevent recurrence of the
/// 20-second hang on 2026-09-05).
///
/// gpui's test executor is deterministic: background tasks do not progress until `run_until_parked`.
/// So "the I/O count immediately after `switch_project` returns" = **the round trips paid by the UI thread**
/// If it is not zero, the app freezes for those round trips.
/// Also verify that enumeration actually happens after parking (to ensure moving it to the background did not
/// drop the work).
#[gpui::test]
fn switching_projects_never_blocks_the_ui_thread(cx: &mut gpui::TestAppContext) {
    let root = std::env::temp_dir().join(format!(
        "mycoder_workspace_blocking_io_audit_{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("audit.txt"), "blocking io audit\n").unwrap();
    let settings_path = root.join("settings.json");
    std::fs::write(&settings_path, r#"{"onboarded":true}"#).unwrap();
    cx.update(|cx| settings::init(Some(settings_path), None, cx));

    let audit = Arc::new(BlockingIoAuditHost::new());
    let sources = vec![
        ProjectSource::new(host::LocalHost::shared(), root.clone()),
        ProjectSource::new(audit.clone(), root.clone()),
    ];
    let (workspace, cx) =
        cx.add_window_view(|_window, cx| Workspace::new_sources(sources, Theme::dark(), None, cx));
    cx.run_until_parked();

    let before = audit.io_calls();
    workspace.update_in(cx, |workspace, window, cx| {
        workspace.switch_project(1, window, cx);
    });
    assert_eq!(
        audit.io_calls(),
        before,
        "The switch handler calls host I/O on the UI thread"
    );

    cx.run_until_parked();
    assert!(
        audit.io_calls() > before,
        "Enumeration does not run in the background either (work was dropped)"
    );

    // Same teardown-race avoidance as other tests (drop the watcher before removing the root).
    workspace.update_in(cx, |workspace, _window, _cx| {
        for session in workspace.project_sessions.sessions_mut() {
            session._watch = None;
            session._watch_pump = None;
        }
    });
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn project_switch_preserves_dirty_undo_and_child_entities(cx: &mut gpui::TestAppContext) {
    let root =
        std::env::temp_dir().join(format!("mycoder_workspace_switch_{}", std::process::id()));
    let project_a = root.join("a");
    let project_b = root.join("b");
    let file_a = project_a.join("a.txt");
    let file_b = project_b.join("b.txt");
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&project_a).unwrap();
    std::fs::create_dir_all(&project_b).unwrap();
    std::fs::write(&file_a, "fn a() {}\n").unwrap();
    std::fs::write(&file_b, "fn b() {}\n").unwrap();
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
        workspace.restore_open_file(
            &[
                RestoredTabs::single(file_a.clone()),
                RestoredTabs::single(file_b.clone()),
            ],
            window,
            cx,
        );
    });

    let editor_a = workspace.read_with(cx, |workspace, _cx| {
        workspace.active_editor().expect("project A editor")
    });
    editor_a.update(cx, |editor, cx| editor.insert_text("dirty_", cx));
    assert!(editor_a.read_with(cx, |editor, _| editor.buffer().is_dirty()));
    assert!(editor_a.read_with(cx, |editor, _| editor.buffer().text().starts_with("dirty_")));

    let entities_a = workspace.update_in(cx, |workspace, _window, cx| {
        let session = workspace
            .project_sessions
            .session(0)
            .expect("session index");
        let terminal_dock = session.terminal_dock.clone();
        let terminal = terminal_dock.update(cx, |dock, cx| dock.ensure_active_test(cx));
        (
            session.agent_panel.entity_id(),
            session.explorer.entity_id(),
            session.git_panel.entity_id(),
            session.todo_panel.entity_id(),
            session.tests_dock.entity_id(),
            terminal_dock.entity_id(),
            terminal.entity_id(),
        )
    });

    workspace.update_in(cx, |workspace, window, cx| {
        workspace.switch_project(1, window, cx);
    });
    let entities_b = workspace.update_in(cx, |workspace, _window, cx| {
        let session = workspace
            .project_sessions
            .session(1)
            .expect("session index");
        let terminal_dock = session.terminal_dock.clone();
        let terminal = terminal_dock.update(cx, |dock, cx| dock.ensure_active_test(cx));
        (
            session.agent_panel.entity_id(),
            session.explorer.entity_id(),
            session.git_panel.entity_id(),
            session.todo_panel.entity_id(),
            session.tests_dock.entity_id(),
            terminal_dock.entity_id(),
            terminal.entity_id(),
        )
    });
    assert_ne!(
        entities_a, entities_b,
        "projects must not share child entities"
    );

    workspace.update_in(cx, |workspace, window, cx| {
        workspace.switch_project(0, window, cx);
    });
    let (returned_editor, returned_entities) = workspace.update_in(cx, |workspace, _window, cx| {
        let session = workspace
            .project_sessions
            .session(0)
            .expect("session index");
        let terminal_dock = session.terminal_dock.clone();
        let terminal = terminal_dock.update(cx, |dock, cx| dock.ensure_active_test(cx));
        (
            workspace
                .active_editor()
                .expect("returned project A editor"),
            (
                session.agent_panel.entity_id(),
                session.explorer.entity_id(),
                session.git_panel.entity_id(),
                session.todo_panel.entity_id(),
                session.tests_dock.entity_id(),
                terminal_dock.entity_id(),
                terminal.entity_id(),
            ),
        )
    });
    assert_eq!(returned_editor.entity_id(), editor_a.entity_id());
    assert_eq!(returned_entities, entities_a);
    assert!(returned_editor.read_with(cx, |editor, _| editor.buffer().text().starts_with("dirty_")));

    let editor_focus = returned_editor.read_with(cx, |editor, cx| editor.focus_handle(cx));
    cx.update(|window, cx| {
        window.focus(&editor_focus, cx);
        editor_focus.dispatch_action(&editor_view::Undo, window, cx);
    });
    assert_eq!(
        returned_editor.read_with(cx, |editor, _| editor.buffer().text()),
        "fn a() {}\n",
        "undo history must survive A → B → A",
    );

    // Drop the notify watcher for every session before deleting watched paths. If teardown proceeds
    // with the watched root still deleted, the fsevents thread destructor can
    // panic → SIGABRT (a race visible only during full-suite parallel runs).
    workspace.update_in(cx, |workspace, _window, _cx| {
        for session in workspace.project_sessions.sessions_mut() {
            session._watch = None;
            session._watch_pump = None;
        }
    });
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn external_folder_open_switches_without_waiting_for_render(cx: &mut gpui::TestAppContext) {
    let (root, workspace, cx) = chat_workspace(cx, "external_folder");
    let folder = root.join("another folder ünicode");
    std::fs::create_dir_all(&folder).unwrap();
    let folder = paths::canonicalize_or_keep(folder);
    workspace.update_in(cx, |workspace, window, cx| {
        workspace.set_chat_mode(true, window, cx);
        workspace.open_external_paths(vec![folder.clone()], window, cx);
        assert!(!workspace.chat_mode());
        assert_eq!(workspace.active_slot().unwrap().worktree.root(), folder);
        assert!(!workspace
            .pending_shell_effects
            .iter()
            .any(|effect| matches!(effect, ShellEffect::SwitchProject(_))));
        // Even for an already open folder, return from Chat.
        workspace.set_chat_mode(true, window, cx);
        workspace.open_external_paths(vec![folder.clone()], window, cx);
        assert!(!workspace.chat_mode());
        assert_eq!(workspace.active_slot().unwrap().worktree.root(), folder);
        assert_eq!(workspace.project_sessions.projects.len(), 2);
    });
    let _ = std::fs::remove_dir_all(root);
}
