use super::*;

#[test]
fn progress_line_keeps_the_last_clean_line() {
    let raw = b"Enumerating objects: 5\rReceiving objects: 42% (\x1b[32m3/7\x1b[0m)\r";
    assert_eq!(
        progress_line(raw).as_deref(),
        Some("Receiving objects: 42% (3/7)")
    );
    assert_eq!(progress_line(b"\r\n"), None);
}

#[test]
fn failure_gist_keeps_short_output_whole() {
    let (gist, truncated) = failure_gist("fatal: not a git repository\n");
    assert_eq!(gist, "fatal: not a git repository");
    assert!(!truncated);
}

#[test]
fn failure_gist_drops_hints_and_offers_the_rest() {
    let push = "To github.com:owner/repo.git\n ! [rejected]        main -> main (fetch first)\n\
            error: failed to push some refs to 'github.com:owner/repo.git'\n\
            hint: Updates were rejected because the remote contains work that you do not\n\
            hint: have locally.\n";
    let (gist, truncated) = failure_gist(push);
    assert_eq!(gist.lines().count(), 3);
    assert!(gist.contains("[rejected]") && gist.contains("error: failed to push"));
    assert!(!gist.contains("hint:"));
    assert!(
        truncated,
        "Dropping hints should allow reading the full text"
    );

    // Long hook output is truncated to the beginning (full text in another tab).
    let hook: String = (1..=10)
        .map(|line| format!("lint error {line}\n"))
        .collect();
    let (gist, truncated) = failure_gist(&hook);
    assert_eq!(gist, "lint error 1\nlint error 2\nlint error 3");
    assert!(truncated);
}

/// Source Control panel (acceptance): clicking a change row opens a diff tab. The commit field supports ⌘V, typing and undo;
/// if a ⌘⏎ commit is stopped by a pre-commit hook, a toast with the hook output (and full text) appears
/// and the message is preserved.
#[cfg(unix)]
#[gpui::test]
fn git_panel_rows_open_diffs_and_hook_failures_reach_a_toast(cx: &mut gpui::TestAppContext) {
    use std::os::unix::fs::PermissionsExt as _;
    let root = std::env::temp_dir().join(format!(
        "mycoder_git_panel_{}_{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|elapsed| elapsed.as_nanos())
            .unwrap_or(0)
    ));
    let repo = root.join("repo");
    std::fs::create_dir_all(repo.join("hooks")).unwrap();
    let git = |args: &[&str]| {
        child_process::command("git")
            .current_dir(&repo)
            .args(args)
            .output()
            .map(|output| output.status.success())
            .unwrap_or(false)
    };
    if !git(&["init", "-q"]) {
        return; // skip in environments without git
    }
    for (key, value) in [
        ("user.email", "t@example.com"),
        ("user.name", "tester"),
        ("commit.gpgsign", "false"),
        ("core.hooksPath", "hooks"),
    ] {
        assert!(git(&["config", key, value]));
    }
    std::fs::write(repo.join("a.txt"), "one\n").unwrap();
    assert!(git(&["add", "-A"]) && git(&["commit", "-q", "-m", "init"]));
    std::fs::write(repo.join("a.txt"), "two\n").unwrap();
    let hook = repo.join("hooks").join("pre-commit");
    std::fs::write(
        &hook,
        "#!/bin/sh\nfor n in 1 2 3 4 5; do echo \"pre-commit: lint error $n\" >&2; done\nexit 1\n",
    )
    .unwrap();
    std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();

    let settings_path = root.join("settings.json");
    std::fs::write(&settings_path, r#"{"agent_prewarm":false}"#).unwrap();
    cx.update(|cx| {
        settings::init(Some(settings_path), None, cx);
        // Install the default keymap so ⌘V / ⌘Z / ⌘⏎ go through as real keystrokes.
        let bindings = keymap_core::load_bindings(keymap_core::DEFAULT_KEYMAP_JSON, cx)
            .expect("Could load the default keymap");
        cx.bind_keys(bindings);
    });
    let (workspace, cx) =
        cx.add_window_view(|_, cx| Workspace::new(vec![repo.clone()], Theme::dark(), None, cx));
    workspace.update_in(cx, |workspace, window, cx| {
        for session in workspace.project_sessions.sessions_mut() {
            session._watch = None;
            session._watch_pump = None;
            session
                .terminal_dock
                .update(cx, |dock, _| dock.use_test_terminals());
        }
        workspace.toggle_git_panel(&ToggleGitPanel, window, cx);
    });
    cx.run_until_parked();

    // Click a change row → its diff is loaded into the detail pane.
    let row = cx
        .debug_bounds("git-unstaged-0")
        .expect("Change rows are rendered in the Git workspace tab");
    cx.simulate_mouse_down(row.center(), MouseButton::Left, gpui::Modifiers::none());
    cx.run_until_parked();
    workspace.update_in(cx, |workspace, _window, cx| {
        let preview = workspace
            .active_session_mut()
            .git_panel
            .read(cx)
            .snapshot(cx)
            .and_then(|snapshot| snapshot.file_diff)
            .expect("the selected change has a diff preview");
        assert!(
            preview.patch.contains("-one") && preview.patch.contains("+two"),
            "{}",
            preview.patch
        );
    });

    // Line selection: click a row, shift-click to extend, ⌘C copies the text.
    let first = cx
        .debug_bounds("diff-row-2")
        .expect("diff rows are rendered");
    cx.simulate_mouse_down(first.center(), MouseButton::Left, gpui::Modifiers::none());
    let added = cx
        .debug_bounds("diff-row-3")
        .expect("the added row is rendered");
    cx.simulate_mouse_down(
        gpui::point(added.origin.x + gpui::px(110.), added.center().y),
        MouseButton::Left,
        gpui::Modifiers {
            shift: true,
            ..Default::default()
        },
    );
    cx.simulate_keystrokes("ctrl-c");
    cx.run_until_parked();
    let copied = cx
        .read_from_clipboard()
        .and_then(|item| item.text())
        .unwrap_or_default();
    assert!(
        copied.starts_with("one\n") && "one\ntwo".starts_with(&copied),
        "the selected rows are copied: {copied:?}"
    );

    // Character-level selection: copy only part of the added line.
    // Set through the public state (the mouse mapping depends on real font
    // metrics, which the headless test environment does not have).
    workspace.update_in(cx, |workspace, _window, cx| {
        let panel = workspace.active_session_mut().git_panel.clone();
        panel.update(cx, |panel, cx| {
            panel.text_selection = Some(git_ui::TextSelection {
                anchor: git_ui::TextPosition {
                    file: 0,
                    hunk: 0,
                    line: 1,
                    offset: 0,
                },
                cursor: git_ui::TextPosition {
                    file: 0,
                    hunk: 0,
                    line: 1,
                    offset: 2,
                },
            });
            cx.notify();
        });
    });
    cx.simulate_keystrokes("ctrl-c");
    cx.run_until_parked();
    let partial = cx
        .read_from_clipboard()
        .and_then(|item| item.text())
        .unwrap_or_default();
    assert_eq!(partial, "tw", "partial line copy");

    // Commit field: ⌘V (test clipboard), typing (same input path as IME), ⌘Z.
    workspace.update_in(cx, |workspace, window, cx| {
        workspace.focus_git_input(window, cx)
    });
    cx.write_to_clipboard(gpui::ClipboardItem::new_string("fix: pasted".to_string()));
    cx.simulate_keystrokes("ctrl-v");
    cx.simulate_input(" typed");
    cx.run_until_parked();
    let message = |workspace: &Workspace, cx: &App| {
        workspace
            .active_session()
            .git_panel
            .read(cx)
            .message
            .read(cx)
            .plain_text()
    };
    workspace.update_in(cx, |workspace, _window, cx| {
        assert_eq!(message(workspace, cx), "fix: pasted typed");
    });
    // ⌘Z undoes the typing (at the buffer's undo granularity). It does not undo the paste.
    cx.simulate_keystrokes("ctrl-z");
    cx.run_until_parked();
    workspace.update_in(cx, |workspace, _window, cx| {
        let undone = message(workspace, cx);
        assert!(
            undone.len() < "fix: pasted typed".len() && undone.starts_with("fix: pasted"),
            "⌘Z did not undo the typing: {undone}"
        );
        let editor = workspace
            .active_session_mut()
            .git_panel
            .read(cx)
            .message
            .clone();
        editor.update(cx, |editor, cx| editor.set_plain_text("fix: pasted", cx));
    });

    // ⌘⏎ commits → pre-commit blocks → toast with hook output. The message remains.
    cx.simulate_keystrokes("ctrl-enter");
    cx.run_until_parked();
    workspace.update_in(cx, |workspace, _window, cx| {
        let toasts = workspace.toast_snapshot();
        let (text, has_details) = toasts.last().cloned().expect("A failure toast appears");
        assert!(text.contains("pre-commit: lint error 1"), "{text}");
        assert!(
            has_details,
            "Five lines of output don't fit the gist, so full text is available"
        );
        assert_eq!(
            message(workspace, cx),
            "fix: pasted",
            "Does not clear the message on failure"
        );
    });
    // ⌃⏎ also attempts a commit as before (no newline inserted).
    cx.simulate_keystrokes("ctrl-enter");
    cx.run_until_parked();
    workspace.update_in(cx, |workspace, _window, cx| {
        assert_eq!(
            workspace.toast_snapshot().len(),
            2,
            "⌃⏎ also attempts a commit"
        );
        assert_eq!(
            message(workspace, cx),
            "fix: pasted",
            "⌃⏎ inserted a newline"
        );
        for session in workspace.project_sessions.sessions_mut() {
            session._watch = None;
            session._watch_pump = None;
        }
    });
    let count = child_process::command("git")
        .current_dir(&repo)
        .args(["rev-list", "--count", "HEAD"])
        .output()
        .unwrap();
    assert_eq!(
        String::from_utf8_lossy(&count.stdout).trim(),
        "1",
        "The hook blocked it, so no new commit"
    );

    // ── scrolling a long diff: wheel, PageDown and Home ──
    let long: String = (1..=200).map(|i| format!("line {i}\n")).collect();
    std::fs::write(repo.join("long.txt"), &long).unwrap();
    assert!(git(&["add", "long.txt"]) && git(&["commit", "-q", "--no-verify", "-m", "long"]));
    let edited: String = (1..=200)
        .map(|i| {
            if (50..=150).contains(&i) {
                format!("line {i} changed\n")
            } else {
                format!("line {i}\n")
            }
        })
        .collect();
    std::fs::write(repo.join("long.txt"), edited).unwrap();
    workspace.update_in(cx, |workspace, _window, cx| {
        workspace.refresh_git_status(cx);
        let panel = workspace.active_session_mut().git_panel.clone();
        panel.update(cx, |panel, cx| {
            panel.select_change(repo.join("long.txt"), false, false, cx);
        });
    });
    cx.run_until_parked();

    let y_of = |cx: &mut gpui::VisualTestContext| {
        cx.debug_bounds("diff-row-2")
            .map(|bounds| bounds.origin.y.as_f32())
    };
    // Click a row first: that focuses the Git panel, which owns the scroll keys.
    let row = cx
        .debug_bounds("diff-row-2")
        .expect("diff rows are laid out");
    cx.simulate_mouse_down(row.center(), MouseButton::Left, gpui::Modifiers::none());
    cx.run_until_parked();
    let start = y_of(cx).expect("diff rows are laid out");
    cx.simulate_keystrokes("end");
    cx.run_until_parked();
    let after_end = y_of(cx);
    assert!(
        after_end.is_none() || after_end.unwrap() < start,
        "End scrolls to the bottom: {after_end:?} vs {start}"
    );
    cx.simulate_keystrokes("home");
    cx.run_until_parked();
    assert!(
        (y_of(cx).unwrap_or(0.0) - start).abs() <= 20.0,
        "Home returns to the top: {:?} vs {start}",
        y_of(cx)
    );
    for _ in 0..4 {
        cx.simulate_keystrokes("pagedown");
    }
    cx.run_until_parked();
    let after_page = y_of(cx);
    assert!(
        after_page.is_none() || after_page.unwrap() < start,
        "PageDown scrolls: {after_page:?} vs {start}"
    );

    let _ = std::fs::remove_dir_all(&root);
}

/// Source Control composer: the splitter above the commit field pins a
/// taller editor when dragged up and collapses back when dragged down
/// (the pinned height is the minimum; content auto-grows past it).
#[cfg(unix)]
#[gpui::test]
fn git_composer_splitter_drag_resizes_the_commit_field(cx: &mut gpui::TestAppContext) {
    let root = std::env::temp_dir().join(format!(
        "mycoder_git_composer_{}_{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|elapsed| elapsed.as_nanos())
            .unwrap_or(0)
    ));
    let repo = root.join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    let git = |args: &[&str]| {
        child_process::command("git")
            .current_dir(&repo)
            .args(args)
            .output()
            .map(|output| output.status.success())
            .unwrap_or(false)
    };
    if !git(&["init", "-q"]) {
        return; // skip in environments without git
    }
    for (key, value) in [("user.email", "t@example.com"), ("user.name", "tester")] {
        assert!(git(&["config", key, value]));
    }
    std::fs::write(repo.join("a.txt"), "one\n").unwrap();
    assert!(git(&["add", "-A"]) && git(&["commit", "-q", "-m", "init"]));
    std::fs::write(repo.join("a.txt"), "two\n").unwrap();

    let settings_path = root.join("settings.json");
    std::fs::write(&settings_path, r#"{"agent_prewarm":false}"#).unwrap();
    cx.update(|cx| {
        settings::init(Some(settings_path), None, cx);
        let bindings = keymap_core::load_bindings(keymap_core::DEFAULT_KEYMAP_JSON, cx)
            .expect("Could load the default keymap");
        cx.bind_keys(bindings);
    });
    let (workspace, cx) =
        cx.add_window_view(|_, cx| Workspace::new(vec![repo.clone()], Theme::dark(), None, cx));
    workspace.update_in(cx, |workspace, window, cx| {
        for session in workspace.project_sessions.sessions_mut() {
            session._watch = None;
            session._watch_pump = None;
            session
                .terminal_dock
                .update(cx, |dock, _| dock.use_test_terminals());
        }
        workspace.toggle_git_panel(&ToggleGitPanel, window, cx);
    });
    cx.run_until_parked();

    let strip = cx
        .debug_bounds("git-composer-resize")
        .expect("The composer splitter is rendered");
    let start = strip.center();

    // Drag up 100px: the pinned height follows the pointer one to one.
    cx.simulate_mouse_down(start, MouseButton::Left, gpui::Modifiers::none());
    cx.run_until_parked();
    let top = gpui::point(start.x, start.y - gpui::px(100.));
    cx.simulate_mouse_move(top, MouseButton::Left, gpui::Modifiers::none());
    cx.run_until_parked();
    workspace.update_in(cx, |workspace, _window, cx| {
        let height = workspace
            .active_session()
            .git_panel
            .read(cx)
            .composer_height;
        assert_eq!(
            height, 164.,
            "Dragging the splitter 100px up pins the editor at +100"
        );
    });
    cx.simulate_mouse_up(top, MouseButton::Left, gpui::Modifiers::none());
    cx.run_until_parked();

    // Drag down past the floor: the pinned height collapses to the default.
    cx.simulate_mouse_down(top, MouseButton::Left, gpui::Modifiers::none());
    cx.run_until_parked();
    let bottom = gpui::point(top.x, top.y + gpui::px(150.));
    cx.simulate_mouse_move(bottom, MouseButton::Left, gpui::Modifiers::none());
    cx.run_until_parked();
    workspace.update_in(cx, |workspace, _window, cx| {
        let height = workspace
            .active_session()
            .git_panel
            .read(cx)
            .composer_height;
        assert_eq!(height, 64., "Dragging down clamps at the default height");
    });
    // Without releasing, drag far past the top edge of the window: div
    // listeners go silent outside their bounds, so this proves the height is
    // driven by the window-level handlers, which follow the pointer anywhere.
    cx.simulate_mouse_move(
        gpui::point(top.x, gpui::px(-500.)),
        MouseButton::Left,
        gpui::Modifiers::none(),
    );
    cx.run_until_parked();
    workspace.update_in(cx, |workspace, _window, cx| {
        let height = workspace
            .active_session()
            .git_panel
            .read(cx)
            .composer_height;
        assert_eq!(
            height,
            git_ui::COMPOSER_MAX_HEIGHT,
            "A drag past the window edge keeps controlling the height (capped)"
        );
    });
    cx.simulate_mouse_up(bottom, MouseButton::Left, gpui::Modifiers::none());
    cx.run_until_parked();

    // The mouse-up persisted a layout entry; this test must not leave one
    // behind in the real config.
    if let Some(path) = paths::config_dir().map(|dir| dir.join("git-layout.json")) {
        if let Ok(text) = std::fs::read_to_string(&path) {
            if let Ok(mut all) = serde_json::from_str::<serde_json::Value>(&text) {
                let removed = all
                    .as_object_mut()
                    .map(|entries| entries.remove(repo.to_string_lossy().as_ref()))
                    .is_some();
                if removed {
                    let _ = std::fs::write(
                        &path,
                        format!(
                            "{}\n",
                            serde_json::to_string_pretty(&all).unwrap_or_default()
                        ),
                    );
                }
            }
        }
    }
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn failure_gist_clips_long_lines() {
    let (gist, truncated) = failure_gist(&"x".repeat(500));
    assert_eq!(gist.chars().count(), 241, "240 characters + …");
    assert!(gist.ends_with('…') && truncated);
}

/// The commit ▾ menu's Amend: folds staged changes into the last commit (message replaced and
/// the input cleared), rewords with an empty input (message kept), and Sync without a remote
/// stops at the pull with a "Couldn't pull" toast.
#[cfg(unix)]
#[gpui::test]
fn amend_folds_staged_changes_and_sync_reports_a_missing_remote(cx: &mut gpui::TestAppContext) {
    let root = std::env::temp_dir().join(format!(
        "mycoder_git_amend_{}_{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|elapsed| elapsed.as_nanos())
            .unwrap_or(0)
    ));
    let repo = root.join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    let git = |args: &[&str]| {
        child_process::command("git")
            .current_dir(&repo)
            .args(args)
            .status()
            .map(|status| status.success())
            .unwrap_or(false)
    };
    let git_out = |args: &[&str]| {
        child_process::command("git")
            .current_dir(&repo)
            .args(args)
            .output()
            .map(|output| String::from_utf8_lossy(&output.stdout).trim().to_string())
            .unwrap_or_default()
    };
    if !git(&["init", "-q"]) {
        return; // skip in environments without git
    }
    for (key, value) in [
        ("user.email", "t@example.com"),
        ("user.name", "tester"),
        ("commit.gpgsign", "false"),
    ] {
        assert!(git(&["config", key, value]), "git config {key}");
    }
    std::fs::write(repo.join("a.txt"), "one\n").unwrap();
    assert!(git(&["add", "-A"]));
    assert!(git(&["commit", "-q", "-m", "init"]));

    let settings_path = root.join("settings.json");
    std::fs::write(&settings_path, r#"{"agent_prewarm":false}"#).unwrap();
    cx.update(|cx| settings::init(Some(settings_path), None, cx));
    let (workspace, cx) =
        cx.add_window_view(|_, cx| Workspace::new(vec![repo.clone()], Theme::dark(), None, cx));
    workspace.update_in(cx, |workspace, _window, _cx| {
        for session in workspace.project_sessions.sessions_mut() {
            session._watch = None;
            session._watch_pump = None;
        }
    });
    cx.run_until_parked();

    // Amend with a written message: the staged change folds into the last commit, the message
    // is replaced, the input clears, and no new commit appears.
    std::fs::write(repo.join("a.txt"), "two\n").unwrap();
    assert!(git(&["add", "-A"]));
    workspace.update_in(cx, |workspace, window, cx| {
        let editor = workspace
            .active_session_mut()
            .git_panel
            .read(cx)
            .message
            .clone();
        editor.update(cx, |editor, cx| editor.set_plain_text("amended!", cx));
        workspace.git_amend(window, cx);
    });
    cx.run_until_parked();
    assert_eq!(
        git_out(&["rev-list", "--count", "HEAD"]),
        "1",
        "amend does not add a commit"
    );
    assert_eq!(git_out(&["log", "-1", "--format=%s"]), "amended!");
    assert_eq!(
        std::fs::read_to_string(repo.join("a.txt")).unwrap(),
        "two\n",
        "the staged change is in the amended commit"
    );
    workspace.update_in(cx, |workspace, _window, cx| {
        let editor = workspace
            .active_session_mut()
            .git_panel
            .read(cx)
            .message
            .clone();
        assert_eq!(
            editor.read(cx).plain_text(),
            "",
            "a written message is consumed by the amend"
        );
    });

    // Amend with an empty input = reword (`--no-edit` keeps the last message, no error).
    workspace.update_in(cx, |workspace, window, cx| {
        workspace.git_amend(window, cx);
    });
    cx.run_until_parked();
    assert_eq!(git_out(&["log", "-1", "--format=%s"]), "amended!");
    assert_eq!(git_out(&["rev-list", "--count", "HEAD"]), "1");

    // Sync without a remote: the pull half fails → "Couldn't pull" toast (and no push attempt).
    workspace.update_in(cx, |workspace, window, cx| {
        workspace.git_sync(window, cx);
    });
    cx.run_until_parked();
    workspace.update_in(cx, |workspace, _window, _cx| {
        let (text, _) = workspace
            .toast_snapshot()
            .last()
            .cloned()
            .expect("the failed pull is toasted");
        assert!(text.contains("Couldn't pull"), "{text}");
    });
    let _ = std::fs::remove_dir_all(&root);
}
