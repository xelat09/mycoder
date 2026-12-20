use super::temp_db;
use crate::*;
use std::path::PathBuf;

#[test]
fn hot_exit_round_trip() {
    let path = temp_db("roundtrip");
    let _ = std::fs::remove_file(&path);
    let storage = Storage::open(&path).expect("DB opens");

    let file_a = PathBuf::from("/tmp/a.rs");
    let file_b = PathBuf::from("/tmp/b.rs");
    storage
        .save_hot_exit("local", &file_a, "content A")
        .unwrap();
    storage
        .save_hot_exit("local", &file_b, "content B (multibyte)")
        .unwrap();
    // upsert (overwrite the same scope + path)
    storage
        .save_hot_exit("local", &file_a, "content A v2")
        .unwrap();

    let all = storage.load_hot_exit_all().unwrap();
    assert_eq!(all.len(), 2);
    assert_eq!(
        all[0],
        (
            "local".to_string(),
            file_a.clone(),
            "content A v2".to_string()
        )
    );
    assert_eq!(
        all[1],
        (
            "local".to_string(),
            file_b.clone(),
            "content B (multibyte)".to_string()
        )
    );

    storage.remove_hot_exit("local", &file_a).unwrap();
    assert_eq!(storage.load_hot_exit_all().unwrap().len(), 1);

    storage.clear_hot_exit().unwrap();
    assert!(storage.load_hot_exit_all().unwrap().is_empty());

    let _ = std::fs::remove_file(&path);
}

#[test]
fn hot_exit_scope_isolates_distinct_scopes() {
    // Acceptance (M13): the same absolute path under different scopes is restored separately without collision.
    let path = temp_db("hotexit-scope");
    let _ = std::fs::remove_file(&path);
    let storage = Storage::open(&path).expect("DB opens");

    let same = PathBuf::from("/home/dev/work/sample/src/lib.rs");
    storage
        .save_hot_exit("local", &same, "local unsaved")
        .unwrap();
    storage
        .save_hot_exit("other", &same, "other scope unsaved")
        .unwrap();

    let all = storage.load_hot_exit_all().unwrap();
    assert_eq!(
        all.len(),
        2,
        "same path with different scopes yields separate records"
    );
    let local = all.iter().find(|(scope, ..)| scope == "local").unwrap();
    let other = all.iter().find(|(scope, ..)| scope == "other").unwrap();
    assert_eq!(local.2, "local unsaved");
    assert_eq!(other.2, "other scope unsaved");

    // Deleting one (local) leaves the other intact
    storage.remove_hot_exit("local", &same).unwrap();
    let after = storage.load_hot_exit_all().unwrap();
    assert_eq!(after.len(), 1);
    assert_eq!(after[0].0, "other");

    let _ = std::fs::remove_file(&path);
}

#[test]
fn survives_reopen_like_a_crash() {
    let path = temp_db("reopen");
    let _ = std::fs::remove_file(&path);
    {
        let storage = Storage::open(&path).expect("DB opens");
        storage
            .save_hot_exit("local", &PathBuf::from("/tmp/x.rs"), "unsaved!")
            .unwrap();
    } // drop stands in for process death (check that it was flushed)
    let storage = Storage::open(&path).expect("reopens");
    let all = storage.load_hot_exit_all().unwrap();
    assert_eq!(all.len(), 1);
    assert_eq!(all[0].2, "unsaved!");
    let _ = std::fs::remove_file(&path);
}
