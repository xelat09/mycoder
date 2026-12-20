use super::temp_db;
use crate::*;
use std::path::PathBuf;

/// Proposal row execution records (R09): waiting rows are written in the same transaction as approval and advanced step by step.
/// Registration is one transaction (task, transition, ⚑ attribution, row); if the row is absent, nothing is left behind. At startup,
/// only unfinished rows are returned, together with the proposal and the registered task phase.
#[test]
fn proposal_rows_record_each_step_and_only_open_rows_come_back() {
    let path = temp_db("proposal_rows");
    let _ = std::fs::remove_file(&path);
    let storage = Storage::open(&path).unwrap();
    let proposal = |id: &str, created_at: i64| CaptainProposalRecord {
        id: id.into(),
        repository_id: "repo-a".into(),
        root: PathBuf::from("/work/main"),
        note: None,
        tasks: r#"[{"title":"rope"},{"title":"README"},{"title":"division"}]"#.into(),
        status: ProposalStatus::Pending,
        outcome: None,
        created_at,
        resolved_at: None,
    };
    for (id, created_at) in [("proposal-1", 5), ("proposal-2", 6), ("proposal-3", 7)] {
        storage
            .insert_captain_proposal(&proposal(id, created_at))
            .unwrap();
    }
    storage
        .resolve_captain_proposal("proposal-1", ProposalStatus::Approved, "{}", &[0, 2])
        .unwrap();
    storage
        .resolve_captain_proposal("proposal-2", ProposalStatus::Rejected, "{}", &[])
        .unwrap();
    assert!(
        storage
            .resolve_captain_proposal("proposal-3", ProposalStatus::Rejected, "{}", &[0])
            .is_err(),
        "a rejection has no rows to create"
    );
    assert_eq!(
        storage.load_pending_captain_proposals().unwrap().len(),
        1,
        "a refused decision writes nothing"
    );
    let rows = storage.load_proposal_rows("proposal-1").unwrap();
    assert_eq!(
        rows.iter()
            .map(|row| (row.row, row.status, row.step))
            .collect::<Vec<_>>(),
        vec![
            (0, ProposalRowStatus::Waiting, ProposalRowStep::Worktree),
            (2, ProposalRowStatus::Waiting, ProposalRowStep::Worktree),
        ],
        "only the marked row, with nothing created yet"
    );
    let open = storage.load_open_proposal_rows().unwrap();
    assert_eq!(open.len(), 2);
    assert_eq!(open[0].proposal.id, "proposal-1");
    assert_eq!(open[0].proposal.repository_id, "repo-a");
    assert_eq!(open[0].task_phase, None);

    // Write the name and location before creating the worktree.
    let mut first = rows[0].clone();
    first.status = ProposalRowStatus::Creating;
    first.branch = Some("task/rope".into());
    first.target = Some(PathBuf::from("/work/main-worktrees/rope"));
    storage.save_proposal_row(&first).unwrap();
    assert_eq!(
        storage
            .load_proposal_row("proposal-1", 0)
            .unwrap()
            .map(|row| (row.status, row.branch, row.target)),
        Some((
            ProposalRowStatus::Creating,
            Some("task/rope".to_string()),
            Some(PathBuf::from("/work/main-worktrees/rope"))
        ))
    );
    assert!(
        storage
            .save_proposal_row(&ProposalRowRecord::waiting("proposal-1", 1))
            .is_err(),
        "a row not created by approval cannot be advanced"
    );
    assert!(storage
        .load_proposal_row("proposal-1", 1)
        .unwrap()
        .is_none());

    // Registration: task, transition, ⚑ attribution, and row in one transaction. Clear the parent of any previous task in the same folder.
    let task = |id: &str| TaskSpaceRecord {
        id: id.into(),
        repository_id: "repo-a".into(),
        root: PathBuf::from("/work/main-worktrees/rope"),
        branch: Some("task/rope".into()),
        title: "rope".into(),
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
        .set_task_parent("space-rope", Some("space-old"))
        .unwrap();
    first.step = ProposalRowStep::Spawn;
    first.task_id = Some("space-rope".into());
    storage
        .commit_proposal_row_task(
            &task("space-rope"),
            r#"{"phase":"planned","reason":"task_created"}"#,
            "captain_task",
            r#"{"proposal":"proposal-1","row":0}"#,
            &first,
        )
        .unwrap();
    assert_eq!(
        storage
            .load_task_events("space-rope")
            .unwrap()
            .iter()
            .map(|event| event.kind.as_str())
            .collect::<Vec<_>>(),
        vec!["phase_changed", "captain_task"]
    );
    let registered = storage
        .load_task_spaces()
        .unwrap()
        .into_iter()
        .find(|record| record.id == "space-rope")
        .expect("registered in the ledger");
    assert_eq!(
        registered.parent, None,
        "does not inherit the previous task parent"
    );
    assert_eq!(
        storage
            .load_proposal_row("proposal-1", 0)
            .unwrap()
            .map(|row| (row.step, row.task_id)),
        Some((ProposalRowStep::Spawn, Some("space-rope".to_string())))
    );
    // If the row is absent, roll everything back (leave neither task nor events).
    let ghost = ProposalRowRecord {
        task_id: Some("space-ghost".into()),
        ..ProposalRowRecord::waiting("proposal-1", 1)
    };
    assert!(storage
        .commit_proposal_row_task(&task("space-ghost"), "{}", "captain_task", "{}", &ghost)
        .is_err());
    assert!(storage.load_task_events("space-ghost").unwrap().is_empty());
    assert!(!storage
        .load_task_spaces()
        .unwrap()
        .iter()
        .any(|record| record.id == "space-ghost"));

    // Startup read also returns the registered task phase (the caller closes the row of a finished task).
    let open = storage.load_open_proposal_rows().unwrap();
    assert_eq!(open[0].task_phase, Some(TaskPhase::Planned));

    // Success, failure, and stopped rows are not returned; failures come with a reason.
    first.status = ProposalRowStatus::Succeeded;
    storage.save_proposal_row(&first).unwrap();
    let mut last = open[1].record.clone();
    last.status = ProposalRowStatus::Failed;
    last.reason = Some("fatal: cannot lock ref".into());
    storage.save_proposal_row(&last).unwrap();
    let open = storage.load_open_proposal_rows().unwrap();
    assert_eq!(
        open.iter()
            .map(|open| (
                open.record.row,
                open.record.status,
                open.record.reason.clone()
            ))
            .collect::<Vec<_>>(),
        vec![(
            2,
            ProposalRowStatus::Failed,
            Some("fatal: cannot lock ref".to_string())
        )]
    );
    // Stop: close only unfinished rows (do not mark an already finished row as stopped from a stale copy).
    assert!(!storage.discard_proposal_row("proposal-1", 0).unwrap());
    assert_eq!(
        storage
            .load_proposal_row("proposal-1", 0)
            .unwrap()
            .map(|row| row.status),
        Some(ProposalRowStatus::Succeeded)
    );
    assert!(storage.discard_proposal_row("proposal-1", 2).unwrap());
    assert!(!storage.discard_proposal_row("proposal-1", 2).unwrap());
    assert!(
        !storage.discard_proposal_row("proposal-1", 1).unwrap(),
        "missing row"
    );
    assert!(storage.load_open_proposal_rows().unwrap().is_empty());
    let _ = std::fs::remove_file(&path);
}
