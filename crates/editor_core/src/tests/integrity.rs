use super::*;

// ── Data integrity (M13 release prep: "work disappearing" bugs are unacceptable even in beta) ──

#[test]
fn async_save_rejects_external_change_between_prepare_and_write() {
    let path = temp_path("async-conflict");
    std::fs::write(&path, "original").unwrap();
    let mut buffer = Buffer::from_file(&path).unwrap();
    buffer.set_selections(vec![Selection::new(0, buffer.len_bytes())]);
    buffer.insert("mine");

    let pending = buffer.prepare_save().unwrap();
    // An external change between prepare and write (also changes the length, so the revision
    // definitely mismatches).
    std::fs::write(&path, "external change!").unwrap();

    let error = pending.write().unwrap_err();
    assert!(
        format!("{error:#}").contains("Save conflict"),
        "should be a conflict error: {error:#}"
    );
    // The external content isn't overwritten and the buffer stays dirty, so neither side's work
    // is lost.
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "external change!");
    assert!(buffer.is_dirty());
    assert_eq!(buffer.text(), "mine");
    // Equivalent to the warning bar's "Reload" → normal saves work after that.
    buffer.reload().unwrap();
    assert_eq!(buffer.text(), "external change!");
    let _ = std::fs::remove_file(&path);
}

#[test]
fn reload_on_deleted_file_errors_and_keeps_buffer() {
    let path = temp_path("reload-deleted");
    std::fs::write(&path, "keep me").unwrap();
    let mut buffer = Buffer::from_file(&path).unwrap();
    buffer.set_selections(vec![Selection::cursor(buffer.len_bytes())]);
    buffer.insert("!");
    std::fs::remove_file(&path).unwrap();

    // Reload fails but unsaved edits aren't lost (dirty stays set).
    assert!(buffer.reload().is_err());
    assert_eq!(buffer.text(), "keep me!");
    assert!(buffer.is_dirty());
    // Save can write back to the deleted path (treated as a new file), rescuing the work.
    buffer.save().unwrap();
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "keep me!");
    let _ = std::fs::remove_file(&path);
}

#[test]
fn save_as_binds_conflict_detection_to_new_file() {
    let original = temp_path("save-as-bind-a");
    let target = temp_path("save-as-bind-b");
    std::fs::write(&original, "one").unwrap();
    let mut buffer = Buffer::from_file(&original).unwrap();
    buffer.set_selections(vec![Selection::cursor(3)]);
    buffer.insert(" two");
    buffer.save_as(&target).unwrap();
    assert!(!buffer.is_dirty());

    // Future conflict detection now applies to the new file (target).
    buffer.insert(" three");
    std::fs::write(&target, "external on target!!").unwrap();
    let error = buffer.save().unwrap_err();
    assert!(format!("{error:#}").contains("Save conflict"));
    assert_eq!(
        std::fs::read_to_string(&target).unwrap(),
        "external on target!!"
    );
    // The original file is untouched after save_as.
    assert_eq!(std::fs::read_to_string(&original).unwrap(), "one");
    let _ = std::fs::remove_file(&original);
    let _ = std::fs::remove_file(&target);
}
