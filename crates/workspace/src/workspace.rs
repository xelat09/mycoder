//! workspace — rail (project switching) + left-dock explorer + center editor + status bar.
//!
//! ARCHITECTURE §5: one window = an active (project, branch). The rail switches within a window. Per UI-SPEC §1.3's color
//! allowlist, **project colors** flow only into the rail frame/ring, the left bar of the tree selection, and the caret.
//! State (open projects, active one, open files) is stored one row per window in mycoder.db's `window_sessions`,
//! and all windows are restored on restart (`persistence.rs`).

pub(crate) use crate::persistence::{
    encode_window_session, PersistedProject, PersistedState, RestoredTabs, WindowPersistence,
    WindowSessionWriter,
};
pub(crate) use crate::updater;
pub(crate) use agent_panel::AgentPanel;
pub(crate) use editor_core::{Buffer, Selection};
pub(crate) use editor_view::{
    ComposerEvent, EditorHoverEvent, EditorInputEvent, EditorView, PositionSnapshot,
};
pub(crate) use explorer::{
    ContextMenu as ExplorerContextMenu, Explorer, ExplorerProject, Naming as ExplorerNaming,
    NamingKind, TreeRow, ViewMode as ExplorerView,
};
pub(crate) use futures::StreamExt as _; // `.next()` for the LSP notification pump
pub(crate) use git_ui::{BranchMenu as BranchMenuState, GitPanel, RepositorySnapshot};
pub(crate) use gpui::{
    actions, div, point, prelude::*, px, size, svg, Animation, AnimationExt, App, Bounds,
    ClickEvent, ClipboardItem, Context, CursorStyle, Div, Entity, EventEmitter, ExternalPaths,
    FocusHandle, Focusable, FontWeight, Hsla, IntoElement, KeyDownEvent, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, Point, SharedString, Stateful, StyleRefinement,
    Subscription, TitlebarOptions, Window, WindowBounds, WindowControlArea, WindowOptions,
};
pub(crate) use host::Host;
pub(crate) use lang::lsp::{
    apply_text_edits_to_string, language_server_for, parse_definition, parse_hover_lines,
    parse_text_edits, parse_workspace_edit,
};
pub(crate) use project::{GraphCommit, ProjectSource, StatusKind, Worktree};
pub(crate) use review_view::{ReviewContext, ReviewEvent, ReviewView};
pub(crate) use search_ui::{SearchPanel, SearchPanelEvent};
pub(crate) use std::collections::HashMap;
pub(crate) use std::ops::{Deref, DerefMut, Range};
pub(crate) use std::path::{Path, PathBuf};
pub(crate) use std::rc::Rc;
pub(crate) use std::sync::Arc;
pub(crate) use terminal_view::{TerminalDock, TerminalDockEvent, TerminalLaunch, TerminalView};
pub(crate) use theme_core::{project_color, Theme, ThemeSource};
pub(crate) use ui::Tooltip;
pub(crate) use ui::{DraggedFile, Picker, PickerEvent, PickerItem};

// ── Child modules (can access the hub's private items via Rust's descendant visibility) ──
mod chrome;
mod commands;
mod control_ipc;
mod control_transport;
mod control_view;
mod dev_probes;
mod dock_badge;
mod explorer_controller;
mod explorer_view;
mod fleet_stage;
mod fleet_view;
mod image_view;
mod new_task_dialog;
mod pdf_view;
mod web_preview_view;
mod web_tabs;
pub(crate) use image_view::ImageView;
pub(crate) use pdf_view::PdfView;
pub(crate) use web_preview_view::{
    static_tab_file, static_tab_key, web_tab_key, web_tab_url, PickTarget, WebPreviewEvent,
    WebPreviewView,
};
mod about;
mod attention;
mod cleanup;
mod conflicts;
mod editor_manners;
mod font_settings;
mod git_controller;
mod git_view;
mod herd_view;
mod history_view;
mod inbox;
mod keep_awake;
mod keymap_editing;
mod notifications;
mod overlays;
mod ports;
mod quit_guard;
mod rail;
mod rail_view;
mod resources;
mod shortcut_sheet;
mod statusbar_items;
mod system_notifications;
mod terminal_colors;
mod terminal_float;
mod terminal_rename;
mod terminal_settings;
mod terminal_tabs;
mod usage_view;
mod worktree_delete;
pub use control_ipc::control_socket_path;
pub use font_settings::install_font_settings;
pub use keep_awake::install_keep_awake;
pub(crate) use quit_guard::intercept_window_close;
pub use quit_guard::{quit_now, request_quit, AppStorage};
pub use system_notifications::install_agent_notifications;
pub use terminal_settings::install_terminal_settings;
// Control IPC plumbing (unix socket / named pipe). Also used by the CLI side (mycoder's fleet.rs).
pub use control_transport::{ControlListener, ControlStream};
mod captain;
mod captain_proposals;
pub use captain_proposals::{
    new_proposal_id, validate_proposed_tasks, ProposedTask, CAPTAIN_MCP_TOOLS,
    CAPTAIN_ONLY_MCP_TOOLS, MAX_PROPOSED_TASKS,
};
mod captain_recommendations;
pub use captain_recommendations::{
    validate_recommendation, RecommendationRequest, RecommendationVerdict,
    MAX_RECOMMENDATION_REASON_CHARS,
};
mod chat_view;
pub(crate) use captain::is_captain_thread_name;
mod fleet_sidebar;
mod task_creation;
mod task_details;
mod todo_panel;
pub(crate) use todo_panel::*;
mod editor_area;
pub(crate) use editor_area::*;
mod panels;
mod project_colors;
mod project_session;
mod project_switch;
mod project_watcher;
mod review_controller;
pub(crate) use commands::*;
pub(crate) use panels::*;
pub(crate) use project_colors::*;
pub(crate) use project_session::*;

actions!(
    workspace,
    [
        FileFinder,
        ProjectSwitcher,
        ProjectSearch,
        // ⌘F in-buffer search / ⌥⌘F with replace (M10).
        BufferSearch,
        BufferReplace,
        ThemeSelector,
        // ⌘K⌘C project color picker (Peacock extension).
        ProjectColor,
        ToggleTerminal,
        // Open a terminal as an editor-area tab / move the front terminal from the bottom dock into the editor area (O24).
        NewTerminalTab,
        MoveTerminalToEditor,
        // Callable-from-anywhere terminal (not tied to a project, floats, ⌃`, O24 / C13).
        ToggleFloatingTerminal,
        // Conflict resolution (caret conflicts: current side / incoming side / both, next, cancel; O19 / E05).
        ResolveConflictOurs,
        ResolveConflictTheirs,
        ResolveConflictBoth,
        NextConflict,
        AbortMergeOrRebase,
        // View the current / original / incoming sides of a caret conflict side by side (O19 / E05).
        ShowConflictSideBySide,
        GoToDefinition,
        TriggerCompletion,
        // Show hover via a key (same popup as mouse dwell; ⌘K ⌘I = VSCode-compatible).
        ShowHover,
        // Navigation history (⌃- back / ⌃⇧- forward, M10-11).
        NavigateBack,
        NavigateForward,
        // ⌃G line jump (M10-12).
        GoToLine,
        // Format (⌥⇧F, M11) and save (⌘S = the hook point for format-on-save).
        Format,
        SaveActive,
        // rename (F2, M11).
        Rename,
        // ⌘I inline editing (selection + instruction → in-place diff → accept/reject, M12-8).
        InlineEdit,
        // Todo board (.mycoder/todos.md, M12-10).
        ToggleTodoBoard,
        // Fleet herd sidebar (status list, M14).
        // Fleet mode (full screen = herd + lineage graph + grid + news, M14).
        ToggleFleet,
        /// Go to Captain's conversation (⌘0, FLEET §7). If no Captain is appointed, go to the settings home.
        FocusCaptain,
        // In solo mode, make only the AI panel full-screen (2026-07-27). Fold both editor and explorer
        // into a single chat screen = a surface for "hand everything to AI without opening files".
        ToggleAgentFullScreen,
        // Control tab (dashboard at the center of Fleet, FLEET-CONTROL-PLAN P3). Opens together with Fleet mode.
        // Control: jump into the head of the action-needed queue (⏎, P3).
        ControlNext,
        NewTask,
        StageOne,
        StageTwo,
        StageThree,
        ToggleLineage,
        // ⌘⇧P command palette (M13).
        CommandPalette,
        // ⌘K⌘S keyboard shortcut list (generated from the default keymap; read-only overlay).
        ShortcutSheet,
        // Bug report (opens a new GitHub issue with environment info, M13 release prep).
        ReportBug,
        // Open the log folder in the OS file manager (Help menu, O27 / H29).
        OpenLogs,
        // Open settings (⌘, / "Settings…" menu, M13 menu bar).
        OpenSettings,
        // Open the user's settings.json in an editor tab (settings button / palette; direct route to the source of truth).
        OpenSettingsJson,
        // Open Recent… (launches the launcher. Enter = rail / ⌘⏎ = new window, M13 menu bar).
        OpenRecent,
        // Open… (native folder picker, M13 menu bar).
        OpenDialog,
        // About modal ("About mycoder" menu; icon + version + update check).
        About,
        // Usage stats (date × agent tokens and cost, last 30 days, O11).
        UsageStats,
        // Usage popover (same as the statusbar chip. Since the chip is hidden when there is no value,
        // it also serves as the entry point for Codex, which does not report via ACP, O11).
        ShowUsageLimits,
        // Copy the open file's `path:line` (or `path:10-14` for a range) (⌘⌥C, O26).
        CopyPathWithLine,
        // Add the selected lines to the Agent panel input as `path:line` plus an excerpt (⌥⌘K, no send; O29 / D04).
        QuoteSelectionInThread,
        // Close all tabs (⌘K ⌘W; keeps unsaved tabs, O26).
        CloseAllTabs,
        // Pin / unpin the active tab (⌘K ⇧⏎, O26).
        TogglePinTab,
        // Open the current file in an external editor / terminal (palette, O26).
        OpenInVsCode,
        OpenInCursor,
        OpenInZed,
        OpenInTerminal,
        // Ports of dev servers running inside mycoder (open / stop, O5).
        ShowPorts,
        // Notification history (same list as the titlebar bell, O13).
        ShowInbox,
        // Resources (memory of mycoder and child processes, per project, O22).
        ShowResources,
        // Cleanup (end all Tasks in the current repository / delete worktrees, O22).
        ShowCleanup,
        // Fleet sidebar's ⌘⌫ / Delete: mark the selected Task (or the front one) and open cleanup (O21, A26).
        CleanupTask,
        // Standard macOS app/window actions (for the menu bar, M13; handlers live at the workspace root).
        Hide,
        HideOthers,
        ShowAll,
        Minimize,
        Zoom,
        // Thread history (past thread list → restore, #5 / agents' past conversations, full-text search, O15).
        ThreadHistory,
        // Continue the current thread in a new session (O15, palette).
        ContinueInNewSession,
        // Code actions (⌘., M11) and find references (⇧F12, M11).
        CodeActions,
        FindReferences,
        // Diff tab (HEAD vs buffer, M11-9) and hunk navigation (F7, M11-9).
        OpenDiff,
        // Change review (all worktree changes on one screen, palette "Git: Review changes").
        OpenReview,
        NextHunk,
        PrevHunk,
        // Symbols (⌘⇧O outline / ⌘T workspace, M11) and diagnostic navigation (F8, M11).
        OutlineSymbols,
        WorkspaceSymbols,
        NextDiagnostic,
        PrevDiagnostic,
        DiagnosticsPanel,
        SplitRight,
        ToggleGitPanel,
        CloseTab,
        RestoreClosedTab,
        NewThread,
        // Start a new thread with a chosen agent (B28). Order matches editor_area::tabs::AGENT_THREAD_LABELS.
        // No default key (bind your preferred key in keymap.json).
        NewThreadClaudeCode,
        NewThreadCodex,
        NewThreadCopilot,
        NewThreadQwenCode,
        NewThreadOpenCode,
        NewThreadKimi,
        NewThreadGrok,
        // Switch editor tabs (⌘{ / ⌘} = ⌘⇧[ / ⌘⇧]). M10 multi-tab.
        SelectNextTab,
        SelectPrevTab,
        // Switch AI thread tabs (Chrome-style; ⌘⌥←→ / ⌃Tab).
        SelectNextThread,
        SelectPrevThread,
        // Open the active (project, branch) in a new window (⌘⇧N, window model §5).
        // The original ROADMAP assumed ⌘⏎, but it conflicts with the composer's agent::SubmitPrompt,
        // so we changed to the conventional ⌘⇧N (⌘⏎ in the Editor context remains submit).
        NewWindow,
        // Switch to project N on the rail (⌘1..9). Switching within a window = window model §5.
        ActivateProject1,
        ActivateProject2,
        ActivateProject3,
        ActivateProject4,
        ActivateProject5,
        ActivateProject6,
        ActivateProject7,
        ActivateProject8,
        ActivateProject9,
        NextProject,
        PrevProject,
        // Chat mode (`docs/CHAT.md`). A conversation surface not tied to a project.
        ToggleChat,
        NewChat,
        // Input for opening a Web tab (localhost dev server) (palette "Preview: Open localhost…").
        OpenLocalhostPreview,
        // Web tab Design Mode (⌘⇧D; pick an element and add it to the composer).
        ToggleDesignMode,
        // Open / close a Web tab's Web Inspector (toolbar `</>`, palette; on macOS it opens in a separate window).
        ToggleWebInspector,
        // Undo one explorer file operation (⌘Z, only in the Explorer context, H30).
        UndoFileOperation,
        // Open the active HTML file in a Web tab via built-in serving (Design Mode works there).
        OpenHtmlInWebTab,
    ]
);

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum PickerMode {
    Files,
    Projects,
    Themes,
    /// ⌘⇧O outline (tree-sitter). id is an index into `picker_symbol_rows`.
    Symbols,
    /// ⌘T workspace symbols (LSP). id is an index into `picker_workspace_symbols`.
    WorkspaceSymbols,
    /// ⌘⇧P command palette (M13). id is an index into [`CommandRegistry`].
    Commands,
    /// Unified "＋" open: open actions + recent. id is an index into `picker_open_rows`.
    OpenLauncher,
    /// Web tab URL input (only a port number or a localhost URL; `web_tabs.rs`). The row is a single committed input line.
    PreviewUrl,
    /// Choose a font (O27, from the settings "Choose…"). id 0 = restore default, 1.. = index into `picker_fonts` + 1.
    Fonts,
    /// Choose a local terminal shell (O25). id 0 = restore default, 1.. = index into `picker_shells` + 1.
    Shells,
    /// Terminal's "▾": choose a shell and open a new terminal (without changing settings). id = index into `picker_shells`.
    ShellsForNewTerminal,
}

/// id of ⌘P's create-action row (for empty projects). A sentinel that cannot collide with file indices (up to 50k).
pub(crate) const FINDER_ACTION_NEW_FILE: usize = usize::MAX - 1;
pub(crate) const FINDER_ACTION_NEW_DIR: usize = usize::MAX;
/// ⌘P's no-match row "Search ignored files too" (second pass, D19) and the row shown if the second pass also finds nothing.
pub(crate) const FINDER_ACTION_SEARCH_IGNORED: usize = usize::MAX - 2;
pub(crate) const FINDER_ACTION_IGNORED_EMPTY: usize = usize::MAX - 3;

const RAIL_WIDTH: f32 = 46.0;
const DOCK_WIDTH: f32 = 218.0;
const DOCK_MIN: f32 = 150.0;
const DOCK_MAX: f32 = 640.0;
const ROW_HEIGHT: f32 = 23.0;
const INDENT: f32 = 14.0;
const RESIZE_HANDLE_WIDTH: f32 = 6.0;
/// Default and adjustable range of the bottom dock (Fleet news/terminal, solo terminal).
/// Default = a height where the terminal is usable from the start (keeps the old fixed 240px). The 132px sized for 5–6 news lines was
/// too shallow for the terminal (measured ~8 lines, effectively 6 with the header), so it was raised. Resizable by dragging the top edge.
const BOTTOM_DOCK_HEIGHT: f32 = 240.0;
const BOTTOM_DOCK_MIN: f32 = 60.0;
const BOTTOM_DOCK_MAX: f32 = 900.0;
const TITLEBAR_HEIGHT: f32 = 32.0;
/// `WindowOptions::is_movable` when opening a window. **true only on Windows**.
///
/// Whether to set `is_movable: true`. The custom titlebar handles dragging via `WindowControlArea::Drag`,
/// so this is false (the mac / Windows specifics were removed when the build became Linux-only).
pub const WINDOW_IS_MOVABLE: bool = false;
const TABSTRIP_HEIGHT: f32 = 34.0;
const BREADCRUMB_HEIGHT: f32 = 26.0;
const STATUSBAR_HEIGHT: f32 = 26.0;

/// Dock targeted by the titlebar / statusbar dock toggles.
/// The right dock was replaced by the permanent Agents tab, so `Right` does not exist (A7).
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Dock {
    Left,
    Bottom,
}

/// Tab contents (ARCHITECTURE §3 Pane/Item polymorphism. Five concrete types: editor / image / PDF / change review / Web).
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
        /// Formatted-preview (Markdown) link subscription (URLs open in a Web tab / browser, files in tabs).
        _link_subscription: Subscription,
        /// Auto-save-on-focus-loss subscription (O26, setting `auto_save`).
        _blur_subscription: Subscription,
    },
    /// Image tab (image preview, FEATURES §2). Excluded from editing, saving, LSP and hot exit.
    Image(Entity<ImageView>),
    /// PDF tab. Its contents are a native child view hosting an OS viewer (WKWebView / WebView2).
    /// Like the image tab, excluded from editing, saving, LSP and hot exit.
    Pdf(Entity<PdfView>),
    /// Change review (a transient tab hosting the session's `ReviewView`; not persisted).
    Review(Entity<ReviewView>),
    /// Web tab (localhost dev server, `web_preview_view`). Keyed by URL ([`web_tab_key`]).
    /// A display-only tab, excluded from editing, saving, LSP and hot exit.
    Web {
        view: Entity<WebPreviewView>,
        /// Redraw the tab name when the title or loading state changes.
        _observation: Subscription,
        /// Add an element selected in Design Mode to the composer.
        _events: Subscription,
    },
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
}

/// One tab on a pane (M10 multi-tab). `path` is the key for tab identity and persistence.
pub(crate) struct EditorTab {
    path: PathBuf,
    content: TabContent,
    /// Transient tab (diff tabs etc., M11-9). Excluded from persistence, ⌘⇧T restore and LSP.
    transient: bool,
    /// Pinned (O26). Pinned tabs always gather at the left end of the tab bar and are not closed by bulk-close or ⌘W.
    /// They remain in the window session (`pinned_files`) (`editor_area/pins.rs`).
    pinned: bool,
    /// Preview tab (O26). The next file opened as a preview replaces this tab. Editing,
    /// double-clicking, pinning or reopening normally clears preview status (`editor_area/preview_tabs.rs`).
    preview: bool,
}

impl EditorTab {
    /// [`EditorView`] if this is an editor tab (None for image/PDF tabs). Callers for editing/LSP/saving
    /// naturally skip display-only tabs via this Option.
    pub(crate) fn editor(&self) -> Option<&Entity<EditorView>> {
        match &self.content {
            TabContent::Editor { editor, .. } => Some(editor),
            TabContent::Image(_)
            | TabContent::Pdf(_)
            | TabContent::Review(_)
            | TabContent::Web { .. }
            | TabContent::Terminal { .. }
            | TabContent::Agent(_) => None,
        }
    }

    /// The [`PdfView`] if this is a PDF tab. The hook for picking up native child-view visibility sync targets.
    pub(crate) fn pdf(&self) -> Option<&Entity<PdfView>> {
        match &self.content {
            TabContent::Pdf(view) => Some(view),
            TabContent::Editor { .. }
            | TabContent::Image(_)
            | TabContent::Review(_)
            | TabContent::Web { .. }
            | TabContent::Terminal { .. }
            | TabContent::Agent(_) => None,
        }
    }

    /// The [`WebPreviewView`] if this is a Web tab (hook for visibility sync, key focus and toolbar actions).
    pub(crate) fn web(&self) -> Option<&Entity<WebPreviewView>> {
        match &self.content {
            TabContent::Web { view, .. } => Some(view),
            TabContent::Editor { .. }
            | TabContent::Image(_)
            | TabContent::Pdf(_)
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
            | TabContent::Pdf(_)
            | TabContent::Review(_)
            | TabContent::Web { .. }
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
            TabContent::Pdf(view) => view.read(cx).focus_handle(cx),
            TabContent::Review(view) => view.read(cx).focus_handle(cx),
            TabContent::Web { view, .. } => view.read(cx).focus_handle(cx),
            TabContent::Terminal { view, .. } => view.read(cx).focus_handle(),
            TabContent::Agent(panel) => panel.read(cx).focus_handle(cx),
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
            TabContent::Pdf(view) => view
                .clone()
                .cached(StyleRefinement::default().size_full())
                .into_any_element(),
            TabContent::Review(view) => view
                .clone()
                .cached(StyleRefinement::default().size_full())
                .into_any_element(),
            TabContent::Web { view, .. } => view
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
        }
    }
}

/// Dragged editor tab (Chrome-style reordering ghost; same shape as `agent_panel`'s DraggedThreadTab).
#[derive(Clone)]
struct DraggedEditorTab {
    index: usize,
    name: SharedString,
    theme: Theme,
}

impl Render for DraggedEditorTab {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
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
/// Rail item right-click menu (color swatches + new window / remove from rail / delete worktree or branch, M10-2).
struct RailMenuState {
    /// Rail index of the target project.
    project_index: usize,
    /// Popover position (the right-click location).
    position: Point<gpui::Pixels>,
}

/// Editor tab right-click menu (show in Finder / default app / copy path / close actions).
/// A tab is where a file lives, so we provide a bridge to the OS without opening the explorer.
struct TabMenuState {
    /// Index of the target tab in `tabs`.
    index: usize,
    /// Popover position (the right-click location).
    position: Point<gpui::Pixels>,
}

/// Fleet cell's ⋯ menu (2026-07-27). Answers "pressing × doesn't remove it" and "I can't tell removing from hiding apart" —
/// **list all levels in one place and write "what remains" on each row**.
struct FleetCellMenuState {
    /// Index of the target cell in `fleet_cells`.
    cell: usize,
    position: Point<gpui::Pixels>,
}

/// Display cap for ⌘F in-buffer search. Matches beyond this are not counted; n/m gets a "+".
/// (Replace All still covers every match.)
const BUFFER_SEARCH_MAX: usize = 20_000;

/// State of the ⌘F in-buffer search/replace bar (acts on the active tab's editor, M10).
/// Matches are per-editor state, so they are folded on tab/project switches (not carried over).
pub(crate) struct BufferSearchState {
    query: String,
    replace: String,
    case_sensitive: bool,
    is_regex: bool,
    /// Whether the replace row is shown (opened with ⌥⌘F / clicking ▸).
    show_replace: bool,
    /// Whether typing goes to the replace field (toggle with Tab / clicking a field).
    editing_replace: bool,
    /// Current matches (byte ranges, ascending by start, at most [`BUFFER_SEARCH_MAX`]).
    matches: Vec<std::ops::Range<usize>>,
    /// Whether the list was truncated at the limit (adds "+" to n/m).
    truncated: bool,
    /// Current match (an index into `matches`).
    current: usize,
    /// Compile error for the last query (e.g. a bad regex).
    error: Option<SharedString>,
    /// Already computed for this (buffer version, query, case sensitivity, regex).
    /// The editor's observe also fires on blinking etc., so this prevents recomputation.
    computed_for: Option<(u64, String, bool, bool)>,
    /// Position when ⌘F was opened (Esc restores it).
    saved_position: PositionSnapshot,
    focus: FocusHandle,
}

// ── LSP completion popup (M7) ──

/// One completion candidate.
struct CompletionItem {
    label: SharedString,
    /// Insert text (textEdit.newText → insertText → label).
    insert_text: String,
    detail: Option<SharedString>,
    /// Short symbol for the kind (fn/struct/let, etc.).
    kind: SharedString,
    /// Caret position after insertion (byte position inside `insert_text`; `None` = end). Only the slash-menu
    /// shape (e.g. inside code fences) uses this.
    caret: Option<usize>,
}

/// Completion popup (overlay) shown just below the editor caret. Takes focus and handles up/down/confirm/cancel.
/// Printable keys are type-through (inserted into the editor, then **filtered client-side** by prefix; no LSP re-request).
pub(crate) struct CompletionState {
    /// All candidates returned by LSP (before filtering).
    items: Vec<CompletionItem>,
    /// Current filter prefix (the identifier before the caret; grows as you type).
    prefix: String,
    /// Selection position in the filtered list.
    selected: usize,
    position: Point<gpui::Pixels>,
    focus: FocusHandle,
    /// Markdown slash menu (O29): confirming replaces the leading `/` as well.
    slash: bool,
}

impl CompletionState {
    /// Indices of candidates filtered by prefix (indexes into `items`).
    fn filtered(&self) -> Vec<usize> {
        filter_completion_indices(&self.items, &self.prefix)
    }
}

/// Filters candidates by prefix (case-insensitive starts-with) and returns the remaining indices.
fn filter_completion_indices(items: &[CompletionItem], prefix: &str) -> Vec<usize> {
    if prefix.is_empty() {
        return (0..items.len()).collect();
    }
    let needle = prefix.to_lowercase();
    (0..items.len())
        .filter(|&index| items[index].label.to_lowercase().starts_with(&needle))
        .collect()
}

/// Whether typed text triggers completion automatically (M10).
/// `before` is the text just before the caret (after insertion; two bytes are enough).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CompletionTrigger {
    /// Identifier character (keep filtering, or open the popup for a new word).
    Identifier,
    /// `.` / `::` (request member/path completion).
    Fresh,
    /// No trigger (close the popup if open).
    None,
}

/// ⌘I inline editing (M12-8). Selection + instruction → rewrite with `claude -p` → in-place diff → accept/reject.
/// The shortest path that does not go through chat (a thread), of the same "pipe to CLI" type as ai_commit_message.
pub(crate) struct InlineEditState {
    /// Instruction input value.
    instruction: String,
    focus: FocusHandle,
    /// What to rewrite (an editor range / terminal command generation).
    target: InlineEditTarget,
    /// Generating (`claude -p` running).
    busy: bool,
    /// Generation result (Some = preview + accept/reject shown).
    proposal: Option<String>,
    /// Generation (discards stale results arriving after Esc).
    generation: u64,
    /// Failure message (e.g. claude is not installed).
    error: Option<String>,
}

/// ⌘I target (M12-8). Gives the same experience in the editor and the terminal.
enum InlineEditTarget {
    /// Rewrites the editor's selection.
    Editor {
        /// Target byte range (the selection when opened; assumed unchanged until apply, guarded by version).
        range: Range<usize>,
        /// Old text of the target.
        old_text: String,
        /// Buffer version when opened (discard on mismatch at apply = the safe side).
        buffer_version: u64,
    },
    /// Natural language → one shell command, inserted into the terminal input line (the user presses Enter to run).
    Terminal,
}

/// ⌘I diff preview lines (file headers removed from the unified diff; the middle is elided when long).
/// Replaces hunk boundaries `@@` with "···" (line numbers are not very meaningful in an in-place preview).
fn inline_edit_diff_lines(old_text: &str, new_text: &str, max_lines: usize) -> Vec<String> {
    let Some(diff) = project::unified_diff_texts(old_text, new_text, "inline") else {
        return vec![i18n::t!("inline.no_change").to_string()];
    };
    let lines: Vec<String> = diff
        .lines()
        .filter(|line| !(line.starts_with("---") || line.starts_with("+++")))
        .map(|line| {
            if line.starts_with("@@") {
                "···".to_string()
            } else {
                line.to_string()
            }
        })
        .collect();
    if lines.is_empty() {
        return vec![i18n::t!("inline.no_change").to_string()];
    }
    if lines.len() <= max_lines {
        return lines;
    }
    let head = max_lines / 2;
    let tail = max_lines - head - 1;
    let mut out: Vec<String> = lines[..head].to_vec();
    out.push(format!("··· (+{})", lines.len() - head - tail));
    out.extend_from_slice(&lines[lines.len() - tail..]);
    out
}

/// Auto-update stages (M13). Also drives the statusbar chip.
#[derive(Clone, Copy, PartialEq)]
enum UpdateState {
    /// New version available (click to start updating).
    Available,
    /// Downloading + verifying + replacing (progress arrives in the background; the chip shows a progress bar).
    Installing(updater::UpdateProgress),
    /// Replaced (click to restart).
    Ready,
}

/// Text shown on the updating chip / one line in About (per stage).
fn update_progress_label(progress: updater::UpdateProgress) -> String {
    match progress {
        updater::UpdateProgress::Downloading {
            fraction: Some(fraction),
        } => i18n::t!(
            "update.downloading",
            "percent" => ((fraction * 100.0).round() as u32).to_string()
        ),
        updater::UpdateProgress::Downloading { fraction: None } => i18n::t!("update.installing"),
        updater::UpdateProgress::Verifying => i18n::t!("update.verifying"),
        updater::UpdateProgress::Replacing => i18n::t!("update.replacing"),
    }
}

/// Progress bar fill (0.0..=1.0). Verification and replacement happen after download, so show them full.
fn update_progress_fraction(progress: updater::UpdateProgress) -> f32 {
    match progress {
        updater::UpdateProgress::Downloading { fraction } => fraction.unwrap_or(0.0),
        updater::UpdateProgress::Verifying | updater::UpdateProgress::Replacing => 1.0,
    }
}

/// ⌘. code-actions popup (M11). Same shape as completion (takes focus, up/down/Enter/Esc).
pub(crate) struct CodeActionsState {
    /// (Title, raw JSON of the action).
    items: Vec<(SharedString, serde_json::Value)>,
    selected: usize,
    position: Point<gpui::Pixels>,
    focus: FocusHandle,
}

/// Hover popup (result of LSP `textDocument/hover`, M10). Does not take focus.
pub(crate) struct HoverState {
    /// Lines to display as plain text (markdown passes through with only code-fence lines removed).
    lines: Vec<SharedString>,
    /// Display anchor (dwelled mouse position / caret position).
    position: Point<gpui::Pixels>,
}

fn classify_completion_trigger(typed: &str, before: &str) -> CompletionTrigger {
    let Some(last) = typed.chars().last() else {
        return CompletionTrigger::None;
    };
    if last.is_ascii_alphanumeric() || last == '_' {
        return CompletionTrigger::Identifier;
    }
    if last == '.' {
        return CompletionTrigger::Fresh;
    }
    // `::` = the previous two characters are "::" (do not show on the first `:`).
    if last == ':' && before.ends_with("::") {
        return CompletionTrigger::Fresh;
    }
    CompletionTrigger::None
}

/// Maps an LSP CompletionItemKind to a short symbol (for display).
fn completion_kind_label(kind: Option<u64>) -> &'static str {
    // https://microsoft.github.io/language-server-protocol/specifications/specification-current/#completionItemKind
    match kind {
        Some(2) | Some(3) => "fn",    // Method / Function
        Some(5) => "field",           // Field
        Some(6) => "let",             // Variable
        Some(7) | Some(22) => "type", // Class / Struct
        Some(8) => "trait",           // Interface
        Some(9) => "mod",             // Module
        Some(14) => "kw",             // Keyword
        Some(21) => "const",          // Constant
        _ => "•",
    }
}

/// Converts an LSP completion result (Array or List) into the candidate list.
fn parse_completion_items(value: &serde_json::Value) -> Vec<CompletionItem> {
    let array = if value.is_array() {
        value.as_array()
    } else {
        value.get("items").and_then(|items| items.as_array())
    };
    let Some(array) = array else {
        return Vec::new();
    };
    array
        .iter()
        .filter_map(|item| {
            let label = item.get("label")?.as_str()?.to_string();
            // Insert text: textEdit.newText → insertText → label.
            let insert_text = item
                .get("textEdit")
                .and_then(|edit| edit.get("newText"))
                .and_then(|text| text.as_str())
                .or_else(|| item.get("insertText").and_then(|text| text.as_str()))
                .unwrap_or(&label)
                .to_string();
            let detail = item
                .get("detail")
                .and_then(|detail| detail.as_str())
                .map(|detail| SharedString::from(detail.to_string()));
            let kind = SharedString::from(completion_kind_label(
                item.get("kind").and_then(serde_json::Value::as_u64),
            ));
            Some(CompletionItem {
                label: SharedString::from(label),
                insert_text,
                detail,
                kind,
                caret: None,
            })
        })
        .take(60)
        .collect()
}

/// Converts LSP Location[] into [`search::FileMatch`]es for the search panel (preview lines are made by reading files).
fn locations_to_file_matches(host: &dyn Host, value: &serde_json::Value) -> Vec<search::FileMatch> {
    let Some(array) = value.as_array() else {
        return Vec::new();
    };
    // path → (line, start_char, end_char)
    let mut by_file: Vec<(PathBuf, Vec<(u32, u32, u32)>)> = Vec::new();
    for location in array {
        let Some(uri) = location.get("uri").and_then(|uri| uri.as_str()) else {
            continue;
        };
        let Some(path) = lang::lsp::uri_to_path(uri) else {
            continue;
        };
        let (Some(line), Some(start_char), Some(end_char)) = (
            location
                .pointer("/range/start/line")
                .and_then(|v| v.as_u64()),
            location
                .pointer("/range/start/character")
                .and_then(|v| v.as_u64()),
            location
                .pointer("/range/end/character")
                .and_then(|v| v.as_u64()),
        ) else {
            continue;
        };
        match by_file.iter_mut().find(|(existing, _)| existing == &path) {
            Some((_, hits)) => hits.push((line as u32, start_char as u32, end_char as u32)),
            None => by_file.push((
                path,
                vec![(line as u32, start_char as u32, end_char as u32)],
            )),
        }
    }
    let mut results = Vec::new();
    for (path, mut hits) in by_file {
        hits.sort_unstable();
        let lines: Vec<String> = host
            .read_file(&path)
            .ok()
            .and_then(|content| String::from_utf8(content.bytes).ok())
            .map(|text| text.lines().map(str::to_string).collect())
            .unwrap_or_default();
        let matches = hits
            .into_iter()
            .map(|(line, start_char, end_char)| {
                let line_text = lines.get(line as usize).cloned().unwrap_or_default();
                // UTF-16 char → byte within the line.
                let to_byte = |character: u32| -> usize {
                    let mut utf16 = 0usize;
                    for (offset, c) in line_text.char_indices() {
                        if utf16 >= character as usize {
                            return offset;
                        }
                        utf16 += c.len_utf16();
                    }
                    line_text.len()
                };
                let column = to_byte(start_char);
                let end = to_byte(end_char).max(column);
                search::Match {
                    line: line as usize,
                    column,
                    byte_range: 0..(end - column), // only the length is used (highlight width)
                    line_text,
                }
            })
            .collect();
        results.push(search::FileMatch { path, matches });
    }
    results
}

/// Project appearance read from `.mycoder/settings.json` (M12-11; image icons added 2026-08-30).
#[derive(Default)]
pub(crate) struct ProjectIdentity {
    pub(crate) color: Option<Hsla>,
    /// Emoji icon (drawn as text).
    pub(crate) icon: Option<SharedString>,
    /// Image icon (drawn with `img` on the rail). Both when settings' `icon` is an image path and
    /// when the conventional `.mycoder/icon.png` is auto-detected land here.
    pub(crate) icon_image: Option<PathBuf>,
}

/// Reads `color` ("#rrggbb") and `icon` (emoji or image path, UI-SPEC §3) from `.mycoder/settings.json`.
/// An `icon` is treated as an **image if it points to an existing image file**, otherwise as emoji. Even if settings
/// specify nothing, an existing `.mycoder/icon.png` (the conventional path) makes it an image icon.
fn read_project_identity(root: &Path) -> ProjectIdentity {
    let mut identity = ProjectIdentity::default();
    if let Ok(text) = std::fs::read_to_string(root.join(".mycoder/settings.json")) {
        if let Ok(value) = serde_json::from_str::<serde_json::Value>(&text) {
            identity.color = value
                .get("color")
                .and_then(|color| color.as_str())
                .and_then(parse_hex_color);
            if let Some(icon) = value
                .get("icon")
                .and_then(|icon| icon.as_str())
                .filter(|icon| !icon.is_empty())
            {
                match resolve_icon_image(root, icon) {
                    Some(path) => identity.icon_image = Some(path),
                    None => identity.icon = Some(SharedString::from(icon.to_string())),
                }
            }
        }
    }
    // Conventional path: if nothing is specified, pick up `.mycoder/icon.<ext>` (just placing the file works).
    if identity.icon.is_none() && identity.icon_image.is_none() {
        identity.icon_image = ICON_IMAGE_EXTENSIONS
            .iter()
            .map(|ext| root.join(".mycoder").join(format!("icon.{ext}")))
            .find(|path| path.is_file());
    }
    identity
}

/// Raster extensions drawable with `img()` (decoded by the image crate). SVG is excluded because it uses a different text-color rendering path.
const ICON_IMAGE_EXTENSIONS: [&str; 4] = ["png", "jpg", "jpeg", "webp"];

/// Resolves the settings `icon` string as an image path (relative to the project root).
/// Returns None unless it is an existing raster image file (= treat as emoji).
fn resolve_icon_image(root: &Path, icon: &str) -> Option<PathBuf> {
    let has_image_extension = Path::new(icon)
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| {
            ICON_IMAGE_EXTENSIONS
                .iter()
                .any(|known| known.eq_ignore_ascii_case(ext))
        });
    if !has_image_extension {
        return None;
    }
    let candidate = if Path::new(icon).is_absolute() {
        PathBuf::from(icon)
    } else {
        root.join(icon)
    };
    candidate.is_file().then_some(candidate)
}

/// "#rrggbb" → Hsla.
fn parse_hex_color(hex: &str) -> Option<Hsla> {
    let hex = hex.strip_prefix('#')?;
    if hex.len() != 6 {
        return None;
    }
    let value = u32::from_str_radix(hex, 16).ok()?;
    let r = ((value >> 16) & 0xff) as f32 / 255.0;
    let g = ((value >> 8) & 0xff) as f32 / 255.0;
    let b = (value & 0xff) as f32 / 255.0;
    // RGB → HSL (gpui uses hsla).
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let lightness = (max + min) / 2.0;
    let delta = max - min;
    let saturation = if delta == 0.0 {
        0.0
    } else {
        delta / (1.0 - (2.0 * lightness - 1.0).abs())
    };
    let hue = if delta == 0.0 {
        0.0
    } else if max == r {
        ((g - b) / delta).rem_euclid(6.0) / 6.0
    } else if max == g {
        ((b - r) / delta + 2.0) / 6.0
    } else {
        ((r - g) / delta + 4.0) / 6.0
    };
    Some(gpui::hsla(hue, saturation, lightness, 1.0))
}

/// Whether two colors are nearly the same (compares each HSLA component with a small tolerance). Used for rail color-collision checks.
fn colors_close(a: Hsla, b: Hsla) -> bool {
    const EPSILON: f32 = 0.01;
    (a.h - b.h).abs() < EPSILON
        && (a.s - b.s).abs() < EPSILON
        && (a.l - b.l).abs() < EPSILON
        && (a.a - b.a).abs() < EPSILON
}

/// Active index after removing a slot from the rail (`new_len` = number of projects after removal, assumes >= 1).
/// Removing before active shifts back one, removing after leaves it unchanged, removing active itself keeps the index (or one back at the end).
fn active_index_after_removal(active: usize, removed: usize, new_len: usize) -> usize {
    if active > removed {
        active - 1
    } else if active == removed {
        active.min(new_len - 1)
    } else {
        active
    }
}

/// Normal rail switching may change only the active index.
/// Same index and out-of-range are no-ops; never touch the session array.
fn active_index_after_switch(
    active: usize,
    requested: usize,
    project_count: usize,
) -> Option<usize> {
    (requested < project_count && requested != active).then_some(requested)
}

// ── Workspace proper ──

/// Stable ID for a worktree / TaskSpace. Never use a rail index or on-screen cell position as a persistent ID.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct SpaceId(String);

impl SpaceId {
    pub fn as_str(&self) -> &str {
        &self.0
    }

    fn for_worktree(worktree: &Worktree) -> Self {
        Self(project::stable_worktree_id_on(
            worktree.host().as_ref(),
            worktree.root(),
        ))
    }
}

/// The single definition of Task lifecycle and space kind lives in the storage crate (FLEET-CONTROL-PLAN P0).
/// GUI / CLI / MCP share the same enum; this module only re-exports it.
pub use storage::{SpaceKind, TaskPhase};

/// A Fleet work unit tied to one worktree. In the normal View it is just a project session,
/// while in Fleet it carries task / review / integration state.
#[derive(Clone, Debug)]
pub struct TaskSpace {
    pub id: SpaceId,
    pub repository_id: String,
    pub title: SharedString,
    /// Whether this is Integration (the integration mainline) or a Task (isolated worktree). A separate axis from phase.
    pub kind: SpaceKind,
    pub phase: TaskPhase,
    pub base_oid: Option<String>,
    pub head_oid: Option<String>,
    pub result_summary: Option<SharedString>,
    pub created_at_ms: i64,
    /// Whether it is a linked worktree (not the main worktree). The integration target's `⌂` selects the main worktree
    /// (O21; do not mistake a linked worktree that is not under `task/` in the same repository for the integration target).
    pub linked: bool,
    /// The Task this one was branched from (O21, A07, parent/child). Set when it was created from another Task's branch,
    /// with the ledger (`task_parents`) authoritative and layered back in on restore.
    pub parent: Option<SpaceId>,
    /// Whether this Task was created by approving a Captain breakdown proposal (the sidebar row's `⚑` attribution, FLEET §5.2).
    /// Restored at startup from the ledger's `captain_task`.
    pub captain_origin: bool,
}

/// Facts asked of git about a worktree (the raw material for [`TaskSpace`]). Reading involves I/O, so do it in the background.
pub(crate) struct WorktreeGitFacts {
    repository_id: String,
    head: Option<String>,
    linked: bool,
    /// The Task's branch (`task/*`, or the specified one).
    branch: Option<String>,
}

impl WorktreeGitFacts {
    /// **Performs I/O**. Do not call on the UI thread.
    pub(crate) fn read(host: &dyn host::Host, root: &Path, branch: Option<&str>) -> Self {
        let repository_id = project::repository_id_on(host, root);
        let head = project::git_head_oid_on(host, root);
        // Auto-detection of `task/*` applies only to linked worktrees. An agent temporarily checking out `task/*`
        // on the main checkout was being treated as a Task = disappearing from the rail and, even after reopening with ＋,
        // just switching to a hidden slot (2026-09-26 user report).
        // Linked-ness is also used when choosing the integration target (`linked`), so ask git only once.
        let linked = project::is_linked_worktree_on(host, root);
        let branch = branch.map(str::to_string).or_else(|| {
            linked
                .then(|| project::git_current_branch_on(host, root))
                .flatten()
                .filter(|branch| branch.starts_with("task/"))
        });
        Self {
            repository_id,
            head,
            linked,
            branch,
        }
    }
}

impl TaskSpace {
    fn is_integration(&self) -> bool {
        self.kind == SpaceKind::Integration
    }

    /// The comparison target when viewing this Task's changes: compare with the commit when the Task was branched (`base_oid`), so
    /// committed agent changes also appear (they vanish when comparing with HEAD). Slots without a base
    /// (integration, pre-restore) use HEAD. Pass this when opening a diff from Fleet's "Changes".
    pub fn diff_base(&self) -> project::DiffBase {
        self.base_oid
            .clone()
            .map_or(project::DiffBase::Head, project::DiffBase::Commit)
    }

    /// **Performs I/O** (asks git four times). Do not call on the UI thread; call
    /// [`WorktreeGitFacts::read`] in the background first, then [`Self::from_git_facts`].
    fn for_worktree(worktree: &Worktree, branch: Option<&str>) -> Self {
        let facts = WorktreeGitFacts::read(worktree.host().as_ref(), worktree.root(), branch);
        Self::from_git_facts(worktree, facts)
    }

    /// Builds from [`WorktreeGitFacts::read`] (git facts read in the background). No I/O = safe on the UI thread.
    fn from_git_facts(worktree: &Worktree, facts: WorktreeGitFacts) -> Self {
        let WorktreeGitFacts {
            repository_id,
            head,
            linked,
            branch: detected_branch,
        } = facts;
        let is_task = detected_branch.is_some();
        let title = detected_branch
            .as_deref()
            .map(|branch| {
                let title = branch
                    .strip_prefix("task/")
                    .unwrap_or(branch)
                    .replace(['-', '_'], " ");
                if title.chars().all(|character| character.is_ascii_digit()) {
                    format!("Task {title}")
                } else {
                    title
                }
            })
            .unwrap_or_else(|| worktree.name());
        Self {
            id: SpaceId::for_worktree(worktree),
            repository_id,
            title: SharedString::from(title),
            kind: if is_task {
                SpaceKind::Task
            } else {
                SpaceKind::Integration
            },
            phase: TaskPhase::Planned,
            base_oid: is_task.then(|| head.clone()).flatten(),
            head_oid: head,
            result_summary: None,
            created_at_ms: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|duration| duration.as_millis() as i64)
                .unwrap_or(0),
            linked,
            parent: None,
            captain_origin: false,
        }
    }

    /// Overlays the ledger (`task_spaces`). Lifecycle is authoritative in the ledger; kind comes from worktree reality (branch prefix).
    /// However, a linked worktree taken into Fleet (a branch not under `task/`) treats the ledger's Task as authoritative (O21; do not
    /// revert to integration treatment on restart). Never make the main worktree a Task.
    /// repository_id also comes from worktree reality (git's common dir). The ledger value is used only while git has not yet been asked
    /// (and is empty). A stale old-format value (without `.git`) in the ledger makes the main worktree and the Task belong to different repositories and
    /// drop out of the lineage (2026-10-03 user report). Return value = whether the ledger should be rewritten.
    fn overlay_stored(&mut self, record: &storage::TaskSpaceRecord) -> bool {
        if record.kind == SpaceKind::Task && self.linked {
            self.kind = SpaceKind::Task;
        }
        let stale_repository =
            !self.repository_id.is_empty() && self.repository_id != record.repository_id;
        if self.repository_id.is_empty() {
            self.repository_id = record.repository_id.clone();
        }
        self.title = SharedString::from(record.title.clone());
        self.phase = record.phase;
        self.base_oid = record.base_oid.clone();
        self.head_oid = record.head_oid.clone();
        self.result_summary = record.result_summary.clone().map(SharedString::from);
        self.created_at_ms = record.created_at;
        self.parent = record.parent.clone().map(SpaceId);
        stale_repository
    }

    fn to_record(&self, slot: &ProjectSlot) -> storage::TaskSpaceRecord {
        storage::TaskSpaceRecord {
            id: self.id.0.clone(),
            repository_id: self.repository_id.clone(),
            root: slot.worktree.root().to_path_buf(),
            branch: slot.branch.clone().or_else(|| slot.worktree_branch.clone()),
            title: self.title.to_string(),
            kind: self.kind,
            phase: self.phase,
            base_oid: self.base_oid.clone(),
            head_oid: self.head_oid.clone(),
            result_summary: self.result_summary.as_ref().map(ToString::to_string),
            depends_on: Vec::new(), // Dependencies are authoritative in the ledger (task_deps); not held in GUI memory (P6)
            parent: self.parent.as_ref().map(|parent| parent.0.clone()),
            created_at: self.created_at_ms,
            updated_at: self.created_at_ms,
        }
    }
}

/// One surface of the Fleet grid. ACP and terminals each reference their own independent entity.
/// A Task is the initial panel. Added panels are also owned by ProjectSession, and rearranging does not recreate conversations.
/// Editor/Diff/Tests were removed from the ＋ tile entry on 2026-07-24 (＋ = simplified to one agent choice).
/// The functionality remains (to be reconnected via a subtler entry later), so dead_code is allowed.
#[derive(Clone, PartialEq)]
#[allow(dead_code)]
pub(crate) enum FleetPane {
    Task {
        space: SpaceId,
    },
    Agent {
        space: SpaceId,
        panel: Entity<AgentPanel>,
    },
    Shell {
        space: SpaceId,
        id: u64,
    },
    Terminal {
        space: SpaceId,
    },
    Editor {
        space: SpaceId,
    },
    Diff {
        space: SpaceId,
    },
    Tests {
        space: SpaceId,
    },
    /// The bridge (integration card)'s side pane: fleet diagram (hub / fan / tree / cards).
    Formation {
        space: SpaceId,
    },
    /// The bridge's side pane: Captain's directive log.
    CaptainLog {
        space: SpaceId,
    },
}

/// Lineage graph views (M14 #4). Fan = branches radiate from the base / tree = branches split top to bottom /
/// cards = base → curves → readable cards / hub = center = repository hub-and-spoke. Switch with the header control.
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum GraphView {
    Fan,
    Tree,
    Card,
    Hub,
}

/// Fleet bottom tabs (2026-07-27). News = mirror of task_events / terminal = the active Task's real shell.
/// Minimal answer to the user request "news is nice, but I want a terminal there too" —
/// without adding a surface: share one strip's height between two uses (same idea as VSCode's bottom dock).
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum FleetBottomView {
    News,
    Terminal,
}

/// Input field while renaming a Task (worktree) display name by double-click.
/// Keeping **where editing is happening** (herd heading / cell header) is necessary because in Fleet mode the herd sidebar and
/// the cell grid are visible at once, and drawing the same input Entity in two places would double-render it.
/// `index` is the rail slot index of the project being renamed. Renaming changes only the display name (`TaskSpace.title`);
/// the git branch `task/<n>` and worktree folder stay as they are (display and git identity are separate).
pub(crate) struct TaskRenaming {
    pub(crate) index: usize,
    pub(crate) site: RenameSite,
    pub(crate) editor: Entity<EditorView>,
}

/// Which surface is currently selected in the main pane. The permanent Agents tab and file tabs are exclusive,
/// so this is the single source of truth (`agent_active` is a mirror derived from it).
/// It does **not hold a file-tab index** — `active_tab` holds that, so the two indices cannot drift apart,
/// structurally (the selection stays intact when `active_tab` moves due to insertion, reordering or closing).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SurfaceSelection {
    /// Permanent Agents tab (in Chat mode, the conversation itself).
    Agent,
    /// Closable file tabs (`active_tab` points at one of them).
    Editor,
}

impl SurfaceSelection {
    pub(crate) fn is_agent(self) -> bool {
        matches!(self, Self::Agent)
    }
}

/// Where to draw the rename input. Used as an identity to avoid double-rendering the same input Entity.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum RenameSite {
    /// Task heading in the herd (Fleet) sidebar.
    Herd,
    /// Title in a Fleet grid cell header.
    Cell,
}

struct ChromeState {
    /// The (embedded?, session count) last applied by `sync_embedded_panels`. Used for early exit on each render.
    embedded_synced: Option<(bool, usize)>,
    /// Serial number assigned to a Task terminal (the `TerminalDock` name tag). Monotonically increasing in the process = closed numbers are never reused
    /// (so `FleetPane::Shell { id }` cannot point at a different PTY). PTYs do not survive restarts, so this is not persisted.
    next_terminal_id: u64,
    show_left: bool,
    show_bottom: bool,
    show_settings: bool,
    /// Whether the left dock is switched to the herd sidebar (fleet / status list, M14). Exclusive with todo/git (explorer is default).
    show_herd: bool,
    /// Fleet mode (full screen = herd + lineage graph + grid + news, M14). Replaces the normal view.
    fleet_mode: bool,
    /// Search field of the Chat list (a proper IME-aware `EditorView::plain`).
    chat_search: Entity<EditorView>,
    /// Row menu of the Chat list (right-click).
    chat_menu: Option<chat_view::ChatMenuState>,
    /// Confirmation before deletion (ids of chats whose folders still contain files).
    chat_delete_confirm: Option<String>,
    /// Id of the chat whose right-hand tab has already been synced (to detect a change of the viewed chat).
    chat_shown: Option<String>,
    /// Thread color of the currently viewed chat (`accent()` has no `cx`, so it is cached here).
    chat_accent: Option<Hsla>,
    /// Restored: the last viewed chat. When Chat is first opened, return there once.
    chat_restore: Option<String>,
    /// Editor thread opened to the right of Chat (that project's Agent panel; None = closed).
    /// A window to watch progress, approve and reply without leaving Chat (user request 2026-11-12).
    chat_peek: Option<Entity<AgentPanel>>,
    /// Whether the last touched surface was the right thread (the target of ⌘W; cleared by clicking a conversation or artifact).
    chat_peek_active: bool,
    /// An operation needing the editor area (file, diff, history, ⤢) arrived from the right thread: move to that project's
    /// Editor, then handle it. Panel events have no Window, so this happens in the next effect cycle.
    pending_chat_peek_handoff: Option<Entity<AgentPanel>>,
    /// Whether the Chat list's "editor threads" are folded (for this session only).
    chat_editor_threads_collapsed: bool,
    /// Files the agent said it would touch in this turn (picked up when the turn ends).
    chat_touched: Vec<PathBuf>,
    /// Reservation to enter Chat mode on restore (consumed in a render that has a Window).
    pending_chat_mode: bool,
    /// Fleet grid cells (mock `.acell`, add/remove with ＋/×, M14 #3). **Only for the current repository**.
    fleet_cells: Vec<FleetPane>,
    /// ＋ Task dialog (modal while Some, FLEET §4.1).
    new_task: Option<new_task_dialog::NewTaskDialog>,
    /// Captain's breakdown proposals shown in the action queue (FLEET §5.5). A mirror of the DB (`captain_proposals`).
    captain_proposals: Vec<captain_proposals::CaptainProposal>,
    /// Captain's recommendation for an awaiting-approval request (end of FLEET §5.5). Kept on screen only, together with which Task and which request it belongs to
    /// (like the pending approval, it does not survive restarts).
    captain_recommendations: Vec<captain_recommendations::CaptainRecommendation>,
    /// The ledger's last sequence number included in the message currently being sent to Captain (per repository). When Captain's turn
    /// finishes, write "read up to" this position to the DB (if it crashes mid-way, deliver the same events again; §5.3).
    captain_inflight: HashMap<String, i64>,
    /// Repositories whose wake-up requests are being batched for 2 seconds (folds consecutive transitions of the same Task into one message).
    captain_wake_scheduled: std::collections::HashSet<String>,
    /// Number of times Captain was woken since the last conversation handoff (per repository, §5.6).
    captain_wakes_since_rotation: HashMap<String, u32>,
    /// Recent directives (per repository, newest at the end, at most 5). After a conversation handoff, pass the continuation with a preamble (§5.9).
    captain_recent: HashMap<String, std::collections::VecDeque<String>>,
    /// Whether the bridge's conversation pane shows the "Appoint Captain" surface (when ⌘0 / the ⚑ tab is pressed with no Captain appointed).
    captain_appointing: bool,
    /// Number of stage columns, 1..=3 (⌘⇧1/2/3, §3.4). Reduced at render time if there is not enough width.
    stage_columns: usize,
    /// Actual width of the center (updated in render). Max columns = as many as fit without going below 420px per card.
    stage_width: f32,
    /// Pinned Tasks (◫, arranged from the left, at most 3). The selected Task fills a missing slot at the end.
    stage_pinned: Vec<SpaceId>,
    /// Tab selected per Task card (thread / changes / terminal / files).
    stage_tabs: HashMap<SpaceId, FleetPane>,
    /// Which repository's fleet `fleet_cells` holds (`ProjectSlot::repository_key`). `None` = not laid out yet.
    /// Also records whether auto-layout from lanes is **already done** (2026-07-27). The old implementation did "seed if empty",
    /// so on the frame after closing the last card with ×, all cells came back (user report:
    /// "pressing × doesn't remove it"). Empty can also be a user-chosen state = do not decide based on emptiness.
    fleet_repository: Option<String>,
    /// Fleets folded when crossing repositories (key = `repository_key`). On return, restore the ＋/× results
    /// as-is (do not re-lay-out on every switch; closed cells stay closed).
    fleet_grids: HashMap<String, Vec<FleetPane>>,
    /// A repository's `git worktree list` (key = `repository_key`, O21). Source of the Fleet sidebar's "External
    /// worktrees" and "Missing" sections. Re-read when opening Fleet, switching rails, creating / deleting a worktree,
    /// or bringing the window forward (no polling). `None` = still reading.
    fleet_worktrees: HashMap<String, Option<Vec<project::GitWorktree>>>,
    /// Whether "External worktrees" are folded (O21; toggle via the heading).
    hide_external_worktrees: bool,
    /// Task filter field in the Fleet sidebar (O21; shown when there are many Tasks or while it contains text).
    fleet_filter: Entity<EditorView>,
    /// Copy of the filter words (whitespace only = no filtering).
    fleet_filter_query: String,
    /// Task sort order in the Fleet sidebar (O21; default is rail order).
    fleet_sort: fleet_sidebar::FleetSort,
    /// Scroll state of the Fleet sidebar's Task list (the `overflow_y_scroll` div).
    fleet_task_scroll: gpui::ScrollHandle,
    /// Auto-hiding scrollbar of the Fleet sidebar's Task list.
    fleet_task_scrollbar: ui::ScrollbarState,
    /// Tasks selected with ⌘ / ⇧ click in the Fleet sidebar (O21, in click order). Batch-pause them,
    /// place them on the stage, or hand them to cleanup. A plain click clears the selection.
    fleet_selection: Vec<SpaceId>,
    /// Start of the ⇧-click range (the last Task pressed with ⌘ / ⇧).
    fleet_selection_anchor: Option<SpaceId>,
    /// Worktree being imported (turned into a Task when opened on the rail, O21).
    adopt_as_task: std::collections::HashSet<PathBuf>,
    /// ＋ Task requests that failed preparation and were not sent (O20). Send with "Retry preparation" / "Skip preparation and start".
    /// Only while running (after a restart, rewrite from the Task's name).
    pending_task_prompts: HashMap<SpaceId, String>,
    /// Agent to send the above request to (chosen by fan-out, or the default; O23).
    pending_task_agents: HashMap<SpaceId, String>,
    /// If the above request is the delegation text of a Captain proposal row, that row's record (R09). Mark the row successful when the request is sent,
    /// and close the row when the Task is cleaned up.
    held_proposal_rows: HashMap<SpaceId, storage::ProposalRowRecord>,
    /// Tasks and files that conflicted during the integration dry run (O19). The Task's "Next" becomes "Have the agent fix conflicts".
    /// Removed once requested (the later "Integration" dry-runs again). Only while running.
    task_conflicts: HashMap<SpaceId, Vec<String>>,
    /// Tasks whose integration was refused due to local changes in the integration target, and a one-line reason (naming the file, 2026-10-03).
    /// While merge_ready, shown as a warn row on the action-needed card. Cleared when "Integration" is pressed again. Only while running.
    task_integration_blocked: HashMap<SpaceId, SharedString>,
    /// Tasks being created (the row while the worktree and prep script run, O20). Failed ones remain
    /// until retried or closed. Only while running.
    task_creations: Vec<task_creation::TaskCreation>,
    /// Serial number of the above row (the last one assigned).
    next_task_creation_id: u64,
    /// Test: when a Captain proposal row reaches this marker, pretend mycoder crashed and stop that turn
    /// (how R09 is verified; the record and git are left as they were at that point).
    #[cfg(test)]
    proposal_row_crash: Option<(
        captain_proposals::ProposalRowKey,
        captain_proposals::RowCheckpoint,
    )>,
    /// Focus of the Control tab (⏎ = go to the head of the queue; a foothold for keymap context "FleetControl").
    control_focus: FocusHandle,
    /// Whether the solo (Integration repository) threads are expanded in the Fleet-mode herd.
    /// **Default false = folded** (Tasks are the stars in Fleet; user pointed this out 2026-07-24). Toggle by clicking the heading.
    herd_solo_expanded: bool,
    /// Whether the thread list is filtered to just awaiting-confirmation (awaiting you + unconfirmed).
    herd_to_check: bool,
    /// Renaming a Task display name by double-click (herd heading / cell header). Same shape as thread-tab renaming.
    task_renaming: Option<TaskRenaming>,
    /// Renaming a terminal tab (O24, double-click).
    terminal_renaming: Option<terminal_rename::TerminalRenaming>,
    /// Callable-from-anywhere terminal (O24, C13). Absent until first invoked (no shell is started).
    floating_terminal: Option<terminal_float::FloatingTerminal>,
    /// Conflicts in the active editor (O19, E05; recounted per version).
    conflicts: Option<conflicts::ConflictCache>,
    /// Surface showing conflicts side by side (only while open, O19).
    conflict_view: Option<conflicts::ConflictView>,
    /// Focus to give an input opened via a window-less path (panel events) (`process_pending_shell_effects`).
    focus_next_frame: Option<FocusHandle>,
    /// Font picker requested by "Choose…" in settings (a settings key; opened in post-processing because it needs a Window).
    pending_font_picker: Option<&'static str>,
    /// Shell picker requested by "Choose…" in settings (opened in post-processing because it needs a Window, O25).
    pending_shell_picker: bool,
    /// Finished the first-run walkthrough: if there is an agent to use, prepare a thread with focus on its input
    /// (at the end of the effect cycle, since a Window is needed; UI-SPEC §12 "Onboarding").
    pending_first_thread: bool,
    /// "Choose a shell and open new" picker requested by a terminal's "▾" (the requesting dock; opened in post-processing because a Window is needed).
    pending_terminal_shell_menu: Option<Entity<terminal_view::TerminalDock>>,
    /// Menu for adding/removing statusbar items (at the right-click location, O27).
    statusbar_menu: Option<Point<gpui::Pixels>>,
    /// Project whose details are shown (O21, right-click "Details…").
    task_details: Option<usize>,
    /// Reservation to rename an auto-named branch (O23, A23, per Task SpaceId; only while running).
    auto_branches: HashMap<SpaceId, task_creation::AutoBranch>,
    /// Lineage graph view (fan / river / tree / cards, M14 #4).
    graph_view: GraphView,
    /// Fleet cell's ⋯ menu (the four cleanup levels on one screen, 2026-07-27).
    fleet_cell_menu: Option<FleetCellMenuState>,
    /// Fleet bottom tabs (news / terminal, 2026-07-27).
    fleet_bottom_view: FleetBottomView,
    /// Whether only the AI panel is full-screen in solo mode (2026-07-27). The rail is kept (so project switching and
    /// the way back are not lost). The editor column, explorer and bottom dock are folded.
    agent_full_screen: bool,
    /// Full-screen toggle request from an AgentPanel button. A child-event subscription has no `Window`, so
    /// hand it to common handling with a Window in the next effect cycle. An even number of requests cancels out.
    pending_agent_full_screen_toggle: bool,
    /// Bottom strip height (px). Changes by dragging the top edge. Shared by news/terminal (same strip).
    bottom_height: f32,
    resizing_bottom: bool,
    /// Fraction of a Task card taken by the side pane (drag the divider with the conversation; common to all cards).
    side_pane_ratio: f32,
    /// Whether the side-pane divider is being dragged. `(starting fraction, card width px)`.
    resizing_side: Option<(f32, f32)>,
    resize_start_y: f32,
    resize_start_height: f32,
    /// Whether the 30-second clock that updates relative times ("N minutes ago" for start/last input) only while Fleet/herd is visible is running
    /// (prevents multiple instances; stops itself on the next tick once both are closed = protects the idle budget, M14).
    fleet_clock: bool,
    settings_view: Entity<settings::SettingsView>,
    pending_settings_command: Option<(String, String)>,
    /// Settings screen's "Open settings.json". The subscription has no Window, so handle it at the end of the effect cycle.
    pending_open_settings_json: bool,
    /// A path received via IPC (`open` in control_ipc) from the `mycodercli` CLI. The handler has no Window, so
    /// route it at the end of the effect cycle to `open_external_paths` (the same entry point as Finder-originated paths).
    pending_external_open: Vec<PathBuf>,
    /// Jump to a line from `mycodercli <path>:<line>[:<column>]` (0-based line/column). After `pending_external_open`
    /// opens the file, reveal the position in the same effect cycle.
    pending_external_goto: Vec<(PathBuf, usize, usize)>,
    confetti: bool,
    resize_start_x: f32,
    resize_start_width: f32,
    explorer_width: f32,
    resizing_explorer: bool,
    /// Scroll state of the explorer tree (a virtualized `uniform_list`). Used to bring the naming input row
    /// into view (unrendered rows are not drawn = the input would be invisible).
    explorer_scroll: gpui::UniformListScrollHandle,
    /// Auto-hiding scrollbar of the explorer tree.
    explorer_scrollbar: ui::ScrollbarState,
    /// Auto-hiding scrollbar of the herd (thread list).
    herd_scrollbar: ui::ScrollbarState,
    /// Explorer focus (installed by `explorer_view.rs`'s root div via `track_focus`).
    /// Only while focus is here does ⌘Z undo a file operation (keymap `Explorer` context, H30).
    /// ⌘Z with focus in the editor remains the editor's undo.
    explorer_focus: FocusHandle,
    /// A file just opened by clicking in the explorer. Focus moves to the editor, so ⌥⌘C during this time
    /// copies that file's path like Finder, not `path:line`. Clicking elsewhere or typing in the editor
    /// clears this (2026-09-30).
    explorer_clicked_file: Option<PathBuf>,
    should_move_window: bool,
    /// Drag state of a rail item (index, press position, threshold-exceeded flag). Releasing outside the window
    /// gives a pseudo tear-off = a new window there (M13; gpui does not support real tear-off, see DECISIONS).
    rail_drag: Option<(usize, Point<gpui::Pixels>, bool)>,
    /// Rail focus (installed by `rail_view.rs`'s root div via `track_focus`).
    /// Only while focus is here do **plain ↑/↓ switch projects** (user request 2026-09-12:
    /// "I want to poke the rail and move with just up/down"). Previously a `rail_active` flag disguised tab switching (⌘{ ⌘})
    /// as project switching, but that hidden mode changed a key's meaning based on press history, so it was removed.
    ///
    /// Adding plain ↑/↓ to the keymap is not an option: gpui resolves context-less bindings as **deepest**
    /// (`Keymap::binding_enabled`), which would kill caret movement in the editor everywhere. Conversely,
    /// adding them to the Workspace context loses to the Editor context. **Giving real focus
    /// to the rail, removing the editor from the dispatch path**, is the only way (`on_rail_key_down`).
    rail_focus: FocusHandle,
    /// Key target for the thread list (↑↓ switches threads).
    threads_focus: FocusHandle,
    /// List of thread-list slots (draws only visible slots).
    herd_list: gpui::ListState,
    /// Slot order already communicated to the list. Compared during render; only changed slots are re-measured.
    herd_list_shape: std::cell::RefCell<Vec<herd_view::HerdGroupShape>>,
    /// Position of the selected row (scroll to it if not visible).
    herd_current_row_bounds: std::rc::Rc<std::cell::Cell<gpui::Bounds<gpui::Pixels>>>,
}

struct WorkspaceOverlays {
    picker: Option<Entity<Picker>>,
    picker_mode: PickerMode,
    picker_files: Vec<PathBuf>,
    picker_themes: Vec<(SharedString, ThemeSource)>,
    /// Font picker rows (installed fonts) and the settings key to write the chosen font to (O27).
    picker_fonts: Vec<String>,
    picker_font_key: &'static str,
    /// Shell picker rows (installed shells, O25).
    picker_shells: Vec<terminal_settings::ShellChoice>,
    /// Dock to open in "Choose a shell and open new" (`None` when choosing a settings shell).
    picker_shell_dock: Option<gpui::WeakEntity<terminal_view::TerminalDock>>,
    /// Rows for agents added in settings among the palette's "New thread (…)" entries (display names, H1). Row ids are
    /// sequential from [`overlays::PALETTE_CUSTOM_AGENT_ROW`] (so they never collide with command-registry ids).
    picker_agent_threads: Vec<SharedString>,
    theme_before_preview: Option<Theme>,
    /// Picker input (a proper IME-aware `EditorView::plain`). Its contents are copied into the Picker's query.
    picker_input: Option<Entity<EditorView>>,
    /// Picker notification and input subscriptions (dropped together on close).
    picker_subscriptions: Vec<Subscription>,
    color_picker: Option<ColorPickerState>,
    rail_menu: Option<RailMenuState>,
    /// Editor tab right-click menu.
    tab_menu: Option<TabMenuState>,
    /// Worktree deletion confirmation dialog (2026-07-27). Asks git what will be lost and shows it.
    worktree_delete: Option<worktree_delete::WorktreeDeleteConfirm>,
    /// Confirmation on ⌘Q / closing the last window (O4). Opens only when something is running.
    quit_confirm: Option<quit_guard::QuitConfirmState>,
    add_project_dialog_open: bool,
    pending_project_switch: Option<usize>,
    /// Keyboard shortcut list overlay. `Some(focus)` = open (holds focus to receive Escape).
    shortcut_sheet: Option<FocusHandle>,
    /// Editing state of the key-binding screen (while the shortcut list is open, O27).
    keymap_editing: Option<keymap_editing::KeymapEditing>,
    /// About modal ("About mycoder" / "Check for updates…" menu). Focus likewise receives Escape.
    about: Option<FocusHandle>,
    /// Usage popover (from the statusbar chip, O11).
    usage_popover: Option<usage_view::UsagePopoverState>,
    /// Ports (O5; Some only while open).
    ports: Option<ports::PortsState>,
    /// Notification history list (titlebar bell, O13; Some only while open).
    inbox: Option<inbox::InboxPopoverState>,
    /// Resources (memory and processes, O22; Some only while open).
    resources: Option<resources::ResourcesState>,
    /// Cleanup (end Tasks in bulk / delete worktrees, O22; Some only while open).
    cleanup: Option<cleanup::CleanupState>,
    /// Usage stats screen (palette "Usage: Open stats", O11).
    usage_stats: Option<usage_view::UsageStatsState>,
    /// Thread history (⌘⇧H, O15). This project's threads, agents' past conversations, full-text search.
    thread_history: Option<history_view::ThreadHistoryState>,
    /// Only at the moment of keyboard project switching (⌃⌘↑↓ / ⌘1..9), flash the destination name
    /// large in the center (colors hint at it, but confirm by name; user request 2026-09-01).
    project_flash: Option<ProjectFlash>,
    /// Flash generation number. Check so that an old auto-off timer does not erase a newer display during rapid presses.
    project_flash_gen: u32,
}

/// Contents of the project-switch flash (fixed and cached at switch time; render only reads it).
struct ProjectFlash {
    name: SharedString,
    /// ⎇ Branch (resolved in the same `branch` → `worktree_branch` order as the destination chip).
    branch: Option<SharedString>,
    color: Hsla,
    generation: u32,
}

struct NotificationCenter {
    /// Bottom-right toasts (newest at the end, at most 4). Click destination is `ToastAction`.
    toasts: Vec<notifications::Toast>,
    toast_gen: u32,
    /// Log path of the previous crash (picked up once at startup from the pending marker, M13).
    /// While Some, a ⚠ chip in the statusbar → click opens a bug-report issue and clears it.
    crash_notice: Option<PathBuf>,
    /// News feed (Control P2): a time-series log shaped like `task_events` (newest first).
    /// Backfilled from the DB at startup; afterwards accumulated live in the same place that writes task_events.
    /// **Captain's directives also land here in the same shape** (auditable news, FLEET §5.6).
    news: Vec<NewsItem>,
    /// Notification history (bell, O13). Oldest first, newest `inbox::INBOX_LIMIT` items.
    inbox: Vec<inbox::InboxItem>,
}

/// One news row (format of the mock `fleet-dashboard.html` bottom strip): time + attribution chip + **bold name** + event text.
#[derive(Clone)]
pub(crate) struct NewsItem {
    pub at_ms: i64,
    /// Attribution chip color (thread color / TaskSpace color). **Color identifies, shape types** (Captain uses a round chip).
    pub color: Hsla,
    /// Bold part (task name / thread name / "Captain").
    pub title: SharedString,
    pub text: SharedString,
    pub kind: NewsKind,
    /// Which Task the event belongs to (click to go there, O13). None for Captain's directives (click goes to Captain).
    pub space: Option<SpaceId>,
}

/// News event kind (same vocabulary as task_events' kind; Captain's directives use the same log).
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum NewsKind {
    PhaseChange,
    Permission,
    Digest,
    Integration,
    /// Captain's directive (round chip, FLEET §5.6).
    Captain,
    HumanSend,
}

struct WorkspacePersistence {
    /// Writer of the window session. None = this window is not persisted (offscreen capture / tests).
    session_writer: Option<WindowSessionWriter>,
    storage: Option<storage::Storage>,
}

struct UpdateController {
    status: Option<(updater::UpdateInfo, UpdateState)>,
}

pub struct Workspace {
    project_sessions: ProjectSessions,
    /// Theme applied to the screen (`theme_base` with the settings' `theme_overrides` applied).
    theme: Theme,
    /// Theme before overrides were applied. When only color overrides changed, reapply to this (without reloading the theme).
    theme_base: Theme,
    focus_handle: FocusHandle,
    chrome: ChromeState,
    overlays: WorkspaceOverlays,
    notifications: NotificationCenter,
    persistence: WorkspacePersistence,
    updater: UpdateController,
    /// Whether this window is active (the OS key window). Updated from render and window-activation notifications. For Control's
    /// mascot etc., used to decide when to stop "motion" and whether to post OS notifications (O12).
    window_active: bool,
    /// A 1 Hz clock only for elapsed seconds and awaiting-approval display. The mascot's 5/10 fps clock is a separate child Entity.
    visual_tick: u64,
    visual_ticker: bool,
    /// Fleet-level ✳ summary (Tier 2, P4). Generated one-shot with a 5s debounce after transitions that affect the queue.
    /// **Does not overwrite state** (numbers and queues are the fact layer; this is text attached to the Captain bar).
    control_summary: Option<SharedString>,
    /// Debounce generation for the summary (only the latest transition triggers generation).
    control_summary_gen: u32,
    /// `on_focus_lost` is registered exactly once, in the first render that has a Window.
    focus_recovery_installed: bool,
    /// The element GPUI had focused at the last render. Used as a signal to take OS keyboard focus back from the native WebView
    /// (focus moved = a key action moved to another surface).
    last_focused: Option<FocusHandle>,
    /// Which entry of `sources` at construction `projects[i]` came from. Failed sources are skipped, so
    /// tab-list restore (`restore_open_file`) goes through this map. Cleared after one use.
    restored_source_map: Vec<usize>,
    /// This window's handle (cached in render). In situations without a Window (panel events), used to decide
    /// "are we looking at this window now" for OS notifications (O12).
    window_handle: Option<gpui::AnyWindowHandle>,
    /// Generation of the auto-save reservation when editing stops (only the last edit's reservation saves, O26).
    auto_save_generation: u64,
}

/// Project color picker state (a curated swatch set for identification + arbitrary hex input).
/// Hex input works like rename (accumulate keystrokes directly into a String).
struct ColorPickerState {
    /// Rail index of the target project.
    project_index: usize,
    /// Popover position (right-click location or the active item's anchor).
    position: Point<gpui::Pixels>,
    /// String being edited for arbitrary hex input (without `#`, 0-9a-fA-F, up to 6 digits).
    hex: String,
    /// Focus for capturing keystrokes.
    focus: FocusHandle,
}

impl Deref for Workspace {
    type Target = ProjectSession;

    fn deref(&self) -> &Self::Target {
        &self.project_sessions
    }
}

impl DerefMut for Workspace {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.project_sessions
    }
}

fn breadcrumb_text(root: Option<&Path>, path: Option<&Path>) -> String {
    let Some(path) = path else {
        return String::new();
    };
    let relative = match root.and_then(|root| path.strip_prefix(root).ok()) {
        Some(relative) => relative,
        None => {
            return path
                .file_name()
                .map(|name| name.to_string_lossy().to_string())
                .unwrap_or_default();
        }
    };
    relative
        .components()
        .map(|component| component.as_os_str().to_string_lossy().to_string())
        .collect::<Vec<_>>()
        .join(" › ")
}

/// Whether a Task name is still a placeholder ("Task" / "Task <number>"). Determines AI naming handoff (2026-07-24).
pub(crate) fn is_placeholder_task_title(title: &str) -> bool {
    title == "Task"
        || title
            .strip_prefix("Task ")
            .is_some_and(|rest| !rest.is_empty() && rest.chars().all(|c| c.is_ascii_digit()))
}

/// Folder names for the last `max` levels of a path (excluding root `/`). For explorer breadcrumbs of parent levels.
/// Titlebar beacon dot. Repeated status animation is consolidated in the mascot; this is a static indicator.
fn beacon_dot(_id: impl Into<gpui::ElementId>, color: Hsla, running: bool) -> gpui::AnyElement {
    let base = if running { color } else { color.alpha(0.5) };
    div()
        .size(px(8.))
        .rounded(px(4.))
        .flex_none()
        .bg(base)
        .into_any_element()
}

/// Thread status → display label (shared by beacon / footer rollup / ⌘O / herd, i18n).
pub(crate) fn activity_label(activity: agent_panel::ThreadActivity) -> SharedString {
    use agent_panel::ThreadActivity;
    match activity {
        ThreadActivity::Working => i18n::t!("agent.state_working").into(),
        ThreadActivity::Blocked => i18n::t!("agent.state_blocked").into(),
        ThreadActivity::Done { interrupted: false } => i18n::t!("agent.state_done").into(),
        ThreadActivity::Done { interrupted: true } => {
            i18n::t!("agent.state_done_interrupted").into()
        }
        ThreadActivity::Idle => i18n::t!("agent.state_idle").into(),
    }
}

/// One line "Started N minutes ago · Last input N minutes ago" (shared by herd rows / Fleet cell status rows, M14).
/// Shows at a glance when it started and when input last happened. If there is no input yet, show only "Started …".
pub(crate) fn thread_times_label(
    created_at_ms: i64,
    last_input_at_ms: Option<i64>,
) -> SharedString {
    let started =
        i18n::t!("time.started", "when" => agent_panel::relative_time_label(created_at_ms));
    match last_input_at_ms {
        Some(last_input_at_ms) => SharedString::from(format!(
            "{started} · {}",
            i18n::t!("time.last_input", "when" => agent_panel::relative_time_label(last_input_at_ms))
        )),
        None => SharedString::from(started),
    }
}

/// Icon colors by extension (for identification; reuses the theme's syntax palette = color-based orientation).
fn file_type_color(name: &str, theme: &Theme) -> Hsla {
    let extension = name.rsplit('.').next().unwrap_or("").to_lowercase();
    let syntax = &theme.syntax;
    match lang::language_for_name(name) {
        Some(lang::LanguageId::Rust) => syntax.number,
        Some(lang::LanguageId::Toml | lang::LanguageId::Yaml | lang::LanguageId::Json) => {
            syntax.function
        }
        Some(lang::LanguageId::Markdown) => theme.fg2,
        Some(
            lang::LanguageId::TypeScript | lang::LanguageId::Tsx | lang::LanguageId::JavaScript,
        ) => syntax.type_,
        Some(lang::LanguageId::Python | lang::LanguageId::Go | lang::LanguageId::Bash) => {
            syntax.string
        }
        Some(lang::LanguageId::Html | lang::LanguageId::Css) => syntax.keyword,
        Some(lang::LanguageId::C | lang::LanguageId::Cpp) => syntax.type_,
        // Highlight languages added in O30 keep the default color until dedicated icons are provided.
        Some(
            lang::LanguageId::Java
            | lang::LanguageId::Ruby
            | lang::LanguageId::Php
            | lang::LanguageId::Sql
            | lang::LanguageId::Dockerfile
            | lang::LanguageId::Lua
            | lang::LanguageId::Elixir
            | lang::LanguageId::Zig
            | lang::LanguageId::Make
            | lang::LanguageId::CMake
            | lang::LanguageId::Protobuf
            | lang::LanguageId::GraphQl,
        ) => theme.fg1,
        None if matches!(
            extension.as_str(),
            "png" | "jpg" | "jpeg" | "gif" | "svg" | "webp" | "ico"
        ) =>
        {
            syntax.macro_
        }
        None if matches!(extension.as_str(), "txt" | "log") => theme.fg2,
        None => theme.fg1,
    }
}

/// Gets an SVG icon path from a file name (and whether it is a directory). Language logos = Simple Icons (CC0),
/// folders/generic = Lucide (ISC). Extension detection follows `lang`'s language table; only things identifiable by name
/// (Dockerfile, .git*) are picked up first. Unknown extensions fall back to the generic file icon.
fn file_icon_path(name: &str, is_dir: bool, is_expanded: bool) -> &'static str {
    if is_dir {
        return if is_expanded {
            "icons/folder-open.svg"
        } else {
            "icons/folder.svg"
        };
    }
    let lower = name.to_ascii_lowercase();
    if lower == "dockerfile" || lower.starts_with("dockerfile.") || lower.ends_with(".dockerfile") {
        return "icons/file-docker.svg";
    }
    if lower.starts_with(".git") {
        // .gitignore / .gitattributes / .gitmodules etc. (git files without an extension).
        return "icons/file-git.svg";
    }
    let extension = lower.rsplit('.').next().unwrap_or("");
    match lang::language_for_name(name) {
        Some(lang::LanguageId::Rust) => "icons/file-rust.svg",
        Some(lang::LanguageId::JavaScript) => "icons/file-javascript.svg",
        Some(lang::LanguageId::TypeScript) => "icons/file-typescript.svg",
        Some(lang::LanguageId::Tsx) => "icons/file-tsx.svg",
        Some(lang::LanguageId::Python) => "icons/file-python.svg",
        Some(lang::LanguageId::Go) => "icons/file-go.svg",
        Some(lang::LanguageId::Json) => "icons/file-json.svg",
        Some(lang::LanguageId::Yaml) => "icons/file-yaml.svg",
        Some(lang::LanguageId::Toml) => "icons/file-toml.svg",
        Some(lang::LanguageId::Html) => "icons/file-html.svg",
        Some(lang::LanguageId::Css) => "icons/file-css.svg",
        Some(lang::LanguageId::Markdown) => "icons/file-markdown.svg",
        Some(lang::LanguageId::Bash) => "icons/file-shell.svg",
        Some(lang::LanguageId::C) => "icons/file-c.svg",
        Some(lang::LanguageId::Cpp) => "icons/file-cpp.svg",
        Some(lang::LanguageId::Dockerfile) => "icons/file-docker.svg",
        // Highlight languages added in O30 fall back to the generic file icon until dedicated icons are provided.
        Some(
            lang::LanguageId::Java
            | lang::LanguageId::Ruby
            | lang::LanguageId::Php
            | lang::LanguageId::Sql
            | lang::LanguageId::Lua
            | lang::LanguageId::Elixir
            | lang::LanguageId::Zig
            | lang::LanguageId::Make
            | lang::LanguageId::CMake
            | lang::LanguageId::Protobuf
            | lang::LanguageId::GraphQl,
        ) => "icons/file-generic.svg",
        None if matches!(
            extension,
            "png" | "jpg" | "jpeg" | "gif" | "svg" | "webp" | "ico" | "bmp" | "avif"
        ) =>
        {
            "icons/file-image.svg"
        }
        None if matches!(extension, "txt" | "log" | "text") => "icons/file-text.svg",
        None => "icons/file-generic.svg",
    }
}

/// Explorer file/folder icon (SVG, monochrome mask). Shape distinguishes the type; color is
/// applied subtly via `file_type_color` (folders use the folder color). Placed in a fixed-width slot to align names.
fn file_icon(name: &str, is_dir: bool, is_expanded: bool, theme: &Theme) -> impl IntoElement {
    let color = if is_dir {
        theme.folder_icon()
    } else {
        file_type_color(name, theme)
    };
    div()
        .flex_none()
        .w(px(16.))
        .flex()
        .items_center()
        .justify_center()
        .child(
            svg()
                .path(file_icon_path(name, is_dir, is_expanded))
                .size(px(14.))
                .text_color(color),
        )
}

/// Larger icon for the icon grid (about twice [`file_icon`]).
fn icon_large(name: &str, is_dir: bool, theme: &Theme) -> impl IntoElement {
    let color = if is_dir {
        theme.folder_icon()
    } else {
        file_type_color(name, theme)
    };
    div().flex().items_center().justify_center().child(
        svg()
            .path(file_icon_path(name, is_dir, false))
            .size(px(30.))
            .text_color(color),
    )
}

impl Focusable for Workspace {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        match self.active_editor() {
            Some(editor) => editor.read(cx).focus_handle(cx),
            None => self.focus_handle.clone(),
        }
    }
}

impl Workspace {
    /// Clock bundling the Control mascot's 10 fps and the low-frequency awaiting-approval pulse (2 fps when alone).
    /// Stops itself on the next tick when its target is not visible or the window becomes inactive.
    fn ensure_visual_ticker(&mut self, cx: &mut Context<Self>) {
        if self.visual_ticker {
            return;
        }
        self.visual_ticker = true;
        cx.spawn(async move |workspace, cx| loop {
            let next_delay = workspace.update(cx, |workspace, cx| {
                let attention_visible = workspace.waiting_thread.is_some();
                if !workspace.window_active || !attention_visible {
                    workspace.visual_ticker = false;
                    return None;
                }
                workspace.visual_tick = workspace.visual_tick.wrapping_add(1);
                cx.notify();
                Some(std::time::Duration::from_secs(1))
            });
            let Ok(Some(delay)) = next_delay else {
                break;
            };
            cx.background_executor().timer(delay).await;
        })
        .detach();
    }

    /// Whether post-processing of child events requiring a Window is pending.
    ///
    /// A child subscription receives no `Window`, so it is not run during render; instead it is batched at the end
    /// of the current effect cycle. This keeps root Render free of state changes and I/O.
    fn has_pending_shell_effects(&self) -> bool {
        self.chrome.pending_agent_full_screen_toggle
            || self.chrome.pending_chat_peek_handoff.is_some()
            || self.chrome.pending_settings_command.is_some()
            || self.chrome.pending_open_settings_json
            || !self.chrome.pending_external_open.is_empty()
            || !self.chrome.pending_external_goto.is_empty()
            || self.pending_transient_tab.is_some()
            || self.pending_open_history
            || self.overlays.pending_project_switch.is_some()
            || self.pending_navigation.is_some()
            || self.pending_preview.is_some()
            || self.pending_web_url.is_some()
            || self.chrome.pending_chat_mode
            || self.pending_close_clean_tabs
            || self.pending_open_git_diff.is_some()
            || self.pending_stage_hunk.is_some()
            || self.chrome.focus_next_frame.is_some()
            || self.conflict_view_is_stale()
            || self.chrome.pending_font_picker.is_some()
            || self.chrome.pending_shell_picker
            || self.chrome.pending_first_thread
            || self.chrome.pending_terminal_shell_menu.is_some()
    }

    fn process_pending_shell_effects(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // At the top: so that the session after moving to the Editor sees pending_navigation etc. in the same effect cycle.
        if let Some(panel) = self.chrome.pending_chat_peek_handoff.take() {
            self.hand_chat_peek_to_editor(panel, window, cx);
        }
        // Give focus to an input opened via a window-less path (panel events) and to the return target after closing.
        if let Some(focus) = self.chrome.focus_next_frame.take() {
            window.focus(&focus, cx);
        }
        // Side-by-side conflict view: close if the tab it opened with is gone or there are no conflicts to show (O19).
        if self.conflict_view_is_stale() {
            self.close_conflict_view(window, cx);
        }
        if let Some(key) = self.chrome.pending_font_picker.take() {
            self.open_font_picker(key, window, cx);
        }
        if self.chrome.pending_shell_picker {
            self.chrome.pending_shell_picker = false;
            self.open_shell_picker(window, cx);
        }
        if let Some(dock) = self.chrome.pending_terminal_shell_menu.take() {
            self.open_new_terminal_shell_picker(dock, window, cx);
        }
        if self.chrome.pending_agent_full_screen_toggle {
            self.chrome.pending_agent_full_screen_toggle = false;
            self.toggle_agent_full_screen_state(window, cx);
        }
        if let Some((command, title)) = self.chrome.pending_settings_command.take() {
            self.open_command_terminal(&command, &title, window, cx);
        }
        if self.chrome.pending_open_settings_json {
            self.chrome.pending_open_settings_json = false;
            self.open_user_settings_json(window, cx);
        }
        if !self.chrome.pending_external_open.is_empty() {
            let paths = std::mem::take(&mut self.chrome.pending_external_open);
            self.open_external_paths(paths, window, cx);
        }
        // Show that line in the just-opened file (or bring its tab forward if already open).
        for (path, row, column) in std::mem::take(&mut self.chrome.pending_external_goto) {
            self.open_file_then(path, window, cx, move |editor, cx| {
                editor.reveal_position(row, column, cx);
            });
        }
        if let Some((title, buffer)) = self.pending_transient_tab.take() {
            self.open_transient_tab(title, buffer, window, cx);
        }
        if self.pending_open_history {
            self.pending_open_history = false;
            self.open_thread_history(&ThreadHistory, window, cx);
        }
        if let Some(index) = self.overlays.pending_project_switch.take() {
            self.switch_project(index, window, cx);
        }
        // Place after switching (prepare a thread in the panel of the folder chosen in step 3).
        if std::mem::take(&mut self.chrome.pending_first_thread) {
            self.open_first_thread(window, cx);
        }
        if let Some((path, line, column)) = self.pending_navigation.take() {
            self.record_nav_position(cx);
            self.open_file_then(path, window, cx, move |editor, cx| {
                editor.reveal_position(line, column, cx);
            });
        }
        if std::mem::take(&mut self.chrome.pending_chat_mode) {
            self.set_chat_mode(true, window, cx);
        }
        if std::mem::take(&mut self.pending_close_clean_tabs) {
            // Chat: the viewed chat changed. Close the previous chat's artifacts (keep unsaved edits and
            // pinned tabs).
            for index in (0..self.tabs.len()).rev() {
                if !self.tabs[index].is_dirty(cx) && !self.tabs[index].pinned {
                    self.close_tab_at(index, window, cx);
                }
            }
        }
        if let Some(path) = self.pending_preview.take() {
            let keeps_focus = std::mem::take(&mut self.pending_preview_keeps_focus);
            self.record_nav_position(cx);
            let kind = chat_core::folder::preview_kind(&path);
            self.open_file_then(path, window, cx, move |editor, cx| match kind {
                Some(chat_core::folder::PreviewKind::Markdown) => {
                    editor.set_rendered_markdown(true, cx)
                }
                _ => editor.set_rendered_html(true, cx),
            });
            // When showing an agent-written artifact, do not steal focus from a partially typed input.
            if keeps_focus && self.chat_mode() {
                let panel = self.agent_panel.clone();
                self.select_surface(SurfaceSelection::Agent);
                window.defer(cx, move |window, cx| {
                    panel.update(cx, |panel, cx| panel.focus_composer(window, cx));
                });
            }
        }
        if let Some(path) = self.pending_open_git_diff.take() {
            self.open_diff_tab_for(path, None, project::DiffBase::Head, window, cx);
        }
        if let Some(url) = self.pending_web_url.take() {
            self.open_web_tab(url, window, cx);
        }
        if let Some(hunk) = self.pending_stage_hunk.take() {
            self.stage_hunk(hunk, cx);
        }
    }

    /// A native WebView remains an OS child view even when removed from GPUI's render tree, so on each render
    /// we sync layout state to visibility. Targets are tabs hosting native child views (local HTML
    /// preview, PDF tabs, Web tabs) only; normal editors are untouched.
    fn sync_native_view_visibility(&mut self, window: &Window, cx: &mut Context<Self>) {
        let chat_active = self.project_sessions.chat_active;
        let active_session = self.project_sessions.active;
        // Chat always has the right editor area visible (it is exclusive with Fleet / AI full-screen, so no need to check).
        let editor_area_shown = (chat_active
            || (!self.chrome.fleet_mode && !self.chrome.agent_full_screen))
            && !self.chrome.show_settings;
        let editor_surface_visible = editor_area_shown && !self.overlay_hides_native_view(cx);
        // OS child views remain even when removed from GPUI's render tree, so **hide sessions that are not visible too**
        // explicitly (so switching Chat ⇄ project does not leave a hidden session's preview floating).
        let sessions = self
            .project_sessions
            .sessions
            .iter()
            .enumerate()
            .map(|(index, session)| (!chat_active && index == active_session, session))
            .chain(
                self.project_sessions
                    .chat
                    .iter()
                    .map(|session| (chat_active, session)),
            );
        for (session_shown, session) in sessions {
            for (tab_index, tab) in session.tabs.iter().enumerate() {
                let visible =
                    editor_surface_visible && session_shown && tab_index == session.active_tab;
                if let Some(pdf) = tab.pdf().cloned() {
                    pdf.update(cx, |pdf, cx| pdf.set_surface_active(visible, false, cx));
                    continue;
                }
                if let Some(web) = tab.web().cloned() {
                    // A Web tab's Web Inspector after moving to another tab/project or Fleet/settings
                    // (a separate window) is closed (do not leave it behind). Do not close while hidden by an overlay —
                    // the Inspector is a separate window, so it is not covered, and it would be annoying for it to vanish just because a palette opened.
                    let shown =
                        editor_area_shown && session_shown && tab_index == session.active_tab;
                    web.update(cx, |web, cx| {
                        web.set_surface_active(visible, false, cx);
                        if !shown {
                            web.close_devtools(cx);
                        }
                    });
                    continue;
                }
                if lang::language_for_path(&tab.path) != Some(lang::LanguageId::Html) {
                    continue;
                }
                let Some(editor) = tab.editor().cloned() else {
                    continue;
                };
                editor.update(cx, |editor, cx| {
                    editor.set_surface_active(visible, false, cx)
                });
            }
        }
        // GPUI focus moved = a signal that a key action moved to another surface (composer, search field, etc.).
        // If the destination is not the preview itself, return OS keyboard focus to GPUI.
        // For a click-driven move, the capture-phase mouse down (`release_native_key_focus`) returns it first.
        let focused = window.focused(cx);
        if self.last_focused != focused {
            self.last_focused = focused.clone();
            let native_focus = self.active_native_view_focus(cx);
            if focused != native_focus {
                self.release_native_key_focus(cx);
            }
        }
    }

    /// Whether a GPUI overlay is open = a signal to hide native child views (HTML preview / PDF).
    ///
    /// OS child views (WKWebView / WebView2) are **always in front of** GPUI drawing in the same window, with no way
    /// to insert a layer between them. So opening ⌘P, ⌘F, a menu or a modal leaves the preview on top,
    /// making it unreadable/unclickable (user report 2026-09-13). Since no layer can be made, the only option is to **hide the native side while they overlap**.
    /// The hiding path (`set_active(false)`) also returns OS keyboard focus to GPUI, which simultaneously
    /// eliminates the bug where Japanese text could not be entered in overlay inputs.
    ///
    /// Count only **overlays that accept interaction**. Toasts, project-name flashes and confetti are not counted —
    /// having the preview vanish on every notification is more disruptive, and none of them are clicked.
    /// (gpui's built-in tooltips are also unobservable for the same reason, and they also disappear on their own.)
    fn overlay_hides_native_view(&self, cx: &App) -> bool {
        self.chrome.new_task.is_some()
            || self.overlays.picker.is_some()
            || self.overlays.color_picker.is_some()
            || self.overlays.rail_menu.is_some()
            || self.overlays.worktree_delete.is_some()
            || self.overlays.shortcut_sheet.is_some()
            || self.overlays.about.is_some()
            || self.overlays.usage_popover.is_some()
            || self.overlays.ports.is_some()
            || self.overlays.inbox.is_some()
            || self.overlays.resources.is_some()
            || self.overlays.cleanup.is_some()
            || self.overlays.usage_stats.is_some()
            || self.overlays.thread_history.is_some()
            || self.search_panel.is_some()
            || self.buffer_search.is_some()
            || self.completion.is_some()
            || self.hover.is_some()
            || self.goto_line.is_some()
            || self.rename_input.is_some()
            || self.inline_edit.is_some()
            || self.code_actions.is_some()
            || self.hunk_menu.is_some()
            || self.git_panel.read(cx).branch_menu.is_some()
            || self.overlays.tab_menu.is_some()
            || self.chrome.chat_menu.is_some()
            || self.chrome.chat_delete_confirm.is_some()
            || self.explorer_context_menu(cx).is_some()
    }

    /// The editor if the active tab is an HTML preview. A native WebView can hold OS keyboard
    /// focus only on this one (others return it to their parent when hidden).
    fn active_html_preview(&self, cx: &App) -> Option<Entity<EditorView>> {
        let editor = self.tabs.get(self.active_tab)?.editor()?;
        editor.read(cx).rendered_html().then(|| editor.clone())
    }

    /// The view if the active tab is a PDF tab (with a native viewer).
    fn active_pdf_view(&self, cx: &App) -> Option<Entity<PdfView>> {
        let view = self.tabs.get(self.active_tab)?.pdf()?;
        view.read(cx).has_native_viewer().then(|| view.clone())
    }

    /// The view if the active tab is a Web tab (with a native WebView).
    pub(crate) fn active_web_view(&self, cx: &App) -> Option<Entity<WebPreviewView>> {
        let view = self.tabs.get(self.active_tab)?.web()?;
        view.read(cx).has_native_viewer().then(|| view.clone())
    }

    /// GPUI-side focus handle of the native child view that can currently hold OS keyboard focus.
    fn active_native_view_focus(&self, cx: &App) -> Option<FocusHandle> {
        if let Some(editor) = self.active_html_preview(cx) {
            return Some(editor.read(cx).focus_handle(cx));
        }
        if let Some(view) = self.active_web_view(cx) {
            return Some(view.read(cx).focus_handle(cx));
        }
        self.active_pdf_view(cx)
            .map(|view| view.read(cx).focus_handle(cx))
    }

    /// Returns the OS keyboard focus held by the native WebView (macOS first responder) to
    /// GPUI's window.
    ///
    /// A mouse down reached GPUI = the click landed **outside** the WebView (clicks on the WebView
    /// are consumed by the OS child view and never reach GPUI). This is a definite signal that subsequent keys belong to GPUI;
    /// missing it leaves the first responder in the WebView, with only the IME (Japanese) composition session still
    /// attached there = no characters reach the composer while shortcuts still work
    /// (raw keys travel up the responder chain to GPUI; 2026-09-11).
    pub(crate) fn release_native_key_focus(&mut self, cx: &mut Context<Self>) {
        if let Some(editor) = self.active_html_preview(cx) {
            editor.update(cx, |editor, cx| {
                editor.set_html_preview_key_focus(false, cx)
            });
        }
        if let Some(view) = self.active_pdf_view(cx) {
            view.update(cx, |view, cx| view.set_key_focus(false, cx));
        }
        if let Some(view) = self.active_web_view(cx) {
            view.update(cx, |view, cx| view.set_key_focus(false, cx));
        }
    }

    /// Mirrors whether the window is active (the OS key window). Called from both window-activation notifications and render.
    /// GPUI calls the notification before redrawing, so handle the moment it came forward exactly once here
    /// (detecting the transition only in render would miss it because the notification already set the value).
    fn set_window_active(&mut self, active: bool) {
        let was_active = self.window_active;
        self.window_active = active;
        if active && !was_active {
            // The window came forward = a worktree may have been created/deleted externally (O21, instead of polling).
            self.forget_fleet_worktrees();
        }
    }
}

impl Render for Workspace {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.chrome.stage_width = f32::from(window.viewport_size().width)
            - 70.
            - if self.chrome.show_left {
                self.chrome.explorer_width
            } else {
                0.
            };
        if !self.focus_recovery_installed {
            self.focus_recovery_installed = true;
            // Left the window (another window/app) = auto-save on moving away (O26).
            cx.observe_window_activation(window, |this, window, cx| {
                if !window.is_window_active() {
                    this.auto_save_window_left(cx);
                }
            })
            .detach();
            cx.on_focus_lost(window, |this, window, cx| {
                if let Some(handle) = window.focus_lost_restore_target(cx) {
                    window.focus(&handle, cx);
                    return;
                }
                // Even if a layout switch moves the focused Entity, keep the dispatch path from being
                // orphaned at the window root. Always land on the last operated visible surface.
                let agent_visible =
                    this.agent_surface_active();
                this.focus_session_surface(agent_visible, false, window, cx);
            })
            .detach();
            // Mirror the OS key-window state (lost when hidden, switching apps or windows) without waiting for render.
            // While hidden, rendering stops (display link stops), so relying only on the update in render below
            // would leave "is watching" set and fail to post OS notifications (O12) (R15).
            cx.observe_window_activation(window, |this, window, _cx| {
                this.set_window_active(window.is_window_active());
            })
            .detach();
        }
        // Decision to stop "motion" such as the awaiting-approval pulse (also mirrored in the notification above).
        self.set_window_active(window.is_window_active());
        if self.chrome.fleet_mode {
            self.ensure_fleet_worktrees(cx);
        }
        self.window_handle = Some(window.window_handle());
        if self.window_active && self.waiting_thread.is_some() {
            self.ensure_visual_ticker(cx);
        }
        if self.window_active && (self.chrome.fleet_mode || self.chrome.show_herd) {
            self.ensure_fleet_clock(cx);
        }
        self.sync_native_view_visibility(window, cx);
        // Sync the Agent panel's chrome when entering/leaving a work surface (there are several entry points for switching surfaces,
        // so gather it in one place every render instead of relying on callers; same approach as the native view above).
        self.sync_embedded_panels(cx);

        if self.has_pending_shell_effects() {
            let workspace = cx.entity();
            window.defer(cx, move |window, cx| {
                let _ = workspace.update(cx, |workspace, cx| {
                    workspace.process_pending_shell_effects(window, cx);
                });
            });
        }
        let theme = self.theme.clone();
        // Project-colored window border (orientation, Peacock equivalent. No face fill, only a 2px edge line = UI-SPEC §1.3).
        // For remote use, it is a per-window signal showing at a glance which machine you are on.
        div()
            .key_context("Workspace")
            .track_focus(&self.focus_handle)
            // Pressed on the GPUI side = a click outside the native WebView. Take back OS keyboard focus
            // before handing the event to each element (capture phase; if an HTML tab was clicked,
            // the later `select_tab` passes it on to the preview).
            .capture_any_mouse_down(cx.listener(|this, _event, _window, cx| {
                this.release_native_key_focus(cx);
                // If the press was on an explorer file, that click (on release) re-establishes focus.
                this.chrome.explorer_clicked_file = None;
            }))
            .on_action(cx.listener(|this, _: &NewTask, window, cx| {
                // ⌘N has a per-surface meaning: Chat = new chat / Fleet = ＋ Task.
                if this.chat_mode() {
                    this.new_chat(&NewChat, window, cx);
                } else if this.chrome.fleet_mode {
                    this.open_new_task(window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &StageOne, _, cx| {
                if this.chrome.fleet_mode {
                    this.chrome.stage_columns = 1;
                    cx.notify();
                }
            }))
            .on_action(cx.listener(|this, _: &StageTwo, _, cx| {
                if this.chrome.fleet_mode {
                    this.chrome.stage_columns = 2;
                    cx.notify();
                }
            }))
            .on_action(cx.listener(|this, _: &StageThree, _, cx| {
                if this.chrome.fleet_mode {
                    this.chrome.stage_columns = 3;
                    cx.notify();
                }
            }))
            .on_action(cx.listener(|this, _: &ToggleLineage, window, cx| {
                if this.chrome.fleet_mode {
                    this.toggle_formation(window, cx);
                }
            }))
            .on_action(cx.listener(Self::open_file_finder))
            .on_action(cx.listener(Self::undo_file_operation))
            .on_action(cx.listener(Self::open_project_switcher))
            .on_action(cx.listener(Self::open_project_search))
            .on_action(cx.listener(Self::open_buffer_search))
            .on_action(cx.listener(Self::open_buffer_replace))
            .on_action(cx.listener(Self::open_theme_selector))
            .on_action(cx.listener(Self::open_project_color))
            .on_action(cx.listener(Self::toggle_terminal))
            .on_action(cx.listener(Self::new_terminal_tab))
            .on_action(cx.listener(Self::move_terminal_to_editor))
            .on_action(cx.listener(Self::toggle_floating_terminal))
            .on_action(cx.listener(|this, _: &ResolveConflictOurs, _window, cx| {
                this.resolve_conflict(conflicts::ConflictSide::Ours, cx)
            }))
            .on_action(cx.listener(|this, _: &ResolveConflictTheirs, _window, cx| {
                this.resolve_conflict(conflicts::ConflictSide::Theirs, cx)
            }))
            .on_action(cx.listener(|this, _: &ResolveConflictBoth, _window, cx| {
                this.resolve_conflict(conflicts::ConflictSide::Both, cx)
            }))
            .on_action(cx.listener(|this, _: &NextConflict, _window, cx| this.next_conflict(cx)))
            .on_action(cx.listener(Self::abort_merge_or_rebase))
            .on_action(cx.listener(Self::show_conflict_side_by_side))
            .on_action(cx.listener(Self::go_to_definition))
            .on_action(cx.listener(Self::trigger_completion))
            .on_action(cx.listener(Self::show_hover_at_caret))
            .on_action(cx.listener(Self::navigate_back))
            .on_action(cx.listener(Self::navigate_forward))
            .on_action(cx.listener(Self::open_goto_line))
            .on_action(cx.listener(Self::format_document))
            .on_action(cx.listener(Self::save_active))
            .on_action(cx.listener(Self::open_rename))
            .on_action(cx.listener(Self::open_inline_edit))
            .on_action(cx.listener(Self::toggle_todo_board))
            .on_action(cx.listener(Self::toggle_fleet_mode))
            .on_action(cx.listener(Self::toggle_chat_mode))
            .on_action(cx.listener(Self::new_chat))
            .on_action(cx.listener(Self::focus_captain))
            .on_action(cx.listener(Self::toggle_agent_full_screen))
            .on_action(cx.listener(Self::control_next))
            .on_action(cx.listener(Self::open_command_palette))
            .on_action(cx.listener(Self::open_shortcut_sheet))
            .on_action(cx.listener(Self::report_bug_action))
            .on_action(cx.listener(Self::open_logs_action))
            .on_action(cx.listener(Self::open_settings_action))
            .on_action(cx.listener(Self::open_settings_json_action))
            .on_action(cx.listener(Self::about_action))
            .on_action(cx.listener(Self::open_usage_stats))
            .on_action(cx.listener(Self::show_usage_limits))
            .on_action(cx.listener(Self::copy_path_with_line))
            .on_action(cx.listener(Self::quote_selection_in_thread))
            .on_action(cx.listener(Self::close_all_tabs))
            .on_action(cx.listener(Self::toggle_pin_active_tab))
            .on_action(cx.listener(Self::open_in_vs_code))
            .on_action(cx.listener(Self::open_in_cursor))
            .on_action(cx.listener(Self::open_in_zed))
            .on_action(cx.listener(Self::open_in_terminal))
            .on_action(cx.listener(Self::show_ports))
            .on_action(cx.listener(Self::toggle_inbox))
            .on_action(cx.listener(Self::show_resources))
            .on_action(cx.listener(Self::show_cleanup))
            .on_action(cx.listener(Self::cleanup_task_action))
            .on_action(cx.listener(Self::open_recent_action))
            .on_action(cx.listener(Self::open_dialog_action))
            .on_action(cx.listener(Self::open_localhost_preview))
            .on_action(cx.listener(Self::toggle_design_mode))
            .on_action(cx.listener(Self::toggle_web_inspector))
            .on_action(cx.listener(Self::open_html_in_web_tab))
            // Standard macOS app/window actions (menu bar, M13). cx derefs to App.
            .on_action(cx.listener(|_, _: &Hide, _window, cx| cx.hide()))
            .on_action(cx.listener(|_, _: &HideOthers, _window, cx| cx.hide_other_apps()))
            .on_action(cx.listener(|_, _: &ShowAll, _window, cx| cx.unhide_other_apps()))
            .on_action(cx.listener(|_, _: &Minimize, window, _| window.minimize_window()))
            .on_action(cx.listener(|_, _: &Zoom, window, _| window.zoom_window()))
            .on_action(cx.listener(Self::open_thread_history))
            .on_action(cx.listener(Self::continue_in_new_session))
            .on_action(cx.listener(Self::open_code_actions))
            .on_action(cx.listener(Self::find_references))
            .on_action(cx.listener(Self::open_diff_tab))
            .on_action(cx.listener(Self::open_review_tab))
            .on_action(cx.listener(|this, _: &NextHunk, _window, cx| this.step_hunk_header(1, cx)))
            .on_action(cx.listener(|this, _: &PrevHunk, _window, cx| this.step_hunk_header(-1, cx)))
            .on_action(cx.listener(Self::open_outline))
            .on_action(cx.listener(Self::open_workspace_symbols))
            .on_action(cx.listener(Self::next_diagnostic))
            .on_action(cx.listener(Self::prev_diagnostic))
            .on_action(cx.listener(Self::open_diagnostics_panel))
            .on_action(cx.listener(Self::toggle_split))
            .on_action(cx.listener(Self::toggle_git_panel))
            .on_action(cx.listener(Self::close_tab))
            .on_action(cx.listener(Self::restore_closed_tab))
            .on_action(cx.listener(Self::select_next_tab))
            .on_action(cx.listener(Self::select_prev_tab))
            .on_action(cx.listener(Self::new_agent_thread))
            .on_action(cx.listener(|this, _: &NewThreadClaudeCode, _, cx| {
                this.new_agent_thread_with(editor_area::AGENT_THREAD_LABELS[0], cx)
            }))
            .on_action(cx.listener(|this, _: &NewThreadCodex, _, cx| {
                this.new_agent_thread_with(editor_area::AGENT_THREAD_LABELS[1], cx)
            }))
            .on_action(cx.listener(|this, _: &NewThreadCopilot, _, cx| {
                this.new_agent_thread_with(editor_area::AGENT_THREAD_LABELS[2], cx)
            }))
            .on_action(cx.listener(|this, _: &NewThreadQwenCode, _, cx| {
                this.new_agent_thread_with(editor_area::AGENT_THREAD_LABELS[3], cx)
            }))
            .on_action(cx.listener(|this, _: &NewThreadOpenCode, _, cx| {
                this.new_agent_thread_with(editor_area::AGENT_THREAD_LABELS[4], cx)
            }))
            .on_action(cx.listener(|this, _: &NewThreadKimi, _, cx| {
                this.new_agent_thread_with(editor_area::AGENT_THREAD_LABELS[5], cx)
            }))
            .on_action(cx.listener(|this, _: &NewThreadGrok, _, cx| {
                this.new_agent_thread_with(editor_area::AGENT_THREAD_LABELS[6], cx)
            }))
            .on_action(cx.listener(Self::select_next_thread))
            .on_action(cx.listener(Self::select_prev_thread))
            .on_action(cx.listener(Self::new_window))
            // ⌘1..9 = switch to project N on the rail (within-window switching, window model §5). Count only
            // slots shown on the rail (do not count Task worktrees; `switch_rail_project_flashed`).
            .on_action(cx.listener(|this, _: &ActivateProject1, window, cx| {
                this.switch_rail_project_flashed(0, window, cx)
            }))
            .on_action(cx.listener(|this, _: &ActivateProject2, window, cx| {
                this.switch_rail_project_flashed(1, window, cx)
            }))
            .on_action(cx.listener(|this, _: &ActivateProject3, window, cx| {
                this.switch_rail_project_flashed(2, window, cx)
            }))
            .on_action(cx.listener(|this, _: &ActivateProject4, window, cx| {
                this.switch_rail_project_flashed(3, window, cx)
            }))
            .on_action(cx.listener(|this, _: &ActivateProject5, window, cx| {
                this.switch_rail_project_flashed(4, window, cx)
            }))
            .on_action(cx.listener(|this, _: &ActivateProject6, window, cx| {
                this.switch_rail_project_flashed(5, window, cx)
            }))
            .on_action(cx.listener(|this, _: &ActivateProject7, window, cx| {
                this.switch_rail_project_flashed(6, window, cx)
            }))
            .on_action(cx.listener(|this, _: &ActivateProject8, window, cx| {
                this.switch_rail_project_flashed(7, window, cx)
            }))
            .on_action(cx.listener(|this, _: &ActivateProject9, window, cx| {
                this.switch_rail_project_flashed(8, window, cx)
            }))
            // Circular switching up/down the rail (⌃⌘↑↓). Move to a neighbor without remembering numbers (⌘1..9).
            // Since this key switches without showing the destination, flash the landing name in the center.
            .on_action(cx.listener(|this, _: &NextProject, window, cx| {
                this.switch_adjacent_project(1, window, cx);
            }))
            .on_action(cx.listener(|this, _: &PrevProject, window, cx| {
                this.switch_adjacent_project(-1, window, cx);
            }))
            // If something is clicked while the rail has focus, return focus to the work surface. This is capture-phase,
            // so it runs before the rail's own bubble listener (rail_view.rs, which refocuses the rail) —
            // clicking inside the rail returns to it; only clicking outside actually leaves.
            // Editors, terminals and the composer take focus themselves, so they would leave without this too; but
            // this prevents ↑/↓ from continuing to move projects after clicking a surface that is clickable but does not take focus
            // (e.g. the statusbar or empty space in the tab bar) — no lost focus.
            .capture_any_mouse_down(cx.listener(|this, _, window, cx| {
                if this.chrome.rail_focus.is_focused(window)
                    || this.chrome.threads_focus.is_focused(window)
                {
                    this.focus_session_surface(false, false, window, cx);
                    cx.notify(); // Restore the rail surface (bg2)
                }
            }))
            .on_mouse_move(cx.listener(Self::on_resize_move))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::on_resize_end))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::on_resize_end))
            // Pseudo tear-off of a rail item (drop outside the slot → new window, M13). A listener independent of resize.
            .on_mouse_move(cx.listener(Self::on_rail_drag_move))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::on_rail_drag_end))
            .flex()
            .flex_col()
            .size_full()
            .bg(theme.bg0)
            .border_2()
            .border_color(self.frame_accent())
            // Fit the border to the window's 10px corner radius (UI-SPEC §1.4). A square border gets clipped at the corners and looks thin.
            .rounded(px(10.))
            .text_color(theme.fg0)
            .font_family(ui::ui_font(cx)) // UI font (default IBM Plex Sans JP, bundled in the binary; setting `ui_font_family`)
            .text_size(px(12.5))
            .child(self.render_titlebar(cx))
            .child(if self.chat_mode() {
                // Chat mode: list + conversation + the existing editor area (`chat_view.rs`).
                self.render_chat(cx).into_any_element()
            } else if self.chrome.fleet_mode {
                // Fleet mode (mock "Fleet" view, M14): replaces the normal center/right dock entirely.
                if self.chrome.fleet_repository.is_none() {
                    self.seed_fleet_cells(cx); // On first use (including the startup probe), auto-layout from lanes
                                               // Dev: MYCODER_FLEET_ADD=n presses ＋Agent n times (to verify that starting new threads does not duplicate them).
                    if let Ok(n) = std::env::var("MYCODER_FLEET_ADD")
                        .unwrap_or_default()
                        .parse::<usize>()
                    {
                        for _ in 0..n {
                            self.add_fleet_agent(cx);
                        }
                    }
                }
                self.render_fleet(window, cx).into_any_element()
            } else {
                // Normal layout. **AI full-screen (`agent_full_screen`) only replaces the center editor with the Agent**
                // — nothing more. The left dock (file browser) and bottom dock (terminal) follow
                // their own ON/OFF. The Agent lives in the permanent Agents tab, not the right dock, so
                // no extra dock is reserved here (keeping the policy that "full screen does not erase everything").
                div()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .child(self.render_rail(cx))
                    .when(self.chrome.show_left, |element| {
                        // The left column switches between herd / Todo board / git panel / explorer (mutually exclusive).
                        let column = if self.chrome.show_herd {
                            self.render_herd_sidebar(window, cx)
                        } else if self.todo_panel.read(cx).open {
                            self.render_todo_board(cx)
                        } else if self.git_panel_open(cx) {
                            self.render_git_panel(cx)
                        } else {
                            self.render_explorer(window, cx).into_any_element()
                        };
                        element.child(column)
                    })
                    .child(if self.chrome.agent_full_screen {
                        self.render_agent_full_center(cx).into_any_element()
                    } else {
                        self.render_center(cx).into_any_element()
                    })
                    .into_any_element()
            })
            .child(self.render_statusbar(cx))
            // Overlays (frontmost)
            // Callable-from-anywhere terminal (O24, C13). Palettes and dialogs are drawn above it.
            .children(self.render_floating_terminal(cx))
            .when_some(self.overlays.picker.clone(), |this, picker| {
                this.child(self.render_picker(picker, cx))
            })
            .children(self.render_search_panel(cx))
            .children(self.render_completion(cx))
            .children(self.render_hover(cx))
            .children(self.render_goto_line(cx))
            .children(self.render_rename_input(cx))
            .children(self.render_terminal_rename(cx))
            .children(self.render_statusbar_menu(cx))
            .children(self.render_task_details(cx))
            .children(self.render_conflict_view(cx))
            .children(self.render_inline_edit(cx))
            .children(self.render_code_actions(cx))
            .children(self.render_shortcut_sheet(cx))
            .children(self.render_about_modal(cx))
            .children(self.render_usage_popover(cx))
            .children(self.render_ports(cx))
            .children(self.render_inbox(cx))
            .children(self.render_resources(cx))
            .children(self.render_cleanup(cx))
            .children(self.render_usage_stats(cx))
            .children(self.render_thread_history(cx))
            .children(self.render_new_task_dialog(cx))
            .children(self.render_hunk_menu(cx))
            .children(self.render_toasts(cx))
            .children(self.render_color_picker(cx))
            .children(self.render_rail_menu(cx))
            .children(self.render_fleet_cell_menu(cx))
            .children(self.render_worktree_delete_dialog(cx))
            .children(self.render_quit_confirm(cx))
            .children(self.render_branch_menu(cx))
            .children(self.render_tab_menu(cx))
            .children(self.render_chat_menu(cx))
            .children(self.render_chat_delete_confirm(cx))
            .children(self.render_explorer_context_menu(cx))
            .children(self.render_explorer_discard_confirm(cx))
            .children(self.render_project_flash(cx)) // Flash of the destination name for keyboard switching
            .children(self.render_confetti(cx)) // Frontmost (celebration confetti)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    /// Even if an old-format repository_id remains in the ledger, do not overwrite the value asked of git (the lineage would not connect).
    /// Use the ledger value only while git has not yet been asked (while it is empty).
    #[test]
    fn stored_repository_id_does_not_override_git() {
        let space = |repository_id: &str| TaskSpace {
            id: SpaceId("space-main".to_string()),
            repository_id: repository_id.to_string(),
            title: SharedString::from("maxwell"),
            kind: SpaceKind::Integration,
            phase: TaskPhase::Planned,
            base_oid: None,
            head_oid: None,
            result_summary: None,
            created_at_ms: 0,
            linked: false,
            parent: None,
            captain_origin: false,
        };
        let record = storage::TaskSpaceRecord {
            id: "space-main".to_string(),
            repository_id: "local:/work/maxwell".to_string(),
            root: PathBuf::from("/work/maxwell"),
            branch: Some("main".to_string()),
            title: "maxwell".to_string(),
            kind: SpaceKind::Task,
            phase: TaskPhase::ReviewReady,
            base_oid: None,
            head_oid: None,
            result_summary: None,
            depends_on: Vec::new(),
            parent: None,
            created_at: 0,
            updated_at: 0,
        };

        let mut hydrated = space("local:/work/maxwell/.git");
        assert!(
            hydrated.overlay_stored(&record),
            "A mismatch should request a ledger rewrite"
        );
        assert_eq!(hydrated.repository_id, "local:/work/maxwell/.git");
        assert!(
            hydrated.is_integration(),
            "Do not make the main worktree a Task"
        );

        let mut restored = space("");
        assert!(
            !restored.overlay_stored(&record),
            "Do not rewrite when git has not been asked"
        );
        assert_eq!(restored.repository_id, "local:/work/maxwell");

        let mut same = space("local:/work/maxwell");
        assert!(!same.overlay_stored(&record), "Do not rewrite when values match")
    }

    /// A folder `git init`-ed after opening: re-reading git state aligns the repository ID with git's value
    /// (if the root placeholder remains, later Tasks are treated as a different repository and drop out of the lineage).
    /// Allow pre-staging only for the one panel being viewed, not all per-project panels. Allowing all would start
    /// one agent per rail slot on every launch (2026-11-04: 13 projects → 13 agents, about 5GB).
    #[gpui::test]
    fn only_the_visible_project_panel_may_prewarm(cx: &mut gpui::TestAppContext) {
        let root = std::env::temp_dir().join(format!(
            "mycoder_workspace_on_screen_{}_{}",
            std::process::id(),
            agent_panel::now_unix_ms()
        ));
        let roots: Vec<PathBuf> = ["a", "b", "c"].iter().map(|name| root.join(name)).collect();
        for path in &roots {
            std::fs::create_dir_all(path).unwrap();
        }
        let settings_path = root.join("settings.json");
        std::fs::write(
            &settings_path,
            r#"{"onboarded":true,"agent_prewarm":false}"#,
        )
        .unwrap();
        cx.update(|cx| settings::init(Some(settings_path), None, cx));

        let (workspace, cx) = cx
            .add_window_view(|_window, cx| Workspace::new(roots.clone(), Theme::dark(), None, cx));
        workspace.update_in(cx, |workspace, window, cx| {
            for session in workspace.project_sessions.sessions.iter_mut() {
                session._watch = None;
                session._watch_pump = None;
            }
            let on_screen = |workspace: &Workspace, cx: &App| -> Vec<bool> {
                workspace
                    .project_sessions
                    .sessions
                    .iter()
                    .map(|session| session.agent_panel.read(cx).is_on_screen())
                    .collect()
            };
            assert_eq!(
                on_screen(workspace, cx),
                vec![true, false, false],
                "Only active right after startup"
            );
            workspace.switch_project(2, window, cx);
            assert_eq!(
                on_screen(workspace, cx),
                vec![false, false, true],
                "Only the destination after switching"
            );
            workspace.set_chat_mode(true, window, cx);
            assert_eq!(
                on_screen(workspace, cx),
                vec![false, false, false],
                "No project panels are visible while in Chat"
            );
            workspace.set_chat_mode(false, window, cx);
            assert_eq!(
                on_screen(workspace, cx),
                vec![false, false, true],
                "Return after leaving Chat"
            );
        });
        std::fs::remove_dir_all(&root).ok();
    }

    #[gpui::test]
    fn repository_id_follows_git_init_after_opening(cx: &mut gpui::TestAppContext) {
        let base = std::env::temp_dir().join(format!(
            "mycoder_repository_after_init_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&base);
        let project = base.join("project");
        std::fs::create_dir_all(&project).unwrap();
        let settings_path = base.join("settings.json");
        std::fs::write(
            &settings_path,
            r#"{"onboarded":true,"agent_prewarm":false}"#,
        )
        .unwrap();
        cx.update(|cx| settings::init(Some(settings_path), None, cx));
        let (workspace, cx) = cx.add_window_view(|_, cx| {
            Workspace::new(vec![project.clone()], Theme::dark(), None, cx)
        });
        cx.run_until_parked();
        let before = workspace.read_with(cx, |workspace, _| {
            workspace.project_sessions.projects[0]
                .task_space
                .repository_id
                .clone()
        });

        let git = |args: &[&str]| {
            child_process::command("git")
                .current_dir(&project)
                .args(args)
                .output()
                .expect("Ran git")
        };
        if !git(&["init", "-q", "-b", "main"]).status.success() {
            return; // skip in environments without git
        }
        let expected = workspace.read_with(cx, |workspace, _| {
            let worktree = &workspace.project_sessions.projects[0].worktree;
            project::repository_id_on(worktree.host().as_ref(), worktree.root())
        });
        assert_ne!(before, expected, "The value at open time was not git's");

        workspace.update(cx, |workspace, cx| workspace.refresh_git_status_for(0, cx));
        cx.run_until_parked();
        workspace.read_with(cx, |workspace, _| {
            assert_eq!(
                workspace.project_sessions.projects[0]
                    .task_space
                    .repository_id,
                expected
            );
        });

        let _ = std::fs::remove_dir_all(&base);
    }

    /// Wrapper that detects Host trait calls during render using two kinds of host.
    /// Presents local files as a different host; also used by tests in other modules.
    pub(super) struct RenderAuditHost {
        inner: Arc<dyn Host>,
        remote: bool,
        armed: AtomicBool,
        calls: AtomicUsize,
    }

    impl RenderAuditHost {
        pub(super) fn new(remote: bool) -> Self {
            Self {
                inner: host::LocalHost::shared(),
                remote,
                armed: AtomicBool::new(false),
                calls: AtomicUsize::new(0),
            }
        }

        fn arm(&self) {
            self.calls.store(0, Ordering::SeqCst);
            self.armed.store(true, Ordering::SeqCst);
        }

        fn disarm(&self) {
            self.armed.store(false, Ordering::SeqCst);
        }

        fn calls(&self) -> usize {
            self.calls.load(Ordering::SeqCst)
        }

        fn record(&self) {
            if self.armed.load(Ordering::SeqCst) {
                self.calls.fetch_add(1, Ordering::SeqCst);
            }
        }
    }

    impl Host for RenderAuditHost {
        fn id(&self) -> &str {
            self.record();
            if self.remote {
                "render-audit-remote"
            } else {
                "render-audit-local"
            }
        }

        fn display_name(&self) -> &str {
            self.record();
            if self.remote {
                "Render Audit Remote"
            } else {
                "Render Audit Local"
            }
        }

        fn host_for_project(&self, path: &Path) -> anyhow::Result<Arc<dyn Host>> {
            self.record();
            self.inner.host_for_project(path)
        }

        fn canonicalize(&self, path: &Path) -> anyhow::Result<PathBuf> {
            self.record();
            self.inner.canonicalize(path)
        }

        fn metadata(&self, path: &Path) -> anyhow::Result<host::HostMetadata> {
            self.record();
            self.inner.metadata(path)
        }

        fn read_dir(&self, path: &Path) -> anyhow::Result<Vec<host::HostEntry>> {
            self.record();
            self.inner.read_dir(path)
        }

        fn read_file(&self, path: &Path) -> anyhow::Result<host::FileContent> {
            self.record();
            self.inner.read_file(path)
        }

        fn write_file(
            &self,
            path: &Path,
            bytes: &[u8],
            condition: host::WriteCondition,
        ) -> anyhow::Result<host::FileRevision> {
            self.record();
            self.inner.write_file(path, bytes, condition)
        }

        fn list_files(&self, root: &Path, limit: usize) -> anyhow::Result<Vec<PathBuf>> {
            self.record();
            self.inner.list_files(root, limit)
        }

        fn search_project(
            &self,
            root: &Path,
            spec: &host::TextSearchSpec,
            file_limit: usize,
        ) -> anyhow::Result<Vec<host::TextSearchHit>> {
            self.record();
            self.inner.search_project(root, spec, file_limit)
        }

        fn run_command(&self, spec: &host::CommandSpec) -> anyhow::Result<host::CommandOutput> {
            self.record();
            self.inner.run_command(spec)
        }

        fn spawn_process(&self, spec: &host::CommandSpec) -> anyhow::Result<host::HostProcess> {
            self.record();
            self.inner.spawn_process(spec)
        }

        fn terminal_launch(&self, cwd: &Path) -> anyhow::Result<Option<host::TerminalLaunch>> {
            self.record();
            self.inner.terminal_launch(cwd)
        }
    }

    /// Audit host that counts only I/O methods (those involving a round trip).
    ///
    /// It does not count **in-memory attributes** like `id()`. Mixing them in would measure
    /// "did we touch the word host" rather than "did we touch host on the UI thread".
    struct BlockingIoAuditHost {
        inner: Arc<dyn Host>,
        io_calls: AtomicUsize,
    }

    impl BlockingIoAuditHost {
        fn new() -> Self {
            Self {
                inner: host::LocalHost::shared(),
                io_calls: AtomicUsize::new(0),
            }
        }

        fn io_calls(&self) -> usize {
            self.io_calls.load(Ordering::SeqCst)
        }

        fn record_io(&self) {
            self.io_calls.fetch_add(1, Ordering::SeqCst);
        }
    }

    impl Host for BlockingIoAuditHost {
        fn id(&self) -> &str {
            "blocking-io-audit"
        }

        fn display_name(&self) -> &str {
            "Blocking IO Audit"
        }

        fn host_for_project(&self, path: &Path) -> anyhow::Result<Arc<dyn Host>> {
            self.inner.host_for_project(path)
        }

        fn canonicalize(&self, path: &Path) -> anyhow::Result<PathBuf> {
            self.record_io();
            self.inner.canonicalize(path)
        }

        fn metadata(&self, path: &Path) -> anyhow::Result<host::HostMetadata> {
            self.record_io();
            self.inner.metadata(path)
        }

        fn read_dir(&self, path: &Path) -> anyhow::Result<Vec<host::HostEntry>> {
            self.record_io();
            self.inner.read_dir(path)
        }

        fn read_file(&self, path: &Path) -> anyhow::Result<host::FileContent> {
            self.record_io();
            self.inner.read_file(path)
        }

        fn write_file(
            &self,
            path: &Path,
            bytes: &[u8],
            condition: host::WriteCondition,
        ) -> anyhow::Result<host::FileRevision> {
            self.record_io();
            self.inner.write_file(path, bytes, condition)
        }

        fn list_files(&self, root: &Path, limit: usize) -> anyhow::Result<Vec<PathBuf>> {
            self.record_io();
            self.inner.list_files(root, limit)
        }

        fn search_project(
            &self,
            root: &Path,
            spec: &host::TextSearchSpec,
            file_limit: usize,
        ) -> anyhow::Result<Vec<host::TextSearchHit>> {
            self.record_io();
            self.inner.search_project(root, spec, file_limit)
        }

        fn run_command(&self, spec: &host::CommandSpec) -> anyhow::Result<host::CommandOutput> {
            self.record_io();
            self.inner.run_command(spec)
        }

        fn spawn_process(&self, spec: &host::CommandSpec) -> anyhow::Result<host::HostProcess> {
            self.record_io();
            self.inner.spawn_process(spec)
        }

        fn terminal_launch(&self, cwd: &Path) -> anyhow::Result<Option<host::TerminalLaunch>> {
            self.record_io();
            self.inner.terminal_launch(cwd)
        }
    }

    /// **The project-switch handler performs zero host round trips** (to prevent recurrence of the
    /// 20-second hang on 2026-09-05).
    ///
    /// gpui's test executor is deterministic: background tasks do not progress until `run_until_parked`.
    /// So "the I/O count immediately after `switch_project` returns" = **the round trips paid by the UI thread**
    /// If it is not zero, the app freezes for those round trips.
    /// Also verify that enumeration actually happens after parking (to ensure moving it to the background did not
    /// drop the work).
    #[gpui::test]
    fn switching_projects_never_blocks_the_ui_thread(cx: &mut gpui::TestAppContext) {
        let root = std::env::temp_dir().join(format!(
            "mycoder_workspace_blocking_io_audit_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("audit.txt"), "blocking io audit\n").unwrap();
        let settings_path = root.join("settings.json");
        std::fs::write(&settings_path, r#"{"onboarded":true}"#).unwrap();
        cx.update(|cx| settings::init(Some(settings_path), None, cx));

        let audit = Arc::new(BlockingIoAuditHost::new());
        let sources = vec![
            ProjectSource::new(host::LocalHost::shared(), root.clone()),
            ProjectSource::new(audit.clone(), root.clone()),
        ];
        let (workspace, cx) = cx.add_window_view(|_window, cx| {
            Workspace::new_sources(sources, Theme::dark(), None, cx)
        });
        cx.run_until_parked();

        let before = audit.io_calls();
        workspace.update_in(cx, |workspace, window, cx| {
            workspace.switch_project(1, window, cx);
        });
        assert_eq!(
            audit.io_calls(),
            before,
            "The switch handler calls host I/O on the UI thread"
        );

        cx.run_until_parked();
        assert!(
            audit.io_calls() > before,
            "Enumeration does not run in the background either (work was dropped)"
        );

        // Same teardown-race avoidance as other tests (drop the watcher before removing the root).
        workspace.update_in(cx, |workspace, _window, _cx| {
            for session in workspace.project_sessions.sessions.iter_mut() {
                session._watch = None;
                session._watch_pump = None;
            }
        });
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn active_index_after_removal_shifts_correctly() {
        // [A,B,C,D] active=C(2)
        // Remove the one before (A, 0) → the next moves back one = index 1 (C).
        assert_eq!(active_index_after_removal(2, 0, 3), 1);
        // Remove the one after (D, 3) → active unchanged (C).
        assert_eq!(active_index_after_removal(2, 3, 3), 2);
        // Remove active itself (C, 2, not last) → same index (D moves up).
        assert_eq!(active_index_after_removal(2, 2, 3), 2);
        // Remove the last and active (D, 3 of [A,B,C,D]) → one back (C=2).
        assert_eq!(active_index_after_removal(3, 3, 3), 2);
        // Remove the first and active (A, 0) → 0 (B moves up).
        assert_eq!(active_index_after_removal(0, 0, 3), 0);
        // Remove active(1) from two items → 0.
        assert_eq!(active_index_after_removal(1, 1, 1), 0);
    }

    #[test]
    fn project_switch_only_selects_an_existing_different_session() {
        assert_eq!(active_index_after_switch(0, 1, 2), Some(1));
        assert_eq!(active_index_after_switch(1, 0, 2), Some(0));
        assert_eq!(active_index_after_switch(1, 1, 2), None);
        assert_eq!(active_index_after_switch(0, 2, 2), None);
    }

    #[gpui::test]
    fn project_switch_preserves_dirty_undo_and_child_entities(cx: &mut gpui::TestAppContext) {
        let root =
            std::env::temp_dir().join(format!("mycoder_workspace_switch_{}", std::process::id()));
        let project_a = root.join("a");
        let project_b = root.join("b");
        let file_a = project_a.join("a.txt");
        let file_b = project_b.join("b.txt");
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&project_a).unwrap();
        std::fs::create_dir_all(&project_b).unwrap();
        std::fs::write(&file_a, "fn a() {}\n").unwrap();
        std::fs::write(&file_b, "fn b() {}\n").unwrap();
        let settings_path = root.join("settings.json");
        std::fs::write(&settings_path, r#"{"onboarded":true}"#).unwrap();
        cx.update(|cx| settings::init(Some(settings_path), None, cx));

        let (workspace, cx) = cx.add_window_view(|_window, cx| {
            Workspace::new(
                vec![project_a.clone(), project_b.clone()],
                Theme::dark(),
                None,
                cx,
            )
        });
        workspace.update_in(cx, |workspace, window, cx| {
            workspace.restore_open_file(
                &[
                    RestoredTabs::single(file_a.clone()),
                    RestoredTabs::single(file_b.clone()),
                ],
                window,
                cx,
            );
        });

        let editor_a = workspace.read_with(cx, |workspace, _cx| {
            workspace.active_editor().expect("project A editor")
        });
        editor_a.update(cx, |editor, cx| editor.insert_text("dirty_", cx));
        assert!(editor_a.read_with(cx, |editor, _| editor.buffer().is_dirty()));
        assert!(editor_a.read_with(cx, |editor, _| editor.buffer().text().starts_with("dirty_")));

        let entities_a = workspace.update_in(cx, |workspace, _window, cx| {
            let session = &workspace.project_sessions.sessions[0];
            let terminal_dock = session.terminal_dock.clone();
            let terminal = terminal_dock.update(cx, |dock, cx| dock.ensure_active_test(cx));
            (
                session.agent_panel.entity_id(),
                session.explorer.entity_id(),
                session.git_panel.entity_id(),
                session.todo_panel.entity_id(),
                session.tests_dock.entity_id(),
                terminal_dock.entity_id(),
                terminal.entity_id(),
            )
        });

        workspace.update_in(cx, |workspace, window, cx| {
            workspace.switch_project(1, window, cx);
        });
        let entities_b = workspace.update_in(cx, |workspace, _window, cx| {
            let session = &workspace.project_sessions.sessions[1];
            let terminal_dock = session.terminal_dock.clone();
            let terminal = terminal_dock.update(cx, |dock, cx| dock.ensure_active_test(cx));
            (
                session.agent_panel.entity_id(),
                session.explorer.entity_id(),
                session.git_panel.entity_id(),
                session.todo_panel.entity_id(),
                session.tests_dock.entity_id(),
                terminal_dock.entity_id(),
                terminal.entity_id(),
            )
        });
        assert_ne!(
            entities_a, entities_b,
            "projects must not share child entities"
        );

        workspace.update_in(cx, |workspace, window, cx| {
            workspace.switch_project(0, window, cx);
        });
        let (returned_editor, returned_entities) =
            workspace.update_in(cx, |workspace, _window, cx| {
                let session = &workspace.project_sessions.sessions[0];
                let terminal_dock = session.terminal_dock.clone();
                let terminal = terminal_dock.update(cx, |dock, cx| dock.ensure_active_test(cx));
                (
                    workspace
                        .active_editor()
                        .expect("returned project A editor"),
                    (
                        session.agent_panel.entity_id(),
                        session.explorer.entity_id(),
                        session.git_panel.entity_id(),
                        session.todo_panel.entity_id(),
                        session.tests_dock.entity_id(),
                        terminal_dock.entity_id(),
                        terminal.entity_id(),
                    ),
                )
            });
        assert_eq!(returned_editor.entity_id(), editor_a.entity_id());
        assert_eq!(returned_entities, entities_a);
        assert!(
            returned_editor.read_with(cx, |editor, _| editor.buffer().text().starts_with("dirty_"))
        );

        let editor_focus = returned_editor.read_with(cx, |editor, cx| editor.focus_handle(cx));
        cx.update(|window, cx| {
            window.focus(&editor_focus, cx);
            editor_focus.dispatch_action(&editor_view::Undo, window, cx);
        });
        assert_eq!(
            returned_editor.read_with(cx, |editor, _| editor.buffer().text()),
            "fn a() {}\n",
            "undo history must survive A → B → A",
        );

        // Drop the notify watcher for every session before deleting watched paths. If teardown proceeds
        // with the watched root still deleted, the fsevents thread destructor can
        // panic → SIGABRT (a race visible only during full-suite parallel runs).
        workspace.update_in(cx, |workspace, _window, _cx| {
            for session in workspace.project_sessions.sessions.iter_mut() {
                session._watch = None;
                session._watch_pump = None;
            }
        });
        let _ = std::fs::remove_dir_all(root);
    }

    /// PDFs open as a display-only tab hosting an OS viewer.
    /// Previously it fell through the text path and failed UTF-8 decoding, with **no tab opening and no response**.
    #[gpui::test]
    fn opening_a_pdf_gives_a_native_viewer_tab_not_a_text_buffer(cx: &mut gpui::TestAppContext) {
        // The native PDF viewer is around Webview (unsupported on Linux; falls back to a text buffer). Skip OS-specific behavior verification where present.
        if !webview_view::is_supported() {
            return;
        }

        let root = std::env::temp_dir().join(format!("mycoder_pdf_tab_{}", std::process::id()));
        let project = root.join("papers");
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&project).unwrap();
        let pdf = project.join("spec.pdf");
        // A minimal PDF with a leading binary comment. The point is that it cannot be read as UTF-8.
        std::fs::write(&pdf, b"%PDF-1.7\n%\xE2\xE3\xCF\xD3\n%%EOF\n").unwrap();
        assert!(
            String::from_utf8(std::fs::read(&pdf).unwrap()).is_err(),
            "Assumes a file that cannot be read as text"
        );
        let settings_path = root.join("settings.json");
        std::fs::write(&settings_path, r#"{"onboarded":true}"#).unwrap();
        cx.update(|cx| settings::init(Some(settings_path), None, cx));
        // The test window has no raw window handle = no native child view can be made (only silence creation).
        ::webview_view::disable_native_webviews_for_tests();

        let (workspace, cx) = cx.add_window_view(|_window, cx| {
            Workspace::new(vec![project.clone()], Theme::dark(), None, cx)
        });
        workspace.update_in(cx, |workspace, window, cx| {
            for session in workspace.project_sessions.sessions.iter_mut() {
                session._watch = None;
                session._watch_pump = None;
            }
            workspace.restore_open_file(&[RestoredTabs::single(pdf.clone())], window, cx);

            let tab = workspace
                .tabs
                .get(workspace.active_tab)
                .expect("One PDF tab opens");
            assert_eq!(tab.path, pdf);
            let view = tab.pdf().expect("The PDF tab has a PdfView");
            assert!(
                view.read(cx).has_native_viewer(),
                "Local PDFs are hosted in the OS viewer (macOS / Windows)"
            );
            assert!(
                workspace.active_editor().is_none(),
                "PDFs do not create a text buffer (excluded from editing, saving and LSP)"
            );
            assert!(!tab.is_dirty(cx), "A display-only tab has no unsaved changes")
        });
        let _ = std::fs::remove_dir_all(root);
    }

    /// Clicking on the GPUI side during an HTML preview returns the OS keyboard focus held by the native WebView
    /// to GPUI (otherwise IME/Japanese input is absorbed by the WebView).
    #[gpui::test]
    fn clicking_outside_the_html_preview_returns_key_focus(cx: &mut gpui::TestAppContext) {
        let root =
            std::env::temp_dir().join(format!("mycoder_preview_focus_{}", std::process::id()));
        let project = root.join("site");
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&project).unwrap();
        let page = project.join("page.html");
        std::fs::write(&page, "<h1>hi</h1>\n").unwrap();
        let settings_path = root.join("settings.json");
        std::fs::write(&settings_path, r#"{"onboarded":true}"#).unwrap();
        cx.update(|cx| settings::init(Some(settings_path), None, cx));
        // The test window has no raw window handle = no native child view can be made.
        // Without creating one, exercise only the focus-handoff wiring.
        ::webview_view::disable_native_webviews_for_tests();

        let (workspace, cx) = cx.add_window_view(|_window, cx| {
            Workspace::new(vec![project.clone()], Theme::dark(), None, cx)
        });
        let editor = workspace.update_in(cx, |workspace, window, cx| {
            for session in workspace.project_sessions.sessions.iter_mut() {
                session._watch = None;
                session._watch_pump = None;
            }
            workspace.restore_open_file(&[RestoredTabs::single(page.clone())], window, cx);
            workspace.active_editor().expect("An HTML tab opens")
        });

        // Click once first to settle render and focus tracking. Otherwise the following assertions
        // could pass via the "focus changed during render" path, without testing the click path.
        cx.simulate_mouse_down(
            point(px(200.), px(400.)),
            MouseButton::Left,
            gpui::Modifiers::none(),
        );

        // Set up a state where the preview is shown and selected, with keys going to it.
        workspace.update_in(cx, |_workspace, _window, cx| {
            editor.update(cx, |editor, cx| {
                editor.set_rendered_html(true, cx);
                editor.set_surface_active(true, true, cx);
            });
        });
        assert!(
            editor.read_with(cx, |editor, cx| editor.html_preview_wants_key_focus(cx)),
            "When the preview is selected, it holds the keys"
        );

        // A click on the GPUI side = outside the WebView. Keys return to GPUI.
        cx.simulate_mouse_down(
            point(px(200.), px(400.)),
            MouseButton::Left,
            gpui::Modifiers::none(),
        );
        assert!(
            !editor.read_with(cx, |editor, cx| editor.html_preview_wants_key_focus(cx)),
            "A GPUI-side click does not return OS keyboard focus = Japanese cannot be entered in the composer"
        );

        workspace.update_in(cx, |workspace, _window, _cx| {
            for session in workspace.project_sessions.sessions.iter_mut() {
                session._watch = None;
                session._watch_pump = None;
            }
        });
        let _ = std::fs::remove_dir_all(&root);
    }

    /// While an overlay (⌘⇧P etc.) is open, the HTML preview's native child view must be hidden.
    /// OS child views are always in front of GPUI drawing, so without hiding, the palette cannot be read or clicked
    /// (user report 2026-09-13). It must return when closed (leaving it hidden looks like "the preview disappeared").
    #[gpui::test]
    fn overlays_hide_the_html_preview_while_they_are_open(cx: &mut gpui::TestAppContext) {
        let root =
            std::env::temp_dir().join(format!("mycoder_preview_overlay_{}", std::process::id()));
        let project = root.join("site");
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&project).unwrap();
        let page = project.join("page.html");
        std::fs::write(&page, "<h1>hi</h1>\n").unwrap();
        let settings_path = root.join("settings.json");
        std::fs::write(&settings_path, r#"{"onboarded":true}"#).unwrap();
        cx.update(|cx| settings::init(Some(settings_path), None, cx));
        ::webview_view::disable_native_webviews_for_tests();

        let (workspace, cx) = cx.add_window_view(|_window, cx| {
            Workspace::new(vec![project.clone()], Theme::dark(), None, cx)
        });
        let editor = workspace.update_in(cx, |workspace, window, cx| {
            for session in workspace.project_sessions.sessions.iter_mut() {
                session._watch = None;
                session._watch_pump = None;
            }
            workspace.restore_open_file(&[RestoredTabs::single(page.clone())], window, cx);
            let editor = workspace.active_editor().expect("An HTML tab opens");
            editor.update(cx, |editor, cx| {
                editor.set_rendered_html(true, cx);
                editor.set_surface_active(true, true, cx);
            });
            editor
        });
        cx.run_until_parked();
        assert!(
            editor.read_with(cx, |editor, cx| editor.html_preview_is_active(cx)),
            "The native child view is shown while the preview is selected"
        );

        workspace.update_in(cx, |workspace, window, cx| {
            workspace.open_command_palette(&CommandPalette, window, cx);
        });
        cx.run_until_parked();
        assert!(
            !editor.read_with(cx, |editor, cx| editor.html_preview_is_active(cx)),
            "Leaving the native child view during an overlay makes it sit in front and hide the palette"
        );
        assert!(
            !editor.read_with(cx, |editor, cx| editor.html_preview_wants_key_focus(cx)),
            "Return keyboard focus to GPUI when hiding (prevents Japanese text from failing in the palette)"
        );

        workspace.update_in(cx, |workspace, window, cx| {
            workspace.close_picker(window, cx);
        });
        cx.run_until_parked();
        assert!(
            editor.read_with(cx, |editor, cx| editor.html_preview_is_active(cx)),
            "The preview returns when closed"
        );

        workspace.update_in(cx, |workspace, _window, _cx| {
            for session in workspace.project_sessions.sessions.iter_mut() {
                session._watch = None;
                session._watch_pump = None;
            }
        });
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Tabs closed with ⌘W / × do not come back after a restart. Verified by round-tripping the window-session row (mycoder.db).
    /// Reproduces the report "closed tabs come back" (2026-09-10).
    #[gpui::test]
    fn closed_tabs_do_not_come_back_after_restart(cx: &mut gpui::TestAppContext) {
        let root =
            std::env::temp_dir().join(format!("mycoder_tab_close_persist_{}", std::process::id()));
        let project_a = root.join("a");
        let project_b = root.join("b");
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&project_a).unwrap();
        std::fs::create_dir_all(&project_b).unwrap();
        let a1 = project_a.join("a1.txt");
        let a2 = project_a.join("a2.txt");
        let a3 = project_a.join("a3.txt");
        let b1 = project_b.join("b1.txt");
        let b2 = project_b.join("b2.txt");
        for path in [&a1, &a2, &a3, &b1, &b2] {
            std::fs::write(path, "x\n").unwrap();
        }
        let settings_path = root.join("settings.json");
        std::fs::write(&settings_path, r#"{"onboarded":true}"#).unwrap();
        cx.update(|cx| settings::init(Some(settings_path), None, cx));

        let storage = storage::Storage::open(&root.join("mycoder.db")).unwrap();
        let persistence = WindowPersistence {
            storage: Some(storage.clone()),
            window_id: Some("w1".to_string()),
        };
        let (workspace, cx) = cx.add_window_view(|_window, cx| {
            Workspace::new(
                vec![project_a.clone(), project_b.clone()],
                Theme::dark(),
                Some(persistence),
                cx,
            )
        });
        workspace.update_in(cx, |workspace, window, cx| {
            for session in workspace.project_sessions.sessions.iter_mut() {
                session._watch = None;
                session._watch_pump = None;
            }
            workspace.restore_open_file(
                &[
                    RestoredTabs {
                        files: vec![a1.clone(), a2.clone(), a3.clone()],
                        active: 0,
                        pinned: Vec::new(),
                    },
                    RestoredTabs {
                        files: vec![b1.clone(), b2.clone()],
                        active: 0,
                        pinned: Vec::new(),
                    },
                ],
                window,
                cx,
            );
            assert_eq!(workspace.tabs.len(), 3, "Three tabs open in A");

            // Close the middle tab of A.
            workspace.close_tab_at(1, window, cx);
            assert_eq!(workspace.tabs.len(), 2);

            // Switch to B (lazy restore) → close one tab → return to A.
            workspace.switch_project(1, window, cx);
            assert_eq!(workspace.tabs.len(), 2, "B's tabs are restored lazily");
            workspace.close_tab_at(0, window, cx);
            workspace.switch_project(0, window, cx);

            // Equivalent of ⌘Q (synchronous flush).
            workspace.flush_window_session_for_quit();
        });

        let rows = storage.claim_window_sessions().unwrap();
        assert_eq!(rows.len(), 1, "One window-session row");
        let (projects, _active) =
            crate::persistence::decode_window_session(&rows[0].1).expect("Decodable");
        assert_eq!(
            projects[0].open_files,
            vec![a1, a3],
            "A: closed tabs must not remain in the window session"
        );
        assert_eq!(
            projects[1].open_files,
            vec![b2],
            "B: closed tabs must not remain in the window session"
        );

        workspace.update_in(cx, |workspace, _window, _cx| {
            for session in workspace.project_sessions.sessions.iter_mut() {
                session._watch = None;
                session._watch_pump = None;
            }
        });
        drop(storage);
        let _ = std::fs::remove_dir_all(&root);
    }

    /// The tab menu's "Close other tabs" / "Close tabs to the right" keep the clicked tab.
    /// Closing from the back keeps indices stable — if this breaks, a different file gets closed.
    #[gpui::test]
    fn the_tab_menu_closes_the_tabs_it_names(cx: &mut gpui::TestAppContext) {
        let root =
            std::env::temp_dir().join(format!("mycoder_tab_menu_close_{}", std::process::id()));
        let project = root.join("a");
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&project).unwrap();
        let files: Vec<PathBuf> = (1..=4)
            .map(|index| project.join(format!("f{index}.txt")))
            .collect();
        for path in &files {
            std::fs::write(path, "x\n").unwrap();
        }
        let settings_path = root.join("settings.json");
        std::fs::write(&settings_path, r#"{"onboarded":true}"#).unwrap();
        cx.update(|cx| settings::init(Some(settings_path), None, cx));

        let (workspace, cx) = cx.add_window_view(|_window, cx| {
            Workspace::new(vec![project.clone()], Theme::dark(), None, cx)
        });
        workspace.update_in(cx, |workspace, window, cx| {
            for session in workspace.project_sessions.sessions.iter_mut() {
                session._watch = None;
                session._watch_pump = None;
            }
            workspace.restore_open_file(
                &[RestoredTabs {
                    files: files.clone(),
                    active: 0,
                    pinned: Vec::new(),
                }],
                window,
                cx,
            );
            assert_eq!(workspace.tabs.len(), 4);

            // Close to the right of the second tab (index 1) → f1, f2 remain.
            workspace.close_tabs_to_right(1, window, cx);
            let left: Vec<PathBuf> = workspace.tabs.iter().map(|tab| tab.path.clone()).collect();
            assert_eq!(left, vec![files[0].clone(), files[1].clone()]);

            // Keep only the remaining second tab → only f2, and it is active.
            workspace.close_other_tabs(1, window, cx);
            let left: Vec<PathBuf> = workspace.tabs.iter().map(|tab| tab.path.clone()).collect();
            assert_eq!(left, vec![files[1].clone()]);
            assert_eq!(workspace.active_tab, 0);

            for session in workspace.project_sessions.sessions.iter_mut() {
                session._watch = None;
                session._watch_pump = None;
            }
        });
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Even immediately after clicking the window's ×, the save of a just-closed tab is not lost.
    #[gpui::test]
    fn closing_the_window_does_not_drop_the_pending_tab_save(cx: &mut gpui::TestAppContext) {
        let root =
            std::env::temp_dir().join(format!("mycoder_tab_close_window_{}", std::process::id()));
        let project_a = root.join("a");
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&project_a).unwrap();
        let a1 = project_a.join("a1.txt");
        let a2 = project_a.join("a2.txt");
        let a3 = project_a.join("a3.txt");
        for path in [&a1, &a2, &a3] {
            std::fs::write(path, "x\n").unwrap();
        }
        let settings_path = root.join("settings.json");
        std::fs::write(&settings_path, r#"{"onboarded":true}"#).unwrap();
        cx.update(|cx| settings::init(Some(settings_path), None, cx));

        let storage = storage::Storage::open(&root.join("mycoder.db")).unwrap();
        let persistence = WindowPersistence {
            storage: Some(storage.clone()),
            window_id: Some("w1".to_string()),
        };
        let (workspace, cx) = cx.add_window_view(|_window, cx| {
            Workspace::new(
                vec![project_a.clone()],
                Theme::dark(),
                Some(persistence),
                cx,
            )
        });
        workspace.update_in(cx, |workspace, window, cx| {
            for session in workspace.project_sessions.sessions.iter_mut() {
                session._watch = None;
                session._watch_pump = None;
            }
            workspace.restore_open_file(
                &[RestoredTabs {
                    files: vec![a1.clone(), a2.clone(), a3.clone()],
                    active: 0,
                    pinned: Vec::new(),
                }],
                window,
                cx,
            );
        });
        cx.run_until_parked(); // the three-tab state is written to the DB

        // Close a tab, then click the window's × before the writer runs.
        workspace.update_in(cx, |workspace, window, cx| {
            workspace.close_tab_at(1, window, cx);
            workspace.mark_window_closed();
        });
        cx.run_until_parked();

        let rows = storage.claim_window_sessions().unwrap();
        let (projects, _active) =
            crate::persistence::decode_window_session(&rows[0].1).expect("Decodable");
        assert_eq!(
            projects[0].open_files,
            vec![a1, a3],
            "The tab operation just before closing the window was not saved"
        );

        drop(storage);
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Even if an unopenable project (e.g. a vanished worktree) is mixed in,
    /// the tab list must not be restored shifted onto a different project.
    #[gpui::test]
    fn a_missing_project_does_not_shift_restored_tabs(cx: &mut gpui::TestAppContext) {
        let root =
            std::env::temp_dir().join(format!("mycoder_tab_restore_shift_{}", std::process::id()));
        let project_a = root.join("a");
        let project_c = root.join("c");
        let missing = root.join("gone");
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&project_a).unwrap();
        std::fs::create_dir_all(&project_c).unwrap();
        let a1 = project_a.join("a1.txt");
        let c1 = project_c.join("c1.txt");
        std::fs::write(&a1, "x\n").unwrap();
        std::fs::write(&c1, "x\n").unwrap();
        let settings_path = root.join("settings.json");
        std::fs::write(&settings_path, r#"{"onboarded":true}"#).unwrap();
        cx.update(|cx| settings::init(Some(settings_path), None, cx));

        let (workspace, cx) = cx.add_window_view(|_window, cx| {
            Workspace::new_sources_with_active(
                vec![
                    ProjectSource::local(project_a.clone()),
                    ProjectSource::local(missing.clone()),
                    ProjectSource::local(project_c.clone()),
                ],
                2, // active is c (by source)
                Theme::dark(),
                None,
                cx,
            )
        });
        workspace.update_in(cx, |workspace, window, cx| {
            for session in workspace.project_sessions.sessions.iter_mut() {
                session._watch = None;
                session._watch_pump = None;
            }
            assert_eq!(
                workspace.project_sessions.projects.len(),
                2,
                "Vanished projects are skipped"
            );
            assert_eq!(
                workspace.project_sessions.active, 1,
                "Map active into the compacted order"
            );
            workspace.restore_open_file(
                &[
                    RestoredTabs::single(a1.clone()),
                    RestoredTabs::single(missing.join("gone.txt")),
                    RestoredTabs::single(c1.clone()),
                ],
                window,
                cx,
            );
            assert_eq!(
                workspace.project_sessions.projects[1].open_files,
                vec![c1.clone()],
                "c's tab list was swapped with another project's"
            );
        });
        let _ = std::fs::remove_dir_all(&root);
    }

    /// While the rail has focus, plain ↑/↓ switch projects, and **focus stays on the rail after switching** —
    /// so you can press repeatedly. Escape exits to the work surface; ⌘{ ⌘} always remains tab switching (2026-09-12).
    #[gpui::test]
    fn rail_focus_routes_arrow_keys_to_projects(cx: &mut gpui::TestAppContext) {
        fn key(stroke: &str) -> KeyDownEvent {
            KeyDownEvent {
                keystroke: gpui::Keystroke::parse_with_os(stroke, gpui::OperatingSystem::Linux)
                    .unwrap(),
                is_held: false,
                prefer_character_input: false,
            }
        }

        let root =
            std::env::temp_dir().join(format!("mycoder_rail_arrow_switch_{}", std::process::id()));
        let project_a = root.join("a");
        let project_b = root.join("b");
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&project_a).unwrap();
        std::fs::create_dir_all(&project_b).unwrap();
        let settings_path = root.join("settings.json");
        std::fs::write(&settings_path, r#"{"onboarded":true}"#).unwrap();
        cx.update(|cx| settings::init(Some(settings_path), None, cx));

        let (workspace, cx) = cx.add_window_view(|_window, cx| {
            Workspace::new(
                vec![project_a.clone(), project_b.clone()],
                Theme::dark(),
                None,
                cx,
            )
        });
        workspace.update_in(cx, |workspace, window, cx| {
            for session in workspace.project_sessions.sessions.iter_mut() {
                session._watch = None;
                session._watch_pump = None;
            }
            assert_eq!(workspace.project_sessions.active, 0);

            // Press the rail to put focus there.
            let rail = workspace.chrome.rail_focus.clone();
            window.focus(&rail, cx);

            workspace.on_rail_key_down(&key("down"), window, cx);
            assert_eq!(
                workspace.project_sessions.active, 1,
                "↓ goes to the next project"
            );
            assert!(
                workspace.chrome.rail_focus.is_focused(window),
                "Unless focus stays on the rail after switching, the second ↑↓ has no effect"
            );

            workspace.on_rail_key_down(&key("down"), window, cx);
            assert_eq!(workspace.project_sessions.active, 0, "Wraps from the end to the start");
            workspace.on_rail_key_down(&key("up"), window, cx);
            assert_eq!(
                workspace.project_sessions.active, 1,
                "↑ goes to the previous project (wrapping)"
            );

            // Do not intercept modified keys (⌃⌘↑↓ is handled by the keymap).
            workspace.on_rail_key_down(&key("ctrl-cmd-down"), window, cx);
            assert_eq!(
                workspace.project_sessions.active, 1,
                "Modified keys are not handled here"
            );

            // ⌘{ ⌘} stays tab switching even with rail focus (the override was removed).
            workspace.select_next_tab(&SelectNextTab, window, cx);
            workspace.select_prev_tab(&SelectPrevTab, window, cx);
            assert_eq!(
                workspace.project_sessions.active, 1,
                "⌘{{ ⌘}} does not move projects"
            );

            // Escape returns to the work surface = subsequent ↑/↓ no longer reach the rail.
            workspace.on_rail_key_down(&key("escape"), window, cx);
            assert!(
                !workspace.chrome.rail_focus.is_focused(window),
                "Escape removes focus from the rail"
            );
        });
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Rail key operations (↑/↓, ⌃⌘↑↓, ⌘1..9) count **only slots shown on the rail**. Captain and
    /// Task worktrees created by Captain or ＋ Task are appended to the slots but are not shown on the rail, so they are
    /// not included (user pointed out 2026-10-07: navigation had included worktrees).
    #[gpui::test]
    fn rail_keys_skip_task_worktrees(cx: &mut gpui::TestAppContext) {
        fn key(stroke: &str) -> KeyDownEvent {
            KeyDownEvent {
                keystroke: gpui::Keystroke::parse_with_os(stroke, gpui::OperatingSystem::Linux)
                    .unwrap(),
                is_held: false,
                prefer_character_input: false,
            }
        }

        let root = std::env::temp_dir().join(format!(
            "mycoder_rail_skips_tasks_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        // Slot order = a / b / two Tasks of a / c (c was opened after creating the Tasks).
        // Only three slots appear on the rail: a, b, c.
        let roots: Vec<PathBuf> = ["a", "b", "a-task-1", "a-task-2", "c"]
            .iter()
            .map(|name| root.join(name))
            .collect();
        for path in &roots {
            std::fs::create_dir_all(path).unwrap();
        }
        let settings_path = root.join("settings.json");
        std::fs::write(
            &settings_path,
            r#"{"onboarded":true,"agent_prewarm":false}"#,
        )
        .unwrap();
        cx.update(|cx| settings::init(Some(settings_path), None, cx));

        let (workspace, cx) = cx
            .add_window_view(|_window, cx| Workspace::new(roots.clone(), Theme::dark(), None, cx));
        workspace.update_in(cx, |workspace, window, cx| {
            for session in workspace.project_sessions.sessions.iter_mut() {
                session._watch = None;
                session._watch_pump = None;
            }
            for (index, repository) in ["repo-a", "repo-b", "repo-a", "repo-a", "repo-c"]
                .iter()
                .enumerate()
            {
                workspace.project_sessions.projects[index]
                    .task_space
                    .repository_id = repository.to_string();
            }
            for index in [2, 3] {
                workspace.project_sessions.projects[index].task_space.kind = SpaceKind::Task;
            }
            assert_eq!(workspace.rail_slots(), vec![0, 1, 4]);
            assert_eq!(workspace.project_sessions.active, 0);

            let rail = workspace.chrome.rail_focus.clone();
            window.focus(&rail, cx);
            workspace.on_rail_key_down(&key("down"), window, cx);
            assert_eq!(workspace.project_sessions.active, 1, "a → b");
            workspace.on_rail_key_down(&key("down"), window, cx);
            assert_eq!(
                workspace.project_sessions.active, 4,
                "After b comes c; the intervening Task worktrees are skipped"
            );
            workspace.on_rail_key_down(&key("down"), window, cx);
            assert_eq!(workspace.project_sessions.active, 0, "Wraps from the end to the start");
            workspace.on_rail_key_down(&key("up"), window, cx);
            assert_eq!(workspace.project_sessions.active, 4, "↑ also skips Tasks");

            // ⌃⌘↑↓ cycles the same way. When on a Task, count from the lit a slot on the rail.
            workspace.switch_project(2, window, cx);
            assert_eq!(workspace.project_sessions.active, 2);
            workspace.switch_adjacent_project(1, window, cx);
            assert_eq!(workspace.project_sessions.active, 1, "After a's Task comes b");
            workspace.switch_project(3, window, cx);
            workspace.switch_adjacent_project(-1, window, cx);
            assert_eq!(workspace.project_sessions.active, 4, "Before a's Task is c");

            // ⌘1..9 addresses the nth rail slot. ⌘3 = c (not the third slot's Task); ⌘4 has no slot.
            workspace.switch_rail_project_flashed(0, window, cx);
            assert_eq!(workspace.project_sessions.active, 0);
            workspace.switch_rail_project_flashed(2, window, cx);
            assert_eq!(
                workspace.project_sessions.active, 4,
                "⌘3 is c, the third rail slot"
            );
            workspace.switch_rail_project_flashed(3, window, cx);
            assert_eq!(
                workspace.project_sessions.active, 4,
                "⌘4 does nothing because there is no fourth rail slot (does not go to a Task)"
            );
        });
        let _ = std::fs::remove_dir_all(&root);
    }

    /// While repeatedly pressing ↑/↓ on the rail, landing on a **not-yet-open project** and
    /// triggering tab restore must not move the key target off the rail. Restore moves focus to the editor for each tab,
    /// so unless it is returned, ↑/↓ becomes caret movement from that moment and repeated presses stop
    /// (appearing to stop when an HTML tab shows up; user report 2026-09-19).
    #[gpui::test]
    fn restoring_a_projects_tabs_does_not_steal_the_rails_keys(cx: &mut gpui::TestAppContext) {
        fn key(stroke: &str) -> KeyDownEvent {
            KeyDownEvent {
                keystroke: gpui::Keystroke::parse_with_os(stroke, gpui::OperatingSystem::Linux)
                    .unwrap(),
                is_held: false,
                prefer_character_input: false,
            }
        }

        let root =
            std::env::temp_dir().join(format!("mycoder_rail_restore_focus_{}", std::process::id()));
        let project_a = root.join("a");
        let project_b = root.join("b");
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&project_a).unwrap();
        std::fs::create_dir_all(&project_b).unwrap();
        let page = project_b.join("index.html");
        std::fs::write(&page, "<h1>hi</h1>\n").unwrap();
        let settings_path = root.join("settings.json");
        std::fs::write(&settings_path, r#"{"onboarded":true}"#).unwrap();
        cx.update(|cx| settings::init(Some(settings_path), None, cx));
        ::webview_view::disable_native_webviews_for_tests();

        let (workspace, cx) = cx.add_window_view(|_window, cx| {
            Workspace::new(
                vec![project_a.clone(), project_b.clone()],
                Theme::dark(),
                None,
                cx,
            )
        });
        workspace.update_in(cx, |workspace, window, cx| {
            for session in workspace.project_sessions.sessions.iter_mut() {
                session._watch = None;
                session._watch_pump = None;
            }
            // Make b "not yet opened, with one HTML tab" (so landing triggers restore).
            workspace.project_sessions.projects[1].open_files = vec![page.clone()];
            workspace.project_sessions.projects[1].active_file = 0;
            workspace.project_sessions.sessions[1].loaded = false;

            let rail = workspace.chrome.rail_focus.clone();
            window.focus(&rail, cx);
            workspace.on_rail_key_down(&key("down"), window, cx);
            assert_eq!(workspace.project_sessions.active, 1, "↓ goes to b");
            assert_eq!(workspace.tabs.len(), 1, "b's tab is restored");
            assert!(
                workspace.chrome.rail_focus.is_focused(window),
                "Tab restore stole the key target from the rail (repeated ↑/↓ stopped)"
            );

            // Repeated presses continue (if they had stopped, active would not change here).
            workspace.on_rail_key_down(&key("down"), window, cx);
            assert_eq!(workspace.project_sessions.active, 0, "↑/↓ still works after restore");

            for session in workspace.project_sessions.sessions.iter_mut() {
                session._watch = None;
                session._watch_pump = None;
            }
        });
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Even during AI full-screen, operations that bring the editor area forward (open settings, open a file) must work.
    /// Full-screen replaces the center with the Agent, so without folding it, "opening" would appear to do nothing.
    #[gpui::test]
    fn opening_a_surface_while_the_agent_is_maximized_unmaximizes_it(
        cx: &mut gpui::TestAppContext,
    ) {
        let root =
            std::env::temp_dir().join(format!("mycoder_agent_unmaximize_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let file = root.join("a.txt");
        std::fs::write(&file, "x\n").unwrap();
        let settings_path = root.join("settings.json");
        std::fs::write(&settings_path, r#"{"onboarded":true}"#).unwrap();
        cx.update(|cx| settings::init(Some(settings_path), None, cx));

        let (workspace, cx) = cx.add_window_view(|_window, cx| {
            Workspace::new(vec![root.clone()], Theme::dark(), None, cx)
        });
        workspace.update_in(cx, |workspace, window, cx| {
            for session in workspace.project_sessions.sessions.iter_mut() {
                session._watch = None;
                session._watch_pump = None;
            }

            // Open settings with ⌘,.
            workspace.toggle_agent_full_screen_state(window, cx);
            assert!(workspace.chrome.agent_full_screen);
            workspace.open_settings_action(&OpenSettings, window, cx);
            assert!(workspace.chrome.show_settings);
            assert!(
                !workspace.chrome.agent_full_screen,
                "Opening settings folds full-screen (settings cannot be seen while the center is the Agent)"
            );
            assert!(workspace.selected_surface().is_agent(), "AI remains after returning");

            // File-opening paths (⌘P, tree, search jump).
            workspace.toggle_agent_full_screen_state(window, cx);
            assert!(workspace.chrome.agent_full_screen);
            workspace.open_file(file.clone(), window, cx);
            assert!(
                !workspace.chrome.agent_full_screen,
                "Opening a file folds full-screen"
            );

            // A transcript link (reported 2026-11-12: clicking in full-screen showed nothing).
            workspace.toggle_agent_full_screen_state(window, cx);
            assert!(workspace.chrome.agent_full_screen);
            let active = workspace.project_sessions.active;
            workspace.open_transcript_path(active, file.clone(), Some(1), None, cx);
            assert!(
                !workspace.chrome.agent_full_screen,
                "Clicking a transcript link folds full-screen"
            );
        });
        let _ = std::fs::remove_dir_all(&root);
    }

    #[gpui::test]
    fn agent_full_screen_keeps_thread_tab_keys(cx: &mut gpui::TestAppContext) {
        let root = std::env::temp_dir().join(format!(
            "mycoder_agent_fullscreen_keys_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let settings_path = root.join("settings.json");
        std::fs::write(&settings_path, r#"{"onboarded":true}"#).unwrap();
        cx.update(|cx| {
            settings::init(Some(settings_path), None, cx);
            let bindings = keymap_core::load_bindings(keymap_core::DEFAULT_KEYMAP_JSON, cx)
                .expect("Could load the default keymap");
            cx.bind_keys(bindings);
        });

        let (workspace, cx) = cx.add_window_view(|_window, cx| {
            Workspace::new(vec![root.clone()], Theme::dark(), None, cx)
        });
        workspace.update_in(cx, |workspace, window, cx| {
            // If the notify watcher's real thread wakes a test-scheduler task, the test is judged "non-deterministic" and
            // panics, so drop unnecessary watchers at the start of key-delivery tests.
            for session in workspace.project_sessions.sessions.iter_mut() {
                session._watch = None;
                session._watch_pump = None;
            }
            workspace
                .agent_panel
                .update(cx, |panel, cx| panel.new_thread(cx));
            workspace.toggle_agent_full_screen_state(window, cx);
        });
        cx.run_until_parked();
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
        });
        cx.run_until_parked();

        let before = workspace.read_with(cx, |workspace, cx| {
            workspace.agent_panel.read(cx).statuses().len()
        });
        assert_eq!(before, 2, "Assumes two threads");

        // Touching the left dock (explorer etc.) during full-screen sets agent_active to false.
        // ⌘W must still act on the thread tab afterwards (the real bug's reproduction condition).
        workspace.update_in(cx, |workspace, _window, _cx| {
            workspace.select_surface(SurfaceSelection::Editor);
        });
        cx.simulate_keystrokes("cmd-w");
        let after = workspace.read_with(cx, |workspace, cx| {
            workspace.agent_panel.read(cx).statuses().len()
        });
        assert_eq!(after, 1, "⌘W closes the thread tab even in AI full-screen");

        workspace.update_in(cx, |workspace, _window, _cx| {
            for session in workspace.project_sessions.sessions.iter_mut() {
                session._watch = None;
                session._watch_pump = None;
            }
        });
        let _ = std::fs::remove_dir_all(root);
    }

    /// ⌘T in the Agent tab's input = new thread (the counterpart of ⌘W closing). Since the input is an Editor,
    /// verify with real key delivery that it is not taken by the editor's ⌘T (workspace symbol search).
    #[gpui::test]
    fn cmd_t_in_the_agent_composer_opens_a_new_thread(cx: &mut gpui::TestAppContext) {
        let root = std::env::temp_dir().join(format!("mycoder_agent_cmd_t_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let settings_path = root.join("settings.json");
        std::fs::write(
            &settings_path,
            r#"{"onboarded":true,"agent_prewarm":false}"#,
        )
        .unwrap();
        cx.update(|cx| {
            settings::init(Some(settings_path), None, cx);
            let bindings = keymap_core::load_bindings(keymap_core::DEFAULT_KEYMAP_JSON, cx)
                .expect("Could load the default keymap");
            cx.bind_keys(bindings);
        });
        let (workspace, cx) = cx.add_window_view(|_window, cx| {
            Workspace::new(vec![root.clone()], Theme::dark(), None, cx)
        });
        workspace.update_in(cx, |workspace, _window, _cx| {
            for session in workspace.project_sessions.sessions.iter_mut() {
                session._watch = None;
                session._watch_pump = None;
            }
            // Agents is a permanent tab. Tab selection, not the right dock, determines what is shown, so
            // select the Agents tab before focusing the composer.
            workspace.select_surface(SurfaceSelection::Agent);
        });
        cx.run_until_parked();
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
        });
        workspace.update_in(cx, |workspace, window, cx| {
            workspace
                .agent_panel
                .update(cx, |panel, cx| panel.focus_composer(window, cx));
        });
        cx.run_until_parked();
        let threads = |workspace: &Entity<Workspace>, cx: &mut gpui::VisualTestContext| {
            workspace.read_with(cx, |workspace, cx| {
                workspace.agent_panel.read(cx).statuses().len()
            })
        };
        let before = threads(&workspace, cx);

        cx.simulate_keystrokes("cmd-t");
        assert_eq!(
            threads(&workspace, cx),
            before + 1,
            "⌘T in the input opens a new thread"
        );
        assert!(
            workspace.read_with(cx, |workspace, _| workspace.overlays.picker.is_none()),
            "The symbol-search picker does not open"
        );

        workspace.update_in(cx, |workspace, _window, _cx| {
            for session in workspace.project_sessions.sessions.iter_mut() {
                session._watch = None;
                session._watch_pump = None;
            }
        });
        let _ = std::fs::remove_dir_all(root);
    }

    /// For verifying terminal key delivery: installs the default keymap (`platform` version) and focuses
    /// one bottom-dock terminal. The terminal does not start a PTY (it records written bytes).
    fn terminal_key_fixture(
        cx: &mut gpui::TestAppContext,
        platform: keymap_core::KeymapPlatform,
    ) -> (
        Entity<Workspace>,
        Entity<terminal_view::TerminalView>,
        &mut gpui::VisualTestContext,
        PathBuf,
    ) {
        let root = std::env::temp_dir().join(format!(
            "mycoder_terminal_keys_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&root).unwrap();
        let settings_path = root.join("settings.json");
        std::fs::write(
            &settings_path,
            r#"{"onboarded":true,"agent_prewarm":false}"#,
        )
        .unwrap();
        cx.update(|cx| {
            settings::init(Some(settings_path), None, cx);
            let bindings =
                keymap_core::load_bindings(&keymap_core::default_keymap_json(platform), cx)
                    .expect("Could load the default keymap");
            cx.bind_keys(bindings);
        });
        let (workspace, cx) =
            cx.add_window_view(|_, cx| Workspace::new(vec![root.clone()], Theme::dark(), None, cx));
        let terminal = workspace.update_in(cx, |workspace, window, cx| {
            for session in &mut workspace.project_sessions.sessions {
                session._watch = None;
                session._watch_pump = None;
            }
            workspace.chrome.show_bottom = true;
            let dock = workspace.project_sessions.sessions[0].terminal_dock.clone();
            let terminal = dock.update(cx, |dock, cx| dock.ensure_active_test(cx));
            window.focus(&terminal.read(cx).focus_handle(), cx);
            terminal
        });
        cx.run_until_parked();
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
        });
        (workspace, terminal, cx, root)
    }

    /// ⌘F with terminal focus searches within the terminal (not the global in-buffer search).
    /// gpui places context-less bindings at the same depth as the deepest context, so unless the keymap's
    /// `Terminal` section comes after the global one, it loses (it lost until 2026-09-26).
    #[gpui::test]
    fn terminal_keys_win_over_global_bindings(cx: &mut gpui::TestAppContext) {
        let (workspace, terminal, cx, root) =
            terminal_key_fixture(cx, keymap_core::KeymapPlatform::MacOs);
        cx.simulate_keystrokes("cmd-f");
        assert!(
            terminal.read_with(cx, |terminal, _| terminal.search_open()),
            "⌘F opens the in-terminal search"
        );
        assert!(
            workspace.read_with(cx, |workspace, _| workspace.buffer_search.is_none()),
            "It is not taken by the global in-buffer search"
        );
        // Text typed in the search field does not flow to the PTY. Esc closes it and returns to the terminal.
        cx.simulate_keystrokes("a b enter escape");
        assert!(!terminal.read_with(cx, |terminal, _| terminal.search_open()));
        assert!(terminal.read_with(cx, |terminal, _| terminal.debug_written_input().is_empty()));
        cx.simulate_keystrokes("enter");
        assert_eq!(
            terminal.read_with(cx, |terminal, _| terminal.debug_written_input()),
            b"\r"
        );
        workspace.update_in(cx, |workspace, _window, _cx| {
            for session in workspace.project_sessions.sessions.iter_mut() {
                session._watch = None;
                session._watch_pump = None;
            }
        });
        let _ = std::fs::remove_dir_all(root);
    }

    /// Even inside the terminal's ⌘F bar input (a proper IME-aware EditorView; `Editor` is deeper than `Terminal`),
    /// terminal bindings belong to the terminal: ⌘F is not taken by global in-buffer search, and ⌘W closes the terminal,
    /// not a background editor tab (R12).
    #[gpui::test]
    fn terminal_keys_win_inside_the_search_field(cx: &mut gpui::TestAppContext) {
        let (workspace, terminal, cx, root) =
            terminal_key_fixture(cx, keymap_core::KeymapPlatform::MacOs);
        // Open a background editor tab (the target of global ⌘F / ⌘W), then return to the terminal.
        let notes = root.join("notes.txt");
        std::fs::write(&notes, "hello\n").unwrap();
        workspace.update_in(cx, |workspace, window, cx| {
            workspace.open_file_sync(notes.clone(), window, cx);
            window.focus(&terminal.read(cx).focus_handle(), cx);
        });
        cx.simulate_keystrokes("cmd-f");
        cx.simulate_input("ab");
        cx.simulate_keystrokes("cmd-f");
        assert!(terminal.read_with(cx, |terminal, _| terminal.search_open()));
        assert!(
            workspace.read_with(cx, |workspace, _| workspace.buffer_search.is_none()),
            "Even inside the search field, the global in-buffer search does not take it"
        );
        cx.simulate_keystrokes("cmd-w");
        let (tabs, terminal_tabs) = workspace.read_with(cx, |workspace, cx| {
            (
                workspace.tabs.len(),
                workspace.project_sessions.sessions[0]
                    .terminal_dock
                    .read(cx)
                    .debug_tabs()
                    .0,
            )
        });
        assert_eq!(tabs, 1, "Does not close the background editor tab");
        assert_eq!(terminal_tabs, 0, "⌘W closes the terminal");
        assert!(terminal.read_with(cx, |terminal, _| terminal.debug_written_input().is_empty()));
        workspace.update_in(cx, |workspace, _window, _cx| {
            for session in workspace.project_sessions.sessions.iter_mut() {
                session._watch = None;
                session._watch_pump = None;
            }
        });
        if let Err(error) = std::fs::remove_dir_all(&root) {
            eprintln!("Could not delete the temporary directory ({}): {error}", root.display());
        }
    }

    /// On Windows / Linux, ⌃ + a character reaches the shell (not taken by global Ctrl+F / Ctrl+W / Ctrl+P / Ctrl+J).
    /// Terminal operations use Ctrl+Shift + character.
    #[gpui::test]
    fn control_keys_reach_the_shell_with_the_windows_keymap(cx: &mut gpui::TestAppContext) {
        let (workspace, terminal, cx, root) =
            terminal_key_fixture(cx, keymap_core::KeymapPlatform::Windows);
        cx.simulate_keystrokes("ctrl-f ctrl-w ctrl-p ctrl-j ctrl-k");
        assert_eq!(
            terminal.read_with(cx, |terminal, _| terminal.debug_written_input()),
            [0x06, 0x17, 0x10, 0x0a, 0x0b],
            "⌃F ⌃W ⌃P ⌃J ⌃K arrive unchanged"
        );
        assert!(workspace.read_with(cx, |workspace, _| workspace.buffer_search.is_none()));
        cx.simulate_keystrokes("ctrl-shift-f");
        assert!(terminal.read_with(cx, |terminal, _| terminal.search_open()));
        let _ = std::fs::remove_dir_all(root);
    }

    /// ⌘Z undoes one file operation only when the explorer has focus; with editor focus it is
    /// the editor's undo as before (H30). Rename → undo and create → undo, in a temp directory.
    #[gpui::test]
    fn explorer_cmd_z_undoes_file_operations_only_with_explorer_focus(
        cx: &mut gpui::TestAppContext,
    ) {
        let root =
            std::env::temp_dir().join(format!("mycoder_explorer_undo_keys_{}", std::process::id()));
        if root.exists() {
            std::fs::remove_dir_all(&root).expect("Could delete leftovers from a previous run")
        }
        let project = root.join("project");
        std::fs::create_dir_all(&project).expect("Temporary project");
        std::fs::write(project.join("a.txt"), "a\n").expect("a.txt");
        let settings_path = root.join("settings.json");
        std::fs::write(&settings_path, r#"{"onboarded":true}"#).expect("settings");
        cx.update(|cx| {
            settings::init(Some(settings_path), None, cx);
            let bindings = keymap_core::load_bindings(keymap_core::DEFAULT_KEYMAP_JSON, cx)
                .expect("Could load the default keymap");
            cx.bind_keys(bindings);
        });
        let (workspace, cx) = cx.add_window_view(|_window, cx| {
            Workspace::new(vec![project.clone()], Theme::dark(), None, cx)
        });
        let draw = |cx: &mut gpui::VisualTestContext| {
            cx.run_until_parked();
            cx.update(|window, cx| {
                window.draw(cx).clear(cx);
            });
            cx.run_until_parked();
        };
        workspace.update_in(cx, |workspace, _window, _cx| {
            for session in workspace.project_sessions.sessions.iter_mut() {
                session._watch = None;
                session._watch_pump = None;
            }
        });
        draw(cx);

        // Rename (through the real path, up to committing inline naming): a.txt → b.txt.
        let name_it = |workspace: &Entity<Workspace>,
                       kind: NamingKind,
                       base: PathBuf,
                       is_dir: bool,
                       name: &'static str,
                       cx: &mut gpui::VisualTestContext| {
            workspace.update_in(cx, |workspace, window, cx| {
                workspace.start_naming(kind, base, is_dir, window, cx);
                workspace.explorer.update(cx, |explorer, cx| {
                    explorer.update_naming(|naming| naming.value = name.to_string(), cx)
                });
                workspace.confirm_naming(window, cx);
            });
        };
        let canonical_root = workspace.read_with(cx, |workspace, _cx| {
            workspace
                .active_worktree()
                .map(|worktree| worktree.root().to_path_buf())
                .expect("The project is open")
        });
        name_it(
            &workspace,
            NamingKind::Rename,
            canonical_root.join("a.txt"),
            false,
            "b.txt",
            cx,
        );
        draw(cx);
        assert!(project.join("b.txt").exists() && !project.join("a.txt").exists());
        cx.simulate_keystrokes("cmd-z");
        assert!(
            project.join("a.txt").exists() && !project.join("b.txt").exists(),
            "⌘Z with explorer focus undoes the rename"
        );

        // New file → opened in the editor (focus is in the editor).
        name_it(
            &workspace,
            NamingKind::NewFile,
            canonical_root.clone(),
            true,
            "c.txt",
            cx,
        );
        draw(cx);
        assert!(project.join("c.txt").exists());
        cx.simulate_keystrokes("cmd-z");
        assert!(
            project.join("c.txt").exists(),
            "⌘Z with editor focus is the editor's undo (does not delete the file)"
        );
        workspace.update_in(cx, |workspace, window, cx| {
            workspace.focus_explorer(window, cx);
        });
        draw(cx);
        cx.simulate_keystrokes("cmd-z");
        assert!(
            !project.join("c.txt").exists(),
            "Back in the explorer, ⌘Z undoes the creation"
        );

        workspace.update_in(cx, |workspace, _window, _cx| {
            for session in workspace.project_sessions.sessions.iter_mut() {
                session._watch = None;
                session._watch_pump = None;
            }
        });
        std::fs::remove_dir_all(&root).expect("Cleanup")
    }

    /// Clicking empty space in the explorer moves focus to it (the target of ⌘Z, H30).
    /// Clicking a file row passes focus to the editor; the explorer does not take it back.
    #[gpui::test]
    fn explorer_clicks_take_focus_but_file_rows_hand_it_to_the_editor(
        cx: &mut gpui::TestAppContext,
    ) {
        let root =
            std::env::temp_dir().join(format!("mycoder_explorer_focus_{}", std::process::id()));
        if root.exists() {
            std::fs::remove_dir_all(&root).expect("Could delete leftovers from a previous run")
        }
        let project = root.join("project");
        std::fs::create_dir_all(&project).expect("Temporary project");
        std::fs::write(project.join("a.txt"), "a\n").expect("a.txt");
        let settings_path = root.join("settings.json");
        std::fs::write(&settings_path, r#"{"onboarded":true}"#).expect("settings");
        cx.update(|cx| settings::init(Some(settings_path), None, cx));
        let (workspace, cx) = cx.add_window_view(|_window, cx| {
            Workspace::new(vec![project.clone()], Theme::dark(), None, cx)
        });
        workspace.update_in(cx, |workspace, _window, _cx| {
            for session in workspace.project_sessions.sessions.iter_mut() {
                session._watch = None;
                session._watch_pump = None;
            }
        });
        cx.run_until_parked();
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
        });
        // First tree row (a.txt) = below the titlebar + explorer heading.
        let row = point(
            px(RAIL_WIDTH + 60.),
            px(TITLEBAR_HEIGHT + 28. + ROW_HEIGHT / 2. + 2.),
        );
        let empty = point(px(RAIL_WIDTH + 60.), px(TITLEBAR_HEIGHT + 300.));
        // (explorer focused, editor focused)
        let focus_state = |cx: &mut gpui::VisualTestContext| {
            workspace.update_in(cx, |workspace, window, cx| {
                let editor = workspace
                    .active_editor()
                    .is_some_and(|editor| editor.read(cx).focus_handle(cx).is_focused(window));
                (workspace.chrome.explorer_focus.is_focused(window), editor)
            })
        };
        cx.simulate_click(empty, gpui::Modifiers::none());
        cx.run_until_parked();
        assert_eq!(
            focus_state(cx),
            (true, false),
            "Clicking explorer empty space moves focus"
        );

        cx.simulate_click(row, gpui::Modifiers::none());
        cx.run_until_parked();
        assert_eq!(
            focus_state(cx),
            (false, true),
            "Clicking a file row passes focus to the editor"
        );

        // The row of an already open file (just switches tabs, synchronously to the editor) is the same.
        cx.simulate_click(empty, gpui::Modifiers::none());
        cx.simulate_click(row, gpui::Modifiers::none());
        cx.run_until_parked();
        assert_eq!(
            focus_state(cx),
            (false, true),
            "An already open file's row also passes focus to the editor"
        );

        // Escape: close an open right-click menu first, return to the editor on the next press.
        cx.simulate_click(empty, gpui::Modifiers::none());
        let menu_target = project.join("a.txt");
        workspace.update_in(cx, |workspace, _window, cx| {
            workspace.show_context_menu(menu_target, false, empty, cx)
        });
        cx.simulate_keystrokes("escape");
        let menu_open = workspace.read_with(cx, |workspace, cx| {
            workspace.explorer_context_menu(cx).is_some()
        });
        assert!(!menu_open, "Escape closes the menu first");
        assert_eq!(
            focus_state(cx),
            (true, false),
            "Focus stays in the explorer"
        );
        cx.simulate_keystrokes("escape");
        assert_eq!(
            focus_state(cx),
            (false, true),
            "The next Escape returns to the editor"
        );

        std::fs::remove_dir_all(&root).expect("Cleanup")
    }

    /// ⌘P (D19): recently opened files come first. gitignored files do not appear in the first pass;
    /// they are appended in the no-match-only "Search ignored files too" (second pass), keeping the Picker open.
    #[gpui::test]
    fn file_finder_ranks_recent_files_and_finds_ignored_files_on_the_second_pass(
        cx: &mut gpui::TestAppContext,
    ) {
        let root =
            std::env::temp_dir().join(format!("mycoder_finder_passes_{}", std::process::id()));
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
            for session in workspace.project_sessions.sessions.iter_mut() {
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
            assert!(!listed_ignored, "Ignored files do not appear in the first pass");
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
        assert_eq!(found, Some(canonical_root.join(".env")), "Found in the second pass");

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
        let (workspace, cx) = cx.add_window_view(|_window, cx| {
            Workspace::new(vec![root.clone()], Theme::dark(), None, cx)
        });
        workspace.update(cx, |workspace, _cx| {
            for session in &mut workspace.project_sessions.sessions {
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
        // a picker instead of only refreshing one that was already closed.
        workspace.update(cx, |workspace, _cx| {
            let (client, _notifications) =
                lang::lsp::LspClient::new(Path::new("sh"), &["-c", "sleep 60"], &root)
                    .expect("fake language server");
            workspace.lsp = Some(client);
            workspace.lsp_language = Some("java");
            workspace.lsp_initialized = true;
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
        let generation =
            workspace.read_with(cx, |workspace, _cx| workspace.workspace_symbol_search_gen);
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
        let picker = workspace.read_with(cx, |workspace, cx| {
            workspace.overlays.picker.clone().expect("picker opened")
        });
        assert_eq!(
            picker.read_with(cx, |picker, _cx| picker.matched_ids()),
            vec![0],
            "cached symbols are shown without a new round trip"
        );
        std::fs::remove_dir_all(&root).expect("cleanup");
    }

    /// F0.5 entry: the titlebar's `Editor | Fleet` segment uses the same single path as ⌘⇧M (`ToggleFleet`)
    /// to switch surfaces and **counts action-needed items even while in Editor** (the badge's raw input).
    #[gpui::test]
    fn mode_switch_and_attention_badge_share_one_seam(cx: &mut gpui::TestAppContext) {
        let root = std::env::temp_dir().join(format!(
            "mycoder_mode_switch_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&root).unwrap();
        let settings_path = root.join("settings.json");
        std::fs::write(
            &settings_path,
            r#"{"onboarded":true,"agent_prewarm":false}"#,
        )
        .unwrap();
        cx.update(|cx| settings::init(Some(settings_path), None, cx));
        let (workspace, cx) =
            cx.add_window_view(|_, cx| Workspace::new(vec![root.clone()], Theme::dark(), None, cx));
        workspace.update_in(cx, |workspace, window, cx| {
            for session in &mut workspace.project_sessions.sessions {
                session._watch = None;
                session._watch_pump = None;
            }
            // In quiet mode (zero action-needed), show no badge = count is 0.
            assert!(!workspace.chrome.fleet_mode);
            assert_eq!(workspace.attention_badge_count(cx), 0);

            // Failed Tasks are counted even while in Editor (so "things needing judgment are visible").
            // IntegrationSpace is out of scope, so treat it as a Task before setting the phase.
            workspace.project_sessions.projects[0].task_space.kind = SpaceKind::Task;
            workspace.project_sessions.projects[0].task_space.phase = TaskPhase::Failed;
            assert_eq!(workspace.attention_badge_count(cx), 1);

            // Both a segment click and the key (⌘⇧M) go through this single path.
            workspace.toggle_fleet_mode(&ToggleFleet, window, cx);
            assert!(workspace.chrome.fleet_mode, "Enters Fleet");
            workspace.toggle_fleet_mode(&ToggleFleet, window, cx);
            assert!(!workspace.chrome.fleet_mode, "Returns to Editor")
        });
    }

    /// Rail's "AI thread list": in Editor, switches the left column to herd (exclusive with Todo/git); pressing again
    /// returns to the explorer. In Fleet, the same icon becomes the way back to the Fleet sidebar.
    #[gpui::test]
    fn the_rail_threads_icon_switches_the_left_column(cx: &mut gpui::TestAppContext) {
        let root = std::env::temp_dir().join(format!(
            "mycoder_rail_threads_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&root).unwrap();
        let settings_path = root.join("settings.json");
        std::fs::write(
            &settings_path,
            r#"{"onboarded":true,"agent_prewarm":false}"#,
        )
        .unwrap();
        cx.update(|cx| settings::init(Some(settings_path), None, cx));
        let (workspace, cx) =
            cx.add_window_view(|_, cx| Workspace::new(vec![root.clone()], Theme::dark(), None, cx));
        workspace.update_in(cx, |workspace, window, cx| {
            for session in &mut workspace.project_sessions.sessions {
                session._watch = None;
                session._watch_pump = None;
            }
            assert!(!workspace.herd_column_visible(cx));

            // Even if Todo is shown, the list takes over (the left column is exclusive).
            workspace
                .todo_panel
                .update(cx, |panel, cx| panel.set_open(true, cx));
            workspace.toggle_herd_sidebar(cx);
            assert!(workspace.herd_column_visible(cx));
            assert!(!workspace.todo_panel.read(cx).open, "Todo is folded");

            // Press again to return to the explorer (the left column stays open).
            workspace.toggle_herd_sidebar(cx);
            assert!(!workspace.herd_column_visible(cx));
            assert!(workspace.chrome.show_left && !workspace.chrome.show_herd);

            // Fleet defaults to the Fleet sidebar. Even after switching to the explorer, the same icon returns there.
            workspace.toggle_fleet_mode(&ToggleFleet, window, cx);
            assert!(workspace.herd_column_visible(cx));
            workspace.toggle_herd_sidebar(cx);
            assert!(!workspace.herd_column_visible(cx), "To the explorer");
            workspace.toggle_herd_sidebar(cx);
            assert!(workspace.herd_column_visible(cx), "Back to the Fleet sidebar")
        });
        let _ = std::fs::remove_dir_all(root);
    }

    /// Test window for Chat. Points the chat location at a temp directory (does not touch real user documents).
    fn chat_workspace<'a>(
        cx: &'a mut gpui::TestAppContext,
        label: &str,
    ) -> (
        PathBuf,
        gpui::Entity<Workspace>,
        &'a mut gpui::VisualTestContext,
    ) {
        let root = std::env::temp_dir().join(format!(
            "mycoder_chat_mode_{label}_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(root.join("project")).unwrap();
        let settings_path = root.join("settings.json");
        std::fs::write(
            &settings_path,
            serde_json::json!({
                "onboarded": true,
                "agent_prewarm": false,
                "chat": { "directory": root.join("chats") },
            })
            .to_string(),
        )
        .unwrap();
        cx.update(|cx| settings::init(Some(settings_path), None, cx));
        ::webview_view::disable_native_webviews_for_tests();
        let project = root.join("project");
        let (workspace, cx) =
            cx.add_window_view(|_, cx| Workspace::new(vec![project], Theme::dark(), None, cx));
        workspace.update_in(cx, |workspace, _window, _cx| {
            for session in &mut workspace.project_sessions.sessions {
                session._watch = None;
                session._watch_pump = None;
            }
        });
        (root, workspace, cx)
    }

    #[gpui::test]
    fn external_folder_open_switches_without_waiting_for_render(cx: &mut gpui::TestAppContext) {
        let (root, workspace, cx) = chat_workspace(cx, "external_folder");
        let folder = root.join("another folder ünicode");
        std::fs::create_dir_all(&folder).unwrap();
        let folder = paths::canonicalize_or_keep(folder);
        workspace.update_in(cx, |workspace, window, cx| {
            workspace.set_chat_mode(true, window, cx);
            workspace.open_external_paths(vec![folder.clone()], window, cx);
            assert!(!workspace.chat_mode());
            assert_eq!(workspace.active_slot().unwrap().worktree.root(), folder);
            assert!(workspace.overlays.pending_project_switch.is_none());
            // Even for an already open folder, return from Chat.
            workspace.set_chat_mode(true, window, cx);
            workspace.open_external_paths(vec![folder.clone()], window, cx);
            assert!(!workspace.chat_mode());
            assert_eq!(workspace.active_slot().unwrap().worktree.root(), folder);
            assert_eq!(workspace.project_sessions.projects.len(), 2);
        });
        let _ = std::fs::remove_dir_all(root);
    }

    /// The three modes are exclusive, and Chat creates nothing until opened. In Chat there is no slot (project),
    /// and the frame becomes achromatic.
    #[gpui::test]
    fn chat_is_a_third_exclusive_mode_with_no_project(cx: &mut gpui::TestAppContext) {
        let (root, workspace, cx) = chat_workspace(cx, "exclusive");
        workspace.update_in(cx, |workspace, window, cx| {
            assert!(
                workspace.project_sessions.chat.is_none(),
                "No session is created until opened"
            );
            let project_color = workspace.frame_accent();

            workspace.toggle_fleet_mode(&ToggleFleet, window, cx);
            workspace.set_chat_mode(true, window, cx);
            assert!(workspace.chat_mode());
            assert!(!workspace.chrome.fleet_mode, "Exclusive with Fleet");
            assert!(
                workspace.active_slot().is_none(),
                "Chat does not belong to a project"
            );
            assert_eq!(workspace.frame_accent().s, 0.0, "The frame is achromatic");
            assert!(
                workspace.agent_panel.read(cx).is_chat(),
                "The active session points at Chat"
            );

            // Pressing Fleet from Chat goes to Fleet (does not land in Editor).
            workspace.toggle_fleet_mode(&ToggleFleet, window, cx);
            assert!(!workspace.chat_mode() && workspace.chrome.fleet_mode);
            assert!(!workspace.agent_panel.read(cx).is_chat());
            assert_eq!(
                workspace.frame_accent(),
                project_color,
                "Returns to the project color"
            );

            // AI full-screen has no meaning in Chat (the conversation is already in the center).
            workspace.set_chat_mode(true, window, cx);
            workspace.toggle_agent_full_screen_state(window, cx);
            assert!(!workspace.chrome.agent_full_screen);

            // Selecting a project on the rail exits Chat (even the same project means "return there").
            workspace.switch_project(0, window, cx);
            assert!(!workspace.chat_mode());
        });
        let _ = std::fs::remove_dir_all(root);
    }

    /// Opens an Editor thread to the right of Chat (2026-11-12). ⌘W closes only the right side; file-opening operations
    /// move to that project's Editor first. Leaving Chat does not keep the right side.
    #[gpui::test]
    fn chat_peeks_an_editor_thread_and_hands_files_to_the_editor(cx: &mut gpui::TestAppContext) {
        let (root, workspace, cx) = chat_workspace(cx, "peek");
        let source = root.join("project/main.rs");
        std::fs::write(&source, "fn main() {}\n").unwrap();
        workspace.update_in(cx, |workspace, window, cx| {
            let project_panel = workspace.project_sessions.sessions[0].agent_panel.clone();
            workspace.set_chat_mode(true, window, cx);
            let chat_panel = workspace.agent_panel.clone();

            workspace.open_chat_peek(project_panel.clone(), 0, window, cx);
            assert_eq!(workspace.chrome.chat_peek.as_ref(), Some(&project_panel));
            assert!(workspace.chat_mode(), "Stays in Chat");

            // ⌘W closes only the right thread (not the chat or the thread).
            let chat_threads = chat_panel.read(cx).statuses().len();
            let project_threads = project_panel.read(cx).statuses().len();
            workspace.close_tab(&CloseTab, window, cx);
            assert!(workspace.chrome.chat_peek.is_none());
            assert_eq!(chat_panel.read(cx).statuses().len(), chat_threads);
            assert_eq!(project_panel.read(cx).statuses().len(), project_threads);

            // A link in the right thread → the file opens in that project's Editor.
            workspace.open_chat_peek(project_panel.clone(), 0, window, cx);
            workspace.on_panel_event(
                project_panel.clone(),
                &agent_panel::PanelEvent::OpenPathRequest {
                    path: source.clone(),
                    line: Some(1),
                    column: None,
                },
                cx,
            );
            assert!(
                workspace.chat_mode(),
                "Moving happens in an effect cycle that has a Window"
            );
            workspace.process_pending_shell_effects(window, cx);
            assert!(!workspace.chat_mode(), "Moved to Editor");
            assert_eq!(workspace.project_sessions.active, 0);
            assert!(workspace.chrome.chat_peek.is_none());
            assert!(
                workspace.selected_surface().is_agent(),
                "The thread is visible in the Agents tab"
            );
        });
        // Loading happens in the background (open_file_then).
        cx.run_until_parked();
        workspace.update_in(cx, |workspace, window, cx| {
            assert!(
                workspace.tabs.iter().any(|tab| tab.path == source),
                "The file opened in the project's tab"
            );
            // Returning to Chat leaves the right side closed (does not show previously opened things).
            workspace.set_chat_mode(true, window, cx);
            assert!(workspace.chrome.chat_peek.is_none());
        });
        let _ = std::fs::remove_dir_all(root);
    }

    /// The thread icon on Chat's rail is clickable: returns to Editor and shows the thread list on the left (2026-11-12).
    #[gpui::test]
    fn the_threads_icon_in_chat_returns_to_the_editor_with_the_list(cx: &mut gpui::TestAppContext) {
        let (root, workspace, cx) = chat_workspace(cx, "threads_icon");
        workspace.update_in(cx, |workspace, window, cx| {
            workspace.set_chat_mode(true, window, cx);
            workspace.show_threads_from_chat(window, cx);
            assert!(!workspace.chat_mode());
            assert!(workspace.herd_column_visible(cx));
            // Pressing again does not fold the list (it is not a toggle).
            workspace.set_chat_mode(true, window, cx);
            workspace.show_threads_from_chat(window, cx);
            assert!(workspace.herd_column_visible(cx));
        });
        let _ = std::fs::remove_dir_all(root);
    }

    /// Permanent Agents tab: exactly one per session, placed outside `self.tabs`, so it
    /// survives any close operation (spec A1/A2/A5/A6). Chat sessions have one too.
    #[gpui::test]
    fn agents_tab_is_permanent_and_outside_the_closable_tabs(cx: &mut gpui::TestAppContext) {
        let (root, workspace, cx) = chat_workspace(cx, "permanent_agents_tab");
        let file = root.join("project/note.txt");
        std::fs::write(&file, "x\n").unwrap();
        workspace.update_in(cx, |workspace, window, cx| {
            let agent_path = PathBuf::from("agents://panel");
            // Project session: one permanent tab, bound to agent_panel, absent from the closable tabs.
            assert_eq!(workspace.project_sessions.sessions.len(), 1);
            for session in &workspace.project_sessions.sessions {
                assert!(session.agent_tab.path == agent_path);
                assert!(matches!(
                    session.agent_tab.content,
                    TabContent::Agent(_)
                ));
                assert!(!session.tabs.iter().any(|tab| tab.path == agent_path));
            }

            // Opening a file still does not count the Agents tab among closable tabs.
            workspace.open_file_sync(file.clone(), window, cx);
            assert_eq!(workspace.tabs.len(), 1);

            // Closing everything leaves the Agents tab and returns selection to the Agent side.
            workspace.close_all_tabs(&CloseAllTabs, window, cx);
            assert!(workspace.tabs.is_empty());
            assert!(workspace.agent_active, "Closing the last file goes to the Agents tab");

            // A Chat session also has one permanent Agents tab, bound to the Chat panel.
            workspace.set_chat_mode(true, window, cx);
            let chat = workspace
                .project_sessions
                .chat
                .as_ref()
                .expect("A Chat session is created");
            assert!(chat.agent_tab.path == agent_path);
            assert!(matches!(chat.agent_tab.content, TabContent::Agent(_)));
            assert!(!chat.tabs.iter().any(|tab| tab.path == agent_path));
        });
        let _ = std::fs::remove_dir_all(root);
    }

    /// Exactly one of the permanent Agents surface and file tabs is selected. Through open, click or close,
    /// `selected_surface` is the source of truth and `agent_active` follows it (A7–A18).
    #[gpui::test]
    fn one_authoritative_surface_across_open_select_and_close(cx: &mut gpui::TestAppContext) {
        let (root, workspace, cx) = chat_workspace(cx, "single_surface");
        let first = root.join("project/a.txt");
        let second = root.join("project/b.txt");
        std::fs::write(&first, "a\n").unwrap();
        std::fs::write(&second, "b\n").unwrap();
        workspace.update_in(cx, |workspace, window, cx| {
            // At startup the permanent Agents surface is selected (full pane).
            assert_eq!(workspace.selected_surface(), SurfaceSelection::Agent);
            assert!(workspace.agent_active);

            // Opening a file moves to the editor surface. active_tab holds the index; surface selection does not depend on it.
            workspace.open_file_sync(first.clone(), window, cx);
            assert_eq!(workspace.selected_surface(), SurfaceSelection::Editor);
            assert!(!workspace.agent_active);
            assert_eq!(workspace.active_tab, 0);

            workspace.open_file_sync(second.clone(), window, cx);
            assert_eq!(workspace.selected_surface(), SurfaceSelection::Editor);
            assert_eq!(workspace.active_tab, 1);

            // Clicking the Agents tab keeps the files and only returns selection to the Agent.
            workspace.activate_agent_tab(window, cx);
            assert_eq!(workspace.selected_surface(), SurfaceSelection::Agent);
            assert!(workspace.agent_active);
            assert_eq!(workspace.tabs.len(), 2, "Must not close files");

            // Clicking a file tab returns to that file.
            workspace.select_tab(0, window, cx);
            assert_eq!(workspace.selected_surface(), SurfaceSelection::Editor);
            assert_eq!(workspace.active_tab, 0);

            // Closing the selected tab leaves the remaining one selected.
            workspace.close_tab_now(0, window, cx);
            assert_eq!(workspace.selected_surface(), SurfaceSelection::Editor);
            assert_eq!(workspace.active_tab, 0);

            // Closing the last tab returns to Agents.
            workspace.close_tab_now(0, window, cx);
            assert_eq!(workspace.selected_surface(), SurfaceSelection::Agent);
            assert!(workspace.agent_active);
            assert!(workspace.tabs.is_empty());
        });
        let _ = std::fs::remove_dir_all(root);
    }

    /// The selected surface is restored after a restart (A6/A30). Even if tab restore briefly moves to Editor, the saved value wins,
    /// and `agent_active` is derived from the same value (no stale flag remains).
    #[gpui::test]
    fn selected_surface_survives_a_restart(cx: &mut gpui::TestAppContext) {
        let (root, workspace, cx) = chat_workspace(cx, "surface_restart");
        let file = root.join("project/a.txt");
        std::fs::write(&file, "a\n").unwrap();
        let (agent_payload, editor_payload) = workspace.update_in(cx, |workspace, window, cx| {
            workspace.open_file_sync(file.clone(), window, cx);
            assert_eq!(workspace.selected_surface(), SurfaceSelection::Editor);
            workspace.activate_agent_tab(window, cx);
            let agent_payload = serde_json::to_string(&workspace.persisted_state()).unwrap();

            workspace.select_tab(0, window, cx);
            assert_eq!(workspace.selected_surface(), SurfaceSelection::Editor);
            let editor_payload = serde_json::to_string(&workspace.persisted_state()).unwrap();
            (agent_payload, editor_payload)
        });
        assert!(agent_payload.contains("\"selected_surface_agent\":true"));
        assert!(editor_payload.contains("\"selected_surface_agent\":false"));

        let (reopened, cx) = cx.add_window_view(|_, cx| {
            Workspace::new(vec![root.join("project")], Theme::dark(), None, cx)
        });
        reopened.update_in(cx, |workspace, window, cx| {
            for session in &mut workspace.project_sessions.sessions {
                session._watch = None;
                session._watch_pump = None;
            }
            // Reproduce startup order: opening saved tabs moves selection to Editor.
            workspace.restore_open_file(
                &[RestoredTabs {
                    files: vec![file.clone()],
                    active: 0,
                    pinned: Vec::new(),
                }],
                window,
                cx,
            );
            assert_eq!(workspace.selected_surface(), SurfaceSelection::Editor);

            // Applying the saved value there makes Agents win (without closing the file).
            workspace.restore_window_state(&agent_payload, cx);
            assert_eq!(workspace.selected_surface(), SurfaceSelection::Agent);
            assert!(workspace.agent_active);
            assert_eq!(workspace.tabs.len(), 1, "The file tab remains");

            // Conversely, if a file was selected and then closed, Editor returns.
            workspace.select_surface(SurfaceSelection::Agent);
            workspace.restore_window_state(&editor_payload, cx);
            assert_eq!(workspace.selected_surface(), SurfaceSelection::Editor);
            assert!(!workspace.agent_active);
        });
        let _ = std::fs::remove_dir_all(root);
    }

    /// The Agents tab's contents use the whole main pane, not a fixed-width strip (A1/A19/A31/A32).
    /// Widening the window grows it; it is much wider than the old fixed 380px. There is no resize handle.
    #[gpui::test]
    fn agent_tab_content_fills_and_follows_the_main_pane(cx: &mut gpui::TestAppContext) {
        let (root, workspace, cx) = chat_workspace(cx, "agent_full_width");
        workspace.update_in(cx, |workspace, _window, _cx| {
            assert_eq!(workspace.selected_surface(), SurfaceSelection::Agent);
        });

        let draw = |cx: &mut gpui::VisualTestContext| {
            cx.update(|window, cx| window.draw(cx).clear(cx));
        };

        // Narrow window: a width the old 380px strip could never reach.
        cx.simulate_resize(gpui::size(px(900.), px(700.)));
        cx.run_until_parked();
        draw(cx);
        draw(cx);
        let narrow = cx
            .debug_bounds("agent-tab-content")
            .expect("Agents tab contents are rendered");
        assert!(
            narrow.size.width > px(500.),
            "Has not reverted to the old fixed-width strip: {narrow:?}"
        );

        // Widening the window widens the contents = follows the pane, not a saved fixed width.
        cx.simulate_resize(gpui::size(px(1600.), px(900.)));
        cx.run_until_parked();
        draw(cx);
        draw(cx);
        let wide = cx
            .debug_bounds("agent-tab-content")
            .expect("Agents tab contents are rendered (after resize)");
        assert!(
            wide.size.width > narrow.size.width + px(300.),
            "Agents contents do not follow the widened pane: {narrow:?} -> {wide:?}"
        );

        let _ = std::fs::remove_dir_all(root);
    }

    /// Switching surfaces by clicking the center etc. does not close settings. It closes only when the Agents tab is
    /// explicitly pressed (the settings-home contract in UI-SPEC).
    #[gpui::test]
    fn settings_survive_surface_selection_until_the_agents_tab_is_pressed(
        cx: &mut gpui::TestAppContext,
    ) {
        let (root, workspace, cx) = chat_workspace(cx, "settings_surface");
        let file = root.join("project/note.txt");
        std::fs::write(&file, "x\n").unwrap();
        workspace.update_in(cx, |workspace, window, cx| {
            workspace.open_file_sync(file, window, cx);
            workspace.chrome.show_settings = true;

            // Clicking a file tab leaves settings open.
            workspace.select_tab(0, window, cx);
            assert!(workspace.chrome.show_settings);

            // Settings retreat only when the Agents tab is pressed.
            workspace.activate_agent_tab(window, cx);
            assert!(!workspace.chrome.show_settings);
        });
        let _ = std::fs::remove_dir_all(root);
    }

    /// Tabs opened in Chat belong to the Chat session. They do not pollute the project slot (the restored tab order).
    #[gpui::test]
    fn chat_tabs_never_leak_into_the_project_slot(cx: &mut gpui::TestAppContext) {
        let (root, workspace, cx) = chat_workspace(cx, "slot");
        let source = root.join("project/main.rs");
        let artifact = root.join("chats/2026-09-18 timer/artifacts/timer.html");
        std::fs::write(&source, "fn main() {}\n").unwrap();
        std::fs::create_dir_all(artifact.parent().unwrap()).unwrap();
        std::fs::write(&artifact, "<p>timer</p>").unwrap();

        workspace.update_in(cx, |workspace, window, cx| {
            workspace.restore_open_file(&[RestoredTabs::single(source.clone())], window, cx);
            assert_eq!(workspace.tabs.len(), 1);

            workspace.set_chat_mode(true, window, cx);
            assert!(workspace.tabs.is_empty(), "Chat's right side is initially closed");
            workspace.pending_preview = Some(artifact.clone());
            workspace.process_pending_shell_effects(window, cx);
        });
        cx.run_until_parked();
        workspace.update_in(cx, |workspace, window, cx| {
            assert_eq!(workspace.tabs.len(), 1);
            assert_eq!(workspace.tabs[0].path, artifact);
            let editor = workspace.tabs[0].editor().cloned().expect("Editor tab");
            assert!(
                editor.read(cx).rendered_html(),
                "Opens in preview mode from the start"
            );
            assert!(
                editor.read(cx).html_preview_is_sandboxed(cx),
                "Agent-written HTML is shown sandboxed"
            );
            assert_eq!(
                workspace.project_sessions.projects[0].open_files,
                vec![source.clone()],
                "Chat tabs do not mix into the project slot"
            );

            workspace.set_chat_mode(false, window, cx);
            assert_eq!(workspace.tabs.len(), 1);
            assert_eq!(
                workspace.tabs[0].path, source,
                "Returning leaves the project tabs unchanged"
            );
        });
        let _ = std::fs::remove_dir_all(root);
    }

    /// Hide HTML previews of backgrounded sessions (OS child views remain even outside GPUI's render tree).
    #[gpui::test]
    fn the_hidden_sessions_preview_is_hidden_across_the_mode_switch(cx: &mut gpui::TestAppContext) {
        let (root, workspace, cx) = chat_workspace(cx, "native");
        let page = root.join("project/index.html");
        std::fs::write(&page, "<p>project</p>").unwrap();
        workspace.update_in(cx, |workspace, window, cx| {
            workspace.restore_open_file(&[RestoredTabs::single(page.clone())], window, cx);
            let editor = workspace.tabs[0].editor().cloned().expect("Editor");
            assert!(
                !editor.read(cx).html_preview_is_sandboxed(cx),
                "The project's HTML is its own file = as before"
            );
            editor.update(cx, |editor, cx| editor.set_rendered_html(true, cx));
            workspace.sync_native_view_visibility(window, cx);
            assert!(editor.read(cx).html_preview_is_active(cx));

            workspace.set_chat_mode(true, window, cx);
            workspace.sync_native_view_visibility(window, cx);
            assert!(
                !editor.read(cx).html_preview_is_active(cx),
                "The project's preview does not float above Chat"
            );

            workspace.set_chat_mode(false, window, cx);
            workspace.sync_native_view_visibility(window, cx);
            assert!(editor.read(cx).html_preview_is_active(cx));
        });
        let _ = std::fs::remove_dir_all(root);
    }

    /// ⌘N has a per-surface meaning. In Chat it creates a new chat (does not stack empty chats).
    #[gpui::test]
    fn cmd_n_in_chat_opens_a_new_chat(cx: &mut gpui::TestAppContext) {
        let (root, workspace, cx) = chat_workspace(cx, "cmd_n");
        workspace.update_in(cx, |workspace, window, cx| {
            workspace.new_chat(&NewChat, window, cx);
            assert!(workspace.chat_mode(), "Called outside Chat, moves to Chat");
            workspace.new_chat(&NewChat, window, cx);
            let rows = workspace
                .chat_panel()
                .map(|panel| panel.read(cx).chat_rows().len());
            assert_eq!(rows, Some(1), "Only one empty chat")
        });
        let _ = std::fs::remove_dir_all(root);
    }

    /// The mode in which it was closed is kept in window state (close in Chat, reopen in Chat).
    #[gpui::test]
    fn the_mode_survives_a_restart(cx: &mut gpui::TestAppContext) {
        let (root, workspace, cx) = chat_workspace(cx, "persist");
        let payload = workspace.update_in(cx, |workspace, window, cx| {
            workspace.set_chat_mode(true, window, cx);
            workspace.chrome.explorer_width = 312.0;
            workspace.chrome.chat_shown = Some("chat-42".into());
            serde_json::to_string(&workspace.persisted_state()).unwrap()
        });
        assert!(payload.contains("\"chat_mode\":true"), "{payload}");

        let (reopened, cx) = cx.add_window_view(|_, cx| {
            Workspace::new(vec![root.join("project")], Theme::dark(), None, cx)
        });
        reopened.update_in(cx, |workspace, window, cx| {
            for session in &mut workspace.project_sessions.sessions {
                session._watch = None;
                session._watch_pump = None;
            }
            workspace.restore_window_state(&payload, cx);
            assert!(!workspace.chat_mode(), "Wait for a render with a Window");
            assert_eq!(
                workspace.chrome.explorer_width, 312.0,
                "The list (left dock) width also returns"
            );
            assert_eq!(
                workspace.chrome.chat_restore.as_deref(),
                Some("chat-42"),
                "Reservation to return to the last viewed chat"
            );
            workspace.process_pending_shell_effects(window, cx);
            assert!(workspace.chat_mode());
        });
        let _ = std::fs::remove_dir_all(root);
    }

    /// The dialog opened by **clicking** ＋ Task in the Fleet sidebar must have focus on the input
    /// (user report 2026-09-23: "sometimes cannot type"). The button's parent (sidebar) mouse-down
    /// took back `control_focus` via the same click's bubbling, so typing worked with ⌘N but not with a click.
    #[gpui::test]
    fn clicking_add_task_leaves_the_dialog_input_focused(cx: &mut gpui::TestAppContext) {
        let root = std::env::temp_dir().join(format!(
            "mycoder_add_task_focus_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&root).unwrap();
        let settings_path = root.join("settings.json");
        std::fs::write(
            &settings_path,
            r#"{"onboarded":true,"agent_prewarm":false}"#,
        )
        .unwrap();
        cx.update(|cx| {
            settings::init(Some(settings_path), None, cx);
            // Install the default keymap so Esc (`editor::Cancel`) goes through as a real key.
            let bindings = keymap_core::load_bindings(keymap_core::DEFAULT_KEYMAP_JSON, cx)
                .expect("Could load the default keymap");
            cx.bind_keys(bindings);
        });
        let (workspace, cx) =
            cx.add_window_view(|_, cx| Workspace::new(vec![root.clone()], Theme::dark(), None, cx));
        workspace.update_in(cx, |workspace, _window, cx| {
            for session in &mut workspace.project_sessions.sessions {
                session._watch = None;
                session._watch_pump = None;
                session
                    .terminal_dock
                    .update(cx, |dock, _| dock.use_test_terminals());
            }
            workspace.chrome.fleet_mode = true;
            // Make the left column the Fleet sidebar (if the explorer is open, that is shown instead).
            workspace.chrome.show_left = true;
            workspace.chrome.show_herd = true;
            workspace.seed_fleet_cells(cx);
            cx.notify();
        });
        cx.run_until_parked();
        // Before pressing ＋ Task we are on the sidebar (used to check the Esc return target).
        workspace.update_in(cx, |workspace, window, cx| {
            let sidebar = workspace.chrome.control_focus.clone();
            window.focus(&sidebar, cx);
        });
        cx.run_until_parked();

        let button = cx
            .debug_bounds("fleet-add-task")
            .expect("＋ Task is rendered in the Fleet sidebar");
        cx.simulate_mouse_down(button.center(), MouseButton::Left, gpui::Modifiers::none());
        cx.run_until_parked();

        workspace.update_in(cx, |workspace, window, cx| {
            assert!(
                workspace.chrome.new_task.is_some(),
                "Clicking ＋ Task opens the dialog"
            );
            assert!(
                workspace.new_task_input_focused(window, cx),
                "The dialog is open but the input has no focus = typing goes to the background"
            );
        });

        // Not just focus: typed characters actually enter the field (same input path as IME).
        cx.simulate_input("fix login");
        cx.run_until_parked();
        workspace.update_in(cx, |workspace, _window, cx| {
            assert_eq!(
                workspace.new_task_input_text(cx).as_deref(),
                Some("fix login"),
                "Typing does not enter the ＋ Task input"
            );
        });

        // Clicking outside the input (the dialog margin) keeps focus there. Without a background occluder,
        // a margin click reaches the sidebar / Task card behind and takes focus.
        let input_row = cx
            .debug_bounds("new-task-dialog")
            .expect("The ＋ Task dialog is rendered");
        cx.simulate_mouse_down(
            point(input_row.origin.x + px(4.), input_row.origin.y + px(4.)),
            MouseButton::Left,
            gpui::Modifiers::none(),
        );
        cx.run_until_parked();
        workspace.update_in(cx, |workspace, window, cx| {
            assert!(
                workspace.new_task_input_focused(window, cx),
                "A margin click moved focus out of the input"
            );
        });

        // Esc closes it and returns focus to the sidebar we were on before pressing (UI-SPEC §7).
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        workspace.update_in(cx, |workspace, window, _cx| {
            assert!(
                workspace.chrome.new_task.is_none(),
                "Esc does not close the ＋ Task dialog"
            );
            assert!(
                workspace.chrome.control_focus.is_focused(window),
                "After cancel, focus does not return to the sidebar we were on"
            );
            for session in workspace.project_sessions.sessions.iter_mut() {
                session._watch = None;
                session._watch_pump = None;
            }
        });
        let _ = std::fs::remove_dir_all(root);
    }

    /// Adding an independent ACP does not replace the original conversation; hiding, returning and Control all handle the same entity.
    /// Bridge (integration card): on entering Fleet the fleet diagram is visible, and Captain can be appointed
    /// without hand-editing a config file (FLEET §3.6 / §5.7).
    #[gpui::test]
    fn the_bridge_shows_the_formation_and_lets_you_appoint_a_captain(
        cx: &mut gpui::TestAppContext,
    ) {
        let root = std::env::temp_dir().join(format!(
            "mycoder_fleet_bridge_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&root).unwrap();
        let settings_path = root.join("settings.json");
        std::fs::write(
            &settings_path,
            r#"{"onboarded":true,"agent_prewarm":false}"#,
        )
        .unwrap();
        cx.update(|cx| settings::init(Some(settings_path.clone()), None, cx));
        let (workspace, cx) =
            cx.add_window_view(|_, cx| Workspace::new(vec![root.clone()], Theme::dark(), None, cx));
        workspace.update_in(cx, |workspace, window, cx| {
            for session in &mut workspace.project_sessions.sessions {
                session._watch = None;
                session._watch_pump = None;
            }
            workspace.chrome.fleet_mode = true;
            workspace.chrome.stage_width = 1500.;
            workspace.seed_fleet_cells(cx);
            assert!(workspace.project_sessions.projects[0]
                .task_space
                .is_integration());
            let space = workspace.project_sessions.projects[0].task_space.id.clone();

            // An integration target with nothing selected keeps the fleet diagram open; once closed, it stays closed.
            assert!(matches!(
                workspace.stage_side(&space),
                Some(FleetPane::Formation { .. })
            ));
            workspace.set_stage_side(0, None, cx);
            assert!(
                workspace.stage_side(&space).is_none(),
                "Closing with × does not reopen it by itself"
            );
            // Open with ⌘⇧G (⚑ Fleet diagram in the lineage header), close by pressing again.
            workspace.toggle_formation(window, cx);
            assert!(matches!(
                workspace.stage_side(&space),
                Some(FleetPane::Formation { .. })
            ));
            workspace.toggle_formation(window, cx);
            assert!(workspace.stage_side(&space).is_none());

            // ⌘0 with no Captain appointed does not jump to settings; it shows the appointment surface in the bridge's conversation pane.
            assert!(settings::get(cx).captain_agent.is_none());
            workspace.focus_captain(&FocusCaptain, window, cx);
            assert!(workspace.chrome.captain_appointing);
            assert!(!workspace.chrome.show_settings, "Does not go to settings");

            // Appointment (the same key the surface's button writes) → the Captain thread sits in main's panel.
            settings::set_user_value(
                cx,
                "captain_agent",
                serde_json::Value::String("Claude Code".to_string()),
            )
            .expect("Could write the appointment");
            workspace.chrome.captain_appointing = false;
            workspace.focus_captain(&FocusCaptain, window, cx);
            assert!(!workspace.chrome.captain_appointing);
            let panel = workspace.project_sessions.sessions[0].fleet_agents[0].clone();
            let statuses = panel.read(cx).statuses();
            let captain_thread = statuses
                .iter()
                .position(|status| captain::is_captain_thread_name(&status.name))
                .expect("A Captain thread is created");
            assert_eq!(
                panel.read(cx).active_thread(),
                captain_thread,
                "⌘0 goes to Captain's conversation"
            );
            assert!(workspace.conversation_panel(0) == panel);

            // Dismissal = remove the key (same path as "None" in settings).
            settings::set_user_value(cx, "captain_agent", serde_json::Value::Null)
                .expect("Could write the dismissal");
            assert!(settings::get(cx).captain_agent.is_none());
        });
        let written = std::fs::read_to_string(&settings_path).unwrap();
        assert!(
            !written.contains("captain_agent"),
            "Dismissal does not leave null: {written}"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Temp dir and settings for Captain tests. The agent launch command points at a non-existent path
    /// (so sending does not start a real agent and is folded as a launch failure). ✳ summaries and auto-naming are also stopped —
    /// both are one-shot generations that do not go through the launch-command override (the default agent's CLI), and after a failed turn they
    /// started a real `claude -p` (which runs on the user's subscription).
    fn captain_test_home(label: &str) -> (PathBuf, PathBuf) {
        let root = std::env::temp_dir().join(format!(
            "mycoder_captain_{label}_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&root).unwrap();
        let settings_path = root.join("settings.json");
        std::fs::write(
            &settings_path,
            r#"{"onboarded":true,"agent_prewarm":false,"captain_agent":"Claude Code",
                "tier2_summaries":false,"agent_auto_name":false,
                "agent_servers":{"claude":{"type":"custom","command":"/nonexistent/mycoder-test-agent"}}}"#,
        )
        .unwrap();
        (root, settings_path)
    }

    /// Captain receives unread ledger entries (FLEET §5.3): if there are only interim updates, do not wake him, just advance the position;
    /// deliver events needing direction in one message. Do not steal the visible tab. Advance the position only after a successful turn ends.
    #[gpui::test]
    fn captain_wakes_deliver_the_unread_ledger_and_keep_the_cursor_until_the_turn_ends(
        cx: &mut gpui::TestAppContext,
    ) {
        let (root, settings_path) = captain_test_home("wake");
        let project = root.join("repo");
        std::fs::create_dir_all(&project).unwrap();
        cx.update(|cx| settings::init(Some(settings_path.clone()), None, cx));
        let storage = storage::Storage::open(&root.join("mycoder.db")).unwrap();
        let persistence = WindowPersistence {
            storage: Some(storage.clone()),
            window_id: Some("w1".to_string()),
        };
        let (workspace, cx) = cx.add_window_view(|_window, cx| {
            Workspace::new(vec![project.clone()], Theme::dark(), Some(persistence), cx)
        });
        let settle = |cx: &mut gpui::VisualTestContext| {
            cx.executor()
                .advance_clock(std::time::Duration::from_secs(3));
            cx.run_until_parked();
        };
        settle(cx);
        let repository = workspace.update(cx, |workspace, _| {
            for session in &mut workspace.project_sessions.sessions {
                session._watch = None;
                session._watch_pump = None;
            }
            workspace.project_sessions.projects[0]
                .repository_key()
                .to_string()
        });
        storage
            .upsert_task_space(&storage::TaskSpaceRecord {
                id: "space-rope".into(),
                repository_id: repository.clone(),
                root: root.join("repo-worktrees/rope"),
                branch: Some("task/rope".into()),
                title: "rope design".into(),
                kind: SpaceKind::Task,
                phase: TaskPhase::Working,
                base_oid: None,
                head_oid: None,
                result_summary: None,
                depends_on: Vec::new(),
                parent: None,
                created_at: 1,
                updated_at: 1,
            })
            .unwrap();
        // First appointment: start the position at the end at that point (do not pass the whole history).
        workspace.update(cx, |workspace, cx| {
            workspace.request_captain_wake(&repository, cx)
        });
        settle(cx);
        let start = storage.load_captain_cursor(&repository).unwrap();
        assert!(start.is_some(), "Creates a position on first appointment");

        // If there are only interim updates, do not wake (just advance the position).
        let working = storage
            .append_task_event("space-rope", "phase_changed", r#"{"phase":"working"}"#)
            .unwrap();
        workspace.update(cx, |workspace, cx| {
            workspace.request_captain_wake(&repository, cx)
        });
        settle(cx);
        assert_eq!(
            storage.load_captain_cursor(&repository).unwrap(),
            Some(working)
        );
        let panel = workspace.update(cx, |workspace, _| {
            workspace.project_sessions.sessions[0].fleet_agents[0].clone()
        });
        assert!(panel.read_with(cx, |panel, _| panel
            .seat_thread(captain::CAPTAIN_SEAT)
            .is_none()));

        // Events needing direction arrive in one message. Even if a human is viewing another thread, do not steal the view.
        let other = panel.update(cx, |panel, cx| panel.new_thread_index(cx));
        let review = storage
            .append_task_event(
                "space-rope",
                "phase_changed",
                r#"{"phase":"review_ready","digest":"replaced with ropey"}"#,
            )
            .unwrap();
        workspace.update(cx, |workspace, cx| {
            workspace.request_captain_wake(&repository, cx)
        });
        settle(cx);
        panel.read_with(cx, |panel, _| {
            let seat = panel
                .seat_thread(captain::CAPTAIN_SEAT)
                .expect("Captain takes a seat");
            // Notices are stored as mycoder notices (◇ rows, §3.6), not human utterances (▸), so they do not count as "requested"
            // (in this test the turn ends in failure, so a failure row follows).
            let lines = panel.transcript_lines(seat, usize::MAX);
            assert!(
                lines.iter().all(|(bullet, _)| bullet.as_ref() != "▸"),
                "{lines:?}"
            );
            let delivered = lines
                .iter()
                .rev()
                .find(|(bullet, _)| bullet.as_ref() == "◇")
                .map(|(_, text)| text.clone())
                .expect("The notice is added to the transcript");
            assert!(
                delivered.contains(&format!(
                    "#{review} space-rope rope design: → review_ready — replaced with ropey"
                )),
                "{delivered}"
            );
            assert!(
                !delivered.contains("working"),
                "Interim updates are not included: {delivered}"
            );
            assert!(
                panel.statuses()[seat].last_prompt.is_none(),
                "Notices are not requests"
            );
            assert_eq!(
                panel.active_thread(),
                other,
                "Notices do not steal the visible tab"
            );
        });
        // This test's config cannot start an agent = the turn ends in failure → do not advance the position (resend on the next wake).
        assert_eq!(
            storage.load_captain_cursor(&repository).unwrap(),
            Some(working)
        );

        // At the end of a successful turn, write "read up to" the delivered position.
        workspace.update(cx, |workspace, cx| {
            workspace
                .chrome
                .captain_inflight
                .insert(repository.clone(), review);
            workspace.finish_captain_turn(0, true, cx);
        });
        settle(cx);
        assert_eq!(
            storage.load_captain_cursor(&repository).unwrap(),
            Some(review)
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Approving a breakdown proposal (FLEET §5.5): only marked rows become real worktrees and branches and get `⚑` attribution.
    /// The judged proposal is removed from DB pending, and `proposal_approved` and `captain_task` are added to the ledger.
    #[gpui::test]
    fn approving_a_proposal_creates_only_the_chosen_rows_as_marked_tasks(
        cx: &mut gpui::TestAppContext,
    ) {
        let (root, settings_path) = captain_test_home("approve");
        let project = root.join("repo");
        std::fs::create_dir_all(&project).unwrap();
        let git = |args: &[&str]| {
            let status = child_process::command("git")
                .args([
                    "-c",
                    "user.name=test",
                    "-c",
                    "user.email=test@example.invalid",
                ])
                .args(args)
                .current_dir(&project)
                .status()
                .unwrap();
            assert!(status.success(), "git {args:?}");
        };
        git(&["init", "-q"]);
        std::fs::write(
            project.join("calc.py"),
            "def add(a, b):\n    return a + b\n",
        )
        .unwrap();
        git(&["add", "-A"]);
        git(&["commit", "-qm", "initial"]);
        cx.update(|cx| settings::init(Some(settings_path.clone()), None, cx));
        let storage = storage::Storage::open(&root.join("mycoder.db")).unwrap();
        let persistence = WindowPersistence {
            storage: Some(storage.clone()),
            window_id: Some("w1".to_string()),
        };
        let (workspace, cx) = cx.add_window_view(|_window, cx| {
            Workspace::new(vec![project.clone()], Theme::dark(), Some(persistence), cx)
        });
        cx.run_until_parked();
        let repository = workspace.update(cx, |workspace, _| {
            for session in &mut workspace.project_sessions.sessions {
                session._watch = None;
                session._watch_pump = None;
            }
            workspace.project_sessions.projects[0]
                .repository_key()
                .to_string()
        });
        let tasks = vec![
            ProposedTask {
                title: "add division".into(),
                goal: "add divide to calc.py".into(),
                done_when: "pytest passes".into(),
                scope: Some("calc.py".into()),
                agent: None,
            },
            ProposedTask {
                title: "write README".into(),
                goal: "write the usage".into(),
                done_when: "README.md exists".into(),
                scope: None,
                agent: None,
            },
        ];
        let record = storage::CaptainProposalRecord {
            id: new_proposal_id(),
            repository_id: repository.clone(),
            root: project.clone(),
            note: Some("two independent ones".into()),
            tasks: serde_json::to_string(&tasks).unwrap(),
            status: storage::ProposalStatus::Pending,
            outcome: None,
            created_at: 1,
            resolved_at: None,
        };
        storage.insert_captain_proposal(&record).unwrap();
        let proposal_id = record.id.clone();
        workspace.update(cx, |workspace, cx| {
            workspace.add_captain_proposal(
                captain_proposals::CaptainProposal::from_record(record).unwrap(),
                cx,
            );
            assert_eq!(
                workspace.attention_badge_count(cx),
                1,
                "Also counted in the Editor screen's badge"
            );
            assert!(workspace
                .control_attention_queue(cx)
                .iter()
                .any(|item| matches!(
                    &item.kind,
                    control_view::AttentionKind::Proposal { rows: 2, .. }
                )));
            workspace.toggle_proposal_row(&proposal_id, 1, cx);
            workspace.approve_captain_proposal(&proposal_id, cx);
            assert!(
                workspace.chrome.captain_proposals.is_empty(),
                "Cannot be pressed twice"
            );
        });
        cx.run_until_parked();
        cx.executor()
            .advance_clock(std::time::Duration::from_secs(3));
        cx.run_until_parked();
        assert!(storage.load_pending_captain_proposals().unwrap().is_empty());
        workspace.update(cx, |workspace, _| {
            // It went through the same creating row as ＋ Task (O20). It does not steal the stage (not a fan-out).
            assert!(
                workspace.chrome.task_creations.is_empty(),
                "The creating row disappears when finished"
            );
            assert!(
                workspace.chrome.stage_pinned.is_empty(),
                "Approving a proposal does not place it on the stage"
            );
        });
        let created = workspace.update(cx, |workspace, _| {
            workspace
                .project_sessions
                .projects
                .iter()
                .filter(|slot| !slot.task_space.is_integration())
                .map(|slot| {
                    (
                        slot.task_space.title.to_string(),
                        slot.task_space.captain_origin,
                        slot.task_space.id.0.clone(),
                        slot.worktree.root().to_path_buf(),
                    )
                })
                .collect::<Vec<_>>()
        });
        assert_eq!(created.len(), 1, "Unmarked rows are not cut: {created:?}");
        let (title, captain_origin, task_id, worktree) = &created[0];
        assert_eq!(title, "add division");
        assert!(captain_origin, "⚑ attribution");
        assert!(worktree.join("calc.py").exists(), "A real worktree");
        assert!(storage
            .load_task_ids_with_event("captain_task")
            .unwrap()
            .contains(task_id));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[gpui::test]
    fn fleet_panes_keep_their_threads(cx: &mut gpui::TestAppContext) {
        let root = std::env::temp_dir().join(format!(
            "mycoder_fleet_panes_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&root).unwrap();
        let settings_path = root.join("settings.json");
        std::fs::write(
            &settings_path,
            r#"{"onboarded":true,"agent_prewarm":false}"#,
        )
        .unwrap();
        cx.update(|cx| settings::init(Some(settings_path), None, cx));
        let (workspace, cx) =
            cx.add_window_view(|_, cx| Workspace::new(vec![root.clone()], Theme::dark(), None, cx));
        workspace.update_in(cx, |workspace, window, cx| {
            for session in &mut workspace.project_sessions.sessions {
                session._watch = None;
                session._watch_pump = None;
                // Create terminals without PTYs. Starting a real shell makes its reader thread
                // interrupt the `gpui::test` scheduler and fail with "not deterministic"
                // (frequent on slow CI machines, 2026-09-18).
                session
                    .terminal_dock
                    .update(cx, |dock, _| dock.use_test_terminals());
            }
            workspace.chrome.fleet_mode = true;
            workspace.seed_fleet_cells(cx);
            let original = workspace.fleet_cell_agent(0).unwrap();
            original.update(cx, |panel, cx| { panel.ensure_named_thread("original", &[], "Claude Code", cx); });
            workspace.add_fleet_agent(cx);
            let added = workspace.fleet_cell_agent(1).unwrap();
            added.update(cx, |panel, cx| { panel.ensure_named_thread("added", &[], "Claude Code", cx); });
            workspace.add_fleet_agent(cx);
            assert_eq!(workspace.chrome.fleet_cells.len(), 3);
            assert!(workspace.fleet_cell_agent(0).unwrap() == original);
            assert!(workspace.fleet_cell_agent(1).unwrap() == added);
            assert!(original != added);
            assert_eq!(original.read(cx).active_thread_name().as_deref(), Some("original"));

            workspace.close_fleet_cell(1, cx);
            assert_eq!(workspace.project_sessions.sessions[0].fleet_agents.len(), 3);
            workspace.project_sessions.sessions[0].agent_panel = added.clone();
            workspace.reveal_agent_in_fleet(0, added.read(cx).active_thread(), window, cx);
            assert_eq!(workspace.chrome.fleet_cells.len(), 3);
            assert!(workspace.fleet_cell_agent(2).unwrap() == added);

            // Stage (F2): however many cells there are, there is one Task card per Task. Pinning the same Task does not
            // duplicate it, and if the width cannot fit 420px × columns, reduce the columns (FLEET §3.4).
            let space = workspace.project_sessions.projects[0].task_space.id.clone();
            workspace.chrome.stage_width = 1500.;
            assert_eq!(workspace.stage_cards().len(), 1);
            workspace.toggle_stage_pin(space.clone(), cx);
            assert_eq!(workspace.chrome.stage_columns, 2, "Pinning expands to two or more columns");
            assert_eq!(workspace.stage_cards().len(), 1, "One card if the pin and selection are the same Task");
            // Pins and column count are kept in the window session and restored (O21).
            let saved = workspace.persisted_state();
            assert_eq!(saved.stage_pinned, vec![space.as_str().to_string()]);
            assert_eq!(saved.stage_columns, 2);
            let payload = serde_json::to_string(&saved).unwrap();
            workspace.chrome.stage_pinned.clear();
            workspace.chrome.stage_columns = 1;
            workspace.restore_window_state(&payload, cx);
            assert_eq!(workspace.chrome.stage_pinned, vec![space.clone()], "Pins survive a restart");
            assert_eq!(workspace.chrome.stage_columns, 2);
            workspace.chrome.stage_columns = 3;
            workspace.chrome.stage_width = 800.;
            assert!(workspace.stage_cards().len() <= 1, "Reduce columns when width is insufficient");
            workspace.toggle_stage_pin(space, cx);
            assert!(workspace.chrome.stage_pinned.is_empty(), "Pressing ◫ again removes the pin");
            // Tabs inside a Task (F2): the selected surface is remembered per Task, and cards do not multiply.
            let cells_before = workspace.chrome.fleet_cells.len();
            workspace.add_terminal_to_selected_task(cx);
            assert_eq!(workspace.chrome.fleet_cells.len(), cells_before + 1, "The terminal remains an entity in fleet_cells");
            assert_eq!(workspace.stage_cards().len(), 1, "But the stage still has one card");
            // Side pane (§3.5): adding a terminal opens it alongside. The conversation partner does not change, and closing returns to the conversation.
            let space = workspace.project_sessions.projects[0].task_space.id.clone();
            assert!(matches!(workspace.stage_side(&space), Some(FleetPane::Shell { .. })));
            assert!(workspace.conversation_panel(0) == added, "Opening the side pane keeps the operation target");
            workspace.chrome.stage_width = 1500.;
            assert!(workspace.stage_card_is_wide(), "One 1500px card can split with the conversation");
            workspace.chrome.stage_width = 800.;
            assert!(!workspace.stage_card_is_wide(), "A narrow card makes the side pane fill it");
            workspace.set_stage_side(0, None, cx);
            assert!(workspace.stage_side(&space).is_none());
            assert!(workspace.conversation_panel(0) == added);

        });
        cx.run_until_parked();
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
        });
        cx.run_until_parked();
        workspace.update_in(cx, |workspace, _, _| {
            for session in &mut workspace.project_sessions.sessions {
                session._watch = None;
                session._watch_pump = None;
            }
        });
        let _ = std::fs::remove_dir_all(root);
    }

    #[gpui::test]
    fn local_and_remote_root_render_never_call_host(cx: &mut gpui::TestAppContext) {
        let root = std::env::temp_dir().join(format!(
            "mycoder_workspace_render_audit_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("audit.txt"), "render audit\n").unwrap();
        let settings_path = root.join("settings.json");
        std::fs::write(&settings_path, r#"{"onboarded":true}"#).unwrap();
        cx.update(|cx| settings::init(Some(settings_path), None, cx));

        let local = Arc::new(RenderAuditHost::new(false));
        let remote = Arc::new(RenderAuditHost::new(true));
        let sources = vec![
            ProjectSource::new(local.clone(), root.clone()),
            ProjectSource::new(remote.clone(), root.clone()),
        ];
        let (workspace, cx) = cx.add_window_view(|_window, cx| {
            Workspace::new_sources(sources, Theme::dark(), None, cx)
        });

        local.arm();
        remote.arm();
        cx.update(|window, cx| window.draw(cx).clear(cx));
        local.disarm();
        remote.disarm();
        assert_eq!(local.calls(), 0, "local Render must use cached data only");
        assert_eq!(
            remote.calls(),
            0,
            "inactive remote session must not be queried"
        );

        workspace.update_in(cx, |workspace, window, cx| {
            workspace.switch_project(1, window, cx);
        });
        cx.run_until_parked();
        local.arm();
        remote.arm();
        cx.update(|window, cx| window.draw(cx).clear(cx));
        local.disarm();
        remote.disarm();
        assert_eq!(
            local.calls(),
            0,
            "inactive local session must not be queried"
        );
        assert_eq!(remote.calls(), 0, "remote Render must use cached data only");

        // Same teardown-race avoidance as the test above (drop the watcher before removing the root).
        workspace.update_in(cx, |workspace, _window, _cx| {
            for session in workspace.project_sessions.sessions.iter_mut() {
                session._watch = None;
                session._watch_pump = None;
            }
        });
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn inline_edit_diff_lines_marks_changes_and_truncates() {
        // Show changes with +/- (acceptance: contents of "in-place diff display", M12-8).
        let old_text = "fn get() -> u32 {\n    42\n}\n";
        let new_text = "fn get() -> Result<u32, Error> {\n    Ok(42)\n}\n";
        let lines = inline_edit_diff_lines(old_text, new_text, 14);
        assert!(lines
            .iter()
            .any(|line| line.starts_with("-fn get() -> u32")));
        assert!(lines
            .iter()
            .any(|line| line.starts_with("+fn get() -> Result")));
        // Do not show file headers (---/+++). Replace @@ with ···.
        assert!(!lines
            .iter()
            .any(|line| line.starts_with("---") || line.starts_with("+++")));
        assert!(!lines.iter().any(|line| line.starts_with("@@")));

        // Identical text shows "no changes".
        let same = inline_edit_diff_lines("a\n", "a\n", 14);
        assert_eq!(same.len(), 1);

        // Long diffs elide the middle to fit max_lines+? (head + elision line + tail = max_lines).
        let old_long: String = (0..40).map(|i| format!("line{i}\n")).collect();
        let new_long: String = (0..40).map(|i| format!("changed{i}\n")).collect();
        let truncated = inline_edit_diff_lines(&old_long, &new_long, 14);
        assert_eq!(truncated.len(), 14);
        assert!(truncated.iter().any(|line| line.starts_with("··· (+")));
    }

    #[test]
    fn parse_completion_items_handles_array_and_list() {
        // Array form + textEdit/insertText/label precedence.
        let array = json!([
            { "label": "push_str", "kind": 2, "detail": "fn", "textEdit": { "newText": "push_str(${0})" } },
            { "label": "len", "kind": 2, "insertText": "len()" },
            { "label": "Vec", "kind": 22 }
        ]);
        let items = parse_completion_items(&array);
        assert_eq!(items.len(), 3);
        assert_eq!(items[0].label.as_ref(), "push_str");
        assert_eq!(items[0].insert_text, "push_str(${0})"); // textEdit takes precedence
        assert_eq!(items[0].kind.as_ref(), "fn");
        assert_eq!(items[1].insert_text, "len()"); // insertText
        assert_eq!(items[2].insert_text, "Vec"); // label fallback
        assert_eq!(items[2].kind.as_ref(), "type"); // kind 22 = Struct

        // List form (`items` field).
        let list = json!({ "isIncomplete": false, "items": [ { "label": "x" } ] });
        assert_eq!(parse_completion_items(&list).len(), 1);
    }

    #[test]
    fn locations_group_by_file_with_preview_lines() {
        let dir = std::env::temp_dir().join(format!("mycoder_refs_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("a.rs");
        std::fs::write(&file, "struct Thing;\nfn use_it(t: Thing) {}\n").unwrap();
        let uri = format!("file://{}", file.display());
        let value = json!([
            { "uri": uri, "range": { "start": {"line": 0, "character": 7}, "end": {"line": 0, "character": 12} } },
            { "uri": uri, "range": { "start": {"line": 1, "character": 13}, "end": {"line": 1, "character": 18} } }
        ]);
        let results = locations_to_file_matches(host::LocalHost::shared().as_ref(), &value);
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].matches.len(), 2);
        assert_eq!(results[0].matches[0].line, 0);
        assert_eq!(results[0].matches[0].line_text, "struct Thing;");
        assert_eq!(results[0].matches[1].column, 13);
        assert_eq!(results[0].matches[1].byte_range.len(), 5); // "Thing"
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn completion_trigger_classification() {
        use CompletionTrigger::*;
        // Identifier characters (alphanumerics and _)
        assert_eq!(classify_completion_trigger("a", "bufa"), Identifier);
        assert_eq!(classify_completion_trigger("_", "x_"), Identifier);
        assert_eq!(classify_completion_trigger("9", "v9"), Identifier);
        // `.` always triggers anew
        assert_eq!(classify_completion_trigger(".", "buf."), Fresh);
        // `::` fires on the second `:` (not the first)
        assert_eq!(classify_completion_trigger(":", "theme_core:"), None);
        assert_eq!(classify_completion_trigger(":", "theme_core::"), Fresh);
        // Do not trigger on IME commitment (multiple characters, non-ASCII) or symbols
        assert_eq!(classify_completion_trigger("üöü", "üöü"), None);
        assert_eq!(classify_completion_trigger(" ", "fn "), None);
        assert_eq!(classify_completion_trigger("(", "call("), None);
        // Trigger even on IME commitment if the end is an identifier (e.g. committing "buf" at once)
        assert_eq!(classify_completion_trigger("buf", "buf"), Identifier);
    }

    #[test]
    fn completion_filter_narrows_by_prefix() {
        let item = |label: &str| CompletionItem {
            label: SharedString::from(label.to_string()),
            insert_text: label.to_string(),
            detail: None,
            kind: SharedString::from("fn"),
            caret: None,
        };
        let items = vec![item("push"), item("push_str"), item("Pop"), item("insert")];
        assert_eq!(filter_completion_indices(&items, "pu"), vec![0, 1]);
        assert_eq!(filter_completion_indices(&items, "PO"), vec![2]); // case-insensitive
        assert!(filter_completion_indices(&items, "zz").is_empty());
        assert_eq!(filter_completion_indices(&items, "").len(), 4);
    }

    /// When only `theme_overrides` changed, reapply them without reloading the theme.
    /// For a theme not found in the themes folder (a user theme selected in settings on Windows / Linux lands here
    /// because of the different location), do not fall back to mycoder Dark.
    #[gpui::test]
    fn theme_overrides_reapply_without_reloading_the_theme(cx: &mut gpui::TestAppContext) {
        let root = std::env::temp_dir().join(format!(
            "mycoder_workspace_theme_overrides_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let settings_path = root.join("settings.json");
        std::fs::write(&settings_path, r#"{"onboarded":true}"#).unwrap();
        cx.update(|cx| settings::init(Some(settings_path), None, cx));
        let (workspace, cx) = cx.add_window_view(|_window, cx| {
            Workspace::new(vec![root.clone()], Theme::dark(), None, cx)
        });
        cx.run_until_parked();

        let mut custom = Theme::dark();
        custom.name = "Midnight".into();
        workspace.update(cx, |workspace, cx| workspace.apply_base_theme(custom, cx));
        cx.update(|_window, cx| {
            settings::set_user_value(cx, "theme", json!("Midnight")).unwrap();
            settings::set_theme_override(cx, "Midnight", "bg1", Some("#101010")).unwrap();
        });
        cx.run_until_parked();
        workspace.read_with(cx, |workspace, _| {
            assert_eq!(
                workspace.theme.name.as_ref(),
                "Midnight",
                "Does not reload and fall back to mycoder Dark"
            );
            assert_eq!(workspace.theme.bg1, theme_core::color_from_hex(0x101010));
            assert_eq!(
                workspace.theme_base.bg1,
                Theme::dark().bg1,
                "Does not change the pre-override theme"
            );
        });

        cx.update(|_window, cx| settings::forget_theme_overrides(cx, "Midnight").unwrap());
        cx.run_until_parked();
        workspace.read_with(cx, |workspace, _| {
            assert_eq!(workspace.theme.bg1, Theme::dark().bg1, "Returns when overrides are cleared")
        });

        // Same teardown-race avoidance as other tests (drop the watcher before removing the root).
        workspace.update_in(cx, |workspace, _window, _cx| {
            for session in workspace.project_sessions.sessions.iter_mut() {
                session._watch = None;
                session._watch_pump = None;
            }
        });
        let _ = std::fs::remove_dir_all(root);
    }
}
