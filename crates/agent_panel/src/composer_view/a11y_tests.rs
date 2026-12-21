use super::*;

/// The composer's controls reach the accessibility tree: the prompt input, the send
/// button, the Enter-behavior toggle and the selector pill (with its menu when open).
#[gpui::test]
fn composer_controls_reach_the_accessibility_tree(cx: &mut gpui::TestAppContext) {
    let (panel, cx) = cx.add_window_view(|_window, cx| AgentPanel::new(Theme::dark(), cx));
    panel.update_in(cx, |panel, _window, cx| {
        panel.open_menu = Some(Selector::Agent);
        cx.notify();
    });
    cx.simulate_accessibility_activation();
    cx.update(|window, cx| window.draw(cx).clear(cx));
    let json = cx
        .update(|window, _| window.debug_a11y_tree_json())
        .expect("a tree was captured");
    assert!(json.contains("\"role\": \"MultilineTextInput\""), "{json}");
    assert!(json.contains("\"label\": \"Input\""), "{json}");
    assert!(json.contains("\"label\": \"Send"), "{json}");
    assert!(json.contains("\"role\": \"Menu\""), "{json}");
    assert!(json.contains("\"role\": \"MenuItem\""), "{json}");
    // No agent has connected in this test window, so the pill says it is awaiting one.
    assert!(
        json.contains(&format!(
            "\"label\": \"{}\"",
            i18n::t!("agent.pill_awaiting_agent")
        )),
        "{json}"
    );
}
