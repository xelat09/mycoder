use super::temp_db;
use crate::checkpoints::sha256_hex;
use crate::*;
use std::path::{Path, PathBuf};

#[test]
fn sha256_matches_known_vectors() {
    assert_eq!(
        sha256_hex(b""),
        "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
    );
    assert_eq!(
        sha256_hex(b"abc"),
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
}

#[test]
fn checkpoint_round_trip_with_dedup() {
    let path = temp_db("checkpoint");
    let blobs = std::env::temp_dir().join(format!("mycoder_blobs_{}", std::process::id()));
    let _ = std::fs::remove_file(&path);
    let _ = std::fs::remove_dir_all(&blobs);
    let storage = Storage::open(&path).unwrap();

    let a = PathBuf::from("/proj/a.rs");
    let b = PathBuf::from("/proj/b.rs");
    let c = PathBuf::from("/proj/new.rs");
    let id1 = storage
        .save_checkpoint(
            "t1",
            "before turn 1",
            vec![
                (a.clone(), Some("A v1".to_string())),
                (b.clone(), Some("B v1".to_string())),
                (c.clone(), None), // did not exist at that time
            ],
            &blobs,
        )
        .unwrap();
    // Re-recording identical content does not add a blob (deduplication)
    let id2 = storage
        .save_checkpoint(
            "t1",
            "before turn 2",
            vec![(a.clone(), Some("A v1".to_string()))],
            &blobs,
        )
        .unwrap();
    assert!(id2 > id1);
    let blob_count = walkdir_count(&blobs);
    assert_eq!(blob_count, 2, "only two blobs: A v1 and B v1");

    let restored = storage.load_checkpoint(id1, &blobs).unwrap();
    assert_eq!(restored.len(), 3);
    assert!(restored
        .iter()
        .any(|(p, content)| p == &a && content.as_deref() == Some("A v1")));
    assert!(restored
        .iter()
        .any(|(p, content)| p == &c && content.is_none()));

    let list = storage.list_checkpoints("t1").unwrap();
    assert_eq!(list.len(), 2);
    assert_eq!(list[0].1, "before turn 2"); // newest first

    let _ = std::fs::remove_file(&path);
    let _ = std::fs::remove_dir_all(&blobs);
}

fn walkdir_count(dir: &Path) -> usize {
    let mut count = 0;
    if let Ok(entries) = std::fs::read_dir(dir) {
        for entry in entries.flatten() {
            if entry.path().is_dir() {
                count += walkdir_count(&entry.path());
            } else {
                count += 1;
            }
        }
    }
    count
}

/// The post-turn stamp is additive: old rows (no field) stay readable, and a stamped checkpoint
/// returns the pre-change contents plus the hashes of what the turn left on disk.
#[test]
fn checkpoint_stamp_round_trip() {
    let path = temp_db("checkpoint_stamp");
    let blobs = std::env::temp_dir().join(format!("mycoder_blobs_stamp_{}", std::process::id()));
    let _ = std::fs::remove_file(&path);
    let _ = std::fs::remove_dir_all(&blobs);
    let storage = Storage::open(&path).unwrap();

    let modified = PathBuf::from("/proj/modified.rs");
    let added = PathBuf::from("/proj/added.rs");
    let deleted = PathBuf::from("/proj/deleted.rs");
    let id = storage
        .save_checkpoint(
            "t1",
            "before turn",
            vec![
                (modified.clone(), Some("old".to_string())),
                (added.clone(), None),
                (deleted.clone(), Some("gone".to_string())),
            ],
            &blobs,
        )
        .unwrap();

    // Not stamped yet: the card still lists the files but cannot judge "changed since".
    let card = storage.load_checkpoint_card(id, &blobs).unwrap();
    assert!(!card.stamped);
    assert!(card.files.iter().all(|file| file.after.is_none()));

    storage
        .stamp_checkpoint(
            id,
            vec![
                (modified.clone(), Some("new".to_string())),
                (added.clone(), Some("created".to_string())),
                (deleted.clone(), None),
            ],
        )
        .unwrap();

    let card = storage.load_checkpoint_card(id, &blobs).unwrap();
    assert!(card.stamped);
    let file = |path: &Path| card.files.iter().find(|file| file.path == path).unwrap();
    assert_eq!(file(&modified).before.as_deref(), Some("old"));
    assert_eq!(
        file(&modified).after.as_deref(),
        Some(sha256_hex(b"new").as_str())
    );
    assert_eq!(file(&added).before, None);
    assert_eq!(
        file(&added).after.as_deref(),
        Some(sha256_hex(b"created").as_str())
    );
    assert_eq!(file(&deleted).before.as_deref(), Some("gone"));
    assert_eq!(file(&deleted).after, None, "absent after the turn");

    // A checkpoint that does not exist is an error, not an empty card.
    assert!(storage.stamp_checkpoint(id + 1, Vec::new()).is_err());
    assert!(storage.load_checkpoint_card(id + 1, &blobs).is_err());

    let _ = std::fs::remove_file(&path);
    let _ = std::fs::remove_dir_all(&blobs);
}

/// Old rows were written before the post-turn field existed; serde's default keeps them readable.
#[test]
fn checkpoint_rows_without_a_stamp_still_decode() {
    let row: crate::schema::CheckpointRow =
        serde_json::from_str(r#"{"thread_id":"t","label":"l","created_at":7}"#).unwrap();
    assert_eq!(row.thread_id, "t");
    assert!(row.post_turn.is_none());
}
