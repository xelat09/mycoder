//! Session runner behavior: prompt errors, startup exits, login, and transport loss.

use super::*;

/// Ended abnormally". Reproduce with fake agent (python3 line break delimiter JSON-RPC).
#[test]
fn prompt_error_fails_turn_but_keeps_session() {
    const FAKE_AGENT: &str = r#"
import json, sys

def send(obj):
    sys.stdout.write(json.dumps(obj) + "\n")
    sys.stdout.flush()

prompts = 0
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
        prompts += 1
        if prompts == 1:
            send({"jsonrpc": "2.0", "id": rid,
                  "error": {"code": -32603,
                            "message": "Internal error: API Error: Connection closed mid-response"}})
        else:
            send({"jsonrpc": "2.0", "method": "session/update",
                  "params": {"sessionId": "sess-1",
                             "update": {"sessionUpdate": "agent_message_chunk",
                                        "content": {"type": "text", "text": "recovered"}}}})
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
        .unbounded_send(SessionCommand::Prompt("1st time".into()))
        .expect("send");

    let events = futures::executor::block_on(async move {
        let session = run_session(command, SessionPreferences::default(), command_rx, event_tx);
        let scenario = async move {
            let mut seen = Vec::new();
            // 1st turn: Error response → Failed (terminal). The session is still alive here.
            loop {
                let event = event_rx.next().await.expect("event was interrupted");
                let failed = matches!(event, AgentEvent::Failed(_));
                seen.push(event);
                if failed {
                    break;
                }
            }
            //Resend to same session → complete this time. command_tx after completing the turn
            // Drop (if you close it during a turn, the loop will be folded and end prematurely).
            command_tx
                .unbounded_send(SessionCommand::Prompt("2nd time".into()))
                .expect("resend send");
            loop {
                let event = event_rx.next().await.expect("event was interrupted");
                let ended = matches!(event, AgentEvent::TurnEnded { .. });
                seen.push(event);
                if ended {
                    break;
                }
            }
            drop(command_tx);
            seen
        };
        let (outcome, seen) = futures::join!(session, scenario);
        outcome.expect("Session ends normally");
        seen
    });

    // The beginning is the session start (new, id is "sess-1" of the fake agent).
    match &events[0] {
        AgentEvent::SessionStarted {
            session_id,
            resumed,
            ..
        } => {
            assert_eq!(session_id, "sess-1");
            assert!(!resumed);
        }
        other => panic!("Expecting SessionStarted: {other:?}"),
    }
    assert!(matches!(events[1], AgentEvent::TurnStarted), "{events:?}");
    match &events[2] {
        AgentEvent::Failed(message) => assert!(
            message.contains("Connection closed mid-response"),
            "{message}"
        ),
        other => panic!("Expecting Failed: {other:?}"),
    }
    assert!(matches!(events[3], AgentEvent::TurnStarted), "{events:?}");
    match &events[4] {
        AgentEvent::AgentChunk(text) => assert_eq!(text, "recovered"),
        other => panic!("Expecting AgentChunk: {other:?}"),
    }
    assert!(
        matches!(
            events[5],
            AgentEvent::TurnEnded {
                reason: TurnEnd::Completed
            }
        ),
        "{events:?}"
    );
    assert_eq!(events.len(), 6, "{events:?}");
}

/// Run a fake agent until the event channel closes (= until the session ends)
/// Return all events and `run_session` results. A common basis for testing transport disconnections.
/// Do not put stderr on the side that is listed. The secret value of the passed env and the shape of the key are hidden.
#[test]
fn an_agent_that_exits_at_startup_reports_its_stderr() {
    let script = r#"
import os, sys
sys.stderr.write("error: DEEPSEEK_API_KEY is invalid\n")
sys.stderr.write("got key " + os.environ.get("DEEPSEEK_API_KEY", "") + "\n")
sys.stderr.write("Authorization: Bearer abcdefghijklmnopqrstu\n")
sys.stderr.flush()
sys.exit(1)
"#;
    let Some(mut command) = fake_agent_command(script) else {
        eprintln!("Skip because python3 is not in PATH");
        return;
    };
    command.env.insert(
        "DEEPSEEK_API_KEY".to_string(),
        "ds-0123456789abcdef".to_string(),
    );
    let (command_tx, command_rx) = mpsc::unbounded();
    let (event_tx, mut event_rx) = mpsc::unbounded();
    let (outcome, events) = futures::executor::block_on(async move {
        let session = run_session(command, SessionPreferences::default(), command_rx, event_tx);
        let collect = async move {
            let mut seen = Vec::new();
            while let Some(event) = event_rx.next().await {
                seen.push(event);
            }
            drop(command_tx);
            seen
        };
        futures::join!(session, collect)
    });
    let Err(error) = outcome else {
        panic!("If it crashes immediately after startup, it returns with Err.");
    };
    let exited = error
        .downcast_ref::<AgentExited>()
        .expect("Return with reason type (AgentExited)");
    assert_eq!(exited.code, Some(1));
    assert_eq!(
        exited.stderr,
        vec![
            "error: DEEPSEEK_API_KEY is invalid".to_string(),
            "got key ••••".to_string(),
            "Authorization: Bearer ••••".to_string(),
        ]
    );
    let text = format!("{error:#}");
    assert!(
        !text.contains("invalid") && !text.contains("Bearer"),
        "Do not include stderr in error statement: {text}"
    );
    assert!(
        events.iter().any(|event| matches!(
            event,
            AgentEvent::ExitedAtStartup(seen) if seen == exited
        )),
        "Stream what is displayed on screen: {events:?}"
    );
    assert!(
        !events
            .iter()
            .any(|event| matches!(event, AgentEvent::SessionStarted { .. })),
        "session not open"
    );
}

/// Hidden text: The value of the name of the passed env that seems to be secret, the shape of the well-known key, the next word after `Bearer`. it's not a secret
/// Leave the name value (model/place) and short words (needed to read the reason).
#[test]
fn secrets_in_stderr_are_masked() {
    let env: BTreeMap<String, String> = [
        ("OPENAI_API_KEY", "sk-live-abcdef123456"),
        ("OPENAI_MODEL", "gpt-5-codex"),
        ("CLAUDE_CONFIG_DIR", "/Users/me/.claude-work"),
        ("MY_TOKEN", "short"),
    ]
    .into_iter()
    .map(|(name, value)| (name.to_string(), value.to_string()))
    .collect();
    let masked = crate::secrets::mask_secrets(
        vec![
            "key=sk-live-abcdef123456 model=gpt-5-codex dir=/Users/me/.claude-work".to_string(),
            "token ghp_0123456789abcdef0123 and sk-12".to_string(),
            "header \"Authorization: bearer eyJhbGciOiJIUzI1NiJ9\"".to_string(),
            "short value is short".to_string(),
        ],
        &env,
    );
    assert_eq!(
        masked,
        vec![
            "key=•••• model=gpt-5-codex dir=/Users/me/.claude-work".to_string(),
            "token •••• and sk-12".to_string(),
            "header \"Authorization: bearer ••••\"".to_string(),
            "short value is short".to_string(),
        ]
    );
}

/// Fake agent: The entire process disappears the moment `session/prompt` is received (remote agent is disconnected by SSH)
/// It looks the same as when the agent dies with SIGHUP = stdout becomes EOF).
const AGENT_THAT_DIES_ON_PROMPT: &str = r#"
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
              "result": {"protocolVersion": params.get("protocolVersion", 1)}})
    elif method == "session/new":
        send({"jsonrpc": "2.0", "id": rid, "result": {"sessionId": "sess-1"}})
    elif method == "session/prompt":
        sys.exit(0)
"#;

/// Regression test (2026-09-08): If a transport closes during a turn, not only that turn
/// **End for each session**. Previously, the session was maintained with "Failed for that turn",
/// It became a zombie where "Incoming transport closed" was immediately returned every time I sent it.
#[test]
fn transport_close_during_prompt_ends_session() {
    let Some((outcome, events)) = run_fake_agent_until_session_ends(
        AGENT_THAT_DIES_ON_PROMPT,
        SessionPreferences::default(),
        Some("1st time"),
    ) else {
        eprintln!("Skip because python3 is not in PATH");
        return;
    };
    outcome.expect(
        "Transport disconnection is not an abnormal termination, but folds and returns to normal.",
    );
    assert!(
        matches!(events[0], AgentEvent::SessionStarted { .. }),
        "{events:?}"
    );
    assert!(matches!(events[1], AgentEvent::TurnStarted), "{events:?}");
    assert!(
        matches!(events.last(), Some(AgentEvent::SessionLost)),
        "Finally SessionLost (not Failed): {events:?}"
    );
    assert!(
        !events
            .iter()
            .any(|event| matches!(event, AgentEvent::Failed(_))),
        "Do not double report transport failures as Failed: {events:?}"
    );
}

/// Fake agent: Log in as ACP. Only `GATE`'s request is declined by `-32000` until he logs in.
/// `oauth` sends URL to standard error and then passes, `bad` declines with a reason.
const AGENT_THAT_NEEDS_LOGIN: &str = r#"
import json, sys, time
logged_in = False
GATE = "GATE_METHOD"

def send(obj):
    sys.stdout.write(json.dumps(obj) + "\n")
    sys.stdout.flush()

def refuse(rid):
    send({"jsonrpc": "2.0", "id": rid,
          "error": {"code": -32000, "message": "Authentication required"}})

for line in sys.stdin:
    if not line.strip():
        continue
    msg = json.loads(line)
    method = msg.get("method")
    rid = msg.get("id")
    params = msg.get("params") or {}
    if method == "initialize":
        send({"jsonrpc": "2.0", "id": rid, "result": {
            "protocolVersion": params.get("protocolVersion", 1),
            "agentCapabilities": {"loadSession": True},
            "authMethods": [
                {"id": "oauth", "name": "Log in with Google", "description": "x"},
                {"id": "bad", "name": "Broken method"}]}})
    elif method == "authenticate":
        if params.get("methodId") == "bad":
            send({"jsonrpc": "2.0", "id": rid, "error": {
                "code": -32000, "message": "Authentication required",
                "data": {"message": "API key is not set"}}})
        else:
            sys.stderr.write("Open the following link: https://accounts.example/auth?state=1\n")
            sys.stderr.flush()
            time.sleep(0.7)
            logged_in = True
            send({"jsonrpc": "2.0", "id": rid, "result": {}})
    elif method == GATE and not logged_in:
        refuse(rid)
    elif method == "session/new":
        send({"jsonrpc": "2.0", "id": rid, "result": {"sessionId": "sess-new"}})
    elif method == "session/load":
        send({"jsonrpc": "2.0", "id": rid, "result": {}})
    elif method == "session/prompt":
        send({"jsonrpc": "2.0", "id": rid, "result": {"stopReason": "end_turn"}})
"#;

/// Advance [`AGENT_THAT_NEEDS_LOGIN`] by reacting to events (`react`). If the reaction returns `Err(())`
/// Abandon the transmission path and end (same as the UI abort operation).
fn drive_login_agent(
    gate: &str,
    preferences: SessionPreferences,
    mut react: impl FnMut(&AgentEvent) -> std::result::Result<Option<SessionCommand>, ()>,
) -> Option<(Result<()>, Vec<AgentEvent>)> {
    let script = AGENT_THAT_NEEDS_LOGIN.replace("GATE_METHOD", gate);
    let command = fake_agent_command(&script)?;
    let (command_tx, command_rx) = mpsc::unbounded();
    let (event_tx, mut event_rx) = mpsc::unbounded();
    command_tx
        .unbounded_send(SessionCommand::Prompt("Hi".into()))
        .expect("send");
    Some(futures::executor::block_on(async move {
        let session = run_session(command, preferences, command_rx, event_tx);
        let collect = async move {
            let mut command_tx = Some(command_tx);
            let mut seen = Vec::new();
            while let Some(event) = event_rx.next().await {
                match react(&event) {
                    Ok(Some(next)) => {
                        if let Some(command_tx) = &command_tx {
                            command_tx.unbounded_send(next).expect("send");
                        }
                    }
                    Ok(None) => {}
                    Err(()) => command_tx = None,
                }
                seen.push(event);
            }
            seen
        };
        futures::join!(session, collect)
    }))
}

fn with_login_prompt() -> SessionPreferences {
    SessionPreferences {
        login_prompt: true,
        ..Default::default()
    }
}

/// If you are not logged in and are refused `session/new`, show them the method and wait. Discard the prompt you sent and let me know.
/// If the method is rejected, you can reselect it with a reason, and if it passes, you can reopen it.
#[test]
fn a_logged_out_agent_offers_its_login_methods_and_opens_after_login() {
    let mut tried_bad = false;
    let Some((outcome, events)) =
        drive_login_agent("session/new", with_login_prompt(), |event| match event {
            AgentEvent::AuthRequired { detail: None, .. } if !tried_bad => {
                tried_bad = true;
                Ok(Some(SessionCommand::Authenticate("bad".into())))
            }
            AgentEvent::AuthRequired {
                detail: Some(_), ..
            } => Ok(Some(SessionCommand::Authenticate("oauth".into()))),
            AgentEvent::AuthLoginCompleted => Ok(Some(SessionCommand::Prompt("once again".into()))),
            AgentEvent::TurnEnded { .. } => Err(()),
            _ => Ok(None),
        })
    else {
        eprintln!("Skip because python3 is not in PATH");
        return;
    };
    outcome.expect("After logging in it works fine");
    let choices = events
        .iter()
        .find_map(|event| match event {
            AgentEvent::AuthRequired { choices, .. } => Some(choices.clone()),
            _ => None,
        })
        .expect("show the method");
    assert_eq!(
        choices,
        vec![
            AuthChoice {
                id: "oauth".into(),
                name: "Log in with Google".into()
            },
            AuthChoice {
                id: "bad".into(),
                name: "Broken method".into()
            },
        ]
    );
    assert!(
        events.iter().any(|event| matches!(
            event,
            AgentEvent::AuthRequired { detail: Some(detail), .. } if detail == "API key is not set"
        )),
        "The reason for rejection is output data.message: {events:?}"
    );
    assert!(
        events.iter().any(|event| matches!(
            event,
            AgentEvent::AuthLoginUrl(url) if url == "https://accounts.example/auth?state=1"
        )),
        "Picks up URL on standard error: {events:?}"
    );
    let position = |wanted: fn(&AgentEvent) -> bool| events.iter().position(wanted).expect("reach");
    assert!(
        position(|event| matches!(event, AgentEvent::AuthLoginCompleted))
            < position(|event| matches!(event, AgentEvent::SessionStarted { .. })),
        "{events:?}"
    );
    assert!(
        !events
            .iter()
            .any(|event| matches!(event, AgentEvent::Failed(_))),
        "Waiting for login is not reported as a failure: {events:?}"
    );
}

/// If the caller is not waiting for login, it will return with an error as before (don't keep waiting even if no one answers).
#[test]
fn without_a_login_prompt_auth_required_is_a_plain_failure() {
    let Some((outcome, events)) =
        drive_login_agent("session/new", SessionPreferences::default(), |_| Ok(None))
    else {
        eprintln!("Skip because python3 is not in PATH");
        return;
    };
    outcome.expect_err("Return with failure");
    assert!(
        !events
            .iter()
            .any(|event| matches!(event, AgentEvent::AuthRequired { .. })),
        "{events:?}"
    );
}

/// If the UI abandons the sending path during login, it will end without waiting for the browser.
#[test]
fn dropping_the_session_while_waiting_for_login_ends_it() {
    let Some((outcome, events)) =
        drive_login_agent("session/new", with_login_prompt(), |event| match event {
            AgentEvent::AuthRequired { .. } => Err(()),
            _ => Ok(None),
        })
    else {
        eprintln!("Skip because python3 is not in PATH");
        return;
    };
    outcome.expect("Quitting is not an abnormal termination.");
    assert!(
        !events
            .iter()
            .any(|event| matches!(event, AgentEvent::SessionStarted { .. })),
        "{events:?}"
    );
}

/// If the prompt is declined in the opened session, issue a failure, show the method, and log in in the same session.
#[test]
fn a_prompt_refused_for_login_offers_the_methods_on_the_open_session() {
    let Some((outcome, events)) =
        drive_login_agent("session/prompt", with_login_prompt(), |event| match event {
            AgentEvent::AuthRequired { .. } => {
                Ok(Some(SessionCommand::Authenticate("oauth".into())))
            }
            AgentEvent::AuthLoginCompleted => Err(()),
            _ => Ok(None),
        })
    else {
        eprintln!("Skip because python3 is not in PATH");
        return;
    };
    outcome.expect("ends normally");
    let failed = events
        .iter()
        .position(|event| matches!(event, AgentEvent::Failed(_)))
        .expect("give a failure");
    let offered = events
        .iter()
        .position(|event| matches!(event, AgentEvent::AuthRequired { .. }))
        .expect("show the method");
    assert!(failed < offered, "{events:?}");
    assert!(
        events
            .iter()
            .any(|event| matches!(event, AgentEvent::AuthLoginCompleted)),
        "{events:?}"
    );
}

/// Even if you are not logged in and `session/load` is declined, do not abandon the conversation. Log in and read again.
#[test]
fn a_load_refused_for_login_is_retried_after_login() {
    let preferences = SessionPreferences {
        login_prompt: true,
        resume: Some("sess-old".into()),
        ..Default::default()
    };
    let Some((outcome, events)) =
        drive_login_agent("session/load", preferences, |event| match event {
            AgentEvent::AuthRequired { .. } => {
                Ok(Some(SessionCommand::Authenticate("oauth".into())))
            }
            AgentEvent::SessionStarted { .. } => Err(()),
            _ => Ok(None),
        })
    else {
        eprintln!("Skip because python3 is not in PATH");
        return;
    };
    outcome.expect("ends normally");
    assert!(
        events.iter().any(|event| matches!(
            event,
            AgentEvent::SessionStarted {
                session_id,
                resumed: true,
                ..
            } if session_id == "sess-old"
        )),
        "{events:?}"
    );
}

/// Fake agent: Disappears immediately after answering `session/new` (waiting disconnection).
const AGENT_THAT_DIES_WHILE_IDLE: &str = r#"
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
              "result": {"protocolVersion": params.get("protocolVersion", 1)}})
    elif method == "session/new":
        send({"jsonrpc": "2.0", "id": rid, "result": {"sessionId": "sess-1"}})
        sys.exit(0)
"#;

/// Even if the transport closes while waiting (not sending a prompt), SessionLost is executed without waiting for the next transmission.
/// The session ends when it arrives. The UI can now display "out of date" before sending.
#[test]
fn transport_close_while_idle_ends_session() {
    let Some((outcome, events)) = run_fake_agent_until_session_ends(
        AGENT_THAT_DIES_WHILE_IDLE,
        SessionPreferences::default(),
        None,
    ) else {
        eprintln!("Skip because python3 is not in PATH");
        return;
    };
    outcome.expect("Correctly folds even when waiting transport is disconnected.");
    assert!(
        matches!(events[0], AgentEvent::SessionStarted { .. }),
        "{events:?}"
    );
    assert!(
        matches!(events.last(), Some(AgentEvent::SessionLost)),
        "{events:?}"
    );
    assert!(
        !events
            .iter()
            .any(|event| matches!(event, AgentEvent::TurnStarted)),
        "The turn does not start because no prompt is sent: {events:?}"
    );
}
