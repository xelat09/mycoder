use super::{WorkspaceSymbolKey, WorkspaceSymbolRows};
use crate::workspace::*;
use editor_core::LineUtility;

/// Placeholder row shown while the workspace-symbol server is starting/indexing.
/// It has no matching location, so confirming it is a no-op.
pub(crate) const WORKSPACE_SYMBOLS_PENDING_ID: usize = usize::MAX;

/// Initial workspace-symbol query. jdtls returns nothing for `""`, so it uses `"*"`.
pub(crate) fn workspace_symbol_query(language: Option<&'static str>, typed: &str) -> String {
    if !typed.trim().is_empty() {
        typed.to_string()
    } else if language == Some("java") {
        "*".to_string()
    } else {
        String::new()
    }
}

const WORKSPACE_SYMBOL_CACHE_LIMIT: usize = 32;

/// Whole-file sort guard (⌘. "Sort Lines"): sorting rewrites the entire buffer, so past this
/// size it is refused with a toast instead.
const MAX_SORT_BYTES: usize = 8 * 1024 * 1024;

fn picker_rows(rows: &WorkspaceSymbolRows) -> (Vec<PickerItem>, Vec<(PathBuf, u32, u32)>) {
    let mut items = Vec::with_capacity(rows.len());
    let mut locations = Vec::with_capacity(rows.len());
    for (id, (name, detail, path, line, character)) in rows.iter().enumerate() {
        locations.push((path.clone(), *line, *character));
        items.push(PickerItem::new(id, name.clone()).with_detail(detail.clone()));
    }
    (items, locations)
}

impl Workspace {
    pub(crate) fn open_outline(
        &mut self,
        _: &OutlineSymbols,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(editor) = self.active_editor() else {
            return;
        };
        let items = {
            let view = editor.read(cx);
            let Some(extension) = view
                .buffer()
                .path()
                .and_then(|path| path.extension())
                .and_then(|extension| extension.to_str())
            else {
                return;
            };
            lang::outline(&view.buffer().text(), extension)
        };
        if items.is_empty() {
            return;
        }
        self.active_session_mut().editor_area.picker_symbol_rows =
            items.iter().map(|item| item.row).collect();
        let picker_items = items
            .iter()
            .enumerate()
            .map(|(id, item)| {
                PickerItem::new(id, format!("{} {}", item.kind, item.name))
                    .with_detail(format!("{}", item.row + 1))
            })
            .collect();
        self.open_picker(
            PickerMode::Symbols,
            i18n::t!("symbols.outline"),
            picker_items,
            window,
            cx,
        );
    }

    /// Cmd+T: show workspace symbols in the picker. The picker opens immediately with an
    /// indexing placeholder; results arrive asynchronously and typing re-queries the server.
    pub(crate) fn open_workspace_symbols(
        &mut self,
        _: &WorkspaceSymbols,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let has_server = self
            .active_editor()
            .and_then(|editor| {
                editor
                    .read(cx)
                    .buffer()
                    .path()
                    .map(|path| language_server_for(path).is_some())
            })
            .unwrap_or(false);
        if has_server {
            // Restored and already-open tabs never pass through open_loaded_file, so start here too.
            self.ensure_lsp(cx);
        }
        self.active_session_mut()
            .editor_area
            .workspace_symbol_typed
            .clear();
        self.active_session_mut()
            .editor_area
            .workspace_symbol_retries = 0;
        let ready = self.active_session_mut().editor_area.lsp_initialized
            && self.active_session_mut().editor_area.lsp.is_some();
        self.active_session_mut()
            .editor_area
            .workspace_symbols_pending = has_server && !ready;
        let query = workspace_symbol_query(self.active_session_mut().editor_area.lsp_language, "");
        let key = self.workspace_symbol_key(&query);
        let cached = self
            .active_session_mut()
            .editor_area
            .workspace_symbol_cache
            .get(&key)
            .cloned();
        // Always open the picker: a later Cmd+T must not just refresh a closed picker.
        if let Some(rows) = cached {
            // Previously fetched symbols appear instantly; refresh quietly in the background.
            let (items, locations) = picker_rows(&rows);
            self.active_session_mut()
                .editor_area
                .picker_workspace_symbols = locations;
            self.open_picker(
                PickerMode::WorkspaceSymbols,
                i18n::t!("symbols.workspace"),
                items,
                window,
                cx,
            );
            if ready {
                self.refresh_workspace_symbols(cx, None, true);
            }
            return;
        }
        let label = if !has_server {
            "No language server for this file"
        } else if ready {
            "Loading symbols… (first load can take a few seconds)"
        } else {
            "Indexing symbols…"
        };
        self.open_picker(
            PickerMode::WorkspaceSymbols,
            i18n::t!("symbols.workspace"),
            vec![PickerItem::new(WORKSPACE_SYMBOLS_PENDING_ID, label)],
            window,
            cx,
        );
        if ready {
            self.refresh_workspace_symbols(cx, None, false);
        }
    }

    /// Debounce a typed query and ask the language server for matching symbols.
    pub(crate) fn schedule_workspace_symbol_search(
        &mut self,
        cx: &mut Context<Self>,
        query: String,
    ) {
        if self.active_session_mut().editor_area.workspace_symbol_typed == query {
            return;
        }
        self.active_session_mut().editor_area.workspace_symbol_typed = query.clone();
        let key = self.workspace_symbol_key(&query);
        if let Some(rows) = self
            .active_session_mut()
            .editor_area
            .workspace_symbol_cache
            .get(&key)
            .cloned()
        {
            self.show_workspace_symbol_rows(&rows, cx);
            return;
        }
        if !self.active_session_mut().editor_area.lsp_initialized
            || self.active_session_mut().editor_area.lsp.is_none()
        {
            return;
        }
        self.active_session_mut()
            .editor_area
            .workspace_symbol_timer_gen = self
            .active_session_mut()
            .editor_area
            .workspace_symbol_timer_gen
            .wrapping_add(1);
        let generation = self
            .active_session_mut()
            .editor_area
            .workspace_symbol_timer_gen;
        cx.spawn(async move |workspace, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(300))
                .await;
            let _ = workspace.update(cx, |workspace, cx| {
                if workspace
                    .active_session_mut()
                    .editor_area
                    .workspace_symbol_timer_gen
                    == generation
                {
                    workspace.refresh_workspace_symbols(cx, Some(query.as_str()), false);
                }
            });
            cx.refresh();
        })
        .detach();
    }

    /// Request workspace symbols. Only one request is in flight; newer queries are coalesced.
    /// `silent` refreshes cached rows without showing a loading placeholder.
    pub(crate) fn refresh_workspace_symbols(
        &mut self,
        cx: &mut Context<Self>,
        typed: Option<&str>,
        silent: bool,
    ) {
        if self
            .active_session_mut()
            .editor_area
            .workspace_symbol_in_flight
        {
            self.active_session_mut()
                .editor_area
                .workspace_symbol_queued = Some((typed.unwrap_or_default().to_string(), silent));
            return;
        }
        let query = typed
            .filter(|text| !text.trim().is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| {
                workspace_symbol_query(self.active_session_mut().editor_area.lsp_language, "")
            });
        if typed.is_some() {
            self.active_session_mut()
                .editor_area
                .workspace_symbol_retries = 0;
        }
        self.active_session_mut()
            .editor_area
            .workspace_symbol_search_gen = self
            .active_session_mut()
            .editor_area
            .workspace_symbol_search_gen
            .wrapping_add(1);
        let generation = self
            .active_session_mut()
            .editor_area
            .workspace_symbol_search_gen;
        let Some(lsp) = &self.active_session_mut().editor_area.lsp else {
            return;
        };
        let receiver = lsp.workspace_symbols(&query);
        self.active_session_mut()
            .editor_area
            .workspace_symbol_in_flight = true;
        cx.spawn(async move |workspace, cx| {
            let outcome = receiver.await;
            let _ = workspace.update(cx, |workspace, cx| {
                workspace
                    .active_session_mut()
                    .editor_area
                    .workspace_symbol_in_flight = false;
                if let Ok(Ok(value)) = outcome {
                    workspace.apply_workspace_symbols(value, &query, generation, silent, cx);
                }
                if let Some((next, next_silent)) = workspace
                    .active_session_mut()
                    .editor_area
                    .workspace_symbol_queued
                    .take()
                {
                    workspace.refresh_workspace_symbols(cx, Some(next.as_str()), next_silent);
                }
            });
            cx.refresh();
        })
        .detach();
    }

    fn workspace_symbol_key(&self, query: &str) -> WorkspaceSymbolKey {
        let root = self
            .active_session()
            .editor_area
            .lsp_root
            .clone()
            .or_else(|| {
                self.active_worktree()
                    .map(|worktree| worktree.root().to_path_buf())
            })
            .unwrap_or_default();
        (
            root,
            self.active_session().editor_area.lsp_language.unwrap_or(""),
            query.to_string(),
        )
    }

    fn show_workspace_symbol_rows(&mut self, rows: &WorkspaceSymbolRows, cx: &mut Context<Self>) {
        let (items, locations) = picker_rows(rows);
        self.active_session_mut()
            .editor_area
            .picker_workspace_symbols = locations;
        if self.overlays.picker_mode == PickerMode::WorkspaceSymbols {
            if let Some(picker) = self.overlays.picker.clone() {
                picker.update(cx, |picker, cx| picker.set_items(items, cx));
            }
        }
    }

    pub(crate) fn apply_workspace_symbols(
        &mut self,
        value: serde_json::Value,
        query: &str,
        generation: u64,
        silent: bool,
        cx: &mut Context<Self>,
    ) {
        if self
            .active_session_mut()
            .editor_area
            .workspace_symbol_search_gen
            != generation
        {
            return;
        }
        let Some(array) = value.as_array() else {
            return;
        };
        let mut rows: WorkspaceSymbolRows = Vec::new();
        for symbol in array.iter().take(200) {
            let Some(name) = symbol.get("name").and_then(|name| name.as_str()) else {
                continue;
            };
            let Some(uri) = symbol.pointer("/location/uri").and_then(|uri| uri.as_str()) else {
                continue;
            };
            let Some(path) = lang::lsp::uri_to_path(uri) else {
                continue;
            };
            let line = symbol
                .pointer("/location/range/start/line")
                .and_then(|value| value.as_u64())
                .unwrap_or(0) as u32;
            let character = symbol
                .pointer("/location/range/start/character")
                .and_then(|value| value.as_u64())
                .unwrap_or(0) as u32;
            let container = symbol
                .get("containerName")
                .and_then(|value| value.as_str())
                .unwrap_or("");
            let file = path
                .file_name()
                .map(|name| name.to_string_lossy().to_string())
                .unwrap_or_default();
            let detail = if container.is_empty() {
                file
            } else {
                format!("{container} — {file}")
            };
            rows.push((name.to_string(), detail, path, line, character));
        }
        if rows.is_empty() {
            // A silent refresh must never wipe rows already shown from the cache.
            if silent
                || self
                    .active_session_mut()
                    .editor_area
                    .workspace_symbol_retries
                    >= 3
            {
                return;
            }
            self.active_session_mut()
                .editor_area
                .workspace_symbol_retries += 1;
            if self.overlays.picker_mode == PickerMode::WorkspaceSymbols {
                if let Some(picker) = self.overlays.picker.clone() {
                    picker.update(cx, |picker, cx| {
                        picker.set_items(
                            vec![PickerItem::new(
                                WORKSPACE_SYMBOLS_PENDING_ID,
                                "No symbols yet — still indexing?",
                            )],
                            cx,
                        )
                    });
                }
            }
            if query
                == workspace_symbol_query(self.active_session_mut().editor_area.lsp_language, "")
            {
                let generation = self
                    .active_session_mut()
                    .editor_area
                    .workspace_symbol_search_gen;
                cx.spawn(async move |workspace, cx| {
                    cx.background_executor()
                        .timer(std::time::Duration::from_secs(2))
                        .await;
                    let _ = workspace.update(cx, |workspace, cx| {
                        if workspace
                            .active_session_mut()
                            .editor_area
                            .workspace_symbol_search_gen
                            == generation
                            && workspace.overlays.picker_mode == PickerMode::WorkspaceSymbols
                        {
                            workspace.refresh_workspace_symbols(cx, None, false);
                        }
                    });
                    cx.refresh();
                })
                .detach();
            }
            return;
        }
        self.active_session_mut()
            .editor_area
            .workspace_symbol_retries = 0;
        if self
            .active_session_mut()
            .editor_area
            .workspace_symbol_cache
            .len()
            >= WORKSPACE_SYMBOL_CACHE_LIMIT
        {
            if let Some(key) = self
                .active_session_mut()
                .editor_area
                .workspace_symbol_cache
                .keys()
                .next()
                .cloned()
            {
                self.active_session_mut()
                    .editor_area
                    .workspace_symbol_cache
                    .remove(&key);
            }
        }
        let key = self.workspace_symbol_key(query);
        self.active_session_mut()
            .editor_area
            .workspace_symbol_cache
            .insert(key, rows.clone());
        self.show_workspace_symbol_rows(&rows, cx);
    }

    // ── Diagnostics list + F8 (M11) ──

    /// F8/⇧F8: Move to the next/previous diagnostic line in the active file.
    pub(crate) fn step_diagnostic(&mut self, delta: isize, cx: &mut Context<Self>) {
        let Some(editor) = self.active_editor() else {
            return;
        };
        let Some(path) = self.active_tab_path() else {
            return;
        };
        let Some(entries) = self.active_session_mut().editor_area.diagnostics.get(&path) else {
            return;
        };
        let mut rows: Vec<u32> = entries.iter().map(|(line, _)| *line).collect();
        rows.sort_unstable();
        rows.dedup();
        if rows.is_empty() {
            return;
        }
        let current_row = {
            let view = editor.read(cx);
            let head = view
                .buffer()
                .selections()
                .first()
                .map(|s| s.head)
                .unwrap_or(0);
            view.buffer().snapshot().byte_to_point(head).row as u32
        };
        let target = if delta > 0 {
            rows.iter()
                .copied()
                .find(|row| *row > current_row)
                .unwrap_or(rows[0])
        } else {
            rows.iter()
                .rev()
                .copied()
                .find(|row| *row < current_row)
                .unwrap_or(*rows.last().unwrap())
        };
        editor.update(cx, |view, cx| view.reveal_position(target as usize, 0, cx));
    }

    pub(crate) fn next_diagnostic(
        &mut self,
        _: &NextDiagnostic,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.step_diagnostic(1, cx);
    }

    pub(crate) fn prev_diagnostic(
        &mut self,
        _: &PrevDiagnostic,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.step_diagnostic(-1, cx);
    }

    /// Clicking ✗▲ in the status bar: list diagnostics from all files in the search panel UI (the message is the preview line).
    pub(crate) fn open_diagnostics_panel(
        &mut self,
        _: &DiagnosticsPanel,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut results: Vec<search::FileMatch> = Vec::new();
        let mut files: Vec<&PathBuf> = self
            .active_session()
            .editor_area
            .raw_diagnostics
            .keys()
            .collect();
        files.sort();
        for path in files {
            let Some(array) = self
                .active_session()
                .editor_area
                .raw_diagnostics
                .get(path)
                .and_then(|value| value.as_array())
            else {
                continue;
            };
            let mut matches: Vec<search::Match> = array
                .iter()
                .filter_map(|diagnostic| {
                    let line = diagnostic.pointer("/range/start/line")?.as_u64()? as usize;
                    let message = diagnostic.get("message")?.as_str()?;
                    let severity = diagnostic
                        .get("severity")
                        .and_then(|value| value.as_u64())
                        .unwrap_or(1);
                    let icon = if severity == 1 { "✗" } else { "▲" };
                    Some(search::Match {
                        line,
                        column: 0,
                        byte_range: 0..0,
                        line_text: format!("{icon} {}", message.lines().next().unwrap_or("")),
                    })
                })
                .collect();
            if matches.is_empty() {
                continue;
            }
            matches.sort_by_key(|found| found.line);
            results.push(search::FileMatch {
                path: path.clone(),
                matches,
            });
        }
        if results.is_empty() {
            return;
        }
        let query = i18n::t!("diagnostics.title");
        self.show_search_results(query, results, window, cx);
    }

    /// Run a local (LSP-independent) action: TRANSFORM edits the selection in place, LINES
    /// sorts/utilities the (selected) lines. Also the dispatch target for the quick-tools
    /// launcher's in-place tiles (⌘' / ⌘.).
    pub(crate) fn apply_local_action(
        &mut self,
        action: LocalAction,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(editor) = self.active_editor() else {
            return;
        };
        match action {
            LocalAction::UpperCase | LocalAction::LowerCase => {
                let upper = action == LocalAction::UpperCase;
                let applied = editor.update(cx, |view, cx| {
                    view.transform_selections(
                        |text| {
                            if upper {
                                text.to_uppercase()
                            } else {
                                text.to_lowercase()
                            }
                        },
                        cx,
                    )
                });
                if !applied {
                    self.push_failure_toast(
                        SharedString::from(i18n::t!("tools.toast_no_selection")),
                        None,
                        cx,
                    );
                }
            }
            LocalAction::SortAsc | LocalAction::SortDesc => {
                let descending = action == LocalAction::SortDesc;
                if editor.read(cx).buffer().len_bytes() > MAX_SORT_BYTES {
                    self.push_failure_toast(
                        SharedString::from(i18n::t!("tools.toast_lines_too_large")),
                        None,
                        cx,
                    );
                    return;
                }
                editor.update(cx, |view, cx| {
                    view.sort_lines(descending, cx);
                });
            }
            LocalAction::DedupeLines
            | LocalAction::ReverseLines
            | LocalAction::TrimTrailing
            | LocalAction::RemoveBlankLines
            | LocalAction::NumberLines => {
                let utility = match action {
                    LocalAction::DedupeLines => LineUtility::Dedupe,
                    LocalAction::ReverseLines => LineUtility::Reverse,
                    LocalAction::TrimTrailing => LineUtility::TrimTrailing,
                    LocalAction::RemoveBlankLines => LineUtility::RemoveBlank,
                    _ => LineUtility::Number,
                };
                // A caret (no selection) maps the whole file — same guard as sort.
                let has_selection = editor
                    .read(cx)
                    .buffer()
                    .selections()
                    .iter()
                    .any(|selection| !selection.is_empty());
                if !has_selection && editor.read(cx).buffer().len_bytes() > MAX_SORT_BYTES {
                    self.push_failure_toast(
                        SharedString::from(i18n::t!("tools.toast_lines_too_large")),
                        None,
                        cx,
                    );
                    return;
                }
                editor.update(cx, |view, cx| {
                    view.transform_lines(utility, cx);
                });
            }
        }
    }

    /// Apply an LSP code action. If there is no edit, resolve it with `codeAction/resolve`
    /// first (rust-analyzer resolves lazily).
    pub(crate) fn apply_lsp_code_action(
        &mut self,
        action: serde_json::Value,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(edit) = action.get("edit").filter(|edit| !edit.is_null()) {
            let edit = edit.clone();
            self.apply_workspace_edit(&edit, cx);
            return;
        }
        // Edits resolved lazily (common with rust-analyzer) → resolve before applying.
        let Some(lsp) = &self.active_session_mut().editor_area.lsp else {
            return;
        };
        let Some(handle) = window.window_handle().downcast::<Workspace>() else {
            return;
        };
        let receiver = lsp.resolve_code_action(action);
        cx.spawn(async move |_workspace, cx| {
            let Ok(Ok(resolved)) = receiver.await else {
                return;
            };
            let _ = handle.update(cx, |workspace, _window, cx| {
                if let Some(edit) = resolved.get("edit").filter(|edit| !edit.is_null()) {
                    let edit = edit.clone();
                    workspace.apply_workspace_edit(&edit, cx);
                } else {
                    eprintln!(
                        "code action: no applicable edit (command-only is unsupported in v1)"
                    );
                }
            });
        })
        .detach();
    }

    // ── Find references (⇧F12, M11) ──

    /// Find references and show them in the ⌘⇧F results panel (grouped by file).
    pub(crate) fn find_references(
        &mut self,
        _: &FindReferences,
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
                    let snapshot = view.buffer().snapshot();
                    let head = view
                        .buffer()
                        .selections()
                        .first()
                        .map(|s| s.head)
                        .unwrap_or(0);
                    let word = snapshot
                        .word_range_at(head)
                        .map(|range| view.buffer().text_range(range))
                        .unwrap_or_default();
                    (path.to_path_buf(), line, character, word)
                })
        };
        let (Some((path, line, character, word)), true) =
            (info, self.active_session().editor_area.lsp_initialized)
        else {
            return;
        };
        let Some(lsp) = &self.active_session().editor_area.lsp else {
            return;
        };
        let Some(worktree) = self.active_worktree() else {
            return;
        };
        let host = worktree.host().clone();
        let receiver = lsp.references(&path, line, character);
        cx.spawn(async move |_workspace, cx| {
            let Ok(Ok(value)) = receiver.await else {
                return;
            };
            // Group Location[] by file and read files in the background for preview lines.
            let results = cx
                .background_executor()
                .spawn(async move { locations_to_file_matches(host.as_ref(), &value) })
                .await;
            let _ = handle.update(cx, |workspace, window, cx| {
                let query = i18n::t!("searchpanel.reference_query", "word" => word);
                workspace.show_search_results(query, results, window, cx);
            });
        })
        .detach();
    }

    /// Show hover via a keybinding (⌘K ⌘I). Request at the caret and display right above it.
    pub(crate) fn show_hover_at_caret(
        &mut self,
        _: &ShowHover,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(editor) = self.active_editor() else {
            return;
        };
        let (line, character, anchor) = {
            let view = editor.read(cx);
            let (line, character) = view.cursor_lsp_position();
            (line, character, view.caret_window_position())
        };
        let Some(anchor) = anchor else {
            return;
        };
        self.request_hover(line, character, anchor, window, cx);
    }

    /// Editor hover dwell ([`EditorHoverEvent::Dwell`]) → LSP hover request (M10).
    pub(crate) fn on_editor_hover(
        &mut self,
        editor: &Entity<EditorView>,
        event: &EditorHoverEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (line, character, anchor) = match *event {
            EditorHoverEvent::Dwell {
                line,
                character,
                anchor,
            } => (line, character, anchor),
            EditorHoverEvent::Cancel => {
                self.close_hover(cx);
                return;
            }
        };
        if self.active_editor().as_ref() != Some(editor) {
            return;
        }
        // Do not show hover while the completion popup is open (overlap is annoying).
        if self.active_session_mut().editor_area.completion.is_some() {
            return;
        }
        self.request_hover(line, character, anchor, window, cx);
    }

    /// Request hover from LSP and show a popup on response (shared by dwell / ⌘K ⌘I).
    pub(crate) fn request_hover(
        &mut self,
        line: u32,
        character: u32,
        anchor: Point<gpui::Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(handle) = window.window_handle().downcast::<Workspace>() else {
            return;
        };
        let Some(editor) = self.active_editor() else {
            return;
        };
        let path = {
            let view = editor.read(cx);
            view.buffer()
                .path()
                .filter(|path| language_server_for(path).is_some())
                .map(Path::to_path_buf)
        };
        let Some(path) = path else {
            return;
        };
        if !self.active_session_mut().editor_area.lsp_initialized {
            return;
        }
        self.active_session_mut().editor_area.hover_generation = self
            .active_session_mut()
            .editor_area
            .hover_generation
            .wrapping_add(1);
        let generation = self.active_session_mut().editor_area.hover_generation;
        let Some(lsp) = &self.active_session_mut().editor_area.lsp else {
            return;
        };
        let receiver = lsp.hover(&path, line, character);
        cx.spawn(async move |_workspace, cx| {
            let Ok(Ok(value)) = receiver.await else {
                return;
            };
            let _ = handle.update(cx, |workspace, _window, cx| {
                if workspace.active_session_mut().editor_area.hover_generation != generation {
                    return;
                }
                let lines = parse_hover_lines(&value);
                if lines.is_empty() {
                    return;
                }
                const MAX_HOVER_LINES: usize = 24;
                let mut lines: Vec<SharedString> = lines
                    .into_iter()
                    .take(MAX_HOVER_LINES + 1)
                    .map(SharedString::from)
                    .collect();
                if lines.len() > MAX_HOVER_LINES {
                    lines.truncate(MAX_HOVER_LINES);
                    lines.push(SharedString::from("…"));
                }
                workspace.active_session_mut().editor_area.hover = Some(HoverState {
                    lines,
                    position: anchor,
                });
                cx.notify();
            });
        })
        .detach();
    }

    // ── File watching (watch infrastructure, M10) ──

    // Start watching the active project's worktree (drop and replace any existing watcher).
    // Coalesce events for 200 ms before applying them.
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn workspace_symbol_queries_use_jdtls_wildcard_only_for_empty_text() {
        assert_eq!(workspace_symbol_query(Some("java"), ""), "*");
        assert_eq!(workspace_symbol_query(Some("java"), "  "), "*");
        assert_eq!(workspace_symbol_query(Some("java"), "Main"), "Main");
        assert_eq!(workspace_symbol_query(Some("rust"), ""), "");
        assert_eq!(workspace_symbol_query(Some("rust"), "foo"), "foo");
    }

    /// Real keystrokes reach the launcher's overlay: ↓/↑ move the selection a row at a
    /// time (three columns) and End jumps to the last tile. This is the keyboard-dispatch
    /// regression test for the gallery (focus + `on_key_down` on the focused path).
    #[gpui::test]
    fn launcher_arrow_keys_move_the_selection(cx: &mut gpui::TestAppContext) {
        let root =
            std::env::temp_dir().join(format!("mycoder_launcher_keys_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let file = root.join("notes.txt");
        std::fs::write(&file, "b\na\n").unwrap();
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
            workspace.open_file_sync(file.clone(), window, cx);
        });
        cx.run_until_parked();
        workspace.update_in(cx, |workspace, window, cx| {
            let editor = workspace.active_editor().expect("editor");
            editor.update(cx, |view, cx| view.select_byte_range(0..1, cx));
            workspace.open_tools_launcher(window, cx);
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        cx.simulate_keystrokes("down");
        workspace.update_in(cx, |workspace, _window, cx| {
            let launcher = workspace.overlays.tools_launcher.as_ref().expect("open");
            assert_eq!(launcher.read(cx).selected_index(), 3, "↓ moves one row");
        });
        cx.simulate_keystrokes("up");
        workspace.update_in(cx, |workspace, _window, cx| {
            let launcher = workspace.overlays.tools_launcher.as_ref().expect("open");
            assert_eq!(launcher.read(cx).selected_index(), 0, "↑ moves back");
        });
        cx.simulate_keystrokes("end");
        workspace.update_in(cx, |workspace, _window, cx| {
            let launcher = workspace.overlays.tools_launcher.as_ref().expect("open");
            assert_eq!(
                launcher.read(cx).selected_index(),
                21,
                "End jumps to the last tile"
            );
        });
        let _ = std::fs::remove_dir_all(&root);
    }

    /// ⌘' opens the unified launcher in any file — no language server for `.txt`, so no LSP
    /// section — and everything happens there: typed filter + Enter open the Base64 modal, a
    /// LINES tile sorts the whole file, and a TRANSFORM tile uppercases the selection in place.
    #[gpui::test]
    fn launcher_open_and_apply_without_lsp(cx: &mut gpui::TestAppContext) {
        let root =
            std::env::temp_dir().join(format!("mycoder_launcher_apply_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let file = root.join("notes.txt");
        std::fs::write(&file, "b\na\n").unwrap();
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
            workspace.open_file_sync(file.clone(), window, cx);
        });
        cx.run_until_parked();

        // Opens with local tiles only: TRANSFORM hidden (no selection), LINES + tools + agent
        // present, and no LSP request pending for a .txt file.
        workspace.update_in(cx, |workspace, window, cx| {
            workspace.open_tools_launcher(window, cx);
            let launcher = workspace
                .overlays
                .tools_launcher
                .as_ref()
                .expect("launcher opens");
            launcher.update(cx, |launcher, _cx| {
                assert!(!launcher.lsp_pending(), "no request for a .txt file");
                let entries = launcher.visible_entries();
                assert_eq!(
                    entries.len(),
                    20,
                    "no UPPERCASE / lowercase without a selection"
                );
                assert!(entries.contains(&LauncherEntry::Action(LocalAction::SortAsc)));
                assert!(entries.contains(&LauncherEntry::Tool(ToolKind::Base64)));
            });
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));

        // Type-to-filter to the Base64 tile and Enter: the modal opens, the launcher closes,
        // and filtering never wrote into the editor.
        for character in "b64".chars() {
            cx.simulate_keystrokes(&character.to_string());
        }
        workspace.update_in(cx, |workspace, _window, cx| {
            let launcher = workspace.overlays.tools_launcher.as_ref().expect("open");
            launcher.update(cx, |launcher, _cx| {
                assert_eq!(launcher.selected_index(), 0, "the Base64 tile is selected");
            });
        });
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        workspace.update_in(cx, |workspace, _window, cx| {
            assert!(
                workspace.overlays.tool_modal.is_some(),
                "the Base64 modal opened"
            );
            assert!(
                workspace.overlays.tools_launcher.is_none(),
                "the launcher closed"
            );
            let editor = workspace.active_editor().expect("editor");
            assert_eq!(editor.read(cx).plain_text(), "b\na\n");
        });

        // A LINES tile sorts the whole file (type "sort", Enter).
        workspace.update_in(cx, |workspace, window, cx| {
            workspace.close_tool_modal(window, cx);
            workspace.open_tools_launcher(window, cx);
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        for character in "sort".chars() {
            cx.simulate_keystrokes(&character.to_string());
        }
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        workspace.update_in(cx, |workspace, _window, cx| {
            let editor = workspace.active_editor().expect("editor");
            assert_eq!(editor.read(cx).plain_text(), "a\nb\n", "sorted A→Z");
        });

        // A TRANSFORM tile edits the selection in place (select "b", type "upper", Enter).
        workspace.update_in(cx, |workspace, window, cx| {
            let editor = workspace.active_editor().expect("editor");
            editor.update(cx, |view, cx| view.select_byte_range(0..1, cx));
            workspace.open_tools_launcher(window, cx);
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        for character in "upper".chars() {
            cx.simulate_keystrokes(&character.to_string());
        }
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        workspace.update_in(cx, |workspace, _window, cx| {
            let editor = workspace.active_editor().expect("editor");
            assert_eq!(
                editor.read(cx).plain_text(),
                "A\nb\n",
                "uppercased in place"
            );
        });
        let _ = std::fs::remove_dir_all(&root);
    }

    /// The launcher is the only code-actions surface now: without an editor tab it still opens
    /// (tools are always applicable), the same call toggles it closed, and real keystrokes
    /// reach its filter.
    #[gpui::test]
    fn launcher_toggles_and_takes_the_typed_keys(cx: &mut gpui::TestAppContext) {
        let root =
            std::env::temp_dir().join(format!("mycoder_launcher_toggle_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let file = root.join("notes.txt");
        std::fs::write(&file, "b\na\n").unwrap();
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
            assert!(workspace.active_editor().is_none(), "no tab opened yet");
            workspace.open_tools_launcher(window, cx);
            assert!(
                workspace.overlays.tools_launcher.is_some(),
                "opens with no editor (tools are copy-only)"
            );
            workspace.open_tools_launcher(window, cx);
            assert!(
                workspace.overlays.tools_launcher.is_none(),
                "the same call toggles it closed"
            );
        });

        // With an editor, real keystrokes reach the launcher's filter (the overlay owns focus).
        workspace.update_in(cx, |workspace, window, cx| {
            workspace.open_file_sync(file.clone(), window, cx);
            workspace.open_tools_launcher(window, cx);
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        cx.simulate_keystrokes("j");
        workspace.update_in(cx, |workspace, _window, cx| {
            let launcher = workspace.overlays.tools_launcher.as_ref().expect("open");
            launcher.update(cx, |launcher, _cx| {
                assert_eq!(launcher.query_text(), "j", "typed keys reach the filter");
            });
        });
        let _ = std::fs::remove_dir_all(&root);
    }
}
