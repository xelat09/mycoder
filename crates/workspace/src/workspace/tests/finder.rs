use crate::workspace::*;
use serde_json::json;

/// ⌘P (D19): recently opened files come first. gitignored files do not appear in the first pass;
/// they are appended in the no-match-only "Search ignored files too" (second pass), keeping the Picker open.
#[gpui::test]
fn file_finder_ranks_recent_files_and_finds_ignored_files_on_the_second_pass(
    cx: &mut gpui::TestAppContext,
) {
    let root = std::env::temp_dir().join(format!("mycoder_finder_passes_{}", std::process::id()));
    if root.exists() {
        std::fs::remove_dir_all(&root).expect("Could delete leftovers from a previous run")
    }
    let project = root.join("project");
    std::fs::create_dir_all(project.join("src")).expect("src");
    std::fs::create_dir_all(project.join("build")).expect("build");
    for name in ["src/a.txt", "src/b.txt", "src/zzz.txt"] {
        std::fs::write(project.join(name), "x\n").expect("File")
    }
    std::fs::write(project.join(".gitignore"), ".env\nbuild/\n").expect(".gitignore");
    std::fs::write(project.join(".env"), "SECRET=1\n").expect(".env");
    std::fs::write(project.join("build/out.js"), "x\n").expect("build/out.js");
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
    let canonical_root = workspace.read_with(cx, |workspace, _cx| {
        workspace
            .active_worktree()
            .map(|worktree| worktree.root().to_path_buf())
            .expect("The project is open")
    });
    // Open zzz.txt (last alphabetically) as the recently opened file. Give it an extension without LSP,
    // so starting a language server on another thread does not disturb the test scheduler.
    workspace.update_in(cx, |workspace, window, cx| {
        workspace.open_file(canonical_root.join("src/zzz.txt"), window, cx);
    });
    cx.run_until_parked();
    workspace.update_in(cx, |workspace, window, cx| {
        workspace.open_file_finder(&FileFinder, window, cx);
    });
    cx.run_until_parked();

    let (picker, first) = workspace.read_with(cx, |workspace, cx| {
        let picker = workspace.overlays.picker.clone().expect("⌘P is open");
        let first = picker
            .read(cx)
            .matched_ids()
            .first()
            .and_then(|id| workspace.overlays.picker_files.get(*id).cloned());
        let listed_ignored = workspace
            .overlays
            .picker_files
            .iter()
            .any(|path| path.ends_with(".env") || path.ends_with("build/out.js"));
        assert!(
            !listed_ignored,
            "Ignored files do not appear in the first pass"
        );
        (picker, first)
    });
    assert_eq!(
        first,
        Some(canonical_root.join("src/zzz.txt")),
        "Recently opened files come first"
    );

    picker.update(cx, |picker, cx| picker.set_query(".env", cx));
    assert!(
        picker.read_with(cx, |picker, _cx| picker.matched_ids().is_empty()
            && picker.fallback_visible()),
        "'Search ignored files too' appears only when the first pass finds nothing"
    );
    picker.update(cx, |picker, cx| picker.confirm_selected(cx));
    cx.run_until_parked();
    let found = workspace.read_with(cx, |workspace, cx| {
        assert!(
            workspace.overlays.picker.is_some(),
            "The Picker stays open after the second search"
        );
        picker
            .read(cx)
            .matched_ids()
            .first()
            .and_then(|id| workspace.overlays.picker_files.get(*id).cloned())
    });
    assert_eq!(
        found,
        Some(canonical_root.join(".env")),
        "Found in the second pass"
    );

    std::fs::remove_dir_all(&root).expect("Cleanup")
}

/// Ctrl+T opens a picker immediately even while the Java language server is still
/// starting, and the placeholder row cannot be confirmed as a symbol.
#[gpui::test]
fn workspace_symbols_opens_indexing_placeholder(cx: &mut gpui::TestAppContext) {
    let root = std::env::temp_dir().join(format!(
        "mycoder_symbols_placeholder_{}_{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(root.join("src")).expect("src");
    let file = root.join("src/Main.java");
    std::fs::write(&file, "public class Main {}\n").expect("java source");
    let settings_path = root.join("settings.json");
    std::fs::write(
        &settings_path,
        r#"{"onboarded":true,"agent_prewarm":false}"#,
    )
    .expect("settings");
    cx.update(|cx| settings::init(Some(settings_path), None, cx));
    let (workspace, cx) = cx
        .add_window_view(|_window, cx| Workspace::new(vec![root.clone()], Theme::dark(), None, cx));
    workspace.update(cx, |workspace, _cx| {
        for session in workspace.project_sessions.sessions_mut() {
            session._watch = None;
            session._watch_pump = None;
        }
    });
    workspace.update_in(cx, |workspace, window, cx| {
        workspace.open_file(file.clone(), window, cx)
    });
    cx.run_until_parked();
    workspace.update_in(cx, |workspace, window, cx| {
        workspace.open_workspace_symbols(&WorkspaceSymbols, window, cx)
    });
    cx.run_until_parked();

    let picker = workspace.read_with(cx, |workspace, _cx| {
        assert!(
            workspace.overlays.picker_mode == PickerMode::WorkspaceSymbols,
            "workspace-symbol picker mode"
        );
        workspace.overlays.picker.clone().expect("picker opened")
    });
    assert_eq!(
        picker.read_with(cx, |picker, _cx| picker.matched_ids()),
        vec![crate::workspace::editor_area::WORKSPACE_SYMBOLS_PENDING_ID]
    );
    picker.update(cx, |picker, cx| picker.confirm_selected(cx));
    cx.run_until_parked();
    assert!(
        workspace.read_with(cx, |workspace, _cx| workspace.overlays.picker.is_some()),
        "placeholder confirmation must not close the picker"
    );

    // With the language server already initialized, a second Cmd+T must still open
    // a picker instead of only refreshing one that was already closed. The fake server
    // exits immediately (it must never respond): a lingering server would EOF its stdout
    // only at teardown, dropping the pending-request map on the reader thread and waking
    // a test task from a foreign thread (gpui's test scheduler treats that as
    // nondeterminism).
    workspace.update(cx, |workspace, _cx| {
        let (client, _notifications) =
            lang::lsp::LspClient::new(Path::new("sh"), &["-c", "true"], &root)
                .expect("fake language server");
        workspace.active_session_mut().editor_area.lsp = Some(client);
        workspace.active_session_mut().editor_area.lsp_language = Some("java");
        workspace.active_session_mut().editor_area.lsp_initialized = true;
    });
    workspace.update_in(cx, |workspace, window, cx| {
        workspace.close_picker(window, cx)
    });
    cx.run_until_parked();
    workspace.update_in(cx, |workspace, window, cx| {
        workspace.open_workspace_symbols(&WorkspaceSymbols, window, cx)
    });
    cx.run_until_parked();
    assert!(
        workspace.read_with(cx, |workspace, _cx| workspace.overlays.picker.is_some()),
        "picker reopens when the server is already initialized"
    );

    // Once results have been fetched, a third Cmd+T shows them immediately from cache.
    let generation = workspace.read_with(cx, |workspace, _cx| {
        workspace
            .active_session()
            .editor_area
            .workspace_symbol_search_gen
    });
    workspace.update(cx, |workspace, cx| {
        workspace.apply_workspace_symbols(
            json!([{
                "name": "Main",
                "kind": 5,
                "location": {
                    "uri": lang::lsp::path_to_uri(&root.join("src/Main.java")),
                    "range": { "start": { "line": 0, "character": 0 }, "end": { "line": 0, "character": 4 } }
                }
            }]),
            "*",
            generation,
            false,
            cx,
        );
    });
    cx.run_until_parked();
    workspace.update_in(cx, |workspace, window, cx| {
        workspace.close_picker(window, cx)
    });
    cx.run_until_parked();
    workspace.update_in(cx, |workspace, window, cx| {
        workspace.open_workspace_symbols(&WorkspaceSymbols, window, cx)
    });
    cx.run_until_parked();
    let picker = workspace.read_with(cx, |workspace, _cx| {
        workspace.overlays.picker.clone().expect("picker opened")
    });
    assert_eq!(
        picker.read_with(cx, |picker, _cx| picker.matched_ids()),
        vec![0],
        "cached symbols are shown without a new round trip"
    );
    std::fs::remove_dir_all(&root).expect("cleanup");
}
