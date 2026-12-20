use super::helpers::*;

/// ⌘F with terminal focus searches within the terminal (not the global in-buffer search).
/// gpui places context-less bindings at the same depth as the deepest context, so unless the keymap's
/// `Terminal` section comes after the global one, it loses (it lost until 2026-09-26).
#[gpui::test]
fn terminal_keys_win_over_global_bindings(cx: &mut gpui::TestAppContext) {
    let (workspace, terminal, cx, root) =
        terminal_key_fixture(cx, keymap_core::KeymapPlatform::MacOs);
    cx.simulate_keystrokes("cmd-f");
    assert!(
        terminal.read_with(cx, |terminal, _| terminal.search_open()),
        "⌘F opens the in-terminal search"
    );
    assert!(
        workspace.read_with(cx, |workspace, _| workspace
            .active_session()
            .editor_area
            .buffer_search
            .is_none()),
        "It is not taken by the global in-buffer search"
    );
    // Text typed in the search field does not flow to the PTY. Esc closes it and returns to the terminal.
    cx.simulate_keystrokes("a b enter escape");
    assert!(!terminal.read_with(cx, |terminal, _| terminal.search_open()));
    assert!(terminal.read_with(cx, |terminal, _| terminal.debug_written_input().is_empty()));
    cx.simulate_keystrokes("enter");
    assert_eq!(
        terminal.read_with(cx, |terminal, _| terminal.debug_written_input()),
        b"\r"
    );
    workspace.update_in(cx, |workspace, _window, _cx| {
        for session in workspace.project_sessions.sessions_mut() {
            session._watch = None;
            session._watch_pump = None;
        }
    });
    let _ = std::fs::remove_dir_all(root);
}

/// Even inside the terminal's ⌘F bar input (a proper IME-aware EditorView; `Editor` is deeper than `Terminal`),
/// terminal bindings belong to the terminal: ⌘F is not taken by global in-buffer search, and ⌘W closes the terminal,
/// not a background editor tab (R12).
#[gpui::test]
fn terminal_keys_win_inside_the_search_field(cx: &mut gpui::TestAppContext) {
    let (workspace, terminal, cx, root) =
        terminal_key_fixture(cx, keymap_core::KeymapPlatform::MacOs);
    // Open a background editor tab (the target of global ⌘F / ⌘W), then return to the terminal.
    let notes = root.join("notes.txt");
    std::fs::write(&notes, "hello\n").unwrap();
    workspace.update_in(cx, |workspace, window, cx| {
        workspace.open_file_sync(notes.clone(), window, cx);
        window.focus(&terminal.read(cx).focus_handle(), cx);
    });
    cx.simulate_keystrokes("cmd-f");
    cx.simulate_input("ab");
    cx.simulate_keystrokes("cmd-f");
    assert!(terminal.read_with(cx, |terminal, _| terminal.search_open()));
    assert!(
        workspace.read_with(cx, |workspace, _| workspace
            .active_session()
            .editor_area
            .buffer_search
            .is_none()),
        "Even inside the search field, the global in-buffer search does not take it"
    );
    cx.simulate_keystrokes("cmd-w");
    let (tabs, terminal_tabs) = workspace.read_with(cx, |workspace, cx| {
        (
            workspace.active_session().editor_area.tabs.len(),
            workspace.project_sessions.projects[0]
                .session
                .terminal_dock
                .read(cx)
                .debug_tabs()
                .0,
        )
    });
    assert_eq!(tabs, 1, "Does not close the background editor tab");
    assert_eq!(terminal_tabs, 0, "⌘W closes the terminal");
    assert!(terminal.read_with(cx, |terminal, _| terminal.debug_written_input().is_empty()));
    workspace.update_in(cx, |workspace, _window, _cx| {
        for session in workspace.project_sessions.sessions_mut() {
            session._watch = None;
            session._watch_pump = None;
        }
    });
    if let Err(error) = std::fs::remove_dir_all(&root) {
        eprintln!(
            "Could not delete the temporary directory ({}): {error}",
            root.display()
        );
    }
}

/// On Windows / Linux, ⌃ + a character reaches the shell (not taken by global Ctrl+F / Ctrl+W / Ctrl+P / Ctrl+J).
/// Terminal operations use Ctrl+Shift + character.
#[gpui::test]
fn control_keys_reach_the_shell_with_the_windows_keymap(cx: &mut gpui::TestAppContext) {
    let (workspace, terminal, cx, root) =
        terminal_key_fixture(cx, keymap_core::KeymapPlatform::Windows);
    cx.simulate_keystrokes("ctrl-f ctrl-w ctrl-p ctrl-j ctrl-k");
    assert_eq!(
        terminal.read_with(cx, |terminal, _| terminal.debug_written_input()),
        [0x06, 0x17, 0x10, 0x0a, 0x0b],
        "⌃F ⌃W ⌃P ⌃J ⌃K arrive unchanged"
    );
    assert!(workspace.read_with(cx, |workspace, _| workspace
        .active_session()
        .editor_area
        .buffer_search
        .is_none()));
    cx.simulate_keystrokes("ctrl-shift-f");
    assert!(terminal.read_with(cx, |terminal, _| terminal.search_open()));
    let _ = std::fs::remove_dir_all(root);
}
