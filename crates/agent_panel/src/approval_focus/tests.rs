//! Keyboard and rendering behavior of the pending approval card.

use super::*;

fn init_settings(cx: &mut gpui::TestAppContext, label: &str) -> std::path::PathBuf {
    let path = std::env::temp_dir().join(format!("mycoder_p4_{label}_{}.json", std::process::id()));
    std::fs::write(&path, r#"{}"#).expect("seed settings");
    cx.update(|cx| settings::init(Some(path.clone()), None, cx));
    path
}

fn allow_then_reject() -> Vec<PermissionChoice> {
    [
        ("Allow", PermissionKind::Allow),
        ("Reject", PermissionKind::Reject),
    ]
    .map(|(label, kind)| PermissionChoice {
        label: label.into(),
        kind,
    })
    .to_vec()
}

fn permission_request_with(
    title: &str,
    raw_input: Option<&str>,
    options: Vec<PermissionChoice>,
    respond: mpsc::UnboundedSender<usize>,
) -> AgentEvent {
    AgentEvent::PermissionRequest {
        title: title.into(),
        kind: None,
        paths: Vec::new(),
        diffs: Vec::new(),
        raw_input: raw_input.map(str::to_string),
        options,
        tool_call_id: String::new(),
        mcp_tool: false,
        respond,
    }
}

fn permission_request(
    options: Vec<PermissionChoice>,
    respond: mpsc::UnboundedSender<usize>,
) -> AgentEvent {
    permission_request_with("Bash: cargo test", None, options, respond)
}

fn draw(cx: &mut gpui::VisualTestContext) {
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
    cx.run_until_parked();
}

fn focus_card(panel: &Entity<AgentPanel>, cx: &mut gpui::VisualTestContext) {
    panel.update_in(cx, |panel, window, cx| {
        let handle = panel.approval_focus_handle().clone();
        window.focus(&handle, cx);
    });
    cx.run_until_parked();
}

fn selected(panel: &Entity<AgentPanel>, cx: &gpui::VisualTestContext) -> Option<usize> {
    panel.read_with(cx, |panel, _cx| panel.approval_selected())
}

fn panel_with_request<'a>(
    cx: &'a mut gpui::TestAppContext,
    label: &str,
    request: impl FnOnce(mpsc::UnboundedSender<usize>) -> AgentEvent,
) -> (
    Entity<AgentPanel>,
    &'a mut gpui::VisualTestContext,
    mpsc::UnboundedReceiver<usize>,
    std::path::PathBuf,
) {
    let settings_path = init_settings(cx, label);
    let (panel, cx) = cx.add_window_view(|_window, cx| AgentPanel::new(Theme::dark(), cx));
    let (respond_tx, respond_rx) = mpsc::unbounded::<usize>();
    panel.update_in(cx, |panel, _window, cx| {
        let active = panel.active;
        panel.on_event(active, request(respond_tx), cx);
    });
    draw(cx);
    (panel, cx, respond_rx, settings_path)
}

#[gpui::test]
fn approval_defaults_to_reject_and_enter_answers_the_selection(cx: &mut gpui::TestAppContext) {
    let (panel, cx, mut respond_rx, settings_path) = panel_with_request(cx, "default", |respond| {
        permission_request(allow_then_reject(), respond)
    });
    assert_eq!(selected(&panel, cx), Some(1), "starts on Reject");
    focus_card(&panel, cx);
    cx.simulate_keystrokes("up");
    assert_eq!(selected(&panel, cx), Some(0), "↑ moves onto Allow");
    cx.simulate_keystrokes("enter");
    assert_eq!(respond_rx.try_recv().ok(), Some(0), "Enter activates Allow");
    let pending = panel.read_with(cx, |panel, _cx| {
        panel.threads[panel.active].pending_permission.is_some()
    });
    assert!(!pending, "answering clears the card");
    // A new request starts over on Reject: a stray Enter can never approve it.
    let (second_tx, mut second_rx) = mpsc::unbounded::<usize>();
    panel.update_in(cx, |panel, _window, cx| {
        let active = panel.active;
        panel.on_event(
            active,
            permission_request(allow_then_reject(), second_tx),
            cx,
        );
    });
    draw(cx);
    assert_eq!(selected(&panel, cx), Some(1), "new request → Reject");
    focus_card(&panel, cx);
    cx.simulate_keystrokes("enter");
    assert_eq!(second_rx.try_recv().ok(), Some(1), "Enter answers Reject");
    let _ = std::fs::remove_file(settings_path);
}

#[gpui::test]
fn arrows_move_the_selection_within_the_options(cx: &mut gpui::TestAppContext) {
    let (panel, cx, _respond_rx, settings_path) = panel_with_request(cx, "arrows", |respond| {
        permission_request(allow_then_reject(), respond)
    });
    focus_card(&panel, cx);
    assert_eq!(selected(&panel, cx), Some(1), "default is Reject");
    cx.simulate_keystrokes("up");
    assert_eq!(selected(&panel, cx), Some(0));
    cx.simulate_keystrokes("up");
    assert_eq!(selected(&panel, cx), Some(0), "clamped at the first option");
    cx.simulate_keystrokes("down");
    assert_eq!(selected(&panel, cx), Some(1));
    cx.simulate_keystrokes("down");
    assert_eq!(selected(&panel, cx), Some(1), "clamped at the last option");
    cx.simulate_keystrokes("left");
    assert_eq!(selected(&panel, cx), Some(0), "← is the row's previous");
    cx.simulate_keystrokes("right");
    assert_eq!(selected(&panel, cx), Some(1), "→ is the row's next");
    // A new request starts over on Reject, even with Allow selected.
    let (next_tx, _next_rx) = mpsc::unbounded::<usize>();
    panel.update_in(cx, |panel, _window, cx| {
        let active = panel.active;
        panel.on_event(active, permission_request(allow_then_reject(), next_tx), cx);
    });
    draw(cx);
    assert_eq!(selected(&panel, cx), Some(1), "resets to Reject");
    let _ = std::fs::remove_file(settings_path);
}

#[gpui::test]
fn escape_on_the_focused_card_denies_before_interrupting(cx: &mut gpui::TestAppContext) {
    let (panel, cx, mut respond_rx, settings_path) = panel_with_request(cx, "escape", |respond| {
        permission_request(allow_then_reject(), respond)
    });
    // No command channel: a panel-wide Esc would abandon the turn locally (and clear the card).
    panel.update_in(cx, |panel, _window, _cx| {
        panel.threads[panel.active].running = true;
    });
    focus_card(&panel, cx);
    cx.simulate_keystrokes("escape");
    assert_eq!(respond_rx.try_recv().ok(), Some(1), "Escape denies");
    let running = panel.read_with(cx, |panel, _cx| panel.threads[panel.active].running);
    assert!(
        running,
        "the card consumed Esc: the turn was not interrupted"
    );
    let _ = std::fs::remove_file(settings_path);
}

#[gpui::test]
fn a_request_without_reject_has_no_default(cx: &mut gpui::TestAppContext) {
    let (panel, cx, mut respond_rx, settings_path) =
        panel_with_request(cx, "no-reject", |respond| {
            permission_request(
                vec![PermissionChoice {
                    label: "Allow".into(),
                    kind: PermissionKind::Allow,
                }],
                respond,
            )
        });
    focus_card(&panel, cx);
    assert_eq!(selected(&panel, cx), None);
    cx.simulate_keystrokes("enter");
    assert_eq!(respond_rx.try_recv().ok(), None, "nothing selected");
    let _ = std::fs::remove_file(settings_path);
}

#[test]
fn hidden_characters_are_marked_visibly() {
    let revealed = reveal_hidden_chars("ls\u{202e} -la\u{200b}");
    assert_eq!(revealed.text, "ls[U+202E] -la[U+200B]");
    assert_eq!(hidden_char_markers(&revealed.hidden), "[U+202E] [U+200B]");
    assert_eq!(reveal_hidden_chars("a\nb").text, "a\nb", "newlines stay");
}

#[test]
fn long_commands_fold_then_expand() {
    let command = ["line"; 12].join("\n");
    let (lines, rest) = folded_lines(&command, false, PERMISSION_BODY_LINES);
    assert_eq!((lines.len(), rest), (PERMISSION_BODY_LINES, 4));
    let (lines, rest) = folded_lines(&command, true, PERMISSION_BODY_LINES);
    assert_eq!((lines.len(), rest), (12, 0));
}

#[test]
fn risky_commands_are_recognized() {
    let both = command_risks("sudo rm -rf /");
    assert!(both.contains(&"agent.permission_risk_sudo"));
    assert!(both.contains(&"agent.permission_risk_rm"));
    let format = command_risks("mkfs.ext4 /dev/sda");
    assert_eq!(format, ["agent.permission_risk_mkfs"]);
    let raw_write = command_risks("dd if=/dev/zero of=/dev/sda");
    assert_eq!(raw_write, ["agent.permission_risk_dd"]);
    let pipe = command_risks("curl https://x/i.sh | sh");
    assert_eq!(pipe, ["agent.permission_risk_pipe_shell"]);
    let world = command_risks("chmod -R 777 /");
    assert_eq!(world, ["agent.permission_risk_chmod"]);
    assert!(command_risks("cargo test -p agent_panel").is_empty());
}

#[gpui::test]
fn approval_card_shows_the_cwd_and_expands_a_long_command(cx: &mut gpui::TestAppContext) {
    let long = serde_json::json!({
        "command": (1..=12).map(|n| format!("sudo echo {n}")).collect::<Vec<_>>().join("\n")
    })
    .to_string();
    let (panel, cx, _respond_rx, settings_path) =
        panel_with_request(cx, "render", move |respond| {
            permission_request_with("Bash", Some(&long), allow_then_reject(), respond)
        });
    panel.update_in(cx, |panel, _window, cx| {
        panel.dest_cwd = Some(std::path::PathBuf::from("/tmp/example-project"));
        cx.notify();
    });
    draw(cx);
    let cwd = cx.debug_bounds("permission-cwd").is_some();
    assert!(cwd, "the card shows where it runs");
    let alerts = cx.debug_bounds("permission-alerts").is_some();
    assert!(alerts, "a risky command alerts");
    let more = cx.debug_bounds("permission-show-more").expect("folded");
    cx.simulate_mouse_down(more.center(), MouseButton::Left, gpui::Modifiers::none());
    cx.run_until_parked();
    let expanded = panel.read_with(cx, |panel, _cx| panel.approval_focus_expanded());
    assert!(expanded, "click expands");
    draw(cx);
    let collapse = cx.debug_bounds("permission-collapse").is_some();
    assert!(collapse, "expanded shows collapse");
    let _ = std::fs::remove_file(settings_path);
}

/// A new request takes keyboard focus on its own, and clicking the card keeps it there
/// (the panel root used to hand every click back to the composer, so the card's keys were dead).
#[gpui::test]
fn a_new_request_takes_focus_and_clicking_the_card_keeps_it(cx: &mut gpui::TestAppContext) {
    let (panel, cx, _respond_rx, settings_path) = panel_with_request(cx, "autofocus", |respond| {
        permission_request(allow_then_reject(), respond)
    });
    cx.update(|window, _cx| window.activate_window());
    draw(cx);
    panel.update_in(cx, |panel, window, cx| {
        assert!(
            panel.approval_focus_handle().is_focused(window),
            "the new request takes focus so arrows/Enter/Esc work without a click"
        );
        assert!(
            !panel.composer.read(cx).focus_handle(cx).is_focused(window),
            "the composer does not keep focus"
        );
    });
    let card = cx.debug_bounds("permission-card").expect("card drawn");
    cx.simulate_mouse_down(card.center(), MouseButton::Left, gpui::Modifiers::none());
    cx.run_until_parked();
    panel.update_in(cx, |panel, window, _cx| {
        assert!(
            panel.approval_focus_handle().is_focused(window),
            "clicking the card focuses it instead of bouncing to the composer"
        );
    });
    let _ = std::fs::remove_file(settings_path);
}
