use super::*;
use gpui::{point, size, Modifiers};
use theme_core::Theme;

/// Create a settings view with the ChatStepBg picker open on the Appearance page (user settings use a temp file).
fn open_picker<'a>(
    cx: &'a mut gpui::TestAppContext,
    root: &std::path::Path,
) -> (
    gpui::Entity<SettingsView>,
    &'a mut gpui::VisualTestContext,
    std::path::PathBuf,
) {
    std::fs::remove_dir_all(root).ok();
    std::fs::create_dir_all(root).expect("can create");
    let user = root.join("settings.json");
    std::fs::write(&user, r#"{ "onboarded": true }"#).expect("can write");
    cx.update(|cx| crate::init(Some(user.clone()), None, cx));
    let (view, cx) = cx.add_window_view(|_window, cx| {
        let mut view = SettingsView::new(Theme::dark(), gpui::red(), cx);
        view.availability_pending = false;
        view.page = crate::SettingsPage::Appearance;
        view.theme_details_open = true;
        view
    });
    cx.simulate_resize(size(px(1400.), px(4000.)));
    view.update_in(cx, |view, window, cx| {
        view.toggle_color_editor(ThemeToken::ChatStepBg, window, cx)
    });
    cx.run_until_parked();
    (view, cx, user)
}

fn temp_root(name: &str) -> std::path::PathBuf {
    std::env::temp_dir().join(format!(
        "mycoder-theme-colors-{name}-{}",
        std::process::id()
    ))
}

fn written_override(user: &std::path::Path) -> Option<String> {
    let written: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(user).expect("can read")).expect("JSON");
    written["theme_overrides"]["mycoder-dark"]["chat_step_bg"]
        .as_str()
        .map(str::to_string)
}

#[gpui::test]
fn dragging_in_the_square_moves_the_marker_and_saves_on_release(cx: &mut gpui::TestAppContext) {
    let root = temp_root("square");
    let (view, cx, user) = open_picker(cx, &root);
    let bounds = view
        .read_with(cx, |view, _| {
            view.color_editor
                .as_ref()
                .and_then(|editor| editor.square_bounds.get())
        })
        .expect("the square is drawn");
    let start = bounds.origin + point(px(10.), px(10.));
    let end = bounds.origin + point(bounds.size.width - px(10.), bounds.size.height - px(10.));
    cx.simulate_mouse_down(start, MouseButton::Left, Modifiers::none());
    cx.simulate_mouse_move(end, MouseButton::Left, Modifiers::none());
    let (saturation, value) = view.read_with(cx, |view, _| {
        let editor = view.color_editor.as_ref().expect("open");
        (editor.saturation, editor.value)
    });
    assert!(
        saturation > 0.9,
        "dragging right increases saturation: {saturation}"
    );
    assert!(value < 0.1, "dragging down decreases value: {value}");
    assert_eq!(written_override(&user), None, "don't save during drag");
    cx.simulate_mouse_up(end, MouseButton::Left, Modifiers::none());
    cx.run_until_parked();
    assert!(written_override(&user).is_some(), "save on release");
    std::fs::remove_dir_all(&root).ok();
}

#[gpui::test]
fn dragging_the_hue_bar_changes_the_hue(cx: &mut gpui::TestAppContext) {
    let root = temp_root("hue");
    let (view, cx, user) = open_picker(cx, &root);
    let bounds = view
        .read_with(cx, |view, _| {
            view.color_editor
                .as_ref()
                .and_then(|editor| editor.hue_bounds.get())
        })
        .expect("the hue bar is drawn");
    let middle_y = bounds.size.height / 2.;
    cx.simulate_mouse_down(
        bounds.origin + point(px(2.), middle_y),
        MouseButton::Left,
        Modifiers::none(),
    );
    cx.simulate_mouse_move(
        bounds.origin + point(bounds.size.width / 2., middle_y),
        MouseButton::Left,
        Modifiers::none(),
    );
    let hue = view.read_with(cx, |view, _| view.color_editor.as_ref().expect("open").hue);
    assert!(
        (hue - 0.5).abs() < 0.05,
        "dragging to the middle gives half hue: {hue}"
    );
    cx.simulate_mouse_up(
        bounds.origin + point(bounds.size.width / 2., middle_y),
        MouseButton::Left,
        Modifiers::none(),
    );
    cx.run_until_parked();
    assert!(written_override(&user).is_some(), "save on release");
    std::fs::remove_dir_all(&root).ok();
}

#[gpui::test]
fn typing_a_hex_replaces_the_shown_color_and_saves_on_enter(cx: &mut gpui::TestAppContext) {
    let root = temp_root("typing");
    let (view, cx, user) = open_picker(cx, &root);
    cx.simulate_keystrokes("1 2 3 4 5 6 enter");
    assert_eq!(written_override(&user).as_deref(), Some("#123456"));
    // Typing the theme default color removes the override.
    let default = view.read_with(cx, |view, _| {
        theme_core::hex_string(view.color_editor.as_ref().expect("open").default)
    });
    let digits: Vec<String> = default
        .trim_start_matches('#')
        .chars()
        .map(|character| character.to_string())
        .collect();
    cx.simulate_keystrokes(&format!("{} enter", digits.join(" ")));
    assert_eq!(written_override(&user), None);
    std::fs::remove_dir_all(&root).ok();
}

#[test]
fn hsv_round_trips_through_hsla() {
    for hex in [
        0x0f1a24_u32,
        0x1c1a14,
        0xff5252,
        0xffffff,
        0x000000,
        0x7d9bd8,
    ] {
        let color = theme_core::color_from_hex(hex);
        let (hue, saturation, value) = hsv_from_color(color);
        let back = color_from_hsv(hue, saturation, value);
        assert_eq!(theme_core::hex_from_color(back), hex, "{hex:06x}");
    }
}

#[test]
fn hsv_corners_are_white_black_and_pure_hue() {
    assert_eq!(
        theme_core::hex_from_color(color_from_hsv(0.3, 0., 1.)),
        0xffffff
    );
    assert_eq!(
        theme_core::hex_from_color(color_from_hsv(0.3, 1., 0.)),
        0x000000
    );
    assert_eq!(
        theme_core::hex_from_color(color_from_hsv(0., 1., 1.)),
        0xff0000
    );
}

#[test]
fn every_token_belongs_to_a_shown_group() {
    for token in ThemeToken::ALL {
        assert!(GROUPS.contains(&token_group(token)), "{token:?}");
    }
}

/// Collect "theme selected" events from the settings view (stands in for Workspace).
fn selected_themes(
    view: &gpui::Entity<SettingsView>,
    cx: &mut gpui::VisualTestContext,
) -> Rc<std::cell::RefCell<Vec<ThemeSource>>> {
    let selected = Rc::new(std::cell::RefCell::new(Vec::new()));
    let sink = selected.clone();
    cx.update(|_window, cx| {
        cx.subscribe(view, move |_view, event: &SettingsViewEvent, _cx| {
            if let SettingsViewEvent::SelectTheme(source) = event {
                sink.borrow_mut().push(source.clone());
            }
        })
        .detach();
    });
    selected
}

fn type_theme_name(
    view: &gpui::Entity<SettingsView>,
    cx: &mut gpui::VisualTestContext,
    name: &str,
) {
    view.update(cx, |view, cx| {
        let form = view.theme_save.as_ref().expect("the name input is open");
        form.name
            .update(cx, |input, cx| input.set_plain_text(name, cx));
    });
}

/// Export the overridden colors as a user theme, remove the original theme's overrides, and select the new theme.
#[gpui::test]
fn save_as_writes_the_colors_and_moves_the_overrides(cx: &mut gpui::TestAppContext) {
    let root = temp_root("save-as");
    let (view, cx, user) = open_picker(cx, &root);
    let selected = selected_themes(&view, cx);
    cx.update(|_window, cx| {
        set_theme_override(cx, "mycoder-dark", "bg1", Some("#101010")).expect("saved");
    });
    view.update_in(cx, |view, window, cx| {
        let mut theme = Theme::dark();
        ThemeToken::Bg1.set(&mut theme, theme_core::color_from_hex(0x101010));
        view.set_visuals(theme, Theme::dark(), gpui::red());
        view.toggle_theme_save(window, cx);
        let form = view.theme_save.as_ref().expect("open");
        assert!(
            form.name.read(cx).plain_text().contains("mycoder Dark"),
            "starts with the original theme's name"
        );
    });
    type_theme_name(&view, cx, "Night Sea");
    view.update(cx, |view, cx| view.save_theme_as(cx));
    cx.run_until_parked();

    let path = root.join("themes").join("Night Sea.json");
    let saved = Theme::load(&ThemeSource::User(path.clone())).expect("written");
    assert_eq!(saved.name.as_ref(), "Night Sea");
    assert_eq!(saved.bg1, theme_core::color_from_hex(0x101010));
    let written: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&user).expect("can read")).expect("JSON");
    assert!(
        written.get("theme_overrides").is_none(),
        "the original theme's overrides are removed"
    );
    assert_eq!(*selected.borrow(), vec![ThemeSource::User(path)]);
    view.read_with(cx, |view, _| {
        assert!(view.theme_save.is_none(), "closes after saving");
        assert!(view
            .themes
            .iter()
            .any(|(display, _)| display.as_ref() == "Night Sea"));
    });
    std::fs::remove_dir_all(&root).ok();
}

/// Don't save with a name that duplicates another theme or is empty (show a reason and keep the input open).
#[gpui::test]
fn save_as_refuses_taken_and_empty_names(cx: &mut gpui::TestAppContext) {
    let root = temp_root("save-taken");
    let (view, cx, _user) = open_picker(cx, &root);
    let selected = selected_themes(&view, cx);
    view.update_in(cx, |view, window, cx| view.toggle_theme_save(window, cx));
    for name in ["solarized dark", "  "] {
        type_theme_name(&view, cx, name);
        view.update(cx, |view, cx| view.save_theme_as(cx));
        view.read_with(cx, |view, _| {
            let form = view.theme_save.as_ref().expect("still open");
            assert!(form.error.is_some(), "{name:?} shows a reason");
        });
    }
    assert!(!root.join("themes").exists(), "write nothing");
    assert!(selected.borrow().is_empty());
    std::fs::remove_dir_all(&root).ok();
}

/// When using one of your own themes, saving under the same name rewrites that file (no new file).
#[gpui::test]
fn save_as_with_the_same_name_rewrites_my_theme(cx: &mut gpui::TestAppContext) {
    let root = temp_root("save-rewrite");
    // open_picker recreates root, so place the theme afterwards.
    let (view, cx, _user) = open_picker(cx, &root);
    let themes = root.join("themes");
    std::fs::create_dir_all(&themes).expect("can create");
    let path = themes.join("mine.json");
    std::fs::write(&path, r##"{ "name": "Mine", "bg0": "#000000" }"##).expect("can write");
    view.update_in(cx, |view, window, cx| {
        view.refresh_lists(cx);
        let base = Theme::load(&ThemeSource::User(path.clone())).expect("can read");
        let mut theme = base.clone();
        ThemeToken::Bg0.set(&mut theme, theme_core::color_from_hex(0x222222));
        view.set_visuals(theme, base, gpui::red());
        view.toggle_theme_save(window, cx);
        let form = view.theme_save.as_ref().expect("open");
        assert_eq!(
            form.name.read(cx).plain_text(),
            "Mine",
            "starts with the user theme's name"
        );
    });
    view.update(cx, |view, cx| view.save_theme_as(cx));
    let saved = Theme::load(&ThemeSource::User(path)).expect("can read");
    assert_eq!(saved.bg0, theme_core::color_from_hex(0x222222));
    assert_eq!(std::fs::read_dir(&themes).expect("can read").count(), 1);
    std::fs::remove_dir_all(&root).ok();
}
