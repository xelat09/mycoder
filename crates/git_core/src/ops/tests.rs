use super::*;

fn git(root: &Path, args: &[&str]) -> bool {
    std::process::Command::new("git")
        .current_dir(root)
        .args(args)
        .env("GIT_AUTHOR_NAME", "t")
        .env("GIT_AUTHOR_EMAIL", "t@example.com")
        .env("GIT_COMMITTER_NAME", "t")
        .env("GIT_COMMITTER_EMAIL", "t@example.com")
        .output()
        .map(|output| output.status.success())
        .unwrap_or(false)
}

fn cached_diff(root: &Path) -> String {
    let output = std::process::Command::new("git")
        .current_dir(root)
        .args(["diff", "--cached", "--", "a.txt"])
        .output()
        .unwrap();
    String::from_utf8_lossy(&output.stdout).into_owned()
}

#[test]
fn stages_and_unstages_one_hunk() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    if !git(root, &["init", "-q"]) {
        return; // no git in this environment
    }
    std::fs::write(root.join("a.txt"), "1\n2\n3\n4\n5\n").unwrap();
    assert!(git(root, &["add", "-A"]));
    assert!(git(root, &["commit", "-qm", "init"]));
    std::fs::write(root.join("a.txt"), "1\n2\nthree\n4\n5\n").unwrap();

    let patch = "diff --git a/a.txt b/a.txt\n--- a/a.txt\n+++ b/a.txt\n@@ -1,5 +1,5 @@\n 1\n 2\n-3\n+three\n 4\n 5\n";
    let host = host::LocalHost::shared();
    apply_to_index(host.as_ref(), root, patch.as_bytes()).unwrap();
    let staged = cached_diff(root);
    assert!(
        staged.contains("-3") && staged.contains("+three"),
        "{staged}"
    );
    // The working tree keeps the edit.
    assert_eq!(
        std::fs::read_to_string(root.join("a.txt")).unwrap(),
        "1\n2\nthree\n4\n5\n"
    );

    apply_to_index_reverse(host.as_ref(), root, patch.as_bytes()).unwrap();
    assert!(cached_diff(root).trim().is_empty(), "index restored");
}

#[test]
fn pushes_up_to_a_commit() {
    let dir = tempfile::tempdir().unwrap();
    let work = dir.path().join("work");
    std::fs::create_dir_all(&work).unwrap();
    let remote = dir.path().join("remote.git");
    let git = |cwd: &Path, args: &[&str]| {
        std::process::Command::new("git")
            .current_dir(cwd)
            .args(args)
            .env("GIT_AUTHOR_NAME", "t")
            .env("GIT_AUTHOR_EMAIL", "t@example.com")
            .env("GIT_COMMITTER_NAME", "t")
            .env("GIT_COMMITTER_EMAIL", "t@example.com")
            .output()
            .map(|output| output.status.success())
            .unwrap_or(false)
    };
    if !git(
        dir.path(),
        &["init", "-q", "--bare", remote.to_str().unwrap()],
    ) || !git(&work, &["init", "-q"])
    {
        return; // no git in this environment
    }
    assert!(git(&work, &["checkout", "-q", "-b", "main"]));
    std::fs::write(work.join("a.txt"), "one\n").unwrap();
    assert!(git(&work, &["add", "-A"]) && git(&work, &["commit", "-qm", "one"]));
    assert!(git(
        &work,
        &["remote", "add", "origin", remote.to_str().unwrap()]
    ));
    assert!(git(&work, &["push", "-q", "-u", "origin", "main"]));

    std::fs::write(work.join("a.txt"), "two\n").unwrap();
    assert!(git(&work, &["commit", "-qam", "two"]));
    let second = String::from_utf8_lossy(
        &std::process::Command::new("git")
            .current_dir(&work)
            .args(["rev-parse", "HEAD"])
            .output()
            .unwrap()
            .stdout,
    )
    .trim()
    .to_string();

    let host = host::LocalHost::shared();
    push_up_to(host.as_ref(), &work, &second).unwrap();
    let remote_head = std::process::Command::new("git")
        .current_dir(&remote)
        .args(["rev-parse", "main"])
        .output()
        .unwrap();
    assert_eq!(
        String::from_utf8_lossy(&remote_head.stdout).trim(),
        second,
        "the upstream branch moved to the selected commit"
    );

    // An older commit is not a fast-forward: Git must refuse it.
    let first = format!("{second}~1");
    assert!(push_up_to(host.as_ref(), &work, &first).is_err());
}

#[test]
fn interactive_rebase_follows_the_todo() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    if !git(root, &["init", "-q"]) {
        return; // no git in this environment
    }
    // The rebase runs outside the helper below, so give the repository its own
    // identity: CI has no global user.name / user.email to create commits with.
    assert!(git(root, &["config", "user.name", "t"]));
    assert!(git(root, &["config", "user.email", "t@example.com"]));
    assert!(git(root, &["commit", "-q", "--allow-empty", "-m", "base"]));
    for (file, content) in [("a.txt", "a\n"), ("b.txt", "b\n"), ("c.txt", "c\n")] {
        std::fs::write(root.join(file), content).unwrap();
        assert!(git(root, &["add", "-A"]));
        assert!(git(root, &["commit", "-qm", file]));
    }
    let base = String::from_utf8_lossy(
        &std::process::Command::new("git")
            .current_dir(root)
            .args(["rev-parse", "HEAD~3"])
            .output()
            .unwrap()
            .stdout,
    )
    .trim()
    .to_string();

    let output = std::process::Command::new("git")
        .current_dir(root)
        .args(["rev-list", "--reverse", "HEAD~3..HEAD"])
        .output()
        .unwrap();
    let oids: Vec<String> = String::from_utf8_lossy(&output.stdout)
        .lines()
        .map(str::to_string)
        .collect();
    assert_eq!(oids.len(), 3);
    let todo = vec![
        ("pick".to_string(), oids[0].clone()),
        ("squash".to_string(), oids[1].clone()),
        ("pick".to_string(), oids[2].clone()),
    ];
    let host = host::LocalHost::shared();
    interactive_rebase(host.as_ref(), root, "HEAD~3", &todo).unwrap();

    let count = std::process::Command::new("git")
        .current_dir(root)
        .args(["rev-list", "--count", &format!("{base}..HEAD")])
        .output()
        .unwrap();
    assert_eq!(String::from_utf8_lossy(&count.stdout).trim(), "2");
    for file in ["a.txt", "b.txt", "c.txt"] {
        assert!(root.join(file).exists(), "{file} survived the rebase");
    }
}
