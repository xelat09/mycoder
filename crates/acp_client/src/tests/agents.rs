//! Agent catalog and auth: registry version resolution, executable overrides, login traces, npm spec bounding.

use super::*;

/// Failures that cannot be fixed by logging in again, such as API's streaming disconnection or timeout, will not be picked up.
#[test]
fn auth_failure_is_detected_from_agent_messages() {
    assert!(super::is_auth_failure(
        "Internal error: Failed to authenticate: OAuth session expired and could not be \
             refreshed: {\"errorKind\":\"authentication_failed\"}"
    ));
    assert!(super::is_auth_failure("Not logged in. Run `codex login`."));
    assert!(super::is_auth_failure("401 Unauthorized"));
    // Fixed text of `-32000` from ACP (actual version of `session/new` from Antigravity).
    assert!(super::is_auth_failure("Authentication required"));
    assert!(super::is_auth_failure(
        "Invalid API key · Please run /login"
    ));
    assert!(!super::is_auth_failure(
        "Internal error: API Error: Connection closed mid-response"
    ));
    assert!(!super::is_auth_failure(
        "ACP initialize does not respond for 30 seconds (silently hangs)"
    ));
    assert!(!super::is_auth_failure("rate limit exceeded"));
}

/// Judgment of session end: Pick up only the standard phrases of adapter (query stream death/abnormal termination of process),
/// Failures that can be retransmitted in the same session, such as authentication expired or streaming disconnection, are not picked up.
#[test]
fn session_ended_is_detected_from_adapter_messages() {
    assert!(super::is_session_ended(
        "Internal error: The Claude Agent session has ended. Please start a new session."
    ));
    assert!(super::is_session_ended(
        "Internal error: The Claude Agent process exited unexpectedly. Please start a new session."
    ));
    assert!(super::is_session_ended("Session not found"));
    assert!(!super::is_session_ended(
        "Internal error: Failed to authenticate: OAuth session expired and could not be refreshed"
    ));
    assert!(!super::is_session_ended(
        "Internal error: API Error: Connection closed mid-response"
    ));
}

/// The re-login command is always present in Claude / Codex that has been verified on actual machines (preventing blank spaces in the guidance text).
#[test]
fn verified_agents_have_login_command() {
    let claude = super::AgentKind::by_label("Claude Code").expect("Claude Code");
    assert_eq!(claude.login_command(), Some("claude auth login"));
    let codex = super::AgentKind::by_label("Codex").expect("Codex");
    assert_eq!(codex.login_command(), Some("codex login"));
}
#[test]
fn claude_command_lookup_is_optional() {
    // Just return None even if PATH doesn't have it (don't panic)
    let _ = AgentCommand::claude(".");
    assert!(find_in_path("definitely-not-a-real-binary-xyz").is_none());
}

/// Minimal registry sample (claude only, newer version than built-in).
fn sample_registry() -> registry::Registry {
    registry::parse(
        r#"{"version":"1.0.0","agents":[
              {"id":"claude-acp","name":"Claude Code","version":"99.0.0","description":"",
               "distribution":{"npx":{"package":"@agentclientprotocol/claude-agent-acp@99.0.0",
                                      "env":{"FROM_REGISTRY":"1"}}}}
            ]}"#,
    )
    .expect("read sample")
}

#[test]
fn settings_command_wins_over_registry_and_catalog() {
    let settings = AgentOverride {
        command: Option::Some("definitely-not-a-real-agent-xyz".to_string()),
        args: vec!["--flag".to_string()],
        env: [("MY_KEY".to_string(), "v".to_string())]
            .into_iter()
            .collect(),
    };
    let resolved = claude()
        .resolve_command(".", Some(&settings), Some(&sample_registry()))
        .expect("It will definitely be resolved if there is a setting");
    // Use the name as is even if it is not in PATH = do not discard the user's specification without permission.
    assert!(resolved.path.ends_with("definitely-not-a-real-agent-xyz"));
    assert_eq!(resolved.args.first().map(String::as_str), Some("--flag"));
    assert_eq!(resolved.env.get("MY_KEY").map(String::as_str), Some("v"));
    // Env in the registry is not mixed (replaced the entire command = not looking at the registry).
    assert!(!resolved.env.contains_key("FROM_REGISTRY"));
}

#[test]
fn registry_version_beats_the_builtin_catalog() {
    // In an environment without npx, it cannot be entered into the registry path, so skip only in that case.
    if find_in_path("npx").is_none() {
        return;
    }
    let resolved = claude()
        .resolve_command(".", None, Some(&sample_registry()))
        .expect("Solve from the registry");
    let spec = resolved.args.join(" ");
    // Built-in is 0.73.0. 99.0.0 in the registry is used as the upper range.
    assert!(
        spec.contains("0.0.0 - 99.0.0"),
        "Registry version not used: {spec}"
    );
    assert_eq!(
        resolved.env.get("FROM_REGISTRY").map(String::as_str),
        Some("1")
    );
}

/// Even if the registry entry lists both binary and npx (the current form of claude-acp), the built-in version uses the npm version.
/// Get from registry. While I was using `launch()` to select binary first, the built-in default version
/// It remained reverted to (0.73.0) (2026-11-19).
#[test]
fn registry_npm_version_is_used_even_when_a_binary_is_listed() {
    if find_in_path("npx").is_none() {
        return;
    }
    // Load binary with the key of this machine (if you use a different key, npx will be selected even before you fix it and the test will not work).
    let Some(platform) = registry::platform_key() else {
        return;
    };
    let registry = registry::parse(&format!(
        r#"{{"version":"1.0.0","agents":[
              {{"id":"claude-acp","name":"Claude Agent","version":"99.0.0","description":"",
               "distribution":{{
                 "binary":{{"{platform}":{{"archive":"https://example.invalid/claude.zip",
                                           "cmd":"./claude-agent-acp"}}}},
                 "npx":{{"package":"@agentclientprotocol/claude-agent-acp@99.0.0"}}}}}}
            ]}}"#
    ))
    .expect("read sample");
    let entry = registry.agent("claude-acp").expect("Exist");
    assert!(
        matches!(entry.launch(), Some(registry::Launch::Binary { .. })),
        "This machine starts with binary first (assuming)"
    );
    let resolved = claude()
        .resolve_command(".", None, Some(&registry))
        .expect("Solve from the registry");
    let spec = resolved.args.join(" ");
    assert!(
        spec.contains("0.0.0 - 99.0.0"),
        "Registry npm version not used: {spec}"
    );
}

#[test]
fn registry_env_only_override_keeps_registry_command() {
    if find_in_path("npx").is_none() {
        return;
    }
    // Equivalent to `type: "registry"` = no command, just env.
    let settings = AgentOverride {
        command: None,
        args: Vec::new(),
        env: [("EXTRA".to_string(), "yes".to_string())]
            .into_iter()
            .collect(),
    };
    let resolved = claude()
        .resolve_command(".", Some(&settings), Some(&sample_registry()))
        .expect("solve");
    assert!(resolved.args.join(" ").contains("0.0.0 - 99.0.0"));
    // Both the registry env and settings env are listed.
    assert_eq!(
        resolved.env.get("FROM_REGISTRY").map(String::as_str),
        Some("1")
    );
    assert_eq!(resolved.env.get("EXTRA").map(String::as_str), Some("yes"));
}

/// Decide that only absolute paths pointing to files that don't exist are "not available." Existing files, specifying only the name, empty, or not set
/// Don't touch it. The value of `spec.env` precedes this process's environment (if it is overwritten with empty, the inherited value will not be seen).
#[test]
fn a_missing_claude_executable_is_judged_from_the_value_the_child_receives() {
    let root = std::env::temp_dir();
    let present = root.join("mycoder-present-claude");
    let gone = root.join("mycoder-gone-claude");
    let judge = |configured: Option<&Path>, inherited: Option<&Path>| {
        super::missing_claude_executable(
            configured.and_then(Path::to_str),
            inherited.and_then(Path::to_str),
            |path| path == present,
        )
    };
    assert_eq!(judge(None, Some(&gone)), Some(gone.clone()));
    assert_eq!(judge(Some(&gone), None), Some(gone.clone()));
    assert_eq!(judge(Some(&gone), Some(&present)), Some(gone.clone()));
    // Use the existing file as is.
    assert_eq!(judge(None, Some(&present)), None);
    assert_eq!(judge(Some(&present), Some(&gone)), None);
    // If overwritten with empty, "unspecified" (does not return to inherited value).
    assert_eq!(judge(Some(Path::new("")), Some(&gone)), None);
    // Unset and specified by name only (looked for in child PATH).
    assert_eq!(judge(None, None), None);
    assert_eq!(judge(None, Some(Path::new("claude"))), None);
}

/// Pass empty `CLAUDE_CODE_EXECUTABLE` that points to a missing file (the adapter is generated by the included Claude Code).
/// Do not touch the specification pointing to the existing file and adapters other than Claude.
#[test]
fn a_dead_claude_executable_override_is_blanked_for_the_claude_adapter_only() {
    let directory = tempfile::tempdir().expect("Create a temporary folder");
    let present = directory.path().join("claude");
    std::fs::write(&present, "").expect("I can write");
    let gone = directory.path().join("removed").join("claude");
    let host = LocalHost::shared();
    let claude = AgentCommand::new("claude-agent-acp".into(), Vec::new(), "/tmp".into());
    let codex = AgentCommand::new("codex-acp".into(), Vec::new(), "/tmp".into());
    let spec_pointing_at = |target: &Path| {
        CommandSpec::new("agent", "/tmp").envs([(
            super::CLAUDE_EXECUTABLE_ENV,
            target.to_string_lossy().into_owned(),
        )])
    };

    let mut spec = spec_pointing_at(&gone);
    assert_eq!(
        super::ignore_missing_claude_executable(host.as_ref(), &claude, &mut spec),
        Some(gone.clone())
    );
    assert_eq!(spec.env[super::CLAUDE_EXECUTABLE_ENV], "");

    let mut spec = spec_pointing_at(&present);
    assert_eq!(
        super::ignore_missing_claude_executable(host.as_ref(), &claude, &mut spec),
        None
    );
    assert_eq!(
        spec.env[super::CLAUDE_EXECUTABLE_ENV],
        present.to_string_lossy()
    );

    let mut spec = spec_pointing_at(&gone);
    assert_eq!(
        super::ignore_missing_claude_executable(host.as_ref(), &codex, &mut spec),
        None
    );
    assert_eq!(
        spec.env[super::CLAUDE_EXECUTABLE_ENV],
        gone.to_string_lossy()
    );
}

/// Claude's `CLAUDE_CODE_EXECUTABLE` pointing to a missing file (such as an old specification left in the launchd environment)
/// Do not stop the session. The adapter is passed an empty value and announces one line to the conversation. Genuine adapter is passed
/// Attempting to wake up the pass was failing with `session/new` (2026-11-19 actual machine).
#[test]
fn a_dead_claude_executable_override_does_not_stop_the_session() {
    const AGENT: &str = r#"
import json, os

def send(obj):
    print(json.dumps(obj), flush=True)

for line in sys.stdin:
    msg = json.loads(line)
    method, rid = msg.get("method"), msg.get("id")
    if method == "initialize":
        result = {"protocolVersion": 1, "agentCapabilities": {}}
    elif method == "session/new":
        # Empty or unset is fine too (we only check that the deleted path is not passed).
        assert not os.environ.get("CLAUDE_CODE_EXECUTABLE"), "dead override reached the adapter"
        result = {"sessionId": "s1"}
    elif method == "session/prompt":
        send({"jsonrpc": "2.0", "method": "session/update", "params": {
            "sessionId": "s1", "update": {"sessionUpdate": "agent_message_chunk",
            "content": {"type": "text", "text": "started"}}}})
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
    // Wake up Python and identify the startup command as claude-agent-acp.
    command.args.push("claude-agent-acp".into());
    let directory = tempfile::tempdir().expect("Create a temporary folder");
    let gone = directory.path().join("removed").join("claude");
    command.env.insert(
        super::CLAUDE_EXECUTABLE_ENV.into(),
        gone.to_string_lossy().into_owned(),
    );
    let (command_tx, command_rx) = mpsc::unbounded();
    let (event_tx, mut event_rx) = mpsc::unbounded();
    command_tx
        .unbounded_send(SessionCommand::Prompt("First time".into()))
        .expect("Can be sent");
    let (outcome, events) = futures::executor::block_on(async move {
        let session = run_session(command, SessionPreferences::default(), command_rx, event_tx);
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
    outcome.expect("Starts in the same way as when no specification is specified");
    assert!(
        events.iter().any(|event| matches!(event,
            AgentEvent::AgentChunk(text) if text == "started"
        )),
        "{events:?}"
    );
    // This test is the only one that makes the announcement (other tests do not pass the specification, and the test does not see the process's environment).
    let gone = gone.to_string_lossy();
    assert!(
        events.iter().any(|event| matches!(event,
            AgentEvent::Notice(message) if message.contains(gone.as_ref())
        )),
        "{events:?}"
    );
}

#[test]
fn falls_back_to_catalog_without_registry() {
    // Try to solve the problem using the built-in catalog even if there is no registry (such as when offline for the first time).
    // PATH It can be None depending on the circumstances, but don't panic and see that the version is built-in.
    if let Some(resolved) = claude().resolve_command(".", None, None) {
        let spec = resolved.args.join(" ");
        if spec.contains("claude-agent-acp") {
            assert!(spec.contains("0.73.0"), "Built-in version not used: {spec}");
        }
    }
}

#[test]
fn npm_spec_becomes_bounded_range() {
    // With scope: Only the trailing `@` separates the versions (the leading scope `@` is not touched).
    assert_eq!(
        bounded_npm_spec("@agentclientprotocol/codex-acp@1.8.0"),
        "@agentclientprotocol/codex-acp@0.0.0 - 1.8.0"
    );
    // No scope.
    assert_eq!(bounded_npm_spec("cline@3.0.60"), "cline@0.0.0 - 3.0.60");
    // If there is no version specified, it will always remain the latest version (`opencode-ai`).
    assert_eq!(bounded_npm_spec("opencode-ai"), "opencode-ai");
    // It doesn't destroy the form with only scope and no version.
    assert_eq!(bounded_npm_spec("@scope/name"), "@scope/name");
    // Tag specifications (not starting with a number) do not have a double upper limit.
    assert_eq!(bounded_npm_spec("pkg@latest"), "pkg@latest");
}

#[test]
fn every_pinned_agent_package_survives_bounding() {
    // Even if all packages in the catalog are ranged, they will not become empty = they must be in a form that can be passed to npx.
    for agent in AGENTS {
        let Some(package) = agent.package else {
            continue;
        };
        let bounded = bounded_npm_spec(package);
        assert!(!bounded.is_empty(), "{}: empty spec", agent.id);
        assert!(
            bounded.starts_with(package.split('@').next().unwrap_or(package))
                || bounded.starts_with('@'),
            "{}: Broken package name: {bounded}",
            agent.id
        );
    }
}

/// Every built-in has exactly one spec row, the rows keep the catalog order, and ids are unique.
/// A new agent in `AGENTS` cannot be added without its spec (and the snapshot below then fails
/// until its capabilities are written down deliberately).
#[test]
fn every_builtin_has_exactly_one_spec_row() {
    assert_eq!(AGENT_SPECS.len(), AGENTS.len(), "one row per built-in");
    for (index, kind) in AGENTS.iter().enumerate() {
        let rows: Vec<&AgentSpec> = AGENT_SPECS
            .iter()
            .filter(|spec| spec.kind.id == kind.id)
            .collect();
        assert_eq!(rows.len(), 1, "{}: exactly one spec row", kind.id);
        assert_eq!(
            AGENT_SPECS[index].kind.id, kind.id,
            "spec rows stay in AGENTS order"
        );
        assert_eq!(kind.spec().map(|spec| spec.kind.id), Some(kind.id));
        assert_eq!(AgentKind::by_id(kind.id).map(|kind| kind.id), Some(kind.id));
    }
    let mut ids: Vec<&str> = AGENT_SPECS.iter().map(|spec| spec.kind.id).collect();
    let count = ids.len();
    ids.sort_unstable();
    ids.dedup();
    assert_eq!(ids.len(), count, "spec ids are unique");
}

/// Compact one-line view of a spec (every capability the UI may query).
fn capability_line(spec: &AgentSpec) -> String {
    let capabilities = spec.capabilities;
    let chat = capabilities.chat;
    let mode = match chat.default_permission_mode {
        ChatModeDefault::None => "none",
        ChatModeDefault::AcpDefault => "acp",
        ChatModeDefault::Mode(mode) => mode,
    };
    let preset = match chat.preset {
        ChatPreset::Standard => "standard",
        ChatPreset::OpenCode => "opencode",
        ChatPreset::Codex => "codex",
    };
    let status = spec.auth.status.map(|status| status.binary).unwrap_or("-");
    let install = match spec.install.prerequisite {
        Some(InstallPrerequisite::Node) => "node",
        Some(InstallPrerequisite::Uv) => "uv",
        None => "-",
    };
    format!(
        "{}: oneshot={} relogin={} seat={} chat={}/{mode}/legacy={}/config={}/preset={preset} \
         featured={} preset={} auth_status={status} login_bg={} install={install} unix={}",
        spec.kind.id,
        capabilities.oneshot.is_some(),
        capabilities.relogin_command.is_some(),
        capabilities.seat_permission_mode.unwrap_or("-"),
        chat.permission_key,
        chat.legacy_permission_mode,
        chat.mode_is_config,
        capabilities.featured,
        capabilities.preset,
        spec.auth.login_in_background,
        spec.install.unix_only,
    )
}

/// Pins each agent's whole capability set: changing one is a deliberate edit of this list, not a
/// side effect of editing a match arm somewhere.
#[test]
fn capability_snapshot_is_deliberate() {
    let lines: Vec<String> = AGENT_SPECS.iter().map(capability_line).collect();
    assert_eq!(
        lines,
        vec![
            "claude: oneshot=true relogin=true seat=default chat=claude/acp/legacy=true/config=false/preset=standard featured=false preset=false auth_status=claude login_bg=true install=node unix=false",
            "codex: oneshot=true relogin=true seat=read-only chat=codex/read-only/legacy=false/config=false/preset=codex featured=false preset=false auth_status=codex login_bg=true install=node unix=false",
            "copilot: oneshot=false relogin=false seat=- chat=claude/acp/legacy=true/config=false/preset=standard featured=false preset=false auth_status=gh login_bg=false install=node unix=false",
            "qwen: oneshot=false relogin=false seat=- chat=claude/acp/legacy=true/config=false/preset=standard featured=false preset=false auth_status=- login_bg=false install=node unix=false",
            "opencode: oneshot=true relogin=true seat=- chat=opencode/none/legacy=false/config=true/preset=opencode featured=true preset=true auth_status=- login_bg=false install=node unix=false",
            "kimi: oneshot=false relogin=false seat=- chat=claude/acp/legacy=true/config=false/preset=standard featured=false preset=false auth_status=- login_bg=false install=uv unix=false",
            "grok: oneshot=false relogin=false seat=- chat=claude/acp/legacy=true/config=false/preset=standard featured=false preset=false auth_status=- login_bg=false install=- unix=true",
        ]
    );
}

/// Added (unknown) agents have always been treated like Claude in Chat; the fallback profile is
/// defined as Claude's, so that stays true while the table evolves.
#[test]
fn unknown_agents_keep_the_claude_compatible_chat_profile() {
    let claude = AgentKind::by_label("Claude Code").expect("Claude Code");
    assert_eq!(claude.capabilities().chat, ChatProfile::FALLBACK);
    assert_eq!(chat_profile("Nonexistent"), ChatProfile::FALLBACK);
    assert_eq!(
        chat_profile("Kimi CLI"),
        ChatProfile::FALLBACK,
        "agents with no chat-specific behavior keep the fallback"
    );
}
