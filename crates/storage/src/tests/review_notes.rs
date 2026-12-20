use super::temp_db;
use crate::*;

/// Notes survive a restart (reopening the DB) and can be read in creation order per grouping unit.
#[test]
fn review_notes_persist_per_scope() {
    let path = temp_db("review_notes");
    let _ = std::fs::remove_file(&path);
    let note = |id: &str, scope: &str, created_at: i64| ReviewNoteRecord {
        id: id.to_string(),
        scope: scope.to_string(),
        target_kind: "diff_lines".to_string(),
        target: format!("{{\"path\":\"src/{id}.rs\"}}"),
        body: format!("text {id}"),
        state: ReviewNoteState::Unsent,
        sent_at: None,
        created_at,
        updated_at: created_at,
    };
    {
        let storage = Storage::open(&path).expect("DB opens");
        storage
            .upsert_review_note(&note("b", "task-1", 20))
            .unwrap();
        storage
            .upsert_review_note(&note("a", "task-1", 10))
            .unwrap();
        storage.upsert_review_note(&note("c", "task-2", 5)).unwrap();
        let mut sent = note("a", "task-1", 10);
        sent.state = ReviewNoteState::Sent;
        sent.sent_at = Some(99);
        sent.body = "fixed text".to_string();
        sent.updated_at = 30;
        storage.upsert_review_note(&sent).unwrap();
        storage.delete_review_note("b").unwrap();
    }
    // Reopen the DB (simulating a restart).
    let storage = Storage::open(&path).expect("DB reopens");
    let notes = storage.load_review_notes("task-1").unwrap();
    assert_eq!(notes.len(), 1);
    assert_eq!(notes[0].id, "a");
    assert_eq!(notes[0].body, "fixed text");
    assert_eq!(notes[0].state, ReviewNoteState::Sent);
    assert_eq!(notes[0].sent_at, Some(99));
    assert_eq!(
        notes[0].created_at, 10,
        "overwrite does not change creation time"
    );
    assert_eq!(notes[0].updated_at, 30);
    assert_eq!(storage.load_review_notes("task-2").unwrap().len(), 1);
    assert!(storage.load_review_notes("none").unwrap().is_empty());
    assert_eq!(
        ReviewNoteState::from_str_lossy("??"),
        ReviewNoteState::Unsent
    );
    drop(storage);
    let _ = std::fs::remove_file(&path);
}

/// R03: even if updates arrive out of order, the text and state with the newest `updated_at` remain.
#[test]
fn review_note_updates_never_go_back_in_time() {
    let path = temp_db("review_notes_order");
    let _ = std::fs::remove_file(&path);
    let storage = Storage::open(&path).expect("DB opens");
    let version = |body: &str, state: ReviewNoteState, updated_at: i64| ReviewNoteRecord {
        id: "a".to_string(),
        scope: "task-1".to_string(),
        target_kind: "diff_lines".to_string(),
        target: "{}".to_string(),
        body: body.to_string(),
        state,
        sent_at: None,
        created_at: 1,
        updated_at,
    };
    storage
        .upsert_review_note(&version("new text", ReviewNoteState::Resolved, 30))
        .unwrap();
    // The older version, which was written first, arrives later.
    storage
        .upsert_review_note(&version("old text", ReviewNoteState::Unsent, 20))
        .unwrap();
    let notes = storage.load_review_notes("task-1").unwrap();
    assert_eq!(notes.len(), 1);
    assert_eq!(notes[0].body, "new text");
    assert_eq!(notes[0].state, ReviewNoteState::Resolved);
    assert_eq!(notes[0].updated_at, 30);
    // Allow a rewrite at the same timestamp (do not drop consecutive edits within the same ms).
    storage
        .upsert_review_note(&version("same-time text", ReviewNoteState::Resolved, 30))
        .unwrap();
    assert_eq!(
        storage.load_review_notes("task-1").unwrap()[0].body,
        "same-time text"
    );
    drop(storage);
    let _ = std::fs::remove_file(&path);
}
