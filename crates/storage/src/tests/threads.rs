use super::temp_db;
use crate::*;

/// ACP session ids round-trip per thread, can be overwritten, and are deleted with the thread (2026-09-08).
#[test]
fn thread_unseen_marks_survive_reopening_and_follow_thread_deletion() {
    let path = temp_db("thread_unseen");
    let _ = std::fs::remove_file(&path);
    let storage = Storage::open(&path).unwrap();
    storage
        .upsert_thread("t1", "design", 0, "mycoder", None, None, None, 0, 0)
        .unwrap();
    assert!(storage.load_unseen_threads().unwrap().is_empty());
    storage.set_thread_unseen("t1", Some(false)).unwrap();
    storage.set_thread_unseen("t1", Some(true)).unwrap(); // rewriting changes how it ended
    storage.set_thread_unseen("t2", Some(false)).unwrap();
    storage.set_thread_unseen("t2", None).unwrap(); // viewing removes the row
    drop(storage);

    let storage = Storage::open(&path).unwrap();
    assert_eq!(
        storage.load_unseen_threads().unwrap(),
        vec![("t1".to_string(), true)],
        "survives restarts"
    );
    storage.delete_thread("t1").unwrap();
    assert!(
        storage.load_unseen_threads().unwrap().is_empty(),
        "deleting the thread removes the mark"
    );
    drop(storage);
    let _ = std::fs::remove_file(&path);
}

#[test]
fn thread_mutes_survive_reopening_and_follow_thread_deletion() {
    let path = temp_db("thread_mutes");
    let _ = std::fs::remove_file(&path);
    let storage = Storage::open(&path).unwrap();
    storage
        .upsert_thread("t1", "design", 0, "mycoder", None, None, None, 0, 0)
        .unwrap();
    assert!(storage.load_muted_threads().unwrap().is_empty());
    storage.set_thread_muted("t1", true).unwrap();
    storage.set_thread_muted("t1", true).unwrap(); // still one row after a double click
    storage.set_thread_muted("t2", true).unwrap();
    storage.set_thread_muted("t2", false).unwrap(); // unmuting removes the row
    drop(storage);

    // Survives reopening (acceptance test for the bug where mutes were lost on restart).
    let storage = Storage::open(&path).unwrap();
    assert_eq!(
        storage.load_muted_threads().unwrap(),
        vec!["t1".to_string()]
    );
    storage.delete_thread("t1").unwrap();
    assert!(
        storage.load_muted_threads().unwrap().is_empty(),
        "deleting the thread removes the mute"
    );
    drop(storage);
    let _ = std::fs::remove_file(&path);
}

#[test]
fn thread_sessions_round_trip_and_follow_thread_deletion() {
    let path = temp_db("thread_sessions");
    let _ = std::fs::remove_file(&path);
    let storage = Storage::open(&path).unwrap();
    storage
        .upsert_thread("t1", "design", 0, "mycoder", None, None, None, 0, 0)
        .unwrap();
    assert!(storage.load_thread_sessions().unwrap().is_empty());
    storage.set_thread_session("t1", "sess-old").unwrap();
    storage.set_thread_session("t1", "sess-new").unwrap();
    storage.set_thread_session("t2", "sess-other").unwrap();
    let mut sessions = storage.load_thread_sessions().unwrap();
    sessions.sort();
    assert_eq!(
        sessions,
        vec![
            ("t1".to_string(), "sess-new".to_string()),
            ("t2".to_string(), "sess-other".to_string()),
        ],
        "the same thread is overwritten with the latest id"
    );
    storage.delete_thread("t1").unwrap();
    assert_eq!(
        storage.load_thread_sessions().unwrap(),
        vec![("t2".to_string(), "sess-other".to_string())],
        "deleting the thread removes the session id"
    );
    let _ = std::fs::remove_file(&path);
}

/// The manual-name mark round-trips, can be cleared, and is removed with the thread (O2).
#[test]
fn custom_thread_names_round_trip_and_follow_thread_deletion() {
    let path = temp_db("thread_custom_names");
    let _ = std::fs::remove_file(&path);
    let storage = Storage::open(&path).unwrap();
    storage
        .upsert_thread(
            "t1",
            "design question",
            0,
            "mycoder",
            None,
            None,
            None,
            0,
            0,
        )
        .unwrap();
    assert!(storage.load_custom_named_threads().unwrap().is_empty());
    storage.set_thread_name_custom("t1", true).unwrap();
    storage.set_thread_name_custom("t1", true).unwrap();
    storage.set_thread_name_custom("t2", true).unwrap();
    let mut custom = storage.load_custom_named_threads().unwrap();
    custom.sort();
    assert_eq!(custom, vec!["t1".to_string(), "t2".to_string()]);
    storage.set_thread_name_custom("t2", false).unwrap();
    assert_eq!(
        storage.load_custom_named_threads().unwrap(),
        vec!["t1".to_string()]
    );
    storage.delete_thread("t1").unwrap();
    assert!(
        storage.load_custom_named_threads().unwrap().is_empty(),
        "deleting the thread removes the mark"
    );
    let _ = std::fs::remove_file(&path);
}

#[test]
fn thread_chats_round_trip_and_follow_thread_deletion() {
    let path = temp_db("thread_chats");
    let _ = std::fs::remove_file(&path);
    let storage = Storage::open(&path).unwrap();
    assert!(storage.load_thread_chats().unwrap().is_empty());

    let dir = "/Users/test/Documents/mycoder/2026-09-18 timer";
    storage
        .set_thread_chat("c1", Some(dir), &["/work/note.md".into()], &[])
        .unwrap();
    // Replacement: attachments grew and one gained write permission. The folder is unchanged.
    storage
        .set_thread_chat(
            "c1",
            Some(dir),
            &["/work/note.md".into(), "/work/blog".into()],
            &["/work/blog".into()],
        )
        .unwrap();
    // A chat with no messages yet can also be pinned (it has no folder).
    storage.set_thread_chat_pinned("c2", true).unwrap();

    let records = storage.load_thread_chats().unwrap();
    assert_eq!(
        records,
        vec![
            ThreadChatRecord {
                thread_id: "c1".into(),
                dir: Some(dir.into()),
                pinned: false,
                attachments: vec!["/work/note.md".into(), "/work/blog".into()],
                write_grants: vec!["/work/blog".into()],
            },
            ThreadChatRecord {
                thread_id: "c2".into(),
                dir: None,
                pinned: true,
                attachments: Vec::new(),
                write_grants: Vec::new(),
            },
        ]
    );

    // Pinning does not change the folder or attachments, and vice versa.
    storage.set_thread_chat_pinned("c1", true).unwrap();
    storage.set_thread_chat("c2", Some("/x"), &[], &[]).unwrap();
    let records = storage.load_thread_chats().unwrap();
    assert!(records[0].pinned && records[0].dir.as_deref() == Some(dir));
    assert!(records[1].pinned && records[1].dir.as_deref() == Some("/x"));

    storage
        .upsert_thread("c1", "timer", 0, "mycoder:chat", None, None, None, 0, 0)
        .unwrap();
    storage.delete_thread("c1").unwrap();
    let remaining: Vec<String> = storage
        .load_thread_chats()
        .unwrap()
        .into_iter()
        .map(|record| record.thread_id)
        .collect();
    assert_eq!(
        remaining,
        vec!["c2".to_string()],
        "deleting the thread removes its extra information"
    );
    let _ = std::fs::remove_file(&path);
}

/// Session ids held by mycoder (O15): only those with a thread row. Deleting it starts a new conversation next time.
#[test]
fn known_sessions_need_a_thread_row_and_can_be_cleared() {
    let path = temp_db("known_sessions");
    let _ = std::fs::remove_file(&path);
    let storage = Storage::open(&path).unwrap();
    storage
        .upsert_thread("kept", "kept", 0, "p", None, None, None, 0, 0)
        .unwrap();
    storage.set_thread_session("kept", "session-a").unwrap();
    storage.set_thread_session("orphan", "session-b").unwrap();
    assert_eq!(
        storage.load_known_sessions().unwrap(),
        vec!["session-a".to_string()],
        "ids without a thread row are not counted"
    );
    // Conversations replaced because they could not be resumed, and those continued in a new session, also count as existing.
    storage.set_thread_session("kept", "session-c").unwrap();
    storage.clear_thread_session("kept").unwrap();
    let mut known = storage.load_known_sessions().unwrap();
    known.sort();
    assert_eq!(
        known,
        vec!["session-a".to_string(), "session-c".to_string()],
        "previous conversation ids remain (not repeated in the list)"
    );
    assert!(
        storage
            .load_thread_sessions()
            .unwrap()
            .iter()
            .all(|(thread_id, _)| thread_id != "kept"),
        "next time starts a new conversation"
    );
    storage.delete_thread("kept").unwrap();
    assert!(storage.load_known_sessions().unwrap().is_empty());
    let _ = std::fs::remove_file(&path);
}

#[test]
fn delete_thread_removes_thread_and_turns() {
    let path = temp_db("delete-thread");
    let _ = std::fs::remove_file(&path);
    let storage = Storage::open(&path).unwrap();
    storage
        .upsert_thread(
            "seed",
            "tab colors",
            1,
            "proj",
            None,
            None,
            None,
            0,
            200_000,
        )
        .unwrap();
    storage
        .upsert_thread(
            "keep",
            "real thread",
            2,
            "proj",
            None,
            None,
            None,
            100,
            200_000,
        )
        .unwrap();
    storage
        .insert_turn("seed", "user", "turn that disappears")
        .unwrap();
    storage.delete_thread("seed").unwrap();
    let names: Vec<String> = storage
        .load_threads()
        .unwrap()
        .into_iter()
        .map(|row| row.1)
        .collect();
    assert_eq!(names, vec!["real thread".to_string()]);
    assert!(storage.load_recent_turns("seed", 10).unwrap().is_empty());
}

#[test]
fn threads_and_turns_round_trip() {
    let path = temp_db("threads");
    let _ = std::fs::remove_file(&path);
    let storage = Storage::open(&path).unwrap();
    storage
        .upsert_thread(
            "t1",
            "rope design",
            0,
            "mycoder",
            Some("main"),
            Some("Codex"),
            Some("claude"),
            1200,
            200_000,
        )
        .unwrap();
    storage.insert_turn("t1", "user", "what is 1+1?").unwrap();
    storage.insert_turn("t1", "agent", "2").unwrap();
    storage
        .upsert_thread(
            "t1",
            "rope design (renamed)",
            0,
            "mycoder",
            Some("main"),
            Some("Codex"),
            Some("claude"),
            2400,
            200_000,
        )
        .unwrap();
    storage
        .upsert_thread("t2", "other thread", 1, "probe", None, None, None, 0, 0)
        .unwrap();

    let threads = storage.load_threads().unwrap();
    assert_eq!(threads.len(), 2);
    // updated_at descending = most recently updated t2 or t1 (timestamps may tie, so check as a set)
    assert!(threads
        .iter()
        .any(|t| t.0 == "t1" && t.1 == "rope design (renamed)" && t.7 == 2400));
    // Time derivation (M14): created_at is a positive unix ms; last_input_at is Some only for t1, which has a user turn.
    let t1 = threads.iter().find(|t| t.0 == "t1").unwrap();
    assert_eq!(t1.5.as_deref(), Some("Codex"));
    assert!(t1.9 > 0, "created_at is set");
    assert!(
        t1.10.is_some(),
        "last_input_at is Some because there is a user turn"
    );
    let t2 = threads.iter().find(|t| t.0 == "t2").unwrap();
    assert!(
        t2.10.is_none(),
        "last_input_at is None for a thread with no input"
    );
    let turns = storage.load_recent_turns("t1", 10).unwrap();
    assert_eq!(
        turns,
        vec![
            ("user".to_string(), "what is 1+1?".to_string()),
            ("agent".to_string(), "2".to_string()),
        ]
    );
    // limit applies (only the latest, returned oldest first)
    storage.insert_turn("t1", "user", "third").unwrap();
    let last_two = storage.load_recent_turns("t1", 2).unwrap();
    assert_eq!(last_two[0].1, "2");
    assert_eq!(last_two[1].1, "third");
    // archiving hides it from the list
    storage.archive_thread("t2").unwrap();
    assert_eq!(storage.load_threads().unwrap().len(), 1);
    // unarchiving brings it back (⌘⇧T / reopened from history)
    storage.unarchive_thread("t2").unwrap();
    assert_eq!(storage.load_threads().unwrap().len(), 2);
    storage.archive_thread("t2").unwrap();
    let _ = std::fs::remove_file(&path);
}

/// A turn id allows rewriting just that row later (used to replace a shell result saved mid-run with its
/// final form when it finishes, #37). Neither ordering nor other rows change.
#[test]
fn a_turn_can_be_rewritten_by_its_id() {
    let path = temp_db("update_turn");
    let _ = std::fs::remove_file(&path);
    let storage = Storage::open(&path).unwrap();
    let first = storage.insert_turn("t1", "user", "run the tests").unwrap();
    let running = storage.insert_turn("t1", "shell", "running").unwrap();
    let after = storage.insert_turn("t1", "agent", "running").unwrap();
    assert!(
        first < running && running < after,
        "ids increase in append order"
    );
    storage.update_turn(running, "exited 0").unwrap();
    assert_eq!(
        storage.load_recent_turns("t1", 10).unwrap(),
        vec![
            ("user".to_string(), "run the tests".to_string()),
            ("shell".to_string(), "exited 0".to_string()),
            ("agent".to_string(), "running".to_string()),
        ]
    );
    let _ = std::fs::remove_file(&path);
}

#[test]
fn load_all_threads_includes_archived() {
    let path = temp_db("all_threads");
    let _ = std::fs::remove_file(&path);
    let storage = Storage::open(&path).unwrap();
    storage
        .upsert_thread(
            "t1",
            "live",
            0,
            "mycoder",
            Some("main"),
            Some("Codex"),
            Some("claude"),
            1200,
            200_000,
        )
        .unwrap();
    storage
        .upsert_thread("t2", "closed", 1, "probe", None, None, None, 500, 0)
        .unwrap();
    storage.archive_thread("t2").unwrap();
    // load_threads excludes archived rows (one row).
    assert_eq!(storage.load_threads().unwrap().len(), 1);
    // load_all_threads includes archived rows (history view, #5): two rows.
    let all = storage.load_all_threads().unwrap();
    assert_eq!(all.len(), 2);
    let archived = all.iter().find(|row| row.0 == "t2").expect("t2 is present");
    assert_eq!(archived.1, "closed"); // name
    assert_eq!(archived.5, 500); // tokens_used
    assert!(archived.6, "t2 is archived=true");
    let live = all.iter().find(|row| row.0 == "t1").expect("t1 is present");
    assert!(!live.6, "t1 is archived=false");
    let _ = std::fs::remove_file(&path);
}
