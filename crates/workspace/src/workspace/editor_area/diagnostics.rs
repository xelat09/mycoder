use super::{WorkspaceSymbolKey, WorkspaceSymbolRows};
use crate::workspace::*;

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
        self.picker_symbol_rows = items.iter().map(|item| item.row).collect();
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
        self.workspace_symbol_typed.clear();
        self.workspace_symbol_retries = 0;
        let ready = self.lsp_initialized && self.lsp.is_some();
        self.workspace_symbols_pending = has_server && !ready;
        let query = workspace_symbol_query(self.lsp_language, "");
        let key = self.workspace_symbol_key(&query);
        let cached = self.workspace_symbol_cache.get(&key).cloned();
        // Always open the picker: a later Cmd+T must not just refresh a closed picker.
        if let Some(rows) = cached {
            // Previously fetched symbols appear instantly; refresh quietly in the background.
            let (items, locations) = picker_rows(&rows);
            self.picker_workspace_symbols = locations;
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
        if self.workspace_symbol_typed == query {
            return;
        }
        self.workspace_symbol_typed = query.clone();
        let key = self.workspace_symbol_key(&query);
        if let Some(rows) = self.workspace_symbol_cache.get(&key).cloned() {
            self.show_workspace_symbol_rows(&rows, cx);
            return;
        }
        if !self.lsp_initialized || self.lsp.is_none() {
            return;
        }
        self.workspace_symbol_timer_gen = self.workspace_symbol_timer_gen.wrapping_add(1);
        let generation = self.workspace_symbol_timer_gen;
        cx.spawn(async move |workspace, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(300))
                .await;
            let _ = workspace.update(cx, |workspace, cx| {
                if workspace.workspace_symbol_timer_gen == generation {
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
        if self.workspace_symbol_in_flight {
            self.workspace_symbol_queued = Some((typed.unwrap_or_default().to_string(), silent));
            return;
        }
        let query = typed
            .filter(|text| !text.trim().is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| workspace_symbol_query(self.lsp_language, ""));
        if typed.is_some() {
            self.workspace_symbol_retries = 0;
        }
        self.workspace_symbol_search_gen = self.workspace_symbol_search_gen.wrapping_add(1);
        let generation = self.workspace_symbol_search_gen;
        let Some(lsp) = &self.lsp else {
            return;
        };
        let receiver = lsp.workspace_symbols(&query);
        self.workspace_symbol_in_flight = true;
        cx.spawn(async move |workspace, cx| {
            let outcome = receiver.await;
            let _ = workspace.update(cx, |workspace, cx| {
                workspace.workspace_symbol_in_flight = false;
                if let Ok(Ok(value)) = outcome {
                    workspace.apply_workspace_symbols(value, &query, generation, silent, cx);
                }
                if let Some((next, next_silent)) = workspace.workspace_symbol_queued.take() {
                    workspace.refresh_workspace_symbols(cx, Some(next.as_str()), next_silent);
                }
            });
            cx.refresh();
        })
        .detach();
    }

    fn workspace_symbol_key(&self, query: &str) -> WorkspaceSymbolKey {
        let root = self
            .lsp_root
            .clone()
            .or_else(|| {
                self.active_worktree()
                    .map(|worktree| worktree.root().to_path_buf())
            })
            .unwrap_or_default();
        (root, self.lsp_language.unwrap_or(""), query.to_string())
    }

    fn show_workspace_symbol_rows(&mut self, rows: &WorkspaceSymbolRows, cx: &mut Context<Self>) {
        let (items, locations) = picker_rows(rows);
        self.picker_workspace_symbols = locations;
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
        if self.workspace_symbol_search_gen != generation {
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
            if silent || self.workspace_symbol_retries >= 3 {
                return;
            }
            self.workspace_symbol_retries += 1;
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
            if query == workspace_symbol_query(self.lsp_language, "") {
                let generation = self.workspace_symbol_search_gen;
                cx.spawn(async move |workspace, cx| {
                    cx.background_executor()
                        .timer(std::time::Duration::from_secs(2))
                        .await;
                    let _ = workspace.update(cx, |workspace, cx| {
                        if workspace.workspace_symbol_search_gen == generation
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
        self.workspace_symbol_retries = 0;
        if self.workspace_symbol_cache.len() >= WORKSPACE_SYMBOL_CACHE_LIMIT {
            if let Some(key) = self.workspace_symbol_cache.keys().next().cloned() {
                self.workspace_symbol_cache.remove(&key);
            }
        }
        let key = self.workspace_symbol_key(query);
        self.workspace_symbol_cache.insert(key, rows.clone());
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
        let Some(entries) = self.diagnostics.get(&path) else {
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
        let mut files: Vec<&PathBuf> = self.raw_diagnostics.keys().collect();
        files.sort();
        for path in files {
            let Some(array) = self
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

    // ── Code actions (⌘., M11) ──

    pub(crate) fn open_code_actions(
        &mut self,
        _: &CodeActions,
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
            let position = view.caret_window_position();
            view.buffer()
                .path()
                .filter(|path| language_server_for(path).is_some())
                .map(|path| {
                    let (line, character) = view.cursor_lsp_position();
                    (path.to_path_buf(), line, character, position)
                })
        };
        let debug = std::env::var_os("MYCODER_LSP_DEBUG").is_some();
        let (Some((path, line, character, position)), true) = (info, self.lsp_initialized) else {
            if debug {
                eprintln!("code_actions: LSP not initialized or unsupported file");
            }
            return;
        };
        let Some(lsp) = &self.lsp else {
            if debug {
                eprintln!("code_actions: no LSP client");
            }
            return;
        };
        // Pass only diagnostics on the same line in the context (to identify the quickfix target).
        let diagnostics = self
            .raw_diagnostics
            .get(&path)
            .and_then(|value| value.as_array())
            .map(|array| {
                array
                    .iter()
                    .filter(|diagnostic| {
                        diagnostic
                            .pointer("/range/start/line")
                            .and_then(|v| v.as_u64())
                            .map(|l| l as u32 == line)
                            .unwrap_or(false)
                    })
                    .cloned()
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        let receiver = lsp.code_actions(
            &path,
            line,
            character,
            serde_json::Value::Array(diagnostics),
        );
        cx.spawn(async move |_workspace, cx| {
            let response = receiver.await;
            if std::env::var_os("MYCODER_LSP_DEBUG").is_some() {
                eprintln!("code_actions response: {response:?}");
            }
            let Ok(Ok(value)) = response else {
                return;
            };
            let _ = handle.update(cx, |workspace, window, cx| {
                let Some(array) = value.as_array() else {
                    return;
                };
                let items: Vec<(SharedString, serde_json::Value)> = array
                    .iter()
                    .filter_map(|action| {
                        let title = action.get("title")?.as_str()?.to_string();
                        Some((SharedString::from(title), action.clone()))
                    })
                    .take(20)
                    .collect();
                if items.is_empty() {
                    return;
                }
                let focus = cx.focus_handle();
                window.focus(&focus, cx);
                let position = workspace
                    .active_editor()
                    .and_then(|editor| editor.read(cx).caret_window_position())
                    .or(position)
                    .unwrap_or_else(|| point(px(220.), px(180.)));
                workspace.code_actions = Some(CodeActionsState {
                    items,
                    selected: 0,
                    position,
                    focus,
                });
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn close_code_actions(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.code_actions.take().is_none() {
            return;
        }
        if let Some(editor) = self.active_editor() {
            let handle = editor.read(cx).focus_handle(cx);
            window.focus(&handle, cx);
        }
        cx.notify();
    }

    /// Apply the selected action. If there is no edit, resolve it with codeAction/resolve first.
    pub(crate) fn confirm_code_action(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let action = self
            .code_actions
            .as_ref()
            .and_then(|state| state.items.get(state.selected))
            .map(|(_, action)| action.clone());
        self.close_code_actions(window, cx);
        let Some(action) = action else {
            return;
        };
        if let Some(edit) = action.get("edit").filter(|edit| !edit.is_null()) {
            let edit = edit.clone();
            self.apply_workspace_edit(&edit, cx);
            return;
        }
        // Edits resolved lazily (common with rust-analyzer) → resolve before applying.
        let Some(lsp) = &self.lsp else {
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

    pub(crate) fn on_code_actions_key_down(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event.keystroke.key.as_str() {
            "escape" => self.close_code_actions(window, cx),
            "up" => {
                if let Some(state) = self.code_actions.as_mut() {
                    let len = state.items.len();
                    state.selected = (state.selected + len - 1) % len.max(1);
                    cx.notify();
                }
            }
            "down" => {
                if let Some(state) = self.code_actions.as_mut() {
                    let len = state.items.len().max(1);
                    state.selected = (state.selected + 1) % len;
                    cx.notify();
                }
            }
            "enter" => self.confirm_code_action(window, cx),
            _ => self.close_code_actions(window, cx),
        }
    }

    /// The ⌘. popup (looks like completion, right below the caret).
    pub(crate) fn render_code_actions(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let state = self.code_actions.as_ref()?;
        let theme = self.theme.clone();
        let accent = self.accent();
        let focus = state.focus.clone();
        let selected = state.selected;
        let list = div()
            .flex()
            .flex_col()
            .max_h(px(280.))
            .overflow_hidden()
            .children(state.items.iter().enumerate().map(|(row, (title, _))| {
                let is_selected = row == selected;
                div()
                    .id(("code-action", row))
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .px(px(8.))
                    .py(px(4.))
                    .rounded(px(4.))
                    .cursor_pointer()
                    .when(is_selected, |element| element.bg(accent.alpha(0.16)))
                    .hover(|style| style.bg(theme.bg3))
                    .child(
                        div()
                            .flex_none()
                            .text_size(px(10.))
                            .text_color(accent)
                            .child("✦"),
                    )
                    .child(
                        div()
                            .flex_1()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_size(px(12.))
                            .text_color(if is_selected { theme.fg0 } else { theme.fg1 })
                            .child(title.clone()),
                    )
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, window, cx| {
                            if let Some(state) = this.code_actions.as_mut() {
                                state.selected = row;
                            }
                            this.confirm_code_action(window, cx)
                        }),
                    )
            }));
        Some(
            div()
                .absolute()
                .inset_0()
                .track_focus(&focus)
                .on_key_down(cx.listener(Self::on_code_actions_key_down))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, window, cx| this.close_code_actions(window, cx)),
                )
                .child(
                    div()
                        .absolute()
                        .left(state.position.x)
                        .top(state.position.y + px(2.))
                        .w(px(380.))
                        .bg(theme.bg2)
                        .border_1()
                        .border_color(theme.border)
                        .rounded(px(8.))
                        .p(px(4.))
                        .shadow(vec![gpui::BoxShadow::new(
                            px(0.),
                            px(6.),
                            gpui::hsla(0., 0., 0., 0.4),
                        )
                        .blur_radius(px(16.))])
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .child(list),
                )
                .into_any_element(),
        )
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
        let (Some((path, line, character, word)), true) = (info, self.lsp_initialized) else {
            return;
        };
        let Some(lsp) = &self.lsp else {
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
        if self.completion.is_some() {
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
        if !self.lsp_initialized {
            return;
        }
        self.hover_generation = self.hover_generation.wrapping_add(1);
        let generation = self.hover_generation;
        let Some(lsp) = &self.lsp else {
            return;
        };
        let receiver = lsp.hover(&path, line, character);
        cx.spawn(async move |_workspace, cx| {
            let Ok(Ok(value)) = receiver.await else {
                return;
            };
            let _ = handle.update(cx, |workspace, _window, cx| {
                if workspace.hover_generation != generation {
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
                workspace.hover = Some(HoverState {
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
}
