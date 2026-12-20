use super::temp_db;
use crate::*;

#[test]
fn window_sessions_restore_live_windows_or_last_closed() {
    let path = temp_db("window_sessions");
    let _ = std::fs::remove_file(&path);
    let storage = Storage::open(&path).expect("DB opens");

    storage.upsert_window_session("w1", "{\"a\":1}").unwrap();
    storage.upsert_window_session("w2", "{\"b\":2}").unwrap();
    // An overwrite updates the same row (no new rows), and the last touched window is last.
    storage.upsert_window_session("w1", "{\"a\":11}").unwrap();
    let live = storage.claim_window_sessions().unwrap();
    assert_eq!(
        live,
        vec![
            ("w2".to_string(), "{\"b\":2}".to_string()),
            ("w1".to_string(), "{\"a\":11}".to_string()),
        ]
    );

    // Close w1 → only w2 is live. A late upsert after closing must not bring w1 back to life.
    storage.mark_window_session_closed("w1").unwrap();
    storage.upsert_window_session("w1", "{\"a\":12}").unwrap();
    let live = storage.claim_window_sessions().unwrap();
    assert_eq!(live, vec![("w2".to_string(), "{\"b\":2}".to_string())]);

    // Close w2 too → no live rows → only the last closed window w2 is returned and restored to live
    // (w1 closed row has been cleaned up).
    storage.mark_window_session_closed("w2").unwrap();
    let fallback = storage.claim_window_sessions().unwrap();
    assert_eq!(fallback, vec![("w2".to_string(), "{\"b\":2}".to_string())]);
    let live = storage.claim_window_sessions().unwrap();
    assert_eq!(live, vec![("w2".to_string(), "{\"b\":2}".to_string())]);

    // Rows accumulated by repeated argument launches and ⌘Q: keep live only the windows open at ⌘Q time.
    storage.upsert_window_session("old1", "{}").unwrap();
    storage.upsert_window_session("old2", "{}").unwrap();
    storage.upsert_window_session("w3", "{\"c\":3}").unwrap();
    storage
        .retain_window_sessions(&["w2".to_string(), "w3".to_string()])
        .unwrap();
    let live = storage.claim_window_sessions().unwrap();
    assert_eq!(
        live,
        vec![
            ("w2".to_string(), "{\"b\":2}".to_string()),
            ("w3".to_string(), "{\"c\":3}".to_string()),
        ]
    );

    drop(storage);
    let _ = std::fs::remove_file(&path);
}
