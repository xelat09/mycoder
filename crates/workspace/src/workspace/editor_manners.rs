//! Editor manners (O26): copy `path:line` (⌘⌥C), close all tabs (⌘K ⌘W), open in an external editor /
//! terminal (palette), and quote selected lines in a thread (⌥⌘K, O29 / D04) = add `path:line` and an excerpt to
//! the Agent panel's input, with a note written below it (a human sends it, same idea as Design mode).
//!
//! Opening in external apps. VS Code /
//! Cursor / Zed take the line via their PATH CLI (`code` / `cursor` / `zed`). On macOS without the CLI,
//! `open -a <app>` opens only the file. If none are available, show a toast.

use crate::workspace::*;

/// Destinations for opening externally.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ExternalApp {
    VsCode,
    Cursor,
    Zed,
    Terminal,
}

impl ExternalApp {
    /// CLI to look up on PATH. Terminals use `x-terminal-emulator` ([`terminal_command`]).
    fn cli(self) -> Option<&'static str> {
        match self {
            Self::VsCode => Some("code"),
            Self::Cursor => Some("cursor"),
            Self::Zed => Some("zed"),
            Self::Terminal => None,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::VsCode => "VS Code",
            Self::Cursor => "Cursor",
            Self::Zed => "Zed",
            Self::Terminal => "Terminal",
        }
    }
}

/// Arguments passed to an editor CLI (pure function). Opens the project folder and passes the file with its line
/// (VS Code / Cursor: `--goto path:line`, Zed: `path:line`). Without a file, just the folder.
pub(crate) fn editor_cli_args(
    app: ExternalApp,
    folder: &Path,
    file: Option<(&Path, usize)>,
) -> Vec<String> {
    let mut args = vec![folder.display().to_string()];
    if let Some((file, line)) = file {
        let target = format!("{}:{line}", file.display());
        match app {
            ExternalApp::VsCode | ExternalApp::Cursor => {
                args.push("--goto".to_string());
                args.push(target);
            }
            ExternalApp::Zed => args.push(target),
            ExternalApp::Terminal => {}
        }
    }
    args
}

/// `path:line` / `path:10-14` (project-relative, pure function). A form that transcript link detection can open directly.
pub(crate) fn path_with_lines(relative: &Path, start: usize, end: usize) -> String {
    if start == end {
        format!("{}:{start}", relative.display())
    } else {
        format!("{}:{start}-{end}", relative.display())
    }
}

/// Max lines to include in a quote (only the beginning for long ranges; the location line shows the full range).
const QUOTE_MAX_LINES: usize = 40;

/// Quote of selected lines (O29, D04, pure function): the `path:10-14` location and a code block of the excerpt (language from extension).
/// Extend the fence if the excerpt contains ``` (so quoting a Markdown code block does not close early).
/// If `lines` exceeds the cap, include up to the cap plus `…`.
pub(crate) fn quote_lines(relative: &Path, start: usize, end: usize, lines: &[String]) -> String {
    let language = lang::language_for_path(relative)
        .map(|language| language.canonical_id())
        .unwrap_or_default();
    let mut fence = "```".to_string();
    while lines.iter().any(|line| line.contains(fence.as_str())) {
        fence.push('`');
    }
    let mut quote = format!(
        "{}\n{fence}{language}\n",
        path_with_lines(relative, start, end)
    );
    for line in lines.iter().take(QUOTE_MAX_LINES) {
        quote.push_str(line);
        quote.push('\n');
    }
    if lines.len() > QUOTE_MAX_LINES {
        quote.push_str("…\n");
    }
    quote.push_str(&fence);
    quote
}

/// Command to open a folder in the OS terminal (`None` if `x-terminal-emulator` is absent).
fn terminal_command(folder: &Path) -> Option<(String, Vec<String>)> {
    let folder = folder.display().to_string();
    host::find_in_path("x-terminal-emulator").map(|terminal| {
        (
            terminal.display().to_string(),
            vec![format!("--working-directory={folder}")],
        )
    })
}

impl Workspace {
    /// ⌘⌥C: Copy `path:line` for the open file (or `path:10-14` if there is a selection).
    /// When the Explorer has focus, and right after clicking a file in it (focus has
    /// moved to the editor), copy the selected item's path, like Finder (user request 2026-09-30).
    /// Do not bind the key separately in the `Explorer` context: gpui prefers context-less bindings (this ⌥⌘C), so
    /// the same key with a context would be shadowed and never fire.
    pub(crate) fn copy_path_with_line(
        &mut self,
        _: &CopyPathWithLine,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let explorer_path = if self.chrome.explorer_focus.is_focused(window) {
            self.active_slot()
                .and_then(|slot| slot.explorer.selected.clone())
        } else {
            self.chrome
                .explorer_clicked_file
                .clone()
                .filter(|path| self.active_tab_path().as_ref() == Some(path))
        };
        if let Some(path) = explorer_path {
            self.copy_path(&path, cx);
            return;
        }
        let Some(editor) = self.active_editor() else {
            return;
        };
        let (path, (start, end)) = {
            let editor = editor.read(cx);
            let Some(path) = editor.buffer().path().map(Path::to_path_buf) else {
                return;
            };
            (path, editor.primary_line_range())
        };
        let relative = self
            .active_slot()
            .and_then(|slot| path.strip_prefix(slot.worktree.root()).ok())
            .map(Path::to_path_buf)
            .unwrap_or_else(|| path.clone());
        let text = path_with_lines(&relative, start, end);
        cx.write_to_clipboard(ClipboardItem::new_string(text.clone()));
        let color = self.accent();
        self.push_toast(
            i18n::t!("tabs.copied_path_line", "path" => text).into(),
            color,
            cx,
        );
    }

    /// ⌥⌘K: Turn the selected lines (or the caret's line) into `path:line` plus an excerpt and append to the current Agent panel input
    /// (O29, D04). Move focus to the empty line below (to write a note next). **Do not send**.
    pub(crate) fn quote_selection_in_thread(
        &mut self,
        _: &QuoteSelectionInThread,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(quote) = self.selection_quote(cx) else {
            let color = self.accent();
            self.push_toast(i18n::t!("tabs.quote_no_file").into(), color, cx);
            return;
        };
        self.deliver_quote(&quote, window, cx);
    }

    /// ⌘. "Ask Agent" rows: the selection is quoted into the current thread's composer under a
    /// ready-made instruction ("Explain what this code does:"), and focus moves to the
    /// composer. **Do not send** — the user reviews the prompt first.
    pub(crate) fn ask_agent_about_selection(
        &mut self,
        ask: AgentAsk,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(quote) = self.selection_quote(cx) else {
            let color = self.accent();
            self.push_toast(i18n::t!("tabs.quote_no_file").into(), color, cx);
            return;
        };
        let prompt = i18n::t!(ask.prompt_key());
        self.deliver_quote(&format!("{prompt}\n{quote}"), window, cx);
    }

    /// The `path:10-14` + excerpt quote of the selected lines (or the caret's line),
    /// `None` when the active editor has no file.
    fn selection_quote(&self, cx: &App) -> Option<String> {
        let editor = self.active_editor()?;
        let editor = editor.read(cx);
        let path = editor.buffer().path()?.to_path_buf();
        let (start, end) = editor.primary_line_range();
        let snapshot = editor.buffer().snapshot();
        // Reading one line past the cap tells us there is more (without duplicating a whole long range).
        let lines: Vec<String> = (start..=end)
            .take(QUOTE_MAX_LINES + 1)
            .map(|line| snapshot.line_text(line - 1))
            .collect();
        let relative = self
            .active_slot()
            .and_then(|slot| path.strip_prefix(slot.worktree.root()).ok())
            .map(Path::to_path_buf)
            .unwrap_or_else(|| path.clone());
        Some(quote_lines(&relative, start, end, &lines))
    }

    /// Append a quote to the Agent panel composer and move focus there (an empty line below
    /// the quote, ready for a note — a human sends it).
    fn deliver_quote(&mut self, quote: &str, window: &mut Window, cx: &mut Context<Self>) {
        let panel = self.active_session_mut().agent_panel.clone();
        panel.update(cx, |panel, cx| panel.append_quote_to_composer(quote, cx));
        self.chat_mode();
        self.select_surface(SurfaceSelection::Agent);
        panel.update(cx, |panel, cx| panel.focus_composer(window, cx));
        cx.notify();
    }

    /// ⌘K ⌘W: Close all tabs. **Keep unsaved tabs** (closing them would discard edits, so a bulk
    /// close must not lose them). Report the number kept with a toast.
    pub(crate) fn close_all_tabs(
        &mut self,
        _: &CloseAllTabs,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.close_saved_tabs(window, cx);
    }

    /// Close all saved tabs (the implementation behind the tab menu "Close All" and ⌘K ⌘W). Keep pinned tabs.
    pub(crate) fn close_saved_tabs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mut kept = 0;
        let mut targets = Vec::new();
        for (index, tab) in self
            .active_session_mut()
            .editor_area
            .tabs
            .iter()
            .enumerate()
        {
            if tab.pinned {
                continue;
            }
            if tab.is_dirty(cx) {
                kept += 1;
                continue;
            }
            targets.push(index);
        }
        // If there are terminal tabs with foreground processes, confirm once for all of them (O24).
        self.close_tabs_asking(targets, window, cx);
        if kept > 0 {
            let color = self.accent();
            self.push_toast(
                i18n::t!("tabs.kept_unsaved", "count" => kept).into(),
                color,
                cx,
            );
        }
    }

    pub(crate) fn open_in_vs_code(
        &mut self,
        _: &OpenInVsCode,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_in_external_app(ExternalApp::VsCode, cx);
    }

    pub(crate) fn open_in_cursor(
        &mut self,
        _: &OpenInCursor,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_in_external_app(ExternalApp::Cursor, cx);
    }

    pub(crate) fn open_in_zed(
        &mut self,
        _: &OpenInZed,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_in_external_app(ExternalApp::Zed, cx);
    }

    pub(crate) fn open_in_terminal(
        &mut self,
        _: &OpenInTerminal,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_in_external_app(ExternalApp::Terminal, cx);
    }

    /// Open the current file (or the project folder if none) in an external app.
    pub(crate) fn open_in_external_app(&mut self, app: ExternalApp, cx: &mut Context<Self>) {
        let color = self.accent();
        let Some(slot) = self.active_slot() else {
            return;
        };
        let folder = slot.worktree.root().to_path_buf();
        let file = self.active_editor().and_then(|editor| {
            let editor = editor.read(cx);
            let path = editor.buffer().path()?.to_path_buf();
            Some((path, editor.primary_line_range().0))
        });
        let command = match app.cli() {
            Some(cli) => host::find_in_path(cli).map(|program| {
                (
                    program.display().to_string(),
                    editor_cli_args(
                        app,
                        &folder,
                        file.as_ref().map(|(path, line)| (path.as_path(), *line)),
                    ),
                )
            }),
            None => terminal_command(&folder),
        };
        let Some((program, args)) = command else {
            self.push_toast(
                i18n::t!("tabs.external_missing", "app" => app.label()).into(),
                color,
                cx,
            );
            return;
        };
        match child_process::command(&program).args(&args).spawn() {
            // Wait for exit in the background (do not leave zombie child processes).
            Ok(mut child) => cx
                .background_executor()
                .spawn(async move {
                    if let Err(error) = child.wait() {
                        eprintln!("Could not wait for the external app to exit: {error}");
                    }
                })
                .detach(),
            Err(error) => {
                eprintln!("Could not launch {program}: {error}");
                self.push_toast(
                    i18n::t!("tabs.external_missing", "app" => app.label()).into(),
                    color,
                    cx,
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn editors_get_the_folder_and_the_file_with_its_line() {
        let folder = Path::new("/work/mycoder");
        let file = Path::new("/work/mycoder/src/main.rs");
        assert_eq!(
            editor_cli_args(ExternalApp::VsCode, folder, Some((file, 12))),
            vec!["/work/mycoder", "--goto", "/work/mycoder/src/main.rs:12"]
        );
        assert_eq!(
            editor_cli_args(ExternalApp::Cursor, folder, Some((file, 3))),
            vec!["/work/mycoder", "--goto", "/work/mycoder/src/main.rs:3"]
        );
        assert_eq!(
            editor_cli_args(ExternalApp::Zed, folder, Some((file, 7))),
            vec!["/work/mycoder", "/work/mycoder/src/main.rs:7"]
        );
        assert_eq!(
            editor_cli_args(ExternalApp::Zed, folder, None),
            vec!["/work/mycoder"],
            "without a file, only the folder"
        );
    }

    #[test]
    fn paths_with_lines_are_transcript_links() {
        assert_eq!(path_with_lines(Path::new("src/a.rs"), 4, 4), "src/a.rs:4");
        assert_eq!(
            path_with_lines(Path::new("src/a.rs"), 10, 14),
            "src/a.rs:10-14"
        );
        let text = path_with_lines(Path::new("src/a.rs"), 10, 14);
        let linked = ui::links::find_links(&text).into_iter().any(|link| {
            matches!(link.target, ui::links::LinkTarget::Path { ref path, line: Some(10), .. } if path == "src/a.rs")
        });
        assert!(linked, "the range links to its first line");
    }

    /// A quote is `path:line` plus a code block of the excerpt. Lengthen the fence beyond any ``` in the excerpt and use `…` for the part over the cap.
    #[test]
    fn quotes_carry_the_place_and_the_lines() {
        let lines = |texts: &[&str]| {
            texts
                .iter()
                .map(|text| text.to_string())
                .collect::<Vec<_>>()
        };
        assert_eq!(
            quote_lines(
                Path::new("docs/PLAN.md"),
                2,
                3,
                &lines(&["## Steps", "1. Build"])
            ),
            "docs/PLAN.md:2-3\n```markdown\n## Steps\n1. Build\n```"
        );
        assert_eq!(
            quote_lines(
                Path::new("README.md"),
                5,
                7,
                &lines(&["```sh", "make", "```"])
            ),
            "README.md:5-7\n````markdown\n```sh\nmake\n```\n````",
            "does not close early when quoting a code block"
        );
        assert_eq!(
            quote_lines(Path::new("notes"), 1, 1, &lines(&["x"])),
            "notes:1\n```\nx\n```",
            "no language tag when the language is unknown"
        );
        let long: Vec<String> = (1..=41).map(|line| format!("line {line}")).collect();
        let quote = quote_lines(Path::new("a.rs"), 1, 90, &long);
        assert!(quote.starts_with("a.rs:1-90\n```rust\nline 1\n"), "{quote}");
        assert!(quote.ends_with("line 40\n…\n```"), "{quote}");
    }

    /// ⌥⌘K (O29, D04): append the selected lines as location plus excerpt to the Agent panel input, then move focus to the empty line below
    /// Do not send (a second invocation appends again after a blank line). Show a toast if there is no file.
    #[gpui::test]
    fn selected_lines_are_quoted_in_the_thread_input(cx: &mut gpui::TestAppContext) {
        let root = std::env::temp_dir().join(format!("mycoder_quote_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("project/docs")).unwrap();
        // Work with the normalized spelling from the start (macOS temp_dir is a /var → /private/var link, and the rail's
        // root is normalized when opened. A file opened with the /var spelling will not be project-relative).
        let project = paths::canonicalize(root.join("project")).unwrap();
        let plan = project.join("docs/PLAN.md");
        std::fs::write(&plan, "# Plan\n## Steps\n1. Build\n2. Try\n").unwrap();
        let settings_path = root.join("settings.json");
        std::fs::write(
            &settings_path,
            r#"{"onboarded":true,"agent_prewarm":false}"#,
        )
        .unwrap();
        cx.update(|cx| {
            settings::init(Some(settings_path), None, cx);
            let bindings = keymap_core::load_bindings(keymap_core::DEFAULT_KEYMAP_JSON, cx)
                .expect("default keymap loads");
            cx.bind_keys(bindings);
        });
        let (workspace, cx) = cx.add_window_view(|_window, cx| {
            Workspace::new(vec![project.clone()], Theme::dark(), None, cx)
        });
        workspace.update_in(cx, |workspace, window, cx| {
            for session in workspace.project_sessions.sessions_mut() {
                session._watch = None;
                session._watch_pump = None;
            }
            workspace.open_file_sync(plan.clone(), window, cx);
            let editor = workspace.active_editor().expect("editor");
            // Select lines 2–3 (up to the start of line 4, i.e. whole lines).
            let start = "# Plan\n".len();
            let end = "# Plan\n## Steps\n1. Build\n".len();
            editor.update(cx, |editor, cx| {
                editor.select_byte_range(start..end, cx);
                let handle = editor.focus_handle(cx);
                window.focus(&handle, cx);
            });
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        cx.simulate_keystrokes("alt-cmd-k");
        cx.run_until_parked();
        let first = "docs/PLAN.md:2-3\n```markdown\n## Steps\n1. Build\n```\n";
        workspace.update_in(cx, |workspace, window, cx| {
            let panel = workspace.active_session_mut().agent_panel.read(cx);
            assert_eq!(panel.composer_text(cx), first);
            assert!(panel.contains_focus(window, cx), "focus moves to the input");
            assert!(
                workspace.selected_surface().is_agent(),
                "opens the right panel"
            );
            // Second time: caret only (line 4). Append again after a blank line.
            let editor = workspace.active_editor().expect("editor");
            let caret = "# Plan\n## Steps\n1. Build\n".len();
            editor.update(cx, |editor, cx| editor.select_byte_range(caret..caret, cx));
            workspace.quote_selection_in_thread(&QuoteSelectionInThread, window, cx);
            assert_eq!(
                workspace
                    .active_session_mut()
                    .agent_panel
                    .read(cx)
                    .composer_text(cx),
                format!(
                    "{}\n\ndocs/PLAN.md:4\n```markdown\n2. Try\n```\n",
                    first.trim_end()
                )
            );
        });
        let _ = std::fs::remove_dir_all(&root);
    }

    /// ⌘K ⌘W closes only saved tabs, keeps unsaved ones and reports them.
    #[gpui::test]
    fn closing_all_tabs_keeps_unsaved_ones(cx: &mut gpui::TestAppContext) {
        let root = std::env::temp_dir().join(format!("mycoder_close_all_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let project = root.join("project");
        std::fs::create_dir_all(&project).unwrap();
        for name in ["a.txt", "b.txt", "c.txt"] {
            std::fs::write(project.join(name), format!("{name}\n")).unwrap();
        }
        let settings_path = root.join("settings.json");
        std::fs::write(
            &settings_path,
            r#"{"onboarded":true,"agent_prewarm":false}"#,
        )
        .unwrap();
        cx.update(|cx| settings::init(Some(settings_path), None, cx));
        let (workspace, cx) = cx.add_window_view(|_window, cx| {
            Workspace::new(vec![project.clone()], Theme::dark(), None, cx)
        });
        workspace.update_in(cx, |workspace, window, cx| {
            for session in workspace.project_sessions.sessions_mut() {
                session._watch = None;
                session._watch_pump = None;
            }
            for name in ["a.txt", "b.txt", "c.txt"] {
                workspace.open_file(project.join(name), window, cx);
            }
        });
        cx.run_until_parked();
        workspace.update_in(cx, |workspace, window, cx| {
            assert_eq!(workspace.active_session_mut().editor_area.tabs.len(), 3);
            // Edit only b.txt to make it unsaved.
            let edited = workspace
                .active_session_mut()
                .editor_area
                .tabs
                .iter()
                .position(|tab| tab.path.ends_with("b.txt"))
                .expect("b.txt tab");
            let editor = workspace.active_session_mut().editor_area.tabs[edited]
                .editor()
                .cloned()
                .expect("editor tab");
            editor.update(cx, |editor, cx| editor.insert_text("edited ", cx));
            assert!(workspace.active_session_mut().editor_area.tabs[edited].is_dirty(cx));
            workspace.close_saved_tabs(window, cx);
            assert_eq!(
                workspace.active_session_mut().editor_area.tabs.len(),
                1,
                "only the unsaved tab remains"
            );
            assert!(workspace.active_session_mut().editor_area.tabs[0]
                .path
                .ends_with("b.txt"));
            let toast = workspace
                .notifications
                .toasts
                .last()
                .map(|toast| toast.text.to_string())
                .unwrap_or_default();
            assert!(toast.contains('1'), "reports the number kept: {toast}");
        });
        let _ = std::fs::remove_dir_all(&root);
    }
}
