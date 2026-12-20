use super::*;
use crate::rows::stepper_targets;

#[test]
fn steppers_snap_to_their_step() {
    assert_eq!(
        stepper_targets(12.5, 8.0, 32.0, 1.0),
        (12.0, 13.0),
        "snap off-grid values to the step"
    );
    assert_eq!(stepper_targets(13.0, 8.0, 32.0, 1.0), (12.0, 14.0));
    assert_eq!(
        stepper_targets(8.0, 8.0, 32.0, 1.0),
        (8.0, 9.0),
        "don't go below the lower bound"
    );
    assert_eq!(stepper_targets(32.0, 8.0, 32.0, 1.0), (31.0, 32.0));
    assert_eq!(stepper_targets(40.0, 0.0, 100.0, 10.0), (30.0, 50.0));
}
/// O45, H14: write everything picked up from Ghostty in one pass and report it. When nothing
/// was found or there is no config, report without writing. Never reads the real locations
/// (home / XDG); the test passes in the read result.
#[gpui::test]
fn ghostty_settings_are_imported_in_one_write(cx: &mut gpui::TestAppContext) {
    let path = std::env::temp_dir().join(format!(
        "mycoder-settings-ghostty-{}.json",
        std::process::id()
    ));
    std::fs::write(
        &path,
        r#"{ "onboarded": true, "terminal_cursor": "bar", "terminal_scrollback": 20000 }"#,
    )
    .expect("seed");
    cx.update(|cx| init(Some(path.clone()), None, cx));
    let (view, cx) = cx.add_window_view(|_window, cx| {
        let mut view = SettingsView::new(Theme::dark(), gpui::red(), cx);
        view.availability_pending = false;
        view
    });
    let notices = std::rc::Rc::new(std::cell::RefCell::new(Vec::<String>::new()));
    let record = notices.clone();
    let _subscription = cx.update(|_window, cx| {
        cx.subscribe(&view, move |_, event: &SettingsViewEvent, _| {
            if let SettingsViewEvent::Notice(message) = event {
                record.borrow_mut().push(message.to_string());
            }
        })
    });
    let scheme = std::env::temp_dir().join("mycoder-ghostty-theme");
    view.update(cx, |view, cx| {
        view.apply_ghostty_import(
            Some(settings_core::ghostty::GhosttyTerminal {
                font_family: Some("Iosevka".to_string()),
                font_size: Some(14.0),
                cursor: Some("block"),
                color_scheme: Some(scheme.clone()),
            }),
            cx,
        );
        let settings = get(cx);
        assert_eq!(settings.terminal_font_family, "Iosevka");
        assert_eq!(settings.terminal_font_size, 14.0);
        assert_eq!(
            settings.terminal_cursor, "block",
            "overwrites with imported values"
        );
        assert_eq!(settings.terminal_color_scheme, scheme.display().to_string());
        assert_eq!(
            settings.terminal_scrollback, 20000,
            "values not imported stay unchanged"
        );
    });
    view.update(cx, |view, cx| {
        view.apply_ghostty_import(Some(settings_core::ghostty::GhosttyTerminal::default()), cx);
        view.apply_ghostty_import(None, cx);
        assert_eq!(get(cx).terminal_font_family, "Iosevka", "writes nothing");
    });
    let items = [
        "settings.ghostty_item_font",
        "settings.ghostty_item_size",
        "settings.ghostty_item_cursor",
        "settings.ghostty_item_colors",
    ]
    .map(i18n::translate)
    .join("·");
    assert_eq!(
        *notices.borrow(),
        vec![
            i18n::t!("settings.ghostty_imported", "items" => items),
            i18n::t!("settings.ghostty_nothing"),
            i18n::t!("settings.ghostty_not_found"),
        ]
    );
    std::fs::remove_file(&path).ok();
}
