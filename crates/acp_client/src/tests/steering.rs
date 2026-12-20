//! Mid-turn steering: advertisement, delivery, and turn-over handling.

use super::*;

const STEERING_AGENT: &str = r#"
import json, sys

ADVERTISE = __ADVERTISE__
ON_STEER = "__ON_STEER__"

def send(obj):
    sys.stdout.write(json.dumps(obj, ensure_ascii=False) + "\n")
    sys.stdout.flush()

def chunk(text):
    send({"jsonrpc": "2.0", "method": "session/update",
          "params": {"sessionId": "steer-1",
                     "update": {"sessionUpdate": "agent_message_chunk",
                                "content": {"type": "text", "text": text}}}})

seen = []
prompts = 0
pending = None
for line in sys.stdin:
    if not line.strip():
        continue
    msg = json.loads(line)
    method = msg.get("method")
    rid = msg.get("id")
    params = msg.get("params") or {}
    if method:
        seen.append(method)
    if method == "initialize":
        result = {"protocolVersion": params.get("protocolVersion", 1)}
        if ADVERTISE:
            result["_meta"] = {"steering": {"supported": True}}
        send({"jsonrpc": "2.0", "id": rid, "result": result})
    elif method == "session/new":
        send({"jsonrpc": "2.0", "id": rid, "result": {"sessionId": "steer-1"}})
    elif method == "session/prompt":
        prompts += 1
        if prompts == 1:
            pending = rid
            chunk("working")
        else:
            chunk("seen:" + ",".join(seen))
            send({"jsonrpc": "2.0", "id": rid, "result": {"stopReason": "end_turn"}})
    elif method == "_session/steering":
        steer = {"text": params["prompt"][-1]["text"], "meta": params.get("_meta")}
        if ON_STEER == "inject" and pending is not None:
            send({"jsonrpc": "2.0", "id": rid, "result": {"outcome": "injected"}})
            chunk("steered:" + json.dumps(steer, ensure_ascii=False, sort_keys=True))
            send({"jsonrpc": "2.0", "id": pending, "result": {"stopReason": "end_turn"}})
        else:
            if pending is not None:
                send({"jsonrpc": "2.0", "id": pending, "result": {"stopReason": "end_turn"}})
            send({"jsonrpc": "2.0", "id": rid,
                  "result": {"outcome": "promptRequired", "reason": "noRunningTurn"}})
        pending = None
    elif method == "session/cancel":
        if pending is not None:
            send({"jsonrpc": "2.0", "id": pending, "result": {"stopReason": "cancelled"}})
            pending = None
"#;

fn steering_agent(advertise: bool, on_steer: &str) -> String {
    STEERING_AGENT
        .replace("__ADVERTISE__", if advertise { "True" } else { "False" })
        .replace("__ON_STEER__", on_steer)
}

/// UI stand-in: spin the fake agent's session, and `script` (which sees the incoming event and sends the next command)
/// Close the transmission path when finished. The return value is all events received.
fn run_steering_scenario(
    agent: &str,
    first_prompt: &str,
    script: impl AsyncFnOnce(
        &mpsc::UnboundedSender<SessionCommand>,
        &mut mpsc::UnboundedReceiver<AgentEvent>,
        &mut Vec<AgentEvent>,
    ),
) -> Option<Vec<AgentEvent>> {
    let command = fake_agent_command(agent)?;
    let (command_tx, command_rx) = mpsc::unbounded();
    let (event_tx, mut event_rx) = mpsc::unbounded();
    command_tx
        .unbounded_send(SessionCommand::Prompt(first_prompt.into()))
        .expect("send");
    Some(futures::executor::block_on(async move {
        let session = run_session(command, SessionPreferences::default(), command_rx, event_tx);
        let scenario = async move {
            let mut seen = Vec::new();
            script(&command_tx, &mut event_rx, &mut seen).await;
            // Drop command_tx after finishing the scenario (the loop will be folded if it is closed during the turn).
            drop(command_tx);
            seen
        };
        let (outcome, seen) = futures::join!(session, scenario);
        outcome.expect("Session ends normally");
        seen
    }))
}

/// Read up to the event corresponding to `until` and add what you read to `seen`.
async fn read_until(
    event_rx: &mut mpsc::UnboundedReceiver<AgentEvent>,
    seen: &mut Vec<AgentEvent>,
    until: impl Fn(&AgentEvent) -> bool,
) {
    loop {
        let event = event_rx.next().await.expect("event was interrupted");
        let done = until(&event);
        seen.push(event);
        if done {
            return;
        }
    }
}

fn is_turn_end(event: &AgentEvent) -> bool {
    matches!(event, AgentEvent::TurnEnded { .. })
}

fn is_working(event: &AgentEvent) -> bool {
    matches!(event, AgentEvent::AgentChunk(text) if text == "working")
}

fn steerable_of(events: &[AgentEvent]) -> bool {
    events
        .iter()
        .find_map(|event| match event {
            AgentEvent::SessionStarted { steerable, .. } => Some(*steerable),
            _ => None,
        })
        .unwrap_or_else(|| panic!("Expecting SessionStarted: {events:?}"))
}

fn chunk_starting_with<'a>(events: &'a [AgentEvent], prefix: &str) -> &'a str {
    events
        .iter()
        .find_map(|event| match event {
            AgentEvent::AgentChunk(text) => text.strip_prefix(prefix),
            _ => None,
        })
        .unwrap_or_else(|| panic!("Expect a chunk of `{prefix}`: {events:?}"))
}

fn position_of(events: &[AgentEvent], wanted: impl Fn(&AgentEvent) -> bool) -> usize {
    events
        .iter()
        .position(wanted)
        .unwrap_or_else(|| panic!("There are no expected events: {events:?}"))
}

/// With advertisement (`_meta.steering.supported` in initialize): `Steer` during turn is `_session/steering`
/// **during that turn** arrives, `session/cancel` does not appear, and the turn remains as one and closes with `end_turn`.
/// The result of the insertion (`Injected`) reaches the UI before the end of the turn.
#[test]
fn steering_reaches_the_running_turn_without_cancelling_it() {
    let agent = steering_agent(true, "inject");
    let Some(events) = run_steering_scenario(
        &agent,
        "first request",
        async |command_tx, event_rx, seen| {
            read_until(event_rx, seen, is_working).await;
            command_tx
                .unbounded_send(SessionCommand::Steer {
                    id: 7,
                    text: "After all, fix README as well.".into(),
                    images: Vec::new(),
                })
                .expect("steer");
            read_until(event_rx, seen, is_turn_end).await;
            //Receive what appears on the line (no cancel) as the answer to the next prompt.
            command_tx
                .unbounded_send(SessionCommand::Prompt("confirmation".into()))
                .expect("prompt");
            read_until(event_rx, seen, is_turn_end).await;
        },
    ) else {
        eprintln!("Skip because python3 is not in PATH");
        return;
    };

    assert!(steerable_of(&events), "Unable to read ad: {events:?}");
    let steered = position_of(&events, |event| {
        matches!(
            event,
            AgentEvent::Steered {
                id: 7,
                outcome: SteerOutcome::Injected
            }
        )
    });
    let first_end = position_of(&events, is_turn_end);
    assert!(
        steered < first_end,
        "Insertion results are past the end of the turn: {events:?}"
    );
    assert!(
        matches!(
            events[first_end],
            AgentEvent::TurnEnded {
                reason: TurnEnd::Completed
            }
        ),
        "{events:?}"
    );
    let turns_started = events[..first_end]
        .iter()
        .filter(|event| matches!(event, AgentEvent::TurnStarted))
        .count();
    assert_eq!(
        turns_started, 1,
        "Insertion does not create new turns: {events:?}"
    );
    // The inserted sentence and the request at the end of the turn (`promptRequired`) went straight on the line.
    let steer: serde_json::Value =
        serde_json::from_str(chunk_starting_with(&events, "steered:")).expect("JSON");
    assert_eq!(steer["text"], "After all, fix README as well.");
    assert_eq!(
        steer["meta"],
        serde_json::json!({"steering": {"idleBehavior": "promptRequired"}})
    );
    assert_eq!(
        chunk_starting_with(&events, "seen:"),
        "initialize,session/new,session/prompt,_session/steering,session/prompt",
        "session/cancel does not appear"
    );
}

/// No ads: `Steer` is returned as `Refused` without being sent to the line, and the UI continues to suspend → resend as before.
/// (turn closes with `session/cancel` → `Cancelled` → sends the same sentence as a new turn).
#[test]
fn without_the_advertisement_now_means_cancel_then_resend() {
    let agent = steering_agent(false, "inject");
    let Some(events) = run_steering_scenario(
        &agent,
        "first request",
        async |command_tx, event_rx, seen| {
            read_until(event_rx, seen, is_working).await;
            command_tx
                .unbounded_send(SessionCommand::Steer {
                    id: 8,
                    text: "After all, fix README as well.".into(),
                    images: Vec::new(),
                })
                .expect("steer");
            read_until(event_rx, seen, |event| {
                matches!(event, AgentEvent::Steered { id: 8, .. })
            })
            .await;
            // Clean up the UI (same procedure as agent_panel's send_queued_now / on_steered).
            command_tx
                .unbounded_send(SessionCommand::Cancel)
                .expect("cancel");
            read_until(event_rx, seen, is_turn_end).await;
            command_tx
                .unbounded_send(SessionCommand::Prompt(
                    "After all, fix README as well.".into(),
                ))
                .expect("resend");
            read_until(event_rx, seen, is_turn_end).await;
        },
    ) else {
        eprintln!("Skip because python3 is not in PATH");
        return;
    };

    assert!(
        !steerable_of(&events),
        "Can be inserted even though there is no advertisement: {events:?}"
    );
    assert!(
        events.iter().any(|event| matches!(
            event,
            AgentEvent::Steered {
                id: 8,
                outcome: SteerOutcome::Refused(_)
            }
        )),
        "{events:?}"
    );
    let first_end = position_of(&events, is_turn_end);
    assert!(
        matches!(
            events[first_end],
            AgentEvent::TurnEnded {
                reason: TurnEnd::Interrupted
            }
        ),
        "Close on abort: {events:?}"
    );
    assert_eq!(
        chunk_starting_with(&events, "seen:"),
        "initialize,session/new,session/prompt,session/cancel,session/prompt",
        "Do not send `_session/steering` to agents without advertising."
    );
}

/// Insertion arrived at the end of the turn (the agent returns the prompt response first, and the `promptRequired`
/// Return statement): The result is `TurnOver` (not received), this layer does not automatically change it to `session/prompt`
/// (Resending is the responsibility of the UI). If `Steer` arrived while you were waiting, don't put it on the line and turn it into `TurnOver`.
#[test]
fn a_steer_that_misses_the_turn_is_handed_back_unsent() {
    let agent = steering_agent(true, "turn_over");
    let Some(events) = run_steering_scenario(
        &agent,
        "first request",
        async |command_tx, event_rx, seen| {
            read_until(event_rx, seen, is_working).await;
            command_tx
                .unbounded_send(SessionCommand::Steer {
                    id: 9,
                    text: "Sentences that didn't arrive in time".into(),
                    images: Vec::new(),
                })
                .expect("steer");
            // The end and merge results don't matter which comes first (the UI will return to the send queue in either order).
            let mut ended = false;
            let mut steered = false;
            while !(ended && steered) {
                let event = event_rx.next().await.expect("event was interrupted");
                ended |= is_turn_end(&event);
                steered |= matches!(event, AgentEvent::Steered { id: 9, .. });
                seen.push(event);
            }
            // Do not send pending inserts.
            command_tx
                .unbounded_send(SessionCommand::Steer {
                    id: 10,
                    text: "waiting statement".into(),
                    images: Vec::new(),
                })
                .expect("idle steer");
            read_until(event_rx, seen, |event| {
                matches!(event, AgentEvent::Steered { id: 10, .. })
            })
            .await;
            command_tx
                .unbounded_send(SessionCommand::Prompt(
                    "Sentences that didn't arrive in time".into(),
                ))
                .expect("resend");
            read_until(event_rx, seen, is_turn_end).await;
        },
    ) else {
        eprintln!("Skip because python3 is not in PATH");
        return;
    };

    for wanted in [9, 10] {
        assert!(
            events.iter().any(|event| matches!(
                event,
                AgentEvent::Steered {
                    id,
                    outcome: SteerOutcome::TurnOver
                } if *id == wanted
            )),
            "id {wanted} is TurnOver: {events:?}"
        );
    }
    assert_eq!(
        chunk_starting_with(&events, "seen:"),
        "initialize,session/new,session/prompt,_session/steering,session/prompt",
        "There are no cancels, no arbitrary session/prompts, and no waiting plug-ins."
    );
}

/// The ad only reads the **top level** `_meta.steering.supported` of initialize (inside `agentCapabilities`)
/// No advertisements for the same name or values ​​other than `true`).
#[test]
fn steering_advertisement_is_read_from_the_top_level_meta() {
    let meta =
        |value: serde_json::Value| -> v1::Meta { serde_json::from_value(value).expect("meta") };
    assert!(steering_supported(Some(&meta(
        json!({"steering": {"supported": true}, "goal": {}})
    ))));
    assert!(!steering_supported(Some(&meta(
        json!({"steering": {"supported": false}})
    ))));
    assert!(!steering_supported(Some(&meta(
        json!({"steering": {"supported": "yes"}})
    ))));
    assert!(!steering_supported(Some(&meta(json!({"goal": {}})))));
    assert!(!steering_supported(None));
    // Form of initialize response of real adapter (claude-agent-acp 0.81.2 / codex-acp 1.13.1).
    let response: v1::InitializeResponse = serde_json::from_value(json!({
        "protocolVersion": 1,
        "agentCapabilities": {"loadSession": true, "_meta": {"steering": {"supported": true}}},
        "_meta": {"steering": {"supported": true}}
    }))
    .expect("initialize response");
    assert!(steering_supported(response.meta.as_ref()));
    let nested_only: v1::InitializeResponse = serde_json::from_value(json!({
        "protocolVersion": 1,
        "agentCapabilities": {"_meta": {"steering": {"supported": true}}}
    }))
    .expect("initialize response");
    assert!(!steering_supported(nested_only.meta.as_ref()));
}

/// How to read the response `outcome`. Unknown values, missing values, and errors are "not received" (changed to resend).
#[test]
fn steer_outcomes_map_to_delivered_or_not() {
    assert_eq!(
        steer_outcome(Ok(json!({"outcome": "injected"}))),
        SteerOutcome::Injected
    );
    assert_eq!(
        steer_outcome(Ok(json!({"outcome": "startedNewTurn"}))),
        SteerOutcome::StartedTurn
    );
    assert_eq!(
        steer_outcome(Ok(
            json!({"outcome": "promptRequired", "reason": "noRunningTurn"})
        )),
        SteerOutcome::TurnOver
    );
    assert!(matches!(
        steer_outcome(Ok(json!({"outcome": "failed"}))),
        SteerOutcome::Refused(reason) if reason.contains("failed")
    ));
    assert!(matches!(
        steer_outcome(Ok(json!({}))),
        SteerOutcome::Refused(_)
    ));
    assert!(matches!(
        steer_outcome(Err(acp::Error::new(
            acp::ErrorCode::INVALID_PARAMS,
            "steer params require a non-empty prompt array"
        ))),
        SteerOutcome::Refused(reason) if reason.contains("non-empty prompt")
    ));
}
