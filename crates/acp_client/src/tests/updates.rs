//! `SessionUpdate` mapping to UI events plus idle-update handling.

use super::*;

fn mapped(update: v1::SessionUpdate) -> Vec<AgentEvent> {
    let mut events = Vec::new();
    session_update_events(update, |event| events.push(event));
    events
}

/// Advertisement of operation to target (initialize `_meta.goal`/O17 of Codex): Entrance only accepts extension methods,
/// Discard unknown operations (such as set). If there is no operation, it will not be released.
#[test]
fn goal_controls_come_from_the_initialize_meta() {
    let meta =
        |value: serde_json::Value| -> v1::Meta { serde_json::from_value(value).expect("object") };
    let codex = meta(json!({"goal": {
        "version": 1,
        "controlMethod": "_session/goal",
        "actions": ["set", "pause", "resume", "clear"]
    }}));
    assert_eq!(
        goal_controls(Some(&codex)),
        Some((
            "_session/goal".to_string(),
            vec![GoalAction::Pause, GoalAction::Resume, GoalAction::Clear]
        ))
    );
    let standard = meta(json!({"goal": {"controlMethod": "session/prompt", "actions": ["pause"]}}));
    assert_eq!(
        goal_controls(Some(&standard)),
        None,
        "Do not call standard methods"
    );
    let only_set = meta(json!({"goal": {"controlMethod": "_session/goal", "actions": ["set"]}}));
    assert_eq!(goal_controls(Some(&only_set)), None);
    assert_eq!(goal_controls(None), None);
    assert_eq!(GoalAction::Pause.as_str(), "pause");
}

/// Subagent steps (O17): Claude puts the parent's id on `_meta.claudeCode.parentToolUseId`.
/// Copy to both start and update. Unmarked steps/empty IDs are parentless.
#[test]
fn subagent_steps_carry_their_parent_tool_call() {
    let child: v1::ToolCall = serde_json::from_value(json!({
        "toolCallId": "toolu_child",
        "title": "Read src/lib.rs",
        "kind": "read",
        "_meta": {"claudeCode": {"parentToolUseId": "toolu_task", "toolName": "Read"}}
    }))
    .expect("Can parse ToolCall");
    let events = mapped(v1::SessionUpdate::ToolCall(child));
    let [AgentEvent::ToolStarted(started)] = events.as_slice() else {
        panic!("ToolStarted one: {events:?}");
    };
    assert_eq!(started.parent.as_deref(), Some("toolu_task"));

    let update: v1::ToolCallUpdate = serde_json::from_value(json!({
        "toolCallId": "toolu_child",
        "status": "completed",
        "_meta": {"claudeCode": {"parentToolUseId": "toolu_task"}}
    }))
    .expect("Can parse ToolCallUpdate");
    let events = mapped(v1::SessionUpdate::ToolCallUpdate(update));
    let [AgentEvent::ToolUpdated(updated)] = events.as_slice() else {
        panic!("ToolUpdated one: {events:?}");
    };
    assert_eq!(updated.parent.as_deref(), Some("toolu_task"));

    for meta in [json!({}), json!({"claudeCode": {"parentToolUseId": ""}})] {
        let top: v1::ToolCall = serde_json::from_value(json!({
            "toolCallId": "toolu_top",
            "title": "Task",
            "_meta": meta
        }))
        .expect("Can parse ToolCall");
        let events = mapped(v1::SessionUpdate::ToolCall(top));
        let [AgentEvent::ToolStarted(started)] = events.as_slice() else {
            panic!("ToolStarted one: {events:?}");
        };
        assert!(
            started.parent.is_none(),
            "If there is no parent's mark, it is a normal procedure."
        );
    }
}

/// `AvailableCommandsUpdate` becomes `Commands` with the entire list (with/without hint).
/// `SessionInfoUpdate` distinguishes between "value / null / none" of title, and `_meta.goal` becomes the target.
#[test]
fn session_updates_map_commands_titles_and_goals() {
    let commands = mapped(v1::SessionUpdate::AvailableCommandsUpdate(
        v1::AvailableCommandsUpdate::new(vec![
            v1::AvailableCommand::new("compact", "Summarize conversations to free up context"),
            v1::AvailableCommand::new("review", "Review changes").input(
                v1::AvailableCommandInput::Unstructured(v1::UnstructuredCommandInput::new(
                    "optional review instructions",
                )),
            ),
            v1::AvailableCommand::new("mcp:github:pr", "make PR").input(
                v1::AvailableCommandInput::Unstructured(v1::UnstructuredCommandInput::new("  ")),
            ),
        ]),
    ));
    let [AgentEvent::Commands(commands)] = commands.as_slice() else {
        panic!("One Commands: {commands:?}");
    };
    assert_eq!(
        commands,
        &vec![
            SlashCommand {
                name: "compact".into(),
                description: "Summarize conversations to free up context".into(),
                hint: None,
            },
            SlashCommand {
                name: "review".into(),
                description: "Review changes".into(),
                hint: Some("optional review instructions".into()),
            },
            SlashCommand {
                name: "mcp:github:pr".into(),
                description: "make PR".into(),
                hint: None,
            },
        ],
        "A hint with only blank spaces is treated as no hint."
    );

    let titled = mapped(v1::SessionUpdate::SessionInfoUpdate(
        v1::SessionInfoUpdate::new().title("Login fix"),
    ));
    assert!(
        matches!(titled.as_slice(), [AgentEvent::TitleChanged(Some(title))] if title == "Login fix"),
        "{titled:?}"
    );
    let cleared = mapped(v1::SessionUpdate::SessionInfoUpdate(
        v1::SessionInfoUpdate::new().title(None),
    ));
    assert!(
        matches!(cleared.as_slice(), [AgentEvent::TitleChanged(None)]),
        "null clears the name: {cleared:?}"
    );

    let mut goal_meta = serde_json::Map::new();
    goal_meta.insert(
        "goal".into(),
        json!({"objective": "make test green", "status": "paused", "tokensUsed": 12}),
    );
    let goal = mapped(v1::SessionUpdate::SessionInfoUpdate(
        v1::SessionInfoUpdate::new().meta(goal_meta),
    ));
    assert_eq!(
        goal.len(),
        1,
        "Do not delete conversation name with notification without title (goal only): {goal:?}"
    );
    assert!(
        matches!(
            &goal[0],
            AgentEvent::GoalChanged(Some(AgentGoal { objective, status: GoalStatus::Paused }))
                if objective == "make test green"
        ),
        "{goal:?}"
    );
    let mut goal_cleared = serde_json::Map::new();
    goal_cleared.insert("goal".into(), serde_json::Value::Null);
    let cleared_goal = mapped(v1::SessionUpdate::SessionInfoUpdate(
        v1::SessionInfoUpdate::new().meta(goal_cleared),
    ));
    assert!(
        matches!(cleared_goal.as_slice(), [AgentEvent::GoalChanged(None)]),
        "{cleared_goal:?}"
    );
    // No `_meta`-only notifications like Claude's file change report.
    let mut other_meta = serde_json::Map::new();
    other_meta.insert("jetbrains".into(), json!({"air": {}}));
    assert!(mapped(v1::SessionUpdate::SessionInfoUpdate(
        v1::SessionInfoUpdate::new().meta(other_meta)
    ))
    .is_empty());
}

/// `usage_update` (actual form sent by claude-agent-acp): context usage plus
/// Stream `cost` (cumulative conversation total) and `rate_limit_event`'s relay `_meta["_claude/rateLimit"]` without discarding it.
#[test]
fn usage_updates_carry_cost_and_rate_limits() {
    let result: v1::SessionUpdate = serde_json::from_value(json!({
        "sessionUpdate": "usage_update",
        "used": 52_000,
        "size": 200_000,
        "cost": {"amount": 1.25, "currency": "USD"},
        "_meta": {"_claude/model": "claude-opus-5[1m]"}
    }))
    .expect("Can read usage_update");
    let events = mapped(result);
    assert!(
        matches!(
            events.as_slice(),
            [
                AgentEvent::Usage { used: 52_000, size: 200_000 },
                AgentEvent::SessionCost { amount, currency },
            ] if (*amount - 1.25).abs() < 1e-9 && currency == "USD"
        ),
        "{events:?}"
    );

    let rate_limit: v1::SessionUpdate = serde_json::from_value(json!({
        "sessionUpdate": "usage_update",
        "used": 52_000,
        "size": 200_000,
        "_meta": {
            "_claude/rateLimit": {
                "status": "allowed_warning",
                "resetsAt": 1_790_000_000,
                "rateLimitType": "five_hour",
                "utilization": 0.85,
                "unifiedWindows": {
                    "five_hour": {"utilization": 0.85, "resetsAt": 1_790_000_000},
                    "seven_day": {"utilization": 0.2, "resetsAt": 1_790_400_000}
                }
            },
            "_claude/model": "claude-opus-5[1m]"
        }
    }))
    .expect("Can read usage_update");
    let events = mapped(rate_limit);
    let [AgentEvent::Usage { .. }, AgentEvent::RateLimits(limits)] = events.as_slice() else {
        panic!("Usage and RateLimits: {events:?}");
    };
    assert_eq!(limits.status, Some(usage::LimitStatus::Warning));
    assert_eq!(limits.windows.len(), 2);

    // Do not flush the broken cost (negative). `_meta` without rate limit also adds nothing.
    let odd: v1::SessionUpdate = serde_json::from_value(json!({
        "sessionUpdate": "usage_update",
        "used": 1,
        "size": 2,
        "cost": {"amount": -3.0, "currency": "USD"},
        "_meta": {"_claude/origin": {"kind": "task-notification"}}
    }))
    .expect("Can read usage_update");
    assert!(
        matches!(
            mapped(odd).as_slice(),
            [AgentEvent::Usage { used: 1, size: 2 }]
        ),
        "Throw away negative costs"
    );
}

/// Fake agent: When prompted, send rate limit and cost during turn, with `_meta.quota`
/// Respond (same form as `turnOutcome` in claude-agent-acp).
const AGENT_THAT_REPORTS_USAGE: &str = r#"
import json, sys

def send(obj):
    sys.stdout.write(json.dumps(obj) + "\n")
    sys.stdout.flush()

def update(sid, body):
    send({"jsonrpc": "2.0", "method": "session/update",
          "params": {"sessionId": sid, "update": body}})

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
        send({"jsonrpc": "2.0", "id": rid, "result": {"sessionId": "sess-1"}})
    elif method == "session/prompt":
        sid = params["sessionId"]
        update(sid, {"sessionUpdate": "usage_update", "used": 900, "size": 200000,
                     "_meta": {"_claude/rateLimit": {"status": "allowed", "rateLimitType": "five_hour",
                                                     "resetsAt": 1790000000, "utilization": 0.42}}})
        update(sid, {"sessionUpdate": "agent_message_chunk",
                     "content": {"type": "text", "text": "done"}})
        update(sid, {"sessionUpdate": "usage_update", "used": 1200, "size": 200000,
                     "cost": {"amount": 0.37, "currency": "USD"}})
        send({"jsonrpc": "2.0", "id": rid, "result": {
            "stopReason": "end_turn",
            "usage": {"inputTokens": 10, "outputTokens": 20, "cachedReadTokens": 30,
                      "cachedWriteTokens": 40, "totalTokens": 100},
            "_meta": {"quota": {
                "token_count": {"totalTokens": 100, "inputTokens": 10, "cachedInputTokens": 30,
                                "cachedWriteTokens": 40, "outputTokens": 20,
                                "reasoningOutputTokens": 0},
                "model_usage": [{"model": "claude-opus-5[1m]", "token_count": {
                    "totalTokens": 100, "inputTokens": 10, "cachedInputTokens": 30,
                    "cachedWriteTokens": 40, "outputTokens": 20, "reasoningOutputTokens": 0}}]}}}})
        sys.exit(0)
"#;

/// `_meta.quota` at the end of the turn becomes `TurnUsage` and arrives before `TurnEnded`. during a turn
/// Cost and rate limit also flow.
#[test]
fn turn_usage_arrives_before_turn_end() {
    let Some((outcome, events)) = run_fake_agent_until_session_ends(
        AGENT_THAT_REPORTS_USAGE,
        SessionPreferences::default(),
        Some("Do it"),
    ) else {
        eprintln!("Skip because python3 is not in PATH");
        return;
    };
    outcome.expect("Session ends normally");
    let usage_at = events
        .iter()
        .position(|event| {
            matches!(
                event,
                AgentEvent::TurnUsage(usage::TurnTokens {
                    input: 10,
                    output: 20,
                    cached_read: 30,
                    cached_write: 40,
                    total: 100,
                })
            )
        })
        .unwrap_or_else(|| panic!("TurnUsage arrives: {events:?}"));
    let ended_at = events
        .iter()
        .position(|event| matches!(event, AgentEvent::TurnEnded { .. }))
        .unwrap_or_else(|| panic!("TurnEnded arrives: {events:?}"));
    assert!(
        usage_at < ended_at,
        "TurnUsage is before TurnEnded: {events:?}"
    );
    assert!(
        events.iter().any(|event| matches!(
            event,
            AgentEvent::SessionCost { amount, .. } if (*amount - 0.37).abs() < 1e-9
        )),
        "{events:?}"
    );
    assert!(
        events.iter().any(
            |event| matches!(event, AgentEvent::RateLimits(limits) if limits.windows.len() == 1)
        ),
        "{events:?}"
    );
}

/// Send the slash command with only one block of text (start = end = `/…`). Claude is at the end, Codex is
/// Since the first block is read as a command, it will not work if it is not one block.
#[test]
fn a_slash_command_travels_as_a_single_text_block() {
    let (event_tx, _event_rx) = mpsc::unbounded();
    let blocks = prompt_blocks("/review Authentication".into(), Vec::new(), true, &event_tx);
    let [v1::ContentBlock::Text(text)] = blocks.as_slice() else {
        panic!("Only one block of text: {blocks:?}");
    };
    assert_eq!(text.text, "/review Authentication");
}

/// Set up a fake agent and fire events until `until` is satisfied (up to 10 seconds) without sending prompts.
/// Collect, close the transmission path, and end the session (for validating updates that arrive while waiting).
fn collect_idle_events(
    script: &str,
    until: impl Fn(&[AgentEvent]) -> bool,
) -> Option<Vec<AgentEvent>> {
    use futures::future::FutureExt as _;
    let command = fake_agent_command(script)?;
    let (command_tx, command_rx) = mpsc::unbounded::<SessionCommand>();
    let (event_tx, mut event_rx) = mpsc::unbounded();
    Some(futures::executor::block_on(async move {
        let session = run_session(command, SessionPreferences::default(), command_rx, event_tx);
        let collect = async move {
            let mut seen = Vec::new();
            // The upper limit includes starting the fake agent (python). In the Windows runner, the tests are lined up and heavy.
            // It took nearly 10 seconds just to start up, and it was canceled before it arrived (PR
            // If the conditions are met, it will break out immediately, so even if it is long, it will not be slow (insurance when it hardens).
            let deadline = blocking::unblock(|| std::thread::sleep(Duration::from_secs(60))).fuse();
            futures::pin_mut!(deadline);
            loop {
                let next = event_rx.next().fuse();
                futures::pin_mut!(next);
                futures::select! {
                    event = next => match event {
                        Some(event) => {
                            seen.push(event);
                            if until(&seen) {
                                break;
                            }
                        }
                        None => break,
                    },
                    () = deadline => break,
                }
            }
            drop(command_tx);
            while let Some(event) = event_rx.next().await {
                seen.push(event);
            }
            seen
        };
        let (outcome, seen) = futures::join!(session, collect);
        outcome.expect("Session ends normally");
        seen
    }))
}

/// Fake agent: immediately after answering `session/new` (no prompt comes), list commands twice
/// (The second time, replace the entire amount), send only `_meta`, `session_info_update`, and the conversation name.
const AGENT_WITH_IDLE_UPDATES: &str = r#"
import json, sys

def send(obj):
    sys.stdout.write(json.dumps(obj) + "\n")
    sys.stdout.flush()

def update(sid, body):
    send({"jsonrpc": "2.0", "method": "session/update",
          "params": {"sessionId": sid, "update": body}})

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
        send({"jsonrpc": "2.0", "id": rid, "result": {"sessionId": "sess-1"}})
        update("sess-1", {"sessionUpdate": "available_commands_update",
                          "availableCommands": [
                              {"name": "compact", "description": "Compact", "input": None},
                              {"name": "review", "description": "Review",
                               "input": {"hint": "instructions"}}]})
        update("sess-1", {"sessionUpdate": "available_commands_update",
                          "availableCommands": [
                              {"name": "compact", "description": "Compact", "input": None},
                              {"name": "goal", "description": "Set a goal",
                               "input": {"hint": "[<objective>|clear]"}},
                              {"name": "mcp:github:pr", "description": "Open a PR"}]})
        update("sess-1", {"sessionUpdate": "session_info_update",
                          "_meta": {"jetbrains": {"air": {}}}})
        update("sess-1", {"sessionUpdate": "session_info_update",
                          "title": "Login fix", "updatedAt": "2026-09-26T00:00:00Z"})
"#;

/// Regression testing (O2): Also read updates that arrive while waiting (outside of turn). The previous wait loop was command and
/// Waits only for EOF, the command list immediately after `session/new`, the conversation name after the turn, and the next prompt.
/// It didn't reach the UI until I sent it. Verify that both prompts are received without sending a single prompt.
#[test]
fn commands_and_title_reach_the_ui_while_idle() {
    let Some(events) = collect_idle_events(AGENT_WITH_IDLE_UPDATES, |events| {
        events
            .iter()
            .any(|event| matches!(event, AgentEvent::TitleChanged(_)))
    }) else {
        eprintln!("Skip because python3 is not in PATH");
        return;
    };
    let lists: Vec<Vec<String>> = events
        .iter()
        .filter_map(|event| match event {
            AgentEvent::Commands(commands) => Some(
                commands
                    .iter()
                    .map(|command| command.name.clone())
                    .collect(),
            ),
            _ => None,
        })
        .collect();
    assert_eq!(
        lists,
        vec![
            vec!["compact".to_string(), "review".to_string()],
            vec![
                "compact".to_string(),
                "goal".to_string(),
                "mcp:github:pr".to_string()
            ],
        ],
        "The list will be displayed in full each time in the order received: {events:?}"
    );
    let titles: Vec<Option<String>> = events
        .iter()
        .filter_map(|event| match event {
            AgentEvent::TitleChanged(title) => Some(title.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(
        titles,
        vec![Some("Login fix".to_string())],
        "Notifications with only `_meta` do not remove name: {events:?}"
    );
    assert!(
        !events
            .iter()
            .any(|event| matches!(event, AgentEvent::TurnStarted)),
        "No prompt sent: {events:?}"
    );
}

/// Fake agent: Plays the history text, command list, and conversation name during `session/load`, then responds.
const AGENT_THAT_REPLAYS_STATE_ON_LOAD: &str = r#"
import json, sys

def send(obj):
    sys.stdout.write(json.dumps(obj) + "\n")
    sys.stdout.flush()

def update(sid, body):
    send({"jsonrpc": "2.0", "method": "session/update",
          "params": {"sessionId": sid, "update": body}})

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
                         "agentCapabilities": {"loadSession": True}}})
    elif method == "session/load":
        sid = params["sessionId"]
        update(sid, {"sessionUpdate": "agent_message_chunk",
                     "content": {"type": "text", "text": "old history"}})
        update(sid, {"sessionUpdate": "available_commands_update",
                     "availableCommands": [{"name": "compact", "description": "Compact"}]})
        update(sid, {"sessionUpdate": "session_info_update", "title": "last conversation"})
        send({"jsonrpc": "2.0", "id": rid, "result": {}})
    elif method == "session/prompt":
        send({"jsonrpc": "2.0", "id": rid, "result": {"stopReason": "end_turn"}})
        sys.exit(0)
"#;

/// When playing `session/load`, the main text is discarded (no double display), but the status (command list/conversation name) is
/// Flow to UI without throwing away.
#[test]
fn resume_keeps_replayed_state_but_drops_replayed_history() {
    let preferences = SessionPreferences {
        resume: Some("prev-1".into()),
        ..SessionPreferences::default()
    };
    let Some((outcome, events)) = run_fake_agent_until_session_ends(
        AGENT_THAT_REPLAYS_STATE_ON_LOAD,
        preferences,
        Some("continuation"),
    ) else {
        eprintln!("Skip because python3 is not in PATH");
        return;
    };
    outcome.expect("Session ends normally");
    assert!(
        !events
            .iter()
            .any(|event| matches!(event, AgentEvent::AgentChunk(text) if text == "old history")),
        "The played text will not be played: {events:?}"
    );
    assert!(
        events.iter().any(|event| matches!(
            event,
            AgentEvent::Commands(commands) if commands.len() == 1 && commands[0].name == "compact"
        )),
        "Show the list of commands being played: {events:?}"
    );
    assert!(
        events.iter().any(|event| matches!(
            event,
            AgentEvent::TitleChanged(Some(title)) if title == "last conversation"
        )),
        "Also plays the name of the conversation being played: {events:?}"
    );
}
