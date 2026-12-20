use super::*;

/// The overlap line (2026-10-03): how status XY is split, and that untracked files are compared only against "paths the integration adds"
/// (same paths, and file-vs-folder conflicts).
#[test]
fn overlap_is_drawn_where_git_merge_refuses() {
    let local = parse_local_changes(
        "?? u.txt\0 M m.txt\0 D d.txt\0 T t.txt\0M  s.txt\0MM both.txt\0 A ita.txt\0UU c.txt\0!! ignored\0",
    );
    assert_eq!(local.staged, ["s.txt", "both.txt", "ita.txt", "c.txt"]);
    assert_eq!(local.unstaged, ["m.txt", "d.txt", "t.txt"]);
    assert_eq!(local.untracked, ["u.txt"]);

    let touches = IntegrationTouches {
        paths: [
            "m.txt",
            "modified.txt",
            "added.txt",
            "dir/new.txt",
            "file",
            "nested/README.md",
        ]
        .map(String::from)
        .into(),
        added: ["added.txt", "dir/new.txt", "file", "nested/README.md"]
            .map(String::from)
            .into(),
    };
    let local = LocalChanges {
        staged: Vec::new(),
        unstaged: vec!["m.txt".into(), "d.txt".into()],
        untracked: [
            "added.txt",      // integration adds a file at the same path
            "dir",            // a file sits where integration creates `dir/`
            "file/inner.txt", // a folder sits where integration adds a file
            "nested/",        // integration adds a file inside a nested repo (shown as a folder)
            "dir/mine.txt",   // another file in the same folder
            "di",             // only the name prefix matches
            "other-nested/",  // nested repo unrelated to the integration
            "modified.txt",   // a path the integration changes rather than adds
        ]
        .map(String::from)
        .into(),
    };
    assert_eq!(
        overlapping_local_changes(&local, &touches),
        ["added.txt", "dir", "file/inner.txt", "m.txt", "nested/"]
    );
}
