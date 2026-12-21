//! Keyboard access to the Settings surface: selection over the nav / page controls, activation,
//! scrolling and dismissal.

use super::*;
use crate::focus::FocusZone;
use std::cell::Cell;
use std::rc::Rc;

/// A SettingsView in a test window, focused and drawn once (stops are collected while rendering).
fn fixture<'a>(
    cx: &'a mut gpui::TestAppContext,
    label: &str,
) -> (
    PathBuf,
    Entity<SettingsView>,
    &'a mut gpui::VisualTestContext,
) {
    let path = std::env::temp_dir().join(format!(
        "mycoder-settings-keys-{label}-{}-{}.json",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::write(&path, "{}").expect("seed");
    cx.update(|cx| {
        init(Some(path.clone()), None, cx);
        // The Settings-context scroll bindings from the default keymap (Home / End are handled by
        // the selection model instead of scrolling).
        cx.bind_keys([
            gpui::KeyBinding::new("pageup", ui::ScrollPageUp, Some("Settings")),
            gpui::KeyBinding::new("pagedown", ui::ScrollPageDown, Some("Settings")),
            gpui::KeyBinding::new("ctrl-up", ui::ScrollLineUp, Some("Settings")),
            gpui::KeyBinding::new("ctrl-down", ui::ScrollLineDown, Some("Settings")),
            gpui::KeyBinding::new("home", ui::ScrollToTop, Some("Settings")),
            gpui::KeyBinding::new("end", ui::ScrollToBottom, Some("Settings")),
        ]);
    });
    let (view, cx) = cx.add_window_view(|_window, cx| {
        let mut view = SettingsView::new(Theme::dark(), gpui::red(), cx);
        // Don't probe a real CLI during render.
        view.availability_pending = false;
        view
    });
    cx.simulate_resize(gpui::size(px(900.), px(700.)));
    cx.update(|window, cx| {
        let handle = view.read(cx).focus_handle.clone();
        window.focus(&handle, cx);
        window.draw(cx).clear(cx);
    });
    (path, view, cx)
}

/// Draw again after changing the page (the view collects the new page's stops while rendering).
fn redraw(
    view: &Entity<SettingsView>,
    cx: &mut gpui::VisualTestContext,
    open: impl FnOnce(&mut SettingsView, &mut Context<SettingsView>),
) {
    view.update(cx, open);
    cx.update(|window, cx| window.draw(cx).clear(cx));
}

/// ↓ walks the page's controls and Space runs the selected one: the first stop of Preferences is
/// the "submit on enter" switch, the next is soft wrap. Home / End jump to the ends and
/// PageDown still scrolls the page (the keymap's scroll actions are kept).
#[gpui::test]
fn arrows_move_the_selection_and_space_activates(cx: &mut gpui::TestAppContext) {
    let (path, view, cx) = fixture(cx, "activate");
    redraw(&view, cx, |view, cx| {
        view.open_page(SettingsPage::Preferences, cx)
    });

    let submit = view.read_with(cx, |_, cx| get(cx).submit_on_enter);
    cx.simulate_keystrokes("space");
    assert_eq!(
        view.read_with(cx, |_, cx| get(cx).submit_on_enter),
        !submit,
        "Space flips the first switch"
    );

    cx.simulate_keystrokes("down");
    let soft_wrap = view.read_with(cx, |_, cx| get(cx).soft_wrap);
    cx.simulate_keystrokes("space");
    assert_eq!(
        view.read_with(cx, |_, cx| get(cx).soft_wrap),
        !soft_wrap,
        "↓ moves to the next switch"
    );
    assert_eq!(
        view.read_with(cx, |_, cx| get(cx).submit_on_enter),
        !submit,
        "the first switch is not flipped again"
    );

    // End / Home jump within the page's controls (they don't scroll the pane).
    cx.simulate_keystrokes("end home");
    let terminal_send = view.read_with(cx, |_, cx| get(cx).allow_terminal_send);
    cx.simulate_keystrokes("space");
    // Home is the first switch again, not the last one.
    assert_eq!(
        view.read_with(cx, |_, cx| get(cx).submit_on_enter),
        submit,
        "Home returns to the top (flips it back)"
    );
    assert_eq!(
        view.read_with(cx, |_, cx| get(cx).allow_terminal_send),
        terminal_send,
        "End did not leave the selection at the bottom"
    );

    // PageDown scrolls the pane (the Settings context keeps the scroll bindings).
    let offset = view.read_with(cx, |view, _| view.page_scroll.offset().y);
    cx.simulate_keystrokes("pagedown");
    assert!(
        view.read_with(cx, |view, _| view.page_scroll.offset().y) < offset,
        "PageDown scrolls the page (negative y)"
    );
    std::fs::remove_file(&path).ok();
}

/// The nav list is keyboard-operable: Tab (or ←) enters it, ↑↓ move, Enter opens the page, and
/// ← / → switch between the two zones.
#[gpui::test]
fn nav_selection_opens_a_page(cx: &mut gpui::TestAppContext) {
    let (path, view, cx) = fixture(cx, "nav");
    cx.simulate_keystrokes("tab home");
    assert_eq!(
        view.read_with(cx, |view, _| view.focus.zone()),
        FocusZone::Nav,
        "Tab moves into the nav"
    );
    cx.simulate_keystrokes("down enter");
    assert_eq!(
        view.read_with(cx, |view, _| view.page),
        SettingsPage::Connections,
        "↓ selects the second row and ⏎ opens it"
    );
    assert_eq!(
        view.read_with(cx, |view, _| view.focus.zone()),
        FocusZone::Page,
        "opening a page moves the selection back to the page"
    );
    cx.simulate_keystrokes("left");
    assert_eq!(
        view.read_with(cx, |view, _| view.focus.zone()),
        FocusZone::Nav
    );
    cx.simulate_keystrokes("right");
    assert_eq!(
        view.read_with(cx, |view, _| view.focus.zone()),
        FocusZone::Page
    );
    std::fs::remove_file(&path).ok();
}

/// Esc asks the shell to close Settings (the view can't hide itself), and it gives focus back to
/// whatever had it before Settings opened.
#[gpui::test]
fn escape_requests_close_and_returns_focus(cx: &mut gpui::TestAppContext) {
    let (path, view, cx) = fixture(cx, "escape");
    let origin = cx.update(|_window, cx| cx.focus_handle());
    view.update_in(cx, |view, window, cx| {
        // The workspace records this when it focuses Settings (focus_settings_view).
        view.remember_return_focus(Some(origin.clone()));
        window.focus(&view.focus_handle, cx);
    });
    let closed = Rc::new(Cell::new(false));
    let record = closed.clone();
    let _subscription = cx.update(|_window, cx| {
        cx.subscribe(&view, move |_, event: &SettingsViewEvent, _| {
            if matches!(event, SettingsViewEvent::Close) {
                record.set(true);
            }
        })
    });
    cx.simulate_keystrokes("escape");
    assert!(closed.get(), "Esc emits Close");
    assert!(
        cx.update(|window, _| origin.is_focused(window)),
        "Esc hands focus back to the origin"
    );
    std::fs::remove_file(&path).ok();
}

/// One switch in a settings list is reachable and flipped with keys only: on the MCP page with a
/// single server, its switch is the last stop (End), and Space runs the same toggle as a click.
#[gpui::test]
fn a_list_switch_is_flipped_with_keys(cx: &mut gpui::TestAppContext) {
    let (path, view, cx) = fixture(cx, "list-switch");
    view.update(cx, |view, _| {
        view.mcp_servers = vec![acp_client::mcp::McpServerConfig {
            name: "test-server".to_string(),
            source: acp_client::mcp::McpSource::Mycoder,
            enabled: false,
            transport: acp_client::mcp::McpTransport::Stdio {
                command: "true".to_string(),
                args: Vec::new(),
                env: Default::default(),
            },
        }];
        view.page = SettingsPage::Mcp;
    });
    cx.update(|window, cx| window.draw(cx).clear(cx));
    cx.simulate_keystrokes("end space");
    let written: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&path).expect("can read"))
            .expect("settings JSON");
    assert_eq!(
        written["mcp_servers"]["test-server"]["enabled"],
        serde_json::json!(true),
        "Space flips the server's switch"
    );
    std::fs::remove_file(&path).ok();
}

/// A theme-color picker is keyboard-operable: the token row opens it, the hex field is the next
/// stop, and typed digits + Enter save the override.
#[gpui::test]
fn a_theme_color_is_edited_with_keys(cx: &mut gpui::TestAppContext) {
    let (path, view, cx) = fixture(cx, "theme-picker");
    view.update(cx, |view, _| {
        view.page = SettingsPage::Appearance;
        view.theme_details_open = true;
    });
    cx.update(|window, cx| window.draw(cx).clear(cx));
    // The stops before the first token row: one per theme chip, "open settings.json", the
    // "change individual colors" toggle.
    let chips = view.read_with(cx, |view, _| view.themes.len());
    cx.simulate_keystrokes("home");
    for _ in 0..chips + 2 {
        cx.simulate_keystrokes("down");
    }
    cx.simulate_keystrokes("space");
    assert!(
        view.read_with(cx, |view, _| view.color_editor.is_some()),
        "the first token row opens its picker"
    );
    // Opening focuses the hex input; go back to the page and reach the hex stop next.
    cx.update(|window, cx| {
        let handle = view.read(cx).focus_handle.clone();
        window.focus(&handle, cx);
        window.draw(cx).clear(cx);
    });
    cx.simulate_keystrokes("down space");
    cx.simulate_keystrokes("1 2 3 4 5 6 enter");
    let written: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&path).expect("can read"))
            .expect("settings JSON");
    assert_eq!(
        written["theme_overrides"]["mycoder-dark"]["chat_user_bg"],
        serde_json::json!("#123456"),
        "the typed color is saved as the token's override"
    );
    std::fs::remove_file(&path).ok();
}

/// The settings switches reach the accessibility tree with a role and a name.
#[gpui::test]
fn a_list_switch_reaches_the_accessibility_tree(cx: &mut gpui::TestAppContext) {
    let (path, view, cx) = fixture(cx, "a11y-switch");
    view.update(cx, |view, _| {
        view.mcp_servers = vec![acp_client::mcp::McpServerConfig {
            name: "test-server".to_string(),
            source: acp_client::mcp::McpSource::Mycoder,
            enabled: true,
            transport: acp_client::mcp::McpTransport::Stdio {
                command: "true".to_string(),
                args: Vec::new(),
                env: Default::default(),
            },
        }];
        view.page = SettingsPage::Mcp;
    });
    cx.simulate_accessibility_activation();
    cx.update(|window, cx| window.draw(cx).clear(cx));
    let json = cx
        .update(|window, _| window.debug_a11y_tree_json())
        .expect("a tree was captured");
    assert!(json.contains("\"role\": \"Switch\""), "{json}");
    assert!(json.contains("\"label\": \"test-server\""), "{json}");
    std::fs::remove_file(&path).ok();
}
