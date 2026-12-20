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
