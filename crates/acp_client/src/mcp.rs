//! mcp — the resolution layer for the **MCP server list** passed to an ACP session (`mcpServers`
//! on `session/new` / `session/load`).
//!
//! In ACP, it is the **client** (mycoder) that decides which MCP servers to connect to; the
//! agent's own config files (`~/.codex/config.toml`, etc.) do not appear in the session. Unless
//! mycoder passes them, the agent sees none — the reason "registered in Codex CLI but
//! `not installed or connected` in a mycoder thread" happened was that this list was empty
//! (verified 2026-09-10).
//!
//! **The source of truth is `mcp_servers` in mycoder's `settings.json`.** However, servers already
//! registered in other tools (Codex CLI / Claude Code / Cursor) are **discovered** and added to the
//! same list (without forcing a re-registration). Discovered servers are **off by default** — we do
//! not start subprocesses or connect to billable remote servers based on someone else's config
//! file. Enabling requires an explicit action (the settings toggle, i.e.
//! `mcp_servers.<name>.enabled`).
//!
//! This crate knows nothing about the settings schema (`settings_core`). The caller maps values
//! into [`McpServerOverride`] and passes them in (same approach as `AgentOverride`; no new
//! dependency direction).

use acp::v1::schema as v1;
use agent_client_protocol as acp;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// Where a definition came from (used for the source shown in settings and for deciding the
/// default on/off state).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum McpSource {
    /// mycoder's `settings.json` (`mcp_servers.<name>` includes the transport).
    Mycoder,
    /// `[mcp_servers.<name>]` in `~/.codex/config.toml`.
    Codex,
    /// `mcpServers` in `~/.claude.json`.
    ClaudeCode,
    /// `mcpServers` in `~/.cursor/mcp.json`.
    Cursor,
}

impl McpSource {
    /// Source identifier (a short word used to build UI i18n keys and to match in tests).
    pub fn id(self) -> &'static str {
        match self {
            McpSource::Mycoder => "mycoder",
            McpSource::Codex => "codex",
            McpSource::ClaudeCode => "claude",
            McpSource::Cursor => "cursor",
        }
    }

    /// Whether this came from mycoder's own settings (i.e. whether it may be enabled by default).
    pub fn is_own(self) -> bool {
        matches!(self, McpSource::Mycoder)
    }
}

/// How to connect to an MCP server (mycoder's 1:1 counterpart of ACP's `McpServer`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum McpTransport {
    /// Start a subprocess and talk over stdio. **Every agent supports this** transport.
    Stdio {
        command: String,
        args: Vec<String>,
        env: BTreeMap<String, String>,
    },
    /// HTTP (streamable). Can only be passed when the agent advertises `mcpCapabilities.http`.
    Http {
        url: String,
        headers: BTreeMap<String, String>,
    },
    /// SSE. Can only be passed when the agent advertises `mcpCapabilities.sse`.
    Sse {
        url: String,
        headers: BTreeMap<String, String>,
    },
}

impl McpTransport {
    /// One line for the settings subtitle (`stdio: npx ...` / `http: https://...`).
    pub fn summary(&self) -> String {
        match self {
            McpTransport::Stdio { command, args, .. } => {
                if args.is_empty() {
                    format!("stdio: {command}")
                } else {
                    format!("stdio: {command} {}", args.join(" "))
                }
            }
            McpTransport::Http { url, .. } => format!("http: {url}"),
            McpTransport::Sse { url, .. } => format!("sse: {url}"),
        }
    }

    /// Transport name (used when explaining why a server was skipped).
    pub fn kind(&self) -> &'static str {
        match self {
            McpTransport::Stdio { .. } => "stdio",
            McpTransport::Http { .. } => "http",
            McpTransport::Sse { .. } => "sse",
        }
    }
}

/// Decide an [`McpTransport`] from scattered parts (a declared transport, command, URL).
///
/// mycoder's `settings.json` and other tools' configs have the same shape (`type`/`transport` is
/// optional; without it, the presence of `url` decides), so **keep the interpretation in one
/// place** — if rows from settings and rows discovered in other tools were read by different
/// rules, the same notation would mean different things in different places.
/// If there is not enough information (neither `command` nor `url`), return `None`, meaning "a row
/// that only decides on/off".
pub fn transport_from_parts(
    declared: Option<&str>,
    command: Option<&str>,
    args: &[String],
    env: &BTreeMap<String, String>,
    url: Option<&str>,
    headers: &BTreeMap<String, String>,
) -> Option<McpTransport> {
    let stdio = || {
        command.map(|command| McpTransport::Stdio {
            command: command.to_string(),
            args: args.to_vec(),
            env: env.clone(),
        })
    };
    let over_url = |sse: bool| {
        url.map(|url| {
            let url = url.to_string();
            let headers = headers.clone();
            if sse {
                McpTransport::Sse { url, headers }
            } else {
                McpTransport::Http { url, headers }
            }
        })
    };
    match declared {
        Some("stdio") => stdio(),
        Some("sse") => over_url(true),
        // Cursor uses `streamableHttp`, others use `http`; all mean the same streamable HTTP.
        Some("http" | "streamable-http" | "streamableHttp") => over_url(false),
        // No declaration (or an unknown spelling): http if there is a url, stdio otherwise.
        _ => over_url(false).or_else(stdio),
    }
}

/// One resolved MCP server. The settings screen lists these; sessions map them into ACP.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpServerConfig {
    pub name: String,
    pub source: McpSource,
    /// Whether to actually pass this server to the agent in this session.
    pub enabled: bool,
    pub transport: McpTransport,
}

/// One entry coming from `mcp_servers.<name>` in `settings.json`.
///
/// `transport = Some` means **a definition owned by mycoder**; `None` means "a row that only sets
/// on/off for a server discovered in another tool". Distinguishing the two in the type prevents a
/// half-defined entry ("transport elsewhere, enablement here"), the same idea as custom/registry
/// in `AgentServerSetting`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct McpServerOverride {
    /// Explicit enable/disable. `None` = the default for the source (on for mycoder's own
    /// definitions, off for discovered ones).
    pub enabled: Option<bool>,
    pub transport: Option<McpTransport>,
}

/// Why a server could not be passed to the agent (a type that prevents "silently dropped" in the UI).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum McpSkipReason {
    /// The agent did not advertise this transport (`mcpCapabilities`).
    UnsupportedTransport {
        transport: &'static str,
        agent_supports_http: bool,
        agent_supports_sse: bool,
    },
    /// `${VAR}` is unset, so headers / environment variables cannot be built.
    MissingEnv(String),
}

impl McpSkipReason {
    /// One line for logs and the UI (i18n belongs to the caller; this returns only the raw
    /// diagnostic material).
    pub fn describe(&self) -> String {
        match self {
            McpSkipReason::UnsupportedTransport {
                transport,
                agent_supports_http,
                agent_supports_sse,
            } => format!(
                "agent does not advertise {transport} (http={agent_supports_http} / sse={agent_supports_sse})"
            ),
            McpSkipReason::MissingEnv(name) => format!("environment variable {name} is not set"),
        }
    }
}

/// Reconcile settings (`mcp_servers`) with discovery results to settle the final list.
///
/// - mycoder definitions (with `transport`) **replace** discovered entries of the same name
///   (mycoder is the source of truth)
/// - discovered servers are on only when `enabled` is explicitly set
/// - ordering is by name (so settings rows don't shuffle)
pub fn resolve(
    overrides: &BTreeMap<String, McpServerOverride>,
    discovered: Vec<McpServerConfig>,
) -> Vec<McpServerConfig> {
    let mut resolved: BTreeMap<String, McpServerConfig> = BTreeMap::new();
    for server in discovered {
        // When the same name appears from multiple sources, keep the first found (order of
        // `discover_in`: Codex → Claude → Cursor).
        resolved.entry(server.name.clone()).or_insert(server);
    }
    for (name, setting) in overrides {
        match &setting.transport {
            Some(transport) => {
                resolved.insert(
                    name.clone(),
                    McpServerConfig {
                        name: name.clone(),
                        source: McpSource::Mycoder,
                        enabled: setting.enabled.unwrap_or(true),
                        transport: transport.clone(),
                    },
                );
            }
            // A row without a transport means "on/off for an already-discovered server". Ignore it
            // if there is no match (copying another machine's settings.json won't break anything).
            None => {
                if let Some(server) = resolved.get_mut(name) {
                    if let Some(enabled) = setting.enabled {
                        server.enabled = enabled;
                    }
                }
            }
        }
    }
    resolved.into_values().collect()
}

/// Map enabled servers into ACP types. Return anything that could not be passed as `(name,
/// reason)` (never silently drop it).
pub fn to_acp_servers(
    servers: &[McpServerConfig],
    capabilities: &v1::McpCapabilities,
) -> (Vec<v1::McpServer>, Vec<(String, McpSkipReason)>) {
    let mut passed = Vec::new();
    let mut skipped = Vec::new();
    for server in servers.iter().filter(|server| server.enabled) {
        match to_acp_server(server, capabilities) {
            Ok(acp_server) => passed.push(acp_server),
            Err(reason) => skipped.push((server.name.clone(), reason)),
        }
    }
    (passed, skipped)
}

fn to_acp_server(
    server: &McpServerConfig,
    capabilities: &v1::McpCapabilities,
) -> Result<v1::McpServer, McpSkipReason> {
    let unsupported = |transport: &'static str| McpSkipReason::UnsupportedTransport {
        transport,
        agent_supports_http: capabilities.http,
        agent_supports_sse: capabilities.sse,
    };
    match &server.transport {
        McpTransport::Stdio { command, args, env } => {
            let env = expand_pairs(env)?
                .into_iter()
                .map(|(name, value)| v1::EnvVariable::new(name, value))
                .collect();
            Ok(v1::McpServer::Stdio(
                v1::McpServerStdio::new(server.name.clone(), expand(command)?)
                    .args(expand_all(args)?)
                    .env(env),
            ))
        }
        McpTransport::Http { url, headers } => {
            if !capabilities.http {
                return Err(unsupported("http"));
            }
            let headers = expand_pairs(headers)?
                .into_iter()
                .map(|(name, value)| v1::HttpHeader::new(name, value))
                .collect();
            Ok(v1::McpServer::Http(
                v1::McpServerHttp::new(server.name.clone(), expand(url)?).headers(headers),
            ))
        }
        McpTransport::Sse { url, headers } => {
            if !capabilities.sse {
                return Err(unsupported("sse"));
            }
            let headers = expand_pairs(headers)?
                .into_iter()
                .map(|(name, value)| v1::HttpHeader::new(name, value))
                .collect();
            Ok(v1::McpServer::Sse(
                v1::McpServerSse::new(server.name.clone(), expand(url)?).headers(headers),
            ))
        }
    }
}

/// Replace `${VAR}` with environment variables. **Return `Err` if unset** — sending an unexpanded
/// string would try to connect with a bogus header such as `Authorization: Bearer ${TOKEN}`.
fn expand(value: &str) -> Result<String, McpSkipReason> {
    let mut out = String::with_capacity(value.len());
    let mut rest = value;
    while let Some(start) = rest.find("${") {
        out.push_str(&rest[..start]);
        let after = &rest[start + 2..];
        let Some(end) = after.find('}') else {
            // Treat an unclosed `${` as plain text (send it exactly as written in the config).
            out.push_str(&rest[start..]);
            return Ok(out);
        };
        let name = &after[..end];
        let resolved =
            std::env::var(name).map_err(|_| McpSkipReason::MissingEnv(name.to_string()))?;
        out.push_str(&resolved);
        rest = &after[end + 1..];
    }
    out.push_str(rest);
    Ok(out)
}

fn expand_all(values: &[String]) -> Result<Vec<String>, McpSkipReason> {
    values.iter().map(|value| expand(value)).collect()
}

fn expand_pairs(pairs: &BTreeMap<String, String>) -> Result<Vec<(String, String)>, McpSkipReason> {
    pairs
        .iter()
        .map(|(name, value)| Ok((name.clone(), expand(value)?)))
        .collect()
}

// ── Discovery from other tools' configs ───────────────────────────────────────────

/// Discover MCP servers from known configs under the home directory. Skip unreadable or broken
/// files silently (they are someone else's config; don't fail on them).
pub fn discover() -> Vec<McpServerConfig> {
    paths::home_dir()
        .map(|home| discover_in(&home))
        .unwrap_or_default()
}

/// Body of [`discover`] (split out so tests can pass an arbitrary directory).
pub fn discover_in(home: &Path) -> Vec<McpServerConfig> {
    let mut found = Vec::new();
    if let Ok(text) = std::fs::read_to_string(home.join(".codex").join("config.toml")) {
        found.extend(parse_codex_config(&text));
    }
    if let Ok(text) = std::fs::read_to_string(home.join(".claude.json")) {
        found.extend(parse_mcp_servers_json(&text, McpSource::ClaudeCode));
    }
    if let Ok(text) = std::fs::read_to_string(home.join(".cursor").join("mcp.json")) {
        found.extend(parse_mcp_servers_json(&text, McpSource::Cursor));
    }
    found
}

/// Names of MCP servers registered in Codex's own config (`$CODEX_HOME/config.toml`, or
/// `~/.codex/config.toml` if unset). Returns all of them, including disabled ones. The Captain's
/// seat (FLEET §5.8) uses these to disable only that session's servers, because codex-acp starts
/// servers from Codex's own config as-is (verified with a dummy server on 2026-09-25).
pub fn codex_configured_server_names() -> Vec<String> {
    codex_configured_server_names_for(None)
}

/// Variant of [`codex_configured_server_names`] with an explicit location. `codex_home` is the
/// `CODEX_HOME` passed to that session (from settings' `agent_servers.codex.env` / account
/// switching). `None` means mycoder's environment `CODEX_HOME` → `~/.codex`. The seat must disable
/// the servers from the config that session's codex-acp actually reads, or it is pointless.
pub fn codex_configured_server_names_for(codex_home: Option<&Path>) -> Vec<String> {
    let config = codex_home
        .map(Path::to_path_buf)
        .or_else(|| std::env::var_os("CODEX_HOME").map(PathBuf::from))
        .or_else(|| paths::home_dir().map(|home| home.join(".codex")))
        .map(|dir| dir.join("config.toml"));
    let Some(text) = config.and_then(|path| std::fs::read_to_string(path).ok()) else {
        return Vec::new();
    };
    codex_server_names_in(&text)
}

/// Body of [`codex_configured_server_names`] (extracted for tests).
pub fn codex_server_names_in(text: &str) -> Vec<String> {
    // toml 1.x's `FromStr for Value` parses a single TOML value, not a document.
    toml::from_str::<toml::Value>(text)
        .ok()
        .and_then(|value| {
            value
                .get("mcp_servers")
                .and_then(toml::Value::as_table)
                .cloned()
        })
        .map(|table| table.keys().cloned().collect())
        .unwrap_or_default()
}

/// Read `[mcp_servers.<name>]` from Codex CLI's `~/.codex/config.toml`.
///
/// Supported keys: `command` / `args` / `env` / `url` / `headers` (also `http_headers`) /
/// `bearer_token_env_var` (→ `Authorization: Bearer ${VAR}`) / `enabled`.
/// `cwd` is **not read**, because ACP's `McpServerStdio` has no equivalent field (do not silently
/// give it a different meaning).
pub fn parse_codex_config(text: &str) -> Vec<McpServerConfig> {
    let Ok(value) = toml::from_str::<toml::Value>(text) else {
        return Vec::new();
    };
    let Some(table) = value.get("mcp_servers").and_then(toml::Value::as_table) else {
        return Vec::new();
    };
    table
        .iter()
        .filter_map(|(name, entry)| {
            // Don't list entries disabled there (it would look like a deleted registration came
            // back to life).
            if entry.get("enabled").and_then(toml::Value::as_bool) == Some(false) {
                return None;
            }
            let transport = if let Some(url) = entry.get("url").and_then(toml::Value::as_str) {
                let mut headers = toml_string_map(entry.get("headers"));
                headers.extend(toml_string_map(entry.get("http_headers")));
                if let Some(variable) = entry
                    .get("bearer_token_env_var")
                    .and_then(toml::Value::as_str)
                {
                    headers
                        .entry("Authorization".to_string())
                        .or_insert_with(|| format!("Bearer ${{{variable}}}"));
                }
                McpTransport::Http {
                    url: url.to_string(),
                    headers,
                }
            } else {
                let command = entry.get("command").and_then(toml::Value::as_str)?;
                McpTransport::Stdio {
                    command: command.to_string(),
                    args: toml_string_array(entry.get("args")),
                    env: toml_string_map(entry.get("env")),
                }
            };
            Some(McpServerConfig {
                name: name.clone(),
                source: McpSource::Codex,
                enabled: false, // discovered servers are off by default (only mycoder can enable)
                transport,
            })
        })
        .collect()
}

/// Read `mcpServers` from Claude Code (`~/.claude.json`) / Cursor (`~/.cursor/mcp.json`).
///
/// Transport comes from `type` or `transport` (`stdio` / `http` / `sse`); without it, the presence
/// of `url` decides. Entries with `disabled: true` are omitted (same as Codex's `enabled = false`).
pub fn parse_mcp_servers_json(text: &str, source: McpSource) -> Vec<McpServerConfig> {
    let Ok(value) = serde_json::from_str::<serde_json::Value>(text) else {
        return Vec::new();
    };
    let Some(table) = value.get("mcpServers").and_then(|v| v.as_object()) else {
        return Vec::new();
    };
    table
        .iter()
        .filter_map(|(name, entry)| {
            if entry.get("disabled").and_then(|v| v.as_bool()) == Some(true) {
                return None;
            }
            let transport = transport_from_parts(
                entry
                    .get("type")
                    .or_else(|| entry.get("transport"))
                    .and_then(|v| v.as_str()),
                entry.get("command").and_then(|v| v.as_str()),
                &json_string_array(entry.get("args")),
                &json_string_map(entry.get("env")),
                entry.get("url").and_then(|v| v.as_str()),
                &json_string_map(entry.get("headers")),
            )?;
            Some(McpServerConfig {
                name: name.clone(),
                source,
                enabled: false,
                transport,
            })
        })
        .collect()
}

fn toml_string_array(value: Option<&toml::Value>) -> Vec<String> {
    value
        .and_then(toml::Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|item| item.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default()
}

fn toml_string_map(value: Option<&toml::Value>) -> BTreeMap<String, String> {
    value
        .and_then(toml::Value::as_table)
        .map(|table| {
            table
                .iter()
                .filter_map(|(key, item)| Some((key.clone(), item.as_str()?.to_string())))
                .collect()
        })
        .unwrap_or_default()
}

fn json_string_array(value: Option<&serde_json::Value>) -> Vec<String> {
    value
        .and_then(|v| v.as_array())
        .map(|items| {
            items
                .iter()
                .filter_map(|item| item.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default()
}

fn json_string_map(value: Option<&serde_json::Value>) -> BTreeMap<String, String> {
    value
        .and_then(|v| v.as_object())
        .map(|map| {
            map.iter()
                .filter_map(|(key, item)| Some((key.clone(), item.as_str()?.to_string())))
                .collect()
        })
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Codex config in the same shape as the real thing (stdio / URL / disabled / no startup method).
    const CODEX_CONFIG: &str = r#"
model = "gpt-5"

[mcp_servers.pencil]
command = "/opt/pencil/mcp-server"
args = ["--app", "cursor"]

[mcp_servers.higgsfield]
url = "https://mcp.higgsfield.ai/mcp"

[mcp_servers.private]
url = "https://mcp.example.invalid/mcp"
bearer_token_env_var = "EXAMPLE_TOKEN"

[mcp_servers.computer-use]
command = "./SkyComputerUseClient"
enabled = false

[mcp_servers.broken]
startup_timeout_sec = 120
"#;

    fn stdio(command: &str) -> McpTransport {
        McpTransport::Stdio {
            command: command.to_string(),
            args: Vec::new(),
            env: BTreeMap::new(),
        }
    }

    fn find<'a>(servers: &'a [McpServerConfig], name: &str) -> &'a McpServerConfig {
        servers
            .iter()
            .find(|server| server.name == name)
            .unwrap_or_else(|| panic!("{name} is not in the list"))
    }

    #[test]
    fn codex_server_names_follow_the_session_codex_home() {
        let home = std::env::temp_dir().join(format!(
            "mycoder_codex_home_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|elapsed| elapsed.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&home).expect("can create the temp folder");
        std::fs::write(
            home.join("config.toml"),
            "[mcp_servers.work-only]\ncommand = \"x\"\n",
        )
        .expect("can write settings");
        assert_eq!(
            codex_configured_server_names_for(Some(&home)),
            vec!["work-only".to_string()],
            "read the config from the account location (CODEX_HOME)"
        );
        std::fs::remove_dir_all(&home).ok();
    }

    #[test]
    fn reads_codex_stdio_and_url_servers() {
        let servers = parse_codex_config(CODEX_CONFIG);
        // Disabled entries and entries without a startup method are dropped.
        assert_eq!(servers.len(), 3, "{servers:?}");
        assert!(
            servers.iter().all(|server| !server.enabled),
            "discovered servers are off by default"
        );
        assert!(servers
            .iter()
            .all(|server| server.source == McpSource::Codex));

        assert_eq!(
            find(&servers, "pencil").transport,
            McpTransport::Stdio {
                command: "/opt/pencil/mcp-server".to_string(),
                args: vec!["--app".to_string(), "cursor".to_string()],
                env: BTreeMap::new(),
            }
        );
        assert_eq!(
            find(&servers, "higgsfield").transport,
            McpTransport::Http {
                url: "https://mcp.higgsfield.ai/mcp".to_string(),
                headers: BTreeMap::new(),
            }
        );
        // bearer_token_env_var folds into the `${VAR}` in the Authorization header (resolved at
        // expansion time).
        let McpTransport::Http { headers, .. } = &find(&servers, "private").transport else {
            panic!("should be http");
        };
        assert_eq!(
            headers.get("Authorization").map(String::as_str),
            Some("Bearer ${EXAMPLE_TOKEN}")
        );
    }

    #[test]
    fn reads_claude_and_cursor_json_servers() {
        let json = r#"{
          "mcpServers": {
            "aws": { "type": "stdio", "command": "npx", "args": ["-y", "aws-mcp"], "env": {"A": "1"} },
            "remote": { "type": "http", "url": "https://example.invalid/mcp", "headers": {"X-Key": "v"} },
            "stream": { "type": "sse", "url": "https://example.invalid/sse" },
            "guessed": { "url": "https://example.invalid/guess" },
            "off": { "command": "x", "disabled": true }
          }
        }"#;
        let servers = parse_mcp_servers_json(json, McpSource::ClaudeCode);
        assert_eq!(servers.len(), 4, "{servers:?}");
        assert_eq!(
            find(&servers, "aws").transport,
            McpTransport::Stdio {
                command: "npx".to_string(),
                args: vec!["-y".to_string(), "aws-mcp".to_string()],
                env: BTreeMap::from([("A".to_string(), "1".to_string())]),
            }
        );
        assert!(matches!(
            find(&servers, "stream").transport,
            McpTransport::Sse { .. }
        ));
        // Without `type`, a url implies http (same interpretation as Claude Code / Cursor).
        assert!(matches!(
            find(&servers, "guessed").transport,
            McpTransport::Http { .. }
        ));
    }

    #[test]
    fn transport_inference_is_the_same_rule_everywhere() {
        let none = BTreeMap::new();
        let infer = |declared: Option<&str>, command: Option<&str>, url: Option<&str>| {
            transport_from_parts(declared, command, &[], &none, url, &none)
        };
        // Without a declaration, prefer url, then fall back to command.
        assert!(matches!(
            infer(None, Some("npx"), Some("https://example.invalid")),
            Some(McpTransport::Http { .. })
        ));
        assert!(matches!(
            infer(None, Some("npx"), None),
            Some(McpTransport::Stdio { .. })
        ));
        // The declaration wins (stdio means stdio even if a url is present).
        assert!(matches!(
            infer(Some("stdio"), Some("npx"), Some("https://example.invalid")),
            Some(McpTransport::Stdio { .. })
        ));
        assert!(matches!(
            infer(Some("sse"), None, Some("https://example.invalid")),
            Some(McpTransport::Sse { .. })
        ));
        assert!(matches!(
            infer(
                Some("streamableHttp"),
                None,
                Some("https://example.invalid")
            ),
            Some(McpTransport::Http { .. })
        ));
        // A declaration conflicting with the parts (stdio but no command) yields None, i.e. it is
        // not treated as a definition.
        assert!(infer(Some("stdio"), None, Some("https://example.invalid")).is_none());
        // A row with no parts at all means "only decides on/off".
        assert!(infer(None, None, None).is_none());
    }

    #[test]
    fn broken_files_yield_nothing_instead_of_panicking() {
        assert!(parse_codex_config("[[[ not toml").is_empty());
        assert!(parse_mcp_servers_json("{ not json", McpSource::Cursor).is_empty());
        // A config with no MCP servers is empty (not an error).
        assert!(parse_codex_config("model = \"gpt-5\"").is_empty());
        assert!(parse_mcp_servers_json(r#"{"projects":{}}"#, McpSource::ClaudeCode).is_empty());
    }

    #[test]
    fn discovered_servers_stay_off_until_settings_say_otherwise() {
        let discovered = parse_codex_config(CODEX_CONFIG);
        let resolved = resolve(&BTreeMap::new(), discovered.clone());
        assert!(
            resolved.iter().all(|server| !server.enabled),
            "a discovered server not in settings must not be enabled on its own"
        );

        let overrides = BTreeMap::from([(
            "higgsfield".to_string(),
            McpServerOverride {
                enabled: Some(true),
                transport: None,
            },
        )]);
        let resolved = resolve(&overrides, discovered);
        assert!(find(&resolved, "higgsfield").enabled);
        assert!(!find(&resolved, "pencil").enabled);
        // The source stays the discovery source (it doesn't masquerade as a mycoder definition).
        assert_eq!(find(&resolved, "higgsfield").source, McpSource::Codex);
    }

    #[test]
    fn own_definition_replaces_the_discovered_one_and_defaults_to_on() {
        let overrides = BTreeMap::from([
            (
                "pencil".to_string(),
                McpServerOverride {
                    enabled: None,
                    transport: Some(stdio("/usr/local/bin/pencil")),
                },
            ),
            (
                "muted".to_string(),
                McpServerOverride {
                    enabled: Some(false),
                    transport: Some(stdio("/usr/local/bin/muted")),
                },
            ),
        ]);
        let resolved = resolve(&overrides, parse_codex_config(CODEX_CONFIG));
        let pencil = find(&resolved, "pencil");
        assert_eq!(pencil.source, McpSource::Mycoder);
        assert!(
            pencil.enabled,
            "mycoder's own definitions are on by default"
        );
        assert_eq!(pencil.transport, stdio("/usr/local/bin/pencil"));
        assert!(!find(&resolved, "muted").enabled);
        // Silently ignore on/off rows with no match (copying another machine's settings.json won't
        // break anything).
        let orphan = BTreeMap::from([(
            "nowhere".to_string(),
            McpServerOverride {
                enabled: Some(true),
                transport: None,
            },
        )]);
        assert!(resolve(&orphan, Vec::new()).is_empty());
    }

    fn capabilities(http: bool, sse: bool) -> v1::McpCapabilities {
        v1::McpCapabilities::new().http(http).sse(sse)
    }

    fn server(name: &str, transport: McpTransport) -> McpServerConfig {
        McpServerConfig {
            name: name.to_string(),
            source: McpSource::Mycoder,
            enabled: true,
            transport,
        }
    }

    #[test]
    fn stdio_always_passes_but_http_needs_the_advertised_capability() {
        let servers = vec![
            server("local", stdio("/usr/local/bin/mcp")),
            server(
                "remote",
                McpTransport::Http {
                    url: "https://example.invalid/mcp".to_string(),
                    headers: BTreeMap::new(),
                },
            ),
        ];
        let (passed, skipped) = to_acp_servers(&servers, &capabilities(false, false));
        assert_eq!(passed.len(), 1);
        assert!(matches!(passed[0], v1::McpServer::Stdio(_)));
        assert_eq!(skipped.len(), 1);
        assert_eq!(skipped[0].0, "remote");
        assert!(matches!(
            skipped[0].1,
            McpSkipReason::UnsupportedTransport { .. }
        ));

        let (passed, skipped) = to_acp_servers(&servers, &capabilities(true, false));
        assert_eq!(passed.len(), 2);
        assert!(skipped.is_empty());
    }

    #[test]
    fn disabled_servers_are_not_sent_at_all() {
        let mut off = server("local", stdio("/usr/local/bin/mcp"));
        off.enabled = false;
        let (passed, skipped) = to_acp_servers(&[off], &capabilities(true, true));
        assert!(passed.is_empty());
        assert!(
            skipped.is_empty(),
            "don't list disabled rows among skip reasons"
        );
    }

    #[test]
    fn missing_environment_variables_skip_the_server_instead_of_sending_the_literal() {
        let name = "MYCODER_TEST_MCP_TOKEN_MISSING";
        std::env::remove_var(name);
        let servers = vec![server(
            "private",
            McpTransport::Http {
                url: "https://example.invalid/mcp".to_string(),
                headers: BTreeMap::from([(
                    "Authorization".to_string(),
                    format!("Bearer ${{{name}}}"),
                )]),
            },
        )];
        let (passed, skipped) = to_acp_servers(&servers, &capabilities(true, true));
        assert!(passed.is_empty());
        assert_eq!(skipped[0].1, McpSkipReason::MissingEnv(name.to_string()));
    }

    #[test]
    fn expands_environment_variables_in_headers() {
        let name = "MYCODER_TEST_MCP_TOKEN_PRESENT";
        std::env::set_var(name, "secret-value");
        let expanded = expand(&format!("Bearer ${{{name}}}!")).expect("expands");
        std::env::remove_var(name);
        assert_eq!(expanded, "Bearer secret-value!");
        // An unclosed `${` is treated as plain text (as written in the config).
        assert_eq!(expand("${UNCLOSED").expect("doesn't panic"), "${UNCLOSED");
    }

    #[test]
    fn discovery_reads_every_known_config_and_prefers_the_first_source() {
        let dir = std::env::temp_dir().join(format!("mycoder_mcp_discover_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join(".codex")).expect("can create");
        std::fs::create_dir_all(dir.join(".cursor")).expect("can create");
        std::fs::write(dir.join(".codex").join("config.toml"), CODEX_CONFIG).expect("can write");
        std::fs::write(
            dir.join(".claude.json"),
            r#"{"mcpServers":{"aws":{"command":"npx","args":["-y","aws-mcp"]}}}"#,
        )
        .expect("can write");
        std::fs::write(
            dir.join(".cursor").join("mcp.json"),
            r#"{"mcpServers":{"pencil":{"command":"/other/pencil"}}}"#,
        )
        .expect("can write");

        let resolved = resolve(&BTreeMap::new(), discover_in(&dir));
        assert_eq!(resolved.len(), 4, "{resolved:?}");
        assert_eq!(find(&resolved, "aws").source, McpSource::ClaudeCode);
        // For duplicate names, keep the first source read (Codex).
        assert_eq!(find(&resolved, "pencil").source, McpSource::Codex);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
