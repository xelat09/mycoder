//! Launch environment for a session: Claude/Codex model hints and OpenCode Chat config.

use super::*;

/// Environment variables to replace Claude Code's executable (read by claude-agent-acp).
pub(crate) const CLAUDE_EXECUTABLE_ENV: &str = "CLAUDE_CODE_EXECUTABLE";

/// Did you inform the conversation that you did not use the [`CLAUDE_EXECUTABLE_ENV`] specification (once per app launch)?
/// The same thing will happen in every thread until you change the specification, so it will not be added to the conversation every time it happens (it will be posted to the log every time).
pub(crate) static MISSING_CLAUDE_EXECUTABLE_NOTICED: std::sync::atomic::AtomicBool =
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
pub(crate) fn ignore_missing_claude_executable(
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
pub(crate) fn missing_claude_executable(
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
pub(crate) fn launch_model_env(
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
pub(crate) fn apply_codex_launch_model(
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
pub(crate) const OPENCODE_CHAT_AGENT: &str = "mycoder-chat";

/// Env override carrying OpenCode config; stronger than the repo's `opencode.json`. Connections,
/// presets, and `agent_servers` can each set one — Chat merges the layers instead of letting the
/// last one win.
pub(crate) const OPENCODE_CONFIG_CONTENT_ENV: &str = "OPENCODE_CONFIG_CONTENT";

/// Instruction discovery is a plugin; plugins are **ordered add/remove operations**, so appending
/// the removal `-opencode.config.instruction` after any earlier layers' entries turns discovery
/// off without losing the user's other plugin entries.
pub(crate) const OPENCODE_DISABLE_INSTRUCTIONS: &str = "-opencode.config.instruction";

/// Resolve OpenCode's global config directory from the values the child process will see.
///
/// Same resolution as OpenCode itself: a non-empty `OPENCODE_CONFIG_DIR` wins, then a non-empty
/// `XDG_CONFIG_HOME` + `opencode`, then `HOME` + `.config/opencode`; an empty value falls
/// through to the next rule.
pub(crate) fn opencode_global_config_dir_from(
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
pub(crate) fn effective_child_env(spec: &CommandSpec, name: &str) -> Option<String> {
    match spec.env.get(name) {
        Some(value) => Some(value.clone()),
        None => std::env::var(name).ok(),
    }
}

pub(crate) fn opencode_global_config_dir(spec: &CommandSpec) -> Option<PathBuf> {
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
pub(crate) fn append_global_opencode_instructions(prompt: &str, spec: &CommandSpec) -> String {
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
pub(crate) fn merge_opencode_config(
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
pub(crate) fn apply_opencode_chat(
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
