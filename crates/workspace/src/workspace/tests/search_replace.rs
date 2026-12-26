use super::helpers::*;
use crate::workspace::*;
use std::path::{Path, PathBuf};

fn setup_base(cx: &mut gpui::TestAppContext, tag: &str) -> PathBuf {
    let base = std::env::temp_dir().join(format!(
        "mycoder_workspace_replace_{tag}_{}_{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(base.join("project")).unwrap();
    let settings_path = base.join("settings.json");
    std::fs::write(&settings_path, r#"{"agent_prewarm":false}"#).unwrap();
    cx.update(|cx| settings::init(Some(settings_path), None, cx));
    base
}

fn stop_watchers(workspace: &Entity<Workspace>, cx: &mut gpui::VisualTestContext) {
    workspace.update(cx, |workspace, _cx| {
        for session in workspace.project_sessions.sessions_mut() {
            session._watch = None;
            session._watch_pump = None;
        }
    });
}

fn open_workspace<'a>(
    cx: &'a mut gpui::TestAppContext,
    tag: &str,
) -> (PathBuf, Entity<Workspace>, &'a mut gpui::VisualTestContext) {
    let base = setup_base(cx, tag);
    let project = base.join("project");
    let (workspace, cx) =
        cx.add_window_view(|_window, cx| Workspace::new(vec![project], Theme::dark(), None, cx));
    stop_watchers(&workspace, cx);
    cx.run_until_parked();
    (base, workspace, cx)
}

fn cleanup(workspace: &Entity<Workspace>, cx: &mut gpui::VisualTestContext, base: PathBuf) {
    stop_watchers(workspace, cx);
    cx.run_until_parked();
    let _ = std::fs::remove_dir_all(base);
}

fn project_root(workspace: &Entity<Workspace>, cx: &mut gpui::VisualTestContext) -> PathBuf {
    workspace.read_with(cx, |workspace, _| {
        workspace
            .active_worktree()
            .expect("project open")
            .root()
            .to_path_buf()
    })
}

fn open_editor(
    workspace: &Entity<Workspace>,
    path: &Path,
    cx: &mut gpui::VisualTestContext,
) -> Entity<EditorView> {
    workspace.update_in(cx, |workspace, window, cx| {
        workspace.open_file_sync(path.to_path_buf(), window, cx);
    });
    cx.run_until_parked();
    workspace.read_with(cx, |workspace, _| {
        workspace
            .active_session()
            .editor_area
            .tabs
            .iter()
            .find(|tab| !tab.transient && tab.path == path)
            .and_then(|tab| tab.editor().cloned())
            .expect("opened editor tab")
    })
}

fn open_search_panel(
    workspace: &Entity<Workspace>,
    cx: &mut gpui::VisualTestContext,
) -> Entity<SearchPanel> {
    workspace.update_in(cx, |workspace, window, cx| {
        workspace.open_project_search(&ProjectSearch, window, cx);
    });
    cx.run_until_parked();
    workspace.read_with(cx, |workspace, _| {
        workspace
            .active_session()
            .search_panel
            .clone()
            .expect("search panel")
    })
}

/// Build the request the panel would emit from a preview over `paths` as they are on disk now.
fn build_request(
    paths: &[PathBuf],
    pattern: &str,
    is_regex: bool,
    case_sensitive: bool,
    replacement: &str,
) -> search::ReplaceRequest {
    let query = search::SearchQuery::new(pattern, is_regex, case_sensitive).unwrap();
    let host = host::LocalHost::shared();
    let results: Vec<search::FileMatch> = paths
        .iter()
        .map(|path| {
            let bytes = std::fs::read(path).unwrap();
            let text = String::from_utf8_lossy(&bytes);
            search::FileMatch {
                path: path.clone(),
                matches: query.search_text(&text),
            }
        })
        .collect();
    let entries = search::preview_replace_files(host.as_ref(), &results, &query, replacement);
    let mut files = Vec::new();
    let mut skipped = Vec::new();
    for entry in entries {
        match entry {
            search::ReplacePreviewEntry::Ready(file) => files.push(search::FileReplacePlan {
                path: file.path,
                revision: file.revision,
                edits: file.edits,
            }),
            search::ReplacePreviewEntry::Skipped { path, reason } => skipped.push((path, reason)),
        }
    }
    search::ReplaceRequest {
        query: pattern.to_string(),
        is_regex,
        case_sensitive,
        replacement: replacement.to_string(),
        files,
        skipped,
    }
}

fn apply_request(
    workspace: &Entity<Workspace>,
    panel: &Entity<SearchPanel>,
    request: search::ReplaceRequest,
    cx: &mut gpui::VisualTestContext,
) {
    let event = SearchPanelEvent::ApplyReplace { request };
    workspace.update(cx, |workspace, cx| {
        workspace.on_search_panel_event(panel.clone(), &event, cx);
    });
}

fn last_report(
    panel: &Entity<SearchPanel>,
    cx: &mut gpui::VisualTestContext,
) -> Option<search::ReplaceReport> {
    panel.read_with(cx, |panel, _| panel.apply_report().cloned())
}

fn undo(
    editor: &Entity<EditorView>,
    workspace: &Entity<Workspace>,
    cx: &mut gpui::VisualTestContext,
) {
    workspace.update_in(cx, |workspace, window, cx| {
        let index = workspace
            .active_session()
            .editor_area
            .tabs
            .iter()
            .position(|tab| tab.editor() == Some(editor));
        if let Some(index) = index {
            workspace.select_tab(index, window, cx);
        }
    });
    cx.update(|window, cx| window.draw(cx).clear(cx));
    let focus = editor.read_with(cx, |editor, cx| editor.focus_handle(cx));
    cx.update(|window, cx| {
        window.focus(&focus, cx);
        focus.dispatch_action(&editor_view::Undo, window, cx);
    });
}

#[gpui::test]
fn clean_open_editor_updates_in_memory_with_one_undo_step(cx: &mut gpui::TestAppContext) {
    let (base, workspace, cx) = open_workspace(cx, "clean_open");
    let root = project_root(&workspace, cx);
    let path = root.join("a.txt");
    std::fs::write(&path, "foo one\nfoo two\n").unwrap();
    let editor = open_editor(&workspace, &path, cx);
    let panel = open_search_panel(&workspace, cx);
    let request = build_request(std::slice::from_ref(&path), "foo", false, true, "bar");
    assert_eq!(request.files.len(), 1);

    apply_request(&workspace, &panel, request, cx);
    cx.run_until_parked();

    assert_eq!(
        editor.read_with(cx, |editor, _| editor.buffer().text()),
        "bar one\nbar two\n"
    );
    assert!(editor.read_with(cx, |editor, _| editor.buffer().is_dirty()));
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        "foo one\nfoo two\n",
        "open buffers are updated in memory, never silently saved"
    );
    let report = last_report(&panel, cx).expect("apply finished");
    assert_eq!(report.files_saved, 0);
    assert_eq!(report.open_buffers, 1);
    assert_eq!(report.edits_applied, 2);
    assert!(report.skipped.is_empty());

    undo(&editor, &workspace, cx);
    assert_eq!(
        editor.read_with(cx, |editor, _| editor.buffer().text()),
        "foo one\nfoo two\n"
    );
    assert!(editor.read_with(cx, |editor, _| editor.buffer().is_dirty()));
    cleanup(&workspace, cx, base);
}

#[gpui::test]
fn dirty_open_editor_recomputes_against_current_buffer(cx: &mut gpui::TestAppContext) {
    let (base, workspace, cx) = open_workspace(cx, "dirty_recompute");
    let root = project_root(&workspace, cx);
    let path = root.join("a.txt");
    std::fs::write(&path, "foo\n").unwrap();
    let editor = open_editor(&workspace, &path, cx);
    let panel = open_search_panel(&workspace, cx);
    let request = build_request(std::slice::from_ref(&path), "foo", false, true, "bar");
    assert_eq!(request.files.len(), 1);

    editor.update(cx, |editor, cx| editor.insert_text("foo ", cx));
    assert_eq!(
        editor.read_with(cx, |editor, _| editor.buffer().text()),
        "foo foo\n"
    );
    assert!(editor.read_with(cx, |editor, _| editor.buffer().is_dirty()));

    apply_request(&workspace, &panel, request, cx);
    cx.run_until_parked();

    assert_eq!(
        editor.read_with(cx, |editor, _| editor.buffer().text()),
        "bar bar\n"
    );
    assert!(editor.read_with(cx, |editor, _| editor.buffer().is_dirty()));
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "foo\n");
    let report = last_report(&panel, cx).expect("apply finished");
    assert_eq!(report.files_saved, 0);
    assert_eq!(report.open_buffers, 1);
    assert_eq!(report.edits_applied, 2);
    assert!(report.skipped.is_empty());

    undo(&editor, &workspace, cx);
    assert_eq!(
        editor.read_with(cx, |editor, _| editor.buffer().text()),
        "foo foo\n",
        "one undo restores the pre-apply buffer, not the disk text"
    );
    cleanup(&workspace, cx, base);
}

#[gpui::test]
fn regex_replacement_expands_captures_in_a_dirty_open_buffer(cx: &mut gpui::TestAppContext) {
    let (base, workspace, cx) = open_workspace(cx, "dirty_regex");
    let root = project_root(&workspace, cx);
    let path = root.join("a.txt");
    std::fs::write(&path, "x=1\n").unwrap();
    let editor = open_editor(&workspace, &path, cx);
    let panel = open_search_panel(&workspace, cx);
    let request = build_request(
        std::slice::from_ref(&path),
        r"(\w)=(\d)",
        true,
        true,
        "$2:$1",
    );
    assert_eq!(request.files.len(), 1);

    editor.update(cx, |editor, cx| editor.insert_text("x=1 ", cx));
    assert_eq!(
        editor.read_with(cx, |editor, _| editor.buffer().text()),
        "x=1 x=1\n"
    );

    apply_request(&workspace, &panel, request, cx);
    cx.run_until_parked();

    assert_eq!(
        editor.read_with(cx, |editor, _| editor.buffer().text()),
        "1:x 1:x\n",
        "the request's regex flag and capture template reach the background recompute"
    );
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "x=1\n");
    let report = last_report(&panel, cx).expect("apply finished");
    assert_eq!(report.open_buffers, 1);
    assert_eq!(report.edits_applied, 2);
    assert!(report.skipped.is_empty());
    cleanup(&workspace, cx, base);
}

#[gpui::test]
fn disk_apply_saves_ready_files_and_reports_skips(cx: &mut gpui::TestAppContext) {
    let (base, workspace, cx) = open_workspace(cx, "disk_apply");
    let root = project_root(&workspace, cx);
    let save = root.join("save.txt");
    let late = root.join("late.txt");
    let bom = root.join("bom.txt");
    std::fs::write(&save, "foo one\nfoo two\n").unwrap();
    std::fs::write(&late, "foo keep?\n").unwrap();
    let bom_bytes = [0xEFu8, 0xBB, 0xBF, b'f', b'o', b'o', b'\n'];
    std::fs::write(&bom, bom_bytes).unwrap();
    let panel = open_search_panel(&workspace, cx);
    let request = build_request(
        &[save.clone(), late.clone(), bom.clone()],
        "foo",
        false,
        true,
        "bar",
    );
    assert_eq!(request.files.len(), 2, "save and late are ready");
    assert_eq!(
        request.skipped,
        vec![(bom.clone(), search::ReplaceSkip::UnsupportedEncoding)]
    );

    std::fs::write(&late, "foo changed externally\n").unwrap();
    apply_request(&workspace, &panel, request, cx);
    cx.run_until_parked();

    assert_eq!(
        std::fs::read_to_string(&save).unwrap(),
        "bar one\nbar two\n"
    );
    assert_eq!(
        std::fs::read_to_string(&late).unwrap(),
        "foo changed externally\n",
        "a file changed since the preview is never overwritten"
    );
    assert_eq!(std::fs::read(&bom).unwrap(), bom_bytes.to_vec());
    let report = last_report(&panel, cx).expect("apply finished");
    assert_eq!(report.files_saved, 1);
    assert_eq!(report.open_buffers, 0);
    assert_eq!(report.edits_applied, 2);
    let mut skipped = report.skipped.clone();
    skipped.sort_by(|a, b| a.0.cmp(&b.0));
    let mut expected = vec![
        (bom.clone(), search::ReplaceSkip::UnsupportedEncoding),
        (late.clone(), search::ReplaceSkip::Changed),
    ];
    expected.sort_by(|a, b| a.0.cmp(&b.0));
    assert_eq!(skipped, expected);
    cleanup(&workspace, cx, base);
}

#[gpui::test]
fn read_only_open_editor_is_skipped(cx: &mut gpui::TestAppContext) {
    let (base, workspace, cx) = open_workspace(cx, "read_only");
    let root = project_root(&workspace, cx);
    let path = root.join("ro.txt");
    std::fs::write(&path, "foo\n").unwrap();
    let editor = open_editor(&workspace, &path, cx);
    let panel = open_search_panel(&workspace, cx);
    let request = build_request(std::slice::from_ref(&path), "foo", false, true, "bar");
    assert_eq!(request.files.len(), 1);

    editor.update(cx, |editor, _| editor.set_read_only(true));
    apply_request(&workspace, &panel, request, cx);
    cx.run_until_parked();

    assert_eq!(
        editor.read_with(cx, |editor, _| editor.buffer().text()),
        "foo\n"
    );
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "foo\n");
    let report = last_report(&panel, cx).expect("apply finished");
    assert_eq!(report.files_saved, 0);
    assert_eq!(report.open_buffers, 0);
    assert_eq!(report.edits_applied, 0);
    assert_eq!(report.skipped, vec![(path, search::ReplaceSkip::ReadOnly)]);
    cleanup(&workspace, cx, base);
}

#[gpui::test]
fn dirty_open_buffer_is_skipped_when_disk_changes_after_preview(cx: &mut gpui::TestAppContext) {
    let (base, workspace, cx) = open_workspace(cx, "dirty_disk_changed");
    let root = project_root(&workspace, cx);
    let path = root.join("a.txt");
    std::fs::write(&path, "foo\n").unwrap();
    let editor = open_editor(&workspace, &path, cx);
    let panel = open_search_panel(&workspace, cx);
    let request = build_request(std::slice::from_ref(&path), "foo", false, true, "bar");
    assert_eq!(request.files.len(), 1);

    editor.update(cx, |editor, cx| editor.insert_text("foo ", cx));
    assert_eq!(
        editor.read_with(cx, |editor, _| editor.buffer().text()),
        "foo foo\n"
    );
    std::fs::write(&path, "external\n").unwrap();
    apply_request(&workspace, &panel, request, cx);
    cx.run_until_parked();

    assert_eq!(
        editor.read_with(cx, |editor, _| editor.buffer().text()),
        "foo foo\n",
        "the dirty buffer is left alone when the file changed on disk"
    );
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "external\n");
    let report = last_report(&panel, cx).expect("apply finished");
    assert_eq!(report.files_saved, 0);
    assert_eq!(report.open_buffers, 0);
    assert_eq!(report.edits_applied, 0);
    assert_eq!(report.skipped, vec![(path, search::ReplaceSkip::Changed)]);
    cleanup(&workspace, cx, base);
}

#[gpui::test]
fn edit_while_apply_is_in_flight_skips_clean_editor(cx: &mut gpui::TestAppContext) {
    let (base, workspace, cx) = open_workspace(cx, "in_flight_edit");
    let root = project_root(&workspace, cx);
    let path = root.join("a.txt");
    std::fs::write(&path, "foo\n").unwrap();
    let editor = open_editor(&workspace, &path, cx);
    let panel = open_search_panel(&workspace, cx);
    let request = build_request(std::slice::from_ref(&path), "foo", false, true, "bar");
    assert_eq!(request.files.len(), 1);

    apply_request(&workspace, &panel, request, cx);
    // The background job has not run yet; a user edit bumps the buffer version.
    editor.update(cx, |editor, cx| editor.insert_text("X", cx));
    assert_eq!(
        editor.read_with(cx, |editor, _| editor.buffer().text()),
        "Xfoo\n"
    );
    cx.run_until_parked();

    assert_eq!(
        editor.read_with(cx, |editor, _| editor.buffer().text()),
        "Xfoo\n",
        "the stale replacement must not overwrite the user's newer edit"
    );
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "foo\n");
    let report = last_report(&panel, cx).expect("apply finished");
    assert_eq!(report.files_saved, 0);
    assert_eq!(report.open_buffers, 0);
    assert_eq!(report.edits_applied, 0);
    assert_eq!(report.skipped, vec![(path, search::ReplaceSkip::Changed)]);
    cleanup(&workspace, cx, base);
}

#[gpui::test]
fn applying_a_replace_runs_host_io_on_the_background(cx: &mut gpui::TestAppContext) {
    let base = setup_base(cx, "audit");
    let project = base.join("project");
    let audit = Arc::new(BlockingIoAuditHost::new());
    let sources = vec![ProjectSource::new(audit.clone(), project)];
    let (workspace, cx) =
        cx.add_window_view(|_window, cx| Workspace::new_sources(sources, Theme::dark(), None, cx));
    stop_watchers(&workspace, cx);
    cx.run_until_parked();
    let root = project_root(&workspace, cx);
    let open_path = root.join("open.txt");
    let disk_path = root.join("disk.txt");
    std::fs::write(&open_path, "foo open\n").unwrap();
    std::fs::write(&disk_path, "foo disk\n").unwrap();
    let editor = open_editor(&workspace, &open_path, cx);
    let panel = open_search_panel(&workspace, cx);
    let request = build_request(
        &[open_path.clone(), disk_path.clone()],
        "foo",
        false,
        true,
        "bar",
    );
    assert_eq!(request.files.len(), 2);

    cx.run_until_parked();
    let before = audit.io_calls();
    apply_request(&workspace, &panel, request, cx);
    assert_eq!(
        audit.io_calls(),
        before,
        "apply_search_replace performed host I/O on the UI thread"
    );

    cx.run_until_parked();
    assert!(
        audit.io_calls() > before,
        "the apply work ran in the background"
    );
    assert_eq!(
        editor.read_with(cx, |editor, _| editor.buffer().text()),
        "bar open\n"
    );
    assert!(editor.read_with(cx, |editor, _| editor.buffer().is_dirty()));
    assert_eq!(std::fs::read_to_string(&open_path).unwrap(), "foo open\n");
    assert_eq!(std::fs::read_to_string(&disk_path).unwrap(), "bar disk\n");
    let report = last_report(&panel, cx).expect("apply finished");
    assert_eq!(report.files_saved, 1);
    assert_eq!(report.open_buffers, 1);
    assert_eq!(report.edits_applied, 2);
    assert!(report.skipped.is_empty());
    cleanup(&workspace, cx, base);
}
