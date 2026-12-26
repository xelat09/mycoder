//! agent_panel — the agent panel in the right dock (M4, the crown jewel of differentiation).
//!
//! UI-SPEC §6: threads = tabs with an identity color. The destination chip (thread name + project ⎇ branch) and
//! always-visible tokens are a hard requirement (born from the pain points in `docs/BACKGROUND.md`). The active thread's color
//! runs through the tab underline, token meter, msg-user left edge, thinking left edge, composer border, send button, and destination chip's
//! dot **all at once** (this is the heart of the anti-confusion design).
//!
//! The composer reuses [`editor_view::EditorView`] in flat mode (sharing IME, multiple cursors, and undo).
//! The real ACP connection (session/prompt/stream) comes in the next stage (B2). For now it covers thread structure plus adding the user's utterance on send.
//!
//! ## Rules for stretchable text (GPUI/taffy pitfalls, 2026-08-09)
//!
//! For body text that must wrap inside a flex **row**, always attach `flex_1()` and `min_w_0()` **as a pair**.
//! ACP tool names, paths, and approval titles come from the agent and have no length limit; omitting either breaks the layout.
//!
//! - Only `min_w_0()` … collapses to width 0 and **wraps one character at a time** (more likely on wide full-screen AI layouts)
//! - Neither … GPUI text reports min-content equal to max-content, so it never shrinks and
//!   overflows the panel and gets clipped.
//!
//! Measured (full-screen AI, row width 1364px, same text with only the style varied):
//! `min_w_0` only → **0px × 2540px** / `flex_1` + `min_w_0` → 1260px × 20px / neither → 826px × 20px.
// Clippy baseline: type_complexity: GPUI callbacks and protocol payloads intentionally carry wide tuple types; single_range_in_vec_init: the edit APIs take a slice of ranges, so one-element slices are the intended shape.
#![allow(clippy::type_complexity, clippy::single_range_in_vec_init)]

use acp_client::{
    AgentEvent, AgentKind, ConfigCategory, ConfigOption, ConfigValue, ElicitationField,
    PermissionChoice, PermissionDiff, PermissionKind, PlanItem, PlanStatus, SessionCommand,
    SteerOutcome, ToolCallInfo, TurnEnd,
};
mod acp_events;
mod approval_focus;
mod attention;
mod auto_prompt;
mod cards;
mod chat;
mod chat_list;
mod checkpoint_card;
mod completions;
mod composer;
mod composer_notices;
mod composer_view;
mod context;
mod debug;
mod entry;
mod events;
mod export;
mod gutter;
mod header;
mod history;
mod idle;
mod link_menu;
mod live;
mod mascot;
mod panel_core;
mod panel_storage;
mod panel_threads;
mod persist;
mod pills;
mod question;
mod recipes;
mod search;
mod seat;
mod session;
mod shell;
mod thread;
mod thread_restore;
mod transcript_model;
mod transcript_select;
mod transcript_view;
pub mod usage;
mod usage_baseline;

pub(crate) use thread_restore::{apply_thread_details, load_thread_details, ThreadDetails};

#[cfg(test)]
mod tests;

// Re-export the split-out modules so the rest of the crate keeps one flat
// namespace (`agent_panel::Entry`, …) exactly as before the file was split.
// Public API (external crates): unchanged paths from before the split.
pub use events::*;
pub use mascot::*;
pub use thread::*;

// Flat internal namespace: sibling modules and tests keep using bare names.
use approval_focus::*;
use cards::*;
use checkpoint_card::*;
use completions::*;
use context::*;
use entry::*;
use export::*;
#[cfg(test)]
pub(crate) use gutter::*;
use pills::*;
use question::*;
use transcript_model::*;

pub use attention::{thread_state_layers, wants_attention, AttentionCounts, StateEdge};

/// How long a visible thread must dwell before it counts as "seen" (passing by does not clear the unread mark).
const VIEW_DWELL: std::time::Duration = std::time::Duration::from_millis(700);

pub use chat::{snippet_around, ChatRow};
pub use history::fresh_agent_sessions;
pub use seat::{seat_permission_mode, SeatPolicy};
// Re-export so the history view (O15) can work with listed conversations (workspace does not depend on acp_client types directly).
pub use acp_client::history::{AgentSessionSummary, SessionListing};
// Re-export so Control (P3) can distinguish permission button kinds (workspace does not know acp_client directly).
pub use acp_client::PermissionKind as AgentPermissionKind;

/// Built-in one-shot template for an agent label (bridge for the workspace layer, which does not
/// depend on acp_client directly).
pub fn oneshot_template(label: &str) -> Option<&'static str> {
    acp_client::AgentKind::by_label(label).and_then(|kind| kind.capabilities().oneshot)
}

/// What a helper run (commit message, thread title, ⌘I, daily plan, summaries) uses: the shell
/// template plus the agent it belongs to and the model to run it with.
pub struct OneshotHelper {
    /// Display name of the agent whose CLI runs the helper (for tooltips).
    pub agent: String,
    /// Per-agent one-shot shell template (a user `oneshot_templates.<agent-id>` override wins over
    /// the built-in).
    pub template: String,
    /// Model the CLI should run with: the Chat composer's remembered model for this agent
    /// (`agent_config_defaults.<agent-id>.model` — the same memory the model pill writes).
    /// `None` = no model picked → the built-in templates pass no flag and the CLI's own default runs.
    pub model: Option<String>,
}

impl OneshotHelper {
    /// Model description for tooltips: the picked model id, or "the CLI's default model".
    pub fn model_label(&self) -> String {
        self.model
            .clone()
            .unwrap_or_else(|| i18n::t!("agent.oneshot_default_model"))
    }

    /// `(template, model)` pair for the `project` one-shot runners. They take the two explicitly
    /// because `project` sits below `agent_panel` and cannot know this struct.
    pub fn args(&self) -> (&str, Option<&str>) {
        (&self.template, self.model.as_deref())
    }
}

/// One-shot helper for the **default agent** (titles, summaries, branch names and other helpers).
/// `None` when no agent is enabled or the agent has no one-shot CLI; callers skip the feature quietly.
pub fn default_oneshot_template(cx: &App) -> Option<OneshotHelper> {
    default_oneshot_or_reason(cx).ok()
}

/// For helpers a human explicitly asks for (commit message, ⌘I, daily plan): the default agent's
/// one-shot helper, or the reason it cannot be used (no enabled agent / no template for that agent).
/// A user override from `oneshot_templates.<agent_id>` wins over the built-in template.
pub fn default_oneshot_or_reason(cx: &App) -> Result<OneshotHelper, String> {
    let Some(agent) = settings::default_agent(cx) else {
        return Err(i18n::t!("agent.err_no_agent_enabled"));
    };
    let settings = settings::get(cx);
    let template = if let Some(template) = settings.oneshot_templates.get(agent.id()) {
        template.clone()
    } else {
        agent
            .builtin()
            .and_then(|kind| kind.capabilities().oneshot)
            .map(str::to_string)
            .ok_or_else(|| i18n::t!("agent.oneshot_unsupported", "agent" => agent.label()))?
    };
    // The composer's model pill writes `agent_config_defaults.<agent-id>.model`; helpers run with
    // the same memory so a picked model does not drift between Chat and the helpers (no second
    // place to choose a model).
    let model = settings
        .agent_config_defaults
        .get(agent.id())
        .and_then(|memory| memory.get("model"))
        .cloned()
        .filter(|model| !model.trim().is_empty());
    Ok(OneshotHelper {
        agent: agent.label().to_string(),
        template,
        model,
    })
}
use editor_view::{ComposerEvent, EditorView};
use futures::channel::mpsc;
use futures::StreamExt;
use gpui::{
    actions, canvas, div, list, prelude::*, px, relative, svg, Animation, AnimationExt, AnyElement,
    App, Bounds, ClipboardItem, Context, Corners, CursorStyle, ElementId, Entity, ExternalPaths,
    FocusHandle, Focusable, FollowMode, FontWeight, GlobalElementId, HighlightStyle, Hsla,
    InspectorElementId, IntoElement, KeyDownEvent, LayoutId, ListAlignment, ListOffset, ListState,
    MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, RenderImage, ScrollHandle,
    SharedString, StyleRefinement, StyledText, TextLayout, Window,
};
use host::{Host, LocalHost};
use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::hash::{DefaultHasher, Hash as _, Hasher as _};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use theme_core::{claude_bullet, thread_color, Theme};
use ui::{rank_items, DraggedFile, Picker, PickerEvent, PickerItem, Tooltip};

actions!(
    agent,
    [
        SubmitPrompt,
        CloseActiveThread,
        FindInTranscript,
        CycleAgent,
        CycleAgentBackward,
        CycleVariant,
        CycleVariantBackward,
        CycleMode,
        AgentSelector,
        ModelSelector,
        VariantSelector,
        ResumeSession
    ]
);

const THREAD_TABS_HEIGHT: f32 = 30.0;
/// Keep transcript and composer body text from forming extremely long lines even in a full-width pane; only those bodies
/// are constrained to this width and centered. The bands (tab row, meta row, composer background) stay full-width.
/// Workbench: width of the work gutter (248px in demo B "Workbench").
const GUTTER_WIDTH: f32 = 248.0;
/// Workbench: height of the mascot placed in the band (fits within the 30px band). Embedded (Fleet) stays at 46px as before.
const BAND_MASCOT_HEIGHT: f32 = 26.0;
/// Workbench: auto-collapse the gutter when the panel is narrower than this (gutter + 600px of body text).
/// Below that, the centered body text would be squeezed (the boundary where the gutter disappears at demo B's narrow width).
const GUTTER_FOLD_BELOW: f32 = GUTTER_WIDTH + 600.0;
/// Height of the composer input. Can be resized within [MIN, MAX] by dragging the top-edge handle.
/// The default is about 3 lines (a fixed 68px, about 2 lines, was "too cramped and not resizable"; 104px, about 4 lines, was
/// "somewhat too tall" — history, 2026-08-26).
const COMPOSER_INPUT_DEFAULT: f32 = 86.0;
const COMPOSER_INPUT_MIN: f32 = 46.0;
const COMPOSER_INPUT_MAX: f32 = 420.0;
/// Slack added to the content height during auto-grow (so the last line's descender and caret are not clipped).
const COMPOSER_INPUT_GROW_SLACK: f32 = 8.0;
/// Character shown when a selector pill does not yet know its value (before connection or when unset).
/// It is a symbol rather than prose, so it is not placed in `locales`.
const SELECTOR_UNSET: &str = "—";

/// The agent panel itself (draws the entire right dock).
pub struct AgentPanel {
    threads: Vec<Thread>,
    active: usize,
    // Threads closed with ⌘W (restored with ⌘⇧T, bringing back the whole conversation history; newest at the end).
    closed_threads: Vec<ClosedThread>,
    theme: Theme,
    /// Destination (active project context). Updated by workspace via [`Self::set_destination`].
    dest_project: SharedString,
    dest_branch: Option<SharedString>,
    /// Launch cwd for the ACP agent (active project root). Sending is impossible without it.
    dest_cwd: Option<PathBuf>,
    /// Recipes for the destination (`.mycoder/recipes/*.md`, O16). Shown in `/` completion as `mycoder:<name>`.
    recipes: Vec<recipes::Recipe>,
    /// Last time recipes were read (so typing `/` does not hit the filesystem every time).
    recipes_read_at: Option<std::time::Instant>,
    dest_host: Arc<dyn Host>,
    /// "Location" part of the destination host's usage key (empty locally, display name on SSH, R08). Rendering must not call Host,
    /// so cache it when the destination changes.
    dest_host_label: SharedString,
    composer: Entity<EditorView>,
    /// Mascot with a fixed layout. Separates its frame clock and paint invalidation from the parent transcript.
    mascot: Entity<MascotView>,
    /// Main braille spinner. Separates its 10fps clock and invalidation from the parent AgentPanel.
    composer_spinner: Entity<BrailleSpinnerView>,
    transcript_spinner: Entity<BrailleSpinnerView>,
    /// Number of characters typed so far in the trailing body while running (typewriter effect). Like Zed's Markdown.selection,
    /// generated text is drawn through the normal selectable path (`push_selectable`), and this reveal extends only the visible tail.
    /// With no separate view, generated text uses the same selection mechanism as past text (unified 2026-08-26).
    live_reveal: usize,
    /// Identity of the stream currently being typed (thread.id + entry index + kind). On change, restart reveal.
    live_key: Option<SharedString>,
    /// Whether the typewriter's 40ms clock is running (prevents duplicate starts). Returns to false when caught up.
    live_ticker: bool,
    /// Last time the running trailing body was rendered. When hidden, complete reveal immediately (abort the animation).
    live_rendered_at: Option<std::time::Instant>,
    /// Thread-name modal (target index, input). Opened by double-click; uses IME-correct EditorView::plain (#4).
    renaming: Option<(usize, Entity<EditorView>)>,
    /// Transcript scroll (M13 UX: scroll back with the wheel; during streaming, follow only when at the bottom).
    transcript_list: ListState,
    /// Auto-hiding scrollbar for the transcript (follows wheel and PageUp/Down movement).
    transcript_scrollbar: ui::ScrollbarState,
    /// Whether the pointer is over the List view (switches the target of PageUp / ⌃↑ etc. from the transcript).
    thread_list_hovered: bool,
    /// Font sizes applied from settings (sent messages, AI response bodies).
    transcript_font_sizes: (f32, f32),
    /// Index of the most recently laid-out viewport-top item ([`Self::transcript_top_item`]).
    transcript_top_item_seen: Cell<usize>,
    /// Transcript-only focus. Keeps ⌘A / ⌘C after dragging output independent of the composer's selection
    /// (output is read-only, so it is not a text input target).
    transcript_focus: FocusHandle,
    /// Horizontal scroll of the thread tab row (tabs are not compressed as they grow; vertical wheel is mapped to horizontal).
    tabs_scroll: ScrollHandle,
    /// Workbench: all-threads drawer (☰). When tabs overflow, do not grow the band height; list them here instead
    /// (successor to the old List view; rows have the same actions as tabs, spec "fused header band").
    drawer_open: bool,
    /// Workbench: whether the work gutter (Todos / Queued / Goal / Threads / Context) is open (◫ toggle).
    /// In a narrow pane, auto-collapse below [`GUTTER_FOLD_BELOW`] (spec "work side gutter").
    gutter_open: bool,
    /// Workbench: open/closed state of each gutter section (all open by default; click the heading to collapse).
    gutter_todos_open: bool,
    gutter_queued_open: bool,
    gutter_goal_open: bool,
    gutter_threads_open: bool,
    gutter_context_open: bool,
    /// Workbench: measured panel width (received in prepaint, used for gutter auto-collapse).
    /// 0 = not measured yet (no gutter drawn that frame).
    pane_width: f32,
    /// Embedded in a Fleet work pane (i.e. do not draw our own thread tab row).
    /// On a surface with three columns, it would duplicate the work pane's tab row and eat content height, so
    /// thread switching is left to the work tree on the left and the pane tabs (UI-SPEC §6.1).
    embedded: bool,
    prompt_context: std::collections::HashMap<String, String>,
    /// Vertical scroll of the List view (scroll within the list when there are many threads).
    thread_list_scroll: ScrollHandle,
    /// Auto-hiding scrollbar of the List view.
    thread_list_scrollbar: ui::ScrollbarState,
    /// Selectable transcript regions (cleared then pushed in render; read by mouse events).
    transcript_regions: Rc<RefCell<Vec<SelectableRegion>>>,
    /// The transcript item currently being drawn and the sequence number for the next region within it (the [`RegionId`] generator).
    /// `list` does not promise the order or number of times entries are drawn, so identity uses this id, not registration order.
    transcript_region_cursor: Cell<RegionId>,
    /// Transcript drag selection (None = no selection). Copy with ⌘C, clear with Esc or an outside click.
    transcript_selection: Option<TranscriptSelection>,
    /// Latest pointer position during a drag selection (read by auto-scroll when dragging outside the view).
    transcript_drag_position: Option<gpui::Point<gpui::Pixels>>,
    /// Whether the transcript drag auto-scroll tick is running (prevents double spawn).
    transcript_autoscroll_running: bool,
    /// tree-sitter results for ACP code fences/file output. Avoids reparsing on every render.
    syntax_cache: Rc<RefCell<SyntaxHighlightCache>>,
    /// CommonMark parse result of agent bodies. Not reparsed when the mascot or clock redraws.
    markdown_cache: Rc<RefCell<MarkdownBlockCache>>,
    /// `StyledText` for unselected bodies (including the shaped/wrapped TextLayout).
    styled_text_cache: Rc<RefCell<StyledTextEntityCache>>,
    /// Block body → resolved links (avoids rescanning on every render).
    link_cache: Rc<RefCell<TranscriptLinkCache>>,
    /// Token → destination (`None` = not linkified). Cleared when the destination project changes.
    link_resolutions: Rc<RefCell<HashMap<String, Option<PathBuf>>>>,
    /// Link currently under the pointer (held only to change the cursor to a pointing hand).
    hovered_link: Option<(RegionId, Range<usize>)>,
    /// Whether the press was on a link (if the selection is still empty on mouse-up, open it, coexisting with drag selection).
    pressed_link: Option<(RegionId, Range<usize>)>,
    /// Open menu among the composer's bottom selector pills (None = closed).
    open_menu: Option<Selector>,
    /// While a selector menu is open: the typed filter (lowercased) and the highlighted row index
    /// **into the filtered list** (type-to-filter; the keystroke interceptor owns the keys).
    selector_filter: Option<(String, usize)>,
    /// The keystroke interceptor that feeds [`Self::on_selector_menu_key`]; registered while a
    /// selector menu is open (None = closed), so Enter/arrows/letters reach the menu, not the composer.
    _selector_keys: Option<gpui::Subscription>,
    /// Keyboard focus of the pending approval card (P3): one focus target plus the selected
    /// option. Reset to Reject on every new request, so a stray Enter cannot approve.
    approval_focus: ApprovalFocus,
    /// Right-click menu of a thread tab (or list row) (O15, None = closed).
    thread_menu: Option<history::ThreadMenu>,
    /// Right-click menu of a transcript link (None = closed).
    link_menu: Option<link_menu::LinkMenu>,
    /// Add-context candidates (project-relative file paths, provided by workspace).
    context_files: Vec<SharedString>,
    /// File picker for ＋context (the same `ui::Picker` as ⌘P; Some only while open).
    /// No homegrown search field/window; input, filtering, key handling, and appearance are delegated to Picker.
    context_picker: Option<Entity<Picker>>,
    context_picker_input: Option<Entity<EditorView>>,
    _context_picker_subscriptions: Vec<gpui::Subscription>,
    /// Overrides for names shown on attachment chips (attachment path → name).
    /// such as "◎ button#start". Otherwise use the `context_chip_label` name.
    context_labels: HashMap<SharedString, SharedString>,
    /// Current Enter-to-send setting (shown in the send hint and toggle state; also reflected in the composer).
    submit_on_enter: bool,
    /// Whether the token count-up interpolation task is running (prevents duplicate starts; returns false when caught up, idle 0%).
    /// Local persistence DB (M12-1; provided by workspace at startup; None = run without persistence).
    storage: Option<storage::Storage>,
    /// Serialized background writes for `storage` (None in tests and other non-UI contexts,
    /// where writes stay synchronous).
    persist_queue: Option<persist::PersistQueue>,
    /// In Fleet, the stable ID that assigns a thread/AgentRun to a TaskSpace. Separate from the display name and rail order.
    storage_scope: Option<String>,
    /// Post-turn checkpoint cards by checkpoint id (lazily loaded file rows, kept/review flags).
    checkpoint_cards: HashMap<i64, CheckpointCard>,
    token_ticker: bool,
    /// Whether the mascot is doing its celebratory gesture after the latest success (returns to false after a few seconds). Generation numbers invalidate old timers.
    celebrating: bool,
    celebrate_gen: u32,
    /// Last time the parent panel was drawn into the View tree. Stops body and 1Hz clock work for hidden TaskSpaces.
    /// Thread id currently treated as "seen" (cleared when it leaves the screen).
    viewed_thread: Option<String>,
    /// Thread id waiting to be marked "seen".
    view_pending: Option<String>,
    last_rendered_at: Option<std::time::Instant>,
    /// 1Hz clock that updates only elapsed seconds and the approval-wait stage. Independent of the mascot/body high-frequency clocks.
    second_ticker: bool,
    /// Collapsed Thinking blocks the user expanded (thread.id, entry index). The last block while running is always expanded.
    expanded_thoughts: std::collections::HashSet<(String, usize)>,
    /// Expanded tool results (⎿). Collapsed by default so reading long code does not scroll the transcript away
    /// (like `expanded_thoughts`, keep `(thread.id, entry index)` in an external set so Entries stay lightweight).
    expanded_steps: std::collections::HashSet<(String, usize)>,
    /// Expanded code blocks inside AI responses (`(thread.id, entry index, block index)`). Collapsed by default.
    /// An entry can contain multiple code blocks, so the key includes the block index.
    expanded_code: std::collections::HashSet<(String, usize, usize)>,
    /// Expanded tool arguments (the ⏺ argument line). Collapsed by default so long/multi-line commands do not
    /// scroll the transcript away (same `(thread.id, entry index)` key as `expanded_steps`).
    expanded_args: std::collections::HashSet<(String, usize)>,
    /// Opened subagent steps (under a parent Step, O17). Collapsed by default, showing only "N steps, latest step" on the parent's row.
    expanded_subagents: std::collections::HashSet<(String, usize)>,
    /// Expanded user input (long User entries). Collapsed by default ([`user_entry_foldable`]).
    /// Uses the same `(thread.id, entry index)` key so Entries stay lightweight.
    expanded_inputs: std::collections::HashSet<(String, usize)>,
    /// Whether this panel's window is active (updated in render; GPUI redraws on activation changes so this follows).
    /// Gates animations and live reveal while the user is actually looking at the window.
    window_active: bool,
    /// Composer input height (px). Changed within [MIN, MAX] by dragging the top-edge handle.
    composer_height: f32,
    /// Whether the composer input is being resized via the top-edge drag (read by root's on_mouse_move).
    resizing_composer: bool,
    /// Mouse Y and height at resize start (the baseline for drag delta).
    composer_resize_start_y: f32,
    composer_resize_start_height: f32,
    /// Advertisement stock ([`AgentAdvertisement`], keyed by [`StockKey`]). For tabs whose session is not open yet,
    /// pills get choices and display names from this stock under the same key.
    catalog: HashMap<StockKey, AgentAdvertisement>,
    /// Per-agent stock items that do not change with connection or login (slash commands, conversation titles).
    harness_stock: HashMap<SharedString, HarnessStock>,
    /// Last checked login fingerprint (per usage key). Cached so rendering does not touch files
    /// (rechecked when launching a session, opening a pill menu, or changing settings).
    login_fingerprints: HashMap<usage::UsageKey, u64>,
    /// Prewarm generation. When switching tabs rapidly, only the last reservation survives.
    prewarm_gen: u32,
    /// Thread ids for which prewarm was attempted at this destination. No retries even on failure (one attempt per thread).
    prewarmed: std::collections::HashSet<String>,
    /// Threads woken up because the user started typing ([`Self::wake_agent_for_typing`]). Removed each time they are stopped.
    typing_woken: std::collections::HashSet<String>,
    /// Thread ids holding a prewarmed session (oldest first). When exceeding [`MAX_IDLE_PREWARMED_SESSIONS`],
    /// retire the oldest unused ones first.
    prewarm_order: Vec<String>,
    /// Whether prewarming is allowed in this panel. Fleet Task cells are **false** — simply displaying N of them must not
    /// launch N agent processes (they start one on send instead).
    prewarm_allowed: bool,
    /// Whether a human is viewing this panel (distributed by Workspace via [`Self::set_on_screen`]). Since there is one panel
    /// per project, prewarming hidden panels would launch one process per rail slot.
    prewarm_on_screen: bool,
    /// Whether this is a Chat-mode panel (`chat.rs`). All threads are chats, and cwd is a per-chat folder.
    chat_mode: bool,
    /// List of chats (unopened chats have only a DB row). Rebuilt at change boundaries.
    chat_rows: Vec<chat::ChatRow>,
    /// Filter word for the list (full-text search over title + body).
    chat_search: String,
    /// Last rows loaded from the DB for the chat list; filtering and sorting are in memory.
    chat_thread_records: Vec<storage::ThreadChatRecord>,
    chat_stored_threads: Vec<thread::StoredThreadRow>,
    /// Full-text hits for the current chat search (loaded together with the list).
    chat_search_hits: Vec<(String, String)>,
    /// Generation of the latest background list load (a stale result is discarded).
    chat_load_gen: u64,
    /// Artifacts of the currently viewed chat (newest first). Reloaded at the same boundaries as the list, not on every render.
    chat_artifacts: Vec<PathBuf>,
    /// Search within the transcript (⌘F, `search.rs`). `None` = closed.
    transcript_search: Option<search::TranscriptSearch>,
    /// Cache of whether a `▣ Preview` chip may be shown (path → exists). Does not stat on every render.
    preview_exists: RefCell<HashMap<String, bool>>,
    /// Thread ids waiting for/running our own naming ([`Self::maybe_auto_name`]).
    /// Prevents stacking naming child processes on the same thread when turns end repeatedly.
    auto_naming: std::collections::HashSet<String>,
    /// Composer `/` completion (O2). Observes composer changes and re-reads the state.
    slash: SlashCompletion,
    /// Composer `@` mention completion. Like `/` completion, re-read on composer changes.
    mention: MentionCompletion,
    /// Whether the composer body is a `!` command (shell mode, #37). While set, show a hint below the composer.
    /// Like `/` completion, re-read on composer changes.
    shell_input: bool,
    /// Subscription that stops `!` commands on shutdown (removed with the panel).
    _stop_shell_on_quit: gpui::Subscription,
}

impl gpui::EventEmitter<PanelEvent> for AgentPanel {}

impl Focusable for AgentPanel {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.composer.read(cx).focus_handle(cx)
    }
}

impl Render for AgentPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme.clone();
        // Animate the mascot only when the window is active (this app is being viewed).
        // On switching to inactive, GPUI redraws via on_active_status_change→refresh, so it switches to still automatically.
        let active = window.is_window_active();
        let was_visible = self.is_visibly_active();
        self.window_active = active; // animations and live reveal follow window activation
        self.last_rendered_at = Some(std::time::Instant::now());
        self.note_thread_on_screen(was_visible, cx);
        // A draw with an undetermined top item (right after jumping to the tail) uses the previous value. This draw's prepaint
        // determines the real value, so settle the pinned-prompt / "previous instruction" visibility on the next frame.
        if self.transcript_top_item_pending() {
            cx.on_next_frame(window, |_, _, cx| cx.notify());
        }
        // Show `/` completion only when the composer has focus (key interception also only via the composer).
        let composer_focused = self.composer.read(cx).focus_handle(cx).is_focused(window);
        let caret_blink_enabled = !self.active_thread_running();
        self.composer.update(cx, |composer, cx| {
            composer.set_caret_blink_enabled(caret_blink_enabled, cx);
        });
        if active && self.active_thread_running() {
            self.ensure_second_ticker(cx);
        }
        // Mascot and spinner state does not depend on the layout branch (fused band / embedded old meta row),
        // so update it all at the start of render.
        let color = self.active_color();
        self.transcript_spinner
            .update(cx, |spinner, cx| spinner.set_color(color, cx));
        self.composer_spinner
            .update(cx, |spinner, cx| spinner.set_color(color, cx));
        let motion = self.current_mascot_motion();
        let mascot_height = if self.embedded {
            46.
        } else {
            BAND_MASCOT_HEIGHT
        };
        self.mascot.update(cx, |mascot, cx| {
            mascot.set_height(mascot_height, cx);
            mascot.set_state(motion, active, cx);
        });
        let root = div()
            .relative() // anchor for absolute positioning of the model menu
            .flex()
            .flex_col()
            .size_full() // width is determined by workspace's variable dock container
            .min_w_0()
            .bg(theme.bg0)
            .text_color(theme.fg0)
            // Key bindings when Agent has focus (matches the keymap's "AgentPanel" context). ⌘W = close thread.
            .key_context("AgentPanel")
            .on_action(cx.listener(Self::on_submit))
            .on_action(cx.listener(Self::open_transcript_search))
            .on_action(cx.listener(Self::on_close_thread))
            // Shift+Tab = next agent, ⌃⇧T (non-mac) = next variant, ⌃X M/A/T = model/agent/variant
            // menus, ⌃X P = next permission mode, ⌃X R = resume, ⌃X F = find, ⌃X N = new thread
            // (opencode CLI conventions; work with the composer focused and when the panel is selected).
            .on_action(cx.listener(|this, _: &CycleAgent, _, cx| this.cycle_agent(cx)))
            .on_action(
                cx.listener(|this, _: &CycleAgentBackward, _, cx| this.cycle_agent_backward(cx)),
            )
            .on_action(cx.listener(|this, _: &CycleVariant, _, cx| this.cycle_variant(cx)))
            .on_action(
                cx.listener(|this, _: &CycleVariantBackward, _, cx| {
                    this.cycle_variant_backward(cx)
                }),
            )
            .on_action(cx.listener(|this, _: &CycleMode, _, cx| this.cycle_mode(cx)))
            .on_action(cx.listener(|this, _: &AgentSelector, window, cx| {
                this.toggle_selector_menu_from_key(Selector::Agent, window, cx)
            }))
            .on_action(cx.listener(|this, _: &ModelSelector, window, cx| {
                this.toggle_selector_menu_from_key(Selector::Model, window, cx)
            }))
            .on_action(cx.listener(|this, _: &VariantSelector, window, cx| {
                this.toggle_selector_menu_from_key(Selector::Effort, window, cx)
            }))
            .on_action(cx.listener(|this, _: &ResumeSession, _, cx| {
                let active = this.active;
                this.resume_session(active, cx)
            }))
            // ⌘A while the transcript has focus. When the composer has focus, EditorView consumes it first.
            .on_action(cx.listener(Self::on_select_all_transcript))
            // ⌘C for transcript selection (root receives Copy yielded by an empty composer selection, M13).
            .on_action(cx.listener(Self::on_copy_selection))
            // Esc = clear transcript selection / interrupt if running.
            .on_key_down(cx.listener(Self::on_panel_key_down))
            // Clicking anywhere in the Agent area focuses the composer (so ⌘W affects the thread).
            // Pick this up on the bubble after children (tabs/buttons) have handled it. No-op if already focused.
            // Workbench: close the drawer here if open (outside click = close; clicks inside the drawer
            // stop propagation, so only row switches explicitly close it).
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    if this.drawer_open {
                        this.drawer_open = false;
                    }
                    this.focus_composer(window, cx);
                }),
            )
            // Drag the composer's top-edge handle (root catches move/up and follows beyond the frame).
            .on_mouse_move(cx.listener(Self::on_composer_resize_move))
            // Transcript drag selection is also handled at root (extend the selection even over the composer,
            // and start auto-scroll when outside the view).
            .on_mouse_move(cx.listener(Self::on_transcript_mouse_move))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::on_composer_resize_end))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::on_composer_resize_end));
        // Key scrolling (PageUp / PageDown, ⌃↑ / ⌃↓, Home / End). The composer keeps focus,
        // so "which surface to scroll" is decided by what is under the pointer (thread list if over the drawer,
        // otherwise the transcript).
        let root = ui::on_scroll_actions(root, cx, Self::scroll_key_target);
        // Workbench: measure the panel width (this surface's children = full-width band/body). Used for gutter auto-collapse.
        // Carry the value received in prepaint and notify only on change (so there is no redraw loop).
        let panel = cx.weak_entity();
        let root = root.on_children_prepainted(move |children, _window, cx| {
            let Some(bounds) = children.first() else {
                return;
            };
            let width: f32 = bounds.size.width.into();
            let _ = panel.update(cx, |panel, cx| {
                if panel.pane_width != width {
                    panel.pane_width = width;
                    cx.notify();
                }
            });
        });
        // ── Workbench body ──
        // Band (fused header) → body row (center column + work gutter) → drawer (absolutely positioned under the band,
        // so drawn last). Embedded mode (Fleet work pane) shows the old meta row instead of the band and omits the gutter
        // (the pane's tab row holds the threads and the column is narrow, UI-SPEC §6.1).
        let band = (!self.embedded).then(|| self.render_header_band(cx));
        let drawer = (self.drawer_open && !self.embedded).then(|| self.render_drawer(window, cx));
        let body = if self.embedded {
            div()
                .flex()
                .flex_col()
                .flex_1()
                .min_h_0()
                .min_w_0()
                .child(self.render_meta(active, cx))
                .child(self.render_center_column(window, composer_focused, cx))
        } else {
            let gutter_visible = self.gutter_open && self.pane_width >= GUTTER_FOLD_BELOW;
            let gutter = gutter_visible.then(|| self.render_gutter(cx));
            div()
                .flex()
                .flex_1()
                .min_h_0()
                .min_w_0()
                .child(self.render_center_column(window, composer_focused, cx))
                .children(gutter)
        };
        root.child(
            div()
                .id("workbench")
                .relative()
                .flex()
                .flex_col()
                .size_full()
                .min_w_0()
                .children(band)
                .child(body)
                .children(drawer),
        )
        // ＋context: overlay the same Picker as ⌘P modally (search, filtering, and selection are delegated to Picker).
        .when(self.context_picker.is_some(), |element| {
            match (
                self.context_picker.clone(),
                self.context_picker_input.clone(),
            ) {
                (Some(picker), Some(input)) => {
                    element.child(self.render_context_picker_overlay(&picker, &input, cx))
                }
                _ => element,
            }
        })
        // Overlay a separate input surface, independent of the narrow tab row, last, so IME, buttons, and Esc are always visible.
        .children(self.render_rename_dialog(cx))
        // Thread right-click menu (drawn on top at window coordinates, O15).
        .children(self.render_thread_menu(cx))
        // Transcript link right-click menu (also on top).
        .children(self.render_link_menu(cx))
    }
}

impl AgentPanel {
    /// Workbench center column: pinned-prompt band → transcript (+ message rail and jump buttons) →
    /// cards demanding an answer (approval, etc., always just above the composer) → composer.
    /// Queued / Goal / Todos moved to the gutter, so they are no longer stacked here (spec "work side
    /// gutter" = cards stay docked above the composer).
    fn render_center_column(
        &mut self,
        window: &mut Window,
        composer_focused: bool,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        // Pin the current question (latest user utterance) at the top (never lose it in a long answer; fills top whitespace).
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .children(self.render_pinned_prompt(cx))
            // Put the transcript in a relative container and float "Go to latest" at the bottom-right (outside the scroll surface =
            // fixed at the viewport's bottom-right, not scrolling with the content).
            .child(
                div()
                    .relative()
                    .flex_1()
                    .flex()
                    .flex_col()
                    .min_h_0()
                    .child(self.render_transcript(window, cx))
                    .children(self.render_message_rail(cx))
                    .children(self.render_jump_to_previous_user(cx))
                    .children(self.render_jump_to_latest(cx)),
            )
            // Pending permission request (if any, always shown just above the composer). A question is not
            // docked here: it is a transcript turn (`question/`), so the conversation keeps it.
            .children(self.render_auth_card(cx))
            .children(self.render_permission_card(window, cx))
            // Reason an agent exited immediately after launch (tail of stderr, screen only).
            .children(self.render_exit_card(cx))
            // Session-disconnected banner (with resume button) / resume note.
            .children(self.render_session_banner(cx))
            .child(self.render_composer(composer_focused, cx))
            .into_any_element()
    }

    /// Focus handle of the approval card, so the window (or a test) can focus it (P3).
    pub(crate) fn approval_focus_handle(&self) -> &FocusHandle {
        self.approval_focus.handle()
    }

    /// Option index the approval card's keyboard selection is on
    /// (None = no pending request, or the agent offered no Reject option).
    pub(crate) fn approval_selected(&self) -> Option<usize> {
        self.approval_focus.selected()
    }
}

// ── Free functions ──

#[cfg(test)]
mod resolver_tests {
    use super::*;

    /// Helpers run with the model the Chat composer's pill remembered for the default agent
    /// (`agent_config_defaults.<agent-id>.model`) — one memory, so a picked model does not drift
    /// between Chat and the helper CLIs.
    #[gpui::test]
    fn oneshot_helper_runs_with_the_chat_pill_model(cx: &mut gpui::TestAppContext) {
        let path =
            std::env::temp_dir().join(format!("mycoder-oneshot-model-{}.json", std::process::id()));
        std::fs::write(
            &path,
            r#"{"agent_prewarm":false,"default_agent":"OpenCode","enabled_agents":["opencode"],"agent_config_defaults":{"opencode":{"model":"opus"}}}"#,
        )
        .expect("seed settings");
        cx.update(|cx| settings::init(Some(path.clone()), None, cx));
        let helper = cx
            .update(|cx| default_oneshot_or_reason(cx))
            .expect("OpenCode has a built-in helper");
        assert_eq!(helper.model.as_deref(), Some("opus"));
        let _ = std::fs::remove_file(&path);
    }
}
