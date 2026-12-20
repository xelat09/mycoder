use super::*;
use crate::test_support::scratch;

/// Watch events arrive with paths of files **under ignored directories** (e.g., `target/debug/x.d`).
/// The directory rule `/target/` doesn't match that path itself, so walk parents to decide.
/// Otherwise every cargo build triggers a tree rebuild + git status spam (notably on Windows).
#[test]
fn is_ignored_covers_files_under_ignored_directories() {
    let root = std::env::temp_dir().join("mycoder-is-ignored-test");
    let worktree = Worktree::trusted(LocalHost::shared(), root.clone());
    worktree.set_ignore_source("/target/\n*.log\n");
    assert!(worktree.is_ignored(&root.join("target")));
    assert!(worktree.is_ignored(&root.join("target").join("debug").join("deps").join("x.d")));
    assert!(worktree.is_ignored(&root.join("src").join("a.log")));
    assert!(!worktree.is_ignored(&root.join("src").join("main.rs")));
    // No panic for paths outside the root (another drive or sibling directory).
    assert!(!worktree.is_ignored(&std::env::temp_dir().join("elsewhere").join("x.rs")));
}

#[test]
fn scans_sorted_and_marks_gitignore_dimmed() {
    let root = scratch("scan");
    std::fs::create_dir_all(root.join("src")).unwrap();
    std::fs::create_dir_all(root.join("target")).unwrap();
    std::fs::create_dir_all(root.join(".git")).unwrap();
    std::fs::write(root.join("main.rs"), "").unwrap();
    std::fs::write(root.join("build.log"), "").unwrap();
    std::fs::write(root.join(".gitignore"), "target/\n*.log\n").unwrap();

    let worktree = Worktree::new(&root).unwrap();
    let entries = worktree.read_root().unwrap();
    let find = |name: &str| entries.iter().find(|entry| entry.name == name);

    // Tracked entries have ignored=false
    assert_eq!(find("src").map(|entry| entry.ignored), Some(false));
    assert_eq!(find("main.rs").map(|entry| entry.ignored), Some(false));
    // Gitignored entries aren't excluded; ignored=true (shown dimmed)
    assert_eq!(
        find("target").map(|entry| entry.ignored),
        Some(true),
        "ignored dir is shown, dimmed"
    );
    assert_eq!(
        find("build.log").map(|entry| entry.ignored),
        Some(true),
        "ignored glob is shown, dimmed"
    );
    // .git is always excluded
    assert!(find(".git").is_none(), "exclude .git");
    // Directories first (src and target; src comes first by name)
    assert_eq!(
        entries.first().map(|entry| entry.name.as_str()),
        Some("src")
    );

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn name_is_root_basename() {
    let root = scratch("name");
    std::fs::create_dir_all(&root).unwrap();
    let worktree = Worktree::new(&root).unwrap();
    assert!(worktree.name().starts_with("mycoder_project_name_"));
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn all_files_walks_recursively_respecting_gitignore() {
    let root = scratch("allfiles");
    std::fs::create_dir_all(root.join("src")).unwrap();
    std::fs::create_dir_all(root.join("target")).unwrap();
    std::fs::write(root.join("src/main.rs"), "").unwrap();
    std::fs::write(root.join("README.md"), "").unwrap();
    std::fs::write(root.join("target/out.o"), "").unwrap();
    std::fs::write(root.join(".gitignore"), "target/\n").unwrap();

    let worktree = Worktree::new(&root).unwrap();
    let relatives: Vec<String> = worktree
        .all_files(1000)
        .into_iter()
        .map(|(_, r)| r)
        .collect();
    assert!(relatives.contains(&"src/main.rs".to_string()));
    assert!(relatives.contains(&"README.md".to_string()));
    assert!(
        !relatives.iter().any(|r| r.contains("target")),
        "exclude gitignored target"
    );
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn natural_order_compares_numbers_by_value() {
    let mut names = vec![
        "file10.rs",
        "file2.rs",
        "File1.rs",
        "100",
        "99",
        "9",
        "a",
        "a01",
        "a1",
        "b",
    ];
    names.sort_by(|left, right| natural_name_cmp(left, right));
    assert_eq!(
        names,
        vec![
            "9",
            "99",
            "100",
            "a",
            "a1",
            "a01",
            "b",
            "File1.rs",
            "file2.rs",
            "file10.rs"
        ]
    );
    // Names differing only in case still have a fixed order (no shifting on reload).
    assert_eq!(
        natural_name_cmp("README", "readme"),
        std::cmp::Ordering::Less
    );
    // Works even with more digits than u64 can hold.
    assert_eq!(
        natural_name_cmp("v99999999999999999999", "v100000000000000000000"),
        std::cmp::Ordering::Less
    );
}

#[test]
fn tree_lists_folders_first_in_natural_order() {
    let root = scratch("natural");
    std::fs::create_dir_all(root.join("dir10")).unwrap();
    std::fs::create_dir_all(root.join("dir9")).unwrap();
    for name in ["file10.rs", "file2.rs", "file1.rs"] {
        std::fs::write(root.join(name), "").unwrap();
    }
    let worktree = Worktree::new(&root).unwrap();
    let names: Vec<String> = worktree
        .read_root()
        .unwrap()
        .into_iter()
        .map(|entry| entry.name)
        .collect();
    assert_eq!(
        names,
        vec!["dir9", "dir10", "file1.rs", "file2.rs", "file10.rs"]
    );
    let _ = std::fs::remove_dir_all(&root);
}

/// ⌘P's second pass: only files that didn't appear in the first pass (gitignore-aware), shallowest first.
#[test]
fn ignored_files_appear_only_in_the_second_pass() {
    let root = scratch("ignored-pass");
    std::fs::create_dir_all(root.join("src")).unwrap();
    std::fs::create_dir_all(root.join("build/deep/deeper")).unwrap();
    std::fs::create_dir_all(root.join(".git")).unwrap();
    std::fs::write(root.join("src/main.rs"), "").unwrap();
    std::fs::write(root.join(".env"), "").unwrap();
    std::fs::write(root.join("app.log"), "").unwrap();
    std::fs::write(root.join("build/deep/deeper/out.js"), "").unwrap();
    std::fs::write(root.join(".git/HEAD"), "").unwrap();
    std::fs::write(root.join(".gitignore"), ".env\n*.log\nbuild/\n").unwrap();

    let first = all_files_on(&LocalHost, &root, 1000);
    let first_relatives: Vec<&str> = first
        .iter()
        .map(|(_, relative)| relative.as_str())
        .collect();
    assert!(first_relatives.contains(&"src/main.rs"));
    for ignored in [".env", "app.log", "build/deep/deeper/out.js"] {
        assert!(
            !first_relatives.contains(&ignored),
            "first pass doesn't show ignored file {ignored}"
        );
    }

    let listed: std::collections::HashSet<PathBuf> =
        first.into_iter().map(|(path, _)| path).collect();
    let second: Vec<String> = ignored_files_local(&root, &listed, 1000)
        .into_iter()
        .map(|(_, relative)| relative)
        .collect();
    assert_eq!(
        second,
        vec![".env", "app.log", "build/deep/deeper/out.js"],
        "only ignored files, shallowest first (don't traverse .git)"
    );
    assert_eq!(ignored_files_local(&root, &listed, 1).len(), 1, "limit");
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn missing_directory_errors() {
    assert!(Worktree::new("/no/such/dir/mycoder-xyz").is_err());
}
