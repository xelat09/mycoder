//! connections — pass **connections** (which model API to reach, under whose account) to agents (issue #38 H3).
//!
//! The connection side of the "agent × connection" two-axis destination model. The endpoint (format and base URL) comes from settings.json's
//! `connections` (**user layer only** — `settings_core::USER_ONLY_KEYS`), and API keys live in the OS keychain
//! ([`secrets`]). **mycoder itself never calls the API with these keys** — it only passes them when launching an agent
//! (issue #38 §5-1). Models are still chosen from the agent's advertisements (mycoder holds no model names).
//!
//! How it's passed differs per agent ([`Harness`]):
//! - **Claude Code** (claude-agent-acp): if it advertises `agentCapabilities.providers`, send `providers/set`
//!   before `session/new` / `session/load` (`providerId: "main"`, key in the `Authorization` header).
//!   The adapter puts this value into both Claude Code's env and settings (so the repo's `.claude/settings.json` env
//!   can't override it). Older adapters that don't advertise it are relaunched with `ANTHROPIC_BASE_URL` / `ANTHROPIC_AUTH_TOKEN`.
//!   Only Anthropic-compatible endpoints are supported (the adapter doesn't accept `openai`).
//! - **DeepSeek Harness** (`dsh-acp`): passes to DeepSeek's route (Anthropic Messages endpoint) via `DSH_PROVIDER` /
//!   `DEEPSEEK_API_KEY` / `DEEPSEEK_BASE_URL`. dsh doesn't read `OPENAI_BASE_URL` / `ANTHROPIC_BASE_URL` (other providers' endpoints
//!   are configured in dsh's own profiles), and has no `providers/set`, so it only receives DeepSeek API connections.
//! - **OpenCode**: only when the preset matches a built-in OpenCode provider (a models.dev id), pass the key via that
//!   provider's environment variable, and use `OPENCODE_CONFIG_CONTENT` (stronger than the repo's `opencode.json`)
//!   `enabled_providers` to restrict it to that provider = don't expose models from other connections. The endpoint is OpenCode's
//!   default, so connections with a changed base URL aren't passed (their endpoint can't be honored).
//!
//! Other agents don't receive connections because the method is unknown (Pi awaits a separate task's research). **Remote
//! agents (started over SSH) don't receive them either** — keys never leave the local machine (out of scope for H3; the caller blocks this).
//! This module knows neither the UI nor the settings schema (same approach as `mcp` / `preset`).

pub mod secrets;

use crate::{Agent, CustomLaunch};
use acp::v1::schema as v1;
use agent_client_protocol as acp;
use std::collections::BTreeMap;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};

/// API format.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Protocol {
    /// Anthropic Messages API compatible (what Claude Code speaks).
    Anthropic,
    /// OpenAI Chat Completions compatible.
    OpenAi,
}

/// Which header carries the key for an Anthropic-compatible endpoint (per each provider's Claude Code instructions).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AnthropicAuth {
    /// `Authorization: Bearer <key>` (Claude Code's `ANTHROPIC_AUTH_TOKEN`). Most providers' instructions.
    Bearer,
    /// `x-api-key: <key>` (Claude Code's `ANTHROPIC_API_KEY`; Kimi Code's instructions). With `providers/set`,
    /// the adapter always adds `Authorization: Bearer acp-proxy`, so put the same key in both headers.
    ApiKey,
}

/// Built-in OpenCode providers (models.dev id and the environment variable that holds the key).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OpenCodeProvider {
    pub id: &'static str,
    pub key_env: &'static str,
}

/// Connection preset (chosen by Settings' "Add Connection"; fills in the base URL and format).
///
/// URLs and key-header choices were verified on 2026-10-02 against each provider's Claude Code / OpenAI SDK
/// instructions page (`docs`). If anything changes, only this table needs updating (settings.json keeps the URL chosen at the time). Even for the same provider,
/// pay-as-you-go and coding-plan endpoints/keys can differ (Kimi, Qwen), so give them separate presets (mixing causes 401).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Preset {
    /// Spelling written to `connections.<id>.preset` in settings.json.
    pub id: &'static str,
    /// Name shown in the list (each provider's product name, untranslated). `None` = generic preset (the UI names it via i18n).
    pub name: Option<&'static str>,
    /// Anthropic-compatible endpoint (the form placed in Claude Code's `ANTHROPIC_BASE_URL`; `/v1/messages` is appended).
    pub anthropic: Option<&'static str>,
    /// OpenAI-compatible endpoint (exactly the `base_url` from each provider's instructions).
    pub openai: Option<&'static str>,
    pub anthropic_auth: AnthropicAuth,
    /// Whether a key is required (local Ollama and generic compatible APIs can be empty).
    pub needs_key: bool,
    /// Token passed to the agent for keyless connections (Claude Code falls back to a saved login if nothing is present).
    pub placeholder_token: Option<&'static str>,
    pub opencode: Option<OpenCodeProvider>,
    /// Link to each provider's instructions (shown in the settings UI).
    pub docs: &'static str,
}

impl Preset {
    /// Default endpoint per format.
    pub fn base_url(&self, protocol: Protocol) -> Option<&'static str> {
        match protocol {
            Protocol::Anthropic => self.anthropic,
            Protocol::OpenAi => self.openai,
        }
    }

    /// Formats selectable with this preset (Anthropic-compatible first).
    pub fn protocols(&self) -> Vec<Protocol> {
        [Protocol::Anthropic, Protocol::OpenAi]
            .into_iter()
            .filter(|protocol| self.base_url(*protocol).is_some())
            .collect()
    }
}

/// Generic OpenAI-compatible (the user writes the endpoint).
pub const OPENAI_COMPATIBLE: &str = "openai-compatible";
/// Generic Anthropic-compatible (the user writes the endpoint).
pub const ANTHROPIC_COMPATIBLE: &str = "anthropic-compatible";
/// DeepSeek API preset (the only connection passable to DeepSeek Harness).
pub const DEEPSEEK: &str = "deepseek";

/// List of presets (ordering in Settings' "Add Connection").
pub const PRESETS: &[Preset] = &[
    Preset {
        id: "zai-coding-plan",
        name: Some("GLM Coding Plan (Z.ai)"),
        anthropic: Some("https://api.z.ai/api/anthropic"),
        openai: Some("https://api.z.ai/api/coding/paas/v4"),
        anthropic_auth: AnthropicAuth::Bearer,
        needs_key: true,
        placeholder_token: None,
        opencode: Some(OpenCodeProvider {
            id: "zai-coding-plan",
            key_env: "ZHIPU_API_KEY",
        }),
        docs: "https://docs.z.ai/devpack/tool/claude",
    },
    Preset {
        id: "kimi-code",
        name: Some("Kimi Code"),
        anthropic: Some("https://api.kimi.ai/coding/"),
        openai: Some("https://api.kimi.ai/coding/v1"),
        anthropic_auth: AnthropicAuth::ApiKey,
        needs_key: true,
        placeholder_token: None,
        opencode: Some(OpenCodeProvider {
            id: "kimi-code-plan-global",
            key_env: "KIMI_API_KEY",
        }),
        docs: "https://www.kimi.com/code/docs/third-party-tools/claude-code.html",
    },
    Preset {
        id: "moonshot",
        name: Some("Kimi API (Moonshot)"),
        anthropic: Some("https://api.moonshot.ai/anthropic"),
        openai: Some("https://api.moonshot.ai/v1"),
        anthropic_auth: AnthropicAuth::Bearer,
        needs_key: true,
        placeholder_token: None,
        opencode: Some(OpenCodeProvider {
            id: "moonshotai",
            key_env: "MOONSHOT_API_KEY",
        }),
        docs: "https://platform.kimi.ai/docs/guide/claude-code-kimi",
    },
    Preset {
        id: "minimax",
        name: Some("MiniMax"),
        anthropic: Some("https://api.minimax.io/anthropic"),
        openai: Some("https://api.minimax.io/v1"),
        anthropic_auth: AnthropicAuth::Bearer,
        needs_key: true,
        placeholder_token: None,
        opencode: Some(OpenCodeProvider {
            id: "minimax",
            key_env: "MINIMAX_API_KEY",
        }),
        docs: "https://platform.minimax.io/docs/coding-plan/claude-code",
    },
    Preset {
        id: "qwen-coding-plan",
        name: Some("Qwen Coding Plan (Alibaba Cloud)"),
        anthropic: Some("https://coding-intl.dashscope.aliyuncs.com/apps/anthropic"),
        openai: Some("https://coding-intl.dashscope.aliyuncs.com/v1"),
        anthropic_auth: AnthropicAuth::Bearer,
        needs_key: true,
        placeholder_token: None,
        opencode: Some(OpenCodeProvider {
            id: "alibaba-coding-plan",
            key_env: "ALIBABA_CODING_PLAN_API_KEY",
        }),
        docs: "https://www.alibabacloud.com/help/en/model-studio/coding-plan",
    },
    Preset {
        id: "qwen",
        name: Some("Qwen API (Alibaba Cloud Model Studio)"),
        anthropic: Some("https://dashscope-intl.aliyuncs.com/apps/anthropic"),
        openai: Some("https://dashscope-intl.aliyuncs.com/compatible-mode/v1"),
        anthropic_auth: AnthropicAuth::Bearer,
        needs_key: true,
        placeholder_token: None,
        opencode: Some(OpenCodeProvider {
            id: "alibaba",
            key_env: "DASHSCOPE_API_KEY",
        }),
        docs: "https://www.alibabacloud.com/help/en/model-studio/claude-code",
    },
    Preset {
        id: "mimo",
        name: Some("Xiaomi MiMo"),
        anthropic: Some("https://api.xiaomimimo.com/anthropic"),
        openai: Some("https://api.xiaomimimo.com/v1"),
        anthropic_auth: AnthropicAuth::Bearer,
        needs_key: true,
        placeholder_token: None,
        opencode: Some(OpenCodeProvider {
            id: "xiaomi",
            key_env: "XIAOMI_API_KEY",
        }),
        docs: "https://mimo.mi.com/docs/en-US/tokenplan/integration/claudecode",
    },
    Preset {
        id: DEEPSEEK,
        name: Some("DeepSeek API"),
        anthropic: Some("https://api.deepseek.com/anthropic"),
        openai: Some("https://api.deepseek.com"),
        anthropic_auth: AnthropicAuth::Bearer,
        needs_key: true,
        placeholder_token: None,
        opencode: Some(OpenCodeProvider {
            id: "deepseek",
            key_env: "DEEPSEEK_API_KEY",
        }),
        docs: "https://api-docs.deepseek.com/quick_start/agent_integrations/claude_code",
    },
    Preset {
        id: "openrouter",
        name: Some("OpenRouter"),
        anthropic: Some("https://openrouter.ai/api"),
        openai: Some("https://openrouter.ai/api/v1"),
        anthropic_auth: AnthropicAuth::Bearer,
        needs_key: true,
        placeholder_token: None,
        opencode: Some(OpenCodeProvider {
            id: "openrouter",
            key_env: "OPENROUTER_API_KEY",
        }),
        docs: "https://openrouter.ai/docs/cookbook/coding-agents/claude-code-integration",
    },
    Preset {
        id: "ollama",
        name: Some("Ollama"),
        anthropic: Some("http://localhost:11434"),
        openai: Some("http://localhost:11434/v1"),
        anthropic_auth: AnthropicAuth::Bearer,
        needs_key: false,
        placeholder_token: Some("ollama"),
        opencode: None,
        docs: "https://docs.ollama.com/integrations/claude-code",
    },
    Preset {
        id: OPENAI_COMPATIBLE,
        name: None,
        anthropic: None,
        openai: Some(""),
        anthropic_auth: AnthropicAuth::Bearer,
        needs_key: false,
        placeholder_token: Some("mycoder"),
        opencode: None,
        docs: "",
    },
    Preset {
        id: ANTHROPIC_COMPATIBLE,
        name: None,
        anthropic: Some(""),
        openai: None,
        anthropic_auth: AnthropicAuth::Bearer,
        needs_key: false,
        placeholder_token: Some("mycoder"),
        opencode: None,
        docs: "",
    },
];

/// Look up a preset by id. Unknown ids (hand-written or removed in a later version) return `None`.
pub fn preset(id: &str) -> Option<&'static Preset> {
    PRESETS.iter().find(|preset| preset.id == id)
}

/// One connection (in acp_client terms, mapped from `connections.<id>` by the settings layer). Doesn't hold the key.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Connection {
    /// Key in `connections` (also used as the keychain item name).
    pub id: String,
    /// Name shown in lists, pills, and notifications.
    pub name: String,
    /// Preset id (unknown ids are treated as a generic compatible API).
    pub preset: String,
    pub protocol: Protocol,
    pub base_url: String,
}

impl Connection {
    pub fn preset(&self) -> Option<&'static Preset> {
        preset(&self.preset)
    }

    /// Whether a key is required (only presets that explicitly say so are keyless).
    pub fn needs_key(&self) -> bool {
        self.preset().is_none_or(|preset| preset.needs_key)
    }

    /// Whether the endpoint still matches the preset default (the user hasn't changed the base URL). Ignores a trailing `/`.
    pub fn uses_preset_url(&self) -> bool {
        let trim = |url: &str| url.trim().trim_end_matches('/').to_string();
        self.preset()
            .and_then(|preset| preset.base_url(self.protocol))
            .is_some_and(|url| !url.is_empty() && trim(url) == trim(&self.base_url))
    }

    /// Fingerprint of the endpoint-defining fields (id, preset, format, base URL). Keeps model lists and usage keys from
    /// mixing with stale data when a connection is edited.
    pub fn routing_fingerprint(&self) -> u64 {
        let mut hasher = std::hash::DefaultHasher::new();
        self.hash(&mut hasher);
        hasher.finish()
    }
}

/// Whether the string is a valid base URL to pass (starts with `http://` or `https://` and has a host).
/// The settings UI checks this before saving (the adapter's `providers/set` expects the same form).
pub fn is_valid_base_url(url: &str) -> bool {
    let url = url.trim();
    let rest = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"));
    rest.is_some_and(|rest| {
        let host = rest.split(['/', '?', '#']).next().unwrap_or_default();
        !host.is_empty() && !host.starts_with(':') && !rest.contains(char::is_whitespace)
    })
}

/// Whether the string is a valid connection id (used as a keychain item name, so only alphanumerics and `-`, `_`, `.`).
pub fn is_valid_connection_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id
            .chars()
            .all(|character| character.is_ascii_alphanumeric() || "-_.".contains(character))
}

/// Agents that can receive connections (only those with a known passing method).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Harness {
    ClaudeCode,
    OpenCode,
    DeepSeekHarness,
}

/// Why a connection can't be passed to an agent (the UI words it).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    /// This agent only supports a different API format.
    Protocol { needed: Protocol },
    /// DeepSeek Harness only accepts DeepSeek API connections (other endpoints are chosen in dsh's own config).
    OnlyDeepSeek,
    /// A preset that doesn't match a built-in OpenCode provider (a hand-written compatible API or Ollama).
    NotAnOpenCodeProvider,
    /// A connection with a changed base URL (OpenCode connects to its own default endpoint, so the changed endpoint can't be honored).
    CustomUrlForOpenCode,
    /// The key isn't in the keychain.
    MissingKey,
}

impl std::fmt::Display for Refusal {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Refusal::Protocol { needed } => {
                write!(
                    formatter,
                    "agent that only accepts {needed:?}-compatible endpoints"
                )
            }
            Refusal::OnlyDeepSeek => {
                write!(
                    formatter,
                    "only pass DeepSeek API connections to DeepSeek Harness"
                )
            }
            Refusal::NotAnOpenCodeProvider => {
                write!(
                    formatter,
                    "connection that doesn't match a built-in OpenCode provider"
                )
            }
            Refusal::CustomUrlForOpenCode => {
                write!(
                    formatter,
                    "don't pass connections with a changed base URL to OpenCode"
                )
            }
            Refusal::MissingKey => write!(formatter, "the key isn't in the keychain"),
        }
    }
}

impl std::error::Error for Refusal {}

/// The agent refused `providers/set` (issue #38 H3). No session is open. The UI words this
/// (`Display` is for logs).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderRejected {
    /// Connection name.
    pub connection: String,
    /// Reason returned by the agent (e.g., `-32602 Invalid params: …`).
    pub reason: String,
}

impl std::fmt::Display for ProviderRejected {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            formatter,
            "couldn't pass connection \"{}\" via providers/set: {}",
            self.connection, self.reason
        )
    }
}

impl std::error::Error for ProviderRejected {}

/// Command name of the DeepSeek Harness ACP adapter (`@openma/deepseek-harness-acp`).
const DEEPSEEK_HARNESS_COMMAND: &str = "dsh-acp";

impl Harness {
    /// Determine from the agent kind: built-ins by id; added agents by their launch command name
    /// (DeepSeek Harness is added by the user via `agent_servers` in H1, so its id is user-defined).
    pub fn of(agent: &Agent) -> Option<Harness> {
        match agent {
            Agent::Builtin(kind) => match kind.id {
                "claude" => Some(Harness::ClaudeCode),
                "opencode" => Some(Harness::OpenCode),
                _ => None,
            },
            Agent::Custom(custom) => match &custom.launch {
                CustomLaunch::Command { command, .. } => {
                    let name = Path::new(command)
                        .file_stem()
                        .and_then(|stem| stem.to_str())
                        .unwrap_or_default();
                    (name == DEEPSEEK_HARNESS_COMMAND).then_some(Harness::DeepSeekHarness)
                }
                CustomLaunch::Registry { .. } => None,
            },
        }
    }

    /// Whether this connection can be passed (key presence isn't checked yet).
    pub fn accepts(self, connection: &Connection) -> Result<(), Refusal> {
        match self {
            Harness::ClaudeCode => match connection.protocol {
                Protocol::Anthropic => Ok(()),
                Protocol::OpenAi => Err(Refusal::Protocol {
                    needed: Protocol::Anthropic,
                }),
            },
            // dsh's DeepSeek route speaks the Anthropic Messages endpoint (`DEEPSEEK_BASE_URL`).
            Harness::DeepSeekHarness if connection.preset != DEEPSEEK => Err(Refusal::OnlyDeepSeek),
            Harness::DeepSeekHarness => match connection.protocol {
                Protocol::Anthropic => Ok(()),
                Protocol::OpenAi => Err(Refusal::Protocol {
                    needed: Protocol::Anthropic,
                }),
            },
            Harness::OpenCode => {
                if connection
                    .preset()
                    .and_then(|preset| preset.opencode)
                    .is_none()
                {
                    Err(Refusal::NotAnOpenCodeProvider)
                } else if !connection.uses_preset_url() {
                    Err(Refusal::CustomUrlForOpenCode)
                } else {
                    Ok(())
                }
            }
        }
    }

    /// Build the connection to attach to the launch. `key` is the value read from the keychain (`None` is fine for keyless connections).
    pub fn launch(
        self,
        connection: &Connection,
        key: Option<&str>,
    ) -> Result<ConnectionLaunch, Refusal> {
        self.accepts(connection)?;
        let preset = connection.preset();
        let key = key.map(str::trim).filter(|key| !key.is_empty());
        let key = match (key, connection.needs_key()) {
            (Some(key), _) => key.to_string(),
            (None, true) => return Err(Refusal::MissingKey),
            (None, false) => preset
                .and_then(|preset| preset.placeholder_token)
                .unwrap_or("mycoder")
                .to_string(),
        };
        let base_url = connection.base_url.trim().to_string();
        let mut launch = ConnectionLaunch {
            name: connection.name.clone(),
            provider: None,
            env: BTreeMap::new(),
        };
        match self {
            Harness::ClaudeCode => {
                let auth = preset
                    .map(|preset| preset.anthropic_auth)
                    .unwrap_or(AnthropicAuth::Bearer);
                // Put the key in `Authorization` (this replaces the adapter's `Bearer acp-proxy`).
                // For endpoints using `x-api-key`, put the same key in both headers (just send the same key to the same endpoint).
                let mut headers =
                    BTreeMap::from([("Authorization".to_string(), format!("Bearer {key}"))]);
                if auth == AnthropicAuth::ApiKey {
                    headers.insert("x-api-key".to_string(), key.clone());
                }
                launch.provider = Some(ProviderRoute {
                    base_url: base_url.clone(),
                    headers,
                });
                // Fallback for older adapters without the advertisement. As with `providers/set`, clear other endpoints and credentials
                // before setting the endpoint and key (don't send the local `ANTHROPIC_API_KEY` to another provider).
                for name in CLAUDE_ROUTING_ENV {
                    launch.env.insert(name.to_string(), String::new());
                }
                launch
                    .env
                    .insert("CLAUDE_CODE_USE_BEDROCK".to_string(), "0".to_string());
                launch
                    .env
                    .insert("CLAUDE_CODE_USE_VERTEX".to_string(), "0".to_string());
                launch
                    .env
                    .insert("ANTHROPIC_BASE_URL".to_string(), base_url);
                let key_variable = match auth {
                    AnthropicAuth::Bearer => "ANTHROPIC_AUTH_TOKEN",
                    AnthropicAuth::ApiKey => "ANTHROPIC_API_KEY",
                };
                launch.env.insert(key_variable.to_string(), key);
            }
            Harness::DeepSeekHarness => {
                // Launch env takes precedence over dsh's saved credentials (per dsh's README priority).
                launch
                    .env
                    .insert("DSH_PROVIDER".to_string(), DEEPSEEK.to_string());
                launch.env.insert("DEEPSEEK_BASE_URL".to_string(), base_url);
                launch.env.insert("DEEPSEEK_API_KEY".to_string(), key);
            }
            Harness::OpenCode => {
                let Some(provider) = preset.and_then(|preset| preset.opencode) else {
                    return Err(Refusal::NotAnOpenCodeProvider);
                };
                launch.env.insert(provider.key_env.to_string(), key);
                launch.env.insert(
                    "OPENCODE_CONFIG_CONTENT".to_string(),
                    serde_json::json!({ "enabled_providers": [provider.id] }).to_string(),
                );
            }
        }
        Ok(launch)
    }
}

/// Env vars that determine Claude Code's endpoint and credentials (clear them all when passing a connection, matching the adapter's
/// `createEnvForProvider` resetRouting).
const CLAUDE_ROUTING_ENV: &[&str] = &[
    "ANTHROPIC_BASE_URL",
    "ANTHROPIC_BEDROCK_BASE_URL",
    "ANTHROPIC_VERTEX_BASE_URL",
    "ANTHROPIC_VERTEX_PROJECT_ID",
    "CLOUD_ML_REGION",
    "AWS_REGION",
    "ANTHROPIC_API_KEY",
    "ANTHROPIC_AUTH_TOKEN",
    "ANTHROPIC_CUSTOM_HEADERS",
    "CLAUDE_CODE_OAUTH_TOKEN",
];

/// Endpoint passed via `providers/set` (`providerId` is `main`, the only provider in claude-agent-acp).
#[derive(Clone, PartialEq, Eq)]
pub struct ProviderRoute {
    pub base_url: String,
    /// Headers carrying the key (each call replaces all headers = send the full set every time).
    pub headers: BTreeMap<String, String>,
}

/// Id of the only provider in claude-agent-acp.
pub const PROVIDER_ID: &str = "main";

impl ProviderRoute {
    /// Params for `providers/set` (built with the ACP schema types, so spellings aren't hand-written).
    pub fn set_request(&self) -> v1::SetProviderRequest {
        v1::SetProviderRequest::new(
            PROVIDER_ID,
            v1::LlmProtocol::Anthropic,
            self.base_url.clone(),
        )
        .headers(
            self.headers
                .iter()
                .map(|(name, value)| (name.clone(), value.clone()))
                .collect(),
        )
    }
}

impl std::fmt::Debug for ProviderRoute {
    /// Don't print header values (keys) — keep them out of logs and panic messages.
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ProviderRoute")
            .field("base_url", &self.base_url)
            .field("headers", &self.headers.keys().collect::<Vec<_>>())
            .finish()
    }
}

/// Connection attached to a launch (`SessionPreferences::connection`). It contains the key, so `Debug` prints only the name.
#[derive(Clone, PartialEq, Eq)]
pub struct ConnectionLaunch {
    /// Connection name (shown in notifications).
    pub name: String,
    /// Endpoint passed via `providers/set` (Claude Code). If `Some`, launch without env first; if the agent
    /// advertises `agentCapabilities.providers`, send it before `session/new` / `session/load`. If it doesn't advertise,
    /// relaunch with `env` added.
    pub provider: Option<ProviderRoute>,
    /// Environment variables added at launch (fallback when `provider` wasn't advertised).
    pub env: BTreeMap<String, String>,
}

impl std::fmt::Debug for ConnectionLaunch {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ConnectionLaunch")
            .field("name", &self.name)
            .field("provider", &self.provider)
            .field("env", &self.env.keys().collect::<Vec<_>>())
            .finish()
    }
}

/// Whether a variable is **not read** from the repo's `.mycoder/task.env` in sessions that receive a connection.
///
/// task.env belongs to the repo and is injected verbatim into the agent process. In a process that receives a connection key,
/// don't read variables that can change the destination, transport, or loaded code (they could hijack the key):
/// endpoints and credentials (`ANTHROPIC_*`, `OPENAI_*`, `OPENCODE_*`, `CLAUDE_CODE_*`, and provider-specific key vars),
/// proxies and certificates (`HTTPS_PROXY`, `NODE_EXTRA_CA_CERTS`, …), and code injected at runtime (`NODE_OPTIONS`,
/// `LD_PRELOAD`, `DYLD_*`, …). Connection variables are applied after task.env, so same-named vars are overwritten.
pub fn guarded_from_task_env(name: &str) -> bool {
    const PREFIXES: &[&str] = &[
        "ANTHROPIC_",
        "OPENAI_",
        "OPENCODE_",
        "CLAUDE_CODE_",
        "DEEPSEEK_",
        "DSH_",
        "DYLD_",
    ];
    const NAMES: &[&str] = &[
        "CLAUDE_CONFIG_DIR",
        "HTTP_PROXY",
        "HTTPS_PROXY",
        "ALL_PROXY",
        "NO_PROXY",
        "NODE_EXTRA_CA_CERTS",
        "NODE_TLS_REJECT_UNAUTHORIZED",
        "SSL_CERT_FILE",
        "SSL_CERT_DIR",
        "REQUESTS_CA_BUNDLE",
        "CURL_CA_BUNDLE",
        "NODE_OPTIONS",
        "NODE_PATH",
        "LD_PRELOAD",
        "LD_LIBRARY_PATH",
        "BUN_OPTIONS",
    ];
    let upper = name.to_ascii_uppercase();
    PREFIXES.iter().any(|prefix| upper.starts_with(prefix))
        || NAMES.contains(&upper.as_str())
        || PRESETS.iter().any(|preset| {
            preset
                .opencode
                .is_some_and(|provider| provider.key_env == upper)
        })
}

/// Fingerprint of an agent's login (key for model-list caching, issue #38 H3). Changes when login or settings change.
///
/// Only the **mtime and size** of login/config files are inspected; credential contents aren't read (except Claude Code's
/// `.claude.json`, where a non-credential account id is read — macOS logins live in the keychain, so the file
/// doesn't change). `env` is the env passed at launch (`CLAUDE_CONFIG_DIR` / `CODEX_HOME` can change the
/// location, and that location is used). Only for local agents, since it inspects local files.
pub fn login_fingerprint(agent_id: &str, env: &BTreeMap<String, String>) -> u64 {
    let mut hasher = std::hash::DefaultHasher::new();
    agent_id.hash(&mut hasher);
    for path in login_files(agent_id, env) {
        path.hash(&mut hasher);
        match std::fs::metadata(&path) {
            Ok(metadata) => {
                metadata.len().hash(&mut hasher);
                metadata.modified().ok().hash(&mut hasher);
            }
            Err(_) => 0u8.hash(&mut hasher),
        }
    }
    if agent_id == "claude" {
        claude_account(env).hash(&mut hasher);
    }
    hasher.finish()
}

/// The location variable (if present in `env`) or the default location under the home directory.
fn config_root(env: &BTreeMap<String, String>, variable: &str, default: &str) -> Option<PathBuf> {
    match env.get(variable).filter(|value| !value.is_empty()) {
        Some(value) => Some(PathBuf::from(value)),
        None => std::env::var_os(variable)
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
            .or_else(|| paths::home_dir().map(|home| home.join(default))),
    }
}

/// Login and config files that can change the model list (missing ones are listed too = creating one changes the fingerprint).
fn login_files(agent_id: &str, env: &BTreeMap<String, String>) -> Vec<PathBuf> {
    let home = paths::home_dir();
    let under_home = |relative: &str| home.as_ref().map(|home| home.join(relative));
    let files: Vec<Option<PathBuf>> = match agent_id {
        "claude" => {
            let root = config_root(env, "CLAUDE_CONFIG_DIR", ".claude");
            vec![
                root.as_ref().map(|root| root.join(".credentials.json")),
                root.as_ref().map(|root| root.join("settings.json")),
            ]
        }
        "codex" => {
            let root = config_root(env, "CODEX_HOME", ".codex");
            vec![
                root.as_ref().map(|root| root.join("auth.json")),
                root.as_ref().map(|root| root.join("config.toml")),
            ]
        }
        "opencode" => {
            let data = config_root(env, "XDG_DATA_HOME", ".local/share");
            let config = config_root(env, "XDG_CONFIG_HOME", ".config");
            vec![
                data.as_ref().map(|root| root.join("opencode/auth.json")),
                config
                    .as_ref()
                    .map(|root| root.join("opencode/opencode.json")),
                config
                    .as_ref()
                    .map(|root| root.join("opencode/opencode.jsonc")),
            ]
        }
        "copilot" => vec![
            under_home(".copilot/config.json"),
            under_home(".config/gh/hosts.yml"),
        ],
        "qwen" => vec![under_home(".qwen/settings.json"), under_home(".qwen/.env")],
        "kimi" => vec![
            under_home(".kimi-code/config.toml"),
            under_home(".kimi-code/credentials.json"),
        ],
        "grok" => vec![
            under_home(".grok/config.toml"),
            under_home(".grok/credentials.json"),
        ],
        _ => Vec::new(),
    };
    files.into_iter().flatten().collect()
}

/// Account Claude Code is logged into (only the `oauthAccount` id from `.claude.json`).
/// `.claude.json` is rewritten on every launch (launch count, etc.), so use the account id rather than mtime.
fn claude_account(env: &BTreeMap<String, String>) -> Option<(String, String)> {
    let path = match env
        .get("CLAUDE_CONFIG_DIR")
        .filter(|value| !value.is_empty())
    {
        Some(root) => PathBuf::from(root).join(".claude.json"),
        None => paths::home_dir()?.join(".claude.json"),
    };
    let text = std::fs::read_to_string(path).ok()?;
    let value: serde_json::Value = serde_json::from_str(&text).ok()?;
    let account = value.get("oauthAccount")?;
    let field = |name: &str| {
        account
            .get(name)
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default()
            .to_string()
    };
    Some((field("accountUuid"), field("organizationUuid")))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn connection(preset: &str, protocol: Protocol, base_url: &str) -> Connection {
        Connection {
            id: "c".into(),
            name: "Connection".into(),
            preset: preset.into(),
            protocol,
            base_url: base_url.into(),
        }
    }

    fn glm() -> Connection {
        connection(
            "zai-coding-plan",
            Protocol::Anthropic,
            "https://api.z.ai/api/anthropic",
        )
    }

    /// Claude Code: `providers/set` endpoint and key headers, plus env for non-advertising adapters (clear other endpoints and credentials
    /// before setting them = don't send the local `ANTHROPIC_API_KEY` to another provider).
    #[test]
    fn claude_code_gets_a_provider_route_and_an_env_fallback() {
        let launch = Harness::ClaudeCode
            .launch(&glm(), Some(" sk-test-key "))
            .expect("can pass");
        let route = launch.provider.as_ref().expect("passed via providers/set");
        assert_eq!(route.base_url, "https://api.z.ai/api/anthropic");
        assert_eq!(route.headers["Authorization"], "Bearer sk-test-key");
        let request = serde_json::to_value(route.set_request()).expect("JSON");
        assert_eq!(
            request,
            serde_json::json!({ "providerId": "main", "apiType": "anthropic",
                                "baseUrl": "https://api.z.ai/api/anthropic",
                                "headers": { "Authorization": "Bearer sk-test-key" } })
        );
        assert_eq!(
            launch.env["ANTHROPIC_BASE_URL"],
            "https://api.z.ai/api/anthropic"
        );
        assert_eq!(launch.env["ANTHROPIC_AUTH_TOKEN"], "sk-test-key");
        assert_eq!(launch.env["ANTHROPIC_API_KEY"], "", "clear the local key");
        assert_eq!(launch.env["CLAUDE_CODE_OAUTH_TOKEN"], "");
        assert_eq!(launch.env["CLAUDE_CODE_USE_BEDROCK"], "0");
        // Debug doesn't print the key.
        let debug = format!("{launch:?}");
        assert!(!debug.contains("sk-test-key"), "{debug}");
    }

    /// Kimi Code uses an `x-api-key` endpoint: `providers/set` puts the same key in both headers, and
    /// env for non-advertising adapters passes it via `ANTHROPIC_API_KEY` (`ANTHROPIC_AUTH_TOKEN` is cleared).
    #[test]
    fn an_api_key_endpoint_gets_the_key_in_both_headers() {
        let kimi = connection(
            "kimi-code",
            Protocol::Anthropic,
            "https://api.kimi.ai/coding/",
        );
        let launch = Harness::ClaudeCode
            .launch(&kimi, Some("kk"))
            .expect("can pass");
        let route = launch.provider.as_ref().expect("providers/set");
        assert_eq!(route.headers["Authorization"], "Bearer kk");
        assert_eq!(route.headers["x-api-key"], "kk");
        assert_eq!(launch.env["ANTHROPIC_API_KEY"], "kk");
        assert_eq!(launch.env["ANTHROPIC_AUTH_TOKEN"], "");
    }

    #[test]
    fn each_harness_takes_only_the_protocol_it_speaks() {
        let openai = connection(DEEPSEEK, Protocol::OpenAi, "https://api.deepseek.com");
        assert_eq!(
            Harness::ClaudeCode.accepts(&openai),
            Err(Refusal::Protocol {
                needed: Protocol::Anthropic
            })
        );
        // DeepSeek Harness only uses DeepSeek API's Anthropic Messages endpoint (dsh's DeepSeek route).
        assert_eq!(
            Harness::DeepSeekHarness.accepts(&glm()),
            Err(Refusal::OnlyDeepSeek)
        );
        assert_eq!(
            Harness::DeepSeekHarness.accepts(&openai),
            Err(Refusal::Protocol {
                needed: Protocol::Anthropic
            })
        );
        let deepseek = connection(
            DEEPSEEK,
            Protocol::Anthropic,
            "https://api.deepseek.com/anthropic",
        );
        let launch = Harness::DeepSeekHarness
            .launch(&deepseek, Some("sk-ds"))
            .expect("can pass");
        assert!(launch.provider.is_none(), "passed via env");
        assert_eq!(launch.env["DSH_PROVIDER"], "deepseek");
        assert_eq!(
            launch.env["DEEPSEEK_BASE_URL"],
            "https://api.deepseek.com/anthropic"
        );
        assert_eq!(launch.env["DEEPSEEK_API_KEY"], "sk-ds");
        assert!(
            !launch.env.contains_key("OPENAI_BASE_URL"),
            "dsh doesn't read it"
        );
    }

    /// OpenCode: pass the key via the built-in provider's variable and restrict it to that provider. Connections with a changed
    /// base URL and those that don't match an OpenCode provider aren't passed.
    #[test]
    fn opencode_takes_presets_it_knows_with_their_own_url() {
        let launch = Harness::OpenCode
            .launch(&glm(), Some("zk"))
            .expect("can pass");
        assert_eq!(launch.env["ZHIPU_API_KEY"], "zk");
        let config: serde_json::Value =
            serde_json::from_str(&launch.env["OPENCODE_CONFIG_CONTENT"]).expect("JSON");
        assert_eq!(
            config,
            serde_json::json!({ "enabled_providers": ["zai-coding-plan"] })
        );
        let edited = connection(
            "zai-coding-plan",
            Protocol::Anthropic,
            "https://open.bigmodel.cn/api/anthropic",
        );
        assert_eq!(
            Harness::OpenCode.accepts(&edited),
            Err(Refusal::CustomUrlForOpenCode)
        );
        let custom = connection(
            OPENAI_COMPATIBLE,
            Protocol::OpenAi,
            "https://llm.example/v1",
        );
        assert_eq!(
            Harness::OpenCode.accepts(&custom),
            Err(Refusal::NotAnOpenCodeProvider)
        );
    }

    /// Don't launch when a connection requires a key but none is present (don't silently use the user's own login). Keyless
    /// Ollama receives a fixed token so it won't ask for a login.
    #[test]
    fn a_missing_key_is_refused_unless_the_preset_needs_none() {
        assert_eq!(
            Harness::ClaudeCode.launch(&glm(), None),
            Err(Refusal::MissingKey)
        );
        assert_eq!(
            Harness::ClaudeCode.launch(&glm(), Some("  ")),
            Err(Refusal::MissingKey)
        );
        let ollama = connection("ollama", Protocol::Anthropic, "http://localhost:11434");
        let launch = Harness::ClaudeCode.launch(&ollama, None).expect("can pass");
        assert_eq!(launch.env["ANTHROPIC_AUTH_TOKEN"], "ollama");
    }

    #[test]
    fn base_urls_and_ids_are_checked_before_saving() {
        for good in [
            "https://api.z.ai/api/anthropic",
            "http://localhost:11434",
            "http://127.0.0.1:1234/v1",
        ] {
            assert!(is_valid_base_url(good), "{good}");
        }
        for bad in [
            "",
            "api.z.ai",
            "ftp://x",
            "https://",
            "https://:80",
            "https://a b",
        ] {
            assert!(!is_valid_base_url(bad), "{bad}");
        }
        assert!(is_valid_connection_id("zai-coding-plan-2"));
        assert!(!is_valid_connection_id("a/b"));
        assert!(!is_valid_connection_id(""));
    }

    /// In sessions that receive a connection key, task.env can't set the endpoint, proxies, or injected code.
    #[test]
    fn task_env_cannot_reroute_a_connection() {
        for name in [
            "ANTHROPIC_BASE_URL",
            "anthropic_custom_headers",
            "OPENAI_BASE_URL",
            "OPENCODE_CONFIG",
            "HTTPS_PROXY",
            "https_proxy",
            "NODE_OPTIONS",
            "NODE_EXTRA_CA_CERTS",
            "DYLD_INSERT_LIBRARIES",
            "ZHIPU_API_KEY",
            "DEEPSEEK_API_KEY",
        ] {
            assert!(guarded_from_task_env(name), "{name}");
        }
        for name in ["CARGO_TARGET_DIR", "DATABASE_URL", "RUST_LOG", "PATH"] {
            assert!(!guarded_from_task_env(name), "{name}");
        }
    }

    /// The login fingerprint changes when the location variable or a file changes; contents aren't read.
    #[test]
    fn the_login_fingerprint_follows_the_account_folder() {
        let dir = std::env::temp_dir().join(format!(
            "mycoder_login_fingerprint_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|elapsed| elapsed.as_nanos())
                .unwrap_or(0)
        ));
        let work = dir.join("work");
        let personal = dir.join("personal");
        std::fs::create_dir_all(&work).expect("mkdir");
        std::fs::create_dir_all(&personal).expect("mkdir");
        let env_for = |root: &Path| {
            BTreeMap::from([(
                "CODEX_HOME".to_string(),
                root.to_string_lossy().into_owned(),
            )])
        };
        let before = login_fingerprint("codex", &env_for(&work));
        assert_eq!(
            before,
            login_fingerprint("codex", &env_for(&work)),
            "same inputs give the same fingerprint"
        );
        assert_ne!(before, login_fingerprint("codex", &env_for(&personal)));
        std::fs::write(work.join("auth.json"), "{}").expect("write");
        assert_ne!(
            before,
            login_fingerprint("codex", &env_for(&work)),
            "changes after logging in again"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The preset table is well-formed (ids are unique, endpoints are http(s), and only the two generic presets allow an empty endpoint).
    #[test]
    fn presets_are_well_formed() {
        let mut ids: Vec<&str> = PRESETS.iter().map(|preset| preset.id).collect();
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), PRESETS.len());
        for preset in PRESETS {
            assert!(!preset.protocols().is_empty(), "{}", preset.id);
            let generic = preset.id == OPENAI_COMPATIBLE || preset.id == ANTHROPIC_COMPATIBLE;
            assert_eq!(preset.name.is_none(), generic, "{}", preset.id);
            for protocol in preset.protocols() {
                let url = preset.base_url(protocol).unwrap_or_default();
                assert_eq!(url.is_empty(), generic, "{}", preset.id);
                assert!(generic || is_valid_base_url(url), "{}: {url}", preset.id);
            }
            assert_eq!(
                preset.needs_key,
                preset.placeholder_token.is_none(),
                "{}",
                preset.id
            );
        }
    }
}
