//! Composer splitter drag (acceptance): the window-level handlers must pin a
//! taller input and keep following the pointer anywhere in the window.

use super::*;

/// The composer splitter pins a taller input when dragged, and keeps following
/// the pointer even far past the window edge (window-level handlers, no hover
/// needed — div listeners go silent outside their bounds).
#[gpui::test]
fn composer_splitter_drag_resizes_the_input(cx: &mut gpui::TestAppContext) {
    let settings_path = crate::tests::init_test_settings(cx, "composer_splitter");
    let (panel, cx) = cx.add_window_view(|_window, cx| AgentPanel::new(Theme::dark(), cx));
    cx.run_until_parked();
    let strip = cx
        .debug_bounds("composer-resize")
        .expect("The composer splitter is rendered");
    let start = strip.center();

    // Drag up 80px: the pinned height follows the pointer one to one.
    cx.simulate_mouse_down(start, MouseButton::Left, gpui::Modifiers::none());
    cx.run_until_parked();
    let top = gpui::point(start.x, start.y - gpui::px(80.));
    cx.simulate_mouse_move(top, MouseButton::Left, gpui::Modifiers::none());
    cx.run_until_parked();
    panel.update(cx, |panel, _| {
        assert_eq!(
            panel.composer_height, 166.,
            "Dragging the splitter 80px up pins the input at +80"
        );
    });

    // Still pressed, drag far above the window: the height keeps following (capped).
    cx.simulate_mouse_move(
        gpui::point(top.x, gpui::px(-500.)),
        MouseButton::Left,
        gpui::Modifiers::none(),
    );
    cx.run_until_parked();
    panel.update(cx, |panel, _| {
        assert_eq!(
            panel.composer_height, COMPOSER_INPUT_MAX,
            "A drag past the window edge keeps controlling the height"
        );
    });
    cx.simulate_mouse_up(top, MouseButton::Left, gpui::Modifiers::none());
    cx.run_until_parked();
    panel.update(cx, |panel, _| {
        assert!(!panel.resizing_composer, "The drag ends on mouse-up");
    });
    if let Err(error) = std::fs::remove_file(settings_path) {
        eprintln!("Could not remove temporary settings: {error}");
    }
}
