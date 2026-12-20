use super::helpers::*;
use crate::workspace::*;
use serde_json::json;

#[gpui::test]
fn local_and_remote_root_render_never_call_host(cx: &mut gpui::TestAppContext) {
    let root = std::env::temp_dir().join(format!(
        "mycoder_workspace_render_audit_{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("audit.txt"), "render audit\n").unwrap();
    let settings_path = root.join("settings.json");
    std::fs::write(&settings_path, r#"{"onboarded":true}"#).unwrap();
    cx.update(|cx| settings::init(Some(settings_path), None, cx));

    let local = Arc::new(RenderAuditHost::new(false));
    let remote = Arc::new(RenderAuditHost::new(true));
    let sources = vec![
        ProjectSource::new(local.clone(), root.clone()),
        ProjectSource::new(remote.clone(), root.clone()),
    ];
    let (workspace, cx) =
        cx.add_window_view(|_window, cx| Workspace::new_sources(sources, Theme::dark(), None, cx));

    local.arm();
    remote.arm();
    cx.update(|window, cx| window.draw(cx).clear(cx));
    local.disarm();
    remote.disarm();
    assert_eq!(local.calls(), 0, "local Render must use cached data only");
    assert_eq!(
        remote.calls(),
        0,
        "inactive remote session must not be queried"
    );

    workspace.update_in(cx, |workspace, window, cx| {
        workspace.switch_project(1, window, cx);
    });
    cx.run_until_parked();
    local.arm();
    remote.arm();
    cx.update(|window, cx| window.draw(cx).clear(cx));
    local.disarm();
    remote.disarm();
    assert_eq!(
        local.calls(),
        0,
        "inactive local session must not be queried"
    );
    assert_eq!(remote.calls(), 0, "remote Render must use cached data only");

    // Same teardown-race avoidance as the test above (drop the watcher before removing the root).
    workspace.update_in(cx, |workspace, _window, _cx| {
        for session in workspace.project_sessions.sessions_mut() {
            session._watch = None;
            session._watch_pump = None;
        }
    });
    let _ = std::fs::remove_dir_all(root);
}

/// When only `theme_overrides` changed, reapply them without reloading the theme.
/// For a theme not found in the themes folder (a user theme selected in settings on Windows / Linux lands here
/// because of the different location), do not fall back to mycoder Dark.
#[gpui::test]
fn theme_overrides_reapply_without_reloading_the_theme(cx: &mut gpui::TestAppContext) {
    let root = std::env::temp_dir().join(format!(
        "mycoder_workspace_theme_overrides_{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    let settings_path = root.join("settings.json");
    std::fs::write(&settings_path, r#"{"onboarded":true}"#).unwrap();
    cx.update(|cx| settings::init(Some(settings_path), None, cx));
    let (workspace, cx) = cx
        .add_window_view(|_window, cx| Workspace::new(vec![root.clone()], Theme::dark(), None, cx));
    cx.run_until_parked();

    let mut custom = Theme::dark();
    custom.name = "Midnight".into();
    workspace.update(cx, |workspace, cx| workspace.apply_base_theme(custom, cx));
    cx.update(|_window, cx| {
        settings::set_user_value(cx, "theme", json!("Midnight")).unwrap();
        settings::set_theme_override(cx, "Midnight", "bg1", Some("#101010")).unwrap();
    });
    cx.run_until_parked();
    workspace.read_with(cx, |workspace, _| {
        assert_eq!(
            workspace.theme.name.as_ref(),
            "Midnight",
            "Does not reload and fall back to mycoder Dark"
        );
        assert_eq!(workspace.theme.bg1, theme_core::color_from_hex(0x101010));
        assert_eq!(
            workspace.theme_base.bg1,
            Theme::dark().bg1,
            "Does not change the pre-override theme"
        );
    });

    cx.update(|_window, cx| settings::forget_theme_overrides(cx, "Midnight").unwrap());
    cx.run_until_parked();
    workspace.read_with(cx, |workspace, _| {
        assert_eq!(
            workspace.theme.bg1,
            Theme::dark().bg1,
            "Returns when overrides are cleared"
        )
    });

    // Same teardown-race avoidance as other tests (drop the watcher before removing the root).
    workspace.update_in(cx, |workspace, _window, _cx| {
        for session in workspace.project_sessions.sessions_mut() {
            session._watch = None;
            session._watch_pump = None;
        }
    });
    let _ = std::fs::remove_dir_all(root);
}
