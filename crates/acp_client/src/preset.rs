//! preset — **presets for how a session is created** (`_meta` on `session/new` / `session/load`).
//!
//! Chat mode (`docs/CHAT.md` §5) has no separate chat engine. Agents use the same
//! `claude-agent-acp` as Editor threads; only **how the session is created** differs: replace the
//! system prompt, narrow the tools, and prevent user / project / local settings from being loaded.
//! Claude Code's "just build it" behavior is not a property of the model but a consequence of a
//! long system prompt and having every tool including Bash; changing these three things makes it
//! behave as a conversational assistant (experiment recorded in the DECISIONS log, 2026-09-18).
//!
//! The `_meta` shape is **specific to `claude-agent-acp`**, not part of the ACP standard (the
//! adapter's `createSession` reads `params._meta.systemPrompt` and
//! `params._meta.claudeCode.options`. `loadSession` goes through the same function, so **the same
//! values must be loaded on resume or settings are lost**). Other agents simply ignore unknown
//! keys, which is harmless but also ineffective — hence Chat is Claude-only for now.
//!
//! This crate only holds the container for "what to load". The caller (`agent_panel`) decides the
//! prompt wording and tool list; this crate knows neither UI nor settings schema (same approach as
//! `mcp`).

use acp::v1::schema as v1;
use agent_client_protocol as acp;
use std::collections::BTreeMap;

/// Contents of the `_meta` attached to a session. `None` in every field means "leave the agent's
/// defaults".
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SessionPreset {
    /// System prompt. **Passing a string replaces the adapter's default (`claude_code` preset)
    /// entirely.**
    pub system_prompt: Option<String>,
    /// List of available built-in tools (`Read` / `Write`, ...). An empty `Vec` means "no built-in
    /// tools".
    ///
    /// The SDK's `tools` **limits which tools are available** and is different from `allowedTools`
    /// (which specifies auto-approval). MCP tools cannot be narrowed here — only when the caller
    /// empties `mcp_servers` and closes `setting_sources` as well does the agent have only the
    /// provided tools.
    pub tools: Option<Vec<String>>,
    /// Settings sources to load (`user` / `project` / `local`). The adapter's default is all three,
    /// which brings extra instructions, MCP servers, and hooks from the user's `~/.claude` into the
    /// session. An empty `Vec` closes all of them.
    pub setting_sources: Option<Vec<String>>,
    /// Use **only** the MCP servers passed in `mcpServers` (the SDK's `strictMcpConfig`). Ignores
    /// MCP from the project's `.mcp.json`, user settings, and plugins.
    pub strict_mcp: bool,
    /// Environment variables added to the agent's process. Used to stop imports that cannot be
    /// closed via `_meta` — **claude.ai account connectors** (Figma, Google Calendar, etc.) are
    /// loaded automatically even with empty `setting_sources` and `strict_mcp` enabled; in testing,
    /// over 170 tool definitions consumed 110k context tokens from the very first turn (verified
    /// end-to-end on 2026-09-19). The only way to stop them is
    /// `ENABLE_CLAUDEAI_MCP_SERVERS=false`.
    pub env: BTreeMap<String, String>,
    /// Tools hidden from the model (the SDK's `disallowedTools`). Pass a connector disabled in
    /// settings as `mcp__claude_ai_Figma`, and a blocked tool as `mcp__claude_ai_Gmail__reply`.
    pub disallowed_tools: Vec<String>,
    /// Receive connector connection status every turn (via the adapter's `emitRawSDKMessages`,
    /// relaying only the SDK's `system/init` as `_claude/sdkMessage`; see
    /// [`crate::AgentEvent::Connectors`]). If Claude Code misses the connector list right after
    /// startup, it does not retry for the lifetime of that process (on 2026-11-09, an
    /// ECONNREFUSED immediately after a restart kept both Gmail and Calendar from coming back).
    /// Seeing the status lets mycoder restart the process and retry.
    pub watch_connectors: bool,
}

impl SessionPreset {
    /// `_meta` to attach to `session/new` / `session/load`. `None` if there is nothing to attach
    /// (the `_meta` key is omitted entirely, so existing threads are unchanged byte for byte).
    pub fn to_meta(&self) -> Option<v1::Meta> {
        let mut options = serde_json::Map::new();
        if let Some(tools) = &self.tools {
            options.insert("tools".to_string(), serde_json::json!(tools));
        }
        if let Some(setting_sources) = &self.setting_sources {
            options.insert(
                "settingSources".to_string(),
                serde_json::json!(setting_sources),
            );
        }
        if self.strict_mcp {
            options.insert("strictMcpConfig".to_string(), serde_json::json!(true));
        }
        if !self.disallowed_tools.is_empty() {
            options.insert(
                "disallowedTools".to_string(),
                serde_json::json!(self.disallowed_tools),
            );
        }

        let mut meta = v1::Meta::new();
        if let Some(system_prompt) = &self.system_prompt {
            meta.insert(
                "systemPrompt".to_string(),
                serde_json::Value::String(system_prompt.clone()),
            );
        }
        let mut claude_code = serde_json::Map::new();
        if !options.is_empty() {
            claude_code.insert("options".to_string(), serde_json::Value::Object(options));
        }
        if self.watch_connectors {
            // Relay only the `system/init` at the start of a turn (relaying everything duplicates
            // the message body).
            claude_code.insert(
                "emitRawSDKMessages".to_string(),
                serde_json::json!([{ "type": "system", "subtype": "init" }]),
            );
        }
        if !claude_code.is_empty() {
            meta.insert(
                "claudeCode".to_string(),
                serde_json::Value::Object(claude_code),
            );
        }
        (!meta.is_empty()).then_some(meta)
    }
}

/// Make a session that has **only** the specified MCP servers (FLEET §5.8, the Captain's seat).
/// How to prevent other MCPs from being imported differs by agent, so those differences are
/// contained here (the agent_panel seat and the real-machine probe `probe_captain_seat` use the
/// same function, so what was tested is what ships).
///
/// - **Codex**: codex-acp starts MCP servers from Codex's own settings (`~/.codex/config.toml`)
///   as-is and injects servers passed over ACP wholesale into `mcp_servers` (a "disable" entry
///   under the same key is wiped out by the overwrite). So leave ACP's `mcpServers` empty and pass
///   both the servers to include and the ones to stop (names from `codex_servers` with
///   `enabled = false`) via `CODEX_CONFIG`. Included servers get
///   `default_tools_approval_mode = "approve"` (mycoder has already chosen the seat's tools).
///   Verified with a dummy server on 2026-09-25: it started before blocking, did not start after
///   blocking, and mycoder's tools still worked.
/// - **Claude Code**: pass via `mcpServers`, plus `strict_mcp` (ignore MCP from `.mcp.json`, user
///   settings, and plugins), empty `setting_sources` (no extra instructions, hooks, or **allow
///   rules** from `~/.claude`, so even a rule that silently allows Bash has no effect), and an env
///   var disabling claude.ai connectors. Built-in tools are not narrowed (it could even remove
///   `ToolSearch`, which loads MCP tools; write tools and the shell are refused via the permission
///   prompt).
/// - Others: just pass `mcpServers` (how to block imports is unknown).
pub fn restrict_mcp_to(
    preferences: &mut crate::SessionPreferences,
    agent_id: &str,
    servers: Vec<crate::mcp::McpServerConfig>,
    codex_servers: &[String],
) {
    match agent_id {
        "codex" => {
            let mut table = serde_json::Map::new();
            for name in codex_servers {
                table.insert(name.clone(), serde_json::json!({ "enabled": false }));
            }
            for server in &servers {
                if let crate::mcp::McpTransport::Stdio { command, args, env } = &server.transport {
                    table.insert(
                        server.name.clone(),
                        serde_json::json!({
                            "command": command,
                            "args": args,
                            "env": env,
                            "default_tools_approval_mode": "approve",
                        }),
                    );
                }
            }
            preferences.mcp_servers = Vec::new();
            preferences.preset.env.insert(
                "CODEX_CONFIG".to_string(),
                serde_json::json!({ "mcp_servers": table }).to_string(),
            );
        }
        "claude" => {
            preferences.mcp_servers = servers;
            preferences.preset.strict_mcp = true;
            preferences.preset.setting_sources = Some(Vec::new());
            preferences.preset.env.insert(
                "ENABLE_CLAUDEAI_MCP_SERVERS".to_string(),
                "false".to_string(),
            );
        }
        _ => preferences.mcp_servers = servers,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_empty_preset_sends_no_meta_at_all() {
        assert_eq!(SessionPreset::default().to_meta(), None);
    }

    #[test]
    fn the_meta_has_the_shape_the_claude_adapter_reads() {
        let preset = SessionPreset {
            system_prompt: Some("answer in conversation".to_string()),
            tools: Some(vec!["Read".to_string(), "Write".to_string()]),
            setting_sources: Some(Vec::new()),
            strict_mcp: true,
            // Environment variables go to the process, not into `_meta`.
            env: BTreeMap::from([(
                "ENABLE_CLAUDEAI_MCP_SERVERS".to_string(),
                "false".to_string(),
            )]),
            disallowed_tools: vec!["mcp__claude_ai_Figma".to_string()],
            watch_connectors: false,
        };
        let meta = serde_json::Value::Object(preset.to_meta().expect("meta"));
        assert_eq!(
            meta,
            serde_json::json!({
                "systemPrompt": "answer in conversation",
                "claudeCode": { "options": {
                    "tools": ["Read", "Write"], "settingSources": [], "strictMcpConfig": true,
                    "disallowedTools": ["mcp__claude_ai_Figma"],
                } },
            })
        );
    }

    /// A session watching connectors relays only the `system/init` at the start of a turn.
    #[test]
    fn watching_connectors_asks_for_the_init_message_only() {
        let preset = SessionPreset {
            tools: Some(vec!["ToolSearch".to_string()]),
            watch_connectors: true,
            ..SessionPreset::default()
        };
        let meta = serde_json::Value::Object(preset.to_meta().expect("meta"));
        assert_eq!(
            meta,
            serde_json::json!({ "claudeCode": {
                "options": { "tools": ["ToolSearch"] },
                "emitRawSDKMessages": [{ "type": "system", "subtype": "init" }],
            } })
        );
    }

    /// An empty list means "close everything", so it must be sent, unlike `None` (keep defaults).
    #[test]
    fn an_empty_list_is_sent_rather_than_dropped() {
        let preset = SessionPreset {
            tools: Some(Vec::new()),
            ..SessionPreset::default()
        };
        let meta = serde_json::Value::Object(preset.to_meta().expect("meta"));
        assert_eq!(
            meta,
            serde_json::json!({ "claudeCode": { "options": { "tools": [] } } })
        );
    }

    fn mycoder_server() -> crate::mcp::McpServerConfig {
        crate::mcp::McpServerConfig {
            name: "mycoder".to_string(),
            source: crate::mcp::McpSource::Mycoder,
            enabled: true,
            transport: crate::mcp::McpTransport::Stdio {
                command: "/Applications/mycoder.app/Contents/MacOS/mycoder".to_string(),
                args: vec![
                    "mcp".to_string(),
                    "--captain".to_string(),
                    "/repo".to_string(),
                ],
                env: BTreeMap::new(),
            },
        }
    }

    /// Codex starts MCP servers from its own settings, so for the seat disable them and pass them
    /// along with mycoder's via `CODEX_CONFIG` (putting them in ACP's mcpServers would overwrite and
    /// erase the "disable" entries).
    #[test]
    fn a_codex_seat_turns_off_its_own_servers_and_carries_mycoder_in_codex_config() {
        let mut preferences = crate::SessionPreferences::default();
        restrict_mcp_to(
            &mut preferences,
            "codex",
            vec![mycoder_server()],
            &["computer-use".to_string(), "node_repl".to_string()],
        );
        assert!(preferences.mcp_servers.is_empty());
        let config: serde_json::Value =
            serde_json::from_str(&preferences.preset.env["CODEX_CONFIG"]).unwrap();
        assert_eq!(config["mcp_servers"]["computer-use"]["enabled"], false);
        assert_eq!(config["mcp_servers"]["node_repl"]["enabled"], false);
        assert_eq!(config["mcp_servers"]["mycoder"]["args"][1], "--captain");
        assert_eq!(
            config["mcp_servers"]["mycoder"]["default_tools_approval_mode"],
            "approve"
        );
    }

    /// Claude Code gets servers via mcpServers, with other MCPs, user settings (including allow
    /// rules), and claude.ai connectors closed. Built-in tools are not narrowed (it could even
    /// remove ToolSearch).
    #[test]
    fn a_claude_seat_is_strict_about_mcp_and_settings() {
        let mut preferences = crate::SessionPreferences::default();
        restrict_mcp_to(
            &mut preferences,
            "claude",
            vec![mycoder_server()],
            &["x".to_string()],
        );
        assert_eq!(preferences.mcp_servers, vec![mycoder_server()]);
        assert!(preferences.preset.strict_mcp);
        assert_eq!(preferences.preset.setting_sources, Some(Vec::new()));
        assert_eq!(
            preferences.preset.tools, None,
            "don't narrow built-in tools"
        );
        assert_eq!(
            preferences.preset.env["ENABLE_CLAUDEAI_MCP_SERVERS"],
            "false"
        );
        assert!(!preferences.preset.env.contains_key("CODEX_CONFIG"));
    }
}
