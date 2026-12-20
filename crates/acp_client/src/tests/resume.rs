//! Resuming, replaying, listing, and preset metadata on the wire.

use super::*;

const AGENT_WITH_LOAD_SESSION: &str = r#"
import json, sys

def send(obj):
    sys.stdout.write(json.dumps(obj) + "\n")
    sys.stdout.flush()

seen = []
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
              "result": {"protocolVersion": params.get("protocolVersion", 1),
                         "agentCapabilities": {"loadSession": LOAD_CAP}}})
    elif method == "session/load":
        sid = params["sessionId"]
        send({"jsonrpc": "2.0", "method": "session/update",
              "params": {"sessionId": sid,
                         "update": {"sessionUpdate": "agent_message_chunk",
                                    "content": {"type": "text", "text": "old history"}}}})
        send({"jsonrpc": "2.0", "id": rid, "result": {}})
    elif method == "session/new":
        send({"jsonrpc": "2.0", "id": rid, "result": {"sessionId": "fresh"}})
    elif method == "session/prompt":
        send({"jsonrpc": "2.0", "method": "session/update",
              "params": {"sessionId": params["sessionId"],
                         "update": {"sessionUpdate": "agent_message_chunk",
                                    "content": {"type": "text",
                                                "text": "order=" + ",".join(seen)}}}})
        send({"jsonrpc": "2.0", "id": rid, "result": {"stopReason": "end_turn"}})
        sys.exit(0)
"#;

fn resume_scenario(load_advertised: bool) -> Option<Vec<AgentEvent>> {
    // Python boolean values ​​are in uppercase (json.dumps changes to true/false of JSON).
    let script =
        AGENT_WITH_LOAD_SESSION.replace("LOAD_CAP", if load_advertised { "True" } else { "False" });
    let preferences = SessionPreferences {
        resume: Some("prev-1".into()),
        ..SessionPreferences::default()
    };
    let (outcome, events) =
        run_fake_agent_until_session_ends(&script, preferences, Some("continuation"))?;
    outcome.expect("Session ends normally");
    Some(events)
}

/// Pass the previous id in `session/load` to the agent advertising `loadSession` and have the same conversation.
/// take over. The history played during load is not streamed to the transcript (does not appear twice).
#[test]
fn resume_loads_previous_session_and_skips_replayed_history() {
    let Some(events) = resume_scenario(true) else {
        eprintln!("Skip because python3 is not in PATH");
        return;
    };
    match &events[0] {
        AgentEvent::SessionStarted {
            session_id,
            resumed,
            ..
        } => {
            assert_eq!(session_id, "prev-1");
            assert!(resumed, "Inherited by session/load");
        }
        other => panic!("Expecting SessionStarted: {other:?}"),
    }
    let chunks: Vec<&str> = events
        .iter()
        .filter_map(|event| match event {
            AgentEvent::AgentChunk(text) => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(
        chunks,
        vec!["order=initialize,session/load,session/prompt"],
        "Old history is not played and session/new is not called: {events:?}"
    );
    assert!(
        !events
            .iter()
            .any(|event| matches!(event, AgentEvent::HistoryReplayed { .. })),
        "Unsolicited plays will be folded and not handed over: {events:?}"
    );
}

/// Fake agent: `session/load` and CLI's conversation-like history (utterances, text, tools, thoughts, subagents)
/// Inside), then responds and then disappears (does not receive prompt = also confirms that it will not be sent).
const AGENT_THAT_REPLAYS_A_CONVERSATION: &str = r#"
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
        update(sid, {"sessionUpdate": "user_message_chunk", "messageId": "u1",
                     "content": {"type": "text", "text": "fix README"}})
        update(sid, {"sessionUpdate": "agent_thought_chunk", "messageId": "a1",
                     "content": {"type": "text", "text": "Thinking"}})
        update(sid, {"sessionUpdate": "agent_message_chunk", "messageId": "a1",
                     "content": {"type": "text", "text": "Read."}})
        update(sid, {"sessionUpdate": "tool_call", "toolCallId": "t1", "title": "Read README.md",
                     "kind": "read", "status": "pending"})
        update(sid, {"sessionUpdate": "user_message_chunk",
                     "_meta": {"claudeCode": {"parentToolUseId": "toolu_9"}},
                     "content": {"type": "text", "text": "Instructions to subagents"}})
        update(sid, {"sessionUpdate": "tool_call_update", "toolCallId": "t1",
                     "status": "completed"})
        update(sid, {"sessionUpdate": "agent_message_chunk", "messageId": "a2",
                     "content": {"type": "text", "text": "I fixed it."}})
        update(sid, {"sessionUpdate": "session_info_update", "title": "README fix"})
        send({"jsonrpc": "2.0", "id": rid, "result": {}})
        sys.exit(0)
    elif method == "session/new":
        send({"jsonrpc": "2.0", "id": rid, "result": {"sessionId": "fresh"}})
    elif method == "session/prompt":
        sys.exit(3)
"#;

/// Open past conversations on agent side (O15): If `replay_history`, open the history played by load.
/// Fold it into the transcript field and pass it once just before `SessionStarted`. The status (conversation name) will be displayed as usual.
#[test]
fn replay_history_hands_the_replayed_conversation_to_the_ui() {
    let preferences = SessionPreferences {
        resume: Some("cli-session".into()),
        replay_history: true,
        ..SessionPreferences::default()
    };
    let Some((outcome, events)) =
        run_fake_agent_until_session_ends(AGENT_THAT_REPLAYS_A_CONVERSATION, preferences, None)
    else {
        eprintln!("Skip because python3 is not in PATH");
        return;
    };
    outcome.expect("Folds normally even if it disappears after load");
    let replayed_at = events
        .iter()
        .position(|event| matches!(event, AgentEvent::HistoryReplayed { .. }))
        .expect("pass play");
    let started_at = events
        .iter()
        .position(|event| matches!(event, AgentEvent::SessionStarted { resumed: true, .. }))
        .expect("Inherited with load");
    assert!(replayed_at < started_at, "{events:?}");
    let AgentEvent::HistoryReplayed { items, omitted } = &events[replayed_at] else {
        unreachable!("I checked the position above.");
    };
    assert_eq!(*omitted, 0);
    let described: Vec<String> = items
        .iter()
        .map(|item| match item {
            history::ReplayItem::User(text) => format!("user:{text}"),
            history::ReplayItem::Agent(text) => format!("agent:{text}"),
            history::ReplayItem::Tool(info) => format!(
                "tool:{}:{:?}",
                info.title.as_deref().unwrap_or(""),
                info.completed
            ),
        })
        .collect();
    assert_eq!(
        described,
        vec![
            "user:fix README",
            "agent:Read.",
            "tool:Read README.md:Some(true)",
            "agent:I fixed it.",
        ]
    );
    assert!(
        events.iter().any(|event| matches!(
            event,
            AgentEvent::TitleChanged(Some(title)) if title == "README fix"
        )),
        "Conversation name flows as state: {events:?}"
    );
    assert!(
            !events.iter().any(|event| matches!(
                event,
                AgentEvent::AgentChunk(_) | AgentEvent::ToolStarted(_) | AgentEvent::TurnStarted
            )),
            "The main text of the playback will not be played as a live event. Prompt will not be sent: {events:?}"
        );
}

/// Fake agent (used to replace `LIST_CAP`): advertise `session/list` and cwd conversation on 3 pages
/// Return (the second page is empty = codex-acp's "Narrowing down only within the page"). `session/new` and prompt are rejected.
const AGENT_WITH_SESSION_LIST: &str = r#"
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
        caps = {"loadSession": True}
        if LIST_CAP:
            caps["sessionCapabilities"] = {"list": {}}
        send({"jsonrpc": "2.0", "id": rid,
              "result": {"protocolVersion": params.get("protocolVersion", 1),
                         "agentCapabilities": caps}})
    elif method == "session/list":
        cwd = params.get("cwd")
        cursor = params.get("cursor")
        if cursor is None:
            result = {"sessions": [{"sessionId": "a", "cwd": cwd, "title": "first conversation",
                                    "updatedAt": "2026-09-20T10:00:00.000Z"}],
                      "nextCursor": "p2"}
        elif cursor == "p2":
            result = {"sessions": [], "nextCursor": "p3"}
        else:
            result = {"sessions": [{"sessionId": "b", "cwd": cwd,
                                    "updatedAt": "2026-09-25T10:00:00Z"}]}
        send({"jsonrpc": "2.0", "id": rid, "result": result})
    else:
        send({"jsonrpc": "2.0", "id": rid,
              "error": {"code": -32601, "message": "unexpected " + str(method)}})
"#;

fn list_scenario(list_advertised: bool) -> Option<Result<history::SessionListing>> {
    let script =
        AGENT_WITH_SESSION_LIST.replace("LIST_CAP", if list_advertised { "True" } else { "False" });
    let command = fake_agent_command(&script)?;
    let cwd = command.cwd.clone();
    Some(futures::executor::block_on(history::list_sessions_on(
        LocalHost::shared(),
        command,
        cwd,
        50,
    )))
}

/// List (O15): If there is an ad, read `session/list` until the cursor runs out (even beyond empty pages).
/// Don't send `session/new` or prompt (if you do, the fake agent will return an error and fail).
#[test]
fn list_sessions_reads_every_page_without_starting_a_session() {
    let Some(outcome) = list_scenario(true) else {
        eprintln!("Skip because python3 is not in PATH");
        return;
    };
    let history::SessionListing::Listed(sessions) = outcome.expect("Read the list") else {
        panic!("Since it is advertised, a list will be returned.");
    };
    let ids: Vec<&str> = sessions
        .iter()
        .map(|session| session.session_id.as_str())
        .collect();
    assert_eq!(ids, vec!["a", "b"]);
    assert_eq!(sessions[0].title.as_deref(), Some("first conversation"));
    assert_eq!(sessions[1].title, None);
    assert_eq!(sessions[1].updated_at_ms, Some(1_790_330_400_000));
    let cwd = std::env::current_dir().expect("cwd");
    assert_eq!(sessions[0].cwd, cwd, "Pass cwd to narrow down");
}

/// Do not send `session/list` to agents without advertisements (return in a way that makes it clear that the list cannot be displayed).
#[test]
fn list_sessions_reports_agents_without_the_capability() {
    let Some(outcome) = list_scenario(false) else {
        eprintln!("Skip because python3 is not in PATH");
        return;
    };
    assert_eq!(
        outcome.expect("It's not a failure"),
        history::SessionListing::Unsupported
    );
}

/// If there are no advertisements, even if there is a previous ID, `session/new` (will not be inherited or fail).
#[test]
fn resume_falls_back_to_new_session_when_load_is_not_advertised() {
    let Some(events) = resume_scenario(false) else {
        eprintln!("Skip because python3 is not in PATH");
        return;
    };
    match &events[0] {
        AgentEvent::SessionStarted {
            session_id,
            resumed,
            ..
        } => {
            assert_eq!(session_id, "fresh");
            assert!(!resumed);
        }
        other => panic!("Expecting SessionStarted: {other:?}"),
    }
    let chunks: Vec<&str> = events
        .iter()
        .filter_map(|event| match event {
            AgentEvent::AgentChunk(text) => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(
        chunks,
        vec!["order=initialize,session/new,session/prompt"],
        "{events:?}"
    );
}

/// Fake agent (replaces `LOAD_CAP`): received in `session/new` / `session/load`
/// Add `_meta` to the prompt response along with which method received it. If there is no key, `null`.
const AGENT_THAT_ECHOES_META: &str = r#"
import json, sys

def send(obj):
    sys.stdout.write(json.dumps(obj) + "\n")
    sys.stdout.flush()

received = {}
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
                         "agentCapabilities": {"loadSession": LOAD_CAP}}})
    elif method in ("session/new", "session/load"):
        received = {"method": method, "has_meta": "_meta" in params, "meta": params.get("_meta")}
        result = {} if method == "session/load" else {"sessionId": "fresh"}
        send({"jsonrpc": "2.0", "id": rid, "result": result})
    elif method == "session/prompt":
        send({"jsonrpc": "2.0", "method": "session/update",
              "params": {"sessionId": params["sessionId"],
                         "update": {"sessionUpdate": "agent_message_chunk",
                                    "content": {"type": "text",
                                                "text": json.dumps(received, sort_keys=True)}}}})
        send({"jsonrpc": "2.0", "id": rid, "result": {"stopReason": "end_turn"}})
        sys.exit(0)
"#;

fn echoed_session_params(
    preferences: SessionPreferences,
    load_advertised: bool,
) -> Option<serde_json::Value> {
    let script =
        AGENT_THAT_ECHOES_META.replace("LOAD_CAP", if load_advertised { "True" } else { "False" });
    let (outcome, events) = run_fake_agent_until_session_ends(&script, preferences, Some("Hi"))?;
    outcome.expect("Session ends normally");
    let echoed = events
        .iter()
        .find_map(|event| match event {
            AgentEvent::AgentChunk(text) => Some(text.as_str()),
            _ => None,
        })
        .expect("Returns the params received by the agent");
    Some(serde_json::from_str(echoed).expect("Return with JSON"))
}

fn chat_like_preset() -> preset::SessionPreset {
    preset::SessionPreset {
        system_prompt: Some("Answer questions conversationally".to_string()),
        tools: Some(vec!["Read".to_string(), "Write".to_string()]),
        setting_sources: Some(Vec::new()),
        ..preset::SessionPreset::default()
    }
}

/// The preset `_meta` rides both **`session/new` and `session/load`** in the same way.
/// If you forget to put it on the load side, Chat will return to the coding agent the moment you restart and resume the conversation
/// (The adapter builds the session from `params._meta` even if it is `loadSession`).
#[test]
fn the_preset_meta_rides_on_both_new_and_load() {
    let expected = serde_json::Value::Object(chat_like_preset().to_meta().expect("meta"));

    let fresh = SessionPreferences {
        preset: chat_like_preset(),
        ..SessionPreferences::default()
    };
    let Some(received) = echoed_session_params(fresh, true) else {
        eprintln!("Skip because python3 is not in PATH");
        return;
    };
    assert_eq!(received["method"], "session/new", "{received}");
    assert_eq!(received["meta"], expected, "{received}");

    let resumed = SessionPreferences {
        preset: chat_like_preset(),
        resume: Some("prev-1".into()),
        ..SessionPreferences::default()
    };
    let received = echoed_session_params(resumed, true).expect("python3 has been confirmed above");
    assert_eq!(received["method"], "session/load", "{received}");
    assert_eq!(received["meta"], expected, "{received}");
}

/// If the preset is empty, do not send the `_meta` key (and do not send `null`) = existing thread remains unchanged on the line.
#[test]
fn no_preset_means_no_meta_key_on_the_wire() {
    let Some(received) = echoed_session_params(SessionPreferences::default(), false) else {
        eprintln!("Skip because python3 is not in PATH");
        return;
    };
    assert_eq!(received["method"], "session/new", "{received}");
    assert_eq!(received["has_meta"], false, "{received}");
}
