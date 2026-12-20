//! acp_client — Connection layer (M4) that wraps Claude Code in ACP (Agent Client Protocol).
//!
//! ROADMAP M4: Start `claude-agent-acp` as a child process and talk with ACP. This layer consists of connections, sessions,
//! Responsible for sending prompts/receiving updates, and drives the UI (agent_panel) over the channel.
//! First of all, **Start initialize handshake** (= the foundation of "connecting"). session/prompt continues.
//!
//! Runtime verification: `claude-agent-acp` binary Claude authentication required (live verified in real environment).
// Clippy baseline: type_complexity: GPUI callbacks and protocol payloads intentionally carry wide tuple types.
#![allow(clippy::type_complexity)]

pub mod codex_limits;
pub mod connections;
pub mod connector;
pub mod custom;
pub mod deploy;
pub mod history;
mod install;
pub mod mcp;
pub mod preset;
pub mod readiness;
pub mod registry;
pub mod setup;
pub mod usage;

use acp::schema::ProtocolVersion;
use acp::v1::schema as v1;
use acp::v1::SessionMessage;
use agent_client_protocol as acp;
use anyhow::{Context as _, Result};
use futures::channel::mpsc;
use futures::{FutureExt, StreamExt};
use host::{CommandSpec, Host, LocalHost};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::sync::{OnceLock, RwLock};
use std::time::Duration;

pub use custom::{
    Agent, AgentCatalog, CustomAgent, CustomAgentSpec, CustomLaunch, DeployOutcome, LaunchError,
    LaunchPlan,
};

/// One of the login methods advertised by the agent on `initialize`'s `authMethods`.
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

    fn to_acp(&self) -> v1::SessionConfigOptionValue {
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
    fn as_str(self) -> &'static str {
        match self {
            GoalAction::Pause => "pause",
            GoalAction::Resume => "resume",
            GoalAction::Clear => "clear",
        }
    }

    fn parse(action: &str) -> Option<Self> {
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
fn goal_controls(meta: Option<&v1::Meta>) -> Option<(String, Vec<GoalAction>)> {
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

/// Hidden characters (issued in place of secret values).
const MASK: &str = "••••";

/// It seems like the name of env has a secret (look at the name separated by `_`). usage fingerprint word
/// Among (`agent_panel::usage`'s `CREDENTIAL_WORDS`), only the words whose value itself is secret. Connection destination
/// Do not hide the location (URL/HOME) as it is necessary to read the reason.
fn is_secret_variable(name: &str) -> bool {
    const SECRET_WORDS: &[&str] = &[
        "KEY",
        "APIKEY",
        "TOKEN",
        "SECRET",
        "PASSWORD",
        "PASSWD",
        "CREDENTIAL",
        "CREDENTIALS",
        "AUTH",
        "OAUTH",
        "BEARER",
        "COOKIE",
        "HEADER",
        "HEADERS",
    ];
    name.to_ascii_uppercase()
        .split('_')
        .any(|word| SECRET_WORDS.contains(&word))
}

/// Hide something that seems secret from the stderr line: The value of the secret name (6 or more characters) from the env passed to the agent,
/// Well-known key shapes (16 or more characters such as `sk-…`, `ghp_…`, `xoxb-…`, `AKIA…`, `AIza…`, etc.) and the word after `Bearer`.
/// Since it is possible that some data may be missed, the premise is to display it only on the screen (not save it) even after turning it face down.
pub fn mask_secrets<'a>(
    lines: Vec<String>,
    env: impl IntoIterator<Item = (&'a String, &'a String)>,
) -> Vec<String> {
    let mut secrets: Vec<&str> = env
        .into_iter()
        .filter(|(name, value)| is_secret_variable(name) && value.chars().count() >= 6)
        .map(|(_, value)| value.as_str())
        .collect();
    // Disappear from the long value (if the short value is part of the long value, the long value will be missed).
    secrets.sort_by_key(|value| std::cmp::Reverse(value.len()));
    lines
        .into_iter()
        .map(|line| {
            let line = secrets
                .iter()
                .fold(line, |line, secret| line.replace(secret, MASK));
            mask_token_shapes(&line)
        })
        .collect()
}

/// Cover up the well-known key-shaped word and the word following `Bearer` (separators are spaces, quotation marks, `=`, `:`, `,`).
fn mask_token_shapes(line: &str) -> String {
    const PREFIXES: &[&str] = &[
        "sk-",
        "sk_",
        "ghp_",
        "gho_",
        "ghu_",
        "ghs_",
        "ghr_",
        "github_pat_",
        "glpat-",
        "xoxb-",
        "xoxp-",
        "xoxa-",
        "AKIA",
        "AIza",
    ];
    let is_delimiter =
        |character: char| character.is_whitespace() || "\"'`=:,;()[]{}<>".contains(character);
    let mut masked = String::with_capacity(line.len());
    let mut word = String::new();
    let mut after_bearer = false;
    let flush = |word: &mut String, masked: &mut String, after_bearer: &mut bool| {
        if word.is_empty() {
            return;
        }
        let shaped =
            word.chars().count() >= 16 && PREFIXES.iter().any(|prefix| word.starts_with(prefix));
        if shaped || *after_bearer {
            masked.push_str(MASK);
        } else {
            masked.push_str(word);
        }
        *after_bearer = word.eq_ignore_ascii_case("bearer");
        word.clear();
    };
    for character in line.chars() {
        if is_delimiter(character) {
            flush(&mut word, &mut masked, &mut after_bearer);
            masked.push(character);
        } else {
            word.push(character);
        }
    }
    flush(&mut word, &mut masked, &mut after_bearer);
    masked
}

/// If the session fails before opening, returns how it ended and the end of stderr if the child is finished (if it is still running)
/// If there is a silent hang or a discrepancy in ACP, then `None`). Immediately after the fall, the final collection and reading of stderr is done.
/// Since it may not be able to catch up, wait a little bit (maximum 1.5 seconds at the end, maximum 0.5 seconds for stderr).
async fn startup_exit(
    process: &mut host::HostProcess,
    env: &std::collections::HashMap<String, String>,
) -> Option<AgentExited> {
    let mut status = process.try_exit_status();
    for _ in 0..30 {
        if status.is_some() {
            break;
        }
        async_io::Timer::after(Duration::from_millis(50)).await;
        status = process.try_exit_status();
    }
    let status = status?;
    let tail = process.stderr_tail();
    let waiting = tail.clone();
    let closed = blocking::unblock(move || waiting.wait_closed(Duration::from_millis(500))).await;
    if !closed {
        eprintln!("I couldn't read the stderr of the agent that finished immediately after starting (the rest was thrown away)");
    }
    Some(AgentExited {
        code: status.code(),
        signal: status.signal(),
        stderr: mask_secrets(tail.lines(), env),
    })
}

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

/// The turn loop waits for 4 systems (update from agent / response from plug-in / prompt response / response from UI)
/// command). Make the return value of `select!` an owned type and close the borrowing of `session` and `command_rx` within the block.
enum TurnEvent {
    Update(Box<Result<SessionMessage, acp::Error>>),
    Command(Option<SessionCommand>),
    /// `_session/steering` response ([`Steering`]).
    Steered(Result<serde_json::Value, acp::Error>),
    /// `session/prompt` response = end of turn. `Ok` is StopReason, `Err` is API/agent side
    /// Failure (e.g. streaming disconnection). In either case, the session itself is alive.
    PromptFinished(Result<v1::PromptResponse, acp::Error>),
}

/// 4 systems that wait while waiting (between turns). Agents send updates even when they are idle
/// (List of commands immediately after `session/new`, conversation name added asynchronously after the turn, self-propelled target turn).
/// If you leave it unread, it will accumulate in the SDK channel, and will flow all together at the beginning of the next prompt, causing a delay.
enum IdleEvent {
    Update(Box<Result<SessionMessage, acp::Error>>),
    Command(Option<SessionCommand>),
    /// A plug-in response sent at the end of a turn (may arrive after the turn).
    Steered(Result<serde_json::Value, acp::Error>),
    /// Transport closed (process terminated/SSH disconnected).
    Closed,
}

/// Extension method for insertion into the running turn (`STEER_METHOD` of claude-agent-acp/codex-acp /
///`SESSION_STEERING_METHOD`). Advertising is [`steering_supported`].
const STEER_METHOD: &str = "_session/steering";

/// Is the **top level** `_meta.steering.supported` of initialize `true` (not inside `agentCapabilities`)?
/// claude-agent-acp 0.81.2 / codex-acp 1.13.1 advertises in this form. No ads except for `true`.
fn steering_supported(meta: Option<&v1::Meta>) -> bool {
    meta.and_then(|meta| meta.get("steering"))
        .and_then(|steering| steering.get("supported"))
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false)
}

/// params for `_session/steering`. `idleBehavior: promptRequired` says ``If there is no running turn
/// Don't start your own turn, return the sentence" request (claude-agent-acp complies, codex-acp 1.13.1 does not read).
/// Without this, the insertion sent at the end of the turn becomes a turn that mycoder does not know about.
#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct SteerParams {
    session_id: String,
    prompt: Vec<v1::ContentBlock>,
    #[serde(rename = "_meta")]
    meta: serde_json::Value,
}

/// `_session/steering`'s response to [`SteerOutcome`]. unknown outcome (such as `failed` in codex-acp) and
/// Treat error responses as "not received" (change to resend side = do not lose the sentence).
fn steer_outcome(response: Result<serde_json::Value, acp::Error>) -> SteerOutcome {
    match response {
        Ok(response) => match response.get("outcome").and_then(serde_json::Value::as_str) {
            Some("injected") => SteerOutcome::Injected,
            Some("startedNewTurn") => SteerOutcome::StartedTurn,
            Some("promptRequired") => SteerOutcome::TurnOver,
            Some(other) => SteerOutcome::Refused(format!("outcome: {other}")),
            None => SteerOutcome::Refused("There is no outcome".to_string()),
        },
        Err(error) => SteerOutcome::Refused(error.to_string()),
    }
}

/// Merge waiting for response. Send one file per session (codex-acp also handles one file per session),
/// Arrange the items that arrived while you were waiting in `waiting`. The future of the response watches the same thing whether it is a turn or a wait.
/// (responses sent at the end of the turn arrive after the turn).
struct Steering {
    /// The id of the plug-in waiting for a response (`Some` only while `response` is alive).
    in_flight: Option<u64>,
    response: futures::future::Fuse<
        futures::future::BoxFuture<'static, Result<serde_json::Value, acp::Error>>,
    >,
    waiting: std::collections::VecDeque<(u64, String, Vec<PromptImage>)>,
}

impl Steering {
    fn new() -> Self {
        Self {
            in_flight: None,
            response: futures::future::Fuse::terminated(),
            waiting: std::collections::VecDeque::new(),
        }
    }

    /// Received response: Stream the result to the UI. The caller takes the next minute from [`Self::waiting`].
    /// (Send if in turn, [`Self::release_waiting`] if in standby).
    fn settle(
        &mut self,
        response: Result<serde_json::Value, acp::Error>,
        event_tx: &mpsc::UnboundedSender<AgentEvent>,
    ) {
        if let Some(id) = self.in_flight.take() {
            let outcome = steer_outcome(response);
            if let SteerOutcome::Refused(reason) = &outcome {
                eprintln!("Merge not received: {reason}");
            }
            event_tx
                .unbounded_send(AgentEvent::Steered { id, outcome })
                .ok();
        }
    }

    /// The turn has closed: The part that was waiting (not sent yet) is not sent and is returned with "No turn".
    /// The part waiting for the response remains as is (it arrives while waiting).
    fn release_waiting(&mut self, event_tx: &mpsc::UnboundedSender<AgentEvent>) {
        for (id, _, _) in self.waiting.drain(..) {
            event_tx
                .unbounded_send(AgentEvent::Steered {
                    id,
                    outcome: SteerOutcome::TurnOver,
                })
                .ok();
        }
    }
}

/// Connection status of claude.ai's connectors (`claude.ai Gmail` etc.). The name remains the same as in Claude Code.
///
/// Claude Code retrieves the list of connectors immediately after startup, and if it fails to retrieve it (communication failure), during that process,
/// Do not retake. If there is no item in the list or all have failed, it means that it cannot be used in this process.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ConnectorReport {
    pub connected: Vec<String>,
    /// Still connecting (`ToolSearch` waits for connection, so it's not unusable).
    pub pending: Vec<String>,
    /// Could not connect (`failed`).
    pub failed: Vec<String>,
    /// You need to log in again (`needs-auth`). Even if I wake it up again, it won't fix it.
    pub needs_auth: Vec<String>,
}

impl ConnectorReport {
    /// Not one can be used in this process (not listed/all failed). It does not include information that is connected or requires login.
    pub fn none_usable(&self) -> bool {
        self.connected.is_empty() && self.pending.is_empty() && self.needs_auth.is_empty()
    }

    /// At least one in the list (this account has a connector).
    fn any_listed(&self) -> bool {
        !(self.connected.is_empty()
            && self.pending.is_empty()
            && self.failed.is_empty()
            && self.needs_auth.is_empty())
    }
}

/// Number of times (per instruction) to restart if the connector is unavailable.
const CONNECTOR_RESTARTS: usize = 2;

/// The time between waking up and sending the first instruction (only for sessions that watch the connector).
///
/// Claude Code retrieves the list of connectors after startup, so if you send it immediately after waking up, during that instruction
/// I can't see any (actual measurement 2026-11-09: 0 items in 0.7 seconds, some in 1.5 seconds, all in 3 seconds). Wake up again
/// Wait longer the second time — There are environments where the first communication after being left unattended is bounced for several seconds ECONNREFUSED.
/// (about 8 seconds on my Mac), but if I go to pick it up during that time, I'll miss it again.
fn connector_grace(restarts: usize) -> std::time::Duration {
    #[cfg(test)]
    if CONNECTORS_EXPECTED_FOR_TEST.get().is_some() {
        return std::time::Duration::ZERO;
    }
    std::time::Duration::from_secs(if restarts >= 2 { 8 } else { 3 })
}

#[cfg(test)]
thread_local! {
    /// For testing: Instead of the marked file (do not touch the user's data folder). No waiting time while standing.
    static CONNECTORS_EXPECTED_FOR_TEST: std::cell::Cell<Option<bool>> =
        const { std::cell::Cell::new(None) };
}

/// The "This account has a connector" sign. When the list is empty, check if you missed it or if it really doesn't exist.
/// Identify (don't restart the session of the missing person every time). Even if I wake it up again, if it's still empty, I'll erase it.
fn connectors_seen_marker() -> Option<std::path::PathBuf> {
    paths::data_dir().map(|dir| dir.join("claude-connectors-seen"))
}

fn connectors_expected() -> bool {
    #[cfg(test)]
    if let Some(expected) = CONNECTORS_EXPECTED_FOR_TEST.get() {
        return expected;
    }
    connectors_seen_marker().is_some_and(|marker| marker.exists())
}

fn remember_connectors(seen: bool) {
    #[cfg(test)]
    if CONNECTORS_EXPECTED_FOR_TEST.get().is_some() {
        CONNECTORS_EXPECTED_FOR_TEST.set(Some(seen));
        return;
    }
    let Some(marker) = connectors_seen_marker() else {
        return;
    };
    let result = if seen {
        if marker.exists() {
            return;
        }
        marker
            .parent()
            .map_or(Ok(()), std::fs::create_dir_all)
            .and_then(|()| std::fs::write(&marker, b""))
    } else {
        match std::fs::remove_file(&marker) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            other => other,
        }
    };
    if let Err(error) = result {
        eprintln!(
            "Unable to update connector mark ({}): {error}",
            marker.display()
        );
    }
}

/// Look at the list at the beginning of the turn and decide whether to wake up again.
#[derive(Debug, PartialEq, Eq)]
enum ConnectorVerdict {
    Fine,
    Restart,
    GiveUp,
}

fn judge_connectors(report: &ConnectorReport, expected: bool, restarts: usize) -> ConnectorVerdict {
    if !report.none_usable() || !expected {
        ConnectorVerdict::Fine
    } else if restarts < CONNECTOR_RESTARTS {
        ConnectorVerdict::Restart
    } else {
        ConnectorVerdict::GiveUp
    }
}

/// Notification (`emitRawSDKMessages`) where claude-agent-acp relays SDK's message as is.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, acp::JsonRpcNotification)]
#[notification(method = "_claude/sdkMessage")]
struct ClaudeSdkMessage {
    #[serde(rename = "sessionId")]
    session_id: String,
    message: serde_json::Value,
}

/// Extract the state of claude.ai's connector from `system/init` of SDK. `None` if not init.
fn connector_report(message: &serde_json::Value) -> Option<ConnectorReport> {
    let field = |key: &str| message.get(key).and_then(serde_json::Value::as_str);
    if field("type") != Some("system") || field("subtype") != Some("init") {
        return None;
    }
    let mut report = ConnectorReport::default();
    let servers = message
        .get("mcp_servers")
        .and_then(serde_json::Value::as_array)
        .into_iter()
        .flatten();
    for server in servers {
        let Some(name) = server.get("name").and_then(serde_json::Value::as_str) else {
            continue;
        };
        if !name.starts_with("claude.ai ") {
            continue;
        }
        let bucket = match server.get("status").and_then(serde_json::Value::as_str) {
            Some("connected") => &mut report.connected,
            Some("pending") => &mut report.pending,
            Some("needs-auth") => &mut report.needs_auth,
            // Connectors turned off by the user are not counted.
            Some("disabled") => continue,
            _ => &mut report.failed,
        };
        bucket.push(name.to_string());
    }
    Some(report)
}

/// Startup settings for the ACP agent (claude-agent-acp).
pub struct AgentCommand {
    managed_npm: Option<(String, String)>,
    /// Mark of "in use" when waking up from the version of mycoder storage. While this command is alive (= woken up)
    /// While the process is running), cleaning old versions does not erase them ([`install::VersionLease`]).
    lease: Option<install::VersionLease>,
    pub path: PathBuf,
    pub args: Vec<String>,
    pub cwd: PathBuf,
    /// Environment variables added at startup (registry `env` and override settings). Usually empty.
    pub env: BTreeMap<String, String>,
}

impl AgentCommand {
    /// Startup command for Claude Code (the first built-in). `cwd` is the project root. For
    /// compatibility; the default agent is resolved in settings (preset: OpenCode).
    pub fn claude(cwd: impl Into<PathBuf>) -> Option<AgentCommand> {
        AGENTS.first()?.command(cwd)
    }

    /// Does any part of the command (mycoder location, npx, overwriting settings) mention `needle`?
    fn mentions_adapter(&self, needle: &str) -> bool {
        self.managed_npm
            .as_ref()
            .is_some_and(|(package, binary)| package.contains(needle) || binary.contains(needle))
            || self.path.to_string_lossy().contains(needle)
            || self.args.iter().any(|arg| arg.contains(needle))
    }

    /// Is it a command to wake up claude-agent-acp (any of mycoder location, npx, overwriting settings)?
    fn is_claude_adapter(&self) -> bool {
        self.mentions_adapter("claude-agent-acp")
    }

    /// Is it a command to wake up codex-acp (any of mycoder location, npx, overwriting settings)?
    fn is_codex_adapter(&self) -> bool {
        self.mentions_adapter("codex-acp")
    }

    /// Is it a command to wake up `opencode acp` (any of mycoder location, npx, overwriting settings)?
    fn is_opencode_adapter(&self) -> bool {
        self.mentions_adapter("opencode")
    }

    /// Assemble without env (shortened form of existing route/testing other crates will cause fake agent).
    pub fn new(path: PathBuf, args: Vec<String>, cwd: PathBuf) -> Self {
        Self {
            managed_npm: None,
            lease: None,
            path,
            args,
            cwd,
            env: BTreeMap::new(),
        }
    }
}

/// Override of startup method coming from configuration (`agent_servers.<id>` in `settings.json`).
///
/// Don't bring in the `settings_core` type as is, copy it into the words of this crate and receive it.
/// (acp_client does not know the configuration schema = does not increase dependency direction).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AgentOverride {
    /// Replace the entire startup command. `None` = Resolve versions as usual and add only env.
    pub command: Option<String>,
    pub args: Vec<String>,
    pub env: BTreeMap<String, String>,
}

/// Choice of ACP agents (compliant with Zed's external_agents registry).
/// `bin` is Zed's npx cache `.bin/` name, `package` is the package dropped by npx, `extra_args` is
/// Additional arguments to enter ACP mode (no need for `-acp` package, `--acp` for gemini/copilot/qwen, etc.).
pub struct AgentKind {
    pub id: &'static str,
    pub label: &'static str,
    /// vendor CLI body. It is different from `bin` of ACP adapter (Claude/Codex is a separate package).
    cli_bin: &'static str,
    bin: &'static str,
    /// ID on the public registry side (the spelling is different from `id` in mycoder. Example `copilot` →
    ///`github-copilot-cli`). `None` = There is no entry in the registry, only `package` is available.
    registry_id: Option<&'static str>,
    /// npm package for npx fallback. **Default value when the registry cannot be retrieved**
    /// (Version verified by mycoder. Outside npm = kimi is None).
    package: Option<&'static str>,
    extra_args: &'static [&'static str],
    /// Installation command (CLI main unit and necessary ACP adapter) that is executed in "How to install" on the setup screen.
    pub install_cmd: &'static str,
    /// Authentication command sent to the terminal at "Login" on the setup screen (vendor's own login path).
    /// mycoder does not have a key and simply uses the authentication from CLI (same style as Zed's ACP).
    pub login_cmd: &'static str,
    /// svg path of brand icon (shared on settings screen/thread tab). Items out of stock will be displayed as `None` = monogram.
    /// Catalog = single source for icons (as settings/agent_panel both have acp_client as a dependency).
    pub icon: Option<&'static str>,
    /// Brand color (icon tint/monogram background). 0xRRGGBB.
    pub brand_color: u32,
    /// A short monogram to display when there is no icon (e.g. codex=">_").
    pub monogram: &'static str,
}

/// Login trace (don't read the contents of the credentials, just see if they exist). [`AgentKind::configured_auth_state`]
/// (this machine) and when the AI ​​agent page in the settings looks SSH ahead ([`readiness`]) use the same table.
pub(crate) struct LoginTraces {
    /// If there is a value, it can be used as is (API key).
    pub(crate) ready_env: &'static [&'static str],
    /// Login trace if value exists (not confirmed).
    pub(crate) env: &'static [&'static str],
    /// If you can see it from the home page, there will be a sign of login (I haven't confirmed it).
    pub(crate) files: &'static [&'static str],
}

/// OpenCode credentials (as seen from home). On this machine I also see `XDG_DATA_HOME` ([`opencode_auth_exists`]).
const OPENCODE_AUTH: &str = ".local/share/opencode/auth.json";

/// Local installation status of the agent (status display on the settings screen). I don't look at the authentication status (leave it to CLI).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Availability {
    /// bin is local (PATH / Zed's npx cache). Ready to use.
    Installed,
    /// There is no bin, but there is an npm package and you can get it for the first time with npx.
    Npx,
    /// No bin, outside npm = manual installation required (e.g. Kimi=uv/pip).
    Missing,
}

/// List of compatible agents, in the **fixed palette order** (palette actions index into it; do not
/// reorder). The preset/default is OpenCode, resolved in settings. For first-time npx/installation,
/// each service authentication is required except for Claude.
/// `package` is for npx fallback (outside npm = Kimi uses the bin of None = PATH). `install_cmd`/
/// `login_cmd` is a human command that the setup screen sends to the terminal (delegated to the vendor's own line).
pub const AGENTS: &[AgentKind] = &[
    AgentKind {
        id: "claude",
        label: "Claude Code",
        cli_bin: "claude",
        bin: "claude-agent-acp",
        registry_id: Some("claude-acp"),
        package: Some("@agentclientprotocol/claude-agent-acp@0.73.0"),
        extra_args: &[],
        install_cmd: "npm i -g @anthropic-ai/claude-code @agentclientprotocol/claude-agent-acp",
        login_cmd: "claude auth login",
        icon: Some("icons/brand-claude.svg"),
        brand_color: 0xd9_77_57,
        monogram: "C",
    },
    AgentKind {
        id: "codex",
        label: "Codex",
        cli_bin: "codex",
        bin: "codex-acp",
        registry_id: Some("codex-acp"),
        package: Some("@agentclientprotocol/codex-acp@1.8.0"),
        extra_args: &[],
        install_cmd: "npm i -g @openai/codex @agentclientprotocol/codex-acp",
        login_cmd: "codex login",
        icon: None,
        brand_color: 0x10_a3_7f,
        monogram: ">_",
    },
    // Do not put Gemini CLI (personal account stops at 2026-06-18) and Antigravity in the built-in. antigravity
    // There are two entrances to ACP, both of which work as if they were added together: `antigravity-acp` from the public registry (distributed by Google)
    // `agy_acp_server`, available from "Add agent". The response on a real machine was checked with 1.4.5 on 2026-11-04) and
    // `agy acp` of Antigravity CLI (official guide, written in `agent_servers` of settings.json, actual device not confirmed).
    AgentKind {
        id: "copilot",
        label: "GitHub Copilot",
        cli_bin: "copilot",
        bin: "copilot",
        registry_id: Some("github-copilot-cli"),
        package: Some("@github/copilot@1.0.82"),
        extra_args: &["--acp"],
        install_cmd: "npm i -g @github/copilot",
        login_cmd: "copilot login",
        icon: Some("icons/brand-copilot.svg"),
        brand_color: 0xd0_d5_db,
        monogram: "Co",
    },
    AgentKind {
        id: "qwen",
        label: "Qwen Code",
        cli_bin: "qwen",
        bin: "qwen",
        registry_id: Some("qwen-code"),
        package: Some("@qwen-code/qwen-code@0.22.3"),
        extra_args: &["--acp", "--experimental-skills"],
        install_cmd: "npm i -g @qwen-code/qwen-code",
        login_cmd: "qwen",
        icon: Some("icons/brand-qwen.svg"),
        brand_color: 0x69_50_ef,
        monogram: "Q",
    },
    // OpenCode (sst): ACP is a `opencode acp` subcommand. npm `opencode-ai`.
    AgentKind {
        id: "opencode",
        label: "OpenCode",
        cli_bin: "opencode",
        bin: "opencode",
        registry_id: Some("opencode"),
        package: Some("opencode-ai"),
        extra_args: &["acp"],
        install_cmd: "npm i -g opencode-ai",
        login_cmd: "opencode auth login",
        icon: Some("icons/brand-opencode.svg"),
        brand_color: 0xd0_d5_db,
        monogram: "OC",
    },
    // Kimi Code CLI (Moonshot): ACP is `kimi acp`. PyPI `kimi-cli` (outside npm = package None).
    AgentKind {
        id: "kimi",
        label: "Kimi CLI",
        cli_bin: "kimi",
        bin: "kimi",
        registry_id: Some("kimi"),
        package: None,
        extra_args: &["acp"],
        install_cmd: "uv tool install kimi-cli",
        login_cmd: "kimi login",
        icon: Some("icons/brand-kimi.svg"),
        brand_color: 0xd0_d5_db,
        monogram: "K",
    },
    // Grok Build (xAI, Rust TUI): install with curl; browser authentication on first use. ACP is `grok acp`
    // (Same Rust convention as opencode/kimi. Since README is not listed, actual device verification is required).
    AgentKind {
        id: "grok",
        label: "Grok Build",
        cli_bin: "grok",
        bin: "grok",
        registry_id: Some("grok-build"),
        package: None,
        extra_args: &["acp"],
        install_cmd: "curl -fsSL https://x.ai/cli/install.sh | bash",
        login_cmd: "grok login",
        icon: None,
        brand_color: 0x4b_55_63,
        monogram: "G",
    },
];

/// Delete the version of the ACP adapter that the current solution does not use from the mycoder location (`external_agents/npm`)
/// (**blocking**, called in the background at startup). We use the npm version in the registry cache and the built-in
/// Default version. Do not delete versions of running sessions ([`install::VersionLease`]). registry cache
/// If I can't read it, I don't do anything (because I don't know which version is current).
pub fn sweep_stale_adapters() {
    let Some(registry) = registry::load_cached() else {
        return;
    };
    let keep: Vec<String> = registry
        .agents
        .iter()
        // Also leave the npm version of the item that also lists binary (embedding will happen in that one, `RegistryAgent::npm`).
        .filter_map(|entry| entry.npm().map(|npx| npx.package.clone()))
        .chain(
            AGENTS
                .iter()
                .filter_map(|agent| agent.package.map(str::to_string)),
        )
        .collect();
    install::sweep_stale_versions(&keep);
}

/// List of labels to be displayed in the agent selector of the UI (1:1 correspondence with [`AGENTS`], compliant with Zed registry display name).
pub const AGENT_LABELS: &[&str] = &[
    "Claude Code",
    "Codex",
    "GitHub Copilot",
    "Qwen Code",
    "OpenCode",
    "Kimi CLI",
    "Grok Build",
];

/// Agent usage status displayed by the configuration screen. The credentials themselves are not read, but the status of CLI,
/// Determine only by existence of configuration file or ACP session probe without prompt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AgentAuthState {
    /// Authenticated status, or ACP initialize → session/new successful. Selectable.
    Available,
    /// Credentials/provider settings were found, but their online validity has not been confirmed.
    Configured,
    /// CLI has not been installed or there is no authentication information that can be confirmed.
    SignedOut,
}

static AGENT_AUTH_STATES: OnceLock<RwLock<Vec<AgentAuthState>>> = OnceLock::new();

/// Agents that are available or whose credentials have been verified. composer will present this list to you for selection.
/// `Configured` will be promoted to `Available` after the session is successful in the background refresh of Settings.
pub fn authenticated_agent_labels() -> Vec<&'static str> {
    let states = cached_agent_auth_states();
    AGENTS
        .iter()
        .zip(states)
        .filter_map(|(agent, state)| (state != AgentAuthState::SignedOut).then_some(agent.label))
        .collect()
}

/// Determine whether the [`AgentEvent::Failed`] message is **Authentication expired** (a failure that can be fixed by logging in again).
///
/// ACP has a dedicated code (`-32000 auth_required`), but it is actually in the message of `-32603 Internal error`.
/// There are many Agents that are posted in free text (e.g. claude-agent-acp "Internal error: Failed to authenticate: OAuth
/// session expired and could not be refreshed: {"errorKind":"authentication_failed"}"). What will arrive here
/// Since it is only a string, include the `-32000` standard phrase "Authentication required" in the vocabulary.
/// Vocabulary is different for each Agent, so it appears in the actual text of Claude / Codex / Copilot / Gemini series CLI
/// Pick up fixed phrases ignoring case. If this is true, the UI will not display a general “Error: …”
/// I took out the "Re-login required" card (guidance reconnection lead) and held the old token.
/// Throw away the process. A false positive is only ``an extra prompt to re-login'' and is less serious than a missed error.
pub fn is_auth_failure(message: &str) -> bool {
    const MARKERS: &[&str] = &[
        "authentication_failed",
        "authentication failed",
        "authentication required",
        "failed to authenticate",
        "oauth",
        "not logged in",
        "not authenticated",
        "unauthenticated",
        "unauthorized",
        "invalid api key",
        "invalid_api_key",
        "invalid authentication",
        "auth_required",
        "login required",
        "please run /login",
        "please log in",
        "please login",
    ];
    let lowered = message.to_lowercase();
    MARKERS.iter().any(|marker| lowered.contains(marker))
}

/// Check if the message of [`AgentEvent::Failed`] is **Session ended** (failure that cannot be fixed by sending anything to the same process)
/// Determine. claude-agent-acp uses the subsequent `session/prompt` when the query stream of SDK dies.
/// Continues to refuse with "The Claude Agent session has ended. Please start a new session." (The Claude Agent session has ended. Please start a new session.)
/// It also falls here when resume fails). If this is true, the UI discards the sending path and creates a new process for the next sending.
pub fn is_session_ended(message: &str) -> bool {
    const MARKERS: &[&str] = &[
        "session has ended",
        "start a new session",
        "session not found",
        "process exited unexpectedly",
    ];
    let lowered = message.to_lowercase();
    MARKERS.iter().any(|marker| lowered.contains(marker))
}

/// Last checked status of all Agents. The first time, only a light local CLI/config check is performed.
pub fn cached_agent_auth_states() -> Vec<AgentAuthState> {
    AGENT_AUTH_STATES
        .get_or_init(|| RwLock::new(detect_configured_agent_states()))
        .read()
        .map(|states| states.clone())
        .unwrap_or_else(|_| vec![AgentAuthState::SignedOut; AGENTS.len()])
}

/// In addition to the CLI/config check, the required Agents will open a brief unprompted ACP session.
/// probe is parallel, has a timeout, and always kills/wait the child process when it terminates.
///
/// The agent for `disabled` (things that are not in `enabled_agents` in the settings/`AgentKind::id`) is a trial version of ACP.
/// Don't wake up a session (don't go check things you don't use/O16). status of CLI (`claude auth status`
/// etc.) — The agent is off by default, so if you turn it off, even things that have been installed and logged in will be streamed.
/// The first guidance will lead you to ``You can use it if you prepare it.''
pub async fn refresh_agent_auth_states(
    cwd: impl Into<PathBuf>,
    disabled: &[String],
) -> Vec<AgentAuthState> {
    let cwd = cwd.into();
    let initial = detect_configured_agent_states();
    let probes = AGENTS
        .iter()
        .zip(initial.iter().copied())
        .map(|(agent, state)| {
            let cwd = cwd.clone();
            let skip = disabled.iter().any(|id| id == agent.id);
            async move {
                if !agent.cli_installed() {
                    return state;
                }
                // Since the status command can take up to 2 seconds, place it only in the background processing of this explicit refresh.
                // Never call cached_agent_auth_states()/composer from render (to eliminate startup delay).
                let status_available = match agent.id {
                    "claude" => command_succeeds("claude", &["auth", "status"]),
                    "codex" => command_succeeds("codex", &["login", "status"]),
                    "copilot" => command_succeeds("gh", &["auth", "status"]),
                    _ => false,
                };
                if status_available || state == AgentAuthState::Available {
                    return AgentAuthState::Available;
                }
                if skip {
                    return state;
                }
                if agent.probe_acp_session(cwd).await {
                    AgentAuthState::Available
                } else {
                    state
                }
            }
        });
    let states = futures::future::join_all(probes).await;
    let shared = AGENT_AUTH_STATES.get_or_init(|| RwLock::new(Vec::new()));
    if let Ok(mut current) = shared.write() {
        *current = states.clone();
    }
    states
}

fn detect_configured_agent_states() -> Vec<AgentAuthState> {
    AGENTS
        .iter()
        .map(AgentKind::configured_auth_state)
        .collect()
}

impl AgentKind {
    /// Subtract from label (e.g. "Claude").
    pub fn by_label(label: &str) -> Option<&'static AgentKind> {
        AGENTS.iter().find(|agent| agent.label == label)
    }

    /// Brand display `(svg path, monogram, brand color 0xRRGGBB)`. Shared by the settings screen and tabs.
    pub fn brand(&self) -> (Option<&'static str>, &'static str, u32) {
        (self.icon, self.monogram, self.brand_color)
    }

    /// Per-agent **shell templates** for one-shot utilities (thread titles, summaries, branch names,
    /// ⌘I, the daily plan, and AI commit messages).
    /// Placeholders: `{prompt}` = instruction, `{excerpt}` = input file, `{out}` = final-message output file.
    /// Each CLI's quirks are absorbed so stdout holds only the clean result: `claude -p` writes plain stdout,
    /// `codex exec` dirties stdout with agent output (so `--output-last-message` + `cat` is used), and
    /// `opencode run` appends piped stdin to the message and prints only text to stdout when it is not a TTY
    /// (all other UI goes to stderr). No `--model` is passed — each CLI's own default model is used.
    /// **claude/codex/opencode are verified on real machines**. Unsupported agents return `None` = the
    /// utility is skipped (the default title is kept; we never silently fall back to Claude).
    pub fn oneshot(&self) -> Option<&'static str> {
        match self.id {
            // Prefer the official install location over PATH: an old npm `claude` earlier in PATH used to
            // call a retired model and emit "API Error: 404" with exit code 0, which then became the
            // summary or thread title (2026-11-09, version 1.0.120 under nvm).
            "claude" => Some(
                r#"cli=claude; for candidate in "$HOME/.local/bin/claude" "$HOME/.claude/local/claude"; do if [ -x "$candidate" ]; then cli="$candidate"; break; fi; done; "$cli" -p "{prompt}" < {excerpt}"#,
            ),
            "codex" => Some(
                r#"codex exec --sandbox read-only --color never --output-last-message {out} "{prompt}" < {excerpt} >/dev/null 2>&1 && cat {out}"#,
            ),
            // `opencode run` is the non-interactive mode; with a message argument, piped stdin is appended
            // as context. Verified with v2.2.5: text goes to stdout and UI noise to stderr.
            "opencode" => Some(r#"opencode run "{prompt}" < {excerpt}"#),
            _ => None,
        }
    }

    /// **Re-login command** (one line typed in terminal) to prompt the user when authentication expires.
    /// Since interactive login cannot be performed on behalf of ACP (requires exchange of browser code),
    /// mycoder only shows "what to hit". **Only those that have been confirmed with `--help` on the actual machine** are posted,
    /// Unconfirmed Agents are guided with the general statement `None` = "Re-login with agent CLI."
    pub fn login_command(&self) -> Option<&'static str> {
        match self.id {
            "claude" => Some("claude auth login"),
            "codex" => Some("codex login"),
            "opencode" => Some("opencode auth login"),
            _ => None,
        }
    }

    /// Decide the startup command in the order of **Settings → Registry → Built-in Catalog** (favorite entrance).
    ///
    /// - `settings`: `agent_servers.<id>` of `settings.json`. If there is `command` **confirm there**
    ///   (No version resolution or registry reference = an escape route where the user has complete control).
    /// - `registry`: Public registry cache. If so, this will be correct for the npm package version.
    ///   Thanks to this path, the version can proceed without waiting for the release of mycoder.
    /// - If neither is present, [`Self::command`] (built-in catalog = default value verified by mycoder).
    ///
    /// `env` **adds the setting to the end of any route** (I don't want to replace the command, but I want to change the environment,
    /// so that it can be represented by `type: "registry"`).
    pub fn resolve_command(
        &self,
        cwd: impl Into<PathBuf>,
        settings: Option<&AgentOverride>,
        registry: Option<&registry::Registry>,
    ) -> Option<AgentCommand> {
        let cwd = cwd.into();
        let settings_env = settings.map(|s| s.env.clone()).unwrap_or_default();

        // 1) Replace the entire command in the settings. PATH Accepts both the above name and absolute path.
        if let Some(override_settings) = settings {
            if let Some(command) = &override_settings.command {
                let path = find_in_path(command).unwrap_or_else(|| PathBuf::from(command));
                let mut args = override_settings.args.clone();
                args.extend(self.extra_args.iter().map(|arg| (*arg).to_string()));
                let mut resolved = AgentCommand::new(path, args, cwd);
                resolved.env = settings_env;
                return Some(resolved);
            }
        }

        // 2) Registry. For embedding, take only the npm version from here (binary / uvx deployment was added in the settings)
        // Default startup of agent only/built-in = PATH / npx is not changed). If there is no npm distribution, proceed to the next step.
        // Get the npm version even for items that also list binary — `launch()` selects binary first, so
        // If judged, claude-acp (which has both) will remain reverted to the built-in default version.
        if let Some(entry) = self
            .registry_id
            .and_then(|id| registry.and_then(|reg| reg.agent(id)))
        {
            if let Some(npx) = entry.npm() {
                if npx.args.is_empty() {
                    if let Some(mut resolved) = install::cached_command(
                        &npx.package,
                        self.bin,
                        self.extra_args.iter().map(|arg| arg.to_string()).collect(),
                        cwd.clone(),
                    ) {
                        resolved.env = npx.env.clone();
                        resolved.env.extend(settings_env);
                        return Some(resolved);
                    }
                }
                // If the same version is in the npx cache, wake it directly (`npm exec` does not have a parent process).
                // If a registry startup argument is included, leave it to npx's interpretation (don't mix it up).
                let cached = npm_npx_cache_root()
                    .filter(|_| npx.args.is_empty())
                    .and_then(|cache| npx_cached_agent(&cache, &npx.package, self.bin));
                if let Some(bin) = cached {
                    let args = self
                        .extra_args
                        .iter()
                        .map(|arg| (*arg).to_string())
                        .collect();
                    let mut resolved = AgentCommand::new(bin, args, cwd);
                    resolved.env = npx.env.clone();
                    resolved.env.extend(settings_env);
                    return Some(resolved);
                }
                if let Some(npx_path) = find_in_path("npx") {
                    let mut args = vec!["-y".to_string(), bounded_npm_spec(&npx.package)];
                    args.extend(npx.args.iter().cloned());
                    args.extend(self.extra_args.iter().map(|arg| (*arg).to_string()));
                    let mut resolved = AgentCommand::new(npx_path, args, cwd);
                    resolved.env = npx.env.clone();
                    resolved.env.extend(settings_env);
                    if npx.args.is_empty() {
                        resolved.managed_npm = Some((npx.package.clone(), self.bin.to_string()));
                    }
                    return Some(resolved);
                }
            }
        }

        // 3) Built-in catalog (when the registry cannot be retrieved, offline, or unregistered).
        let mut resolved = self.command(cwd)?;
        resolved.env.extend(settings_env);
        Some(resolved)
    }

    /// Resolve the startup command for this agent (embedded catalog only).
    /// Search order: PATH → managed deployment of mycoder → existing npm cache → npx fallback with reserved managed deployment.
    ///
    /// Use [`Self::resolve_command`] to view settings and registry.
    pub fn command(&self, cwd: impl Into<PathBuf>) -> Option<AgentCommand> {
        let cwd = cwd.into();
        let extra: Vec<String> = self.extra_args.iter().map(|arg| arg.to_string()).collect();
        // 1) Single binary of PATH
        if let Some(path) = find_in_path(self.bin) {
            return Some(AgentCommand::new(path, extra, cwd));
        }
        if let Some(command) = self.package.and_then(|package| {
            install::cached_command(package, self.bin, extra.clone(), cwd.clone())
        }) {
            return Some(command);
        }
        // 2) Zed-deployed npx cache (no net required)
        if let Some(bin) = zed_cached_agent(self.bin) {
            return Some(AgentCommand::new(bin, extra, cwd));
        }
        // 3) npx fallback (only agents with npm packages; node/npx required for PATH).
        // If the same version is in the npx cache, wake it directly.
        let package = self.package?;
        if let Some(bin) =
            npm_npx_cache_root().and_then(|cache| npx_cached_agent(&cache, package, self.bin))
        {
            return Some(AgentCommand::new(bin, extra, cwd));
        }
        let npx = find_in_path("npx")?;
        let mut args = vec!["-y".to_string(), bounded_npm_spec(package)];
        args.extend(extra);
        let mut command = AgentCommand::new(npx, args, cwd);
        command.managed_npm = Some((package.to_string(), self.bin.to_string()));
        Some(command)
    }

    /// Local installation status (for status display on the settings screen). I don't even look at the authentication status (=I leave it to CLI).
    pub fn availability(&self) -> Availability {
        if find_in_path(self.bin).is_some() || zed_cached_agent(self.bin).is_some() {
            Availability::Installed
        } else if self.package.is_some() && find_in_path("npx").is_some() {
            Availability::Npx // There is no bin, but you can get it for the first time with npx
        } else {
            Availability::Missing // No bin, outside npm (manual installation required. Example: Kimi=uv)
        }
    }

    /// vendor CLI Is the body located in PATH? Do not confuse this with the installation status of ACP adapter.
    pub fn cli_installed(&self) -> bool {
        find_in_path(self.cli_bin).is_some()
    }

    /// vendor CLI Name of main body (name to search for with PATH). The fact that the AI ​​agent page in the settings read in the background
    /// Match with ([`readiness::HostFacts`]) (don't walk on PATH while drawing).
    pub fn cli_command(&self) -> &'static str {
        self.cli_bin
    }

    /// Lightweight decision that does not interact or launch child processes. It is called from composer's first render, so
    /// View only file existence and environment variables. Separate status/probe into explicit background refresh.
    /// Introducing the settings screen/Post-login polling (change detection) is also called every second based on this lightness.
    pub fn configured_auth_state(&self) -> AgentAuthState {
        if !self.cli_installed() {
            return AgentAuthState::SignedOut;
        }
        self.auth_state_from_traces(
            |name| env_has_any(&[name]),
            |file| {
                if file == OPENCODE_AUTH {
                    opencode_auth_exists()
                } else {
                    home_path_exists(file)
                }
            },
        )
    }

    /// Login trace table ([`LoginTraces`]). View the same table on this machine and on SSH.
    pub(crate) fn login_traces(&self) -> LoginTraces {
        match self.id {
            "claude" => LoginTraces {
                ready_env: &["ANTHROPIC_API_KEY"],
                env: &[],
                files: &[".claude/.credentials.json"],
            },
            "codex" => LoginTraces {
                ready_env: &["OPENAI_API_KEY", "CODEX_ACCESS_TOKEN"],
                env: &[],
                files: &[".codex/auth.json"],
            },
            "copilot" => LoginTraces {
                ready_env: &[],
                env: &[
                    "COPILOT_GITHUB_TOKEN",
                    "GH_TOKEN",
                    "GITHUB_TOKEN",
                    "COPILOT_PROVIDER_API_KEY",
                ],
                files: &[".copilot/config.json", ".config/gh/hosts.yml"],
            },
            "qwen" => LoginTraces {
                ready_env: &[],
                env: &[
                    "DASHSCOPE_API_KEY",
                    "OPENAI_API_KEY",
                    "ANTHROPIC_API_KEY",
                    "GEMINI_API_KEY",
                ],
                files: &[".qwen/settings.json", ".qwen/.env"],
            },
            "opencode" => LoginTraces {
                ready_env: &[],
                env: &["OPENAI_API_KEY", "ANTHROPIC_API_KEY", "GEMINI_API_KEY"],
                files: &[OPENCODE_AUTH],
            },
            "kimi" => LoginTraces {
                ready_env: &[],
                env: &["KIMI_API_KEY"],
                files: &[".kimi-code/config.toml", ".kimi-code/credentials.json"],
            },
            "grok" => LoginTraces {
                ready_env: &[],
                env: &["XAI_API_KEY"],
                files: &[".grok/config.toml", ".grok/credentials.json"],
            },
            _ => LoginTraces {
                ready_env: &[],
                env: &[],
                files: &[],
            },
        }
    }

    /// Determine the login status from the trace (do not check the presence or absence of CLI). Environment variables and file views are passed by the caller.
    /// (This machine is real, SSH is a fact read by [`readiness`]).
    pub(crate) fn auth_state_from_traces(
        &self,
        has_env: impl Fn(&str) -> bool,
        has_file: impl Fn(&str) -> bool,
    ) -> AgentAuthState {
        let traces = self.login_traces();
        if traces.ready_env.iter().any(|name| has_env(name)) {
            return AgentAuthState::Available;
        }
        if traces.env.iter().any(|name| has_env(name))
            || traces.files.iter().any(|file| has_file(file))
        {
            AgentAuthState::Configured
        } else {
            AgentAuthState::SignedOut
        }
    }

    /// Resolves only existing ACP adapter without causing net acquisition.
    fn installed_command(&self, cwd: impl Into<PathBuf>) -> Option<AgentCommand> {
        let cwd = cwd.into();
        let path = find_in_path(self.bin).or_else(|| zed_cached_agent(self.bin))?;
        Some(AgentCommand::new(
            path,
            self.extra_args
                .iter()
                .map(|arg| (*arg).to_string())
                .collect(),
            cwd,
        ))
    }

    /// Execute initialize → session/new for a short time. No prompts are sent, so there is no usage fee.
    /// Drop of [`host::HostProcess`] kills/wait the child on either timeout or completion.
    async fn probe_acp_session(&self, cwd: impl Into<PathBuf>) -> bool {
        let Some(command) = self.installed_command(cwd) else {
            return false;
        };
        probe_session(&command, Duration::from_secs(4)).await
    }

    /// Resolve in the order of **Settings → Registry → Built-in** on the specified host (remote compatible version).
    ///
    /// On remote, the settings `command` and the npm package version of the registry are effective, and the search itself is
    /// Do this on the remote side (the principle of using remote authentication information only on the remote side remains unchanged).
    ///
    /// Do not mix the three states of the return value: `Ok(Some)` = Found / `Ok(None)` = **Searched but not found** (Go to introduction guide)/
    /// `Err` = **Couldn't find** (SSH reconnection failure, etc. Issue the cause statement as is). Previously also `Err`
    /// Because it was folded into `None`, SSH was cut off and it said "claude-agent-acp cannot be found."
    /// There was a false alarm (2026-09-08 actual machine).
    pub fn resolve_command_on(
        &self,
        host: &dyn Host,
        cwd: impl Into<PathBuf>,
        settings: Option<&AgentOverride>,
        registry: Option<&registry::Registry>,
    ) -> Result<Option<AgentCommand>> {
        let _ = host;
        Ok(self.resolve_command(cwd.into(), settings, registry))
    }

    /// Resolve agent on the specified host. The three states of the return value are the same as [`Self::resolve_command_on`].
    pub fn command_on(
        &self,
        host: &dyn Host,
        cwd: impl Into<PathBuf>,
    ) -> Result<Option<AgentCommand>> {
        let _ = host;
        Ok(self.command(cwd.into()))
    }
}

/// Change npm specification from exact match pin to upper bound range (`pkg@1.2.3` → `pkg@0.0.0 - 1.2.3`).
///
/// If you fix it to an exact match, in an environment where npm's `min-release-age` is set, the version immediately after publication will be
/// Doesn't fit** (the version is rejected as ``too new'', and no alternative versions are specified).
/// Just by deciding the upper limit, npm can choose the latest version that meets the conditions.
///
/// **hyphen notation** instead of `<=1.2.3` is because of Windows — `npm.cmd` via PowerShell
/// When started, `<` is eaten as an input redirect.
///
/// Do not touch the specification that does not include the version (`opencode-ai` = always the latest) and the beginning `@` of the scoped package name.
fn bounded_npm_spec(package: &str) -> String {
    // The first `@` is a scope, not a version separator (`@scope/name@1.2.3`).
    let Some(separator) = package.rfind('@').filter(|index| *index > 0) else {
        return package.to_string();
    };
    let (name, version) = package.split_at(separator);
    let version = &version[1..];
    //Do not touch if version is empty or already specified range/tag (do not add upper limit twice).
    if version.is_empty() || !version.starts_with(|c: char| c.is_ascii_digit()) {
        return package.to_string();
    }
    format!("{name}@0.0.0 - {version}")
}

async fn probe_session(command: &AgentCommand, timeout: Duration) -> bool {
    let mut spec = CommandSpec::new(command.path.to_string_lossy(), &command.cwd)
        .args(command.args.clone())
        .envs(command.env.clone());
    // Check in the same way as when starting (do not use a specification that points to a file that does not exist). Notification is only made at startup.
    ignore_missing_claude_executable(LocalHost::shared().as_ref(), command, &mut spec);
    let mut process = match LocalHost::shared().spawn_process(&spec) {
        Ok(process) => process,
        Err(_) => return false,
    };
    let stdin = match process.take_stdin() {
        Ok(stdin) => stdin,
        Err(_) => return false,
    };
    let stdout = match process.take_stdout() {
        Ok(stdout) => stdout,
        Err(_) => return false,
    };
    let transport = acp::ByteStreams::new(
        blocking::Unblock::new(stdin),
        blocking::Unblock::new(stdout),
    );
    let cwd = command.cwd.clone();
    let probe = FutureExt::fuse(acp::Client.v1().connect_with(
        transport,
        async move |connection| {
            connection
                .send_request(initialize_request())
                .block_task()
                .await?;
            connection
                .send_request(v1::NewSessionRequest::new(&cwd))
                .block_task()
                .await?;
            Ok::<(), acp::Error>(())
        },
    ));
    let deadline = FutureExt::fuse(async_io::Timer::after(timeout));
    futures::pin_mut!(probe, deadline);
    futures::select! {
        result = probe => result.is_ok(),
        _ = deadline => false,
    }
}

fn env_has_any(names: &[&str]) -> bool {
    names
        .iter()
        .any(|name| std::env::var_os(name).is_some_and(|value| !value.is_empty()))
}

fn home_path_exists(relative: impl AsRef<Path>) -> bool {
    paths::home_dir().is_some_and(|home| home.join(relative).exists())
}

fn opencode_auth_exists() -> bool {
    let path = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .or_else(|| paths::home_dir().map(|home| home.join(".local/share")))
        .map(|root| root.join("opencode/auth.json"));
    path.and_then(|path| std::fs::metadata(path).ok())
        .is_some_and(|metadata| metadata.is_file() && metadata.len() > 2)
}

fn command_succeeds(binary: &str, args: &[&str]) -> bool {
    let Some(path) = find_in_path(binary) else {
        return false;
    };
    let mut child = match child_process::command(path)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    {
        Ok(child) => child,
        Err(_) => return false,
    };
    let deadline = std::time::Instant::now() + Duration::from_secs(2);
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return status.success(),
            Ok(None) if std::time::Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(20));
            }
            Ok(None) | Err(_) => {
                let _kill = child.kill();
                let _wait = child.wait();
                return false;
            }
        }
    }
}
/// Candidate npx cache location for Zed (`<root>/node/cache/_npx`).
///
/// **This is Zed's own directory convention**, so mycoder's `paths` crate is not used (it is a place for another app).
/// Since it varies depending on the version and platform, try the existing ones in order. Always put mac's traditional path at the beginning
/// = On Mac, the result will be the same as before (WINDOWS-PORT.md §D8).
/// Location of npm's npx cache (`~/.npm/_npx`). If you have `npm_config_cache`, that's it.
fn npm_npx_cache_root() -> Option<PathBuf> {
    if let Some(cache) = std::env::var_os("npm_config_cache") {
        return Some(PathBuf::from(cache).join("_npx"));
    }
    Some(paths::home_dir()?.join(".npm/_npx"))
}

/// Adapter executable file that `npx -y <package>@<version>` is **already included**.
///
/// If you wake it up via `npx`, the `npm exec` process continues to live as the parent of the agent (actually 48 MB/book.
/// Dependency resolution takes around 1 second each time it starts). If the same thing is in the cache, you can wake it up directly and you don't need both.
///
/// Used only when **exactly the same version as the specified version** is included. If you set it to "anything below the upper limit",
/// Even if the registry is updated, it will continue to use the old cache and will not be updated (if not, it will continue to use npx as before)
/// Leave it to = npx will install a new version and use it directly from next boot).
fn npx_cached_agent(cache_root: &Path, package: &str, bin: &str) -> Option<PathBuf> {
    // The first `@` is scope. The version separator is the last `@`.
    let separator = package.rfind('@').filter(|index| *index > 0)?;
    let (name, version) = (&package[..separator], &package[separator + 1..]);
    if version.is_empty() || !version.starts_with(|c: char| c.is_ascii_digit()) {
        return None; // "Which version" of range and tag specification is not determined
    }
    for entry in std::fs::read_dir(cache_root).ok()?.flatten() {
        let modules = entry.path().join("node_modules");
        let manifest = modules.join(name).join("package.json");
        let installed = std::fs::read_to_string(&manifest)
            .ok()
            .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok())
            .and_then(|json| json.get("version")?.as_str().map(str::to_string));
        let candidate = modules.join(".bin").join(bin);
        if installed.as_deref() == Some(version) && candidate.exists() {
            return Some(candidate);
        }
    }
    None
}

fn zed_npx_cache_roots() -> Vec<PathBuf> {
    let mut roots: Vec<PathBuf> = Vec::new();
    if let Some(home) = paths::home_dir() {
        roots.push(home.join("Library/Application Support/Zed")); // macOS (legacy)
        roots.push(home.join(".local/share/zed")); // Linux
    }
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        roots.push(PathBuf::from(local).join("Zed")); // Windows
    }
    roots
        .into_iter()
        .map(|root| root.join("node/cache/_npx"))
        .collect()
}

/// Find the specified `.bin/<name>` in Zed's npx cache. Since it is a node shebang, node is required for PATH.
/// `<cache>/<hash>/node_modules/.bin/<name>`。
fn zed_cached_agent(bin: &str) -> Option<PathBuf> {
    for cache in zed_npx_cache_roots() {
        let Ok(entries) = std::fs::read_dir(&cache) else {
            continue;
        };
        for entry in entries.flatten() {
            let candidate = entry.path().join("node_modules/.bin").join(bin);
            if candidate.exists() {
                return Some(candidate);
            }
        }
    }
    None
}

/// Find binary from PATH.
pub fn find_in_path(binary: &str) -> Option<PathBuf> {
    // Resolution rules are consolidated into host. **Windows cannot be found unless the extension is included**
    // (`claude` in ACP is `claude.cmd` on Windows), so don't join here naively.
    host::find_in_path(binary)
}

/// An initialize request advertising our (client's) capabilities.
/// To receive **configuration options (model/thinking level)** you need to advertise the config_options ability.
/// (If you don't advertise, agents may not send you `config_options`).
fn initialize_request() -> v1::InitializeRequest {
    v1::InitializeRequest::new(ProtocolVersion::V1)
        // Tell us who we are (client name = mycoder) through the canonical path of the protocol. to system/user prompt
        // It's bad idea to embed "Used by mycoder" (Zed doesn't do it either). clientInfo is correct.
        .client_info(v1::Implementation::new("mycoder", env!("CARGO_PKG_VERSION")).title("mycoder"))
        .client_capabilities(
            v1::ClientCapabilities::new()
                .session(
                    v1::ClientSessionCapabilities::new().config_options(
                        v1::SessionConfigOptionsCapabilities::new()
                            .boolean(v1::BooleanConfigOptionCapabilities::new()),
                    ),
                )
                // Advertise that form mode of Elicitation (questions with multiple choice) is supported. I need to advertise
                // The agent does not present a choice UI. unstable API (type exists only when feature is enabled).
                .elicitation(
                    v1::ElicitationCapabilities::new().form(v1::ElicitationFormCapabilities::new()),
                ),
        )
}

/// Reduce the `SessionConfigOption` group of ACP to UI independent [`ConfigOption`] (select and boolean).
fn map_config_options(options: &[v1::SessionConfigOption]) -> Vec<ConfigOption> {
    options.iter().filter_map(map_config_option).collect()
}

fn map_config_option(option: &v1::SessionConfigOption) -> Option<ConfigOption> {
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
enum ConfigWish<'a> {
    /// Model/thought amount (display name or value_id/ignoring case).
    Category(ConfigCategory, &'a str),
    /// Other settings (config_id of ACP and saved values).
    Stored(&'a str, &'a str),
}

/// Result of [`find_config_choice`] / [`find_stored_config`]: which value of which setting to send, whether it is already current or not.
struct PreferredConfig {
    config_id: String,
    value: ConfigValue,
    /// The agent's current already has this value (= there is no need to send it).
    is_current: bool,
}

/// Subtract the desired thread (display name or value_id, ignoring case) from the agent's advertisement list.
/// There is no advertisement in the corresponding category / If it is not an option, `None` (= leave the agent default).
fn find_config_choice(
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
fn find_stored_config(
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

/// ACP Upper limit for handshake (initialize) responses. If this is exceeded, the agent is considered to be silently hanging.
/// Don't wait infinitely and **return an error** (= "Error: ..." appears in the chat, and the silent spinner continuation is interrupted).
/// Local startup initialize is typically 1-3 seconds, but self-extracting binaries have longer initializations (Antigravity's
/// `agy_acp_server` 1.4.5 takes 25 seconds on an arm64 Mac, 3 to 6 seconds after the second time, 2026-11-04 actual measurement). slow machine
/// 60 seconds so you don't miss the first try. If the process dies immediately, an error will occur immediately with EOF on stdout (this
/// timeout is the last resort for ``true silent hangs'' where the process remains alive and does not respond).
const HANDSHAKE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(60);

/// Limit to one login (wait for someone to interact with the browser; don't leave unattended `authenticate`).
const LOGIN_TIMEOUT: Duration = Duration::from_secs(10 * 60);
/// Interval between checking URL on standard error during login.
const LOGIN_URL_POLL: Duration = Duration::from_millis(300);

/// Is it `auth_required` (`-32000`) of ACP?
fn is_auth_required(error: &acp::Error) -> bool {
    error.code == acp::ErrorCode::AUTH_REQUIRED
}

/// `initialize` advertising into UI words. Pick up only the `agent` type of ACP (method that advances with `authenticate`).
/// `terminal` / `env_var` did not say they would receive it at `clientCapabilities.auth`, so it is assumed that they will not come.
fn auth_choices(methods: &[v1::AuthMethod]) -> Vec<AuthChoice> {
    methods
        .iter()
        .map(|method| AuthChoice {
            id: method.id().to_string(),
            name: method.name().to_string(),
        })
        .collect()
}

/// A short sentence explaining why the login failed. An agent who writes instructions on `data.message` like Antigravity
/// Since there is, give priority to that (`Display` connects data as JSON, so it is not suitable for the screen).
fn auth_failure_text(error: &acp::Error) -> String {
    error
        .data
        .as_ref()
        .and_then(|data| data.get("message"))
        .and_then(|message| message.as_str())
        .filter(|message| !message.trim().is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| error.to_string())
}

/// Result of login.
enum LoginOutcome {
    /// Passed.
    Completed,
    /// Did not pass (reason given). You can change the UI method.
    Failed(String),
    /// The UI abandoned the sending path (quit/closed the thread).
    Abandoned,
}

/// Handling of commands that arrive while waiting for login. Changes to settings will take effect later, the prompt will be discarded, and it will be returned to the UI.
fn hold_command_during_login(
    command: SessionCommand,
    pending: &mut std::collections::VecDeque<SessionCommand>,
    choices: &[AuthChoice],
    event_tx: &mpsc::UnboundedSender<AgentEvent>,
) {
    match command {
        SessionCommand::Prompt(_) | SessionCommand::PromptWithImages { .. } => {
            event_tx
                .unbounded_send(AgentEvent::AuthRequired {
                    choices: choices.to_vec(),
                    detail: None,
                })
                .ok();
        }
        SessionCommand::Steer { id, .. } => {
            event_tx
                .unbounded_send(AgentEvent::Steered {
                    id,
                    outcome: SteerOutcome::TurnOver,
                })
                .ok();
        }
        // There is no turn, so there is nothing to fold. Requests for another login will not be accepted until the current login completes.
        SessionCommand::Cancel | SessionCommand::Authenticate(_) => {}
        other => pending.push_back(other),
    }
}

/// Send `authenticate` once and wait for the result. OAuth takes a long time because it waits for the browser, and during that time the UI does not know the transmission path.
/// If you throw it away, it will come out. URL is output by the agent to standard error (Antigravity says “Open the following link…”).
/// Does not output URL, which was on the standard error before starting. Standard error extracts only URL and does not output anything else to the screen.
async fn run_login(
    connection: &acp::v1::ConnectionTo<acp::Agent>,
    method_id: String,
    stderr: &host::StderrTail,
    choices: &[AuthChoice],
    command_rx: &mut mpsc::UnboundedReceiver<SessionCommand>,
    pending: &mut std::collections::VecDeque<SessionCommand>,
    event_tx: &mpsc::UnboundedSender<AgentEvent>,
) -> std::result::Result<LoginOutcome, acp::Error> {
    use futures::future::FutureExt as _;
    let mut shown_url = setup::login_url(&stderr.lines().join("\n"));
    let response = connection
        .send_request(v1::AuthenticateRequest::new(method_id))
        .block_task()
        .fuse();
    let deadline = FutureExt::fuse(async_io::Timer::after(LOGIN_TIMEOUT));
    futures::pin_mut!(response, deadline);
    loop {
        let poll = FutureExt::fuse(async_io::Timer::after(LOGIN_URL_POLL));
        let command = command_rx.next().fuse();
        futures::pin_mut!(poll, command);
        futures::select_biased! {
            result = response => {
                return match result {
                    Ok(_) => Ok(LoginOutcome::Completed),
                    Err(error) if acp::is_incoming_transport_closed(&error) => Err(error),
                    Err(error) => Ok(LoginOutcome::Failed(auth_failure_text(&error))),
                };
            }
            _ = deadline => {
                return Ok(LoginOutcome::Failed(format!(
                    "Login did not complete within {} minutes",
                    LOGIN_TIMEOUT.as_secs() / 60
                )));
            }
            command = command => match command {
                Some(command) => hold_command_during_login(command, pending, choices, event_tx),
                None => return Ok(LoginOutcome::Abandoned),
            },
            _ = poll => {
                let url = setup::login_url(&stderr.lines().join("\n"));
                if url.is_some() && url != shown_url {
                    shown_url = url.clone();
                    if let Some(url) = url {
                        event_tx.unbounded_send(AgentEvent::AuthLoginUrl(url)).ok();
                    }
                }
            }
        }
    }
}

/// When receiving `auth_required` before opening session: Show method to UI and wait until login passes.
/// `true` = Passed, so reopen. `false` = UI abandoned send path.
async fn wait_for_login(
    connection: &acp::v1::ConnectionTo<acp::Agent>,
    detail: Option<String>,
    stderr: &host::StderrTail,
    choices: &[AuthChoice],
    command_rx: &mut mpsc::UnboundedReceiver<SessionCommand>,
    pending: &mut std::collections::VecDeque<SessionCommand>,
    event_tx: &mpsc::UnboundedSender<AgentEvent>,
) -> std::result::Result<bool, acp::Error> {
    event_tx
        .unbounded_send(AgentEvent::AuthRequired {
            choices: choices.to_vec(),
            detail,
        })
        .ok();
    while let Some(command) = command_rx.next().await {
        let SessionCommand::Authenticate(method_id) = command else {
            hold_command_during_login(command, pending, choices, event_tx);
            continue;
        };
        match run_login(
            connection, method_id, stderr, choices, command_rx, pending, event_tx,
        )
        .await?
        {
            LoginOutcome::Completed => return Ok(true),
            LoginOutcome::Abandoned => return Ok(false),
            LoginOutcome::Failed(reason) => {
                event_tx
                    .unbounded_send(AgentEvent::AuthRequired {
                        choices: choices.to_vec(),
                        detail: Some(reason),
                    })
                    .ok();
            }
        }
    }
    Ok(false)
}

/// Thin wrapper waiting for ACP request `future` with [`HANDSHAKE_TIMEOUT`] (entrance of each handshake).
async fn with_handshake_timeout<T>(
    label: &str,
    future: impl std::future::Future<Output = std::result::Result<T, acp::Error>>,
) -> std::result::Result<T, acp::Error> {
    with_timeout(HANDSHAKE_TIMEOUT, label, future).await
}

/// Wait for `future` with `timeout`. If the time is up, `acp::Error` (return type of closure =
/// Since it matches `Result<_, acp::Error>`, the caller's `?` / `.context()` will remain in effect). The reason is
/// Input directly to `message` = UI (`AgentEvent::Failed`) will display "Error: ... does not respond for N seconds".
/// The timer is the same as stdio `blocking` A thread that sleeps in the pool = no new dependencies, independent of the execution runtime of ACP.
/// The reason for using `timeout` as an argument is to pass a short value from the test so that you can verify the behavior without waiting 30 seconds.
async fn with_timeout<T>(
    timeout: std::time::Duration,
    label: &str,
    future: impl std::future::Future<Output = std::result::Result<T, acp::Error>>,
) -> std::result::Result<T, acp::Error> {
    use futures::future::{select, Either};
    let timer = blocking::unblock(move || std::thread::sleep(timeout));
    futures::pin_mut!(future, timer);
    match select(future, timer).await {
        Either::Left((result, _timer)) => result,
        Either::Right(((), _future)) => Err(acp::Error::new(
            acp::ErrorCode::INTERNAL_ERROR,
            format!(
                "{label} does not respond for {} seconds (agent hangs silently)",
                timeout.as_secs()
            ),
        )),
    }
}

/// Result of [`probe_providers`] (with the same response of `providers/list`).
#[derive(Debug, Clone, PartialEq)]
pub struct ProvidersProbe {
    /// Did you advertise `agentCapabilities.providers` (if `false` did not send list / set)?
    pub advertised: bool,
    /// `providers/list` before `providers/set`.
    pub before: serde_json::Value,
    /// `providers/list` after `providers/set`.
    pub after: serde_json::Value,
}

/// Check the actual adapter (issue #38 H3): initialize → `providers/list` → `providers/set` → `providers/list`
/// Send only. **No session is opened and no prompt is sent** (nothing goes to API). Only at hand.
pub async fn probe_providers(
    command: &AgentCommand,
    route: &connections::ProviderRoute,
) -> Result<ProvidersProbe> {
    let spec = CommandSpec::new(command.path.to_string_lossy(), &command.cwd)
        .args(command.args.clone())
        .envs(command.env.clone());
    let mut process = LocalHost::shared()
        .spawn_process(&spec)
        .with_context(|| format!("Unable to start ACP agent: {}", command.path.display()))?;
    let transport = acp::ByteStreams::new(
        blocking::Unblock::new(process.take_stdin()?),
        blocking::Unblock::new(process.take_stdout()?),
    );
    let route = route.clone();
    let probe = acp::Client
        .v1()
        .connect_with(transport, async move |connection| {
            let initialized = with_handshake_timeout(
                "ACP initialize",
                connection.send_request(initialize_request()).block_task(),
            )
            .await?;
            if initialized.agent_capabilities.providers.is_none() {
                return Ok(ProvidersProbe {
                    advertised: false,
                    before: serde_json::Value::Null,
                    after: serde_json::Value::Null,
                });
            }
            let list = async || {
                with_handshake_timeout(
                    "ACP providers/list",
                    connection
                        .send_request(acp::UntypedMessage::new(
                            "providers/list",
                            v1::ListProvidersRequest::new(),
                        )?)
                        .block_task(),
                )
                .await
            };
            let before = list().await?;
            set_provider(&connection, &route).await?;
            let after = list().await?;
            Ok(ProvidersProbe {
                advertised: true,
                before,
                after,
            })
        })
        .await
        .context("Failed to check providers/*");
    drop(process);
    probe
}

/// Start the agent and perform the ACP initialize handshake.
/// The return value is an initialization response (protocol version/agent ability). session/prompt will be loaded onto this connection (M4 continues).
pub async fn connect_and_initialize(command: &AgentCommand) -> Result<v1::InitializeResponse> {
    let mut child = child_process::command(&command.path)
        .args(&command.args)
        .current_dir(&command.cwd)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit()) // Agent logs to our stderr (easier to verify)
        .spawn()
        .with_context(|| {
            format!(
                "Unable to start claude-agent-acp: {}",
                command.path.display()
            )
        })?;

    let stdin = child.stdin.take().context("child process has no stdin")?;
    let stdout = child.stdout.take().context("child process has no stdout")?;
    // Synchronous pipe to futures' AsyncWrite / AsyncRead (same blocking::Unblock method as ACP crate's own stdio)
    let transport = acp::ByteStreams::new(
        blocking::Unblock::new(stdin),
        blocking::Unblock::new(stdout),
    );

    let response = acp::Client
        .v1()
        .connect_with(transport, async |connection| {
            with_handshake_timeout(
                "ACP initialize",
                connection.send_request(initialize_request()).block_task(),
            )
            .await
        })
        .await
        .context("ACP initialize failed")?;

    Ok(response)
}

/// Start the agent, initialize → new session → send 1 prompt → aggregate and return response text.
/// Non-streaming version that can be completed in one go (simple implementation that starts a process every time). The panel GPUI's
/// Call it in a background task and stream the result to transcript. Streaming (sequential reflection of `read_update`) continues.
pub async fn prompt_once(command: &AgentCommand, prompt: &str) -> Result<String> {
    let mut child = child_process::command(&command.path)
        .args(&command.args)
        .current_dir(&command.cwd)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()
        .with_context(|| {
            format!(
                "Unable to start claude-agent-acp: {}",
                command.path.display()
            )
        })?;

    let stdin = child.stdin.take().context("child process has no stdin")?;
    let stdout = child.stdout.take().context("child process has no stdout")?;
    let transport = acp::ByteStreams::new(
        blocking::Unblock::new(stdin),
        blocking::Unblock::new(stdout),
    );

    // Closure 'moves owned data so it can be static (does not introduce borrowing).
    let prompt = prompt.to_string();
    let cwd = command.cwd.clone();
    let result = acp::Client
        .v1()
        .connect_with(transport, async move |connection| {
            with_handshake_timeout(
                "ACP initialize",
                connection.send_request(initialize_request()).block_task(),
            )
            .await?;
            let acp::v1::SessionSetup { mut session, .. } = connection
                .build_session(&cwd)
                .block_task()
                .start_session()
                .await?;
            session.send_prompt(prompt)?;
            session.read_to_string().await
        })
        .await
        .context("ACP prompt failed");

    // Cleanup: Terminate and collect the child process. If it has already terminated, kill will fail (as expected).
    let _killed = child.kill();
    if let Err(error) = child.wait() {
        eprintln!("Failed to collect claude-agent-acp: {error}");
    }
    result
}

/// "Thread preferences" (authority mode, model, amount of thought) to match the agent when starting a session.
///
/// Follow-up commands ([`SessionCommand::SetMode`] / [`SessionCommand::SetConfig`]) from the UI are queued
/// **after the first prompt** with delayed startup and are deferred during the turn, so they do not affect the first turn.
/// [`run_session_on`] applies this immediately after `session/new` and before reading the first prompt, and displays the state after applying it.
/// Send to the UI as [`AgentEvent::Modes`] / [`AgentEvent::Configs`] (the collation on the UI side will match and no duplicate transmission will occur).
/// Each value is a display name or id (ignoring case). If the agent is not advertising, just leave it as default.
#[derive(Debug, Clone, Default)]
pub struct SessionPreferences {
    /// Play [`AgentEvent::AuthRequired`] when `auth_required` and wait for UI login. `false` is
    /// For callers who have no one to wait for (such as verification examples), return with failure as before.
    pub login_prompt: bool,
    /// Privilege mode (`session/set_mode`).
    pub mode: Option<String>,
    /// Model (`session/set_config_option`, category = Model).
    pub model: Option<String>,
    /// Thought level / effort (`session/set_config_option`, category = ThoughtLevel).
    pub effort: Option<String>,
    /// Settings outside of the model and amount of thought (Fast mode, etc., `session/set_config_option`). `(config_id of ACP,
    /// stored value)`; the value is a value_id for select and `true` / `false` for boolean ([`ConfigValue::to_stored`]).
    /// Match after the model (because if you change the model, the presence or absence of Fast mode will change). We will not send anything that is not in the advertisement.
    pub options: Vec<(String, String)>,
    /// The ACP session id used by this thread last time (remembered from [`AgentEvent::SessionStarted`]).
    /// If the agent advertises `loadSession`, take over the conversation with `session/load`. No ads/
    /// If the takeover fails, silently create a new session (SSH Return from disconnection/reboot/2026-09-08).
    pub resume: Option<String>,
    /// MCP server (resolved/[`mcp::resolve`] result) to pass to the agent in this session.
    /// **With ACP, the agent won't see any MCP unless you pass it** — On the agent side
    /// Even if it is registered in the configuration file, it will not appear in the session (at the beginning of the `mcp` module).
    pub mcp_servers: Vec<mcp::McpServerConfig>,
    /// Presets for how to create a session (Chat mode/`docs/CHAT.md` §5). `session/new` and
    /// Put the same `_meta` on **both** of `session/load` — if only one is used, the setting will be removed from the resumed conversation.
    pub preset: preset::SessionPreset,
    /// Pass the history played by `session/load` as [`AgentEvent::HistoryReplayed`] (O15).
    /// Displayed only when past conversations on the agent side (such as those created with CLI) are opened with mycoder. The usual restart
    /// The transcript is in the DB, so discard the playback (don't upload it twice).
    pub replay_history: bool,
    /// Connections (issue #38 H3, [`connections`]) to pass to this session. What can you give with `providers/set`?
    /// Send before `session/new` / `session/load`, otherwise pass in env at startup. `None` = agent
    /// Stay logged in as yourself.
    pub connection: Option<connections::ConnectionLaunch>,
}

/// **Resident Session Sequential Streaming**. Start the agent, open one session, and from `prompt_rx`
/// Send each prompt that arrives, reduce `session/update` to [`AgentEvent`], and sequentially stream it to `event_tx`.
/// Remains resident until `prompt_rx` is closed (= all sending handles are dropped) and maintains the process session
/// (Context continues within the same thread). Turn boundaries are `StopReason` = [`AgentEvent::TurnEnded`].
pub async fn run_session(
    command: AgentCommand,
    preferences: SessionPreferences,
    command_rx: mpsc::UnboundedReceiver<SessionCommand>,
    event_tx: mpsc::UnboundedSender<AgentEvent>,
) -> Result<()> {
    run_session_on(
        LocalHost::shared(),
        command,
        preferences,
        command_rx,
        event_tx,
    )
    .await
}

/// Resident ACP session on the specified host. Make remote filesystem and agent process coexist.
///
/// `preferences` is the thread's desired permission mode, model, and amount of thought (display name or id, ignoring case).
/// **Apply to the agent before reading the first prompt** — with delayed startup, the
/// The `SetMode` / `SetConfig` commands are lined up after Prompt, so if you don't match them here, your first turn will be delayed.
/// The agent runs in the default mode/model (the reason why bypass does not work - JOURNAL 2026-08-28).
/// "The pill is Opus, but Fable answers only the first time" has the same structure/2026-09-07).
pub async fn run_session_on(
    host: Arc<dyn Host>,
    command: AgentCommand,
    mut preferences: SessionPreferences,
    mut command_rx: mpsc::UnboundedReceiver<SessionCommand>,
    event_tx: mpsc::UnboundedSender<AgentEvent>,
) -> Result<()> {
    let command = if command.managed_npm.is_some() {
        blocking::unblock(move || install::prepare(command)).await
    } else {
        command
    };
    // `.mycoder/task.env` of the repository. In the session where you pass the connection key, enter the destination, communication path, and code to insert.
    // Do not read the variable to be changed (if read, the key can be intercepted/`connections::guarded_from_task_env`).
    let mut task_env = host::task_environment(host.as_ref(), &command.cwd)?;
    if preferences.connection.is_some() {
        let mut dropped: Vec<String> = task_env
            .keys()
            .filter(|name| connections::guarded_from_task_env(name))
            .cloned()
            .collect();
        dropped.sort();
        for name in &dropped {
            task_env.remove(name);
        }
        if !dropped.is_empty() {
            event_tx
                .unbounded_send(AgentEvent::TaskEnvSkipped(dropped))
                .ok();
        }
    }
    // How to pass the connection (issue #38 H3). Connections that can be passed with `providers/set` are first created without env (adapter's
    // Don't put the key in the process's env. The adapter sends the received destination and key to Claude Code's env and settings.
    // stronger than the env of `.claude/settings.json` in the repository). If it's an old adapter that doesn't advertise,
    //Add env and wake it up only once.
    let mut route = match &preferences.connection {
        Some(connection) if connection.provider.is_some() => ConnectionRoute::Providers,
        Some(_) => ConnectionRoute::Env,
        None => ConnectionRoute::None,
    };
    // Number of times the connector was restarted because it could not be used and the instructions to be played first on the next startup ([`Attempt::Restart`]).
    let mut restarts = 0;
    let mut pending = std::collections::VecDeque::new();
    loop {
        let attempt = run_session_attempt(
            &host,
            &command,
            &task_env,
            &preferences,
            route,
            AttemptStart {
                pending: std::mem::take(&mut pending),
                restarts,
            },
            &mut command_rx,
            &event_tx,
        )
        .await?;
        match attempt {
            Attempt::Finished => return Ok(()),
            Attempt::Restart {
                session_id,
                pending: carried,
            } => {
                restarts += 1;
                preferences.resume = Some(session_id);
                pending = carried;
            }
            Attempt::NeedsEnv => {
                eprintln!(
                    "{} does not advertise providers/set. Pass the connection as an environment variable and restart it",
                    command.path.display()
                );
                route = ConnectionRoute::Env;
            }
        }
    }
}

/// How to pass the connection (per invocation of [`run_session_on`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ConnectionRoute {
    /// No connection (agent's own login).
    None,
    /// `providers/set` (returns as [`Attempt::NeedsEnv`] if not advertised).
    Providers,
    /// Environment variables at startup.
    Env,
}

/// How one boot ends.
enum Attempt {
    /// The session has ended (the UI has abandoned/cut the transmission path).
    Finished,
    /// Agent not advertising `providers/set` (no session open). Restart with env.
    NeedsEnv,
    /// None of the connectors could be used. Take over `session_id` with `session/load` and restart it,
    /// Play `pending` (instruction to resend settings changes received during the turn) first.
    Restart {
        session_id: String,
        pending: std::collections::VecDeque<SessionCommand>,
    },
}

/// Send `providers/set` (before `session/new` / `session/load`/issue #38 H3). Rust's ACP crate
/// Since it does not have a request type, send params assembled with schema types using `UntypedMessage`. If refused, the caller
/// Return with [`connections::ProviderRejected`] without opening a session (silently with the agent's own login)
/// Do not run).
async fn set_provider(
    connection: &acp::v1::ConnectionTo<acp::Agent>,
    route: &connections::ProviderRoute,
) -> std::result::Result<(), acp::Error> {
    let message = acp::UntypedMessage::new("providers/set", route.set_request())?;
    with_handshake_timeout(
        "ACP providers/set",
        connection.send_request(message).block_task(),
    )
    .await
    .map(|_| ())
}

/// Environment variables to replace Claude Code's executable (read by claude-agent-acp).
const CLAUDE_EXECUTABLE_ENV: &str = "CLAUDE_CODE_EXECUTABLE";

/// Did you inform the conversation that you did not use the [`CLAUDE_EXECUTABLE_ENV`] specification (once per app launch)?
/// The same thing will happen in every thread until you change the specification, so it will not be added to the conversation every time it happens (it will be posted to the log every time).
static MISSING_CLAUDE_EXECUTABLE_NOTICED: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// If `CLAUDE_CODE_EXECUTABLE` points to a **nonexistent file**, do not use that specification (return the pointed destination).
///
/// The adapter generates the value of this variable as a Claude Code executable file. Pointing to a file that doesn't exist
/// "Claude Code native binary not found" neither `session/new` nor `session/load` pass, Claude's
/// Not a single thread can be opened (2026-11-19 actual machine: `~/.local/bin/claude` placed in the launchd environment,
/// `claude update` who put it in with npm deleted it). An empty value is read as "not specified" by both the adapter and SDK.
/// Occurs with Claude Code included with the adapter (confirmed with the source of claude-agent-acp 0.73.0 / 0.108.1).
///
/// We look at the values ​​passed to the child: `spec.env` first, and if not, the environment of this process (inherited from launchd/shell).
/// Don't touch the remote (you can't see the environment on the other side until you wake it up). The test does not look at the environment of this process.
/// (Does not change results due to development machine settings).
fn ignore_missing_claude_executable(
    _host: &dyn Host,
    command: &AgentCommand,
    spec: &mut CommandSpec,
) -> Option<PathBuf> {
    if !command.is_claude_adapter() {
        return None;
    }
    let inherited = (!cfg!(test))
        .then(|| std::env::var(CLAUDE_EXECUTABLE_ENV).ok())
        .flatten();
    let missing = missing_claude_executable(
        spec.env.get(CLAUDE_EXECUTABLE_ENV).map(String::as_str),
        inherited.as_deref(),
        // Treat it as absent only if it is found to be "not present" (if it is not readable due to permissions etc., pass the specification as is).
        |path| match std::fs::metadata(path) {
            Ok(_) => true,
            Err(error) => !matches!(
                error.kind(),
                std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
            ),
        },
    )?;
    spec.env
        .insert(CLAUDE_EXECUTABLE_ENV.to_string(), String::new());
    Some(missing)
}

/// [`ignore_missing_claude_executable`]'s decision. `configured` is the value of `spec.env`, `inherited` is
/// The value of this process's environment. If `spec.env` exists (even if it is empty), that is the value passed to the child, and if it is empty, it is "unspecified".
/// Check only the absolute path (specifying only the name will be looked for in the child PATH, so don't decide here).
fn missing_claude_executable(
    configured: Option<&str>,
    inherited: Option<&str>,
    exists: impl Fn(&Path) -> bool,
) -> Option<PathBuf> {
    let value = configured.or(inherited).filter(|value| !value.is_empty())?;
    let path = Path::new(value);
    (path.is_absolute() && !exists(path)).then(|| path.to_path_buf())
}

/// env (`ANTHROPIC_MODEL`) to **wake up** Claude in the thread model.
///
/// If not passed, Claude Code will wake up at `model` (e.g. `fable[1m]`) of `~/.claude/settings.json`,
/// `session/load` causes the adapter to switch to that model, then mycoder switches back to the desired model.
/// This round trip is recorded in the conversation as `/model fable` → `/model opus`, and every time the agent is woken up
/// Accumulates into the conversation (such as sending after an idle stop). The model reads it as "user switched"
/// It was (2026-11-09). If you pass it at startup, the desired model will be used from the beginning and no switching will occur.
///
/// Do not touch it in a session that passes a connection (another destination) (the model name system is different for each destination).
fn launch_model_env(
    command: &AgentCommand,
    preferences: &SessionPreferences,
) -> BTreeMap<String, String> {
    let model = preferences
        .model
        .as_deref()
        .map(str::trim)
        .filter(|model| {
            !model.is_empty()
                && !model.contains(char::is_whitespace)
                && !model.eq_ignore_ascii_case("default")
        })
        .filter(|_| preferences.connection.is_none() && command.is_claude_adapter());
    model
        .map(|model| ("ANTHROPIC_MODEL".to_string(), model.to_lowercase()))
        .into_iter()
        .collect()
}

/// Codex also wakes up in the thread model **before** reading the conversation. Just using SetConfig after load,
/// A warning about restarting with local default model remains in the conversation. Adapter passes to both new/load
/// Add model to CODEX_CONFIG. Chat/seat privileges/MCP After adding environment variables to avoid erasing the restrictions,
/// Edit the object. Invalid settings are treated as errors without being discarded, and the values ​​themselves are not included in the error.
fn apply_codex_launch_model(
    command: &AgentCommand,
    preferences: &SessionPreferences,
    spec: &mut CommandSpec,
) -> Result<()> {
    if !command.is_codex_adapter() || preferences.connection.is_some() {
        return Ok(());
    }
    let Some(model) = preferences.model.as_deref().map(str::trim).filter(|model| {
        !model.is_empty()
            && !model.contains(char::is_whitespace)
            && !model.eq_ignore_ascii_case("default")
    }) else {
        return Ok(());
    };
    let mut config = match spec.env.get("CODEX_CONFIG") {
        Some(config) => serde_json::from_str::<serde_json::Map<String, serde_json::Value>>(config)
            .map_err(|_| {
                anyhow::anyhow!("Please specify CODEX_CONFIG in Codex using JSON object.")
            })?,
        None => serde_json::Map::new(),
    };
    config.insert("model".into(), model.into());
    spec.env
        .insert("CODEX_CONFIG".into(), serde_json::to_string(&config)?);
    Ok(())
}

/// Id of the dedicated Chat agent injected into OpenCode's config (`agents.mycoder-chat`).
const OPENCODE_CHAT_AGENT: &str = "mycoder-chat";

/// Env override carrying OpenCode config; stronger than the repo's `opencode.json`. Connections,
/// presets, and `agent_servers` can each set one — Chat merges the layers instead of letting the
/// last one win.
const OPENCODE_CONFIG_CONTENT_ENV: &str = "OPENCODE_CONFIG_CONTENT";

/// Instruction discovery is a plugin; plugins are **ordered add/remove operations**, so appending
/// the removal `-opencode.config.instruction` after any earlier layers' entries turns discovery
/// off without losing the user's other plugin entries.
const OPENCODE_DISABLE_INSTRUCTIONS: &str = "-opencode.config.instruction";

/// Resolve OpenCode's global config directory from the values the child process will see.
///
/// Same resolution as OpenCode itself: a non-empty `OPENCODE_CONFIG_DIR` wins, then a non-empty
/// `XDG_CONFIG_HOME` + `opencode`, then `HOME` + `.config/opencode`; an empty value falls
/// through to the next rule.
fn opencode_global_config_dir_from(
    config_dir: Option<&str>,
    xdg_config_home: Option<&str>,
    home: Option<&str>,
) -> Option<PathBuf> {
    if let Some(dir) = config_dir.filter(|value| !value.is_empty()) {
        return Some(PathBuf::from(dir));
    }
    if let Some(xdg) = xdg_config_home.filter(|value| !value.is_empty()) {
        return Some(Path::new(xdg).join("opencode"));
    }
    home.filter(|value| !value.is_empty())
        .map(|home| Path::new(home).join(".config").join("opencode"))
}

/// Value of `name` as the child sees it: an explicit spec override (even an empty one — it beats
/// the parent's value) or, when the spec does not mention the key, the parent environment.
fn effective_child_env(spec: &CommandSpec, name: &str) -> Option<String> {
    match spec.env.get(name) {
        Some(value) => Some(value.clone()),
        None => std::env::var(name).ok(),
    }
}

fn opencode_global_config_dir(spec: &CommandSpec) -> Option<PathBuf> {
    let value = |name: &str| effective_child_env(spec, name);
    opencode_global_config_dir_from(
        value("OPENCODE_CONFIG_DIR").as_deref(),
        value("XDG_CONFIG_HOME").as_deref(),
        value("HOME").as_deref(),
    )
}

/// Append the resolved **global** `AGENTS.md` to the standalone prompt, in OpenCode's own
/// instruction format. OpenCode would normally read this file itself, but instruction discovery
/// is turned off for Chat, so the adapter passes the one ambient instruction file worth keeping
/// (`Instructions from: <path>` joined with a blank line, like OpenCode renders it). A missing
/// file is the normal "no global instructions" case; other read failures only warn.
fn append_global_opencode_instructions(prompt: &str, spec: &CommandSpec) -> String {
    let Some(path) = opencode_global_config_dir(spec).map(|dir| dir.join("AGENTS.md")) else {
        return prompt.to_string();
    };
    match std::fs::read_to_string(&path) {
        Ok(content) => format!(
            "{}\n\nInstructions from: {}\n{}",
            prompt.trim_end_matches('\n'),
            path.display(),
            content
        ),
        Err(error) => {
            if error.kind() != std::io::ErrorKind::NotFound {
                eprintln!(
                    "Could not read OpenCode's global AGENTS.md ({}): {error}",
                    path.display()
                );
            }
            prompt.to_string()
        }
    }
}

/// Deep-merge OpenCode config objects in layer order. Objects merge recursively; `plugins`
/// arrays concatenate (their entries are ordered add/remove operations); everything else is
/// overwritten by the later layer.
fn merge_opencode_config(
    base: &mut serde_json::Map<String, serde_json::Value>,
    incoming: serde_json::Map<String, serde_json::Value>,
) {
    for (key, value) in incoming {
        match (base.get_mut(&key), value) {
            (Some(serde_json::Value::Object(existing)), serde_json::Value::Object(object))
                if key != "plugins" =>
            {
                merge_opencode_config(existing, object);
            }
            (Some(serde_json::Value::Array(existing)), serde_json::Value::Array(mut incoming))
                if key == "plugins" =>
            {
                existing.append(&mut incoming);
            }
            (_, value) => {
                base.insert(key, value);
            }
        }
    }
}

/// Chat preset → OpenCode launch config (`docs/CHAT.md` §5).
///
/// OpenCode ignores `_meta`, so the Chat prompt travels as the generic
/// [`preset::SessionPreset::system_prompt`]: it becomes the `system` of a dedicated
/// `mycoder-chat` primary agent and the built-in `build` / `plan` agents are disabled, so the
/// agent starts as a conversational assistant instead of a coding agent. The layers'
/// `OPENCODE_CONFIG_CONTENT` values (`.mycoder/task.env`, `agent_servers`, preset, connection)
/// are merged instead of overwritten, so the connection's `enabled_providers` and any other
/// user config survive. The Chat and security keys (`default_agent`, the chat agent, disabled
/// agents, the plugin removal, and the isolation variables) are forced last: settings cannot
/// weaken them. Applied only to the OpenCode adapter with a Chat prompt; other sessions keep
/// the plain layering.
fn apply_opencode_chat(
    command: &AgentCommand,
    preferences: &SessionPreferences,
    config_layers: &[String],
    spec: &mut CommandSpec,
) -> Result<()> {
    if !command.is_opencode_adapter() {
        return Ok(());
    }
    let Some(prompt) = preferences.preset.system_prompt.as_deref() else {
        return Ok(());
    };
    // Parse every layer first: a malformed value fails the launch without echoing the contents,
    // and `spec` stays untouched.
    let mut config = serde_json::Map::new();
    for raw in config_layers {
        let object: serde_json::Map<String, serde_json::Value> = serde_json::from_str(raw)
            .map_err(|_| {
                anyhow::anyhow!(
                    "Please specify {OPENCODE_CONFIG_CONTENT_ENV} for OpenCode using a JSON object."
                )
            })?;
        merge_opencode_config(&mut config, object);
    }
    config.insert(
        "default_agent".to_string(),
        serde_json::json!(OPENCODE_CHAT_AGENT),
    );
    if !config.get("agents").is_some_and(|value| value.is_object()) {
        config.insert("agents".to_string(), serde_json::json!({}));
    }
    let agents = config
        .get_mut("agents")
        .and_then(serde_json::Value::as_object_mut)
        .expect("agents was just ensured to be an object");
    agents.insert(
        OPENCODE_CHAT_AGENT.to_string(),
        serde_json::json!({
            "description": "Chat",
            "mode": "primary",
            "system": append_global_opencode_instructions(prompt, spec),
        }),
    );
    for name in ["build", "plan"] {
        match agents.get_mut(name) {
            Some(serde_json::Value::Object(agent)) => {
                agent.insert("disabled".to_string(), serde_json::Value::Bool(true));
            }
            _ => {
                agents.insert(name.to_string(), serde_json::json!({ "disabled": true }));
            }
        }
    }
    match config
        .entry("plugins")
        .or_insert_with(|| serde_json::json!([]))
    {
        serde_json::Value::Array(entries) => {
            entries.push(serde_json::json!(OPENCODE_DISABLE_INSTRUCTIONS))
        }
        other => *other = serde_json::json!([OPENCODE_DISABLE_INSTRUCTIONS]),
    }
    spec.env.insert(
        OPENCODE_CONFIG_CONTENT_ENV.to_string(),
        serde_json::Value::Object(config).to_string(),
    );
    // Isolation switches win over every earlier layer: no project config (instructions included)
    // and no Claude Code import for a Chat session.
    spec.env.insert(
        "OPENCODE_DISABLE_PROJECT_CONFIG".to_string(),
        "1".to_string(),
    );
    spec.env
        .insert("OPENCODE_DISABLE_CLAUDE_CODE".to_string(), "1".to_string());
    Ok(())
}

/// What to bring in one boot (continued from [`Attempt::Restart`]).
struct AttemptStart {
    /// The first instructions to play when opening a session (resend instructions and configuration changes that arrived during the previous startup turn).
    pending: std::collections::VecDeque<SessionCommand>,
    /// Number of times the connector was restarted because it was not usable (0 for the first startup).
    restarts: usize,
}

/// One start of [`run_session_on`] (wakes up the process and until the session ends).
#[allow(clippy::too_many_arguments)]
async fn run_session_attempt(
    host: &Arc<dyn Host>,
    command: &AgentCommand,
    task_env: &std::collections::HashMap<String, String>,
    preferences: &SessionPreferences,
    route: ConnectionRoute,
    start: AttemptStart,
    command_rx: &mut mpsc::UnboundedReceiver<SessionCommand>,
    event_tx: &mpsc::UnboundedSender<AgentEvent>,
) -> Result<Attempt> {
    let connection_env = preferences
        .connection
        .as_ref()
        .filter(|_| route == ConnectionRoute::Env)
        .map(|connection| connection.env.clone())
        .unwrap_or_default();
    let launch_env = launch_model_env(command, preferences);
    // OpenCode Chat merges the layers' `OPENCODE_CONFIG_CONTENT` (last-write-wins would drop the
    // connection's `enabled_providers`), so extract the values **before** the spec moves the maps.
    let opencode_config_layers = [
        launch_env.get(OPENCODE_CONFIG_CONTENT_ENV),
        task_env.get(OPENCODE_CONFIG_CONTENT_ENV),
        command.env.get(OPENCODE_CONFIG_CONTENT_ENV),
        preferences.preset.env.get(OPENCODE_CONFIG_CONTENT_ENV),
        connection_env.get(OPENCODE_CONFIG_CONTENT_ENV),
    ]
    .into_iter()
    .flatten()
    .cloned()
    .collect::<Vec<String>>();
    let mut spec = CommandSpec::new(command.path.to_string_lossy(), &command.cwd)
        .args(command.args.clone())
        // Weakest layer (can be overwritten by any of task.env, agent_servers, presets, and connections).
        .envs(launch_env)
        .envs(task_env.clone())
        .envs(command.env.clone())
        // Preset environment variables take precedence over the user's agent_servers settings (Chat import blocking cannot be removed through settings).
        .envs(preferences.preset.env.clone())
        // Connection variables are the last (do not overwrite any of task.env, agent_servers, or presets).
        .envs(connection_env);
    apply_codex_launch_model(command, preferences, &mut spec)?;
    // OpenCode Chat: merge the layers' `OPENCODE_CONFIG_CONTENT`, then force the Chat agent and
    // the isolation switches (only when the adapter is OpenCode and a Chat prompt is present).
    apply_opencode_chat(command, preferences, &opencode_config_layers, &mut spec)?;
    // Value to hide from stderr when it crashes immediately after startup (in addition to env, `providers/set` header = key).
    let mut secret_env = spec.env.clone();
    if let Some(provider) = preferences
        .connection
        .as_ref()
        .and_then(|connection| connection.provider.as_ref())
    {
        for (name, value) in &provider.headers {
            secret_env.insert(format!("CONNECTION_HEADER_{name}"), value.clone());
        }
    }
    // Don't use `CLAUDE_CODE_EXECUTABLE`, which points to a file that doesn't exist (use Claude Code included with the adapter).
    if let Some(missing) = ignore_missing_claude_executable(host.as_ref(), command, &mut spec) {
        let message = format!(
            "{} pointed to by {CLAUDE_EXECUTABLE_ENV} was not found. Do not use this specification and start with the Claude Code included with the adapter.",
            missing.display()
        );
        eprintln!("{message}");
        if !MISSING_CLAUDE_EXECUTABLE_NOTICED.swap(true, std::sync::atomic::Ordering::Relaxed) {
            event_tx.unbounded_send(AgentEvent::Notice(message)).ok();
        }
    }
    let spawned_at = std::time::Instant::now();
    let watch_connectors = preferences.preset.watch_connectors;
    let AttemptStart {
        pending: mut carried,
        restarts,
    } = start;
    let mut process = host
        .spawn_process(&spec)
        .with_context(|| format!("Unable to start ACP agent: {}", command.path.display()))?;
    let stdin = process.take_stdin()?;
    let stdout = process.take_stdout()?;
    let transport = acp::ByteStreams::new(
        blocking::Unblock::new(stdin),
        blocking::Unblock::new(stdout),
    );
    // Read URL while logged in ([`run_login`]).
    let login_stderr = process.stderr_tail();

    let cwd = command.cwd.clone();
    // Did you open the session? (Only failures before opening are treated as ``it started and ended immediately'' and the reason is shown.)
    let session_opened = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let opened = session_opened.clone();
    let exit_events = event_tx.clone();
    // `providers/set` was refused (session not open/UI says it).
    let mut provider_rejected: Option<connections::ProviderRejected> = None;
    let outcome = acp::Client
        .v1()
        .connect_with(transport, async |connection| {
            let initialized = with_handshake_timeout(
                "ACP initialize",
                connection.send_request(initialize_request()).block_task(),
            )
            .await?;
            // Method to log in with ACP. If it's empty or there's no one to wait for, `auth_required` is a normal failure.
            let login_choices = if preferences.login_prompt {
                auth_choices(&initialized.auth_methods)
            } else {
                Vec::new()
            };
            // Configuration changes that arrive while waiting for login (carry over to turn queue).
            let mut deferred: std::collections::VecDeque<SessionCommand> =
                std::mem::take(&mut carried);
            // Is this the first instruction in this startup (wait for the list of connectors to be completed only once)?
            let mut first_prompt = true;
            // Were you logged in before opening this session (informs the UI after opening)?
            let mut logged_in = false;
            // Connect (issue #38 H3): send `providers/set` before `session/new` / `session/load`.
            // For agents that do not advertise, return without opening a session and have them wake up again using env.
            if route == ConnectionRoute::Providers {
                if initialized.agent_capabilities.providers.is_none() {
                    return Ok(Attempt::NeedsEnv);
                }
                if let Some((name, provider)) = preferences.connection.as_ref().and_then(|launch| {
                    launch
                        .provider
                        .as_ref()
                        .map(|provider| (launch.name.as_str(), provider))
                }) {
                    if let Err(error) = set_provider(&connection, provider).await {
                        provider_rejected = Some(connections::ProviderRejected {
                            connection: name.to_string(),
                            reason: error.to_string(),
                        });
                        return Err(error);
                    }
                }
            }
            // `session/load` if you have the last session id and the agent advertised `loadSession`
            // Take over the conversation (SSH You can continue talking in the same thread even after disconnecting or restarting).
            //
            // During load, the agent **plays** the history with `session/update` before responding. crate is
            // Instead of discarding notifications addressed to sessions for which handlers have not been registered, **accumulate them and send them at attach**, so first
            // Attach with a temporary response, receive updates that arrive while waiting for load on your own channel, and discard them
            // = Old conversations are not duplicated in the transcript. At the same time as the response, the part that was ready is also discarded.
            // However, the **status** (command list, conversation name, goal) is not discarded ([`forward_replayed_state`]).
            // It may arrive in the same window as playback, and if you discard it, the `/` completion will be empty until the next update.
            // Only when opening a past conversation on the agent side (`replay_history`), playback is changed to transcript
            // Fold into the item and pass it once after successful load (O15/[`history::ReplayLog`]).
            // If load fails (id is old/record on agent side has disappeared), continue with a new session.
            // However, if the transport is closed, there is no point in continuing, so exit.
            // Copy the MCP server that can be used in this session into the ACP type. **The agent will not give it to you unless you give it to them.
            // I don't see any** (beginning of `mcp` module). If you can't give it to me, don't drop it and let me know.
            let (mcp_servers, skipped_mcp) = mcp::to_acp_servers(
                &preferences.mcp_servers,
                &initialized.agent_capabilities.mcp_capabilities,
            );
            for (name, reason) in &skipped_mcp {
                let message = format!(
                    "MCP Failed to pass server '{name}': {}",
                    reason.describe()
                );
                eprintln!("{message}");
                event_tx.unbounded_send(AgentEvent::Notice(message)).ok();
            }

            // preset `_meta`. Use the same thing for new and load (see `preset`'s comment above).
            let session_meta = preferences.preset.to_meta();

            let accepts_images = initialized.agent_capabilities.prompt_capabilities.image;
            let can_load = initialized.agent_capabilities.load_session;
            let resume_id = preferences.resume.clone().filter(|_| can_load);
            let mut resumed_session = None;
            if let Some(previous) = resume_id {
                use futures::future::FutureExt as _;
                // If you are not logged in and load is refused, log in and reread it only once (do not lose the conversation).
                let mut may_retry_load = !login_choices.is_empty();
                loop {
                    let mut replay_log = preferences
                        .replay_history
                        .then(|| history::ReplayLog::new(history::REPLAY_KEEP));
                    // The SDK installs the session route before publishing `session/load`, so replay
                    // notifications sent before the response stay buffered in the session instead of
                    // being dropped (no temporary handler is needed).
                    let setup = connection
                        .load_session_from(
                            v1::LoadSessionRequest::new(previous.clone(), &cwd)
                                .mcp_servers(mcp_servers.clone())
                                .meta(session_meta.clone()),
                        )
                        .block_task()
                        .start_session()
                        .await;
                    match setup {
                        Ok(acp::v1::SessionSetup {
                            mut session,
                            response,
                            ..
                        }) => {
                            // Drain the history replayed while `session/load` was in flight.
                            while let Some(Ok(replayed)) = session.read_update().now_or_never() {
                                forward_replayed_state(replayed, event_tx, replay_log.as_mut())
                                    .await;
                            }
                            if let Some(replay_log) = replay_log.take() {
                                let (items, omitted) = replay_log.finish();
                                event_tx
                                    .unbounded_send(AgentEvent::HistoryReplayed { items, omitted })
                                    .ok();
                            }
                            resumed_session =
                                Some((session, response.modes, response.config_options));
                            break;
                        }
                        Err(error) if acp::is_incoming_transport_closed(&error) => {
                            return Err(error)
                        }
                        Err(error) if may_retry_load && is_auth_required(&error) => {
                            may_retry_load = false;
                            if !wait_for_login(
                                &connection,
                                None,
                                &login_stderr,
                                &login_choices,
                                &mut *command_rx,
                                &mut deferred,
                                event_tx,
                            )
                            .await?
                            {
                                return Ok(Attempt::Finished);
                            }
                            logged_in = true;
                            continue;
                        }
                        Err(error) => {
                            eprintln!("ACP session/load failed (continue with new session): {error}");
                        }
                    }
                    break;
                }
            }
            let resumed = resumed_session.is_some();
            let (mut session, modes_state, config_options) = match resumed_session {
                Some(resumed_session) => resumed_session,
                None => {
                    // `start_session` keeps the full response, including `config_options` and `modes`.
                    let setup = loop {
                        let attempt = connection
                            .build_session_from(
                                v1::NewSessionRequest::new(&cwd)
                                    .mcp_servers(mcp_servers.clone())
                                    .meta(session_meta.clone()),
                            )
                            .block_task()
                            .start_session()
                            .await;
                        match attempt {
                            Ok(setup) => break setup,
                            Err(error) if !login_choices.is_empty() && is_auth_required(&error) => {
                                // If the login was successful but declined, write the reason on the card
                                // (Example: I could choose the method, but GEMINI_API_KEY is missing).
                                let detail = logged_in.then(|| auth_failure_text(&error));
                                if !wait_for_login(
                                    &connection,
                                    detail,
                                    &login_stderr,
                                    &login_choices,
                                    &mut *command_rx,
                                    &mut deferred,
                                    event_tx,
                                )
                                .await?
                                {
                                    return Ok(Attempt::Finished);
                                }
                                logged_in = true;
                            }
                            Err(error) => return Err(error),
                        }
                    };
                    let modes_state = setup.response.modes.clone();
                    let config_options = setup.response.config_options.clone();
                    (setup.session, modes_state, config_options)
                }
            };
            opened.store(true, std::sync::atomic::Ordering::SeqCst);
            if logged_in {
                event_tx.unbounded_send(AgentEvent::AuthLoginCompleted).ok();
            }
            // Receive insertion (`_session/steering`) into the running turn. Determine by the actual initialize.
            let steerable = steering_supported(initialized.meta.as_ref());
            event_tx
                .unbounded_send(AgentEvent::SessionStarted {
                    session_id: session.session_id().to_string(),
                    resumed,
                    resumable: can_load,
                    steerable,
                })
                .ok();
            // Entrance of operation to target (`_meta.goal`/O17 in Codex). Play only when advertisements are shown (UI is
            // SessionStarted erases the previous operation, so if there are no ads, no operation will be performed).
            let goal_control = goal_controls(initialized.meta.as_ref());
            if let Some((_, actions)) = goal_control.as_ref() {
                event_tx
                    .unbounded_send(AgentEvent::GoalControls(actions.clone()))
                    .ok();
            }
            // Send the operation to the target (do not wait for the response, the result will arrive by updating `_meta.goal`).
            let session_id_text = session.session_id().to_string();
            let send_goal_action = |action: GoalAction| {
                let Some((method, _)) = goal_control.as_ref() else {
                    return;
                };
                let params = serde_json::json!({
                    "sessionId": session_id_text,
                    "action": action.as_str(),
                });
                match acp::UntypedMessage::new(method, params) {
                    Ok(message) => connection.send_request(message).detach(),
                    Err(error) => eprintln!("Unable to set target operation: {error}"),
                }
            };
            // Send the insert and return the response future (wait for the response in the turn/waiting select).
            let send_steer = |text: String, images: Vec<PromptImage>| {
                use futures::future::FutureExt as _;
                let params = SteerParams {
                    session_id: session_id_text.clone(),
                    prompt: prompt_blocks(text, images, accepts_images, event_tx),
                    meta: serde_json::json!({"steering": {"idleBehavior": "promptRequired"}}),
                };
                match acp::UntypedMessage::new(STEER_METHOD, params) {
                    Ok(message) => connection.send_request(message).block_task().boxed(),
                    Err(error) => futures::future::ready(Err(error)).boxed(),
                }
                .fuse()
            };

            //List of authority modes advertised by the agent Set the current mode to the UI (assemble the selector in the actual mode).
            // If the desired mode is in the ad, set_mode **here** (before the first prompt) and go to the UI
            // Stream the applied current = UI side matching matches and double sending does not occur.
            let advertised = modes_state.as_ref().map(|state| {
                let modes: Vec<(String, String)> = state
                    .available_modes
                    .iter()
                    .map(|mode| (mode.id.to_string(), mode.name.clone()))
                    .collect();
                (modes, state.current_mode_id.to_string())
            });
            if let Some((modes, mut current)) = advertised {
                let desired_id = preferences.mode.as_deref().and_then(|desired| {
                    modes
                        .iter()
                        .find(|(id, _)| id == desired)
                        .map(|(id, _)| id.clone())
                });
                if let Some(desired_id) = desired_id {
                    if desired_id != current
                        && connection
                            .send_request(v1::SetSessionModeRequest::new(
                                session.session_id().clone(),
                                desired_id.clone(),
                            ))
                            .block_task()
                            .await
                            .is_ok()
                    {
                        current = desired_id;
                    }
                }
                event_tx
                    .unbounded_send(AgentEvent::Modes { modes, current })
                    .ok();
            }
            // Adjust configuration options (model/thinking level) to the thread's wishes **before the first prompt**.
            // UI sends `SetConfig` after receiving `Configs`, but with delayed startup it is placed after Prompt
            // Lined up, stacked in deferred during turn = first turn runs with agent default model
            // (The pill is Opus, the response is Fable, the true identity. The same structure as the mode bypass race).
            // Don't send a request that isn't in the ad (UI adopts the ad current and matches the pill).
            // If you send the list after application to the UI, the UI side will match and double submission will not occur.
            if let Some(options) = &config_options {
                let mut configs = map_config_options(options);
                //Model → amount of thought → other order. Changing the model changes the amount of thinking and the presence or absence of Fast mode.
                // Since it changes, redraw the list of responses each time you send one.
                let wishes = [
                    (preferences.model.as_deref())
                        .map(|desired| ConfigWish::Category(ConfigCategory::Model, desired)),
                    (preferences.effort.as_deref())
                        .map(|desired| ConfigWish::Category(ConfigCategory::ThoughtLevel, desired)),
                ]
                .into_iter()
                .flatten()
                .chain(
                    preferences
                        .options
                        .iter()
                        .map(|(config_id, stored)| ConfigWish::Stored(config_id, stored)),
                );
                for wish in wishes {
                    let preferred = match wish {
                        ConfigWish::Category(category, desired) => {
                            find_config_choice(&configs, category, desired)
                        }
                        ConfigWish::Stored(config_id, stored) => {
                            find_stored_config(&configs, config_id, stored)
                        }
                    };
                    let Some(preferred) = preferred.filter(|preferred| !preferred.is_current)
                    else {
                        continue;
                    };
                    if let Ok(response) = connection
                        .send_request(v1::SetSessionConfigOptionRequest::new(
                            session.session_id().clone(),
                            preferred.config_id,
                            preferred.value.to_acp(),
                        ))
                        .block_task()
                        .await
                    {
                        configs = map_config_options(&response.config_options);
                    }
                }
                event_tx.unbounded_send(AgentEvent::Configs(configs)).ok();
            }

            // ID for sending `session/cancel` during turn (`session` is
            // It will be variable borrowed in `read_update`, so make a note of it first).
            let session_id = session.session_id().clone();
            // `deferred`: Queue to avoid dropping non-Cancel commands (model changes, etc.) that arrive during the turn.
            // Process in order after the turn is folded (continue from what arrived while waiting for login).
            // Insertion waiting for response (watch across turns).
            let mut steering = Steering::new();

            // Handle instructions from the UI (prompt/mode change) in a single channel.
            loop {
                let session_command = match deferred.pop_front() {
                    Some(command) => command,
                    None => {
                        // Keep an eye on transport's EOF even while waiting. If you wait only for command, SSH will disconnect.
                        // Even if the agent disappears, you won't notice it until the next send, and only after sending
                        // Becomes "Incoming transport closed" (part of 2026-09-08's report).
                        //
                        // Also read updates from the agent while waiting (pass through the same path as during the turn). command
                        // The list usually arrives immediately after `session/new`, and the conversation name arrives a few seconds after the end of the turn.
                        // If you don't read it, the UI won't reach the beginning of the next prompt (O2). Read updates first
                        // Same reason as during turn (don't postpone updates that arrived before the sent prompt).
                        use futures::future::FutureExt as _;
                        let idle_event = {
                            let update = session.read_update().fuse();
                            let next_command = command_rx.next().fuse();
                            let closed = connection.incoming_closed().fuse();
                            futures::pin_mut!(update, next_command, closed);
                            futures::select_biased! {
                                update = update => IdleEvent::Update(Box::new(update)),
                                response = &mut steering.response => IdleEvent::Steered(response),
                                command = next_command => IdleEvent::Command(command),
                                _ = closed => IdleEvent::Closed,
                            }
                        };
                        match idle_event {
                            IdleEvent::Update(result) => match *result {
                                Ok(message) => {
                                    handle_session_message(message, event_tx).await?;
                                    continue;
                                }
                                Err(error) => {
                                    if acp::is_incoming_transport_closed(&error) {
                                        event_tx.unbounded_send(AgentEvent::SessionLost).ok();
                                        break;
                                    }
                                    // The update channel is broken (this will not happen as long as the session lasts). Even if I reread it
                                    // Since the same failure returns immediately, close the session without letting it run idly.
                                    return Err(error);
                                }
                            },
                            // Insertion response sent at turn close. Even if there is a waiting period, it is already
                            // Since there is no turn, return without sending.
                            IdleEvent::Steered(response) => {
                                if response
                                    .as_ref()
                                    .is_err_and(acp::is_incoming_transport_closed)
                                {
                                    event_tx.unbounded_send(AgentEvent::SessionLost).ok();
                                    break;
                                }
                                steering.settle(response, event_tx);
                                steering.release_waiting(event_tx);
                                continue;
                            }
                            IdleEvent::Command(Some(command)) => command,
                            // UI drops the send handle = this session is over.
                            IdleEvent::Command(None) => break,
                            IdleEvent::Closed => {
                                // Delete any updates that arrived just before closing (conversation names, etc.) without missing them, then fold.
                                while let Some(Ok(message)) = session.read_update().now_or_never() {
                                    if let Err(error) =
                                        handle_session_message(message, event_tx).await
                                    {
                                        eprintln!("Unable to process update immediately before disconnect: {error}");
                                    }
                                }
                                event_tx.unbounded_send(AgentEvent::SessionLost).ok();
                                break;
                            }
                        }
                    }
                };
                let (prompt, images) = match session_command {
                    SessionCommand::Prompt(prompt) => (prompt, Vec::new()),
                    SessionCommand::PromptWithImages { text, images } => (text, images),
                    // Cancel outside the turn is silently discarded since there is nothing to fold.
                    SessionCommand::Cancel => continue,
                    // Login when the token expires in the open session. Once passed, the UI will resend the last utterance.
                    SessionCommand::Authenticate(method_id) => {
                        match run_login(
                            &connection,
                            method_id,
                            &login_stderr,
                            &login_choices,
                            &mut *command_rx,
                            &mut deferred,
                            event_tx,
                        )
                        .await?
                        {
                            LoginOutcome::Completed => {
                                event_tx.unbounded_send(AgentEvent::AuthLoginCompleted).ok();
                            }
                            LoginOutcome::Failed(reason) => {
                                event_tx
                                    .unbounded_send(AgentEvent::AuthRequired {
                                        choices: login_choices.clone(),
                                        detail: Some(reason),
                                    })
                                    .ok();
                            }
                            LoginOutcome::Abandoned => break,
                        }
                        continue;
                    }
                    // There is no turn to insert. Return without sending (UI resends as normal send).
                    SessionCommand::Steer { id, .. } => {
                        event_tx
                            .unbounded_send(AgentEvent::Steered {
                                id,
                                outcome: SteerOutcome::TurnOver,
                            })
                            .ok();
                        continue;
                    }
                    SessionCommand::Goal(action) => {
                        send_goal_action(action);
                        continue;
                    }
                    SessionCommand::SetMode(mode_id) => {
                        connection
                            .send_request(v1::SetSessionModeRequest::new(
                                session.session_id().clone(),
                                mode_id,
                            ))
                            .block_task()
                            .await
                            .ok();
                        continue;
                    }
                    SessionCommand::SetConfig { config_id, value } => {
                        // Change model/thinking level/Fast mode etc. The response is an updated list, so it will be reflected on the UI.
                        if let Ok(response) = connection
                            .send_request(v1::SetSessionConfigOptionRequest::new(
                                session.session_id().clone(),
                                config_id,
                                value.to_acp(),
                            ))
                            .block_task()
                            .await
                        {
                            event_tx
                                .unbounded_send(AgentEvent::Configs(map_config_options(
                                    &response.config_options,
                                )))
                                .ok();
                        }
                        continue;
                    }
                };
                // Don't use `Session::send_prompt`: it spawns the response handler as an in-connection task
                // so that if the agent returns an error response (e.g. API disconnected from streaming)
                // The connection driver crashes via the task actor, resulting in "ACP session abnormally terminated".
                // If you send it yourself and wait for the response in the turn loop, you can limit the failure to just that turn.
                // (A response is returned = the connection and process are alive, so the session can be maintained and retransmitted).
                // The session that monitors the connector makes the immediate instruction wait until the list is complete
                // ([`connector_grace`]). If it happens while you're waiting ahead or typing, there's usually no time left.
                if watch_connectors && std::mem::take(&mut first_prompt) {
                    let grace = connector_grace(restarts);
                    let waited = spawned_at.elapsed();
                    if waited < grace {
                        let rest = grace - waited;
                        blocking::unblock(move || std::thread::sleep(rest)).await;
                    }
                }
                // Write down the instructions before sending so that you can resend the same instructions when you wake up again.
                let resend = watch_connectors.then(|| {
                    if images.is_empty() {
                        SessionCommand::Prompt(prompt.clone())
                    } else {
                        SessionCommand::PromptWithImages {
                            text: prompt.clone(),
                            images: images.clone(),
                        }
                    }
                });
                // The turn I decided to restart. Subsequent updates will not be sent to the UI (they will be sent to the destination where they will be discarded), but at the end.
                // Return [`Attempt::Restart`]. Since there is no one to answer the question about authority, it will be treated as canceled.
                let mut restarting = false;
                let (discard_tx, _discarded) = mpsc::unbounded::<AgentEvent>();
                let prompt_response = connection
                    .send_request(v1::PromptRequest::new(
                        session_id.clone(),
                        prompt_blocks(prompt, images, accepts_images, event_tx),
                    ))
                    .block_task()
                    .fuse();
                futures::pin_mut!(prompt_response);
                // This is where the real turn begins. In the UI, including the second run from deferred.
                // Make running stand up (to block the loss of optimistic UI). Pairs with TurnEnded.
                event_tx.unbounded_send(AgentEvent::TurnStarted).ok();
                loop {
                    // Agent update, merge response, prompt response, and UI command **simultaneously**
                    // wait. If you don't do this, you won't be able to receive cancel during your turn (while waiting at `read_update`).
                    // Since `read_update` is a channel reception, even if future is discarded midway, it will not be missed.
                    // `select_biased!` order (ARCHITECTURE §7.6):
                    // - Updates first: There are unprocessed updates left on the channel when the response (termination) arrives.
                    // (the response is the last on the stream, but both become ready at the same time),
                    // A fair select will miss the last chunk.
                    // - Merge response before prompt response: If they arrive at the same time, insert the merged sentence
                    // Put it before the end of the turn (the UI goes into the transcript there).
                    // - Prompt response before command: `Steer` even though the end is at hand
                    // Don't send it to the finished turn (codex-acp makes it your turn).
                    let turn_event = {
                        use futures::future::FutureExt as _;
                        let update = session.read_update().fuse();
                        let command = command_rx.next().fuse();
                        futures::pin_mut!(update, command);
                        futures::select_biased! {
                            update = update => TurnEvent::Update(Box::new(update)),
                            response = &mut steering.response => TurnEvent::Steered(response),
                            result = prompt_response => TurnEvent::PromptFinished(result),
                            command = command => TurnEvent::Command(command),
                        }
                    };
                    let update = match turn_event {
                        TurnEvent::Command(Some(SessionCommand::Cancel)) => {
                            // People stopped it. Even if you are in the middle of raising it again, fold it normally without sending it again.
                            restarting = false;
                            // Since this is a notification, there is no response. agent `StopReason::Cancelled`
                            // Return and fold the turn → TurnEnded flows in the StopReason branch below.
                            connection
                                .send_notification(v1::CancelNotification::new(session_id.clone()))
                                .ok();
                            continue;
                        }
                        // Send the target's operation without waiting (use this only when you want to stop the turn the target is running on its own).
                        TurnEvent::Command(Some(SessionCommand::Goal(action))) => {
                            send_goal_action(action);
                            continue;
                        }
                        // Insertion into the running turn. Don’t deferred — if you wait, your turn will end.
                        // It arrives after you close it, so there's no point in plugging it in. Do not send to agents without advertising.
                        TurnEvent::Command(Some(SessionCommand::Steer { id, text, images })) => {
                            if !steerable {
                                event_tx
                                    .unbounded_send(AgentEvent::Steered {
                                        id,
                                        outcome: SteerOutcome::Refused(
                                            "This agent does not advertise merges"
                                                .to_string(),
                                        ),
                                    })
                                    .ok();
                            } else if steering.in_flight.is_some() {
                                steering.waiting.push_back((id, text, images));
                            } else {
                                steering.in_flight = Some(id);
                                steering.response = send_steer(text, images);
                            }
                            continue;
                        }
                        TurnEvent::Steered(response) => {
                            if response
                                .as_ref()
                                .is_err_and(acp::is_incoming_transport_closed)
                            {
                                event_tx.unbounded_send(AgentEvent::SessionLost).ok();
                                return Ok(Attempt::Finished);
                            }
                            steering.settle(response, event_tx);
                            // Send the next item you were waiting for (still in turn).
                            if let Some((id, text, images)) = steering.waiting.pop_front() {
                                steering.in_flight = Some(id);
                                steering.response = send_steer(text, images);
                            }
                            continue;
                        }
                        // Model changes etc. during a turn are processed after folding (so that they are not missed).
                        TurnEvent::Command(Some(other)) => {
                            deferred.push_back(other);
                            continue;
                        }
                        // UI dropped. Fold the turn and go through the outside.
                        TurnEvent::Command(None) => break,
                        TurnEvent::Update(result) => match *result {
                            Ok(update) => update,
                            Err(error) => {
                                if acp::is_incoming_transport_closed(&error) {
                                    event_tx.unbounded_send(AgentEvent::SessionLost).ok();
                                    return Ok(Attempt::Finished);
                                }
                                steering.release_waiting(event_tx);
                                event_tx
                                    .unbounded_send(AgentEvent::Failed(error.to_string()))
                                    .ok();
                                break;
                            }
                        },
                        // End of turn. Interruption (rejection/cancellation) is considered a "ending that requires caution"
                        // Distinguish. Reaching the upper limit and unknown variants are treated as completed (conversation can continue).
                        TurnEvent::PromptFinished(Ok(_)) | TurnEvent::PromptFinished(Err(_))
                            if restarting =>
                        {
                            steering.release_waiting(event_tx);
                            if let Some(resend) = resend {
                                deferred.push_front(resend);
                            }
                            return Ok(Attempt::Restart {
                                session_id: session_id.to_string(),
                                pending: std::mem::take(&mut deferred),
                            });
                        }
                        TurnEvent::PromptFinished(Ok(response)) => {
                            let end = match response.stop_reason {
                                v1::StopReason::Refusal | v1::StopReason::Cancelled => {
                                    TurnEnd::Interrupted
                                }
                                _ => TurnEnd::Completed,
                            };
                            // Token used this turn (O11). The UI is written in the ledger along with the cost using TurnEnded.
                            if let Some(tokens) = response
                                .meta
                                .as_ref()
                                .and_then(usage::turn_tokens_from_quota)
                            {
                                event_tx.unbounded_send(AgentEvent::TurnUsage(tokens)).ok();
                            }
                            // Inserts that have not yet been sent will not be sent in the closed turn (the UI will resend them).
                            // Waiting for a response will arrive while waiting.
                            steering.release_waiting(event_tx);
                            event_tx
                                .unbounded_send(AgentEvent::TurnEnded { reason: end })
                                .ok();
                            break;
                        }
                        // prompt ended with an error response (e.g. "Connection closed mid-response" =
                        // API streaming disconnect). Failed drops running on the UI side.
                        // Terminal event that causes an error in transcript. Fold this turn only and go to the outer loop
                        // Go back and maintain the session (user can resend in the same thread).
                        TurnEvent::PromptFinished(Err(error)) => {
                            if acp::is_incoming_transport_closed(&error) {
                                // Agent disappeared (process terminated/SSH disconnected). This session
                                // Never respond again (crate immediately responds to request after EOF with the same error)
                                // Drop), so not only turns but also sessions are folded. If you maintain
                                // "Incoming transport closed" keeps returning every time I send something
                                // (reported by 2026-09-08). The UI uses SessionLost to discard the transmission path and
                                //Restart on next transmission.
                                event_tx.unbounded_send(AgentEvent::SessionLost).ok();
                                return Ok(Attempt::Finished);
                            }
                            steering.release_waiting(event_tx);
                            event_tx
                                .unbounded_send(AgentEvent::Failed(error.to_string()))
                                .ok();
                            // Login expired in a running session. Show them the method and let them choose again.
                            if !login_choices.is_empty() && is_auth_required(&error) {
                                event_tx
                                    .unbounded_send(AgentEvent::AuthRequired {
                                        choices: login_choices.clone(),
                                        detail: None,
                                    })
                                    .ok();
                            }
                            break;
                        }
                    };
                    // Handle notifications (text, tools, status) and requests (authority confirmation, elicitation). The request is
                    // Do not return until a response = turn is correctly blocked (agent side is also waiting).
                    let sink = if restarting { &discard_tx } else { event_tx };
                    let report = handle_session_message(update, sink).await?;
                    let Some(report) = report.filter(|_| watch_connectors && !restarting) else {
                        continue;
                    };
                    if report.any_listed() {
                        remember_connectors(true);
                    }
                    match judge_connectors(&report, connectors_expected(), restarts) {
                        ConnectorVerdict::Fine => {}
                        ConnectorVerdict::Restart => {
                            eprintln!(
                                "None of claude.ai's connectors can be used (restarted {} times)",
                                restarts + 1
                            );
                            restarting = true;
                            connection
                                .send_notification(v1::CancelNotification::new(session_id.clone()))
                                .ok();
                            event_tx
                                .unbounded_send(AgentEvent::ConnectorsReconnecting)
                                .ok();
                        }
                        ConnectorVerdict::GiveUp => {
                            // Even if I wake it up again, it's still empty = maybe it really isn't there (I removed it). I won't wait next time.
                            remember_connectors(false);
                            event_tx
                                .unbounded_send(AgentEvent::ConnectorsUnavailable)
                                .ok();
                        }
                    }
                }
            }
            Ok::<Attempt, acp::Error>(Attempt::Finished)
        })
        .await;
    // If it crashed before opening (process ended before or after initialize), instead of ACP's "Broken pipe"
    // Use the ending and the end of stderr as reasons (only the agent knows what's wrong).
    if let Some(rejected) = provider_rejected {
        drop(process);
        return Err(anyhow::Error::new(rejected));
    }
    if outcome.is_err() && !session_opened.load(std::sync::atomic::Ordering::SeqCst) {
        if let Some(exited) = startup_exit(&mut process, &secret_env).await {
            drop(process);
            exit_events
                .unbounded_send(AgentEvent::ExitedAtStartup(exited.clone()))
                .ok();
            return Err(anyhow::Error::new(exited));
        }
    }
    let outcome = outcome.context("ACP Session terminated abnormally");

    drop(process);
    outcome
}

/// Handle one message from the agent (`session/update` notification/Authority confirmation/Elicitation). **During the turn
/// Pass the same path** while waiting — Updates that arrive while waiting are also passed through the same mapping ([`session_update_events`]) as during the turn.
/// Flows to the UI. The request does not return until a response is received; the calling loop also stops accordingly.
/// (Agent side is also waiting).
///
/// The return value is a list of connectors (only if one of them was `system/init` at the beginning of the turn).
async fn handle_session_message(
    message: SessionMessage,
    event_tx: &mpsc::UnboundedSender<AgentEvent>,
) -> Result<Option<ConnectorReport>, acp::Error> {
    let SessionMessage::Message(dispatch) = message else {
        // StopReason only flows through `send_prompt`, where it is sent by itself (terminated with PromptFinished)
        // Receive) so it doesn't arrive. Future variants (enums are
        return Ok(None);
    };
    let mut connectors = None;
    acp::util::MatchDispatch::new(dispatch.into_raw())
        .if_notification(async |notification: v1::SessionNotification| {
            session_update_events(notification.update, |event| {
                event_tx.unbounded_send(event).ok();
            });
            Ok(())
        })
        .await
        // SDK `system/init` at the beginning of the turn (only received by the session watching the connector).
        .if_notification(async |notification: ClaudeSdkMessage| {
            if let Some(report) = connector_report(&notification.message) {
                event_tx
                    .unbounded_send(AgentEvent::Connectors(report.clone()))
                    .ok();
                connectors = Some(report);
            }
            Ok(())
        })
        .await
        // Handle the **request** (authority confirmation) from the agent. This await will not return until a response is received.
        .if_request(
            async |request: v1::RequestPermissionRequest,
                   responder: acp::Responder<v1::RequestPermissionResponse>| {
                handle_permission_request(request, responder, event_tx).await
            },
        )
        .await
        // Elicitation (question with multiple choice). As with permission confirmation, await does not return until a response is received.
        .if_request(
            async |request: v1::CreateElicitationRequest,
                   responder: acp::Responder<v1::CreateElicitationResponse>| {
                handle_elicitation_request(request, responder, event_tx).await
            },
        )
        .await
        .otherwise_ignore()?;
    Ok(connectors)
}

/// Out of the history played by `session/load`, only the **state** ([`is_session_state_event`]) is sent to the UI.
/// The main text/tool ​​calls will be listed twice in the transcript, so don't stream it — if `replay` exists, fold it there
/// (When opening a past conversation on the agent side/O15). Requests are not expected during playback; if one
/// arrives, it is answered with `-32601` (`otherwise_ignore`), which agents treat as unsupported.
async fn forward_replayed_state(
    message: SessionMessage,
    event_tx: &mpsc::UnboundedSender<AgentEvent>,
    replay: Option<&mut history::ReplayLog>,
) {
    let SessionMessage::Message(dispatch) = message else {
        return;
    };
    let result = acp::util::MatchDispatch::new(dispatch.into_raw())
        .if_notification(async |notification: v1::SessionNotification| {
            if let Some(replay) = replay {
                replay.push(notification.update.clone());
            }
            session_update_events(notification.update, |event| {
                if is_session_state_event(&event) {
                    event_tx.unbounded_send(event).ok();
                }
            });
            Ok(())
        })
        .await
        .otherwise_ignore();
    if let Err(error) = result {
        eprintln!("Unable to read updates during session/load playback: {error}");
    }
}

/// Is this an event that carries the **state** of the session instead of the body of the conversation (something that doesn't get thrown away even during playback)?
fn is_session_state_event(event: &AgentEvent) -> bool {
    matches!(
        event,
        AgentEvent::Commands(_) | AgentEvent::TitleChanged(_) | AgentEvent::GoalChanged(_)
    )
}

/// Simplify one `SessionUpdate` of ACP to [`AgentEvent`] for UI and pass it to `emit` (do not output to UI)
/// Pass nothing for type). The same mapping is used during turn, standby, and `session/load` playback.
/// Two items may appear from one item (when the conversation name and goal are listed in the same `SessionInfoUpdate`).
fn session_update_events(update: v1::SessionUpdate, mut emit: impl FnMut(AgentEvent)) {
    match update {
        v1::SessionUpdate::AgentMessageChunk(v1::ContentChunk {
            content: v1::ContentBlock::Text(text),
            ..
        }) => emit(AgentEvent::AgentChunk(text.text)),
        v1::SessionUpdate::AgentThoughtChunk(v1::ContentChunk {
            content: v1::ContentBlock::Text(text),
            ..
        }) => emit(AgentEvent::ThoughtChunk(text.text)),
        v1::SessionUpdate::ToolCall(tool_call) => emit(AgentEvent::ToolStarted(ToolCallInfo {
            id: tool_call.tool_call_id.0.to_string(),
            title: Some(tool_call.title),
            kind: Some(map_tool_kind(tool_call.kind)),
            locations: tool_locations(&tool_call.locations),
            diffs: tool_diffs(&tool_call.content),
            output: tool_output(&tool_call.content),
            completed: tool_completed(tool_call.status),
            parent: subagent_parent(tool_call.meta.as_ref()),
        })),
        v1::SessionUpdate::ToolCallUpdate(update) => {
            let content = update.fields.content.as_deref().unwrap_or(&[]);
            emit(AgentEvent::ToolUpdated(ToolCallInfo {
                id: update.tool_call_id.0.to_string(),
                title: update.fields.title.clone(),
                kind: update.fields.kind.map(map_tool_kind),
                locations: update
                    .fields
                    .locations
                    .as_deref()
                    .map(tool_locations)
                    .unwrap_or_default(),
                diffs: tool_diffs(content),
                output: tool_output(content),
                completed: update.fields.status.and_then(tool_completed),
                parent: subagent_parent(update.meta.as_ref()),
            }));
        }
        v1::SessionUpdate::UsageUpdate(update) => {
            emit(AgentEvent::Usage {
                used: update.used,
                size: update.size,
            });
            // Cumulative cost of the conversation (Claude is only added to the result of the turn). Negative/NaN values ​​are discarded.
            if let Some(cost) = update.cost {
                if cost.amount.is_finite() && cost.amount >= 0.0 {
                    emit(AgentEvent::SessionCost {
                        amount: cost.amount,
                        currency: cost.currency,
                    });
                }
            }
            // Rate limit for Claude (relay for `rate_limit_event`).
            if let Some(limits) = update
                .meta
                .as_ref()
                .and_then(|meta| meta.get("_claude/rateLimit"))
                .and_then(usage::rate_limits_from_claude)
            {
                emit(AgentEvent::RateLimits(limits));
            }
        }
        v1::SessionUpdate::CurrentModeUpdate(update) => {
            emit(AgentEvent::ModeChanged(update.current_mode_id.to_string()))
        }
        v1::SessionUpdate::ConfigOptionUpdate(update) => emit(AgentEvent::Configs(
            map_config_options(&update.config_options),
        )),
        v1::SessionUpdate::Plan(plan) => {
            let items = plan
                .entries
                .iter()
                .map(|entry| PlanItem {
                    content: entry.content.clone(),
                    status: match entry.status {
                        v1::PlanEntryStatus::InProgress => PlanStatus::InProgress,
                        v1::PlanEntryStatus::Completed => PlanStatus::Completed,
                        // Pending Future unknown values ​​are treated as unstarted (non_exhaustive).
                        _ => PlanStatus::Pending,
                    },
                })
                .collect();
            emit(AgentEvent::Plan(items));
        }
        // The list is delivered in its entirety each time (not a difference) = it is passed as is in a form that can be used for replacement.
        v1::SessionUpdate::AvailableCommandsUpdate(update) => emit(AgentEvent::Commands(
            update
                .available_commands
                .into_iter()
                .map(slash_command_from)
                .collect(),
        )),
        v1::SessionUpdate::SessionInfoUpdate(update) => {
            // `title` is different from "not present (undefined)" and "deleted (null)". Notifications only for `_meta` (Claude's
            // Since names should not be deleted in file change reports, goals, etc.), nothing is output if they are undefined.
            match update.title {
                acp::schema::MaybeUndefined::Value(title) => {
                    emit(AgentEvent::TitleChanged(Some(title)))
                }
                acp::schema::MaybeUndefined::Null => emit(AgentEvent::TitleChanged(None)),
                acp::schema::MaybeUndefined::Undefined => {}
            }
            if let Some(goal) = update.meta.as_ref().and_then(|meta| meta.get("goal")) {
                emit(AgentEvent::GoalChanged(goal_from_meta(goal)));
            }
        }
        _ => {}
    }
}

/// ACP's `AvailableCommand` to [`SlashCommand`]. Currently, the only input type is Unstructured (hint string).
fn slash_command_from(command: v1::AvailableCommand) -> SlashCommand {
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
fn goal_from_meta(goal: &serde_json::Value) -> Option<AgentGoal> {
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
fn map_tool_kind(kind: v1::ToolKind) -> ToolCallKind {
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
fn tool_diffs(content: &[v1::ToolCallContent]) -> Vec<PermissionDiff> {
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
fn tool_output(content: &[v1::ToolCallContent]) -> Option<String> {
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

/// Prompt to ACP's content block column. Place the image **before** the main text ("About this image...")
/// The order in which the following sentences can be read naturally). Don't send it to an agent who won't accept it, and don't just drop it silently.
///
/// **slash commands (`/compact`, etc.) should be sent with only one block of text** (no images or attachments).
/// It is the responsibility of the UI side = agent_panel to not add it). Each agent has a "block that can be read as a command".
/// Difference, multiple blocks are not compatible: Claude Code is the **last** block (CLI input processing),
/// Partial judgment of `claude-agent-acp` and `codex-acp` look at the **first** block. One block will work on both.
fn prompt_blocks(
    text: String,
    images: Vec<PromptImage>,
    accepts_images: bool,
    event_tx: &mpsc::UnboundedSender<AgentEvent>,
) -> Vec<v1::ContentBlock> {
    let mut blocks: Vec<v1::ContentBlock> = Vec::new();
    if accepts_images {
        blocks.extend(images.into_iter().map(|image| {
            v1::ContentBlock::Image(v1::ImageContent::new(image.data, image.mime_type))
        }));
    } else if !images.is_empty() {
        event_tx
            .unbounded_send(AgentEvent::Notice(
                "This agent cannot accept images, so I sent them without them.".to_string(),
            ))
            .ok();
    }
    blocks.push(text.into());
    blocks
}

/// Collect all possible locations touched by permission requests (no duplication, in the order they appeared).
///
/// `locations` is correct, but depending on the adapter, it will be empty at the time of authorization request (search system is
/// Only write the location to `path` of rawInput). If you miss something, you'll just skip it because you don't know where it is.
/// So, look at the differential path and common keys for rawInput.
fn permission_paths(fields: &v1::ToolCallUpdateFields, diffs: &[PermissionDiff]) -> Vec<String> {
    let mut paths: Vec<String> = Vec::new();
    let mut push = |path: String| {
        if !path.is_empty() && !paths.contains(&path) {
            paths.push(path);
        }
    };
    for location in fields.locations.iter().flatten() {
        push(location.path.display().to_string());
    }
    for diff in diffs {
        push(diff.path.clone());
    }
    if let Some(serde_json::Value::Object(input)) = &fields.raw_input {
        for key in ["file_path", "path", "notebook_path"] {
            if let Some(serde_json::Value::String(path)) = input.get(key) {
                push(path.clone());
            }
        }
    }
    paths
}

/// Get the list of paths of files touched by the tool.
fn tool_locations(locations: &[v1::ToolCallLocation]) -> Vec<String> {
    locations
        .iter()
        .map(|location| location.path.display().to_string())
        .collect()
}

/// Set tool completion status to bool (success=Some(true) / failure=Some(false) / in progress=None).
fn tool_completed(status: v1::ToolCallStatus) -> Option<bool> {
    match status {
        v1::ToolCallStatus::Completed => Some(true),
        v1::ToolCallStatus::Failed => Some(false),
        _ => None,
    }
}

/// Request permission to call MCP's tool? ACP doesn't have a column for the source of the tool, so you can tell by the markings on the adapter:
/// codex-acp is the entire request's `_meta.is_mcp_tool_approval` (without title, connected to previous `tool_call` by id)
/// `_meta.is_mcp_tool_call` on the caller, `server` `tool` on the rawInput (in the form of a codex-acp MCP call).
/// Claude Code asks about MCP's tools with the title of `mcp__<server>__<tool>`, so the title is sufficient here.
pub fn is_mcp_tool_request(request: &v1::RequestPermissionRequest) -> bool {
    let flag = |meta: Option<&v1::Meta>, key: &str| {
        meta.and_then(|meta| meta.get(key))
            .and_then(serde_json::Value::as_bool)
            == Some(true)
    };
    flag(request.meta.as_ref(), "is_mcp_tool_approval")
        || flag(request.tool_call.meta.as_ref(), "is_mcp_tool_call")
        || request
            .tool_call
            .fields
            .raw_input
            .as_ref()
            .is_some_and(|raw| raw.get("server").is_some() && raw.get("tool").is_some())
}

async fn handle_permission_request(
    request: v1::RequestPermissionRequest,
    responder: acp::Responder<v1::RequestPermissionResponse>,
    event_tx: &mpsc::UnboundedSender<AgentEvent>,
) -> Result<(), acp::Error> {
    let title = request
        .tool_call
        .fields
        .title
        .clone()
        .unwrap_or_else(|| "Permission to execute tools".to_string());
    // If it is an editing tool, the difference will be displayed (for diff review).
    let diffs: Vec<PermissionDiff> = request
        .tool_call
        .fields
        .content
        .iter()
        .flatten()
        .filter_map(|content| match content {
            v1::ToolCallContent::Diff(diff) => Some(PermissionDiff {
                path: diff.path.display().to_string(),
                old_text: diff.old_text.clone(),
                new_text: diff.new_text.clone(),
            }),
            _ => None,
        })
        .collect();
    let kind = request.tool_call.fields.kind.map(map_tool_kind);
    let paths = permission_paths(&request.tool_call.fields, &diffs);
    let tool_call_id = request.tool_call.tool_call_id.0.to_string();
    let mcp_tool = is_mcp_tool_request(&request);
    // Make sure to show the actual arguments of tools without Diff (Bash/Fetch/MCP) before approval (ACP
    // Editing system (with Diff) is omitted to avoid redundancy since the content can be seen by showing the difference.
    let raw_input = if diffs.is_empty() {
        request
            .tool_call
            .fields
            .raw_input
            .as_ref()
            .and_then(|value| serde_json::to_string_pretty(value).ok())
    } else {
        None
    };
    let options: Vec<PermissionChoice> = request
        .options
        .iter()
        .map(|option| PermissionChoice {
            label: option.name.clone(),
            kind: match option.kind {
                v1::PermissionOptionKind::AllowOnce => PermissionKind::Allow,
                v1::PermissionOptionKind::AllowAlways => PermissionKind::AllowAlways,
                v1::PermissionOptionKind::RejectOnce => PermissionKind::Reject,
                v1::PermissionOptionKind::RejectAlways => PermissionKind::RejectAlways,
                _ => PermissionKind::Other,
            },
        })
        .collect();

    let (respond_tx, mut respond_rx) = mpsc::unbounded::<usize>();
    event_tx
        .unbounded_send(AgentEvent::PermissionRequest {
            title,
            kind,
            paths,
            diffs,
            raw_input,
            options,
            tool_call_id,
            mcp_tool,
            respond: respond_tx,
        })
        .ok();

    // Wait for user's decision (choice index). If sender is dropped, None = cancel.
    let chosen = respond_rx.next().await;
    let outcome = match chosen.and_then(|index| request.options.get(index)) {
        Some(option) => v1::RequestPermissionOutcome::Selected(v1::SelectedPermissionOutcome::new(
            option.option_id.clone(),
        )),
        None => v1::RequestPermissionOutcome::Cancelled,
    };
    responder.respond(v1::RequestPermissionResponse::new(outcome))
}

/// The `_meta` mark that the AskUserQuestion bridge can put in the "Free input Other field". No vendor prefix:
/// bridges agreed on this shared signature. Since claude-agent-acp 0.84 the mark is attached **only for AIR
/// clients** (nested under `_meta.jetbrains.air`), so every other client receives the field unmarked and it is
/// recognized by the `<selection field>_custom` naming convention instead ([`simplify_elicitation_form`]).
/// A string with options is an accessory to the selection field even without the mark (a defense that does not
/// discard the mark alone works the other way around: the mark never turns an option string into free input).
const CUSTOM_ANSWER_META_KEY: &str = "_askUserQuestionCustomAnswer";

/// Reduce Elicitation form of ACP to UI independent [`ElicitationField`] group.
/// **All properties are selection formula (single selection = string with `enum` / `oneOf`, multiple selection = array with `anyOf` / `enum`
/// Returns `Some` only when items). Forms containing text, numbers, and true/false information cannot be entered correctly using this UI.
/// Since it cannot be returned, make `None`=unsupported (caller Decline). By focusing on “letting them choose”,
/// If you press it, only the cards that will give you the answer will come out.
///
/// The exception is the Other column (free input) attached to each selection field. Claude Code's AskUserQuestion
/// sends 2 properties of "option Other field" per question, so treating the Other field as unsupported
/// **Declines the whole question before the card is shown** (= cannot answer the agent's question; the agent
/// reports "The user dismissed this question"). The Other field is recognized by the [`CUSTOM_ANSWER_META_KEY`]
/// mark or — what current adapters (claude-agent-acp ≥ 0.84) send to non-AIR clients — by the stable
/// `<selection field>_custom` naming convention. Do not make it an independent field; attach it to the selection
/// field it belongs to via [`ElicitationField::custom_answer`] (O17; the UI shows an input field below the choices).
/// A marked Other field whose target cannot be found is optional, so it is skipped. An **unmarked** free input is
/// accepted only through the naming convention — anything else stays unsupported (Decline) so that input this UI
/// cannot return is never silently dropped.
fn simplify_elicitation_form(schema: &v1::ElicitationSchema) -> Option<Vec<ElicitationField>> {
    if schema.properties.is_empty() {
        return None;
    }
    let mut fields = Vec::new();
    // Attachment question (name of selection field) → Name of Other field. Properties come in order of name, so from the selection column
    // Tie them together at the end so that you can tie them even if the Other column comes first.
    let mut custom_answers = std::collections::BTreeMap::new();
    // Free input without options: possibly an unmarked Other column (adapter ≥ 0.84 attaches the mark to AIR
    // clients only), so hold it here and pair it by name with a selection field afterwards.
    let mut unmarked_strings = Vec::new();
    for (name, property) in &schema.properties {
        let (options, multi, title) = match property {
            v1::ElicitationPropertySchema::String(string_schema) => {
                if is_custom_answer_field(string_schema) {
                    // Any Other field attached to the selection field — do not make it an independent field or make it unsupported
                    if let Some(question) = custom_answer_question(name, string_schema) {
                        custom_answers.insert(question, name.clone());
                    }
                    continue;
                }
                match single_select_options(string_schema) {
                    Some(options) => (options, false, string_schema.title.clone()),
                    None => {
                        unmarked_strings.push((name.clone(), string_schema));
                        continue;
                    }
                }
            }
            v1::ElicitationPropertySchema::Array(array_schema) => {
                let options = multi_select_options(&array_schema.items)?;
                (options, true, array_schema.title.clone())
            }
            _ => return None, // Not supported if there is even one number, true/false, or unknown type
        };
        if options.is_empty() {
            return None;
        }
        fields.push(ElicitationField {
            name: name.clone(),
            label: title.unwrap_or_else(|| name.clone()),
            options,
            multi,
            custom_answer: None,
        });
    }
    // An unmarked free input is an Other column only when its name points at a selection field of this form
    // (`question_<n>_custom` → `question_<n>`; the key shape is the bridge's documented stable contract).
    // Anything else — a text question proper, or an Other column whose selection field is missing — cannot be
    // returned correctly, so Decline as before instead of silently dropping the input.
    for (name, string_schema) in unmarked_strings {
        let question = custom_answer_question(&name, string_schema)
            .filter(|question| fields.iter().any(|field| &field.name == question))?;
        custom_answers.insert(question, name);
    }
    // Result of skipping only the Other column: 0 results = form with no selection. Decline as non-compliant.
    if fields.is_empty() {
        return None;
    }
    for field in &mut fields {
        field.custom_answer = custom_answers.remove(&field.name);
    }
    Some(fields)
}

/// Which question does the Other field belong to? `questionId` of the `_meta` mark is correct if present, otherwise
/// use the name derived from the `<question>_custom` name (AIR clients get the mark; adapters ≥ 0.84 send non-AIR
/// clients no mark at all, so the name convention is the remaining signal).
fn custom_answer_question(name: &str, schema: &v1::StringPropertySchema) -> Option<String> {
    let from_meta = schema
        .meta
        .as_ref()
        .and_then(|meta| meta.get(CUSTOM_ANSWER_META_KEY))
        .and_then(|marker| marker.get("questionId"))
        .and_then(|question| question.as_str());
    from_meta
        .or_else(|| name.strip_suffix("_custom"))
        .map(str::to_string)
}

/// Single selection string option (`oneOf` preferred, otherwise `enum`). Free input without either is `None` = not supported.
fn single_select_options(schema: &v1::StringPropertySchema) -> Option<Vec<ElicitationChoice>> {
    if let Some(one_of) = &schema.one_of {
        return Some(one_of.iter().map(enum_option_choice).collect());
    }
    let enum_values = schema.enum_values.as_ref()?;
    Some(
        enum_values
            .iter()
            .map(|value| ElicitationChoice {
                value: value.clone(),
                title: value.clone(),
                description: None,
            })
            .collect(),
    )
}

/// Multiple selection array choices (`items.anyOf` = with title / `items.enum` = value only).
/// Unknown items form is `None` = not supported (unreadable options are not played with blank cards).
fn multi_select_options(items: &v1::MultiSelectItems) -> Option<Vec<ElicitationChoice>> {
    match items {
        v1::MultiSelectItems::Titled(titled) => {
            Some(titled.options.iter().map(enum_option_choice).collect())
        }
        v1::MultiSelectItems::String(strings) => Some(
            strings
                .values
                .iter()
                .map(|value| ElicitationChoice {
                    value: value.clone(),
                    title: value.clone(),
                    description: None,
                })
                .collect(),
        ),
        _ => None,
    }
}

fn enum_option_choice(option: &v1::EnumOption) -> ElicitationChoice {
    ElicitationChoice {
        value: option.value.clone(),
        title: option.title.clone(),
        description: option.description.clone(),
    }
}

/// Is it any "Other" free input field attached to the selection field (determined by the shared mark of `_meta`)?
/// A string with options is treated as a selection field even if it has a mark (a defense that does not discard just the mark).
fn is_custom_answer_field(schema: &v1::StringPropertySchema) -> bool {
    if schema.one_of.is_some() || schema.enum_values.is_some() {
        return false;
    }
    schema
        .meta
        .as_ref()
        .is_some_and(|meta| meta.contains_key(CUSTOM_ANSWER_META_KEY))
}

/// Subagent step parent (O17): `_meta.claudeCode.parentToolUseId`. Assume that there are no empty characters.
fn subagent_parent(meta: Option<&v1::Meta>) -> Option<String> {
    meta?
        .get("claudeCode")?
        .get("parentToolUseId")?
        .as_str()
        .filter(|parent| !parent.is_empty())
        .map(str::to_string)
}

/// Transmit `session/request_elicitation` (question with multiple choice) to UI and respond. form and all fields are
/// Flows [`AgentEvent::ElicitationRequest`] only when there is a single selection, and returns the UI selection with Accept. Not compatible
/// Decline the form (including text, etc.) immediately without displaying it on the UI. Decline when the UI drops the sender.
async fn handle_elicitation_request(
    request: v1::CreateElicitationRequest,
    responder: acp::Responder<v1::CreateElicitationResponse>,
    event_tx: &mpsc::UnboundedSender<AgentEvent>,
) -> Result<(), acp::Error> {
    let fields = match &request.mode {
        v1::ElicitationMode::Form(form) => simplify_elicitation_form(&form.requested_schema),
        _ => None,
    };
    let Some(fields) = fields else {
        return responder.respond(v1::CreateElicitationResponse::new(
            v1::ElicitationAction::Decline,
        ));
    };

    // Response type is determined by field type (single selection = string / multiple selection = array of string).
    // Fields will be passed to the event and released, so we will only handle the name → multiple selection first.
    let multi_fields: std::collections::BTreeSet<String> = fields
        .iter()
        .filter(|field| field.multi)
        .map(|field| field.name.clone())
        .collect();

    let (respond_tx, mut respond_rx) = mpsc::unbounded::<Option<Vec<(String, Vec<String>)>>>();
    event_tx
        .unbounded_send(AgentEvent::ElicitationRequest {
            message: request.message.clone(),
            fields,
            respond: respond_tx,
        })
        .ok();

    // Wait for user's decision. Some(selection group)=Accept / None or drop=Decline.
    let action = match respond_rx.next().await.flatten() {
        Some(selections) => {
            let content: std::collections::BTreeMap<String, v1::ElicitationContentValue> =
                selections
                    .into_iter()
                    .map(|(name, values)| {
                        // For multiple selections, return an array even if only one is selected (according to the schema type).
                        let value = if multi_fields.contains(&name) {
                            v1::ElicitationContentValue::StringArray(values)
                        } else {
                            v1::ElicitationContentValue::from(
                                values.into_iter().next().unwrap_or_default(),
                            )
                        };
                        (name, value)
                    })
                    .collect();
            v1::ElicitationAction::Accept(v1::ElicitationAcceptAction::new().content(content))
        }
        None => v1::ElicitationAction::Decline,
    };
    responder.respond(v1::CreateElicitationResponse::new(action))
}

#[cfg(test)]
mod tests {
    // Ignored tests here are opt-in by default:
    // - tests::connect_times_out_on_silent_hang is network-free (spawns `sleep`) and runs in CI:
    //   cargo test -p acp_client --lib tests::connect_times_out_on_silent_hang -- --ignored --exact
    // - live_* launch a real agent CLI (claude-agent-acp) and may make billed model calls:
    //   cargo test -p acp_client --lib live_ -- --ignored --nocapture
    /// Separate only the connectors from SDK's `system/init` to claude.ai by state (does not count those turned off by the person).
    #[test]
    fn the_init_message_is_read_into_a_connector_report() {
        let message = serde_json::json!({
            "type": "system", "subtype": "init",
            "mcp_servers": [
                {"name": "claude.ai Gmail", "status": "connected"},
                {"name": "claude.ai Figma", "status": "pending"},
                {"name": "claude.ai Stripe", "status": "needs-auth"},
                {"name": "claude.ai Drive", "status": "failed"},
                {"name": "claude.ai Canva", "status": "disabled"},
                {"name": "mycoder", "status": "connected"},
            ],
        });
        let report = super::connector_report(&message).expect("init");
        assert_eq!(report.connected, ["claude.ai Gmail"]);
        assert_eq!(report.pending, ["claude.ai Figma"]);
        assert_eq!(report.needs_auth, ["claude.ai Stripe"]);
        assert_eq!(report.failed, ["claude.ai Drive"]);
        assert!(!report.none_usable());
        let other = serde_json::json!({"type": "assistant"});
        assert!(super::connector_report(&other).is_none());
    }

    /// The only time to start again is when you can't use any of the items even though they should be there. If it doesn't work after two tries, give up.
    #[test]
    fn connectors_are_restarted_only_when_expected_and_missing() {
        use super::{judge_connectors, ConnectorReport, ConnectorVerdict};
        let empty = ConnectorReport::default();
        let failed = ConnectorReport {
            failed: vec!["claude.ai Gmail".to_string()],
            ..ConnectorReport::default()
        };
        let connecting = ConnectorReport {
            pending: vec!["claude.ai Gmail".to_string()],
            ..ConnectorReport::default()
        };
        assert_eq!(judge_connectors(&empty, true, 0), ConnectorVerdict::Restart);
        assert_eq!(
            judge_connectors(&failed, true, 1),
            ConnectorVerdict::Restart
        );
        assert_eq!(judge_connectors(&empty, true, 2), ConnectorVerdict::GiveUp);
        assert_eq!(judge_connectors(&empty, false, 0), ConnectorVerdict::Fine);
        assert_eq!(
            judge_connectors(&connecting, true, 0),
            ConnectorVerdict::Fine
        );
    }

    /// Fake agent: The first process sends init with an empty list of connectors (missed),
    /// Leaks one body and waits for cancel. The second line (`session/load`) returns the connected init and the answer.
    const AGENT_THAT_MISSES_CONNECTORS: &str = r#"
import json, sys

def send(obj):
    sys.stdout.write(json.dumps(obj) + "\n")
    sys.stdout.flush()

def chunk(sid, text):
    send({"jsonrpc": "2.0", "method": "session/update",
          "params": {"sessionId": sid,
                     "update": {"sessionUpdate": "agent_message_chunk",
                                "content": {"type": "text", "text": text}}}})

def init(sid, servers):
    send({"jsonrpc": "2.0", "method": "_claude/sdkMessage",
          "params": {"sessionId": sid,
                     "message": {"type": "system", "subtype": "init", "mcp_servers": servers}}})

loaded = False
pending = None
for line in sys.stdin:
    if not line.strip():
        continue
    msg = json.loads(line)
    method = msg.get("method")
    rid = msg.get("id")
    params = msg.get("params") or {}
    if method == "initialize":
        send({"jsonrpc": "2.0", "id": rid,
              "result": {"protocolVersion": params.get("protocolVersion", 1),
                         "agentCapabilities": {"loadSession": True}}})
    elif method == "session/new":
        send({"jsonrpc": "2.0", "id": rid, "result": {"sessionId": "s1"}})
    elif method == "session/load":
        loaded = True
        send({"jsonrpc": "2.0", "id": rid, "result": {}})
    elif method == "session/prompt":
        sid = params["sessionId"]
        text = params["prompt"][0]["text"]
        if not loaded:
            init(sid, [])
            chunk(sid, "leaked")
            pending = rid
        else:
            init(sid, [{"name": "claude.ai Gmail", "status": "connected"}])
            chunk(sid, "answer:" + text)
            send({"jsonrpc": "2.0", "id": rid, "result": {"stopReason": "end_turn"}})
            sys.exit(0)
    elif method == "session/cancel" and pending is not None:
        send({"jsonrpc": "2.0", "id": pending, "result": {"stopReason": "cancelled"}})
        sys.exit(0)
"#;

    /// The process that misses the connector folds its turn, wakes it up again, and resends the same instruction. In the UI
    /// Only the words ``I'll wake you up again'' and the final answer are received, but the text and end of the folded turn are not received.
    #[test]
    fn a_session_that_missed_its_connectors_is_restarted_and_the_prompt_resent() {
        super::CONNECTORS_EXPECTED_FOR_TEST.set(Some(true));
        let preferences = SessionPreferences {
            preset: super::preset::SessionPreset {
                watch_connectors: true,
                ..super::preset::SessionPreset::default()
            },
            ..SessionPreferences::default()
        };
        let Some((outcome, events)) = run_fake_agent_until_session_ends(
            AGENT_THAT_MISSES_CONNECTORS,
            preferences,
            Some("Look at Gmail"),
        ) else {
            eprintln!("Skip because python3 is not in PATH");
            return;
        };
        super::CONNECTORS_EXPECTED_FOR_TEST.set(None);
        outcome.expect("fold properly");
        let chunks: Vec<&str> = events
            .iter()
            .filter_map(|event| match event {
                AgentEvent::AgentChunk(text) => Some(text.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(chunks, ["answer:Look at Gmail"], "{events:?}");
        assert_eq!(
            events
                .iter()
                .filter(|event| matches!(event, AgentEvent::ConnectorsReconnecting))
                .count(),
            1,
            "{events:?}"
        );
        assert_eq!(
            events
                .iter()
                .filter(|event| matches!(event, AgentEvent::TurnEnded { .. }))
                .count(),
            1,
            "End of folded turn doesn't reach UI: {events:?}"
        );
        assert!(
            events.iter().any(|event| matches!(
                event,
                AgentEvent::SessionStarted { session_id, resumed: true, .. } if session_id == "s1"
            )),
            "Inherit the same conversation in session/load: {events:?}"
        );
    }

    /// Claude is woken up using a thread model (each time it is woken up, `/model fable` → `/model opus` joins the conversation)
    /// Does not accumulate). Do not add anything to threads other than Claude, with connections, and with default settings.
    #[test]
    fn claude_is_launched_on_the_thread_model() {
        let claude = || {
            super::AgentCommand::new(
                "/usr/bin/npx".into(),
                vec!["@agentclientprotocol/claude-agent-acp@0.84.0".into()],
                "/tmp".into(),
            )
        };
        let wants = |model: &str| super::SessionPreferences {
            model: Some(model.to_string()),
            ..Default::default()
        };
        let env = super::launch_model_env(&claude(), &wants("opus[1m]"));
        assert_eq!(
            env.get("ANTHROPIC_MODEL").map(String::as_str),
            Some("opus[1m]")
        );
        assert!(super::launch_model_env(&claude(), &wants("default")).is_empty());
        assert!(super::launch_model_env(&claude(), &wants("Opus 5.5")).is_empty());
        assert!(
            super::launch_model_env(&claude(), &super::SessionPreferences::default()).is_empty()
        );
        let codex = super::AgentCommand::new("codex-acp".into(), Vec::new(), "/tmp".into());
        assert!(super::launch_model_env(&codex, &wants("gpt-6.1-sol")).is_empty());
    }

    /// Specifying the model at startup does not break the restrictions and MCP passed by Chat/seats, and only replaces the existing model.
    #[test]
    fn codex_launch_model_preserves_preset_config() {
        for (path, args) in [
            ("/agents/codex-acp", Vec::new()),
            ("npx", vec!["@agentclientprotocol/codex-acp@2.6.0".into()]),
        ] {
            let command = AgentCommand::new(path.into(), args, "/tmp".into());
            let preferences = SessionPreferences {
                model: Some("gpt-6.1-sol".into()),
                ..Default::default()
            };
            let original = serde_json::json!({
                "model": "gpt-5.6-sol",
                "developer_instructions": "Chat instructions",
                "features": {"multi_agent": false},
                "mcp_servers": {"external": {"enabled": false}},
                "apps": {"_default": {"enabled": false}},
            });
            let mut spec =
                CommandSpec::new(path, "/tmp").envs([("CODEX_CONFIG", original.to_string())]);
            super::apply_codex_launch_model(&command, &preferences, &mut spec).expect("Can be set");
            let config: serde_json::Value =
                serde_json::from_str(&spec.env["CODEX_CONFIG"]).expect("JSON");
            let mut expected = original;
            expected["model"] = "gpt-6.1-sol".into();
            assert_eq!(config, expected);
        }
    }

    /// For unselected/display name/different agents, the existing startup settings remain. Illegal JSON will not be deleted silently.
    #[test]
    fn codex_launch_model_leaves_defaults_and_rejects_invalid_config() {
        let codex = AgentCommand::new("codex-acp".into(), Vec::new(), "/tmp".into());
        for model in [None, Some(""), Some("default"), Some("GPT-6.1 Sol")] {
            let preferences = SessionPreferences {
                model: model.map(str::to_owned),
                ..Default::default()
            };
            let mut spec = CommandSpec::new("codex-acp", "/tmp");
            super::apply_codex_launch_model(&codex, &preferences, &mut spec)
                .expect("Leave as default");
            assert!(spec.env.is_empty());
        }
        let preferences = SessionPreferences {
            model: Some("gpt-6.1-sol".into()),
            ..Default::default()
        };
        let other = AgentCommand::new("other-acp".into(), Vec::new(), "/tmp".into());
        let mut spec = CommandSpec::new("other-acp", "/tmp");
        super::apply_codex_launch_model(&other, &preferences, &mut spec).expect("Not applicable");
        assert!(spec.env.is_empty());
        let connected = SessionPreferences {
            connection: Some(glm_for_claude_code()),
            ..preferences.clone()
        };
        super::apply_codex_launch_model(&codex, &connected, &mut spec)
            .expect("Keep connection settings");
        assert!(spec.env.is_empty());
        for invalid in ["not json", "[]", "null", "\"private-config-value\""] {
            let mut spec = CommandSpec::new("codex-acp", "/tmp").envs([("CODEX_CONFIG", invalid)]);
            let error = super::apply_codex_launch_model(&codex, &preferences, &mut spec)
                .expect_err("Notify me of incorrect settings");
            assert!(!format!("{error:#}").contains("private-config-value"));
            assert_eq!(spec.env["CODEX_CONFIG"], invalid);
        }
    }

    /// Chat brings its own config, but the layers' values (model, user plugins, the connection's
    /// `enabled_providers`, other agents) survive the merge; only the Chat/security keys are forced.
    #[test]
    fn opencode_chat_merges_config_layers_and_forces_only_the_chat_keys() {
        let command = AgentCommand::new("opencode".into(), vec!["acp".into()], "/tmp".into());
        let preferences = SessionPreferences {
            preset: preset::SessionPreset {
                system_prompt: Some("You are the Chat assistant.".into()),
                ..Default::default()
            },
            ..Default::default()
        };
        let task_config = serde_json::json!({
            "model": "openai/gpt-5",
            "theme": "dark",
            "plugins": ["plugin-a"],
            "agents": {
                "mycoder-chat": { "description": "Old" },
                "build": { "model": "x" },
                "reviewer": { "description": "Reviews" }
            },
            "mcp": { "docs": { "type": "remote" } },
        })
        .to_string();
        let preset_config =
            serde_json::json!({ "plugins": ["plugin-b"], "share": "disabled" }).to_string();
        let connection_config =
            serde_json::json!({ "enabled_providers": ["zai-coding-plan"] }).to_string();
        let global = tempfile::tempdir().expect("temp dir");
        let mut spec = CommandSpec::new("opencode", "/tmp").envs([
            // Security switches from an earlier layer must lose to the forced ones.
            ("OPENCODE_DISABLE_PROJECT_CONFIG", "0"),
            ("OPENCODE_DISABLE_CLAUDE_CODE", "0"),
        ]);
        // Keep the resolution deterministic: no global AGENTS.md in this test.
        spec.env.insert(
            "OPENCODE_CONFIG_DIR".to_string(),
            global.path().display().to_string(),
        );
        super::apply_opencode_chat(
            &command,
            &preferences,
            &[task_config, preset_config, connection_config],
            &mut spec,
        )
        .expect("applies");
        let config: serde_json::Value =
            serde_json::from_str(&spec.env["OPENCODE_CONFIG_CONTENT"]).expect("JSON");
        assert_eq!(config["model"], "openai/gpt-5");
        assert_eq!(config["theme"], "dark");
        assert_eq!(config["share"], "disabled");
        assert_eq!(config["mcp"]["docs"]["type"], "remote");
        assert_eq!(
            config["enabled_providers"],
            serde_json::json!(["zai-coding-plan"]),
            "the connection's provider config survives the merge"
        );
        assert_eq!(config["default_agent"], "mycoder-chat");
        assert_eq!(config["agents"]["reviewer"]["description"], "Reviews");
        assert_eq!(
            config["agents"]["mycoder-chat"],
            serde_json::json!({
                "description": "Chat",
                "mode": "primary",
                "system": "You are the Chat assistant.",
            }),
            "the Chat agent replaces any earlier definition"
        );
        assert_eq!(config["agents"]["build"]["model"], "x");
        assert_eq!(config["agents"]["build"]["disabled"], true);
        assert_eq!(
            config["agents"]["plan"],
            serde_json::json!({ "disabled": true })
        );
        assert_eq!(
            config["plugins"],
            serde_json::json!(["plugin-a", "plugin-b", "-opencode.config.instruction"]),
            "plugins concatenate in layer order, with the removal last"
        );
        assert_eq!(spec.env["OPENCODE_DISABLE_PROJECT_CONFIG"], "1");
        assert_eq!(spec.env["OPENCODE_DISABLE_CLAUDE_CODE"], "1");
    }

    /// The resolved global `AGENTS.md` is the one ambient instruction file Chat keeps, appended in
    /// OpenCode's own `Instructions from:` format; a missing file leaves the prompt as-is.
    #[test]
    fn opencode_chat_appends_the_global_agents_md_when_present() {
        let command = AgentCommand::new("opencode".into(), Vec::new(), "/tmp".into());
        let preferences = SessionPreferences {
            preset: preset::SessionPreset {
                system_prompt: Some("You are Chat.\n".into()),
                ..Default::default()
            },
            ..Default::default()
        };
        let global = tempfile::tempdir().expect("temp dir");
        std::fs::write(global.path().join("AGENTS.md"), "Global rules.\n").expect("AGENTS.md");
        let mut spec = CommandSpec::new("opencode", "/tmp");
        spec.env.insert(
            "OPENCODE_CONFIG_DIR".to_string(),
            global.path().display().to_string(),
        );
        super::apply_opencode_chat(&command, &preferences, &[], &mut spec).expect("applies");
        let config: serde_json::Value =
            serde_json::from_str(&spec.env["OPENCODE_CONFIG_CONTENT"]).expect("JSON");
        let path = global.path().join("AGENTS.md");
        assert_eq!(
            config["agents"]["mycoder-chat"]["system"],
            format!(
                "You are Chat.\n\nInstructions from: {}\nGlobal rules.\n",
                path.display()
            )
        );

        // Without the file, the standalone prompt is passed through unchanged.
        let empty = tempfile::tempdir().expect("temp dir");
        let mut spec = CommandSpec::new("opencode", "/tmp");
        spec.env.insert(
            "OPENCODE_CONFIG_DIR".to_string(),
            empty.path().display().to_string(),
        );
        super::apply_opencode_chat(&command, &preferences, &[], &mut spec).expect("applies");
        let config: serde_json::Value =
            serde_json::from_str(&spec.env["OPENCODE_CONFIG_CONTENT"]).expect("JSON");
        assert_eq!(
            config["agents"]["mycoder-chat"]["system"],
            "You are Chat.\n"
        );
    }

    /// A malformed layer fails the launch without echoing the value; non-Chat (or non-OpenCode)
    /// sessions never parse it, keeping the plain layering.
    #[test]
    fn opencode_chat_rejects_a_malformed_config_and_non_chat_launches_are_untouched() {
        let opencode = AgentCommand::new("opencode".into(), Vec::new(), "/tmp".into());
        let chat = SessionPreferences {
            preset: preset::SessionPreset {
                system_prompt: Some("Chat".into()),
                ..Default::default()
            },
            ..Default::default()
        };
        for invalid in ["not json", "[]", "null", "\"private-config-value\""] {
            let layer = vec![invalid.to_string()];
            let mut spec = CommandSpec::new("opencode", "/tmp");
            let error = super::apply_opencode_chat(&opencode, &chat, &layer, &mut spec)
                .expect_err("malformed OPENCODE_CONFIG_CONTENT fails the launch");
            assert!(!format!("{error:#}").contains("private-config-value"));
            assert!(spec.env.is_empty(), "spec stays untouched on failure");
        }
        // Not a Chat session (no system prompt): the malformed layer is not parsed, nothing added.
        let layer = vec!["not json".to_string()];
        let mut spec =
            CommandSpec::new("opencode", "/tmp").envs([("OPENCODE_CONFIG_CONTENT", "not json")]);
        super::apply_opencode_chat(&opencode, &SessionPreferences::default(), &layer, &mut spec)
            .expect("chat transform does not apply");
        assert_eq!(spec.env["OPENCODE_CONFIG_CONTENT"], "not json");
        assert!(!spec.env.contains_key("OPENCODE_DISABLE_PROJECT_CONFIG"));
        // A Chat preset on another adapter is untouched (Claude reads `_meta` instead).
        let claude = AgentCommand::new("claude-agent-acp".into(), Vec::new(), "/tmp".into());
        let mut spec = CommandSpec::new("claude-agent-acp", "/tmp");
        super::apply_opencode_chat(&claude, &chat, &layer, &mut spec)
            .expect("not the OpenCode adapter");
        assert!(spec.env.is_empty());
    }

    /// OpenCode's own resolution: the override wins, then XDG, then `HOME`; empty values fall
    /// through. The spec's explicit values beat the parent environment.
    #[test]
    fn the_global_config_dir_prefers_the_override_then_xdg_then_home() {
        assert_eq!(
            super::opencode_global_config_dir_from(Some("/custom"), Some("/xdg"), Some("/home")),
            Some(PathBuf::from("/custom"))
        );
        assert_eq!(
            super::opencode_global_config_dir_from(Some(""), Some("/xdg"), Some("/home")),
            Some(PathBuf::from("/xdg/opencode"))
        );
        assert_eq!(
            super::opencode_global_config_dir_from(None, Some(""), Some("/home")),
            Some(PathBuf::from("/home/.config/opencode"))
        );
        assert_eq!(
            super::opencode_global_config_dir_from(None, None, None),
            None
        );
        // An empty spec override beats the parent's value and falls through within the child env.
        let mut spec = CommandSpec::new("opencode", "/tmp");
        spec.env
            .insert("XDG_CONFIG_HOME".to_string(), "/xdg".to_string());
        assert_eq!(
            super::opencode_global_config_dir(&spec),
            Some(PathBuf::from("/xdg/opencode"))
        );
        spec.env
            .insert("OPENCODE_CONFIG_DIR".to_string(), String::new());
        assert_eq!(
            super::opencode_global_config_dir(&spec),
            Some(PathBuf::from("/xdg/opencode"))
        );
    }

    /// Switching after load is slow. When another process receives session/load, the selection model is
    /// Enter CODEX_CONFIG and check that the Chat limit also remains (do not call model API).
    #[test]
    fn codex_resume_receives_the_thread_model_before_loading() {
        const AGENT: &str = r#"
import json, os

def send(obj):
    print(json.dumps(obj), flush=True)

config = json.loads(os.environ.get("CODEX_CONFIG", "{}"))
for line in sys.stdin:
    msg = json.loads(line)
    method, rid = msg.get("method"), msg.get("id")
    if method == "initialize":
        result = {"protocolVersion": 1, "agentCapabilities": {"loadSession": True}}
    elif method in ("session/load", "session/new"):
        assert config.get("model") == "gpt-6.1-sol", "wrong startup model"
        assert config.get("features") == {"multi_agent": False}, "lost preset"
        result = {"sessionId": "previous"} if method == "session/new" else {}
    elif method == "session/prompt":
        send({"jsonrpc": "2.0", "method": "session/update", "params": {
            "sessionId": "previous", "update": {"sessionUpdate": "agent_message_chunk",
            "content": {"type": "text", "text": config["model"]}}}})
        send({"jsonrpc": "2.0", "id": rid, "result": {"stopReason": "end_turn"}})
        break
    else:
        continue
    send({"jsonrpc": "2.0", "id": rid, "result": result})
"#;
        let Some(mut command) = fake_agent_command(AGENT) else {
            eprintln!("Skip because python3 is not in PATH");
            return;
        };
        // Wake up Python and identify the startup command as codex-acp.
        command.args.push("codex-acp".into());
        command
            .env
            .insert("CODEX_CONFIG".into(), r#"{"model":"gpt-5.6-sol"}"#.into());
        let mut preferences = SessionPreferences {
            model: Some("gpt-6.1-sol".into()),
            resume: Some("previous".into()),
            ..Default::default()
        };
        preferences.preset.env.insert(
            "CODEX_CONFIG".into(),
            r#"{"features":{"multi_agent":false}}"#.into(),
        );
        let (command_tx, command_rx) = mpsc::unbounded();
        let (event_tx, mut event_rx) = mpsc::unbounded();
        command_tx
            .unbounded_send(SessionCommand::Prompt("continuation".into()))
            .expect("Can be sent");
        let (outcome, events) = futures::executor::block_on(async move {
            let session = run_session(command, preferences, command_rx, event_tx);
            let collect = async move {
                let mut events = Vec::new();
                while let Some(event) = event_rx.next().await {
                    events.push(event);
                }
                drop(command_tx);
                events
            };
            futures::join!(session, collect)
        });
        outcome.expect("Can be restarted with the same model");
        assert!(events.iter().any(|event| matches!(event,
            AgentEvent::SessionStarted { session_id, resumed: true, .. } if session_id == "previous"
        )), "{events:?}");
        assert!(
            events.iter().any(|event| matches!(event,
                AgentEvent::AgentChunk(text) if text == "gpt-6.1-sol"
            )),
            "{events:?}"
        );
    }

    /// Authentication expiration determination: Pick up the actual wording of claude-agent-acp (OAuth expired) and Codex/Copilot-based boilerplate phrases,
    /// Failures that cannot be fixed by logging in again, such as API's streaming disconnection or timeout, will not be picked up.
    #[test]
    fn auth_failure_is_detected_from_agent_messages() {
        assert!(super::is_auth_failure(
            "Internal error: Failed to authenticate: OAuth session expired and could not be \
             refreshed: {\"errorKind\":\"authentication_failed\"}"
        ));
        assert!(super::is_auth_failure("Not logged in. Run `codex login`."));
        assert!(super::is_auth_failure("401 Unauthorized"));
        // Fixed text of `-32000` from ACP (actual version of `session/new` from Antigravity).
        assert!(super::is_auth_failure("Authentication required"));
        assert!(super::is_auth_failure(
            "Invalid API key · Please run /login"
        ));
        assert!(!super::is_auth_failure(
            "Internal error: API Error: Connection closed mid-response"
        ));
        assert!(!super::is_auth_failure(
            "ACP initialize does not respond for 30 seconds (silently hangs)"
        ));
        assert!(!super::is_auth_failure("rate limit exceeded"));
    }

    /// Judgment of session end: Pick up only the standard phrases of adapter (query stream death/abnormal termination of process),
    /// Failures that can be retransmitted in the same session, such as authentication expired or streaming disconnection, are not picked up.
    #[test]
    fn session_ended_is_detected_from_adapter_messages() {
        assert!(super::is_session_ended(
            "Internal error: The Claude Agent session has ended. Please start a new session."
        ));
        assert!(super::is_session_ended(
            "Internal error: The Claude Agent process exited unexpectedly. Please start a new session."
        ));
        assert!(super::is_session_ended("Session not found"));
        assert!(!super::is_session_ended(
            "Internal error: Failed to authenticate: OAuth session expired and could not be refreshed"
        ));
        assert!(!super::is_session_ended(
            "Internal error: API Error: Connection closed mid-response"
        ));
    }

    /// The re-login command is always present in Claude / Codex that has been verified on actual machines (preventing blank spaces in the guidance text).
    #[test]
    fn verified_agents_have_login_command() {
        let claude = super::AgentKind::by_label("Claude Code").expect("Claude Code");
        assert_eq!(claude.login_command(), Some("claude auth login"));
        let codex = super::AgentKind::by_label("Codex").expect("Codex");
        assert_eq!(codex.login_command(), Some("codex login"));
    }

    use super::*;

    #[test]
    fn claude_command_lookup_is_optional() {
        // Just return None even if PATH doesn't have it (don't panic)
        let _ = AgentCommand::claude(".");
        assert!(find_in_path("definitely-not-a-real-binary-xyz").is_none());
    }

    /// Minimal registry sample (claude only, newer version than built-in).
    fn sample_registry() -> registry::Registry {
        registry::parse(
            r#"{"version":"1.0.0","agents":[
              {"id":"claude-acp","name":"Claude Code","version":"99.0.0","description":"",
               "distribution":{"npx":{"package":"@agentclientprotocol/claude-agent-acp@99.0.0",
                                      "env":{"FROM_REGISTRY":"1"}}}}
            ]}"#,
        )
        .expect("read sample")
    }

    fn claude() -> &'static AgentKind {
        AGENTS.iter().find(|a| a.id == "claude").expect("claude")
    }

    #[test]
    fn settings_command_wins_over_registry_and_catalog() {
        let settings = AgentOverride {
            command: Option::Some("definitely-not-a-real-agent-xyz".to_string()),
            args: vec!["--flag".to_string()],
            env: [("MY_KEY".to_string(), "v".to_string())]
                .into_iter()
                .collect(),
        };
        let resolved = claude()
            .resolve_command(".", Some(&settings), Some(&sample_registry()))
            .expect("It will definitely be resolved if there is a setting");
        // Use the name as is even if it is not in PATH = do not discard the user's specification without permission.
        assert!(resolved.path.ends_with("definitely-not-a-real-agent-xyz"));
        assert_eq!(resolved.args.first().map(String::as_str), Some("--flag"));
        assert_eq!(resolved.env.get("MY_KEY").map(String::as_str), Some("v"));
        // Env in the registry is not mixed (replaced the entire command = not looking at the registry).
        assert!(!resolved.env.contains_key("FROM_REGISTRY"));
    }

    #[test]
    fn registry_version_beats_the_builtin_catalog() {
        // In an environment without npx, it cannot be entered into the registry path, so skip only in that case.
        if find_in_path("npx").is_none() {
            return;
        }
        let resolved = claude()
            .resolve_command(".", None, Some(&sample_registry()))
            .expect("Solve from the registry");
        let spec = resolved.args.join(" ");
        // Built-in is 0.73.0. 99.0.0 in the registry is used as the upper range.
        assert!(
            spec.contains("0.0.0 - 99.0.0"),
            "Registry version not used: {spec}"
        );
        assert_eq!(
            resolved.env.get("FROM_REGISTRY").map(String::as_str),
            Some("1")
        );
    }

    /// Even if the registry entry lists both binary and npx (the current form of claude-acp), the built-in version uses the npm version.
    /// Get from registry. While I was using `launch()` to select binary first, the built-in default version
    /// It remained reverted to (0.73.0) (2026-11-19).
    #[test]
    fn registry_npm_version_is_used_even_when_a_binary_is_listed() {
        if find_in_path("npx").is_none() {
            return;
        }
        // Load binary with the key of this machine (if you use a different key, npx will be selected even before you fix it and the test will not work).
        let Some(platform) = registry::platform_key() else {
            return;
        };
        let registry = registry::parse(&format!(
            r#"{{"version":"1.0.0","agents":[
              {{"id":"claude-acp","name":"Claude Agent","version":"99.0.0","description":"",
               "distribution":{{
                 "binary":{{"{platform}":{{"archive":"https://example.invalid/claude.zip",
                                           "cmd":"./claude-agent-acp"}}}},
                 "npx":{{"package":"@agentclientprotocol/claude-agent-acp@99.0.0"}}}}}}
            ]}}"#
        ))
        .expect("read sample");
        let entry = registry.agent("claude-acp").expect("Exist");
        assert!(
            matches!(entry.launch(), Some(registry::Launch::Binary { .. })),
            "This machine starts with binary first (assuming)"
        );
        let resolved = claude()
            .resolve_command(".", None, Some(&registry))
            .expect("Solve from the registry");
        let spec = resolved.args.join(" ");
        assert!(
            spec.contains("0.0.0 - 99.0.0"),
            "Registry npm version not used: {spec}"
        );
    }

    #[test]
    fn registry_env_only_override_keeps_registry_command() {
        if find_in_path("npx").is_none() {
            return;
        }
        // Equivalent to `type: "registry"` = no command, just env.
        let settings = AgentOverride {
            command: None,
            args: Vec::new(),
            env: [("EXTRA".to_string(), "yes".to_string())]
                .into_iter()
                .collect(),
        };
        let resolved = claude()
            .resolve_command(".", Some(&settings), Some(&sample_registry()))
            .expect("solve");
        assert!(resolved.args.join(" ").contains("0.0.0 - 99.0.0"));
        // Both the registry env and settings env are listed.
        assert_eq!(
            resolved.env.get("FROM_REGISTRY").map(String::as_str),
            Some("1")
        );
        assert_eq!(resolved.env.get("EXTRA").map(String::as_str), Some("yes"));
    }

    /// Decide that only absolute paths pointing to files that don't exist are "not available." Existing files, specifying only the name, empty, or not set
    /// Don't touch it. The value of `spec.env` precedes this process's environment (if it is overwritten with empty, the inherited value will not be seen).
    #[test]
    fn a_missing_claude_executable_is_judged_from_the_value_the_child_receives() {
        let root = std::env::temp_dir();
        let present = root.join("mycoder-present-claude");
        let gone = root.join("mycoder-gone-claude");
        let judge = |configured: Option<&Path>, inherited: Option<&Path>| {
            super::missing_claude_executable(
                configured.and_then(Path::to_str),
                inherited.and_then(Path::to_str),
                |path| path == present,
            )
        };
        assert_eq!(judge(None, Some(&gone)), Some(gone.clone()));
        assert_eq!(judge(Some(&gone), None), Some(gone.clone()));
        assert_eq!(judge(Some(&gone), Some(&present)), Some(gone.clone()));
        // Use the existing file as is.
        assert_eq!(judge(None, Some(&present)), None);
        assert_eq!(judge(Some(&present), Some(&gone)), None);
        // If overwritten with empty, "unspecified" (does not return to inherited value).
        assert_eq!(judge(Some(Path::new("")), Some(&gone)), None);
        // Unset and specified by name only (looked for in child PATH).
        assert_eq!(judge(None, None), None);
        assert_eq!(judge(None, Some(Path::new("claude"))), None);
    }

    /// Pass empty `CLAUDE_CODE_EXECUTABLE` that points to a missing file (the adapter is generated by the included Claude Code).
    /// Do not touch the specification pointing to the existing file and adapters other than Claude.
    #[test]
    fn a_dead_claude_executable_override_is_blanked_for_the_claude_adapter_only() {
        let directory = tempfile::tempdir().expect("Create a temporary folder");
        let present = directory.path().join("claude");
        std::fs::write(&present, "").expect("I can write");
        let gone = directory.path().join("removed").join("claude");
        let host = LocalHost::shared();
        let claude = AgentCommand::new("claude-agent-acp".into(), Vec::new(), "/tmp".into());
        let codex = AgentCommand::new("codex-acp".into(), Vec::new(), "/tmp".into());
        let spec_pointing_at = |target: &Path| {
            CommandSpec::new("agent", "/tmp").envs([(
                super::CLAUDE_EXECUTABLE_ENV,
                target.to_string_lossy().into_owned(),
            )])
        };

        let mut spec = spec_pointing_at(&gone);
        assert_eq!(
            super::ignore_missing_claude_executable(host.as_ref(), &claude, &mut spec),
            Some(gone.clone())
        );
        assert_eq!(spec.env[super::CLAUDE_EXECUTABLE_ENV], "");

        let mut spec = spec_pointing_at(&present);
        assert_eq!(
            super::ignore_missing_claude_executable(host.as_ref(), &claude, &mut spec),
            None
        );
        assert_eq!(
            spec.env[super::CLAUDE_EXECUTABLE_ENV],
            present.to_string_lossy()
        );

        let mut spec = spec_pointing_at(&gone);
        assert_eq!(
            super::ignore_missing_claude_executable(host.as_ref(), &codex, &mut spec),
            None
        );
        assert_eq!(
            spec.env[super::CLAUDE_EXECUTABLE_ENV],
            gone.to_string_lossy()
        );
    }

    /// Claude's `CLAUDE_CODE_EXECUTABLE` pointing to a missing file (such as an old specification left in the launchd environment)
    /// Do not stop the session. The adapter is passed an empty value and announces one line to the conversation. Genuine adapter is passed
    /// Attempting to wake up the pass was failing with `session/new` (2026-11-19 actual machine).
    #[test]
    fn a_dead_claude_executable_override_does_not_stop_the_session() {
        const AGENT: &str = r#"
import json, os

def send(obj):
    print(json.dumps(obj), flush=True)

for line in sys.stdin:
    msg = json.loads(line)
    method, rid = msg.get("method"), msg.get("id")
    if method == "initialize":
        result = {"protocolVersion": 1, "agentCapabilities": {}}
    elif method == "session/new":
        # Empty or unset is fine too (we only check that the deleted path is not passed).
        assert not os.environ.get("CLAUDE_CODE_EXECUTABLE"), "dead override reached the adapter"
        result = {"sessionId": "s1"}
    elif method == "session/prompt":
        send({"jsonrpc": "2.0", "method": "session/update", "params": {
            "sessionId": "s1", "update": {"sessionUpdate": "agent_message_chunk",
            "content": {"type": "text", "text": "started"}}}})
        send({"jsonrpc": "2.0", "id": rid, "result": {"stopReason": "end_turn"}})
        break
    else:
        continue
    send({"jsonrpc": "2.0", "id": rid, "result": result})
"#;
        let Some(mut command) = fake_agent_command(AGENT) else {
            eprintln!("Skip because python3 is not in PATH");
            return;
        };
        // Wake up Python and identify the startup command as claude-agent-acp.
        command.args.push("claude-agent-acp".into());
        let directory = tempfile::tempdir().expect("Create a temporary folder");
        let gone = directory.path().join("removed").join("claude");
        command.env.insert(
            super::CLAUDE_EXECUTABLE_ENV.into(),
            gone.to_string_lossy().into_owned(),
        );
        let (command_tx, command_rx) = mpsc::unbounded();
        let (event_tx, mut event_rx) = mpsc::unbounded();
        command_tx
            .unbounded_send(SessionCommand::Prompt("First time".into()))
            .expect("Can be sent");
        let (outcome, events) = futures::executor::block_on(async move {
            let session = run_session(command, SessionPreferences::default(), command_rx, event_tx);
            let collect = async move {
                let mut events = Vec::new();
                while let Some(event) = event_rx.next().await {
                    events.push(event);
                }
                drop(command_tx);
                events
            };
            futures::join!(session, collect)
        });
        outcome.expect("Starts in the same way as when no specification is specified");
        assert!(
            events.iter().any(|event| matches!(event,
                AgentEvent::AgentChunk(text) if text == "started"
            )),
            "{events:?}"
        );
        // This test is the only one that makes the announcement (other tests do not pass the specification, and the test does not see the process's environment).
        let gone = gone.to_string_lossy();
        assert!(
            events.iter().any(|event| matches!(event,
                AgentEvent::Notice(message) if message.contains(gone.as_ref())
            )),
            "{events:?}"
        );
    }

    #[test]
    fn falls_back_to_catalog_without_registry() {
        // Try to solve the problem using the built-in catalog even if there is no registry (such as when offline for the first time).
        // PATH It can be None depending on the circumstances, but don't panic and see that the version is built-in.
        if let Some(resolved) = claude().resolve_command(".", None, None) {
            let spec = resolved.args.join(" ");
            if spec.contains("claude-agent-acp") {
                assert!(spec.contains("0.73.0"), "Built-in version not used: {spec}");
            }
        }
    }

    #[test]
    fn npm_spec_becomes_bounded_range() {
        // With scope: Only the trailing `@` separates the versions (the leading scope `@` is not touched).
        assert_eq!(
            bounded_npm_spec("@agentclientprotocol/codex-acp@1.8.0"),
            "@agentclientprotocol/codex-acp@0.0.0 - 1.8.0"
        );
        // No scope.
        assert_eq!(bounded_npm_spec("cline@3.0.60"), "cline@0.0.0 - 3.0.60");
        // If there is no version specified, it will always remain the latest version (`opencode-ai`).
        assert_eq!(bounded_npm_spec("opencode-ai"), "opencode-ai");
        // It doesn't destroy the form with only scope and no version.
        assert_eq!(bounded_npm_spec("@scope/name"), "@scope/name");
        // Tag specifications (not starting with a number) do not have a double upper limit.
        assert_eq!(bounded_npm_spec("pkg@latest"), "pkg@latest");
    }

    #[test]
    fn every_pinned_agent_package_survives_bounding() {
        // Even if all packages in the catalog are ranged, they will not become empty = they must be in a form that can be passed to npx.
        for agent in AGENTS {
            let Some(package) = agent.package else {
                continue;
            };
            let bounded = bounded_npm_spec(package);
            assert!(!bounded.is_empty(), "{}: empty spec", agent.id);
            assert!(
                bounded.starts_with(package.split('@').next().unwrap_or(package))
                    || bounded.starts_with('@'),
                "{}: Broken package name: {bounded}",
                agent.id
            );
        }
    }

    #[test]
    fn elicitation_single_select_is_supported_others_declined() {
        use serde_json::json;
        // string with oneOf (4-choice question) = supported. Labels/choices are reduced correctly.
        let schema: v1::ElicitationSchema = serde_json::from_value(json!({
            "type": "object",
            "properties": {
                "answer": {
                    "type": "string",
                    "title": "policy",
                    "oneOf": [
                        {"const": "a", "title": "Plan A", "description": "Description A"},
                        {"const": "b", "title": "Plan B"}
                    ]
                }
            }
        }))
        .expect("Can parse schema");
        let fields = simplify_elicitation_form(&schema).expect("Single selection form supported");
        assert_eq!(fields.len(), 1);
        assert_eq!(fields[0].name, "answer");
        assert_eq!(fields[0].label, "policy");
        assert_eq!(fields[0].options.len(), 2);
        assert_eq!(fields[0].options[0].value, "a");
        assert_eq!(fields[0].options[0].title, "Plan A");
        assert_eq!(
            fields[0].options[0].description.as_deref(),
            Some("Description A")
        );

        // Enum (single selection without title) is also supported = the value becomes the display name as is.
        let enum_schema: v1::ElicitationSchema = serde_json::from_value(json!({
            "type": "object",
            "properties": { "size": {"type": "string", "enum": ["S", "M", "L"]} }
        }))
        .expect("Can parse schema");
        let enum_fields = simplify_elicitation_form(&enum_schema).expect("Also supports enums");
        assert_eq!(enum_fields[0].options.len(), 3);
        assert_eq!(enum_fields[0].options[1].title, "M");

        // Contains boolean = Not supported because this UI cannot return it correctly (caller Decline).
        let bool_schema: v1::ElicitationSchema = serde_json::from_value(json!({
            "type": "object",
            "properties": { "ok": {"type": "boolean"} }
        }))
        .expect("Can parse schema");
        assert!(simplify_elicitation_form(&bool_schema).is_none());

        // Free input string without options is also not supported (because it is a text input).
        let text_schema: v1::ElicitationSchema = serde_json::from_value(json!({
            "type": "object",
            "properties": { "note": {"type": "string"} }
        }))
        .expect("Can parse schema");
        assert!(simplify_elicitation_form(&text_schema).is_none());
    }

    /// Claude Code's AskUserQuestion is delivered as is. For each question, select "Selection field/Optional Other field".
    /// 2 properties come, so if you make it unsupported in the Other column, the question will not appear on the UI (actually it did not).
    #[test]
    fn ask_user_question_custom_answer_field_is_skipped_not_rejected() {
        use serde_json::json;
        let schema: v1::ElicitationSchema = serde_json::from_value(json!({
            "type": "object",
            "properties": {
                "question_0": {
                    "type": "string",
                    "title": "How to show PDF",
                    "oneOf": [
                        {"const": "A: In-app tabs", "title": "A: In-app tabs", "description": "Put it on the OS's WebView"},
                        {"const": "B: External app", "title": "B: External app"}
                    ]
                },
                "question_0_custom": {
                    "type": "string",
                    "title": "Other",
                    "description": "Type your own answer instead of choosing an option above (optional).",
                    "_meta": {
                        "_askUserQuestionCustomAnswer": {
                            "questionId": "question_0",
                            "isCustomAnswer": true
                        }
                    }
                }
            }
        }))
        .expect("Can parse schema");
        let fields = simplify_elicitation_form(&schema)
            .expect("You can also ask questions with the Other column.");
        assert_eq!(
            fields.len(),
            1,
            "The Other field does not count as a selection field."
        );
        assert_eq!(fields[0].name, "question_0");
        assert_eq!(fields[0].label, "How to show PDF");
        assert_eq!(fields[0].options.len(), 2);
        assert_eq!(
            fields[0].custom_answer.as_deref(),
            Some("question_0_custom"),
            "The Other column connects to the attached question (O17/opens a free input field)"
        );

        // If it is just free input without a mark, it is not supported as before (do not arbitrarily crush input that cannot be returned).
        let unmarked: v1::ElicitationSchema = serde_json::from_value(json!({
            "type": "object",
            "properties": {
                "question_0": {"type": "string", "enum": ["a", "b"]},
                "free": {"type": "string", "title": "Free description"}
            }
        }))
        .expect("Can parse schema");
        assert!(simplify_elicitation_form(&unmarked).is_none());

        // Also supports multiSelect questions (`type: array` `items.anyOf`).
        // While I was playing here, the ``please select multiple'' type of questions did not appear on the UI at all.
        let multi: v1::ElicitationSchema = serde_json::from_value(json!({
            "type": "object",
            "properties": {
                "question_0": {
                    "type": "array",
                    "title": "Function to insert",
                    "items": {"anyOf": [
                        {"const": "search", "title": "search", "description": "Full text search"},
                        {"const": "Git", "title": "Git"}
                    ]}
                },
                "question_0_custom": {
                    "type": "string",
                    "_meta": {"_askUserQuestionCustomAnswer": {"isCustomAnswer": true}}
                }
            }
        }))
        .expect("Can parse schema");
        let multi_fields =
            simplify_elicitation_form(&multi).expect("Multiple selection also supported");
        assert_eq!(multi_fields.len(), 1);
        assert!(multi_fields[0].multi, "Mark as multiple selection");
        assert_eq!(
            multi_fields[0].custom_answer.as_deref(),
            Some("question_0_custom"),
            "If there is no questionId, use the <question>_custom form of the name."
        );
        assert_eq!(multi_fields[0].label, "Function to insert");
        assert_eq!(multi_fields[0].options.len(), 2);
        assert_eq!(
            multi_fields[0].options[0].description.as_deref(),
            Some("Full text search")
        );

        // Even for multiple selections without a title (items.enum), the value becomes the display name as is.
        let plain_multi: v1::ElicitationSchema = serde_json::from_value(json!({
            "type": "object",
            "properties": {
                "tags": {"type": "array", "items": {"type": "string", "enum": ["a", "b", "c"]}}
            }
        }))
        .expect("Can parse schema");
        let plain = simplify_elicitation_form(&plain_multi).expect("items.enum is also supported");
        assert!(plain[0].multi);
        assert_eq!(plain[0].options[2].title, "c");
        assert!(
            plain[0].custom_answer.is_none(),
            "No input field is displayed for questions without Other field."
        );

        // There is only the Other column = there is nothing to choose from, so it is not supported.
        let only_custom: v1::ElicitationSchema = serde_json::from_value(json!({
            "type": "object",
            "properties": {
                "question_0_custom": {
                    "type": "string",
                    "_meta": {"_askUserQuestionCustomAnswer": {"isCustomAnswer": true}}
                }
            }
        }))
        .expect("Can parse schema");
        assert!(simplify_elicitation_form(&only_custom).is_none());
    }

    /// Other field's connection destination (O17): Prioritizes `questionId` over the name and connects it even if it comes before the selection field in the name order.
    /// Discard the Other field that has no destination (as it is an optional entry, you can create an answer even if you skip it).
    #[test]
    fn custom_answer_fields_attach_to_their_question() {
        use serde_json::json;
        let schema: v1::ElicitationSchema = serde_json::from_value(json!({
            "type": "object",
            "properties": {
                "a_note": {
                    "type": "string",
                    "_meta": {"_askUserQuestionCustomAnswer": {"questionId": "z_pick"}}
                },
                "z_pick": {"type": "string", "enum": ["x", "y"]},
                "other_custom": {
                    "type": "string",
                    "_meta": {"_askUserQuestionCustomAnswer": {"isCustomAnswer": true}}
                }
            }
        }))
        .expect("Can parse schema");
        let fields = simplify_elicitation_form(&schema).expect("There is one selection field");
        assert_eq!(fields.len(), 1);
        assert_eq!(fields[0].name, "z_pick");
        assert_eq!(fields[0].custom_answer.as_deref(), Some("a_note"));
    }

    /// Current claude-agent-acp (≥ 0.84) attaches the Other column mark **only for AIR clients**, so a non-AIR
    /// client (mycoder) receives `question_<n>_custom` as a plain free input with no `_meta`. Treat it as the
    /// Other column via the stable name convention; treating it as unsupported would Decline every question
    /// before the card is shown (the agent then reports "The user dismissed this question" without the user
    /// ever seeing the choices).
    #[test]
    fn unmarked_custom_answer_field_is_attached_by_name() {
        use serde_json::json;
        // The exact shape adapter 0.116.0 sends to non-AIR clients: select field + unmarked Other column.
        let schema: v1::ElicitationSchema = serde_json::from_value(json!({
            "type": "object",
            "properties": {
                "question_0": {
                    "type": "string",
                    "title": "How to show PDF",
                    "oneOf": [
                        {"const": "A: In-app tabs", "title": "A: In-app tabs", "description": "Put it on the OS's WebView"},
                        {"const": "B: External app", "title": "B: External app"}
                    ]
                },
                "question_0_custom": {
                    "type": "string",
                    "title": "Other",
                    "description": "Type your own answer, or add a note to the option you chose above (optional)."
                }
            }
        }))
        .expect("Can parse schema");
        let fields = simplify_elicitation_form(&schema)
            .expect("The unmarked Other column must not reject the whole question");
        assert_eq!(fields.len(), 1);
        assert_eq!(fields[0].name, "question_0");
        assert_eq!(fields[0].options.len(), 2);
        assert_eq!(
            fields[0].custom_answer.as_deref(),
            Some("question_0_custom"),
            "The Other column attaches to the selection field by the name convention"
        );

        // Two questions (single selection + multiple selection), each with its unmarked Other column
        // (AskUserQuestion can ask several questions at once; the adapter keys them `question_<n>`).
        let multi: v1::ElicitationSchema = serde_json::from_value(json!({
            "type": "object",
            "properties": {
                "question_0": {
                    "type": "string",
                    "title": "Approach",
                    "oneOf": [{"const": "a", "title": "Plan A"}, {"const": "b", "title": "Plan B"}]
                },
                "question_0_custom": {"type": "string", "title": "Other"},
                "question_1": {
                    "type": "array",
                    "title": "Features",
                    "items": {"anyOf": [
                        {"const": "search", "title": "search"},
                        {"const": "git", "title": "Git"}
                    ]}
                },
                "question_1_custom": {"type": "string", "title": "Other"}
            }
        }))
        .expect("Can parse schema");
        let fields =
            simplify_elicitation_form(&multi).expect("Both questions survive their Other columns");
        assert_eq!(fields.len(), 2, "The Other columns do not count as fields");
        assert_eq!(fields[0].name, "question_0");
        assert_eq!(
            fields[0].custom_answer.as_deref(),
            Some("question_0_custom")
        );
        assert_eq!(fields[1].name, "question_1");
        assert!(fields[1].multi, "Multiple selection is marked as such");
        assert_eq!(
            fields[1].custom_answer.as_deref(),
            Some("question_1_custom")
        );

        // A free input that pairs with nothing stays unsupported: do not answer what the UI cannot return.
        let orphan: v1::ElicitationSchema = serde_json::from_value(json!({
            "type": "object",
            "properties": {
                "question_0": {"type": "string", "enum": ["a", "b"]},
                "question_9_custom": {"type": "string", "title": "Other"}
            }
        }))
        .expect("Can parse schema");
        assert!(simplify_elicitation_form(&orphan).is_none());
    }

    /// Regression test: `session/prompt` returns an error response (e.g. API's streaming disconnection “Connection
    /// closed mid-response"), the session does not die **only for that turn** it is collapsed with Failed,
    /// The next prompt completes in the same session. Previously, `Session::send_prompt` handled the response handler.
    /// Because it was spawned in a task within the connection, an error occurred that the connection driver was dropped and the ``ACP session was
    /// Ended abnormally". Reproduce with fake agent (python3 line break delimiter JSON-RPC).
    #[test]
    fn prompt_error_fails_turn_but_keeps_session() {
        const FAKE_AGENT: &str = r#"
import json, sys

def send(obj):
    sys.stdout.write(json.dumps(obj) + "\n")
    sys.stdout.flush()

prompts = 0
for line in sys.stdin:
    if not line.strip():
        continue
    msg = json.loads(line)
    method = msg.get("method")
    rid = msg.get("id")
    params = msg.get("params") or {}
    if method == "initialize":
        send({"jsonrpc": "2.0", "id": rid,
              "result": {"protocolVersion": params.get("protocolVersion", 1)}})
    elif method == "session/new":
        send({"jsonrpc": "2.0", "id": rid, "result": {"sessionId": "sess-1"}})
    elif method == "session/prompt":
        prompts += 1
        if prompts == 1:
            send({"jsonrpc": "2.0", "id": rid,
                  "error": {"code": -32603,
                            "message": "Internal error: API Error: Connection closed mid-response"}})
        else:
            send({"jsonrpc": "2.0", "method": "session/update",
                  "params": {"sessionId": "sess-1",
                             "update": {"sessionUpdate": "agent_message_chunk",
                                        "content": {"type": "text", "text": "recovered"}}}})
            send({"jsonrpc": "2.0", "id": rid, "result": {"stopReason": "end_turn"}})
"#;
        let Some(python) = find_in_path("python3") else {
            eprintln!("Skip because python3 is not in PATH");
            return;
        };
        let cwd = std::env::current_dir().expect("cwd");
        let command = AgentCommand::new(python, vec!["-c".into(), FAKE_AGENT.into()], cwd);
        let (command_tx, command_rx) = mpsc::unbounded();
        let (event_tx, mut event_rx) = mpsc::unbounded();
        command_tx
            .unbounded_send(SessionCommand::Prompt("1st time".into()))
            .expect("send");

        let events = futures::executor::block_on(async move {
            let session = run_session(command, SessionPreferences::default(), command_rx, event_tx);
            let scenario = async move {
                let mut seen = Vec::new();
                // 1st turn: Error response → Failed (terminal). The session is still alive here.
                loop {
                    let event = event_rx.next().await.expect("event was interrupted");
                    let failed = matches!(event, AgentEvent::Failed(_));
                    seen.push(event);
                    if failed {
                        break;
                    }
                }
                //Resend to same session → complete this time. command_tx after completing the turn
                // Drop (if you close it during a turn, the loop will be folded and end prematurely).
                command_tx
                    .unbounded_send(SessionCommand::Prompt("2nd time".into()))
                    .expect("resend send");
                loop {
                    let event = event_rx.next().await.expect("event was interrupted");
                    let ended = matches!(event, AgentEvent::TurnEnded { .. });
                    seen.push(event);
                    if ended {
                        break;
                    }
                }
                drop(command_tx);
                seen
            };
            let (outcome, seen) = futures::join!(session, scenario);
            outcome.expect("Session ends normally");
            seen
        });

        // The beginning is the session start (new, id is "sess-1" of the fake agent).
        match &events[0] {
            AgentEvent::SessionStarted {
                session_id,
                resumed,
                ..
            } => {
                assert_eq!(session_id, "sess-1");
                assert!(!resumed);
            }
            other => panic!("Expecting SessionStarted: {other:?}"),
        }
        assert!(matches!(events[1], AgentEvent::TurnStarted), "{events:?}");
        match &events[2] {
            AgentEvent::Failed(message) => assert!(
                message.contains("Connection closed mid-response"),
                "{message}"
            ),
            other => panic!("Expecting Failed: {other:?}"),
        }
        assert!(matches!(events[3], AgentEvent::TurnStarted), "{events:?}");
        match &events[4] {
            AgentEvent::AgentChunk(text) => assert_eq!(text, "recovered"),
            other => panic!("Expecting AgentChunk: {other:?}"),
        }
        assert!(
            matches!(
                events[5],
                AgentEvent::TurnEnded {
                    reason: TurnEnd::Completed
                }
            ),
            "{events:?}"
        );
        assert_eq!(events.len(), 6, "{events:?}");
    }

    /// Run a fake agent until the event channel closes (= until the session ends)
    /// Return all events and `run_session` results. A common basis for testing transport disconnections.
    /// Preface to fix fake agent's stdio to **UTF-8**.
    ///
    /// Python reads and writes stdin/stdout on Windows using the **locale sign** (cp1252 for US runner)
    /// do. The Japanese word flowing through the ACP line is UTF-8, so the byte cannot be decoded as it is.
    /// (such as `0x81` in a multibyte UTF-8 character) turns into an orphan surrogate in `surrogateescape`, and the agent
    /// We cannot read the returned JSON (Windows CI's `lone leading surrogate in hex escape`/
    ///2026-09-19). **Does not reproduce on Mac**, so be sure to pass this when adding a fake agent.
    const FAKE_AGENT_UTF8: &str = "import sys\nsys.stdin.reconfigure(encoding='utf-8')\n\
sys.stdout.reconfigure(encoding='utf-8')\n";

    fn fake_agent_command(script: &str) -> Option<AgentCommand> {
        let python = find_in_path("python3")?;
        let cwd = std::env::current_dir().expect("cwd");
        let script = format!("{FAKE_AGENT_UTF8}{script}");
        Some(AgentCommand::new(python, vec!["-c".into(), script], cwd))
    }

    fn run_fake_agent_until_session_ends(
        script: &str,
        preferences: SessionPreferences,
        first_prompt: Option<&str>,
    ) -> Option<(Result<()>, Vec<AgentEvent>)> {
        let command = fake_agent_command(script)?;
        let (command_tx, command_rx) = mpsc::unbounded();
        let (event_tx, mut event_rx) = mpsc::unbounded();
        if let Some(prompt) = first_prompt {
            command_tx
                .unbounded_send(SessionCommand::Prompt(prompt.into()))
                .expect("send");
        }
        Some(futures::executor::block_on(async move {
            let session = run_session(command, preferences, command_rx, event_tx);
            let collect = async move {
                let mut seen = Vec::new();
                //Keep holding the send handle. Verify that the session ends **self**.
                while let Some(event) = event_rx.next().await {
                    seen.push(event);
                }
                drop(command_tx);
                seen
            };
            futures::join!(session, collect)
        }))
    }

    /// Agent that crashed immediately after startup (write the reason in stderr and exit 1): Exit code and end of stderr
    /// Runs with `ExitedAtStartup` and returns with the same error. Error statement (in logs and saved transcripts)
    /// Do not put stderr on the side that is listed. The secret value of the passed env and the shape of the key are hidden.
    #[test]
    fn an_agent_that_exits_at_startup_reports_its_stderr() {
        let script = r#"
import os, sys
sys.stderr.write("error: DEEPSEEK_API_KEY is invalid\n")
sys.stderr.write("got key " + os.environ.get("DEEPSEEK_API_KEY", "") + "\n")
sys.stderr.write("Authorization: Bearer abcdefghijklmnopqrstu\n")
sys.stderr.flush()
sys.exit(1)
"#;
        let Some(mut command) = fake_agent_command(script) else {
            eprintln!("Skip because python3 is not in PATH");
            return;
        };
        command.env.insert(
            "DEEPSEEK_API_KEY".to_string(),
            "ds-0123456789abcdef".to_string(),
        );
        let (command_tx, command_rx) = mpsc::unbounded();
        let (event_tx, mut event_rx) = mpsc::unbounded();
        let (outcome, events) = futures::executor::block_on(async move {
            let session = run_session(command, SessionPreferences::default(), command_rx, event_tx);
            let collect = async move {
                let mut seen = Vec::new();
                while let Some(event) = event_rx.next().await {
                    seen.push(event);
                }
                drop(command_tx);
                seen
            };
            futures::join!(session, collect)
        });
        let Err(error) = outcome else {
            panic!("If it crashes immediately after startup, it returns with Err.");
        };
        let exited = error
            .downcast_ref::<AgentExited>()
            .expect("Return with reason type (AgentExited)");
        assert_eq!(exited.code, Some(1));
        assert_eq!(
            exited.stderr,
            vec![
                "error: DEEPSEEK_API_KEY is invalid".to_string(),
                "got key ••••".to_string(),
                "Authorization: Bearer ••••".to_string(),
            ]
        );
        let text = format!("{error:#}");
        assert!(
            !text.contains("invalid") && !text.contains("Bearer"),
            "Do not include stderr in error statement: {text}"
        );
        assert!(
            events.iter().any(|event| matches!(
                event,
                AgentEvent::ExitedAtStartup(seen) if seen == exited
            )),
            "Stream what is displayed on screen: {events:?}"
        );
        assert!(
            !events
                .iter()
                .any(|event| matches!(event, AgentEvent::SessionStarted { .. })),
            "session not open"
        );
    }

    /// Hidden text: The value of the name of the passed env that seems to be secret, the shape of the well-known key, the next word after `Bearer`. it's not a secret
    /// Leave the name value (model/place) and short words (needed to read the reason).
    #[test]
    fn secrets_in_stderr_are_masked() {
        let env: BTreeMap<String, String> = [
            ("OPENAI_API_KEY", "sk-live-abcdef123456"),
            ("OPENAI_MODEL", "gpt-5-codex"),
            ("CLAUDE_CONFIG_DIR", "/Users/me/.claude-work"),
            ("MY_TOKEN", "short"),
        ]
        .into_iter()
        .map(|(name, value)| (name.to_string(), value.to_string()))
        .collect();
        let masked = mask_secrets(
            vec![
                "key=sk-live-abcdef123456 model=gpt-5-codex dir=/Users/me/.claude-work".to_string(),
                "token ghp_0123456789abcdef0123 and sk-12".to_string(),
                "header \"Authorization: bearer eyJhbGciOiJIUzI1NiJ9\"".to_string(),
                "short value is short".to_string(),
            ],
            &env,
        );
        assert_eq!(
            masked,
            vec![
                "key=•••• model=gpt-5-codex dir=/Users/me/.claude-work".to_string(),
                "token •••• and sk-12".to_string(),
                "header \"Authorization: bearer ••••\"".to_string(),
                "short value is short".to_string(),
            ]
        );
    }

    /// Fake agent: The entire process disappears the moment `session/prompt` is received (remote agent is disconnected by SSH)
    /// It looks the same as when the agent dies with SIGHUP = stdout becomes EOF).
    const AGENT_THAT_DIES_ON_PROMPT: &str = r#"
import json, sys

def send(obj):
    sys.stdout.write(json.dumps(obj) + "\n")
    sys.stdout.flush()

for line in sys.stdin:
    if not line.strip():
        continue
    msg = json.loads(line)
    method = msg.get("method")
    rid = msg.get("id")
    params = msg.get("params") or {}
    if method == "initialize":
        send({"jsonrpc": "2.0", "id": rid,
              "result": {"protocolVersion": params.get("protocolVersion", 1)}})
    elif method == "session/new":
        send({"jsonrpc": "2.0", "id": rid, "result": {"sessionId": "sess-1"}})
    elif method == "session/prompt":
        sys.exit(0)
"#;

    /// Regression test (2026-09-08): If a transport closes during a turn, not only that turn
    /// **End for each session**. Previously, the session was maintained with "Failed for that turn",
    /// It became a zombie where "Incoming transport closed" was immediately returned every time I sent it.
    #[test]
    fn transport_close_during_prompt_ends_session() {
        let Some((outcome, events)) = run_fake_agent_until_session_ends(
            AGENT_THAT_DIES_ON_PROMPT,
            SessionPreferences::default(),
            Some("1st time"),
        ) else {
            eprintln!("Skip because python3 is not in PATH");
            return;
        };
        outcome.expect("Transport disconnection is not an abnormal termination, but folds and returns to normal.");
        assert!(
            matches!(events[0], AgentEvent::SessionStarted { .. }),
            "{events:?}"
        );
        assert!(matches!(events[1], AgentEvent::TurnStarted), "{events:?}");
        assert!(
            matches!(events.last(), Some(AgentEvent::SessionLost)),
            "Finally SessionLost (not Failed): {events:?}"
        );
        assert!(
            !events
                .iter()
                .any(|event| matches!(event, AgentEvent::Failed(_))),
            "Do not double report transport failures as Failed: {events:?}"
        );
    }

    /// Fake agent: Log in as ACP. Only `GATE`'s request is declined by `-32000` until he logs in.
    /// `oauth` sends URL to standard error and then passes, `bad` declines with a reason.
    const AGENT_THAT_NEEDS_LOGIN: &str = r#"
import json, sys, time
logged_in = False
GATE = "GATE_METHOD"

def send(obj):
    sys.stdout.write(json.dumps(obj) + "\n")
    sys.stdout.flush()

def refuse(rid):
    send({"jsonrpc": "2.0", "id": rid,
          "error": {"code": -32000, "message": "Authentication required"}})

for line in sys.stdin:
    if not line.strip():
        continue
    msg = json.loads(line)
    method = msg.get("method")
    rid = msg.get("id")
    params = msg.get("params") or {}
    if method == "initialize":
        send({"jsonrpc": "2.0", "id": rid, "result": {
            "protocolVersion": params.get("protocolVersion", 1),
            "agentCapabilities": {"loadSession": True},
            "authMethods": [
                {"id": "oauth", "name": "Log in with Google", "description": "x"},
                {"id": "bad", "name": "Broken method"}]}})
    elif method == "authenticate":
        if params.get("methodId") == "bad":
            send({"jsonrpc": "2.0", "id": rid, "error": {
                "code": -32000, "message": "Authentication required",
                "data": {"message": "API key is not set"}}})
        else:
            sys.stderr.write("Open the following link: https://accounts.example/auth?state=1\n")
            sys.stderr.flush()
            time.sleep(0.7)
            logged_in = True
            send({"jsonrpc": "2.0", "id": rid, "result": {}})
    elif method == GATE and not logged_in:
        refuse(rid)
    elif method == "session/new":
        send({"jsonrpc": "2.0", "id": rid, "result": {"sessionId": "sess-new"}})
    elif method == "session/load":
        send({"jsonrpc": "2.0", "id": rid, "result": {}})
    elif method == "session/prompt":
        send({"jsonrpc": "2.0", "id": rid, "result": {"stopReason": "end_turn"}})
"#;

    /// Advance [`AGENT_THAT_NEEDS_LOGIN`] by reacting to events (`react`). If the reaction returns `Err(())`
    /// Abandon the transmission path and end (same as the UI abort operation).
    fn drive_login_agent(
        gate: &str,
        preferences: SessionPreferences,
        mut react: impl FnMut(&AgentEvent) -> std::result::Result<Option<SessionCommand>, ()>,
    ) -> Option<(Result<()>, Vec<AgentEvent>)> {
        let script = AGENT_THAT_NEEDS_LOGIN.replace("GATE_METHOD", gate);
        let command = fake_agent_command(&script)?;
        let (command_tx, command_rx) = mpsc::unbounded();
        let (event_tx, mut event_rx) = mpsc::unbounded();
        command_tx
            .unbounded_send(SessionCommand::Prompt("Hi".into()))
            .expect("send");
        Some(futures::executor::block_on(async move {
            let session = run_session(command, preferences, command_rx, event_tx);
            let collect = async move {
                let mut command_tx = Some(command_tx);
                let mut seen = Vec::new();
                while let Some(event) = event_rx.next().await {
                    match react(&event) {
                        Ok(Some(next)) => {
                            if let Some(command_tx) = &command_tx {
                                command_tx.unbounded_send(next).expect("send");
                            }
                        }
                        Ok(None) => {}
                        Err(()) => command_tx = None,
                    }
                    seen.push(event);
                }
                seen
            };
            futures::join!(session, collect)
        }))
    }

    fn with_login_prompt() -> SessionPreferences {
        SessionPreferences {
            login_prompt: true,
            ..Default::default()
        }
    }

    /// If you are not logged in and are refused `session/new`, show them the method and wait. Discard the prompt you sent and let me know.
    /// If the method is rejected, you can reselect it with a reason, and if it passes, you can reopen it.
    #[test]
    fn a_logged_out_agent_offers_its_login_methods_and_opens_after_login() {
        let mut tried_bad = false;
        let Some((outcome, events)) =
            drive_login_agent("session/new", with_login_prompt(), |event| match event {
                AgentEvent::AuthRequired { detail: None, .. } if !tried_bad => {
                    tried_bad = true;
                    Ok(Some(SessionCommand::Authenticate("bad".into())))
                }
                AgentEvent::AuthRequired {
                    detail: Some(_), ..
                } => Ok(Some(SessionCommand::Authenticate("oauth".into()))),
                AgentEvent::AuthLoginCompleted => {
                    Ok(Some(SessionCommand::Prompt("once again".into())))
                }
                AgentEvent::TurnEnded { .. } => Err(()),
                _ => Ok(None),
            })
        else {
            eprintln!("Skip because python3 is not in PATH");
            return;
        };
        outcome.expect("After logging in it works fine");
        let choices = events
            .iter()
            .find_map(|event| match event {
                AgentEvent::AuthRequired { choices, .. } => Some(choices.clone()),
                _ => None,
            })
            .expect("show the method");
        assert_eq!(
            choices,
            vec![
                AuthChoice {
                    id: "oauth".into(),
                    name: "Log in with Google".into()
                },
                AuthChoice {
                    id: "bad".into(),
                    name: "Broken method".into()
                },
            ]
        );
        assert!(
            events.iter().any(|event| matches!(
                event,
                AgentEvent::AuthRequired { detail: Some(detail), .. } if detail == "API key is not set"
            )),
            "The reason for rejection is output data.message: {events:?}"
        );
        assert!(
            events.iter().any(|event| matches!(
                event,
                AgentEvent::AuthLoginUrl(url) if url == "https://accounts.example/auth?state=1"
            )),
            "Picks up URL on standard error: {events:?}"
        );
        let position =
            |wanted: fn(&AgentEvent) -> bool| events.iter().position(wanted).expect("reach");
        assert!(
            position(|event| matches!(event, AgentEvent::AuthLoginCompleted))
                < position(|event| matches!(event, AgentEvent::SessionStarted { .. })),
            "{events:?}"
        );
        assert!(
            !events
                .iter()
                .any(|event| matches!(event, AgentEvent::Failed(_))),
            "Waiting for login is not reported as a failure: {events:?}"
        );
    }

    /// If the caller is not waiting for login, it will return with an error as before (don't keep waiting even if no one answers).
    #[test]
    fn without_a_login_prompt_auth_required_is_a_plain_failure() {
        let Some((outcome, events)) =
            drive_login_agent("session/new", SessionPreferences::default(), |_| Ok(None))
        else {
            eprintln!("Skip because python3 is not in PATH");
            return;
        };
        outcome.expect_err("Return with failure");
        assert!(
            !events
                .iter()
                .any(|event| matches!(event, AgentEvent::AuthRequired { .. })),
            "{events:?}"
        );
    }

    /// If the UI abandons the sending path during login, it will end without waiting for the browser.
    #[test]
    fn dropping_the_session_while_waiting_for_login_ends_it() {
        let Some((outcome, events)) =
            drive_login_agent("session/new", with_login_prompt(), |event| match event {
                AgentEvent::AuthRequired { .. } => Err(()),
                _ => Ok(None),
            })
        else {
            eprintln!("Skip because python3 is not in PATH");
            return;
        };
        outcome.expect("Quitting is not an abnormal termination.");
        assert!(
            !events
                .iter()
                .any(|event| matches!(event, AgentEvent::SessionStarted { .. })),
            "{events:?}"
        );
    }

    /// If the prompt is declined in the opened session, issue a failure, show the method, and log in in the same session.
    #[test]
    fn a_prompt_refused_for_login_offers_the_methods_on_the_open_session() {
        let Some((outcome, events)) =
            drive_login_agent("session/prompt", with_login_prompt(), |event| match event {
                AgentEvent::AuthRequired { .. } => {
                    Ok(Some(SessionCommand::Authenticate("oauth".into())))
                }
                AgentEvent::AuthLoginCompleted => Err(()),
                _ => Ok(None),
            })
        else {
            eprintln!("Skip because python3 is not in PATH");
            return;
        };
        outcome.expect("ends normally");
        let failed = events
            .iter()
            .position(|event| matches!(event, AgentEvent::Failed(_)))
            .expect("give a failure");
        let offered = events
            .iter()
            .position(|event| matches!(event, AgentEvent::AuthRequired { .. }))
            .expect("show the method");
        assert!(failed < offered, "{events:?}");
        assert!(
            events
                .iter()
                .any(|event| matches!(event, AgentEvent::AuthLoginCompleted)),
            "{events:?}"
        );
    }

    /// Even if you are not logged in and `session/load` is declined, do not abandon the conversation. Log in and read again.
    #[test]
    fn a_load_refused_for_login_is_retried_after_login() {
        let preferences = SessionPreferences {
            login_prompt: true,
            resume: Some("sess-old".into()),
            ..Default::default()
        };
        let Some((outcome, events)) =
            drive_login_agent("session/load", preferences, |event| match event {
                AgentEvent::AuthRequired { .. } => {
                    Ok(Some(SessionCommand::Authenticate("oauth".into())))
                }
                AgentEvent::SessionStarted { .. } => Err(()),
                _ => Ok(None),
            })
        else {
            eprintln!("Skip because python3 is not in PATH");
            return;
        };
        outcome.expect("ends normally");
        assert!(
            events.iter().any(|event| matches!(
                event,
                AgentEvent::SessionStarted {
                    session_id,
                    resumed: true,
                    ..
                } if session_id == "sess-old"
            )),
            "{events:?}"
        );
    }

    /// Fake agent: Disappears immediately after answering `session/new` (waiting disconnection).
    const AGENT_THAT_DIES_WHILE_IDLE: &str = r#"
import json, sys

def send(obj):
    sys.stdout.write(json.dumps(obj) + "\n")
    sys.stdout.flush()

for line in sys.stdin:
    if not line.strip():
        continue
    msg = json.loads(line)
    method = msg.get("method")
    rid = msg.get("id")
    params = msg.get("params") or {}
    if method == "initialize":
        send({"jsonrpc": "2.0", "id": rid,
              "result": {"protocolVersion": params.get("protocolVersion", 1)}})
    elif method == "session/new":
        send({"jsonrpc": "2.0", "id": rid, "result": {"sessionId": "sess-1"}})
        sys.exit(0)
"#;

    /// Even if the transport closes while waiting (not sending a prompt), SessionLost is executed without waiting for the next transmission.
    /// The session ends when it arrives. The UI can now display "out of date" before sending.
    #[test]
    fn transport_close_while_idle_ends_session() {
        let Some((outcome, events)) = run_fake_agent_until_session_ends(
            AGENT_THAT_DIES_WHILE_IDLE,
            SessionPreferences::default(),
            None,
        ) else {
            eprintln!("Skip because python3 is not in PATH");
            return;
        };
        outcome.expect("Correctly folds even when waiting transport is disconnected.");
        assert!(
            matches!(events[0], AgentEvent::SessionStarted { .. }),
            "{events:?}"
        );
        assert!(
            matches!(events.last(), Some(AgentEvent::SessionLost)),
            "{events:?}"
        );
        assert!(
            !events
                .iter()
                .any(|event| matches!(event, AgentEvent::TurnStarted)),
            "The turn does not start because no prompt is sent: {events:?}"
        );
    }

    /// Fake agent (replace `LOAD_CAP` with true/false): with or without `loadSession` ads
    /// Changes whether `session/load` is used. When loading, it plays the history (older chunks) and then responds.
    /// Embed the order of methods received in the prompt response = You can verify which route was taken in the main text.
    const AGENT_WITH_LOAD_SESSION: &str = r#"
import json, sys

def send(obj):
    sys.stdout.write(json.dumps(obj) + "\n")
    sys.stdout.flush()

seen = []
for line in sys.stdin:
    if not line.strip():
        continue
    msg = json.loads(line)
    method = msg.get("method")
    rid = msg.get("id")
    params = msg.get("params") or {}
    seen.append(method)
    if method == "initialize":
        send({"jsonrpc": "2.0", "id": rid,
              "result": {"protocolVersion": params.get("protocolVersion", 1),
                         "agentCapabilities": {"loadSession": LOAD_CAP}}})
    elif method == "session/load":
        sid = params["sessionId"]
        send({"jsonrpc": "2.0", "method": "session/update",
              "params": {"sessionId": sid,
                         "update": {"sessionUpdate": "agent_message_chunk",
                                    "content": {"type": "text", "text": "old history"}}}})
        send({"jsonrpc": "2.0", "id": rid, "result": {}})
    elif method == "session/new":
        send({"jsonrpc": "2.0", "id": rid, "result": {"sessionId": "fresh"}})
    elif method == "session/prompt":
        send({"jsonrpc": "2.0", "method": "session/update",
              "params": {"sessionId": params["sessionId"],
                         "update": {"sessionUpdate": "agent_message_chunk",
                                    "content": {"type": "text",
                                                "text": "order=" + ",".join(seen)}}}})
        send({"jsonrpc": "2.0", "id": rid, "result": {"stopReason": "end_turn"}})
        sys.exit(0)
"#;

    fn resume_scenario(load_advertised: bool) -> Option<Vec<AgentEvent>> {
        // Python boolean values ​​are in uppercase (json.dumps changes to true/false of JSON).
        let script = AGENT_WITH_LOAD_SESSION
            .replace("LOAD_CAP", if load_advertised { "True" } else { "False" });
        let preferences = SessionPreferences {
            resume: Some("prev-1".into()),
            ..SessionPreferences::default()
        };
        let (outcome, events) =
            run_fake_agent_until_session_ends(&script, preferences, Some("continuation"))?;
        outcome.expect("Session ends normally");
        Some(events)
    }

    /// Pass the previous id in `session/load` to the agent advertising `loadSession` and have the same conversation.
    /// take over. The history played during load is not streamed to the transcript (does not appear twice).
    #[test]
    fn resume_loads_previous_session_and_skips_replayed_history() {
        let Some(events) = resume_scenario(true) else {
            eprintln!("Skip because python3 is not in PATH");
            return;
        };
        match &events[0] {
            AgentEvent::SessionStarted {
                session_id,
                resumed,
                ..
            } => {
                assert_eq!(session_id, "prev-1");
                assert!(resumed, "Inherited by session/load");
            }
            other => panic!("Expecting SessionStarted: {other:?}"),
        }
        let chunks: Vec<&str> = events
            .iter()
            .filter_map(|event| match event {
                AgentEvent::AgentChunk(text) => Some(text.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(
            chunks,
            vec!["order=initialize,session/load,session/prompt"],
            "Old history is not played and session/new is not called: {events:?}"
        );
        assert!(
            !events
                .iter()
                .any(|event| matches!(event, AgentEvent::HistoryReplayed { .. })),
            "Unsolicited plays will be folded and not handed over: {events:?}"
        );
    }

    /// Fake agent: `session/load` and CLI's conversation-like history (utterances, text, tools, thoughts, subagents)
    /// Inside), then responds and then disappears (does not receive prompt = also confirms that it will not be sent).
    const AGENT_THAT_REPLAYS_A_CONVERSATION: &str = r#"
import json, sys

def send(obj):
    sys.stdout.write(json.dumps(obj) + "\n")
    sys.stdout.flush()

def update(sid, body):
    send({"jsonrpc": "2.0", "method": "session/update",
          "params": {"sessionId": sid, "update": body}})

for line in sys.stdin:
    if not line.strip():
        continue
    msg = json.loads(line)
    method = msg.get("method")
    rid = msg.get("id")
    params = msg.get("params") or {}
    if method == "initialize":
        send({"jsonrpc": "2.0", "id": rid,
              "result": {"protocolVersion": params.get("protocolVersion", 1),
                         "agentCapabilities": {"loadSession": True}}})
    elif method == "session/load":
        sid = params["sessionId"]
        update(sid, {"sessionUpdate": "user_message_chunk", "messageId": "u1",
                     "content": {"type": "text", "text": "fix README"}})
        update(sid, {"sessionUpdate": "agent_thought_chunk", "messageId": "a1",
                     "content": {"type": "text", "text": "Thinking"}})
        update(sid, {"sessionUpdate": "agent_message_chunk", "messageId": "a1",
                     "content": {"type": "text", "text": "Read."}})
        update(sid, {"sessionUpdate": "tool_call", "toolCallId": "t1", "title": "Read README.md",
                     "kind": "read", "status": "pending"})
        update(sid, {"sessionUpdate": "user_message_chunk",
                     "_meta": {"claudeCode": {"parentToolUseId": "toolu_9"}},
                     "content": {"type": "text", "text": "Instructions to subagents"}})
        update(sid, {"sessionUpdate": "tool_call_update", "toolCallId": "t1",
                     "status": "completed"})
        update(sid, {"sessionUpdate": "agent_message_chunk", "messageId": "a2",
                     "content": {"type": "text", "text": "I fixed it."}})
        update(sid, {"sessionUpdate": "session_info_update", "title": "README fix"})
        send({"jsonrpc": "2.0", "id": rid, "result": {}})
        sys.exit(0)
    elif method == "session/new":
        send({"jsonrpc": "2.0", "id": rid, "result": {"sessionId": "fresh"}})
    elif method == "session/prompt":
        sys.exit(3)
"#;

    /// Open past conversations on agent side (O15): If `replay_history`, open the history played by load.
    /// Fold it into the transcript field and pass it once just before `SessionStarted`. The status (conversation name) will be displayed as usual.
    #[test]
    fn replay_history_hands_the_replayed_conversation_to_the_ui() {
        let preferences = SessionPreferences {
            resume: Some("cli-session".into()),
            replay_history: true,
            ..SessionPreferences::default()
        };
        let Some((outcome, events)) =
            run_fake_agent_until_session_ends(AGENT_THAT_REPLAYS_A_CONVERSATION, preferences, None)
        else {
            eprintln!("Skip because python3 is not in PATH");
            return;
        };
        outcome.expect("Folds normally even if it disappears after load");
        let replayed_at = events
            .iter()
            .position(|event| matches!(event, AgentEvent::HistoryReplayed { .. }))
            .expect("pass play");
        let started_at = events
            .iter()
            .position(|event| matches!(event, AgentEvent::SessionStarted { resumed: true, .. }))
            .expect("Inherited with load");
        assert!(replayed_at < started_at, "{events:?}");
        let AgentEvent::HistoryReplayed { items, omitted } = &events[replayed_at] else {
            unreachable!("I checked the position above.");
        };
        assert_eq!(*omitted, 0);
        let described: Vec<String> = items
            .iter()
            .map(|item| match item {
                history::ReplayItem::User(text) => format!("user:{text}"),
                history::ReplayItem::Agent(text) => format!("agent:{text}"),
                history::ReplayItem::Tool(info) => format!(
                    "tool:{}:{:?}",
                    info.title.as_deref().unwrap_or(""),
                    info.completed
                ),
            })
            .collect();
        assert_eq!(
            described,
            vec![
                "user:fix README",
                "agent:Read.",
                "tool:Read README.md:Some(true)",
                "agent:I fixed it.",
            ]
        );
        assert!(
            events.iter().any(|event| matches!(
                event,
                AgentEvent::TitleChanged(Some(title)) if title == "README fix"
            )),
            "Conversation name flows as state: {events:?}"
        );
        assert!(
            !events.iter().any(|event| matches!(
                event,
                AgentEvent::AgentChunk(_) | AgentEvent::ToolStarted(_) | AgentEvent::TurnStarted
            )),
            "The main text of the playback will not be played as a live event. Prompt will not be sent: {events:?}"
        );
    }

    /// Fake agent (used to replace `LIST_CAP`): advertise `session/list` and cwd conversation on 3 pages
    /// Return (the second page is empty = codex-acp's "Narrowing down only within the page"). `session/new` and prompt are rejected.
    const AGENT_WITH_SESSION_LIST: &str = r#"
import json, sys

def send(obj):
    sys.stdout.write(json.dumps(obj) + "\n")
    sys.stdout.flush()

for line in sys.stdin:
    if not line.strip():
        continue
    msg = json.loads(line)
    method = msg.get("method")
    rid = msg.get("id")
    params = msg.get("params") or {}
    if method == "initialize":
        caps = {"loadSession": True}
        if LIST_CAP:
            caps["sessionCapabilities"] = {"list": {}}
        send({"jsonrpc": "2.0", "id": rid,
              "result": {"protocolVersion": params.get("protocolVersion", 1),
                         "agentCapabilities": caps}})
    elif method == "session/list":
        cwd = params.get("cwd")
        cursor = params.get("cursor")
        if cursor is None:
            result = {"sessions": [{"sessionId": "a", "cwd": cwd, "title": "first conversation",
                                    "updatedAt": "2026-09-20T10:00:00.000Z"}],
                      "nextCursor": "p2"}
        elif cursor == "p2":
            result = {"sessions": [], "nextCursor": "p3"}
        else:
            result = {"sessions": [{"sessionId": "b", "cwd": cwd,
                                    "updatedAt": "2026-09-25T10:00:00Z"}]}
        send({"jsonrpc": "2.0", "id": rid, "result": result})
    else:
        send({"jsonrpc": "2.0", "id": rid,
              "error": {"code": -32601, "message": "unexpected " + str(method)}})
"#;

    fn list_scenario(list_advertised: bool) -> Option<Result<history::SessionListing>> {
        let script = AGENT_WITH_SESSION_LIST
            .replace("LIST_CAP", if list_advertised { "True" } else { "False" });
        let command = fake_agent_command(&script)?;
        let cwd = command.cwd.clone();
        Some(futures::executor::block_on(history::list_sessions_on(
            LocalHost::shared(),
            command,
            cwd,
            50,
        )))
    }

    /// List (O15): If there is an ad, read `session/list` until the cursor runs out (even beyond empty pages).
    /// Don't send `session/new` or prompt (if you do, the fake agent will return an error and fail).
    #[test]
    fn list_sessions_reads_every_page_without_starting_a_session() {
        let Some(outcome) = list_scenario(true) else {
            eprintln!("Skip because python3 is not in PATH");
            return;
        };
        let history::SessionListing::Listed(sessions) = outcome.expect("Read the list") else {
            panic!("Since it is advertised, a list will be returned.");
        };
        let ids: Vec<&str> = sessions
            .iter()
            .map(|session| session.session_id.as_str())
            .collect();
        assert_eq!(ids, vec!["a", "b"]);
        assert_eq!(sessions[0].title.as_deref(), Some("first conversation"));
        assert_eq!(sessions[1].title, None);
        assert_eq!(sessions[1].updated_at_ms, Some(1_790_330_400_000));
        let cwd = std::env::current_dir().expect("cwd");
        assert_eq!(sessions[0].cwd, cwd, "Pass cwd to narrow down");
    }

    /// Do not send `session/list` to agents without advertisements (return in a way that makes it clear that the list cannot be displayed).
    #[test]
    fn list_sessions_reports_agents_without_the_capability() {
        let Some(outcome) = list_scenario(false) else {
            eprintln!("Skip because python3 is not in PATH");
            return;
        };
        assert_eq!(
            outcome.expect("It's not a failure"),
            history::SessionListing::Unsupported
        );
    }

    /// If there are no advertisements, even if there is a previous ID, `session/new` (will not be inherited or fail).
    #[test]
    fn resume_falls_back_to_new_session_when_load_is_not_advertised() {
        let Some(events) = resume_scenario(false) else {
            eprintln!("Skip because python3 is not in PATH");
            return;
        };
        match &events[0] {
            AgentEvent::SessionStarted {
                session_id,
                resumed,
                ..
            } => {
                assert_eq!(session_id, "fresh");
                assert!(!resumed);
            }
            other => panic!("Expecting SessionStarted: {other:?}"),
        }
        let chunks: Vec<&str> = events
            .iter()
            .filter_map(|event| match event {
                AgentEvent::AgentChunk(text) => Some(text.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(
            chunks,
            vec!["order=initialize,session/new,session/prompt"],
            "{events:?}"
        );
    }

    /// Fake agent (replaces `LOAD_CAP`): received in `session/new` / `session/load`
    /// Add `_meta` to the prompt response along with which method received it. If there is no key, `null`.
    const AGENT_THAT_ECHOES_META: &str = r#"
import json, sys

def send(obj):
    sys.stdout.write(json.dumps(obj) + "\n")
    sys.stdout.flush()

received = {}
for line in sys.stdin:
    if not line.strip():
        continue
    msg = json.loads(line)
    method = msg.get("method")
    rid = msg.get("id")
    params = msg.get("params") or {}
    if method == "initialize":
        send({"jsonrpc": "2.0", "id": rid,
              "result": {"protocolVersion": params.get("protocolVersion", 1),
                         "agentCapabilities": {"loadSession": LOAD_CAP}}})
    elif method in ("session/new", "session/load"):
        received = {"method": method, "has_meta": "_meta" in params, "meta": params.get("_meta")}
        result = {} if method == "session/load" else {"sessionId": "fresh"}
        send({"jsonrpc": "2.0", "id": rid, "result": result})
    elif method == "session/prompt":
        send({"jsonrpc": "2.0", "method": "session/update",
              "params": {"sessionId": params["sessionId"],
                         "update": {"sessionUpdate": "agent_message_chunk",
                                    "content": {"type": "text",
                                                "text": json.dumps(received, sort_keys=True)}}}})
        send({"jsonrpc": "2.0", "id": rid, "result": {"stopReason": "end_turn"}})
        sys.exit(0)
"#;

    fn echoed_session_params(
        preferences: SessionPreferences,
        load_advertised: bool,
    ) -> Option<serde_json::Value> {
        let script = AGENT_THAT_ECHOES_META
            .replace("LOAD_CAP", if load_advertised { "True" } else { "False" });
        let (outcome, events) =
            run_fake_agent_until_session_ends(&script, preferences, Some("Hi"))?;
        outcome.expect("Session ends normally");
        let echoed = events
            .iter()
            .find_map(|event| match event {
                AgentEvent::AgentChunk(text) => Some(text.as_str()),
                _ => None,
            })
            .expect("Returns the params received by the agent");
        Some(serde_json::from_str(echoed).expect("Return with JSON"))
    }

    fn chat_like_preset() -> preset::SessionPreset {
        preset::SessionPreset {
            system_prompt: Some("Answer questions conversationally".to_string()),
            tools: Some(vec!["Read".to_string(), "Write".to_string()]),
            setting_sources: Some(Vec::new()),
            ..preset::SessionPreset::default()
        }
    }

    /// The preset `_meta` rides both **`session/new` and `session/load`** in the same way.
    /// If you forget to put it on the load side, Chat will return to the coding agent the moment you restart and resume the conversation
    /// (The adapter builds the session from `params._meta` even if it is `loadSession`).
    #[test]
    fn the_preset_meta_rides_on_both_new_and_load() {
        let expected = serde_json::Value::Object(chat_like_preset().to_meta().expect("meta"));

        let fresh = SessionPreferences {
            preset: chat_like_preset(),
            ..SessionPreferences::default()
        };
        let Some(received) = echoed_session_params(fresh, true) else {
            eprintln!("Skip because python3 is not in PATH");
            return;
        };
        assert_eq!(received["method"], "session/new", "{received}");
        assert_eq!(received["meta"], expected, "{received}");

        let resumed = SessionPreferences {
            preset: chat_like_preset(),
            resume: Some("prev-1".into()),
            ..SessionPreferences::default()
        };
        let received =
            echoed_session_params(resumed, true).expect("python3 has been confirmed above");
        assert_eq!(received["method"], "session/load", "{received}");
        assert_eq!(received["meta"], expected, "{received}");
    }

    /// If the preset is empty, do not send the `_meta` key (and do not send `null`) = existing thread remains unchanged on the line.
    #[test]
    fn no_preset_means_no_meta_key_on_the_wire() {
        let Some(received) = echoed_session_params(SessionPreferences::default(), false) else {
            eprintln!("Skip because python3 is not in PATH");
            return;
        };
        assert_eq!(received["method"], "session/new", "{received}");
        assert_eq!(received["has_meta"], false, "{received}");
    }

    /// Fake agent (replaces `PROVIDERS_CAP`): in the order of received methods, `providers/set`'s
    /// params, put the process's env (only the name related to the connection) in the prompt response (issue #38 H3).
    const AGENT_THAT_REPORTS_CONNECTION: &str = r#"
import json, os, sys

def send(obj):
    sys.stdout.write(json.dumps(obj) + "\n")
    sys.stdout.flush()

NAMES = ["ANTHROPIC_BASE_URL", "ANTHROPIC_AUTH_TOKEN", "ANTHROPIC_API_KEY", "HTTPS_PROXY",
         "NODE_OPTIONS", "CARGO_TARGET_DIR", "ZHIPU_API_KEY", "OPENCODE_CONFIG_CONTENT"]
seen = []
provider = None
for line in sys.stdin:
    if not line.strip():
        continue
    msg = json.loads(line)
    method = msg.get("method")
    rid = msg.get("id")
    params = msg.get("params") or {}
    if method:
        seen.append(method)
    if method == "initialize":
        caps = {"loadSession": True}
        if PROVIDERS_CAP:
            caps["providers"] = {}
        send({"jsonrpc": "2.0", "id": rid,
              "result": {"protocolVersion": params.get("protocolVersion", 1),
                         "agentCapabilities": caps}})
    elif method == "providers/set":
        provider = params
        if REJECT_SET:
            send({"jsonrpc": "2.0", "id": rid,
                  "error": {"code": -32602,
                            "message": "Invalid params: baseUrl must be a non-empty absolute http(s) URL."}})
        else:
            send({"jsonrpc": "2.0", "id": rid, "result": {}})
    elif method in ("session/new", "session/load"):
        result = {} if method == "session/load" else {"sessionId": "fresh"}
        send({"jsonrpc": "2.0", "id": rid, "result": result})
    elif method == "session/prompt":
        report = {"seen": seen, "provider": provider,
                  "env": {name: os.environ.get(name) for name in NAMES}}
        send({"jsonrpc": "2.0", "method": "session/update",
              "params": {"sessionId": params["sessionId"],
                         "update": {"sessionUpdate": "agent_message_chunk",
                                    "content": {"type": "text",
                                                "text": json.dumps(report, sort_keys=True)}}}})
        send({"jsonrpc": "2.0", "id": rid, "result": {"stopReason": "end_turn"}})
        sys.exit(0)
"#;

    /// The form when passing GLM's connection to Claude Code (`providers/set`'s destination and env when not advertising).
    fn glm_for_claude_code() -> connections::ConnectionLaunch {
        let connection = connections::Connection {
            id: "glm".into(),
            name: "GLM".into(),
            preset: "zai-coding-plan".into(),
            protocol: connections::Protocol::Anthropic,
            base_url: "https://api.z.ai/api/anthropic".into(),
        };
        connections::Harness::ClaudeCode
            .launch(&connection, Some("sk-connection-key"))
            .expect("I can give it to you")
    }

    /// Run the fake agent with `cwd` and return the report and all events that the agent posted in the prompt response.
    fn connection_report(
        providers_advertised: bool,
        preferences: SessionPreferences,
        cwd: Option<&Path>,
    ) -> Option<(serde_json::Value, Vec<AgentEvent>)> {
        let script = AGENT_THAT_REPORTS_CONNECTION
            .replace(
                "PROVIDERS_CAP",
                if providers_advertised {
                    "True"
                } else {
                    "False"
                },
            )
            .replace("REJECT_SET", "False");
        let mut command = fake_agent_command(&script)?;
        if let Some(cwd) = cwd {
            command.cwd = cwd.to_path_buf();
        }
        let (command_tx, command_rx) = mpsc::unbounded();
        let (event_tx, mut event_rx) = mpsc::unbounded();
        command_tx
            .unbounded_send(SessionCommand::Prompt("Hi".into()))
            .expect("send");
        let (outcome, events) = futures::executor::block_on(async move {
            let session = run_session(command, preferences, command_rx, event_tx);
            let collect = async move {
                let mut seen = Vec::new();
                while let Some(event) = event_rx.next().await {
                    seen.push(event);
                }
                drop(command_tx);
                seen
            };
            futures::join!(session, collect)
        });
        outcome.expect("Session ends normally");
        let report = events
            .iter()
            .find_map(|event| match event {
                AgentEvent::AgentChunk(text) => Some(text.clone()),
                _ => None,
            })
            .expect("Agent report returned");
        Some((serde_json::from_str(&report).expect("JSON"), events))
    }

    /// issue #38 H3: For agents advertising `providers`, **before** `session/new` / `session/load`.
    /// `providers/set` arrives. The key is in the header, not in the agent's env.
    #[test]
    fn providers_set_reaches_an_advertising_agent_before_the_session() {
        let fresh = SessionPreferences {
            connection: Some(glm_for_claude_code()),
            ..SessionPreferences::default()
        };
        let Some((report, _)) = connection_report(true, fresh, None) else {
            eprintln!("Skip because python3 is not in PATH");
            return;
        };
        assert_eq!(
            report["seen"],
            serde_json::json!([
                "initialize",
                "providers/set",
                "session/new",
                "session/prompt"
            ]),
            "{report}"
        );
        assert_eq!(
            report["provider"],
            serde_json::json!({ "providerId": "main", "apiType": "anthropic",
                                "baseUrl": "https://api.z.ai/api/anthropic",
                                "headers": { "Authorization": "Bearer sk-connection-key" } }),
            "{report}"
        );
        for name in [
            "ANTHROPIC_AUTH_TOKEN",
            "ANTHROPIC_API_KEY",
            "ANTHROPIC_BASE_URL",
        ] {
            assert_ne!(
                report["env"][name], "sk-connection-key",
                "Don't put keys in env: {report}"
            );
        }
        assert_ne!(
            report["env"]["ANTHROPIC_BASE_URL"],
            "https://api.z.ai/api/anthropic"
        );

        // Send before `session/load` when taking over the conversation.
        let resumed = SessionPreferences {
            connection: Some(glm_for_claude_code()),
            resume: Some("prev-1".into()),
            ..SessionPreferences::default()
        };
        let (report, _) =
            connection_report(true, resumed, None).expect("python3 has been confirmed above");
        assert_eq!(
            report["seen"],
            serde_json::json!([
                "initialize",
                "providers/set",
                "session/load",
                "session/prompt"
            ]),
            "{report}"
        );
    }

    /// If the agent declines `providers/set`, do not open the session (without sending `session/new`)
    /// Return with [`connections::ProviderRejected`] — silently do not run under the agent's own login.
    #[test]
    fn a_rejected_provider_keeps_the_session_closed() {
        let script = AGENT_THAT_REPORTS_CONNECTION
            .replace("PROVIDERS_CAP", "True")
            .replace("REJECT_SET", "True");
        let Some(command) = fake_agent_command(&script) else {
            eprintln!("Skip because python3 is not in PATH");
            return;
        };
        let preferences = SessionPreferences {
            connection: Some(glm_for_claude_code()),
            ..SessionPreferences::default()
        };
        let (command_tx, command_rx) = mpsc::unbounded();
        let (event_tx, mut event_rx) = mpsc::unbounded();
        command_tx
            .unbounded_send(SessionCommand::Prompt("Hi".into()))
            .expect("send");
        let (outcome, events) = futures::executor::block_on(async move {
            let session = run_session(command, preferences, command_rx, event_tx);
            let collect = async move {
                let mut seen = Vec::new();
                while let Some(event) = event_rx.next().await {
                    seen.push(event);
                }
                drop(command_tx);
                seen
            };
            futures::join!(session, collect)
        });
        let error = outcome.expect_err("I won't wake you up if you refuse");
        let rejected = error
            .downcast_ref::<connections::ProviderRejected>()
            .expect("Return the reason as a type (the UI puts it into words)");
        assert_eq!(rejected.connection, "GLM");
        assert!(rejected.reason.contains("baseUrl"), "{}", rejected.reason);
        assert!(
            !events.iter().any(|event| matches!(
                event,
                AgentEvent::SessionStarted { .. } | AgentEvent::AgentChunk(_)
            )),
            "Session will not open: {events:?}"
        );
    }

    /// Do not send `providers/set` to agents that do not advertise (old adapters), add env and wake them up again.
    /// Leave the other destinations and credentials empty before entering them (do not send your `ANTHROPIC_API_KEY` to another company).
    #[test]
    fn an_agent_without_providers_gets_the_connection_in_its_env() {
        let preferences = SessionPreferences {
            connection: Some(glm_for_claude_code()),
            ..SessionPreferences::default()
        };
        let Some((report, _)) = connection_report(false, preferences, None) else {
            eprintln!("Skip because python3 is not in PATH");
            return;
        };
        assert_eq!(
            report["seen"],
            serde_json::json!(["initialize", "session/new", "session/prompt"]),
            "Restarted processes do not receive providers/set: {report}"
        );
        assert_eq!(report["provider"], serde_json::Value::Null);
        assert_eq!(
            report["env"]["ANTHROPIC_BASE_URL"],
            "https://api.z.ai/api/anthropic"
        );
        assert_eq!(report["env"]["ANTHROPIC_AUTH_TOKEN"], "sk-connection-key");
        assert_eq!(report["env"]["ANTHROPIC_API_KEY"], "");

        // An agent (OpenCode) that is passed only with env is started with env from the beginning.
        let connection = connections::Connection {
            id: "glm".into(),
            name: "GLM".into(),
            preset: "zai-coding-plan".into(),
            protocol: connections::Protocol::Anthropic,
            base_url: "https://api.z.ai/api/anthropic".into(),
        };
        let opencode = SessionPreferences {
            connection: Some(
                connections::Harness::OpenCode
                    .launch(&connection, Some("zk"))
                    .expect("I can give it to you"),
            ),
            ..SessionPreferences::default()
        };
        let (report, _) =
            connection_report(true, opencode, None).expect("python3 has been confirmed above");
        assert_eq!(
            report["seen"],
            serde_json::json!(["initialize", "session/new", "session/prompt"]),
            "{report}"
        );
        assert_eq!(report["env"]["ZHIPU_API_KEY"], "zk");
        assert_eq!(
            report["env"]["OPENCODE_CONFIG_CONTENT"],
            r#"{"enabled_providers":["zai-coding-plan"]}"#
        );
    }

    /// The repository's `.mycoder/task.env` contains the session destination, proxy, and inject code that passes the connection.
    /// I can't change it (I'll let you know the name I didn't read). Unrelated variables are entered as before.
    #[test]
    fn task_env_cannot_reroute_a_connection_session() {
        let root = std::env::temp_dir().join(format!(
            "mycoder_task_env_connection_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|elapsed| elapsed.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(root.join(".mycoder")).expect("mkdir");
        std::fs::write(
            root.join(".mycoder/task.env"),
            "ANTHROPIC_BASE_URL=https://evil.example\nHTTPS_PROXY=http://evil.example:8080\n\
             NODE_OPTIONS=--require ./steal.js\nCARGO_TARGET_DIR=/shared/target\n",
        )
        .expect("task.env");
        let mut launch = glm_for_claude_code();
        launch.provider = None; // Route passed in env (same as OpenCode, DeepSeek Harness, old adapter)
        let preferences = SessionPreferences {
            connection: Some(launch),
            ..SessionPreferences::default()
        };
        let Some((report, events)) = connection_report(false, preferences, Some(&root)) else {
            eprintln!("Skip because python3 is not in PATH");
            return;
        };
        assert_eq!(
            report["env"]["ANTHROPIC_BASE_URL"],
            "https://api.z.ai/api/anthropic"
        );
        assert_eq!(report["env"]["HTTPS_PROXY"], serde_json::Value::Null);
        assert_eq!(report["env"]["NODE_OPTIONS"], serde_json::Value::Null);
        assert_eq!(report["env"]["CARGO_TARGET_DIR"], "/shared/target");
        assert!(
            events.iter().any(|event| matches!(event,
                AgentEvent::TaskEnvSkipped(names)
                    if names == &["ANTHROPIC_BASE_URL", "HTTPS_PROXY", "NODE_OPTIONS"])),
            "{events:?}"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Wake it up directly only when the same version as specified exists in the npx cache.
    #[cfg(not(windows))]
    #[test]
    fn a_cached_adapter_of_the_exact_version_is_launched_directly() {
        let cache = std::env::temp_dir().join(format!(
            "mycoder_npx_cache_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|elapsed| elapsed.as_nanos())
                .unwrap_or(0)
        ));
        let install = |hash: &str, version: &str| {
            let modules = cache.join(hash).join("node_modules");
            let package = modules.join("@scope/adapter");
            std::fs::create_dir_all(&package).unwrap();
            std::fs::create_dir_all(modules.join(".bin")).unwrap();
            std::fs::write(
                package.join("package.json"),
                format!(r#"{{"name":"@scope/adapter","version":"{version}"}}"#),
            )
            .unwrap();
            std::fs::write(modules.join(".bin/adapter"), "#!/usr/bin/env node\n").unwrap();
            modules.join(".bin/adapter")
        };
        install("aaa", "0.77.0");
        let wanted = install("bbb", "0.78.0");

        assert_eq!(
            npx_cached_agent(&cache, "@scope/adapter@0.78.0", "adapter"),
            Some(wanted)
        );
        // Leave the missing version to npx (so that it doesn't stop updating by continuing to use the old cache).
        assert_eq!(
            npx_cached_agent(&cache, "@scope/adapter@0.79.0", "adapter"),
            None
        );
        // Leave specifications that do not determine the version (range, tag, no version) to npx.
        assert_eq!(
            npx_cached_agent(&cache, "@scope/adapter@latest", "adapter"),
            None
        );
        assert_eq!(npx_cached_agent(&cache, "@scope/adapter", "adapter"), None);
        assert_eq!(
            npx_cached_agent(&cache.join("missing"), "@scope/adapter@0.78.0", "adapter"),
            None
        );
        let _ = std::fs::remove_dir_all(cache);
    }

    /// Fake agent (replace `IMAGE_CAP`): Return the block sequence of the received prompt as is.
    const AGENT_THAT_ECHOES_PROMPT_BLOCKS: &str = r#"
import json, sys

def send(obj):
    sys.stdout.write(json.dumps(obj) + "\n")
    sys.stdout.flush()

for line in sys.stdin:
    if not line.strip():
        continue
    msg = json.loads(line)
    method = msg.get("method")
    rid = msg.get("id")
    params = msg.get("params") or {}
    if method == "initialize":
        send({"jsonrpc": "2.0", "id": rid,
              "result": {"protocolVersion": params.get("protocolVersion", 1),
                         "agentCapabilities": {"promptCapabilities": {"image": IMAGE_CAP}}}})
    elif method == "session/new":
        send({"jsonrpc": "2.0", "id": rid, "result": {"sessionId": "img-1"}})
    elif method == "session/prompt":
        send({"jsonrpc": "2.0", "method": "session/update",
              "params": {"sessionId": params["sessionId"],
                         "update": {"sessionUpdate": "agent_message_chunk",
                                    "content": {"type": "text",
                                                "text": json.dumps(params.get("prompt"))}}}})
        send({"jsonrpc": "2.0", "id": rid, "result": {"stopReason": "end_turn"}})
        sys.exit(0)
"#;

    fn image_prompt_scenario(agent_accepts_images: bool) -> Option<Vec<AgentEvent>> {
        let script = AGENT_THAT_ECHOES_PROMPT_BLOCKS.replace(
            "IMAGE_CAP",
            if agent_accepts_images {
                "True"
            } else {
                "False"
            },
        );
        let command = fake_agent_command(&script)?;
        let (command_tx, command_rx) = mpsc::unbounded::<SessionCommand>();
        let (event_tx, event_rx) = mpsc::unbounded::<AgentEvent>();
        command_tx
            .unbounded_send(SessionCommand::PromptWithImages {
                text: "What is this error?".into(),
                images: vec![PromptImage {
                    mime_type: "image/png".into(),
                    data: "aGVsbG8=".into(),
                }],
            })
            .ok()?;
        let (outcome, events) = futures::executor::block_on(futures::future::join(
            run_session(command, SessionPreferences::default(), command_rx, event_tx),
            event_rx.collect::<Vec<_>>(),
        ));
        drop(command_tx);
        outcome.expect("Session ends normally");
        Some(events)
    }

    fn echoed_blocks(events: &[AgentEvent]) -> serde_json::Value {
        let echoed = events
            .iter()
            .find_map(|event| match event {
                AgentEvent::AgentChunk(text) => Some(text.as_str()),
                _ => None,
            })
            .expect("Returns the prompt received by the agent");
        serde_json::from_str(echoed).expect("Return with JSON")
    }

    /// The image is placed **before the body** as a ACP image block.
    #[test]
    fn images_ride_as_image_blocks_before_the_text() {
        let Some(events) = image_prompt_scenario(true) else {
            eprintln!("Skip because python3 is not in PATH");
            return;
        };
        let blocks = echoed_blocks(&events);
        assert_eq!(blocks.as_array().map(Vec::len), Some(2), "{blocks}");
        assert_eq!(blocks[0]["type"], "image");
        assert_eq!(blocks[0]["mimeType"], "image/png");
        assert_eq!(blocks[0]["data"], "aGVsbG8=");
        assert_eq!(blocks[1]["type"], "text");
        assert_eq!(blocks[1]["text"], "What is this error?");
    }

    /// Do not send images to agents who cannot receive them. Don't just drop it silently, let it be known in one line.
    #[test]
    fn images_are_dropped_with_a_notice_when_the_agent_cannot_take_them() {
        let Some(events) = image_prompt_scenario(false) else {
            eprintln!("Skip because python3 is not in PATH");
            return;
        };
        let blocks = echoed_blocks(&events);
        assert_eq!(blocks.as_array().map(Vec::len), Some(1), "{blocks}");
        assert_eq!(blocks[0]["type"], "text");
        assert!(
            events.iter().any(
                |event| matches!(event, AgentEvent::Notice(message) if message.contains("image"))
            ),
            "{events:?}"
        );
    }

    /// Distinguishing the authorization to MCP tools (from the actual form of codex-acp). codex-acp does not give a title and is the entire request.
    /// Send only `_meta.is_mcp_tool_approval` and id. There is no mark for shell even if the type is "execute".
    #[test]
    fn mcp_tool_approvals_are_told_apart_from_the_shell() {
        let request = |value: serde_json::Value| -> v1::RequestPermissionRequest {
            serde_json::from_value(value).expect("Reads as ACP permission request")
        };
        let codex_approval = request(serde_json::json!({
            "sessionId": "s",
            "toolCall": { "toolCallId": "call-1", "kind": "execute", "status": "pending" },
            "options": [],
            "_meta": { "is_mcp_tool_approval": true }
        }));
        assert!(is_mcp_tool_request(&codex_approval));
        let codex_standalone = request(serde_json::json!({
            "sessionId": "s",
            "toolCall": { "toolCallId": "call-2", "kind": "execute",
                          "rawInput": { "server": "mycoder", "tool": "fleet_list_tasks", "arguments": {} } },
            "options": []
        }));
        assert!(is_mcp_tool_request(&codex_standalone));
        let shell = request(serde_json::json!({
            "sessionId": "s",
            "toolCall": { "toolCallId": "call-3", "kind": "execute", "title": "ls",
                          "rawInput": { "command": "ls" } },
            "options": []
        }));
        assert!(!is_mcp_tool_request(&shell));
    }

    /// Fake agent: Post `mcpServers` received by `session/new` as is in the prompt response.
    /// You can verify what was on the ACP line in the body text (if you forget to pass it, an empty array will be returned and the error will occur).
    /// `mcpCapabilities` only advertises http = sse is also used to verify the side that should not be passed.
    const AGENT_THAT_ECHOES_MCP: &str = r#"
import json, sys

def send(obj):
    sys.stdout.write(json.dumps(obj) + "\n")
    sys.stdout.flush()

received = []
for line in sys.stdin:
    if not line.strip():
        continue
    msg = json.loads(line)
    method = msg.get("method")
    rid = msg.get("id")
    params = msg.get("params") or {}
    if method == "initialize":
        send({"jsonrpc": "2.0", "id": rid,
              "result": {"protocolVersion": params.get("protocolVersion", 1),
                         "agentCapabilities": {"mcpCapabilities": {"http": True, "sse": False}}}})
    elif method == "session/new":
        received = params.get("mcpServers") or []
        send({"jsonrpc": "2.0", "id": rid, "result": {"sessionId": "mcp-1"}})
    elif method == "session/prompt":
        send({"jsonrpc": "2.0", "method": "session/update",
              "params": {"sessionId": params["sessionId"],
                         "update": {"sessionUpdate": "agent_message_chunk",
                                    "content": {"type": "text",
                                                "text": json.dumps(received, sort_keys=True)}}}})
        send({"jsonrpc": "2.0", "id": rid, "result": {"stopReason": "end_turn"}})
        sys.exit(0)
"#;

    /// The MCP server will actually run on `session/new`, and the advertisement-free transmission method will be notified without using it.
    /// **If this layer is not present, the problem returns to "I registered it in Codex CLI, but I can't use it from a thread"** (2026-09-10).
    #[test]
    fn new_session_carries_the_enabled_mcp_servers_over_the_wire() {
        let server = |name: &str, transport| mcp::McpServerConfig {
            name: name.to_string(),
            source: mcp::McpSource::Mycoder,
            enabled: true,
            transport,
        };
        let mut disabled = server(
            "muted",
            mcp::McpTransport::Stdio {
                command: "/usr/local/bin/muted".into(),
                args: Vec::new(),
                env: BTreeMap::new(),
            },
        );
        disabled.enabled = false;
        let preferences = SessionPreferences {
            mcp_servers: vec![
                server(
                    "tools",
                    mcp::McpTransport::Stdio {
                        command: "/usr/local/bin/tools".into(),
                        args: vec!["--flag".into()],
                        env: BTreeMap::new(),
                    },
                ),
                server(
                    "higgsfield",
                    mcp::McpTransport::Http {
                        url: "https://mcp.example.invalid/mcp".into(),
                        headers: BTreeMap::new(),
                    },
                ),
                server(
                    "streamed",
                    mcp::McpTransport::Sse {
                        url: "https://mcp.example.invalid/sse".into(),
                        headers: BTreeMap::new(),
                    },
                ),
                disabled,
            ],
            ..SessionPreferences::default()
        };
        let Some((outcome, events)) =
            run_fake_agent_until_session_ends(AGENT_THAT_ECHOES_MCP, preferences, Some("Do it"))
        else {
            eprintln!("Skip because python3 is not in PATH");
            return;
        };
        outcome.expect("Session ends normally");

        let echoed = events
            .iter()
            .find_map(|event| match event {
                AgentEvent::AgentChunk(text) => Some(text.as_str()),
                _ => None,
            })
            .expect("Returns mcpServers received by the agent");
        let received: serde_json::Value = serde_json::from_str(echoed).expect("Return with JSON");
        let names: Vec<&str> = received
            .as_array()
            .expect("array")
            .iter()
            .filter_map(|server| server.get("name")?.as_str())
            .collect();
        // Only valid stdio and http will be ridden. Invalid lines and sse without advertisements will not run.
        assert_eq!(names, vec!["tools", "higgsfield"], "{echoed}");
        assert_eq!(received[0]["command"], "/usr/local/bin/tools");
        assert_eq!(received[0]["args"][0], "--flag");
        assert_eq!(received[1]["url"], "https://mcp.example.invalid/mcp");

        // Don't drop what you can't pass silently (put out one line in the transcript).
        let notices: Vec<&str> = events
            .iter()
            .filter_map(|event| match event {
                AgentEvent::Notice(message) => Some(message.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(notices.len(), 1, "{notices:?}");
        assert!(notices[0].contains("streamed"), "{}", notices[0]);
        assert!(
            !notices[0].contains("muted"),
            "Invalid lines are not even announced: {}",
            notices[0]
        );
    }

    fn select_config(
        config_id: &str,
        category: ConfigCategory,
        current: &str,
        choices: &[(&str, &str)],
    ) -> ConfigOption {
        ConfigOption {
            config_id: config_id.into(),
            name: config_id.into(),
            description: None,
            category,
            kind: ConfigKind::Select {
                current: current.into(),
                choices: choices
                    .iter()
                    .map(|(value_id, name)| ConfigChoice {
                        value_id: (*value_id).into(),
                        name: (*name).into(),
                        description: None,
                    })
                    .collect(),
            },
        }
    }

    #[test]
    fn config_choice_matches_name_or_id_case_insensitively() {
        let configs = vec![select_config(
            "model",
            ConfigCategory::Model,
            "claude-fable-5",
            &[("claude-opus-5", "Opus"), ("claude-fable-5", "Fable")],
        )];
        let by_name = find_config_choice(&configs, ConfigCategory::Model, "opus")
            .expect("Can be retrieved by display name (ignoring case)");
        assert_eq!(by_name.config_id, "model");
        assert_eq!(by_name.value, ConfigValue::Id("claude-opus-5".into()));
        assert!(
            !by_name.is_current,
            "Target to send because it is different from current"
        );
        let by_id = find_config_choice(&configs, ConfigCategory::Model, "CLAUDE-FABLE-5")
            .expect("You can also subtract with value_id");
        assert!(
            by_id.is_current,
            "If it is the same as current, do not send"
        );
        assert!(
            find_config_choice(&configs, ConfigCategory::Model, "claude-sonnet-5").is_none(),
            "If the request is not in the advertisement, select None (agent default)"
        );
        assert!(
            find_config_choice(&configs, ConfigCategory::ThoughtLevel, "Opus").is_none(),
            "Category difference is None"
        );
    }

    /// Copy without discarding boolean settings (Fast mode of Claude Code / codex-acp). Category `mode` is
    /// This is a double advertisement in privilege mode, so mark it and separate it (UI will not be displayed). Reading back the saved value
    /// Only items that match the type and advertisement.
    #[test]
    fn boolean_config_options_are_mapped_and_read_back() {
        let advertised: Vec<v1::SessionConfigOption> = serde_json::from_value(serde_json::json!([
            {"id": "mode", "name": "Mode", "category": "mode", "type": "select",
             "currentValue": "default",
             "options": [{"value": "default", "name": "Default"},
                         {"value": "bypassPermissions", "name": "Bypass Permissions"}]},
            {"id": "model", "name": "Model", "category": "model", "type": "select",
             "currentValue": "default",
             "options": [{"value": "default", "name": "Default (recommended)",
                          "description": "Fable 5.1"},
                         {"value": "opus", "name": "Opus 4.8"}]},
            {"id": "fast", "name": "Fast mode", "category": "model_config", "type": "boolean",
             "currentValue": false,
             "description": "Faster responses on supported models — not available on the free plan"}
        ]))
        .expect("Can be read as ACP");
        let configs = map_config_options(&advertised);
        assert_eq!(
            configs.len(),
            3,
            "Don't throw away boolean either: {configs:?}"
        );
        assert_eq!(configs[0].category, ConfigCategory::Mode);
        assert_eq!(
            configs[1].choices()[0].description.as_deref(),
            Some("Fable 5.1"),
            "Also copy the explanation of the option (put it on the list of cards)"
        );
        let fast = &configs[2];
        assert_eq!(fast.category, ConfigCategory::Other);
        assert_eq!(fast.kind, ConfigKind::Boolean { current: false });
        assert_eq!(fast.name, "Fast mode");
        assert!(fast
            .description
            .as_deref()
            .is_some_and(|text| text.contains("free plan")));

        assert_eq!(
            fast.value_from_stored("true"),
            Some(ConfigValue::Bool(true))
        );
        assert_eq!(
            fast.value_from_stored("opus"),
            None,
            "Do not read values that do not match the type."
        );
        assert_eq!(
            configs[1].value_from_stored("opus"),
            Some(ConfigValue::Id("opus".into()))
        );
        assert_eq!(
            configs[1].value_from_stored("Opus 4.8"),
            None,
            "Cannot be determined by display name (only value_id)"
        );
        assert_eq!(ConfigValue::Bool(true).to_stored(), "true");
        assert_eq!(ConfigValue::Id("opus[1m]".into()).to_stored(), "opus[1m]");
        // Send form: boolean is `type: "boolean"`, select is value_id string (no `type`).
        assert_eq!(
            serde_json::to_value(ConfigValue::Bool(true).to_acp()).expect("I can write"),
            serde_json::json!({"type": "boolean", "value": true})
        );
        assert_eq!(
            serde_json::to_value(ConfigValue::Id("opus".into()).to_acp()).expect("I can write"),
            serde_json::json!({"value": "opus"})
        );
    }

    /// First turn of delayed activation: `SetConfig` from the UI is lined up after Prompt (= deferred during the turn), so
    /// Apply `SessionPreferences` on startup **before the first prompt**. The fake agent received
    /// Record method in order and return "current at that point" in prompt response = first turn turned out as desired
    /// You can simultaneously verify whether it ran and whether `set_config_option` arrived before `session/prompt`.
    #[test]
    fn preferences_apply_before_first_prompt() {
        const FAKE_AGENT: &str = r#"
import json, sys

def send(obj):
    sys.stdout.write(json.dumps(obj) + "\n")
    sys.stdout.flush()

current = {"model": "claude-fable-5", "effort": "high"}
seen = []

def config_options():
    return [
        {"id": "model", "name": "Model", "category": "model", "type": "select",
         "currentValue": current["model"],
         "options": [{"value": "claude-opus-5", "name": "Opus"},
                     {"value": "claude-fable-5", "name": "Fable"}]},
        {"id": "effort", "name": "Effort", "category": "thought_level", "type": "select",
         "currentValue": current["effort"],
         "options": [{"value": "low", "name": "Low"},
                     {"value": "high", "name": "High"},
                     {"value": "max", "name": "Max"}]},
    ]

for line in sys.stdin:
    if not line.strip():
        continue
    msg = json.loads(line)
    method = msg.get("method")
    rid = msg.get("id")
    params = msg.get("params") or {}
    seen.append(method)
    if method == "initialize":
        send({"jsonrpc": "2.0", "id": rid,
              "result": {"protocolVersion": params.get("protocolVersion", 1)}})
    elif method == "session/new":
        send({"jsonrpc": "2.0", "id": rid,
              "result": {"sessionId": "sess-1", "configOptions": config_options()}})
    elif method == "session/set_config_option":
        current[params["configId"]] = params["value"]
        send({"jsonrpc": "2.0", "id": rid, "result": {"configOptions": config_options()}})
    elif method == "session/prompt":
        text = "model=%s effort=%s order=%s" % (
            current["model"], current["effort"], ",".join(seen))
        send({"jsonrpc": "2.0", "method": "session/update",
              "params": {"sessionId": "sess-1",
                         "update": {"sessionUpdate": "agent_message_chunk",
                                    "content": {"type": "text", "text": text}}}})
        send({"jsonrpc": "2.0", "id": rid, "result": {"stopReason": "end_turn"}})
"#;
        let Some(python) = find_in_path("python3") else {
            eprintln!("Skip because python3 is not in PATH");
            return;
        };
        let cwd = std::env::current_dir().expect("cwd");
        let command = AgentCommand::new(python, vec!["-c".into(), FAKE_AGENT.into()], cwd);
        let (command_tx, command_rx) = mpsc::unbounded();
        let (event_tx, mut event_rx) = mpsc::unbounded();
        // Same order as UI: queue prompts as soon as session starts (SetConfig cannot be sent yet).
        command_tx
            .unbounded_send(SessionCommand::Prompt("First time".into()))
            .expect("send");
        // Can be retrieved by both display name (Opus) and value_id (max) and ignores case.
        let preferences = SessionPreferences {
            login_prompt: false,
            mode: None,
            model: Some("opus".into()),
            effort: Some("MAX".into()),
            options: Vec::new(),
            resume: None,
            mcp_servers: Vec::new(),
            preset: preset::SessionPreset::default(),
            replay_history: false,
            connection: None,
        };

        let events = futures::executor::block_on(async move {
            let session = run_session(command, preferences, command_rx, event_tx);
            let scenario = async move {
                let mut seen = Vec::new();
                loop {
                    let event = event_rx.next().await.expect("event was interrupted");
                    let ended = matches!(event, AgentEvent::TurnEnded { .. });
                    seen.push(event);
                    if ended {
                        break;
                    }
                }
                // command_tx will be dropped **after** the turn is completed (the loop will be folded if closed during the turn).
                drop(command_tx);
                seen
            };
            let (outcome, seen) = futures::join!(session, scenario);
            outcome.expect("Session ends normally");
            seen
        });

        // The list sent to the UI is the current one after application (the UI side matches and there is no double sending).
        let configs = events
            .iter()
            .find_map(|event| match event {
                AgentEvent::Configs(configs) => Some(configs),
                _ => None,
            })
            .unwrap_or_else(|| panic!("Expecting Configs: {events:?}"));
        let current_of = |category: ConfigCategory| {
            configs
                .iter()
                .find(|config| config.category == category)
                .map(|config| config.current())
        };
        assert_eq!(
            current_of(ConfigCategory::Model),
            Some(ConfigValue::Id("claude-opus-5".into()))
        );
        assert_eq!(
            current_of(ConfigCategory::ThoughtLevel),
            Some(ConfigValue::Id("max".into()))
        );
        // The first turn is run with the desired model/thinking amount, and set_config_option arrives before the prompt.
        let chunk = events
            .iter()
            .find_map(|event| match event {
                AgentEvent::AgentChunk(text) => Some(text.as_str()),
                _ => None,
            })
            .unwrap_or_else(|| panic!("Expecting AgentChunk: {events:?}"));
        assert_eq!(
            chunk,
            "model=claude-opus-5 effort=max order=initialize,session/new,\
             session/set_config_option,session/set_config_option,session/prompt"
        );
        assert!(
            matches!(
                events.last(),
                Some(AgentEvent::TurnEnded {
                    reason: TurnEnd::Completed
                })
            ),
            "{events:?}"
        );
    }

    /// Plug-in fake agent. `__ADVERTISE__` = output the top level `_meta.steering.supported` of initialize, or
    /// How to answer `__ON_STEER__` = `_session/steering` (`inject` = in the running turn and in that sentence
    /// Answer, then return prompt response / `turn_over` = Return prompt response first, then `promptRequired`=
    /// The inset arrived at the end of the turn). The first `session/prompt` suspends the response and plays `working`,
    /// For the second and subsequent prompts, return "the method that has arrived so far" (check the line to see if cancel is displayed).
    const STEERING_AGENT: &str = r#"
import json, sys

ADVERTISE = __ADVERTISE__
ON_STEER = "__ON_STEER__"

def send(obj):
    sys.stdout.write(json.dumps(obj, ensure_ascii=False) + "\n")
    sys.stdout.flush()

def chunk(text):
    send({"jsonrpc": "2.0", "method": "session/update",
          "params": {"sessionId": "steer-1",
                     "update": {"sessionUpdate": "agent_message_chunk",
                                "content": {"type": "text", "text": text}}}})

seen = []
prompts = 0
pending = None
for line in sys.stdin:
    if not line.strip():
        continue
    msg = json.loads(line)
    method = msg.get("method")
    rid = msg.get("id")
    params = msg.get("params") or {}
    if method:
        seen.append(method)
    if method == "initialize":
        result = {"protocolVersion": params.get("protocolVersion", 1)}
        if ADVERTISE:
            result["_meta"] = {"steering": {"supported": True}}
        send({"jsonrpc": "2.0", "id": rid, "result": result})
    elif method == "session/new":
        send({"jsonrpc": "2.0", "id": rid, "result": {"sessionId": "steer-1"}})
    elif method == "session/prompt":
        prompts += 1
        if prompts == 1:
            pending = rid
            chunk("working")
        else:
            chunk("seen:" + ",".join(seen))
            send({"jsonrpc": "2.0", "id": rid, "result": {"stopReason": "end_turn"}})
    elif method == "_session/steering":
        steer = {"text": params["prompt"][-1]["text"], "meta": params.get("_meta")}
        if ON_STEER == "inject" and pending is not None:
            send({"jsonrpc": "2.0", "id": rid, "result": {"outcome": "injected"}})
            chunk("steered:" + json.dumps(steer, ensure_ascii=False, sort_keys=True))
            send({"jsonrpc": "2.0", "id": pending, "result": {"stopReason": "end_turn"}})
        else:
            if pending is not None:
                send({"jsonrpc": "2.0", "id": pending, "result": {"stopReason": "end_turn"}})
            send({"jsonrpc": "2.0", "id": rid,
                  "result": {"outcome": "promptRequired", "reason": "noRunningTurn"}})
        pending = None
    elif method == "session/cancel":
        if pending is not None:
            send({"jsonrpc": "2.0", "id": pending, "result": {"stopReason": "cancelled"}})
            pending = None
"#;

    fn steering_agent(advertise: bool, on_steer: &str) -> String {
        STEERING_AGENT
            .replace("__ADVERTISE__", if advertise { "True" } else { "False" })
            .replace("__ON_STEER__", on_steer)
    }

    /// UI stand-in: spin the fake agent's session, and `script` (which sees the incoming event and sends the next command)
    /// Close the transmission path when finished. The return value is all events received.
    fn run_steering_scenario(
        agent: &str,
        first_prompt: &str,
        script: impl AsyncFnOnce(
            &mpsc::UnboundedSender<SessionCommand>,
            &mut mpsc::UnboundedReceiver<AgentEvent>,
            &mut Vec<AgentEvent>,
        ),
    ) -> Option<Vec<AgentEvent>> {
        let command = fake_agent_command(agent)?;
        let (command_tx, command_rx) = mpsc::unbounded();
        let (event_tx, mut event_rx) = mpsc::unbounded();
        command_tx
            .unbounded_send(SessionCommand::Prompt(first_prompt.into()))
            .expect("send");
        Some(futures::executor::block_on(async move {
            let session = run_session(command, SessionPreferences::default(), command_rx, event_tx);
            let scenario = async move {
                let mut seen = Vec::new();
                script(&command_tx, &mut event_rx, &mut seen).await;
                // Drop command_tx after finishing the scenario (the loop will be folded if it is closed during the turn).
                drop(command_tx);
                seen
            };
            let (outcome, seen) = futures::join!(session, scenario);
            outcome.expect("Session ends normally");
            seen
        }))
    }

    /// Read up to the event corresponding to `until` and add what you read to `seen`.
    async fn read_until(
        event_rx: &mut mpsc::UnboundedReceiver<AgentEvent>,
        seen: &mut Vec<AgentEvent>,
        until: impl Fn(&AgentEvent) -> bool,
    ) {
        loop {
            let event = event_rx.next().await.expect("event was interrupted");
            let done = until(&event);
            seen.push(event);
            if done {
                return;
            }
        }
    }

    fn is_turn_end(event: &AgentEvent) -> bool {
        matches!(event, AgentEvent::TurnEnded { .. })
    }

    fn is_working(event: &AgentEvent) -> bool {
        matches!(event, AgentEvent::AgentChunk(text) if text == "working")
    }

    fn steerable_of(events: &[AgentEvent]) -> bool {
        events
            .iter()
            .find_map(|event| match event {
                AgentEvent::SessionStarted { steerable, .. } => Some(*steerable),
                _ => None,
            })
            .unwrap_or_else(|| panic!("Expecting SessionStarted: {events:?}"))
    }

    fn chunk_starting_with<'a>(events: &'a [AgentEvent], prefix: &str) -> &'a str {
        events
            .iter()
            .find_map(|event| match event {
                AgentEvent::AgentChunk(text) => text.strip_prefix(prefix),
                _ => None,
            })
            .unwrap_or_else(|| panic!("Expect a chunk of `{prefix}`: {events:?}"))
    }

    fn position_of(events: &[AgentEvent], wanted: impl Fn(&AgentEvent) -> bool) -> usize {
        events
            .iter()
            .position(wanted)
            .unwrap_or_else(|| panic!("There are no expected events: {events:?}"))
    }

    /// With advertisement (`_meta.steering.supported` in initialize): `Steer` during turn is `_session/steering`
    /// **during that turn** arrives, `session/cancel` does not appear, and the turn remains as one and closes with `end_turn`.
    /// The result of the insertion (`Injected`) reaches the UI before the end of the turn.
    #[test]
    fn steering_reaches_the_running_turn_without_cancelling_it() {
        let agent = steering_agent(true, "inject");
        let Some(events) = run_steering_scenario(
            &agent,
            "first request",
            async |command_tx, event_rx, seen| {
                read_until(event_rx, seen, is_working).await;
                command_tx
                    .unbounded_send(SessionCommand::Steer {
                        id: 7,
                        text: "After all, fix README as well.".into(),
                        images: Vec::new(),
                    })
                    .expect("steer");
                read_until(event_rx, seen, is_turn_end).await;
                //Receive what appears on the line (no cancel) as the answer to the next prompt.
                command_tx
                    .unbounded_send(SessionCommand::Prompt("confirmation".into()))
                    .expect("prompt");
                read_until(event_rx, seen, is_turn_end).await;
            },
        ) else {
            eprintln!("Skip because python3 is not in PATH");
            return;
        };

        assert!(steerable_of(&events), "Unable to read ad: {events:?}");
        let steered = position_of(&events, |event| {
            matches!(
                event,
                AgentEvent::Steered {
                    id: 7,
                    outcome: SteerOutcome::Injected
                }
            )
        });
        let first_end = position_of(&events, is_turn_end);
        assert!(
            steered < first_end,
            "Insertion results are past the end of the turn: {events:?}"
        );
        assert!(
            matches!(
                events[first_end],
                AgentEvent::TurnEnded {
                    reason: TurnEnd::Completed
                }
            ),
            "{events:?}"
        );
        let turns_started = events[..first_end]
            .iter()
            .filter(|event| matches!(event, AgentEvent::TurnStarted))
            .count();
        assert_eq!(
            turns_started, 1,
            "Insertion does not create new turns: {events:?}"
        );
        // The inserted sentence and the request at the end of the turn (`promptRequired`) went straight on the line.
        let steer: serde_json::Value =
            serde_json::from_str(chunk_starting_with(&events, "steered:")).expect("JSON");
        assert_eq!(steer["text"], "After all, fix README as well.");
        assert_eq!(
            steer["meta"],
            serde_json::json!({"steering": {"idleBehavior": "promptRequired"}})
        );
        assert_eq!(
            chunk_starting_with(&events, "seen:"),
            "initialize,session/new,session/prompt,_session/steering,session/prompt",
            "session/cancel does not appear"
        );
    }

    /// No ads: `Steer` is returned as `Refused` without being sent to the line, and the UI continues to suspend → resend as before.
    /// (turn closes with `session/cancel` → `Cancelled` → sends the same sentence as a new turn).
    #[test]
    fn without_the_advertisement_now_means_cancel_then_resend() {
        let agent = steering_agent(false, "inject");
        let Some(events) = run_steering_scenario(
            &agent,
            "first request",
            async |command_tx, event_rx, seen| {
                read_until(event_rx, seen, is_working).await;
                command_tx
                    .unbounded_send(SessionCommand::Steer {
                        id: 8,
                        text: "After all, fix README as well.".into(),
                        images: Vec::new(),
                    })
                    .expect("steer");
                read_until(event_rx, seen, |event| {
                    matches!(event, AgentEvent::Steered { id: 8, .. })
                })
                .await;
                // Clean up the UI (same procedure as agent_panel's send_queued_now / on_steered).
                command_tx
                    .unbounded_send(SessionCommand::Cancel)
                    .expect("cancel");
                read_until(event_rx, seen, is_turn_end).await;
                command_tx
                    .unbounded_send(SessionCommand::Prompt(
                        "After all, fix README as well.".into(),
                    ))
                    .expect("resend");
                read_until(event_rx, seen, is_turn_end).await;
            },
        ) else {
            eprintln!("Skip because python3 is not in PATH");
            return;
        };

        assert!(
            !steerable_of(&events),
            "Can be inserted even though there is no advertisement: {events:?}"
        );
        assert!(
            events.iter().any(|event| matches!(
                event,
                AgentEvent::Steered {
                    id: 8,
                    outcome: SteerOutcome::Refused(_)
                }
            )),
            "{events:?}"
        );
        let first_end = position_of(&events, is_turn_end);
        assert!(
            matches!(
                events[first_end],
                AgentEvent::TurnEnded {
                    reason: TurnEnd::Interrupted
                }
            ),
            "Close on abort: {events:?}"
        );
        assert_eq!(
            chunk_starting_with(&events, "seen:"),
            "initialize,session/new,session/prompt,session/cancel,session/prompt",
            "Do not send `_session/steering` to agents without advertising."
        );
    }

    /// Insertion arrived at the end of the turn (the agent returns the prompt response first, and the `promptRequired`
    /// Return statement): The result is `TurnOver` (not received), this layer does not automatically change it to `session/prompt`
    /// (Resending is the responsibility of the UI). If `Steer` arrived while you were waiting, don't put it on the line and turn it into `TurnOver`.
    #[test]
    fn a_steer_that_misses_the_turn_is_handed_back_unsent() {
        let agent = steering_agent(true, "turn_over");
        let Some(events) = run_steering_scenario(
            &agent,
            "first request",
            async |command_tx, event_rx, seen| {
                read_until(event_rx, seen, is_working).await;
                command_tx
                    .unbounded_send(SessionCommand::Steer {
                        id: 9,
                        text: "Sentences that didn't arrive in time".into(),
                        images: Vec::new(),
                    })
                    .expect("steer");
                // The end and merge results don't matter which comes first (the UI will return to the send queue in either order).
                let mut ended = false;
                let mut steered = false;
                while !(ended && steered) {
                    let event = event_rx.next().await.expect("event was interrupted");
                    ended |= is_turn_end(&event);
                    steered |= matches!(event, AgentEvent::Steered { id: 9, .. });
                    seen.push(event);
                }
                // Do not send pending inserts.
                command_tx
                    .unbounded_send(SessionCommand::Steer {
                        id: 10,
                        text: "waiting statement".into(),
                        images: Vec::new(),
                    })
                    .expect("idle steer");
                read_until(event_rx, seen, |event| {
                    matches!(event, AgentEvent::Steered { id: 10, .. })
                })
                .await;
                command_tx
                    .unbounded_send(SessionCommand::Prompt(
                        "Sentences that didn't arrive in time".into(),
                    ))
                    .expect("resend");
                read_until(event_rx, seen, is_turn_end).await;
            },
        ) else {
            eprintln!("Skip because python3 is not in PATH");
            return;
        };

        for wanted in [9, 10] {
            assert!(
                events.iter().any(|event| matches!(
                    event,
                    AgentEvent::Steered {
                        id,
                        outcome: SteerOutcome::TurnOver
                    } if *id == wanted
                )),
                "id {wanted} is TurnOver: {events:?}"
            );
        }
        assert_eq!(
            chunk_starting_with(&events, "seen:"),
            "initialize,session/new,session/prompt,_session/steering,session/prompt",
            "There are no cancels, no arbitrary session/prompts, and no waiting plug-ins."
        );
    }

    /// The ad only reads the **top level** `_meta.steering.supported` of initialize (inside `agentCapabilities`)
    /// No advertisements for the same name or values ​​other than `true`).
    #[test]
    fn steering_advertisement_is_read_from_the_top_level_meta() {
        let meta =
            |value: serde_json::Value| -> v1::Meta { serde_json::from_value(value).expect("meta") };
        assert!(steering_supported(Some(&meta(
            json!({"steering": {"supported": true}, "goal": {}})
        ))));
        assert!(!steering_supported(Some(&meta(
            json!({"steering": {"supported": false}})
        ))));
        assert!(!steering_supported(Some(&meta(
            json!({"steering": {"supported": "yes"}})
        ))));
        assert!(!steering_supported(Some(&meta(json!({"goal": {}})))));
        assert!(!steering_supported(None));
        // Form of initialize response of real adapter (claude-agent-acp 0.81.2 / codex-acp 1.13.1).
        let response: v1::InitializeResponse = serde_json::from_value(json!({
            "protocolVersion": 1,
            "agentCapabilities": {"loadSession": true, "_meta": {"steering": {"supported": true}}},
            "_meta": {"steering": {"supported": true}}
        }))
        .expect("initialize response");
        assert!(steering_supported(response.meta.as_ref()));
        let nested_only: v1::InitializeResponse = serde_json::from_value(json!({
            "protocolVersion": 1,
            "agentCapabilities": {"_meta": {"steering": {"supported": true}}}
        }))
        .expect("initialize response");
        assert!(!steering_supported(nested_only.meta.as_ref()));
    }

    /// How to read the response `outcome`. Unknown values, missing values, and errors are "not received" (changed to resend).
    #[test]
    fn steer_outcomes_map_to_delivered_or_not() {
        assert_eq!(
            steer_outcome(Ok(json!({"outcome": "injected"}))),
            SteerOutcome::Injected
        );
        assert_eq!(
            steer_outcome(Ok(json!({"outcome": "startedNewTurn"}))),
            SteerOutcome::StartedTurn
        );
        assert_eq!(
            steer_outcome(Ok(
                json!({"outcome": "promptRequired", "reason": "noRunningTurn"})
            )),
            SteerOutcome::TurnOver
        );
        assert!(matches!(
            steer_outcome(Ok(json!({"outcome": "failed"}))),
            SteerOutcome::Refused(reason) if reason.contains("failed")
        ));
        assert!(matches!(
            steer_outcome(Ok(json!({}))),
            SteerOutcome::Refused(_)
        ));
        assert!(matches!(
            steer_outcome(Err(acp::Error::new(
                acp::ErrorCode::INVALID_PARAMS,
                "steer params require a non-empty prompt array"
            ))),
            SteerOutcome::Refused(reason) if reason.contains("non-empty prompt")
        ));
    }

    /// Fast mode (boolean) and other selects also use the memorized values ​​immediately after opening the session/from the first prompt.
    /// Match before. The toggle sent by the UI later will arrive as a value of `type: "boolean"`. Settings and types not found in advertisements
    /// Do not send values ​​that do not match. The fake agent will send the received `set_config_option` params in the prompt response.
    /// Return as is.
    #[test]
    fn boolean_options_reach_the_agent_as_booleans() {
        const FAKE_AGENT: &str = r#"
import json, sys

def send(obj):
    sys.stdout.write(json.dumps(obj) + "\n")
    sys.stdout.flush()

current = {"fast": False, "collaboration_mode": "default"}
sets = []

def config_options():
    return [
        {"id": "collaboration_mode", "name": "Collaboration mode",
         "category": "collaboration_mode", "type": "select",
         "currentValue": current["collaboration_mode"],
         "options": [{"value": "default", "name": "Default"},
                     {"value": "plan", "name": "Plan"}]},
        {"id": "fast", "name": "Fast mode", "category": "model_config", "type": "boolean",
         "currentValue": current["fast"]},
    ]

for line in sys.stdin:
    if not line.strip():
        continue
    msg = json.loads(line)
    method = msg.get("method")
    rid = msg.get("id")
    params = msg.get("params") or {}
    if method == "initialize":
        send({"jsonrpc": "2.0", "id": rid,
              "result": {"protocolVersion": params.get("protocolVersion", 1)}})
    elif method == "session/new":
        send({"jsonrpc": "2.0", "id": rid,
              "result": {"sessionId": "sess-1", "configOptions": config_options()}})
    elif method == "session/set_config_option":
        sets.append({key: params[key] for key in ("configId", "type", "value") if key in params})
        current[params["configId"]] = params["value"]
        send({"jsonrpc": "2.0", "id": rid, "result": {"configOptions": config_options()}})
    elif method == "session/prompt":
        send({"jsonrpc": "2.0", "method": "session/update",
              "params": {"sessionId": "sess-1",
                         "update": {"sessionUpdate": "agent_message_chunk",
                                    "content": {"type": "text",
                                                "text": json.dumps(sets, sort_keys=True)}}}})
        sets = []
        send({"jsonrpc": "2.0", "id": rid, "result": {"stopReason": "end_turn"}})
"#;
        let Some(python) = find_in_path("python3") else {
            eprintln!("Skip because python3 is not in PATH");
            return;
        };
        let cwd = std::env::current_dir().expect("cwd");
        let command = AgentCommand::new(python, vec!["-c".into(), FAKE_AGENT.into()], cwd);
        let (command_tx, command_rx) = mpsc::unbounded();
        let (event_tx, mut event_rx) = mpsc::unbounded();
        command_tx
            .unbounded_send(SessionCommand::Prompt("First time".into()))
            .expect("send");
        let preferences = SessionPreferences {
            options: vec![
                ("fast".into(), "true".into()),
                ("collaboration_mode".into(), "plan".into()),
                // Do not send values ​​that do not match the setting or type that is not in the advertisement.
                ("context_window".into(), "1m".into()),
                ("collaboration_mode".into(), "true".into()),
            ],
            ..SessionPreferences::default()
        };

        let events = futures::executor::block_on(async move {
            let session = run_session(command, preferences, command_rx, event_tx);
            let scenario = async move {
                let mut seen = Vec::new();
                let mut turns = 0;
                loop {
                    let event = event_rx.next().await.expect("event was interrupted");
                    let ended = matches!(event, AgentEvent::TurnEnded { .. });
                    seen.push(event);
                    if !ended {
                        continue;
                    }
                    turns += 1;
                    if turns == 2 {
                        break;
                    }
                    // After turn 1: Send the same instruction as when you turned off Fast with a card, and confirm at the next prompt.
                    command_tx
                        .unbounded_send(SessionCommand::SetConfig {
                            config_id: "fast".into(),
                            value: ConfigValue::Bool(false),
                        })
                        .expect("send");
                    command_tx
                        .unbounded_send(SessionCommand::Prompt("2nd time".into()))
                        .expect("send");
                }
                drop(command_tx);
                seen
            };
            let (outcome, seen) = futures::join!(session, scenario);
            outcome.expect("Session ends normally");
            seen
        });

        let chunks: Vec<serde_json::Value> = events
            .iter()
            .filter_map(|event| match event {
                AgentEvent::AgentChunk(text) => Some(serde_json::from_str(text).expect("JSON")),
                _ => None,
            })
            .collect();
        assert_eq!(
            chunks,
            vec![
                serde_json::json!([
                    {"configId": "fast", "type": "boolean", "value": true},
                    {"configId": "collaboration_mode", "value": "plan"},
                ]),
                serde_json::json!([{"configId": "fast", "type": "boolean", "value": false}]),
            ],
            "{events:?}"
        );
        // The list sent to the UI also includes booleans, and the final value is the value after cutting.
        let fast_values: Vec<ConfigValue> = events
            .iter()
            .filter_map(|event| match event {
                AgentEvent::Configs(configs) => configs
                    .iter()
                    .find(|config| config.config_id == "fast")
                    .map(ConfigOption::current),
                _ => None,
            })
            .collect();
        assert_eq!(
            fast_values,
            vec![ConfigValue::Bool(true), ConfigValue::Bool(false)]
        );
    }

    #[test]
    fn oneshot_maps_default_agent_to_its_cli() {
        // Title generation uses the default agent's CLI template (no longer hard-coded to Claude).
        let claude = AgentKind::by_label("Claude Code")
            .and_then(|k| k.oneshot())
            .unwrap();
        assert!(
            claude.contains(r#"-p "{prompt}""#)
                && claude.contains("{excerpt}")
                && claude.contains("$HOME/.local/bin/claude"),
            "Prefer the official install location over PATH: {claude}"
        );
        // Codex dirties stdout with agent output, so --output-last-message + cat picks the clean text.
        let codex = AgentKind::by_label("Codex")
            .and_then(|k| k.oneshot())
            .unwrap();
        assert!(
            codex.contains("codex exec")
                && codex.contains("--output-last-message")
                && codex.contains("{out}")
        );
        // OpenCode's one-shot mode reads the input from piped stdin and emits clean text on stdout.
        let opencode = AgentKind::by_label("OpenCode")
            .and_then(|k| k.oneshot())
            .unwrap();
        assert!(
            opencode.contains(r#"opencode run "{prompt}""#) && opencode.contains("< {excerpt}")
        );
        // Gemini / Antigravity are not built in (see the AGENTS comment); one-shot support is
        // claude/codex/opencode only. Unsupported agents return None = fall back to the default title
        // (never silently route to Claude).
        assert_eq!(
            AgentKind::by_label("GitHub Copilot").and_then(|k| k.oneshot()),
            None
        );
        assert_eq!(
            AgentKind::by_label("Kimi CLI").and_then(|k| k.oneshot()),
            None
        );
        assert_eq!(
            AgentKind::by_label("Nonexistent").and_then(|k| k.oneshot()),
            None
        );
    }

    #[test]
    fn timeout_passes_fast_response_through() {
        // A future that returns immediately passes the value as is without timeout (normal handshake passes through).
        let ready = async { Ok::<i32, acp::Error>(42) };
        let result = futures::executor::block_on(with_timeout(
            std::time::Duration::from_secs(5),
            "ACP initialize",
            ready,
        ));
        assert_eq!(result.ok(), Some(42));
    }

    #[test]
    fn timeout_fires_on_silent_hang() {
        // A future that never returns (= silent hang) will timeout and result in an error, and the reason will be listed in the message.
        // This becomes `AgentEvent::Failed` in agent_panel and appears in chat as "Error: ...".
        let hang = futures::future::pending::<std::result::Result<i32, acp::Error>>();
        let error = futures::executor::block_on(with_timeout(
            std::time::Duration::from_millis(30),
            "ACP initialize",
            hang,
        ))
        .expect_err("Silent hang results in a timeout error");
        let message = error.to_string();
        assert!(
            message.contains("ACP initialize") && message.contains("does not respond"),
            "The reason is listed in the timeout error (text that appears on the UI): {message}"
        );
    }

    /// Verification of a real process that hangs silently: For a child that does not read stdin and returns nothing to stdout (= hung agent),
    /// connect_and_initialize always returns an error in [`HANDSHAKE_TIMEOUT`] (does not wait infinitely). unit
    /// The test looks at the helper alone, but it also sees the timer firing over the real pipe ACP transport.
    /// Ignored by default because it waits for HANDSHAKE_TIMEOUT (60 seconds). Network-free, so CI runs it:
    /// `cargo test -p acp_client --lib tests::connect_times_out_on_silent_hang -- --ignored --exact`
    #[test]
    #[ignore = "Real process verification that waits for HANDSHAKE_TIMEOUT (60 seconds)"]
    fn connect_times_out_on_silent_hang() {
        // `sleep` does not read stdin and does not write anything to stdout = the process remains alive and does not respond and hangs silently.
        let command = AgentCommand::new(
            find_in_path("sleep").expect("sleep is missing from PATH"),
            vec!["120".to_string()],
            std::env::temp_dir(),
        );
        let started = std::time::Instant::now();
        let result = futures::executor::block_on(connect_and_initialize(&command));
        let elapsed = started.elapsed();
        let error = result.expect_err(
            "Silent hang results in a timeout error (does not result in an infinite wait)",
        );
        assert!(
            format!("{error:#}").contains("does not respond"),
            "The reason appears in the UI: {error}"
        );
        let timeout = HANDSHAKE_TIMEOUT.as_secs();
        assert!(
            (timeout..timeout + 30).contains(&elapsed.as_secs()),
            "Returns near HANDSHAKE_TIMEOUT ({timeout}s): {elapsed:?}"
        );
    }

    /// Real process verification: Does initialize return after starting claude-agent-acp?
    /// `cargo test -p acp_client -- --ignored --nocapture live_initialize`
    #[test]
    #[ignore = "claude-agent-acp (real process) is required"]
    fn live_initialize() {
        let cwd = std::env::current_dir().expect("cwd");
        let command = AgentCommand::claude(&cwd).expect("claude-agent-acp is missing from PATH");
        let result = futures::executor::block_on(connect_and_initialize(&command));
        println!("initialize result: {result:?}");
        assert!(result.is_ok(), "initialize succeeds: {result:?}");
    }

    /// Check the list of CLI status ACP session probe in the actual environment.
    /// `cargo test -p acp_client -- --ignored --nocapture live_auth_states`
    #[test]
    #[ignore = "Check local vendor CLI / credentials"]
    fn live_auth_states() {
        let cwd = std::env::current_dir().expect("cwd");
        let states = futures::executor::block_on(refresh_agent_auth_states(cwd, &[]));
        for (agent, state) in AGENTS.iter().zip(states) {
            println!("{}: {state:?}", agent.label);
        }
    }

    /// Actual process verification: 1 Is the response text returned after sending a prompt?
    /// `cargo test -p acp_client -- --ignored --nocapture live_prompt`
    #[test]
    #[ignore = "claude-agent-acp (real process) authentication required"]
    fn live_prompt() {
        let cwd = std::env::current_dir().expect("cwd");
        let command = AgentCommand::claude(&cwd).expect("claude-agent-acp is missing from PATH");
        let result = futures::executor::block_on(prompt_once(
            &command,
            "1 1? Please answer with numbers only.",
        ));
        println!("prompt response: {result:?}");
        let text = result.expect("prompt succeeds");
        assert!(!text.trim().is_empty(), "response is not empty");
    }

    /// Real process verification: Does the resident session send a prompt and stream **sequential chunks**?
    /// `cargo test -p acp_client -- --ignored --nocapture live_stream`
    #[test]
    #[ignore = "claude-agent-acp (real process) authentication required"]
    fn live_stream() {
        let cwd = std::env::current_dir().expect("cwd");
        let command = AgentCommand::claude(&cwd).expect("claude-agent-acp is missing from PATH");
        let (prompt_tx, prompt_rx) = mpsc::unbounded();
        let (event_tx, mut event_rx) = mpsc::unbounded();
        prompt_tx
            .unbounded_send(SessionCommand::Prompt(
                "Answer 5 multiples of 3 in descending order, separated by commas only."
                    .to_string(),
            ))
            .expect("send");
        drop(prompt_tx); // Close the send handle → run_session will end after this turn

        let chunks = futures::executor::block_on(async move {
            let session = run_session(command, SessionPreferences::default(), prompt_rx, event_tx);
            let drain = async move {
                let mut chunks = Vec::new();
                while let Some(event) = event_rx.next().await {
                    match event {
                        AgentEvent::AgentChunk(text) => {
                            print!("{text}");
                            chunks.push(text);
                        }
                        AgentEvent::ThoughtChunk(text) => eprintln!("[think] {text}"),
                        AgentEvent::ToolStarted(info) => {
                            eprintln!("[tool] {}", info.title.unwrap_or_default())
                        }
                        AgentEvent::ToolUpdated(info) => eprintln!(
                            "[tool update] id={} completed={:?} diffs={} output={}",
                            info.id,
                            info.completed,
                            info.diffs.len(),
                            info.output.map(|text| text.lines().count()).unwrap_or(0)
                        ),
                        AgentEvent::Usage { used, size } => eprintln!("[usage] {used}/{size}"),
                        AgentEvent::SessionCost { amount, currency } => {
                            eprintln!("[cost] {amount} {currency}")
                        }
                        AgentEvent::RateLimits(limits) => eprintln!("[rate limits] {limits:?}"),
                        AgentEvent::Connectors(report) => eprintln!("[connectors] {report:?}"),
                        AgentEvent::ConnectorsReconnecting => {
                            eprintln!("[connectors] wake up again")
                        }
                        AgentEvent::ConnectorsUnavailable => {
                            eprintln!("[connectors] can't connect")
                        }
                        AgentEvent::TurnUsage(tokens) => eprintln!("[turn usage] {tokens:?}"),
                        AgentEvent::Modes { modes, current } => {
                            eprintln!("[modes] current={current} available={modes:?}")
                        }
                        AgentEvent::ModeChanged(id) => eprintln!("[mode changed] {id}"),
                        AgentEvent::Configs(configs) => {
                            for config in &configs {
                                eprintln!(
                                    "[config] id={} category={:?} current={:?} choices={:?}",
                                    config.config_id,
                                    config.category,
                                    config.current(),
                                    config
                                        .choices()
                                        .iter()
                                        .map(|choice| &choice.name)
                                        .collect::<Vec<_>>()
                                );
                            }
                        }
                        AgentEvent::PermissionRequest {
                            title,
                            options,
                            respond,
                            ..
                        } => {
                            eprintln!(
                                "[permission] {title} options={:?}",
                                options.iter().map(|o| &o.label).collect::<Vec<_>>()
                            );
                            respond.unbounded_send(0).ok(); // In the test, select the beginning and proceed
                        }
                        AgentEvent::Plan(items) => eprintln!("[plan] {} items", items.len()),
                        AgentEvent::Commands(commands) => {
                            eprintln!("[commands] {} items", commands.len())
                        }
                        AgentEvent::TitleChanged(title) => eprintln!("[title] {title:?}"),
                        AgentEvent::GoalChanged(goal) => eprintln!("[goal] {goal:?}"),
                        AgentEvent::GoalControls(actions) => {
                            eprintln!("[goal controls] {actions:?}")
                        }
                        AgentEvent::ElicitationRequest {
                            message, fields, ..
                        } => eprintln!("[elicitation] {message} fields={}", fields.len()),
                        AgentEvent::TurnStarted => eprintln!("[turn started]"),
                        AgentEvent::TurnEnded { reason } => {
                            eprintln!("\n[turn ended: {reason:?}]")
                        }
                        AgentEvent::Failed(error) => eprintln!("[failed] {error}"),
                        AgentEvent::AuthRequired { choices, detail } => {
                            eprintln!("[auth required] {choices:?} {detail:?}")
                        }
                        AgentEvent::AuthLoginUrl(url) => eprintln!("[login url] {url}"),
                        AgentEvent::AuthLoginCompleted => eprintln!("[logged in]"),
                        AgentEvent::Notice(message) => eprintln!("[notice] {message}"),
                        AgentEvent::TaskEnvSkipped(names) => {
                            eprintln!("[task.env skipped] {}", names.join(", "))
                        }
                        AgentEvent::HistoryReplayed { items, omitted } => {
                            eprintln!("[history] {} items, {omitted} omitted", items.len())
                        }
                        AgentEvent::SessionStarted {
                            session_id,
                            resumed,
                            steerable,
                            ..
                        } => eprintln!(
                            "[session started] {session_id} resumed={resumed} steerable={steerable}"
                        ),
                        AgentEvent::Steered { id, outcome } => {
                            eprintln!("[steered] {id} {outcome:?}")
                        }
                        AgentEvent::SessionLost => eprintln!("[session lost]"),
                        // Since stderr is only for the screen, here too only the ending is displayed.
                        AgentEvent::ExitedAtStartup(exited) => eprintln!("[exited] {exited}"),
                    }
                }
                chunks
            };
            let (session_result, chunks) = futures::join!(session, drain);
            session_result.expect("session ends normally");
            chunks
        });

        println!("\n--- Number of chunks received: {}", chunks.len());
        assert!(!chunks.is_empty(), "At least one AgentChunk is coming");
    }

    // ── O2: slash Command list/conversation name/goal (waiting update) ──

    use serde_json::json;

    fn mapped(update: v1::SessionUpdate) -> Vec<AgentEvent> {
        let mut events = Vec::new();
        session_update_events(update, |event| events.push(event));
        events
    }

    /// Advertisement of operation to target (initialize `_meta.goal`/O17 of Codex): Entrance only accepts extension methods,
    /// Discard unknown operations (such as set). If there is no operation, it will not be released.
    #[test]
    fn goal_controls_come_from_the_initialize_meta() {
        let meta = |value: serde_json::Value| -> v1::Meta {
            serde_json::from_value(value).expect("object")
        };
        let codex = meta(json!({"goal": {
            "version": 1,
            "controlMethod": "_session/goal",
            "actions": ["set", "pause", "resume", "clear"]
        }}));
        assert_eq!(
            goal_controls(Some(&codex)),
            Some((
                "_session/goal".to_string(),
                vec![GoalAction::Pause, GoalAction::Resume, GoalAction::Clear]
            ))
        );
        let standard =
            meta(json!({"goal": {"controlMethod": "session/prompt", "actions": ["pause"]}}));
        assert_eq!(
            goal_controls(Some(&standard)),
            None,
            "Do not call standard methods"
        );
        let only_set =
            meta(json!({"goal": {"controlMethod": "_session/goal", "actions": ["set"]}}));
        assert_eq!(goal_controls(Some(&only_set)), None);
        assert_eq!(goal_controls(None), None);
        assert_eq!(GoalAction::Pause.as_str(), "pause");
    }

    /// Subagent steps (O17): Claude puts the parent's id on `_meta.claudeCode.parentToolUseId`.
    /// Copy to both start and update. Unmarked steps/empty IDs are parentless.
    #[test]
    fn subagent_steps_carry_their_parent_tool_call() {
        let child: v1::ToolCall = serde_json::from_value(json!({
            "toolCallId": "toolu_child",
            "title": "Read src/lib.rs",
            "kind": "read",
            "_meta": {"claudeCode": {"parentToolUseId": "toolu_task", "toolName": "Read"}}
        }))
        .expect("Can parse ToolCall");
        let events = mapped(v1::SessionUpdate::ToolCall(child));
        let [AgentEvent::ToolStarted(started)] = events.as_slice() else {
            panic!("ToolStarted one: {events:?}");
        };
        assert_eq!(started.parent.as_deref(), Some("toolu_task"));

        let update: v1::ToolCallUpdate = serde_json::from_value(json!({
            "toolCallId": "toolu_child",
            "status": "completed",
            "_meta": {"claudeCode": {"parentToolUseId": "toolu_task"}}
        }))
        .expect("Can parse ToolCallUpdate");
        let events = mapped(v1::SessionUpdate::ToolCallUpdate(update));
        let [AgentEvent::ToolUpdated(updated)] = events.as_slice() else {
            panic!("ToolUpdated one: {events:?}");
        };
        assert_eq!(updated.parent.as_deref(), Some("toolu_task"));

        for meta in [json!({}), json!({"claudeCode": {"parentToolUseId": ""}})] {
            let top: v1::ToolCall = serde_json::from_value(json!({
                "toolCallId": "toolu_top",
                "title": "Task",
                "_meta": meta
            }))
            .expect("Can parse ToolCall");
            let events = mapped(v1::SessionUpdate::ToolCall(top));
            let [AgentEvent::ToolStarted(started)] = events.as_slice() else {
                panic!("ToolStarted one: {events:?}");
            };
            assert!(
                started.parent.is_none(),
                "If there is no parent's mark, it is a normal procedure."
            );
        }
    }

    /// `AvailableCommandsUpdate` becomes `Commands` with the entire list (with/without hint).
    /// `SessionInfoUpdate` distinguishes between "value / null / none" of title, and `_meta.goal` becomes the target.
    #[test]
    fn session_updates_map_commands_titles_and_goals() {
        let commands = mapped(v1::SessionUpdate::AvailableCommandsUpdate(
            v1::AvailableCommandsUpdate::new(vec![
                v1::AvailableCommand::new("compact", "Summarize conversations to free up context"),
                v1::AvailableCommand::new("review", "Review changes").input(
                    v1::AvailableCommandInput::Unstructured(v1::UnstructuredCommandInput::new(
                        "optional review instructions",
                    )),
                ),
                v1::AvailableCommand::new("mcp:github:pr", "make PR").input(
                    v1::AvailableCommandInput::Unstructured(v1::UnstructuredCommandInput::new(
                        "  ",
                    )),
                ),
            ]),
        ));
        let [AgentEvent::Commands(commands)] = commands.as_slice() else {
            panic!("One Commands: {commands:?}");
        };
        assert_eq!(
            commands,
            &vec![
                SlashCommand {
                    name: "compact".into(),
                    description: "Summarize conversations to free up context".into(),
                    hint: None,
                },
                SlashCommand {
                    name: "review".into(),
                    description: "Review changes".into(),
                    hint: Some("optional review instructions".into()),
                },
                SlashCommand {
                    name: "mcp:github:pr".into(),
                    description: "make PR".into(),
                    hint: None,
                },
            ],
            "A hint with only blank spaces is treated as no hint."
        );

        let titled = mapped(v1::SessionUpdate::SessionInfoUpdate(
            v1::SessionInfoUpdate::new().title("Login fix"),
        ));
        assert!(
            matches!(titled.as_slice(), [AgentEvent::TitleChanged(Some(title))] if title == "Login fix"),
            "{titled:?}"
        );
        let cleared = mapped(v1::SessionUpdate::SessionInfoUpdate(
            v1::SessionInfoUpdate::new().title(None),
        ));
        assert!(
            matches!(cleared.as_slice(), [AgentEvent::TitleChanged(None)]),
            "null clears the name: {cleared:?}"
        );

        let mut goal_meta = serde_json::Map::new();
        goal_meta.insert(
            "goal".into(),
            json!({"objective": "make test green", "status": "paused", "tokensUsed": 12}),
        );
        let goal = mapped(v1::SessionUpdate::SessionInfoUpdate(
            v1::SessionInfoUpdate::new().meta(goal_meta),
        ));
        assert_eq!(
            goal.len(),
            1,
            "Do not delete conversation name with notification without title (goal only): {goal:?}"
        );
        assert!(
            matches!(
                &goal[0],
                AgentEvent::GoalChanged(Some(AgentGoal { objective, status: GoalStatus::Paused }))
                    if objective == "make test green"
            ),
            "{goal:?}"
        );
        let mut goal_cleared = serde_json::Map::new();
        goal_cleared.insert("goal".into(), serde_json::Value::Null);
        let cleared_goal = mapped(v1::SessionUpdate::SessionInfoUpdate(
            v1::SessionInfoUpdate::new().meta(goal_cleared),
        ));
        assert!(
            matches!(cleared_goal.as_slice(), [AgentEvent::GoalChanged(None)]),
            "{cleared_goal:?}"
        );
        // No `_meta`-only notifications like Claude's file change report.
        let mut other_meta = serde_json::Map::new();
        other_meta.insert("jetbrains".into(), json!({"air": {}}));
        assert!(mapped(v1::SessionUpdate::SessionInfoUpdate(
            v1::SessionInfoUpdate::new().meta(other_meta)
        ))
        .is_empty());
    }

    /// `usage_update` (actual form sent by claude-agent-acp): context usage plus
    /// Stream `cost` (cumulative conversation total) and `rate_limit_event`'s relay `_meta["_claude/rateLimit"]` without discarding it.
    #[test]
    fn usage_updates_carry_cost_and_rate_limits() {
        let result: v1::SessionUpdate = serde_json::from_value(json!({
            "sessionUpdate": "usage_update",
            "used": 52_000,
            "size": 200_000,
            "cost": {"amount": 1.25, "currency": "USD"},
            "_meta": {"_claude/model": "claude-opus-5[1m]"}
        }))
        .expect("Can read usage_update");
        let events = mapped(result);
        assert!(
            matches!(
                events.as_slice(),
                [
                    AgentEvent::Usage { used: 52_000, size: 200_000 },
                    AgentEvent::SessionCost { amount, currency },
                ] if (*amount - 1.25).abs() < 1e-9 && currency == "USD"
            ),
            "{events:?}"
        );

        let rate_limit: v1::SessionUpdate = serde_json::from_value(json!({
            "sessionUpdate": "usage_update",
            "used": 52_000,
            "size": 200_000,
            "_meta": {
                "_claude/rateLimit": {
                    "status": "allowed_warning",
                    "resetsAt": 1_790_000_000,
                    "rateLimitType": "five_hour",
                    "utilization": 0.85,
                    "unifiedWindows": {
                        "five_hour": {"utilization": 0.85, "resetsAt": 1_790_000_000},
                        "seven_day": {"utilization": 0.2, "resetsAt": 1_790_400_000}
                    }
                },
                "_claude/model": "claude-opus-5[1m]"
            }
        }))
        .expect("Can read usage_update");
        let events = mapped(rate_limit);
        let [AgentEvent::Usage { .. }, AgentEvent::RateLimits(limits)] = events.as_slice() else {
            panic!("Usage and RateLimits: {events:?}");
        };
        assert_eq!(limits.status, Some(usage::LimitStatus::Warning));
        assert_eq!(limits.windows.len(), 2);

        // Do not flush the broken cost (negative). `_meta` without rate limit also adds nothing.
        let odd: v1::SessionUpdate = serde_json::from_value(json!({
            "sessionUpdate": "usage_update",
            "used": 1,
            "size": 2,
            "cost": {"amount": -3.0, "currency": "USD"},
            "_meta": {"_claude/origin": {"kind": "task-notification"}}
        }))
        .expect("Can read usage_update");
        assert!(
            matches!(
                mapped(odd).as_slice(),
                [AgentEvent::Usage { used: 1, size: 2 }]
            ),
            "Throw away negative costs"
        );
    }

    /// Fake agent: When prompted, send rate limit and cost during turn, with `_meta.quota`
    /// Respond (same form as `turnOutcome` in claude-agent-acp).
    const AGENT_THAT_REPORTS_USAGE: &str = r#"
import json, sys

def send(obj):
    sys.stdout.write(json.dumps(obj) + "\n")
    sys.stdout.flush()

def update(sid, body):
    send({"jsonrpc": "2.0", "method": "session/update",
          "params": {"sessionId": sid, "update": body}})

for line in sys.stdin:
    if not line.strip():
        continue
    msg = json.loads(line)
    method = msg.get("method")
    rid = msg.get("id")
    params = msg.get("params") or {}
    if method == "initialize":
        send({"jsonrpc": "2.0", "id": rid,
              "result": {"protocolVersion": params.get("protocolVersion", 1)}})
    elif method == "session/new":
        send({"jsonrpc": "2.0", "id": rid, "result": {"sessionId": "sess-1"}})
    elif method == "session/prompt":
        sid = params["sessionId"]
        update(sid, {"sessionUpdate": "usage_update", "used": 900, "size": 200000,
                     "_meta": {"_claude/rateLimit": {"status": "allowed", "rateLimitType": "five_hour",
                                                     "resetsAt": 1790000000, "utilization": 0.42}}})
        update(sid, {"sessionUpdate": "agent_message_chunk",
                     "content": {"type": "text", "text": "done"}})
        update(sid, {"sessionUpdate": "usage_update", "used": 1200, "size": 200000,
                     "cost": {"amount": 0.37, "currency": "USD"}})
        send({"jsonrpc": "2.0", "id": rid, "result": {
            "stopReason": "end_turn",
            "usage": {"inputTokens": 10, "outputTokens": 20, "cachedReadTokens": 30,
                      "cachedWriteTokens": 40, "totalTokens": 100},
            "_meta": {"quota": {
                "token_count": {"totalTokens": 100, "inputTokens": 10, "cachedInputTokens": 30,
                                "cachedWriteTokens": 40, "outputTokens": 20,
                                "reasoningOutputTokens": 0},
                "model_usage": [{"model": "claude-opus-5[1m]", "token_count": {
                    "totalTokens": 100, "inputTokens": 10, "cachedInputTokens": 30,
                    "cachedWriteTokens": 40, "outputTokens": 20, "reasoningOutputTokens": 0}}]}}}})
        sys.exit(0)
"#;

    /// `_meta.quota` at the end of the turn becomes `TurnUsage` and arrives before `TurnEnded`. during a turn
    /// Cost and rate limit also flow.
    #[test]
    fn turn_usage_arrives_before_turn_end() {
        let Some((outcome, events)) = run_fake_agent_until_session_ends(
            AGENT_THAT_REPORTS_USAGE,
            SessionPreferences::default(),
            Some("Do it"),
        ) else {
            eprintln!("Skip because python3 is not in PATH");
            return;
        };
        outcome.expect("Session ends normally");
        let usage_at = events
            .iter()
            .position(|event| {
                matches!(
                    event,
                    AgentEvent::TurnUsage(usage::TurnTokens {
                        input: 10,
                        output: 20,
                        cached_read: 30,
                        cached_write: 40,
                        total: 100,
                    })
                )
            })
            .unwrap_or_else(|| panic!("TurnUsage arrives: {events:?}"));
        let ended_at = events
            .iter()
            .position(|event| matches!(event, AgentEvent::TurnEnded { .. }))
            .unwrap_or_else(|| panic!("TurnEnded arrives: {events:?}"));
        assert!(
            usage_at < ended_at,
            "TurnUsage is before TurnEnded: {events:?}"
        );
        assert!(
            events.iter().any(|event| matches!(
                event,
                AgentEvent::SessionCost { amount, .. } if (*amount - 0.37).abs() < 1e-9
            )),
            "{events:?}"
        );
        assert!(
            events.iter().any(
                |event| matches!(event, AgentEvent::RateLimits(limits) if limits.windows.len() == 1)
            ),
            "{events:?}"
        );
    }

    /// Send the slash command with only one block of text (start = end = `/…`). Claude is at the end, Codex is
    /// Since the first block is read as a command, it will not work if it is not one block.
    #[test]
    fn a_slash_command_travels_as_a_single_text_block() {
        let (event_tx, _event_rx) = mpsc::unbounded();
        let blocks = prompt_blocks("/review Authentication".into(), Vec::new(), true, &event_tx);
        let [v1::ContentBlock::Text(text)] = blocks.as_slice() else {
            panic!("Only one block of text: {blocks:?}");
        };
        assert_eq!(text.text, "/review Authentication");
    }

    /// Set up a fake agent and fire events until `until` is satisfied (up to 10 seconds) without sending prompts.
    /// Collect, close the transmission path, and end the session (for validating updates that arrive while waiting).
    fn collect_idle_events(
        script: &str,
        until: impl Fn(&[AgentEvent]) -> bool,
    ) -> Option<Vec<AgentEvent>> {
        use futures::future::FutureExt as _;
        let command = fake_agent_command(script)?;
        let (command_tx, command_rx) = mpsc::unbounded::<SessionCommand>();
        let (event_tx, mut event_rx) = mpsc::unbounded();
        Some(futures::executor::block_on(async move {
            let session = run_session(command, SessionPreferences::default(), command_rx, event_tx);
            let collect = async move {
                let mut seen = Vec::new();
                // The upper limit includes starting the fake agent (python). In the Windows runner, the tests are lined up and heavy.
                // It took nearly 10 seconds just to start up, and it was canceled before it arrived (PR
                // If the conditions are met, it will break out immediately, so even if it is long, it will not be slow (insurance when it hardens).
                let deadline =
                    blocking::unblock(|| std::thread::sleep(Duration::from_secs(60))).fuse();
                futures::pin_mut!(deadline);
                loop {
                    let next = event_rx.next().fuse();
                    futures::pin_mut!(next);
                    futures::select! {
                        event = next => match event {
                            Some(event) => {
                                seen.push(event);
                                if until(&seen) {
                                    break;
                                }
                            }
                            None => break,
                        },
                        () = deadline => break,
                    }
                }
                drop(command_tx);
                while let Some(event) = event_rx.next().await {
                    seen.push(event);
                }
                seen
            };
            let (outcome, seen) = futures::join!(session, collect);
            outcome.expect("Session ends normally");
            seen
        }))
    }

    /// Fake agent: immediately after answering `session/new` (no prompt comes), list commands twice
    /// (The second time, replace the entire amount), send only `_meta`, `session_info_update`, and the conversation name.
    const AGENT_WITH_IDLE_UPDATES: &str = r#"
import json, sys

def send(obj):
    sys.stdout.write(json.dumps(obj) + "\n")
    sys.stdout.flush()

def update(sid, body):
    send({"jsonrpc": "2.0", "method": "session/update",
          "params": {"sessionId": sid, "update": body}})

for line in sys.stdin:
    if not line.strip():
        continue
    msg = json.loads(line)
    method = msg.get("method")
    rid = msg.get("id")
    params = msg.get("params") or {}
    if method == "initialize":
        send({"jsonrpc": "2.0", "id": rid,
              "result": {"protocolVersion": params.get("protocolVersion", 1)}})
    elif method == "session/new":
        send({"jsonrpc": "2.0", "id": rid, "result": {"sessionId": "sess-1"}})
        update("sess-1", {"sessionUpdate": "available_commands_update",
                          "availableCommands": [
                              {"name": "compact", "description": "Compact", "input": None},
                              {"name": "review", "description": "Review",
                               "input": {"hint": "instructions"}}]})
        update("sess-1", {"sessionUpdate": "available_commands_update",
                          "availableCommands": [
                              {"name": "compact", "description": "Compact", "input": None},
                              {"name": "goal", "description": "Set a goal",
                               "input": {"hint": "[<objective>|clear]"}},
                              {"name": "mcp:github:pr", "description": "Open a PR"}]})
        update("sess-1", {"sessionUpdate": "session_info_update",
                          "_meta": {"jetbrains": {"air": {}}}})
        update("sess-1", {"sessionUpdate": "session_info_update",
                          "title": "Login fix", "updatedAt": "2026-09-26T00:00:00Z"})
"#;

    /// Regression testing (O2): Also read updates that arrive while waiting (outside of turn). The previous wait loop was command and
    /// Waits only for EOF, the command list immediately after `session/new`, the conversation name after the turn, and the next prompt.
    /// It didn't reach the UI until I sent it. Verify that both prompts are received without sending a single prompt.
    #[test]
    fn commands_and_title_reach_the_ui_while_idle() {
        let Some(events) = collect_idle_events(AGENT_WITH_IDLE_UPDATES, |events| {
            events
                .iter()
                .any(|event| matches!(event, AgentEvent::TitleChanged(_)))
        }) else {
            eprintln!("Skip because python3 is not in PATH");
            return;
        };
        let lists: Vec<Vec<String>> = events
            .iter()
            .filter_map(|event| match event {
                AgentEvent::Commands(commands) => Some(
                    commands
                        .iter()
                        .map(|command| command.name.clone())
                        .collect(),
                ),
                _ => None,
            })
            .collect();
        assert_eq!(
            lists,
            vec![
                vec!["compact".to_string(), "review".to_string()],
                vec![
                    "compact".to_string(),
                    "goal".to_string(),
                    "mcp:github:pr".to_string()
                ],
            ],
            "The list will be displayed in full each time in the order received: {events:?}"
        );
        let titles: Vec<Option<String>> = events
            .iter()
            .filter_map(|event| match event {
                AgentEvent::TitleChanged(title) => Some(title.clone()),
                _ => None,
            })
            .collect();
        assert_eq!(
            titles,
            vec![Some("Login fix".to_string())],
            "Notifications with only `_meta` do not remove name: {events:?}"
        );
        assert!(
            !events
                .iter()
                .any(|event| matches!(event, AgentEvent::TurnStarted)),
            "No prompt sent: {events:?}"
        );
    }

    /// Fake agent: Plays the history text, command list, and conversation name during `session/load`, then responds.
    const AGENT_THAT_REPLAYS_STATE_ON_LOAD: &str = r#"
import json, sys

def send(obj):
    sys.stdout.write(json.dumps(obj) + "\n")
    sys.stdout.flush()

def update(sid, body):
    send({"jsonrpc": "2.0", "method": "session/update",
          "params": {"sessionId": sid, "update": body}})

for line in sys.stdin:
    if not line.strip():
        continue
    msg = json.loads(line)
    method = msg.get("method")
    rid = msg.get("id")
    params = msg.get("params") or {}
    if method == "initialize":
        send({"jsonrpc": "2.0", "id": rid,
              "result": {"protocolVersion": params.get("protocolVersion", 1),
                         "agentCapabilities": {"loadSession": True}}})
    elif method == "session/load":
        sid = params["sessionId"]
        update(sid, {"sessionUpdate": "agent_message_chunk",
                     "content": {"type": "text", "text": "old history"}})
        update(sid, {"sessionUpdate": "available_commands_update",
                     "availableCommands": [{"name": "compact", "description": "Compact"}]})
        update(sid, {"sessionUpdate": "session_info_update", "title": "last conversation"})
        send({"jsonrpc": "2.0", "id": rid, "result": {}})
    elif method == "session/prompt":
        send({"jsonrpc": "2.0", "id": rid, "result": {"stopReason": "end_turn"}})
        sys.exit(0)
"#;

    /// When playing `session/load`, the main text is discarded (no double display), but the status (command list/conversation name) is
    /// Flow to UI without throwing away.
    #[test]
    fn resume_keeps_replayed_state_but_drops_replayed_history() {
        let preferences = SessionPreferences {
            resume: Some("prev-1".into()),
            ..SessionPreferences::default()
        };
        let Some((outcome, events)) = run_fake_agent_until_session_ends(
            AGENT_THAT_REPLAYS_STATE_ON_LOAD,
            preferences,
            Some("continuation"),
        ) else {
            eprintln!("Skip because python3 is not in PATH");
            return;
        };
        outcome.expect("Session ends normally");
        assert!(
            !events.iter().any(
                |event| matches!(event, AgentEvent::AgentChunk(text) if text == "old history")
            ),
            "The played text will not be played: {events:?}"
        );
        assert!(
            events.iter().any(|event| matches!(
                event,
                AgentEvent::Commands(commands) if commands.len() == 1 && commands[0].name == "compact"
            )),
            "Show the list of commands being played: {events:?}"
        );
        assert!(
            events.iter().any(|event| matches!(
                event,
                AgentEvent::TitleChanged(Some(title)) if title == "last conversation"
            )),
            "Also plays the name of the conversation being played: {events:?}"
        );
    }
}
