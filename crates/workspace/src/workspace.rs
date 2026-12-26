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
pub(crate) use git_ui::{BranchMenu as BranchMenuState, GitPanel};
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
pub(crate) use project::{ProjectSource, StatusKind, Worktree};
pub(crate) use review_view::{ReviewContext, ReviewEvent, ReviewView};
pub(crate) use search_ui::{SearchPanel, SearchPanelEvent};
pub(crate) use std::collections::HashMap;
pub(crate) use std::ops::Range;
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
mod dev_probe_usage;
mod dev_probes;
mod explorer_controller;
mod explorer_view;
mod fleet_stage;
mod fleet_view;
mod image_view;
mod links;
mod new_task_dialog;
pub(crate) use image_view::ImageView;
mod about;
mod attention;
mod cleanup;
mod conflicts;
mod editor_manners;
mod font_settings;
mod git_controller;
mod git_titlebar;
mod herd_view;
mod history_view;
mod inbox;
mod keymap_editing;
mod launcher;
mod notifications;
mod overlays;
mod ports;
mod quit_guard;
mod rail;
mod rail_view;
mod resources;
mod search_replace;
mod search_tab;
mod shortcut_sheet;
mod statusbar_items;
mod system_notifications;
mod terminal_colors;
mod terminal_float;
mod terminal_rename;
mod terminal_settings;
mod terminal_tabs;
pub(crate) mod text_tools;
mod tool_modal;
pub(crate) use tool_modal::*;
mod tools_launcher;
pub(crate) use tools_launcher::*;
mod usage_view;
mod worktree_delete;
mod zoom;
pub use control_ipc::control_socket_path;
pub use font_settings::install_font_settings;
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
mod pulls;
mod review_controller;
pub(crate) use commands::*;
pub(crate) use panels::*;
pub(crate) use project_colors::*;
pub(crate) use project_session::*;

// ── Split out of this file by responsibility ──
mod actions;
pub use actions::*;
mod completion;
mod effects;
pub(crate) use effects::*;
mod fleet_types;
mod icons;
mod inline_edit_state;
mod labels;
mod lifecycle;
mod menus;
mod news;
mod quick_actions;
mod rail_state;
mod render;
mod search_results;
mod session_storage;
mod surface;
mod tabs;
mod task_space;
pub(crate) use completion::*;
pub(crate) use fleet_types::*;
pub(crate) use icons::*;
pub(crate) use inline_edit_state::*;
pub(crate) use labels::*;
pub(crate) use menus::*;
pub(crate) use news::*;
pub(crate) use quick_actions::*;
pub(crate) use rail_state::*;
pub(crate) use search_results::*;
pub(crate) use surface::*;
pub(crate) use tabs::*;
pub use task_space::*;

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
    matches: Vec<Range<usize>>,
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

/// Hover popup (result of LSP `textDocument/hover`, M10). Does not take focus.
pub(crate) struct HoverState {
    /// Lines to display as plain text (markdown passes through with only code-fence lines removed).
    lines: Vec<SharedString>,
    /// Display anchor (dwelled mouse position / caret position).
    position: Point<gpui::Pixels>,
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
    /// Full-width Git surface (replaces the left dock + center; the rail stays).
    show_git: bool,
    /// Git titlebar ▾ menu (pull strategies, force push) while the Git surface is open.
    git_menu_open: bool,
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
    /// Whether the Chat list's "editor threads" are folded (for this session only).
    chat_editor_threads_collapsed: bool,
    /// Files the agent said it would touch in this turn (picked up when the turn ends).
    chat_touched: Vec<PathBuf>,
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
    herd_current_row_bounds: Rc<std::cell::Cell<gpui::Bounds<gpui::Pixels>>>,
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
    /// GitHub pull requests shown by the review-queue picker (id = index in the list).
    picker_pulls: Vec<project::PullRequest>,
    /// Generation of the in-flight pull-request fetch; a stale response is dropped.
    pulls_generation: u64,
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
    /// Keyboard shortcut list overlay. `Some(focus)` = open (holds focus to receive Escape).
    shortcut_sheet: Option<FocusHandle>,
    /// Filter field of the shortcut list (IME-aware input) while the sheet is open.
    shortcut_filter: Option<shortcut_sheet::ShortcutFilter>,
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
    /// ⌘. quick-tool modal (Base64/URL/JSON/JWT/Regex/Timestamp; Some only while open).
    tool_modal: Option<Entity<ToolModal>>,
    /// Centered quick-tools gallery — the one code-actions surface (⌘' / ⌘. / statusbar wrench; Some only while open).
    /// The entity is `QuickTools` — the name `ToolsLauncher` belongs to the action.
    tools_launcher: Option<Entity<QuickTools>>,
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

struct WorkspacePersistence {
    /// Writer of the window session. None = this window is not persisted (offscreen capture / tests).
    session_writer: Option<WindowSessionWriter>,
    storage: Option<storage::Storage>,
    /// `project_colors` rows preloaded before the UI thread was registered (None = read on demand,
    /// which is only safe off the UI thread).
    project_colors: Option<HashMap<(String, String), u32>>,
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
    /// Which entry of `sources` at construction `projects[i]` came from. Failed sources are skipped, so
    /// tab-list restore (`restore_open_file`) goes through this map. Cleared after one use.
    restored_source_map: Vec<usize>,
    /// This window's handle (cached in render). In situations without a Window (panel events), used to decide
    /// "are we looking at this window now" for OS notifications (O12).
    window_handle: Option<gpui::AnyWindowHandle>,
    /// Generation of the auto-save reservation when editing stops (only the last edit's reservation saves, O26).
    auto_save_generation: u64,
    /// Deferred work that needs a `Window`, queued by child-event handlers and drained once per effect cycle
    /// (see `effects.rs`). The single source of truth for "is anything pending".
    pending_shell_effects: std::collections::VecDeque<ShellEffect>,
}

#[cfg(test)]
mod tests;
