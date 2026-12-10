//! project — filesystem scanning. GPUI-independent and testable.
//!
//! ARCHITECTURE §2: M3 uses **lazy read_dir** (reads immediate children on expansion) and
//! excludes `.git` and gitignored entries (using ripgrep's `ignore` crate).
//! File watching and incremental updates will be added later (M8/performance).
//!
//! ⌘P's "ignored files on the second pass" ([`ignored_files_local`]) was inspired by stablyai/orca@646e9a5's
//! `src/shared/quick-open-filter.ts` (ignoredPass) and `docs/site/content/docs/model/quick-open.mdx`
//! (the implementation is independent: Orca adds automatically via rg, while mycoder lets a human pick when there's no match).

pub mod file_operations;
pub mod review;
pub mod todos;

use anyhow::{Context as _, Result};
use host::{CommandOutput, CommandSpec, Host, LocalHost};
use ignore::gitignore::{Gitignore, GitignoreBuilder};
use std::cell::RefCell;
use std::collections::{BTreeSet, HashMap};
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::Arc;

/// A project execution source. Host and root must stay paired so identical remote/local
/// paths cannot be confused by the workspace shell.
#[derive(Clone)]
pub struct ProjectSource {
    host: Arc<dyn Host>,
    root: PathBuf,
    restored: bool,
}

impl ProjectSource {
    pub fn local(root: PathBuf) -> Self {
        Self {
            host: LocalHost::shared(),
            root,
            restored: false,
        }
    }

    pub fn new(host: Arc<dyn Host>, root: PathBuf) -> Self {
        Self {
            host,
            root,
            restored: false,
        }
    }

    /// Restore from the root we saved ourselves at the previous shutdown. Since root is exactly the spelling returned by the host,
    /// don't re-ask for the canonical spelling or directory check when opening (so startup doesn't stall).
    pub fn restored(host: Arc<dyn Host>, root: PathBuf) -> Self {
        Self {
            host,
            root,
            restored: true,
        }
    }

    /// Whether this is a restore from a saved root (i.e., we may open without asking the host).
    pub fn is_restored(&self) -> bool {
        self.restored
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn host(&self) -> &Arc<dyn Host> {
        &self.host
    }

    pub fn into_parts(self) -> (Arc<dyn Host>, PathBuf) {
        (self.host, self.root)
    }

    pub fn into_parts_with_trust(self) -> (Arc<dyn Host>, PathBuf, bool) {
        (self.host, self.root, self.restored)
    }
}

/// One directory entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub path: PathBuf,
    pub name: String,
    pub is_dir: bool,
    /// Whether it's gitignored (shown dimmed in the tree; `.git` isn't enumerated, so always false).
    pub ignored: bool,
}

/// One project's file tree (root + gitignore matcher).
pub struct Worktree {
    host: Arc<dyn Host>,
    root: PathBuf,
    /// For lazy restore at startup, **start empty and replace later** (`.gitignore` loading is
    /// finished before opening. Worktree is `Rc` and main-thread-only, so interior mutability is enough).
    ignore: RefCell<Gitignore>,
}

impl Worktree {
    /// Open the root and load the `.gitignore` directly under it.
    pub fn new(root: impl AsRef<Path>) -> Result<Worktree> {
        Self::with_host(LocalHost::shared(), root)
    }

    /// Open the root on a host.
    pub fn with_host(host: Arc<dyn Host>, root: impl AsRef<Path>) -> Result<Worktree> {
        let root = host.canonicalize(root.as_ref())?;
        anyhow::ensure!(
            host.metadata(&root)?.is_dir,
            "not a directory: {}",
            root.display()
        );

        let mut builder = GitignoreBuilder::new(&root);
        let ignore_path = root.join(".gitignore");
        // Add each line read from the host to the matcher.
        if let Ok(contents) = host.read_file(&ignore_path) {
            if let Ok(contents) = String::from_utf8(contents.bytes) {
                for line in contents.lines() {
                    let _invalid_pattern = builder.add_line(Some(ignore_path.clone()), line);
                }
            }
        }
        let ignore = builder.build().unwrap_or_else(|_| Gitignore::empty());

        Ok(Worktree {
            host,
            root,
            ignore: RefCell::new(ignore),
        })
    }

    /// Open the given root **as-is, trusting it** (for startup restore).
    ///
    /// [`Self::with_host`] makes three round trips to the host: canonical spelling of root, directory check, and `.gitignore`
    /// loading. The root passed during restore is exactly the spelling the host returned last time,
    /// so there's no need to ask again. Ignore rules start empty, so put them back with [`Self::set_ignore_source`].
    pub fn trusted(host: Arc<dyn Host>, root: PathBuf) -> Worktree {
        Worktree {
            host,
            root,
            ignore: RefCell::new(Gitignore::empty()),
        }
    }

    /// Rebuild ignore rules from the contents of `.gitignore` (insert content read in the background later).
    pub fn set_ignore_source(&self, contents: &str) {
        let ignore_path = self.root.join(".gitignore");
        let mut builder = GitignoreBuilder::new(&self.root);
        for line in contents.lines() {
            let _invalid_pattern = builder.add_line(Some(ignore_path.clone()), line);
        }
        if let Ok(ignore) = builder.build() {
            *self.ignore.borrow_mut() = ignore;
        }
    }

    pub fn host(&self) -> &Arc<dyn Host> {
        &self.host
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Root directory name (used for the rail / project name).
    pub fn name(&self) -> String {
        self.root
            .file_name()
            .map(|name| name.to_string_lossy().to_string())
            .unwrap_or_else(|| self.root.display().to_string())
    }

    /// Enumerate immediate children of the root.
    pub fn read_root(&self) -> Result<Vec<Entry>> {
        let root = self.root.clone();
        self.read_dir(&root)
    }

    /// Recursively enumerate all files under the root (respecting gitignore, excluding `.git`). For the file finder.
    /// Each item is (absolute path, root-relative display string). Truncated at `limit` items.
    pub fn all_files(&self, limit: usize) -> Vec<(PathBuf, String)> {
        all_files_on(self.host.as_ref(), &self.root, limit)
    }

    /// Enumerate an arbitrary directory (for browsing outside the root, e.g., into a neighboring repo).
    /// Under the root, delegate to [`Self::read_dir`] (gitignore-aware). Outside the root, don't apply gitignore
    /// (the root's matcher only applies to its subtree); exclude `.git` and hidden files, return directories first, then name order.
    pub fn read_any_dir(&self, dir: &Path) -> Result<Vec<Entry>> {
        read_any_dir_on(self.host.as_ref(), &self.root, &self.ignore.borrow(), dir)
    }

    /// Whether a path is gitignored (for filtering watch-event noise. If directory status is unknown, treat as false and ask).
    /// Watch paths come from files under ignored directories (`target/debug/x.d`), so walk parents too.
    /// `matched_path_or_any_parents` panics on paths outside the root, so check subtree membership first.
    pub fn is_ignored(&self, path: &Path) -> bool {
        if !path.starts_with(&self.root) {
            return false;
        }
        let ignore = self.ignore.borrow();
        ignore.matched_path_or_any_parents(path, false).is_ignore()
            || ignore.matched_path_or_any_parents(path, true).is_ignore()
    }

    /// Snapshot of ignore rules. Since `Worktree` is `Rc` and can't be sent to a background thread,
    /// take `host` + `root` + this snapshot when dispatching remote tree reads to the background.
    pub fn ignore_snapshot(&self) -> Gitignore {
        self.ignore.borrow().clone()
    }

    /// Enumerate immediate children of `dir` (excluding `.git`. Gitignored entries are **not excluded** but shown dimmed with `ignored=true`.
    /// Like VSCode: "ignored files are visible but faint" = git-tracked status is obvious at a glance. Directories first, then name order.)
    pub fn read_dir(&self, dir: &Path) -> Result<Vec<Entry>> {
        read_dir_on(self.host.as_ref(), &self.ignore.borrow(), dir)
    }
}

/// Body of [`Worktree::read_dir`] (callable from a background thread without a `Worktree`).
pub fn read_dir_on(host: &dyn Host, ignore: &Gitignore, dir: &Path) -> Result<Vec<Entry>> {
    let mut entries = Vec::new();
    for dir_entry in host.read_dir(dir)? {
        let name = dir_entry.name;
        if name == ".git" {
            continue;
        }
        let path = dir_entry.path;
        let is_dir = dir_entry.is_dir;
        let ignored = ignore.matched(&path, is_dir).is_ignore();
        entries.push(Entry {
            path,
            name,
            is_dir,
            ignored,
        });
    }
    sort_entries(&mut entries);
    Ok(entries)
}

/// Body of [`Worktree::read_any_dir`] (callable from a background thread without a `Worktree`).
pub fn read_any_dir_on(
    host: &dyn Host,
    root: &Path,
    ignore: &Gitignore,
    dir: &Path,
) -> Result<Vec<Entry>> {
    if dir.starts_with(root) {
        return read_dir_on(host, ignore, dir);
    }
    let mut entries = Vec::new();
    for dir_entry in host.read_dir(dir)? {
        let name = dir_entry.name;
        if name == ".git" || name.starts_with('.') {
            continue;
        }
        let path = dir_entry.path;
        let is_dir = dir_entry.is_dir;
        entries.push(Entry {
            path,
            name,
            is_dir,
            ignored: false,
        });
    }
    sort_entries(&mut entries);
    Ok(entries)
}

fn sort_entries(entries: &mut [Entry]) {
    entries.sort_by(|a, b| {
        b.is_dir
            .cmp(&a.is_dir)
            .then_with(|| natural_name_cmp(&a.name, &b.name))
    });
}

/// Natural ordering of names (D16). Digit runs are compared numerically (`file2` < `file10`, `9` < `99` < `100`),
/// letters are compared case-insensitively. Equal numbers are ordered by fewer leading zeros, with the original spelling as
/// the final tie-break (a total order so the order doesn't shift on every reload).
pub fn natural_name_cmp(left: &str, right: &str) -> std::cmp::Ordering {
    let (mut left_rest, mut right_rest) = (left, right);
    while let (Some(left_char), Some(right_char)) =
        (left_rest.chars().next(), right_rest.chars().next())
    {
        if left_char.is_ascii_digit() && right_char.is_ascii_digit() {
            let left_end = digit_run_end(left_rest);
            let right_end = digit_run_end(right_rest);
            let ordering = compare_digit_runs(&left_rest[..left_end], &right_rest[..right_end]);
            if ordering.is_ne() {
                return ordering;
            }
            left_rest = &left_rest[left_end..];
            right_rest = &right_rest[right_end..];
            continue;
        }
        let ordering = left_char.to_lowercase().cmp(right_char.to_lowercase());
        if ordering.is_ne() {
            return ordering;
        }
        left_rest = &left_rest[left_char.len_utf8()..];
        right_rest = &right_rest[right_char.len_utf8()..];
    }
    // One run exhausted = the shorter one comes first. Both exhausted = decide by original spelling.
    left_rest
        .len()
        .cmp(&right_rest.len())
        .then_with(|| left.cmp(right))
}

/// End (byte offset) of the run of ASCII digits at the start.
fn digit_run_end(text: &str) -> usize {
    text.find(|character: char| !character.is_ascii_digit())
        .unwrap_or(text.len())
}

/// Compare two digit runs as numbers (no digit limit = works even beyond u64).
fn compare_digit_runs(left: &str, right: &str) -> std::cmp::Ordering {
    let left_digits = left.trim_start_matches('0');
    let right_digits = right.trim_start_matches('0');
    left_digits
        .len()
        .cmp(&right_digits.len())
        .then_with(|| left_digits.cmp(right_digits))
        .then_with(|| left.len().cmp(&right.len()))
}

/// Directory → list of immediate children. The cache shape the explorer renders from.
pub type DirListings = std::collections::HashMap<PathBuf, Vec<Entry>>;

/// Enumerate multiple directories at once (for rebuilding the explorer tree; intended for background threads).
///
/// A failure for an individual directory (deleted, permissions) becomes an empty list (same as the old display).
/// **Only an unreadable root returns `Err`** — that signals a dropped connection, and blanking the tree with that result
/// is worse than keeping what we already show.
pub fn read_listings_on(
    host: &dyn Host,
    root: &Path,
    ignore: &Gitignore,
    directories: &[PathBuf],
) -> Result<DirListings> {
    let mut listings = DirListings::with_capacity(directories.len());
    for directory in directories {
        match read_any_dir_on(host, root, ignore, directory) {
            Ok(entries) => {
                listings.insert(directory.clone(), entries);
            }
            Err(error) if directory == root => {
                return Err(error)
                    .with_context(|| format!("can't enumerate root: {}", root.display()));
            }
            Err(_unreadable) => {
                listings.insert(directory.clone(), Vec::new());
            }
        }
    }
    Ok(listings)
}

impl Worktree {
    pub fn read_file(&self, path: &Path) -> Result<host::FileContent> {
        self.host.read_file(path)
    }

    pub fn write_file(
        &self,
        path: &Path,
        bytes: &[u8],
        condition: host::WriteCondition,
    ) -> Result<host::FileRevision> {
        self.host.write_file(path, bytes, condition)
    }

    pub fn git_status(&self) -> Vec<(PathBuf, StatusKind)> {
        git_status_on(self.host.as_ref(), &self.root)
    }

    pub fn git_current_branch(&self) -> Option<String> {
        git_current_branch_on(self.host.as_ref(), &self.root)
    }

    pub fn git_branches(&self) -> Vec<String> {
        git_branches_on(self.host.as_ref(), &self.root)
    }

    pub fn git_worktrees(&self) -> Vec<GitWorktree> {
        git_worktrees_on(self.host.as_ref(), &self.root)
    }

    pub fn switch_branch(&self, branch: &str) -> Result<()> {
        switch_branch_on(self.host.as_ref(), &self.root, branch)
    }

    pub fn add_worktree(&self, path: &Path, branch: &str) -> Result<()> {
        add_worktree_on(self.host.as_ref(), &self.root, path, branch)
    }

    pub fn stage_path(&self, path: &Path) -> Result<()> {
        stage_path_on(self.host.as_ref(), &self.root, path)
    }

    pub fn stage_all(&self) -> Result<()> {
        stage_all_on(self.host.as_ref(), &self.root)
    }

    pub fn unstage_path(&self, path: &Path) -> Result<()> {
        unstage_path_on(self.host.as_ref(), &self.root, path)
    }

    pub fn commit(&self, message: &str) -> Result<()> {
        commit_on(self.host.as_ref(), &self.root, message)
    }

    pub fn create_branch(&self, name: &str) -> Result<()> {
        create_branch_on(self.host.as_ref(), &self.root, name)
    }

    pub fn delete_branch(&self, name: &str, force: bool) -> Result<()> {
        delete_branch_on(self.host.as_ref(), &self.root, name, force)
    }

    pub fn push(&self) -> Result<()> {
        push_on(self.host.as_ref(), &self.root)
    }

    pub fn pull(&self) -> Result<()> {
        pull_on(self.host.as_ref(), &self.root)
    }

    pub fn git_changes(&self) -> Vec<WorkingChange> {
        git_changes_on(self.host.as_ref(), &self.root)
    }

    pub fn git_log_graph(&self, limit: usize) -> Vec<GraphCommit> {
        git_log_graph_on(self.host.as_ref(), &self.root, limit)
    }

    pub fn buffer_diff(&self, file: &Path, current: &str) -> Vec<DiffHunk> {
        buffer_diff_on(self.host.as_ref(), file, current)
    }
}

// ── git status / gutter diff（M8） ──
// Standalone implementation using the public Git CLI and imara-diff (pure Rust).
// Design rationale: docs/research/git-terminal-lsp-design-notes.md.

/// A file's git status (for coloring the tree/tabs). Color is consolidated for identity (UI-SPEC §1.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StatusKind {
    Added,
    Modified,
    Deleted,
    Untracked,
    Conflicted,
}

/// Path for invoking git. This is where we decide **whether hooks may run** (callers choose by function name).
///
/// Block code execution via an untrusted repo's repo-local `.git/config` (same class as Zed GHSA-fj2r).
/// `git status` runs automatically just by opening a folder (the rail's git colors), so `core.fsmonitor`
/// drive-by RCE is the key risk. The ext:: remote transport is blocked on **both paths**.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum GitTrigger {
    /// Git run by mycoder itself (status / diff / log / blame / worktree creation / fetch, …).
    /// It also runs in a merely-opened repo, so block everything including hooks (`core.hooksPath`). [`run_git`].
    Automatic,
    /// Commits / pushes explicitly triggered by the user via a button. Hooks (pre-commit / commit-msg / pre-push)
    /// are checks placed by the repo owner, so let them run just as in a terminal `git commit`.
    /// [`run_git_user_action`].
    UserAction,
}

/// Full argument list passed to `git` (the `-c` hardening + subcommand onward). Git-level options must
/// come before the subcommand, so put them at the front.
fn git_command_args<I, S>(trigger: GitTrigger, args: I) -> Vec<String>
where
    I: IntoIterator<Item = S>,
    S: Into<String>,
{
    let mut command: Vec<String> = vec!["-c".into(), "core.fsmonitor=false".into()];
    if trigger == GitTrigger::Automatic {
        command.extend(["-c".into(), "core.hooksPath=/dev/null".into()]);
    }
    command.extend(["-c".into(), "protocol.ext.allow=never".into()]);
    command.extend(args.into_iter().map(Into::into));
    command
}

fn run_git_as<I, S>(
    host: &dyn Host,
    dir: &Path,
    trigger: GitTrigger,
    args: I,
    env: &[(&str, &str)],
) -> Result<CommandOutput>
where
    I: IntoIterator<Item = S>,
    S: Into<String>,
{
    let mut spec = CommandSpec::new("git", dir).args(git_command_args(trigger, args));
    for (key, value) in env {
        spec.env.insert((*key).to_string(), (*value).to_string());
    }
    host.run_command(&spec)
}

/// Git run by mycoder itself ([`GitTrigger::Automatic`]; hooks don't run).
fn run_git<I, S>(host: &dyn Host, dir: &Path, args: I) -> Result<CommandOutput>
where
    I: IntoIterator<Item = S>,
    S: Into<String>,
{
    run_git_as(host, dir, GitTrigger::Automatic, args, &[])
}

/// Cancellable version of [`run_git`] (for loading change reviews. [`Host::run_command_cancellable`]).
/// `Ok(None)` if `cancel` is set. Only for read-only (`--no-optional-locks`) git commands.
fn run_git_cancellable<I, S>(
    host: &dyn Host,
    dir: &Path,
    args: I,
    cancel: &AtomicBool,
) -> Result<Option<CommandOutput>>
where
    I: IntoIterator<Item = S>,
    S: Into<String>,
{
    let spec = CommandSpec::new("git", dir).args(git_command_args(GitTrigger::Automatic, args));
    host.run_command_cancellable(&spec, cancel)
}

/// Commits / pushes explicitly triggered by the user ([`GitTrigger::UserAction`]; hooks run).
fn run_git_user_action<I, S>(host: &dyn Host, dir: &Path, args: I) -> Result<CommandOutput>
where
    I: IntoIterator<Item = S>,
    S: Into<String>,
{
    run_git_as(host, dir, GitTrigger::UserAction, args, &[])
}

/// Version of [`run_git`] with env vars. Used for git commands that touch the network (fetch, etc.) to
/// set `GIT_TERMINAL_PROMPT=0` (prevents hanging forever on credential prompts).
fn run_git_with_env<I, S>(
    host: &dyn Host,
    dir: &Path,
    args: I,
    env: &[(&str, &str)],
) -> Result<CommandOutput>
where
    I: IntoIterator<Item = S>,
    S: Into<String>,
{
    run_git_as(host, dir, GitTrigger::Automatic, args, env)
}

/// Root of the git repository containing `dir` (`git rev-parse --show-toplevel`). `None` outside a repo.
fn git_repo_root_on(host: &dyn Host, dir: &Path) -> Option<PathBuf> {
    let output = run_git(host, dir, ["rev-parse", "--show-toplevel"]).ok()?;
    if !output.success() {
        return None;
    }
    let path = String::from_utf8_lossy(&output.stdout).trim().to_string();
    (!path.is_empty()).then(|| PathBuf::from(path))
}

/// Read the working-tree status of the repo containing `dir`. Returned paths are **absolute**.
/// Empty if git is missing, it's not a repo, or the call fails (just no colors = the safe side).
pub fn git_status(dir: &Path) -> Vec<(PathBuf, StatusKind)> {
    git_status_on(&LocalHost, dir)
}

pub fn git_status_on(host: &dyn Host, dir: &Path) -> Vec<(PathBuf, StatusKind)> {
    let Some(repo) = git_repo_root_on(host, dir) else {
        return Vec::new();
    };
    let output = run_git(
        host,
        &repo,
        [
            "--no-optional-locks",
            "status",
            "--porcelain=v1",
            "--untracked-files=all",
            "--no-renames",
            "-z",
        ],
    );
    let Ok(output) = output else {
        return Vec::new();
    };
    if !output.success() {
        return Vec::new();
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    let mut entries = Vec::new();
    for entry in stdout.split('\0') {
        // Layout: XY + ' ' + path (`-z` doesn't quote paths).
        if entry.len() < 4 || &entry[2..3] != " " {
            continue;
        }
        let path = &entry[3..];
        if path.ends_with('/') {
            continue; // untracked directory (its files are picked up individually)
        }
        let bytes = entry.as_bytes();
        entries.push((repo.join(path), classify_status(bytes[0], bytes[1])));
    }
    entries
}

/// Fold porcelain XY (X=index, Y=worktree) into five categories. Order matters:
/// check Untracked / Conflicted first, then A/D/M. <https://git-scm.com/docs/git-status>
fn classify_status(x: u8, y: u8) -> StatusKind {
    match (x, y) {
        (b'?', b'?') => StatusKind::Untracked,
        (b'U', _) | (_, b'U') | (b'A', b'A') | (b'D', b'D') => StatusKind::Conflicted,
        _ if x == b'A' || y == b'A' => StatusKind::Added,
        _ if x == b'D' || y == b'D' => StatusKind::Deleted,
        _ => StatusKind::Modified,
    }
}

// ── Branch / worktree (M8: full cross-branch support) ──

/// Current branch name (`git rev-parse --abbrev-ref HEAD`). `None` for detached HEAD or outside a repo.
pub fn git_current_branch(dir: &Path) -> Option<String> {
    git_current_branch_on(&LocalHost, dir)
}

pub fn git_current_branch_on(host: &dyn Host, dir: &Path) -> Option<String> {
    let output = run_git(host, dir, ["rev-parse", "--abbrev-ref", "HEAD"]).ok()?;
    if !output.success() {
        return None;
    }
    let name = String::from_utf8_lossy(&output.stdout).trim().to_string();
    (!name.is_empty() && name != "HEAD").then_some(name)
}

/// Git directory shared by linked worktrees. Fleet's Repository ID uses this instead of the worktree root
/// so TaskSpaces created from the same repository are reliably grouped.
pub fn git_common_dir_on(host: &dyn Host, dir: &Path) -> Option<PathBuf> {
    let output = run_git(
        host,
        dir,
        ["rev-parse", "--path-format=absolute", "--git-common-dir"],
    )
    .ok()
    .or_else(|| run_git(host, dir, ["rev-parse", "--git-common-dir"]).ok())?;
    if !output.success() {
        return None;
    }
    let value = String::from_utf8_lossy(&output.stdout).trim().to_string();
    if value.is_empty() {
        return None;
    }
    let path = PathBuf::from(value);
    Some(if path.is_absolute() {
        path
    } else {
        dir.join(path)
    })
}

/// Whether `root` is a linked worktree (created with `git worktree add`). The main worktree has
/// the same git dir as the common git dir; a linked one differs (`.git/worktrees/<name>`). `false` outside a repo.
/// Both are resolved by git with `--path-format=absolute`, so they can be compared directly. Locally,
/// normalize symlink differences (e.g., macOS `/var` → `/private/var`) before comparing (don't normalize remote
/// paths).
pub fn is_linked_worktree_on(host: &dyn Host, root: &Path) -> bool {
    let Some(common) = git_common_dir_on(host, root) else {
        return false;
    };
    let Ok(output) = run_git(
        host,
        root,
        ["rev-parse", "--path-format=absolute", "--git-dir"],
    ) else {
        return false;
    };
    if !output.success() {
        return false;
    }
    let git_dir = PathBuf::from(String::from_utf8_lossy(&output.stdout).trim());
    if git_dir.as_os_str().is_empty() || git_dir == common {
        return false;
    }
    let canonical = |path: &Path| paths::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    canonical(&git_dir) != canonical(&common)
}

/// Root of the main worktree (the integration target, derived from a linked worktree). The parent of the common git dir =
/// `<repo>` for `<repo>/.git`. `None` for bare repos (common git dir isn't `.git`) or outside a repo.
pub fn main_worktree_root_on(host: &dyn Host, dir: &Path) -> Option<PathBuf> {
    let common = git_common_dir_on(host, dir)?;
    if common.file_name()? != ".git" {
        return None;
    }
    common.parent().map(Path::to_path_buf)
}

/// Shared implementation so UI / CLI / MCP generate the same TaskSpace ID.
pub fn stable_worktree_id_on(host: &dyn Host, root: &Path) -> String {
    let identity = format!("{}\0{}", host.id(), root.display());
    let hash = identity.bytes().fold(0xcbf29ce484222325u64, |hash, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x100000001b3)
    });
    format!("space-{hash:016x}")
}

pub fn repository_id_on(host: &dyn Host, root: &Path) -> String {
    git_repository_id_on(host, root).unwrap_or_else(|| format!("{}:{}", host.id(), root.display()))
}

/// Inside a git repo, its repository ID (same value as [`repository_id_on`]). `None` outside a repo
/// (doesn't return a root substitute = for rereads that only want a value verified as git).
pub fn git_repository_id_on(host: &dyn Host, root: &Path) -> Option<String> {
    let repository_root = git_common_dir_on(host, root)?;
    Some(format!("{}:{}", host.id(), repository_root.display()))
}

/// Current HEAD commit. Used to keep the base at Task creation separate from the head at review time.
pub fn git_head_oid_on(host: &dyn Host, dir: &Path) -> Option<String> {
    let output = run_git(host, dir, ["rev-parse", "HEAD"]).ok()?;
    if !output.success() {
        return None;
    }
    let oid = String::from_utf8_lossy(&output.stdout).trim().to_string();
    (!oid.is_empty()).then_some(oid)
}

/// List of local branch names (current branch first). Empty outside a repo.
pub fn git_branches(dir: &Path) -> Vec<String> {
    git_branches_on(&LocalHost, dir)
}

pub fn git_branches_on(host: &dyn Host, dir: &Path) -> Vec<String> {
    let output = run_git(host, dir, ["branch", "--format=%(refname:short)"]);
    let Ok(output) = output else {
        return Vec::new();
    };
    if !output.success() {
        return Vec::new();
    }
    let mut branches: Vec<String> = String::from_utf8_lossy(&output.stdout)
        .lines()
        .map(|line| line.trim().to_string())
        .filter(|line| !line.is_empty())
        .collect();
    if let Some(current) = git_current_branch_on(host, dir) {
        // Move the current branch to the front (false = 0 sorts first).
        branches.sort_by_key(|branch| *branch != current);
    }
    branches
}

/// One worktree entry (worktree path + checked-out branch).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitWorktree {
    pub path: PathBuf,
    pub branch: Option<String>,
}

/// List of worktrees (`git worktree list --porcelain`). Empty outside a repo.
pub fn git_worktrees(dir: &Path) -> Vec<GitWorktree> {
    git_worktrees_on(&LocalHost, dir)
}

pub fn git_worktrees_on(host: &dyn Host, dir: &Path) -> Vec<GitWorktree> {
    let output = run_git(host, dir, ["worktree", "list", "--porcelain"]);
    let Ok(output) = output else {
        return Vec::new();
    };
    if !output.success() {
        return Vec::new();
    }
    let text = String::from_utf8_lossy(&output.stdout);
    let mut list = Vec::new();
    let mut path: Option<PathBuf> = None;
    let mut branch: Option<String> = None;
    let flush =
        |path: &mut Option<PathBuf>, branch: &mut Option<String>, list: &mut Vec<GitWorktree>| {
            if let Some(taken) = path.take() {
                list.push(GitWorktree {
                    path: taken,
                    branch: branch.take(),
                });
            }
        };
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("worktree ") {
            flush(&mut path, &mut branch, &mut list);
            path = Some(PathBuf::from(rest));
        } else if let Some(rest) = line.strip_prefix("branch ") {
            branch = Some(rest.trim_start_matches("refs/heads/").to_string());
        }
    }
    flush(&mut path, &mut branch, &mut list);
    list
}

/// Switch branches in place (`git switch`). May fail if the worktree is dirty.
pub fn switch_branch(dir: &Path, branch: &str) -> Result<()> {
    switch_branch_on(&LocalHost, dir, branch)
}

pub fn switch_branch_on(host: &dyn Host, dir: &Path, branch: &str) -> Result<()> {
    let output = run_git(host, dir, ["switch", branch]).context("git switch failed")?;
    anyhow::ensure!(
        output.success(),
        "branch switch failed: {}",
        String::from_utf8_lossy(&output.stderr).trim()
    );
    Ok(())
}

/// Result of [`sync_current_branch_on`]. Callers (and Tasks) toast only on FastForwarded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BranchSyncOutcome {
    /// Fast-forwarded to upstream (with the number of commits pulled in).
    FastForwarded { branch: String, commits: u64 },
    /// Fetched, but already up to date.
    UpToDate,
    /// Out of scope for sync, or a state that can't be advanced safely (reason is a fixed string for logs/debugging):
    /// detached / no upstream / fetch failure (including offline) / dirty / diverged.
    Skipped(&'static str),
}

/// Keep the base fresh before cutting a worktree (2026-08-30, inspired by Orca's automatic default-branch sync):
/// Fast-forward the checked-out branch to upstream: ①fetch ②check clean ③ff-only, in that order,
/// **silently give up at any stage** (don't block worktree creation when offline or in a fork state).
/// No automatic merge/rebase = fast-forward only. If dirty, stop before fetch (don't touch the worktree).
pub fn sync_current_branch_on(host: &dyn Host, dir: &Path) -> BranchSyncOutcome {
    // Detached HEAD (mid-rebase, tag checkout, etc.) is out of scope.
    let branch = match run_git(host, dir, ["rev-parse", "--abbrev-ref", "HEAD"]) {
        Ok(output) if output.success() => {
            String::from_utf8_lossy(&output.stdout).trim().to_string()
        }
        _ => return BranchSyncOutcome::Skipped("head"),
    };
    if branch.is_empty() || branch == "HEAD" {
        return BranchSyncOutcome::Skipped("detached");
    }
    // Fetch (GIT_TERMINAL_PROMPT=0 so it won't hang on credential prompts). No remote also fails here.
    let fetched = run_git_with_env(
        host,
        dir,
        ["fetch", "--quiet"],
        &[("GIT_TERMINAL_PROMPT", "0")],
    );
    match fetched {
        Ok(output) if output.success() => {}
        _ => return BranchSyncOutcome::Skipped("fetch"),
    }
    // Check upstream + ahead/behind + dirty in one call (`## main...origin/main [behind 2]`).
    let status_output = match run_git(host, dir, ["status", "--porcelain", "--branch"]) {
        Ok(output) if output.success() => String::from_utf8_lossy(&output.stdout).to_string(),
        _ => return BranchSyncOutcome::Skipped("status"),
    };
    if !status_output
        .lines()
        .next()
        .is_some_and(|first| first.contains("..."))
    {
        return BranchSyncOutcome::Skipped("no-upstream");
    }
    let status = parse_status_branch(&status_output);
    if status.dirty {
        return BranchSyncOutcome::Skipped("dirty");
    }
    if status.behind == 0 {
        return BranchSyncOutcome::UpToDate;
    }
    if status.ahead > 0 {
        return BranchSyncOutcome::Skipped("diverged");
    }
    let merged = run_git(host, dir, ["merge", "--ff-only", "--quiet", "@{upstream}"]);
    match merged {
        Ok(output) if output.success() => BranchSyncOutcome::FastForwarded {
            branch,
            commits: status.behind as u64,
        },
        _ => BranchSyncOutcome::Skipped("ff"),
    }
}

/// Create a worktree for an existing branch (`git worktree add <path> <branch>`).
pub fn add_worktree(dir: &Path, path: &Path, branch: &str) -> Result<()> {
    add_worktree_on(&LocalHost, dir, path, branch)
}

pub fn add_worktree_on(host: &dyn Host, dir: &Path, path: &Path, branch: &str) -> Result<()> {
    let path = path.to_string_lossy().into_owned();
    let output = run_git(host, dir, ["worktree", "add", path.as_str(), branch])
        .context("git worktree add failed")?;
    anyhow::ensure!(
        output.success(),
        "worktree creation failed: {}",
        String::from_utf8_lossy(&output.stderr).trim()
    );
    Ok(())
}

/// For Fleet's `+ Task`: create a new branch and linked worktree from the current HEAD in one go.
/// Keep it separate from the usual "open an existing branch" [`add_worktree_on`] so the default action is always isolated.
pub fn create_task_worktree_on(
    host: &dyn Host,
    dir: &Path,
    path: &Path,
    branch: &str,
) -> Result<()> {
    add_task_worktree_on(host, dir, path, Some(branch), "HEAD")
}

/// Cut a Task worktree. If `new_branch` is Some, create a new branch from `start`; if None,
/// create a worktree for the existing branch `start`. If the repo has `task_sparse` ([`repository_task_sparse_on`]),
/// do a sparse checkout (cone) of just those folders (and root files) (O20, A24).
/// If sparse setup fails, check out everything and continue (don't leave an empty worktree).
fn add_task_worktree_on(
    host: &dyn Host,
    dir: &Path,
    path: &Path,
    new_branch: Option<&str>,
    start: &str,
) -> Result<()> {
    let sparse = repository_task_sparse_on(host, dir);
    let path_text = path.to_string_lossy().into_owned();
    let mut args: Vec<&str> = vec!["worktree", "add"];
    if !sparse.is_empty() {
        args.push("--no-checkout");
    }
    if let Some(branch) = new_branch {
        args.extend(["-b", branch]);
    }
    args.extend([path_text.as_str(), start]);
    let output = run_git(host, dir, args).context("failed to create Task worktree")?;
    anyhow::ensure!(
        output.success(),
        "failed to create Task worktree: {}",
        git_fail_message(&output)
    );
    if sparse.is_empty() {
        return Ok(());
    }
    // Run git inside the new worktree on a host that reopened that worktree (an SSH host can't have a cwd outside the opened
    // project).
    let worktree_host = host
        .host_for_project(path)
        .context("can't open Task worktree")?;
    let mut set: Vec<&str> = vec!["sparse-checkout", "set", "--cone"];
    set.extend(sparse.iter().map(String::as_str));
    let configured =
        run_git(worktree_host.as_ref(), path, set).is_ok_and(|output| output.success());
    if !configured {
        eprintln!(
            "couldn't set task_sparse, checking out everything: {}",
            path.display()
        );
    }
    let branch = new_branch.unwrap_or(start);
    let output = run_git(worktree_host.as_ref(), path, ["checkout", "-q", branch])
        .context("failed to check out Task worktree")?;
    anyhow::ensure!(
        output.success(),
        "failed to check out Task worktree: {}",
        git_fail_message(&output)
    );
    Ok(())
}

/// `task_sparse` in the repo's `.mycoder/settings.json` (O20, A24): folders to check out into a new Task worktree
/// (relative to the root, cone). Empty/missing/unreadable = all. Entries containing `..` or starting with `-` are discarded.
pub fn repository_task_sparse_on(host: &dyn Host, root: &Path) -> Vec<String> {
    repository_folder_list_on(host, root, "task_sparse")
}

/// `task_shared` in the repo's `.mycoder/settings.json` (O20, A05): folders placed in a new Task worktree as links
/// to the same folders in the integration target (relative paths from the root). For things like `node_modules` / `.venv` that are
/// expensive to recreate and gitignored. Parsed like `task_sparse`; anything under `.git` is discarded.
pub fn repository_task_shared_on(host: &dyn Host, root: &Path) -> Vec<String> {
    repository_folder_list_on(host, root, "task_shared")
        .into_iter()
        .filter(|entry| entry.split('/').next() != Some(".git"))
        .collect()
}

/// List of folders under `key` in `.mycoder/settings.json` (relative to root, `/` separators). Empty/missing/unreadable
/// = empty. Entries containing `..` or starting with `-` are discarded.
fn repository_folder_list_on(host: &dyn Host, root: &Path, key: &str) -> Vec<String> {
    let Ok(content) = host.read_file(&root.join(".mycoder").join("settings.json")) else {
        return Vec::new();
    };
    let Ok(value) = serde_json::from_slice::<serde_json::Value>(&content.bytes) else {
        return Vec::new();
    };
    let Some(entries) = value.get(key).and_then(serde_json::Value::as_array) else {
        return Vec::new();
    };
    entries
        .iter()
        .filter_map(serde_json::Value::as_str)
        .map(|entry| {
            entry
                .trim()
                .replace('\\', "/")
                .trim_matches('/')
                .to_string()
        })
        .filter(|entry| {
            !entry.is_empty()
                && !entry.starts_with('-')
                && !entry.split('/').any(|part| part == "..")
        })
        .collect()
}

/// Whether a Task branch can be merged into IntegrationSpace. Uses `git merge-tree`, so it doesn't touch the index / worktree
/// at all and can be called safely from Conflict Radar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MergePreview {
    pub clean: bool,
    pub detail: String,
}

pub fn preview_merge_on(
    host: &dyn Host,
    integration_dir: &Path,
    branch: &str,
) -> Result<MergePreview> {
    let output = run_git(
        host,
        integration_dir,
        ["merge-tree", "--write-tree", "HEAD", branch],
    )
    .context("merge preview failed")?;
    let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
    let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
    Ok(MergePreview {
        clean: output.success(),
        detail: if stderr.is_empty() { stdout } else { stderr },
    })
}

/// Number of HEAD commits not in `base` (`git rev-list --count base..HEAD`).
/// Used in the worktree-delete confirmation to show "how many commits would be **lost everywhere** if deleted".
/// If `base` can't be resolved (e.g., an unpushed orphan branch), return None rather than 0 to distinguish "can't count".
pub fn git_unmerged_count_on(host: &dyn Host, dir: &Path, base: &str) -> Option<usize> {
    let output = run_git(host, dir, ["rev-list", "--count", &format!("{base}..HEAD")]).ok()?;
    if !output.success() {
        return None;
    }
    String::from_utf8_lossy(&output.stdout).trim().parse().ok()
}

/// A conflict found during the merge preview (O19). [`integrate_branch_on`] returns an error carrying this; the UI
/// detects it with `downcast_ref` and offers "Fix the conflicts" (asks the Task's agent).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MergeConflicts {
    /// Conflicted files (paths relative to the repo root, in git's spelling).
    pub paths: Vec<String>,
    /// Git output (result of the merge preview; shown in the UI and a toast).
    pub detail: String,
}

impl std::fmt::Display for MergeConflicts {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            formatter,
            "can't integrate due to conflicts: {}",
            self.detail
        )
    }
}

impl std::error::Error for MergeConflicts {}

/// Files that would conflict if `branch` were integrated into the target (`integration_dir`'s HEAD) (O19). No writes
/// (`git merge-tree --write-tree`). Empty if it can't be determined.
pub fn merge_conflict_paths_on(
    host: &dyn Host,
    integration_dir: &Path,
    branch: &str,
) -> Vec<String> {
    match run_git(
        host,
        integration_dir,
        [
            "merge-tree",
            "--write-tree",
            "--name-only",
            "--no-messages",
            "HEAD",
            branch,
        ],
    ) {
        Ok(output) => merge_tree_conflicts(&String::from_utf8_lossy(&output.stdout)),
        Err(_) => Vec::new(),
    }
}

/// Read conflicted files from the output of `git merge-tree --write-tree --name-only`: the first line is the tree OID,
/// followed by conflicted files until a blank line (each file once). With no conflicts, only the OID line.
fn merge_tree_conflicts(stdout: &str) -> Vec<String> {
    stdout
        .lines()
        .skip(1)
        .take_while(|line| !line.trim().is_empty())
        .map(str::to_string)
        .collect()
}

/// An integration refused because of local changes in the target (2026-10-03). [`integrate_branch_on`] returns an error carrying this;
/// the UI detects it with `downcast_ref` and shows its own wording naming the files (this crate doesn't know
/// i18n).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlockingLocalChanges {
    pub reason: BlockingReason,
    /// Files that caused the refusal (paths relative to the repo root, git's spelling, name order).
    pub paths: Vec<String>,
}

/// Reason an integration was refused due to local changes in the target.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BlockingReason {
    /// There are staged changes. Refuse regardless of overlap: aborting a failed integration (`git merge --abort`
    /// = `reset --merge`) can't always restore staged changes. git's merge (ort) also
    /// refuses to start unless the index matches HEAD.
    Staged,
    /// Local changes to files the integration touches, or an untracked file at a path the integration would add.
    Overlapping,
}

/// Number of files listed in [`BlockingLocalChanges`]'s message (shown in CLI, MCP, and the ledger); the rest are counted.
const BLOCKING_PATHS_SHOWN: usize = 10;

impl std::fmt::Display for BlockingLocalChanges {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let headline = match self.reason {
            BlockingReason::Staged => {
                "can't integrate because the target has staged changes (commit or unstage them)"
            }
            BlockingReason::Overlapping => {
                "can't integrate because local changes in the target overlap the integration (commit or set them aside)"
            }
        };
        let shown: Vec<&str> = self
            .paths
            .iter()
            .take(BLOCKING_PATHS_SHOWN)
            .map(String::as_str)
            .collect();
        write!(formatter, "{headline}: {}", shown.join(", "))?;
        let rest = self.paths.len().saturating_sub(BLOCKING_PATHS_SHOWN);
        if rest > 0 {
            write!(formatter, ", and {rest} more files")?;
        }
        Ok(())
    }
}

impl std::error::Error for BlockingLocalChanges {}

/// Local changes in the integration target (`git status`; paths relative to the repo root, git's spelling).
#[derive(Debug, Default, Clone, PartialEq, Eq)]
struct LocalChanges {
    /// Staged changes (index differs from HEAD; includes in-progress conflicts and `git add -N`).
    staged: Vec<String>,
    /// Worktree-only changes to tracked files (modified, deleted, or type-changed).
    unstaged: Vec<String>,
    /// Untracked files (`--untracked-files=all` lists individual files, not folders).
    untracked: Vec<String>,
}

impl LocalChanges {
    fn is_empty(&self) -> bool {
        self.staged.is_empty() && self.unstaged.is_empty() && self.untracked.is_empty()
    }
}

/// Read local changes in the integration target. Error if unreadable (err on the side of blocking the integration; [`git_status_on`]
/// returns empty = no changes when unreadable, so it isn't used for this decision).
fn local_changes_on(host: &dyn Host, dir: &Path) -> Result<LocalChanges> {
    let output = run_git(
        host,
        dir,
        [
            "--no-optional-locks",
            "status",
            "--porcelain=v1",
            "--untracked-files=all",
            "--no-renames",
            "-z",
        ],
    )
    .context("git status failed")?;
    anyhow::ensure!(
        output.success(),
        "can't read changes in the integration target: {}",
        git_fail_message(&output)
    );
    Ok(parse_local_changes(&String::from_utf8_lossy(
        &output.stdout,
    )))
}

/// Split `git status --porcelain=v1 -z --no-renames` into [`LocalChanges`]. In XY, X = index, Y = worktree.
fn parse_local_changes(stdout: &str) -> LocalChanges {
    let mut changes = LocalChanges::default();
    for entry in stdout.split('\0') {
        // Layout: XY + ' ' + path (`-z` doesn't quote paths).
        let bytes = entry.as_bytes();
        if bytes.len() < 4 || bytes[2] != b' ' {
            continue;
        }
        let path = entry[3..].to_string();
        match (bytes[0], bytes[1]) {
            (b'?', b'?') => changes.untracked.push(path),
            (b'!', b'!') => {}
            // `git add -N` (an intent-to-add marker with no content) shows as ` A`. The index differs from HEAD and git's merge refuses too.
            (b' ', b'A') => changes.staged.push(path),
            (b' ', _) => changes.unstaged.push(path),
            _ => changes.staged.push(path),
        }
    }
    changes
}

/// Paths touched by the integration (2026-10-03): the diff from the merge-base of the target's HEAD and `branch` to `branch`. With multiple
/// merge-bases (criss-cross), take the union. Merge writes only inside this set to the worktree (it won't write files where the target already
/// has the same change, so it's slightly wider than git's own line).
#[derive(Debug, Default, Clone, PartialEq, Eq)]
struct IntegrationTouches {
    /// All paths the integration changes, deletes, or adds.
    paths: BTreeSet<String>,
    /// Of those, paths added by `branch` (only these are checked for overlap with untracked files).
    added: BTreeSet<String>,
}

fn integration_touches_on(
    host: &dyn Host,
    integration_dir: &Path,
    branch: &str,
) -> Result<IntegrationTouches> {
    let output = run_git(
        host,
        integration_dir,
        ["merge-base", "--all", "HEAD", branch],
    )
    .context("git merge-base failed")?;
    let stdout = String::from_utf8_lossy(&output.stdout).to_string();
    let bases: Vec<&str> = stdout.split_whitespace().collect();
    anyhow::ensure!(
        output.success() && !bases.is_empty(),
        "can't determine the paths touched by the integration (no merge-base between the target and {branch}): {}",
        git_fail_message(&output)
    );
    let mut touches = IntegrationTouches::default();
    for base in bases {
        let output = run_git(
            host,
            integration_dir,
            [
                "--no-optional-locks",
                "diff",
                "--name-status",
                "--no-renames",
                "-z",
                base,
                branch,
                "--",
            ],
        )
        .context("git diff failed")?;
        anyhow::ensure!(
            output.success(),
            "can't determine the paths touched by the integration: {}",
            git_fail_message(&output)
        );
        for (kind, path) in parse_name_status(&String::from_utf8_lossy(&output.stdout)) {
            if kind == StatusKind::Added {
                touches.added.insert(path.clone());
            }
            touches.paths.insert(path);
        }
    }
    Ok(touches)
}

/// Local changes overlapping the integration (name order): worktree-only changes to files the integration touches, plus untracked files
/// colliding with paths the integration adds. Draw the same line as where git's merge refuses with "would be overwritten".
fn overlapping_local_changes(local: &LocalChanges, touches: &IntegrationTouches) -> Vec<String> {
    let unstaged = local
        .unstaged
        .iter()
        .filter(|path| touches.paths.contains(path.as_str()));
    let untracked = local
        .untracked
        .iter()
        .filter(|path| untracked_collides(path, &touches.added));
    unstaged
        .chain(untracked)
        .cloned()
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect()
}

/// Whether an untracked file `path` collides with a path added by the integration: same path, adding `path/…` (creating a folder at
/// the file's location), or adding a file where a parent folder of `path` sits. git's merge refuses the latter two too.
/// Even with `--untracked-files=all`, nested git repos appear as folders (`dir/`), so compare them as folders
/// (an overlap if the integration adds a file inside; git would write silently if names don't collide, but we don't write into someone
/// else's repository).
fn untracked_collides(path: &str, added: &BTreeSet<String>) -> bool {
    let path = path.trim_end_matches('/');
    if added.contains(path) {
        return true;
    }
    let folder = format!("{path}/");
    if added
        .range(folder.clone()..)
        .next()
        .is_some_and(|next| next.starts_with(&folder))
    {
        return true;
    }
    path.match_indices('/')
        .any(|(index, _)| added.contains(&path[..index]))
}

/// Abort a started merge (`git merge --abort`). If we refused before git started (no `MERGE_HEAD`),
/// there's nothing to undo, so do nothing.
fn abort_started_merge_on(host: &dyn Host, dir: &Path) -> Result<()> {
    let merging = run_git(host, dir, ["rev-parse", "-q", "--verify", "MERGE_HEAD"])
        .context("git rev-parse failed")?;
    if !merging.success() {
        return Ok(());
    }
    let output = run_git(host, dir, ["merge", "--abort"]).context("git merge --abort failed")?;
    anyhow::ensure!(output.success(), "{}", git_fail_message(&output));
    Ok(())
}

/// Integrate an explicitly merge-ready Task into IntegrationSpace. Even if the target has local changes,
/// integrate if they don't overlap files the integration touches, leaving local changes intact (git's merge doesn't write files the
/// integration doesn't touch; no stash; 2026-10-03). Refuse when there are staged changes, when the preview
/// ([`preview_merge_on`]) finds conflicts, or local changes overlap (untracked files only when the integration adds a file at the same
/// path). If the merge itself fails, abort the started merge and roll back.
/// On conflict, the error carries [`MergeConflicts`] (only when conflicted files are known); when refused due to local changes, it carries
/// [`BlockingLocalChanges`].
pub fn integrate_branch_on(
    host: &dyn Host,
    integration_dir: &Path,
    branch: &str,
) -> Result<String> {
    let local = local_changes_on(host, integration_dir)?;
    if !local.staged.is_empty() {
        return Err(anyhow::Error::new(BlockingLocalChanges {
            reason: BlockingReason::Staged,
            paths: local.staged,
        }));
    }
    let preview = preview_merge_on(host, integration_dir, branch)?;
    if !preview.clean {
        let paths = merge_conflict_paths_on(host, integration_dir, branch);
        anyhow::ensure!(
            !paths.is_empty(),
            "can't integrate due to conflicts: {}",
            preview.detail
        );
        return Err(anyhow::Error::new(MergeConflicts {
            paths,
            detail: preview.detail,
        }));
    }
    if !local.is_empty() {
        let touches = integration_touches_on(host, integration_dir, branch)?;
        let paths = overlapping_local_changes(&local, &touches);
        if !paths.is_empty() {
            return Err(anyhow::Error::new(BlockingLocalChanges {
                reason: BlockingReason::Overlapping,
                paths,
            }));
        }
    }
    let message = format!("Integrate {branch}");
    let output = run_git(
        host,
        integration_dir,
        ["merge", "--no-ff", branch, "-m", message.as_str()],
    )
    .context("git merge failed")?;
    if !output.success() {
        let detail = git_fail_message(&output);
        abort_started_merge_on(host, integration_dir).with_context(|| {
            format!("integration failed and aborting the merge also failed: {detail}")
        })?;
        anyhow::bail!("aborted the merge because integration failed: {detail}");
    }
    git_head_oid_on(host, integration_dir).context("can't get HEAD after integration")
}

/// Remove a worktree (`git worktree remove [--force] <path>`). If dirty, non-force git refuses = safe side.
/// git refuses to remove the main worktree (callers should instead detach it from the rail).
pub fn remove_worktree(dir: &Path, path: &Path, force: bool) -> Result<()> {
    remove_worktree_on(&LocalHost, dir, path, force)
}

pub fn remove_worktree_on(host: &dyn Host, dir: &Path, path: &Path, force: bool) -> Result<()> {
    let path = path.to_string_lossy().into_owned();
    let args: &[&str] = if force {
        &["worktree", "remove", "--force", path.as_str()]
    } else {
        &["worktree", "remove", path.as_str()]
    };
    let output = run_git(host, dir, args.iter().copied()).context("git worktree remove failed")?;
    anyhow::ensure!(
        output.success(),
        "worktree removal failed: {}",
        git_fail_message(&output)
    );
    Ok(())
}

// ── Basic git operations (stage / commit / push / pull / branch creation & deletion) ──
// All are `git` CLI wrappers. On failure, return stderr (or stdout if empty) as a human-readable message.

/// Human-readable message for a failed git command (stderr first, stdout if empty; a commit's
/// "nothing to commit", etc. goes to stdout, so handle both).
fn git_fail_message(output: &CommandOutput) -> String {
    let stderr = String::from_utf8_lossy(&output.stderr);
    let stderr = stderr.trim();
    if !stderr.is_empty() {
        return stderr.to_string();
    }
    String::from_utf8_lossy(&output.stdout).trim().to_string()
}

/// Error carrying the output of a failed git / gh command ([`git_fail_message`]). The headline (e.g., "commit failed")
/// is layered with `context`, so `{error:#}` remains "headline: output" as before.
/// The UI uses [`failure_output`] to extract just the output and append it to its own headline
/// (this crate doesn't know i18n). For a commit blocked by a hook, the hook's output goes here.
#[derive(Debug)]
pub struct CommandFailed {
    pub output: String,
}

impl std::fmt::Display for CommandFailed {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.output)
    }
}

impl std::error::Error for CommandFailed {}

/// If unsuccessful, wrap the output in [`CommandFailed`] and layer the headline into an error.
fn ensure_command_success(output: &CommandOutput, headline: &str) -> Result<()> {
    if output.success() {
        return Ok(());
    }
    Err(anyhow::Error::new(CommandFailed {
        output: git_fail_message(output),
    })
    .context(headline.to_string()))
}

/// The "reason" part of an error (appended to the UI headline): the output if git / gh failed,
/// or the whole error chain (`{error:#}`) if the process couldn't start, etc.
pub fn failure_output(error: &anyhow::Error) -> String {
    match error.downcast_ref::<CommandFailed>() {
        Some(failed) => failed.output.clone(),
        None => format!("{error:#}"),
    }
}

/// Stage changes (`git add -- <path>`).
pub fn stage_path(dir: &Path, path: &Path) -> Result<()> {
    stage_path_on(&LocalHost, dir, path)
}

pub fn stage_path_on(host: &dyn Host, dir: &Path, path: &Path) -> Result<()> {
    let path = path.to_string_lossy().into_owned();
    let output = run_git(host, dir, ["add", "--", path.as_str()]).context("git add failed")?;
    ensure_command_success(&output, "staging failed")
}

/// Stage all changes (`git add -A`).
pub fn stage_all(dir: &Path) -> Result<()> {
    stage_all_on(&LocalHost, dir)
}

pub fn stage_all_on(host: &dyn Host, dir: &Path) -> Result<()> {
    let output = run_git(host, dir, ["add", "-A"]).context("git add -A failed")?;
    ensure_command_success(&output, "staging failed")
}

/// Result of the explorer's "Discard Changes" (D16).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiscardOutcome {
    /// Restored to HEAD's contents (both index and worktree).
    Restored,
    /// The file became unmanaged by git (untracked or added while absent from HEAD). git has no content to
    /// restore, so **the caller must clean up the file** (move it to Trash = a reversible form).
    Untracked,
}

/// Discard one file's changes and restore HEAD's state (`git restore --source=HEAD --staged --worktree`).
/// For a file absent from HEAD (untracked or intent-to-add), just remove it from the index and return [`DiscardOutcome::Untracked`]
/// Don't discard conflicted files (a human decides which content to keep).
pub fn discard_path_on(host: &dyn Host, dir: &Path, path: &Path) -> Result<DiscardOutcome> {
    let path_arg = path.to_string_lossy().into_owned();
    let output = run_git(
        host,
        dir,
        [
            "--no-optional-locks",
            "status",
            "--porcelain=v1",
            "--untracked-files=all",
            "--no-renames",
            "-z",
            "--",
            path_arg.as_str(),
        ],
    )
    .context("git status failed")?;
    anyhow::ensure!(
        output.success(),
        "can't read changes: {}",
        git_fail_message(&output)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    let Some(entry) = stdout
        .split('\0')
        .find(|entry| entry.len() >= 4 && &entry[2..3] == " ")
    else {
        anyhow::bail!("no changes: {}", path.display());
    };
    let (index, worktree) = (entry.as_bytes()[0], entry.as_bytes()[1]);
    match classify_status(index, worktree) {
        StatusKind::Untracked => return Ok(DiscardOutcome::Untracked),
        StatusKind::Conflicted => {
            anyhow::bail!("don't discard a conflicted file: {}", path.display())
        }
        _ => {}
    }
    if index == b'A' {
        let output = run_git(
            host,
            dir,
            ["rm", "--cached", "--quiet", "--", path_arg.as_str()],
        )
        .context("git rm --cached failed")?;
        anyhow::ensure!(
            output.success(),
            "can't remove from the index: {}",
            git_fail_message(&output)
        );
        return Ok(DiscardOutcome::Untracked);
    }
    let output = run_git(
        host,
        dir,
        [
            "restore",
            "--source=HEAD",
            "--staged",
            "--worktree",
            "--",
            path_arg.as_str(),
        ],
    )
    .context("git restore failed")?;
    anyhow::ensure!(
        output.success(),
        "can't discard changes: {}",
        git_fail_message(&output)
    );
    Ok(DiscardOutcome::Restored)
}

/// Unstage (`git restore --staged -- <path>`).
pub fn unstage_path(dir: &Path, path: &Path) -> Result<()> {
    unstage_path_on(&LocalHost, dir, path)
}

pub fn unstage_path_on(host: &dyn Host, dir: &Path, path: &Path) -> Result<()> {
    let path = path.to_string_lossy().into_owned();
    let output = run_git(host, dir, ["restore", "--staged", "--", path.as_str()])
        .context("git restore --staged failed")?;
    ensure_command_success(&output, "unstaging failed")
}

/// Commit staged changes (`git commit -m <message>`). Fails on an empty message or no staged changes.
/// An explicit user action, so **hooks run** (if pre-commit / commit-msg blocks it, their output is in
/// [`CommandFailed`]).
pub fn commit(dir: &Path, message: &str) -> Result<()> {
    commit_on(&LocalHost, dir, message)
}

pub fn commit_on(host: &dyn Host, dir: &Path, message: &str) -> Result<()> {
    anyhow::ensure!(!message.trim().is_empty(), "commit message is empty");
    let output =
        run_git_user_action(host, dir, ["commit", "-m", message]).context("git commit failed")?;
    ensure_command_success(&output, "commit failed")
}

/// Fold staged changes (or just a reword, with nothing staged) into the last commit
/// (`git commit --amend`). With a message it replaces the last commit's message; `None` keeps it
/// (`--no-edit`). An explicit user action, so **hooks run** (output in [`CommandFailed`]).
pub fn amend(dir: &Path, message: Option<&str>) -> Result<()> {
    amend_on(&LocalHost, dir, message)
}

pub fn amend_on(host: &dyn Host, dir: &Path, message: Option<&str>) -> Result<()> {
    let output = match message {
        Some(message) => {
            anyhow::ensure!(!message.trim().is_empty(), "commit message is empty");
            run_git_user_action(host, dir, ["commit", "--amend", "-m", message])
        }
        None => run_git_user_action(host, dir, ["commit", "--amend", "--no-edit"]),
    }
    .context("git commit --amend failed")?;
    ensure_command_success(&output, "amend failed")
}

/// Create and switch to a new branch (`git switch -c <name>`). Fails if the name exists.
pub fn create_branch(dir: &Path, name: &str) -> Result<()> {
    create_branch_on(&LocalHost, dir, name)
}

pub fn create_branch_on(host: &dyn Host, dir: &Path, name: &str) -> Result<()> {
    anyhow::ensure!(!name.trim().is_empty(), "branch name is empty");
    let output = run_git(host, dir, ["switch", "-c", name]).context("git switch -c failed")?;
    ensure_command_success(&output, "branch creation failed")
}

/// Delete a branch (`git branch -d`; `-D` with `force`). git refuses to delete the current branch.
pub fn delete_branch(dir: &Path, name: &str, force: bool) -> Result<()> {
    delete_branch_on(&LocalHost, dir, name, force)
}

pub fn delete_branch_on(host: &dyn Host, dir: &Path, name: &str, force: bool) -> Result<()> {
    let flag = if force { "-D" } else { "-d" };
    let output = run_git(host, dir, ["branch", flag, name]).context("git branch -d failed")?;
    anyhow::ensure!(
        output.success(),
        "branch deletion failed: {}",
        git_fail_message(&output)
    );
    Ok(())
}

/// Push the current branch (`git push`). If no upstream is set, retry with `-u origin <branch>`
/// (the usual first-push flow). Return an error if there's no remote.
/// An explicit user action, so **hooks run** (if pre-push blocks it, its output is in [`CommandFailed`]).
pub fn push(dir: &Path) -> Result<()> {
    push_on(&LocalHost, dir)
}

pub fn push_on(host: &dyn Host, dir: &Path) -> Result<()> {
    let output = run_git_user_action(host, dir, ["push"]).context("git push failed")?;
    if output.success() {
        return Ok(());
    }
    let stderr = String::from_utf8_lossy(&output.stderr);
    if stderr.contains("has no upstream") || stderr.contains("--set-upstream") {
        let branch = git_current_branch_on(host, dir)
            .context("push: can't get the current branch (detached HEAD?)")?;
        let retry = run_git_user_action(
            host,
            dir,
            ["push", "--set-upstream", "origin", branch.as_str()],
        )
        .context("git push --set-upstream failed")?;
        return ensure_command_success(&retry, "push failed");
    }
    ensure_command_success(&output, "push failed")
}

/// Pull from upstream (`git pull --ff-only`). Fail if it can't fast-forward (safe side; no merge).
pub fn pull(dir: &Path) -> Result<()> {
    pull_on(&LocalHost, dir)
}

pub fn pull_on(host: &dyn Host, dir: &Path) -> Result<()> {
    let output = run_git(host, dir, ["pull", "--ff-only"]).context("git pull failed")?;
    ensure_command_success(&output, "pull failed")
}

// ── GitHub integration (M8: via `gh` CLI, run on the same host as git = same flow for remote repos) ──

/// Run `gh` in `dir` (via the host, like git).
fn run_gh<I, S>(host: &dyn Host, dir: &Path, args: I) -> Result<CommandOutput>
where
    I: IntoIterator<Item = S>,
    S: Into<String>,
{
    host.run_command(&CommandSpec::new("gh", dir).args(args))
}

/// Return `owner/repo` if the origin remote is GitHub (used to decide whether to show the PR button). `None` otherwise.
pub fn github_slug(dir: &Path) -> Option<String> {
    github_slug_on(&LocalHost, dir)
}

pub fn github_slug_on(host: &dyn Host, dir: &Path) -> Option<String> {
    let output = run_git(host, dir, ["remote", "get-url", "origin"]).ok()?;
    if !output.success() {
        return None;
    }
    parse_github_slug(String::from_utf8_lossy(&output.stdout).trim())
}

/// Extract `owner/repo` from a GitHub remote URL. Accepts **github.com and GitHub Enterprise Server**
/// hosts — any host whose name contains "github" (e.g. `github.acme.com`) or a `ghe.` domain segment
/// (e.g. `ghe.acme.com`) — in https, http, ssh, git and scp (`git@host:owner/repo.git`) forms. Other
/// forges (GitLab, Bitbucket, ...) return None — the PR actions shell out to `gh`, which only speaks
/// GitHub. Pure function for tests.
fn parse_github_slug(url: &str) -> Option<String> {
    let stripped = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))
        .or_else(|| url.strip_prefix("ssh://"))
        .or_else(|| url.strip_prefix("git://"));
    let had_scheme = stripped.is_some();
    let rest = stripped.unwrap_or(url);
    // Separator: the scp form has `user@host:owner/repo` (colon before any slash); a URL's colon is
    // only ever a port, so there the slash always separates (the port is stripped from the host below).
    let (host, path) = match rest.split_once(':') {
        Some((before, after)) if !had_scheme && !before.contains('/') => (before, after),
        _ => rest.split_once('/')?,
    };
    let host = host.rsplit('@').next().unwrap_or(host); // strip a `git@` / `ssh://git@` user
    let host = host.split(':').next().unwrap_or(host); // strip a `:port`
    let host = host.to_ascii_lowercase();
    // github.com / github.acme.com / git.ghe.acme.com — but not a host that merely embeds "ghe" ("meghen.com").
    if !host.contains("github") && !host.contains("ghe.") {
        return None;
    }
    let slug = path.trim_end_matches('/').trim_end_matches(".git");
    let mut parts = slug.split('/');
    let owner = parts.next().filter(|part| !part.is_empty())?;
    let repo = parts.next().filter(|part| !part.is_empty())?;
    // Accept exactly two segments for owner/repo (reject extras).
    parts.next().is_none().then(|| format!("{owner}/{repo}"))
}

/// Open the PR creation page in a browser for the current branch (`gh pr create --web`).
/// Review and create in the browser = safe side (no in-app input needed).
pub fn create_pr(dir: &Path) -> Result<()> {
    create_pr_on(&LocalHost, dir)
}

pub fn create_pr_on(host: &dyn Host, dir: &Path) -> Result<()> {
    let output = run_gh(host, dir, ["pr", "create", "--web"])
        .context("gh pr create failed (is gh installed?)")?;
    ensure_command_success(&output, "PR creation failed")
}

/// Open the current branch's PR in a browser (or the repo's top page if none).
pub fn open_pr_web(dir: &Path) -> Result<()> {
    open_pr_web_on(&LocalHost, dir)
}

pub fn open_pr_web_on(host: &dyn Host, dir: &Path) -> Result<()> {
    // First the current branch's PR; if none, the repo top page.
    if run_gh(host, dir, ["pr", "view", "--web"])
        .map(|output| output.success())
        .unwrap_or(false)
    {
        return Ok(());
    }
    let output = run_gh(host, dir, ["repo", "view", "--web"])
        .context("gh repo view failed (is gh installed?)")?;
    ensure_command_success(&output, "can't open the repository")
}

// ── AI commit message generation (M8: AI-agent-native; pass the diff to the default agent's CLI) ──

/// Generate one commit message by passing tracked changes (`git diff HEAD`) to the default agent's CLI.
/// `template` = the default agent's one-shot template ([`oneshot_text_on`]; Claude Code / Codex / OpenCode).
/// `prompt` = the instruction, usually resolved from the `commit_message_prompt` setting via
/// [`commit_message_prompt`]. Returns Err when there is no diff, the CLI is missing, or generation fails.
/// It runs through `host`, so it also works on remote projects (as long as the CLI is installed there).
pub fn ai_commit_message_on(
    host: &dyn Host,
    dir: &Path,
    template: &str,
    prompt: &str,
) -> Result<String> {
    let output = run_git(host, dir, ["diff", "HEAD"]).context("can't run git diff")?;
    ensure_command_success(&output, "can't get the diff")?;
    let diff = String::from_utf8_lossy(&output.stdout).to_string();
    // `git diff HEAD` cannot see untracked (new) files, yet the commit stages them — list them so
    // "new files only" work is summarizable instead of failing with "no diff" while the panel
    // clearly shows changes.
    let untracked = untracked_files_on(host, dir)?;
    let input = commit_message_input(&diff, &untracked);
    anyhow::ensure!(input.is_some(), "no diff (stage or edit something first)");
    let input = bound_diff_for_commit_message(&input.unwrap_or_default());
    let message = oneshot_text_on(host, dir, &input, template, prompt)?;
    anyhow::ensure!(!message.trim().is_empty(), "generated result is empty");
    Ok(message.trim().to_string())
}

/// Untracked (new) files (`git ls-files --others --exclude-standard`), one path per line.
fn untracked_files_on(host: &dyn Host, dir: &Path) -> Result<Vec<String>> {
    let output = run_git(host, dir, ["ls-files", "--others", "--exclude-standard"])
        .context("can't list untracked files")?;
    ensure_command_success(&output, "can't list untracked files")?;
    Ok(String::from_utf8_lossy(&output.stdout)
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(str::to_string)
        .collect())
}

/// Input text for the commit-message helper: the tracked diff plus a listing of new (untracked)
/// files — plain `git diff HEAD` cannot see those, yet the commit stages them. `None` when there
/// is nothing at all to describe.
fn commit_message_input(diff: &str, untracked: &[String]) -> Option<String> {
    let has_diff = !diff.trim().is_empty();
    if !has_diff && untracked.is_empty() {
        return None;
    }
    let mut input = String::new();
    if has_diff {
        input.push_str(diff);
        if !input.ends_with('\n') {
            input.push('\n');
        }
    }
    if !untracked.is_empty() {
        input.push_str(if has_diff {
            "\nAlso new (untracked; they are part of this commit):\n"
        } else {
            "No tracked changes; these files are new (untracked):\n"
        });
        for path in untracked {
            input.push_str("- ");
            input.push_str(path);
            input.push('\n');
        }
    }
    Some(input)
}

/// At-a-glance worktree info (⌘O dashboard, M12-12).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct WorktreeStatus {
    /// Commits ahead of upstream.
    pub ahead: usize,
    /// Commits behind upstream.
    pub behind: usize,
    /// Whether there are uncommitted changes.
    pub dirty: bool,
}

/// Get a worktree's ahead/behind and dirty status in one command (`git status --short --branch`).
pub fn worktree_status_on(host: &dyn Host, dir: &Path) -> Result<WorktreeStatus> {
    // Go through run_git to apply `.git/config` hardening (disable fsmonitor/hooks/ext).
    let output =
        run_git(host, dir, ["status", "--short", "--branch"]).context("can't run git status")?;
    anyhow::ensure!(
        output.success(),
        "git status failed: {}",
        git_fail_message(&output)
    );
    let stdout = String::from_utf8_lossy(&output.stdout).to_string();
    Ok(parse_status_branch(&stdout))
}

/// Parse the output of `git status --short --branch` (pure, split out for tests).
/// First line `## main...origin/main [ahead 1, behind 2]` + number of remaining lines = dirty.
fn parse_status_branch(stdout: &str) -> WorktreeStatus {
    let mut status = WorktreeStatus::default();
    let mut lines = stdout.lines();
    if let Some(first) = lines.next() {
        if let Some(bracket) = first.find('[') {
            let inside = first[bracket + 1..].trim_end_matches(']');
            for part in inside.split(',') {
                let part = part.trim();
                if let Some(count) = part.strip_prefix("ahead ") {
                    status.ahead = count.trim().parse().unwrap_or(0);
                } else if let Some(count) = part.strip_prefix("behind ") {
                    status.behind = count.trim().parse().unwrap_or(0);
                }
            }
        }
    }
    status.dirty = lines.any(|line| !line.trim().is_empty());
    status
}

/// Rewrite selected code according to a natural-language instruction (⌘I inline edit, M12-8).
/// Pass "instruction + target code" to the default agent's CLI (`template`, [`oneshot_text_on`]) **via a temp file**,
/// and receive only the rewritten code. Since both go through files, there's no shell-quoting concern.
/// Via the host, so it works remotely too (if the CLI is available).
pub fn inline_rewrite_on(
    host: &dyn Host,
    dir: &Path,
    instruction: &str,
    code: &str,
    template: &str,
) -> Result<String> {
    // Normalize the instruction to one line (keep the payload structure simple).
    let instruction = instruction.replace(['\n', '\r'], " ");
    let payload = format!("Instruction: {instruction}\n--- Code to rewrite ---\n{code}");
    let text = oneshot_text_on(host, dir, &payload, template, INLINE_REWRITE_PROMPT)?;
    // Match the original code's trailing newline (LLMs tend to add one → remove diff noise).
    let text = if code.ends_with('\n') {
        format!("{}\n", text.trim_end_matches('\n'))
    } else {
        text.trim_end_matches('\n').to_string()
    };
    anyhow::ensure!(!text.trim().is_empty(), "generated result is empty");
    Ok(text)
}

/// Generate one shell command from natural language (⌘I terminal counterpart, M12-8).
/// The generated command is **inserted only** (the caller leaves execution to the user's Enter).
pub fn inline_command_on(
    host: &dyn Host,
    dir: &Path,
    instruction: &str,
    template: &str,
) -> Result<String> {
    let instruction = instruction.replace(['\n', '\r'], " ");
    let payload = format!("Task: {instruction}");
    let text = oneshot_text_on(host, dir, &payload, template, INLINE_COMMAND_PROMPT)?;
    // Only the first non-empty line (even if multiple lines are returned, keep one command).
    let command = text
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or_default()
        .to_string();
    anyhow::ensure!(!command.is_empty(), "generated result is empty");
    Ok(command)
}

/// Get a concise one-line thread title from the opening of a conversation (AI auto-naming, #6).
/// Same shape as `inline_command_on` (temp file avoids shell quoting; via the host, so it works remotely too).
/// Failure (CLI missing, empty response) is `Err`; the caller quietly keeps the default name.
pub fn name_thread_on(
    host: &dyn Host,
    dir: &Path,
    excerpt: &str,
    template: &str,
) -> Result<String> {
    oneshot_line_on(host, dir, excerpt, template, THREAD_TITLE_PROMPT, 24)
}

// Fixed instructions mycoder passes to the default agent's CLI for its own helper tasks.
// Do not include quotes, dollar signs or backticks: they are embedded in double quotes for sh -c.

/// Instruction for inline edits ([`inline_rewrite_on`]).
const INLINE_REWRITE_PROMPT: &str =
    "Follow the instruction on the first line and rewrite the code after the separator. \
     Output only the full rewritten code. Do not add commentary, explanations or code fences. \
     Keep the original indentation and blank lines. Answer immediately without using tools.";

/// Instruction for command generation ([`inline_command_on`]).
const INLINE_COMMAND_PROMPT: &str =
    "Output a single shell command that does what the input asks for. Target zsh on macOS. \
     Answer immediately without using tools. Output only the command: no explanation, preamble \
     or code fences.";

/// Instruction for AI commit messages ([`ai_commit_message_on`]). Follows Conventional Commits 1.0.0
/// (https://www.conventionalcommits.org/en/v1.0.0/). Embedded in a shell command as the template's
/// `{prompt}`, so it must stay one line without double quotes, `$` or backticks
/// ([`settings_core::validate_commit_message_prompt`]; a project test keeps this const honest).
/// Its first characters are also a session-list hiding prefix ([`helper_prompts`]), so keep the opening.
const COMMIT_MESSAGE_PROMPT: &str =
    "Read the git diff below and write one commit message in English that follows Conventional \
     Commits 1.0.0. First line: type(scope): short summary in the imperative mood, at most 72 \
     characters, no trailing period. type is one of feat, fix, docs, style, refactor, perf, test, \
     build, ci, chore or revert; the scope is optional. Mark breaking changes with an exclamation \
     mark after type(scope) or a BREAKING CHANGE: footer. After a blank line you may add a short \
     body explaining what and why. The diff may be truncated; summarize only what you can see. \
     Answer immediately without using tools. Output only the message body: no preamble, \
     explanation, quotation marks or code fences.";

/// The commit-message instruction in use: the user's `commit_message_prompt` setting when set,
/// otherwise the built-in Conventional Commits instruction ([`COMMIT_MESSAGE_PROMPT`]).
pub fn commit_message_prompt(custom: &str) -> &str {
    if custom.trim().is_empty() {
        COMMIT_MESSAGE_PROMPT
    } else {
        custom
    }
}

/// Instruction for automatic thread titles ([`name_thread_on`]).
const THREAD_TITLE_PROMPT: &str =
    "The input is the opening of a conversation with an agent. Give it a short English title. \
     At most 24 characters, no punctuation, quotes, numbering or symbols. Answer immediately \
     without using tools. Output only the title on one line.";

/// Cap the diff passed to the commit-message helper: huge diffs make generation slow and add little
/// to a short message. Keeps the beginning (file headers and first hunks) and marks truncation.
const COMMIT_DIFF_MAX_LINES: usize = 400;
const COMMIT_DIFF_MAX_LINE_CHARS: usize = 500;

fn bound_diff_for_commit_message(diff: &str) -> String {
    let mut result = String::new();
    let mut truncated = false;
    for (index, line) in diff.lines().enumerate() {
        if index >= COMMIT_DIFF_MAX_LINES {
            truncated = true;
            break;
        }
        let shortened: String = line.chars().take(COMMIT_DIFF_MAX_LINE_CHARS).collect();
        truncated |= shortened.chars().count() < line.chars().count();
        result.push_str(&shortened);
        result.push('\n');
    }
    if truncated {
        result.push_str("... diff truncated ...\n");
    }
    result
}

/// Instructions mycoder sends to the agent CLI for its own tasks (inline edits, command generation,
/// naming, commit messages, the daily plan). These conversations also appear in the agent's session
/// list (ACP session/list), so the history view hides them by their leading text (O15).
pub fn helper_prompts() -> [&'static str; 5] {
    [
        INLINE_REWRITE_PROMPT,
        INLINE_COMMAND_PROMPT,
        THREAD_TITLE_PROMPT,
        COMMIT_MESSAGE_PROMPT,
        todos::DAILY_PLAN_PROMPT,
    ]
}

/// Generic one-line generation (shared by thread naming and Tier 2 transition snapshot summaries, FLEET-CONTROL-PLAN P4).
/// Take the first non-empty line from [`oneshot_text_on`]'s result, strip quotes, and truncate to `max_chars`.
pub fn oneshot_line_on(
    host: &dyn Host,
    dir: &Path,
    input: &str,
    template: &str,
    prompt: &str,
    max_chars: usize,
) -> Result<String> {
    let text = oneshot_text_on(host, dir, input, template, prompt)?;
    // First non-empty line; strip surrounding quotes/brackets/whitespace; clamp to `max_chars` (curb LLM verbosity).
    let line: String = text
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or_default()
        .trim_matches(|c: char| {
            matches!(
                c,
                '"' | '\'' | '\u{300c}' | '\u{300d}' | '\u{300e}' | '\u{300f}' | '\u{3000}' | ' '
            )
        })
        .chars()
        .take(max_chars)
        .collect();
    anyhow::ensure!(!line.trim().is_empty(), "oneshot result is empty");
    Ok(line.trim().to_string())
}

/// Hard limit for one-shot helper CLI calls. A template may add its own shorter timeout.
const ONESHOT_TIMEOUT_SECS: u64 = 60;

/// Single-quote a shell string for `sh -c`: an embedded quote closes and reopens the literal.
fn oneshot_sh_quote(text: &str) -> String {
    format!("'{}'", text.replace('\'', "'\\''"))
}

/// Generic one-shot generation (shared by commit messages, inline edits, command generation, the daily
/// plan, naming, and summaries).
/// Writes `input` to a temp file, pipes it into the default agent's CLI, and returns the whole output
/// (code fences are stripped).
///
/// `template` = the per-agent shell template (`AgentKind::oneshot`; {prompt} = instruction,
/// {excerpt} = input file, {out} = final-message output file). Each CLI's quirks are absorbed so stdout
/// holds only the clean result: `claude -p` writes plain stdout, `codex exec` dirties stdout with agent
/// output (so --output-last-message + cat is used), and `opencode run` prints only text to stdout when it
/// is not a TTY. Calls are capped at 60 seconds unless the template specifies its own timeout.
/// `prompt` must not contain quotes, `$`, or backticks (it is embedded in double quotes for `sh -c`).
pub fn oneshot_text_on(
    host: &dyn Host,
    dir: &Path,
    input: &str,
    template: &str,
    prompt: &str,
) -> Result<String> {
    let unix_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_millis())
        .unwrap_or(0);
    let temp = PathBuf::from(format!("/tmp/mycoder-oneshot-{unix_ms}.txt"));
    let out = PathBuf::from(format!("/tmp/mycoder-oneshot-{unix_ms}.out"));
    host.write_file(&temp, input.as_bytes(), host::WriteCondition::Any)
        .context("failed to create oneshot temp file")?;
    let body = template
        .replace("{prompt}", prompt)
        .replace("{excerpt}", &temp.display().to_string())
        .replace("{out}", &out.display().to_string());
    // A hung CLI must not block a UI action forever. Use `timeout` when the host has it (Linux),
    // `gtimeout` as the macOS coreutils name, and fall back to the plain body otherwise. The body
    // goes through a nested `sh -c` so multi-command templates are one timeout target; single-quote
    // it so the outer shell cannot reinterpret its redirects, variables or pipes. A template that
    // already specifies its own timeout is left alone so users can choose a different limit.
    let command = if body.contains("timeout ") || body.contains("gtimeout ") {
        body.clone()
    } else {
        let quoted = oneshot_sh_quote(&body);
        format!(
            "if command -v timeout >/dev/null 2>&1; then timeout {secs} sh -c {quoted}; \
             elif command -v gtimeout >/dev/null 2>&1; then gtimeout {secs} sh -c {quoted}; \
             else {body}; fi",
            secs = ONESHOT_TIMEOUT_SECS,
        )
    };
    let script = format!(
        "{command}; status=$?; rm -f {temp} {out}; exit $status",
        temp = temp.display(),
        out = out.display()
    );
    // The script body uses POSIX syntax (pipes, `$?`, `rm -f`), so just swapping the shell won't work.
    // Explicitly refuse on local Windows (WINDOWS-PORT.md §D3).
    anyhow::ensure!(
        host.has_posix_shell(),
        "this feature requires a POSIX shell and isn't available on Windows yet"
    );
    let output = host
        .run_command(&host.shell_script(script.as_str(), dir))
        .context("generation failed (is the default agent's CLI installed?)")?;
    if !output.success() {
        // The CLIs keep their diagnostics on stderr; print the tail so a terminal launch of mycoder
        // shows the raw reason (the toast alone carries only the gist).
        let stderr = String::from_utf8_lossy(&output.stderr);
        let all: Vec<char> = stderr.trim().chars().collect();
        let start = all.len().saturating_sub(400);
        let tail: String = all[start..].iter().collect();
        eprintln!("[git-ai] helper CLI exit {:?}: {tail}", output.status_code);
    }
    anyhow::ensure!(
        output.status_code != Some(124),
        "generation timed out after {} seconds",
        ONESHOT_TIMEOUT_SECS
    );
    anyhow::ensure!(
        output.success(),
        "generation failed: {}",
        git_fail_message(&output)
    );
    let raw = String::from_utf8_lossy(&output.stdout).to_string();
    // Claude Code writes API failures to stdout with exit code 0. Don't use them as answers.
    anyhow::ensure!(
        !raw.trim_start().starts_with("API Error:"),
        "generation failed: {}",
        raw.trim()
    );
    Ok(strip_code_fence(&raw))
}

/// If the output is wrapped in ``` fences, extract the contents (pass through otherwise).
fn strip_code_fence(raw: &str) -> String {
    let trimmed = raw.trim();
    if !trimmed.starts_with("```") {
        return trimmed.to_string();
    }
    let mut lines: Vec<&str> = trimmed.lines().collect();
    if lines.len() >= 2 && lines.last().is_some_and(|line| line.trim() == "```") {
        lines.pop();
        lines.remove(0);
        return lines.join("\n");
    }
    trimmed.to_string()
}

/// One change for the commit panel (staged / unstaged kept separate; the same file can appear in both).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkingChange {
    pub path: PathBuf,
    /// Index-side (staged) status. `None` if unchanged.
    pub staged: Option<StatusKind>,
    /// Worktree-side (unstaged) status. `None` if unchanged.
    pub unstaged: Option<StatusKind>,
}

/// Read working-tree changes split into staged / unstaged (for the commit panel). Returned paths are **absolute**.
/// `git_status` folds XY into one status for coloring; this keeps index and worktree separate.
pub fn git_changes(dir: &Path) -> Vec<WorkingChange> {
    git_changes_on(&LocalHost, dir)
}

/// One file changed from `base` to the working tree (for a Task's "Changes" pane and `+N −M`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffFile {
    /// **Absolute** path (same approach as `git_changes`, so the opener doesn't need to know the worktree).
    pub path: PathBuf,
    pub kind: StatusKind,
    /// Lines added / deleted. Binary files are 0/0 (git returns `-`).
    pub added: usize,
    pub deleted: usize,
}

/// List of files changed from `base` to the working tree (`git diff --numstat` + `--name-status`).
/// Includes both committed and uncommitted changes = "what this Task changed since base". Untracked files don't appear in git's
/// diff, so they're excluded (callers add `git_status`'s Untracked). `None` if it can't be read.
pub fn git_diff_files_on(host: &dyn Host, dir: &Path, base: &str) -> Option<Vec<DiffFile>> {
    let repo = git_repo_root_on(host, dir)?;
    let run = |format: &str| {
        run_git(
            host,
            &repo,
            [
                "--no-optional-locks",
                "diff",
                format,
                "--no-renames",
                "-z",
                base,
            ],
        )
        .ok()
        .filter(|output| output.success())
        .map(|output| String::from_utf8_lossy(&output.stdout).to_string())
    };
    let counts = parse_numstat(&run("--numstat")?);
    let kinds = parse_name_status(&run("--name-status")?);
    Some(
        kinds
            .into_iter()
            .map(|(kind, path)| {
                let (added, deleted) = counts
                    .iter()
                    .find(|(_, _, candidate)| candidate == &path)
                    .map_or((0, 0), |(added, deleted, _)| (*added, *deleted));
                DiffFile {
                    path: repo.join(&path),
                    kind,
                    added,
                    deleted,
                }
            })
            .collect(),
    )
}

/// `--numstat -z`: repeated `<added>\t<deleted>\t<path>\0`. Binaries are `-\t-\t<path>` (held as 0/0).
fn parse_numstat(text: &str) -> Vec<(usize, usize, String)> {
    text.split('\0')
        .filter_map(|entry| {
            let mut fields = entry.splitn(3, '\t');
            let added = fields.next()?;
            let deleted = fields.next()?;
            let path = fields.next()?;
            Some((
                added.parse().unwrap_or(0),
                deleted.parse().unwrap_or(0),
                path.to_string(),
            ))
        })
        .collect()
}

/// `--name-status -z`: repeated `<letter>\0<path>\0` (with `--no-renames`, one item = two fields).
fn parse_name_status(text: &str) -> Vec<(StatusKind, String)> {
    let mut fields = text.split('\0');
    let mut files = Vec::new();
    while let (Some(letter), Some(path)) = (fields.next(), fields.next()) {
        let kind = match letter.chars().next() {
            Some('A') => StatusKind::Added,
            Some('D') => StatusKind::Deleted,
            Some('U') => StatusKind::Conflicted,
            Some(_) => StatusKind::Modified,
            None => continue,
        };
        files.push((kind, path.to_string()));
    }
    files
}

pub fn git_changes_on(host: &dyn Host, dir: &Path) -> Vec<WorkingChange> {
    let Some(repo) = git_repo_root_on(host, dir) else {
        return Vec::new();
    };
    let output = run_git(
        host,
        &repo,
        [
            "--no-optional-locks",
            "status",
            "--porcelain=v1",
            "--untracked-files=all",
            "--no-renames",
            "-z",
        ],
    );
    let Ok(output) = output else {
        return Vec::new();
    };
    if !output.success() {
        return Vec::new();
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    let mut changes = Vec::new();
    for entry in stdout.split('\0') {
        if entry.len() < 4 || &entry[2..3] != " " {
            continue;
        }
        let path = &entry[3..];
        if path.ends_with('/') {
            continue; // untracked directory (its files are picked up individually)
        }
        let bytes = entry.as_bytes();
        let staged = index_status(bytes[0]);
        let unstaged = worktree_status(bytes[1]);
        if staged.is_none() && unstaged.is_none() {
            continue;
        }
        changes.push(WorkingChange {
            path: repo.join(path),
            staged,
            unstaged,
        });
    }
    changes
}

/// Map one index-side character to `StatusKind` (' ' and '?' mean "no index change" → `None`).
fn index_status(x: u8) -> Option<StatusKind> {
    match x {
        b' ' | b'?' => None,
        b'A' => Some(StatusKind::Added),
        b'D' => Some(StatusKind::Deleted),
        b'U' => Some(StatusKind::Conflicted),
        _ => Some(StatusKind::Modified),
    }
}

/// Map one worktree-side character to `StatusKind` (' ' → `None`, '?' → Untracked).
fn worktree_status(y: u8) -> Option<StatusKind> {
    match y {
        b' ' => None,
        b'?' => Some(StatusKind::Untracked),
        b'A' => Some(StatusKind::Added),
        b'D' => Some(StatusKind::Deleted),
        b'U' => Some(StatusKind::Conflicted),
        _ => Some(StatusKind::Modified),
    }
}

// ── Git graph (M8: commit graph; color conveys direction = lane colors on the palette) ──

/// One row of the git graph (log entry + assigned lanes). Rendered railway-style: lines are drawn as rectangles.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GraphCommit {
    pub short_hash: String,
    pub summary: String,
    /// Ref labels (`HEAD -> main`, `origin/main`, tags, etc.).
    pub refs: Vec<String>,
    /// Commit time as a unix timestamp in **seconds** (0 when unknown) → relative "2h ago" labels.
    pub time_unix_secs: i64,
    /// Lane the commit dot sits in.
    pub dot_lane: usize,
    /// Lanes of vertical lines extending into the top half (lines descending from the row above).
    pub lanes_in: Vec<usize>,
    /// Lanes of vertical lines extending into the bottom half (lines descending to the row below).
    pub lanes_out: Vec<usize>,
    /// Lanes connected horizontally to the dot (`dot_lane`) (branch = second parent / merge = converging child).
    pub connectors: Vec<usize>,
}

/// Raw commit before log analysis (parents, summary, refs). Input to lane assignment.
struct RawCommit {
    hash: String,
    parents: Vec<String>,
    summary: String,
    refs: Vec<String>,
    time_unix_secs: i64,
}

/// Return the commit graph for the last `limit` commits (`git log` → lane assignment). Empty outside a repo.
pub fn git_log_graph(dir: &Path, limit: usize) -> Vec<GraphCommit> {
    git_log_graph_on(&LocalHost, dir, limit)
}

pub fn git_log_graph_on(host: &dyn Host, dir: &Path, limit: usize) -> Vec<GraphCommit> {
    let count = format!("-n{limit}");
    let output = run_git(
        host,
        dir,
        [
            "--no-optional-locks",
            "log",
            count.as_str(),
            // topo order guarantees "children always before parents" (a lane-assumption) = same order as git log --graph.
            "--topo-order",
            // %h=short hash %p=short parents %s=summary %D=ref names %ct=committer time (unix secs).
            // 0x1f separated, one line per commit.
            "--pretty=format:%h%x1f%p%x1f%s%x1f%D%x1f%ct",
        ],
    );
    let Ok(output) = output else {
        return Vec::new();
    };
    if !output.success() {
        return Vec::new();
    }
    let text = String::from_utf8_lossy(&output.stdout);
    let mut raws = Vec::new();
    for line in text.lines() {
        let mut parts = line.split('\u{1f}');
        let hash = match parts.next() {
            Some(hash) if !hash.is_empty() => hash.to_string(),
            _ => continue,
        };
        let parents = parts
            .next()
            .unwrap_or("")
            .split_whitespace()
            .map(str::to_string)
            .collect();
        let summary = parts.next().unwrap_or("").to_string();
        let refs = parts
            .next()
            .unwrap_or("")
            .split(',')
            .map(|item| item.trim().to_string())
            .filter(|item| !item.is_empty())
            .collect();
        let time_unix_secs = parts
            .next()
            .and_then(|time| time.trim().parse::<i64>().ok())
            .unwrap_or(0);
        raws.push(RawCommit {
            hash,
            parents,
            summary,
            refs,
            time_unix_secs,
        });
    }
    layout_graph(&raws)
}

/// Lane assignment (vertical lanes like git log --graph + branch/merge connectors). Pure function for tests.
fn layout_graph(raws: &[RawCommit]) -> Vec<GraphCommit> {
    // lanes[l] = commit hash that lane is waiting to draw next (empty if none).
    let mut lanes: Vec<Option<String>> = Vec::new();
    let mut result = Vec::with_capacity(raws.len());

    for raw in raws {
        let lanes_in: Vec<usize> = lanes
            .iter()
            .enumerate()
            .filter_map(|(i, lane)| lane.as_ref().map(|_| i))
            .collect();

        // Dot lane: the lane waiting for this commit; if none, a free lane (= branch tip).
        let dot_lane = match lanes
            .iter()
            .position(|lane| lane.as_deref() == Some(raw.hash.as_str()))
        {
            Some(lane) => lane,
            None => match lanes.iter().position(Option::is_none) {
                Some(lane) => lane,
                None => {
                    lanes.push(None);
                    lanes.len() - 1
                }
            },
        };

        let mut connectors = Vec::new();

        // Fold other lanes waiting for the same hash into dot_lane (multiple children converging).
        for (index, lane) in lanes.iter_mut().enumerate() {
            if index != dot_lane && lane.as_deref() == Some(raw.hash.as_str()) {
                *lane = None;
                connectors.push(index);
            }
        }

        // First parent continues in the same lane; no parent means a root (free the lane).
        match raw.parents.first() {
            Some(first) => lanes[dot_lane] = Some(first.clone()),
            None => lanes[dot_lane] = None,
        }
        // Second and later parents go to other lanes (reuse one already waiting, else a free lane, else create one).
        for parent in raw.parents.iter().skip(1) {
            let target = lanes
                .iter()
                .position(|lane| lane.as_deref() == Some(parent.as_str()))
                .or_else(|| lanes.iter().position(Option::is_none))
                .unwrap_or_else(|| {
                    lanes.push(None);
                    lanes.len() - 1
                });
            lanes[target] = Some(parent.clone());
            connectors.push(target);
        }

        // Collapse trailing empty lanes (tighten width; keep interior empty lanes to preserve positions).
        while lanes.last() == Some(&None) {
            lanes.pop();
        }

        let lanes_out: Vec<usize> = lanes
            .iter()
            .enumerate()
            .filter_map(|(i, lane)| lane.as_ref().map(|_| i))
            .collect();

        result.push(GraphCommit {
            short_hash: raw.hash.clone(),
            summary: raw.summary.clone(),
            refs: raw.refs.clone(),
            time_unix_secs: raw.time_unix_secs,
            dot_lane,
            lanes_in,
            lanes_out,
            connectors,
        });
    }
    result
}

/// Kind of one gutter-diff hunk.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HunkKind {
    Added,
    Modified,
    Removed,
}

/// One gutter-diff hunk. `new_range` is the **line range in the current buffer** (0-based, half-open) = key for gutter rendering.
/// For `Removed`, `new_range` is empty (`n..n`) = draw a deletion marker at the boundary of line n.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffHunk {
    pub old_range: std::ops::Range<u32>,
    pub new_range: std::ops::Range<u32>,
    pub kind: HunkKind,
}

/// HEAD version of `file` (absolute path). Using `HEAD:./<name>` (cwd-relative) works correctly in subdirectories.
/// `None` if absent from HEAD (new/untracked) or outside a repo.
fn head_blob_on(host: &dyn Host, dir: &Path, name: &OsStr) -> Option<String> {
    blob_at_on(host, dir, "HEAD", Path::new(name))
}

/// Text of `dir/<relative>` at `rev` (`git show <rev>:./<relative>`, cwd-relative).
/// `None` if absent at that rev, outside a repo, or if `rev` looks like an option (starts with `-`).
fn blob_at_on(host: &dyn Host, dir: &Path, rev: &str, relative: &Path) -> Option<String> {
    if rev.is_empty() || rev.starts_with('-') {
        return None;
    }
    let spec = format!("{rev}:./{}", relative_display(relative));
    let output = run_git(host, dir, ["--no-optional-locks", "show", spec.as_str()]).ok()?;
    output
        .success()
        .then(|| String::from_utf8_lossy(&output.stdout).into_owned())
}

/// Line diff of HEAD version vs current text for `file` (absolute path). Empty if there's no HEAD
/// (new/untracked files are shown via tree/tab colors, so keep the gutter quiet).
pub fn buffer_diff(file: &Path, current: &str) -> Vec<DiffHunk> {
    buffer_diff_on(&LocalHost, file, current)
}

pub fn buffer_diff_on(host: &dyn Host, file: &Path, current: &str) -> Vec<DiffHunk> {
    let (Some(dir), Some(name)) = (file.parent(), file.file_name()) else {
        return Vec::new();
    };
    match head_blob_on(host, dir, name) {
        Some(head) => diff_hunks(&head, current),
        None => Vec::new(),
    }
}

/// Line diff of HEAD text vs current text (imara-diff, Histogram). Pure function for tests.
pub fn diff_hunks(head_text: &str, current: &str) -> Vec<DiffHunk> {
    use imara_diff::intern::InternedInput;
    use imara_diff::sources::lines_with_terminator;
    use imara_diff::Algorithm;
    // Normalize CRLF to LF (otherwise every line looks Modified just from newline differences).
    let head = normalize_newlines(head_text);
    let current = normalize_newlines(current);
    let input = InternedInput::new(
        lines_with_terminator(head.as_str()),
        lines_with_terminator(current.as_str()),
    );
    imara_diff::diff(Algorithm::Histogram, &input, HunkCollector::default())
}

fn normalize_newlines(text: &str) -> String {
    if text.contains('\r') {
        text.replace("\r\n", "\n")
    } else {
        text.to_string()
    }
}

/// Direct-host version of [`Worktree::all_files`] (for background threads; Worktree is Rc and not Send).
/// Root-relative display string (`/` separators) for display and filtering.
///
/// This string appears in ⌘P filtering, tab labels, and search-result headings.
fn relative_display(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

pub fn all_files_on(host: &dyn Host, root: &Path, limit: usize) -> Vec<(PathBuf, String)> {
    let mut files = host
        .list_files(root, limit)
        .unwrap_or_default()
        .into_iter()
        .map(|path| {
            let relative = relative_display(path.strip_prefix(root).unwrap_or(&path));
            (path, relative)
        })
        .collect::<Vec<_>>();
    // Same natural order as the tree (`item2` < `item10`, D16). This matches ⌘P's empty-query ordering.
    files.sort_by(|a, b| natural_name_cmp(&a.1, &b.1));
    files
}

/// ⌘P's second pass (D19): collect files [`all_files_on`] didn't return (mostly gitignored ones),
/// **shallowest first** (breadth-first), up to `limit`. `listed` = paths from the first pass (excluded).
///
/// Walking deep into huge ignored folders like `node_modules` / `target` with equal weight uses up the limit before reaching
/// "occasionally needed" files like those directly under `build/` or `.env`, so we go by depth.
/// Don't follow `.git` or symlinks (avoid cycles). Local only.
pub fn ignored_files_local(
    root: &Path,
    listed: &std::collections::HashSet<PathBuf>,
    limit: usize,
) -> Vec<(PathBuf, String)> {
    let mut found = Vec::new();
    let mut queue = std::collections::VecDeque::from([root.to_path_buf()]);
    while let Some(directory) = queue.pop_front() {
        let Ok(entries) = std::fs::read_dir(&directory) else {
            continue; // skip unreadable folders (permissions, etc.)
        };
        let mut entries = entries.flatten().collect::<Vec<_>>();
        entries.sort_by(|left, right| {
            natural_name_cmp(
                &left.file_name().to_string_lossy(),
                &right.file_name().to_string_lossy(),
            )
        });
        for entry in entries {
            if entry.file_name() == ".git" {
                continue;
            }
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            let path = entry.path();
            if kind.is_dir() {
                queue.push_back(path);
            } else if kind.is_file() && !listed.contains(&path) {
                let relative = relative_display(path.strip_prefix(root).unwrap_or(&path));
                found.push((path, relative));
                if found.len() >= limit {
                    return found;
                }
            }
        }
    }
    found
}

/// HEAD file content (text). None if absent (new files, etc.). For M11 diff tabs / hunk operations.
pub fn head_text_on(host: &dyn Host, file: &Path) -> Option<String> {
    let (dir, name) = (file.parent()?, file.file_name()?);
    head_blob_on(host, dir, name)
}

/// Text of `file` (absolute path) at `rev` (like `git show <rev>:<path>`). If absent at that rev,
/// outside a repo, or unreadable, return `None`. Even if parent folders were deleted, read from the nearest surviving ancestor
/// (so we can show a diff for a deleted file).
pub fn rev_text_on(host: &dyn Host, file: &Path, rev: &str) -> Option<String> {
    let mut anchor = file.parent()?;
    while !host.metadata(anchor).is_ok_and(|metadata| metadata.is_dir) {
        anchor = anchor.parent()?;
    }
    let relative = file.strip_prefix(anchor).ok()?;
    blob_at_on(host, anchor, rev, relative)
}

/// Comparison target for the diff tab (left side).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DiffBase {
    /// HEAD (source-control panel rows, diff of the open file).
    Head,
    /// Any commit. Fleet Tasks compare against the commit when the worktree was cut (`TaskSpace.base_oid`),
    /// so changes already committed by the agent also show up.
    Commit(String),
}

impl DiffBase {
    /// Rev passed to git.
    pub fn rev(&self) -> &str {
        match self {
            DiffBase::Head => "HEAD",
            DiffBase::Commit(oid) => oid,
        }
    }

    /// Comparison target shown in headings and tab titles (`HEAD` / short SHA).
    pub fn label(&self) -> String {
        match self {
            DiffBase::Head => "HEAD".to_string(),
            DiffBase::Commit(oid) => oid.chars().take(7).collect(),
        }
    }
}

/// Result of comparing one file against base and the working tree (or buffer) — the source of the diff tab's contents.
/// The body is a unified diff starting at the `@@` line. The UI adds the header lines (`---` / `+++`) in its own words
/// (this crate doesn't know i18n).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FileDiff {
    /// Present in both but with different contents.
    Modified(String),
    /// Absent from base, present now (all lines added).
    Added(String),
    /// Present in base, gone from the working tree (all lines deleted).
    Deleted(String),
    /// Same as base (newline-style differences count as same).
    Unchanged,
    /// Present in neither base nor the working tree.
    Missing,
}

/// Compare `file` against its `base` version. `current` is the current content; `None` means "gone from the working tree".
pub fn diff_file_on(
    host: &dyn Host,
    file: &Path,
    base: &DiffBase,
    current: Option<&str>,
) -> FileDiff {
    match (rev_text_on(host, file, base.rev()), current) {
        (None, None) => FileDiff::Missing,
        (Some(old), None) => FileDiff::Deleted(unified_diff_body(&old, "").unwrap_or_default()),
        (None, Some(new)) => FileDiff::Added(unified_diff_body("", new).unwrap_or_default()),
        (Some(old), Some(new)) => match unified_diff_body(&old, new) {
            Some(body) => FileDiff::Modified(body),
            None => FileDiff::Unchanged,
        },
    }
}

/// Body of a unified diff between two texts (`@@` hunks, no header lines). None if there's no diff.
/// Newline-style differences (CRLF / LF) alone don't count as a diff.
pub fn unified_diff_body(old_text: &str, new_text: &str) -> Option<String> {
    use imara_diff::intern::InternedInput;
    use imara_diff::sources::lines_with_terminator;
    use imara_diff::{Algorithm, UnifiedDiffBuilder};
    if old_text == new_text {
        return None;
    }
    let old_normalized = normalize_newlines(old_text);
    let new_normalized = normalize_newlines(new_text);
    let input = InternedInput::new(
        lines_with_terminator(old_normalized.as_str()),
        lines_with_terminator(new_normalized.as_str()),
    );
    let body = imara_diff::diff(
        Algorithm::Histogram,
        &input,
        UnifiedDiffBuilder::new(&input),
    );
    // imara-diff 0.1.8's `UnifiedDiffBuilder` appends `\n` after each line, but `lines_with_terminator`
    // already includes newlines, so the diff tab had blank lines between every line. We also want to capture newline-only
    // changes, so keep newlines in the input and collapse only doubled newlines in the output (lines don't contain interior newlines).
    let body = body.replace("\n\n", "\n");
    (!body.is_empty()).then_some(body)
}

/// Unified diff between arbitrary texts (the agent approval card's "Open in Editor", M12-6).
/// None if there's no diff.
pub fn unified_diff_texts(old_text: &str, new_text: &str, name: &str) -> Option<String> {
    let body = unified_diff_body(old_text, new_text)?;
    Some(format!(
        "--- a/{name} (current)\n+++ b/{name} (proposed)\n{body}"
    ))
}

/// Build a unified diff between arbitrary texts with explicit headers (`---` / `+++` lines)
/// (for `mycodercli --diff <a> <b>` comparing two files). None if there's no diff.
pub fn unified_diff_labeled(
    old_text: &str,
    new_text: &str,
    old_label: &str,
    new_label: &str,
) -> Option<String> {
    let body = unified_diff_body(old_text, new_text)?;
    Some(format!("--- {old_label}\n+++ {new_label}\n{body}"))
}

/// Unified diff for one hunk (the form fed to `git apply --cached`, M11-10 hunk staging).
/// Write paths relative to the repository root.
pub fn hunk_patch_text(
    relative_path: &str,
    head_lines: &[&str],
    current_lines: &[&str],
    hunk: &DiffHunk,
) -> String {
    let old_start = hunk.old_range.start as usize;
    let old_len = hunk.old_range.len();
    let new_start = hunk.new_range.start as usize;
    let new_len = hunk.new_range.len();
    let mut body = String::new();
    for line in head_lines.iter().skip(old_start).take(old_len) {
        body.push('-');
        body.push_str(line);
        body.push('\n');
    }
    for line in current_lines.iter().skip(new_start).take(new_len) {
        body.push('+');
        body.push_str(line);
        body.push('\n');
    }
    format!(
        "--- a/{relative_path}\n+++ b/{relative_path}\n@@ -{},{} +{},{} @@\n{body}",
        old_start + 1,
        old_len,
        new_start + 1,
        new_len,
    )
}

/// Apply a patch to the index (per-hunk staging, M11-10). The patch goes via a temp file (host-agnostic).
pub fn apply_patch_to_index_on(host: &dyn Host, repo_root: &Path, patch: &str) -> Result<()> {
    let temp = repo_root.join(".git/mycoder-hunk.patch");
    host.write_file(&temp, patch.as_bytes(), host::WriteCondition::Any)
        .context("failed to write the patch")?;
    let temp_arg = temp.to_string_lossy().to_string();
    let result = run_git(
        host,
        repo_root,
        ["apply", "--cached", "--unidiff-zero", temp_arg.as_str()],
    );
    // Remove the temp file regardless of success (remove_file only works locally; ignore failures).
    let _ = std::fs::remove_file(&temp);
    result.map(|_| ()).context("git apply --cached failed")
}

/// One line from [`blame_line_on`]. The UI i18ns the "uncommitted" wording
/// (this crate doesn't know i18n, by dependency-direction discipline).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BlameLine {
    /// A line not yet belonging to any commit.
    Uncommitted,
    /// Composed text: "author, YYYY-MM-DD • summary".
    Commit(String),
}

/// Blame for one line (author, date, summary; M11-11). `line` is 1-based.
/// An approximation with shifted lines for a dirty buffer (HEAD-based). Failure returns None (don't display).
pub fn blame_line_on(host: &dyn Host, file: &Path, line: u32) -> Option<BlameLine> {
    let dir = file.parent()?;
    let repo = git_repo_root_on(host, dir)?;
    let file_arg = file.to_string_lossy().to_string();
    let range = format!("{line},{line}");
    let output = run_git(
        host,
        &repo,
        [
            "blame",
            "--porcelain",
            "-L",
            range.as_str(),
            "--",
            file_arg.as_str(),
        ],
    )
    .ok()?;
    let text = String::from_utf8(output.stdout).ok()?;
    if text.starts_with("0000000") {
        return Some(BlameLine::Uncommitted);
    }
    let mut author = None;
    let mut time = None;
    let mut summary = None;
    for line in text.lines() {
        if let Some(value) = line.strip_prefix("author ") {
            author = Some(value.to_string());
        } else if let Some(value) = line.strip_prefix("author-time ") {
            time = value.parse::<i64>().ok();
        } else if let Some(value) = line.strip_prefix("summary ") {
            summary = Some(value.to_string());
        }
    }
    let (author, summary) = (author?, summary?);
    let date = time.map(format_unix_date).unwrap_or_default();
    Some(BlameLine::Commit(format!("{author}, {date} • {summary}")))
}

/// Unix seconds → "YYYY-MM-DD" (dependency-free civil conversion; Howard Hinnant's algorithm).
fn format_unix_date(unix: i64) -> String {
    let days = unix.div_euclid(86_400);
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if month <= 2 { year + 1 } else { year };
    format!("{year:04}-{month:02}-{day:02}")
}

// ── Tree file operations (M10, local only; remote version comes with M13's Host extensions) ──

/// Create an empty file (error if it exists = don't overwrite).
pub fn create_file_local(path: &Path) -> Result<()> {
    anyhow::ensure!(!path.exists(), "already exists: {}", path.display());
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("can't create the parent folder: {}", parent.display()))?;
    }
    std::fs::write(path, b"").with_context(|| format!("creation failed: {}", path.display()))
}

/// Create a folder (error if it exists).
pub fn create_dir_local(path: &Path) -> Result<()> {
    anyhow::ensure!(!path.exists(), "already exists: {}", path.display());
    std::fs::create_dir_all(path).with_context(|| format!("creation failed: {}", path.display()))
}

/// Rename / move (error if the destination exists = don't overwrite).
pub fn rename_local(from: &Path, to: &Path) -> Result<()> {
    anyhow::ensure!(!to.exists(), "destination already exists: {}", to.display());
    std::fs::rename(from, to)
        .with_context(|| format!("rename failed: {} → {}", from.display(), to.display()))
}

/// Copy from an external source (e.g., Finder drag-and-drop) into `target_dir` (recursively for files/folders;
/// error if the same name exists = don't overwrite). Don't move the source (copy, not move = safe side).
pub fn copy_into_local(source: &Path, target_dir: &Path) -> Result<PathBuf> {
    let name = source
        .file_name()
        .with_context(|| format!("can't get the name: {}", source.display()))?;
    let destination = target_dir.join(name);
    anyhow::ensure!(
        !destination.exists(),
        "already exists: {}",
        destination.display()
    );
    if source.is_dir() {
        copy_dir_recursive(source, &destination)?;
    } else {
        std::fs::copy(source, &destination)
            .with_context(|| format!("copy failed: {}", source.display()))?;
    }
    Ok(destination)
}

/// Duplicate. `name.ext` → `name copy.ext` (then `name copy 2.ext`, … on collisions). Folders are copied recursively.
pub fn duplicate_local(path: &Path) -> Result<PathBuf> {
    let parent = path.parent().context("no parent folder")?;
    let stem = path.file_stem().and_then(OsStr::to_str).unwrap_or("copy");
    let extension = path.extension().and_then(OsStr::to_str);
    let mut candidate = None;
    for index in 0..100 {
        let name = match (index, extension) {
            (0, Some(ext)) => format!("{stem} copy.{ext}"),
            (0, None) => format!("{stem} copy"),
            (n, Some(ext)) => format!("{stem} copy {}.{ext}", n + 1),
            (n, None) => format!("{stem} copy {}", n + 1),
        };
        let target = parent.join(name);
        if !target.exists() {
            candidate = Some(target);
            break;
        }
    }
    let target = candidate.context("can't choose a duplicate name (too many copies)")?;
    if path.is_dir() {
        copy_dir_recursive(path, &target)?;
    } else {
        std::fs::copy(path, &target)
            .with_context(|| format!("duplication failed: {}", path.display()))?;
    }
    Ok(target)
}

fn copy_dir_recursive(from: &Path, to: &Path) -> Result<()> {
    std::fs::create_dir_all(to)?;
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        let target = to.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_dir_recursive(&entry.path(), &target)?;
        } else {
            std::fs::copy(entry.path(), &target)?;
        }
    }
    Ok(())
}

/// Move to the OS Trash (macOS: `/usr/bin/trash`, otherwise via Finder). Never permanently delete.
pub fn trash_local(path: &Path) -> Result<()> {
    move_to_trash_local(path).map(|_location| ())
}

/// Like [`trash_local`], move to Trash and return the **location inside the Trash** (for ⌘Z restore, H30).
///
/// Since macOS 15, `/usr/bin/trash` calls `NSFileManager trashItemAtURL:resultingItemURL:` and,
/// `-v`, writes `# Moved "<original>" to "<in trash>"` to stdout (when names collide,
/// Trash renames the item, so the location must be read from the output). Via Finder (older macOS),
/// read it from the item returned by `delete`. If neither can be read, `None` (in Trash but can't restore).
pub fn move_to_trash_local(path: &Path) -> Result<Option<PathBuf>> {
    anyhow::ensure!(
        path.symlink_metadata().is_ok(),
        "doesn't exist: {}",
        path.display()
    );
    if Path::new("/usr/bin/trash").exists() {
        let output = child_process::command("/usr/bin/trash")
            .arg("-v")
            .arg(path)
            .output()
            .context("failed to launch the trash command")?;
        anyhow::ensure!(output.status.success(), "trash failed: {}", path.display());
        let printed = String::from_utf8_lossy(&output.stdout);
        return Ok(parse_trash_destination(&printed, path)
            .filter(|location| location.symlink_metadata().is_ok()));
    }
    // Fallback: ask Finder (AppleScript). Print the path of the returned item (in Trash).
    // Even if extracting the path fails, treat the move to Trash as a success (wrapped in `try`).
    let quoted = path
        .display()
        .to_string()
        .replace('\\', "\\\\")
        .replace('"', "\\\"");
    let output = child_process::command("/usr/bin/osascript")
        .args([
            "-e",
            &format!(
                "tell application \"Finder\" to set trashedItem to delete POSIX file \"{quoted}\""
            ),
            "-e",
            "try",
            "-e",
            "return POSIX path of (trashedItem as alias)",
            "-e",
            "on error",
            "-e",
            "return \"\"",
            "-e",
            "end try",
        ])
        .output()
        .context("failed to launch osascript")?;
    anyhow::ensure!(
        output.status.success(),
        "failed to move to Trash via Finder: {}",
        path.display()
    );
    let printed = String::from_utf8_lossy(&output.stdout);
    let location = printed.trim().trim_end_matches('/');
    Ok((!location.is_empty())
        .then(|| PathBuf::from(location))
        .filter(|location| location.symlink_metadata().is_ok()))
}

/// `/usr/bin/trash -v` output. Format: `# Moved "<original>" to "<destination>"`
/// (quotes aren't escaped). Since the original path is known, cut everything after it.
fn parse_trash_destination(printed: &str, original: &Path) -> Option<PathBuf> {
    let prefix = format!("# Moved \"{}\" to \"", original.display());
    printed.lines().find_map(|line| {
        let destination = match line.strip_prefix(prefix.as_str()) {
            Some(rest) => rest.strip_suffix('"')?,
            // If the spelling changed (e.g., normalization), split at the last `" to "`.
            None => line
                .strip_prefix("# Moved \"")?
                .rsplit_once("\" to \"")?
                .1
                .strip_suffix('"')?,
        };
        (!destination.is_empty()).then(|| PathBuf::from(destination))
    })
}

/// Reveal in Finder (open the parent folder and select the item). macOS `open -R`.
/// Reveal a path in the system's file manager (fire-and-forget UI action; Linux-only build).
pub fn reveal_in_finder_local(path: &Path) -> Result<()> {
    anyhow::ensure!(path.exists(), "doesn't exist: {}", path.display());
    let status = child_process::command("xdg-open")
        .arg(path)
        .status()
        .context("failed to launch the file manager")?;
    anyhow::ensure!(status.success(), "reveal failed: {}", path.display());
    Ok(())
}

/// Open with the OS's default app (file = associated app / folder = file manager). Linux-only build.
pub fn open_with_default_app_local(path: &Path) -> Result<()> {
    anyhow::ensure!(path.exists(), "doesn't exist: {}", path.display());
    let status = child_process::command("xdg-open")
        .arg(path)
        .status()
        .context("failed to launch xdg-open")?;
    anyhow::ensure!(
        status.success(),
        "failed to open with the default app: {}",
        path.display()
    );
    Ok(())
}

// ── File watching (watch foundation, M10) ──

/// Recursive watch handle for a worktree. Dropping it stops watching (notify watchers stop on drop).
pub struct Watch {
    /// The notify watcher stops on drop, so just hold it (never read it).
    _watcher: notify::RecommendedWatcher,
}

/// Whether a notify event is a real change, rather than someone merely reading the tree.
///
/// notify's Linux backend watches with `OPEN` and `ATTRIB` in its inotify mask
/// (`notify-8.2.2/src/inotify.rs`), so an explorer rescan of a large project
/// produces thousands of `Access(Open)` events. Forwarding those lets the
/// watcher trigger another rescan, which produces another batch: a self-sustaining
/// loop that pins the UI thread on gitignore matching. Zed's worktree filters
/// events by kind for the same reason.
fn is_watch_event_relevant(kind: &notify::EventKind) -> bool {
    !matches!(kind, notify::EventKind::Access(_))
}

/// Gitignore-aware check with a per-batch cache of top-level ignored entries.
///
/// A watch batch from a project with build output can hold tens of thousands of
/// paths under `target/`. Calling [`Worktree::is_ignored`] for every one of them
/// re-walks the ancestors of each path twice (once as file, once as directory).
/// Checking the first component under the root once per batch collapses that to
/// a handful of matcher calls; the exact path is still checked when its top-level
/// entry is not ignored.
pub fn is_ignored_for_watch(
    worktree: &Worktree,
    path: &Path,
    ignored_top: &mut HashMap<PathBuf, bool>,
) -> bool {
    if let Ok(relative) = path.strip_prefix(worktree.root()) {
        if let Some(first) = relative.components().next() {
            let prefix = worktree.root().join(first.as_os_str());
            let ignored = *ignored_top
                .entry(prefix.clone())
                .or_insert_with(|| worktree.is_ignored(&prefix));
            if ignored {
                return true;
            }
        }
    }
    worktree.is_ignored(path)
}

/// Recursively watch `root` and pass changed paths (**absolute**) to the callback.
/// Uses notify (FSEvents on macOS). Called on the watcher thread.
/// Non-mutating access events (opens/reads/closes) are dropped; the UI receives
/// via a channel and forwards to the executor.
pub fn watch_root(
    _host: &std::sync::Arc<dyn Host>,
    root: &Path,
    on_paths: impl Fn(Vec<PathBuf>) + Send + 'static,
) -> Result<Watch> {
    use notify::Watcher as _;
    let debug = std::env::var_os("MYCODER_WATCH_DEBUG").is_some();
    let mut watcher = notify::recommended_watcher(move |result: notify::Result<notify::Event>| {
        if let Ok(event) = result {
            if is_watch_event_relevant(&event.kind) && !event.paths.is_empty() {
                if debug {
                    eprintln!(
                        "watch: relevant event {:?} for {} path(s)",
                        event.kind,
                        event.paths.len()
                    );
                }
                on_paths(event.paths);
            }
        }
    })
    .context("failed to initialize file watching")?;
    watcher
        .watch(root, notify::RecursiveMode::Recursive)
        .with_context(|| format!("can't start file watching: {}", root.display()))?;
    Ok(Watch { _watcher: watcher })
}

#[derive(Default)]
struct HunkCollector {
    hunks: Vec<DiffHunk>,
}

impl imara_diff::Sink for HunkCollector {
    type Out = Vec<DiffHunk>;
    fn process_change(&mut self, before: std::ops::Range<u32>, after: std::ops::Range<u32>) {
        let kind = if after.is_empty() {
            HunkKind::Removed
        } else if before.is_empty() {
            HunkKind::Added
        } else {
            HunkKind::Modified
        };
        self.hunks.push(DiffHunk {
            old_range: before,
            new_range: after,
            kind,
        });
    }
    fn finish(self) -> Self::Out {
        self.hunks
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn watch_events_drop_non_mutating_access_but_keep_changes() {
        use notify::event::{AccessKind, AccessMode, CreateKind, DataChange, ModifyKind};

        assert!(!is_watch_event_relevant(&notify::EventKind::Access(
            AccessKind::Open(AccessMode::Any)
        )));
        assert!(!is_watch_event_relevant(&notify::EventKind::Access(
            AccessKind::Read
        )));
        assert!(!is_watch_event_relevant(&notify::EventKind::Access(
            AccessKind::Close(AccessMode::Write)
        )));
        assert!(is_watch_event_relevant(&notify::EventKind::Create(
            CreateKind::Any
        )));
        assert!(is_watch_event_relevant(&notify::EventKind::Modify(
            ModifyKind::Data(DataChange::Any)
        )));
        assert!(is_watch_event_relevant(&notify::EventKind::Remove(
            notify::event::RemoveKind::File
        )));
    }

    #[test]
    fn oneshot_body_is_single_quoted_for_the_timeout_wrapper() {
        assert_eq!(oneshot_sh_quote("echo hi"), "'echo hi'");
        assert_eq!(
            oneshot_sh_quote("echo 'hi' > out"),
            "'echo '\\''hi'\\'' > out'"
        );
    }

    #[test]
    fn commit_diff_is_bounded_and_marks_truncation() {
        let short = "diff --git a/a b/a\n+one\n-two\n";
        assert_eq!(bound_diff_for_commit_message(short), short);

        let long = (0..500)
            .map(|index| format!("+line {index}"))
            .collect::<Vec<_>>()
            .join("\n");
        let bounded = bound_diff_for_commit_message(&long);
        assert!(bounded.lines().count() <= COMMIT_DIFF_MAX_LINES + 1);
        assert!(bounded.contains("... diff truncated ..."));

        let huge_line = format!("+{}\n", "x".repeat(600));
        assert!(bound_diff_for_commit_message(&huge_line).contains("... diff truncated ..."));
    }

    /// The ✨ input combines the tracked diff with untracked files (the commit stages them too);
    /// "nothing at all" stays `None` so the panel can say "no diff".
    #[test]
    fn commit_message_input_combines_diff_and_untracked_files() {
        let diff = "diff --git a/a b/a\n+one\n";
        let untracked = vec!["new.rs".to_string(), "sub/y.rs".to_string()];

        let both = commit_message_input(diff, &untracked).expect("diff + untracked");
        assert!(both.starts_with(diff), "the tracked diff comes first");
        assert!(both.contains("Also new (untracked"));
        assert!(both.contains("- new.rs"));
        assert!(both.contains("- sub/y.rs"));

        let only_new = commit_message_input("", &untracked).expect("untracked only");
        assert!(only_new.contains("No tracked changes"));
        assert!(!only_new.contains("diff --git"));

        let diff_only = commit_message_input(diff, &[]);
        assert_eq!(
            diff_only.as_deref(),
            Some(diff),
            "no untracked = plain diff"
        );

        assert_eq!(commit_message_input("", &[]), None, "nothing at all");
        assert_eq!(
            commit_message_input("   \n", &[]),
            None,
            "blank diff counts as none"
        );
    }

    /// The built-in commit-message instruction must survive the shell embedding (double-quoted
    /// `{prompt}` of the one-shot template), and the resolver prefers a non-empty custom setting.
    #[test]
    fn commit_message_prompt_is_shell_safe_and_resolved() {
        settings_core::validate_commit_message_prompt(COMMIT_MESSAGE_PROMPT)
            .expect("built-in instruction is shell-safe");
        assert_eq!(
            commit_message_prompt(""),
            COMMIT_MESSAGE_PROMPT,
            "empty setting = built-in Conventional Commits instruction"
        );
        assert_eq!(
            commit_message_prompt("  "),
            COMMIT_MESSAGE_PROMPT,
            "blank setting counts as empty"
        );
        assert_eq!(commit_message_prompt("KARASHI style"), "KARASHI style");
    }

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

    /// Diff-tab body has one line per line (UnifiedDiffBuilder adds a newline per line, so passing lines with newlines
    /// inserted a blank line after every line). The approval-card diff and `mycodercli --diff` use the same function.
    #[test]
    fn unified_diff_has_one_line_per_diff_line() {
        let diff = unified_diff_labeled("same\nold\n", "same\nnew\n", "a/left", "b/right")
            .expect("there is a diff");
        assert_eq!(
            diff,
            "--- a/left\n+++ b/right\n@@ -1,2 +1,2 @@\n same\n-old\n+new\n"
        );
        // CRLF produces the same form (don't carry trailing \r into the body).
        assert_eq!(
            unified_diff_labeled("same\r\nold\r\n", "same\r\nnew\r\n", "a/left", "b/right"),
            Some(diff)
        );
        assert_eq!(unified_diff_labeled("x\n", "x\n", "a", "b"), None);
    }

    #[test]
    fn numstat_and_name_status_parse_nul_separated_output() {
        let counts = parse_numstat("148\t71\tcrates/a/buffer.rs\0-\t-\tassets/icon.png\0");
        assert_eq!(
            counts,
            vec![
                (148, 71, "crates/a/buffer.rs".to_string()),
                (0, 0, "assets/icon.png".to_string()),
            ]
        );
        let kinds = parse_name_status("M\0crates/a/buffer.rs\0A\0docs/new file.md\0D\0old.rs\0");
        assert_eq!(
            kinds,
            vec![
                (StatusKind::Modified, "crates/a/buffer.rs".to_string()),
                (StatusKind::Added, "docs/new file.md".to_string()),
                (StatusKind::Deleted, "old.rs".to_string()),
            ]
        );
        assert!(parse_numstat("").is_empty());
        assert!(parse_name_status("").is_empty());
    }

    #[test]
    fn status_branch_parses_ahead_behind_dirty() {
        // Ahead/behind + dirty.
        let both = "## main...origin/main [ahead 3, behind 1]\n M src/a.rs\n?? new.txt\n";
        assert_eq!(
            parse_status_branch(both),
            WorktreeStatus {
                ahead: 3,
                behind: 1,
                dirty: true
            }
        );
        // No upstream, clean.
        assert_eq!(
            parse_status_branch("## feature\n"),
            WorktreeStatus::default()
        );
        // Ahead only.
        let ahead = "## main...origin/main [ahead 2]\n";
        assert_eq!(
            parse_status_branch(ahead),
            WorktreeStatus {
                ahead: 2,
                behind: 0,
                dirty: false
            }
        );
    }

    #[test]
    fn strip_code_fence_unwraps_and_passes_through() {
        // With fences (including a language tag) → contents only.
        assert_eq!(strip_code_fence("```rust\nfn a() {}\n```"), "fn a() {}");
        // Without fences → trim and pass through.
        assert_eq!(strip_code_fence("  fn a() {}\n"), "fn a() {}");
        // Broken output without a closing fence → pass through (safe side).
        assert_eq!(strip_code_fence("```\nfn a() {}"), "```\nfn a() {}");
    }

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

    #[test]
    fn hunk_stage_round_trip_on_temp_repo() {
        let dir = std::env::temp_dir().join(format!("mycoder_hunk_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let run = |args: &[&str]| {
            child_process::command("git")
                .current_dir(&dir)
                .args(args)
                .output()
                .unwrap()
        };
        run(&["init", "-q"]);
        run(&[
            "-c",
            "user.email=t@t",
            "-c",
            "user.name=t",
            "commit",
            "-q",
            "--allow-empty",
            "-m",
            "init",
        ]);
        let file = dir.join("a.txt");
        std::fs::write(&file, "one\ntwo\nthree\n").unwrap();
        run(&["add", "."]);
        run(&[
            "-c",
            "user.email=t@t",
            "-c",
            "user.name=t",
            "commit",
            "-q",
            "-m",
            "base",
        ]);
        // Create two hunks: append at the start + change at the end
        let current = "zero\none\ntwo\nTHREE\n";
        std::fs::write(&file, current).unwrap();
        let host = host::LocalHost::shared();
        let hunks = buffer_diff_on(host.as_ref(), &file, current);
        assert_eq!(hunks.len(), 2, "hunks: {hunks:?}");
        // Stage only the first hunk (adding zero)
        let head = head_text_on(host.as_ref(), &file).unwrap();
        let head_lines: Vec<&str> = head.lines().collect();
        let current_lines: Vec<&str> = current.lines().collect();
        let patch = hunk_patch_text("a.txt", &head_lines, &current_lines, &hunks[0]);
        apply_patch_to_index_on(host.as_ref(), &dir, &patch).expect("can stage");
        // The index should have only the zero addition; THREE should be unstaged
        let staged = String::from_utf8(run(&["diff", "--cached"]).stdout).unwrap();
        assert!(staged.contains("+zero"), "staged: {staged}");
        assert!(!staged.contains("+THREE"), "staged: {staged}");
        let unstaged = String::from_utf8(run(&["diff"]).stdout).unwrap();
        assert!(unstaged.contains("+THREE"), "unstaged: {unstaged}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn file_operations_create_rename_duplicate() {
        let dir = std::env::temp_dir().join(format!("mycoder_fileops_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let folder = dir.join("sub");
        create_dir_local(&folder).unwrap();
        assert!(folder.is_dir());
        assert!(create_dir_local(&folder).is_err()); // existing is an error

        let file = folder.join("a.rs");
        create_file_local(&file).unwrap();
        assert!(file.is_file());
        assert!(create_file_local(&file).is_err());

        let renamed = folder.join("b.rs");
        rename_local(&file, &renamed).unwrap();
        assert!(renamed.exists() && !file.exists());
        std::fs::write(&renamed, "x").unwrap();
        let copy1 = duplicate_local(&renamed).unwrap();
        assert_eq!(copy1.file_name().unwrap().to_str().unwrap(), "b copy.rs");
        let copy2 = duplicate_local(&renamed).unwrap();
        assert_eq!(copy2.file_name().unwrap().to_str().unwrap(), "b copy 2.rs");
        // Overwrite refused
        assert!(rename_local(&copy1, &copy2).is_err());

        // Copy from outside (Finder D&D): files and folders recursively; same name refused.
        let inbox = dir.join("inbox");
        create_dir_local(&inbox).unwrap();
        let copied = copy_into_local(&renamed, &inbox).unwrap();
        assert_eq!(copied, inbox.join("b.rs"));
        assert!(copied.is_file() && renamed.is_file()); // source remains (copy, not move)
        assert!(copy_into_local(&renamed, &inbox).is_err()); // same name isn't overwritten
        let copied_dir = copy_into_local(&folder, &inbox).unwrap();
        assert!(copied_dir.join("b.rs").is_file()); // folders are copied with their contents

        let _ = std::fs::remove_dir_all(&dir);
    }

    fn scratch(tag: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("mycoder_project_{}_{}", tag, std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    /// The main checkout isn't a linked worktree even on `task/*` (basis for deciding not to remove it from the rail).
    #[test]
    fn linked_worktree_is_distinguished_from_main_checkout() {
        let base = scratch("linked-worktree");
        let main = base.join("main");
        std::fs::create_dir_all(&main).unwrap();
        let git = |dir: &Path, args: &[&str]| {
            child_process::command("git")
                .current_dir(dir)
                .args(args)
                .output()
                .expect("git ran")
        };
        if !git(&main, &["init", "-q", "-b", "main"]).status.success() {
            return; // skip when git isn't available
        }
        git(&main, &["config", "user.email", "t@example.com"]);
        git(&main, &["config", "user.name", "tester"]);
        git(&main, &["commit", "-q", "--allow-empty", "-m", "init"]);
        git(&main, &["switch", "-q", "-c", "task/in-main"]);
        let linked = base.join("linked");
        let linked_arg = linked.to_string_lossy().to_string();
        git(
            &main,
            &["worktree", "add", "-q", "-b", "task/linked", &linked_arg],
        );

        assert!(!is_linked_worktree_on(&LocalHost, &main));
        assert!(is_linked_worktree_on(&LocalHost, &linked));
        assert!(
            !is_linked_worktree_on(&LocalHost, &base),
            "false outside a repo"
        );
        // The main worktree can be derived from a linked one (basis for a child Task's location).
        let canonical_main = paths::canonicalize(&main).unwrap();
        let from_linked = main_worktree_root_on(&LocalHost, &linked)
            .map(|root| paths::canonicalize(&root).unwrap_or(root));
        assert_eq!(from_linked, Some(canonical_main.clone()));
        let from_main = main_worktree_root_on(&LocalHost, &main)
            .map(|root| paths::canonicalize(&root).unwrap_or(root));
        assert_eq!(from_main, Some(canonical_main));
        assert_eq!(main_worktree_root_on(&LocalHost, &base), None);

        let _ = std::fs::remove_dir_all(&base);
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

    #[test]
    fn trash_output_parser_reads_the_destination() {
        let original = Path::new("/tmp/a \"quoted\" name.txt");
        let printed = "# Moved \"/tmp/a \"quoted\" name.txt\" to \"/Users/me/.Trash/a \"quoted\" name 2.txt\"\n";
        assert_eq!(
            parse_trash_destination(printed, original),
            Some(PathBuf::from("/Users/me/.Trash/a \"quoted\" name 2.txt"))
        );
        // Even with a different original spelling, pick it up at the last ` to `.
        assert_eq!(
            parse_trash_destination(
                "# Moved \"/private/tmp/b.txt\" to \"/Users/me/.Trash/b.txt\"",
                Path::new("/tmp/b.txt")
            ),
            Some(PathBuf::from("/Users/me/.Trash/b.txt"))
        );
        assert_eq!(parse_trash_destination("", original), None);
    }

    #[test]
    fn discard_restores_tracked_files_and_hands_back_untracked_ones() {
        let root = scratch("discard");
        std::fs::create_dir_all(&root).unwrap();
        let git = |args: &[&str]| {
            child_process::command("git")
                .current_dir(&root)
                .args(args)
                .output()
                .expect("git ran")
        };
        // Skip when git isn't available (e.g., CI).
        if !git(&["init", "-q"]).status.success() {
            return;
        }
        git(&["config", "user.email", "t@example.com"]);
        git(&["config", "user.name", "tester"]);
        git(&["config", "core.autocrlf", "false"]);
        std::fs::write(root.join("tracked.txt"), "one\n").unwrap();
        git(&["add", "tracked.txt"]);
        git(&["commit", "-q", "-m", "init"]);

        // Changes (both staged and unstaged) → restore to HEAD.
        std::fs::write(root.join("tracked.txt"), "two\n").unwrap();
        git(&["add", "tracked.txt"]);
        std::fs::write(root.join("tracked.txt"), "three\n").unwrap();
        let tracked = root.join("tracked.txt");
        assert_eq!(
            discard_path_on(&LocalHost, &root, &tracked).unwrap(),
            DiscardOutcome::Restored
        );
        assert_eq!(std::fs::read_to_string(&tracked).unwrap(), "one\n");
        assert!(
            git_status(&root).is_empty(),
            "index and worktree both match HEAD"
        );

        // Untracked → cleanup is the caller's job (the file still exists).
        let untracked = root.join("new.txt");
        std::fs::write(&untracked, "x\n").unwrap();
        assert_eq!(
            discard_path_on(&LocalHost, &root, &untracked).unwrap(),
            DiscardOutcome::Untracked
        );
        assert!(untracked.exists());

        // Added only (absent from HEAD) → removed from the index, back to untracked.
        git(&["add", "new.txt"]);
        assert_eq!(
            discard_path_on(&LocalHost, &root, &untracked).unwrap(),
            DiscardOutcome::Untracked
        );
        let status: std::collections::HashMap<PathBuf, StatusKind> =
            git_status(&root).into_iter().collect();
        let canonical = paths::canonicalize(&untracked).unwrap();
        assert_eq!(status.get(&canonical), Some(&StatusKind::Untracked));

        // Refuse files with no changes.
        assert!(discard_path_on(&LocalHost, &root, &tracked).is_err());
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

    #[test]
    fn diff_hunks_classifies_add_modify_remove() {
        // Identical → no hunks
        assert!(diff_hunks("a\nb\n", "a\nb\n").is_empty());
        // Change (b→B) → Modified, current lines 0..1
        let modified = diff_hunks("a\n", "b\n");
        assert_eq!(modified.len(), 1);
        assert_eq!(modified[0].kind, HunkKind::Modified);
        assert_eq!(modified[0].new_range, 0..1);
        // Addition (insert b) → Added, current lines 1..2
        let added = diff_hunks("a\n", "a\nb\n");
        assert_eq!(added.len(), 1);
        assert_eq!(added[0].kind, HunkKind::Added);
        assert_eq!(added[0].new_range, 1..2);
        // Deletion (remove b) → Removed, current lines 1..1 (boundary)
        let removed = diff_hunks("a\nb\n", "a\n");
        assert_eq!(removed.len(), 1);
        assert_eq!(removed[0].kind, HunkKind::Removed);
        assert_eq!(removed[0].new_range, 1..1);
    }

    /// Real behavior of [`sync_current_branch_on`]: treat a local bare repo as upstream and
    /// pin ①behind → fast-forward ②up to date → UpToDate ③dirty → skip (stop before fetch).
    /// No network needed (local remote like file://).
    #[test]
    fn sync_current_branch_fast_forwards_and_skips_safely() {
        let base = scratch("branch-sync");
        let origin = base.join("origin.git");
        let upstream_work = base.join("upstream-work");
        let clone = base.join("clone");
        std::fs::create_dir_all(&base).unwrap();
        let git_in = |dir: &Path, args: &[&str]| {
            child_process::command("git")
                .current_dir(dir)
                .args(args)
                .output()
                .expect("git ran")
        };
        // Skip when git isn't available (e.g., CI). Use `-b main` even for bare — with master as the default branch
        // (CI leaves init.defaultBranch unset), HEAD points to a nonexistent master and
        // the clone gets an unborn HEAD and turns into Skipped("head").
        if !git_in(&base, &["init", "-q", "-b", "main", "--bare", "origin.git"])
            .status
            .success()
        {
            return;
        }
        // Upstream working repo → push one commit to origin.
        git_in(&base, &["init", "-q", "-b", "main", "upstream-work"]);
        let config = |dir: &Path| {
            git_in(dir, &["config", "user.email", "t@example.com"]);
            git_in(dir, &["config", "user.name", "tester"]);
        };
        config(&upstream_work);
        std::fs::write(upstream_work.join("a.txt"), "one\n").unwrap();
        git_in(&upstream_work, &["add", "a.txt"]);
        git_in(&upstream_work, &["commit", "-q", "-m", "c1"]);
        git_in(
            &upstream_work,
            &["remote", "add", "origin", origin.to_str().unwrap()],
        );
        git_in(&upstream_work, &["push", "-q", "-u", "origin", "main"]);
        // Clone (the sync target).
        git_in(
            &base,
            &[
                "clone",
                "-q",
                origin.to_str().unwrap(),
                clone.to_str().unwrap(),
            ],
        );
        config(&clone);
        let host = LocalHost;
        // ① Up to date → UpToDate.
        assert_eq!(
            sync_current_branch_on(&host, &clone),
            BranchSyncOutcome::UpToDate
        );
        // Advance upstream by two commits → clone is behind by 2.
        std::fs::write(upstream_work.join("a.txt"), "two\n").unwrap();
        git_in(&upstream_work, &["commit", "-q", "-am", "c2"]);
        std::fs::write(upstream_work.join("a.txt"), "three\n").unwrap();
        git_in(&upstream_work, &["commit", "-q", "-am", "c3"]);
        git_in(&upstream_work, &["push", "-q"]);
        // ② Behind → fast-forward two commits. The worktree follows too.
        assert_eq!(
            sync_current_branch_on(&host, &clone),
            BranchSyncOutcome::FastForwarded {
                branch: "main".to_string(),
                commits: 2
            }
        );
        assert_eq!(
            std::fs::read_to_string(clone.join("a.txt")).unwrap(),
            "three\n"
        );
        // ③ Dirty → don't touch the worktree (skip).
        std::fs::write(upstream_work.join("a.txt"), "four\n").unwrap();
        git_in(&upstream_work, &["commit", "-q", "-am", "c4"]);
        git_in(&upstream_work, &["push", "-q"]);
        std::fs::write(clone.join("a.txt"), "local edit\n").unwrap();
        assert_eq!(
            sync_current_branch_on(&host, &clone),
            BranchSyncOutcome::Skipped("dirty")
        );
        assert_eq!(
            std::fs::read_to_string(clone.join("a.txt")).unwrap(),
            "local edit\n"
        );
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn git_status_and_buffer_diff_on_temp_repo() {
        let root = scratch("gitstatus");
        std::fs::create_dir_all(&root).unwrap();
        let git = |args: &[&str]| {
            child_process::command("git")
                .current_dir(&root)
                .args(args)
                .output()
                .expect("git ran")
        };
        // Skip when git isn't available (e.g., CI).
        if !git(&["init", "-q"]).status.success() {
            return;
        }
        git(&["config", "user.email", "t@example.com"]);
        git(&["config", "user.name", "tester"]);
        // Disable newline conversion. Windows Git defaults to core.autocrlf=true (installer default), so
        // without this, checked-out files become CRLF and the test fails with "written content differs from read content".
        // This test cares about merge/status, not newlines (WINDOWS-PORT.md §4).
        git(&["config", "core.autocrlf", "false"]);
        std::fs::write(root.join("tracked.txt"), "one\n").unwrap();
        git(&["add", "tracked.txt"]);
        git(&["commit", "-q", "-m", "init"]);
        // Modify a tracked file + add an untracked file
        std::fs::write(root.join("tracked.txt"), "two\n").unwrap();
        std::fs::write(root.join("new.txt"), "x\n").unwrap();

        let status: std::collections::HashMap<PathBuf, StatusKind> =
            git_status(&root).into_iter().collect();
        // git returns toplevel as a realpath, so canonicalize the comparison side too (macOS /var→/private/var).
        let tracked = paths::canonicalize(root.join("tracked.txt")).unwrap();
        let new = paths::canonicalize(root.join("new.txt")).unwrap();
        assert_eq!(status.get(&tracked), Some(&StatusKind::Modified));
        assert_eq!(status.get(&new), Some(&StatusKind::Untracked));

        // buffer_diff: HEAD="one\n" vs current "two\n" → one Modified line
        let hunks = buffer_diff(&tracked, "two\n");
        assert_eq!(hunks.len(), 1);
        assert_eq!(hunks[0].kind, HunkKind::Modified);

        let _ = std::fs::remove_dir_all(&root);
    }

    /// **The gutter must not show "all lines Modified"** (acceptance criterion in WINDOWS-PORT.md §W4).
    ///
    /// Windows Git defaults to `core.autocrlf=true` from its installer, so
    /// **index LF, worktree CRLF** is a common state. A naive comparison makes
    /// every line look different and **turns the gutter of an unchanged file completely red**.
    ///
    /// A `.gitattributes` workaround isn't viable because "mycoder opens other people's repos"
    /// (§4). So **mycoder must normalize to LF before comparing** — that's the only path, and
    /// this test pins it down.
    ///
    /// The same situation can be created on macOS / Linux (by setting autocrlf explicitly), so
    /// it's set up to **run on every platform**.
    #[test]
    fn gutter_ignores_line_ending_differences_but_not_real_edits() {
        let root = scratch("crlf-gutter");
        std::fs::create_dir_all(&root).unwrap();
        let git = |args: &[&str]| {
            child_process::command("git")
                .current_dir(&root)
                .args(args)
                .output()
                .expect("git ran")
        };
        if !git(&["init", "-q"]).status.success() {
            return; // skip when git isn't available
        }
        git(&["config", "user.email", "t@example.com"]);
        git(&["config", "user.name", "tester"]);
        // **Deliberately set true like the Windows default to reproduce this trap.**
        git(&["config", "core.autocrlf", "true"]);

        // The index holds LF (autocrlf=true converts CRLF→LF on commit).
        let file = root.join("note.txt");
        std::fs::write(&file, "alpha\nbeta\ngamma\n").unwrap();
        git(&["add", "note.txt"]);
        git(&["commit", "-q", "-m", "init"]);

        // Make the worktree CRLF (same as what checkout does with autocrlf=true).
        std::fs::write(&file, "alpha\r\nbeta\r\ngamma\r\n").unwrap();
        let working = std::fs::read_to_string(&file).unwrap();
        assert!(working.contains("\r\n"), "worktree isn't CRLF");

        let tracked = paths::canonicalize(&file).unwrap();

        // ① Only newlines differ = no gutter lines at all (the main point).
        assert!(
            buffer_diff(&tracked, &working).is_empty(),
            "gutter appeared from newline differences alone (reproducing all-lines-Modified)"
        );

        // ② Normalization doesn't **hide real changes**. Change one line while keeping CRLF.
        let edited = "alpha\r\nBETA\r\ngamma\r\n";
        let hunks = buffer_diff(&tracked, edited);
        assert_eq!(hunks.len(), 1, "real change doesn't appear as one hunk");
        assert_eq!(hunks[0].kind, HunkKind::Modified);

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn git_ops_stage_commit_branch_on_temp_repo() {
        let root = scratch("gitops");
        std::fs::create_dir_all(&root).unwrap();
        let git = |args: &[&str]| {
            child_process::command("git")
                .current_dir(&root)
                .args(args)
                .output()
                .expect("git ran")
        };
        if !git(&["init", "-q"]).status.success() {
            return; // skip when git isn't available
        }
        git(&["config", "user.email", "t@example.com"]);
        git(&["config", "user.name", "tester"]);
        // Disable newline conversion. Windows Git defaults to core.autocrlf=true (installer default), so
        // without this, checked-out files become CRLF and the test fails with "written content differs from read content".
        // This test cares about merge/status, not newlines (WINDOWS-PORT.md §4).
        git(&["config", "core.autocrlf", "false"]);

        // New file → before staging, unstaged=Untracked
        std::fs::write(root.join("a.txt"), "one\n").unwrap();
        let a = paths::canonicalize(root.join("a.txt")).unwrap();
        let before = git_changes(&root);
        let entry = before
            .iter()
            .find(|c| c.path == a)
            .expect("a.txt appears in changes");
        assert_eq!(entry.unstaged, Some(StatusKind::Untracked));
        assert_eq!(entry.staged, None);

        // Stage → staged=Added
        stage_all(&root).unwrap();
        let staged = git_changes(&root);
        let entry = staged
            .iter()
            .find(|c| c.path == a)
            .expect("a.txt appears in staged");
        assert_eq!(entry.staged, Some(StatusKind::Added));

        // Commit → clean working tree
        commit(&root, "add a").unwrap();
        assert!(git_changes(&root).is_empty(), "no changes after commit");

        // Create a new branch → current branch is feature
        create_branch(&root, "feature").unwrap();
        assert_eq!(git_current_branch(&root).as_deref(), Some("feature"));

        // Edit on feature → stage_path → commit
        std::fs::write(root.join("a.txt"), "two\n").unwrap();
        stage_path(&root, &root.join("a.txt")).unwrap();
        commit(&root, "edit a").unwrap();

        // Return to the default branch (name is environment-dependent main/master, so pick anything but feature)
        let base = git_branches(&root)
            .into_iter()
            .find(|branch| branch != "feature")
            .expect("base branch");
        switch_branch(&root, &base).unwrap();

        // Delete feature (force, since it's unmerged)
        delete_branch(&root, "feature", true).unwrap();
        assert!(!git_branches(&root).contains(&"feature".to_string()));

        // A commit with an empty message fails
        assert!(commit(&root, "   ").is_err());

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn worktree_add_remove_and_branch_delete_guard() {
        let root = scratch("worktree");
        std::fs::create_dir_all(&root).unwrap();
        let git = |args: &[&str]| {
            child_process::command("git")
                .current_dir(&root)
                .args(args)
                .output()
                .expect("git ran")
        };
        if !git(&["init", "-q"]).status.success() {
            return; // skip when git isn't available
        }
        git(&["config", "user.email", "t@example.com"]);
        git(&["config", "user.name", "tester"]);
        // Disable newline conversion. Windows Git defaults to core.autocrlf=true (installer default), so
        // without this, checked-out files become CRLF and the test fails with "written content differs from read content".
        // This test cares about merge/status, not newlines (WINDOWS-PORT.md §4).
        git(&["config", "core.autocrlf", "false"]);
        std::fs::write(root.join("a.txt"), "one\n").unwrap();
        stage_all(&root).unwrap();
        commit(&root, "init").unwrap();

        // Create the feature branch and return to base (leave feature unchecked out).
        create_branch(&root, "feature").unwrap();
        let base = git_branches(&root)
            .into_iter()
            .find(|branch| branch != "feature")
            .expect("base branch");
        switch_branch(&root, &base).unwrap();

        // Open feature as a neighboring worktree.
        let wt = root
            .parent()
            .unwrap()
            .join(format!("wt_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&wt);
        add_worktree(&root, &wt, "feature").unwrap();
        assert!(
            git_worktrees(&root)
                .iter()
                .any(|worktree| worktree.branch.as_deref() == Some("feature")),
            "feature appears in the worktree list"
        );

        // A branch checked out in a worktree can't be deleted (git refuses = the reported bug).
        assert!(
            delete_branch(&root, "feature", true).is_err(),
            "deleting a branch in use by a worktree fails"
        );

        // Remove the worktree → it disappears from the list.
        remove_worktree(&root, &wt, true).unwrap();
        assert!(
            !git_worktrees(&root)
                .iter()
                .any(|worktree| worktree.branch.as_deref() == Some("feature")),
            "feature worktree is gone after remove"
        );

        // Once the worktree is gone, branch deletion succeeds.
        delete_branch(&root, "feature", true).unwrap();
        assert!(!git_branches(&root).contains(&"feature".to_string()));

        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::remove_dir_all(&wt);
    }

    #[test]
    fn task_worktree_preview_and_explicit_integration() {
        let root = scratch("task_integration");
        let wt = scratch("task_integration_wt");
        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::remove_dir_all(&wt);
        std::fs::create_dir_all(&root).unwrap();
        let git = |dir: &Path, args: &[&str]| {
            child_process::command("git")
                .current_dir(dir)
                .args(args)
                .output()
                .expect("git ran")
        };
        if !git(&root, &["init", "-q"]).status.success() {
            return;
        }
        git(&root, &["config", "user.email", "t@example.com"]);
        git(&root, &["config", "user.name", "tester"]);
        // Disable newline conversion (guard against Windows Git's default core.autocrlf=true; WINDOWS-PORT.md §4).
        git(&root, &["config", "core.autocrlf", "false"]);
        std::fs::write(root.join("base.txt"), "base\n").unwrap();
        git(&root, &["add", "-A"]);
        git(&root, &["commit", "-q", "-m", "base"]);

        create_task_worktree_on(&LocalHost, &root, &wt, "task/preview").unwrap();
        std::fs::write(wt.join("task.txt"), "done\n").unwrap();
        git(&wt, &["add", "-A"]);
        git(&wt, &["commit", "-q", "-m", "task result"]);

        let preview = preview_merge_on(&LocalHost, &root, "task/preview").unwrap();
        assert!(
            preview.clean,
            "independent changes pass Conflict Radar: {}",
            preview.detail
        );
        let before = git_head_oid_on(&LocalHost, &root).unwrap();
        let after = integrate_branch_on(&LocalHost, &root, "task/preview").unwrap();
        assert_ne!(before, after);
        assert_eq!(
            std::fs::read_to_string(root.join("task.txt")).unwrap(),
            "done\n"
        );

        remove_worktree(&root, &wt, true).unwrap();
        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::remove_dir_all(&wt);
    }

    /// O19: a Task that changed the same line as the target is stopped by the preview, and the error lists the conflicted files (the target isn't touched).
    #[test]
    fn conflicting_integration_names_the_conflicted_files() {
        let root = scratch("task_conflict");
        let wt = scratch("task_conflict_wt");
        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::remove_dir_all(&wt);
        std::fs::create_dir_all(&root).unwrap();
        let git = |dir: &Path, args: &[&str]| {
            child_process::command("git")
                .current_dir(dir)
                .args([
                    "-c",
                    "user.email=t@t",
                    "-c",
                    "user.name=t",
                    "-c",
                    "core.autocrlf=false",
                ])
                .args(args)
                .output()
                .expect("git ran")
        };
        if !git(&root, &["init", "-q"]).status.success() {
            return;
        }
        std::fs::write(root.join("a.txt"), "base\n").unwrap();
        std::fs::write(root.join("b.txt"), "base\n").unwrap();
        git(&root, &["add", "-A"]);
        git(&root, &["commit", "-q", "-m", "base"]);
        create_task_worktree_on(&LocalHost, &root, &wt, "task/conflict").unwrap();
        std::fs::write(wt.join("a.txt"), "task\n").unwrap();
        std::fs::write(wt.join("c.txt"), "new\n").unwrap();
        git(&wt, &["add", "-A"]);
        git(&wt, &["commit", "-q", "-m", "task"]);
        std::fs::write(root.join("a.txt"), "main\n").unwrap();
        git(&root, &["commit", "-qam", "main"]);
        let before = git_head_oid_on(&LocalHost, &root).unwrap();

        let error = integrate_branch_on(&LocalHost, &root, "task/conflict").unwrap_err();
        let conflicts = error
            .downcast_ref::<MergeConflicts>()
            .unwrap_or_else(|| panic!("returned as a conflict: {error:#}"));
        assert_eq!(
            conflicts.paths,
            vec!["a.txt".to_string()],
            "only the conflicted file"
        );
        assert!(error
            .to_string()
            .starts_with("can't integrate due to conflicts"));
        assert_eq!(
            git_head_oid_on(&LocalHost, &root).unwrap(),
            before,
            "target isn't touched"
        );
        assert!(git_status_on(&LocalHost, &root).is_empty());

        remove_worktree(&root, &wt, true).unwrap();
        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::remove_dir_all(&wt);
    }

    #[test]
    fn merge_tree_output_lists_each_conflicted_file_once() {
        let stdout =
            "4b825dc642cb6eb9a060e54bf8d69288fbee4904\na.txt\nsrc/lib.rs\n\nAuto-merging a.txt\n";
        assert_eq!(merge_tree_conflicts(stdout), vec!["a.txt", "src/lib.rs"]);
        assert!(merge_tree_conflicts("4b825dc642cb6eb9a060e54bf8d69288fbee4904\n").is_empty());
        assert!(merge_tree_conflicts("").is_empty());
    }

    /// Git helper for integration tests (fixes author and newline conversion).
    fn integration_git(dir: &Path, args: &[&str]) -> std::process::Output {
        child_process::command("git")
            .current_dir(dir)
            .args([
                "-c",
                "user.email=t@t",
                "-c",
                "user.name=t",
                "-c",
                "core.autocrlf=false",
            ])
            .args(args)
            .output()
            .expect("git ran")
    }

    /// Fixture for integration tests: the target `root` (one commit with `base` contents) and a Task worktree cut from it
    /// (branch `task/<tag>`). Write `task` on the Task side (`None` deletes) and commit. `None` if git is unavailable.
    fn integration_fixture(
        tag: &str,
        base: &[(&str, &[u8])],
        task: &[(&str, Option<&[u8]>)],
    ) -> Option<(PathBuf, PathBuf, String)> {
        let root = scratch(&format!("{tag}_main"));
        let worktree = scratch(&format!("{tag}_wt"));
        std::fs::create_dir_all(&root).unwrap();
        if !integration_git(&root, &["init", "-q", "-b", "main"])
            .status
            .success()
        {
            return None;
        }
        // The integration merge commit is made by mycoder's git (without `-c`), so author and newline conversion
        // are written into the repo config (on Windows runners without a git author, merge stops without this).
        integration_git(&root, &["config", "user.email", "t@t"]);
        integration_git(&root, &["config", "user.name", "t"]);
        integration_git(&root, &["config", "core.autocrlf", "false"]);
        let write = |dir: &Path, path: &str, content: &[u8]| {
            let file = dir.join(path);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, content).unwrap();
        };
        for (path, content) in base {
            write(&root, path, content);
        }
        integration_git(&root, &["add", "-A"]);
        integration_git(&root, &["commit", "-qm", "base"]);
        let branch = format!("task/{tag}");
        create_task_worktree_on(&LocalHost, &root, &worktree, &branch).unwrap();
        for (path, content) in task {
            match content {
                Some(content) => write(&worktree, path, content),
                None => std::fs::remove_file(worktree.join(path)).unwrap(),
            }
        }
        integration_git(&worktree, &["add", "-A"]);
        integration_git(&worktree, &["commit", "-qm", "task"]);
        Some((root, worktree, branch))
    }

    fn integration_cleanup(root: &Path, worktree: &Path) {
        remove_worktree(root, worktree, true).unwrap();
        std::fs::remove_dir_all(root).ok();
        std::fs::remove_dir_all(worktree).ok();
    }

    /// Reread the target's local changes from the current `git status` (for before/after comparisons in tests).
    fn local_changes_now(root: &Path) -> LocalChanges {
        local_changes_on(&LocalHost, root).unwrap()
    }

    /// 2026-10-03: integrate even when the target has local changes that don't overlap (worktree-only changes to tracked files)
    /// and untracked files/folders. After integration, both remain byte-for-byte unchanged and
    /// aren't included in the merge commit (same as the user's main: a CLAUDE.md edit + an unpublished untracked folder).
    #[test]
    fn integration_keeps_local_changes_that_do_not_overlap() {
        let Some((root, worktree, branch)) = integration_fixture(
            "keep_local",
            &[
                ("CLAUDE.md", b"# guide\n"),
                ("a.txt", b"base\n"),
                ("docs/x.md", b"x\n"),
            ],
            &[
                ("a.txt", Some(b"task\n")),
                ("src/new.rs", Some(b"fn new() {}\n")),
            ],
        ) else {
            return;
        };
        // CRLF, Japanese text, non-UTF-8 bytes, and no trailing newline (content that breaks if anything rereads/rewrites it).
        let edited: &[u8] = b"# guide\r\nlocal line \xe6\x97\xa5\r\n\xff\xfe";
        std::fs::write(root.join("CLAUDE.md"), edited).unwrap();
        let untracked: [(&str, &[u8]); 4] = [
            ("docs/mycoder-router.md", b"router\r\n"),
            ("reports/2026-10.md", b"report \xe2\x9c\x93"),
            ("research_notes/deep/notes.txt", b"\x00\x01binary"),
            ("promo/banner.svg", b"<svg/>"),
        ];
        for (path, content) in untracked {
            let file = root.join(path);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, content).unwrap();
        }
        let local_before = local_changes_now(&root);
        assert_eq!(local_before.unstaged, vec!["CLAUDE.md".to_string()]);
        assert_eq!(local_before.untracked.len(), 4, "{local_before:?}");
        let before = git_head_oid_on(&LocalHost, &root).unwrap();

        let after = integrate_branch_on(&LocalHost, &root, &branch).unwrap_or_else(|error| {
            panic!("integrate despite non-overlapping local changes: {error:#}")
        });

        assert_ne!(before, after);
        let parent = |spec: &str| {
            String::from_utf8(integration_git(&root, &["rev-parse", spec]).stdout)
                .unwrap()
                .trim()
                .to_string()
        };
        assert_eq!(
            parent("HEAD^1"),
            before,
            "the target's previous HEAD is the first parent"
        );
        assert_eq!(
            parent("HEAD^2"),
            parent(&branch),
            "the Task tip is the second parent"
        );
        assert_eq!(std::fs::read(root.join("a.txt")).unwrap(), b"task\n");
        assert_eq!(
            std::fs::read(root.join("src/new.rs")).unwrap(),
            b"fn new() {}\n"
        );
        assert_eq!(
            std::fs::read(root.join("CLAUDE.md")).unwrap(),
            edited,
            "local changes remain byte-for-byte unchanged"
        );
        for (path, content) in untracked {
            assert_eq!(
                std::fs::read(root.join(path)).unwrap(),
                content,
                "untracked file remains byte-for-byte unchanged: {path}"
            );
        }
        assert_eq!(
            integration_git(&root, &["show", "HEAD:CLAUDE.md"]).stdout,
            b"# guide\n",
            "local changes aren't in the merge commit"
        );
        assert_eq!(
            local_changes_now(&root),
            local_before,
            "local changes remain unchanged after integration"
        );

        integration_cleanup(&root, &worktree);
    }

    /// 2026-10-03: refuse if local changes modified (or deleted) a file the integration touches, naming only those files.
    /// Neither HEAD nor local changes in the target are touched.
    #[test]
    fn integration_refuses_local_edits_to_files_it_touches() {
        let Some((root, worktree, branch)) = integration_fixture(
            "overlap",
            &[("a.txt", b"base\n"), ("b.txt", b"b\n"), ("d.txt", b"d\n")],
            &[
                ("a.txt", Some(b"task\n")),
                ("d.txt", Some(b"task d\n")),
                ("c.txt", Some(b"new\n")),
            ],
        ) else {
            return;
        };
        std::fs::write(root.join("a.txt"), b"mine\r\n").unwrap();
        std::fs::write(root.join("b.txt"), b"unrelated\n").unwrap();
        std::fs::remove_file(root.join("d.txt")).unwrap();
        std::fs::write(root.join("notes.md"), b"memo\n").unwrap();
        let local_before = local_changes_now(&root);
        let before = git_head_oid_on(&LocalHost, &root).unwrap();

        let error = integrate_branch_on(&LocalHost, &root, &branch).unwrap_err();
        let blocking = error
            .downcast_ref::<BlockingLocalChanges>()
            .unwrap_or_else(|| panic!("returned as local changes: {error:#}"));
        assert_eq!(blocking.reason, BlockingReason::Overlapping);
        assert_eq!(
            blocking.paths,
            vec!["a.txt".to_string(), "d.txt".to_string()],
            "only changes/deletions of files the integration touches (b.txt and notes.md are unrelated)"
        );
        let message = error.to_string();
        assert!(
            message.contains("a.txt") && message.contains("d.txt"),
            "{message}"
        );
        assert_eq!(git_head_oid_on(&LocalHost, &root).unwrap(), before);
        assert_eq!(std::fs::read(root.join("a.txt")).unwrap(), b"mine\r\n");
        assert!(!root.join("c.txt").exists(), "don't integrate");
        assert_eq!(local_changes_now(&root), local_before);

        integration_cleanup(&root, &worktree);
    }

    /// 2026-10-03: refuse if an untracked file sits at a path where the integration adds a file. Other files in the same folder
    /// or unrelated untracked files aren't named.
    #[test]
    fn integration_refuses_untracked_files_where_it_adds_one() {
        let Some((root, worktree, branch)) = integration_fixture(
            "untracked",
            &[("a.txt", b"base\n")],
            &[
                ("new.txt", Some(b"task\n")),
                ("dir/added.txt", Some(b"task\n")),
            ],
        ) else {
            return;
        };
        std::fs::write(root.join("new.txt"), b"mine\n").unwrap();
        std::fs::create_dir_all(root.join("dir")).unwrap();
        std::fs::write(root.join("dir/mine.txt"), b"mine\n").unwrap();
        std::fs::write(root.join("other.txt"), b"other\n").unwrap();
        let before = git_head_oid_on(&LocalHost, &root).unwrap();

        let error = integrate_branch_on(&LocalHost, &root, &branch).unwrap_err();
        let blocking = error
            .downcast_ref::<BlockingLocalChanges>()
            .unwrap_or_else(|| panic!("returned as local changes: {error:#}"));
        assert_eq!(blocking.reason, BlockingReason::Overlapping);
        assert_eq!(blocking.paths, vec!["new.txt".to_string()]);
        assert!(error.to_string().contains("new.txt"));
        assert_eq!(git_head_oid_on(&LocalHost, &root).unwrap(), before);
        assert_eq!(std::fs::read(root.join("new.txt")).unwrap(), b"mine\n");
        assert!(!root.join("dir/added.txt").exists(), "don't integrate");

        integration_cleanup(&root, &worktree);
    }

    /// 2026-10-03: refuse staged changes even if they don't overlap (aborting a mid-integration failure
    /// may not restore them). Leave the staged content intact.
    #[test]
    fn integration_refuses_staged_changes() {
        let Some((root, worktree, branch)) = integration_fixture(
            "staged",
            &[("a.txt", b"base\n"), ("b.txt", b"b\n")],
            &[("a.txt", Some(b"task\n"))],
        ) else {
            return;
        };
        std::fs::write(root.join("b.txt"), b"staged\n").unwrap();
        integration_git(&root, &["add", "b.txt"]);
        let local_before = local_changes_now(&root);
        assert_eq!(local_before.staged, vec!["b.txt".to_string()]);
        let before = git_head_oid_on(&LocalHost, &root).unwrap();

        let error = integrate_branch_on(&LocalHost, &root, &branch).unwrap_err();
        let blocking = error
            .downcast_ref::<BlockingLocalChanges>()
            .unwrap_or_else(|| panic!("returned as local changes: {error:#}"));
        assert_eq!(blocking.reason, BlockingReason::Staged);
        assert_eq!(blocking.paths, vec!["b.txt".to_string()]);
        assert!(error.to_string().contains("b.txt"));
        assert_eq!(git_head_oid_on(&LocalHost, &root).unwrap(), before);
        assert_eq!(std::fs::read(root.join("a.txt")).unwrap(), b"base\n");
        assert_eq!(
            local_changes_now(&root),
            local_before,
            "staging is also unchanged"
        );
        assert_eq!(
            integration_git(&root, &["show", ":b.txt"]).stdout,
            b"staged\n"
        );

        integration_cleanup(&root, &worktree);
    }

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
                "nested/", // integration adds a file inside a nested repo (shown as a folder)
                "dir/mine.txt", // another file in the same folder
                "di",      // only the name prefix matches
                "other-nested/", // nested repo unrelated to the integration
                "modified.txt", // a path the integration changes rather than adds
            ]
            .map(String::from)
            .into(),
        };
        assert_eq!(
            overlapping_local_changes(&local, &touches),
            ["added.txt", "dir", "file/inner.txt", "m.txt", "nested/"]
        );
    }

    #[test]
    fn push_sets_upstream_to_local_bare_remote() {
        let root = scratch("gitpush");
        let bare = scratch("gitpush_remote");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::create_dir_all(&bare).unwrap();
        let git = |dir: &Path, args: &[&str]| {
            child_process::command("git")
                .current_dir(dir)
                .args(args)
                .output()
                .expect("git ran")
        };
        if !git(&root, &["init", "-q"]).status.success() {
            return; // skip when git isn't available
        }
        git(&bare, &["init", "-q", "--bare"]);
        git(&root, &["config", "user.email", "t@example.com"]);
        git(&root, &["config", "user.name", "tester"]);
        // Disable newline conversion (guard against Windows Git's default core.autocrlf=true; WINDOWS-PORT.md §4).
        git(&root, &["config", "core.autocrlf", "false"]);
        git(&root, &["remote", "add", "origin", &bare.to_string_lossy()]);
        std::fs::write(root.join("a.txt"), "one\n").unwrap();
        git(&root, &["add", "-A"]);
        git(&root, &["commit", "-q", "-m", "init"]);

        // No upstream → push succeeds via set-upstream
        push(&root).unwrap();
        // Second push (upstream set, up-to-date) also succeeds
        push(&root).unwrap();

        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::remove_dir_all(&bare);
    }

    #[test]
    fn layout_graph_diamond_merge() {
        let raw = |hash: &str, parents: &[&str]| RawCommit {
            hash: hash.to_string(),
            parents: parents.iter().map(|parent| parent.to_string()).collect(),
            summary: String::new(),
            refs: Vec::new(),
            time_unix_secs: 0,
        };
        // C(merge B,D) / B(A) / D(A) / A(root) → diamond
        let rows = layout_graph(&[
            raw("C", &["B", "D"]),
            raw("B", &["A"]),
            raw("D", &["A"]),
            raw("A", &[]),
        ]);
        assert_eq!(rows.len(), 4);
        // C is in lane 0, branching to lane 1 for D
        assert_eq!(rows[0].dot_lane, 0);
        assert!(rows[0].connectors.contains(&1), "C→D branch connector");
        // D is in lane 1
        assert_eq!(rows[2].dot_lane, 1);
        // Two lanes merge at A (lane 1→0)
        assert_eq!(rows[3].dot_lane, 0);
        assert!(rows[3].connectors.contains(&1), "D's lane merges at A");
        // A is the root (no lines extending downward)
        assert!(rows[3].lanes_out.is_empty());
    }

    #[test]
    fn git_log_graph_linear_on_temp_repo() {
        let root = scratch("gitgraph");
        std::fs::create_dir_all(&root).unwrap();
        let git = |args: &[&str]| {
            child_process::command("git")
                .current_dir(&root)
                .args(args)
                .output()
                .expect("git ran")
        };
        if !git(&["init", "-q"]).status.success() {
            return;
        }
        git(&["config", "user.email", "t@example.com"]);
        git(&["config", "user.name", "tester"]);
        // Disable newline conversion. Windows Git defaults to core.autocrlf=true (installer default), so
        // without this, checked-out files become CRLF and the test fails with "written content differs from read content".
        // This test cares about merge/status, not newlines (WINDOWS-PORT.md §4).
        git(&["config", "core.autocrlf", "false"]);
        for name in ["one", "two", "three"] {
            std::fs::write(root.join("a.txt"), format!("{name}\n")).unwrap();
            git(&["add", "-A"]);
            git(&["commit", "-q", "-m", name]);
        }
        let graph = git_log_graph(&root, 10);
        assert_eq!(graph.len(), 3);
        // Linear history → all in lane 0, summaries newest-first (three → two → one)
        assert!(graph.iter().all(|commit| commit.dot_lane == 0));
        assert_eq!(graph[0].summary, "three");
        assert_eq!(graph[2].summary, "one");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn parse_github_slug_handles_https_and_ssh() {
        assert_eq!(
            parse_github_slug("https://github.com/owner/repo.git").as_deref(),
            Some("owner/repo")
        );
        assert_eq!(
            parse_github_slug("git@github.com:iKora128/mycoder.git").as_deref(),
            Some("iKora128/mycoder")
        );
        assert_eq!(
            parse_github_slug("https://github.com/owner/repo").as_deref(),
            Some("owner/repo")
        );
        assert_eq!(
            parse_github_slug("ssh://git@github.com/owner/repo.git").as_deref(),
            Some("owner/repo")
        );
        // Non-GitHub hosts or wrong segment counts → None
        assert_eq!(parse_github_slug("https://gitlab.com/owner/repo.git"), None);
        assert_eq!(
            parse_github_slug("git@github.com:owner/repo/extra.git"),
            None
        );
        assert_eq!(parse_github_slug("git@github.com:owner"), None);
    }

    /// GitHub Enterprise Server hosts (any host name containing "github") are detected too, so the
    /// PR buttons appear for `github.acme.com` remotes. `gh` itself resolves the host from the remote.
    #[test]
    fn parse_github_slug_accepts_enterprise_hosts() {
        assert_eq!(
            parse_github_slug("https://github.acme.com/owner/repo.git").as_deref(),
            Some("owner/repo")
        );
        assert_eq!(
            parse_github_slug("git@ghe.acme.com:owner/repo.git").as_deref(),
            Some("owner/repo")
        );
        assert_eq!(
            parse_github_slug("ssh://git@GitHub.Acme.com/owner/repo.git").as_deref(),
            Some("owner/repo")
        );
        // A port in an https URL must not swallow the path (colon before slash rule).
        assert_eq!(
            parse_github_slug("https://github.acme.com:8443/owner/repo.git").as_deref(),
            Some("owner/repo")
        );
        // Other forges stay rejected even with a user / port present.
        assert_eq!(
            parse_github_slug("git@gitlab.acme.com:owner/repo.git"),
            None
        );
        assert_eq!(
            parse_github_slug("https://bitbucket.acme.com:8443/owner/repo.git"),
            None
        );
    }

    /// O23 (A23): rename an automatically named branch, adding a number if the name is taken; refuse when a human switched
    /// the worktree or the branch was already pushed.
    #[test]
    fn auto_named_task_branches_are_renamed_only_when_safe() {
        let base = scratch("rename_branch");
        let repo = base.join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        let git = |dir: &Path, args: &[&str]| {
            child_process::command("git")
                .current_dir(dir)
                .args(["-c", "user.email=t@t", "-c", "user.name=t"])
                .args(args)
                .output()
                .expect("git ran")
        };
        if !git(&repo, &["init", "-q", "-b", "main"]).status.success() {
            return;
        }
        std::fs::write(repo.join("a.txt"), "1\n").unwrap();
        git(&repo, &["add", "-A"]);
        git(&repo, &["commit", "-qm", "first"]);
        git(&repo, &["branch", "task/fix-login"]);
        let task = base.join("task");
        let task_str = task.to_string_lossy().to_string();
        assert!(git(
            &repo,
            &["worktree", "add", "-q", "-b", "task/task", &task_str]
        )
        .status
        .success());

        let renamed = rename_task_branch_on(&LocalHost, &task, "task/task", "fix-login").unwrap();
        assert_eq!(renamed, "task/fix-login-2", "avoid duplicate names");
        let head = git(&task, &["symbolic-ref", "--short", "HEAD"]);
        assert_eq!(
            String::from_utf8_lossy(&head.stdout).trim(),
            "task/fix-login-2"
        );
        assert!(
            rename_task_branch_on(&LocalHost, &task, "task/task", "other").is_err(),
            "no longer on the original name"
        );

        // Rename if it only tracks a starting point (the tracking config is carried along).
        git(&task, &["config", "branch.task/fix-login-2.remote", "."]);
        git(
            &task,
            &["config", "branch.task/fix-login-2.merge", "refs/heads/main"],
        );
        let renamed =
            rename_task_branch_on(&LocalHost, &task, "task/fix-login-2", "again").unwrap();
        assert_eq!(renamed, "task/again");
        let merge = git(&task, &["config", "--get", "branch.task/again.merge"]);
        assert_eq!(
            String::from_utf8_lossy(&merge.stdout).trim(),
            "refs/heads/main"
        );

        // Refuse if pushed under the same name (tracked via `git push -u`).
        git(
            &task,
            &["config", "branch.task/again.merge", "refs/heads/task/again"],
        );
        assert!(rename_task_branch_on(&LocalHost, &task, "task/again", "later").is_err());
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn task_slug_is_ascii_first_line_and_never_empty() {
        // First line only, lowercase ASCII, separators collapsed to '-' (FLEET §4.1).
        assert_eq!(
            task_slug("Rope design (undo)\nsecond line ignored"),
            "rope-design-undo"
        );
        assert_eq!(task_slug("  --Fix:  Login!!  "), "fix-login");
        // Truncate to 40 chars and don't keep a trailing '-'.
        let long = task_slug(&"abcdefghij-".repeat(6));
        assert!(long.len() <= 40 && !long.ends_with('-'), "{long}");
        // With no ASCII characters at all, use the default name (so the branch name isn't empty).
        assert_eq!(task_slug("é"), "task");
        assert_eq!(task_slug(""), "task");
    }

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

    /// O20: ＋ Task "Details" — choose a name / choose a base / create a worktree for an existing branch.
    #[test]
    fn tasks_can_start_from_a_chosen_branch_or_base() {
        let base = scratch("task_start");
        let root = base.join("repo");
        std::fs::create_dir_all(&root).unwrap();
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
        let first = String::from_utf8_lossy(&git(&["rev-parse", "HEAD"]).stdout)
            .trim()
            .to_string();
        std::fs::write(root.join("a.txt"), "2\n").unwrap();
        git(&["commit", "-qam", "second"]);
        git(&["branch", "feature/existing"]);
        let head_of = |dir: &Path| {
            let output = child_process::command("git")
                .current_dir(dir)
                .args(["rev-parse", "HEAD"])
                .output()
                .unwrap();
            String::from_utf8_lossy(&output.stdout).trim().to_string()
        };
        let start = |branch: &str, base: &str| TaskStart {
            branch: (!branch.is_empty()).then(|| branch.to_string()),
            base: (!base.is_empty()).then(|| base.to_string()),
            skip_setup: false,
        };

        // Name and base both empty = the old behavior: task/<slug> from HEAD.
        let (target, branch, _) =
            create_task_with_on(&LocalHost, &root, "Fix the parser", &start("", "")).unwrap();
        assert_eq!(branch, "task/fix-the-parser");
        assert_eq!(head_of(&target), head_of(&root));

        // Choose a name and cut from the previous commit.
        let (target, branch, _) =
            create_task_with_on(&LocalHost, &root, "x", &start("feature/new", &first)).unwrap();
        assert_eq!(branch, "feature/new");
        assert!(target.ends_with("feature-new"));
        assert_eq!(head_of(&target), first, "cuts from the base");

        // Existing branch = create its worktree (don't create a new branch).
        let (target, branch, _) =
            create_task_with_on(&LocalHost, &root, "x", &start("feature/existing", "")).unwrap();
        assert_eq!(branch, "feature/existing");
        assert_eq!(head_of(&target), head_of(&root));
        assert_eq!(
            git_branches_on(&LocalHost, &root)
                .iter()
                .filter(|known| known.as_str() == "feature/existing")
                .count(),
            1
        );

        // Base only = name is automatic.
        let (target, branch, _) =
            create_task_with_on(&LocalHost, &root, "Old base", &start("", &first)).unwrap();
        assert_eq!(branch, "task/old-base");
        assert_eq!(head_of(&target), first);

        // Refuse unusable names.
        assert!(create_task_with_on(&LocalHost, &root, "x", &start("bad..name", "")).is_err());

        // Per-repo default base (`task_base` in `.mycoder/settings.json`): used when creating a new branch without specifying a
        // base. An explicit base or an existing branch takes precedence.
        std::fs::create_dir_all(root.join(".mycoder")).unwrap();
        std::fs::write(
            root.join(".mycoder/settings.json"),
            format!(r#"{{ "task_base": " {first} " }}"#),
        )
        .unwrap();
        assert_eq!(
            repository_task_base_on(&LocalHost, &root).as_deref(),
            Some(first.as_str())
        );
        let (target, branch, _) =
            create_task_with_on(&LocalHost, &root, "From default", &start("", "")).unwrap();
        assert_eq!(branch, "task/from-default");
        assert_eq!(
            head_of(&target),
            first,
            "name and base both empty = use the repo default"
        );
        let (target, _, _) =
            create_task_with_on(&LocalHost, &root, "x", &start("feature/named", "")).unwrap();
        assert_eq!(head_of(&target), first, "name only = use the repo default");
        let (target, _, _) =
            create_task_with_on(&LocalHost, &root, "Explicit", &start("", "HEAD")).unwrap();
        assert_eq!(head_of(&target), head_of(&root), "explicit base wins");
        let (target, _, _) = create_named_task_on(&LocalHost, &root, "CLI", false).unwrap();
        assert_eq!(
            head_of(&target),
            first,
            "mycodercli fleet create uses the same default"
        );
        std::fs::write(
            root.join(".mycoder/settings.json"),
            r#"{ "task_base": "" }"#,
        )
        .unwrap();
        assert_eq!(
            repository_task_base_on(&LocalHost, &root),
            None,
            "empty is the same as missing"
        );
        let _ = std::fs::remove_dir_all(&base);
    }

    /// R09: Captain's breakdown rows decide the name and location first (`plan_task_target_on`), then reuse existing things when creating.
    /// Whether a worktree from a previous run exists, only a branch exists, or nothing exists, never create a second one. When things look ambiguous
    /// (a different branch's worktree at that location, a non-worktree there, or the branch used elsewhere), refuse.
    #[test]
    fn planned_task_worktrees_are_reused_instead_of_made_twice() {
        let base = scratch("planned_task");
        let root = base.join("repo");
        std::fs::create_dir_all(&root).unwrap();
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
        let task_branches = || {
            git_branches_on(&LocalHost, &root)
                .into_iter()
                .filter(|branch| branch.starts_with("task/"))
                .collect::<Vec<_>>()
        };

        // Nothing exists: create with the chosen name and location.
        let (target, branch) = plan_task_target_on(&LocalHost, &root, "Fix the parser").unwrap();
        assert_eq!(branch, "task/fix-the-parser");
        assert!(target.ends_with("fix-the-parser"));
        assert!(!target.exists(), "plan without creating");
        let made = ensure_planned_task_worktree_on(&LocalHost, &root, &target, &branch).unwrap();
        assert!(made.created_branch && made.created_worktree);
        assert!(target.join("a.txt").exists());

        // Created in a previous run (crashed before writing the record): reuse instead of recreating.
        let again = ensure_planned_task_worktree_on(&LocalHost, &root, &target, &branch).unwrap();
        assert!(!again.created_branch && !again.created_worktree);
        assert_eq!(
            task_branches(),
            vec![branch.clone()],
            "don't create a second branch"
        );
        assert_eq!(
            git_worktrees_on(&LocalHost, &root).len(),
            2,
            "integration target + one"
        );

        // Only the branch existed (crashed right after creating it): create its worktree.
        let (readme_target, readme_branch) =
            plan_task_target_on(&LocalHost, &root, "README").unwrap();
        git(&["branch", &readme_branch]);
        let made =
            ensure_planned_task_worktree_on(&LocalHost, &root, &readme_target, &readme_branch)
                .unwrap();
        assert!(!made.created_branch && made.created_worktree);
        assert!(readme_target.join("a.txt").exists());

        // When things look ambiguous, refuse without creating.
        let (stray, stray_branch) = plan_task_target_on(&LocalHost, &root, "Stray").unwrap();
        std::fs::create_dir_all(stray.join("notes")).unwrap();
        assert!(
            ensure_planned_task_worktree_on(&LocalHost, &root, &stray, &stray_branch).is_err(),
            "a non-worktree exists there"
        );
        assert!(
            ensure_planned_task_worktree_on(&LocalHost, &root, &target, "task/other").is_err(),
            "a different branch's worktree is at that location"
        );
        let elsewhere = target.with_file_name("elsewhere");
        assert!(
            ensure_planned_task_worktree_on(&LocalHost, &root, &elsewhere, &branch).is_err(),
            "that branch is used by a worktree elsewhere"
        );
        assert!(!elsewhere.exists());
        assert_eq!(
            task_branches(),
            vec![branch, readme_branch],
            "don't create a branch when refusing"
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
        let result =
            copy_worktree_includes_within_on(&LocalHost, &root, &second, 1, u64::MAX).unwrap();
        assert_eq!(result.already_there, 1);
        assert_eq!(result.copied, vec![PathBuf::from("secrets/key.json")]);
        assert_eq!(result.over_limit, 0);
        assert_eq!(
            std::fs::read_to_string(second.join(".env")).unwrap(),
            "TOKEN=mine\n"
        );
        let third = base.join("third");
        std::fs::create_dir_all(&third).unwrap();
        let result =
            copy_worktree_includes_within_on(&LocalHost, &root, &third, 1, u64::MAX).unwrap();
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

    #[test]
    fn task_worktrees_sit_beside_the_repository() {
        let dir = task_worktree_dir(Path::new("/work/mycoder")).unwrap();
        assert_eq!(dir, PathBuf::from("/work/mycoder-worktrees"));
        assert_eq!(
            worktree_setup_script(Path::new("/work/mycoder")),
            PathBuf::from("/work/mycoder/.mycoder/worktree-setup.sh")
        );
        assert!(
            task_worktree_dir(Path::new("/")).is_none(),
            "can't create without a parent"
        );
    }

    /// Temporary repo for tests (`None` = skip when git is missing). Hooks are placed in `hooks/`
    /// (pointed to by repo-local `core.hooksPath` = independent of the user's global config).
    fn hook_repo(tag: &str) -> Option<PathBuf> {
        let root = scratch(tag);
        std::fs::create_dir_all(root.join("hooks")).ok()?;
        let git = |args: &[&str]| {
            child_process::command("git")
                .current_dir(&root)
                .args(args)
                .output()
                .ok()
                .filter(|output| output.status.success())
        };
        git(&["init", "-q"])?;
        for (key, value) in [
            ("user.email", "t@example.com"),
            ("user.name", "tester"),
            ("core.autocrlf", "false"),
            ("commit.gpgsign", "false"),
            ("core.hooksPath", "hooks"),
        ] {
            git(&["config", key, value])?;
        }
        Some(root)
    }

    /// Write an executable hook (unix only; Windows Git runs sh but handles permissions differently).
    #[cfg(unix)]
    fn write_hook(root: &Path, name: &str, body: &str) {
        use std::os::unix::fs::PermissionsExt as _;
        let path = root.join("hooks").join(name);
        std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    // Only the hook-running tests (`#[cfg(unix)]`) use this; don't make it unused under Windows `-D warnings`.
    #[cfg(unix)]
    fn commit_count(root: &Path) -> usize {
        let output = child_process::command("git")
            .current_dir(root)
            .args(["rev-list", "--count", "HEAD"])
            .output()
            .unwrap();
        String::from_utf8_lossy(&output.stdout)
            .trim()
            .parse()
            .unwrap_or(0)
    }

    #[test]
    fn unified_diff_body_has_one_line_per_diff_line() {
        let body = unified_diff_body("a\n\nb\n", "a\n\nc\n").unwrap();
        assert_eq!(
            body.lines().collect::<Vec<_>>(),
            ["@@ -1,3 +1,3 @@", " a", " ", "-b", "+c"]
        );
        // A trailing-newline-only difference also appears as a diff (one line replaced).
        let body = unified_diff_body("a\n", "a").unwrap();
        assert_eq!(
            body.lines().collect::<Vec<_>>(),
            ["@@ -1,1 +1,1 @@", "-a", "+a"]
        );
        assert_eq!(
            unified_diff_body("a\r\nb\r\n", "a\nb\n"),
            None,
            "newline style alone isn't a diff"
        );
    }

    #[test]
    fn automatic_git_disables_hooks_but_user_actions_keep_them() {
        // Automatic git (status, etc.) also disables hooksPath.
        assert_eq!(
            git_command_args(GitTrigger::Automatic, ["status", "--porcelain"]),
            [
                "-c",
                "core.fsmonitor=false",
                "-c",
                "core.hooksPath=/dev/null",
                "-c",
                "protocol.ext.allow=never",
                "status",
                "--porcelain",
            ]
        );
        // Explicit commits / pushes keep hooks. fsmonitor and ext:: are blocked on both paths.
        let user = git_command_args(GitTrigger::UserAction, ["commit", "-m", "x"]);
        assert!(
            !user.iter().any(|arg| arg.starts_with("core.hooksPath")),
            "{user:?}"
        );
        assert!(user.contains(&"core.fsmonitor=false".to_string()));
        assert!(user.contains(&"protocol.ext.allow=never".to_string()));
        assert_eq!(user[user.len() - 3..], ["commit", "-m", "x"]);
    }

    #[test]
    fn failure_output_keeps_the_command_output_apart_from_the_headline() {
        let output = CommandOutput {
            status_code: Some(1),
            stdout: b"ignored".to_vec(),
            stderr: b"pre-commit: trailing whitespace\n".to_vec(),
        };
        let error = ensure_command_success(&output, "commit failed").unwrap_err();
        assert_eq!(failure_output(&error), "pre-commit: trailing whitespace");
        // The old log form (headline: output) is unchanged.
        assert_eq!(
            format!("{error:#}"),
            "commit failed: pre-commit: trailing whitespace"
        );
        // If git couldn't be started, etc., use the whole error chain as the reason.
        let spawn = anyhow::anyhow!("No such file or directory").context("git execution failed");
        assert_eq!(
            failure_output(&spawn),
            "git execution failed: No such file or directory"
        );
    }

    /// Commits from the panel run hooks and return their output when blocked.
    /// Automatic git (worktree creation) doesn't run hooks.
    #[cfg(unix)]
    #[test]
    fn commit_runs_hooks_and_reports_their_output() {
        let Some(root) = hook_repo("hooks_commit") else {
            return; // skip when git isn't available
        };
        std::fs::write(root.join("a.txt"), "one\n").unwrap();
        stage_all(&root).unwrap();
        commit(&root, "init").unwrap();

        write_hook(
            &root,
            "pre-commit",
            "echo 'pre-commit: trailing whitespace' >&2\nexit 1",
        );
        std::fs::write(root.join("a.txt"), "two \n").unwrap();
        stage_all(&root).unwrap();
        let error = commit(&root, "blocked").unwrap_err();
        assert!(
            failure_output(&error).contains("pre-commit: trailing whitespace"),
            "{error:#}"
        );
        assert_eq!(commit_count(&root), 1, "a blocked hook prevents the commit");

        write_hook(&root, "pre-commit", "touch pre-commit-ran\nexit 0");
        write_hook(
            &root,
            "commit-msg",
            "grep -q '^fix' \"$1\" || { echo 'commit-msg: must start with fix' >&2; exit 1; }",
        );
        let error = commit(&root, "tidy").unwrap_err();
        assert!(
            failure_output(&error).contains("commit-msg: must start with fix"),
            "{error:#}"
        );
        commit(&root, "fix: trailing space").unwrap();
        assert!(root.join("pre-commit-ran").exists(), "pre-commit ran");
        assert_eq!(commit_count(&root), 2);

        // Automatic git points hooksPath at /dev/null, so post-checkout doesn't run.
        write_hook(&root, "post-checkout", "touch post-checkout-ran");
        let worktree = scratch("hooks_commit_worktree");
        create_task_worktree_on(&LocalHost, &root, &worktree, "task/hooks").unwrap();
        assert!(
            !root.join("post-checkout-ran").exists()
                && !worktree.join("post-checkout-ran").exists(),
            "a hook ran under automatic git"
        );
        remove_worktree(&root, &worktree, true).unwrap();
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Pushes from the panel run pre-push and return its output when blocked.
    #[cfg(unix)]
    #[test]
    fn push_runs_the_pre_push_hook() {
        let Some(root) = hook_repo("hooks_push") else {
            return;
        };
        let bare = scratch("hooks_push_remote");
        std::fs::create_dir_all(&bare).unwrap();
        let bare_init = child_process::command("git")
            .current_dir(&bare)
            .args(["init", "-q", "--bare"])
            .output()
            .unwrap();
        assert!(bare_init.status.success());
        child_process::command("git")
            .current_dir(&root)
            .args(["remote", "add", "origin", &bare.to_string_lossy()])
            .output()
            .unwrap();
        std::fs::write(root.join("a.txt"), "one\n").unwrap();
        stage_all(&root).unwrap();
        commit(&root, "init").unwrap();
        push(&root).unwrap(); // no upstream → passes via set-upstream (no hook)

        write_hook(
            &root,
            "pre-push",
            "echo 'pre-push: tests are failing' >&2\nexit 1",
        );
        std::fs::write(root.join("a.txt"), "two\n").unwrap();
        stage_all(&root).unwrap();
        commit(&root, "second").unwrap();
        let error = push(&root).unwrap_err();
        assert!(
            failure_output(&error).contains("pre-push: tests are failing"),
            "{error:#}"
        );
        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::remove_dir_all(&bare);
    }

    /// Diffs opened from Fleet's "Changes" compare against the Task's base. Changes already committed by the agent
    /// disappear when compared to HEAD but appear when compared to base. Distinguish deletion, addition, and whole-folder deletion.
    #[test]
    fn diff_against_a_base_commit_shows_committed_deleted_and_new_files() {
        let Some(root) = hook_repo("diff_base") else {
            return;
        };
        let host = LocalHost::shared();
        std::fs::create_dir_all(root.join("sub")).unwrap();
        std::fs::write(root.join("a.txt"), "one\n").unwrap();
        std::fs::write(root.join("gone.txt"), "bye\n").unwrap();
        std::fs::write(root.join("sub").join("deep.txt"), "deep\n").unwrap();
        stage_all(&root).unwrap();
        commit(&root, "base").unwrap();
        let base = git_head_oid_on(host.as_ref(), &root).unwrap();

        // Agent commit (after base) + worktree deletions and additions.
        std::fs::write(root.join("a.txt"), "two\n").unwrap();
        stage_all(&root).unwrap();
        commit(&root, "agent").unwrap();
        std::fs::remove_file(root.join("gone.txt")).unwrap();
        std::fs::remove_dir_all(root.join("sub")).unwrap();
        std::fs::write(root.join("new.txt"), "new\n").unwrap();

        let a = root.join("a.txt");
        let task_base = DiffBase::Commit(base.clone());
        assert_eq!(
            diff_file_on(host.as_ref(), &a, &DiffBase::Head, Some("two\n")),
            FileDiff::Unchanged,
            "committed changes disappear under HEAD comparison (reproducing the fixed bug)"
        );
        match diff_file_on(host.as_ref(), &a, &task_base, Some("two\n")) {
            FileDiff::Modified(body) => {
                assert!(body.contains("-one") && body.contains("+two"), "{body}")
            }
            other => panic!("base comparison shows the content: {other:?}"),
        }
        match diff_file_on(host.as_ref(), &root.join("gone.txt"), &task_base, None) {
            FileDiff::Deleted(body) => assert!(body.contains("-bye"), "{body}"),
            other => panic!("deletion appears as deletion: {other:?}"),
        }
        match diff_file_on(
            host.as_ref(),
            &root.join("sub").join("deep.txt"),
            &task_base,
            None,
        ) {
            FileDiff::Deleted(body) => assert!(body.contains("-deep"), "{body}"),
            other => panic!("whole-folder deletion appears as deletion: {other:?}"),
        }
        match diff_file_on(
            host.as_ref(),
            &root.join("new.txt"),
            &task_base,
            Some("new\n"),
        ) {
            FileDiff::Added(body) => assert!(body.contains("+new"), "{body}"),
            other => panic!("files absent from base are additions: {other:?}"),
        }
        assert_eq!(
            diff_file_on(host.as_ref(), &root.join("never.txt"), &task_base, None),
            FileDiff::Missing
        );

        assert_eq!(
            rev_text_on(host.as_ref(), &a, &base).as_deref(),
            Some("one\n")
        );
        assert_eq!(
            rev_text_on(host.as_ref(), &root.join("new.txt"), &base),
            None
        );
        assert_eq!(
            rev_text_on(host.as_ref(), &a, "--output=/tmp/mycoder-probe"),
            None,
            "don't pass revs that look like options to git"
        );
        assert_eq!(task_base.label(), base[..7]);
        assert_eq!(DiffBase::Head.label(), "HEAD");
        let _ = std::fs::remove_dir_all(&root);
    }
}

/// Common Task-naming helper for GUI / CLI. The title is for display; the branch uses a safe ASCII slug.
pub fn task_slug(title: &str) -> String {
    let text: String = title
        .lines()
        .next()
        .unwrap_or("")
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect();
    let slug = text
        .split('-')
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("-");
    let slug = slug
        .chars()
        .take(40)
        .collect::<String>()
        .trim_end_matches('-')
        .to_string();
    if slug.is_empty() {
        "task".to_string()
    } else {
        slug
    }
}

/// Parent folder for Task worktrees: `<repo parent>/<repo name>-worktrees` (FLEET §4.1, §6.1).
/// Keep the calculation in one place so the dialog's preview and actual creation point to the same location.
pub fn task_worktree_dir(root: &Path) -> Option<PathBuf> {
    let parent = root.parent()?;
    let repo = root.file_name()?.to_string_lossy();
    Some(parent.join(format!("{repo}-worktrees")))
}

/// Location of the setup script (relative to the integration target's worktree, §6.2).
pub fn worktree_setup_script(root: &Path) -> PathBuf {
    root.join(".mycoder/worktree-setup.sh")
}

/// Template for the setup script written by the "Create" button (the three uses from §6.2 verbatim).
/// Don't give mycoder language-specific knowledge — sharing Rust's `CARGO_TARGET_DIR` is the script's decision.
pub const WORKTREE_SETUP_TEMPLATE: &str = r#"#!/bin/sh
# mycoder Task worktree setup script. Runs once right after creating the worktree, with it as cwd.
# Environment: MYCODER_MAIN_ROOT (integration target) / MYCODER_TASK_ROOT (new worktree) / MYCODER_TASK_BRANCH
set -e
# 1) Bring in untracked files (a worktree only contains committed files)
for f in .env .env.local .mycoder/settings.local.json; do
  if [ -f "$MYCODER_MAIN_ROOT/$f" ]; then
    mkdir -p "$(dirname "$MYCODER_TASK_ROOT/$f")"
    cp "$MYCODER_MAIN_ROOT/$f" "$MYCODER_TASK_ROOT/$f"
  fi
done
# 2) Env vars passed to Task processes (ACP, terminal), one KEY=VALUE per line; .gitignore recommended
mkdir -p "$MYCODER_TASK_ROOT/.mycoder"
cat > "$MYCODER_TASK_ROOT/.mycoder/task.env" <<ENV
CARGO_TARGET_DIR=$MYCODER_MAIN_ROOT/target
ENV
# 3) Prepare dependencies (per language, optional)
# pnpm install --prefer-offline
"#;

/// On-disk size of a Task worktree (bytes, used for sorting in O22 cleanup). Called in the background.
/// With a POSIX shell, use `du -sk` (same remotely; block units approximate the space freed on deletion),
/// otherwise (local Windows) sum file lengths by walking. `None` if unreadable.
/// Even if `du` fails because of an unreadable folder, use the total if it was produced.
pub fn disk_usage_on(host: &dyn Host, root: &Path) -> Option<u64> {
    // A missing folder can't be measured. Keep the answer consistent across OSes (the local walker would return 0).
    if !host.metadata(root).is_ok_and(|metadata| metadata.is_dir) {
        return None;
    }
    if host.has_posix_shell() {
        let output = host
            .run_command(&host.shell_script("du -sk .", root))
            .ok()?;
        let text = String::from_utf8_lossy(&output.stdout);
        let kib: u64 = text
            .lines()
            .last()?
            .split_whitespace()
            .next()?
            .parse()
            .ok()?;
        return Some(kib * 1024);
    }
    Some(local_tree_size(root))
}

/// Sum of file lengths in a local folder (doesn't follow symlinks).
fn local_tree_size(root: &Path) -> u64 {
    let mut total = 0u64;
    let mut pending = vec![root.to_path_buf()];
    while let Some(folder) = pending.pop() {
        let Ok(entries) = std::fs::read_dir(&folder) else {
            continue;
        };
        for entry in entries.flatten() {
            // DirEntry metadata doesn't follow links (don't count link targets twice).
            let Ok(metadata) = entry.metadata() else {
                continue;
            };
            if metadata.is_dir() {
                pending.push(entry.path());
            } else if metadata.is_file() {
                total += metadata.len();
            }
        }
    }
    total
}

/// Per-repo default base (O20): `task_base` in the integration target's `.mycoder/settings.json`
/// (e.g., `"origin/develop"`). Used when ＋ Task, fan-out, or `mycodercli fleet create` **creates a new branch
/// without specifying a base. Missing/unreadable/empty = the target's HEAD. Read via the host (same for SSH repos).
pub fn repository_task_base_on(host: &dyn Host, root: &Path) -> Option<String> {
    let content = host
        .read_file(&root.join(".mycoder").join("settings.json"))
        .ok()?;
    let value: serde_json::Value = serde_json::from_slice(&content.bytes).ok()?;
    value
        .get("task_base")?
        .as_str()
        .map(str::trim)
        .filter(|base| !base.is_empty())
        .map(str::to_string)
}

/// Create a worktree and run setup once. Even if setup fails, return the created worktree so the ledger can record failed.
/// Base is the repo default ([`repository_task_base_on`]), otherwise the target's HEAD.
pub fn create_named_task_on(
    host: &dyn Host,
    root: &Path,
    title: &str,
    run_setup: bool,
) -> Result<(PathBuf, String, Option<String>)> {
    let worktrees = task_worktree_dir(root).context("no location for creating the worktree")?;
    let stem = task_slug(title);
    let used = git_branches_on(host, root);
    let mut number = 1;
    let (branch, target) = loop {
        let suffix = if number == 1 {
            stem.clone()
        } else {
            format!("{stem}-{number}")
        };
        let branch = format!("task/{suffix}");
        let target = worktrees.join(&suffix);
        if !used.contains(&branch) && host.metadata(&target).is_err() {
            break (branch, target);
        }
        number += 1;
    };
    match repository_task_base_on(host, root) {
        Some(base) => create_task_worktree_from_on(host, root, &target, &branch, &base)?,
        None => create_task_worktree_on(host, root, &target, &branch)?,
    }
    let failure = prepare_task_worktree_on(host, root, &target, &branch, run_setup)
        .err()
        .map(|error| format!("{error:#}"));
    Ok((target, branch, failure))
}

/// How a ＋ Task is created (O20, dialog "Details"). If both are empty, same as [`create_named_task_on`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TaskStart {
    /// Branch name. Empty = `task/<slug>` from the first line. **If it's an existing local branch name, create that branch's
    /// worktree** (don't create a new branch or use a base).
    pub branch: Option<String>,
    /// Base for the new branch (branch / tag / commit). Empty = the repo default
    /// ([`repository_task_base_on`]), otherwise the target's HEAD.
    pub base: Option<String>,
    /// Skip the setup script this time (still bring in `.worktreeinclude` files, O20).
    pub skip_setup: bool,
}

/// Create a Task worktree per [`TaskStart`] and run the setup script (O20).
/// Returns `(worktree, branch, setup failure)`.
pub fn create_task_with_on(
    host: &dyn Host,
    root: &Path,
    title: &str,
    start: &TaskStart,
) -> Result<(PathBuf, String, Option<String>)> {
    let branch = start
        .branch
        .as_deref()
        .map(str::trim)
        .filter(|branch| !branch.is_empty());
    let base = start
        .base
        .as_deref()
        .map(str::trim)
        .filter(|base| !base.is_empty());
    let run_setup = !start.skip_setup;
    // No explicit base → repo default (O20). If name and base are both empty, create_named_task_on below reads it.
    let repository_base = if base.is_none() && branch.is_some() {
        repository_task_base_on(host, root)
    } else {
        None
    };
    let base = base.or(repository_base.as_deref());
    let Some(branch) = branch else {
        if base.is_none() {
            return create_named_task_on(host, root, title, run_setup);
        }
        // Name is automatic; only the base is specified.
        let (target, branch) = free_task_target(host, root, &task_slug(title))?;
        create_task_worktree_from_on(host, root, &target, &branch, base.unwrap_or("HEAD"))?;
        let failure = prepare_task_worktree_on(host, root, &target, &branch, run_setup)
            .err()
            .map(|error| format!("{error:#}"));
        return Ok((target, branch, failure));
    };
    let worktrees = task_worktree_dir(root).context("no location for creating the worktree")?;
    let folder = branch.replace('/', "-");
    let mut target = worktrees.join(&folder);
    let mut number = 2;
    while host.metadata(&target).is_ok() {
        target = worktrees.join(format!("{folder}-{number}"));
        number += 1;
    }
    if git_branches_on(host, root)
        .iter()
        .any(|known| known == branch)
    {
        // Existing branch = create its worktree (git refuses if it's used by another worktree).
        add_task_worktree_on(host, root, &target, None, branch)?;
    } else {
        let valid = run_git(host, root, ["check-ref-format", "--branch", branch])
            .is_ok_and(|output| output.success());
        anyhow::ensure!(valid, "branch name contains invalid characters: {branch}");
        create_task_worktree_from_on(host, root, &target, branch, base.unwrap_or("HEAD"))?;
    }
    let failure = prepare_task_worktree_on(host, root, &target, branch, run_setup)
        .err()
        .map(|error| format!("{error:#}"));
    Ok((target, branch.to_string(), failure))
}

/// Get a short English phrase for a git branch name from a task description (O23, A23); the caller
/// normalizes it with [`task_slug`]. Failures (missing CLI, empty answer) return `Err` so the name is
/// left unchanged.
pub fn name_branch_on(
    host: &dyn Host,
    dir: &Path,
    excerpt: &str,
    template: &str,
) -> Result<String> {
    // No quotes, dollar signs or backticks: embedded in double quotes for sh -c.
    let prompt =
        "The input describes work requested from an agent. Give that work a git branch name. \
        Use two to five lowercase English words joined by hyphens. No symbols, slashes or quotes. \
        Answer immediately without using tools. Output only the branch name on one line.";
    oneshot_line_on(host, dir, excerpt, template, prompt, 48)
}

/// Rename an automatically named Task branch (`old`) to `task/<stem>` (O23, A23). If the name is taken,
/// append `-2`, `-3`, …. `dir` is the Task worktree. **Refuse**: the worktree is no longer on `old` (a human switched or
/// renamed it), or `old` was pushed under the same name (tracked via `git push -u`, or the same name exists on some remote,
/// which would diverge from the remote name). If it only tracks a base (`origin/main`, etc.), that's not a push, so rename
/// (git carries the tracking config along when renaming).
/// Returns the new name (if `old` itself is free, returns it unchanged).
pub fn rename_task_branch_on(host: &dyn Host, dir: &Path, old: &str, stem: &str) -> Result<String> {
    let head = run_git(host, dir, ["symbolic-ref", "--quiet", "--short", "HEAD"])?;
    anyhow::ensure!(
        head.success() && String::from_utf8_lossy(&head.stdout).trim() == old,
        "the worktree is no longer on {old}"
    );
    let merge_key = format!("branch.{old}.merge");
    let merge = run_git(host, dir, ["config", "--get", merge_key.as_str()])?;
    let pushed_as_itself = merge.success()
        && String::from_utf8_lossy(&merge.stdout).trim() == format!("refs/heads/{old}");
    let remotes = run_git(
        host,
        dir,
        ["for-each-ref", "--format=%(refname:short)", "refs/remotes"],
    )?;
    let on_a_remote = String::from_utf8_lossy(&remotes.stdout)
        .lines()
        .any(|remote| remote.trim().ends_with(&format!("/{old}")));
    anyhow::ensure!(
        !pushed_as_itself && !on_a_remote,
        "{old} was pushed (renaming would diverge from the remote name)"
    );
    let known = git_branches_on(host, dir);
    let mut candidate = format!("task/{stem}");
    let mut number = 2;
    while candidate != old && known.contains(&candidate) {
        candidate = format!("task/{stem}-{number}");
        number += 1;
    }
    if candidate == old {
        return Ok(candidate);
    }
    let valid = run_git(
        host,
        dir,
        ["check-ref-format", "--branch", candidate.as_str()],
    )
    .is_ok_and(|output| output.success());
    anyhow::ensure!(
        valid,
        "branch name contains invalid characters: {candidate}"
    );
    let renamed = run_git(host, dir, ["branch", "-m", old, candidate.as_str()])?;
    anyhow::ensure!(
        renamed.success(),
        "can't rename the branch: {}",
        git_fail_message(&renamed)
    );
    Ok(candidate)
}

/// Decide a Task's branch name (`task/<slug>`) and worktree location **without creating anything** (same rules as [`create_named_task_on`]).
/// Captain's breakdown rows record this before creating (R09; on resume, reuse the name and don't create a second one).
/// Returns `(worktree location, branch name)`.
pub fn plan_task_target_on(host: &dyn Host, root: &Path, title: &str) -> Result<(PathBuf, String)> {
    free_task_target(host, root, &task_slug(title))
}

/// A Task worktree prepared with a pre-decided name and location ([`ensure_planned_task_worktree_on`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlannedTaskWorktree {
    /// Worktree location (git's own spelling when reusing a listed worktree).
    pub path: PathBuf,
    /// Whether this branch was created now (may be deleted on undo).
    pub created_branch: bool,
    /// Whether the worktree was created now (false when reusing one from a previous run).
    pub created_worktree: bool,
}

/// Prepare a Task worktree at a pre-decided name (`branch`) and location (`target`) (R09). **Reuse existing ones without creating**:
/// use a worktree for that branch at that location; if only the branch exists, create its worktree (same as ＋ Task's "existing
/// branch"); if neither exists, create from the base (repo default, otherwise the target's HEAD).
/// Refuse without creating when things look ambiguous: a different branch's worktree or a non-worktree at that location, or the branch
/// used by a worktree elsewhere. No setup (links, `.worktreeinclude`, setup script) is performed.
pub fn ensure_planned_task_worktree_on(
    host: &dyn Host,
    root: &Path,
    target: &Path,
    branch: &str,
) -> Result<PlannedTaskWorktree> {
    // git's list may use normalized spellings (macOS /var vs /private/var). Compare after canonicalizing.
    let canonical_target = paths::canonicalize(target).ok();
    let same_place = |listed: &Path| {
        listed == target
            || canonical_target.as_deref().is_some_and(|canonical| {
                paths::canonicalize(listed).ok().as_deref() == Some(canonical)
            })
    };
    let worktrees = git_worktrees_on(host, root);
    if let Some(existing) = worktrees.iter().find(|worktree| same_place(&worktree.path)) {
        anyhow::ensure!(
            existing.branch.as_deref() == Some(branch),
            "{} has a worktree for a different branch ({}),",
            target.display(),
            existing.branch.as_deref().unwrap_or("detached")
        );
        return Ok(PlannedTaskWorktree {
            path: existing.path.clone(),
            created_branch: false,
            created_worktree: false,
        });
    }
    if let Some(elsewhere) = worktrees
        .iter()
        .find(|worktree| worktree.branch.as_deref() == Some(branch))
    {
        anyhow::bail!(
            "{branch} is used by a worktree elsewhere ({}),",
            elsewhere.path.display()
        );
    }
    anyhow::ensure!(
        host.metadata(target).is_err(),
        "{} already exists (it isn't a worktree),",
        target.display()
    );
    if git_branches_on(host, root)
        .iter()
        .any(|known| known == branch)
    {
        add_task_worktree_on(host, root, target, None, branch)?;
        return Ok(PlannedTaskWorktree {
            path: target.to_path_buf(),
            created_branch: false,
            created_worktree: true,
        });
    }
    let valid = run_git(host, root, ["check-ref-format", "--branch", branch])
        .is_ok_and(|output| output.success());
    anyhow::ensure!(valid, "branch name contains invalid characters: {branch}");
    let base = repository_task_base_on(host, root);
    create_task_worktree_from_on(
        host,
        root,
        target,
        branch,
        base.as_deref().unwrap_or("HEAD"),
    )?;
    Ok(PlannedTaskWorktree {
        path: target.to_path_buf(),
        created_branch: true,
        created_worktree: true,
    })
}

/// Find a free `task/<slug>` (and worktree location) using the same rules as [`create_named_task_on`].
fn free_task_target(host: &dyn Host, root: &Path, stem: &str) -> Result<(PathBuf, String)> {
    let worktrees = task_worktree_dir(root).context("no location for creating the worktree")?;
    let used = git_branches_on(host, root);
    let mut number = 1;
    loop {
        let suffix = if number == 1 {
            stem.to_string()
        } else {
            format!("{stem}-{number}")
        };
        let branch = format!("task/{suffix}");
        let target = worktrees.join(&suffix);
        if !used.contains(&branch) && host.metadata(&target).is_err() {
            return Ok((target, branch));
        }
        number += 1;
    }
}

/// Create a new branch and worktree from base `base` (`git worktree add -b <branch> <path> <base>`).
pub fn create_task_worktree_from_on(
    host: &dyn Host,
    dir: &Path,
    path: &Path,
    branch: &str,
    base: &str,
) -> Result<()> {
    anyhow::ensure!(
        !base.starts_with('-'),
        "name can't be used as a base: {base}"
    );
    add_task_worktree_on(host, dir, path, Some(branch), base)
}

/// Location of `.worktreeinclude` (at the integration target's root, same syntax as `.gitignore`) (O20, A05).
pub fn worktree_include_file(root: &Path) -> PathBuf {
    root.join(".worktreeinclude")
}

/// Limits on what `.worktreeinclude` brings in (file count and total bytes). Don't copy large things like `node_modules`
/// file by file (that's the job of the setup script's `pnpm install` or symlinks).
pub const WORKTREE_INCLUDE_MAX_FILES: usize = 500;
pub const WORKTREE_INCLUDE_MAX_BYTES: u64 = 64 * 1024 * 1024;

/// Result of bringing in files via `.worktreeinclude`.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct WorktreeIncludes {
    /// Files copied (relative to the integration target).
    pub copied: Vec<PathBuf>,
    /// Number skipped because they already existed in the new worktree (no overwrites).
    pub already_there: usize,
    /// Number skipped for exceeding the limits.
    pub over_limit: usize,
}

/// Copy untracked files listed in `.worktreeinclude` **and ignored by git** from the integration target `main`
/// into the new worktree `target` (same convention as Claude Code / Orca: bring things like `.env` that aren't committed
/// into Tasks). Tracked files are already present via checkout; untracked files that aren't ignored (work-in-progress
/// source) aren't brought in. Do nothing if `.worktreeinclude` is missing.
///
/// Let git itself decide matches (`git ls-files --others --ignored`) = negation (`!`) and directory syntax
/// work exactly as in `.gitignore`. Writes use a host that has reopened `target`
/// (an SSH host can't write outside the opened project).
pub fn copy_worktree_includes_on(
    host: &dyn Host,
    main: &Path,
    target: &Path,
) -> Result<WorktreeIncludes> {
    copy_worktree_includes_within_on(
        host,
        main,
        target,
        WORKTREE_INCLUDE_MAX_FILES,
        WORKTREE_INCLUDE_MAX_BYTES,
    )
}

fn copy_worktree_includes_within_on(
    host: &dyn Host,
    main: &Path,
    target: &Path,
    max_files: usize,
    max_bytes: u64,
) -> Result<WorktreeIncludes> {
    let include = worktree_include_file(main);
    if host.metadata(&include).is_err() {
        return Ok(WorktreeIncludes::default());
    }
    let list = |extra: &str| -> Result<Vec<PathBuf>> {
        let output = run_git(
            host,
            main,
            ["ls-files", "-z", "--others", "--ignored", extra],
        )?;
        anyhow::ensure!(
            output.success(),
            "git ls-files failed: {}",
            git_fail_message(&output)
        );
        Ok(output
            .stdout
            .split(|byte| *byte == 0)
            .filter(|entry| !entry.is_empty())
            .map(|entry| PathBuf::from(String::from_utf8_lossy(entry).into_owned()))
            .collect())
    };
    let wanted = list(&format!("--exclude-from={}", include.to_string_lossy()))?;
    if wanted.is_empty() {
        return Ok(WorktreeIncludes::default());
    }
    let ignored: std::collections::HashSet<PathBuf> =
        list("--exclude-standard")?.into_iter().collect();
    let mut files: Vec<PathBuf> = wanted
        .into_iter()
        .filter(|relative| ignored.contains(relative))
        .collect();
    files.sort();
    let target_host = host.host_for_project(target)?;
    let mut result = WorktreeIncludes::default();
    let mut total = 0u64;
    for relative in files {
        let source = main.join(&relative);
        let destination = target.join(&relative);
        if target_host.metadata(&destination).is_ok() {
            result.already_there += 1;
            continue;
        }
        let size = host.metadata(&source).map(|metadata| metadata.len)?;
        if result.copied.len() >= max_files || total + size > max_bytes {
            result.over_limit += 1;
            continue;
        }
        let content = host
            .read_file(&source)
            .with_context(|| format!("can't read: {}", source.display()))?;
        target_host
            .write_file(
                &destination,
                &content.bytes,
                host::WriteCondition::NotExists,
            )
            .with_context(|| format!("can't write: {}", destination.display()))?;
        total += size;
        result.copied.push(relative);
    }
    Ok(result)
}

/// Result of placing links for `task_shared`.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct SharedFolders {
    /// Folders linked (relative paths from the root).
    pub linked: Vec<String>,
    /// Folders not linked and why (absent from target, not gitignored there, already in Task, or no parent).
    pub skipped: Vec<(String, &'static str)>,
}

/// Header for the line added to `info/exclude` (don't write the same header twice).
const SHARED_EXCLUDE_HEADER: &str =
    "# mycoder: link to a folder placed in a Task by task_shared (git sees it as a file, so ignore it here)";

/// Place `task_shared` folders ([`repository_task_shared_on`]) in a new worktree `target` as links to the same folders
/// in the integration target `main` (O20, A05; Orca's `sharedDirectories`). Contents match the target, so
/// running `npm install` inside the Task also changes the target's.
///
/// Only place folders that exist in the target **and are gitignored there** (tracked folders arrive via checkout).
/// Don't place things already in the Task or lacking a parent folder (outside sparse). No overwrites.
///
/// git sees a link as a file, not a folder, so a `node_modules/` pattern won't ignore it and
/// it would be committed by `git add -A`. For links git doesn't ignore, add `/<folder>` to the shared `info/exclude`
/// to ignore them. Links that still aren't ignored (e.g., `.gitignore`'s `!` wins) are removed and
/// treated as an error = don't leave links git doesn't ignore. Even if some links couldn't be placed, finish checking
/// the placed ones before returning an error. Recheck links placed in a previous run (before a retry), too
/// (if they can't be ignored, just notify — don't delete them).
///
/// Commands and links inside the Task use a host that reopened the Task; `info/exclude` (inside the target's `.git`)
/// uses the target's host (an SSH host can't have a cwd or write target outside the opened project).
pub fn link_shared_folders_on(
    host: &dyn Host,
    main: &Path,
    target: &Path,
) -> Result<SharedFolders> {
    let entries = repository_task_shared_on(host, main);
    let mut result = SharedFolders::default();
    if entries.is_empty() {
        return Ok(result);
    }
    let target_host = host.host_for_project(target)?;
    let target_host = target_host.as_ref();
    let mut failures = Vec::new();
    let mut earlier = Vec::new();
    for entry in entries {
        let source = main.join(&entry);
        let destination = target.join(&entry);
        if !host.metadata(&source).is_ok_and(|metadata| metadata.is_dir) {
            result
                .skipped
                .push((entry, "no folder in the integration target"));
            continue;
        }
        match git_ignores_on(host, main, &entry) {
            Ok(true) => {}
            Ok(false) => {
                result.skipped.push((
                    entry,
                    "not gitignored in the target (tracked things arrive via checkout)",
                ));
                continue;
            }
            Err(error) => {
                eprintln!("task_shared: {entry}: {error:#}");
                result.skipped.push((
                    entry,
                    "can't tell whether git ignores it (e.g., inside a submodule)",
                ));
                continue;
            }
        }
        // Check existence without following the link (an SSH host's metadata follows links and reports a link pointing outside the Task
        // as "missing" = a retry would try to place it again).
        if let Some(existing) = entry_without_following(target_host, &destination) {
            if existing.is_symlink {
                earlier.push(entry.clone());
            }
            result.skipped.push((entry, "already in the Task"));
            continue;
        }
        let has_parent = destination.parent().is_some_and(|parent| {
            target_host
                .metadata(parent)
                .is_ok_and(|metadata| metadata.is_dir)
        });
        if !has_parent {
            result
                .skipped
                .push((entry, "no parent folder in the Task (outside task_sparse)"));
            continue;
        }
        match create_folder_link_on(target_host, &source, &destination) {
            Ok(()) => result.linked.push(entry),
            Err(error) => failures.push(format!("{error:#}")),
        }
    }
    let seen_by_git = |entry: &String| !git_ignores_on(target_host, target, entry).unwrap_or(false);
    let unignored: Vec<String> = result
        .linked
        .iter()
        .chain(&earlier)
        .filter(|entry| seen_by_git(entry))
        .cloned()
        .collect();
    if !unignored.is_empty() {
        let excluded = exclude_locally_on(host, main, &unignored);
        let reason = match &excluded {
            Err(error) => format!("can't write info/exclude: {error:#}"),
            Ok(()) => "not ignored (e.g., `.gitignore`'s `!` wins)".to_string(),
        };
        let (placed_now, from_before): (Vec<String>, Vec<String>) = unignored
            .into_iter()
            .filter(|entry| excluded.is_err() || seen_by_git(entry))
            .partition(|entry| result.linked.contains(entry));
        for entry in &placed_now {
            if let Err(error) = remove_folder_link_on(target_host, &target.join(entry)) {
                failures.push(format!("{error:#}"));
            }
        }
        result.linked.retain(|entry| !placed_now.contains(entry));
        if !placed_now.is_empty() {
            failures.push(format!(
                "task_shared: didn't place links because git doesn't ignore them (to avoid committing): {} ({reason})",
                placed_now.join(", ")
            ));
        }
        if !from_before.is_empty() {
            failures.push(format!(
                "task_shared: git doesn't ignore links placed earlier. To avoid committing them, delete them or add to .gitignore: {} ({reason})",
                from_before.join(", ")
            ));
        }
    }
    if failures.is_empty() {
        Ok(result)
    } else {
        Err(anyhow::anyhow!(failures.join("\n")))
    }
}

/// Find `path`'s entry in its parent's listing without following links (`None` if absent).
fn entry_without_following(host: &dyn Host, path: &Path) -> Option<host::HostEntry> {
    let name = path.file_name()?.to_string_lossy();
    host.read_dir(path.parent()?)
        .ok()?
        .into_iter()
        .find(|entry| entry.name == name)
}

/// Whether git in `dir` ignores `entry` (a path relative to `dir`) (`git check-ignore`).
fn git_ignores_on(host: &dyn Host, dir: &Path, entry: &str) -> Result<bool> {
    let output = run_git(host, dir, ["check-ignore", "-q", "--", entry])?;
    match output.status_code {
        Some(0) => Ok(true),
        Some(1) => Ok(false),
        _ => anyhow::bail!("git check-ignore failed: {}", git_fail_message(&output)),
    }
}

/// Add `/<entry>` to the integration target `main`'s shared `info/exclude` (same file from linked worktrees)
/// (only missing lines, header once). A local-only ignore that isn't committed (`.gitignore` is unchanged).
/// Written on `main`'s host (`info/exclude` lives in the target's `.git`).
fn exclude_locally_on(host: &dyn Host, main: &Path, entries: &[String]) -> Result<()> {
    // `--path-format` requires git 2.31; older git returns a relative `.git`, so resolve from `main`.
    let absolute = run_git(
        host,
        main,
        ["rev-parse", "--path-format=absolute", "--git-common-dir"],
    )?;
    let output = if absolute.success() {
        absolute
    } else {
        run_git(host, main, ["rev-parse", "--git-common-dir"])?
    };
    anyhow::ensure!(
        output.success(),
        "git rev-parse failed: {}",
        git_fail_message(&output)
    );
    let common = PathBuf::from(String::from_utf8_lossy(&output.stdout).trim());
    let common = if common.is_absolute() {
        common
    } else {
        main.join(common)
    };
    let exclude = common.join("info").join("exclude");
    let existing = if host.metadata(&exclude).is_ok() {
        Some(host.read_file(&exclude)?)
    } else {
        None
    };
    let mut text = existing
        .as_ref()
        .map(|content| String::from_utf8_lossy(&content.bytes).into_owned())
        .unwrap_or_default();
    let present: std::collections::HashSet<String> =
        text.lines().map(|line| line.trim().to_string()).collect();
    let missing: Vec<String> = entries
        .iter()
        .map(|entry| format!("/{entry}"))
        .filter(|line| !present.contains(line))
        .collect();
    if missing.is_empty() {
        return Ok(());
    }
    if !text.is_empty() && !text.ends_with('\n') {
        text.push('\n');
    }
    if !present.contains(SHARED_EXCLUDE_HEADER) {
        text.push_str(SHARED_EXCLUDE_HEADER);
        text.push('\n');
    }
    for line in missing {
        text.push_str(&line);
        text.push('\n');
    }
    let condition = match existing {
        Some(content) => host::WriteCondition::Matches(content.revision),
        None => host::WriteCondition::NotExists,
    };
    host.write_file(&exclude, text.as_bytes(), condition)?;
    Ok(())
}

/// Place a symlink at `destination` pointing to `source` (a folder)
/// (requires Developer Mode or admin privileges; if unavailable, return an error).
fn create_folder_link_on(host: &dyn Host, source: &Path, destination: &Path) -> Result<()> {
    let _ = host;
    symlink_folder(source, destination)
        .with_context(|| format!("can't place the link: {}", destination.display()))
}

fn symlink_folder(source: &Path, destination: &Path) -> std::io::Result<()> {
    std::os::unix::fs::symlink(source, destination)
}

/// Remove a link placed by [`create_folder_link_on`] (link only; never touch the target's contents).
fn remove_folder_link_on(host: &dyn Host, link: &Path) -> Result<()> {
    let _ = host;
    std::fs::remove_file(link).with_context(|| format!("can't remove the link: {}", link.display()))
}

/// Make a freshly created Task worktree usable: `task_shared` links → `.worktreeinclude` copies →
/// setup script (the script can assume links and copied files; `run_setup = false` skips it).
/// Even if linking or copying fails, still run setup and return all failures together (recorded as failed in the ledger). Files skipped
/// due to limits and links not placed aren't failures (they go to stderr). Retrying a failed setup calls the same function (existing
/// things aren't copied or re-placed).
pub fn prepare_task_worktree_on(
    host: &dyn Host,
    main: &Path,
    target: &Path,
    branch: &str,
    run_setup: bool,
) -> Result<()> {
    // Place links first (so `.worktreeinclude` doesn't copy files into the link one by one).
    let shared = link_shared_folders_on(host, main, target);
    if let Ok(shared) = &shared {
        for (entry, reason) in &shared.skipped {
            eprintln!(
                "task_shared: didn't place {entry} ({reason}): {}",
                target.display()
            );
        }
    }
    let includes = copy_worktree_includes_on(host, main, target);
    if let Ok(includes) = &includes {
        if includes.over_limit > 0 {
            eprintln!(
                ".worktreeinclude: skipped {} files over the limit ({WORKTREE_INCLUDE_MAX_FILES} files, {} MiB): {}",
                WORKTREE_INCLUDE_MAX_BYTES / (1024 * 1024),
                includes.over_limit,
                target.display()
            );
        }
    }
    let setup = if run_setup {
        run_task_setup_on(host, main, target, branch)
    } else {
        Ok(())
    };
    let failures: Vec<String> = [
        shared.err().map(|error| format!("{error:#}")),
        includes
            .err()
            .map(|error| format!("couldn't bring in .worktreeinclude files: {error:#}")),
        setup.err().map(|error| format!("{error:#}")),
    ]
    .into_iter()
    .flatten()
    .collect();
    if failures.is_empty() {
        Ok(())
    } else {
        Err(anyhow::anyhow!(failures.join("\n")))
    }
}

/// Run the setup script (§6.2) once with the new worktree as cwd. Do nothing if it's missing. Uses a host that reopened the new worktree
/// (an SSH host can't use a cwd outside the opened project).
pub fn run_task_setup_on(host: &dyn Host, main: &Path, target: &Path, branch: &str) -> Result<()> {
    let script = worktree_setup_script(main);
    if host.metadata(&script).is_err() {
        return Ok(());
    }
    let target_host = host.host_for_project(target)?;
    anyhow::ensure!(
        target_host.has_posix_shell(),
        "worktree-setup.sh requires a POSIX shell"
    );
    let spec = host::CommandSpec::new("sh", target)
        .args([script.to_string_lossy().into_owned()])
        .envs([
            ("MYCODER_MAIN_ROOT", main.to_string_lossy().into_owned()),
            ("MYCODER_TASK_ROOT", target.to_string_lossy().into_owned()),
            ("MYCODER_TASK_BRANCH", branch.to_string()),
        ]);
    let output = target_host.run_command(&spec)?;
    anyhow::ensure!(
        output.success(),
        "setup script failed: {}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(())
}
