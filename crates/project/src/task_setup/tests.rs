use super::*;
use crate::git::ops::remove_worktree_on;
use crate::task::{create_task_with_on, TaskStart};
use crate::test_support::scratch;
use host::LocalHost;
use host::{CommandOutput, CommandSpec};

/// O22: worktree size. The local walker sums file lengths; `du` returns at least that.
#[test]
fn worktree_sizes_are_measured() {
    let base = scratch("disk_usage");
    std::fs::create_dir_all(base.join("nested/deeper")).unwrap();
    std::fs::write(base.join("a.bin"), vec![0u8; 64 * 1024]).unwrap();
    std::fs::write(base.join("nested/deeper/b.bin"), vec![0u8; 32 * 1024]).unwrap();
    assert_eq!(local_tree_size(&base), 96 * 1024);
    let measured = disk_usage_on(&LocalHost, &base).expect("can measure");
    assert!(measured >= 96 * 1024, "{measured}");
    assert_eq!(
        disk_usage_on(&LocalHost, &base.join("nowhere")),
        None,
        "can't measure a missing folder"
    );
    let _ = std::fs::remove_dir_all(&base);
}

/// O20 / A24: if the repo has `task_sparse`, a new Task checks out only those folders (and root files).
/// The integration target is untouched. Same for worktrees of existing branches. Discard malformed entries.
#[test]
fn task_worktrees_follow_the_repository_sparse_list() {
    let base = scratch("task_sparse");
    let root = base.join("repo");
    for dir in ["web/src", "api/src", "docs", ".mycoder"] {
        std::fs::create_dir_all(root.join(dir)).unwrap();
    }
    let git = |args: &[&str]| {
        child_process::command("git")
            .current_dir(&root)
            .args(["-c", "user.email=t@t", "-c", "user.name=t"])
            .args(args)
            .output()
            .unwrap()
    };
    if !git(&["init", "-q", "-b", "main"]).status.success() {
        return;
    }
    std::fs::write(root.join("web/src/a.txt"), "a\n").unwrap();
    std::fs::write(root.join("api/src/b.txt"), "b\n").unwrap();
    std::fs::write(root.join("docs/c.md"), "c\n").unwrap();
    std::fs::write(root.join("README.md"), "r\n").unwrap();
    std::fs::write(
        root.join(".mycoder/settings.json"),
        r#"{ "task_sparse": ["web", "/docs/", "../evil", "-x", " "] }"#,
    )
    .unwrap();
    git(&["add", "-A"]);
    git(&["commit", "-qm", "base"]);
    assert_eq!(
        repository_task_sparse_on(&LocalHost, &root),
        vec!["web".to_string(), "docs".to_string()],
        "drop leading/trailing /, .., entries starting with -, and empty ones"
    );

    let (target, _, failure) =
        create_task_with_on(&LocalHost, &root, "Sparse", &TaskStart::default()).unwrap();
    assert_eq!(failure, None);
    assert!(target.join("web/src/a.txt").exists());
    assert!(target.join("docs/c.md").exists());
    assert!(target.join("README.md").exists(), "check out root files");
    assert!(
        !target.join("api").exists(),
        "don't check out folders not listed"
    );
    assert!(
        root.join("api/src/b.txt").exists(),
        "integration target is untouched"
    );
    let status = child_process::command("git")
        .current_dir(&target)
        .args(["status", "--porcelain"])
        .output()
        .unwrap();
    assert!(status.stdout.is_empty(), "clean after checkout");

    git(&["branch", "feature/old"]);
    let existing = TaskStart {
        branch: Some("feature/old".to_string()),
        ..TaskStart::default()
    };
    let (target, _, _) = create_task_with_on(&LocalHost, &root, "x", &existing).unwrap();
    assert!(target.join("web/src/a.txt").exists());
    assert!(
        !target.join("api").exists(),
        "existing branches behave the same"
    );
    std::fs::remove_dir_all(&base).ok();
}

/// O20: bring into a new Task only files listed in `.worktreeinclude` and ignored by git.
#[test]
fn worktree_include_brings_ignored_files_into_new_tasks() {
    let base = scratch("worktree_include");
    let root = base.join("repo");
    std::fs::create_dir_all(root.join("secrets")).unwrap();
    std::fs::create_dir_all(root.join("build")).unwrap();
    let git = |args: &[&str]| {
        child_process::command("git")
            .current_dir(&root)
            .args(["-c", "user.email=t@t", "-c", "user.name=t"])
            .args(args)
            .output()
            .unwrap()
    };
    if !git(&["init", "-q", "-b", "main"]).status.success() {
        return;
    }
    std::fs::write(root.join(".gitignore"), ".env\nsecrets/\nbuild/\n*.log\n").unwrap();
    std::fs::write(
        root.join(".worktreeinclude"),
        // Same rules as `.gitignore`: to re-include with negation, write `secrets/*` rather than the whole parent directory.
        "# Bring into Task\n.env\nsecrets/*\nnotes.txt\n!secrets/skip.json\n",
    )
    .unwrap();
    std::fs::write(root.join("a.txt"), "1\n").unwrap();
    git(&["add", "-A"]);
    git(&["commit", "-qm", "first"]);
    std::fs::write(root.join(".env"), "TOKEN=local\n").unwrap();
    std::fs::write(root.join("secrets/key.json"), "{}\n").unwrap();
    std::fs::write(root.join("secrets/skip.json"), "{}\n").unwrap();
    std::fs::write(root.join("build/out.bin"), "bin").unwrap();
    std::fs::write(root.join("debug.log"), "log").unwrap();
    // Unignored untracked (work-in-progress) files aren't brought in even if listed in `.worktreeinclude`.
    std::fs::write(root.join("notes.txt"), "draft").unwrap();

    let (target, _branch, failure) =
        create_task_with_on(&LocalHost, &root, "Use env", &TaskStart::default()).unwrap();
    assert_eq!(failure, None);
    assert_eq!(
        std::fs::read_to_string(target.join(".env")).unwrap(),
        "TOKEN=local\n"
    );
    assert!(target.join("secrets/key.json").exists());
    assert!(
        !target.join("secrets/skip.json").exists(),
        "negation (!) works too"
    );
    assert!(
        !target.join("build/out.bin").exists(),
        "don't copy unlisted files"
    );
    assert!(!target.join("debug.log").exists());
    assert!(
        !target.join("notes.txt").exists(),
        "don't copy unignored files"
    );

    // Don't overwrite existing files; count and skip files over the limit.
    let second = base.join("second");
    std::fs::create_dir_all(&second).unwrap();
    std::fs::write(second.join(".env"), "TOKEN=mine\n").unwrap();
    let result = copy_worktree_includes_within_on(&LocalHost, &root, &second, 1, u64::MAX).unwrap();
    assert_eq!(result.already_there, 1);
    assert_eq!(result.copied, vec![PathBuf::from("secrets/key.json")]);
    assert_eq!(result.over_limit, 0);
    assert_eq!(
        std::fs::read_to_string(second.join(".env")).unwrap(),
        "TOKEN=mine\n"
    );
    let third = base.join("third");
    std::fs::create_dir_all(&third).unwrap();
    let result = copy_worktree_includes_within_on(&LocalHost, &root, &third, 1, u64::MAX).unwrap();
    assert_eq!(result.copied.len(), 1);
    assert_eq!(result.over_limit, 1, "file-count limit");

    // Do nothing if `.worktreeinclude` is missing.
    std::fs::remove_file(root.join(".worktreeinclude")).unwrap();
    let fourth = base.join("fourth");
    std::fs::create_dir_all(&fourth).unwrap();
    assert_eq!(
        copy_worktree_includes_on(&LocalHost, &root, &fourth).unwrap(),
        WorktreeIncludes::default()
    );
    std::fs::remove_dir_all(&base).ok();
}

/// O20, A05: `task_shared` folders are placed in a new Task as links to the same folders in the integration target.
/// A `node_modules/` pattern doesn't ignore the link itself, so ignore it via `info/exclude` to keep the Task's
/// `git status` clean. Same on retry. Don't leave links git doesn't ignore. Even after removing the worktree,
/// the target's contents remain. Unix only (symlinks need privileges on Windows).
#[cfg(unix)]
#[test]
fn shared_folders_are_linked_into_new_tasks_and_kept_out_of_git() {
    let base = scratch("task_shared");
    let root = base.join("repo");
    std::fs::create_dir_all(root.join("node_modules/pkg")).unwrap();
    std::fs::create_dir_all(root.join("tracked")).unwrap();
    std::fs::create_dir_all(root.join(".mycoder")).unwrap();
    let git_in = |dir: &Path, args: &[&str]| {
        child_process::command("git")
            .current_dir(dir)
            .args(["-c", "user.email=t@t", "-c", "user.name=t"])
            .args(args)
            .output()
            .unwrap()
    };
    if !git_in(&root, &["init", "-q", "-b", "main"])
        .status
        .success()
    {
        return;
    }
    std::fs::write(root.join(".gitignore"), "node_modules/\n").unwrap();
    std::fs::write(
        root.join(".mycoder/settings.json"),
        r#"{ "task_shared": ["node_modules", "tracked", "missing", "../evil", ".git/hooks"] }"#,
    )
    .unwrap();
    std::fs::write(root.join("tracked/a.txt"), "1\n").unwrap();
    git_in(&root, &["add", "-A"]);
    git_in(&root, &["commit", "-qm", "first"]);
    std::fs::write(
        root.join("node_modules/pkg/index.js"),
        "module.exports = 1;\n",
    )
    .unwrap();
    assert_eq!(
        repository_task_shared_on(&LocalHost, &root),
        vec!["node_modules", "tracked", "missing"],
        "don't read `..` or anything under `.git`"
    );

    let (target, branch, failure) =
        create_task_with_on(&LocalHost, &root, "Share deps", &TaskStart::default()).unwrap();
    assert_eq!(failure, None);
    let link = target.join("node_modules");
    assert!(link.symlink_metadata().unwrap().file_type().is_symlink());
    assert_eq!(
        std::fs::read_link(&link).unwrap(),
        root.join("node_modules")
    );
    assert_eq!(
        std::fs::read_to_string(link.join("pkg/index.js")).unwrap(),
        "module.exports = 1;\n",
        "same contents as the integration target"
    );
    assert!(
        !target
            .join("tracked")
            .symlink_metadata()
            .unwrap()
            .file_type()
            .is_symlink(),
        "tracked folders stay as checked out"
    );
    assert!(!target.join("missing").exists());
    let status = git_in(&target, &["status", "--porcelain"]);
    assert_eq!(
        String::from_utf8_lossy(&status.stdout),
        "",
        "the link doesn't appear in git status (isn't committed)"
    );

    // Retry (re-run prep): don't re-place the link or write to info/exclude twice.
    prepare_task_worktree_on(&LocalHost, &root, &target, &branch, false).unwrap();
    let exclude = std::fs::read_to_string(root.join(".git/info/exclude")).unwrap();
    assert_eq!(exclude.matches("/node_modules").count(), 1);
    assert_eq!(exclude.matches(SHARED_EXCLUDE_HEADER).count(), 1);

    // If `.gitignore`'s `!` wins and the link can't be ignored, remove it and return an error.
    std::fs::write(root.join(".gitignore"), "!node_modules\nnode_modules/\n").unwrap();
    git_in(&root, &["commit", "-qam", "negate"]);
    let (other, _, failure) =
        create_task_with_on(&LocalHost, &root, "Negated", &TaskStart::default()).unwrap();
    assert!(
        failure.is_some_and(|failure| failure.contains("task_shared")),
        "report as a failure"
    );
    assert!(
        other.join("node_modules").symlink_metadata().is_err(),
        "don't leave links git doesn't ignore"
    );

    // Since the link is ignored, it can be removed without force (same as cleanup). The target (integration contents) remains.
    remove_worktree_on(&LocalHost, &root, &target, false).expect("treated as clean");
    assert!(root.join("node_modules/pkg/index.js").exists());
    std::fs::remove_dir_all(&base).ok();
}

/// A local host that refuses commands with a cwd outside the opened root, writes outside the root, and metadata
/// whose followed path lands outside the root.
#[cfg(unix)]
struct ScopedHost {
    root: PathBuf,
}

#[cfg(unix)]
impl ScopedHost {
    fn inside(&self, path: &Path) -> Result<()> {
        anyhow::ensure!(
            path.starts_with(&self.root),
            "path is outside remote project: {}",
            path.display()
        );
        Ok(())
    }
}

#[cfg(unix)]
impl Host for ScopedHost {
    fn id(&self) -> &str {
        "scoped"
    }
    fn display_name(&self) -> &str {
        "scoped"
    }
    fn host_for_project(&self, path: &Path) -> Result<std::sync::Arc<dyn Host>> {
        Ok(std::sync::Arc::new(ScopedHost {
            root: path.to_path_buf(),
        }))
    }
    fn canonicalize(&self, path: &Path) -> Result<PathBuf> {
        LocalHost.canonicalize(path)
    }
    fn metadata(&self, path: &Path) -> Result<host::HostMetadata> {
        // Like the remote host, check inside/outside the root after following links.
        self.inside(&std::fs::canonicalize(path)?)?;
        LocalHost.metadata(path)
    }
    fn read_dir(&self, path: &Path) -> Result<Vec<host::HostEntry>> {
        self.inside(path)?;
        LocalHost.read_dir(path)
    }
    fn read_file(&self, path: &Path) -> Result<host::FileContent> {
        self.inside(path)?;
        LocalHost.read_file(path)
    }
    fn write_file(
        &self,
        path: &Path,
        bytes: &[u8],
        condition: host::WriteCondition,
    ) -> Result<host::FileRevision> {
        self.inside(path)?;
        LocalHost.write_file(path, bytes, condition)
    }
    fn list_files(&self, root: &Path, limit: usize) -> Result<Vec<PathBuf>> {
        self.inside(root)?;
        LocalHost.list_files(root, limit)
    }
    fn search_project(
        &self,
        root: &Path,
        spec: &host::TextSearchSpec,
        file_limit: usize,
    ) -> Result<Vec<host::TextSearchHit>> {
        self.inside(root)?;
        LocalHost.search_project(root, spec, file_limit)
    }
    fn run_command(&self, spec: &CommandSpec) -> Result<CommandOutput> {
        self.inside(&spec.cwd)?;
        LocalHost.run_command(spec)
    }
    fn spawn_process(&self, spec: &CommandSpec) -> Result<host::HostProcess> {
        self.inside(&spec.cwd)?;
        LocalHost.spawn_process(spec)
    }
    fn terminal_launch(&self, cwd: &Path) -> Result<Option<host::TerminalLaunch>> {
        LocalHost.terminal_launch(cwd)
    }
}

/// O20: Task setup works even with a host confined to the opened root (commands inside the Task worktree use the Task's host,
/// while `info/exclude` uses the integration target's host). On retry, find already-placed links
/// without following them and don't place them again.
#[cfg(unix)]
#[test]
fn task_preparation_works_through_a_host_scoped_to_the_repository() {
    let base = scratch("scoped_prepare");
    std::fs::create_dir_all(&base).unwrap();
    let base = std::fs::canonicalize(&base).unwrap();
    let root = base.join("repo");
    for folder in ["node_modules/pkg", "cache", "web", "api", ".mycoder"] {
        std::fs::create_dir_all(root.join(folder)).unwrap();
    }
    let git_in = |dir: &Path, args: &[&str]| {
        child_process::command("git")
            .current_dir(dir)
            .args(["-c", "user.email=t@t", "-c", "user.name=t"])
            .args(args)
            .output()
            .unwrap()
    };
    if !git_in(&root, &["init", "-q", "-b", "main"])
        .status
        .success()
    {
        return;
    }
    // Also ignore the setup script's marker (setup-ran) so git status shows only the links.
    std::fs::write(
        root.join(".gitignore"),
        "node_modules/\ncache/\nsetup-ran\n",
    )
    .unwrap();
    std::fs::write(
        root.join(".mycoder/settings.json"),
        r#"{ "task_shared": ["node_modules", "cache"], "task_sparse": ["web"] }"#,
    )
    .unwrap();
    std::fs::write(
        root.join(".mycoder/worktree-setup.sh"),
        "echo ran > \"$MYCODER_TASK_ROOT/web/setup-ran\"\n",
    )
    .unwrap();
    std::fs::write(root.join("web/a.txt"), "1\n").unwrap();
    std::fs::write(root.join("api/b.txt"), "2\n").unwrap();
    git_in(&root, &["add", "-A"]);
    git_in(&root, &["commit", "-qm", "first"]);
    std::fs::write(root.join("node_modules/pkg/index.js"), "1\n").unwrap();

    let host = ScopedHost { root: root.clone() };
    let (target, branch, failure) =
        create_task_with_on(&host, &root, "Scoped", &TaskStart::default()).unwrap();
    assert!(
        target.join("web/a.txt").exists(),
        "sparse uses the Task's host too"
    );
    assert!(!target.join("api").exists());
    assert!(
        target.join("web/setup-ran").exists(),
        "the setup script runs too"
    );
    assert_eq!(failure, None, "both links can be placed");
    assert!(target
        .join("node_modules")
        .symlink_metadata()
        .unwrap()
        .file_type()
        .is_symlink());
    assert!(target
        .join("cache")
        .symlink_metadata()
        .unwrap()
        .file_type()
        .is_symlink());
    let status = git_in(&target, &["status", "--porcelain"]);
    assert_eq!(
        String::from_utf8_lossy(&status.stdout),
        "",
        "placed links are gitignored"
    );

    // Retry: don't re-place either link.
    let host = ScopedHost { root: root.clone() };
    prepare_task_worktree_on(&host, &root, &target, &branch, false).expect("can retry");
    assert!(target
        .join("cache")
        .symlink_metadata()
        .unwrap()
        .file_type()
        .is_symlink());
    assert_eq!(
        String::from_utf8_lossy(&git_in(&target, &["status", "--porcelain"]).stdout),
        ""
    );
    assert!(
        !root.join("node_modules/node_modules").exists(),
        "don't place again inside a link"
    );
    std::fs::remove_dir_all(&base).ok();
}

/// O20: the setup script can be skipped for one run; a failed setup can be retried after fixing it.
/// Setup scripts run via POSIX shell, so unix only (local Windows has
/// `has_posix_shell` = false and returns "shell required" without running).
#[cfg(unix)]
#[test]
fn setup_can_be_skipped_and_retried() {
    let base = scratch("setup_retry");
    let root = base.join("repo");
    std::fs::create_dir_all(root.join(".mycoder")).unwrap();
    let git = |args: &[&str]| {
        child_process::command("git")
            .current_dir(&root)
            .args(["-c", "user.email=t@t", "-c", "user.name=t"])
            .args(args)
            .output()
            .unwrap()
    };
    if !git(&["init", "-q", "-b", "main"]).status.success() {
        return;
    }
    std::fs::write(root.join("a.txt"), "1\n").unwrap();
    git(&["add", "-A"]);
    git(&["commit", "-qm", "first"]);
    let script = worktree_setup_script(&root);
    std::fs::write(&script, "touch \"$MYCODER_TASK_ROOT/prepared\"\n").unwrap();

    let skip = TaskStart {
        skip_setup: true,
        ..TaskStart::default()
    };
    let (target, _, failure) = create_task_with_on(&LocalHost, &root, "Quick", &skip).unwrap();
    assert_eq!(failure, None);
    assert!(!target.join("prepared").exists(), "skipped");

    let (target, branch, failure) =
        create_task_with_on(&LocalHost, &root, "Normal", &TaskStart::default()).unwrap();
    assert_eq!(failure, None);
    assert!(target.join("prepared").exists(), "default runs it");

    std::fs::write(&script, "echo broken >&2\nexit 3\n").unwrap();
    let (target, branch_failed, failure) =
        create_task_with_on(&LocalHost, &root, "Broken", &TaskStart::default()).unwrap();
    let failure = failure.expect("returns the setup failure");
    assert!(failure.contains("broken"), "{failure}");
    // Fix it, then retry.
    std::fs::write(&script, "touch \"$MYCODER_TASK_ROOT/prepared\"\n").unwrap();
    prepare_task_worktree_on(&LocalHost, &root, &target, &branch_failed, true).unwrap();
    assert!(target.join("prepared").exists());
    assert!(!branch.is_empty());
    std::fs::remove_dir_all(&base).ok();
}
