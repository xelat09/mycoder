//! Turn-level behavior: boolean configs, one-shot CLIs, timeouts, and live agent tests.

use super::*;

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
        opencode.contains("opencode run")
            && opencode.contains(r#""{prompt}""#)
            && opencode.contains("< {excerpt}")
    );
    // Every built-in opts into the Chat composer's remembered model via the same POSIX conditional
    // (helpers run with the model new threads use; without it, the CLI's own default runs).
    let conditional = r#"${MYCODER_ONESHOT_MODEL:+--model "$MYCODER_ONESHOT_MODEL"}"#;
    for label in ["Claude Code", "Codex", "OpenCode"] {
        let template = AgentKind::by_label(label)
            .and_then(|k| k.oneshot())
            .unwrap();
        assert!(
            template.contains(conditional),
            "{label} must pass the chosen model when one is picked: {template}"
        );
    }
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
/// `cargo test -p acp_client --lib tests::turn::connect_times_out_on_silent_hang -- --ignored --exact`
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
    let error = result
        .expect_err("Silent hang results in a timeout error (does not result in an infinite wait)");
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
            "Answer 5 multiples of 3 in descending order, separated by commas only.".to_string(),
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
