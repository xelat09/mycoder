use super::*;

fn version_text(version: &VersionInfo) -> Option<String> {
    version_text_with(version, &|key| i18n::translate(key))
}

fn managed(
    kind: DistributionKind,
    current: Option<&str>,
    target: &str,
    fetchable: bool,
    verified: bool,
) -> VersionInfo {
    VersionInfo::Managed {
        kind,
        current: current.map(str::to_string),
        target: target.to_string(),
        fetchable,
        verified,
    }
}

/// Pin the wording of the version row (current and registry versions, whether it updates on next start, PATH installs do not update,
/// no promise when a tool is missing, and binaries always state whether a checksum is available).
#[test]
fn the_version_line_says_the_current_and_the_registry_version() {
    use DistributionKind::{Binary, Npx, Uvx};
    assert_eq!(
        version_text(&managed(Npx, Some("0.84.0"), "0.84.0", true, false)).as_deref(),
        Some("0.84.0")
    );
    assert_eq!(
        version_text(&managed(Npx, Some("1.13.1"), "2.1.0", true, false)).as_deref(),
        Some("1.13.1 → 2.1.0 (updates on next start)")
    );
    assert_eq!(
        version_text(&managed(Npx, None, "0.0.34", true, false)).as_deref(),
        Some("0.0.34 (downloads on first start)")
    );
    assert_eq!(
        version_text(&managed(Npx, Some("1.13.1"), "2.1.0", false, false)).as_deref(),
        Some("1.13.1 (published version 2.1.0)"),
        "do not say 'on next start' if npx is missing"
    );
    assert_eq!(
        version_text(&managed(Uvx, None, "0.10.1", false, false)).as_deref(),
        Some("Published version 0.10.1")
    );
    assert_eq!(
        version_text(&managed(Binary, Some("0.9.0"), "0.9.0", true, true)).as_deref(),
        Some("0.9.0 (verified)")
    );
    assert_eq!(
        version_text(&managed(Binary, Some("0.9.0"), "0.9.0", true, false)).as_deref(),
        Some("0.9.0 (no verification information)")
    );
    assert_eq!(
        version_text(&managed(Binary, Some("0.8.0"), "0.9.0", true, true)).as_deref(),
        Some("0.8.0 → 0.9.0 (updates and verifies on next start)")
    );
    assert_eq!(
        version_text(&managed(Binary, None, "0.9.0", true, false)).as_deref(),
        Some("0.9.0 (downloads on first start, no verification information)")
    );
    assert_eq!(
        version_text(&VersionInfo::Path {
            command: "claude-agent-acp".to_string(),
            current: Some("0.70.2".to_string()),
            registry: Some("0.84.0".to_string()),
        })
        .as_deref(),
        Some("0.70.2 (claude-agent-acp · published version 0.84.0)")
    );
    assert_eq!(
        version_text(&VersionInfo::Path {
            command: "opencode".to_string(),
            current: None,
            registry: Some("1.18.34".to_string()),
        })
        .as_deref(),
        Some("opencode (published version 1.18.34)")
    );
    assert_eq!(
        version_text(&VersionInfo::Registry {
            version: "1.52.0".to_string()
        })
        .as_deref(),
        Some("Published version 1.52.0")
    );
    assert_eq!(
        version_text(&VersionInfo::OwnCommand {
            command: "dsh-acp --acp".to_string()
        })
        .as_deref(),
        Some("Custom command (dsh-acp --acp)")
    );
    assert_eq!(version_text(&VersionInfo::None), None);
}

/// Ordering and separators of missing prerequisites.
#[test]
fn missing_items_read_in_order() {
    for key in [
        "settings.agent_missing_node",
        "settings.agent_missing_uv",
        "settings.agent_missing_cli",
        "settings.agent_missing_command",
        "settings.agent_missing_login",
        "settings.agent_missing_separator",
        "settings.agent_status_missing",
    ] {
        assert!(i18n::has_key(key), "{key}");
    }
    assert_eq!(
        i18n::t!("settings.agent_missing_cli", "name" => "copilot"),
        "Install copilot"
    );
}

fn builtin(id: &str) -> acp_client::Agent {
    acp_client::Agent::Builtin(
        acp_client::AGENTS
            .iter()
            .find(|agent| agent.id == id)
            .expect("is built in"),
    )
}

fn missing(items: Vec<Missing>) -> AgentReadiness {
    AgentReadiness {
        readiness: Readiness::Missing(items),
        version: VersionInfo::None,
        distribution: None,
    }
}

/// Order of (completed, command, runnable on this machine).
fn summary(steps: &[SetupStep]) -> Vec<(bool, Option<&'static str>, bool)> {
    steps
        .iter()
        .map(|step| (step.done, step.command, step.runnable))
        .collect()
}

/// Setup steps: tool to install → agent → login. Keep completed steps with a ✓; do not mark login complete until the agent is installed.
#[test]
fn setup_steps_list_the_tool_the_cli_and_the_login_in_order() {
    let windows = StepEnvironment {
        windows: true,
        brew: false,
    };
    // Node.js is present but the agent is missing (login cannot be checked until the agent is installed, so do not mark it complete).
    // On this machine Codex is installed and logged in in the background, so no command is shown.
    let steps = setup_steps(
        &builtin("codex"),
        &missing(vec![Missing::Cli("codex".to_string())]),
        &windows,
    );
    assert_eq!(
        summary(&steps),
        vec![(true, None, true), (false, None, true), (false, None, true)]
    );
    assert_eq!(
        steps
            .iter()
            .map(|step| (step.kind, step.background))
            .collect::<Vec<_>>(),
        vec![
            (StepKind::Tool, true),
            (StepKind::Cli, true),
            (StepKind::Login, true)
        ]
    );
    // The native claude is present but Node.js is missing (cannot fetch the ACP adapter, #69): only Node.js remains.
    let steps = setup_steps(&builtin("claude"), &missing(vec![Missing::Node]), &windows);
    assert_eq!(
        steps.iter().map(|step| step.done).collect::<Vec<_>>(),
        vec![false, true, true]
    );
    // Kimi is installed with uv; on a local mac, use Astral's method.
    let mac = StepEnvironment {
        windows: false,
        brew: true,
    };
    let steps = setup_steps(
        &builtin("kimi"),
        &missing(vec![Missing::Uv, Missing::Cli("kimi".to_string())]),
        &mac,
    );
    assert_eq!(steps[0].command, Some(UNIX_UV_INSTALL_COMMAND));
    assert_eq!(steps.len(), 3);
}

/// On Windows, agents installed via `curl … | bash` (Grok Build) get no button; a mac without Homebrew gets only a Node.js
/// instruction.
#[test]
fn setup_steps_do_not_offer_commands_that_cannot_run_here() {
    let windows = StepEnvironment {
        windows: true,
        brew: false,
    };
    let steps = setup_steps(
        &builtin("grok"),
        &missing(vec![Missing::Cli("grok".to_string())]),
        &windows,
    );
    assert_eq!(steps[0].command, None, "cannot be run on Windows");
    let no_brew = StepEnvironment {
        windows: false,
        brew: false,
    };
    let steps = setup_steps(
        &builtin("codex"),
        &missing(vec![Missing::Node, Missing::Cli("codex".to_string())]),
        &no_brew,
    );
    assert_eq!(steps[0].command, None, "only points to nodejs.org");
}

/// Usable group: available, login unverified. Preparing group: missing prerequisites or cannot launch.
#[test]
fn usable_agents_are_the_ready_and_the_unverified() {
    assert!(is_usable(&Readiness::Ready));
    assert!(is_usable(&Readiness::Unverified));
    assert!(!is_usable(&Readiness::Missing(vec![Missing::Login])));
    assert!(is_preset(&builtin("opencode")));
    assert!(!is_preset(&builtin("claude")));
    assert!(is_featured(&builtin("opencode")), "the preset is featured");
    assert!(!is_featured(&builtin("claude")));
    assert!(!is_featured(&builtin("codex")));
}
