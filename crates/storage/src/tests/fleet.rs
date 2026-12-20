use super::temp_db;
use crate::*;
use std::path::PathBuf;

#[test]
fn task_spaces_and_events_round_trip() {
    let path = temp_db("task_spaces");
    let _ = std::fs::remove_file(&path);
    let storage = Storage::open(&path).unwrap();
    let mut task = TaskSpaceRecord {
        id: "space-auth".into(),
        repository_id: "local:/repo/.git".into(),
        root: PathBuf::from("/repo-worktrees/auth"),
        branch: Some("task/auth".into()),
        title: "auth API".into(),
        kind: SpaceKind::Task,
        phase: TaskPhase::Planned,
        base_oid: Some("abc123".into()),
        head_oid: None,
        result_summary: None,
        depends_on: Vec::new(),
        parent: None,
        created_at: 1,
        updated_at: 1,
    };
    storage.upsert_task_space(&task).unwrap();
    let tasks = storage.load_task_spaces().unwrap();
    assert_eq!(tasks.len(), 1);
    assert_eq!(tasks[0].id, task.id);
    assert_eq!(tasks[0].root, task.root);
    assert_eq!(tasks[0].kind, SpaceKind::Task);

    storage
        .append_task_event("space-auth", "agent_spawned", r#"{"agent":"codex"}"#)
        .unwrap();
    task.phase = TaskPhase::Working;
    storage
        .commit_task_transition(&task, r#"{"from":"planned","to":"working"}"#)
        .unwrap();
    let updated = storage.load_task_spaces().unwrap();
    assert_eq!(updated[0].phase, TaskPhase::Working);
    let events = storage.load_task_events("space-auth").unwrap();
    assert_eq!(events.len(), 2);
    assert_eq!(events[0].kind, "agent_spawned");
    assert_eq!(events[1].kind, "phase_changed");

    // IntegrationSpace is rejected by the sole transition entry point (P0 domain rule).
    let integration = TaskSpaceRecord {
        id: "space-main".into(),
        kind: SpaceKind::Integration,
        branch: None,
        ..task.clone()
    };
    assert!(storage.commit_task_transition(&integration, "{}").is_err());

    // The `integration` phase value in an existing DB is restored to kind (compatibility read).
    storage.upsert_task_space(&integration).unwrap();
    let all = storage.load_task_spaces().unwrap();
    let restored = all.iter().find(|record| record.id == "space-main").unwrap();
    assert_eq!(restored.kind, SpaceKind::Integration);
    let _ = std::fs::remove_file(&path);
}

/// O21, A07: parent-child relations live in a separate table and are not erased by a writer that does not know the parent (an upsert with `parent: None`).
#[test]
fn task_parents_survive_upserts_that_do_not_know_them() {
    let path = temp_db("task_parents");
    let _ = std::fs::remove_file(&path);
    let storage = Storage::open(&path).unwrap();
    let parent = TaskSpaceRecord {
        id: "space-api".into(),
        repository_id: "local:/repo/.git".into(),
        root: PathBuf::from("/repo-worktrees/api"),
        branch: Some("task/api".into()),
        title: "API".into(),
        kind: SpaceKind::Task,
        phase: TaskPhase::Working,
        base_oid: None,
        head_oid: None,
        result_summary: None,
        depends_on: Vec::new(),
        parent: None,
        created_at: 1,
        updated_at: 1,
    };
    let child = TaskSpaceRecord {
        id: "space-api-tests".into(),
        root: PathBuf::from("/repo-worktrees/api-tests"),
        branch: Some("task/api-tests".into()),
        title: "API test".into(),
        parent: Some("space-api".into()),
        ..parent.clone()
    };
    storage.upsert_task_space(&parent).unwrap();
    storage.upsert_task_space(&child).unwrap();
    let parent_of = |storage: &Storage, id: &str| {
        storage
            .load_task_spaces()
            .unwrap()
            .into_iter()
            .find(|record| record.id == id)
            .and_then(|record| record.parent)
    };
    assert_eq!(
        parent_of(&storage, "space-api-tests").as_deref(),
        Some("space-api")
    );
    assert_eq!(parent_of(&storage, "space-api"), None);
    // An upsert that does not know the parent, like a CLI update, does not erase the relation.
    storage
        .upsert_task_space(&TaskSpaceRecord {
            parent: None,
            phase: TaskPhase::ReviewReady,
            ..child.clone()
        })
        .unwrap();
    assert_eq!(
        parent_of(&storage, "space-api-tests").as_deref(),
        Some("space-api")
    );
    storage.set_task_parent("space-api-tests", None).unwrap();
    assert_eq!(parent_of(&storage, "space-api-tests"), None);
    storage
        .set_task_parent("space-api-tests", Some("space-api"))
        .unwrap();
    assert_eq!(
        parent_of(&storage, "space-api-tests").as_deref(),
        Some("space-api")
    );
    let _ = std::fs::remove_file(&path);
}

/// Captain cursor and proposals (FLEET §5.3 / §5.5): unread events are scoped by repository, the cursor never rewinds,
/// and a proposal cannot be decided twice (no duplicate worktree from a double-click).
#[test]
fn captain_cursor_and_proposals_round_trip() {
    let path = temp_db("captain");
    let _ = std::fs::remove_file(&path);
    let storage = Storage::open(&path).unwrap();
    let task = |id: &str, repository: &str, title: &str| TaskSpaceRecord {
        id: id.into(),
        repository_id: repository.into(),
        root: PathBuf::from(format!("/work/{id}")),
        branch: Some(format!("task/{id}")),
        title: title.into(),
        kind: SpaceKind::Task,
        phase: TaskPhase::Planned,
        base_oid: None,
        head_oid: None,
        result_summary: None,
        depends_on: Vec::new(),
        parent: None,
        created_at: 1,
        updated_at: 1,
    };
    storage
        .upsert_task_space(&task("space-a", "repo-a", "rope design"))
        .unwrap();
    storage
        .upsert_task_space(&task("space-b", "repo-b", "other repository"))
        .unwrap();
    assert_eq!(storage.latest_task_event_id().unwrap(), 0);
    let first = storage
        .append_task_event("space-a", "phase_changed", r#"{"phase":"review_ready"}"#)
        .unwrap();
    storage
        .append_task_event("space-b", "phase_changed", r#"{"phase":"failed"}"#)
        .unwrap();
    let human = storage
        .append_task_event("space-a", "human_send", r#"{"text":"tests too"}"#)
        .unwrap();
    assert_eq!(storage.latest_task_event_id().unwrap(), human);

    // Read position: absent → saved → never rewinds.
    assert_eq!(storage.load_captain_cursor("repo-a").unwrap(), None);
    storage.save_captain_cursor("repo-a", first).unwrap();
    storage.save_captain_cursor("repo-a", 0).unwrap();
    assert_eq!(storage.load_captain_cursor("repo-a").unwrap(), Some(first));

    // Unread events are scoped by repository and carry the task title.
    let unread = storage
        .load_repository_events_since("repo-a", first, 100)
        .unwrap();
    assert_eq!(unread.len(), 1);
    assert_eq!(unread[0].event.kind, "human_send");
    assert_eq!(unread[0].title.as_deref(), Some("rope design"));

    // Proposal: saving appends captain_proposed to the ledger and adds it to unread events in the same repository.
    let proposal = CaptainProposalRecord {
        id: "proposal-1".into(),
        repository_id: "repo-a".into(),
        root: PathBuf::from("/work/main"),
        note: Some("bundled implementation and tests into one".into()),
        tasks: r#"[{"title":"division","goal":"add divide","done_when":"tests pass"}]"#.into(),
        status: ProposalStatus::Pending,
        outcome: None,
        created_at: 5,
        resolved_at: None,
    };
    storage.insert_captain_proposal(&proposal).unwrap();
    let pending = storage.load_pending_captain_proposals().unwrap();
    assert_eq!(pending, vec![proposal.clone()]);
    let unread = storage
        .load_repository_events_since("repo-a", human, 100)
        .unwrap();
    assert_eq!(unread.len(), 1);
    assert_eq!(unread[0].event.kind, "captain_proposed");
    assert_eq!(unread[0].title, None);
    assert!(storage
        .load_repository_events_since("repo-b", human, 100)
        .unwrap()
        .is_empty());

    // Decide: appended to the ledger, removed from pending, and the second attempt errors.
    let resolved = storage
        .resolve_captain_proposal(
            "proposal-1",
            ProposalStatus::Approved,
            r#"{"approved":["division"]}"#,
            &[0],
        )
        .unwrap();
    assert!(resolved > human);
    assert!(storage.load_pending_captain_proposals().unwrap().is_empty());
    let twice = storage
        .resolve_captain_proposal("proposal-1", ProposalStatus::Rejected, "{}", &[])
        .expect_err("cannot decide twice");
    assert_eq!(
        twice.downcast_ref::<ProposalNotPending>(),
        Some(&ProposalNotPending {
            id: "proposal-1".into(),
            missing: false
        }),
        "distinguishable from a DB failure (the UI does not restore the card)"
    );
    assert!(storage
        .resolve_captain_proposal("proposal-none", ProposalStatus::Approved, "{}", &[0])
        .expect_err("cannot decide a missing proposal")
        .downcast_ref::<ProposalNotPending>()
        .is_some_and(|error| error.missing));
    assert!(storage
        .resolve_captain_proposal("proposal-1", ProposalStatus::Pending, "{}", &[])
        .is_err());
    assert_eq!(
        storage.load_proposal_rows("proposal-1").unwrap(),
        vec![ProposalRowRecord {
            updated_at: storage.load_proposal_rows("proposal-1").unwrap()[0].updated_at,
            ..ProposalRowRecord::waiting("proposal-1", 0)
        }],
        "only the rows created on approval (a second decision adds none)"
    );
    assert!(storage
        .load_proposal_rows("proposal-none")
        .unwrap()
        .is_empty());
    let unread = storage
        .load_repository_events_since("repo-a", human, 100)
        .unwrap();
    assert_eq!(
        unread
            .iter()
            .map(|event| event.event.kind.as_str())
            .collect::<Vec<_>>(),
        vec!["captain_proposed", "proposal_approved"]
    );

    // Material for ⚑ attribution: tasks can be selected by event kind.
    storage
        .append_task_event("space-a", "captain_task", r#"{"proposal":"proposal-1"}"#)
        .unwrap();
    assert_eq!(
        storage.load_task_ids_with_event("captain_task").unwrap(),
        vec!["space-a".to_string()]
    );
    let _ = std::fs::remove_file(&path);
}
