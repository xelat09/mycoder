//! Behavior of the inline question turn: focus, typing, keyboard walk, submission,
//! recording and lifecycle. Driven through the rendered panel (real mouse/key events),
//! never by reaching into the card's internals.

use super::*;

fn init_settings(cx: &mut gpui::TestAppContext, label: &str) -> PathBuf {
    let path = std::env::temp_dir().join(format!(
        "mycoder_question_{label}_{}_{}.json",
        std::process::id(),
        now_unix_ms()
    ));
    std::fs::write(&path, r#"{}"#).unwrap();
    cx.update(|cx| settings::init(Some(path.clone()), None, cx));
    path
}

fn draw(cx: &mut gpui::VisualTestContext) {
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
    cx.run_until_parked();
}

fn choice(value: &str) -> acp_client::ElicitationChoice {
    acp_client::ElicitationChoice {
        value: value.to_string(),
        title: value.to_string(),
        description: None,
    }
}

fn single_question(name: &str, options: &[&str], custom: Option<&str>) -> ElicitationField {
    ElicitationField {
        name: name.to_string(),
        label: name.to_string(),
        options: options.iter().map(|option| choice(option)).collect(),
        multi: false,
        custom_answer: custom.map(str::to_string),
    }
}

/// Deliver a real ElicitationRequest to the active thread and draw it.
fn ask(
    panel: &Entity<AgentPanel>,
    cx: &mut gpui::VisualTestContext,
    fields: Vec<ElicitationField>,
) -> mpsc::UnboundedReceiver<Option<Vec<(String, Vec<String>)>>> {
    let (respond, answers) = mpsc::unbounded();
    panel.update_in(cx, |panel, _window, cx| {
        let active = panel.active;
        panel.on_event(
            active,
            AgentEvent::ElicitationRequest {
                message: "What should we do?".to_string(),
                fields,
                respond,
            },
            cx,
        );
    });
    draw(cx);
    answers
}

/// Click the Other input of `field`, then type into it.
#[gpui::test]
fn clicking_the_other_field_keeps_focus_and_takes_typed_text(cx: &mut gpui::TestAppContext) {
    let settings_path = init_settings(cx, "other_focus");
    let (panel, cx) = cx.add_window_view(|_window, cx| AgentPanel::new(Theme::dark(), cx));
    cx.update(|window, _cx| window.activate_window());
    let _answers = ask(
        &panel,
        cx,
        vec![single_question(
            "question_0",
            &["A", "B"],
            Some("question_0_custom"),
        )],
    );
    let input = cx
        .debug_bounds("question-input-question_0")
        .expect("Other input is drawn");
    assert!(
        input.size.height >= px(28.),
        "the Other field keeps a usable height, got {}",
        input.size.height
    );
    cx.simulate_mouse_down(input.center(), MouseButton::Left, gpui::Modifiers::none());
    cx.run_until_parked();
    panel.update_in(cx, |panel, window, cx| {
        let pending = panel.threads[panel.active]
            .pending_elicitation
            .as_ref()
            .expect("still pending");
        let input = pending
            .custom_inputs
            .get("question_0")
            .expect("input exists");
        assert!(
            input.read(cx).focus_handle(cx).is_focused(window),
            "clicking the Other field gives it focus"
        );
        assert!(
            !panel.composer.read(cx).focus_handle(cx).is_focused(window),
            "the panel root must not hand focus back to the composer"
        );
    });
    cx.simulate_input("ropey");
    cx.run_until_parked();
    panel.update_in(cx, |panel, _window, _cx| {
        let pending = panel.threads[panel.active]
            .pending_elicitation
            .as_ref()
            .expect("still pending");
        assert_eq!(
            pending.custom_text("question_0"),
            "ropey",
            "typed text lands in the field"
        );
        assert!(
            pending.answers().is_some(),
            "a written answer counts as answered"
        );
    });
    let _ = std::fs::remove_file(settings_path);
}

/// Single-select question with one field: pressing an option answers and submits it,
/// and the transcript keeps the question with its answer.
#[gpui::test]
fn choosing_the_only_option_submits_and_records_the_question(cx: &mut gpui::TestAppContext) {
    let settings_path = init_settings(cx, "submit_record");
    let (panel, cx) = cx.add_window_view(|_window, cx| AgentPanel::new(Theme::dark(), cx));
    cx.update(|window, _cx| window.activate_window());
    let mut answers = ask(
        &panel,
        cx,
        vec![single_question("question_0", &["A", "B"], None)],
    );
    let option = cx
        .debug_bounds("question-option-question_0-A")
        .expect("option drawn");
    cx.simulate_mouse_down(option.center(), MouseButton::Left, gpui::Modifiers::none());
    cx.run_until_parked();
    assert_eq!(
        answers.try_recv().ok().flatten(),
        Some(vec![("question_0".to_string(), vec!["A".to_string()])]),
        "the choice is sent to the agent"
    );
    panel.update_in(cx, |panel, _window, _cx| {
        assert!(
            panel.threads[panel.active].pending_elicitation.is_none(),
            "answering clears the live card"
        );
        match panel.threads[panel.active].entries.last() {
            Some(Entry::Question(record)) => {
                assert_eq!(record.outcome, Some(QuestionOutcome::Answered));
                assert_eq!(record.answer, vec![SharedString::from("A")]);
            }
            _ => panic!("the question stays as a transcript record"),
        }
    });
    draw(cx);
    assert!(
        cx.debug_bounds("question-record").is_some(),
        "the answered question renders as a record"
    );
    let _ = std::fs::remove_file(settings_path);
}

/// Multi-select toggles per press and only Submit finalizes it.
#[gpui::test]
fn multi_select_toggles_and_submits_from_the_button(cx: &mut gpui::TestAppContext) {
    let settings_path = init_settings(cx, "multi_submit");
    let (panel, cx) = cx.add_window_view(|_window, cx| AgentPanel::new(Theme::dark(), cx));
    cx.update(|window, _cx| window.activate_window());
    let mut answers = ask(
        &panel,
        cx,
        vec![ElicitationField {
            name: "question_0".into(),
            label: "Features".into(),
            options: vec![choice("Search"), choice("Git"), choice("LSP")],
            multi: true,
            custom_answer: None,
        }],
    );
    for option in [
        "question-option-question_0-Search",
        "question-option-question_0-LSP",
    ] {
        let bounds = cx.debug_bounds(option).expect("option drawn");
        cx.simulate_mouse_down(bounds.center(), MouseButton::Left, gpui::Modifiers::none());
        cx.run_until_parked();
    }
    assert!(
        answers.try_recv().is_err(),
        "selecting does not send a multi-select answer"
    );
    let submit = cx.debug_bounds("question-submit").expect("submit drawn");
    cx.simulate_mouse_down(submit.center(), MouseButton::Left, gpui::Modifiers::none());
    cx.run_until_parked();
    assert_eq!(
        answers.try_recv().ok().flatten(),
        Some(vec![(
            "question_0".to_string(),
            vec!["Search".to_string(), "LSP".to_string()]
        )]),
        "both picks are returned in press order"
    );
    let _ = std::fs::remove_file(settings_path);
}

/// Two questions: picking one and typing the other completes the answers (both are returned on Submit).
#[gpui::test]
fn a_pick_on_one_field_and_a_note_on_the_other_complete_the_answers(cx: &mut gpui::TestAppContext) {
    let settings_path = init_settings(cx, "two_fields");
    let (panel, cx) = cx.add_window_view(|_window, cx| AgentPanel::new(Theme::dark(), cx));
    cx.update(|window, _cx| window.activate_window());
    let mut answers = ask(
        &panel,
        cx,
        vec![
            single_question("question_0", &["A", "B"], Some("question_0_custom")),
            single_question("question_1", &["X", "Y"], Some("question_1_custom")),
        ],
    );
    let pick = cx
        .debug_bounds("question-option-question_0-A")
        .expect("first field's option drawn");
    cx.simulate_mouse_down(pick.center(), MouseButton::Left, gpui::Modifiers::none());
    cx.run_until_parked();
    assert!(
        answers.try_recv().is_err(),
        "the second field is unanswered, so nothing is sent"
    );
    let input = cx
        .debug_bounds("question-input-question_1")
        .expect("second field's Other input drawn");
    cx.simulate_mouse_down(input.center(), MouseButton::Left, gpui::Modifiers::none());
    cx.run_until_parked();
    cx.simulate_input("I want Z");
    let submit = cx.debug_bounds("question-submit").expect("submit drawn");
    cx.simulate_mouse_down(submit.center(), MouseButton::Left, gpui::Modifiers::none());
    cx.run_until_parked();
    assert_eq!(
        answers.try_recv().ok().flatten(),
        Some(vec![
            ("question_0".to_string(), vec!["A".to_string()]),
            (
                "question_1_custom".to_string(),
                vec!["I want Z".to_string()]
            ),
        ]),
        "the pick and the written answer are both returned"
    );
    let _ = std::fs::remove_file(settings_path);
}

/// Escape while typing returns to the card (text kept) and does not interrupt the turn;
/// a second Escape declines the question.
#[gpui::test]
fn escape_from_the_input_returns_to_the_card_before_declining(cx: &mut gpui::TestAppContext) {
    let settings_path = init_settings(cx, "escape");
    let (panel, cx) = cx.add_window_view(|_window, cx| AgentPanel::new(Theme::dark(), cx));
    cx.update(|window, _cx| window.activate_window());
    let mut answers = ask(
        &panel,
        cx,
        vec![single_question(
            "question_0",
            &["A", "B"],
            Some("question_0_custom"),
        )],
    );
    panel.update_in(cx, |panel, _window, _cx| {
        panel.threads[panel.active].running = true;
    });
    let input = cx
        .debug_bounds("question-input-question_0")
        .expect("input drawn");
    cx.simulate_mouse_down(input.center(), MouseButton::Left, gpui::Modifiers::none());
    cx.run_until_parked();
    cx.simulate_input("keep me");
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    panel.update_in(cx, |panel, window, _cx| {
        let pending = panel.threads[panel.active]
            .pending_elicitation
            .as_ref()
            .expect("first Escape does not decline");
        assert_eq!(pending.custom_text("question_0"), "keep me");
        assert!(
            pending.focus.handle.is_focused(window),
            "focus returns to the card"
        );
        assert!(
            panel.threads[panel.active].running,
            "the turn keeps running"
        );
    });
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    panel.update_in(cx, |panel, _window, _cx| {
        assert!(panel.threads[panel.active].pending_elicitation.is_none());
    });
    assert_eq!(
        answers.try_recv().ok(),
        Some(None),
        "a decline is sent as no answer"
    );
    let _ = std::fs::remove_file(settings_path);
}

/// Keyboard walk on the card: an arrow picks the first stop, Enter chooses it.
#[gpui::test]
fn arrows_walk_the_card_and_enter_chooses(cx: &mut gpui::TestAppContext) {
    let settings_path = init_settings(cx, "keyboard");
    let (panel, cx) = cx.add_window_view(|_window, cx| AgentPanel::new(Theme::dark(), cx));
    cx.update(|window, _cx| window.activate_window());
    let mut answers = ask(
        &panel,
        cx,
        vec![ElicitationField {
            name: "question_0".into(),
            label: "Features".into(),
            options: vec![choice("Search"), choice("Git")],
            multi: true,
            custom_answer: None,
        }],
    );
    panel.update_in(cx, |panel, window, cx| {
        let handle = panel.threads[panel.active]
            .pending_elicitation
            .as_ref()
            .expect("pending")
            .focus
            .handle
            .clone();
        window.focus(&handle, cx);
    });
    cx.simulate_keystrokes("down enter");
    cx.run_until_parked();
    panel.update_in(cx, |panel, _window, _cx| {
        let pending = panel.threads[panel.active]
            .pending_elicitation
            .as_ref()
            .expect("multi stays");
        assert_eq!(
            pending.selections.get("question_0"),
            Some(&vec!["Search".to_string()]),
            "the first stop is selected with Enter"
        );
    });
    cx.simulate_keystrokes("down enter tab enter");
    cx.run_until_parked();
    assert_eq!(
        answers.try_recv().ok().flatten(),
        Some(vec![(
            "question_0".to_string(),
            vec!["Search".to_string(), "Git".to_string()]
        )]),
        "Tab reaches Submit and Enter confirms"
    );
    let _ = std::fs::remove_file(settings_path);
}

/// A turn ending while the question waits closes it and records the cancellation
/// (a stale card must not keep the thread blocked).
#[gpui::test]
fn turn_end_settles_a_waiting_question(cx: &mut gpui::TestAppContext) {
    let settings_path = init_settings(cx, "turn_end");
    let (panel, cx) = cx.add_window_view(|_window, cx| AgentPanel::new(Theme::dark(), cx));
    cx.update(|window, _cx| window.activate_window());
    let _answers = ask(
        &panel,
        cx,
        vec![single_question("question_0", &["A", "B"], None)],
    );
    panel.update_in(cx, |panel, _window, cx| {
        let active = panel.active;
        panel.on_event(
            active,
            AgentEvent::TurnEnded {
                reason: TurnEnd::Completed,
            },
            cx,
        );
    });
    cx.run_until_parked();
    panel.update_in(cx, |panel, _window, _cx| {
        assert!(panel.threads[panel.active].pending_elicitation.is_none());
        match panel.threads[panel.active].entries.last() {
            Some(Entry::Question(record)) => {
                assert_eq!(record.outcome, Some(QuestionOutcome::Cancelled));
            }
            _ => panic!("the question stays as a record"),
        }
    });
    let _ = std::fs::remove_file(settings_path);
}

/// A waiting question must not take focus away from a half-written prompt.
#[gpui::test]
fn a_question_does_not_steal_focus_from_a_draft(cx: &mut gpui::TestAppContext) {
    let settings_path = init_settings(cx, "draft_guard");
    let (panel, cx) = cx.add_window_view(|_window, cx| AgentPanel::new(Theme::dark(), cx));
    cx.update(|window, _cx| window.activate_window());
    panel.update_in(cx, |panel, window, cx| {
        let composer = panel.composer.clone();
        composer.update(cx, |composer, cx| {
            composer.set_plain_text("half a thought", cx)
        });
        let handle = composer.read(cx).focus_handle(cx);
        window.focus(&handle, cx);
    });
    draw(cx);
    let _answers = ask(
        &panel,
        cx,
        vec![single_question("question_0", &["A"], None)],
    );
    panel.update_in(cx, |panel, window, cx| {
        assert!(
            panel.composer.read(cx).focus_handle(cx).is_focused(window),
            "the draft keeps focus"
        );
        assert!(
            !panel.threads[panel.active]
                .pending_elicitation
                .as_ref()
                .expect("pending")
                .focus
                .handle
                .is_focused(window),
            "the question waits instead of stealing"
        );
    });
    let _ = std::fs::remove_file(settings_path);
}

/// Coming back to the thread (Fleet's Answer button, a notification) retakes focus for a
/// question that had already been seen, so it can be answered from the keyboard.
#[gpui::test]
fn opening_the_thread_from_fleet_retakes_question_focus(cx: &mut gpui::TestAppContext) {
    let settings_path = init_settings(cx, "retake");
    let (panel, cx) = cx.add_window_view(|_window, cx| AgentPanel::new(Theme::dark(), cx));
    cx.update(|window, _cx| window.activate_window());
    let _answers = ask(
        &panel,
        cx,
        vec![single_question("question_0", &["A"], None)],
    );
    panel.update_in(cx, |panel, window, cx| {
        panel.threads[panel.active]
            .pending_elicitation
            .as_mut()
            .expect("pending")
            .needs_focus = false;
        let composer = panel.composer.read(cx).focus_handle(cx);
        window.focus(&composer, cx);
        let active = panel.active;
        panel.focus_thread(active, cx);
    });
    draw(cx);
    panel.update_in(cx, |panel, window, _cx| {
        assert!(
            panel.threads[panel.active]
                .pending_elicitation
                .as_ref()
                .expect("pending")
                .focus
                .handle
                .is_focused(window),
            "the question takes the keyboard after the thread opens"
        );
    });
    let _ = std::fs::remove_file(settings_path);
}

/// The question card exposes its region, choices and Other input to assistive tech.
#[gpui::test]
fn question_controls_reach_the_accessibility_tree(cx: &mut gpui::TestAppContext) {
    let settings_path = init_settings(cx, "a11y");
    let (panel, cx) = cx.add_window_view(|_window, cx| AgentPanel::new(Theme::dark(), cx));
    cx.update(|window, _cx| window.activate_window());
    let _answers = ask(
        &panel,
        cx,
        vec![single_question(
            "question_0",
            &["A", "B"],
            Some("question_0_custom"),
        )],
    );
    cx.simulate_accessibility_activation();
    draw(cx);
    let json = cx
        .update(|window, _| window.debug_a11y_tree_json())
        .expect("a tree was captured");
    assert!(json.contains("\"role\": \"Region\""), "{json}");
    assert!(json.contains("\"role\": \"Button\""), "{json}");
    assert!(json.contains("\"role\": \"TextInput\""), "{json}");
    assert!(json.contains("\"label\": \"Question\""), "{json}");
    assert!(json.contains("\"label\": \"Other answer\""), "{json}");
    let _ = std::fs::remove_file(settings_path);
}

/// Enter in the Other field confirms the question when it is complete.
#[gpui::test]
fn enter_in_the_other_field_submits_a_complete_question(cx: &mut gpui::TestAppContext) {
    let settings_path = init_settings(cx, "enter_input");
    // Enter is an editor action, so the real keymap must be bound in this test.
    cx.update(|cx| {
        let bindings = keymap_core::load_bindings(keymap_core::DEFAULT_KEYMAP_JSON, cx)
            .expect("the default keymap loads");
        cx.bind_keys(bindings);
    });
    let (panel, cx) = cx.add_window_view(|_window, cx| AgentPanel::new(Theme::dark(), cx));
    cx.update(|window, _cx| window.activate_window());
    let mut answers = ask(
        &panel,
        cx,
        vec![single_question(
            "question_0",
            &["A"],
            Some("question_0_custom"),
        )],
    );
    let input = cx
        .debug_bounds("question-input-question_0")
        .expect("input drawn");
    cx.simulate_mouse_down(input.center(), MouseButton::Left, gpui::Modifiers::none());
    cx.run_until_parked();
    cx.simulate_input("typed answer");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert_eq!(
        answers.try_recv().ok().flatten(),
        Some(vec![(
            "question_0_custom".to_string(),
            vec!["typed answer".to_string()]
        )]),
        "Enter sends the typed answer"
    );
    let _ = std::fs::remove_file(settings_path);
}

/// Enter in an Other field of an incomplete multi-field question does not send; it walks on.
#[gpui::test]
fn enter_in_an_incomplete_question_moves_on_instead_of_sending(cx: &mut gpui::TestAppContext) {
    let settings_path = init_settings(cx, "enter_incomplete");
    let (panel, cx) = cx.add_window_view(|_window, cx| AgentPanel::new(Theme::dark(), cx));
    cx.update(|window, _cx| window.activate_window());
    let mut answers = ask(
        &panel,
        cx,
        vec![
            single_question("question_0", &["A"], Some("question_0_custom")),
            single_question("question_1", &["B"], None),
        ],
    );
    let input = cx
        .debug_bounds("question-input-question_0")
        .expect("input drawn");
    cx.simulate_mouse_down(input.center(), MouseButton::Left, gpui::Modifiers::none());
    cx.run_until_parked();
    cx.simulate_input("part one");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert!(
        answers.try_recv().is_err(),
        "the second field is unanswered, so nothing is sent"
    );
    panel.update_in(cx, |panel, _window, _cx| {
        assert!(
            panel.threads[panel.active].pending_elicitation.is_some(),
            "the card stays"
        );
    });
    let _ = std::fs::remove_file(settings_path);
}

/// A resolved question is stored as JSON and restores as the same record (not agent prose).
#[test]
fn a_question_round_trips_through_storage() {
    let entry = Entry::Question(QuestionRecord {
        message: "Pick one".into(),
        answer: vec![SharedString::from("A")],
        outcome: Some(QuestionOutcome::Answered),
    });
    let (role, content) = entry.stored_turn();
    assert_eq!(role, "question");
    match entry_from_turn((role.to_string(), content)) {
        Entry::Question(record) => {
            assert_eq!(record.message.as_ref(), "Pick one");
            assert_eq!(record.answer, vec![SharedString::from("A")]);
            assert_eq!(record.outcome, Some(QuestionOutcome::Answered));
        }
        _ => panic!("a question restores as a question"),
    }
}

/// Whitespace alone is not an answer, and a typed note rides along with a picked option.
#[gpui::test]
fn whitespace_is_not_an_answer_and_a_note_rides_with_the_pick(cx: &mut gpui::TestAppContext) {
    let settings_path = init_settings(cx, "note_with_pick");
    cx.update(|cx| {
        let bindings = keymap_core::load_bindings(keymap_core::DEFAULT_KEYMAP_JSON, cx)
            .expect("the default keymap loads");
        cx.bind_keys(bindings);
    });
    let (panel, cx) = cx.add_window_view(|_window, cx| AgentPanel::new(Theme::dark(), cx));
    cx.update(|window, _cx| window.activate_window());
    let mut answers = ask(
        &panel,
        cx,
        vec![single_question(
            "question_0",
            &["A", "B"],
            Some("question_0_custom"),
        )],
    );
    let input = cx
        .debug_bounds("question-input-question_0")
        .expect("input drawn");
    cx.simulate_mouse_down(input.center(), MouseButton::Left, gpui::Modifiers::none());
    cx.run_until_parked();
    cx.simulate_input("   ");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert!(
        answers.try_recv().is_err(),
        "whitespace alone does not count as an answer"
    );
    panel.update_in(cx, |panel, _window, _cx| {
        assert!(panel.threads[panel.active].pending_elicitation.is_some());
    });
    let input = cx
        .debug_bounds("question-input-question_0")
        .expect("input drawn");
    cx.simulate_mouse_down(input.center(), MouseButton::Left, gpui::Modifiers::none());
    cx.run_until_parked();
    cx.simulate_input("urgently");
    cx.run_until_parked();
    let option = cx
        .debug_bounds("question-option-question_0-B")
        .expect("option drawn");
    cx.simulate_mouse_down(option.center(), MouseButton::Left, gpui::Modifiers::none());
    cx.run_until_parked();
    assert_eq!(
        answers.try_recv().ok().flatten(),
        Some(vec![
            ("question_0".to_string(), vec!["B".to_string()]),
            (
                "question_0_custom".to_string(),
                vec!["urgently".to_string()]
            ),
        ]),
        "the pick and the typed note are both returned"
    );
    let _ = std::fs::remove_file(settings_path);
}
