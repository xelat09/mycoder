use super::*;

/// The transcript reaches the accessibility tree as a labeled list of rows, one per
/// entry kind, and the row controls are buttons.
#[gpui::test]
fn transcript_rows_reach_the_accessibility_tree(cx: &mut gpui::TestAppContext) {
    let (panel, cx) = cx.add_window_view(|_window, cx| AgentPanel::new(Theme::dark(), cx));
    panel.update_in(cx, |panel, _window, cx| {
        if let Some(thread) = panel.threads.get_mut(0) {
            thread.entries.push(Entry::User("hello".into()));
            thread.entries.push(Entry::Agent("hi".into()));
        }
        panel.reset_transcript_list(true);
        cx.notify();
    });
    cx.simulate_accessibility_activation();
    cx.update(|window, cx| window.draw(cx).clear(cx));
    let json = cx
        .update(|window, _| window.debug_a11y_tree_json())
        .expect("a tree was captured");
    assert!(json.contains("\"role\": \"List\""), "{json}");
    assert!(json.contains("\"role\": \"ListItem\""), "{json}");
    assert!(json.contains("\"label\": \"You\""), "{json}");
    assert!(json.contains("\"label\": \"Assistant\""), "{json}");
    assert!(json.contains("\"role\": \"Button\""), "{json}");
}
