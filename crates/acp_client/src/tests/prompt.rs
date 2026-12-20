//! Prompt payloads (images, MCP servers) and session config preferences.

use super::*;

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
        events
            .iter()
            .any(|event| matches!(event, AgentEvent::Notice(message) if message.contains("image"))),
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
