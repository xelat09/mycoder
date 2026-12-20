use super::temp_db;
use crate::*;

#[test]
fn project_colors_round_trip() {
    let path = temp_db("projectcolors");
    let _ = std::fs::remove_file(&path);
    let storage = Storage::open(&path).unwrap();

    // Unregistered returns None; the bulk read is empty.
    assert_eq!(
        storage
            .project_color("local", "/Users/d/Work/mycoder")
            .unwrap(),
        None
    );
    assert!(storage.load_project_colors().unwrap().is_empty());
    storage
        .set_project_color("local", "/Users/d/Work/mycoder", 0xef4444)
        .unwrap();
    storage
        .set_project_color("gpu_box", "/home/dev/proj", 0x3b82f6)
        .unwrap();
    // The same path with a different scope is a different project.
    storage
        .set_project_color("gpu_spare", "/home/dev/proj", 0xa855f7)
        .unwrap();
    assert_eq!(
        storage
            .project_color("local", "/Users/d/Work/mycoder")
            .unwrap(),
        Some(0xef4444)
    );
    assert_eq!(
        storage.project_color("gpu_box", "/home/dev/proj").unwrap(),
        Some(0x3b82f6)
    );
    assert_eq!(
        storage
            .project_color("gpu_spare", "/home/dev/proj")
            .unwrap(),
        Some(0xa855f7)
    );
    // upsert (overwrite the same key).
    storage
        .set_project_color("local", "/Users/d/Work/mycoder", 0x22c55e)
        .unwrap();
    assert_eq!(
        storage
            .project_color("local", "/Users/d/Work/mycoder")
            .unwrap(),
        Some(0x22c55e)
    );
    let mut all = storage.load_project_colors().unwrap();
    all.sort();
    assert_eq!(
        all,
        vec![
            (
                "gpu_box".to_string(),
                "/home/dev/proj".to_string(),
                0x3b82f6
            ),
            (
                "gpu_spare".to_string(),
                "/home/dev/proj".to_string(),
                0xa855f7
            ),
            (
                "local".to_string(),
                "/Users/d/Work/mycoder".to_string(),
                0x22c55e
            ),
        ]
    );

    let _ = std::fs::remove_file(&path);
}

#[test]
fn local_projects_round_trip_and_forget() {
    let path = temp_db("local_projects");
    let _ = std::fs::remove_file(&path);
    let storage = Storage::open(&path).unwrap();

    // Unregistered is empty.
    assert!(storage.recent_local_projects().unwrap().is_empty());
    storage
        .record_local_project("/Users/d/Work/mycoder", "mycoder")
        .unwrap();
    storage
        .record_local_project("/Users/d/Work/blog", "blog")
        .unwrap();
    let recent = storage.recent_local_projects().unwrap();
    assert_eq!(recent.len(), 2);
    assert!(recent
        .iter()
        .any(|row| row.0 == "/Users/d/Work/mycoder" && row.1 == "mycoder"));
    // Re-recording the same path does not add a row; only name/opened_at are updated (upsert).
    storage
        .record_local_project("/Users/d/Work/mycoder", "mycoder")
        .unwrap();
    let recent2 = storage.recent_local_projects().unwrap();
    assert_eq!(recent2.len(), 2);
    assert!(recent2
        .iter()
        .any(|row| row.0 == "/Users/d/Work/mycoder" && row.1 == "mycoder"));

    // forget: removed from history.
    storage.forget_recent_project("/Users/d/Work/blog").unwrap();
    let after = storage.recent_local_projects().unwrap();
    assert_eq!(after.len(), 1);
    assert!(!after.iter().any(|row| row.0 == "/Users/d/Work/blog"));

    let _ = std::fs::remove_file(&path);
}
