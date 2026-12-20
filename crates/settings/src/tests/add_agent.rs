use super::*;
use std::path::Path;

/// H1: writing a new id to `agent_servers` in settings.json adds it to the lists (pill,
/// side-by-side comparison, settings rows). The name survives launch overrides and disappears
/// on "Remove". The default agent can't be removed.
#[gpui::test]
fn a_custom_agent_is_listed_edited_and_removed(cx: &mut gpui::TestAppContext) {
    let path = std::env::temp_dir().join(format!(
        "mycoder-settings-custom-agent-{}.json",
        std::process::id()
    ));
    std::fs::write(
        &path,
        r#"{ "onboarded": true, "enabled_agents": ["dsh"],
                "agent_servers": {
                    "dsh": { "name": "DeepSeek Harness", "command": "definitely-not-dsh-acp",
                             "env": { "DEEPSEEK_MODEL": "v4" } },
                    "codex": { "type": "registry", "env": { "CODEX_HOME": "/x" } }
                } }"#,
    )
    .expect("seed");
    cx.update(|cx| init(Some(path.clone()), None, cx));
    cx.update(|cx| {
        let catalog = agent_catalog(cx);
        assert_eq!(
            catalog
                .customs()
                .iter()
                .map(|custom| custom.label.as_str())
                .collect::<Vec<_>>(),
            vec!["DeepSeek Harness"],
            "the built-in id (codex) keeps its override and adds no list entry"
        );
        assert!(selectable_agent_labels(cx)
            .iter()
            .any(|label| label.as_ref() == "DeepSeek Harness"));
        assert_eq!(
            agent_by_label(cx, "DeepSeek Harness").map(|agent| agent.id().to_string()),
            Some("dsh".to_string())
        );
    });
    let binaries = std::env::temp_dir().join(format!(
        "mycoder-settings-custom-agent-binaries-{}",
        std::process::id()
    ));
    let (view, cx) = cx.add_window_view(|_window, cx| {
        let mut view = SettingsView::new(Theme::dark(), gpui::red(), cx);
        view.availability_pending = false;
        // Removal also targets the temp folder (never touching the real data location).
        view.agent_binary_root = Some(binaries.clone());
        view
    });
    cx.update(|window, cx| window.draw(cx).clear(cx));
    view.update_in(cx, |view, window, cx| {
        // Disabling removes it from the selectable list (remembered by id).
        view.toggle_agent_enabled("dsh", cx);
        assert!(get(cx).enabled_agents.is_empty());
        assert!(!selectable_agent_labels(cx)
            .iter()
            .any(|label| label.as_ref() == "DeepSeek Harness"));
        view.toggle_agent_enabled("dsh", cx);
        // Re-enabling schedules a login check (a real CLI); not triggered in tests.
        view.availability_pending = false;

        // The name survives changing the launch command. Custom commands have no "add env var"
        // form.
        view.open_launch_editor("dsh".into(), "DeepSeek Harness".into(), window, cx);
        let editor = view.launch_editor.as_ref().expect("is open");
        assert!(editor.custom && !editor.registry_allowed && !editor.builtin);
        let args = editor.args.clone();
        args.update(cx, |field, cx| field.set_plain_text("--stdio", cx));
        view.save_launch_editor(cx);
        assert_eq!(
            get(cx).agent_servers.get("dsh"),
            Some(&settings_core::AgentServerSetting::Custom {
                name: Some("DeepSeek Harness".to_string()),
                command: "definitely-not-dsh-acp".to_string(),
                args: vec!["--stdio".to_string()],
                env: [("DEEPSEEK_MODEL".to_string(), "v4".to_string())].into(),
            })
        );

        // Former defaults and Captains can also be removed; the default goes back to auto and
        // the Captain is dismissed.
        view.set_default_agent("DeepSeek Harness", cx);
        view.toggle_captain("DeepSeek Harness", None, cx);
        assert_eq!(get(cx).captain_agent.as_deref(), Some("DeepSeek Harness"));
        assert!(!default_agent_is_automatic(&get(cx), &agent_catalog(cx)));
        view.remove_custom_agent("dsh", cx);
        assert!(!get(cx).agent_servers.contains_key("dsh"), "removes it");
        assert_eq!(get(cx).captain_agent, None, "dismisses the Captain");
        assert!(
            default_agent_is_automatic(&get(cx), &agent_catalog(cx)),
            "a default not in the list falls back to auto"
        );
        assert!(agent_catalog(cx).customs().is_empty());
        assert!(
            get(cx).agent_servers.contains_key("codex"),
            "don't touch the override"
        );
    });
    cx.update(|window, cx| window.draw(cx).clear(cx));
    std::fs::remove_file(&path).ok();
}
/// Removing (H2-b): removing an added agent deletes its dropped binary
/// (`external_agents/binary/<id>`). Re-read settings.json just before deletion and skip it if
/// the same id is still written there (rewritten by another writer). The repository's
/// `.mycoder/settings.json` `agent_servers` is not read (issue #38 H3), so an id there is unused
/// and is still deleted. The location is a temp folder (never touches the real data location).
#[gpui::test]
fn removing_an_added_agent_deletes_its_downloaded_binary(cx: &mut gpui::TestAppContext) {
    let root = std::env::temp_dir().join(format!(
        "mycoder-settings-remove-binary-{}",
        std::process::id()
    ));
    std::fs::remove_dir_all(&root).ok();
    let binaries = root.join("binary");
    let distribution = acp_client::registry::BinaryDistribution {
        archive: "https://example.invalid/agent".to_string(),
        cmd: "./agent".to_string(),
        args: Vec::new(),
        env: Default::default(),
        sha256: None,
    };
    for id in ["amp-acp", "vtcode"] {
        acp_client::deploy::BinaryTarget {
            id,
            version: "1.0.0",
            platform: "darwin-aarch64",
            distribution: &distribution,
        }
        .deploy_with(&binaries, |_url: &str, destination: &Path| {
            std::fs::write(destination, "#!/bin/sh\n")
                .map_err(|error| acp_client::deploy::DeployError::Io(error.to_string()))
        })
        .expect("can place it");
    }
    let project = root.join("project");
    std::fs::create_dir_all(project.join(".mycoder")).expect("can create it");
    // The repository config also mentions vtcode (project-level agent_servers isn't read, so it
    // is unused).
    std::fs::write(
        project.join(".mycoder/settings.json"),
        r#"{ "agent_servers": { "vtcode": { "type": "registry", "name": "VT Code" } } }"#,
    )
    .expect("can write");
    let user = root.join("settings.json");
    std::fs::write(
        &user,
        r#"{ "onboarded": true, "agent_servers": {
                "amp-acp": { "type": "registry", "name": "Amp" },
                "vtcode": { "type": "registry", "name": "VT Code" } } }"#,
    )
    .expect("can write");
    cx.update(|cx| init(Some(user.clone()), Some(project.clone()), cx));
    let (view, cx) = cx.add_window_view(|_window, cx| {
        let mut view = SettingsView::new(Theme::dark(), gpui::red(), cx);
        view.availability_pending = false;
        view.agent_binary_root = Some(binaries.clone());
        view
    });
    view.update(cx, |view, cx| {
        view.remove_custom_agent("amp-acp", cx);
        // Still written in the settings.json re-read just before deletion (another writer
        // rewrote it).
        let user_path = cx
            .try_global::<SettingsGlobal>()
            .and_then(|global| global.user_path.clone())
            .expect("user settings");
        view.remove_custom_agent("vtcode", cx);
        settings_core::persist_agent_server(
            &user_path,
            "vtcode",
            Some(&settings_core::AgentServerSetting::Registry {
                name: Some("VT Code".to_string()),
                env: Default::default(),
            }),
        )
        .expect("can rewrite");
    });
    cx.run_until_parked();
    assert!(
        !binaries.join("amp-acp").exists(),
        "removing deletes the dropped binary"
    );
    assert!(
        binaries.join("vtcode/1.0.0/darwin-aarch64/agent").exists(),
        "don't delete an id rewritten just before deletion"
    );
    cx.update(|_window, cx| {
        assert!(!get(cx).agent_servers.contains_key("amp-acp"));
        let project_only = SettingsStore::load(None, Some(&project));
        assert!(
            project_only.settings().agent_servers.is_empty(),
            "don't read the repository's agent_servers"
        );
    });
    std::fs::remove_dir_all(&root).ok();
}
/// H2: "Add Agent" lists and searches the whole registry; adding writes
/// `{"type": "registry", "name": ...}` to `agent_servers.<registry id>` in settings.json. Added
/// agents appear in the lists. Registry entries for built-in agents can't be added as
/// "built-in". The registry is a cached copy (tests pass local JSON; no network access).
#[gpui::test]
fn registry_agents_are_added_from_the_dialog(cx: &mut gpui::TestAppContext) {
    let path = std::env::temp_dir().join(format!(
        "mycoder-settings-add-agent-{}.json",
        std::process::id()
    ));
    std::fs::write(&path, r#"{ "onboarded": true }"#).expect("seed");
    cx.update(|cx| init(Some(path.clone()), None, cx));
    let registry = acp_client::registry::parse(
            r#"{"version":"1.0.0","agents":[
              {"id":"pi-acp","name":"pi ACP","version":"0.0.34","description":"ACP adapter for pi",
               "license":"MIT","distribution":{"npx":{"package":"pi-acp@0.0.34"}}},
              {"id":"amp-acp","name":"Amp","version":"0.9.0","description":"frontier coding agent",
               "distribution":{"binary":{"darwin-aarch64":{"archive":"https://example.invalid/a.tar.gz",
                                                           "cmd":"./amp-acp"}}}},
              {"id":"claude-acp","name":"Claude Agent","version":"0.81.0","description":"",
               "distribution":{"npx":{"package":"@agentclientprotocol/claude-agent-acp@0.81.0"}}}
            ]}"#,
        )
        .expect("can read the fixture");
    let (view, cx) = cx.add_window_view(|_window, cx| {
        let mut view = SettingsView::new(Theme::dark(), gpui::red(), cx);
        view.availability_pending = false;
        view
    });
    view.update_in(cx, |view, window, cx| {
        view.registry = Some(std::sync::Arc::new(registry.clone()));
        view.open_add_agent(window, cx);
        let search = view.add_agent.as_ref().expect("is open").search.clone();
        search.update(cx, |search, cx| search.set_plain_text("npx pi", cx));
    });
    cx.update(|window, cx| window.draw(cx).clear(cx));
    view.update(cx, |view, cx| {
        let query = view.add_agent.as_ref().expect("is open").query.clone();
        assert_eq!(query, "npx pi", "filters by the typed words");
        assert_eq!(
            registry
                .search(&query)
                .iter()
                .map(|agent| agent.id.as_str())
                .collect::<Vec<_>>(),
            vec!["pi-acp"]
        );
        view.add_registry_agent("pi-acp", "pi ACP", cx);
        assert_eq!(
            get(cx).agent_servers.get("pi-acp"),
            Some(&settings_core::AgentServerSetting::Registry {
                name: Some("pi ACP".to_string()),
                env: Default::default(),
            })
        );
        assert!(
            get(cx).enabled_agents == vec!["pi-acp".to_string()],
            "added agents are enabled (not left disabled in the list)"
        );
        assert!(
            agent_by_label(cx, "pi ACP").is_some(),
            "appears in the list"
        );
        assert!(view.add_agent.is_some(), "stays open so more can be added");
        // Registry entries for built-in agents don't add to the list even when selected.
        assert!(acp_client::custom::builtin_for_registry_id("claude-acp").is_some());
        view.close_add_agent(cx);
        assert!(view.add_agent.is_none());
    });
    cx.update(|window, cx| window.draw(cx).clear(cx));
    std::fs::remove_file(&path).ok();
}
