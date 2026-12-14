use crate::workspace::*;

mod auto_save;
mod diagnostics;
pub(super) use diagnostics::WORKSPACE_SYMBOLS_PENDING_ID;
mod diff;
mod file_drop;
mod hot_exit;
mod inline_edit;
mod language;
mod overlays;
mod pins;
mod preview_tabs;
mod tabs;

/// New thread destination by agent (B28). The display name is the same as the catalog (`acp_client::AGENTS`),
/// The sequence is workspace's `NewThreadClaudeCode`...`NewThreadGrok` and the palette's `cmd.new_thread_*`.
pub(crate) const AGENT_THREAD_LABELS: [&str; 7] = [
    "Claude Code",
    "Codex",
    "GitHub Copilot",
    "Qwen Code",
    "OpenCode",
    "Kimi CLI",
    "Grok Build",
];

/// The agent pointed to by the new thread by agent in the palette (for example, `workspace::NewThreadCodex`).
/// The sequence is the same as [`AGENT_THREAD_LABELS`]. Otherwise action is `None`.
pub(crate) fn agent_for_thread_action(action_name: &str) -> Option<&'static str> {
    const ACTIONS: [&str; 7] = [
        "workspace::NewThreadClaudeCode",
        "workspace::NewThreadCodex",
        "workspace::NewThreadCopilot",
        "workspace::NewThreadQwenCode",
        "workspace::NewThreadOpenCode",
        "workspace::NewThreadKimi",
        "workspace::NewThreadGrok",
    ];
    ACTIONS
        .iter()
        .position(|action| *action == action_name)
        .map(|index| AGENT_THREAD_LABELS[index])
}

/// Cache key for workspace-symbol results: project, language, query.
pub(crate) type WorkspaceSymbolKey = (PathBuf, &'static str, String);
/// name, detail, path, line, character — enough to rebuild picker items and locations.
pub(crate) type WorkspaceSymbolRows = Vec<(String, String, PathBuf, u32, u32)>;

/// 1 Editing side of ProjectSession. Own the status of tab / pane / language / diff / navigation all at once.
///
/// `EditorArea` itself is long-lived aggregate, and each `EditorView` that actually has drawing/input is defined as Entity.
/// own. If you double wrap Entity up to aggregate, all synchronous edits command in session will be
/// cross-entity update, so the delegation boundary from ProjectSession is intentionally left.
pub struct EditorArea {
    pub(crate) loaded: bool,
    pub(crate) tabs: Vec<EditorTab>,
    pub(crate) active_tab: usize,
    pub(crate) split_editor: Option<Entity<EditorView>>,
    /// Generation of readings to the right split pane (proceeds each time it is opened/closed). Do not overwrite old readings that arrive late (O24).
    pub(crate) split_generation: u64,
    pub(crate) buffer_search: Option<BufferSearchState>,
    pub(crate) recently_closed_files: Vec<PathBuf>,
    pub(crate) lsp: Option<lang::lsp::LspClient>,
    pub(crate) lsp_root: Option<PathBuf>,
    pub(crate) lsp_language: Option<&'static str>,
    pub(crate) lsp_initialized: bool,
    pub(crate) lsp_incremental_sync: bool,
    pub(crate) lsp_sent_versions: HashMap<PathBuf, u64>,
    pub(crate) diagnostics: HashMap<PathBuf, Vec<(u32, lang::lsp::Severity)>>,
    pub(crate) raw_diagnostics: HashMap<PathBuf, serde_json::Value>,
    pub(crate) _lsp_pump: Option<gpui::Task<()>>,
    /// Background download of a language server binary (currently jdtls).
    pub(crate) lsp_install_task: Option<gpui::Task<()>>,
    /// Workspace-symbol picker is open and waiting for the language server to initialize.
    pub(crate) workspace_symbols_pending: bool,
    /// Last text typed into the workspace-symbol picker (avoids duplicate live searches).
    pub(crate) workspace_symbol_typed: String,
    /// Generations for debounce and responses, so late replies never overwrite newer results.
    pub(crate) workspace_symbol_timer_gen: u64,
    pub(crate) workspace_symbol_search_gen: u64,
    /// Number of empty "all symbols" retries while jdtls is still indexing.
    pub(crate) workspace_symbol_retries: u8,
    /// One request at a time; newer queries are coalesced into `workspace_symbol_queued`.
    pub(crate) workspace_symbol_in_flight: bool,
    pub(crate) workspace_symbol_queued: Option<(String, bool)>,
    /// Results from previous queries, so reopening the picker is instant.
    pub(crate) workspace_symbol_cache: HashMap<WorkspaceSymbolKey, WorkspaceSymbolRows>,
    pub(crate) completion: Option<CompletionState>,
    pub(crate) completion_generation: u64,
    pub(crate) completion_suppressed_word: Option<usize>,
    pub(crate) hover: Option<HoverState>,
    pub(crate) hover_generation: u64,
    pub(crate) goto_line: Option<(String, FocusHandle)>,
    pub(crate) picker_symbol_rows: Vec<usize>,
    pub(crate) picker_workspace_symbols: Vec<(PathBuf, u32, u32)>,
    pub(crate) rename_input: Option<(String, FocusHandle)>,
    pub(crate) inline_edit: Option<InlineEditState>,
    pub(crate) code_actions: Option<CodeActionsState>,
    /// Generation of the open ⌘. popup; a late LSP response merges only when it matches (a
    /// reopened popup owns a newer generation).
    pub(crate) code_actions_generation: u64,
    pub(crate) hunk_menu: Option<(project::DiffHunk, Point<gpui::Pixels>)>,
    pub(crate) pending_transient_tab: Option<(PathBuf, Buffer)>,
    pub(crate) pending_navigation: Option<(PathBuf, usize, usize)>,
    /// Queue of opened items for which to show the **formatted preview** (an `.html` link in the transcript, `▣ Preview`,
    /// Chat artifacts). HTML or Markdown is determined by the extension.
    /// For jumps with line numbers, I want to see source, so leave it as `pending_navigation`.
    pub(crate) pending_preview: Option<PathBuf>,
    /// Whether to return focus to the conversation composer after opening the item (when showing an agent-written artifact).
    pub(crate) pending_preview_keeps_focus: bool,
    /// Pending request to close all tabs without unsaved edits (when the viewed chat changes in Chat mode).
    pub(crate) pending_close_clean_tabs: bool,
    pub(crate) pending_open_git_diff: Option<PathBuf>,
    pub(crate) pending_stage_hunk: Option<project::DiffHunk>,
    pub(crate) blame_gen: u32,
    pub(crate) last_blame_target: Option<(PathBuf, usize)>,
    pub(crate) nav_back: Vec<(PathBuf, usize)>,
    pub(crate) nav_forward: Vec<(PathBuf, usize)>,
    pub(crate) hot_exit_gen: u32,
    pub(crate) hot_exit_versions: HashMap<PathBuf, u64>,
    pub(crate) hot_exit_pending: Option<Vec<(PathBuf, String)>>,
    /// File being loaded for a preview tab (turned into a preview tab once loaded, O26).
    /// If it is opened normally while loading (e.g. double-click), cancel it and open as a regular tab.
    pub(crate) pending_preview_tab: Option<PathBuf>,
    /// Shell-visible state of the editor that last triggered a shell re-render (see
    /// `ShellPaintKey`). `on_editor_changed` fires on every editor notify including caret
    /// blinks (530 ms), scroll and hover; the shell only repaints when this key changes.
    pub(crate) shell_paint_key: Option<ShellPaintKey>,
}

/// Everything the shell reads from an editor during its render (status bar cursor row:col,
/// tab dirty dot, breadcrumb preview toggles). If none of it changed, an editor notify
/// (blink/scroll/hover) must not re-render the whole window.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct ShellPaintKey {
    editor: gpui::EntityId,
    version: u64,
    caret: usize,
    dirty: bool,
    markdown: bool,
    side_preview: bool,
}

impl EditorArea {
    pub(crate) fn new() -> Self {
        Self {
            loaded: false,
            tabs: Vec::new(),
            active_tab: 0,
            split_editor: None,
            split_generation: 0,
            buffer_search: None,
            recently_closed_files: Vec::new(),
            lsp: None,
            lsp_root: None,
            lsp_language: None,
            lsp_initialized: false,
            lsp_incremental_sync: false,
            lsp_sent_versions: HashMap::new(),
            diagnostics: HashMap::new(),
            raw_diagnostics: HashMap::new(),
            _lsp_pump: None,
            lsp_install_task: None,
            workspace_symbols_pending: false,
            workspace_symbol_typed: String::new(),
            workspace_symbol_timer_gen: 0,
            workspace_symbol_search_gen: 0,
            workspace_symbol_retries: 0,
            workspace_symbol_in_flight: false,
            workspace_symbol_queued: None,
            workspace_symbol_cache: HashMap::new(),
            completion: None,
            completion_generation: 0,
            completion_suppressed_word: None,
            hover: None,
            hover_generation: 0,
            goto_line: None,
            picker_symbol_rows: Vec::new(),
            picker_workspace_symbols: Vec::new(),
            rename_input: None,
            inline_edit: None,
            code_actions: None,
            code_actions_generation: 0,
            hunk_menu: None,
            pending_transient_tab: None,
            pending_navigation: None,
            pending_preview: None,
            pending_preview_keeps_focus: false,
            pending_close_clean_tabs: false,
            pending_open_git_diff: None,
            pending_stage_hunk: None,
            blame_gen: 0,
            last_blame_target: None,
            nav_back: Vec::new(),
            nav_forward: Vec::new(),
            hot_exit_gen: 0,
            hot_exit_versions: HashMap::new(),
            hot_exit_pending: None,
            pending_preview_tab: None,
            shell_paint_key: None,
        }
    }
}

impl Deref for ProjectSession {
    type Target = EditorArea;

    fn deref(&self) -> &Self::Target {
        &self.editor_area
    }
}

impl DerefMut for ProjectSession {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.editor_area
    }
}
