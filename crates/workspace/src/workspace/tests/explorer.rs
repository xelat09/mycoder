use crate::workspace::*;

/// ⌘Z undoes one file operation only when the explorer has focus; with editor focus it is
/// the editor's undo as before (H30). Rename → undo and create → undo, in a temp directory.
#[gpui::test]
fn explorer_cmd_z_undoes_file_operations_only_with_explorer_focus(cx: &mut gpui::TestAppContext) {
    let root =
        std::env::temp_dir().join(format!("mycoder_explorer_undo_keys_{}", std::process::id()));
    if root.exists() {
        std::fs::remove_dir_all(&root).expect("Could delete leftovers from a previous run")
    }
    let project = root.join("project");
    std::fs::create_dir_all(&project).expect("Temporary project");
    std::fs::write(project.join("a.txt"), "a\n").expect("a.txt");
    let settings_path = root.join("settings.json");
    std::fs::write(&settings_path, r#"{"onboarded":true}"#).expect("settings");
    cx.update(|cx| {
        settings::init(Some(settings_path), None, cx);
        let bindings = keymap_core::load_bindings(keymap_core::DEFAULT_KEYMAP_JSON, cx)
            .expect("Could load the default keymap");
        cx.bind_keys(bindings);
    });
    let (workspace, cx) = cx.add_window_view(|_window, cx| {
        Workspace::new(vec![project.clone()], Theme::dark(), None, cx)
    });
    let draw = |cx: &mut gpui::VisualTestContext| {
        cx.run_until_parked();
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
        });
        cx.run_until_parked();
    };
    workspace.update_in(cx, |workspace, _window, _cx| {
        for session in workspace.project_sessions.sessions_mut() {
            session._watch = None;
            session._watch_pump = None;
        }
    });
    draw(cx);

    // Rename (through the real path, up to committing inline naming): a.txt → b.txt.
    let name_it = |workspace: &Entity<Workspace>,
                   kind: NamingKind,
                   base: PathBuf,
                   is_dir: bool,
                   name: &'static str,
                   cx: &mut gpui::VisualTestContext| {
        workspace.update_in(cx, |workspace, window, cx| {
            workspace.start_naming(kind, base, is_dir, window, cx);
            workspace
                .active_session_mut()
                .explorer
                .update(cx, |explorer, cx| {
                    explorer.update_naming(|naming| naming.value = name.to_string(), cx)
                });
            workspace.confirm_naming(window, cx);
        });
    };
    let canonical_root = workspace.read_with(cx, |workspace, _cx| {
        workspace
            .active_worktree()
            .map(|worktree| worktree.root().to_path_buf())
            .expect("The project is open")
    });
    name_it(
        &workspace,
        NamingKind::Rename,
        canonical_root.join("a.txt"),
        false,
        "b.txt",
        cx,
    );
    draw(cx);
    assert!(project.join("b.txt").exists() && !project.join("a.txt").exists());
    cx.simulate_keystrokes("cmd-z");
    assert!(
        project.join("a.txt").exists() && !project.join("b.txt").exists(),
        "⌘Z with explorer focus undoes the rename"
    );

    // New file → opened in the editor (focus is in the editor).
    name_it(
        &workspace,
        NamingKind::NewFile,
        canonical_root.clone(),
        true,
        "c.txt",
        cx,
    );
    draw(cx);
    assert!(project.join("c.txt").exists());
    cx.simulate_keystrokes("cmd-z");
    assert!(
        project.join("c.txt").exists(),
        "⌘Z with editor focus is the editor's undo (does not delete the file)"
    );
    workspace.update_in(cx, |workspace, window, cx| {
        workspace.focus_explorer(window, cx);
    });
    draw(cx);
    cx.simulate_keystrokes("cmd-z");
    assert!(
        !project.join("c.txt").exists(),
        "Back in the explorer, ⌘Z undoes the creation"
    );

    workspace.update_in(cx, |workspace, _window, _cx| {
        for session in workspace.project_sessions.sessions_mut() {
            session._watch = None;
            session._watch_pump = None;
        }
    });
    std::fs::remove_dir_all(&root).expect("Cleanup")
}

/// Clicking empty space in the explorer moves focus to it (the target of ⌘Z, H30).
/// Clicking a file row passes focus to the editor; the explorer does not take it back.
#[gpui::test]
fn explorer_clicks_take_focus_but_file_rows_hand_it_to_the_editor(cx: &mut gpui::TestAppContext) {
    let root = std::env::temp_dir().join(format!("mycoder_explorer_focus_{}", std::process::id()));
    if root.exists() {
        std::fs::remove_dir_all(&root).expect("Could delete leftovers from a previous run")
    }
    let project = root.join("project");
    std::fs::create_dir_all(&project).expect("Temporary project");
    std::fs::write(project.join("a.txt"), "a\n").expect("a.txt");
    let settings_path = root.join("settings.json");
    std::fs::write(&settings_path, r#"{"onboarded":true}"#).expect("settings");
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
    cx.run_until_parked();
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
    // First tree row (a.txt) = below the titlebar + explorer heading.
    let row = point(
        px(RAIL_WIDTH + 60.),
        px(TITLEBAR_HEIGHT + 28. + ROW_HEIGHT / 2. + 2.),
    );
    let empty = point(px(RAIL_WIDTH + 60.), px(TITLEBAR_HEIGHT + 300.));
    // (explorer focused, editor focused)
    let focus_state = |cx: &mut gpui::VisualTestContext| {
        workspace.update_in(cx, |workspace, window, cx| {
            let editor = workspace
                .active_editor()
                .is_some_and(|editor| editor.read(cx).focus_handle(cx).is_focused(window));
            (workspace.chrome.explorer_focus.is_focused(window), editor)
        })
    };
    cx.simulate_click(empty, gpui::Modifiers::none());
    cx.run_until_parked();
    assert_eq!(
        focus_state(cx),
        (true, false),
        "Clicking explorer empty space moves focus"
    );

    cx.simulate_click(row, gpui::Modifiers::none());
    cx.run_until_parked();
    assert_eq!(
        focus_state(cx),
        (false, true),
        "Clicking a file row passes focus to the editor"
    );

    // The row of an already open file (just switches tabs, synchronously to the editor) is the same.
    cx.simulate_click(empty, gpui::Modifiers::none());
    cx.simulate_click(row, gpui::Modifiers::none());
    cx.run_until_parked();
    assert_eq!(
        focus_state(cx),
        (false, true),
        "An already open file's row also passes focus to the editor"
    );

    // Escape: close an open right-click menu first, return to the editor on the next press.
    cx.simulate_click(empty, gpui::Modifiers::none());
    let menu_target = project.join("a.txt");
    workspace.update_in(cx, |workspace, _window, cx| {
        workspace.show_context_menu(menu_target, false, empty, cx)
    });
    cx.simulate_keystrokes("escape");
    let menu_open = workspace.read_with(cx, |workspace, cx| {
        workspace.explorer_context_menu(cx).is_some()
    });
    assert!(!menu_open, "Escape closes the menu first");
    assert_eq!(
        focus_state(cx),
        (true, false),
        "Focus stays in the explorer"
    );
    cx.simulate_keystrokes("escape");
    assert_eq!(
        focus_state(cx),
        (false, true),
        "The next Escape returns to the editor"
    );

    std::fs::remove_dir_all(&root).expect("Cleanup")
}
