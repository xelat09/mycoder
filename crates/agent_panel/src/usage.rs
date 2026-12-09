//! usage — usage and rate limits (O11). How thread costs are counted, and where the last received
//! rate limits are stored (read by the status bar and popover in every window).
//!
//! **Values change only when the agent reports them.** mycoder does not query usage limits
//! (it never touches credentials and has no resident timer). The sole exception is Codex: instead of exposing it over ACP,
//! we ask `codex app-server` once when the user opens the usage popover
//! ([`refresh_codex_limits`]; authentication is handled by codex itself).
//!
//! **Do not treat unreported values as zero** (R08). A turn that reported no tokens or cost stays unreported
//! in the ledger and is not added as zero in totals ([`reported_total_label`]). Costs are agent estimates,
//! not actual billing amounts.

pub use acp_client::usage::{LimitStatus, LimitWindow};
use acp_client::usage::{RateLimits, TurnTokens};
use gpui::{App, SharedString};
use std::collections::BTreeMap;
use std::hash::{BuildHasher as _, RandomState};
use std::sync::OnceLock;

/// Windows at or above this usage (displayed as an integer %) are highlighted.
pub const NEAR_LIMIT_PERCENT: f64 = 80.0;

/// Interval before re-reading Codex (do not start a process every time the popover is reopened).
const CODEX_REFRESH_INTERVAL_MS: i64 = 60_000;

/// Whether the displayed integer % is at or above [`NEAR_LIMIT_PERCENT`] (so the decision matches the visible number).
pub fn is_near_limit(used_percent: f64) -> bool {
    used_percent.round() >= NEAR_LIMIT_PERCENT
}

// ── Thread costs ──

/// How per-turn costs are counted for one thread (O11).
///
/// Claude (claude-agent-acp) puts the **conversation cumulative total** (Claude Code estimate, USD) in
/// `usage_update.cost` of a turn result. The per-turn amount is the delta. Keep the baseline (previous total) even if the
/// agent process is restarted: the first cumulative total of a conversation resumed with `session/load` includes
/// past amounts recorded in the transcript. After a restart, use the last value in the ledger (`turn_usage.session_cost_usd`).
/// With no known baseline, use the first value only as the baseline and do not compute a delta (do not put the entire past total into one turn).
#[derive(Debug, Clone, Default)]
pub(crate) struct CostMeter {
    /// Last cumulative conversation total reported by the agent (USD). `None` = baseline unknown.
    total_usd: Option<f64>,
    /// Amount not yet written to the ledger (USD). `None` = no cost was reported.
    pending_usd: Option<f64>,
    /// Tokens delivered at the end of a turn (`PromptResponse._meta.quota`).
    pending_tokens: Option<TurnTokens>,
}

/// One turn to write to the ledger ([`CostMeter::take_turn`]). Unreported values stay `None` (not 0, R08).
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct TurnSpend {
    pub tokens: Option<TurnTokens>,
    pub cost_usd: Option<f64>,
    pub session_total_usd: Option<f64>,
}

impl CostMeter {
    /// A new conversation started (`session/new`); the cumulative count restarts from 0.
    pub(crate) fn start_fresh(&mut self) {
        self.total_usd = Some(0.0);
    }

    /// The conversation was resumed (`session/load`) but we have no baseline yet (first resume after a restart).
    pub(crate) fn needs_stored_total(&self) -> bool {
        self.total_usd.is_none()
    }

    /// Use the previous total from the ledger as the baseline (call only when [`Self::needs_stored_total`] is true).
    pub(crate) fn resume_from(&mut self, stored_total_usd: Option<f64>) {
        if self.total_usd.is_none() {
            self.total_usd = stored_total_usd;
        }
    }

    /// Received `usage_update.cost` (the conversation cumulative total).
    pub(crate) fn observe_total(&mut self, total_usd: f64) {
        if let Some(previous) = self.total_usd {
            // A decrease means the agent restarted counting (`/clear` etc.); the current value becomes the new amount.
            let spent = if total_usd >= previous - 1e-9 {
                total_usd - previous
            } else {
                total_usd
            };
            *self.pending_usd.get_or_insert(0.0) += spent.max(0.0);
        }
        self.total_usd = Some(total_usd);
    }

    /// Tokens at the end of a turn (`AgentEvent::TurnUsage`).
    pub(crate) fn observe_tokens(&mut self, tokens: TurnTokens) {
        self.pending_tokens = Some(tokens);
    }

    /// Turn finished: take the amount to write to the ledger and clear it (`None` if there are neither tokens nor cost).
    pub(crate) fn take_turn(&mut self) -> Option<TurnSpend> {
        if self.pending_tokens.is_none() && self.pending_usd.is_none() {
            return None;
        }
        Some(TurnSpend {
            tokens: self.pending_tokens.take(),
            cost_usd: self.pending_usd.take(),
            session_total_usd: self.total_usd,
        })
    }
}

// ── Per-agent rate limits ──

/// The last received value for one window.
#[derive(Debug, Clone, PartialEq)]
pub struct WindowReading {
    pub window: LimitWindow,
    /// Percentage used (0–100).
    pub used_percent: Option<f64>,
    /// Reset time (unix seconds).
    pub resets_at: Option<i64>,
    /// Time this window value was received (unix ms).
    pub received_at_ms: i64,
}

impl WindowReading {
    /// The reset time has passed (the value is stale; a new one is unknown until the agent reports it).
    pub fn is_reset(&self, now_secs: i64) -> bool {
        self.resets_at.is_some_and(|at| at <= now_secs)
    }
}

/// Last received rate limits for an agent (values are per account).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct AgentLimits {
    /// Overall status (Claude `status`).
    pub status: Option<LimitStatus>,
    /// Windows (in order: five-hour → weekly → others).
    pub windows: Vec<WindowReading>,
    /// Time the last notification was received (unix ms).
    pub received_at_ms: i64,
}

impl AgentLimits {
    /// Merge one notification. Replace per window, but do not clear with missing values. A window whose reset time
    /// changed is a new period, so replace its usage too (or set it to none if absent).
    fn apply(&mut self, limits: RateLimits, now_ms: i64) {
        if let Some(status) = limits.status {
            self.status = Some(status);
        }
        for incoming in limits.windows {
            match self
                .windows
                .iter_mut()
                .find(|reading| reading.window == incoming.window)
            {
                Some(reading) => {
                    let rolled_over = incoming.resets_at.is_some()
                        && reading.resets_at.is_some()
                        && incoming.resets_at != reading.resets_at;
                    if incoming.used_percent.is_some() || rolled_over {
                        reading.used_percent = incoming.used_percent;
                    }
                    if incoming.resets_at.is_some() {
                        reading.resets_at = incoming.resets_at;
                    }
                    reading.received_at_ms = now_ms;
                }
                None => self.windows.push(WindowReading {
                    window: incoming.window,
                    used_percent: incoming.used_percent,
                    resets_at: incoming.resets_at,
                    received_at_ms: now_ms,
                }),
            }
        }
        self.windows
            .sort_by(|left, right| left.window.cmp(&right.window));
        self.received_at_ms = now_ms;
    }

    /// Windows and usage percentages shown in the status bar: five-hour, weekly, and other windows near the limit. Reset windows
    /// and windows without a usage percentage are hidden.
    pub fn headline(&self, now_secs: i64) -> Vec<(LimitWindow, f64)> {
        self.windows
            .iter()
            .filter(|reading| !reading.is_reset(now_secs))
            .filter_map(|reading| Some((reading.window.clone(), reading.used_percent?)))
            .filter(|(window, percent)| {
                matches!(window, LimitWindow::FiveHour | LimitWindow::Weekly)
                    || is_near_limit(*percent)
            })
            .collect()
    }

    /// Whether any shown window is near its limit.
    pub fn near_limit(&self, now_secs: i64) -> bool {
        self.headline(now_secs)
            .iter()
            .any(|(_, percent)| is_near_limit(*percent))
    }

    /// Whether the agent is blocked at the limit (`rejected` with a full window not yet reset).
    pub fn blocked(&self, now_secs: i64) -> bool {
        self.status == Some(LimitStatus::Rejected)
            && self.windows.iter().any(|reading| {
                !reading.is_reset(now_secs)
                    && reading.used_percent.is_some_and(|percent| percent >= 100.0)
            })
    }
}

/// State of a Codex read ([`refresh_codex_limits`]).
#[derive(Debug, Clone, Default, PartialEq)]
pub enum CodexRead {
    /// Not reading (also the state after a read completes).
    #[default]
    Idle,
    /// Querying `codex app-server`.
    Loading,
    /// Read failed (message kept verbatim from codex).
    Failed(SharedString),
}

/// Key that separates rate-limit values (R08). Even for the same agent, a different location (local / SSH host) or
/// auth environment (`agent_servers.<id>.env` in settings) may mean a different account, so do not mix values.
///
/// The auth environment is identified by two things: the location (paths from `CLAUDE_CONFIG_DIR` / `CODEX_HOME`, safe to show in a label),
/// and a **fingerprint** of other auth-related env vars (API keys, tokens, base URLs, etc., [`CREDENTIAL_WORDS`]).
/// The fingerprint is only a hash number; secret values are never held, shown, or logged. Credential files are
/// not read either (only the location path is used).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct UsageKey {
    pub agent: SharedString,
    /// Where the agent runs (empty for local, the host display name for SSH).
    pub host: SharedString,
    /// Auth location (empty means the default location).
    pub profile: SharedString,
    /// Fingerprint of auth-related env vars other than the location ([`credential_fingerprint`]); `None` if none exist.
    pub credential_fingerprint: Option<u64>,
    /// A connection passed to the session (issue #38 H3). It is a separate company contract, so keep its values distinct
    /// from the agent own login. `None` = the agent own login.
    pub connection: Option<ConnectionTag>,
}

/// The connection included in the key (name plus a fingerprint of the content determining the endpoint: changing the base URL yields a different key).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ConnectionTag {
    pub name: SharedString,
    pub routing: u64,
}

/// The "location" part of a usage key: empty, since only local is supported now. Not used during rendering because it calls Host.
pub fn host_label(_host: &dyn host::Host) -> SharedString {
    SharedString::default()
}

/// Env vars representing the auth location (values are directory paths, safe to show in labels; become the key `profile`).
const AUTH_PROFILE_ENV: [&str; 2] = ["CLAUDE_CONFIG_DIR", "CODEX_HOME"];

/// Words in env var names that indicate auth. If any `_`-separated word matches, the value is included in the fingerprint (R08).
///
/// **Scope decision**: fingerprinting every env var (and the launch command) would split the same account into separate rows
/// just because `MAX_THINKING_TOKENS` or `DEBUG` changed, and would add an env label. Here we only look at words that can change
/// which account, billing entity, or endpoint is used. Missing one would mix values (exactly the R08 bug), so
/// when in doubt, include it (over-inclusion only splits rows). An env var with an empty value counts as absent.
/// - Credentials: `ANTHROPIC_API_KEY`, `ANTHROPIC_AUTH_TOKEN`, `CLAUDE_CODE_OAUTH_TOKEN`, `OPENAI_API_KEY`,
///   `AWS_SECRET_ACCESS_KEY`, `GH_TOKEN`, `GOOGLE_APPLICATION_CREDENTIALS`, `ANTHROPIC_CUSTOM_HEADERS`
/// - Endpoints: `ANTHROPIC_BASE_URL`, `OPENAI_BASE_URL`, `AZURE_OPENAI_ENDPOINT`
/// - Account scope: `OPENAI_ORG_ID`, `OPENAI_PROJECT`, `GOOGLE_CLOUD_PROJECT`, `AWS_PROFILE`, `AWS_REGION`
/// - Provider switching: `CLAUDE_CODE_USE_BEDROCK`, `CLAUDE_CODE_USE_VERTEX`, `GOOGLE_GENAI_USE_VERTEXAI`
/// - Credential locations (other than [`AUTH_PROFILE_ENV`], whose path appears in labels): `XDG_CONFIG_HOME`, `HOME`
///
/// Excluded: `TOKENS` (limits such as `MAX_THINKING_TOKENS`), `PROXY` (only changes the route), and `MODEL` (a choice within the
/// same account). Launch commands and arguments are also ignored (not env vars; swapping a version would split rows,
/// and wrappers that add credentials inside a command are invisible to mycoder anyway).
const CREDENTIAL_WORDS: &[&str] = &[
    // Credentials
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
    "HEADER",
    "HEADERS",
    // Endpoints
    "URL",
    "URI",
    "ENDPOINT",
    "HOST",
    // Account scope
    "ORG",
    "ORGANIZATION",
    "PROJECT",
    "ACCOUNT",
    "PROFILE",
    "TENANT",
    "REGION",
    // Provider switching
    "BEDROCK",
    "VERTEX",
    "VERTEXAI",
    "AZURE",
    // Credential locations
    "HOME",
    "CONFIG",
];

/// Whether an env var name is auth-related ([`CREDENTIAL_WORDS`]). The two location paths are held in `profile` and excluded.
fn is_credential_variable(name: &str) -> bool {
    !AUTH_PROFILE_ENV.contains(&name)
        && name
            .to_ascii_uppercase()
            .split('_')
            .any(|word| CREDENTIAL_WORDS.contains(&word))
}

/// Salt for the fingerprint (per-process random number). Prevents brute-force checking of secret candidates from the short
/// fingerprint shown in the UI. The value is not stored, so the fingerprint may change after a restart.
fn fingerprint_salt() -> &'static RandomState {
    static SALT: OnceLock<RandomState> = OnceLock::new();
    SALT.get_or_init(RandomState::new)
}

/// Fingerprint of auth-related env vars (names and values). `None` if none exist. Values only pass through a hash and
/// are never retained.
fn credential_fingerprint(env: &BTreeMap<String, String>) -> Option<u64> {
    let credentials: Vec<(&String, &String)> = env
        .iter()
        .filter(|(name, value)| !value.is_empty() && is_credential_variable(name))
        .collect();
    (!credentials.is_empty()).then(|| fingerprint_salt().hash_one(&credentials))
}

impl UsageKey {
    /// Local, default auth location.
    pub fn local(agent: impl Into<SharedString>) -> Self {
        Self {
            agent: agent.into(),
            host: SharedString::default(),
            profile: SharedString::default(),
            credential_fingerprint: None,
            connection: None,
        }
    }

    /// Built from where the agent runs ([`host_label`]) and the configured auth environment (`agent_servers.<id>.env`);
    /// does not call Host (it is also called during rendering).
    pub fn for_agent(agent: SharedString, host: SharedString, cx: &App) -> Self {
        // Added agents (H1) are looked up in the same list (the key is built from the same overrides as `start_session`).
        let candidate = settings::agent_by_label(cx, agent.as_ref());
        let agent_override = candidate
            .as_ref()
            .and_then(|candidate| crate::agent_server_override(candidate.id(), cx));
        // Connections are passed only to local agents (same rule as `start_session`).
        let connection = candidate
            .filter(|_| host.is_empty())
            .and_then(|candidate| settings::agent_connection_in(cx, candidate.id()));
        Self::with_override(agent, host, agent_override.as_ref())
            .with_connection(connection.as_ref())
    }

    /// Put a connection into the key (`None` = the agent own login).
    pub(crate) fn with_connection(
        mut self,
        connection: Option<&acp_client::connections::Connection>,
    ) -> Self {
        self.connection = connection.map(|connection| ConnectionTag {
            name: SharedString::from(connection.name.clone()),
            routing: connection.routing_fingerprint(),
        });
        self
    }

    /// Build from a settings override (`agent_servers.<id>`), the implementation of [`Self::for_agent`]. When starting a session,
    /// build it from the same override passed to launch. Only env vars are inspected (location paths and the auth env fingerprint).
    pub(crate) fn with_override(
        agent: SharedString,
        host: SharedString,
        agent_override: Option<&acp_client::AgentOverride>,
    ) -> Self {
        let env = agent_override.map(|agent_override| &agent_override.env);
        let profile = env
            .and_then(|env| {
                AUTH_PROFILE_ENV
                    .iter()
                    .find_map(|key| env.get(*key).cloned())
            })
            .map(SharedString::from)
            .unwrap_or_default();
        Self {
            agent,
            host,
            profile,
            credential_fingerprint: env.and_then(credential_fingerprint),
            connection: None,
        }
    }

    /// Labels: `Claude Code` / `Claude Code · GLM Coding Plan (Z.ai)` (connection) / `Claude Code · dev-box` /
    /// `Claude Code · ~/.claude-work` / `Claude Code · env from settings #1a2b3c` (split by the fingerprint of auth-related env vars;
    /// a location path, if present, is appended so identical labels do not collide). Only the lowest 24 bits of the fingerprint
    /// are shown in hex.
    pub fn label(&self) -> SharedString {
        let mut label = self.agent.to_string();
        let credentials = self.credential_fingerprint.map(|fingerprint| {
            i18n::t!(
                "usage.credential_env",
                "id" => format!("#{:06x}", fingerprint & 0xff_ffff)
            )
        });
        for part in [
            self.connection
                .as_ref()
                .map(|connection| connection.name.as_ref())
                .unwrap_or_default(),
            self.host.as_ref(),
            self.profile.as_ref(),
            credentials.as_deref().unwrap_or_default(),
        ] {
            if !part.is_empty() {
                label.push_str(" · ");
                label.push_str(part);
            }
        }
        SharedString::from(label)
    }
}

impl From<SharedString> for UsageKey {
    fn from(agent: SharedString) -> Self {
        Self::local(agent)
    }
}

impl From<&str> for UsageKey {
    fn from(agent: &str) -> Self {
        Self::local(SharedString::from(agent.to_string()))
    }
}

/// Per-agent ([`UsageKey`] = agent + location + auth environment) last received rate limits
/// (O11, R08, gpui Global).
///
/// Values are per account, so one is shared across threads, processes, and windows for the same key.
/// Not persisted (no stale values after a restart; the status bar shows nothing until a value arrives).
/// **Read with `cx.try_global`**: `default_global` would install an observer (status bar redraw).
#[derive(Debug, Default)]
pub struct UsageLimits {
    agents: BTreeMap<UsageKey, AgentLimits>,
    /// State of a Codex read (shown in the popover).
    pub codex: CodexRead,
    /// Which key the read was for (local Codex × env passed to codex at read time). The loading / failure row and
    /// Reload action appear on that key row (not on a row for a different location or API key).
    pub codex_key: Option<UsageKey>,
    /// Whether codex is on PATH (checked when the popover opens; `None` = not checked yet).
    pub codex_installed: Option<bool>,
    /// Time of the last Codex read (unix ms).
    codex_attempted_at_ms: i64,
}

impl gpui::Global for UsageLimits {}

impl UsageLimits {
    /// Merge an agent notification.
    pub fn record(&mut self, key: impl Into<UsageKey>, limits: RateLimits, now_ms: i64) {
        self.agents
            .entry(key.into())
            .or_default()
            .apply(limits, now_ms);
    }

    pub fn get(&self, key: &UsageKey) -> Option<&AgentLimits> {
        self.agents.get(key)
    }

    /// Agent values for the local default auth environment (no location or auth env var added).
    pub fn agent(&self, agent: &str) -> Option<&AgentLimits> {
        self.get(&UsageKey::from(agent))
    }

    /// Keys with values (ordered by agent name → location → auth location).
    pub fn agents(&self) -> impl Iterator<Item = (&UsageKey, &AgentLimits)> {
        self.agents.iter()
    }

    /// Decide whether to read Codex with `key` (local Codex × env passed to codex), and mark it loading if so
    /// (first half of [`refresh_codex_limits`]). Skip while reading the same key and, unless `force`, within the last
    /// [`CODEX_REFRESH_INTERVAL_MS`]. After changing the auth environment (a different key), do not wait for the previous
    /// key interval (a different account is being read).
    fn begin_codex_read(&mut self, key: &UsageKey, force: bool, now_ms: i64) -> bool {
        let same_key = self.codex_key.as_ref() == Some(key);
        if same_key
            && (self.codex == CodexRead::Loading
                || (!force && now_ms - self.codex_attempted_at_ms < CODEX_REFRESH_INTERVAL_MS))
        {
            return false;
        }
        self.codex = CodexRead::Loading;
        self.codex_key = Some(key.clone());
        self.codex_attempted_at_ms = now_ms;
        true
    }

    /// Codex read finished (second half of [`refresh_codex_limits`]). Values are merged into the key that was read.
    /// If the auth environment was changed during the read and another key was read, the state (loading / failure) belongs
    /// to that key, so do not overwrite it with this older read result.
    fn finish_codex_read(
        &mut self,
        key: UsageKey,
        result: anyhow::Result<RateLimits>,
        now_ms: i64,
    ) {
        let current = self.codex_key.as_ref() == Some(&key);
        match result {
            Ok(snapshot) => {
                self.record(key, snapshot, now_ms);
                if current {
                    self.codex = CodexRead::Idle;
                }
            }
            Err(error) => {
                eprintln!("could not read Codex usage limits: {error:#}");
                if current {
                    self.codex = CodexRead::Failed(SharedString::from(format!("{error:#}")));
                }
            }
        }
    }
}

/// Codex label (the `AgentKind` display name, spelled the same as a thread `agent`).
pub fn codex_label() -> &'static str {
    acp_client::AGENTS
        .iter()
        .find(|agent| agent.id == "codex")
        .map(|agent| agent.label)
        .unwrap_or("Codex")
}

/// Local Codex key (using the current `agent_servers.codex` env, the one passed to `codex app-server`).
pub fn local_codex_key(cx: &App) -> UsageKey {
    UsageKey::for_agent(
        SharedString::from(codex_label()),
        SharedString::default(),
        cx,
    )
}

/// Ask `codex app-server` for Codex five-hour and weekly windows (**only when the usage popover is opened**, O11).
///
/// Does nothing if codex is not on PATH. Skips while reading and, unless `force`, within the last
/// [`CODEX_REFRESH_INTERVAL_MS`] after a read. No resident process and no periodic execution.
/// `agent_servers.codex.env` from `settings.json` (`CODEX_HOME`, etc.) is passed exactly as it is to the agent
/// (so the same account is seen). Values are merged into the key of the env passed (local Codex × location and auth env fingerprint),
/// preserving R08.
pub fn refresh_codex_limits(force: bool, cx: &mut App) {
    // Display verification (`MYCODER_USAGE_PROBE`) does not launch real codex (it would reach out using the user account).
    #[cfg(debug_assertions)]
    if std::env::var_os("MYCODER_USAGE_PROBE").is_some() {
        return;
    }
    // Do not launch Codex when it was disabled (O16); treat it as not installed and show no usage row.
    let codex =
        acp_client::find_in_path("codex").filter(|_| settings::get(cx).agent_enabled("codex"));
    let now = crate::now_unix_ms();
    // Build the key from the same settings as the env passed to codex, before reading (even if settings change during the read,
    // values are merged into the key of the env that was read, so values from different environments are not mixed).
    let agent_override = crate::agent_server_override("codex", cx);
    let key = UsageKey::with_override(
        SharedString::from(codex_label()),
        SharedString::default(),
        agent_override.as_ref(),
    );
    let limits = cx.default_global::<UsageLimits>();
    limits.codex_installed = Some(codex.is_some());
    let Some(codex) = codex else {
        return;
    };
    if !limits.begin_codex_read(&key, force, now) {
        return;
    }
    let env = agent_override
        .map(|agent_override| agent_override.env)
        .unwrap_or_default();
    let read = cx
        .background_executor()
        .spawn(async move { acp_client::codex_limits::read_codex_rate_limits(&codex, &env) });
    cx.spawn(async move |cx| {
        let result = read.await;
        cx.update(|cx| {
            cx.default_global::<UsageLimits>()
                .finish_codex_read(key, result, crate::now_unix_ms());
        });
    })
    .detach();
}

/// Dev only: put Codex values directly into storage (`MYCODER_USAGE_PROBE`, offscreen verification of O11).
/// **Does not launch codex app-server**. Sets the received time to three minutes ago (to render "received N minutes ago").
#[cfg(debug_assertions)]
pub fn debug_seed_codex_limits(cx: &mut App) {
    use acp_client::usage::WindowUsage;
    let now_ms = crate::now_unix_ms();
    let now_secs = now_ms / 1000;
    let key = local_codex_key(cx);
    let limits = cx.default_global::<UsageLimits>();
    limits.codex_installed = Some(true);
    limits.codex_key = Some(key.clone());
    limits.record(
        key,
        RateLimits {
            status: None,
            windows: vec![
                WindowUsage {
                    window: LimitWindow::FiveHour,
                    used_percent: Some(12.0),
                    resets_at: Some(now_secs + 3 * 3_600 + 40 * 60),
                },
                WindowUsage {
                    window: LimitWindow::Weekly,
                    used_percent: Some(30.0),
                    resets_at: Some(now_secs + 6 * 86_400),
                },
            ],
        },
        now_ms - 3 * 60_000,
    );
}

/// Dev only: set only the Codex read state (`MYCODER_USAGE_PROBE`, renders the loading / failure row).
#[cfg(debug_assertions)]
pub fn debug_set_codex_read(read: CodexRead, cx: &mut App) {
    let key = local_codex_key(cx);
    let limits = cx.default_global::<UsageLimits>();
    limits.codex_installed = Some(true);
    limits.codex_key = Some(key);
    limits.codex = read;
}

/// Dev only: put values for another key of the same Claude Code (SSH host, a different location, or differing auth env — location + env)
/// (`MYCODER_USAGE_PROBE=keys`, verifies R08 labels). Does not connect over SSH. Env values are fake and
/// only a fingerprint remains in the key.
#[cfg(debug_assertions)]
pub fn debug_seed_other_keys(cx: &mut App) {
    use acp_client::usage::WindowUsage;
    let now_ms = crate::now_unix_ms();
    let now_secs = now_ms / 1000;
    let claude = || SharedString::from("Claude Code");
    let with_env = |pairs: &[(&str, &str)]| acp_client::AgentOverride {
        command: None,
        args: Vec::new(),
        env: pairs
            .iter()
            .map(|(name, value)| (name.to_string(), value.to_string()))
            .collect(),
    };
    let keys = [
        (
            UsageKey {
                host: SharedString::from("dev-box"),
                ..UsageKey::local(claude())
            },
            9.0,
            12,
        ),
        (
            UsageKey::with_override(
                claude(),
                SharedString::default(),
                Some(&with_env(&[("CLAUDE_CONFIG_DIR", "~/.claude-work")])),
            ),
            67.0,
            40,
        ),
        (
            UsageKey::with_override(
                claude(),
                SharedString::default(),
                Some(&with_env(&[(
                    "CLAUDE_CODE_OAUTH_TOKEN",
                    "probe-not-a-real-token",
                )])),
            ),
            23.0,
            5,
        ),
        // A long path written by account switching (O14) + endpoint: a width that truncates the middle of the label.
        (
            UsageKey::with_override(
                claude(),
                SharedString::default(),
                Some(&with_env(&[
                    (
                        "CLAUDE_CONFIG_DIR",
                        "/Users/me/Library/Application Support/mycoder/accounts/claude/account-2",
                    ),
                    ("ANTHROPIC_BASE_URL", "https://gateway.example.invalid"),
                ])),
            ),
            51.0,
            25,
        ),
    ];
    let limits = cx.default_global::<UsageLimits>();
    for (key, percent, minutes_ago) in keys {
        limits.record(
            key,
            RateLimits {
                status: None,
                windows: vec![WindowUsage {
                    window: LimitWindow::FiveHour,
                    used_percent: Some(percent),
                    resets_at: Some(now_secs + 2 * 3_600),
                }],
            },
            now_ms - minutes_ago * 60_000,
        );
    }
}

// ── Display ──

/// Window name (long form, for the popover). Unknown window names are shown with the agent spelling as is.
pub fn window_label(window: &LimitWindow) -> SharedString {
    SharedString::from(match window {
        LimitWindow::FiveHour => i18n::t!("usage.window_five_hour"),
        LimitWindow::Weekly => i18n::t!("usage.window_weekly"),
        LimitWindow::Named(name) => match name.as_str() {
            "seven_day_opus" => i18n::t!("usage.window_opus"),
            "seven_day_sonnet" => i18n::t!("usage.window_sonnet"),
            "seven_day_overage_included" => i18n::t!("usage.window_weekly_extra"),
            "overage" => i18n::t!("usage.window_extra"),
            other => other.to_string(),
        },
        LimitWindow::Minutes(minutes) => match split_duration(*minutes) {
            Duration::Days(days) => i18n::t!("usage.window_days", "days" => days),
            Duration::Hours(hours) => i18n::t!("usage.window_hours", "hours" => hours),
            Duration::Minutes(minutes) => {
                i18n::t!("usage.window_minutes", "minutes" => minutes)
            }
        },
    })
}

/// Window name (short form, for the status bar; e.g. `5h` / `1w`).
pub fn window_short_label(window: &LimitWindow) -> SharedString {
    SharedString::from(match window {
        LimitWindow::FiveHour => i18n::t!("usage.window_five_hour_short"),
        LimitWindow::Weekly => i18n::t!("usage.window_weekly_short"),
        LimitWindow::Named(name) => match name.as_str() {
            "seven_day_opus" => i18n::t!("usage.window_opus_short"),
            "seven_day_sonnet" => i18n::t!("usage.window_sonnet_short"),
            "seven_day_overage_included" => i18n::t!("usage.window_weekly_extra_short"),
            "overage" => i18n::t!("usage.window_extra_short"),
            other => other.to_string(),
        },
        LimitWindow::Minutes(minutes) => match split_duration(*minutes) {
            Duration::Days(days) => i18n::t!("usage.window_days_short", "days" => days),
            Duration::Hours(hours) => i18n::t!("usage.window_hours_short", "hours" => hours),
            Duration::Minutes(minutes) => {
                i18n::t!("usage.window_minutes_short", "minutes" => minutes)
            }
        },
    })
}

/// Express a window length in a unit that divides it evenly (days → hours → minutes).
enum Duration {
    Days(u64),
    Hours(u64),
    Minutes(u64),
}

fn split_duration(minutes: u64) -> Duration {
    if minutes > 0 && minutes.is_multiple_of(1_440) {
        Duration::Days(minutes / 1_440)
    } else if minutes > 0 && minutes.is_multiple_of(60) {
        Duration::Hours(minutes / 60)
    } else {
        Duration::Minutes(minutes)
    }
}

/// Usage percentage display (integer %).
pub fn percent_label(used_percent: f64) -> String {
    format!("{:.0}%", used_percent)
}

/// One status bar line (e.g. `5h 42% · 1w 18%`).
pub fn headline_label(headline: &[(LimitWindow, f64)]) -> SharedString {
    SharedString::from(
        headline
            .iter()
            .map(|(window, percent)| {
                format!("{} {}", window_short_label(window), percent_label(*percent))
            })
            .collect::<Vec<_>>()
            .join(" · "),
    )
}

/// Time until reset (e.g. "resets in 2h 13m"). After that, "Reset".
pub fn resets_in_label(resets_at: i64, now_secs: i64) -> SharedString {
    let remaining = resets_at - now_secs;
    if remaining <= 0 {
        return SharedString::from(i18n::t!("usage.reset_done"));
    }
    // Round minutes up (never show "0 minutes left").
    let minutes = (remaining + 59) / 60;
    // Omit units with a zero remainder (never "6 days 0 hours").
    let (days, hours) = (minutes / (24 * 60), minutes % (24 * 60) / 60);
    let time = if minutes < 60 {
        i18n::t!("usage.duration_minutes", "minutes" => minutes)
    } else if minutes < 24 * 60 && minutes % 60 == 0 {
        i18n::t!("usage.duration_hours_only", "hours" => minutes / 60)
    } else if minutes < 24 * 60 {
        i18n::t!("usage.duration_hours", "hours" => minutes / 60, "minutes" => minutes % 60)
    } else if hours == 0 {
        i18n::t!("usage.duration_days_only", "days" => days)
    } else {
        i18n::t!("usage.duration_days", "days" => days, "hours" => hours)
    };
    SharedString::from(i18n::t!("usage.resets_in", "time" => time))
}

/// Token count (e.g. `850` / `23.4k` / `1.25M`).
pub fn tokens_label(tokens: i64) -> String {
    let tokens = tokens.max(0) as f64;
    if tokens < 1_000.0 {
        format!("{tokens:.0}")
    } else if tokens < 1_000_000.0 {
        format!("{:.1}k", tokens / 1_000.0)
    } else {
        format!("{:.2}M", tokens / 1_000_000.0)
    }
}

/// Display of a total computed from reports. With no reports at all show `—` (do not conclude zero); if only some turns
/// reported, prefix `≥` (unreported amounts were not added, so it is a lower bound, R08).
pub fn reported_total_label(total: Option<String>, reported_turns: i64, turns: i64) -> String {
    match total {
        None => "—".to_string(),
        Some(total) if reported_turns < turns => format!("≥ {total}"),
        Some(total) => total,
    }
}

/// Amount in USD (e.g. `$0.37`; less than one cent is `<$0.01`).
pub fn usd_label(amount: f64) -> String {
    if amount > 0.0 && amount < 0.005 {
        "<$0.01".to_string()
    } else {
        format!("${:.2}", amount.max(0.0))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// R08: even for the same agent, do not mix values across SSH hosts or auth locations.
    #[test]
    fn limits_are_kept_apart_per_host_and_profile() {
        use acp_client::usage::WindowUsage;
        let window = |percent: f64| RateLimits {
            status: None,
            windows: vec![WindowUsage {
                window: LimitWindow::FiveHour,
                used_percent: Some(percent),
                resets_at: Some(9_999_999_999),
            }],
        };
        let mut limits = UsageLimits::default();
        let local = UsageKey::local("Claude Code");
        let remote = UsageKey {
            host: "dev-box".into(),
            ..UsageKey::local("Claude Code")
        };
        let work = UsageKey {
            profile: "~/.claude-work".into(),
            ..UsageKey::local("Claude Code")
        };
        limits.record(local.clone(), window(10.0), 1);
        limits.record(remote.clone(), window(90.0), 2);
        limits.record(work.clone(), window(50.0), 3);
        let percent = |key: &UsageKey| {
            limits.get(key).expect("has a value").windows[0]
                .used_percent
                .expect("usage percentage")
        };
        assert_eq!(percent(&local), 10.0);
        assert_eq!(
            percent(&remote),
            90.0,
            "SSH host values are not mixed with local ones"
        );
        assert_eq!(
            percent(&work),
            50.0,
            "a different auth location is also not mixed"
        );
        assert_eq!(limits.agents().count(), 3);
        assert_eq!(remote.label().as_ref(), "Claude Code · dev-box");
        assert_eq!(work.label().as_ref(), "Claude Code · ~/.claude-work");
        assert_eq!(
            limits
                .agent("Claude Code")
                .map(|limits| limits.received_at_ms),
            Some(1),
            "lookup by name alone uses the local default location"
        );
    }
    use acp_client::usage::WindowUsage;

    fn window(window: LimitWindow, percent: Option<f64>, resets_at: Option<i64>) -> WindowUsage {
        WindowUsage {
            window,
            used_percent: percent,
            resets_at,
        }
    }

    /// Override with only the env from `agent_servers.<id>` (the same shape as `type: registry`).
    fn with_env(pairs: &[(&str, &str)]) -> acp_client::AgentOverride {
        acp_client::AgentOverride {
            command: None,
            args: Vec::new(),
            env: pairs
                .iter()
                .map(|(name, value)| (name.to_string(), value.to_string()))
                .collect(),
        }
    }

    fn claude_key(host: &str, pairs: &[(&str, &str)]) -> UsageKey {
        UsageKey::with_override(
            SharedString::from("Claude Code"),
            SharedString::from(host.to_string()),
            Some(&with_env(pairs)),
        )
    }

    /// R08: even without a location path, differing auth env vars (API key, token, base URL, etc.) produce a
    /// different key and values are not mixed. Same env means the same key (shared across threads). Env vars unrelated to
    /// auth do not split the key.
    #[test]
    fn limits_are_kept_apart_per_credential_env() {
        let first = claude_key("", &[("ANTHROPIC_API_KEY", "sk-ant-first")]);
        let second = claude_key("", &[("ANTHROPIC_API_KEY", "sk-ant-second")]);
        assert_ne!(first, second, "different API key env means a different key");
        assert!(first.profile.is_empty() && second.profile.is_empty());
        assert_eq!(
            first,
            claude_key("", &[("ANTHROPIC_API_KEY", "sk-ant-first")]),
            "same env means the same key"
        );

        let mut limits = UsageLimits::default();
        let at = |percent: f64| RateLimits {
            status: Some(LimitStatus::Allowed),
            windows: vec![window(LimitWindow::FiveHour, Some(percent), Some(5_000))],
        };
        limits.record(first.clone(), at(12.0), 10);
        limits.record(second.clone(), at(91.0), 20);
        assert_eq!(
            limits.get(&first).map(|limits| limits.headline(100)),
            Some(vec![(LimitWindow::FiveHour, 12.0)])
        );
        assert_eq!(
            limits.get(&second).map(|limits| limits.headline(100)),
            Some(vec![(LimitWindow::FiveHour, 91.0)]),
            "a notification for one does not change the other"
        );
        assert!(
            limits.agent("Claude Code").is_none(),
            "nothing is merged into the default environment key"
        );
        assert_eq!(limits.agents().count(), 2);

        // The same applies to tokens (subscription login) and endpoints. With both a location path and env vars, split on both.
        assert_ne!(
            claude_key("", &[("CLAUDE_CODE_OAUTH_TOKEN", "first")]),
            claude_key("", &[("CLAUDE_CODE_OAUTH_TOKEN", "second")])
        );
        assert_ne!(
            claude_key("", &[("ANTHROPIC_BASE_URL", "https://a.example")]),
            claude_key("", &[("ANTHROPIC_BASE_URL", "https://b.example")])
        );
        assert_ne!(
            claude_key(
                "",
                &[("CLAUDE_CONFIG_DIR", "/w"), ("ANTHROPIC_API_KEY", "first")]
            ),
            claude_key(
                "",
                &[("CLAUDE_CONFIG_DIR", "/w"), ("ANTHROPIC_API_KEY", "second")]
            )
        );
        // With only non-auth env vars, the key is the same as the default (nothing appended to the label). Empty-valued env vars count the same.
        let tuned = claude_key("", &[("MAX_THINKING_TOKENS", "10000"), ("DEBUG", "1")]);
        assert_eq!(tuned, UsageKey::local("Claude Code"));
        assert_eq!(tuned.label().as_ref(), "Claude Code");
        assert_eq!(
            claude_key("", &[("ANTHROPIC_API_KEY", "")]),
            UsageKey::local("Claude Code")
        );
        // With only a location path, there is no fingerprint and the label is unchanged.
        let work = claude_key("", &[("CLAUDE_CONFIG_DIR", "~/.claude-work")]);
        assert_eq!(work.credential_fingerprint, None);
        assert_eq!(work.label().as_ref(), "Claude Code · ~/.claude-work");
    }

    /// R08: keys never hold or reveal secret values (not in Debug or labels). Only a short fingerprint is shown
    /// (`#` plus six hex digits). Location paths and SSH hosts are shown as is.
    #[test]
    fn a_credential_fingerprint_does_not_carry_the_secret() {
        let secret = "sk-ant-api03-do-not-show-this-value";
        let keyed = claude_key(
            "dev-box",
            &[
                ("ANTHROPIC_API_KEY", secret),
                ("CLAUDE_CONFIG_DIR", "/Users/me/.claude-work"),
            ],
        );
        let label = keyed.label();
        let shown = format!("{keyed:?} {label}");
        assert!(!shown.contains(secret), "{shown}");
        assert!(!shown.contains("do-not-show"), "{shown}");
        assert!(
            label.starts_with("Claude Code · dev-box · /Users/me/.claude-work · settings env #"),
            "{label}"
        );
        let id = label.rsplit('#').next().expect("fingerprint display");
        assert!(
            id.len() == 6 && id.chars().all(|character| character.is_ascii_hexdigit()),
            "{label}"
        );

        // With no location path and only a fingerprint, show just "env from settings #…".
        let only = UsageKey::with_override(
            SharedString::from("Codex"),
            SharedString::default(),
            Some(&with_env(&[("OPENAI_API_KEY", secret)])),
        );
        assert!(
            only.label().starts_with("Codex · settings env #"),
            "{}",
            only.label()
        );
        assert!(!format!("{only:?} {}", only.label()).contains(secret));
    }

    /// R08: a Codex read merges into the key it read. If a new read is started right after changing the auth environment,
    /// an older read started before the change may finish later; it must not overwrite the new key state (loading / failure / Reload row).
    ///
    #[test]
    fn a_stale_codex_read_does_not_overwrite_the_new_key() {
        let codex_key = |pairs: &[(&str, &str)]| {
            UsageKey::with_override(
                SharedString::from("Codex"),
                SharedString::default(),
                Some(&with_env(pairs)),
            )
        };
        let work = codex_key(&[("CODEX_HOME", "/tmp/codex-work")]);
        let keyed = codex_key(&[("OPENAI_API_KEY", "sk-second")]);
        let at = |percent: f64| RateLimits {
            status: None,
            windows: vec![window(LimitWindow::FiveHour, Some(percent), Some(9_000))],
        };
        let percent = |limits: &UsageLimits, key: &UsageKey| {
            limits
                .get(key)
                .and_then(|limits| limits.windows.first())
                .and_then(|reading| reading.used_percent)
        };

        // Change env during an old read, then read again with the new environment (do not wait for the interval).
        let mut limits = UsageLimits::default();
        assert!(limits.begin_codex_read(&work, false, 1_000));
        assert!(
            !limits.begin_codex_read(&work, false, 2_000),
            "do not merge into the same key while it is being read"
        );
        assert!(
            limits.begin_codex_read(&keyed, false, 3_000),
            "right after changing env, read the new key without waiting for the previous read"
        );
        assert_eq!(limits.codex_key.as_ref(), Some(&keyed));

        // The old read succeeds later: values go to the old key; the new key stays loading.
        limits.finish_codex_read(work.clone(), Ok(at(40.0)), 4_000);
        assert_eq!(limits.codex, CodexRead::Loading);
        assert_eq!(limits.codex_key.as_ref(), Some(&keyed));
        assert_eq!(percent(&limits, &work), Some(40.0));
        assert_eq!(
            percent(&limits, &keyed),
            None,
            "old values do not become the new key values"
        );

        // When the new read finishes, values go to the new key and the state returns to normal.
        limits.finish_codex_read(keyed.clone(), Ok(at(10.0)), 5_000);
        assert_eq!(limits.codex, CodexRead::Idle);
        assert_eq!(percent(&limits, &keyed), Some(10.0));
        assert_eq!(percent(&limits, &work), Some(40.0));
        assert!(
            !limits.begin_codex_read(&keyed, false, 6_000),
            "do not reread the same key within 60 seconds"
        );
        assert!(
            limits.begin_codex_read(&keyed, true, 6_000),
            "Reload does not wait"
        );

        // Even if the old read fails later, do not show failure on the new key row; show failures for the current key.
        let mut limits = UsageLimits::default();
        assert!(limits.begin_codex_read(&work, false, 1_000));
        assert!(limits.begin_codex_read(&keyed, false, 2_000));
        limits.finish_codex_read(work.clone(), Err(anyhow::anyhow!("stale failure")), 3_000);
        assert_eq!(limits.codex, CodexRead::Loading);
        assert!(limits.get(&work).is_none(), "failure leaves no values");
        limits.finish_codex_read(
            keyed.clone(),
            Err(anyhow::anyhow!("authentication required")),
            4_000,
        );
        assert_eq!(
            limits.codex,
            CodexRead::Failed(SharedString::from("authentication required"))
        );
        assert_eq!(limits.codex_key.as_ref(), Some(&keyed));
    }

    /// Scope of env vars included in the fingerprint ([`CREDENTIAL_WORDS`]): credentials, endpoints, account scope,
    /// provider switching, and credential locations are included; limits and routing env vars are excluded. The two whose paths
    /// appear in labels are held in `profile` and excluded.
    #[test]
    fn credential_variables_are_told_from_other_env() {
        for name in [
            "ANTHROPIC_API_KEY",
            "ANTHROPIC_AUTH_TOKEN",
            "CLAUDE_CODE_OAUTH_TOKEN",
            "ANTHROPIC_BASE_URL",
            "ANTHROPIC_CUSTOM_HEADERS",
            "OPENAI_API_KEY",
            "OPENAI_BASE_URL",
            "OPENAI_ORG_ID",
            "OPENAI_PROJECT",
            "CODEX_API_KEY",
            "AWS_PROFILE",
            "AWS_ACCESS_KEY_ID",
            "AWS_SECRET_ACCESS_KEY",
            "AWS_SESSION_TOKEN",
            "AWS_REGION",
            "CLAUDE_CODE_USE_BEDROCK",
            "CLAUDE_CODE_USE_VERTEX",
            "ANTHROPIC_VERTEX_PROJECT_ID",
            "GOOGLE_APPLICATION_CREDENTIALS",
            "GOOGLE_GENAI_USE_VERTEXAI",
            "GEMINI_API_KEY",
            "GH_TOKEN",
            "GITHUB_TOKEN",
            "DASHSCOPE_API_KEY",
            "XAI_API_KEY",
            "AZURE_OPENAI_ENDPOINT",
            "XDG_CONFIG_HOME",
            "HOME",
        ] {
            assert!(is_credential_variable(name), "{name} is auth-related");
        }
        for name in [
            "MAX_THINKING_TOKENS",
            "CLAUDE_CODE_MAX_OUTPUT_TOKENS",
            "DEBUG",
            "DISABLE_TELEMETRY",
            "NODE_OPTIONS",
            "HTTPS_PROXY",
            "ANTHROPIC_MODEL",
            "BASH_DEFAULT_TIMEOUT_MS",
            "CLAUDE_CONFIG_DIR",
            "CODEX_HOME",
        ] {
            assert!(
                !is_credential_variable(name),
                "{name} is excluded from the fingerprint"
            );
        }
    }

    /// Per-turn cost = delta of the conversation cumulative total. The baseline survives process restarts; a decrease means a reset (`/clear`);
    /// with no known baseline, the first value is used only as the baseline, not counted.
    #[test]
    fn turn_cost_is_the_difference_of_the_running_total() {
        let mut meter = CostMeter::default();
        meter.start_fresh();
        meter.observe_total(0.25);
        meter.observe_tokens(TurnTokens {
            total: 1_000,
            ..TurnTokens::default()
        });
        let first = meter.take_turn().expect("first turn");
        assert_eq!(first.tokens.map(|tokens| tokens.total), Some(1_000));
        assert!((first.cost_usd.expect("cost") - 0.25).abs() < 1e-9);
        assert_eq!(first.session_total_usd, Some(0.25));
        assert_eq!(meter.take_turn(), None, "empties after writing");

        // Next turn in the same conversation (the baseline persists even after restarting and resuming the agent).
        assert!(!meter.needs_stored_total());
        meter.observe_total(0.75);
        let second = meter.take_turn().expect("second turn");
        assert!((second.cost_usd.expect("cost") - 0.5).abs() < 1e-9);
        assert_eq!(
            second.tokens, None,
            "a turn with no token report is unreported, not zero (R08)"
        );

        // A decreased total means a reset; the current value becomes the new amount.
        meter.observe_total(0.1);
        assert!((meter.take_turn().expect("3").cost_usd.expect("cost") - 0.1).abs() < 1e-9);

        // Conversation resumed after restart: the ledger total is the baseline.
        let mut resumed = CostMeter::default();
        assert!(resumed.needs_stored_total());
        resumed.resume_from(Some(5.0));
        resumed.observe_total(5.4);
        assert!(
            (resumed
                .take_turn()
                .expect("resumed")
                .cost_usd
                .expect("cost")
                - 0.4)
                .abs()
                < 1e-9
        );

        // Do not count the first value when no baseline is known (not even in the ledger); count from the next one.
        let mut unknown = CostMeter::default();
        unknown.resume_from(None);
        unknown.observe_total(12.0);
        assert_eq!(
            unknown.take_turn(),
            None,
            "do not put the entire past total into one turn"
        );
        unknown.observe_total(12.3);
        assert!((unknown.take_turn().expect("next").cost_usd.expect("cost") - 0.3).abs() < 1e-9);
    }

    /// The 80% test uses the displayed integer percentage (so it matches the visible number).
    #[test]
    fn near_limit_follows_the_displayed_percent() {
        assert!(!is_near_limit(79.4));
        assert!(is_near_limit(79.6));
        assert!(is_near_limit(80.0));
        assert!(is_near_limit(100.0));
        assert_eq!(percent_label(79.6), "80%");
    }

    /// Replace per window. The status bar shows only five-hour, weekly, and other near-limit windows; reset ones are hidden.
    #[test]
    fn limits_merge_per_window_and_pick_the_headline() {
        let mut limits = UsageLimits::default();
        limits.record(
            "Claude Code",
            RateLimits {
                status: Some(LimitStatus::Allowed),
                windows: vec![
                    window(LimitWindow::Weekly, Some(18.0), Some(2_000)),
                    window(LimitWindow::FiveHour, Some(42.0), Some(1_000)),
                    window(
                        LimitWindow::Named("seven_day_opus".into()),
                        Some(30.0),
                        Some(2_000),
                    ),
                ],
            },
            10,
        );
        // A notification for only the representative window (five-hour) does not clear other windows.
        limits.record(
            "Claude Code",
            RateLimits {
                status: None,
                windows: vec![window(LimitWindow::FiveHour, Some(44.0), None)],
            },
            20,
        );
        let claude = limits.agent("Claude Code").expect("has a value");
        assert_eq!(
            claude.headline(500),
            vec![(LimitWindow::FiveHour, 44.0), (LimitWindow::Weekly, 18.0)],
            "five-hour first, then weekly; the Opus weekly window is under 80% and is hidden"
        );
        assert_eq!(claude.windows[0].received_at_ms, 20);
        assert_eq!(
            claude.windows[1].received_at_ms, 10,
            "received time is per window"
        );
        assert!(!claude.near_limit(500));
        assert_eq!(
            headline_label(&claude.headline(500)).as_ref(),
            "5h 44% · 7d 18%"
        );

        // Other windows above 80% are also shown. A reset five-hour window disappears.
        limits.record(
            "Claude Code",
            RateLimits {
                status: Some(LimitStatus::Warning),
                windows: vec![window(
                    LimitWindow::Named("seven_day_opus".into()),
                    Some(91.0),
                    Some(2_000),
                )],
            },
            30,
        );
        let claude = limits.agent("Claude Code").expect("has a value");
        assert_eq!(
            claude.headline(1_500),
            vec![
                (LimitWindow::Weekly, 18.0),
                (LimitWindow::Named("seven_day_opus".into()), 91.0)
            ]
        );
        assert!(claude.near_limit(1_500));
        assert!(limits.agent("Codex").is_none(), "separate per agent");
    }

    /// Blocked state lasts until the full window resets. A window whose reset time changed also gets a fresh usage percentage.
    #[test]
    fn a_rejection_lasts_until_the_window_resets() {
        let mut limits = UsageLimits::default();
        limits.record(
            "Claude Code",
            RateLimits {
                status: Some(LimitStatus::Rejected),
                windows: vec![window(LimitWindow::FiveHour, Some(100.0), Some(1_000))],
            },
            10,
        );
        let claude = limits.agent("Claude Code").expect("has a value");
        assert!(claude.blocked(999));
        assert!(!claude.blocked(1_000), "not blocked after the reset time");
        assert!(
            claude.headline(1_000).is_empty(),
            "do not show reset values"
        );

        // A notification for the next period (new reset time, no usage yet) must not keep the old 100%.
        limits.record(
            "Claude Code",
            RateLimits {
                status: Some(LimitStatus::Allowed),
                windows: vec![window(LimitWindow::FiveHour, None, Some(19_000))],
            },
            20,
        );
        let claude = limits.agent("Claude Code").expect("has a value");
        assert_eq!(claude.windows[0].used_percent, None);
        assert!(!claude.blocked(1_500));
    }

    /// Display assembly (tests use the default en locale; the locale is global state, so do not switch it).
    #[test]
    fn labels_for_windows_durations_and_amounts() {
        assert_eq!(window_short_label(&LimitWindow::Weekly).as_ref(), "7d");
        assert_eq!(
            window_label(&LimitWindow::Named("seven_day_opus".into())).as_ref(),
            "Weekly (Opus)"
        );
        assert_eq!(
            window_label(&LimitWindow::Named("mystery".into())).as_ref(),
            "mystery",
            "unknown names keep their spelling"
        );
        assert_eq!(
            window_label(&LimitWindow::Minutes(120)).as_ref(),
            "2-hour window"
        );
        assert_eq!(
            window_short_label(&LimitWindow::Minutes(2_880)).as_ref(),
            "2d"
        );
        assert_eq!(
            window_short_label(&LimitWindow::Minutes(45)).as_ref(),
            "45m"
        );
        assert_eq!(
            resets_in_label(1_000 + 2 * 3_600 + 13 * 60, 1_000).as_ref(),
            "resets in 2h 13m"
        );
        assert_eq!(
            resets_in_label(1_030, 1_000).as_ref(),
            "resets in 1m",
            "minutes round up (no 0 minutes)"
        );
        assert_eq!(
            resets_in_label(1_000 + 4 * 86_400 + 3 * 3_600, 1_000).as_ref(),
            "resets in 4d 3h"
        );
        assert_eq!(
            resets_in_label(1_000 + 6 * 86_400 + 30, 1_000).as_ref(),
            "resets in 6d",
            "do not say 0 hours"
        );
        assert_eq!(
            resets_in_label(1_000 + 3 * 3_600, 1_000).as_ref(),
            "resets in 3h"
        );
        assert_eq!(resets_in_label(900, 1_000).as_ref(), "Reset");
        assert_eq!(tokens_label(850), "850");
        assert_eq!(tokens_label(23_400), "23.4k");
        assert_eq!(tokens_label(1_250_000), "1.25M");
        assert_eq!(usd_label(0.374), "$0.37");
        assert_eq!(usd_label(0.001), "<$0.01");
        assert_eq!(usd_label(0.0), "$0.00");
        // Do not write 0 for unreported values (R08).
        assert_eq!(reported_total_label(Some("4.0k".into()), 2, 2), "4.0k");
        assert_eq!(
            reported_total_label(Some("4.0k".into()), 1, 2),
            "≥ 4.0k",
            "a total reported for only some turns is a lower bound"
        );
        assert_eq!(
            reported_total_label(None, 0, 2),
            "—",
            "no reports at all means —, not 0"
        );
    }
}
