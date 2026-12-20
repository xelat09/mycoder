use super::ShellPaintKey;
use crate::workspace::*;

/// One item in the Markdown slash menu (O29).
pub(crate) struct SlashCommand {
    /// Name used for filtering (letters typed after `/`).
    pub(crate) name: &'static str,
    /// i18n key for the description shown on the right.
    pub(crate) description: &'static str,
    /// Form to insert.
    pub(crate) text: &'static str,
    /// Caret position after insertion (byte offset in `text`; `None` = end).
    pub(crate) caret: Option<usize>,
}

/// Forms listed in the slash menu (in display order, top to bottom).
pub(crate) const MARKDOWN_SLASH_COMMANDS: [SlashCommand; 13] = [
    SlashCommand {
        name: "h1",
        description: "editor.slash_h1",
        text: "# ",
        caret: None,
    },
    SlashCommand {
        name: "h2",
        description: "editor.slash_h2",
        text: "## ",
        caret: None,
    },
    SlashCommand {
        name: "h3",
        description: "editor.slash_h3",
        text: "### ",
        caret: None,
    },
    SlashCommand {
        name: "bullet",
        description: "editor.slash_bullet",
        text: "- ",
        caret: None,
    },
    SlashCommand {
        name: "numbered",
        description: "editor.slash_numbered",
        text: "1. ",
        caret: None,
    },
    SlashCommand {
        name: "todo",
        description: "editor.slash_todo",
        text: "- [ ] ",
        caret: None,
    },
    SlashCommand {
        name: "quote",
        description: "editor.slash_quote",
        text: "> ",
        caret: None,
    },
    SlashCommand {
        name: "code",
        description: "editor.slash_code",
        text: "```\n```",
        caret: Some(3),
    },
    SlashCommand {
        name: "table",
        description: "editor.slash_table",
        text: "|  |  |\n| --- | --- |\n|  |  |",
        caret: Some(2),
    },
    SlashCommand {
        name: "divider",
        description: "editor.slash_divider",
        text: "---\n",
        caret: None,
    },
    SlashCommand {
        name: "image",
        description: "editor.slash_image",
        text: "![]()",
        caret: Some(4),
    },
    SlashCommand {
        name: "link",
        description: "editor.slash_link",
        text: "[]()",
        caret: Some(1),
    },
    SlashCommand {
        name: "toc",
        description: "editor.slash_toc",
        text: "[toc]\n",
        caret: None,
    },
];

impl Workspace {
    pub(crate) fn ensure_lsp(&mut self, cx: &mut Context<Self>) {
        // Tests never start real language servers (same as DB/file watching). A locally
        // installed rust-analyzer would spawn a reader thread that wakes gpui's test scheduler
        // and fails the whole test binary with "Your test is not deterministic".
        if cfg!(test) {
            return;
        }
        let Some(worktree) = self.active_worktree() else {
            return;
        };
        let root = worktree.root().to_path_buf();
        let Some(path) = self
            .active_editor()
            .and_then(|editor| editor.read(cx).buffer().path().map(Path::to_path_buf))
        else {
            return;
        };
        let Some(server) = language_server_for(&path) else {
            return; // No LSP for this extension: pass through quietly.
        };
        // jdtls is downloaded once on a background thread, then this function runs again.
        if server.needs_install {
            if self
                .active_session_mut()
                .editor_area
                .lsp_install_task
                .is_some()
            {
                return;
            }
            self.active_session_mut().editor_area.lsp_install_task =
                Some(cx.spawn(async move |workspace, cx| {
                    let result = cx
                        .background_executor()
                        .spawn(async { lang::lsp::install_jdtls() })
                        .await;
                    match result {
                        Ok(_) => {
                            let _ = workspace.update(cx, |ws, cx| {
                                ws.active_session_mut().editor_area.lsp_install_task = None;
                                ws.ensure_lsp(cx);
                            });
                        }
                        Err(error) => {
                            eprintln!("jdtls installation failed: {error:#}");
                            let _ = workspace.update(cx, |ws, _cx| {
                                ws.active_session_mut().editor_area.lsp_install_task = None
                            });
                        }
                    }
                }));
            return;
        }
        // No need to reconnect for the same root and language.
        if self.active_session_mut().editor_area.lsp.is_some()
            && self.active_session_mut().editor_area.lsp_root.as_deref() == Some(root.as_path())
            && self.active_session_mut().editor_area.lsp_language == Some(server.language_id)
        {
            return;
        }
        // Drop the old connection (kill on Drop).
        self.active_session_mut().editor_area.lsp = None;
        self.active_session_mut().editor_area._lsp_pump = None;
        self.active_session_mut().editor_area.lsp_initialized = false;
        self.active_session_mut()
            .editor_area
            .lsp_sent_versions
            .clear();
        self.active_session_mut().editor_area.diagnostics.clear();
        self.active_session_mut().search_panel = None;
        self.active_session_mut()
            .editor_area
            .workspace_symbol_cache
            .clear();
        self.active_session_mut()
            .editor_area
            .workspace_symbol_in_flight = false;
        self.active_session_mut()
            .editor_area
            .workspace_symbol_queued = None;
        let (client, notifications) = match lang::lsp::LspClient::new_on(
            worktree.host().clone(),
            &server.command,
            &server.args,
            &server.env,
            &root,
        ) {
            Ok(pair) => pair,
            Err(error) => {
                eprintln!("failed to start LSP ({}): {error:#}", server.language_id);
                return;
            }
        };
        let init_rx = client.initialize_request(&root);
        self.active_session_mut().editor_area.lsp = Some(client);
        self.active_session_mut().editor_area.lsp_root = Some(root);
        self.active_session_mut().editor_area.lsp_language = Some(server.language_id);
        // Pump: initialize response -> initialized + didOpen for the current file -> publishDiagnostics.
        self.active_session_mut().editor_area._lsp_pump =
            Some(cx.spawn(async move |workspace, cx| {
                // Read the didChange sync kind from capabilities (2 = incremental).
                let incremental = match init_rx.await {
                    Ok(Ok(value)) => {
                        let sync = value.pointer("/capabilities/textDocumentSync");
                        let kind = sync.and_then(|sync| sync.as_u64()).or_else(|| {
                            sync.and_then(|sync| sync.pointer("/change"))
                                .and_then(|c| c.as_u64())
                        });
                        kind == Some(2)
                    }
                    _ => false,
                };
                if workspace
                    .update(cx, |ws, cx| {
                        ws.active_session_mut().editor_area.lsp_incremental_sync = incremental;
                        ws.on_lsp_initialized(cx)
                    })
                    .is_err()
                {
                    return;
                }
                let mut notifications = notifications;
                while let Some((method, params)) = notifications.next().await {
                    if method == "textDocument/publishDiagnostics"
                        && workspace
                            .update(cx, |ws, cx| ws.on_diagnostics(params, cx))
                            .is_err()
                    {
                        break;
                    }
                }
            }));
    }

    /// Stop language servers for all sessions (`LspClient`'s Drop kills and waits). Called at shutdown.
    /// Don't rely on stdin EOF to stop them: if rust-analyzer's stdin closes before the initialize handshake completes,
    /// it keeps running forever (confirmed 2026-10-02).
    pub(crate) fn stop_language_servers(&mut self) {
        for session in self.project_sessions.sessions_mut() {
            session.editor_area._lsp_pump = None;
            session.editor_area.lsp = None;
        }
        if let Some(chat) = self.project_sessions.chat.as_mut() {
            chat.editor_area._lsp_pump = None;
            chat.editor_area.lsp = None;
        }
    }

    /// After the initialize response: send `initialized`, didOpen the active file, and
    /// answer a workspace-symbol picker that was waiting for the server.
    pub(crate) fn on_lsp_initialized(&mut self, cx: &mut Context<Self>) {
        self.active_session_mut().editor_area.lsp_initialized = true;
        if let Some(lsp) = &self.active_session_mut().editor_area.lsp {
            lsp.initialized();
        }
        self.lsp_did_open_active(cx);
        if std::mem::take(
            &mut self
                .active_session_mut()
                .editor_area
                .workspace_symbols_pending,
        ) {
            self.refresh_workspace_symbols(cx, None, false);
        }
    }

    /// Send didOpen for the currently open file (only for languages handled by a running server).
    pub(crate) fn lsp_did_open_active(&mut self, cx: &mut Context<Self>) {
        let Some(editor) = self.active_editor() else {
            return;
        };
        let info = {
            let view = editor.read(cx);
            match view.buffer().path() {
                // Open only when a running server handles the language.
                Some(path) => language_server_for(path)
                    .filter(|server| {
                        self.active_session_mut().editor_area.lsp_language
                            == Some(server.language_id)
                    })
                    .map(|server| {
                        (
                            path.to_path_buf(),
                            server.language_id,
                            view.buffer().version(),
                            view.buffer().text(),
                        )
                    }),
                None => None,
            }
        };
        if let Some((path, language_id, version, text)) = info {
            // Switching back to an unchanged file must not re-send didOpen: jdtls
            // revalidates the whole file on every open and burns CPU for no reason.
            if self
                .active_session_mut()
                .editor_area
                .lsp_sent_versions
                .get(&path)
                == Some(&version)
            {
                return;
            }
            self.active_session_mut()
                .editor_area
                .lsp_sent_versions
                .insert(path.clone(), version);
            if let Some(lsp) = &self.active_session_mut().editor_area.lsp {
                lsp.did_open(&path, language_id, version as i32, &text);
            }
        }
    }

    /// On tab close, send didClose and remove the sent-version record (only for running-server languages).
    pub(crate) fn lsp_did_close(&mut self, path: &Path) {
        self.active_session_mut()
            .editor_area
            .lsp_sent_versions
            .remove(path);
        if !self.active_session_mut().editor_area.lsp_initialized {
            return;
        }
        let closes = language_server_for(path)
            .map(|server| {
                self.active_session_mut().editor_area.lsp_language == Some(server.language_id)
            })
            .unwrap_or(false);
        if closes {
            if let Some(lsp) = &self.active_session_mut().editor_area.lsp {
                lsp.did_close(path);
            }
        }
    }

    /// Store publishDiagnostics per file and push the active file's diagnostics to the editor.
    pub(crate) fn on_diagnostics(&mut self, params: serde_json::Value, cx: &mut Context<Self>) {
        // Also keep the raw JSON (`Diagnostic[]`) for ⌘. code-action contexts (M11).
        let raw = params
            .get("diagnostics")
            .cloned()
            .unwrap_or(serde_json::Value::Array(Vec::new()));
        let raw_uri = params
            .get("uri")
            .and_then(|uri| uri.as_str())
            .map(str::to_string);
        let Ok(parsed) = serde_json::from_value::<lang::lsp::PublishDiagnosticsParams>(params)
        else {
            return;
        };
        let Some(path) = lang::lsp::uri_to_path(&parsed.uri) else {
            return;
        };
        if raw_uri.as_deref() == Some(parsed.uri.as_str()) {
            if raw.as_array().map(|array| array.is_empty()).unwrap_or(true) {
                self.active_session_mut()
                    .editor_area
                    .raw_diagnostics
                    .remove(&path);
            } else {
                self.active_session_mut()
                    .editor_area
                    .raw_diagnostics
                    .insert(path.clone(), raw);
            }
        }
        let entries: Vec<(u32, lang::lsp::Severity)> = parsed
            .diagnostics
            .iter()
            .map(|diagnostic| {
                (
                    diagnostic.range.start.line,
                    lang::lsp::Severity::from_lsp(diagnostic.severity),
                )
            })
            .collect();
        // An empty vec clears all diagnostics for that file (replace semantics).
        if entries.is_empty() {
            self.active_session_mut()
                .editor_area
                .diagnostics
                .remove(&path);
        } else {
            self.active_session_mut()
                .editor_area
                .diagnostics
                .insert(path, entries);
        }
        self.push_active_diagnostics(cx);
        cx.notify();
    }

    /// Pass the active file's diagnostics to the editor (for gutter underlines).
    pub(crate) fn push_active_diagnostics(&self, cx: &mut Context<Self>) {
        let Some(editor) = self.active_editor() else {
            return;
        };
        let path = editor.read(cx).buffer().path().map(Path::to_path_buf);
        let diagnostics = path
            .and_then(|path| {
                self.active_session()
                    .editor_area
                    .diagnostics
                    .get(&path)
                    .cloned()
            })
            .unwrap_or_default();
        editor.update(cx, |view, cx| view.set_diagnostics(diagnostics, cx));
    }

    /// On editor changes (observe): shell re-render (only when what the shell displays
    /// changed) + LSP didChange (Rust only, and only when the version changes).
    pub(crate) fn on_editor_changed(&mut self, editor: Entity<EditorView>, cx: &mut Context<Self>) {
        // observe fires on every editor notify: caret blinks (every 530 ms), scroll, hover,
        // IME. The editor element repaints itself; the shell (status bar cursor row:col, tab
        // dirty dot, breadcrumb preview toggles) only changes with the key below, so skip the
        // full-window re-render when it is unchanged. (Perf: previously the whole window
        // re-rendered every blink even when idle.)
        let key = {
            let view = editor.read(cx);
            let buffer = view.buffer();
            ShellPaintKey {
                editor: editor.entity_id(),
                version: buffer.version(),
                caret: buffer.selections().first().map(|s| s.head).unwrap_or(0),
                dirty: buffer.is_dirty(),
                markdown: view.rendered_markdown(),
                side_preview: view.side_preview(),
            }
        };
        if self
            .active_session_mut()
            .editor_area
            .shell_paint_key
            .as_ref()
            != Some(&key)
        {
            self.active_session_mut().editor_area.shell_paint_key = Some(key);
            cx.notify();
        }
        // Hot exit: schedule a snapshot **only when the buffer version changes**.
        // observe also fires on blinks (every 530ms), so without a guard the 2s debounce would never settle.
        {
            let (path, version) = {
                let view = editor.read(cx);
                (
                    view.buffer().path().map(Path::to_path_buf),
                    view.buffer().version(),
                )
            };
            if let Some(path) = path {
                if self
                    .active_session_mut()
                    .editor_area
                    .hot_exit_versions
                    .get(&path)
                    != Some(&version)
                {
                    self.active_session_mut()
                        .editor_area
                        .hot_exit_versions
                        .insert(path, version);
                    // Turn a preview tab into a normal tab once editing starts (O26).
                    self.keep_edited_preview(&editor, cx);
                    self.schedule_hot_exit_snapshot(cx);
                    // Auto-save after a pause (O26; schedule only for `after_delay`).
                    self.schedule_auto_save(cx);
                }
            }
        }
        // Conflict markers (O19, E05): recount only when the active editor's revision changes.
        self.refresh_conflicts(&editor, cx);
        // Blame: update end-of-line annotations when the caret line changes (debounced, M11-11).
        self.schedule_blame(&editor, cx);
        // If ⌘F is open, keep matches in sync with edits in the active editor
        // (the version guard skips blink/focus notifications and prevents re-entry).
        if self
            .active_session_mut()
            .editor_area
            .buffer_search
            .is_some()
            && self.active_editor().is_some_and(|active| active == editor)
        {
            self.refresh_buffer_search(false, cx);
        }
        // Don't send didChange before initialize + didOpen (otherwise rust-analyzer fails with "before initialized").
        // observe also fires on focus/blink notifications, so send only when the version changes.
        if !self.active_session_mut().editor_area.lsp_initialized {
            return;
        }
        // Single edit + server advertises Incremental → send a range diff (M11-8).
        // Everything else (multiple edits, undo/redo, reload, Full servers) sends the full text.
        enum Change {
            Incremental {
                start: (u32, u32),
                end: (u32, u32),
                text: String,
            },
            Full(String),
        }
        let info = {
            let view = editor.read(cx);
            let version = view.buffer().version();
            view.buffer()
                .path()
                .filter(|path| language_server_for(path).is_some())
                // Compare against the "sent version" per file (so colliding version numbers across tabs don't cause false skips).
                .filter(|path| {
                    self.active_session_mut()
                        .editor_area
                        .lsp_sent_versions
                        .get(*path)
                        != Some(&version)
                })
                .map(|path| {
                    let change = match view.buffer().last_change() {
                        Some(edits)
                            if edits.len() == 1
                                && self.active_session_mut().editor_area.lsp_incremental_sync =>
                        {
                            let (start, old, new) = (&edits[0].0, &edits[0].1, &edits[0].2);
                            // Up to `start`, before and after the edit are identical, so UTF-16 positions can be taken from the current buffer.
                            let (start_line, start_character) =
                                view.lsp_position_for_offset(*start);
                            let newlines = old.matches('\n').count() as u32;
                            let end = if newlines == 0 {
                                (
                                    start_line,
                                    start_character + old.encode_utf16().count() as u32,
                                )
                            } else {
                                let tail = &old[old.rfind('\n').map(|i| i + 1).unwrap_or(0)..];
                                (start_line + newlines, tail.encode_utf16().count() as u32)
                            };
                            Change::Incremental {
                                start: (start_line, start_character),
                                end,
                                text: new.clone(),
                            }
                        }
                        _ => Change::Full(view.buffer().text()),
                    };
                    (path.to_path_buf(), version, change)
                })
        };
        if let Some((path, version, change)) = info {
            self.active_session_mut()
                .editor_area
                .lsp_sent_versions
                .insert(path.clone(), version);
            if let Some(lsp) = &self.active_session_mut().editor_area.lsp {
                match change {
                    Change::Incremental { start, end, text } => lsp.did_change_incremental(
                        &path,
                        version as i32,
                        start.0,
                        start.1,
                        end.0,
                        end.1,
                        &text,
                    ),
                    Change::Full(text) => lsp.did_change(&path, version as i32, &text),
                }
            }
        }
    }

    /// Diagnostic counts for the active file (errors, warnings). Used by the status bar.
    pub(crate) fn active_diagnostic_counts(&self, cx: &App) -> (usize, usize) {
        let Some(editor) = self.active_editor() else {
            return (0, 0);
        };
        let Some(path) = editor.read(cx).buffer().path().map(Path::to_path_buf) else {
            return (0, 0);
        };
        let Some(entries) = self.active_session().editor_area.diagnostics.get(&path) else {
            return (0, 0);
        };
        let errors = entries
            .iter()
            .filter(|(_, severity)| *severity == lang::lsp::Severity::Error)
            .count();
        let warnings = entries
            .iter()
            .filter(|(_, severity)| *severity == lang::lsp::Severity::Warning)
            .count();
        (errors, warnings)
    }

    /// Go to definition (F12). Ask rust-analyzer for the definition at the cursor and land on it.
    pub(crate) fn go_to_definition(
        &mut self,
        _: &GoToDefinition,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(handle) = window.window_handle().downcast::<Workspace>() else {
            return;
        };
        let Some(editor) = self.active_editor() else {
            return;
        };
        let info = {
            let view = editor.read(cx);
            view.buffer()
                .path()
                .filter(|path| language_server_for(path).is_some())
                .map(|path| {
                    let (line, character) = view.cursor_lsp_position();
                    (path.to_path_buf(), line, character)
                })
        };
        let Some((path, line, character)) = info else {
            return;
        };
        let Some(lsp) = &self.active_session_mut().editor_area.lsp else {
            return;
        };
        let receiver = lsp.definition(&path, line, character);
        cx.spawn(async move |_workspace, cx| {
            let Ok(Ok(value)) = receiver.await else {
                return;
            };
            if let Some(location) = parse_definition(&value) {
                let _ = handle.update(cx, |workspace, window, cx| {
                    workspace.record_nav_position(cx); // F12 goes into navigation history (return with ⌃-)
                    workspace.jump_to_location(
                        location.path,
                        location.position.line,
                        location.position.character,
                        window,
                        cx,
                    )
                });
            }
        })
        .detach();
    }

    /// Land on a definition: open it if it's in another file and center the target position.
    pub(crate) fn jump_to_location(
        &mut self,
        path: PathBuf,
        line: u32,
        character: u32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let current = self.active_tab_path();
        if current.as_deref() != Some(path.as_path()) {
            // Other file: land on the editor after background loading completes (avoid revealing into a stale buffer).
            self.open_file_then(path, window, cx, move |view, cx| {
                view.reveal_lsp_position(line, character, cx)
            });
        } else if let Some(editor) = self.active_editor() {
            editor.update(cx, |view, cx| view.reveal_lsp_position(line, character, cx));
        }
        cx.notify();
    }

    /// Completion (Ctrl-Space). Fetch candidates at the cursor and show a popup.
    /// Ctrl-Space (manual trigger). Clear the Esc suppression and request.
    pub(crate) fn trigger_completion(
        &mut self,
        _: &TriggerCompletion,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.active_session_mut()
            .editor_area
            .completion_suppressed_word = None;
        self.request_completion(window, cx);
    }

    /// Request completion from LSP and show a popup on the response (shared by manual Ctrl-Space and automatic triggers).
    /// Use a generation number to discard stale responses during rapid typing.
    pub(crate) fn request_completion(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(handle) = window.window_handle().downcast::<Workspace>() else {
            return;
        };
        let Some(editor) = self.active_editor() else {
            return;
        };
        let info = {
            let view = editor.read(cx);
            let position = view.caret_window_position();
            view.buffer()
                .path()
                .filter(|path| language_server_for(path).is_some())
                .map(|path| {
                    let (line, character) = view.cursor_lsp_position();
                    (path.to_path_buf(), line, character, position)
                })
        };
        let Some((path, line, character, position)) = info else {
            return;
        };
        self.active_session_mut().editor_area.completion_generation = self
            .active_session_mut()
            .editor_area
            .completion_generation
            .wrapping_add(1);
        let generation = self.active_session_mut().editor_area.completion_generation;
        let Some(lsp) = &self.active_session_mut().editor_area.lsp else {
            return;
        };
        let receiver = lsp.completion(&path, line, character);
        cx.spawn(async move |_workspace, cx| {
            let Ok(Ok(value)) = receiver.await else {
                return;
            };
            let _ = handle.update(cx, |workspace, window, cx| {
                if workspace
                    .active_session_mut()
                    .editor_area
                    .completion_generation
                    == generation
                {
                    workspace.show_completion(&value, position, window, cx)
                }
            });
        })
        .detach();
    }

    pub(crate) fn show_completion(
        &mut self,
        value: &serde_json::Value,
        position: Option<Point<gpui::Pixels>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let items = parse_completion_items(value);
        if items.is_empty() {
            return;
        }
        // Use the caret **at response time** for the filter prefix and popup position
        // (includes characters typed during the request and the latest painted caret rect). The request-time position is a fallback.
        let (prefix, fresh_position) = self
            .active_editor()
            .map(|editor| {
                let view = editor.read(cx);
                (
                    view.identifier_prefix_at_caret().1,
                    view.caret_window_position(),
                )
            })
            .unwrap_or_default();
        let focus = cx.focus_handle();
        let position = fresh_position
            .or(position)
            .unwrap_or_else(|| point(px(220.), px(180.)));
        let state = CompletionState {
            items,
            prefix,
            selected: 0,
            position,
            focus,
            slash: false,
        };
        // Show nothing if no candidates remain for the response-time prefix.
        if state.filtered().is_empty() {
            return;
        }
        window.focus(&state.focus, cx);
        self.active_session_mut().editor_area.completion = Some(state);
        cx.notify();
    }

    pub(crate) fn close_completion(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self
            .active_session_mut()
            .editor_area
            .completion
            .take()
            .is_none()
        {
            return;
        }
        if let Some(editor) = self.active_editor() {
            let handle = editor.read(cx).focus_handle(cx);
            window.focus(&handle, cx);
        }
        cx.notify();
    }

    pub(crate) fn move_completion_selection(&mut self, delta: isize, cx: &mut Context<Self>) {
        if let Some(state) = self.active_session_mut().editor_area.completion.as_mut() {
            let len = state.filtered().len() as isize;
            if len == 0 {
                return;
            }
            state.selected = (state.selected as isize + delta).rem_euclid(len) as usize;
            cx.notify();
        }
    }

    pub(crate) fn confirm_completion(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let insert = self
            .active_session_mut()
            .editor_area
            .completion
            .as_ref()
            .and_then(|state| {
                let filtered = state.filtered();
                filtered
                    .get(state.selected)
                    .and_then(|&index| state.items.get(index))
                    .map(|item| (item.insert_text.clone(), item.caret, state.slash))
            });
        self.active_session_mut().editor_area.completion = None;
        if let Some(editor) = self.active_editor() {
            let handle = editor.read(cx).focus_handle(cx);
            window.focus(&handle, cx);
            match insert {
                Some((text, caret, true)) => {
                    editor.update(cx, |view, cx| view.apply_slash_command(&text, caret, cx))
                }
                Some((text, _, false)) => {
                    editor.update(cx, |view, cx| view.apply_completion(&text, cx))
                }
                None => {}
            }
        }
        cx.notify();
    }

    /// Slash menu when `/` is typed at the start of a Markdown line (O29). Forms share the completion popup and
    /// are filtered by letters typed afterwards (`/co` → code). Confirming replaces `/word` with the form.
    pub(crate) fn show_slash_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(editor) = self.active_editor() else {
            return;
        };
        let position = editor
            .read(cx)
            .caret_window_position()
            .unwrap_or_else(|| point(px(220.), px(180.)));
        let items = MARKDOWN_SLASH_COMMANDS
            .iter()
            .map(|command| CompletionItem {
                label: SharedString::new_static(command.name),
                insert_text: command.text.to_string(),
                detail: Some(SharedString::from(i18n::t!(command.description))),
                kind: SharedString::new_static("md"),
                caret: command.caret,
            })
            .collect();
        let state = CompletionState {
            items,
            prefix: String::new(),
            selected: 0,
            position,
            focus: cx.focus_handle(),
            slash: true,
        };
        window.focus(&state.focus, cx);
        self.active_session_mut().editor_area.completion = Some(state);
        cx.notify();
    }

    pub(crate) fn on_completion_key_down(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event.keystroke.key.as_str() {
            "escape" => {
                // Esc = don't auto-show again while continuing the same word (remember the word-start offset).
                self.active_session_mut()
                    .editor_area
                    .completion_suppressed_word = self
                    .active_editor()
                    .map(|editor| editor.read(cx).identifier_prefix_at_caret().0);
                self.close_completion(window, cx);
            }
            "up" => self.move_completion_selection(-1, cx),
            "down" => self.move_completion_selection(1, cx),
            "enter" | "tab" => self.confirm_completion(window, cx),
            "backspace" => {
                // Remove one character from the prefix and reflect it in the editor (close if empty).
                if let Some(editor) = self.active_editor() {
                    editor.update(cx, |view, cx| view.delete_backward_char(cx));
                }
                let emptied = match self.active_session_mut().editor_area.completion.as_mut() {
                    Some(state) if !state.prefix.is_empty() => {
                        state.prefix.pop();
                        state.selected = 0;
                        state.filtered().is_empty()
                    }
                    _ => true,
                };
                if emptied {
                    self.close_completion(window, cx);
                }
                cx.notify();
            }
            _ => {
                // Printable keys are type-through: insert into the editor, then via the Typed event
                // decide whether to keep filtering, trigger anew, or close (on_editor_typed).
                let modifiers = event.keystroke.modifiers;
                let printable = !(modifiers.platform || modifiers.control || modifiers.function);
                let text = event.keystroke.key_char.clone().filter(|text| {
                    printable && !text.is_empty() && !text.chars().any(char::is_control)
                });
                match (text, self.active_editor()) {
                    (Some(text), Some(editor)) => {
                        editor.update(cx, |view, cx| view.insert_text(&text, cx));
                    }
                    // Non-printable keys (modified arrows, ⌘ combos, etc.) close as before and return focus to the editor.
                    _ => self.close_completion(window, cx),
                }
            }
        }
    }

    // ── Formatting (⌥⇧F / on save, M11) ──

    pub(crate) fn format_document(
        &mut self,
        _: &Format,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.request_format(false, window, cx);
    }

    /// Request LSP formatting and apply it. `save_after` = save after applying (the format-on-save path).
    /// If LSP is unavailable or doesn't support it, just save plainly when `save_after` is set.
    pub(crate) fn request_format(
        &mut self,
        save_after: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(handle) = window.window_handle().downcast::<Workspace>() else {
            return;
        };
        let Some(editor) = self.active_editor() else {
            return;
        };
        let formattable = {
            let view = editor.read(cx);
            view.buffer()
                .path()
                .filter(|path| language_server_for(path).is_some())
                .map(Path::to_path_buf)
        };
        let (Some(path), true) = (
            formattable,
            self.active_session_mut().editor_area.lsp_initialized,
        ) else {
            if save_after {
                editor.update(cx, |view, cx| view.save_now(cx));
            }
            return;
        };
        let Some(lsp) = &self.active_session_mut().editor_area.lsp else {
            if save_after {
                editor.update(cx, |view, cx| view.save_now(cx));
            }
            return;
        };
        let tab_size = settings::get(cx).tab_size as u32;
        let receiver = lsp.formatting(&path, tab_size);
        cx.spawn(async move |_workspace, cx| {
            let response = receiver.await;
            let _ = handle.update(cx, |workspace, _window, cx| {
                let Some(editor) = workspace.active_editor() else {
                    return;
                };
                // If the user moved to another file before the response arrives, don't apply it (avoid applying to the wrong file).
                if editor.read(cx).buffer().path() != Some(path.as_path()) {
                    return;
                }
                if let Ok(Ok(value)) = response {
                    let edits = parse_text_edits(&value);
                    if !edits.is_empty() {
                        editor.update(cx, |view, cx| {
                            let byte_edits = edits
                                .iter()
                                .map(|edit| {
                                    (
                                        view.lsp_range_to_bytes(
                                            edit.range.start.line,
                                            edit.range.start.character,
                                            edit.range.end.line,
                                            edit.range.end.character,
                                        ),
                                        edit.new_text.clone(),
                                    )
                                })
                                .collect();
                            view.apply_lsp_edits(byte_edits, cx);
                        });
                    }
                }
                if save_after {
                    editor.update(cx, |view, cx| view.save_now(cx));
                }
            });
        })
        .detach();
    }

    /// ⌘S. If `format_on_save` is enabled, format → save; otherwise save immediately (both write in the background).
    pub(crate) fn save_active(
        &mut self,
        _: &SaveActive,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(editor) = self.active_editor() else {
            return;
        };
        if settings::get(cx).format_on_save {
            self.request_format(true, window, cx);
        } else {
            editor.update(cx, |view, cx| view.save_now(cx));
        }
    }

    // ── Rename (F2, M11) ──

    pub(crate) fn open_rename(&mut self, _: &Rename, window: &mut Window, cx: &mut Context<Self>) {
        let Some(editor) = self.active_editor() else {
            return;
        };
        // Only for LSP-supported files. Initial value is the word under the caret.
        let seed = {
            let view = editor.read(cx);
            if view
                .buffer()
                .path()
                .filter(|path| language_server_for(path).is_some())
                .is_none()
                || !self.active_session_mut().editor_area.lsp_initialized
            {
                return;
            }
            let snapshot = view.buffer().snapshot();
            let head = view
                .buffer()
                .selections()
                .first()
                .map(|s| s.head)
                .unwrap_or(0);
            snapshot
                .word_range_at(head)
                .map(|range| view.buffer().text_range(range))
                .unwrap_or_default()
        };
        if seed.is_empty() {
            return;
        }
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        self.active_session_mut().editor_area.rename_input = Some((seed, focus));
        cx.notify();
    }

    pub(crate) fn close_rename(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self
            .active_session_mut()
            .editor_area
            .rename_input
            .take()
            .is_some()
        {
            if let Some(editor) = self.active_editor() {
                let handle = editor.read(cx).focus_handle(cx);
                window.focus(&handle, cx);
            }
            cx.notify();
        }
    }

    pub(crate) fn on_rename_key_down(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event.keystroke.key.as_str() {
            "escape" => self.close_rename(window, cx),
            "enter" => {
                let new_name = self
                    .active_session_mut()
                    .editor_area
                    .rename_input
                    .as_ref()
                    .map(|(value, _)| value.trim().to_string())
                    .unwrap_or_default();
                self.close_rename(window, cx);
                if !new_name.is_empty() {
                    self.perform_rename(new_name, window, cx);
                }
            }
            "backspace" => {
                if let Some((value, _)) =
                    self.active_session_mut().editor_area.rename_input.as_mut()
                {
                    value.pop();
                    cx.notify();
                }
            }
            _ => {
                let modifiers = event.keystroke.modifiers;
                if modifiers.platform || modifiers.control || modifiers.function {
                    return;
                }
                let Some(text) = &event.keystroke.key_char else {
                    return;
                };
                if text.is_empty() || text.chars().any(char::is_control) {
                    return;
                }
                if let Some((value, _)) =
                    self.active_session_mut().editor_area.rename_input.as_mut()
                {
                    value.push_str(text);
                    cx.notify();
                }
            }
        }
    }

    /// Request a rename from LSP and apply the WorkspaceEdit to all files.
    /// Open tabs are updated in the buffer (left dirty); unopened files are written directly to disk.
    pub(crate) fn perform_rename(
        &mut self,
        new_name: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(editor) = self.active_editor() else {
            return;
        };
        let (path, line, character) = {
            let view = editor.read(cx);
            let Some(path) = view.buffer().path().map(Path::to_path_buf) else {
                return;
            };
            let (line, character) = view.cursor_lsp_position();
            (path, line, character)
        };
        let Some(lsp) = &self.active_session_mut().editor_area.lsp else {
            return;
        };
        let Some(handle) = window.window_handle().downcast::<Workspace>() else {
            return;
        };
        let receiver = lsp.rename(&path, line, character, &new_name);
        cx.spawn(async move |_workspace, cx| {
            let Ok(Ok(value)) = receiver.await else {
                return;
            };
            let _ = handle.update(cx, |workspace, _window, cx| {
                workspace.apply_workspace_edit(&value, cx);
            });
        })
        .detach();
    }

    /// Common path for applying a WorkspaceEdit (rename / code actions, M11).
    pub(crate) fn apply_workspace_edit(
        &mut self,
        value: &serde_json::Value,
        cx: &mut Context<Self>,
    ) {
        let by_file = parse_workspace_edit(value);
        if by_file.is_empty() {
            return;
        }
        let mut buffers = 0usize;
        // Collect unopened files here and write them all at once in the background at the end (see below).
        let mut on_disk: Vec<(PathBuf, Vec<lang::lsp::TextEdit>)> = Vec::new();
        for file_edits in by_file {
            let path = file_edits.path;
            let edits = file_edits.edits;
            if let Some(editor) = self
                .active_session_mut()
                .editor_area
                .tabs
                .iter()
                .find(|tab| tab.path == path)
                .and_then(|tab| tab.editor().cloned())
            {
                editor.update(cx, |view, cx| {
                    let byte_edits = edits
                        .iter()
                        .map(|edit| {
                            (
                                view.lsp_range_to_bytes(
                                    edit.range.start.line,
                                    edit.range.start.character,
                                    edit.range.end.line,
                                    edit.range.end.character,
                                ),
                                edit.new_text.clone(),
                            )
                        })
                        .collect();
                    view.apply_lsp_edits(byte_edits, cx);
                });
                buffers += 1;
                continue;
            }
            // Unopened: write directly to disk (read → apply → write). The count grows by the number of rename targets,
            // so it's two round trips (read + write) per file.
            on_disk.push((path, edits));
        }
        if on_disk.is_empty() {
            eprintln!("rename: buffers {buffers}, disk 0, failures 0");
            self.refresh_git_status(cx);
            cx.notify();
            return;
        }
        let Some(worktree) = self.active_worktree() else {
            return;
        };
        let host = worktree.host().clone();
        cx.spawn(async move |workspace, cx| {
            let (disk_files, failed) = cx
                .background_executor()
                .spawn(async move {
                    let mut disk_files = 0usize;
                    let mut failed = 0usize;
                    for (path, edits) in on_disk {
                        match host.read_file(&path) {
                            Ok(content) => match String::from_utf8(content.bytes) {
                                Ok(text) => {
                                    let updated = apply_text_edits_to_string(&text, &edits);
                                    match host.write_file(
                                        &path,
                                        updated.as_bytes(),
                                        host::WriteCondition::Matches(content.revision),
                                    ) {
                                        Ok(_) => disk_files += 1,
                                        Err(error) => {
                                            failed += 1;
                                            eprintln!(
                                                "failed to write rename {}: {error:#}",
                                                path.display()
                                            );
                                        }
                                    }
                                }
                                Err(_) => failed += 1,
                            },
                            Err(error) => {
                                failed += 1;
                                eprintln!(
                                    "failed to read for rename {}: {error:#}",
                                    path.display()
                                );
                            }
                        }
                    }
                    (disk_files, failed)
                })
                .await;
            eprintln!("rename: buffers {buffers}, disk {disk_files}, failures {failed}");
            let _ = workspace.update(cx, |workspace, cx| {
                workspace.refresh_git_status(cx);
                cx.notify();
            });
        })
        .detach();
    }

    /// F2 mini input (near the caret would need coordinates, so v1 places it at the top center, like ⌃G).
    pub(crate) fn render_rename_input(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let (value, focus) = self.active_session().editor_area.rename_input.as_ref()?;
        let theme = self.theme.clone();
        let accent = self.accent();
        let display: SharedString = SharedString::from(value.clone());
        Some(
            div()
                .absolute()
                .top(px(96.))
                .left_0()
                .w_full()
                .flex()
                .justify_center()
                .child(
                    div()
                        .w(px(320.))
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .h(px(30.))
                        .px(px(10.))
                        .bg(theme.bg2)
                        .border_1()
                        .border_color(accent)
                        .rounded(px(8.))
                        .shadow(vec![gpui::BoxShadow::new(
                            px(0.),
                            px(6.),
                            gpui::hsla(0., 0., 0., 0.4),
                        )
                        .blur_radius(px(16.))])
                        .track_focus(focus)
                        .on_key_down(cx.listener(Self::on_rename_key_down))
                        .text_size(px(12.5))
                        .text_color(theme.fg0)
                        .child(
                            div()
                                .flex_none()
                                .text_size(px(11.))
                                .text_color(theme.fg2)
                                .child(SharedString::from(i18n::t!("rename.label"))),
                        )
                        .child(
                            div()
                                .flex_1()
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .child(display),
                        )
                        .child(div().flex_none().w(px(1.5)).h(px(14.)).bg(accent)),
                )
                .into_any_element(),
        )
    }

    // ── ⌘I inline edit (M12-8) ──

    // ⌘I: open an inline edit for the selection (or the current line if nothing is selected).
    // Selection + instruction → rewrite with `claude -p` → in-place diff → accept/reject (the shortest path, no chat).
    // With focus in a terminal, the same flow becomes "natural language → command generation".
}

#[cfg(test)]
mod tests {
    use super::*;

    #[gpui::test]
    fn a_slash_at_the_start_of_a_markdown_line_offers_block_shapes(cx: &mut gpui::TestAppContext) {
        let root = std::env::temp_dir().join(format!("mycoder_slash_menu_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("notes.md"), "").unwrap();
        std::fs::write(root.join("main.rs"), "").unwrap();
        let settings_path = root.join("settings.json");
        std::fs::write(
            &settings_path,
            r#"{"onboarded":true,"agent_prewarm":false}"#,
        )
        .unwrap();
        cx.update(|cx| settings::init(Some(settings_path), None, cx));
        let (workspace, cx) = cx.add_window_view(|_window, cx| {
            Workspace::new(vec![root.clone()], Theme::dark(), None, cx)
        });
        workspace.update_in(cx, |workspace, window, cx| {
            for session in workspace.project_sessions.sessions_mut() {
                session._watch = None;
                session._watch_pump = None;
            }
            workspace.open_file(root.join("notes.md"), window, cx);
        });
        cx.run_until_parked();
        let type_text = |text: &'static str, cx: &mut gpui::VisualTestContext| {
            workspace.update_in(cx, |workspace, _window, cx| {
                let editor = workspace.active_editor().expect("editor");
                editor.update(cx, |view, cx| view.insert_text(text, cx));
            });
            cx.run_until_parked();
        };

        type_text("/", cx);
        workspace.update_in(cx, |workspace, _window, _cx| {
            let state = workspace
                .active_session_mut()
                .editor_area
                .completion
                .as_ref()
                .expect("slash menu");
            assert!(state.slash);
            assert_eq!(state.filtered().len(), MARKDOWN_SLASH_COMMANDS.len());
        });
        // One keystroke at a time (the popup filters after each character).
        type_text("c", cx);
        type_text("o", cx);
        workspace.update_in(cx, |workspace, window, cx| {
            let state = workspace
                .active_session_mut()
                .editor_area
                .completion
                .as_ref()
                .expect("stays open while filtering");
            let names: Vec<_> = state
                .filtered()
                .into_iter()
                .map(|index| state.items[index].label.to_string())
                .collect();
            assert_eq!(names, vec!["code".to_string()]);
            workspace.confirm_completion(window, cx);
            let editor = workspace.active_editor().expect("editor");
            let view = editor.read(cx);
            assert_eq!(
                view.buffer().text(),
                "```\n```",
                "`/co` becomes a code fence"
            );
            assert_eq!(
                view.buffer().selections()[0].head,
                3,
                "a place to type a language name"
            );
        });

        // Don't show it for `/` in the middle of a line (paths, dates), or outside Markdown.
        type_text("rust\nsee a", cx);
        type_text("/", cx);
        workspace.update_in(cx, |workspace, window, cx| {
            assert!(
                workspace
                    .active_session_mut()
                    .editor_area
                    .completion
                    .is_none(),
                "mid-line"
            );
            workspace.open_file(root.join("main.rs"), window, cx);
        });
        cx.run_until_parked();
        type_text("/", cx);
        workspace.update_in(cx, |workspace, _window, _cx| {
            assert!(
                workspace
                    .active_session_mut()
                    .editor_area
                    .completion
                    .is_none(),
                "Markdown only"
            );
        });
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Stop language servers on shutdown (`stop_language_servers`). Tests don't start a real rust-analyzer;
    /// they use an `sh` that writes its own pid and lingers as a stand-in (`ensure_lsp`).
    #[cfg(unix)]
    #[gpui::test]
    fn quitting_stops_language_servers(cx: &mut gpui::TestAppContext) {
        let root = std::env::temp_dir().join(format!("mycoder_quit_lsp_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let settings_path = root.join("settings.json");
        std::fs::write(
            &settings_path,
            r#"{"onboarded":true,"agent_prewarm":false}"#,
        )
        .unwrap();
        cx.update(|cx| settings::init(Some(settings_path), None, cx));
        let (workspace, cx) = cx.add_window_view(|_window, cx| {
            Workspace::new(vec![root.clone()], Theme::dark(), None, cx)
        });
        let pid_file = root.join("server.pid");
        let script = format!("echo $$ > '{}'; exec sleep 60", pid_file.display());
        let (client, _notifications) =
            lang::lsp::LspClient::new(Path::new("sh"), &["-c", &script], &root).unwrap();
        workspace.update(cx, |workspace, _cx| {
            for session in workspace.project_sessions.sessions_mut() {
                session._watch = None;
                session._watch_pump = None;
            }
            workspace.active_session_mut().editor_area.lsp = Some(client);
        });
        let mut pid = None;
        for _ in 0..500 {
            pid = std::fs::read_to_string(&pid_file)
                .ok()
                .and_then(|text| text.trim().parse::<libc::pid_t>().ok());
            if pid.is_some() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let pid = pid.expect("the language-server stand-in starts");
        // SAFETY: this checks existence without delivering a signal.
        let alive = |pid: libc::pid_t| unsafe { libc::kill(pid, 0) == 0 };
        assert!(alive(pid), "language-server stand-in is running");

        cx.cx.quit();

        let released = workspace.read_with(cx, |workspace, _cx| {
            workspace.active_session().editor_area.lsp.is_none()
        });
        assert!(released, "shutdown didn't release the LspClient");
        assert!(
            !alive(pid),
            "language server (pid {pid}) still running after shutdown"
        );
        let _ = std::fs::remove_dir_all(&root);
    }
}
