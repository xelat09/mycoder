use super::*;

/// One thread = one conversation. It has an identity color that runs through the whole UI.
pub(crate) struct Thread {
    /// Persistence key (unix ms + sequence number; stable across restarts, M12-1).
    pub(crate) id: String,
    pub(crate) name: SharedString,
    pub(crate) color: Hsla,
    pub(crate) running: bool,
    /// How the last turn ended when it completed and is **still unconfirmed** (`Some` = herdr's Done latch).
    /// Set on `TurnEnded`, cleared when the thread is viewed (`switch_thread`) or a new turn starts.
    pub(crate) done: Option<TurnEnd>,
    /// Time `done` was set (flash once at completion; `None` for restored marks).
    pub(crate) done_at: Option<std::time::Instant>,
    /// The `done` value stored in the DB (written only when it changes).
    pub(crate) persisted_unseen: Option<TurnEnd>,
    /// Start time of this turn (used to show elapsed seconds; `None` = not running).
    pub(crate) turn_started_at: Option<std::time::Instant>,
    /// Thread start time (unix ms; round-trips with the DB's created_at across restarts, M14).
    pub(crate) created_at_ms: i64,
    /// Last time the user typed (unix ms; updated on every send; on restore, derived from the last user turn).
    pub(crate) last_input_at_ms: Option<i64>,
    /// **The last thing the human asked** (verbatim, FLEET §3.2-3 / FLEET-CONTROL-PLAN P1 remainder).
    /// While the digest says "what the agent did", this says "what I asked for".
    /// Lining them up makes the **outlier** obvious when N agents run in parallel. Not LLM-generated (a human utterance), so
    /// the UI does not add ✳. Updated on every send; on restore, picked from the last user entry in `turns`.
    pub(crate) last_prompt: Option<SharedString>,
    pub(crate) model: SharedString,
    pub(crate) permission_mode: SharedString,
    pub(crate) effort: SharedString,
    /// The ACP agent this thread talks to (label; default "Claude Code", matching `AgentKind`'s label).
    pub(crate) agent: SharedString,
    /// Attached context (project-relative paths). Prepended to the prompt as `@path` on send.
    pub(crate) context: Vec<SharedString>,
    /// Unsent composer text. Each tab is an independent work surface, so it is saved per thread on switch.
    pub(crate) draft: String,
    pub(crate) entries: Vec<Entry>,
    pub(crate) tokens_used: u32,
    pub(crate) tokens_max: u32,
    /// Interpolated display value (smoothly follows `tokens_used` for a count-up effect). Stops when caught up and stays at idle 0%.
    pub(crate) tokens_shown: f32,
    /// Handle for sending instructions (prompt / mode changes) to the resident ACP session (lazily started on first send). `None` = not started.
    pub(crate) command_tx: Option<mpsc::UnboundedSender<SessionCommand>>,
    /// Permission modes advertised by the agent as `(mode_id, display name)` plus the current mode_id (filled after session start).
    pub(crate) available_modes: Vec<(SharedString, SharedString)>,
    pub(crate) current_mode_id: SharedString,
    /// Config options advertised by the agent (model, thinking level, Fast mode, etc.). If present, replace the choices
    /// with the real ones and send `session/set_config_option` when selected.
    pub(crate) configs: Vec<ConfigOption>,
    /// Settings outside model/thinking/permission mode (Fast mode etc., [`ConfigCategory::Other`]) that this thread
    /// wants (ACP config_id → stored form: value_id for select, `true`/`false` for boolean). Loaded from sticky,
    /// then aligned right after opening the session via [`acp_client::SessionPreferences::options`]. After advertisements
    /// arrive, copy the agent's values ([`adopt_advertised_options`]; do not push back if the agent reverts them as unusable).
    pub(crate) options: BTreeMap<String, String>,
    /// config_id of a setting changed by the human for which the agent's reply (`Configs`) is still pending. Changes during a turn
    /// are not sent until the turn ends (deferred by acp_client), so do not revert the display with stale advertisements meanwhile.
    pub(crate) options_in_flight: HashSet<String>,
    /// Pending permission request (if present, show a card above the composer).
    pub(crate) pending_permission: Option<PendingPermission>,
    /// Elicitation awaiting an answer (question with choices; if present, show a card above the composer; single-select only).
    pub(crate) pending_elicitation: Option<PendingElicitation>,
    /// Number of already-persisted entries (on TurnEnded, append from here to the DB, M12-1).
    pub(crate) persisted_entries: usize,
    /// Files this thread touched (via approved edits; colored links, M12-4).
    pub(crate) touched_files: Vec<std::path::PathBuf>,
    /// The agent's execution plan (latest full `SessionUpdate::Plan`, M12-9).
    /// Shown in the persistent checklist at the top of the transcript. Empty = hidden.
    pub(crate) plan: Vec<PlanItem>,
    /// Whether the user manually renamed the tab (if true, do not overwrite with AI auto-naming, #4/#6).
    /// Even a title sent by the agent (`AgentEvent::TitleChanged`) is not applied if this is set.
    /// Manual renames (rename modal, threads pinned by name) are also marked in the DB (preserved across restarts).
    pub(crate) name_is_custom: bool,
    /// Slash commands available to the agent (latest full `AgentEvent::Commands`, O2).
    /// Candidates for composer `/` completion. Empty until received (stock from the same agent is used as a fallback).
    pub(crate) commands: Vec<acp_client::SlashCommand>,
    /// Goal the agent is pursuing (`/goal`, `AgentEvent::GoalChanged`). Shown as one line above the composer.
    /// Not persisted (a copy of the agent-side state; re-sent on resume).
    pub(crate) goal: Option<acp_client::AgentGoal>,
    /// Goal operations this agent accepts (pause / resume / cancel, O17). Arrives immediately after the
    /// session opens. Empty = no operations available (the goal row is display-only).
    pub(crate) goal_actions: Vec<acp_client::GoalAction>,
    /// Transition snapshot (Tier 1, FLEET-CONTROL-PLAN P1). Updated **only on state transitions**:
    /// PermissionRequest → what approval is pending / TurnEnded → tail of the last message / Failed → error text.
    /// While Working, do not save; stream `live_digest()` instead (no generation needed, free).
    pub(crate) digest: Option<SharedString>,
    /// Per-agent mute (P2): while true, suppress this thread's toasts/completion sound.
    /// It **is included** in the news feed (visible but silent; toggle via 🔕 on the herd row).
    pub(crate) muted: bool,
    /// Tier 2 transition snapshot (✳ one-line summary, P4): filled by a oneshot a few seconds after a Done/Failed transition.
    /// **Does not overwrite state** (state and numbers live in the facts layer; this is an added sentence). Cleared on new turn.
    pub(crate) tier2: Option<SharedString>,
    /// Prompts queued during generation (FIFO). Automatically flushed from the head when the turn completes.
    /// The row's "Now" steers into the running turn if the agent supports it ([`Self::steering`]); otherwise
    /// it interrupts first and then sends as the head of the queue ([`AgentPanel::send_queued_now`]).
    pub(crate) queued_prompts: Vec<String>,
    /// Whether this session's agent advertises steering into a running turn (`_session/steering`)
    /// (`AgentEvent::SessionStarted.steerable`, ARCHITECTURE §7.6).
    pub(crate) steerable: bool,
    /// A steering message awaiting a response (one line sent via "Steer now" from the queue). One at a time; while present,
    /// do not flush the queue (if not accepted, put it back at the head to preserve order).
    pub(crate) steering: Option<PendingSteer>,
    /// Agent-side session id (recorded on `SessionStarted` and written to the DB). The next time this thread's
    /// agent is launched, pass it to `session/load` to continue the conversation (2026-09-08).
    pub(crate) acp_session_id: Option<String>,
    /// After the transport closed / session ended and it has not been restarted. Show a "disconnected" banner plus a
    /// resume button just above the composer. Cleared on the next send or by clicking resume.
    pub(crate) session_lost: bool,
    /// A one-line note during/just after resuming (continued or not). Cleared on the next turn start.
    pub(crate) session_note: Option<SharedString>,
    /// Serial number of the current session. A key for matching so an old session's pump end (`session_ended`) is not
    /// misdelivered to the replacement session.
    pub(crate) session_serial: u64,
    /// Whether a prompt has been sent to the current session **at least once**. A prewarmed session never used
    /// may be retired when the limit is exceeded ([`AgentPanel::retire_idle_prewarms`]).
    pub(crate) session_used: bool,
    /// How the agent ended immediately after launch plus the tail of stderr ([`acp_client::AgentExited`]).
    /// Shown as a card above the composer. **Screen only, not persisted** (stderr may contain secrets). The next time
    /// a session opens, or on "close", it disappears.
    pub(crate) startup_exit: Option<acp_client::AgentExited>,
    /// Stopped due to expired auth (a failure fixed by re-login). Show a "re-login required" card above the composer.
    /// **Keep the session (`command_tx`)**: claude-agent-acp remembers an expired-auth session
    /// as a "sign-out respawn" and, on the next prompt, rebuilds the Claude session with `resume`,
    /// preserving conversation context. Dropping the process would discard that context.
    /// If resume fails and "session has ended" is returned, discard the send channel via [`acp_client::is_session_ended`].
    /// Not persisted (it is process state, not conversation).
    pub(crate) auth_required: bool,
    /// Login methods available via ACP ([`acp_client::AgentEvent::AuthRequired`]). Empty = a guidance-only card.
    pub(crate) auth_choices: Vec<acp_client::AuthChoice>,
    /// In-progress login (method name and URL emitted by the agent). In memory only, not persisted.
    pub(crate) auth_login: Option<AuthLogin>,
    /// Reason the previous login failed. In memory only, not persisted.
    pub(crate) auth_detail: Option<String>,
    /// There is an utterance rejected due to login (re-send once login succeeds). If only a prewarmed or restored session was rejected,
    /// this is not set — we do not re-send old utterances that already got a reply.
    pub(crate) auth_resend: bool,
    /// State held only by Chat-mode threads (folder, write permissions, pin). `docs/CHAT.md`.
    pub(crate) chat: Option<chat::ChatThreadState>,
    /// Whether the conversation can continue after retiring the current session (agent advertises `loadSession`).
    /// Agents of threads with `false` are not stopped automatically (context would be lost).
    pub(crate) session_resumable: bool,
    /// Last time the agent worked (send or turn end). The starting point for auto-stop.
    pub(crate) last_active_at_ms: i64,
    /// Token and cost accounting for a turn (O11). Written to the `turn_usage` ledger at each turn end.
    pub(crate) usage: usage::CostMeter,
    /// Usage key for the current session (R08). Determined at session launch from the destination and settings (`agent_servers.<id>.env`);
    /// that session's rate-limit notices accumulate here. Even if settings change later, a running
    /// session keeps the old key (account switching takes effect from the next session launched, O14).
    /// `None` if no session has ever been launched.
    pub(crate) usage_key: Option<usage::UsageKey>,
    /// Stock key for the current session's advertisements ([`StockKey`], issue #38 H3). Determined at launch; that
    /// session's advertisements (models, thinking effort, permission modes) are recorded under this key. After changing connection or login,
    /// do not show the previous session's advertisements (`configs` / `available_modes`) in the pills.
    pub(crate) stock_key: Option<StockKey>,
    /// Just opened a past conversation on the agent side and is waiting for `session/load` replay (O15).
    /// Requests `replay_history` at launch and clears this once replay is pushed to the transcript (on `SessionStarted`).
    pub(crate) replay_pending: bool,
    /// Preamble for "continue in a new session" (O15). Prepended once to the next normal send
    /// (excluding slash commands), then discarded on success. Not persisted (absent after restart; the human can restate it).
    pub(crate) handoff_preamble: Option<String>,
    /// Seat rules (such as Fleet's Captain, FLEET §5.8). While `Some`, mycoder decides tools and permissions.
    pub(crate) seat: Option<SeatPolicy>,
    /// Whether the current session was launched under seat rules. If it disagrees with the seat state, relaunch on the next send
    /// (the conversation continues via `session/load`).
    pub(crate) session_seated: bool,
    /// Tools running in a seat thread (id → kind and title). The watcher decides at completion whether it was an edit tool, and
    /// permission requests without a title (codex-acp MCP approvals) get their title from here.
    pub(crate) seat_tools: HashMap<String, seat::SeatToolCall>,
}

impl Thread {
    /// Put a steering message awaiting a response back at the head of the queue. The session ended or was relaunched, so no response will
    /// arrive (we cannot tell whether the text arrived, but err on the side of re-sending rather than dropping it).
    pub(crate) fn requeue_pending_steer(&mut self) {
        if let Some(steer) = self.steering.take() {
            self.queued_prompts.insert(0, steer.prompt);
        }
    }

    /// Whether there is a conversation to send `/compact` to (a live session **or** an id that `session/load` will
    /// continue on the next send). Only threads never launched lack one, meaning there is no context to compress.
    ///
    /// Requirement: it must be **pressable at any time** (2026-09-24, author). While working, queue it like a composer send,
    /// send it after the turn ends, and do not gate on token count (context accumulates even for agents that report no usage).
    /// When it required a live session, the button disappeared right after the idle valve (`idle.rs`, default 15 min) stopped
    /// the session and just after restart (there is no send channel until the first send).
    pub(crate) fn can_compact(&self) -> bool {
        self.command_tx.is_some() || self.acp_session_id.is_some()
    }

    /// Current state (herdr's five-state map, #). Blocked (waiting for approval) takes priority over Working (running),
    /// separating "waiting" that was previously buried in `running: bool`. Done is the unconfirmed latch.
    pub(crate) fn activity(&self) -> ThreadActivity {
        if self.pending_permission.is_some() || self.pending_elicitation.is_some() {
            ThreadActivity::Blocked
        } else if self.running {
            ThreadActivity::Working
        } else if let Some(reason) = self.done {
            ThreadActivity::Done {
                interrupted: reason == TurnEnd::Interrupted,
            }
        } else {
            ThreadActivity::Idle
        }
    }

    pub(crate) fn empty(name: impl Into<SharedString>, index: usize) -> Thread {
        Thread {
            id: new_thread_id(),
            name: name.into(),
            color: thread_color(index),
            running: false,
            done: None,
            done_at: None,
            persisted_unseen: None,
            turn_started_at: None,
            created_at_ms: now_unix_ms(),
            last_input_at_ms: None,
            last_prompt: None,
            // Empty = "nothing selected yet". Adopt the agent's advertised current as-is.
            // Putting a mycoder-specific spelling here would never match the advertisement.
            model: SharedString::default(),
            permission_mode: SharedString::default(),
            effort: SharedString::default(),
            agent: "Claude Code".into(),
            context: Vec::new(),
            draft: String::new(),
            entries: Vec::new(),
            tokens_used: 0,
            tokens_max: 200_000,
            tokens_shown: 0.0,
            command_tx: None,
            available_modes: Vec::new(),
            current_mode_id: SharedString::default(),
            configs: Vec::new(),
            options: BTreeMap::new(),
            options_in_flight: HashSet::new(),
            pending_permission: None,
            pending_elicitation: None,
            persisted_entries: 0,
            touched_files: Vec::new(),
            plan: Vec::new(),
            name_is_custom: false,
            commands: Vec::new(),
            goal: None,
            goal_actions: Vec::new(),
            digest: None,
            muted: false,
            tier2: None,
            queued_prompts: Vec::new(),
            steerable: false,
            steering: None,
            acp_session_id: None,
            session_lost: false,
            startup_exit: None,
            session_note: None,
            session_serial: 0,
            session_used: false,
            auth_required: false,
            auth_choices: Vec::new(),
            auth_login: None,
            auth_detail: None,
            auth_resend: false,
            chat: None,
            session_resumable: false,
            last_active_at_ms: 0,
            usage: usage::CostMeter::default(),
            usage_key: None,
            stock_key: None,
            replay_pending: false,
            handoff_preamble: None,
            seat: None,
            session_seated: false,
            seat_tools: HashMap::new(),
        }
    }

    /// Live material while Working (free Tier 1 version, P1): description of the running tool plus in-progress plan items.
    /// Not persisted (recomposed on every render, so "what is happening now" is always fresh).
    pub(crate) fn live_digest(&self) -> Option<SharedString> {
        let tool = self.entries.iter().rev().find_map(|entry| match entry {
            Entry::Step { tool, .. } => Some(flatten_digest_line(tool)),
            _ => None,
        });
        let step = self
            .plan
            .iter()
            .find(|item| item.status == PlanStatus::InProgress)
            .map(|item| item.content.clone());
        match (tool, step) {
            (Some(tool), Some(step)) => Some(SharedString::from(format!("{tool} · {step}"))),
            (Some(tool), None) => Some(tool),
            (None, Some(step)) => Some(SharedString::from(step)),
            (None, None) => None,
        }
    }

    /// Plan (completed, total). No plan = (0, 0).
    pub(crate) fn plan_progress(&self) -> (u32, u32) {
        let total = self.plan.len() as u32;
        let done = self
            .plan
            .iter()
            .filter(|item| item.status == PlanStatus::Completed)
            .count() as u32;
        (done, total)
    }

    /// For Workbench thread lists (drawer rows, gutter Threads, band tab tooltips),
    /// show a **one-line live digest** (spec "live thread digests"). By state:
    /// Working = current tool + in-progress plan items ([`Self::live_digest`]) / waiting for approval or answer = that fact /
    /// Done = turn-end summary ([`Self::digest`]) / Idle = last exchange. All
    /// are flattened to one line via [`flatten_digest_line`], so the row height never grows.
    pub(crate) fn digest_line(&self) -> SharedString {
        let flat = |text: &str| flatten_digest_line(text);
        match self.activity() {
            ThreadActivity::Working => self
                .live_digest()
                .unwrap_or_else(|| SharedString::from(i18n::t!("agent.digest_working"))),
            ThreadActivity::Blocked => {
                let asking = if self.pending_permission.is_some() {
                    i18n::t!("agent.digest_blocked_permission")
                } else {
                    i18n::t!("agent.digest_blocked_question")
                };
                SharedString::from(asking)
            }
            ThreadActivity::Done { interrupted } => {
                if interrupted {
                    SharedString::from(i18n::t!("agent.digest_interrupted"))
                } else {
                    self.digest
                        .clone()
                        .unwrap_or_else(|| SharedString::from(i18n::t!("agent.digest_done")))
                }
            }
            ThreadActivity::Idle => self
                .digest
                .clone()
                .or_else(|| {
                    self.last_prompt
                        .as_ref()
                        .map(|prompt| flat(prompt.as_ref()))
                })
                .unwrap_or_else(|| SharedString::from(i18n::t!("agent.digest_idle"))),
        }
    }
}

/// Flatten to one line for digests: for multi-line tool titles (long shell commands, etc.), keep only the first line
/// with "…" appended, and truncate if even one line is too long. The working line, generating line, formation cells, and top-of-window
/// beacon all display this digest, so flattening here keeps them from growing vertically.
pub(crate) fn flatten_digest_line(text: &str) -> SharedString {
    const MAX_CHARS: usize = 100;
    let trimmed = text.trim();
    let first_line = trimmed.lines().next().unwrap_or("").trim_end();
    let mut flat: String = first_line.chars().take(MAX_CHARS).collect();
    if flat.len() < trimmed.len() {
        flat.push_str(" …");
    }
    SharedString::from(flat)
}

/// Tail extraction for transition snapshots (Tier 1, P1): flatten the last one or two sentences of the text into one line.
/// Deterministic extraction without an LLM — shows verbatim "what it said when it finished".
pub fn digest_tail(text: &str) -> Option<SharedString> {
    const MAX_CHARS: usize = 140;
    let flat = text.trim();
    if flat.is_empty() {
        return None;
    }
    // Target the end of a paragraph (do not cut inside a code block; lines are the smallest unit).
    let last_block: &str = flat.rsplit("\n\n").next().unwrap_or(flat);
    // Pick the last two sentences using sentence delimiters (。 ． . ! ? ！ ?). If there is no delimiter, use the whole block.
    let mut sentences: Vec<&str> = Vec::new();
    let mut start = 0usize;
    for (index, character) in last_block.char_indices() {
        if matches!(character, '。' | '．' | '!' | '？' | '！' | '?')
            || (character == '.'
                && last_block[index + character.len_utf8()..]
                    .chars()
                    .next()
                    .is_none_or(char::is_whitespace))
        {
            let end = index + character.len_utf8();
            let sentence = last_block[start..end].trim();
            if !sentence.is_empty() {
                sentences.push(sentence);
            }
            start = end;
        }
    }
    let rest = last_block[start..].trim();
    if !rest.is_empty() {
        sentences.push(rest);
    }
    let tail_count = sentences.len().saturating_sub(2);
    let mut joined = sentences[tail_count..].join(" ");
    // Flatten newlines into one line (herd rows / cell headers are single-line).
    joined = joined.split_whitespace().collect::<Vec<_>>().join(" ");
    if joined.is_empty() {
        return None;
    }
    if joined.chars().count() > MAX_CHARS {
        let tail: String = joined
            .chars()
            .skip(joined.chars().count() - MAX_CHARS)
            .collect();
        joined = format!("…{tail}");
    }
    Some(SharedString::from(joined))
}

/// Plain text for copying an entry (GPUI's raw text cannot be drag-selected, so we
/// offer per-entry copy via the hover ⧉ button, M13 UX. Drag selection of body text remains a TODO).
/// Short name for an attachment chip. Relative paths (inside the project) are shown as-is; absolute paths show only the filename.
/// Pasted images (`chat-paste/`) have machine-generated names, so call them "pasted image".
pub(crate) fn context_chip_label(text: &str) -> SharedString {
    if Path::new(text)
        .parent()
        .is_some_and(|parent| parent.ends_with("chat-paste"))
    {
        return SharedString::from(i18n::t!("agent.pasted_image"));
    }
    if !looks_absolute(text) {
        return SharedString::from(text.to_string());
    }
    // Check both separators (Windows paths may be drawn on mac and vice versa).
    text.rsplit(['/', '\\'])
        .next()
        .filter(|name| !name.is_empty())
        .map(|name| SharedString::from(name.to_string()))
        .unwrap_or_else(|| SharedString::from(text.to_string()))
}

/// Absolute-path check that **does not use the running OS's rules** (same approach as the `paths` crate).
///
/// `Path::is_absolute()` judges by the running OS's convention, so on Windows `/Users/…` and
/// on mac `C:\…` look "relative". Here we are deciding how to **draw** the received string, so
/// absolute paths in either convention are treated as absolute (actually hit on Windows CI, 2026-09-19).
pub(crate) fn looks_absolute(path: &str) -> bool {
    let bytes = path.as_bytes();
    path.starts_with('/')
        || path.starts_with("\\\\")
        || (bytes.len() >= 3
            && bytes[0].is_ascii_alphabetic()
            && bytes[1] == b':'
            && (bytes[2] == b'/' || bytes[2] == b'\\'))
}

/// Agent (display name) for a new thread = the default agent ([`settings::default_agent`]).
/// When no agent is enabled, put the first agent's name in as a placeholder — when launch is attempted,
/// [`AgentPanel::start_session`] refuses with "no agent available" (it does not launch silently).
pub(crate) fn default_agent_name(cx: &App) -> SharedString {
    match settings::default_agent(cx) {
        Some(agent) => SharedString::from(agent.label().to_string()),
        None => SharedString::from(
            settings::agent_catalog(cx)
                .labels()
                .into_iter()
                .next()
                .unwrap_or_default(),
        ),
    }
}

/// Default thread name ("Thread 1"). Follows the display language.
pub(crate) fn default_thread_name(index: usize) -> String {
    i18n::t!("agent.default_thread_name", "n" => index + 1)
}

/// Whether the name is the default placeholder (empty or the default thread name). Used to decide AI auto-naming (#6).
/// Seed names (e.g. "rope design") and already-set names are excluded — do not overwrite them.
///
/// Previously all per-language default names were checked, but the UI was unified to English on 2026-11-26, so
/// there is now a single default name (the name itself is saved user data; we do not retranslate open tabs).
pub(crate) fn is_placeholder_name(name: &str) -> bool {
    let name = name.trim();
    if name.is_empty() {
        return true;
    }
    // Default name for Chat.
    if i18n::translate("chat.new_chat") == name {
        return true;
    }
    let template = i18n::translate("agent.default_thread_name");
    let Some(prefix) = template.split("%{n}").next().filter(|p| !p.is_empty()) else {
        return false;
    };
    name.strip_prefix(prefix)
        .is_some_and(|rest| !rest.is_empty() && rest.chars().all(|c| c.is_ascii_digit()))
}

/// Convert a title given by the agent (`AgentEvent::TitleChanged`) into a form for the tab. Collapse whitespace/newlines to a single
/// space and truncate the tail with `…` if too long. Empty → `None` (not used as a name).
/// When Claude cannot generate a title, it sends the first request verbatim (up to 256 characters) as the name.
pub(crate) fn agent_title_for_tab(title: &str) -> Option<SharedString> {
    const MAX_CHARS: usize = 80;
    let flat = title.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.is_empty() {
        return None;
    }
    if flat.chars().count() <= MAX_CHARS {
        return Some(flat.into());
    }
    let mut cut: String = flat.chars().take(MAX_CHARS - 1).collect();
    cut.push('…');
    Some(cut.into())
}

/// Time to wait for the agent's own naming (O2). After the first turn ends, Claude generates a title with a small model
/// and sends it (a few seconds). Running mycoder's own naming (`claude -p` etc.) during that window doubles billing
/// and changes the name twice. If nothing arrives within the wait, name it ourselves.
pub(crate) const AGENT_TITLE_GRACE: std::time::Duration = std::time::Duration::from_secs(2);

/// Current time (unix ms). Used to record thread start and last-input times.
pub fn now_unix_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_millis() as i64)
        .unwrap_or(0)
}

/// Format unix ms as "just now / N minutes ago / N hours ago / N days ago" (herd rows, formation cells, history picker, M14).
/// Relative format avoids a timezone dependency and is enough for a quick glance. Values <= 0 show "—".
pub fn relative_time_label(unix_ms: i64) -> SharedString {
    let elapsed_ms = now_unix_ms().saturating_sub(unix_ms);
    if unix_ms <= 0 {
        return SharedString::from("—");
    }
    let minutes = elapsed_ms / 60_000;
    let label = if minutes < 1 {
        i18n::t!("time.just_now")
    } else if minutes < 60 {
        i18n::t!("time.minutes_ago", "count" => minutes)
    } else if minutes < 60 * 24 {
        i18n::t!("time.hours_ago", "count" => minutes / 60)
    } else {
        i18n::t!("time.days_ago", "count" => minutes / (60 * 24))
    };
    SharedString::from(label)
}

/// Thread id (unix ms + per-process sequence number).
pub(crate) fn new_thread_id() -> String {
    use std::sync::atomic::{AtomicU32, Ordering};
    static COUNTER: AtomicU32 = AtomicU32::new(0);
    format!(
        "{}-{}",
        now_unix_ms(),
        COUNTER.fetch_add(1, Ordering::Relaxed)
    )
}

/// The full text of a closed conversation is stashed in an anonymous temp area. DB turns omit tool output and diffs,
/// so for ⌘⇧T we save the Entries verbatim. If writing fails, keep them in memory.
/// TempPath holds no file descriptor and is deleted automatically on restore or panel disposal.
pub(crate) struct ClosedThread {
    pub(crate) thread: Thread,
    pub(crate) transcript: Option<tempfile::TempPath>,
}

impl ClosedThread {
    pub(crate) fn new(thread: Thread) -> Self {
        let mut closed = Self {
            thread,
            transcript: None,
        };
        if let Err(error) = closed.spill_entries() {
            eprintln!("Failed to stash the closed conversation (keeping it in memory): {error:#}");
        }
        closed
    }

    pub(crate) fn spill_entries(&mut self) -> anyhow::Result<()> {
        use std::io::Write;
        if self.thread.entries.is_empty() {
            return Ok(());
        }
        // Do not stash while a `!` command has not fully stopped (locally, set the stop flag and wait for completion).
        // Its final result is delivered to the closed thread's body (`finish_shell_run`).
        if self
            .thread
            .entries
            .iter()
            .any(|entry| matches!(entry, Entry::Shell(run) if run.is_running()))
        {
            return Ok(());
        }
        // Create the tempfile exclusively and, on Unix, with owner-only read permissions.
        let mut file = tempfile::NamedTempFile::new()?;
        {
            let mut writer = std::io::BufWriter::new(file.as_file_mut());
            serde_json::to_writer(&mut writer, &self.thread.entries)?;
            writer.flush()?;
        }
        self.transcript = Some(file.into_temp_path());
        self.thread.entries = Vec::new();
        self.thread.last_prompt = None;
        Ok(())
    }

    pub(crate) fn restore_entries(&mut self) -> anyhow::Result<()> {
        if let Some(path) = self.transcript.as_ref() {
            let file = std::fs::File::open(path)?;
            let entries: Vec<Entry> = serde_json::from_reader(std::io::BufReader::new(file))?;
            self.thread.last_prompt = last_prompt_from_entries(&entries);
            self.thread.entries = entries;
            self.transcript = None;
        }
        Ok(())
    }
}

/// Convert one stored turn row (role, content) into an [`Entry`] (restore at startup and from history, #5).
pub(crate) fn entry_from_turn((role, content): (String, String)) -> Entry {
    match role.as_str() {
        "user" => Entry::User(content.into()),
        auto_prompt::AUTO_PROMPT_ROLE => auto_prompt::stored_auto_prompt(content),
        "thinking" => Entry::Thinking(content.into()),
        "notice" => Entry::Notice(content.into()),
        "step" => Entry::Step {
            id: None,
            tool: content.into(),
            args: SharedString::default(),
            result: None,
            result_lines: 0,
            diffs: Vec::new(),
            parent: None,
        },
        "checkpoint" => {
            let (id, label) = content.split_once('\t').unwrap_or(("0", "checkpoint"));
            Entry::Checkpoint {
                id: id.parse().unwrap_or(0),
                label: label.to_string().into(),
            }
        }
        // `!` lines (one saved while running is read as "interrupted"). If unreadable, show the raw body.
        "shell" => match shell::ShellRun::from_stored(&content) {
            Some(run) => Entry::Shell(Box::new(run)),
            None => Entry::Agent(content.into()),
        },
        _ => Entry::Agent(content.into()),
    }
}

/// Restore one stored thread (history open, #5). Rebuild a Thread from id/name/color and push recent turns.
/// Derive "what was asked" from entries (restore path, the **last user utterance** in `turns`).
/// On send, [`AgentPanel::send_prompt_text`] writes it directly, so this exists only for restoration.
pub(crate) fn last_prompt_from_entries(entries: &[Entry]) -> Option<SharedString> {
    entries.iter().rev().find_map(|entry| match entry {
        Entry::User(text) => Some(text.clone()),
        _ => None,
    })
}

/// Number of recent turns pushed into the transcript on restore. Widen only if a full-text search match is earlier.
pub(crate) const RESTORED_TURNS: i64 = 200;

pub(crate) fn thread_from_storage(
    storage: &storage::Storage,
    id: &str,
    name: &str,
    color_index: usize,
    turn_limit: i64,
    cx: &App,
) -> Thread {
    let mut thread = Thread::empty(name.to_string(), color_index);
    // Restored threads also open with the last selected model/thinking effort (not always reverting to fable-5/high).
    apply_thread_defaults(&mut thread, cx);
    thread.id = id.to_string();
    let turns = storage
        .load_recent_turns(id, turn_limit)
        .unwrap_or_default();
    thread.entries = turns.into_iter().map(entry_from_turn).collect();
    thread.persisted_entries = thread.entries.len();
    // "What was asked" is re-derived from the last user turn in `turns` on restore (no new DB column).
    thread.last_prompt = last_prompt_from_entries(&thread.entries);
    thread.acp_session_id = storage
        .load_thread_sessions()
        .unwrap_or_default()
        .into_iter()
        .find(|(thread_id, _)| thread_id == id)
        .map(|(_, session_id)| session_id);
    // Human-given names are not overwritten by the agent's title even when reopened from history (O2).
    thread.name_is_custom = storage
        .load_custom_named_threads()
        .unwrap_or_default()
        .iter()
        .any(|thread_id| thread_id == id);
    thread.muted = muted_thread_ids(storage).iter().any(|muted| muted == id);
    restore_unseen_mark(&mut thread, &unseen_thread_marks(storage));
    thread
}

/// Unseen marks (thread id and whether it ended interrupted/failed). If unreadable, start with no marks.
pub(crate) fn unseen_thread_marks(storage: &storage::Storage) -> Vec<(String, bool)> {
    match storage.load_unseen_threads() {
        Ok(marks) => marks,
        Err(error) => {
            eprintln!("Could not read unseen marks (starting with none): {error:#}");
            Vec::new()
        }
    }
}

pub(crate) fn restore_unseen_mark(thread: &mut Thread, marks: &[(String, bool)]) {
    let mark = marks
        .iter()
        .find(|(thread_id, _)| *thread_id == thread.id)
        .map(|(_, interrupted)| {
            if *interrupted {
                TurnEnd::Interrupted
            } else {
                TurnEnd::Completed
            }
        });
    thread.done = mark;
    thread.persisted_unseen = mark;
}

/// Muted thread ids (O12). If unreadable, fall back to "all sound" (better than silently dropping notifications).
pub(crate) fn muted_thread_ids(storage: &storage::Storage) -> Vec<String> {
    match storage.load_muted_threads() {
        Ok(ids) => ids,
        Err(error) => {
            eprintln!("Could not read muted threads (treating all as audible): {error:#}");
            Vec::new()
        }
    }
}

/// Offscreen verification probes assume a mock transcript (markdown/Step rendering) and multiple tabs (ACP_PROBE sends to the empty
/// thread at index 1; ACTIVITY_PROBE shows the state list). Do not seed on normal startup (so a new project does not start with
/// three confusing demo tabs, 2026-08-17). Set MYCODER_DEMO_THREADS=1 to get mocks standalone.
pub(crate) fn demo_threads_requested() -> bool {
    [
        "MYCODER_DEMO_THREADS",
        "MYCODER_ACP_PROBE",
        "MYCODER_ACTIVITY_PROBE",
        "MYCODER_HEREDOC_PROBE",
    ]
    .iter()
    .any(|name| std::env::var_os(name).is_some_and(|value| !value.is_empty()))
}

pub(crate) fn seed_threads() -> Vec<Thread> {
    let rope = Thread {
        id: new_thread_id(),
        persisted_entries: 0,
        touched_files: Vec::new(),
        plan: Vec::new(),
        name_is_custom: false,
        commands: Vec::new(),
        goal: None,
        goal_actions: Vec::new(),
        name: "rope design".into(),
        color: thread_color(0),
        running: false,
        done: None,
        done_at: None,
        persisted_unseen: None,
        turn_started_at: None,
        // Give seed threads realistic times (so "started/input" displays appear in offscreen checks).
        created_at_ms: now_unix_ms() - 2 * 60 * 60 * 1000,
        last_input_at_ms: Some(now_unix_ms() - 5 * 60 * 1000),
        last_prompt: Some("Refine the rope design by comparing it with Zed's approach".into()),
        model: "fable".into(),
        permission_mode: "default".into(),
        effort: "high".into(),
        agent: "Claude Code".into(),
        context: Vec::new(),
        draft: String::new(),
        tokens_used: 23_400,
        tokens_max: 200_000,
        tokens_shown: 23_400.0,
        command_tx: None,
        available_modes: Vec::new(),
        current_mode_id: SharedString::default(),
        configs: Vec::new(),
        options: BTreeMap::new(),
        options_in_flight: HashSet::new(),
        pending_permission: None,
        pending_elicitation: None,
        // Seed for the transition snapshot (P1): a digest appears in the herd row/cell band in offscreen checks.
        digest: Some("Conclusion: MVP uses ropey, swappable later via a Buffer trait.".into()),
        muted: false,
        tier2: None,
        queued_prompts: Vec::new(),
        steerable: false,
        steering: None,
        acp_session_id: None,
        session_lost: false,
        startup_exit: None,
        session_note: None,
        session_serial: 0,
        session_used: false,
        auth_required: false,
        auth_choices: Vec::new(),
        auth_login: None,
        auth_detail: None,
        auth_resend: false,
        chat: None,
        session_resumable: false,
        last_active_at_ms: 0,
        usage: usage::CostMeter::default(),
        usage_key: None,
        stock_key: None,
        replay_pending: false,
        handoff_preamble: None,
        seat: None,
        session_seated: false,
        seat_tools: HashMap::new(),
        entries: vec![
            Entry::User("Which buffer should the MVP use: ropey or Zed's sum-tree?".into()),
            Entry::Thinking(
                "Zed's text crate is sum-tree based and designed for CRDT. That is overkill if the MVP drops collaborative editing. \
                 ropey has a stable API and good docs. Undo history can be kept independent of the rope, so migration cost is low too…"
                    .into(),
            ),
            Entry::Step {
                id: None,
                tool: "Read".into(),
                args: "(zed/crates/text/src/text.rs)".into(),
                result: Some("1,842 lines — confirmed SumTree<Chunk> / anchor / clock::Global".into()),
                result_lines: 1,
                diffs: Vec::new(),
                parent: None,
            },
            Entry::Step {
                id: None,
                tool: "Update Todos".into(),
                args: "".into(),
                result: Some("☒ Investigate the text crate design\n☐ Decide how to split the Buffer trait".into()),
                result_lines: 2,
                diffs: Vec::new(),
                parent: None,
            },
            Entry::Agent(
                r#"## Conclusion: MVP uses **ropey**

Zed's `text` crate is a **sum-tree** designed for CRDT (collaborative editing), whose complexity is not justified for a solo-editing MVP.

- `ropey` has a stable API and good docs
- Undo history can be kept independent of the rope → low migration cost
- Making `Buffer` a trait allows swapping it later

```rust
pub trait Buffer {
    fn insert(&mut self, offset: usize, text: &str);
}
```

We can still move to a sum-tree design later."#
                    .into(),
            ),
        ],
    };
    vec![
        rope,
        Thread::empty("tab color coding", 1),
        Thread::empty("gpui startup", 2),
    ]
}
