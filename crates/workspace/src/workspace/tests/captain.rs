use super::helpers::*;
use crate::workspace::*;

/// Adding an independent ACP does not replace the original conversation; hiding, returning and Control all handle the same entity.
/// Bridge (integration card): on entering Fleet the fleet diagram is visible, and Captain can be appointed
/// without hand-editing a config file (FLEET §3.6 / §5.7).
#[gpui::test]
fn the_bridge_shows_the_formation_and_lets_you_appoint_a_captain(cx: &mut gpui::TestAppContext) {
    let root = std::env::temp_dir().join(format!(
        "mycoder_fleet_bridge_{}_{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&root).unwrap();
    let settings_path = root.join("settings.json");
    std::fs::write(&settings_path, r#"{"agent_prewarm":false}"#).unwrap();
    cx.update(|cx| settings::init(Some(settings_path.clone()), None, cx));
    let (workspace, cx) =
        cx.add_window_view(|_, cx| Workspace::new(vec![root.clone()], Theme::dark(), None, cx));
    workspace.update_in(cx, |workspace, window, cx| {
        for session in workspace.project_sessions.sessions_mut() {
            session._watch = None;
            session._watch_pump = None;
        }
        workspace.chrome.fleet_mode = true;
        workspace.chrome.stage_width = 1500.;
        workspace.seed_fleet_cells(cx);
        assert!(workspace.project_sessions.projects[0]
            .task_space
            .is_integration());
        let space = workspace.project_sessions.projects[0].task_space.id.clone();

        // An integration target with nothing selected keeps the fleet diagram open; once closed, it stays closed.
        assert!(matches!(
            workspace.stage_side(&space),
            Some(FleetPane::Formation { .. })
        ));
        workspace.set_stage_side(0, None, cx);
        assert!(
            workspace.stage_side(&space).is_none(),
            "Closing with × does not reopen it by itself"
        );
        // Open with ⌘⇧G (⚑ Fleet diagram in the lineage header), close by pressing again.
        workspace.toggle_formation(window, cx);
        assert!(matches!(
            workspace.stage_side(&space),
            Some(FleetPane::Formation { .. })
        ));
        workspace.toggle_formation(window, cx);
        assert!(workspace.stage_side(&space).is_none());

        // ⌘0 with no Captain appointed does not jump to settings; it shows the appointment surface in the bridge's conversation pane.
        assert!(settings::get(cx).captain_agent.is_none());
        workspace.focus_captain(&FocusCaptain, window, cx);
        assert!(workspace.chrome.captain_appointing);
        assert!(!workspace.chrome.show_settings, "Does not go to settings");

        // Appointment (the same key the surface's button writes) → the Captain thread sits in main's panel.
        settings::set_user_value(
            cx,
            "captain_agent",
            serde_json::Value::String("Claude Code".to_string()),
        )
        .expect("Could write the appointment");
        workspace.chrome.captain_appointing = false;
        workspace.focus_captain(&FocusCaptain, window, cx);
        assert!(!workspace.chrome.captain_appointing);
        let panel = workspace.project_sessions.projects[0].session.fleet_agents[0].clone();
        let statuses = panel.read(cx).statuses();
        let captain_thread = statuses
            .iter()
            .position(|status| captain::is_captain_thread_name(&status.name))
            .expect("A Captain thread is created");
        assert_eq!(
            panel.read(cx).active_thread(),
            captain_thread,
            "⌘0 goes to Captain's conversation"
        );
        assert_eq!(workspace.conversation_panel(0), panel);

        // Dismissal = remove the key (same path as "None" in settings).
        settings::set_user_value(cx, "captain_agent", serde_json::Value::Null)
            .expect("Could write the dismissal");
        assert!(settings::get(cx).captain_agent.is_none());
    });
    let written = std::fs::read_to_string(&settings_path).unwrap();
    assert!(
        !written.contains("captain_agent"),
        "Dismissal does not leave null: {written}"
    );
    let _ = std::fs::remove_dir_all(&root);
}

/// Captain receives unread ledger entries (FLEET §5.3): if there are only interim updates, do not wake him, just advance the position;
/// deliver events needing direction in one message. Do not steal the visible tab. Advance the position only after a successful turn ends.
#[gpui::test]
fn captain_wakes_deliver_the_unread_ledger_and_keep_the_cursor_until_the_turn_ends(
    cx: &mut gpui::TestAppContext,
) {
    let (root, settings_path) = captain_test_home("wake");
    let project = root.join("repo");
    std::fs::create_dir_all(&project).unwrap();
    cx.update(|cx| settings::init(Some(settings_path.clone()), None, cx));
    let storage = storage::Storage::open(&root.join("mycoder.db")).unwrap();
    let persistence = WindowPersistence {
        storage: Some(storage.clone()),
        window_id: Some("w1".to_string()),
        project_colors: None,
    };
    let (workspace, cx) = cx.add_window_view(|_window, cx| {
        Workspace::new(vec![project.clone()], Theme::dark(), Some(persistence), cx)
    });
    let settle = |cx: &mut gpui::VisualTestContext| {
        cx.executor()
            .advance_clock(std::time::Duration::from_secs(3));
        cx.run_until_parked();
    };
    settle(cx);
    let repository = workspace.update(cx, |workspace, _| {
        for session in workspace.project_sessions.sessions_mut() {
            session._watch = None;
            session._watch_pump = None;
        }
        workspace.project_sessions.projects[0]
            .repository_key()
            .to_string()
    });
    storage
        .upsert_task_space(&storage::TaskSpaceRecord {
            id: "space-rope".into(),
            repository_id: repository.clone(),
            root: root.join("repo-worktrees/rope"),
            branch: Some("task/rope".into()),
            title: "rope design".into(),
            kind: SpaceKind::Task,
            phase: TaskPhase::Working,
            base_oid: None,
            head_oid: None,
            result_summary: None,
            depends_on: Vec::new(),
            parent: None,
            created_at: 1,
            updated_at: 1,
        })
        .unwrap();
    // First appointment: start the position at the end at that point (do not pass the whole history).
    workspace.update(cx, |workspace, cx| {
        workspace.request_captain_wake(&repository, cx)
    });
    settle(cx);
    let start = storage.load_captain_cursor(&repository).unwrap();
    assert!(start.is_some(), "Creates a position on first appointment");

    // If there are only interim updates, do not wake (just advance the position).
    let working = storage
        .append_task_event("space-rope", "phase_changed", r#"{"phase":"working"}"#)
        .unwrap();
    workspace.update(cx, |workspace, cx| {
        workspace.request_captain_wake(&repository, cx)
    });
    settle(cx);
    assert_eq!(
        storage.load_captain_cursor(&repository).unwrap(),
        Some(working)
    );
    let panel = workspace.update(cx, |workspace, _| {
        workspace.project_sessions.projects[0].session.fleet_agents[0].clone()
    });
    assert!(panel.read_with(cx, |panel, _| panel
        .seat_thread(captain::CAPTAIN_SEAT)
        .is_none()));

    // Events needing direction arrive in one message. Even if a human is viewing another thread, do not steal the view.
    let other = panel.update(cx, |panel, cx| panel.new_thread_index(cx));
    let review = storage
        .append_task_event(
            "space-rope",
            "phase_changed",
            r#"{"phase":"review_ready","digest":"replaced with ropey"}"#,
        )
        .unwrap();
    workspace.update(cx, |workspace, cx| {
        workspace.request_captain_wake(&repository, cx)
    });
    settle(cx);
    panel.read_with(cx, |panel, _| {
        let seat = panel
            .seat_thread(captain::CAPTAIN_SEAT)
            .expect("Captain takes a seat");
        // Notices are stored as mycoder notices (◇ rows, §3.6), not human utterances (▸), so they do not count as "requested"
        // (in this test the turn ends in failure, so a failure row follows).
        let lines = panel.transcript_lines(seat, usize::MAX);
        assert!(
            lines.iter().all(|(bullet, _)| bullet.as_ref() != "▸"),
            "{lines:?}"
        );
        let delivered = lines
            .iter()
            .rev()
            .find(|(bullet, _)| bullet.as_ref() == "◇")
            .map(|(_, text)| text.clone())
            .expect("The notice is added to the transcript");
        assert!(
            delivered.contains(&format!(
                "#{review} space-rope rope design: → review_ready — replaced with ropey"
            )),
            "{delivered}"
        );
        assert!(
            !delivered.contains("working"),
            "Interim updates are not included: {delivered}"
        );
        assert!(
            panel.statuses()[seat].last_prompt.is_none(),
            "Notices are not requests"
        );
        assert_eq!(
            panel.active_thread(),
            other,
            "Notices do not steal the visible tab"
        );
    });
    // This test's config cannot start an agent = the turn ends in failure → do not advance the position (resend on the next wake).
    assert_eq!(
        storage.load_captain_cursor(&repository).unwrap(),
        Some(working)
    );

    // At the end of a successful turn, write "read up to" the delivered position.
    workspace.update(cx, |workspace, cx| {
        workspace
            .chrome
            .captain_inflight
            .insert(repository.clone(), review);
        workspace.finish_captain_turn(0, true, cx);
    });
    settle(cx);
    assert_eq!(
        storage.load_captain_cursor(&repository).unwrap(),
        Some(review)
    );
    let _ = std::fs::remove_dir_all(&root);
}

/// Approving a breakdown proposal (FLEET §5.5): only marked rows become real worktrees and branches and get `⚑` attribution.
/// The judged proposal is removed from DB pending, and `proposal_approved` and `captain_task` are added to the ledger.
#[gpui::test]
fn approving_a_proposal_creates_only_the_chosen_rows_as_marked_tasks(
    cx: &mut gpui::TestAppContext,
) {
    let (root, settings_path) = captain_test_home("approve");
    let project = root.join("repo");
    std::fs::create_dir_all(&project).unwrap();
    let git = |args: &[&str]| {
        let status = child_process::command("git")
            .args([
                "-c",
                "user.name=test",
                "-c",
                "user.email=test@example.invalid",
            ])
            .args(args)
            .current_dir(&project)
            .status()
            .unwrap();
        assert!(status.success(), "git {args:?}");
    };
    git(&["init", "-q"]);
    std::fs::write(
        project.join("calc.py"),
        "def add(a, b):\n    return a + b\n",
    )
    .unwrap();
    git(&["add", "-A"]);
    git(&["commit", "-qm", "initial"]);
    cx.update(|cx| settings::init(Some(settings_path.clone()), None, cx));
    let storage = storage::Storage::open(&root.join("mycoder.db")).unwrap();
    let persistence = WindowPersistence {
        storage: Some(storage.clone()),
        window_id: Some("w1".to_string()),
        project_colors: None,
    };
    let (workspace, cx) = cx.add_window_view(|_window, cx| {
        Workspace::new(vec![project.clone()], Theme::dark(), Some(persistence), cx)
    });
    cx.run_until_parked();
    let repository = workspace.update(cx, |workspace, _| {
        for session in workspace.project_sessions.sessions_mut() {
            session._watch = None;
            session._watch_pump = None;
        }
        workspace.project_sessions.projects[0]
            .repository_key()
            .to_string()
    });
    let tasks = vec![
        ProposedTask {
            title: "add division".into(),
            goal: "add divide to calc.py".into(),
            done_when: "pytest passes".into(),
            scope: Some("calc.py".into()),
            agent: None,
        },
        ProposedTask {
            title: "write README".into(),
            goal: "write the usage".into(),
            done_when: "README.md exists".into(),
            scope: None,
            agent: None,
        },
    ];
    let record = storage::CaptainProposalRecord {
        id: new_proposal_id(),
        repository_id: repository.clone(),
        root: project.clone(),
        note: Some("two independent ones".into()),
        tasks: serde_json::to_string(&tasks).unwrap(),
        status: storage::ProposalStatus::Pending,
        outcome: None,
        created_at: 1,
        resolved_at: None,
    };
    storage.insert_captain_proposal(&record).unwrap();
    let proposal_id = record.id.clone();
    workspace.update(cx, |workspace, cx| {
        workspace.add_captain_proposal(
            captain_proposals::CaptainProposal::from_record(record).unwrap(),
            cx,
        );
        assert_eq!(
            workspace.attention_totals(cx).waiting,
            1,
            "Counted on the Editor screen too"
        );
        assert!(workspace
            .control_attention_queue(cx)
            .iter()
            .any(|item| matches!(
                &item.kind,
                control_view::AttentionKind::Proposal { rows: 2, .. }
            )));
        workspace.toggle_proposal_row(&proposal_id, 1, cx);
        workspace.approve_captain_proposal(&proposal_id, cx);
        assert!(
            workspace.chrome.captain_proposals.is_empty(),
            "Cannot be pressed twice"
        );
    });
    cx.run_until_parked();
    cx.executor()
        .advance_clock(std::time::Duration::from_secs(3));
    cx.run_until_parked();
    assert!(storage.load_pending_captain_proposals().unwrap().is_empty());
    workspace.update(cx, |workspace, _| {
        // It went through the same creating row as ＋ Task (O20). It does not steal the stage (not a fan-out).
        assert!(
            workspace.chrome.task_creations.is_empty(),
            "The creating row disappears when finished"
        );
        assert!(
            workspace.chrome.stage_pinned.is_empty(),
            "Approving a proposal does not place it on the stage"
        );
    });
    let created = workspace.update(cx, |workspace, _| {
        workspace
            .project_sessions
            .projects
            .iter()
            .filter(|slot| !slot.task_space.is_integration())
            .map(|slot| {
                (
                    slot.task_space.title.to_string(),
                    slot.task_space.captain_origin,
                    slot.task_space.id.0.clone(),
                    slot.worktree.root().to_path_buf(),
                )
            })
            .collect::<Vec<_>>()
    });
    assert_eq!(created.len(), 1, "Unmarked rows are not cut: {created:?}");
    let (title, captain_origin, task_id, worktree) = &created[0];
    assert_eq!(title, "add division");
    assert!(captain_origin, "⚑ attribution");
    assert!(worktree.join("calc.py").exists(), "A real worktree");
    assert!(storage
        .load_task_ids_with_event("captain_task")
        .unwrap()
        .contains(task_id));
    let _ = std::fs::remove_dir_all(&root);
}
