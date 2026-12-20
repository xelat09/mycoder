use super::*;

#[test]
fn blame_line_reads_real_history() {
    // Real blame on this repo's own committed file (verify author/date/summary composition).
    let repo = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap();
    let readme = repo.join("README.md");
    if !readme.exists() {
        return; // environment-dependent guard
    }
    let result = blame_line_on(host::LocalHost::shared().as_ref(), &readme, 1);
    let Some(line) = result else {
        return; // blame can fail on shallow clones, etc.
    };
    // Either "author, YYYY-MM-DD • summary" or Uncommitted.
    assert!(
        match &line {
            BlameLine::Uncommitted => true,
            BlameLine::Commit(text) => text.contains(" • ") && text.contains("-"),
        },
        "{line:?}"
    );
}

#[test]
fn unix_date_formats_known_values() {
    assert_eq!(format_unix_date(0), "1970-01-01");
    assert_eq!(format_unix_date(86_400), "1970-01-02");
    assert_eq!(format_unix_date(1_752_710_400), "2025-07-17"); // 2025-07-17T00:00:00Z
}
