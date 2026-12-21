use super::*;
use crate::agent_catalog::{agent_catalog_for, label_enabled_in};
use crate::agents_page::accounts::{account_login_command, next_captain_value};
use crate::agents_page::releases_captain;
use std::path::Path;

/// O16: enable/disable agents (preserving order, and removing on reset) and look them up by
/// display name. **All are off by default** (2026-10-19).
#[test]
fn agents_are_turned_off_and_on_by_id() {
    let catalog = agent_catalog_for(&Settings::default());
    assert!(
        !label_enabled_in(&Settings::default(), &catalog, "Claude Code"),
        "off by default"
    );
    let on = toggled_enabled_agents(&["grok".to_string()], "kimi");
    assert_eq!(on, vec!["grok".to_string(), "kimi".to_string()]);
    assert_eq!(
        toggled_enabled_agents(&on, "grok"),
        vec!["kimi".to_string()]
    );
    let mut settings = Settings {
        enabled_agents: on,
        ..Settings::default()
    };
    let catalog = agent_catalog_for(&settings);
    assert!(label_enabled_in(&settings, &catalog, "Kimi CLI"));
    assert!(!label_enabled_in(&settings, &catalog, "Codex"));
    assert!(
        label_enabled_in(&settings, &catalog, "Someone Else"),
        "don't exclude names not in the catalog"
    );
    // Added agents (H1) are also enabled/disabled by id (look up the id from the display name).
    settings.agent_servers.insert(
        "dsh".to_string(),
        settings_core::AgentServerSetting::Custom {
            name: Some("DeepSeek Harness".to_string()),
            command: "dsh-acp".to_string(),
            args: Vec::new(),
            env: Default::default(),
        },
    );
    let catalog = agent_catalog_for(&settings);
    assert!(!label_enabled_in(&settings, &catalog, "DeepSeek Harness"));
    settings.enabled_agents.push("dsh".to_string());
    assert!(label_enabled_in(&settings, &catalog, "DeepSeek Harness"));
}
#[test]
fn account_login_quotes_the_folder_for_the_shell() {
    assert_eq!(
            account_login_command(
                "CLAUDE_CONFIG_DIR",
                Path::new("/Users/me/Library/Application Support/mycoder/accounts/claude/account-2"),
                "claude auth login"
            ),
            "CLAUDE_CONFIG_DIR='/Users/me/Library/Application Support/mycoder/accounts/claude/account-2' claude auth login"
        );
    assert_eq!(
        account_login_command("CODEX_HOME", Path::new("/tmp/it's"), "codex login"),
        "CODEX_HOME='/tmp/it'\\''s' codex login",
        "close and escape the single quote, then reopen it"
    );
}
/// O16: on the agent page, toggle agents on/off, change the permission default, and forget
/// remembered modes. Must render in any state (no layout panic).
#[gpui::test]
fn the_agents_page_turns_agents_off_and_sets_the_permission_default(cx: &mut gpui::TestAppContext) {
    let path = std::env::temp_dir().join(format!(
        "mycoder-settings-agents-{}.json",
        std::process::id()
    ));
    std::fs::write(
            &path,
            r#"{ 
                "agent_config_defaults": { "claude": { "mode": "plan" }, "qwen": { "mode": "yolo" } } }"#,
        )
        .expect("seed");
    cx.update(|cx| init(Some(path.clone()), None, cx));
    let (view, cx) = cx.add_window_view(|_window, cx| {
        let mut view = SettingsView::new(Theme::dark(), gpui::red(), cx);
        view.availability_pending = false;
        view
    });
    cx.update(|window, cx| window.draw(cx).clear(cx));
    view.update(cx, |view, cx| {
        view.toggle_agent_enabled("kimi", cx);
        assert_eq!(get(cx).enabled_agents, vec!["kimi".to_string()]);
        // Enabling schedules a login check (a real CLI); not triggered in tests.
        view.availability_pending = false;
        view.forget_remembered_mode("qwen", cx);
        assert!(!get(cx).agent_config_defaults.contains_key("qwen"));
    });
    cx.update(|window, cx| window.draw(cx).clear(cx));
    view.update(cx, |view, cx| {
        view.availability_pending = false;
        view.choose_permission_default("bypass", cx);
        let settings = get(cx);
        assert_eq!(settings.agent_permission_default, "bypass");
        assert!(
            settings.agent_config_defaults.is_empty(),
            "choosing one clears all remembered modes"
        );
        view.toggle_agent_enabled("kimi", cx);
        assert!(get(cx).enabled_agents.is_empty(), "can be restored");
        view.availability_pending = false;
    });
    cx.update(|window, cx| window.draw(cx).clear(cx));
    std::fs::remove_file(&path).ok();
}
/// #38 H2: enabling/disabling round-trips through `enabled_agents` in settings.json (the same
/// after re-reading the written file). Disabled agents are hidden from the composer. **Even the
/// last one and the default agent can be removed** (all off = no AI features; no refusal toast,
/// 2026-10-09).
#[gpui::test]
fn enabled_agents_round_trip_and_every_agent_can_be_turned_off(cx: &mut gpui::TestAppContext) {
    let path = std::env::temp_dir().join(format!(
        "mycoder-settings-last-agent-{}.json",
        std::process::id()
    ));
    std::fs::write(
            &path,
            r#"{ "default_agent": "DeepSeek Harness",
                "enabled_agents": ["dsh"],
                "agent_servers": {
                    "dsh": { "name": "DeepSeek Harness", "command": "definitely-not-dsh-acp" } } }"#,
        )
        .expect("seed");
    cx.update(|cx| init(Some(path.clone()), None, cx));
    let (view, cx) = cx.add_window_view(|_window, cx| {
        let mut view = SettingsView::new(Theme::dark(), gpui::red(), cx);
        view.availability_pending = false;
        view
    });
    let refusals = std::rc::Rc::new(std::cell::RefCell::new(Vec::<String>::new()));
    let record = refusals.clone();
    let _subscription = cx.update(|_window, cx| {
        cx.subscribe(&view, move |_, event: &SettingsViewEvent, _| {
            if let SettingsViewEvent::SaveFailed(message) = event {
                record.borrow_mut().push(message.to_string());
            }
        })
    });
    let on_disk = |path: &Path| {
        SettingsStore::load(Some(path), None)
            .settings()
            .enabled_agents
            .clone()
    };
    view.update(cx, |view, cx| {
        // Only dsh is enabled, and it is the default. Even that can be disabled.
        assert_eq!(
            default_agent(cx).map(|agent| agent.id().to_string()),
            Some("dsh".to_string())
        );
        view.toggle_agent_enabled("dsh", cx);
        assert!(get(cx).enabled_agents.is_empty());
        assert!(
            on_disk(&path).is_empty(),
            "same after writing to the file and re-reading"
        );
        assert_eq!(default_agent(cx), None, "all off = no default agent");
        assert!(
            !selectable_agent_labels(cx)
                .iter()
                .any(|label| label.as_ref() == "DeepSeek Harness"),
            "don't show disabled agents in the composer"
        );
        assert_eq!(
            get(cx).default_agent,
            "DeepSeek Harness",
            "don't overwrite a human-chosen default (re-enabling restores it as default)"
        );

        view.toggle_agent_enabled("dsh", cx);
        view.availability_pending = false;
        assert_eq!(on_disk(&path), vec!["dsh".to_string()], "can be restored");
        assert_eq!(
            default_agent(cx).map(|agent| agent.id().to_string()),
            Some("dsh".to_string()),
            "re-enabling restores the human-chosen default"
        );
    });
    assert!(refusals.borrow().is_empty(), "doesn't refuse");
    std::fs::remove_file(&path).ok();
}
/// Default-agent resolution: use a human-chosen default if it is still enabled; if empty or
/// disabled, pick among enabled agents in the order OpenCode (the preset, when its login is
/// verified) → verified-login built-ins → added agents → OpenCode → first enabled. None if
/// everything is off. Disabling the Captain dismisses it.
#[test]
fn the_default_agent_follows_the_switches() {
    let id = |agent: Option<acp_client::Agent>| agent.map(|agent| agent.id().to_string());
    let mut settings = Settings::default();
    assert_eq!(
        settings.default_agent, "",
        "the built-in default is automatic (nothing is mandatory)"
    );
    let catalog = agent_catalog_for(&settings);
    assert_eq!(
        resolve_default_agent(&settings, &catalog, &["Codex"]),
        None,
        "all off = no default agent (until one is installed and enabled)"
    );
    settings.enabled_agents = acp_client::AGENTS
        .iter()
        .map(|agent| agent.id.to_string())
        .collect();
    assert!(default_agent_is_automatic(&settings, &catalog));
    assert_eq!(
        id(resolve_default_agent(&settings, &catalog, &[])),
        Some("opencode".to_string()),
        "with nothing verified, the preset (OpenCode) is chosen"
    );
    assert_eq!(
        id(resolve_default_agent(&settings, &catalog, &["Codex"])),
        Some("codex".to_string()),
        "with only Codex installed, use Codex"
    );
    assert_eq!(
        id(resolve_default_agent(
            &settings,
            &catalog,
            &["Claude Code", "OpenCode"]
        )),
        Some("opencode".to_string()),
        "the preset wins among verified-login built-ins"
    );

    settings.default_agent = "Codex".to_string();
    assert!(!default_agent_is_automatic(&settings, &catalog));
    assert_eq!(
        id(resolve_default_agent(&settings, &catalog, &["Claude Code"])),
        Some("codex".to_string()),
        "a human-chosen default doesn't change with login status"
    );

    settings.enabled_agents.retain(|id| id != "codex");
    assert!(default_agent_is_automatic(&settings, &catalog));
    assert_eq!(
        id(resolve_default_agent(
            &settings,
            &catalog,
            &["Codex", "Kimi CLI"]
        )),
        Some("kimi".to_string()),
        "skip a disabled default and choose from the enabled ones"
    );

    settings.enabled_agents.clear();
    assert_eq!(resolve_default_agent(&settings, &catalog, &["Codex"]), None);

    settings.captain_agent = Some("Codex".to_string());
    assert!(releases_captain(&settings, &catalog, "codex"));
    assert!(!releases_captain(&settings, &catalog, "claude"));
}
/// #38 H2: the AI Agents page infers status from adapter versions on PATH, login traces, and
/// npx cache versions. Verified-login results for built-ins are used only for cases that traces
/// alone can't decide.
#[gpui::test]
fn the_agents_page_assesses_agents_from_facts(cx: &mut gpui::TestAppContext) {
    let path = std::env::temp_dir().join(format!(
        "mycoder-settings-agent-hosts-{}.json",
        std::process::id()
    ));
    std::fs::write(
            &path,
            r#"{ "enabled_agents": ["claude", "codex", "dsh", "pi-acp"],
                "agent_servers": {
                    "pi-acp": { "type": "registry", "name": "pi ACP" },
                    "dsh": { "name": "DeepSeek Harness", "command": "dsh-acp", "args": ["--acp"] } } }"#,
        )
        .expect("seed");
    cx.update(|cx| init(Some(path.clone()), None, cx));
    let registry = acp_client::registry::parse(
        r#"{"version":"1.0.0","agents":[
              {"id":"claude-acp","name":"Claude Agent","version":"0.84.0","description":"",
               "distribution":{"npx":{"package":"@agentclientprotocol/claude-agent-acp@0.84.0"}}},
              {"id":"codex-acp","name":"Codex","version":"2.1.0","description":"",
               "distribution":{"npx":{"package":"@agentclientprotocol/codex-acp@2.1.0"}}},
              {"id":"pi-acp","name":"pi ACP","version":"0.0.34","description":"",
               "distribution":{"npx":{"package":"pi-acp@0.0.34"}}}
            ]}"#,
    )
    .expect("can read the fixture");
    let (view, cx) = cx.add_window_view(|_window, cx| {
        let mut view = SettingsView::new(Theme::dark(), gpui::red(), cx);
        view.availability_pending = false;
        view
    });
    view.update(cx, |view, cx| {
        view.registry = Some(std::sync::Arc::new(registry.clone()));
        let mut facts = acp_client::readiness::HostFacts::default();
        for name in [
            "node",
            "npx",
            "claude",
            "codex",
            "claude-agent-acp",
            "opencode",
            "dsh-acp",
        ] {
            facts
                .commands
                .insert(name.to_string(), format!("/usr/local/bin/{name}"));
        }
        facts.command_packages.insert(
            "claude-agent-acp".to_string(),
            (
                "@agentclientprotocol/claude-agent-acp".to_string(),
                "0.70.2".to_string(),
            ),
        );
        facts.npm_versions.insert(
            "@agentclientprotocol/codex-acp".to_string(),
            ["1.13.1".to_string()].into_iter().collect(),
        );
        facts.npm_versions.insert(
            "pi-acp".to_string(),
            ["0.0.30".to_string()].into_iter().collect(),
        );
        facts
            .home_files
            .insert(".claude/.credentials.json".to_string());
        facts.env.insert("OPENAI_API_KEY".to_string());
        view.local_facts = Some(facts);
        // Claude can't be verified from traces alone (Unverified); Codex is authenticated
        // (Ready).
        view.auth_states[0] = acp_client::AgentAuthState::Configured;
        view.auth_states[1] = acp_client::AgentAuthState::Available;
        view.checking_agents = false;
        view.debug_expand_agent("codex", cx);
        assert_eq!(view.expanded_agent.as_deref(), Some("codex"));

        let catalog = agent_catalog(cx);
        let judge = |label: &str| {
            let agent = catalog.by_label(label).expect("is in the catalog");
            let login = agent.builtin().and_then(|kind| {
                let index = acp_client::AGENTS
                    .iter()
                    .position(|known| known.id == kind.id)?;
                view.auth_states.get(index).copied()
            });
            acp_client::readiness::assess(
                &agent,
                view.local_facts.as_ref().expect("facts are present"),
                login,
                None,
                Some(&registry),
            )
        };
        let claude = judge("Claude Code");
        assert_eq!(
            claude.readiness,
            acp_client::readiness::Readiness::Unverified,
            "traces only (not verified)"
        );
        assert_eq!(
            agents_page::version_text(&claude.version),
            Some(i18n::t!(
                "settings.agent_version_fetch",
                "version" => "0.84.0"
            ))
        );
        assert_eq!(
            judge("Codex").readiness,
            acp_client::readiness::Readiness::Ready,
            "authenticated"
        );
        assert_eq!(
            agents_page::version_text(&judge("pi ACP").version),
            Some(i18n::t!(
                "settings.agent_version_update",
                "current" => "0.0.30",
                "target" => "0.0.34"
            ))
        );
        assert_eq!(
            judge("DeepSeek Harness").readiness,
            acp_client::readiness::Readiness::Ready
        );
        view.debug_expand_agent("claude", cx);
    });
    cx.update(|window, cx| window.draw(cx).clear(cx));
    std::fs::remove_file(&path).ok();
}
#[test]
fn captain_button_appoints_switches_and_dismisses() {
    // Not appointed → appoint
    assert_eq!(
        next_captain_value("Claude Code", None),
        serde_json::Value::String("Claude Code".to_string())
    );
    // Switch from a different Captain
    assert_eq!(
        next_captain_value("Codex", Some("Claude Code")),
        serde_json::Value::String("Codex".to_string())
    );
    // Same agent while appointed → dismiss
    assert_eq!(
        next_captain_value("Claude Code", Some("Claude Code")),
        serde_json::Value::Null
    );
}
#[test]
fn dismissed_captain_reads_back_as_unappointed() {
    // Dismissing writes `null`; re-reading yields None (not appointed), so Fleet's "Appoint"
    // button returns.
    let store = settings_core::SettingsStore::from_json_layers(&[
        settings_core::DEFAULT_SETTINGS_JSON,
        r#"{ "captain_agent": "Claude Code" }"#,
        r#"{ "captain_agent": null }"#,
    ])
    .expect("can merge");
    assert_eq!(store.settings().captain_agent, None);
}

/// The preset classification lives in acp_client's spec table; settings' own constants must
/// agree with it (otherwise "the default agent" and "the preset row" drift apart).
#[test]
fn the_preset_capability_matches_the_settings_constants() {
    let presets: Vec<&str> = acp_client::AGENTS
        .iter()
        .filter(|kind| kind.capabilities().preset)
        .map(|kind| kind.id)
        .collect();
    assert_eq!(presets, vec![crate::PRESET_AGENT_ID]);
    assert_eq!(
        acp_client::AgentKind::by_id(crate::PRESET_AGENT_ID).map(|kind| kind.label),
        Some(crate::PRESET_AGENT_LABEL)
    );
}
