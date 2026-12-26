//! Agent specs: per-built-in authentication, install, and capability data.
//!
//! [`AGENTS`] in `catalog.rs` is the launch row (id, label, executable, npm package, install and
//! login commands). This module adds the knowledge that UI code used to decide by comparing an
//! agent's id or label: authentication traces and status commands, install prerequisites, and
//! capabilities (helper CLI, seat/chat permission modes, usage probe, preset/featured role).
//!
//! There is exactly one [`AgentSpec`] per built-in, looked up with [`AgentKind::spec`]. Existing
//! helpers (`oneshot`, `login_command`, `login_traces`, …) delegate here, so a call site can move
//! from an identity check to a capability query without changing behavior.

use super::*;

/// Authentication hints for one agent (how to tell that it is configured).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct AuthModes {
    /// Environment variables that are enough by themselves (an API key).
    pub ready_env: &'static [&'static str],
    /// Environment variables that hint at a login but are not proof (unverified).
    pub env: &'static [&'static str],
    /// Credential files relative to home (an existing file is a hint, not proof).
    pub files: &'static [&'static str],
    /// CLI command that reports login status. Run only during an explicit refresh: it may take seconds.
    pub status: Option<AuthStatus>,
    /// Whether the vendor's login command finishes without a terminal.
    pub login_in_background: bool,
}

/// A CLI status check (`binary args…`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AuthStatus {
    pub binary: &'static str,
    pub args: &'static [&'static str],
}

/// Install hints beyond [`AgentKind::install_cmd`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct InstallHints {
    /// Tool needed before the built-in install command can run.
    pub prerequisite: Option<InstallPrerequisite>,
    /// The install command is a Unix shell pipeline (`curl … | bash`), not runnable in a Windows terminal.
    pub unix_only: bool,
}

/// Tool the built-in install command needs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InstallPrerequisite {
    Node,
    Uv,
}

/// Which chat session preset an agent's adapter needs.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ChatPreset {
    /// Generic ACP session.
    #[default]
    Standard,
    /// `mycoder-chat` system prompt, build/plan disabled (OpenCode).
    OpenCode,
    /// Codex config (`CODEX_CONFIG`) instead of ACP MCP servers.
    Codex,
}

/// Default permission mode for a new chat thread.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChatModeDefault {
    /// Send no mode; the agent decides.
    None,
    /// The agent's own ACP default mode.
    AcpDefault,
    /// A specific advertised mode id.
    Mode(&'static str),
}

/// How Chat configures one agent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChatProfile {
    /// Key in `chat.permission_modes` (the id Chat has always used for this agent).
    pub permission_key: &'static str,
    /// Mode used when nothing is remembered.
    pub default_permission_mode: ChatModeDefault,
    /// Also read/write the pre-`permission_modes` `chat.permission_mode`.
    pub legacy_permission_mode: bool,
    /// The mode is an advertised config option (`mode`), not an ACP mode: do not send `set_mode`.
    pub mode_is_config: bool,
    /// Session preset needed by the adapter.
    pub preset: ChatPreset,
}

impl ChatProfile {
    /// The Claude-compatible profile. Also the fallback for unknown agents (the behavior before specs).
    pub const FALLBACK: ChatProfile = ChatProfile {
        permission_key: "claude",
        default_permission_mode: ChatModeDefault::AcpDefault,
        legacy_permission_mode: true,
        mode_is_config: false,
        preset: ChatPreset::Standard,
    };
}

impl Default for ChatProfile {
    fn default() -> Self {
        Self::FALLBACK
    }
}

/// What a screen may ask of an agent without naming it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Capabilities {
    /// One-shot CLI template for helper features (`None` = the helper is skipped).
    pub oneshot: Option<&'static str>,
    /// Verified re-login command for expired authentication (`None` = guide the user to the CLI).
    pub relogin_command: Option<&'static str>,
    /// ACP permission mode for seat threads (`None` = keep the agent's default).
    pub seat_permission_mode: Option<&'static str>,
    /// Chat configuration.
    pub chat: ChatProfile,
    /// Always shown in the agent list, even before it is ready.
    pub featured: bool,
    /// The default agent preset.
    pub preset: bool,
}

/// One built-in agent's spec: the catalog row plus data the UI used to infer from its id.
pub struct AgentSpec {
    /// The catalog row this spec describes.
    pub kind: &'static AgentKind,
    /// Authentication hints.
    pub auth: AuthModes,
    /// Install hints.
    pub install: InstallHints,
    /// Capabilities.
    pub capabilities: Capabilities,
}

/// One-shot templates (see [`AgentKind::oneshot`] for the per-CLI notes).
///
/// Claude: prefer the official install location over PATH: an old npm `claude` earlier in PATH used
/// to call a retired model and emit "API Error: 404" with exit code 0, which then became the
/// summary or thread title (2026-11-09, version 1.0.120 under nvm).
///
/// Every template carries the POSIX conditional `${MYCODER_ONESHOT_MODEL:+--model "$…"}` so the
/// helper runs with the Chat composer's remembered model when one is picked, and with the CLI's own
/// default model (exactly the old behavior) when not. The conditional keeps the quoted value one
/// field even when it contains spaces.
const CLAUDE_ONESHOT: &str = r#"cli=claude; for candidate in "$HOME/.local/bin/claude" "$HOME/.claude/local/claude"; do if [ -x "$candidate" ]; then cli="$candidate"; break; fi; done; "$cli" -p "{prompt}" ${MYCODER_ONESHOT_MODEL:+--model "$MYCODER_ONESHOT_MODEL"} < {excerpt}"#;
/// Codex dirties stdout with agent output, so the final message is written to a file and catted.
const CODEX_ONESHOT: &str = r#"codex exec --sandbox read-only --color never --output-last-message {out} ${MYCODER_ONESHOT_MODEL:+--model "$MYCODER_ONESHOT_MODEL"} "{prompt}" < {excerpt} >/dev/null 2>&1 && cat {out}"#;
/// `opencode run` is the non-interactive mode; with a message argument, piped stdin is appended as
/// context. Verified with v2.2.5: text goes to stdout and UI noise to stderr.
const OPENCODE_ONESHOT: &str = r#"opencode run ${MYCODER_ONESHOT_MODEL:+--model "$MYCODER_ONESHOT_MODEL"} "{prompt}" < {excerpt}"#;

/// OpenCode's spec (also the preset agent).
const OPENCODE_SPEC: AgentSpec = AgentSpec {
    kind: &AGENTS[4],
    auth: AuthModes {
        ready_env: &[],
        env: &["OPENAI_API_KEY", "ANTHROPIC_API_KEY", "GEMINI_API_KEY"],
        files: &[OPENCODE_AUTH],
        status: None,
        login_in_background: false,
    },
    install: InstallHints {
        prerequisite: Some(InstallPrerequisite::Node),
        unix_only: false,
    },
    capabilities: Capabilities {
        oneshot: Some(OPENCODE_ONESHOT),
        relogin_command: Some("opencode auth login"),
        seat_permission_mode: None,
        chat: ChatProfile {
            permission_key: "opencode",
            default_permission_mode: ChatModeDefault::None,
            legacy_permission_mode: false,
            mode_is_config: true,
            preset: ChatPreset::OpenCode,
        },
        featured: true,
        preset: true,
    },
};

/// Capabilities of an agent with no special behavior.
const PLAIN: Capabilities = Capabilities {
    oneshot: None,
    relogin_command: None,
    seat_permission_mode: None,
    chat: ChatProfile::FALLBACK,
    featured: false,
    preset: false,
};

/// One row per built-in, in [`AGENTS`] order. Looked up with [`AgentKind::spec`].
///
/// Keep the rows in the same order as [`AGENTS`] (a test pins the correspondence). A capability is
/// set only when the behavior is real; model lists, images and steering are advertised by the
/// agent at runtime and are not properties of a kind.
pub const AGENT_SPECS: &[AgentSpec] = &[
    AgentSpec {
        kind: &AGENTS[0],
        auth: AuthModes {
            ready_env: &["ANTHROPIC_API_KEY"],
            env: &[],
            files: &[".claude/.credentials.json"],
            status: Some(AuthStatus {
                binary: "claude",
                args: &["auth", "status"],
            }),
            login_in_background: true,
        },
        install: InstallHints {
            prerequisite: Some(InstallPrerequisite::Node),
            unix_only: false,
        },
        capabilities: Capabilities {
            oneshot: Some(CLAUDE_ONESHOT),
            relogin_command: Some("claude auth login"),
            seat_permission_mode: Some("default"),
            chat: ChatProfile {
                permission_key: "claude",
                default_permission_mode: ChatModeDefault::AcpDefault,
                legacy_permission_mode: true,
                mode_is_config: false,
                preset: ChatPreset::Standard,
            },
            featured: false,
            preset: false,
        },
    },
    AgentSpec {
        kind: &AGENTS[1],
        auth: AuthModes {
            ready_env: &["OPENAI_API_KEY", "CODEX_ACCESS_TOKEN"],
            env: &[],
            files: &[".codex/auth.json"],
            status: Some(AuthStatus {
                binary: "codex",
                args: &["login", "status"],
            }),
            login_in_background: true,
        },
        install: InstallHints {
            prerequisite: Some(InstallPrerequisite::Node),
            unix_only: false,
        },
        capabilities: Capabilities {
            oneshot: Some(CODEX_ONESHOT),
            relogin_command: Some("codex login"),
            seat_permission_mode: Some("read-only"),
            chat: ChatProfile {
                permission_key: "codex",
                default_permission_mode: ChatModeDefault::Mode("read-only"),
                legacy_permission_mode: false,
                mode_is_config: false,
                preset: ChatPreset::Codex,
            },
            featured: false,
            preset: false,
        },
    },
    AgentSpec {
        kind: &AGENTS[2],
        auth: AuthModes {
            ready_env: &[],
            env: &[
                "COPILOT_GITHUB_TOKEN",
                "GH_TOKEN",
                "GITHUB_TOKEN",
                "COPILOT_PROVIDER_API_KEY",
            ],
            files: &[".copilot/config.json", ".config/gh/hosts.yml"],
            status: Some(AuthStatus {
                binary: "gh",
                args: &["auth", "status"],
            }),
            login_in_background: false,
        },
        install: InstallHints {
            prerequisite: Some(InstallPrerequisite::Node),
            unix_only: false,
        },
        capabilities: PLAIN,
    },
    AgentSpec {
        kind: &AGENTS[3],
        auth: AuthModes {
            ready_env: &[],
            env: &[
                "DASHSCOPE_API_KEY",
                "OPENAI_API_KEY",
                "ANTHROPIC_API_KEY",
                "GEMINI_API_KEY",
            ],
            files: &[".qwen/settings.json", ".qwen/.env"],
            status: None,
            login_in_background: false,
        },
        install: InstallHints {
            prerequisite: Some(InstallPrerequisite::Node),
            unix_only: false,
        },
        capabilities: PLAIN,
    },
    OPENCODE_SPEC,
    AgentSpec {
        kind: &AGENTS[5],
        auth: AuthModes {
            ready_env: &[],
            env: &["KIMI_API_KEY"],
            files: &[".kimi-code/config.toml", ".kimi-code/credentials.json"],
            status: None,
            login_in_background: false,
        },
        install: InstallHints {
            prerequisite: Some(InstallPrerequisite::Uv),
            unix_only: false,
        },
        capabilities: PLAIN,
    },
    AgentSpec {
        kind: &AGENTS[6],
        auth: AuthModes {
            ready_env: &[],
            env: &["XAI_API_KEY"],
            files: &[".grok/config.toml", ".grok/credentials.json"],
            status: None,
            login_in_background: false,
        },
        install: InstallHints {
            prerequisite: None,
            unix_only: true,
        },
        capabilities: PLAIN,
    },
];

impl AgentKind {
    /// The built-in with this settings id.
    pub fn by_id(id: &str) -> Option<&'static AgentKind> {
        AGENTS.iter().find(|agent| agent.id == id)
    }

    /// This kind's spec row (`None` only for a kind that is not in [`AGENT_SPECS`]).
    pub fn spec(&self) -> Option<&'static AgentSpec> {
        AGENT_SPECS.iter().find(|spec| spec.kind.id == self.id)
    }

    /// Capabilities of this kind (an unknown kind gets the empty set).
    pub fn capabilities(&self) -> Capabilities {
        self.spec()
            .map(|spec| spec.capabilities)
            .unwrap_or_default()
    }

    /// Whether the vendor's login command finishes without a terminal.
    pub fn login_in_background(&self) -> bool {
        self.spec()
            .is_some_and(|spec| spec.auth.login_in_background)
    }
}

/// Chat profile for a display label. Unknown (added) agents keep the Claude-compatible default,
/// which is what Chat did before specs.
pub fn chat_profile(label: &str) -> ChatProfile {
    AgentKind::by_label(label)
        .map(|kind| kind.capabilities().chat)
        .unwrap_or_default()
}
