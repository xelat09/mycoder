use super::temp_db;
use crate::*;

/// Fixture: an entry with only the query and last-use time set (all options off, whole project).
fn entry(query: &str, last_used: i64) -> SearchHistoryEntry {
    SearchHistoryEntry {
        query: query.to_string(),
        is_regex: false,
        case_sensitive: false,
        include_hidden: false,
        scope: None,
        last_used,
    }
}

#[test]
fn search_history_round_trips_newest_first() {
    let path = temp_db("search_history");
    let _ = std::fs::remove_file(&path);
    let storage = Storage::open(&path).unwrap();

    // Nothing recorded yet.
    assert!(storage.recent_searches("/work/proj").unwrap().is_empty());
    // Recorded out of order; returned newest first regardless of insertion order.
    storage
        .record_search("/work/proj", entry("mid", 200))
        .unwrap();
    storage
        .record_search("/work/proj", entry("oldest", 100))
        .unwrap();
    storage
        .record_search("/work/proj", entry("newest", 300))
        .unwrap();
    assert_eq!(
        storage.recent_searches("/work/proj").unwrap(),
        vec![
            entry("newest", 300),
            entry("mid", 200),
            entry("oldest", 100),
        ]
    );
    // Rows are per project root; another root stays empty.
    assert!(storage.recent_searches("/work/other").unwrap().is_empty());

    let _ = std::fs::remove_file(&path);
}

#[test]
fn search_history_dedupes_same_identity_and_updates_last_used() {
    let path = temp_db("search_history_dedupe");
    let _ = std::fs::remove_file(&path);
    let storage = Storage::open(&path).unwrap();

    storage.record_search("/p", entry("alpha", 100)).unwrap();
    storage.record_search("/p", entry("beta", 50)).unwrap();
    // The same identity again: no second entry, the last_used is updated and it moves to the front.
    storage.record_search("/p", entry("alpha", 400)).unwrap();
    assert_eq!(
        storage.recent_searches("/p").unwrap(),
        vec![entry("alpha", 400), entry("beta", 50)]
    );

    let _ = std::fs::remove_file(&path);
}

#[test]
fn search_history_keeps_only_the_newest_at_the_cap() {
    let path = temp_db("search_history_cap");
    let _ = std::fs::remove_file(&path);
    let storage = Storage::open(&path).unwrap();

    for last_used in 1..=35 {
        let query = format!("q{last_used}");
        storage
            .record_search("/p", entry(&query, last_used))
            .unwrap();
    }
    let entries = storage.recent_searches("/p").unwrap();
    assert_eq!(entries.len(), SEARCH_HISTORY_LIMIT);
    // The newest 30 survive (last_used 35 down to 6); the 5 oldest were dropped.
    let oldest_kept = 35 - SEARCH_HISTORY_LIMIT as i64 + 1;
    let expected: Vec<SearchHistoryEntry> = (oldest_kept..=35)
        .rev()
        .map(|last_used| entry(&format!("q{last_used}"), last_used))
        .collect();
    assert_eq!(entries, expected);

    let _ = std::fs::remove_file(&path);
}

#[test]
fn search_history_forget_removes_exactly_the_matching_identity() {
    let path = temp_db("search_history_forget");
    let _ = std::fs::remove_file(&path);
    let storage = Storage::open(&path).unwrap();

    let mut scoped = entry("alpha", 200);
    scoped.scope = Some("crates".to_string());
    storage.record_search("/p", entry("alpha", 100)).unwrap();
    storage.record_search("/p", scoped.clone()).unwrap();

    // Forgetting the scoped one leaves the unscoped one, although the query matches.
    storage.forget_search("/p", &scoped).unwrap();
    assert_eq!(
        storage.recent_searches("/p").unwrap(),
        vec![entry("alpha", 100)]
    );

    // A different option is a different identity: nothing is forgotten.
    let mut different_option = entry("alpha", 100);
    different_option.case_sensitive = true;
    storage.forget_search("/p", &different_option).unwrap();
    assert_eq!(
        storage.recent_searches("/p").unwrap(),
        vec![entry("alpha", 100)]
    );

    // The exact identity is removed.
    storage.forget_search("/p", &entry("alpha", 100)).unwrap();
    assert!(storage.recent_searches("/p").unwrap().is_empty());

    let _ = std::fs::remove_file(&path);
}

#[test]
fn search_history_clear_empties_the_history() {
    let path = temp_db("search_history_clear");
    let _ = std::fs::remove_file(&path);
    let storage = Storage::open(&path).unwrap();

    storage.record_search("/p", entry("a", 1)).unwrap();
    storage.record_search("/p", entry("b", 2)).unwrap();
    // Clearing a root with no history is fine.
    storage.clear_search_history("/other").unwrap();
    storage.clear_search_history("/p").unwrap();
    assert!(storage.recent_searches("/p").unwrap().is_empty());
    // The root is usable again afterwards.
    storage.record_search("/p", entry("c", 3)).unwrap();
    assert_eq!(storage.recent_searches("/p").unwrap(), vec![entry("c", 3)]);

    let _ = std::fs::remove_file(&path);
}

#[test]
fn search_history_reads_a_row_written_without_the_optional_fields() {
    let path = temp_db("search_history_legacy");
    let _ = std::fs::remove_file(&path);
    let storage = Storage::open(&path).unwrap();

    // A row written by an older build: the newer fields (is_regex, case_sensitive,
    // include_hidden, scope) are absent from the JSON. Seeded by hand through the worker.
    let legacy = r#"{"entries":[{"query":"old","last_used":5}]}"#.to_string();
    storage
        .run(move |db| {
            let txn = db.begin_write()?;
            txn.open_table(SEARCH_HISTORY)?
                .insert("/legacy/proj", legacy.as_str())?;
            txn.commit()?;
            Ok(())
        })
        .unwrap();
    // The missing fields read as their serde defaults (all off, whole project) ...
    assert_eq!(
        storage.recent_searches("/legacy/proj").unwrap(),
        vec![entry("old", 5)]
    );
    // ... and the legacy entry survives a later record.
    storage
        .record_search("/legacy/proj", entry("new", 10))
        .unwrap();
    assert_eq!(
        storage.recent_searches("/legacy/proj").unwrap(),
        vec![entry("new", 10), entry("old", 5)]
    );

    let _ = std::fs::remove_file(&path);
}
