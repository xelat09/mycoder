//! Editor-area tab types: what a tab holds and the drag ghost.

use crate::workspace::*;

use gpui::Role;

/// Tab contents (ARCHITECTURE §3 Pane/Item polymorphism. Four concrete types: editor / image / change review / terminal).
/// Add variants to the enum — revisit traits if an Item other than "display-only tabs that never edit or save" is needed.
pub(crate) enum TabContent {
    Editor {
        editor: Entity<EditorView>,
        /// This tab's buffer-change subscription (redraw + LSP didChange). Held per tab.
        _observation: Subscription,
        /// Committed-input subscription (auto-trigger for completion, M10).
        _input_subscription: Subscription,
        /// Hover-dwell subscription (LSP hover, M10).
        _hover_subscription: Subscription,
        /// Formatted-preview (Markdown) link subscription (URLs open in the browser, files in tabs).
        _link_subscription: Subscription,
        /// Auto-save-on-focus-loss subscription (O26, setting `auto_save`).
        _blur_subscription: Subscription,
    },
    /// Image tab (image preview, FEATURES §2). Excluded from editing, saving, LSP and hot exit.
    Image(Entity<ImageView>),
    /// Change review (a transient tab hosting the session's `ReviewView`; not persisted).
    Review(Entity<ReviewView>),
    /// Terminal tab (O24, `terminal_tabs`). The PTY belongs to the session's `terminal_dock` under the `session` id;
    /// the tab only displays it. Keyed by [`terminal_tabs::terminal_tab_key`]. A transient tab (not kept in the window session).
    Terminal {
        view: Entity<TerminalView>,
        session: u64,
        /// Redraw the tab name when the name changes (shell title or user-given name), not on every output.
        _title: Subscription,
    },
    /// Permanent Agents tab. Hosts the session's `AgentPanel` as-is.
    /// Not part of `self.tabs`; drawn alone at the head of the tab bar (cannot be closed).
    Agent(Entity<AgentPanel>),
    /// Project search tab (Ctrl+Shift+F). One per project session; the `SearchPanel` entity
    /// lives on the session, so query, flags, results and selection survive closing the tab.
    /// A transient tab (not kept in the window session), keyed by `search_tab_key`.
    Search(Entity<search_ui::SearchPanel>),
}

/// Key for the search tab (tab identity). Never collides with a file path.
pub(crate) fn search_tab_key() -> PathBuf {
    PathBuf::from("mycoder-search://panel")
}

/// One tab on a pane (M10 multi-tab). `path` is the key for tab identity and persistence.
pub(crate) struct EditorTab {
    pub(crate) path: PathBuf,
    pub(crate) content: TabContent,
    /// Transient tab (diff tabs etc., M11-9). Excluded from persistence, ⌘⇧T restore and LSP.
    pub(crate) transient: bool,
    /// Pinned (O26). Pinned tabs always gather at the left end of the tab bar and are not closed by bulk-close or ⌘W.
    /// They remain in the window session (`pinned_files`) (`editor_area/pins.rs`).
    pub(crate) pinned: bool,
    /// Preview tab (O26). The next file opened as a preview replaces this tab. Editing,
    /// double-clicking, pinning or reopening normally clears preview status (`editor_area/preview_tabs.rs`).
    pub(crate) preview: bool,
}

impl EditorTab {
    /// [`EditorView`] if this is an editor tab (None for image tabs). Callers for editing/LSP/saving
    /// naturally skip display-only tabs via this Option.
    pub(crate) fn editor(&self) -> Option<&Entity<EditorView>> {
        match &self.content {
            TabContent::Editor { editor, .. } => Some(editor),
            TabContent::Image(_)
            | TabContent::Review(_)
            | TabContent::Terminal { .. }
            | TabContent::Search(_)
            | TabContent::Agent(_) => None,
        }
    }

    /// The [`SearchPanel`] if this is the search tab.
    pub(crate) fn search_panel(&self) -> Option<&Entity<search_ui::SearchPanel>> {
        match &self.content {
            TabContent::Search(panel) => Some(panel),
            TabContent::Editor { .. }
            | TabContent::Image(_)
            | TabContent::Review(_)
            | TabContent::Terminal { .. }
            | TabContent::Agent(_) => None,
        }
    }

    /// The [`TerminalView`] if this is a terminal tab, plus its id in the session's `terminal_dock` (O24).
    pub(crate) fn terminal(&self) -> Option<(&Entity<TerminalView>, u64)> {
        match &self.content {
            TabContent::Terminal { view, session, .. } => Some((view, *session)),
            TabContent::Editor { .. }
            | TabContent::Image(_)
            | TabContent::Review(_)
            | TabContent::Search(_)
            | TabContent::Agent(_) => None,
        }
    }

    /// Whether this is a terminal tab (not a file = exclude from ⌘P recents, path operations and tab restore).
    pub(crate) fn is_terminal(&self) -> bool {
        matches!(self.content, TabContent::Terminal { .. })
    }

    /// Builds the permanent Agents tab. Its path is not a real file but a marker to keep it out of persistence and path operations
    /// (transient, so it does not appear in `open_files` / `pinned_files`).
    /// Kept outside `self.tabs`, so it is naturally excluded from all close, move, pin and persist paths.
    pub(crate) fn agent(panel: Entity<AgentPanel>) -> Self {
        Self {
            path: PathBuf::from("agents://panel"),
            content: TabContent::Agent(panel),
            transient: true,
            pinned: true,
            preview: false,
        }
    }

    /// Where focus goes after switching tabs or closing a tab.
    pub(crate) fn focus_handle(&self, cx: &App) -> FocusHandle {
        match &self.content {
            TabContent::Editor { editor, .. } => editor.read(cx).focus_handle(cx),
            TabContent::Image(view) => view.read(cx).focus_handle(cx),
            TabContent::Review(view) => view.read(cx).focus_handle(cx),
            TabContent::Terminal { view, .. } => view.read(cx).focus_handle(),
            TabContent::Agent(panel) => panel.read(cx).focus_handle(cx),
            TabContent::Search(panel) => panel.read(cx).focus_handle(),
        }
    }

    /// Whether this is a change-review tab (controls the tab name and menu).
    pub(crate) fn is_review(&self) -> bool {
        matches!(self.content, TabContent::Review(_))
    }

    /// Unsaved-change dot (always false for image/PDF tabs).
    pub(crate) fn is_dirty(&self, cx: &App) -> bool {
        self.editor()
            .map(|editor| editor.read(cx).buffer().is_dirty())
            .unwrap_or(false)
    }

    /// The pane's body element (shared by the main pane and the Fleet Editor surface).
    pub(crate) fn content_element(&self) -> gpui::AnyElement {
        match &self.content {
            TabContent::Editor { editor, .. } => editor
                .clone()
                .cached(StyleRefinement::default().size_full())
                .into_any_element(),
            TabContent::Image(view) => view
                .clone()
                .cached(StyleRefinement::default().size_full())
                .into_any_element(),
            TabContent::Review(view) => view
                .clone()
                .cached(StyleRefinement::default().size_full())
                .into_any_element(),
            TabContent::Terminal { view, .. } => view
                .clone()
                .cached(StyleRefinement::default().size_full())
                .into_any_element(),
            TabContent::Agent(panel) => panel
                .clone()
                .cached(StyleRefinement::default().flex().flex_col().size_full())
                .into_any_element(),
            TabContent::Search(panel) => panel
                .clone()
                .cached(StyleRefinement::default().size_full())
                .into_any_element(),
        }
    }
}

/// Dragged editor tab (Chrome-style reordering ghost; same shape as `agent_panel`'s DraggedThreadTab).
#[derive(Clone)]
pub(crate) struct DraggedEditorTab {
    pub(crate) index: usize,
    pub(crate) name: SharedString,
    pub(crate) theme: Theme,
}

impl Render for DraggedEditorTab {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .id("dragged-editor-tab")
            .role(Role::Label)
            .aria_label(self.name.clone())
            .px(px(12.))
            .py(px(4.))
            .rounded(px(6.))
            .bg(self.theme.bg2)
            .border_1()
            .border_color(self.theme.border)
            .text_size(px(12.))
            .text_color(self.theme.fg0)
            .child(self.name.clone())
    }
}
