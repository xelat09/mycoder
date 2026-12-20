//! Claude Code connector state: parsing `system/init`, restart decisions, and reconnect flows.

use super::*;

/// Separate only the connectors from SDK's `system/init` to claude.ai by state (does not count those turned off by the person).
#[test]
fn the_init_message_is_read_into_a_connector_report() {
    let message = serde_json::json!({
        "type": "system", "subtype": "init",
        "mcp_servers": [
            {"name": "claude.ai Gmail", "status": "connected"},
            {"name": "claude.ai Figma", "status": "pending"},
            {"name": "claude.ai Stripe", "status": "needs-auth"},
            {"name": "claude.ai Drive", "status": "failed"},
            {"name": "claude.ai Canva", "status": "disabled"},
            {"name": "mycoder", "status": "connected"},
        ],
    });
    let report = super::connector_report(&message).expect("init");
    assert_eq!(report.connected, ["claude.ai Gmail"]);
    assert_eq!(report.pending, ["claude.ai Figma"]);
    assert_eq!(report.needs_auth, ["claude.ai Stripe"]);
    assert_eq!(report.failed, ["claude.ai Drive"]);
    assert!(!report.none_usable());
    let other = serde_json::json!({"type": "assistant"});
    assert!(super::connector_report(&other).is_none());
}

/// The only time to start again is when you can't use any of the items even though they should be there. If it doesn't work after two tries, give up.
#[test]
fn connectors_are_restarted_only_when_expected_and_missing() {
    use super::{judge_connectors, ConnectorReport, ConnectorVerdict};
    let empty = ConnectorReport::default();
    let failed = ConnectorReport {
        failed: vec!["claude.ai Gmail".to_string()],
        ..ConnectorReport::default()
    };
    let connecting = ConnectorReport {
        pending: vec!["claude.ai Gmail".to_string()],
        ..ConnectorReport::default()
    };
    assert_eq!(judge_connectors(&empty, true, 0), ConnectorVerdict::Restart);
    assert_eq!(
        judge_connectors(&failed, true, 1),
        ConnectorVerdict::Restart
    );
    assert_eq!(judge_connectors(&empty, true, 2), ConnectorVerdict::GiveUp);
    assert_eq!(judge_connectors(&empty, false, 0), ConnectorVerdict::Fine);
    assert_eq!(
        judge_connectors(&connecting, true, 0),
        ConnectorVerdict::Fine
    );
}

/// Fake agent: The first process sends init with an empty list of connectors (missed),
/// Leaks one body and waits for cancel. The second line (`session/load`) returns the connected init and the answer.
const AGENT_THAT_MISSES_CONNECTORS: &str = r#"
import json, sys

def send(obj):
    sys.stdout.write(json.dumps(obj) + "\n")
    sys.stdout.flush()

def chunk(sid, text):
    send({"jsonrpc": "2.0", "method": "session/update",
          "params": {"sessionId": sid,
                     "update": {"sessionUpdate": "agent_message_chunk",
                                "content": {"type": "text", "text": text}}}})

def init(sid, servers):
    send({"jsonrpc": "2.0", "method": "_claude/sdkMessage",
          "params": {"sessionId": sid,
                     "message": {"type": "system", "subtype": "init", "mcp_servers": servers}}})

loaded = False
pending = None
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
    elif method == "session/new":
        send({"jsonrpc": "2.0", "id": rid, "result": {"sessionId": "s1"}})
    elif method == "session/load":
        loaded = True
        send({"jsonrpc": "2.0", "id": rid, "result": {}})
    elif method == "session/prompt":
        sid = params["sessionId"]
        text = params["prompt"][0]["text"]
        if not loaded:
            init(sid, [])
            chunk(sid, "leaked")
            pending = rid
        else:
            init(sid, [{"name": "claude.ai Gmail", "status": "connected"}])
            chunk(sid, "answer:" + text)
            send({"jsonrpc": "2.0", "id": rid, "result": {"stopReason": "end_turn"}})
            sys.exit(0)
    elif method == "session/cancel" and pending is not None:
        send({"jsonrpc": "2.0", "id": pending, "result": {"stopReason": "cancelled"}})
        sys.exit(0)
"#;

/// The process that misses the connector folds its turn, wakes it up again, and resends the same instruction. In the UI
/// Only the words ``I'll wake you up again'' and the final answer are received, but the text and end of the folded turn are not received.
#[test]
fn a_session_that_missed_its_connectors_is_restarted_and_the_prompt_resent() {
    super::CONNECTORS_EXPECTED_FOR_TEST.set(Some(true));
    let preferences = SessionPreferences {
        preset: super::preset::SessionPreset {
            watch_connectors: true,
            ..super::preset::SessionPreset::default()
        },
        ..SessionPreferences::default()
    };
    let Some((outcome, events)) = run_fake_agent_until_session_ends(
        AGENT_THAT_MISSES_CONNECTORS,
        preferences,
        Some("Look at Gmail"),
    ) else {
        eprintln!("Skip because python3 is not in PATH");
        return;
    };
    super::CONNECTORS_EXPECTED_FOR_TEST.set(None);
    outcome.expect("fold properly");
    let chunks: Vec<&str> = events
        .iter()
        .filter_map(|event| match event {
            AgentEvent::AgentChunk(text) => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(chunks, ["answer:Look at Gmail"], "{events:?}");
    assert_eq!(
        events
            .iter()
            .filter(|event| matches!(event, AgentEvent::ConnectorsReconnecting))
            .count(),
        1,
        "{events:?}"
    );
    assert_eq!(
        events
            .iter()
            .filter(|event| matches!(event, AgentEvent::TurnEnded { .. }))
            .count(),
        1,
        "End of folded turn doesn't reach UI: {events:?}"
    );
    assert!(
        events.iter().any(|event| matches!(
            event,
            AgentEvent::SessionStarted { session_id, resumed: true, .. } if session_id == "s1"
        )),
        "Inherit the same conversation in session/load: {events:?}"
    );
}
