use super::*;

/// Notice when a writer didn't touch an unreadable settings.json: show which file plus the
/// reason.
#[test]
fn save_failure_names_the_unreadable_file_and_the_reason() {
    let dir = std::env::temp_dir().join(format!(
        "mycoder-settings-save-failure-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    let path = dir.join("settings.json");
    std::fs::create_dir_all(&dir).expect("mkdir");
    let broken = "{ \"theme\": \"mycoder-light\", }";
    std::fs::write(&path, broken).expect("seed");
    let error = persist_user_value(&path, "submit_on_enter", serde_json::Value::Bool(true))
        .expect_err("don't write to a broken file");
    let message = save_failure_message(&error);
    assert!(message.contains("settings.json"), "{message}");
    assert!(message.contains("trailing comma"), "{message}");
    assert_eq!(std::fs::read_to_string(&path).expect("read"), broken);

    // The project settings (where colors are saved) must be named recognizably as
    // `.mycoder/settings.json`.
    let project = dir.join(".mycoder").join("settings.json");
    std::fs::create_dir_all(project.parent().expect("parent")).expect("mkdir");
    std::fs::write(&project, "{ // note\n}").expect("seed");
    let error = persist_user_value(&project, "color", serde_json::json!("#ff0000"))
        .expect_err("don't write to a broken file");
    assert!(save_failure_message(&error).contains(".mycoder/settings.json"));

    // When the file was writable but the write failed, use a different message (with the
    // reason).
    let other = anyhow::anyhow!("disk full");
    assert!(save_failure_message(&other).contains("disk full"));
    let _ = std::fs::remove_dir_all(&dir);
}
