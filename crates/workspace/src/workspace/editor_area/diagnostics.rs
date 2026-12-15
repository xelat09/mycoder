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

/// Local (LSP-independent) rows of the ⌘. popup, in display order. TRANSFORM rows need a
/// selection, LINES/TOOLS/AGENT rows are always available; a read-only tab hides the
/// buffer-editing sections.
fn local_code_action_rows(has_selection: bool, can_edit: bool) -> Vec<CodeActionRow> {
    let mut rows = Vec::new();
    if can_edit {
        if has_selection {
            rows.push(CodeActionRow::Header("tools.section_transform"));
            rows.push(CodeActionRow::Local(LocalAction::UpperCase));
            rows.push(CodeActionRow::Local(LocalAction::LowerCase));
        }
        rows.push(CodeActionRow::Header("tools.section_lines"));
        rows.push(CodeActionRow::Local(LocalAction::SortAsc));
        rows.push(CodeActionRow::Local(LocalAction::SortDesc));
        rows.push(CodeActionRow::Local(LocalAction::DedupeLines));
        rows.push(CodeActionRow::Local(LocalAction::ReverseLines));
        rows.push(CodeActionRow::Local(LocalAction::TrimTrailing));
        rows.push(CodeActionRow::Local(LocalAction::RemoveBlankLines));
        rows.push(CodeActionRow::Local(LocalAction::NumberLines));
    }
    rows.push(CodeActionRow::Header("tools.section_tools"));
    for kind in [
        ToolKind::Base64,
        ToolKind::Url,
        ToolKind::Jwt,
        ToolKind::Json,
        ToolKind::Regex,
        ToolKind::Timestamp,
        ToolKind::Uuid,
        ToolKind::Convert,
        ToolKind::Converters,
        ToolKind::Cron,
    ] {
        rows.push(CodeActionRow::Local(LocalAction::Tool(kind)));
    }
    // Ask Agent: quote the selection into a thread with a ready-made instruction. Quoting
    // never writes to the buffer, so the rows survive in read-only tabs too.
    rows.push(CodeActionRow::Header("tools.section_agent"));
    for ask in [AgentAsk::Explain, AgentAsk::Tests, AgentAsk::Refactor] {
        rows.push(CodeActionRow::Local(LocalAction::Ask(ask)));
    }
    rows
}

/// Rebuild `state.rows`: the LSP section (when items arrived) on top, then the local rows.
fn rebuild_code_action_rows(state: &mut CodeActionsState) {
    let mut rows = Vec::new();
    if !state.lsp_items.is_empty() {
        rows.push(CodeActionRow::Header("tools.section_lsp"));
        for (title, action) in &state.lsp_items {
            rows.push(CodeActionRow::Lsp {
                title: title.clone(),
                action: action.clone(),
            });
        }
    }
    rows.extend(local_code_action_rows(state.has_selection, state.can_edit));
    state.rows = rows;
}

/// Row indices visible under the current query (headers survive only when their section has a
/// matching row). An empty query shows everything.
fn visible_code_action_rows(state: &CodeActionsState) -> Vec<usize> {
    if state.query.is_empty() {
        return (0..state.rows.len()).collect();
    }
    let query = state.query.to_lowercase();
    let matched: Vec<bool> = state
        .rows
        .iter()
        .map(|row| match row {
            CodeActionRow::Header(_) => false,
            CodeActionRow::Local(action) => {
                let label = i18n::t!(action.label_key()).to_lowercase();
                label.contains(&query)
                    || action
                        .keywords()
                        .iter()
                        .any(|keyword| keyword.contains(&query))
            }
            CodeActionRow::Lsp { title, .. } => title.to_lowercase().contains(&query),
        })
        .collect();
    let mut visible = Vec::new();
    let mut index = 0;
    while index < state.rows.len() {
        if matches!(state.rows[index], CodeActionRow::Header(_)) {
            // Keep the header (followed by its matching rows) only when at least one row of
            // its section matched.
            let mut end = index + 1;
            while end < state.rows.len() && !matches!(state.rows[end], CodeActionRow::Header(_)) {
                end += 1;
            }
            let section: Vec<usize> = (index + 1..end).filter(|&row| matched[row]).collect();
            if !section.is_empty() {
                visible.push(index);
                visible.extend(section);
            }
            index = end;
        } else {
            if matched[index] {
                visible.push(index);
            }
            index += 1;
        }
    }
    visible
}

/// Headers are not selectable; Enter on them is a no-op.
fn code_action_row_selectable(row: &CodeActionRow) -> bool {
    matches!(row, CodeActionRow::Local(_) | CodeActionRow::Lsp { .. })
}

/// Scroll the popup list so `row` is visible. The list's children are the "Checking…" row
/// (while the LSP request is pending) followed by the visible (filtered) rows, so a row's
/// child index is its position among the visible rows plus that offset.
fn scroll_code_action_row_into_view(state: &CodeActionsState, row: usize) {
    if let Some(position) = visible_code_action_rows(state)
        .iter()
        .position(|&visible| visible == row)
    {
        state
            .scroll
            .scroll_to_item(position + usize::from(state.lsp_pending));
    }
}

/// First selectable row among the visible (filtered) rows.
fn first_selectable_visible_row(state: &CodeActionsState) -> Option<usize> {
    visible_code_action_rows(state)
        .into_iter()
        .find(|&row| code_action_row_selectable(&state.rows[row]))
}

/// Merge LSP items into the open popup. LSP rows land on top (quickfixes first), the local
/// rows follow. The selection is anchored to the row the user had selected (row indices shift
/// when LSP rows are inserted); if the user has not interacted yet, it moves to the first LSP
/// row so ⌘.⏎ still applies the top quickfix.
fn merge_code_action_items(
    state: &mut CodeActionsState,
    items: Vec<(SharedString, serde_json::Value)>,
) {
    // Identity of the selected row before the rebuild (LocalAction or LSP title).
    let anchored = state
        .selected
        .and_then(|index| state.rows.get(index))
        .and_then(|row| match row {
            CodeActionRow::Local(action) => Some(CodeActionAnchor::Local(*action)),
            CodeActionRow::Lsp { title, .. } => Some(CodeActionAnchor::Lsp(title.clone())),
            CodeActionRow::Header(_) => None,
        });
    let interacted = state.interacted;
    state.lsp_items = items;
    state.lsp_pending = false;
    rebuild_code_action_rows(state);
    let visible = visible_code_action_rows(state);
    let first_selectable = first_selectable_visible_row(state);
    state.selected = if interacted {
        anchored.and_then(|anchor| {
            (0..state.rows.len()).find(|&index| {
                visible.contains(&index)
                    && match (&state.rows[index], &anchor) {
                        (CodeActionRow::Local(action), CodeActionAnchor::Local(wanted)) => {
                            action == wanted
                        }
                        (CodeActionRow::Lsp { title, .. }, CodeActionAnchor::Lsp(wanted)) => {
                            title == wanted
                        }
                        _ => false,
                    }
            })
        })
    } else {
        first_selectable
    };
    // With no LSP items (an empty response or none at all) and no filter, land on the first
    // local row so Enter has a target.
    if state.selected.is_none() && state.query.is_empty() {
        state.selected = first_selectable_visible_row(state);
    }
    if let Some(selected) = state.selected {
        scroll_code_action_row_into_view(state, selected);
    }
}

/// Stable identity of a popup row (for re-selection across merges).
#[derive(Clone)]
enum CodeActionAnchor {
    Local(LocalAction),
    Lsp(SharedString),
}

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
        // The binding is global (any focus — editor, terminal, agent thread), so ⌘. toggles:
        // while the popup is open the keystroke closes it.
        if self.code_actions.is_some() {
            self.close_code_actions(window, cx);
            return;
        }
        // Popup geometry: anchor below the caret, clamp into the viewport and flip above the
        // caret when the (estimated) list would not fit. Local rows open immediately in any
        // file — LSP actions are merged asynchronously on top of them. Without an editor tab
        // the popup still opens (TOOLS/AGENT rows; the tools need no file) anchored in the
        // upper area.
        let (position, has_selection, can_edit, lsp_info) = match self.active_editor() {
            Some(editor) => {
                let view = editor.read(cx);
                let buffer = view.buffer();
                let position = view
                    .caret_window_position()
                    .unwrap_or_else(|| point(px(220.), px(180.)));
                let lsp_info = buffer
                    .path()
                    .filter(|path| language_server_for(path).is_some())
                    .filter(|_| self.lsp_initialized)
                    .map(|path| {
                        let (line, character) = view.cursor_lsp_position();
                        (path.to_path_buf(), line, character)
                    });
                (
                    position,
                    buffer
                        .selections()
                        .iter()
                        .any(|selection| !selection.is_empty()),
                    !buffer.is_read_only(),
                    lsp_info,
                )
            }
            None => (point(px(220.), px(180.)), false, false, None),
        };
        let debug = std::env::var_os("MYCODER_LSP_DEBUG").is_some();
        // Pass only diagnostics on the same line in the context (to identify the quickfix
        // target).
        let lsp_request = match (lsp_info, self.lsp.as_ref()) {
            (Some((path, line, character)), Some(lsp)) => {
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
                Some(lsp.code_actions(
                    &path,
                    line,
                    character,
                    serde_json::Value::Array(diagnostics),
                ))
            }
            _ => None,
        };
        if debug && lsp_request.is_none() {
            eprintln!("code_actions: no language server for this file (local rows only)");
        }
        let rows = local_code_action_rows(has_selection, can_edit);
        let viewport = window.viewport_size();
        let width = px(440.);
        let mut position = position;
        position.x = position
            .x
            .clamp(px(8.), (viewport.width - width - px(8.)).max(px(8.)));
        // Estimate the rendered height (query row + 26px per row, capped) for the flip.
        let estimated = px(46. + rows.len() as f32 * 26. + 8.).min(px(380.));
        if position.y + estimated + px(12.) > viewport.height {
            position.y = (position.y - estimated - px(6.)).max(px(8.));
        }
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        let mut state = CodeActionsState {
            rows,
            lsp_items: Vec::new(),
            lsp_pending: lsp_request.is_some(),
            has_selection,
            can_edit,
            query: String::new(),
            selected: None,
            interacted: false,
            position,
            scroll: gpui::ScrollHandle::new(),
            scrollbar: ui::ScrollbarState::new(),
            focus,
        };
        // With no LSP request the local rows are final: land on the first selectable row.
        // While the server is asked, nothing is selected yet (an immediate Enter must not
        // sort the file); the merge selects the first LSP row.
        if !state.lsp_pending {
            state.selected = first_selectable_visible_row(&state);
        }
        self.code_actions = Some(state);
        self.code_actions_generation = self.code_actions_generation.wrapping_add(1);
        let generation = self.code_actions_generation;
        let Some(handle) = window.window_handle().downcast::<Workspace>() else {
            cx.notify();
            return;
        };
        let Some(receiver) = lsp_request else {
            cx.notify();
            return;
        };
        cx.spawn(async move |_workspace, cx| {
            let response = receiver.await;
            if std::env::var_os("MYCODER_LSP_DEBUG").is_some() {
                eprintln!("code_actions response: {response:?}");
            }
            let Ok(Ok(value)) = response else {
                // A failed request still clears the "Checking…" row and gives Enter a local
                // target.
                let _ = handle.update(cx, |workspace, _window, cx| {
                    if workspace.code_actions_generation == generation {
                        if let Some(state) = workspace.code_actions.as_mut() {
                            state.lsp_pending = false;
                            if state.selected.is_none() {
                                state.selected = first_selectable_visible_row(state);
                            }
                            cx.notify();
                        }
                    }
                });
                return;
            };
            let _ = handle.update(cx, |workspace, _window, cx| {
                // A newer popup (reopened) owns the state now; drop the late response.
                if workspace.code_actions_generation != generation {
                    return;
                }
                let Some(state) = workspace.code_actions.as_mut() else {
                    return;
                };
                let items: Vec<(SharedString, serde_json::Value)> = value
                    .as_array()
                    .map(|array| {
                        array
                            .iter()
                            .filter_map(|action| {
                                let title = action.get("title")?.as_str()?.to_string();
                                Some((SharedString::from(title), action.clone()))
                            })
                            .take(20)
                            .collect()
                    })
                    .unwrap_or_default();
                // Merge even when empty: it clears `lsp_pending` and gives Enter a local target.
                merge_code_action_items(state, items);
                cx.notify();
            });
        })
        .detach();
        cx.notify();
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

    /// Apply the selected action: local rows run immediately; LSP actions apply their edit
    /// (resolving with `codeAction/resolve` first when the edit is lazy).
    pub(crate) fn confirm_code_action(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // Take the row before closing (closing returns focus to the editor).
        let row = self
            .code_actions
            .as_ref()
            .and_then(|state| state.selected.and_then(|index| state.rows.get(index)))
            .cloned()
            .filter(code_action_row_selectable);
        self.close_code_actions(window, cx);
        match row {
            Some(CodeActionRow::Local(action)) => self.apply_local_action(action, window, cx),
            Some(CodeActionRow::Lsp { action, .. }) => {
                self.apply_lsp_code_action(action, window, cx)
            }
            Some(CodeActionRow::Header(_)) | None => {}
        }
    }

    /// Run a local (LSP-independent) ⌘. row: TRANSFORM edits the selection in place, LINES
    /// sorts/utilities the (selected) lines, TOOLS opens the modal, AGENT quotes into a thread.
    fn apply_local_action(
        &mut self,
        action: LocalAction,
        window: &mut Window,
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
            LocalAction::Tool(kind) => self.open_tool_modal(kind, window, cx),
            LocalAction::Ask(ask) => self.ask_agent_about_selection(ask, window, cx),
        }
    }

    /// Apply an LSP code action. If there is no edit, resolve it with `codeAction/resolve`
    /// first (rust-analyzer resolves lazily).
    fn apply_lsp_code_action(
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
            "up" => self.step_code_action_selection(-1, cx),
            "down" => self.step_code_action_selection(1, cx),
            "enter" => self.confirm_code_action(window, cx),
            // Backspace edits the filter query; with an empty query it closes (like any other
            // unhandled key).
            "backspace" => {
                let popped = self
                    .code_actions
                    .as_mut()
                    .and_then(|state| state.query.pop());
                match popped {
                    Some(_) => {
                        self.reset_code_action_selection(cx);
                        cx.notify();
                    }
                    None => self.close_code_actions(window, cx),
                }
            }
            _ => {
                // Typing filters (like the Picker); key combos with modifiers are not text —
                // they close, preserving the old any-other-key behavior.
                let modifiers = event.keystroke.modifiers;
                let text = event.keystroke.key_char.as_deref();
                let typed = !(modifiers.platform
                    || modifiers.control
                    || modifiers.alt
                    || modifiers.function)
                    && text.is_some_and(|text| {
                        !text.is_empty() && !text.chars().any(char::is_control)
                    });
                if typed {
                    if let Some(text) = text {
                        self.push_code_action_query(text, cx);
                    }
                } else {
                    self.close_code_actions(window, cx);
                }
            }
        }
    }

    /// Append typed text to the filter query.
    fn push_code_action_query(&mut self, text: &str, cx: &mut Context<Self>) {
        if let Some(state) = self.code_actions.as_mut() {
            state.query.push_str(text);
            state.interacted = true;
        }
        self.reset_code_action_selection(cx);
        cx.notify();
    }

    /// After a query change, land on the first visible selectable row.
    fn reset_code_action_selection(&mut self, _cx: &mut Context<Self>) {
        if let Some(state) = self.code_actions.as_mut() {
            state.selected = first_selectable_visible_row(state);
            if let Some(selected) = state.selected {
                scroll_code_action_row_into_view(state, selected);
            }
        }
    }

    /// Move the selection by `delta` selectable rows (wrapping). With nothing selected yet,
    /// Down lands on the first row and Up on the last.
    fn step_code_action_selection(&mut self, delta: i64, cx: &mut Context<Self>) {
        let moved = self.code_actions.as_mut().and_then(|state| {
            let visible = visible_code_action_rows(state);
            let selectable: Vec<usize> = visible
                .into_iter()
                .filter(|&row| code_action_row_selectable(&state.rows[row]))
                .collect();
            let current = state
                .selected
                .and_then(|selected| selectable.iter().position(|&row| row == selected));
            let next = match current {
                Some(position) => {
                    let length = selectable.len() as i64;
                    selectable[((position as i64 + delta).rem_euclid(length)) as usize]
                }
                None if delta > 0 => *selectable.first()?,
                None => *selectable.last()?,
            };
            state.selected = Some(next);
            scroll_code_action_row_into_view(state, next);
            state.interacted = true;
            Some(())
        });
        if moved.is_some() {
            cx.notify();
        }
    }

    /// The ⌘. popup: a filter row, section headers and rows (local actions always, LSP actions
    /// merged on top), scrollable, anchored below (or above) the caret. Looks like completion.
    pub(crate) fn render_code_actions(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
        let state = self.code_actions.as_ref()?;
        let theme = self.theme.clone();
        let accent = self.accent();
        let focus = state.focus.clone();
        let selected = state.selected;
        let query = state.query.clone();
        let lsp_pending = state.lsp_pending;
        let position = state.position;

        // Filter row: query text with an accent caret (placeholder when empty). Typing is
        // handled by the popup's key handler (the popup owns focus, like completion).
        let query_row = div()
            .flex()
            .items_center()
            .gap(px(8.))
            .px(px(8.))
            .py(px(5.))
            .mb(px(2.))
            .border_b_1()
            .border_color(theme.border)
            .child(
                div()
                    .flex_none()
                    .text_size(px(12.))
                    .text_color(theme.fg2)
                    .child("›"),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_size(px(12.))
                    .text_color(if query.is_empty() {
                        theme.fg2
                    } else {
                        theme.fg0
                    })
                    .child(if query.is_empty() {
                        SharedString::from(i18n::t!("code_actions.filter_placeholder"))
                    } else {
                        SharedString::from(query)
                    }),
            )
            .child(div().flex_none().w(px(1.5)).h(px(14.)).bg(accent));

        // Rows: headers (not selectable), local actions (with a right-aligned scope hint),
        // LSP actions. "Checking…" while the LSP response is in flight, "no matches" when the
        // query filters everything out.
        let visible = visible_code_action_rows(state);
        let has_visible_rows = !visible.is_empty();
        let mut rows: Vec<gpui::AnyElement> = Vec::new();
        if lsp_pending {
            rows.push(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .px(px(8.))
                    .py(px(4.))
                    .child(
                        div()
                            .flex_none()
                            .text_size(px(10.))
                            .text_color(theme.fg2)
                            .child("⋯"),
                    )
                    .child(
                        div()
                            .flex_1()
                            .text_size(px(11.5))
                            .text_color(theme.fg2)
                            .child(SharedString::from(i18n::t!("code_actions.checking"))),
                    )
                    .into_any_element(),
            );
        }
        for row in visible {
            match &state.rows[row] {
                CodeActionRow::Header(key) => rows.push(
                    div()
                        .flex()
                        .items_center()
                        .px(px(8.))
                        .pt(px(6.))
                        .pb(px(2.))
                        .text_size(px(10.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.fg2)
                        .child(SharedString::from(i18n::t!(key)))
                        .into_any_element(),
                ),
                CodeActionRow::Local(action) => {
                    let is_selected = selected == Some(row);
                    let hint = action.hint_key();
                    rows.push(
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
                                    .min_w_0()
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .text_size(px(12.))
                                    .text_color(if is_selected { theme.fg0 } else { theme.fg1 })
                                    .child(SharedString::from(i18n::t!(action.label_key()))),
                            )
                            .when_some(hint, |element, key| {
                                element.child(
                                    div()
                                        .flex_none()
                                        .text_size(px(10.))
                                        .text_color(theme.fg2)
                                        .child(SharedString::from(i18n::t!(key))),
                                )
                            })
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |this, _, window, cx| {
                                    if let Some(state) = this.code_actions.as_mut() {
                                        state.selected = Some(row);
                                    }
                                    this.confirm_code_action(window, cx)
                                }),
                            )
                            .into_any_element(),
                    );
                }
                CodeActionRow::Lsp { title, .. } => {
                    let is_selected = selected == Some(row);
                    rows.push(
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
                                    .min_w_0()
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
                                        state.selected = Some(row);
                                    }
                                    this.confirm_code_action(window, cx)
                                }),
                            )
                            .into_any_element(),
                    );
                }
            }
        }
        if !has_visible_rows {
            rows.push(
                div()
                    .px(px(8.))
                    .py(px(6.))
                    .text_size(px(11.5))
                    .text_color(theme.fg2)
                    .child(SharedString::from(i18n::t!("code_actions.no_matches")))
                    .into_any_element(),
            );
        }
        let list = div()
            .flex()
            .flex_col()
            .id("code-actions-list")
            .max_h(px(280.))
            .overflow_y_scroll()
            .track_scroll(&state.scroll)
            .on_scroll(cx.listener(|_, _: &gpui::ScrollEvent, _, cx| cx.notify()))
            .children(rows);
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
                        .left(position.x)
                        .top(position.y + px(2.))
                        .w(px(440.))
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
                        .child(query_row)
                        .child(div().relative().child(list).child(ui::scrollbar(
                            "code-actions-scrollbar",
                            ui::ScrollTarget::Div(state.scroll.clone()),
                            &state.scrollbar,
                            &theme,
                            window,
                        ))),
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

    // ── ⌘. Code Actions (local rows + filtering) ──

    #[test]
    fn local_rows_depend_on_selection_and_read_only() {
        let rows = local_code_action_rows(true, true);
        assert!(rows
            .iter()
            .any(|row| matches!(row, CodeActionRow::Local(LocalAction::UpperCase))));
        assert!(rows
            .iter()
            .any(|row| matches!(row, CodeActionRow::Local(LocalAction::SortAsc))));
        assert_eq!(
            rows.iter()
                .filter(|row| matches!(row, CodeActionRow::Local(LocalAction::Tool(_))))
                .count(),
            10,
            "all ten tools"
        );
        // The five LINES utilities sit between sort and the TOOLS section.
        let utilities = rows
            .iter()
            .filter(|row| {
                matches!(
                    row,
                    CodeActionRow::Local(
                        LocalAction::DedupeLines
                            | LocalAction::ReverseLines
                            | LocalAction::TrimTrailing
                            | LocalAction::RemoveBlankLines
                            | LocalAction::NumberLines
                    )
                )
            })
            .count();
        assert_eq!(utilities, 5, "the five line utilities");
        // Ask Agent closes the menu: three instruction rows, in order, after TOOLS.
        let asks: Vec<AgentAsk> = rows
            .iter()
            .filter_map(|row| match row {
                CodeActionRow::Local(LocalAction::Ask(ask)) => Some(*ask),
                _ => None,
            })
            .collect();
        assert_eq!(
            asks,
            vec![AgentAsk::Explain, AgentAsk::Tests, AgentAsk::Refactor]
        );
        assert!(
            rows.iter()
                .position(|row| matches!(row, CodeActionRow::Header("tools.section_agent")))
                > rows
                    .iter()
                    .position(|row| matches!(row, CodeActionRow::Header("tools.section_tools"))),
            "AGENT is the last section"
        );
        // No selection: the TRANSFORM section is hidden, everything else stays.
        let rows = local_code_action_rows(false, true);
        assert!(!rows
            .iter()
            .any(|row| matches!(row, CodeActionRow::Local(LocalAction::UpperCase))));
        assert!(rows
            .iter()
            .any(|row| matches!(row, CodeActionRow::Local(LocalAction::SortDesc))));
        // Read-only tab: TOOLS and AGENT (quoting never writes to the buffer).
        let rows = local_code_action_rows(true, false);
        assert!(rows.iter().all(|row| match row {
            CodeActionRow::Header(key) =>
                *key == "tools.section_tools" || *key == "tools.section_agent",
            CodeActionRow::Local(LocalAction::Tool(_)) => true,
            CodeActionRow::Local(LocalAction::Ask(_)) => true,
            _ => false,
        }));
    }

    /// A state for filter/merge tests (nothing renders; a plain app focus handle is enough).
    fn test_state(cx: &mut gpui::TestAppContext, has_selection: bool) -> CodeActionsState {
        let focus = cx.update(|cx| cx.focus_handle());
        CodeActionsState {
            rows: local_code_action_rows(has_selection, true),
            lsp_items: Vec::new(),
            lsp_pending: false,
            has_selection,
            can_edit: true,
            query: String::new(),
            selected: None,
            interacted: false,
            position: point(px(10.), px(10.)),
            scroll: gpui::ScrollHandle::new(),
            scrollbar: ui::ScrollbarState::new(),
            focus,
        }
    }

    #[gpui::test]
    fn filtering_matches_labels_keywords_and_drops_empty_sections(cx: &mut gpui::TestAppContext) {
        let mut state = test_state(cx, true);
        let all = visible_code_action_rows(&state);
        assert_eq!(
            all.len(),
            state.rows.len(),
            "an empty query shows everything (headers included)"
        );
        // "b64" is a hidden synonym of the Base64 tool.
        state.query = "b64".to_string();
        let visible = visible_code_action_rows(&state);
        assert_eq!(visible.len(), 2, "header + one row");
        assert!(matches!(
            state.rows[visible[1]],
            CodeActionRow::Local(LocalAction::Tool(ToolKind::Base64))
        ));
        // A query that matches nothing hides the headers too.
        state.query = "zzz".to_string();
        assert!(visible_code_action_rows(&state).is_empty());
    }

    #[gpui::test]
    fn lsp_merge_keeps_selection_anchored_or_lands_on_first_quickfix(
        cx: &mut gpui::TestAppContext,
    ) {
        // The user already moved the selection onto a local row: a late LSP merge must keep
        // that row selected even though LSP rows are inserted on top of it.
        let mut state = test_state(cx, false);
        state.selected = first_selectable_visible_row(&state);
        state.interacted = true;
        let anchored = state.selected.expect("a local row is selected");
        merge_code_action_items(
            &mut state,
            vec![(
                SharedString::from("Extract variable"),
                serde_json::json!({}),
            )],
        );
        assert!(!state.lsp_pending);
        assert_eq!(
            state.selected,
            Some(anchored + 2),
            "header + 1 LSP row inserted"
        );
        assert!(matches!(
            state.rows[anchored + 2],
            CodeActionRow::Local(LocalAction::SortAsc)
        ));

        // Without interaction, the selection moves to the first LSP row (⌘.⏎ = top
        // quickfix).
        let mut state = test_state(cx, false);
        merge_code_action_items(
            &mut state,
            vec![(
                SharedString::from("Extract variable"),
                serde_json::json!({}),
            )],
        );
        let selected = state.selected.expect("an LSP row is selected");
        assert!(matches!(state.rows[selected], CodeActionRow::Lsp { .. }));

        // While the request was pending nothing was selected; an empty response lands on the
        // first local row so Enter has a target.
        let mut state = test_state(cx, false);
        state.lsp_pending = true;
        state.selected = None;
        merge_code_action_items(&mut state, Vec::new());
        assert!(!state.lsp_pending);
        let selected = state.selected.expect("a local row is selected");
        assert!(matches!(
            state.rows[selected],
            CodeActionRow::Local(LocalAction::SortAsc)
        ));
    }

    /// ⌘. opens in any file — no LSP, no language server for `.txt` — with the local rows, and
    /// the rows work: the tool modal opens from the TOOLS section, sort rewrites the whole
    /// file, and the transform edits the selection in place with one undo step.
    #[gpui::test]
    fn code_actions_open_and_apply_without_lsp(cx: &mut gpui::TestAppContext) {
        let root =
            std::env::temp_dir().join(format!("mycoder_code_actions_{}", std::process::id()));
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
            for session in &mut workspace.project_sessions.sessions {
                session._watch = None;
                session._watch_pump = None;
            }
            workspace.open_file_sync(file.clone(), window, cx);
        });
        cx.run_until_parked();

        // Opens with local rows only (no LSP for .txt): TRANSFORM hidden (no selection), LINES
        // and TOOLS present.
        workspace.update_in(cx, |workspace, window, cx| {
            workspace.open_code_actions(&CodeActions, window, cx);
            let state = workspace.code_actions.as_ref().expect("popup opens");
            assert!(!state.lsp_pending, "no request for a .txt file");
            assert!(state
                .rows
                .iter()
                .any(|row| matches!(row, CodeActionRow::Local(LocalAction::SortAsc))));
            assert!(state
                .rows
                .iter()
                .any(|row| matches!(row, CodeActionRow::Local(LocalAction::Tool(_)))));
            assert!(!state
                .rows
                .iter()
                .any(|row| matches!(row, CodeActionRow::Local(LocalAction::UpperCase))));
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));

        // Type-to-filter narrows to the Base64 tool ("b64" synonym) and Enter opens the modal.
        workspace.update_in(cx, |workspace, window, cx| {
            for character in ["b", "6", "4"] {
                let event = key_event(character);
                workspace.on_code_actions_key_down(&event, window, cx);
            }
            let state = workspace.code_actions.as_ref().expect("still open");
            assert_eq!(state.query, "b64", "typing filters");
            assert!(matches!(
                state.rows[state.selected.expect("a row is selected")],
                CodeActionRow::Local(LocalAction::Tool(ToolKind::Base64))
            ));
            workspace.confirm_code_action(window, cx);
        });
        cx.run_until_parked();
        workspace.update_in(cx, |workspace, _window, cx| {
            assert!(
                workspace.overlays.tool_modal.is_some(),
                "the Base64 modal opened"
            );
            // Filtering never wrote into the editor.
            let editor = workspace.active_editor().expect("editor");
            assert_eq!(editor.read(cx).plain_text(), "b\na\n");
        });

        // Sort the whole file through the LINES row (type "sort").
        workspace.update_in(cx, |workspace, window, cx| {
            workspace.close_tool_modal(window, cx);
            workspace.open_code_actions(&CodeActions, window, cx);
            for character in ["s", "o", "r", "t"] {
                let event = key_event(character);
                workspace.on_code_actions_key_down(&event, window, cx);
            }
            let state = workspace.code_actions.as_ref().expect("still open");
            assert!(matches!(
                state.rows[state.selected.expect("a row is selected")],
                CodeActionRow::Local(LocalAction::SortAsc)
            ));
            workspace.confirm_code_action(window, cx);
            let editor = workspace.active_editor().expect("editor");
            assert_eq!(editor.read(cx).plain_text(), "a\nb\n", "sorted A→Z");
        });

        // TRANSFORM rows appear with a selection and edit in place.
        workspace.update_in(cx, |workspace, window, cx| {
            let editor = workspace.active_editor().expect("editor");
            editor.update(cx, |view, cx| view.select_byte_range(0..1, cx));
            workspace.open_code_actions(&CodeActions, window, cx);
            let state = workspace.code_actions.as_ref().expect("popup");
            assert!(state
                .rows
                .iter()
                .any(|row| matches!(row, CodeActionRow::Local(LocalAction::UpperCase))));
            workspace.confirm_code_action(window, cx);
            let editor = workspace.active_editor().expect("editor");
            assert_eq!(
                editor.read(cx).plain_text(),
                "A\nb\n",
                "uppercased in place"
            );
        });

        // A tool modal opens from its row (prefilled with the still-selected "A") and Escape
        // closes it, returning focus to the editor.
        workspace.update_in(cx, |workspace, _window, _cx| {
            workspace.overlays.tool_modal = None;
        });
        workspace.update_in(cx, |workspace, window, cx| {
            workspace.open_tool_modal(ToolKind::Base64, window, cx);
        });
        cx.run_until_parked();
        workspace.update_in(cx, |workspace, _window, _cx| {
            assert!(workspace.overlays.tool_modal.is_some(), "modal opens");
        });
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        workspace.update_in(cx, |workspace, _window, _cx| {
            assert!(
                workspace.overlays.tool_modal.is_none(),
                "Escape closes the modal"
            );
        });
        let _ = std::fs::remove_dir_all(&root);
    }

    /// ⌘. works with any focus: without an editor tab the popup still opens (TOOLS/AGENT rows),
    /// and a second ⌘. closes it (the binding is global now, so it toggles). Moving the
    /// selection with ↓ keeps the selected row in view — the list scrolls to follow.
    #[gpui::test]
    fn code_actions_toggle_and_selection_scrolls_into_view(cx: &mut gpui::TestAppContext) {
        let root = std::env::temp_dir().join(format!(
            "mycoder_code_actions_scroll_{}",
            std::process::id()
        ));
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

        // Without any editor tab the popup still opens — the tools need no file — and the
        // buffer-editing sections are hidden.
        workspace.update_in(cx, |workspace, window, cx| {
            assert!(workspace.active_editor().is_none(), "no tab opened yet");
            workspace.open_code_actions(&CodeActions, window, cx);
            let state = workspace
                .code_actions
                .as_ref()
                .expect("popup opens without an editor tab");
            assert!(!state.can_edit);
            assert!(state
                .rows
                .iter()
                .any(|row| matches!(row, CodeActionRow::Local(LocalAction::Tool(_)))));
            assert!(!state
                .rows
                .iter()
                .any(|row| matches!(row, CodeActionRow::Local(LocalAction::SortAsc))));

            // The binding is global, so ⌘. again closes the popup (toggle).
            workspace.open_code_actions(&CodeActions, window, cx);
            assert!(
                workspace.code_actions.is_none(),
                "a second ⌘. closes the popup"
            );
        });

        // With an editor: the list is taller than its 280px window; ↓ past the bottom edge
        // scrolls the list so the selected row stays visible.
        workspace.update_in(cx, |workspace, window, cx| {
            workspace.open_file_sync(file.clone(), window, cx);
        });
        cx.run_until_parked();
        workspace.update_in(cx, |workspace, window, cx| {
            workspace.open_code_actions(&CodeActions, window, cx);
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let top_before = workspace.read_with(cx, |workspace, _cx| {
            workspace
                .code_actions
                .as_ref()
                .expect("popup")
                .scroll
                .logical_scroll_top()
                .0
        });
        workspace.update(cx, |workspace, cx| {
            for _ in 0..15 {
                workspace.step_code_action_selection(1, cx);
            }
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let top_after = workspace.read_with(cx, |workspace, _cx| {
            workspace
                .code_actions
                .as_ref()
                .expect("popup")
                .scroll
                .logical_scroll_top()
                .0
        });
        assert!(
            top_after > top_before,
            "the list followed the selection (top child {top_before} → {top_after})"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    /// A minimal key event for the popup's key handler ("typing" filter characters).
    fn key_event(key: &str) -> KeyDownEvent {
        KeyDownEvent {
            keystroke: gpui::Keystroke {
                modifiers: gpui::Modifiers::default(),
                key: key.to_string(),
                key_char: Some(key.to_string()),
            },
            is_held: false,
            prefer_character_input: false,
        }
    }
}
