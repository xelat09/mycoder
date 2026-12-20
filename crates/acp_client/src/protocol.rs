//! UI-independent reductions of ACP protocol types and config/update mapping.

use super::*;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthChoice {
    /// The id returned by [`SessionCommand::Authenticate`].
    pub id: String,
    /// Display name given by the agent (not translated).
    pub name: String,
}

/// Choice types for permission requests (for UI styling; simplified ACP `PermissionOptionKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PermissionKind {
    /// Allowed only this time.
    Allow,
    /// Always allow (remember).
    AllowAlways,
    /// Rejected only this time.
    Reject,
    /// Always deny (remember).
    RejectAlways,
    /// Unknown (protocol extension). Serve in neutral style.
    Other,
}

/// One option for the permission request (Allow/Always Allow/Deny, etc.). UI makes it a button.
#[derive(Debug, Clone)]
pub struct PermissionChoice {
    pub label: String,
    pub kind: PermissionKind,
}

/// Semantic category of session setting option (UI divides it into model, amount of thought, and other).
/// Simplify ACP `SessionConfigOptionCategory` (ModelConfig and unknown categories are folded into `Other`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConfigCategory {
    /// Model selection.
    Model,
    /// Thinking/reasoning level (equivalent to effort).
    ThoughtLevel,
    /// Permission mode. Claude Code and codex-acp advertise the same thing twice as `session/set_mode`'s modes
    /// Therefore, no UI is displayed (authority mode is handled by modes/O16).
    Mode,
    /// Others (Fast mode, Codex Collaboration mode, etc.).
    Other,
}

/// Value of the setting. select is **value_id**, boolean is on / off (`session/set_config_option`'s
///`type: "boolean"`). Only this form is used for saving, comparing, and sending, and the display name is only used for drawing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConfigValue {
    /// select value_id(`opus[1m]` / `xhigh`).
    Id(String),
    /// boolean on / off.
    Bool(bool),
}

impl ConfigValue {
    /// Form written in the configuration file (`agent_config_defaults`). select is value_id, boolean is `true` / `false`.
    pub fn to_stored(&self) -> String {
        match self {
            ConfigValue::Id(value_id) => value_id.clone(),
            ConfigValue::Bool(on) => on.to_string(),
        }
    }

    pub(crate) fn to_acp(&self) -> v1::SessionConfigOptionValue {
        match self {
            ConfigValue::Id(value_id) => v1::SessionConfigOptionValue::value_id(value_id.clone()),
            ConfigValue::Bool(on) => v1::SessionConfigOptionValue::boolean(*on),
        }
    }
}

/// One choice of select. `value_id` is the key for saving, comparing, and sending, and `name` / `description` are for drawing only.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigChoice {
    pub value_id: String,
    pub name: String,
    /// The description given by the agent (if it's Claude Code's default model, it's the name of the model actually used).
    pub description: Option<String>,
}

/// Setting type and current value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConfigKind {
    /// Multiple choice (model, amount of thinking, collaboration mode, etc.). `current` is value_id.
    Select {
        current: String,
        choices: Vec<ConfigChoice>,
    },
    /// on / off (Fast mode, etc.).
    Boolean { current: bool },
}

/// One setting that the agent advertises (model, thinking level, Fast mode, etc.).
/// ACP A UI-independent reduction of `SessionConfigOption`. The UI only shows this as an option (do not fabricate it).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigOption {
    pub config_id: String,
    /// Display name of the setting (`Fast mode`). For drawing only.
    pub name: String,
    /// Setting description. Claude Code's Fast mode also adds the reason here when it cannot be used.
    pub description: Option<String>,
    pub category: ConfigCategory,
    pub kind: ConfigKind,
}

impl ConfigOption {
    /// Current value.
    pub fn current(&self) -> ConfigValue {
        match &self.kind {
            ConfigKind::Select { current, .. } => ConfigValue::Id(current.clone()),
            ConfigKind::Boolean { current } => ConfigValue::Bool(*current),
        }
    }

    /// Select options (boolean is empty).
    pub fn choices(&self) -> &[ConfigChoice] {
        match &self.kind {
            ConfigKind::Select { choices, .. } => choices,
            ConfigKind::Boolean { .. } => &[],
        }
    }

    /// Can you send `value` to this setting? select only when it exactly matches the advertised value_id
    /// (unreliable due to display name or similar spelling), boolean can be on or off.
    pub fn offers(&self, value: &ConfigValue) -> bool {
        match (&self.kind, value) {
            (ConfigKind::Select { choices, .. }, ConfigValue::Id(value_id)) => {
                choices.iter().any(|choice| choice.value_id == *value_id)
            }
            (ConfigKind::Boolean { .. }, ConfigValue::Bool(_)) => true,
            _ => false,
        }
    }

    /// Read back the value ([`ConfigValue::to_stored`]) written in the configuration file according to this configuration type.
    /// If the type does not match or the value does not exist in the advertisement, `None` (= do not send and leave the agent's current value as is).
    pub fn value_from_stored(&self, stored: &str) -> Option<ConfigValue> {
        let value = match &self.kind {
            ConfigKind::Select { .. } => ConfigValue::Id(stored.to_string()),
            ConfigKind::Boolean { .. } => ConfigValue::Bool(stored.parse().ok()?),
        };
        self.offers(&value).then_some(value)
    }
}

/// Diff of file edits included in permission request (for accept/reject diff review).
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct PermissionDiff {
    pub path: String,
    /// Content before change (`None` for new file).
    pub old_text: Option<String>,
    pub new_text: String,
}

/// Type of tool call (UI-independent copy of ACP `ToolKind`). Used for display branching.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolCallKind {
    Read,
    Edit,
    Delete,
    Move,
    Search,
    Execute,
    Think,
    Fetch,
    Other,
}

/// 1 Tool call information (`ToolCall` = start / `ToolCallUpdate` = update reduced to UI-independent).
/// Materials for displaying "what was done, which file, before/after, and output" in the transcript.
/// Upon update, unchanged fields arrive as None/empty (=deferral).
#[derive(Debug, Clone)]
pub struct ToolCallInfo {
    /// Correlation ID (connecting start and update).
    pub id: String,
    /// Human-readable title (e.g. "Edit src/main.rs"). For updates, it may be None.
    pub title: Option<String>,
    pub kind: Option<ToolCallKind>,
    /// File (path) touched.
    pub locations: Vec<String>,
    /// Differences in file editing (Edit type. before/after).
    pub diffs: Vec<PermissionDiff>,
    /// Main text such as execution output (Bash output, summary, etc.).
    pub output: Option<String>,
    /// Completed? (Some(true)=success / Some(false)=failure/None=in progress/unknown).
    pub completed: Option<bool>,
    /// For subagent steps, the correlation ID (O17) of the parent tool call running it.
    /// Put Claude on `_meta.claudeCode.parentToolUseId` (Task / Agent tool id).
    pub parent: Option<String>,
}

/// Plan 1 item status (copy of ACP `PlanEntryStatus`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlanStatus {
    /// Not started yet.
    Pending,
    /// In progress (● thread color in the UI).
    InProgress,
    /// completion.
    Completed,
}

/// Agent execution plan 1 item (ACP copy of `SessionUpdate::Plan`/M12-9).
/// The plan arrives as a **full replacement** every time (not as a difference).
#[derive(Debug, Clone)]
pub struct PlanItem {
    pub content: String,
    pub status: PlanStatus,
}

/// One slash command advertised by the agent (simplification of ACP `AvailableCommand`/O2).
/// Composer's `/` completion sorts name, description, and argument hints. The call is a plain text prompt of `/{name} args`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SlashCommand {
    /// Command name (not including the leading `/`). Example: `compact` / Claude's MCP prompt is `mcp:server:cmd` /
    /// Codex skill is `$name`.
    pub name: String,
    pub description: String,
    /// Argument input hint (`input: Unstructured { hint }`). The command that takes no arguments is `None`.
    pub hint: Option<String>,
}

/// The state of the agent's "goal" (`/goal`). Claude / Codex sent by `SessionInfoUpdate._meta.goal`
/// Simplified extension of `status` (unknown value is [`GoalStatus::Other`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GoalStatus {
    Active,
    Paused,
    Blocked,
    Complete,
    /// It stopped at the usage limit/budget limit (`usageLimited` / `budgetLimited` → `limited` in Codex).
    Limited,
    Other,
}

/// Operation on target (O17). Codex can be used as the operation entrance (`controlMethod`) at `_meta.goal` in initialize.
/// Advertise operation (`actions`). `/goal <objective>`'s prompt is sufficient for setting a goal, so it will not be handled here.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GoalAction {
    Pause,
    Resume,
    Clear,
}

impl GoalAction {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            GoalAction::Pause => "pause",
            GoalAction::Resume => "resume",
            GoalAction::Clear => "clear",
        }
    }

    pub(crate) fn parse(action: &str) -> Option<Self> {
        match action {
            "pause" => Some(GoalAction::Pause),
            "resume" => Some(GoalAction::Resume),
            "clear" => Some(GoalAction::Clear),
            _ => None,
        }
    }
}

/// From `_meta.goal` of initialize (operation entry, usable operations). The only entrance is the extension method (starting with `_`)
/// Receive (do not call standard methods based on advertisements). None if there are no usable operations.
pub(crate) fn goal_controls(meta: Option<&v1::Meta>) -> Option<(String, Vec<GoalAction>)> {
    let goal = meta?.get("goal")?;
    let method = goal
        .get("controlMethod")?
        .as_str()
        .filter(|method| method.starts_with('_'))?
        .to_string();
    let actions: Vec<GoalAction> = goal
        .get("actions")?
        .as_array()?
        .iter()
        .filter_map(|action| action.as_str().and_then(GoalAction::parse))
        .collect();
    (!actions.is_empty()).then_some((method, actions))
}

/// The target that the agent is chasing (stand at `/goal <objective>`/O2). Output in one line above composer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentGoal {
    pub objective: String,
    pub status: GoalStatus,
}

/// 1 field for Elicitation (Multiple choice question). 1 property of `ElicitationSchema` in ACP
/// A UI-independent reduction of (single selection = string with enum/oneOf / multiple selection = array with anyOf).
#[derive(Debug, Clone)]
pub struct ElicitationField {
    /// Property name on the schema (will be the key of the response content).
    pub name: String,
    /// Display label (property title, name if not available).
    pub label: String,
    /// Choices.
    pub options: Vec<ElicitationChoice>,
    /// Multiple selection (array property with true = ACP; response is returned in `StringArray`).
    pub multi: bool,
    /// Property name (O17) in the free entry Other field attached to this question. If so, the UI will be below the options.
    /// Displays an input field and returns the written character with **this name** (you can return both the selection and the selection. How to read it is
    /// Agent side: Claude's AskUserQuestion is "written without choosing = answer" if it is a single choice.
    /// "selected and written = a note to be added to the selection", if multiple selections, add to the selection).
    pub custom_answer: Option<String>,
}

/// 1 choice of Elicitation (ACP `EnumOption` / `enum` value reduction).
#[derive(Debug, Clone)]
pub struct ElicitationChoice {
    /// Value to return in response (`const`).
    pub value: String,
    /// Display name (value itself if `title`, `enum` value).
    pub title: String,
    /// Additional explanation (if any).
    pub description: Option<String>,
}

/// Streaming event sent to the UI (a simplified version of `SessionUpdate` from ACP that is UI-independent).
/// agent_panel receives this and updates the transcript sequentially.
#[derive(Debug, Clone)]
pub enum AgentEvent {
    /// Incremental text for agent body (`AgentMessageChunk`).
    AgentChunk(String),
    /// Thought Incremental Text (`AgentThoughtChunk`).
    ThoughtChunk(String),
    /// Start of tool call (`ToolCall`). Includes title, type, files touched, differences, and output.
    ToolStarted(ToolCallInfo),
    /// Update tool call (`ToolCallUpdate`). The output, difference, and completion status after execution will be delivered later.
    /// Link to the starting entry with `id`.
    ToolUpdated(ToolCallInfo),
    /// Update context usage (`UsageUpdate`). `used`/`size` is the number of tokens.
    Usage { used: u64, size: u64 },
    /// Cumulative cost of conversation (`UsageUpdate.cost`, O11). Claude collects the cumulative total of all conversations for each turn result.
    /// Send (estimated Claude Code). The UI counts the number of turns based on the difference from the previous time (carried over from `session/load`)
    /// The first value of the conversation includes past minutes that remain in the transcript).
    SessionCost { amount: f64, currency: String },
    /// Rate limit notification (O11). Claude sends in `usage_update._meta["_claude/rateLimit"]`.
    /// Per-account value. Not all windows may be included in one notification, so the recipients will be changed for each window.
    RateLimits(usage::RateLimits),
    /// Connector connection status of claude.ai (`system/init` at the beginning of the turn)
    /// Only sessions that set [`preset::SessionPreset::watch_connectors`]).
    Connectors(ConnectorReport),
    /// None of the connectors worked, so I folded this turn, woke up Claude, and gave him the same instructions.
    /// Re-sending (UI continues the turn and only issues one word).
    ConnectorsReconnecting,
    /// Even after restarting it, it was not connected to the connector. This turn proceeds without a connector.
    ConnectorsUnavailable,
    /// Tokens used in the turn (`PromptResponse._meta.quota`, O11). Play just before `TurnEnded`.
    TurnUsage(usage::TurnTokens),
    /// List of authority modes advertised by the agent Current mode (at the start of the session). `(mode_id, display name)`.
    Modes {
        modes: Vec<(String, String)>,
        current: String,
    },
    /// The current mode has changed (`CurrentModeUpdate`). mode_id.
    ModeChanged(String),
    /// Configuration options advertised by the agent (model, thinking level, etc.). At session start At change.
    /// Even if it is empty, it is sent with the meaning of ``advertisement included (=actual reflection is possible)''. The UI replaces the corresponding selector with an actual option.
    Configs(Vec<ConfigOption>),
    /// Agent asked for permission to run tool/edit file (`session/request_permission`).
    /// Reply by sending **selected option index** to `respond`. Dropping the sender is treated as a cancellation.
    /// During this event, the turn is blocking on the agent side (does not proceed until it responds).
    PermissionRequest {
        title: String,
        /// Type of tool (read/write/execute/web…). If the agent doesn't say so, `None`.
        kind: Option<ToolCallKind>,
        /// Where this tool call touches (`locations` and the diff path, plus the rawInput
        /// `file_path` / `path`. (no duplicates). Chat mode is now set to "Chat folder/Passed"
        /// Determine whether it is a file or not (`chat_core::policy`). **ACP does not carry the tool name**, so
        /// The only material for judgment is `kind` and here.
        paths: Vec<String>,
        diffs: Vec<PermissionDiff>,
        /// Format the actual argument (rawInput) of tools without Diff (Bash/Fetch/MCP, etc.) with JSON. before approval
        /// Be sure to visualize "what is executed" (tool poisoning countermeasures/ACP
        raw_input: Option<String>,
        options: Vec<PermissionChoice>,
        /// The id of the tool call for which permission is being sought (same as the `ToolStarted` that arrived earlier). untitled request
        /// (codex-acp's MCP approval) now pulls the title of the previous call.
        tool_call_id: String,
        /// Approval of MCP's tool call ([`is_mcp_tool_request`])? codex-acp does this with type "execution"
        /// Since it is sent, it cannot be distinguished from shell by type alone.
        mcp_tool: bool,
        respond: mpsc::UnboundedSender<usize>,
    },
    /// Total agent execution plan (`SessionUpdate::Plan`). The UI will be replaced and reflected in the permanent checklist.
    Plan(Vec<PlanItem>),
    /// List of slash commands available to agents (`AvailableCommandsUpdate`). **Full quantity replaced every time it arrives**
    /// (not a difference). It usually arrives immediately after `session/new` / `session/load` = **Waiting**, so
    /// [`run_session_on`] reads update even while waiting.
    Commands(Vec<SlashCommand>),
    /// The conversation name has changed (`SessionInfoUpdate.title`). `None` = Agent deleted name (null).
    /// `SessionInfoUpdate` (notification with only `_meta`) that does not include a name will not be sent. Claude ends his turn.
    /// It will be sent in a few seconds (waiting).
    TitleChanged(Option<String>),
    /// The goal (`/goal`) has changed (`SessionInfoUpdate._meta.goal`). `None` = Target disappeared.
    GoalChanged(Option<AgentGoal>),
    /// The operation (O17) on the target that this agent receives. A session was opened only for the agent who advertised.
    /// Once immediately after (after SessionStarted).
    GoalControls(Vec<GoalAction>),
    /// The agent asked a question with choices (elicitation form). **Only supports multiple choice fields**
    /// Forms containing text/numeric values/true/false are immediately Declined without being displayed on the UI (played with the handler below).
    /// Sending a group of **(name, list of selected values)** to `respond` causes Accept, and sending `None` causes Decline.
    /// Single selection field has one element, multiple selection has zero or more elements. The free input answer is
    /// Put it in the same group as `(field.custom_answer, [text entered])` (O17). Cancel with drop.
    ElicitationRequest {
        message: String,
        fields: Vec<ElicitationField>,
        respond: mpsc::UnboundedSender<Option<Vec<(String, Vec<String>)>>>,
    },
    /// The prompt was actually sent to the agent (start of turn). The UI will now set `running`.
    /// If only the optimistic UI (set when sending) is used, the prompt that was piled up during generation and deferred will be
    /// When running, no one can restore running and it becomes "idle display even though it is being generated". Actual transmission of ACP is considered positive.
    TurnStarted,
    /// 1 turn (prompt → response) is completed (`StopReason`). Distinguish between normal completion/abortion with `reason`.
    TurnEnded { reason: TurnEnd },
    /// Error (connection disconnection, protocol error, startup failure, etc.).
    Failed(String),
    /// The agent returns `auth_required` (`-32000`) and advertises a way to log in with ACP
    /// (plays only when [`SessionPreferences::login_prompt`]). UI lets you choose the method
    /// Send [`SessionCommand::Authenticate`]. `detail` = Reason why the previous login failed.
    /// Discard the prompt that arrived while waiting for login, and return the discarded message to the UI with this event (do not leave it as it is being generated).
    AuthRequired {
        choices: Vec<AuthChoice>,
        detail: Option<String>,
    },
    /// Login URL issued by the agent to standard error during login (only displayed on screen, not saved).
    AuthLoginUrl(String),
    /// Login succeeded. The session is open (and remains open). The UI resends the last utterance.
    AuthLoginCompleted,
    /// It's not a failure, but it's news that I don't want to proceed with silently (such as not being able to hand over the MCP server). 1 line in transcript
    /// Just issue it, do not touch the turn state (running / auth_required).
    Notice(String),
    /// Names of variables not read from `.mycoder/task.env` in the repository since this is a session passing the key for the connection
    /// (Name order, issue #38 H3, [`connections::guarded_from_task_env`]). The UI puts this into words (one line in the transcript).
    TaskEnvSkipped(Vec<String>),
    /// History played by `session/load` (O15). Only when [`SessionPreferences::replay_history`], load is
    /// If successful, play once just before [`AgentEvent::SessionStarted`]. `items` is the oldest/largest
    /// [`history::REPLAY_KEEP`] items, where `omitted` is the number of previously discarded items.
    HistoryReplayed {
        items: Vec<history::ReplayItem>,
        omitted: usize,
    },
    /// Session opened (immediately after `session/new` or `session/load`, before Modes/Configs).
    /// `session_id` is the key to the conversation on the agent side. The UI goes to the thread, and then this thread's
    /// Pass to [`SessionPreferences::resume`] when restarting the agent.
    /// `resumed` = `session/load` carried over the previous conversation (false means a new session).
    SessionStarted {
        session_id: String,
        resumed: bool,
        /// Agent is advertising `loadSession` = Even if you close this session, next time with the same id
        /// You can take over the conversation. The UI says that this is only the `true` thread, and you can stop agents that are not in use.
        /// (Turning off an agent that doesn't advertise loses the context of the conversation).
        resumable: bool,
        /// Agent is advertising an insert (`_session/steering`) into the turn it is running
        /// ([`steering_supported`]). The UI says this only sends [`SessionCommand::Steer`] to the thread of `true`,
        /// For other cases, change to "Suspend → Resend".
        steerable: bool,
    },
    /// Result of merge ([`SessionCommand::Steer`]). Exactly once for each `Steer` sent (when the session is
    /// except when finished). Arrives both during the active turn and after the turn has closed (at the end of the turn)
    /// The agent's answer will be sent after the turn).
    Steered { id: u64, outcome: SteerOutcome },
    /// The transport with the agent is closed (process terminated/SSH disconnected). **Session ends after this**
    /// ([`run_session_on`] returns and also closes the event channel). If the turn is in progress, the UI displays the turn.
    /// Fold, subsequent transmissions launch a new session. It also arrives while you are on standby (to keep an eye on EOF while you are on standby).
    SessionLost,
    /// The agent started and finished immediately (before opening a session). How it ends and the end of stderr on the screen
    /// For display only, **not saved or logged** ([`AgentExited`]). [`run_session_on`] emits this
    /// and then returns with the same [`AgentExited`] error (the UI turns that error into a `Failed` message).
    ExitedAtStartup(AgentExited),
}

/// The agent started and finished immediately (before `session/new` finished). The reason is that the agent writes stderr
/// The end you wrote. [`run_session_on`] returns with this type of error.
///
/// **`Display` does not contain stderr** — Error sentences can appear in the logs and saved transcripts, so the secret is
/// Stderr that can be mixed is output only to the screen (UI that reads [`Self::stderr`]). The stderr line passed to the agent
/// The value of the secret name in env and the well-known key shape are hidden ([`mask_secrets`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentExited {
    /// Exit code (`None` if not terminated by a signal, etc.).
    pub code: Option<i32>,
    /// Ended signal (unix only/`None` if you don't know).
    pub signal: Option<i32>,
    /// End of stderr (oldest first, with upper limit, hidden).
    pub stderr: Vec<String>,
}

impl std::fmt::Display for AgentExited {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match (self.code, self.signal) {
            (Some(code), _) => write!(
                formatter,
                "The agent started and then exited immediately (exit code {code})"
            ),
            (None, Some(signal)) => {
                write!(formatter, "Agent started and then exited (signal {signal})")
            }
            (None, None) => write!(formatter, "The agent started and then closed immediately"),
        }
    }
}

impl std::error::Error for AgentExited {}

/// How the turn ends (simplification of ACP `StopReason`). Used to indicate "Complete/Abort" on the UI.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TurnEnd {
    /// Normal completion or upper limit reached (`EndTurn` / `MaxTokens` / `MaxTurnRequests`).
    Completed,
    /// Interruption (`Refusal` / `Cancelled`) = ending that requires the user's attention. The completion sound does not sound.
    Interrupted,
}

/// Result of merge (`_session/steering`). A simplified version of `outcome` for the agent's response.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SteerOutcome {
    /// Entered a running turn (`injected`). The reply flows as a continuation of the same turn.
    Injected,
    /// The agent has started a new turn for himself (`startedNewTurn`). The message arrived, but mycoder
    /// Not the sent `session/prompt`'s turn = the end of that turn is not known.
    /// Adapters that do not read `idleBehavior: promptRequired` (codex-acp 1.13.1) will
    /// Occurs only when an inset is received (ARCHITECTURE §7.6).
    StartedTurn,
    /// There were no running turns (`promptRequired` or an insert that arrived while waiting). The text has not arrived**
    /// = Retransmit as normal transmission.
    TurnOver,
    /// Could not insert (no advertisement, error response, unknown outcome). The text has not arrived. With a reason.
    Refused(String),
}

/// One image to accompany the prompt (image block of ACP).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PromptImage {
    /// `image/png` etc.
    pub mime_type: String,
    /// Contents (base64).
    pub data: String,
}

/// UI → Instructions to resident session (received by [`run_session`] on a single channel).
#[derive(Debug, Clone)]
pub enum SessionCommand {
    /// Send prompt.
    Prompt(String),
    /// Log in using the method (id) of [`AgentEvent::AuthRequired`] (`authenticate` of ACP).
    Authenticate(String),
    /// Prompt with image (pasted screenshot/dropped image). The agent
    /// If `promptCapabilities.image` is not advertised, the image will be dropped and a line will be sent to that effect.
    PromptWithImages {
        text: String,
        images: Vec<PromptImage>,
    },
    /// Interrupt a running turn (`session/cancel` notification). The agent is
    /// Since the turn is folded at `StopReason::Cancelled`, `TurnEnded { Interrupted }` is delivered to the UI.
    /// The turn loop waits at the same time as `read_update` because it needs to be received during the turn.
    Cancel,
    /// Change the permission mode (`session/set_mode`. The argument is mode_id).
    SetMode(String),
    /// Change configuration options (model, thinking level, Fast mode, etc.) (`session/set_config_option`).
    SetConfig {
        config_id: String,
        value: ConfigValue,
    },
    /// Pause/resume/cancel the goal (agent advertised extension method O17).
    /// Send without waiting even during a turn (use this when you want to stop the turn the target is running on its own).
    Goal(GoalAction),
    /// Insert a statement into the turn being executed (ACP extension `_session/steering`/ARCHITECTURE §7.6). turn
    /// Don't stop. The result is returned as [`AgentEvent::Steered`] of the same `id`. When `TurnOver` / `Refused`
    /// Since the statement has not arrived, it is the UI's responsibility to resend it (this layer does not automatically change to `session/prompt`).
    /// Don't send the amount that arrived while you were waiting and `TurnOver`.
    Steer {
        id: u64,
        text: String,
        images: Vec<PromptImage>,
    },
}

/// Reduce the `SessionConfigOption` group of ACP to UI independent [`ConfigOption`] (select and boolean).
pub(crate) fn map_config_options(options: &[v1::SessionConfigOption]) -> Vec<ConfigOption> {
    options.iter().filter_map(map_config_option).collect()
}

pub(crate) fn map_config_option(option: &v1::SessionConfigOption) -> Option<ConfigOption> {
    let category = match &option.category {
        Some(v1::SessionConfigOptionCategory::Model) => ConfigCategory::Model,
        Some(v1::SessionConfigOptionCategory::ThoughtLevel) => ConfigCategory::ThoughtLevel,
        Some(v1::SessionConfigOptionCategory::Mode) => ConfigCategory::Mode,
        _ => ConfigCategory::Other,
    };
    let choice = |option: &v1::SessionConfigSelectOption| ConfigChoice {
        value_id: option.value.to_string(),
        name: option.name.clone(),
        description: option.description.clone(),
    };
    let kind = match &option.kind {
        v1::SessionConfigKind::Select(select) => ConfigKind::Select {
            current: select.current_value.to_string(),
            choices: match &select.options {
                v1::SessionConfigSelectOptions::Ungrouped(options) => {
                    options.iter().map(choice).collect()
                }
                v1::SessionConfigSelectOptions::Grouped(groups) => groups
                    .iter()
                    .flat_map(|group| group.options.iter().map(choice))
                    .collect(),
                _ => Vec::new(),
            },
        },
        // Fast mode is advertised to receive boolean in initialize ([`initialize_request`]), so Fast mode is
        // Arrives as boolean instead of select on / off.
        v1::SessionConfigKind::Boolean(boolean) => ConfigKind::Boolean {
            current: boolean.current_value,
        },
        // Don't send out types you don't know yet (free input in the future, etc.) = Don't create values ​​that can't be sent.
        _ => return None,
    };
    Some(ConfigOption {
        config_id: option.id.to_string(),
        name: option.name.clone(),
        description: option.description.clone(),
        category,
        kind,
    })
}

/// One preference ([`SessionPreferences`]) to match immediately after opening the session.
pub(crate) enum ConfigWish<'a> {
    /// Model/thought amount (display name or value_id/ignoring case).
    Category(ConfigCategory, &'a str),
    /// Other settings (config_id of ACP and saved values).
    Stored(&'a str, &'a str),
}

/// Result of [`find_config_choice`] / [`find_stored_config`]: which value of which setting to send, whether it is already current or not.
pub(crate) struct PreferredConfig {
    pub(crate) config_id: String,
    pub(crate) value: ConfigValue,
    /// The agent's current already has this value (= there is no need to send it).
    pub(crate) is_current: bool,
}

/// Subtract the desired thread (display name or value_id, ignoring case) from the agent's advertisement list.
/// There is no advertisement in the corresponding category / If it is not an option, `None` (= leave the agent default).
pub(crate) fn find_config_choice(
    configs: &[ConfigOption],
    category: ConfigCategory,
    desired: &str,
) -> Option<PreferredConfig> {
    let config = configs.iter().find(|config| config.category == category)?;
    let choice = config.choices().iter().find(|choice| {
        choice.name.eq_ignore_ascii_case(desired) || choice.value_id.eq_ignore_ascii_case(desired)
    })?;
    let value = ConfigValue::Id(choice.value_id.clone());
    Some(PreferredConfig {
        config_id: config.config_id.clone(),
        is_current: value == config.current(),
        value,
    })
}

/// Do not advertise settings outside authority mode, model, amount of thought ([`ConfigCategory::Other`]) and ACP modes
/// Issued by agent (`build` / `plan` of OpenCode) as config option
/// Subtract [`ConfigCategory::Mode`]'s wishes (ACP's config_id and saved value) from the ad.
/// Settings that are not in the advertisement, values ​​that do not match the type (such as `true` in select), and value_id that are not in the options are
/// `None` (do not send).
pub(crate) fn find_stored_config(
    configs: &[ConfigOption],
    config_id: &str,
    stored: &str,
) -> Option<PreferredConfig> {
    let config = configs.iter().find(|config| {
        config.config_id == config_id
            && matches!(
                config.category,
                ConfigCategory::Other | ConfigCategory::Mode
            )
    })?;
    let value = config.value_from_stored(stored)?;
    Some(PreferredConfig {
        config_id: config.config_id.clone(),
        is_current: value == config.current(),
        value,
    })
}

/// ACP's `AvailableCommand` to [`SlashCommand`]. Currently, the only input type is Unstructured (hint string).
pub(crate) fn slash_command_from(command: v1::AvailableCommand) -> SlashCommand {
    let hint = match command.input {
        Some(v1::AvailableCommandInput::Unstructured(input)) => {
            Some(input.hint).filter(|hint| !hint.trim().is_empty())
        }
        _ => None,
    };
    SlashCommand {
        name: command.name,
        description: command.description,
        hint,
    }
}

/// Value of `_meta.goal` to [`AgentGoal`]. Null/Things without a purpose statement are "no goal" (`None`).
/// The shape is common between Claude (goal extension of `claude-agent-acp`) and Codex (`codex-acp`)
/// `{ objective, status, … }`。
pub(crate) fn goal_from_meta(goal: &serde_json::Value) -> Option<AgentGoal> {
    let objective = goal.get("objective")?.as_str()?.trim();
    if objective.is_empty() {
        return None;
    }
    let status = match goal.get("status").and_then(serde_json::Value::as_str) {
        Some("active") | None => GoalStatus::Active,
        Some("paused") => GoalStatus::Paused,
        Some("blocked") => GoalStatus::Blocked,
        Some("complete") => GoalStatus::Complete,
        Some("limited") => GoalStatus::Limited,
        Some(_) => GoalStatus::Other,
    };
    Some(AgentGoal {
        objective: objective.to_string(),
        status,
    })
}

/// Bridge `session/request_permission` to the UI and respond.
/// Stream the title, editing difference, and options with [`AgentEvent::PermissionRequest`], and use the **subscript** selected by the UI.
/// Receive via `respond` and return `Selected(option_id)`. `Cancelled` when UI drops sender.
/// Copy `ToolKind` of ACP to [`ToolCallKind`] that is independent of UI (unknown value is Other).
pub(crate) fn map_tool_kind(kind: v1::ToolKind) -> ToolCallKind {
    match kind {
        v1::ToolKind::Read => ToolCallKind::Read,
        v1::ToolKind::Edit => ToolCallKind::Edit,
        v1::ToolKind::Delete => ToolCallKind::Delete,
        v1::ToolKind::Move => ToolCallKind::Move,
        v1::ToolKind::Search => ToolCallKind::Search,
        v1::ToolKind::Execute => ToolCallKind::Execute,
        v1::ToolKind::Think => ToolCallKind::Think,
        v1::ToolKind::Fetch => ToolCallKind::Fetch,
        _ => ToolCallKind::Other,
    }
}

/// Extract the file editing difference (before/after) from the tool contents (same extraction as the authority card).
pub(crate) fn tool_diffs(content: &[v1::ToolCallContent]) -> Vec<PermissionDiff> {
    content
        .iter()
        .filter_map(|item| match item {
            v1::ToolCallContent::Diff(diff) => Some(PermissionDiff {
                path: diff.path.display().to_string(),
                old_text: diff.old_text.clone(),
                new_text: diff.new_text.clone(),
            }),
            _ => None,
        })
        .collect()
}

/// Concatenate and extract the main text (Bash output, Read summary, etc.) from the tool contents.
pub(crate) fn tool_output(content: &[v1::ToolCallContent]) -> Option<String> {
    let mut text = String::new();
    for item in content {
        if let v1::ToolCallContent::Content(block) = item {
            if let v1::ContentBlock::Text(chunk) = &block.content {
                if !text.is_empty() {
                    text.push('\n');
                }
                text.push_str(&chunk.text);
            }
        }
    }
    (!text.is_empty()).then_some(text)
}

/// Get the list of paths of files touched by the tool.
pub(crate) fn tool_locations(locations: &[v1::ToolCallLocation]) -> Vec<String> {
    locations
        .iter()
        .map(|location| location.path.display().to_string())
        .collect()
}

/// Set tool completion status to bool (success=Some(true) / failure=Some(false) / in progress=None).
pub(crate) fn tool_completed(status: v1::ToolCallStatus) -> Option<bool> {
    match status {
        v1::ToolCallStatus::Completed => Some(true),
        v1::ToolCallStatus::Failed => Some(false),
        _ => None,
    }
}
