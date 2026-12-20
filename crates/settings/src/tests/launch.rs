use super::*;

/// O16: write a launch override from the UI (env vars only → custom command → restore default).
#[gpui::test]
fn the_launch_override_is_written_from_the_agents_page(cx: &mut gpui::TestAppContext) {
    let path = std::env::temp_dir().join(format!(
        "mycoder-settings-launch-{}.json",
        std::process::id()
    ));
    std::fs::write(&path, r#"{ "onboarded": true }"#).expect("seed");
    cx.update(|cx| init(Some(path.clone()), None, cx));
    let (view, cx) = cx.add_window_view(|_window, cx| {
        let mut view = SettingsView::new(Theme::dark(), gpui::red(), cx);
        view.availability_pending = false;
        view
    });
    let set = |view: &mut SettingsView, which: &str, text: &str, cx: &mut Context<SettingsView>| {
        let editor = view.launch_editor.as_ref().expect("is open");
        let field = match which {
            "command" => editor.command.clone(),
            "args" => editor.args.clone(),
            _ => editor.env.clone(),
        };
        field.update(cx, |field, cx| field.set_plain_text(text, cx));
    };
    view.update_in(cx, |view, window, cx| {
        view.open_launch_editor("codex".into(), "Codex".into(), window, cx);
        set(view, "env", "CODEX_HOME=/opt/codex", cx);
        view.save_launch_editor(cx);
        assert!(view.launch_editor.is_none(), "closes after saving");
        assert_eq!(
            get(cx).agent_servers.get("codex"),
            Some(&settings_core::AgentServerSetting::Registry {
                name: None,
                env: [("CODEX_HOME".to_string(), "/opt/codex".to_string())].into()
            })
        );

        view.open_launch_editor("codex".into(), "Codex".into(), window, cx);
        assert_eq!(
            view.launch_editor
                .as_ref()
                .map(|editor| editor.env.read(cx).plain_text()),
            Some("CODEX_HOME=/opt/codex".to_string()),
            "opens with the current value in the field"
        );
        view.set_launch_custom(true, cx);
        view.save_launch_editor(cx);
        assert!(
            view.launch_editor
                .as_ref()
                .is_some_and(|editor| editor.error.is_some()),
            "don't write if the command is empty"
        );
        set(view, "command", "codex-acp", cx);
        set(view, "args", "--verbose\n\n--color never", cx);
        view.save_launch_editor(cx);
        match get(cx).agent_servers.get("codex") {
            Some(settings_core::AgentServerSetting::Custom { command, args, .. }) => {
                assert_eq!(command, "codex-acp");
                assert_eq!(
                    args,
                    &vec!["--verbose".to_string(), "--color never".to_string()]
                );
            }
            other => panic!("did not become a custom command: {other:?}"),
        }
    });
    cx.update(|window, cx| window.draw(cx).clear(cx));
    view.update(cx, |view, cx| {
        view.reset_agent_launch("codex", cx);
        assert!(
            !get(cx).agent_servers.contains_key("codex"),
            "restores the default"
        );
    });
    std::fs::remove_file(&path).ok();
}
