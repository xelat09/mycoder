use super::*;
use crate::agent_catalog::agent_catalog_for;

fn temp_settings(name: &str, seed: &str) -> PathBuf {
    let path = std::env::temp_dir().join(format!(
        "mycoder-settings-{name}-{}-{}.json",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|elapsed| elapsed.as_nanos())
            .unwrap_or(0)
    ));
    std::fs::write(&path, seed).expect("seed");
    path
}

/// issue #38 H3: adding a connection writes the endpoint to settings.json (there is no key to
/// store: an agent CLI uses its own environment/login). Selecting an agent for the connection and
/// removing it are also written from the same surface.
#[gpui::test]
fn a_connection_is_saved_and_removed(cx: &mut gpui::TestAppContext) {
    let path = temp_settings("connections", r#"{}"#);
    cx.update(|cx| init(Some(path.clone()), None, cx));
    let (view, cx) = cx.add_window_view(|_window, cx| {
        let mut view = SettingsView::new(Theme::dark(), gpui::red(), cx);
        view.availability_pending = false;
        view.page = SettingsPage::Connections;
        view
    });
    view.update_in(cx, |view, window, cx| {
        view.open_connection_editor(None, window, cx);
        view.choose_connection_preset("zai-coding-plan", cx);
        view.save_connection_editor(cx);
    });
    view.update(cx, |view, cx| {
        assert!(
            view.connection_editor.is_none(),
            "close after a successful save"
        );
        let settings = get(cx);
        let setting = settings
            .connections
            .get("zai-coding-plan")
            .expect("add using the template id");
        assert_eq!(setting.base_url, "https://api.z.ai/api/anthropic");
        assert_eq!(setting.protocol, ConnectionProtocol::Anthropic);
        assert_eq!(
            setting.name, None,
            "do not write it if the template name is kept"
        );
    });
    cx.update(|window, cx| window.draw(cx).clear(cx));

    // Selecting an agent (Claude Code) and removing it.
    view.update(cx, |view, cx| {
        view.choose_agent_connection("claude", Some("zai-coding-plan".into()), cx);
        assert_eq!(
            agent_connection(&get(cx), "claude").map(|connection| connection.name),
            Some("GLM Coding Plan (Z.ai)".to_string())
        );
        view.remove_connection("zai-coding-plan", cx);
        let settings = get(cx);
        assert!(settings.connections.is_empty());
        assert!(
            settings.agent_connections.is_empty(),
            "the row pointing to the removed connection is also deleted (returns to its own login)"
        );
    });
    std::fs::remove_file(&path).ok();
}

/// Endpoint validation (must start with http(s)) and a second connection from the same template gets
/// a different id. When editing, only the name and URL can be changed.
#[gpui::test]
fn base_urls_are_checked_and_ids_do_not_collide(cx: &mut gpui::TestAppContext) {
    let path = temp_settings(
        "connections-ids",
        r#"{ "connections": { "deepseek": {
            "preset": "deepseek", "protocol": "anthropic",
            "base_url": "https://api.deepseek.com/anthropic" } } }"#,
    );
    cx.update(|cx| init(Some(path.clone()), None, cx));
    let (view, cx) = cx.add_window_view(|_window, cx| {
        let mut view = SettingsView::new(Theme::dark(), gpui::red(), cx);
        view.availability_pending = false;
        view
    });
    view.update_in(cx, |view, window, cx| {
        view.open_connection_editor(None, window, cx);
        view.choose_connection_preset("deepseek", cx);
        view.choose_connection_protocol(Protocol::OpenAi, cx);
        let editor = view.connection_editor.as_ref().expect("is open");
        assert_eq!(
            editor.base_url.read(cx).plain_text(),
            "https://api.deepseek.com",
            "changing the format replaces the endpoint with the template's"
        );
        let url = editor.base_url.clone();
        url.update(cx, |url, cx| url.set_plain_text("api.deepseek.com", cx));
        view.save_connection_editor(cx);
        assert!(
            view.connection_editor
                .as_ref()
                .and_then(|editor| editor.error.clone())
                .is_some(),
            "do not save a URL that is not http(s)"
        );
        let url = view
            .connection_editor
            .as_ref()
            .expect("is open")
            .base_url
            .clone();
        url.update(cx, |url, cx| {
            url.set_plain_text("https://api.deepseek.com", cx)
        });
        view.save_connection_editor(cx);
    });
    view.update_in(cx, |view, window, cx| {
        let settings = get(cx);
        assert!(
            settings.connections.contains_key("deepseek-2"),
            "non-colliding id"
        );
        assert_eq!(
            settings.connections["deepseek-2"].protocol,
            ConnectionProtocol::OpenAi
        );
        // Edit: change only the name.
        view.open_connection_editor(Some("deepseek".into()), window, cx);
        let name = view
            .connection_editor
            .as_ref()
            .expect("is open")
            .name
            .clone();
        name.update(cx, |name, cx| name.set_plain_text("DeepSeek (work)", cx));
        view.save_connection_editor(cx);
    });
    view.update(cx, |_view, cx| {
        assert_eq!(
            get(cx).connections["deepseek"].name.as_deref(),
            Some("DeepSeek (work)")
        );
    });
    cx.update(|window, cx| window.draw(cx).clear(cx));
    std::fs::remove_file(&path).ok();
}

/// The per-agent rows list only agents that know how to receive a connection; unsupported connections go to
/// "Unavailable connections" along with the reason (they are not made into chips).
#[test]
fn only_agents_with_a_known_injection_take_connections() {
    let catalog = agent_catalog_for(&Settings::default());
    let harnesses: Vec<(String, Harness)> = connection_harnesses(&catalog)
        .into_iter()
        .map(|(agent, harness)| (agent.id().to_string(), harness))
        .collect();
    assert_eq!(
        harnesses,
        vec![
            ("claude".to_string(), Harness::ClaudeCode),
            ("opencode".to_string(), Harness::OpenCode),
        ]
    );
    let mut settings = Settings::default();
    settings.agent_servers.insert(
        "dsh".to_string(),
        settings_core::AgentServerSetting::Custom {
            name: Some("DeepSeek Harness".to_string()),
            command: "/opt/bin/dsh-acp".to_string(),
            args: Vec::new(),
            env: Default::default(),
        },
    );
    let catalog = agent_catalog_for(&settings);
    assert!(connection_harnesses(&catalog)
        .iter()
        .any(|(agent, harness)| agent.id() == "dsh" && *harness == Harness::DeepSeekHarness));
}
