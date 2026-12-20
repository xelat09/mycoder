//! Launch-time environment for each adapter: thread model, Codex config, OpenCode Chat config.

use super::*;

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
    assert!(super::launch_model_env(&claude(), &super::SessionPreferences::default()).is_empty());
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
        super::apply_codex_launch_model(&codex, &preferences, &mut spec).expect("Leave as default");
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
    assert!(
        events.iter().any(|event| matches!(event,
            AgentEvent::SessionStarted { session_id, resumed: true, .. } if session_id == "previous"
        )),
        "{events:?}"
    );
    assert!(
        events.iter().any(|event| matches!(event,
            AgentEvent::AgentChunk(text) if text == "gpt-6.1-sol"
        )),
        "{events:?}"
    );
}
