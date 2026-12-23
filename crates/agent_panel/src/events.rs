use super::*;

/// Notification events for workspace (toasts, colored links, statusbar dots, M12-4/5).
#[derive(Debug, Clone)]
pub enum PanelEvent {
    /// A human viewed the thread (visible and window in front). Marks notification history read and dismisses OS
    /// notifications. `cleared` = an unread mark disappeared (redraw badges and counts).
    ThreadViewed {
        thread_id: SharedString,
        cleared: bool,
    },
    HumanSend {
        thread: SharedString,
        text: String,
    },
    /// A seat thread detected a rule violation (an edit made without asking permission) and stopped the turn (FLEET §5.8-4).
    SeatViolation {
        thread: SharedString,
        tool: SharedString,
    },
    /// Just before sending a prompt to the ACP session. The `working` starting point of the Fleet Task lifecycle.
    TurnStarted {
        thread: SharedString,
        color: Hsla,
    },
    /// Turn finished (summary = touched file count and elapsed seconds; digest = tail of the last message, P1).
    /// `thread_id` is the thread's persistent id (key for replacing OS notifications and the destination when clicked, O12).
    TurnEnded {
        thread: SharedString,
        thread_id: SharedString,
        color: Hsla,
        summary: SharedString,
        digest: Option<SharedString>,
        /// How the turn ended (O12). Distinguishes wording for OS notifications and in-window toasts; the Captain records
        /// a decision only for `Completed` and advances the ledger's read position (FLEET §5.3, re-delivering the same event if interrupted midway).
        /// Normal / interrupted / failed are all represented by this one field (no separate completion boolean).
        outcome: TurnOutcome,
        /// Muted per agent (P2): workspace shows no toast (but still includes it in the news feed).
        muted: bool,
    },
    TurnFailed {
        thread: SharedString,
        thread_id: SharedString,
        color: Hsla,
        message: SharedString,
        muted: bool,
    },
    /// Stopped waiting for permission (so it is noticeable even in a background window). `title` = what permission is needed (digest material, P1).
    /// `thread_index` = index of the thread within this panel (used to jump to the tab when the bottom-right toast is clicked).
    PermissionWaiting {
        thread: SharedString,
        thread_id: SharedString,
        thread_index: usize,
        color: Hsla,
        title: SharedString,
        muted: bool,
    },
    /// Stopped on a question with choices (Elicitation, O12). Notified the same way as a pending permission
    /// (previously it only made a sound and appeared in none of the toast, statusbar waiting indicator, Action Required, or badge).
    /// `message` = the question text.
    QuestionWaiting {
        thread: SharedString,
        thread_id: SharedString,
        thread_index: usize,
        color: Hsla,
        message: SharedString,
        muted: bool,
    },
    /// A Tier 2 ✳ one-line summary was generated (P4). workspace caches it in task_events and
    /// kicks the Control summary debounce. **No state is carried** (text only; state flows separately in the facts layer).
    SummaryReady {
        thread: SharedString,
        tier2: SharedString,
    },
    /// The AI named the thread after the first turn (#6). If the Task name is still a placeholder,
    /// workspace carries it over to the Task name as well (2026-07-24, task naming).
    ThreadAutoNamed {
        name: SharedString,
    },
    /// A path link in the transcript was clicked (M12-17). Pass line/column through **1-based**
    /// (converting to 0-based and deciding "open in editor vs OS default" are workspace's responsibility).
    OpenPathRequest {
        path: PathBuf,
        line: Option<u32>,
        column: Option<u32>,
    },
    /// A URL in the transcript was clicked (opens in the OS default browser).
    OpenUrlRequest {
        url: SharedString,
    },
    /// An agent edit was approved (for colored links, M12-4).
    FilesTouched {
        files: Vec<std::path::PathBuf>,
        color: Hsla,
    },
    /// "Open in editor" on the approval card (turning it into a full diff review, M12-6).
    OpenDiffRequest {
        title: String,
        old_text: String,
        new_text: String,
    },
    /// Open thread history (history button in the header, #5. Needs a window, so workspace consumes this as pending).
    OpenHistoryRequest,
    /// Toggle full-screen AI panel (header ⤢, 2026-07-27).
    /// The panel does not own layout, so defer the decision to workspace (preserving dependency direction).
    ToggleFullScreenRequest,
    /// Open a file **in preview** (tool card's `▣ Preview`, artifact list).
    OpenPreviewRequest {
        path: PathBuf,
    },
    /// The chat list changed (Chat mode; workspace's left column redraws).
    ChatRowsChanged,
    /// Panel settings (Enter-to-send toggle, pill stickiness, tab display) could not be saved to settings.json
    /// (e.g. unreadable during manual editing; the writer did not touch the file). workspace shows the toast.
    SettingsSaveFailed {
        message: SharedString,
    },
    /// A selector changed via a **blind keyboard cycle** (Shift+Tab / ⌃⇧T …): a one-line HUD toast
    /// ("Agent → Codex") so the result is visible without looking at the pill. `selector` is the
    /// kind ("agent" / "variant" / "mode"), `label` the display name now active.
    SelectorChanged {
        selector: SharedString,
        label: SharedString,
    },
}

/// How a turn ended (`PanelEvent::TurnEnded`, O12). Distinguishes OS notification wording.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TurnOutcome {
    /// Ran to completion.
    Completed,
    /// Stopped by rejection or cancellation.
    Interrupted,
    /// Stopped by an error.
    Failed,
}

/// Agent thread state (the five herdr states mapped to mycoder's style, #). **Hue is not used for state**
/// (UI-SPEC §1.3 "color = identity"). Dots/beacons always use the thread identity color; state is shown by shape (ring/glyph).
/// Rollups (footer, rail, ⌘O) collapse by this priority: Blocked > Working > Done > Idle.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThreadActivity {
    /// Idle (has a session, no turn).
    Idle,
    /// Working (streaming).
    Working,
    /// Blocked waiting for approval/input (ACP actually blocks the turn).
    Blocked,
    /// Last turn completed and unconfirmed (a latch that persists until viewed). `interrupted` = ended by rejection/cancellation.
    Done { interrupted: bool },
}

impl ThreadActivity {
    /// Rollup priority (higher means more attention needed). Blocked > Working > Done > Idle.
    pub fn urgency(self) -> u8 {
        match self {
            ThreadActivity::Idle => 0,
            ThreadActivity::Done { .. } => 1,
            ThreadActivity::Working => 2,
            ThreadActivity::Blocked => 3,
        }
    }

    /// Whether the state is worth surfacing ambiently (Idle is not shown anywhere, kept quiet).
    pub fn is_signal(self) -> bool {
        self.urgency() > 0
    }
}

/// Cross-window "thread state" ledger: worktree root → (thread name, color, state).
/// The ⌘O dashboard, footer rollup, and rail dots read "what is happening where" from it (M12-12, #).
/// Multiple ACPs can share a root, so it aggregates state from each panel.
#[derive(Default)]
pub struct RunningRegistry(
    pub HashMap<std::path::PathBuf, Vec<(SharedString, Hsla, ThreadActivity)>>,
    pub(crate)  HashMap<
        gpui::EntityId,
        (
            std::path::PathBuf,
            Vec<(SharedString, Hsla, ThreadActivity)>,
        ),
    >,
);

impl gpui::Global for RunningRegistry {}

impl RunningRegistry {
    pub(crate) fn rebuild(&mut self) {
        self.0.clear();
        for (root, rows) in self.1.values() {
            self.0
                .entry(root.clone())
                .or_default()
                .extend(rows.iter().cloned());
        }
    }
}

/// Process-wide stock of agent advertisements and checked login fingerprints.
///
/// Advertisements are properties of an agent + connection + login, not of a conversation, so a
/// session opened in one panel must be able to unlock the pills in every other panel and project.
/// Keeping this per panel made newly created tabs/projects show locked model/mode pills until they
/// opened a session of their own (and Chat, which never prewarms, until the first send).
#[derive(Default)]
pub(crate) struct AgentStock {
    pub(crate) catalog: HashMap<StockKey, AgentAdvertisement>,
    pub(crate) harness: HashMap<SharedString, HarnessStock>,
    pub(crate) logins: HashMap<usage::UsageKey, u64>,
}

impl gpui::Global for AgentStock {}

/// Stock of choices advertised by an agent (models, thinking effort, permission modes).
///
/// Advertisements are **thread-independent** (launching the same `claude-agent-acp` with the same connection and login
/// returns the same list regardless of which session asks). So once received, reuse it within the panel — even tabs with no session yet
/// show the pill with a display name that can be **clicked to select** (the chosen value goes into sticky and is passed to the next session
/// via [`acp_client::SessionPreferences`]). The point is to hold only "what that agent actually advertised", not fabrications.
/// The key is [`StockKey`]: changing the connection or login changes the model list, so lists from a different connection or
/// login are not shown (issue #38 H3).
#[derive(Default, Clone)]
pub(crate) struct AgentAdvertisement {
    pub(crate) configs: Vec<ConfigOption>,
    pub(crate) modes: Vec<(SharedString, SharedString)>,
}

/// Key for advertised stock (issue #38 H3): the usage key (agent, where it runs, where credentials live,
/// a fingerprint of auth-related env vars, connection) plus a login fingerprint (login and config files, the `.claude.json` account).
/// Determined when a session is launched and stored on the thread ([`Thread::stock_key`]); that session's advertisements are recorded under this key.
/// A tab with no session yet uses the key it would get if launched with the current settings ([`AgentPanel::prospective_stock_key`]).
/// The executable version is not part of the key (it cannot be known before launching; if it changes, the next session's
/// advertisements replace the old ones).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct StockKey {
    pub(crate) usage: usage::UsageKey,
    /// [`acp_client::connections::login_fingerprint`] (local only; 0 on an SSH host).
    pub(crate) login: u64,
}

/// Per-agent stock items that do not change with connection or login (held by display name).
#[derive(Default, Clone)]
pub(crate) struct HarnessStock {
    /// List of slash commands (O2). Used for `/` completion in tabs whose session is not open yet.
    /// Threads in the same panel share the destination (cwd), so for the same agent the list is nearly identical.
    pub(crate) commands: Vec<acp_client::SlashCommand>,
    /// This agent sends its own conversation title (we have received `TitleChanged` at least once).
    /// If set, do not run mycoder's own naming (`claude -p` etc.) (O2).
    pub(crate) sends_titles: bool,
}

/// Delay before performing session prewarm. When switching tabs in quick succession,
/// this is the window that avoids **starting agent processes for tabs merely passed through**.
pub(crate) const PREWARM_DELAY: std::time::Duration = std::time::Duration::from_millis(500);

/// How many prewarmed sessions that have **never been used** to hold at once.
///
/// Measured (2026-11-04, author's environment, `footprint`): even with no prompt sent, one session is **about 390MB** (claude 208 + adapter 65 +
/// 115 per MCP server). So the more "merely viewed" tabs accumulate, the more waste piles up. The limit is two because
/// that is the smallest number that avoids restarting when switching A→B→A. Beyond it, retire the oldest first
/// (even after retirement, pill choices keep coming from stock ([`AgentAdvertisement`]), so the UI looks unchanged).
pub(crate) const MAX_IDLE_PREWARMED_SESSIONS: usize = 2;

/// One thread row in the herd sidebar (state list, M14). A richer version of `beacons()` that also returns the agent type
/// and token count. **Hue conveys identity (`color`), state is `activity` (shape and motion)** (UI-SPEC §1.3/§11).
pub struct AgentStatus {
    /// The thread's persistent id (same key as notifications).
    pub thread_id: SharedString,
    /// Whether the turn just ended (flash once at the moment of completion).
    pub just_finished: bool,
    pub name: SharedString,
    pub color: Hsla,
    pub activity: ThreadActivity,
    /// Label of the ACP agent it speaks with (icon looked up via `agent_badge`; default "OpenCode").
    pub agent: SharedString,
    pub tokens_used: u32,
    pub tokens_max: u32,
    /// Thread start time (unix ms). Shown as "when it started" in herd rows/formation cells (M14).
    pub created_at_ms: i64,
    /// Last time the user typed (unix ms; None if there has been no input).
    pub last_input_at_ms: Option<i64>,
    /// Verbatim text of the last thing the human asked (`Thread::last_prompt`). **No ✳ prefix** (a human utterance).
    pub last_prompt: Option<SharedString>,
    /// Transition snapshot (Tier 1, deterministic, FLEET-CONTROL-PLAN P1).
    /// Blocked = what approval is pending / Done = tail of the last message / Failed = error text /
    /// Working = live material (latest tool plus in-progress plan items, composed on the fly without saving).
    pub digest: Option<SharedString>,
    /// Plan completed / total counts (0/0 if there is no plan).
    pub plan_done: u32,
    pub plan_total: u32,
    /// Number of files this thread touched (via approved edits; a lightweight stand-in for diff stat).
    pub files_touched: u32,
    /// Elapsed seconds of the current turn (None if not working).
    pub turn_elapsed_secs: Option<u64>,
    /// Whether this agent is muted (P2; suppresses toasts and OS notifications, shown as 🔕).
    pub muted: bool,
    /// Tier 2 ✳ one-line summary (P4; the ✳ marks LLM generation, so the UI colors ✳ terracotta).
    pub tier2: Option<SharedString>,
}

/// Material for Control's Action Required queue (P3) to build an approval card (returned by `permission_card()`).
pub struct PermissionCard {
    /// id of this permission request (a new value per request). Binds the Captain's recommendation to this request only (FLEET §5.5).
    pub id: SharedString,
    pub title: SharedString,
    /// `(index to return to respond, kind, display label)`.
    pub options: Vec<(usize, PermissionKind, SharedString)>,
    pub waited_secs: u64,
    /// Number of files in the attached diff (for the "N files" display).
    pub diff_files: usize,
}

/// Material for Action Required (O12) to build a waiting-question card (returned by `question_card()`).
pub struct QuestionCard {
    pub message: SharedString,
    pub waited_secs: u64,
}

/// Contents of one send ([`AgentPanel::compose_prompt`]): the full text sent to the agent and what to clean up on success.
pub(crate) struct ComposedPrompt {
    /// Full text sent to the agent (handoff preamble, attached `@path`, thread preamble, `!` result + body).
    pub(crate) text: String,
    /// Images sent as image blocks (attachments that could be read as images).
    pub(crate) images: Vec<acp_client::PromptImage>,
    /// Attachments sent as images (removed from attachments on success; names appended to the transcript utterance).
    pub(crate) image_paths: Vec<SharedString>,
    /// Attached `!` result (marked as handed off on success).
    pub(crate) shell_delivered: Option<Vec<u64>>,
    /// Whether a handoff preamble was added (discarded on success).
    pub(crate) handoff: bool,
}

/// A steering message awaiting a response ([`Thread::steering`]). When accepted, show it in the transcript and mark attachments etc.
/// as handed off (holds only the cleanup portion of [`ComposedPrompt`]).
pub(crate) struct PendingSteer {
    /// id of the [`SessionCommand::Steer`] (matched against the resulting [`AgentEvent::Steered`]).
    pub(crate) id: u64,
    /// The human-written body (one queued line). If not accepted, put it back at the head of the queue.
    pub(crate) prompt: String,
    pub(crate) image_paths: Vec<SharedString>,
    pub(crate) shell_delivered: Option<Vec<u64>>,
    pub(crate) handoff: bool,
}

/// An in-progress login (ACP's `authenticate`).
#[derive(Clone)]
pub(crate) struct AuthLogin {
    /// Display name of the method (the name given by the agent).
    pub(crate) method: String,
    /// Login URL the agent printed to stderr.
    pub(crate) url: Option<String>,
}

/// Format a token count for humans (`23400` → `23.4k` / `200000` → `200k`).
pub fn human_tokens(count: u32) -> String {
    if count < 1000 {
        return count.to_string();
    }
    let thousands = count as f32 / 1000.0;
    if (thousands.fract()).abs() < 0.05 {
        format!("{}k", thousands.round() as u32)
    } else {
        format!("{thousands:.1}k")
    }
}

/// Format elapsed seconds with hours and minutes (`45` → `45s` / `83` → `1m 23s` / `3723` → `1h 2m 3s`).
pub(crate) fn human_elapsed(secs: u64) -> String {
    let hours = secs / 3600;
    let minutes = secs % 3600 / 60;
    let seconds = secs % 60;
    if hours > 0 {
        format!("{hours}h {minutes}m {seconds}s")
    } else if minutes > 0 {
        format!("{minutes}m {seconds}s")
    } else {
        format!("{seconds}s")
    }
}

impl AgentPanel {
    /// In-window toast for a finished turn, worded by outcome (it used to say "completed" even when
    /// launch failed; OS notifications are worded separately via `AgentAlert::from_outcome`).
    pub(crate) fn emit_turn_ended_notice(
        &self,
        thread_index: usize,
        turn_outcome: TurnOutcome,
        cx: &mut Context<Self>,
    ) {
        let Some(thread) = self.threads.get(thread_index) else {
            return;
        };
        let elapsed = thread
            .turn_started_at
            .map(|at| human_elapsed(at.elapsed().as_secs()))
            .unwrap_or_default();
        let summary = match turn_outcome {
            TurnOutcome::Failed => {
                SharedString::from(i18n::t!("agent.turn_failed", "elapsed" => elapsed))
            }
            TurnOutcome::Interrupted => {
                SharedString::from(i18n::t!("agent.turn_interrupted", "elapsed" => elapsed))
            }
            TurnOutcome::Completed if thread.touched_files.is_empty() => {
                SharedString::from(i18n::t!("agent.done", "elapsed" => elapsed))
            }
            TurnOutcome::Completed => SharedString::from(i18n::t!(
                "agent.done_touched",
                "elapsed" => elapsed,
                "n" => thread.touched_files.len()
            )),
        };
        cx.emit(PanelEvent::TurnEnded {
            thread: thread.name.clone(),
            thread_id: SharedString::from(thread.id.clone()),
            color: thread.color,
            summary,
            digest: thread.digest.clone(),
            outcome: turn_outcome,
            muted: thread.muted,
        });
    }
}
