//! The project Search tab: opening it from the shortcut or the rail, retaining one panel
//! per session, and routing its events (open a match, leave the tab). Explorer's "Search in
//! folder" and the static References / Diagnostics mode land on the same tab.

use crate::workspace::*;

impl Workspace {
    // ── Project search tab (Cmd+Shift+F, M6; a tab since the search rework) ──

    pub(crate) fn search_return_focus(&self, cx: &App) -> FocusHandle {
        self.active_editor()
            .map(|editor| editor.read(cx).focus_handle(cx))
            .unwrap_or_else(|| self.focus_handle.clone())
    }

    /// Index of the session's search tab, if one is open.
    fn search_tab_index(&self) -> Option<usize> {
        self.active_session()
            .editor_area
            .tabs
            .iter()
            .position(|tab| tab.search_panel().is_some())
    }

    /// Whether the active tab of the active session is the search tab (rail icon color).
    pub(crate) fn search_tab_active(&self) -> bool {
        let area = &self.active_session().editor_area;
        area.tabs
            .get(area.active_tab)
            .is_some_and(|tab| tab.search_panel().is_some())
    }

    /// The session's retained search panel, created on first use (`None` without a project).
    /// The entity stays on the session whether the tab is open or not: query, flags, results
    /// and selection survive closing the tab.
    fn retained_search_panel(&mut self, cx: &mut Context<Self>) -> Option<Entity<SearchPanel>> {
        if let Some(panel) = self.active_session().search_panel.clone() {
            return Some(panel);
        }
        let slot = self.active_slot()?;
        let host = slot.worktree.host().clone();
        let root = slot.worktree.root().to_path_buf();
        let theme = self.theme.clone();
        let accent = self.accent();
        let return_focus = self.search_return_focus(cx);
        let panel = cx.new(|cx| SearchPanel::new(host, root, theme, accent, return_focus, cx));
        PanelRegistry::bind_search(&panel, cx);
        // Recent searches live in the local DB (the same handle the agent panel gets).
        if let Some(storage) = self.persistence.storage.clone() {
            panel.update(cx, |panel, cx| panel.set_storage(storage, cx));
        }
        self.active_session_mut().search_panel = Some(panel.clone());
        Some(panel)
    }

    /// First non-empty selection of the active editor, when it is a single line of at most
    /// 200 bytes: the seed for both Ctrl+F and project search.
    pub(crate) fn selected_text(&self, cx: &App) -> Option<String> {
        let editor = self.active_editor()?;
        let view = editor.read(cx);
        view.buffer()
            .selections()
            .first()
            .copied()
            .filter(|selection| !selection.is_empty())
            .map(|selection| view.buffer().text_range(selection.range()))
            .filter(|text| !text.contains('\n') && text.len() <= 200)
    }

    /// Push the search tab at the end of the tab row and make it active (like terminal tabs:
    /// transient, so it never lands in the window session).
    fn push_search_tab(&mut self, panel: Entity<SearchPanel>, cx: &mut Context<Self>) {
        let session = self.active_session_mut();
        session.editor_area.tabs.push(EditorTab {
            path: search_tab_key(),
            content: TabContent::Search(panel),
            transient: true,
            pinned: false,
            preview: false,
        });
        session.editor_area.active_tab = session.editor_area.tabs.len() - 1;
        self.select_surface(SurfaceSelection::Editor);
        self.sync_active_slot();
        self.save_state(cx);
        cx.notify();
    }

    pub(crate) fn open_project_search(
        &mut self,
        _: &ProjectSearch,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Chat has no project to search (same refusal as terminal tabs).
        if self.chat_mode() {
            let color = self.accent();
            self.push_toast(i18n::t!("searchpanel.needs_project").into(), color, cx);
            return;
        }
        // Same preparation as terminal tabs: Settings/Fleet/full-screen step aside.
        self.chrome.show_settings = false;
        self.exit_agent_full_screen(cx);
        self.chrome.fleet_mode = false;
        self.select_surface(SurfaceSelection::Editor);
        self.dismiss_buffer_search(cx);
        self.close_hover(cx);

        let Some(panel) = self.retained_search_panel(cx) else {
            return;
        };
        // Ctrl+Shift+F is the live search: leave a References / Diagnostics result set,
        // keeping its title as the (selected) query.
        if panel.read(cx).static_mode() {
            panel.update(cx, |panel, cx| panel.exit_static_mode(window, cx));
        }
        // Remember where Esc goes back to: the tab active before Search.
        let previous = {
            let area = &self.active_session().editor_area;
            area.tabs
                .get(area.active_tab)
                .filter(|tab| tab.search_panel().is_none())
                .map(|tab| tab.path.clone())
        };
        if let Some(path) = previous {
            self.active_session_mut().search_return_path = Some(path);
        }
        match self.search_tab_index() {
            Some(index) => self.select_tab(index, window, cx),
            None => self.push_search_tab(panel.clone(), cx),
        }
        // Seed from the editor's selection when the field is empty (same rule as Ctrl+F),
        // then adopt the newest search's flags on the first open of this session.
        if panel.read(cx).query_empty() {
            if let Some(seed) = self.selected_text(cx) {
                panel.update(cx, |panel, cx| panel.seed_query(seed, cx));
            }
        }
        panel.update(cx, |panel, cx| panel.prepare_recent(cx));
        panel.update(cx, |panel, cx| panel.restore_last_opened(cx));
        panel.update(cx, |panel, cx| panel.focus_input(window, cx));
        // With a query present, select it: typing replaces it (§4.2).
        if !panel.read(cx).query_empty() {
            window.dispatch_action(Box::new(editor_view::SelectAll), cx);
        }
        cx.notify();
    }

    /// Esc in the search panel: leave the tab for the one that was active before it (or its
    /// neighbour when that one is gone). The tab itself stays open with its results.
    pub(crate) fn return_from_search_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let area = &self.active_session().editor_area;
        let Some(search_index) = area
            .tabs
            .iter()
            .position(|tab| tab.search_panel().is_some())
        else {
            return;
        };
        let remembered = self.active_session().search_return_path.clone();
        let target = remembered
            .and_then(|path| {
                area.tabs
                    .iter()
                    .position(|tab| tab.path == path && tab.search_panel().is_none())
            })
            .or_else(|| {
                search_index
                    .checked_sub(1)
                    .or_else(|| (search_index + 1 < area.tabs.len()).then_some(search_index + 1))
            });
        if let Some(index) = target {
            self.select_tab(index, window, cx);
        }
    }

    /// F3: step to the next project-search result and open it, from anywhere (the Search
    /// tab need not be open: the retained panel keeps the results).
    pub(crate) fn next_search_match(
        &mut self,
        _: &NextSearchMatch,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.step_search_result(1, cx);
    }

    /// Shift+F3: the same step backwards.
    pub(crate) fn prev_search_match(
        &mut self,
        _: &PrevSearchMatch,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.step_search_result(-1, cx);
    }

    fn step_search_result(&mut self, delta: isize, cx: &mut Context<Self>) {
        let Some(panel) = self.active_session().search_panel.clone() else {
            self.toast_no_search_results(cx);
            return;
        };
        if !panel.update(cx, |panel, cx| panel.step_and_open(delta, cx)) {
            self.toast_no_search_results(cx);
        }
    }

    fn toast_no_search_results(&mut self, cx: &mut Context<Self>) {
        let color = self.accent();
        self.push_toast(i18n::t!("searchpanel.no_results_to_step").into(), color, cx);
    }

    /// Dev probe (`MYCODER_SEARCH_PANEL`), debug builds only: open the Search tab through
    /// the real `Ctrl+Shift+F` path, then set the query (empty = the history view).
    #[cfg(debug_assertions)]
    pub(crate) fn probe_search_panel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Ok(query) = std::env::var("MYCODER_SEARCH_PANEL") else {
            return;
        };
        let query = match query.as_str() {
            "1" => "fn".to_string(),
            "history" => String::new(),
            other => other.to_string(),
        };
        let seed_history = std::env::var_os("MYCODER_SEARCH_HISTORY").is_some();
        self.open_project_search(&ProjectSearch, window, cx);
        let Some(panel) = self.active_session().search_panel.clone() else {
            return;
        };
        if seed_history {
            panel.update(cx, |panel, cx| panel.seed_history_probe(cx));
        }
        if !query.is_empty() {
            panel.update(cx, |panel, cx| panel.set_query(query, cx));
        }
    }

    pub(crate) fn on_search_panel_event(
        &mut self,
        panel: Entity<SearchPanel>,
        event: &SearchPanelEvent,
        cx: &mut Context<Self>,
    ) {
        match event {
            SearchPanelEvent::OpenMatch {
                path,
                line,
                column,
                to_side,
            } => {
                // The search tab stays open with its results (the preview tab that opens is
                // replaced by the next result click).
                self.queue_shell_effect(ShellEffect::OpenSearchMatch {
                    path: path.clone(),
                    line: *line,
                    column: *column,
                    to_side: *to_side,
                });
            }
            SearchPanelEvent::Dismissed => {
                self.queue_shell_effect(ShellEffect::LeaveSearchTab);
            }
            // Results arrive on a foreground task; notify the shell view as well so the
            // retained subtree is rebuilt even if the panel's own notify is filtered out
            // by the renderer's tracked-entity bookkeeping.
            SearchPanelEvent::ResultsChanged => {}
            SearchPanelEvent::ApplyReplace { request } => {
                self.apply_search_replace(panel, request.clone(), cx);
            }
        }
        cx.notify();
    }

    pub(crate) fn show_search_results(
        &mut self,
        query: String,
        results: Vec<search::FileMatch>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // The same tab and panel as live search: static mode just swaps what it shows,
        // keeping the history, the storage handle and the selection machinery.
        let Some(panel) = self.retained_search_panel(cx) else {
            return;
        };
        panel.update(cx, |panel, cx| panel.set_results(query, results, cx));
        match self.search_tab_index() {
            Some(index) => self.select_tab(index, window, cx),
            None => self.push_search_tab(panel.clone(), cx),
        }
        panel.update(cx, |panel, cx| panel.focus_input(window, cx));
        cx.notify();
    }

    /// Explorer's "Search in folder" (D18): open the search tab scoped to that folder
    /// (or just replace the scope if it is already open). The scope chip clears it again.
    pub(crate) fn open_folder_search(
        &mut self,
        folder: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.hide_context_menu(cx);
        self.open_project_search(&ProjectSearch, window, cx);
        let Some(panel) = self.active_session_mut().search_panel.clone() else {
            return;
        };
        panel.update(cx, |panel, cx| panel.set_scope(Some(folder), cx));
        panel.update(cx, |panel, cx| panel.focus_input(window, cx));
        cx.notify();
    }
}
