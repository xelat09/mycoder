//! Agent catalog: kinds, display metadata, and startup command types.

use super::*;

/// Startup settings for the ACP agent (claude-agent-acp).
pub struct AgentCommand {
    pub(crate) managed_npm: Option<(String, String)>,
    /// Mark of "in use" when waking up from the version of mycoder storage. While this command is alive (= woken up)
    /// While the process is running), cleaning old versions does not erase them ([`install::VersionLease`]).
    pub(crate) lease: Option<install::VersionLease>,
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
    pub(crate) fn mentions_adapter(&self, needle: &str) -> bool {
        self.managed_npm
            .as_ref()
            .is_some_and(|(package, binary)| package.contains(needle) || binary.contains(needle))
            || self.path.to_string_lossy().contains(needle)
            || self.args.iter().any(|arg| arg.contains(needle))
    }

    /// Is it a command to wake up claude-agent-acp (any of mycoder location, npx, overwriting settings)?
    pub(crate) fn is_claude_adapter(&self) -> bool {
        self.mentions_adapter("claude-agent-acp")
    }

    /// Is it a command to wake up codex-acp (any of mycoder location, npx, overwriting settings)?
    pub(crate) fn is_codex_adapter(&self) -> bool {
        self.mentions_adapter("codex-acp")
    }

    /// Is it a command to wake up `opencode acp` (any of mycoder location, npx, overwriting settings)?
    pub(crate) fn is_opencode_adapter(&self) -> bool {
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
    pub(crate) cli_bin: &'static str,
    pub(crate) bin: &'static str,
    /// ID on the public registry side (the spelling is different from `id` in mycoder. Example `copilot` →
    ///`github-copilot-cli`). `None` = There is no entry in the registry, only `package` is available.
    pub(crate) registry_id: Option<&'static str>,
    /// npm package for npx fallback. **Default value when the registry cannot be retrieved**
    /// (Version verified by mycoder. Outside npm = kimi is None).
    pub(crate) package: Option<&'static str>,
    pub(crate) extra_args: &'static [&'static str],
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
}
