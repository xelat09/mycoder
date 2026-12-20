use super::temp_db;
use crate::*;

#[test]
fn search_turns_finds_the_latest_match_per_thread_within_a_scope() {
    let path = temp_db("search_turns");
    let _ = std::fs::remove_file(&path);
    let storage = Storage::open(&path).unwrap();
    for (id, project) in [
        ("c1", "mycoder:chat"),
        ("c2", "mycoder:chat"),
        ("p1", "mycoder"),
    ] {
        storage
            .upsert_thread(id, id, 0, project, None, None, None, 0, 0)
            .unwrap();
    }
    storage
        .insert_turn("c1", "user", "make a pomodoro timer")
        .unwrap();
    storage
        .insert_turn("c1", "agent", "I made the timer")
        .unwrap();
    storage
        .insert_turn("c1", "step", "Write timer.html")
        .unwrap();
    storage.insert_turn("c2", "user", "tax expenses").unwrap();
    storage
        .insert_turn("p1", "user", "add the timer crate")
        .unwrap();
    storage
        .insert_turn("c2", "user", "I want to write 100% progress")
        .unwrap();

    let hits = storage.search_turns("mycoder:chat", "timer", 10).unwrap();
    assert_eq!(
            hits,
            vec![("c1".to_string(), "I made the timer".to_string())],
            "out-of-scope p1 and non-conversation step rows are excluded; one row per thread, the latest"
        );
    // `%` is searched literally (not as a wildcard).
    let hits = storage.search_turns("mycoder:chat", "100%", 10).unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].0, "c2");
    assert_eq!(
        storage.search_turns("mycoder:chat", "%", 10).unwrap().len(),
        1
    );

    storage.archive_thread("c1").unwrap();
    assert!(
        storage
            .search_turns("mycoder:chat", "timer", 10)
            .unwrap()
            .is_empty(),
        "closed chats are not returned"
    );
    let _ = std::fs::remove_file(&path);
}

/// Full-text search across all threads (O15): spans Editor / Fleet / Chat scopes, includes closed threads,
/// returns one hit per thread (the latest match) ordered by match recency, with the turn id needed to open it.
#[test]
fn search_thread_turns_spans_every_scope_and_keeps_archived_threads() {
    let path = temp_db("search_thread_turns");
    let _ = std::fs::remove_file(&path);
    let storage = Storage::open(&path).unwrap();
    for (id, name, project) in [
        ("editor", "build fix", "space:mycoder"),
        ("fleet", "Task 12", "space:task-12"),
        ("chat", "travel question", "mycoder:chat"),
        ("other", "unrelated", "space:mycoder"),
    ] {
        storage
            .upsert_thread(id, name, 3, project, None, None, None, 0, 0)
            .unwrap();
    }
    storage
        .insert_turn("editor", "user", "fix the rope bug")
        .unwrap();
    storage
        .insert_turn("editor", "step", "Read rope.rs")
        .unwrap();
    storage
        .insert_turn("editor", "agent", "fixed the rope boundary")
        .unwrap();
    storage
        .insert_turn("fleet", "agent", "added a Rope index")
        .unwrap();
    storage
        .insert_turn("chat", "user", "rope in Kyoto?")
        .unwrap();
    storage
        .insert_turn("other", "user", "unrelated topic")
        .unwrap();
    storage.archive_thread("fleet").unwrap();

    let hits = storage.search_thread_turns(None, true, "rope", 10).unwrap();
    let found: Vec<(&str, &str, bool)> = hits
        .iter()
        .map(|hit| (hit.thread_id.as_str(), hit.excerpt.as_str(), hit.archived))
        .collect();
    assert_eq!(
        found,
        vec![
            ("chat", "rope in Kyoto?", false),
            ("fleet", "added a Rope index", true),
            ("editor", "fixed the rope boundary", false),
        ],
        "all scopes, including closed; case-insensitive; step rows are not text"
    );
    assert_eq!(hits[2].thread_name, "build fix");
    assert!(hits[2].thread_created_at > 0);
    assert!(
        hits[2].thread_last_input_at.is_some(),
        "thread with human input"
    );
    assert_eq!(
        hits[1].thread_last_input_at, None,
        "thread without human input"
    );
    assert_eq!(hits[2].project, "space:mycoder");
    assert_eq!(hits[2].color_index, 3);
    assert_eq!(hits[2].role, "agent");
    // Count from the matching utterance onward (inclusive) = minimum turns to load when opening.
    assert_eq!(
        storage
            .count_turns_since("editor", hits[2].turn_id)
            .unwrap(),
        1
    );
    let first_editor_turn = hits[2].turn_id - 2;
    assert_eq!(
        storage
            .count_turns_since("editor", first_editor_turn)
            .unwrap(),
        3
    );

    let closed_excluded = storage
        .search_thread_turns(None, false, "rope", 10)
        .unwrap();
    assert!(closed_excluded.iter().all(|hit| hit.thread_id != "fleet"));
    let scoped = storage
        .search_thread_turns(Some("space:mycoder"), true, "rope", 10)
        .unwrap();
    assert_eq!(scoped.len(), 1);
    assert_eq!(scoped[0].thread_id, "editor");
    assert_eq!(
        storage
            .search_thread_turns(None, true, "rope", 1)
            .unwrap()
            .len(),
        1,
        "hit limit applies"
    );
    let _ = std::fs::remove_file(&path);
}

/// Full-text search limits (O15): each hit is only an excerpt around the match (full text is not returned), hit count is capped, and
/// an empty query returns nothing.
#[test]
fn search_thread_turns_returns_bounded_excerpts() {
    let path = temp_db("search_excerpts");
    let _ = std::fs::remove_file(&path);
    let storage = Storage::open(&path).unwrap();
    storage
        .upsert_thread("long", "long conversation", 0, "p", None, None, None, 0, 0)
        .unwrap();
    let long = format!("{}Rope index{}", "a".repeat(2_000), "b".repeat(2_000));
    storage.insert_turn("long", "agent", &long).unwrap();
    let hits = storage.search_thread_turns(None, true, "rope", 10).unwrap();
    assert_eq!(hits.len(), 1);
    let excerpt = &hits[0].excerpt;
    assert!(
        excerpt.starts_with('…') && excerpt.ends_with('…'),
        "{excerpt}"
    );
    assert!(
        excerpt.contains("Rope index"),
        "includes the match: {excerpt}"
    );
    assert!(
        excerpt.chars().count() as i64 <= SEARCH_EXCERPT_CHARS + 2,
        "excerpt is capped at the limit: {}",
        excerpt.chars().count()
    );
    assert!(
        excerpt.find("Rope").expect("match position") > 0,
        "starts slightly before the match"
    );

    for number in 0..5 {
        let id = format!("t{number}");
        storage
            .upsert_thread(&id, &id, 0, "p", None, None, None, 0, 0)
            .unwrap();
        storage.insert_turn(&id, "user", "about rope").unwrap();
    }
    assert_eq!(
        storage
            .search_thread_turns(None, true, "rope", usize::MAX)
            .unwrap()
            .len(),
        6,
        "an oversized limit is capped (here, all rows)"
    );
    assert!(storage
        .search_thread_turns(None, true, "   ", 10)
        .unwrap()
        .is_empty());
    let _ = std::fs::remove_file(&path);
}
