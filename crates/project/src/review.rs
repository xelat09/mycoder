//! Structured diff for change review (GPUI independent and testable).
//!
//! To “review worktree changes on one screen”, use the comparison criteria (Task base / HEAD / Branch
//! Branch point/any commit) to **Working tree**, file → hunk → line (type, old line number,
//! Structure into new line number/body). Tracked changes are analyzed by analyzing the unified diff of `git diff <base>`,
//! Add all lines of untracked files. Drawing, folding, and annotations are held by the `review_view` crate.
//! (This crate knows no UI).
//!
//! All git calls should be [`crate::run_git`] or its undoable version [`crate::run_git_cancellable`]
//! Pass (untrusted repo protection remains in effect).
//! Output format is `--src-prefix` / `--dst-prefix` / `--no-ext-diff` / `--no-textconv` /
//! Fixed with `core.quotepath=false` and is not affected by the user's gitconfig (mnemonicPrefix, external diff, etc.).
//!
//! Reading can be canceled ([`ReviewCancel`], R02). When the UI changes standards, rereads, or closes the screen
//! When set, background processing stops at the delimiter (for each git call/file) and does not read the rest.

use crate::{git_repo_root_on, run_git, run_git_cancellable};
use host::Host;
use std::collections::HashMap;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

/// Number of context lines to place before and after hunk (same as `git diff -U3`).
pub const CONTEXT_LINES: u32 = 3;
/// If the number of changed lines (additions + deletions) in one file exceeds this, mark it as "too large" without exposing the contents.
pub const MAX_FILE_CHANGED_LINES: usize = 5_000;
/// Upper limit for modified lines for the entire review. Files that exceed the limit are treated as "too large" (they can only be opened).
pub const MAX_TOTAL_CHANGED_LINES: usize = 60_000;
/// Upper limit for reading full text (for highlighting/unfolding) and untracked files.
pub const MAX_TEXT_BYTES: usize = 1024 * 1024;
/// Upper limit for reading the contents of untracked files (if exceeded, just list them as "too large").
pub const MAX_UNTRACKED_FILES: usize = 1_000;
/// If the sum of the body of the lines in one file's differences exceeds this, discard the contents and mark it as "too large" (R02).
/// The upper limit on the number of lines alone cannot stop changing a single line in a file (such as compressed JS) where each line is several MB.
pub const MAX_FILE_PATCH_BYTES: usize = 512 * 1024;
/// Upper limit for the body of the difference line that can be had in the entire review (tracked + untracked/R02). Files that exceed the limit are "too large."
pub const MAX_TOTAL_PATCH_BYTES: usize = 16 * 1024 * 1024;
/// Before taking the patch, remove files whose contents are larger than this on the old or new side (R02/git output
/// Stop before reading the whole thing. Even if you exit here, it will not have any contents ([`MAX_FILE_PATCH_BYTES`]).
pub const MAX_DIFF_FILE_BYTES: u64 = 4 * 1024 * 1024;
/// Upper limit (R02) to have full text (for highlighting/folding) in the entire review. Files exceeding
/// No color and no folding (difference lines are visible as is).
pub const MAX_TOTAL_TEXT_BYTES: usize = 24 * 1024 * 1024;

/// Cancel reading (R02). Created for each load, the UI changes the standard, reloads, or changes the screen.
/// Stands up when closed. Background processing is separated (for each git call, for each untracked file, for the entire text)
/// Stop looking at each result — not only throw away the results, but also don't git, read, or parse the rest.
/// Stop the local git even while it is running ([`host::Host::run_command_cancellable`]).
#[derive(Debug, Clone, Default)]
pub struct ReviewCancel(Arc<AtomicBool>);

impl ReviewCancel {
    pub fn new() -> Self {
        Self::default()
    }

    /// Cancel (can be called as many times as you like).
    pub fn cancel(&self) {
        self.0.store(true, Ordering::Release);
    }

    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::Acquire)
    }

    /// Separator: [`ReviewError::Cancelled`] if canceled.
    fn checkpoint(&self) -> Result<(), ReviewError> {
        if self.is_cancelled() {
            Err(ReviewError::Cancelled)
        } else {
            Ok(())
        }
    }
}

/// Criteria for comparison (before resolution). UI chooses and [`resolve_review_base_on`] resolves to commit.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum ReviewBase {
    /// HEAD. See only uncommitted changes (staged + unstaged + untracked).
    Head,
    /// Any commit (oid, shortened sha, `HEAD~3`, etc. that can be resolved as rev). This is also the base of Task.
    Commit(String),
    /// Branch. View changes from branch and HEAD **merge-base** (same view as PR).
    Branch(String),
}

/// Type of per-file change. The displayed symbol is [`FileChangeKind::letter`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileChangeKind {
    Added,
    Modified,
    Deleted,
    Renamed,
    /// Not tracked (new file not `git add`). Treat all lines as appends.
    Untracked,
}

impl FileChangeKind {
    /// Same single character as in the source control panel (A / M / D / R / U).
    pub fn letter(self) -> &'static str {
        match self {
            Self::Added => "A",
            Self::Modified => "M",
            Self::Deleted => "D",
            Self::Renamed => "R",
            Self::Untracked => "U",
        }
    }
}

/// Type of one line in the diff.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiffLineKind {
    Context,
    Added,
    Removed,
}

/// One line of diff. Line numbers start at 1. Added lines do not have numbers on the old side, and deleted lines do not have numbers on the new side.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffLine {
    pub kind: DiffLineKind,
    pub old_line: Option<u32>,
    pub new_line: Option<u32>,
    /// The main text excluding the symbols at the beginning of the line (`+` / `-` / ` `) and the newline at the end of the line (including CR).
    pub text: String,
    /// `\ No newline at end of file` was added after this line (there is no line break at the end of the file).
    pub no_newline: bool,
}

/// 1 hunk (`@@ -a,b +c,d @@ heading` and its line).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReviewHunk {
    pub old_start: u32,
    pub old_count: u32,
    pub new_start: u32,
    pub new_count: u32,
    /// The heading after `@@ … @@` (such as the function name picked up by git). If there is none, it is empty.
    pub section: String,
    pub lines: Vec<DiffLine>,
}

impl ReviewHunk {
    /// Row to cover with old side (1 start, half open). A hunk with a count of 0 is an empty range "immediately after start".
    pub fn old_span(&self) -> Range<u32> {
        line_span(self.old_start, self.old_count)
    }

    /// Row to cover with new side (1 start, half open). A hunk with a count of 0 is an empty range "immediately after start".
    pub fn new_span(&self) -> Range<u32> {
        line_span(self.new_start, self.new_count)
    }
}

/// Hunk heading `start,count` to a half-open line range starting at 1. git when the number of records is 0
/// Write the "previous line" to start (`@@ -5,0 +6,2 @@` = insert after the old 5th line).
fn line_span(start: u32, count: u32) -> Range<u32> {
    if count == 0 {
        start + 1..start + 1
    } else {
        start..start + count
    }
}

/// 1 file difference.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileDiff {
    /// Path relative to the repository root (`/` delimited/changed name).
    pub path: String,
    /// Rename source (only when renaming).
    pub old_path: Option<String>,
    pub kind: FileChangeKind,
    /// Binary (contents not exposed).
    pub binary: bool,
    /// Too big (don't take out the contents, just open it).
    pub too_large: bool,
    /// Involves changing permissions (execution bit, etc.). If there are no changes to the contents, this is the only difference.
    pub mode_changed: bool,
    pub additions: usize,
    pub deletions: usize,
    pub hunks: Vec<ReviewHunk>,
}

impl FileDiff {
    fn new(path: String) -> Self {
        Self {
            path,
            old_path: None,
            kind: FileChangeKind::Modified,
            binary: false,
            too_large: false,
            mode_changed: false,
            additions: 0,
            deletions: 0,
            hunks: Vec::new(),
        }
    }

    /// Path on the comparison source (old side). If the name is changed, the source of the name change.
    pub fn base_path(&self) -> &str {
        self.old_path.as_deref().unwrap_or(&self.path)
    }

    /// Recount the number of additions and deletions from the parsed line.
    fn recount(&mut self) {
        let lines = self.hunks.iter().flat_map(|hunk| hunk.lines.iter());
        let (mut additions, mut deletions) = (0, 0);
        for line in lines {
            match line.kind {
                DiffLineKind::Added => additions += 1,
                DiffLineKind::Removed => deletions += 1,
                DiffLineKind::Context => {}
            }
        }
        self.additions = additions;
        self.deletions = deletions;
    }
}

/// A set of differences from the comparison base to the working tree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReviewDiff {
    /// Root of the repository (`repo_root.join(path)` when opening a file).
    pub repo_root: PathBuf,
    /// Resolved criteria (oid of commit; HEAD of repo with no commits is empty tree).
    pub base_oid: String,
    /// Path order.
    pub files: Vec<FileDiff>,
}

/// Reason why change review could not be created. The UI copies this to the i18n wording.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReviewError {
    /// It is not a git repository (even if there is no git).
    NotRepository,
    /// Comparison criteria (branch/commit) not found.
    UnknownBase(String),
    /// Git execution failed (stderr summary).
    Git(String),
    /// Canceled reading ([`ReviewCancel`], Results are not used).
    Cancelled,
}

impl std::fmt::Display for ReviewError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotRepository => write!(formatter, "git \u{30ea}\u{30dd}\u{30b8}\u{30c8}\u{30ea}\u{3067}\u{306f}\u{306a}\u{3044}"),
            Self::UnknownBase(rev) => write!(formatter, "\u{6bd4}\u{8f03}\u{306e}\u{57fa}\u{6e96}\u{304c}\u{898b}\u{3064}\u{304b}\u{3089}\u{306a}\u{3044}: {rev}"),
            Self::Git(message) => write!(formatter, "git \u{306b}\u{5931}\u{6557}: {message}"),
            Self::Cancelled => write!(formatter, "\u{8aad}\u{307f}\u{8fbc}\u{307f}\u{3092}\u{53d6}\u{308a}\u{6d88}\u{3057}\u{305f}"),
        }
    }
}

impl std::error::Error for ReviewError {}

/// 1 Full text of the old and new sides of the file (used for highlighting and unfolding). If you can't read it, `None`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FileTexts {
    pub old: Option<String>,
    pub new: Option<String>,
}

// ── Git read API (all via run_git) ──

/// Resolve rev to commit's oid (`git rev-parse --verify <rev>^{commit}`). If not, `None`.
/// Values starting with `-` are not resolved to avoid option injection.
pub fn git_resolve_commit_on(host: &dyn Host, dir: &Path, rev: &str) -> Option<String> {
    if rev.is_empty() || rev.starts_with('-') {
        return None;
    }
    let spec = format!("{rev}^{{commit}}");
    let output = run_git(
        host,
        dir,
        ["rev-parse", "--verify", "--quiet", spec.as_str()],
    )
    .ok()?;
    if !output.success() {
        return None;
    }
    let oid = String::from_utf8_lossy(&output.stdout).trim().to_string();
    (!oid.is_empty()).then_some(oid)
}

/// Branch point of two revs (`git merge-base a b`). Unrelated history/failure is `None`.
pub fn git_merge_base_on(host: &dyn Host, dir: &Path, left: &str, right: &str) -> Option<String> {
    if left.starts_with('-') || right.starts_with('-') {
        return None;
    }
    let output = run_git(host, dir, ["merge-base", left, right]).ok()?;
    if !output.success() {
        return None;
    }
    let oid = String::from_utf8_lossy(&output.stdout)
        .lines()
        .next()
        .unwrap_or_default()
        .trim()
        .to_string();
    (!oid.is_empty()).then_some(oid)
}

/// File contents of any rev (`git show <rev>:<path>` and `path` are relative to the repository root).
/// Files/failed/undone (`cancel`) that are not in that commit are `None`. textconv does not pass (raw byte string).
pub fn git_show_file_on(
    host: &dyn Host,
    repo_root: &Path,
    rev: &str,
    path: &str,
    cancel: &ReviewCancel,
) -> Option<Vec<u8>> {
    if rev.is_empty() || rev.starts_with('-') {
        return None;
    }
    let spec = format!("{rev}:{path}");
    let output = run_review_git(
        host,
        repo_root,
        [
            "--no-optional-locks",
            "show",
            "--no-textconv",
            spec.as_str(),
        ],
        cancel,
    )
    .ok()?;
    output.success().then_some(output.stdout)
}

/// Empty tree oid (criterion when "comparing to HEAD" in a repo with no commits).
/// Let git calculate according to the object format (sha1 / sha256) (do not write because `-w` is not added).
fn empty_tree_oid_on(host: &dyn Host, repo_root: &Path) -> Option<String> {
    let output = run_git(host, repo_root, ["hash-object", "-t", "tree", "--stdin"]).ok()?;
    if !output.success() {
        return None;
    }
    let oid = String::from_utf8_lossy(&output.stdout).trim().to_string();
    (!oid.is_empty()).then_some(oid)
}

/// Resolve the comparison criteria to the oid of the commit (or empty tree). Branch is the junction with HEAD.
pub fn resolve_review_base_on(
    host: &dyn Host,
    repo_root: &Path,
    base: &ReviewBase,
) -> Result<String, ReviewError> {
    match base {
        ReviewBase::Head => git_resolve_commit_on(host, repo_root, "HEAD")
            .or_else(|| empty_tree_oid_on(host, repo_root))
            .ok_or_else(|| {
                ReviewError::Git(
                    "HEAD \u{3092}\u{89e3}\u{6c7a}\u{3067}\u{304d}\u{306a}\u{3044}".to_string(),
                )
            }),
        ReviewBase::Commit(rev) => git_resolve_commit_on(host, repo_root, rev)
            .ok_or_else(|| ReviewError::UnknownBase(rev.clone())),
        ReviewBase::Branch(name) => {
            let tip = git_resolve_commit_on(host, repo_root, name)
                .ok_or_else(|| ReviewError::UnknownBase(name.clone()))?;
            Ok(git_merge_base_on(host, repo_root, &tip, "HEAD").unwrap_or(tip))
        }
    }
}

/// Common head for `git diff` (does not depend on gitconfig for output shape).
fn diff_args(ignore_whitespace: bool) -> Vec<String> {
    let mut args: Vec<String> = [
        "-c",
        "core.quotepath=false",
        "--no-optional-locks",
        "diff",
        "--no-color",
        "--no-ext-diff",
        "--no-textconv",
        "-M",
    ]
    .into_iter()
    .map(str::to_string)
    .collect();
    if ignore_whitespace {
        args.push("-w".to_string());
    }
    args
}

/// Load git (cancelable/[`run_git_cancellable`]). The caller should make sure that nothing is broken even if the call is stopped midway.
/// Add `--no-optional-locks`. If canceled [`ReviewError::Cancelled`], if unable to start
/// [`ReviewError::Git`].
fn run_review_git<I, S>(
    host: &dyn Host,
    dir: &Path,
    args: I,
    cancel: &ReviewCancel,
) -> Result<host::CommandOutput, ReviewError>
where
    I: IntoIterator<Item = S>,
    S: Into<String>,
{
    run_git_cancellable(host, dir, args, &cancel.0)
        .map_err(|error| ReviewError::Git(error.to_string()))?
        .ok_or(ReviewError::Cancelled)
}

fn git_failure(output: &host::CommandOutput) -> ReviewError {
    let stderr = String::from_utf8_lossy(&output.stderr);
    ReviewError::Git(
        stderr
            .lines()
            .next()
            .unwrap_or("git diff")
            .trim()
            .to_string(),
    )
}

/// Unified diff (`git diff <base> -- <pathspec>`) from base commit to working tree.
/// If `paths` is empty, the whole repository, `exclude` is a path that should not be included in the patch (too large/binary).
/// Stop git when `cancel` stands [`ReviewError::Cancelled`].
pub fn git_diff_patch_on(
    host: &dyn Host,
    repo_root: &Path,
    base_oid: &str,
    paths: &[String],
    exclude: &[String],
    ignore_whitespace: bool,
    cancel: &ReviewCancel,
) -> Result<String, ReviewError> {
    if base_oid.starts_with('-') {
        return Err(ReviewError::UnknownBase(base_oid.to_string()));
    }
    let mut args = diff_args(ignore_whitespace);
    args.push(format!("-U{CONTEXT_LINES}"));
    args.push("--src-prefix=a/".to_string());
    args.push("--dst-prefix=b/".to_string());
    args.push(base_oid.to_string());
    args.push("--".to_string());
    if paths.is_empty() {
        args.push(".".to_string());
    } else {
        args.extend(paths.iter().map(|path| format!(":(literal){path}")));
    }
    args.extend(
        exclude
            .iter()
            .map(|path| format!(":(exclude,literal){path}")),
    );
    let output = run_review_git(host, repo_root, args, cancel)?;
    if !output.success() {
        return Err(git_failure(&output));
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

/// Untracked file (`git ls-files --others --exclude-standard`, root relative). If git fails
/// Empty (even if only the tracked differences are output). If you cancel [`ReviewError::Cancelled`].
pub fn git_untracked_files_on(
    host: &dyn Host,
    repo_root: &Path,
    cancel: &ReviewCancel,
) -> Result<Vec<String>, ReviewError> {
    let output = run_review_git(
        host,
        repo_root,
        [
            "-c",
            "core.quotepath=false",
            "--no-optional-locks",
            "ls-files",
            "--others",
            "--exclude-standard",
            "-z",
        ],
        cancel,
    );
    let output = match output {
        Ok(output) if output.success() => output,
        Err(ReviewError::Cancelled) => return Err(ReviewError::Cancelled),
        Ok(_) | Err(_) => return Ok(Vec::new()),
    };
    Ok(String::from_utf8_lossy(&output.stdout)
        .split('\0')
        .filter(|path| !path.is_empty() && !path.ends_with('/'))
        .map(str::to_string)
        .collect())
}

/// 1 item for `--name-status -z`.
#[derive(Debug, Clone, PartialEq, Eq)]
struct NameStatus {
    kind: FileChangeKind,
    path: String,
    old_path: Option<String>,
}

/// Read `git diff --name-status -z` (`M\0path\0` / `R086\0old\0new\0`).
fn parse_name_status_z(text: &str) -> Vec<NameStatus> {
    let mut fields = text.split('\0').filter(|field| !field.is_empty());
    let mut entries = Vec::new();
    while let Some(status) = fields.next() {
        let letter = status.chars().next().unwrap_or('M');
        let two_paths = matches!(letter, 'R' | 'C');
        let Some(first) = fields.next() else { break };
        let (old_path, path) = if two_paths {
            let Some(second) = fields.next() else { break };
            (Some(first.to_string()), second.to_string())
        } else {
            (None, first.to_string())
        };
        let kind = match letter {
            'A' => FileChangeKind::Added,
            'D' => FileChangeKind::Deleted,
            'R' => FileChangeKind::Renamed,
            // Show C (copy), T (change type), and M as "change".
            _ => FileChangeKind::Modified,
        };
        // Since the copy source remains, the copy is not treated as the rename source.
        let old_path = old_path.filter(|_| letter == 'R');
        entries.push(NameStatus {
            kind,
            path,
            old_path,
        });
    }
    entries
}

/// Read `git diff --numstat -z`. Value = (add, delete)/binary is `None`. The key is the changed path.
fn parse_numstat_z(text: &str) -> HashMap<String, Option<(usize, usize)>> {
    let mut counts = HashMap::new();
    let mut fields = text.split('\0');
    while let Some(field) = fields.next() {
        if field.is_empty() {
            continue;
        }
        let mut columns = field.splitn(3, '\t');
        let (Some(added), Some(deleted), Some(path)) =
            (columns.next(), columns.next(), columns.next())
        else {
            continue;
        };
        let value = match (added.parse::<usize>(), deleted.parse::<usize>()) {
            (Ok(added), Ok(deleted)) => Some((added, deleted)),
            _ => None,
        };
        // Rename `A\tD\t\0old\0new\0` (pass field is empty, the following two fields are old and new).
        let path = if path.is_empty() {
            let _old = fields.next();
            match fields.next() {
                Some(new_path) => new_path.to_string(),
                None => break,
            }
        } else {
            path.to_string()
        };
        counts.insert(path, value);
    }
    counts
}

/// Return the structured difference from the reference `base` to the working tree (the entire repository including `dir`).
///
/// Add `git diff <base>` (staged / unstaged together) for tracked, all lines for untracked.
/// Files that are too large ([`MAX_FILE_CHANGED_LINES`] / [`MAX_TOTAL_CHANGED_LINES`]) and binaries are
/// Don't take the patch, just line it up with the `too_large` / `binary` marks. `ignore_whitespace` is `git diff -w`.
/// When `cancel` is set, stop at the delimiter and return [`ReviewError::Cancelled`] (do not read the rest).
pub fn review_diff_on(
    host: &dyn Host,
    dir: &Path,
    base: &ReviewBase,
    ignore_whitespace: bool,
    cancel: &ReviewCancel,
) -> Result<ReviewDiff, ReviewError> {
    review_diff_with_budgets_on(
        host,
        dir,
        base,
        ignore_whitespace,
        &ReviewBudgets::default(),
        cancel,
    )
}

/// Upper limit on content that a review can have (R02). Default is each constant. The test confirms that the upper limit works at a small value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReviewBudgets {
    /// Total changed rows (tracked + untracked).
    pub total_lines: usize,
    /// 1 The body of the file diff line.
    pub file_patch_bytes: usize,
    /// Total body of delta rows (tracked + untracked).
    pub total_patch_bytes: usize,
    /// Size of file contents to exclude before patching.
    pub diff_file_bytes: u64,
}

impl Default for ReviewBudgets {
    fn default() -> Self {
        Self {
            total_lines: MAX_TOTAL_CHANGED_LINES,
            file_patch_bytes: MAX_FILE_PATCH_BYTES,
            total_patch_bytes: MAX_TOTAL_PATCH_BYTES,
            diff_file_bytes: MAX_DIFF_FILE_BYTES,
        }
    }
}

/// Body of [`review_diff_on`] (you can pass the upper limit).
pub fn review_diff_with_budgets_on(
    host: &dyn Host,
    dir: &Path,
    base: &ReviewBase,
    ignore_whitespace: bool,
    budgets: &ReviewBudgets,
    cancel: &ReviewCancel,
) -> Result<ReviewDiff, ReviewError> {
    // Don't hit git if it was canceled before starting. From then on, watch it every time you call git (R02).
    cancel.checkpoint()?;
    let repo_root = git_repo_root_on(host, dir).ok_or(ReviewError::NotRepository)?;
    cancel.checkpoint()?;
    let base_oid = resolve_review_base_on(host, &repo_root, base)?;
    let listing = |extra: &str| -> Result<String, ReviewError> {
        let mut args = diff_args(ignore_whitespace);
        args.push(extra.to_string());
        args.push("-z".to_string());
        args.push(base_oid.clone());
        args.push("--".to_string());
        let output = run_review_git(host, &repo_root, args, cancel)?;
        if !output.success() {
            return Err(git_failure(&output));
        }
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    };
    let statuses = parse_name_status_z(&listing("--name-status")?);
    let counts = parse_numstat_z(&listing("--numstat")?);

    // Decide what to put in the patch (stack in pass order, anything that exceeds the limit is "too big").
    let mut statuses = statuses;
    statuses.sort_by(|left, right| tree_order(&left.path, &right.path));
    let mut files = Vec::new();
    let mut exclude = Vec::new();
    let mut budget = budgets.total_lines;
    for status in &statuses {
        let mut file = FileDiff::new(status.path.clone());
        file.kind = status.kind;
        file.old_path = status.old_path.clone();
        match counts.get(&status.path).copied().flatten() {
            Some((additions, deletions)) => {
                file.additions = additions;
                file.deletions = deletions;
                let changed = additions + deletions;
                if changed > MAX_FILE_CHANGED_LINES || changed > budget {
                    file.too_large = true;
                } else {
                    budget -= changed;
                }
            }
            // numstat `-\t-` = binary;
            None if counts.contains_key(&status.path) => file.binary = true,
            None => {}
        }
        if file.too_large || file.binary {
            exclude.push(file.path.clone());
            exclude.extend(file.old_path.clone());
        }
        files.push(file);
    }

    // Remove files that are too large before taking the patch (R02). On the old side, `git ls-tree -l` once,
    // The new side is the size of the working tree. If you can't read either, you can pass it by (it will stop at the budget after you get it).
    let sized: Vec<&FileDiff> = files
        .iter()
        .filter(|file| !file.too_large && !file.binary)
        .collect();
    if !sized.is_empty() {
        let old_paths: Vec<String> = sized
            .iter()
            .filter(|file| file.kind != FileChangeKind::Added)
            .map(|file| file.base_path().to_string())
            .collect();
        let old_sizes = git_blob_sizes_on(host, &repo_root, &base_oid, &old_paths, cancel)?;
        let mut oversized = Vec::new();
        for file in &sized {
            // Check the size of the work tree one by one (one round trip at the SSH destination). If you cancel it, you won't see the rest.
            cancel.checkpoint()?;
            let old = old_sizes.get(file.base_path()).copied().unwrap_or(0);
            let new = if file.kind == FileChangeKind::Deleted {
                0
            } else {
                host.metadata(&repo_root.join(&file.path))
                    .map_or(0, |metadata| metadata.len)
            };
            if old.max(new) > budgets.diff_file_bytes {
                oversized.push(file.path.clone());
            }
        }
        for file in files
            .iter_mut()
            .filter(|file| oversized.contains(&file.path))
        {
            file.too_large = true;
            exclude.push(file.path.clone());
            exclude.extend(file.old_path.clone());
        }
    }

    let mut byte_budget = budgets.total_patch_bytes;
    if files.iter().any(|file| !file.too_large && !file.binary) {
        let patch = git_diff_patch_on(
            host,
            &repo_root,
            &base_oid,
            &[],
            &exclude,
            ignore_whitespace,
            cancel,
        )?;
        // Do not analyze large patches of canceled reads.
        cancel.checkpoint()?;
        let mut parsed: HashMap<String, FileDiff> = parse_unified_diff(&patch)
            .into_iter()
            .map(|file| (file.path.clone(), file))
            .collect();
        for file in files
            .iter_mut()
            .filter(|file| !file.too_large && !file.binary)
        {
            if let Some(parsed) = parsed.remove(&file.path) {
                file.hunks = parsed.hunks;
                file.binary = parsed.binary;
                file.mode_changed = parsed.mode_changed;
                file.recount();
            }
        }
        // Let go of the entire patch string here. The only contents you have are the budget (R02).
        drop(patch);
        apply_patch_byte_budget(&mut files, budgets.file_patch_bytes, &mut byte_budget);
    }
    if ignore_whitespace {
        // Delete files with only blank spaces using `-w` (toggle to hide them).
        files.retain(|file| {
            !(file.kind == FileChangeKind::Modified
                && file.hunks.is_empty()
                && !file.binary
                && !file.too_large
                && !file.mode_changed)
        });
    }

    // Untracked files that are simply listed (without reading the contents): exceed the upper limit, are too large, or cannot be read.
    let listed_only = |path: String| {
        let mut file = FileDiff::new(path);
        file.kind = FileChangeKind::Untracked;
        file.too_large = true;
        file
    };
    // Even if it is not tracked, read it within the budget of the remaining tracked rows and bytes (R02/previously, the overall budget was not reduced,
    // I was able to read up to 1MB x 1,000 items). Just line up the items that exceed your budget.
    let mut line_budget = budget;
    cancel.checkpoint()?;
    let untracked = git_untracked_files_on(host, &repo_root, cancel)?;
    for (index, path) in untracked.into_iter().enumerate() {
        // Read untracked items one by one (up to 1,000 items). If you cancel it, you won't read the rest.
        cancel.checkpoint()?;
        let absolute = repo_root.join(&path);
        let size = host.metadata(&absolute).map_or(0, |metadata| metadata.len);
        let oversized = index >= MAX_UNTRACKED_FILES
            || size > MAX_TEXT_BYTES as u64
            || size > byte_budget as u64;
        let file = if oversized {
            listed_only(path)
        } else {
            match host.read_file(&absolute) {
                Ok(content) => {
                    let file = untracked_file_diff(&path, &content.bytes);
                    let bytes = patch_bytes(&file);
                    if file.additions > line_budget || bytes > byte_budget {
                        listed_only(path)
                    } else {
                        line_budget -= file.additions;
                        byte_budget -= bytes;
                        file
                    }
                }
                Err(_) => listed_only(path),
            }
        };
        files.push(file);
    }
    files.sort_by(|left, right| tree_order(&left.path, &right.path));
    Ok(ReviewDiff {
        repo_root,
        base_oid,
        files,
    })
}

/// Total body of the difference row (in bytes). Approximate amount of content included in a review (R02).
pub fn patch_bytes(file: &FileDiff) -> usize {
    file.hunks
        .iter()
        .flat_map(|hunk| hunk.lines.iter())
        .map(|line| line.text.len())
        .sum()
}

/// Multiply the analyzed difference by the upper limit of bytes for one file (`per_file`) and the whole (`remaining`) (R02.
/// stack in path order). If the file exceeds the limit, its contents will be discarded and marked as ``too large'' (just open it). The number of additions and deletions is
/// Leave it as it was when analyzed.
pub fn apply_patch_byte_budget(files: &mut [FileDiff], per_file: usize, remaining: &mut usize) {
    for file in files.iter_mut().filter(|file| !file.hunks.is_empty()) {
        let bytes = patch_bytes(file);
        if bytes > per_file || bytes > *remaining {
            file.hunks = Vec::new();
            file.too_large = true;
        } else {
            *remaining -= bytes;
        }
    }
}

/// File size in standard tree (pre-check `git ls-tree -l -z <base> -- <paths>`/R02).
/// Anything that cannot be read is not entered (the caller considers it to be 0). If you cancel [`ReviewError::Cancelled`].
fn git_blob_sizes_on(
    host: &dyn Host,
    repo_root: &Path,
    base_oid: &str,
    paths: &[String],
    cancel: &ReviewCancel,
) -> Result<HashMap<String, u64>, ReviewError> {
    let mut sizes = HashMap::new();
    if paths.is_empty() || base_oid.is_empty() || base_oid.starts_with('-') {
        return Ok(sizes);
    }
    let mut args: Vec<String> = [
        "-c",
        "core.quotepath=false",
        "--no-optional-locks",
        "ls-tree",
        "-l",
        "-z",
        base_oid,
        "--",
    ]
    .into_iter()
    .map(str::to_string)
    .collect();
    args.extend(paths.iter().cloned());
    let output = match run_review_git(host, repo_root, args, cancel) {
        Ok(output) if output.success() => output,
        Err(ReviewError::Cancelled) => return Err(ReviewError::Cancelled),
        Ok(_) | Err(_) => return Ok(sizes),
    };
    // `<mode> SP <type> SP <oid> SP+ <size> TAB <path>` (size is right-aligned with spaces; tree is `-`).
    for entry in String::from_utf8_lossy(&output.stdout).split('\0') {
        let Some((meta, path)) = entry.split_once('\t') else {
            continue;
        };
        if let Some(size) = meta
            .split_whitespace()
            .nth(3)
            .and_then(|size| size.parse::<u64>().ok())
        {
            sizes.insert(path.to_string(), size);
        }
    }
    Ok(sizes)
}

/// Same arrangement as the file tree (directories first in each hierarchy, sorted by name). Align the vertical alignment and tree of reviews.
pub fn tree_order(left: &str, right: &str) -> std::cmp::Ordering {
    let mut left_parts = left.split('/').peekable();
    let mut right_parts = right.split('/').peekable();
    loop {
        match (left_parts.next(), right_parts.next()) {
            (Some(left_part), Some(right_part)) => {
                // If one side in this hierarchy is a directory (there is more), the directory comes first.
                let left_is_directory = left_parts.peek().is_some();
                let right_is_directory = right_parts.peek().is_some();
                if left_is_directory != right_is_directory {
                    return right_is_directory.cmp(&left_is_directory);
                }
                match left_part.cmp(right_part) {
                    std::cmp::Ordering::Equal => continue,
                    other => return other,
                }
            }
            (None, None) => return std::cmp::Ordering::Equal,
            (None, Some(_)) => return std::cmp::Ordering::Less,
            (Some(_), None) => return std::cmp::Ordering::Greater,
        }
    }
}

/// Same judgment as git (binary if NUL is in the first 8000 bytes).
fn looks_binary(bytes: &[u8]) -> bool {
    bytes.iter().take(8000).any(|byte| *byte == 0)
}

/// Split the text into lines. Do not include the trailing newline in the line, and return `true` if the last line does not end with a newline.
fn split_text_lines(text: &str) -> (Vec<&str>, bool) {
    if text.is_empty() {
        return (Vec::new(), false);
    }
    let missing_newline = !text.ends_with('\n');
    let body = text.strip_suffix('\n').unwrap_or(text);
    let lines = body
        .split('\n')
        .map(|line| line.strip_suffix('\r').unwrap_or(line))
        .collect();
    (lines, missing_newline)
}

/// Number of additional lines in untracked files. Same rules as [`untracked_file_diff`] (0 for binary/[`MAX_TEXT_BYTES`]),
/// Count lines without assembling them. Used to align Fleet's `+N −M` (heading toggle sidebar) with change review headings.
pub fn untracked_line_count(bytes: &[u8]) -> usize {
    if looks_binary(bytes) || bytes.len() > MAX_TEXT_BYTES {
        return 0;
    }
    let newlines = bytes.iter().filter(|byte| **byte == b'\n').count();
    newlines + usize::from(!bytes.is_empty() && !bytes.ends_with(b"\n"))
}

/// Make the untracked file a "add all lines" difference. Binary / Too large items are only marked.
pub fn untracked_file_diff(path: &str, bytes: &[u8]) -> FileDiff {
    let mut file = FileDiff::new(path.to_string());
    file.kind = FileChangeKind::Untracked;
    if looks_binary(bytes) {
        file.binary = true;
        return file;
    }
    if bytes.len() > MAX_TEXT_BYTES {
        file.too_large = true;
        return file;
    }
    let text = String::from_utf8_lossy(bytes);
    let (lines, missing_newline) = split_text_lines(&text);
    if lines.len() > MAX_FILE_CHANGED_LINES {
        file.too_large = true;
        file.additions = lines.len();
        return file;
    }
    if lines.is_empty() {
        return file;
    }
    let count = lines.len() as u32;
    let last = lines.len() - 1;
    let lines = lines
        .into_iter()
        .enumerate()
        .map(|(index, text)| DiffLine {
            kind: DiffLineKind::Added,
            old_line: None,
            new_line: Some(index as u32 + 1),
            text: text.to_string(),
            no_newline: missing_newline && index == last,
        })
        .collect();
    file.hunks.push(ReviewHunk {
        old_start: 0,
        old_count: 0,
        new_start: 1,
        new_count: count,
        section: String::new(),
        lines,
    });
    file.recount();
    file
}

/// Read the full text of the old and new sides (for highlighting and unfolding folds). Binary, Too large,
/// Anything that is not UTF-8 or exceeds [`MAX_TEXT_BYTES`] is `None`. If `cancel` is standing, don't read it.
/// (Stop if you are in the middle of `git show` on the old side) [`ReviewError::Cancelled`].
pub fn review_file_texts_on(
    host: &dyn Host,
    repo_root: &Path,
    base_oid: &str,
    file: &FileDiff,
    cancel: &ReviewCancel,
) -> Result<FileTexts, ReviewError> {
    cancel.checkpoint()?;
    if file.binary || file.too_large {
        return Ok(FileTexts::default());
    }
    // If the new side is too large, don't read both sides (if the old side is about the same size and has the entire text, it will eat up memory).
    let new_path = repo_root.join(&file.path);
    if file.kind != FileChangeKind::Deleted
        && host
            .metadata(&new_path)
            .is_ok_and(|metadata| metadata.len > MAX_TEXT_BYTES as u64)
    {
        return Ok(FileTexts::default());
    }
    let decode = |bytes: Vec<u8>| -> Option<String> {
        if bytes.len() > MAX_TEXT_BYTES || looks_binary(&bytes) {
            return None;
        }
        String::from_utf8(bytes).ok()
    };
    let old = match file.kind {
        FileChangeKind::Added | FileChangeKind::Untracked => None,
        _ => git_show_file_on(host, repo_root, base_oid, file.base_path(), cancel).and_then(decode),
    };
    // If canceled while reading the old side, don't read the new side.
    cancel.checkpoint()?;
    let new = match file.kind {
        FileChangeKind::Deleted => None,
        _ => host
            .read_file(&new_path)
            .ok()
            .and_then(|content| decode(content.bytes)),
    };
    Ok(FileTexts { old, new })
}

// ── Analysis of unified diff ──

/// The hunk being parsed, the number of the next line, and the number of remaining lines.
struct HunkCursor {
    hunk: ReviewHunk,
    old_next: u32,
    new_next: u32,
    old_left: u32,
    new_left: u32,
}

/// Structuring the unified diff of `git diff` (pure function). Rename/Binary/New/Delete/Change permissions/
/// Handle `\ No newline at end of file`/quoted path (`"a/q\"x"`).
pub fn parse_unified_diff(text: &str) -> Vec<FileDiff> {
    let mut files: Vec<FileDiff> = Vec::new();
    let mut current: Option<FileDiff> = None;
    let mut cursor: Option<HunkCursor> = None;

    let close_hunk = |file: &mut Option<FileDiff>, cursor: &mut Option<HunkCursor>| {
        if let (Some(file), Some(done)) = (file.as_mut(), cursor.take()) {
            file.hunks.push(done.hunk);
        }
    };

    for line in text.split('\n') {
        if let Some(rest) = line.strip_prefix("diff --git ") {
            close_hunk(&mut current, &mut cursor);
            if let Some(mut done) = current.take() {
                done.recount();
                files.push(done);
            }
            let (old_path, path) = parse_git_header_paths(rest);
            let mut file = FileDiff::new(path.clone());
            if old_path != path {
                file.old_path = Some(old_path);
            }
            current = Some(file);
            continue;
        }
        if current.is_none() {
            continue;
        }
        if let Some(active) = cursor.as_mut() {
            if line.starts_with('\\') {
                // `\ No newline at end of file` is attached to the previous line (also after the context line).
                if let Some(last) = active.hunk.lines.last_mut() {
                    last.no_newline = true;
                }
                continue;
            }
            if active.old_left > 0 || active.new_left > 0 {
                let (kind, body) = match line.chars().next() {
                    Some('+') => (DiffLineKind::Added, &line[1..]),
                    Some('-') => (DiffLineKind::Removed, &line[1..]),
                    Some(' ') => (DiffLineKind::Context, &line[1..]),
                    // Empty context lines become "" in a diff passed through an editor that removes trailing whitespace.
                    None => (DiffLineKind::Context, ""),
                    Some(_) => {
                        close_hunk(&mut current, &mut cursor);
                        continue;
                    }
                };
                let text = body.strip_suffix('\r').unwrap_or(body).to_string();
                let (old_line, new_line) = match kind {
                    DiffLineKind::Added => {
                        let number = active.new_next;
                        active.new_next += 1;
                        active.new_left = active.new_left.saturating_sub(1);
                        (None, Some(number))
                    }
                    DiffLineKind::Removed => {
                        let number = active.old_next;
                        active.old_next += 1;
                        active.old_left = active.old_left.saturating_sub(1);
                        (Some(number), None)
                    }
                    DiffLineKind::Context => {
                        let numbers = (active.old_next, active.new_next);
                        active.old_next += 1;
                        active.new_next += 1;
                        active.old_left = active.old_left.saturating_sub(1);
                        active.new_left = active.new_left.saturating_sub(1);
                        (Some(numbers.0), Some(numbers.1))
                    }
                };
                active.hunk.lines.push(DiffLine {
                    kind,
                    old_line,
                    new_line,
                    text,
                    no_newline: false,
                });
                continue;
            }
            close_hunk(&mut current, &mut cursor);
        }
        let Some(file) = current.as_mut() else {
            continue;
        };
        if line.starts_with("@@") {
            if let Some((old_start, old_count, new_start, new_count, section)) =
                parse_hunk_header(line)
            {
                cursor = Some(HunkCursor {
                    old_next: old_start.max(1),
                    new_next: new_start.max(1),
                    old_left: old_count,
                    new_left: new_count,
                    hunk: ReviewHunk {
                        old_start,
                        old_count,
                        new_start,
                        new_count,
                        section,
                        lines: Vec::new(),
                    },
                });
            }
        } else if line.starts_with("new file mode") {
            file.kind = FileChangeKind::Added;
        } else if line.starts_with("deleted file mode") {
            file.kind = FileChangeKind::Deleted;
        } else if let Some(from) = line.strip_prefix("rename from ") {
            file.old_path = Some(unquote_path(from));
            file.kind = FileChangeKind::Renamed;
        } else if let Some(to) = line.strip_prefix("rename to ") {
            file.path = unquote_path(to);
            file.kind = FileChangeKind::Renamed;
        } else if line.starts_with("old mode") || line.starts_with("new mode") {
            file.mode_changed = true;
        } else if line.starts_with("Binary files ") || line.starts_with("GIT binary patch") {
            file.binary = true;
        } else if let Some(old) = line.strip_prefix("--- ") {
            if let Some(path) = side_path(old, "a/") {
                if file.kind != FileChangeKind::Renamed && path != file.path {
                    file.old_path = Some(path);
                }
            }
        } else if let Some(new) = line.strip_prefix("+++ ") {
            if let Some(path) = side_path(new, "b/") {
                file.path = path;
            }
        }
    }
    close_hunk(&mut current, &mut cursor);
    if let Some(mut done) = current.take() {
        done.recount();
        files.push(done);
    }
    files
}

/// Read `@@ -a[,b] +c[,d] @@ heading`.
fn parse_hunk_header(line: &str) -> Option<(u32, u32, u32, u32, String)> {
    let rest = line.strip_prefix("@@ -")?;
    let (ranges, section) = rest.split_once(" @@")?;
    let (old, new) = ranges.split_once(" +")?;
    let parse_range = |range: &str| -> Option<(u32, u32)> {
        match range.split_once(',') {
            Some((start, count)) => Some((start.parse().ok()?, count.parse().ok()?)),
            None => Some((range.parse().ok()?, 1)),
        }
    };
    let (old_start, old_count) = parse_range(old)?;
    let (new_start, new_count) = parse_range(new)?;
    Some((
        old_start,
        old_count,
        new_start,
        new_count,
        section.trim().to_string(),
    ))
}

/// path part of `--- a/path` / `+++ b/path`. `/dev/null` is `None`. When git tries to use a path with spaces,
/// Remove the trailing tab and quotation marks (C style escape).
fn side_path(raw: &str, prefix: &str) -> Option<String> {
    let raw = raw.strip_suffix('\t').unwrap_or(raw);
    if raw == "/dev/null" {
        return None;
    }
    let path = unquote_path(raw);
    Some(
        path.strip_prefix(prefix)
            .map(str::to_string)
            .unwrap_or(path),
    )
}

/// (X, Y) of `diff --git a/X b/Y`. Those with quotation marks are lexical, and those without quotation marks are treated as "two same paths" and divided in the middle.
/// (Even if the path includes spaces, it will be uniquely divided unless renamed. If renamed, `rename from/to` will overwrite it.)
fn parse_git_header_paths(rest: &str) -> (String, String) {
    let rest = rest.trim_end_matches('\r');
    if rest.starts_with('"') {
        let (first, remainder) = take_quoted(rest);
        let second = remainder.trim_start();
        let second = if second.starts_with('"') {
            take_quoted(second).0
        } else {
            second.to_string()
        };
        return (strip_side(&first, "a/"), strip_side(&second, "b/"));
    }
    // If there are two same paths (`a/P b/P`), the middle is determined based on the length.
    if rest.len() >= 5 && (rest.len() - 5).is_multiple_of(2) {
        let half = (rest.len() - 5) / 2;
        if rest.is_char_boundary(2 + half) && rest.is_char_boundary(rest.len() - half) {
            let first = &rest[2..2 + half];
            let second = &rest[rest.len() - half..];
            if rest.starts_with("a/") && first == second && rest[2 + half..].starts_with(" b/") {
                return (first.to_string(), second.to_string());
            }
        }
    }
    match rest.split_once(" b/") {
        Some((first, second)) => (strip_side(first, "a/"), second.to_string()),
        None => (strip_side(rest, "a/"), strip_side(rest, "a/")),
    }
}

fn strip_side(path: &str, prefix: &str) -> String {
    path.strip_prefix(prefix).unwrap_or(path).to_string()
}

/// Remove the C-style escape from the first `"…"` and return the rest.
fn take_quoted(text: &str) -> (String, &str) {
    let bytes = text.as_bytes();
    let mut index = 1;
    let mut out: Vec<u8> = Vec::new();
    while index < bytes.len() {
        match bytes[index] {
            b'"' => {
                return (
                    String::from_utf8_lossy(&out).into_owned(),
                    &text[index + 1..],
                );
            }
            b'\\' if index + 1 < bytes.len() => {
                let next = bytes[index + 1];
                match next {
                    b'n' => out.push(b'\n'),
                    b't' => out.push(b'\t'),
                    b'r' => out.push(b'\r'),
                    b'"' => out.push(b'"'),
                    b'\\' => out.push(b'\\'),
                    b'a' => out.push(0x07),
                    b'b' => out.push(0x08),
                    b'f' => out.push(0x0c),
                    b'v' => out.push(0x0b),
                    // 3 octal digits, like `\346` (this is how git writes non-ASCII bytes).
                    b'0'..=b'7' => {
                        let digits: Vec<u8> = bytes[index + 1..]
                            .iter()
                            .take(3)
                            .take_while(|digit| (b'0'..=b'7').contains(digit))
                            .copied()
                            .collect();
                        let value = digits
                            .iter()
                            .fold(0u32, |value, digit| value * 8 + u32::from(digit - b'0'));
                        out.push(value as u8);
                        index += 1 + digits.len();
                        continue;
                    }
                    other => out.push(other),
                }
                index += 2;
                continue;
            }
            other => out.push(other),
        }
        index += 1;
    }
    (String::from_utf8_lossy(&out).into_owned(), "")
}

/// Remove quotes if they are included (leave them as they are without quotes).
fn unquote_path(raw: &str) -> String {
    let raw = raw.trim_end_matches(['\t', '\r']);
    if raw.starts_with('"') {
        take_quoted(raw).0
    } else {
        raw.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Create a patch from an array of lines (because `\` is a continuation line, the leading blank of the context line disappears).
    fn patch_text(lines: &[&str]) -> String {
        let mut text = lines.join("\n");
        text.push('\n');
        text
    }

    fn line(kind: DiffLineKind, old: Option<u32>, new: Option<u32>, text: &str) -> DiffLine {
        DiffLine {
            kind,
            old_line: old,
            new_line: new,
            text: text.to_string(),
            no_newline: false,
        }
    }

    #[test]
    fn parses_modified_file_with_line_numbers_and_section() {
        let patch = patch_text(&[
            "diff --git a/src/lib.rs b/src/lib.rs",
            "index 1111111..2222222 100644",
            "--- a/src/lib.rs",
            "+++ b/src/lib.rs",
            "@@ -10,4 +10,5 @@ fn main() {",
            " keep",
            "-old",
            "+new",
            "+added",
            " tail",
            " end",
        ]);
        let files = parse_unified_diff(&patch);
        assert_eq!(files.len(), 1);
        let file = &files[0];
        assert_eq!(file.path, "src/lib.rs");
        assert_eq!(file.old_path, None);
        assert_eq!(file.kind, FileChangeKind::Modified);
        assert_eq!((file.additions, file.deletions), (2, 1));
        let hunk = &file.hunks[0];
        assert_eq!(hunk.section, "fn main() {");
        assert_eq!(hunk.old_span(), 10..14);
        assert_eq!(hunk.new_span(), 10..15);
        assert_eq!(
            hunk.lines,
            vec![
                line(DiffLineKind::Context, Some(10), Some(10), "keep"),
                line(DiffLineKind::Removed, Some(11), None, "old"),
                line(DiffLineKind::Added, None, Some(11), "new"),
                line(DiffLineKind::Added, None, Some(12), "added"),
                line(DiffLineKind::Context, Some(12), Some(13), "tail"),
                line(DiffLineKind::Context, Some(13), Some(14), "end"),
            ]
        );
    }

    #[test]
    fn parses_rename_binary_new_deleted_mode_and_no_newline() {
        let patch = patch_text(&[
            "diff --git a/bin.dat b/bin.dat",
            "index 8352675..c5793f9 100644",
            "Binary files a/bin.dat and b/bin.dat differ",
            "diff --git a/empty.txt b/empty.txt",
            "new file mode 100644",
            "index 0000000..e69de29",
            "diff --git a/gone.txt b/gone.txt",
            "deleted file mode 100644",
            "index 286c5f5..0000000",
            "--- a/gone.txt",
            "+++ /dev/null",
            "@@ -1 +0,0 @@",
            "-gone",
            "diff --git a/keep.txt b/keep.txt",
            "index 4cb29ea..a9beb14 100644",
            "--- a/keep.txt",
            "+++ b/keep.txt",
            "@@ -1,3 +1,3 @@",
            " one",
            "-two",
            "-three",
            "+TWO",
            "+three",
            "\\ No newline at end of file",
            "diff --git a/mode.sh b/mode.sh",
            "old mode 100644",
            "new mode 100755",
            "diff --git a/moved.txt b/renamed.txt",
            "similarity index 71%",
            "rename from moved.txt",
            "rename to renamed.txt",
            "index 600d48a..2573efa 100644",
            "--- a/moved.txt",
            "+++ b/renamed.txt",
            "@@ -2,4 +2,4 @@ alpha",
            " beta",
            " gamma",
            " delta",
            "-epsilon",
            "+epsilon2",
        ]);
        let files = parse_unified_diff(&patch);
        let paths: Vec<&str> = files.iter().map(|file| file.path.as_str()).collect();
        assert_eq!(
            paths,
            vec![
                "bin.dat",
                "empty.txt",
                "gone.txt",
                "keep.txt",
                "mode.sh",
                "renamed.txt"
            ]
        );
        assert!(files[0].binary && files[0].hunks.is_empty());
        assert_eq!(files[1].kind, FileChangeKind::Added);
        assert!(files[1].hunks.is_empty());
        assert_eq!(files[2].kind, FileChangeKind::Deleted);
        assert_eq!(files[2].deletions, 1);
        assert_eq!(
            files[2].hunks[0].new_span(),
            1..1,
            "\u{524a}\u{9664}\u{3060}\u{3051}\u{306e} hunk \u{306f}\u{65b0}\u{5074}\u{304c}\u{7a7a}"
        );
        let keep = &files[3];
        let last = keep.hunks[0].lines.last().expect("Last line");
        assert_eq!(last.text, "three");
        assert!(
            last.no_newline,
            "`\\ No newline` is attached to the previous line"
        );
        assert_eq!(
            keep.hunks[0]
                .lines
                .iter()
                .filter(|line| line.no_newline)
                .count(),
            1
        );
        assert!(files[4].mode_changed && files[4].hunks.is_empty());
        let renamed = &files[5];
        assert_eq!(renamed.kind, FileChangeKind::Renamed);
        assert_eq!(renamed.old_path.as_deref(), Some("moved.txt"));
        assert_eq!(renamed.base_path(), "moved.txt");
        assert_eq!(renamed.hunks[0].lines[3].old_line, Some(5));
        assert_eq!(renamed.hunks[0].lines[4].new_line, Some(5));
    }

    #[test]
    fn parses_quoted_and_spaced_paths_and_crlf_lines() {
        let patch = patch_text(&[
            "diff --git \"a/q\\\"uote.txt\" \"b/q\\\"uote.txt\"",
            "new file mode 100644",
            "--- /dev/null",
            "+++ \"b/q\\\"uote.txt\"",
            "@@ -0,0 +1 @@",
            "+c\r",
            "diff --git a/sp ace.txt b/sp ace.txt",
            "new file mode 100644",
            "index 0000000..7898192",
            "--- /dev/null",
            "+++ b/sp ace.txt\t",
            "@@ -0,0 +1 @@",
            "+a",
            "diff --git \"a/\\346\\227\\245.txt\" \"b/\\346\\227\\245.txt\"",
            "new file mode 100644",
        ]);
        let files = parse_unified_diff(&patch);
        assert_eq!(files[0].path, "q\"uote.txt");
        assert_eq!(
            files[0].hunks[0].lines[0].text, "c",
            "CR is not left in the text"
        );
        assert_eq!(files[0].hunks[0].old_span(), 1..1);
        assert_eq!(
            files[1].path, "sp ace.txt",
            "\u{7a7a}\u{767d}\u{3092}\u{542b}\u{3080}\u{30d1}\u{30b9}\u{306e}\u{672b}\u{5c3e}\u{30bf}\u{30d6}\u{3092}\u{5916}\u{3059}"
        );
        assert_eq!(
            files[2].path, "\u{65e5}.txt",
            "Return octal escapes as UTF-8"
        );
    }

    #[test]
    fn files_follow_the_tree_order() {
        let mut paths = vec![
            "notes.md",
            "src/main.rs",
            "src/a/b.rs",
            "README.md",
            "src/z.rs",
        ];
        paths.sort_by(|left, right| tree_order(left, right));
        assert_eq!(
            paths,
            vec![
                "src/a/b.rs",
                "src/main.rs",
                "src/z.rs",
                "README.md",
                "notes.md"
            ],
            "\u{30c7}\u{30a3}\u{30ec}\u{30af}\u{30c8}\u{30ea}\u{304c}\u{5148}\u{30fb}\u{540c}\u{3058}\u{968e}\u{5c64}\u{306f}\u{540d}\u{524d}\u{9806}"
        );
    }

    /// R02: Changing a single line in a file that is several MB per line has no content due to patch limits. The contents are
    /// Remove files that are too large before patching. Non-tracking should also be read in the overall budget.
    #[test]
    fn review_budgets_bound_what_the_diff_holds() {
        let root = scratch("review_budgets");
        let git = |args: &[&str]| {
            child_process::command("git")
                .current_dir(&root)
                .args(["-c", "user.email=t@t", "-c", "user.name=t"])
                .args(args)
                .output()
        };
        if !git(&["init", "-q", "-b", "main"]).is_ok_and(|output| output.status.success()) {
            return; // Environment without git
        }
        let long_line = |fill: char, bytes: usize| format!("{}\n", fill.to_string().repeat(bytes));
        std::fs::write(root.join("bundle.js"), long_line('x', 64 * 1024)).unwrap();
        std::fs::write(root.join("huge.js"), long_line('x', 300 * 1024)).unwrap();
        std::fs::write(root.join("small.txt"), "a\n").unwrap();
        git(&["add", "-A"]).unwrap();
        git(&["commit", "-qm", "base"]).unwrap();
        std::fs::write(root.join("bundle.js"), long_line('y', 64 * 1024)).unwrap();
        std::fs::write(root.join("huge.js"), long_line('y', 300 * 1024)).unwrap();
        std::fs::write(root.join("small.txt"), "b\n").unwrap();
        for index in 0..3 {
            std::fs::write(root.join(format!("new{index}.txt")), "1\n2\n3\n").unwrap();
        }
        let budgets = ReviewBudgets {
            total_lines: 1_000,
            // A single line change of 64KB (128KB old + new) exceeds the limit.
            file_patch_bytes: 100 * 1024,
            total_patch_bytes: 1024,
            // Exclude 300KB files before taking the patch.
            diff_file_bytes: 200 * 1024,
        };
        let diff = review_diff_with_budgets_on(
            &host::LocalHost,
            &root,
            &ReviewBase::Head,
            false,
            &budgets,
            &ReviewCancel::new(),
        )
        .expect("Can read the differences");
        let file = |path: &str| {
            diff.files
                .iter()
                .find(|file| file.path == path)
                .unwrap_or_else(|| panic!("{path} lined up"))
        };
        assert!(file("bundle.js").too_large, "Byte limit for 1 file");
        assert!(file("bundle.js").hunks.is_empty(), "Does not have contents");
        assert!(file("huge.js").too_large, "Remove before patching");
        assert!(file("huge.js").hunks.is_empty());
        assert!(!file("small.txt").too_large, "Small changes remain");
        assert_eq!(patch_bytes(file("small.txt")), 2);
        let held: usize = diff.files.iter().map(patch_bytes).sum();
        assert!(held <= budgets.total_patch_bytes, "Overall limit: {held}");
        let untracked: Vec<&FileDiff> = diff
            .files
            .iter()
            .filter(|file| file.kind == FileChangeKind::Untracked)
            .collect();
        assert_eq!(
            untracked.len(),
            3,
            "Everything outside of tracking is lined up."
        );
        assert!(
            untracked.iter().all(|file| !file.too_large),
            "\u{4e88}\u{7b97}\u{5185}\u{306a}\u{3089}\u{4e2d}\u{8eab}\u{3092}\u{8aad}\u{3080}"
        );

        // Once the overall budget is exhausted, just line up the items that are not tracked.
        let tight = ReviewBudgets {
            total_patch_bytes: 4,
            ..budgets
        };
        let diff = review_diff_with_budgets_on(
            &host::LocalHost,
            &root,
            &ReviewBase::Head,
            false,
            &tight,
            &ReviewCancel::new(),
        )
        .expect("Can read the differences");
        let read = diff
            .files
            .iter()
            .filter(|file| file.kind == FileChangeKind::Untracked && !file.too_large)
            .count();
        assert_eq!(
            read, 0,
            "Do not read the contents unless you are tracking beyond the budget"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn untracked_files_become_all_added() {
        let file = untracked_file_diff("notes.md", b"a\nb\nc");
        assert_eq!(file.kind, FileChangeKind::Untracked);
        assert_eq!(file.additions, 3);
        let hunk = &file.hunks[0];
        assert_eq!(hunk.new_span(), 1..4);
        assert_eq!(hunk.lines[2].new_line, Some(3));
        assert!(
            hunk.lines[2].no_newline,
            "The last line that does not end with a newline"
        );
        assert!(!hunk.lines[1].no_newline);
        assert!(untracked_file_diff("x.bin", b"\x00\x01").binary);
        assert!(untracked_file_diff("empty", b"").hunks.is_empty());
        let big = vec![b'a'; MAX_TEXT_BYTES + 1];
        assert!(untracked_file_diff("big.txt", &big).too_large);
    }

    #[test]
    fn untracked_line_counts_match_the_review() {
        // Fleet's `+N −M` uses this number. Must not conflict with the review heading (`additions`).
        for text in [
            &b"a\nb\nc"[..],
            b"a\nb\n",
            b"\n",
            b"",
            b"one line",
            b"a\r\nb\r\n",
        ] {
            assert_eq!(
                untracked_line_count(text),
                untracked_file_diff("f", text).additions,
                "{:?}",
                String::from_utf8_lossy(text)
            );
        }
        assert_eq!(
            untracked_line_count(b"\x00\x01\n"),
            0,
            "Binary doesn't count"
        );
        assert_eq!(
            untracked_line_count(&vec![b'\n'; MAX_TEXT_BYTES + 1]),
            0,
            "\u{5927}\u{304d}\u{3059}\u{304e}\u{308b}\u{3082}\u{306e}\u{306f}\u{6570}\u{3048}\u{306a}\u{3044}"
        );
    }

    #[test]
    fn listings_parse_renames_and_binary_counts() {
        let statuses =
            parse_name_status_z("M\0bin.dat\0A\0new.txt\0R071\0moved.txt\0renamed.txt\0");
        assert_eq!(statuses.len(), 3);
        assert_eq!(statuses[2].kind, FileChangeKind::Renamed);
        assert_eq!(statuses[2].old_path.as_deref(), Some("moved.txt"));
        assert_eq!(statuses[2].path, "renamed.txt");
        let counts =
            parse_numstat_z("-\t-\tbin.dat\x002\t1\tnew.txt\x001\t1\t\0moved.txt\0renamed.txt\0");
        assert_eq!(counts.get("bin.dat"), Some(&None));
        assert_eq!(counts.get("new.txt"), Some(&Some((2, 1))));
        assert_eq!(counts.get("renamed.txt"), Some(&Some((1, 1))));
    }

    fn scratch(tag: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("mycoder_review_{}_{}", tag, std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temporary directory");
        dir
    }

    fn git(dir: &Path, args: &[&str]) -> std::process::Output {
        child_process::command("git")
            .current_dir(dir)
            .args(["-c", "user.email=t@t", "-c", "user.name=t"])
            .args(args)
            .output()
            .expect("git run")
    }

    /// In the temporary repo, the entire path of "base commit → work tree" (tracked changes, renames, deletions, untracked,
    /// Check the binary, -w, branch point, git show).
    #[test]
    fn review_diff_on_temp_repo_covers_base_kinds() {
        let dir = scratch("temp_repo");
        if !git(&dir, &["init", "-q", "-b", "main"]).status.success() {
            return; // Environment without git
        }
        std::fs::write(dir.join("keep.txt"), "one\ntwo\nthree\n").unwrap();
        std::fs::write(
            dir.join("moved.txt"),
            "alpha\nbeta\ngamma\ndelta\nepsilon\n",
        )
        .unwrap();
        std::fs::write(dir.join("gone.txt"), "gone\n").unwrap();
        std::fs::write(dir.join("space.txt"), "a  b\n").unwrap();
        std::fs::write(dir.join("bin.dat"), b"\x00\x01").unwrap();
        git(&dir, &["add", "-A"]);
        git(&dir, &["commit", "-qm", "base"]);
        let base = String::from_utf8(git(&dir, &["rev-parse", "HEAD"]).stdout)
            .unwrap()
            .trim()
            .to_string();
        // Task work: 1 commit + uncommitted changes.
        git(&dir, &["switch", "-q", "-c", "task/x"]);
        std::fs::write(dir.join("keep.txt"), "one\nTWO\nthree\n").unwrap();
        git(&dir, &["commit", "-qam", "work"]);
        git(&dir, &["mv", "moved.txt", "renamed.txt"]);
        std::fs::write(
            dir.join("renamed.txt"),
            "alpha\nbeta\ngamma\ndelta\nepsilon2\n",
        )
        .unwrap();
        std::fs::remove_file(dir.join("gone.txt")).unwrap();
        std::fs::write(dir.join("space.txt"), "a b\n").unwrap();
        std::fs::write(dir.join("bin.dat"), b"\x00\x02").unwrap();
        std::fs::write(dir.join("new.txt"), "fresh\nfile").unwrap();
        let host = host::LocalHost;
        let idle = ReviewCancel::new();

        let diff = review_diff_on(&host, &dir, &ReviewBase::Commit(base.clone()), false, &idle)
            .expect("Difference with base");
        assert_eq!(diff.base_oid, base);
        let summary: Vec<(&str, FileChangeKind)> = diff
            .files
            .iter()
            .map(|file| (file.path.as_str(), file.kind))
            .collect();
        assert_eq!(
            summary,
            vec![
                ("bin.dat", FileChangeKind::Modified),
                ("gone.txt", FileChangeKind::Deleted),
                ("keep.txt", FileChangeKind::Modified),
                ("new.txt", FileChangeKind::Untracked),
                ("renamed.txt", FileChangeKind::Renamed),
                ("space.txt", FileChangeKind::Modified),
            ]
        );
        let file = |path: &str| diff.files.iter().find(|file| file.path == path).unwrap();
        assert!(file("bin.dat").binary);
        assert_eq!(
            (file("keep.txt").additions, file("keep.txt").deletions),
            (1, 1),
            "\u{30b3}\u{30df}\u{30c3}\u{30c8}\u{6e08}\u{307f}\u{306e}\u{5909}\u{66f4}\u{3082} base \u{304b}\u{3089}\u{6570}\u{3048}\u{308b}"
        );
        assert_eq!(file("renamed.txt").old_path.as_deref(), Some("moved.txt"));
        let new = file("new.txt");
        assert_eq!(new.additions, 2);
        assert!(new.hunks[0].lines[1].no_newline);

        // HEAD criteria = only uncommitted portions (committed changes in keep.txt are not shown).
        let head = review_diff_on(&host, &dir, &ReviewBase::Head, false, &idle)
            .expect("Difference with HEAD");
        assert!(head.files.iter().all(|file| file.path != "keep.txt"));
        // Use -w to remove only whitespace differences.
        let ignoring = review_diff_on(&host, &dir, &ReviewBase::Head, true, &idle).expect("-w");
        assert!(ignoring.files.iter().all(|file| file.path != "space.txt"));
        // Branch = branching point (even if you go beyond main, you only see changes in task).
        git(&dir, &["stash", "-q", "-u"]);
        git(&dir, &["switch", "-q", "main"]);
        std::fs::write(dir.join("main_only.txt"), "main\n").unwrap();
        git(&dir, &["add", "-A"]);
        git(&dir, &["commit", "-qm", "main moves on"]);
        git(&dir, &["switch", "-q", "task/x"]);
        let branch = review_diff_on(
            &host,
            &dir,
            &ReviewBase::Branch("main".into()),
            false,
            &idle,
        )
        .expect("Diff with branch");
        assert_eq!(branch.base_oid, base, "Resolve to a fork in the road");
        assert!(branch.files.iter().all(|file| file.path != "main_only.txt"));
        assert!(branch.files.iter().any(|file| file.path == "keep.txt"));
        // git show and full text.
        let texts =
            review_file_texts_on(&host, &dir, &base, file("keep.txt"), &idle).expect("Full text");
        assert_eq!(texts.old.as_deref(), Some("one\ntwo\nthree\n"));
        assert_eq!(texts.new.as_deref(), Some("one\nTWO\nthree\n"));
        assert_eq!(
            git_show_file_on(&host, &dir, &base, "gone.txt", &idle).as_deref(),
            Some(b"gone\n".as_slice())
        );
        assert!(matches!(
            review_diff_on(
                &host,
                &dir,
                &ReviewBase::Branch("nope".into()),
                false,
                &idle
            ),
            Err(ReviewError::UnknownBase(_))
        ));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Even a repo with no commits can be opened using HEAD criteria (compared to an empty tree).
    #[test]
    fn head_review_works_before_the_first_commit() {
        let dir = scratch("unborn");
        if !git(&dir, &["init", "-q", "-b", "main"]).status.success() {
            return;
        }
        std::fs::write(dir.join("a.txt"), "hello\n").unwrap();
        let diff = review_diff_on(
            &host::LocalHost,
            &dir,
            &ReviewBase::Head,
            false,
            &ReviewCancel::new(),
        )
        .expect("Can be opened even before commit");
        assert_eq!(diff.files.len(), 1);
        assert_eq!(diff.files[0].kind, FileChangeKind::Untracked);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The host (inside LocalHost) that counts calls. Undoing "reduces the reading process itself"
    /// Confirm (differentiate from R02/implementation that just discards the result).
    #[derive(Default)]
    struct CountingHost {
        /// Number of requests for commands such as git (including routes that can be undone).
        commands: std::sync::atomic::AtomicUsize,
        /// Number of files read.
        reads: std::sync::atomic::AtomicUsize,
        /// When this number of commands is reached, cancel the command before it is played.
        cancel_at_command: Option<(usize, ReviewCancel)>,
        /// When the number of reads reaches this, cancel (return the read contents as is).
        cancel_at_read: Option<(usize, ReviewCancel)>,
    }

    impl CountingHost {
        fn commands(&self) -> usize {
            self.commands.load(Ordering::SeqCst)
        }

        fn reads(&self) -> usize {
            self.reads.load(Ordering::SeqCst)
        }

        fn count_command(&self) {
            let count = self.commands.fetch_add(1, Ordering::SeqCst) + 1;
            if let Some((limit, cancel)) = &self.cancel_at_command {
                if count >= *limit {
                    cancel.cancel();
                }
            }
        }
    }

    impl Host for CountingHost {
        fn id(&self) -> &str {
            "counting"
        }
        fn display_name(&self) -> &str {
            "counting"
        }
        fn host_for_project(&self, path: &Path) -> anyhow::Result<Arc<dyn Host>> {
            host::LocalHost.host_for_project(path)
        }
        fn canonicalize(&self, path: &Path) -> anyhow::Result<PathBuf> {
            host::LocalHost.canonicalize(path)
        }
        fn metadata(&self, path: &Path) -> anyhow::Result<host::HostMetadata> {
            host::LocalHost.metadata(path)
        }
        fn read_dir(&self, path: &Path) -> anyhow::Result<Vec<host::HostEntry>> {
            host::LocalHost.read_dir(path)
        }
        fn read_file(&self, path: &Path) -> anyhow::Result<host::FileContent> {
            let count = self.reads.fetch_add(1, Ordering::SeqCst) + 1;
            if let Some((limit, cancel)) = &self.cancel_at_read {
                if count >= *limit {
                    cancel.cancel();
                }
            }
            host::LocalHost.read_file(path)
        }
        fn write_file(
            &self,
            path: &Path,
            bytes: &[u8],
            condition: host::WriteCondition,
        ) -> anyhow::Result<host::FileRevision> {
            host::LocalHost.write_file(path, bytes, condition)
        }
        fn list_files(&self, root: &Path, limit: usize) -> anyhow::Result<Vec<PathBuf>> {
            host::LocalHost.list_files(root, limit)
        }
        fn search_project(
            &self,
            root: &Path,
            spec: &host::TextSearchSpec,
            file_limit: usize,
        ) -> anyhow::Result<Vec<host::TextSearchHit>> {
            host::LocalHost.search_project(root, spec, file_limit)
        }
        fn run_command(&self, spec: &host::CommandSpec) -> anyhow::Result<host::CommandOutput> {
            self.count_command();
            host::LocalHost.run_command(spec)
        }
        fn run_command_cancellable(
            &self,
            spec: &host::CommandSpec,
            cancel: &AtomicBool,
        ) -> anyhow::Result<Option<host::CommandOutput>> {
            self.count_command();
            host::LocalHost.run_command_cancellable(spec, cancel)
        }
        fn spawn_process(&self, spec: &host::CommandSpec) -> anyhow::Result<host::HostProcess> {
            host::LocalHost.spawn_process(spec)
        }
        fn terminal_launch(&self, cwd: &Path) -> anyhow::Result<Option<host::TerminalLaunch>> {
            host::LocalHost.terminal_launch(cwd)
        }
    }

    /// R02: Do not read the rest after canceling (not just discarding the result). If you do not cancel, 20 untracked items will be deleted.
    /// Read all (implementations that only discard will read the same amount even if you cancel), and if you cancel at the third item, it will stop there.
    /// Don't even hit git if it's canceled before starting.
    #[test]
    fn a_cancelled_review_stops_reading_the_rest() {
        let dir = scratch("cancel_untracked");
        if !git(&dir, &["init", "-q", "-b", "main"]).status.success() {
            return;
        }
        for index in 0..20 {
            std::fs::write(dir.join(format!("u{index:02}.txt")), "x\n").unwrap();
        }
        let whole = CountingHost::default();
        let diff = review_diff_on(&whole, &dir, &ReviewBase::Head, false, &ReviewCancel::new())
            .expect("Difference");
        assert_eq!(diff.files.len(), 20);
        assert_eq!(whole.reads(), 20, "Read all if you don't cancel.");

        let cancel = ReviewCancel::new();
        let cut = CountingHost {
            cancel_at_read: Some((3, cancel.clone())),
            ..CountingHost::default()
        };
        assert_eq!(
            review_diff_on(&cut, &dir, &ReviewBase::Head, false, &cancel),
            Err(ReviewError::Cancelled)
        );
        assert_eq!(cut.reads(), 3, "I won't read the 17 items after canceling");

        let idle = CountingHost::default();
        let early = ReviewCancel::new();
        early.cancel();
        assert_eq!(
            review_diff_on(&idle, &dir, &ReviewBase::Head, false, &early),
            Err(ReviewError::Cancelled)
        );
        assert_eq!(
            (idle.commands(), idle.reads()),
            (0, 0),
            "\u{59cb}\u{3081}\u{308b}\u{524d}\u{306b}\u{53d6}\u{308a}\u{6d88}\u{3055}\u{308c}\u{3066}\u{3044}\u{308c}\u{3070} git \u{3082}\u{8aad}\u{307f}\u{8fbc}\u{307f}\u{3082}\u{3057}\u{306a}\u{3044}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// R02: Tracked diffs also stop between calls to git. If you cancel during `--name-status`,
    /// I don't go to get the list of `--numstat`, `ls-tree`, patch, and not tracked. The full text can also be read on the old side.
    /// If you cancel during `git show`, the new side will not be read.
    #[test]
    fn a_cancelled_review_skips_the_remaining_git_calls() {
        let dir = scratch("cancel_tracked");
        if !git(&dir, &["init", "-q", "-b", "main"]).status.success() {
            return;
        }
        for index in 0..5 {
            std::fs::write(dir.join(format!("f{index}.txt")), "a\n").unwrap();
        }
        git(&dir, &["add", "-A"]);
        git(&dir, &["commit", "-qm", "base"]);
        for index in 0..5 {
            std::fs::write(dir.join(format!("f{index}.txt")), "b\n").unwrap();
        }
        let whole = CountingHost::default();
        let diff = review_diff_on(&whole, &dir, &ReviewBase::Head, false, &ReviewCancel::new())
            .expect("Difference");
        assert_eq!(diff.files.len(), 5);
        assert!(whole.commands() > 3, "{}", whole.commands());

        // 1 = rev-parse --show-toplevel / 2 = resolve HEAD / 3 = --name-status (cancel here).
        let cancel = ReviewCancel::new();
        let cut = CountingHost {
            cancel_at_command: Some((3, cancel.clone())),
            ..CountingHost::default()
        };
        assert_eq!(
            review_diff_on(&cut, &dir, &ReviewBase::Head, false, &cancel),
            Err(ReviewError::Cancelled)
        );
        assert_eq!(
            cut.commands(),
            3,
            "I'm not going to pick up the rest of the gits."
        );

        let texts = CountingHost::default();
        let file = &diff.files[0];
        assert!(
            review_file_texts_on(&texts, &dir, &diff.base_oid, file, &ReviewCancel::new())
                .expect("Full text")
                .new
                .is_some()
        );
        assert_eq!(
            (texts.commands(), texts.reads()),
            (1, 1),
            "\u{65e7}\u{5074}\u{306e} git show \u{3068}\u{65b0}\u{5074}"
        );
        let cancel = ReviewCancel::new();
        let cut = CountingHost {
            cancel_at_command: Some((1, cancel.clone())),
            ..CountingHost::default()
        };
        assert_eq!(
            review_file_texts_on(&cut, &dir, &diff.base_oid, file, &cancel),
            Err(ReviewError::Cancelled)
        );
        assert_eq!(
            cut.reads(),
            0,
            "If you cancel partway through the old side, the new side will not be read."
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
