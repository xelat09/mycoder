use super::helpers::*;
use crate::workspace::*;

/// F0.5 entry: the titlebar's `Editor | Fleet` segment uses the same single path as ⌘⇧M (`ToggleFleet`)
/// to switch surfaces and **counts action-needed items even while in Editor** (the badge's raw input).
#[gpui::test]
fn mode_switch_and_attention_badge_share_one_seam(cx: &mut gpui::TestAppContext) {
    let root = std::env::temp_dir().join(format!(
        "mycoder_mode_switch_{}_{}",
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
        // In quiet mode (zero action-needed), show no badge = count is 0.
        assert!(!workspace.chrome.fleet_mode);
        assert_eq!(workspace.attention_badge_count(cx), 0);

        // Failed Tasks are counted even while in Editor (so "things needing judgment are visible").
        // IntegrationSpace is out of scope, so treat it as a Task before setting the phase.
        workspace.project_sessions.projects[0].task_space.kind = SpaceKind::Task;
        workspace.project_sessions.projects[0].task_space.phase = TaskPhase::Failed;
        assert_eq!(workspace.attention_badge_count(cx), 1);

        // Both a segment click and the key (⌘⇧M) go through this single path.
        workspace.toggle_fleet_mode(&ToggleFleet, window, cx);
        assert!(workspace.chrome.fleet_mode, "Enters Fleet");
        workspace.toggle_fleet_mode(&ToggleFleet, window, cx);
        assert!(!workspace.chrome.fleet_mode, "Returns to Editor")
    });
}

/// The three modes are exclusive, and Chat creates nothing until opened. In Chat there is no slot (project),
/// and the frame becomes achromatic.
#[gpui::test]
fn chat_is_a_third_exclusive_mode_with_no_project(cx: &mut gpui::TestAppContext) {
    let (root, workspace, cx) = chat_workspace(cx, "exclusive");
    workspace.update_in(cx, |workspace, window, cx| {
        assert!(
            workspace.project_sessions.chat.is_none(),
            "No session is created until opened"
        );
        let project_color = workspace.frame_accent();

        workspace.toggle_fleet_mode(&ToggleFleet, window, cx);
        workspace.set_chat_mode(true, window, cx);
        assert!(workspace.chat_mode());
        assert!(!workspace.chrome.fleet_mode, "Exclusive with Fleet");
        assert!(
            workspace.active_slot().is_none(),
            "Chat does not belong to a project"
        );
        assert_eq!(workspace.frame_accent().s, 0.0, "The frame is achromatic");
        assert!(
            workspace
                .active_session_mut()
                .agent_panel
                .read(cx)
                .is_chat(),
            "The active session points at Chat"
        );

        // Pressing Fleet from Chat goes to Fleet (does not land in Editor).
        workspace.toggle_fleet_mode(&ToggleFleet, window, cx);
        assert!(!workspace.chat_mode() && workspace.chrome.fleet_mode);
        assert!(!workspace
            .active_session_mut()
            .agent_panel
            .read(cx)
            .is_chat());
        assert_eq!(
            workspace.frame_accent(),
            project_color,
            "Returns to the project color"
        );

        // AI full-screen has no meaning in Chat (the conversation is already in the center).
        workspace.set_chat_mode(true, window, cx);
        workspace.toggle_agent_full_screen_state(window, cx);
        assert!(!workspace.chrome.agent_full_screen);

        // Selecting a project on the rail exits Chat (even the same project means "return there").
        workspace.switch_project(0, window, cx);
        assert!(!workspace.chat_mode());
    });
    let _ = std::fs::remove_dir_all(root);
}

/// Opens an Editor thread to the right of Chat (2026-11-12). ⌘W closes only the right side; file-opening operations
/// move to that project's Editor first. Leaving Chat does not keep the right side.
#[gpui::test]
fn chat_peeks_an_editor_thread_and_hands_files_to_the_editor(cx: &mut gpui::TestAppContext) {
    let (root, workspace, cx) = chat_workspace(cx, "peek");
    let source = root.join("project/main.rs");
    std::fs::write(&source, "fn main() {}\n").unwrap();
    workspace.update_in(cx, |workspace, window, cx| {
        let project_panel = workspace.project_sessions.projects[0]
            .session
            .agent_panel
            .clone();
        workspace.set_chat_mode(true, window, cx);
        let chat_panel = workspace.active_session_mut().agent_panel.clone();

        workspace.open_chat_peek(project_panel.clone(), 0, window, cx);
        assert_eq!(workspace.chrome.chat_peek.as_ref(), Some(&project_panel));
        assert!(workspace.chat_mode(), "Stays in Chat");

        // ⌘W closes only the right thread (not the chat or the thread).
        let chat_threads = chat_panel.read(cx).statuses().len();
        let project_threads = project_panel.read(cx).statuses().len();
        workspace.close_tab(&CloseTab, window, cx);
        assert!(workspace.chrome.chat_peek.is_none());
        assert_eq!(chat_panel.read(cx).statuses().len(), chat_threads);
        assert_eq!(project_panel.read(cx).statuses().len(), project_threads);

        // A link in the right thread → the file opens in that project's Editor.
        workspace.open_chat_peek(project_panel.clone(), 0, window, cx);
        workspace.on_panel_event(
            project_panel.clone(),
            &agent_panel::PanelEvent::OpenPathRequest {
                path: source.clone(),
                line: Some(1),
                column: None,
            },
            cx,
        );
        assert!(
            workspace.chat_mode(),
            "Moving happens in an effect cycle that has a Window"
        );
        workspace.process_pending_shell_effects(window, cx);
        assert!(!workspace.chat_mode(), "Moved to Editor");
        assert_eq!(workspace.project_sessions.active, 0);
        assert!(workspace.chrome.chat_peek.is_none());
        assert!(
            workspace.selected_surface().is_agent(),
            "The thread is visible in the Agents tab"
        );
    });
    // Loading happens in the background (open_file_then).
    cx.run_until_parked();
    workspace.update_in(cx, |workspace, window, cx| {
        assert!(
            workspace
                .active_session_mut()
                .editor_area
                .tabs
                .iter()
                .any(|tab| tab.path == source),
            "The file opened in the project's tab"
        );
        // Returning to Chat leaves the right side closed (does not show previously opened things).
        workspace.set_chat_mode(true, window, cx);
        assert!(workspace.chrome.chat_peek.is_none());
    });
    let _ = std::fs::remove_dir_all(root);
}

/// The thread icon on Chat's rail is clickable: returns to Editor and shows the thread list on the left (2026-11-12).
#[gpui::test]
fn the_threads_icon_in_chat_returns_to_the_editor_with_the_list(cx: &mut gpui::TestAppContext) {
    let (root, workspace, cx) = chat_workspace(cx, "threads_icon");
    workspace.update_in(cx, |workspace, window, cx| {
        workspace.set_chat_mode(true, window, cx);
        workspace.show_threads_from_chat(window, cx);
        assert!(!workspace.chat_mode());
        assert!(workspace.herd_column_visible(cx));
        // Pressing again does not fold the list (it is not a toggle).
        workspace.set_chat_mode(true, window, cx);
        workspace.show_threads_from_chat(window, cx);
        assert!(workspace.herd_column_visible(cx));
    });
    let _ = std::fs::remove_dir_all(root);
}

/// Tabs opened in Chat belong to the Chat session. They do not pollute the project slot (the restored tab order).
#[gpui::test]
fn chat_tabs_never_leak_into_the_project_slot(cx: &mut gpui::TestAppContext) {
    let (root, workspace, cx) = chat_workspace(cx, "slot");
    let source = root.join("project/main.rs");
    let artifact = root.join("chats/2026-09-18 timer/artifacts/timer.html");
    std::fs::write(&source, "fn main() {}\n").unwrap();
    std::fs::create_dir_all(artifact.parent().unwrap()).unwrap();
    std::fs::write(&artifact, "<p>timer</p>").unwrap();

    workspace.update_in(cx, |workspace, window, cx| {
        workspace.restore_open_file(&[RestoredTabs::single(source.clone())], window, cx);
        assert_eq!(workspace.active_session_mut().editor_area.tabs.len(), 1);

        workspace.set_chat_mode(true, window, cx);
        assert!(
            workspace.active_session_mut().editor_area.tabs.is_empty(),
            "Chat's right side is initially closed"
        );
        let target = workspace.session_target();
        workspace.queue_shell_effect(ShellEffect::Preview {
            target,
            path: artifact.clone(),
            keeps_focus: false,
        });
        workspace.process_pending_shell_effects(window, cx);
    });
    cx.run_until_parked();
    workspace.update_in(cx, |workspace, window, cx| {
        assert_eq!(workspace.active_session_mut().editor_area.tabs.len(), 1);
        assert_eq!(
            workspace.active_session_mut().editor_area.tabs[0].path,
            artifact
        );
        workspace.active_session_mut().editor_area.tabs[0]
            .editor()
            .expect("Editor tab");
        assert_eq!(
            workspace.project_sessions.projects[0].open_files,
            vec![source.clone()],
            "Chat tabs do not mix into the project slot"
        );

        workspace.set_chat_mode(false, window, cx);
        assert_eq!(workspace.active_session_mut().editor_area.tabs.len(), 1);
        assert_eq!(
            workspace.active_session_mut().editor_area.tabs[0].path,
            source,
            "Returning leaves the project tabs unchanged"
        );
    });
    let _ = std::fs::remove_dir_all(root);
}

/// ⌘N has a per-surface meaning. In Chat it creates a new chat (does not stack empty chats).
#[gpui::test]
fn cmd_n_in_chat_opens_a_new_chat(cx: &mut gpui::TestAppContext) {
    let (root, workspace, cx) = chat_workspace(cx, "cmd_n");
    workspace.update_in(cx, |workspace, window, cx| {
        workspace.new_chat(&NewChat, window, cx);
        assert!(workspace.chat_mode(), "Called outside Chat, moves to Chat");
        workspace.new_chat(&NewChat, window, cx);
        let rows = workspace
            .chat_panel()
            .map(|panel| panel.read(cx).chat_rows().len());
        assert_eq!(rows, Some(1), "Only one empty chat")
    });
    let _ = std::fs::remove_dir_all(root);
}

/// The mode in which it was closed is kept in window state (close in Chat, reopen in Chat).
#[gpui::test]
fn the_mode_survives_a_restart(cx: &mut gpui::TestAppContext) {
    let (root, workspace, cx) = chat_workspace(cx, "persist");
    let payload = workspace.update_in(cx, |workspace, window, cx| {
        workspace.set_chat_mode(true, window, cx);
        workspace.chrome.explorer_width = 312.0;
        workspace.chrome.chat_shown = Some("chat-42".into());
        serde_json::to_string(&workspace.persisted_state()).unwrap()
    });
    assert!(payload.contains("\"chat_mode\":true"), "{payload}");

    let (reopened, cx) = cx.add_window_view(|_, cx| {
        Workspace::new(vec![root.join("project")], Theme::dark(), None, cx)
    });
    reopened.update_in(cx, |workspace, window, cx| {
        for session in workspace.project_sessions.sessions_mut() {
            session._watch = None;
            session._watch_pump = None;
        }
        workspace.restore_window_state(&payload, cx);
        assert!(!workspace.chat_mode(), "Wait for a render with a Window");
        assert_eq!(
            workspace.chrome.explorer_width, 312.0,
            "The list (left dock) width also returns"
        );
        assert_eq!(
            workspace.chrome.chat_restore.as_deref(),
            Some("chat-42"),
            "Reservation to return to the last viewed chat"
        );
        workspace.process_pending_shell_effects(window, cx);
        assert!(workspace.chat_mode());
    });
    let _ = std::fs::remove_dir_all(root);
}
