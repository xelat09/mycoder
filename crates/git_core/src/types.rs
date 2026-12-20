//! Plain data types shared by the Git service and its views.
//!
//! Nothing here knows about GPUI, a window, or a project session: a snapshot can be
//! produced, cached, cloned and tested on its own.

use std::path::PathBuf;

/// A file's Git status, folded to the five categories the UI colors by.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum StatusKind {
    Added,
    Modified,
    Deleted,
    Untracked,
    Conflicted,
}

impl StatusKind {
    /// Short label used by the change list (`A` / `M` / `D` / `?` / `U`).
    pub fn label(self) -> &'static str {
        match self {
            Self::Added => "A",
            Self::Modified => "M",
            Self::Deleted => "D",
            Self::Untracked => "?",
            Self::Conflicted => "U",
        }
    }
}

/// One changed file, with the index side and the worktree side kept separate
/// (the same file can be both staged and modified again).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkingChange {
    pub path: PathBuf,
    /// Index-side (staged) status.
    pub staged: Option<StatusKind>,
    /// Worktree-side (unstaged) status.
    pub unstaged: Option<StatusKind>,
    /// Original path for a rename/copy (porcelain v2 `2` entries).
    pub orig_path: Option<PathBuf>,
}

/// HEAD and its upstream as reported by `git status --porcelain=v2 --branch`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BranchState {
    /// Current branch name. `None` for a detached HEAD.
    pub head: Option<String>,
    /// Full object id of HEAD (`None` on an unborn branch).
    pub oid: Option<String>,
    /// Upstream ref (`origin/main`), when configured.
    pub upstream: Option<String>,
    pub ahead: usize,
    pub behind: usize,
    /// No commit yet (`branch.oid` is `(initial)`).
    pub unborn: bool,
}

/// Everything the working-tree view needs from one `git status` invocation.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WorkingSnapshot {
    pub branch: BranchState,
    pub changes: Vec<WorkingChange>,
}

impl WorkingSnapshot {
    pub fn dirty(&self) -> bool {
        !self.changes.is_empty()
    }

    pub fn staged_count(&self) -> usize {
        self.changes
            .iter()
            .filter(|change| change.staged.is_some())
            .count()
    }

    pub fn unstaged_count(&self) -> usize {
        self.changes
            .iter()
            .filter(|change| change.unstaged.is_some())
            .count()
    }
}

/// One row of the commit graph: log metadata plus the lane assignment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GraphCommit {
    /// Full object id (what a selection loads details by).
    pub oid: String,
    pub short_hash: String,
    pub summary: String,
    /// Ref labels (`HEAD -> main`, `origin/main`, tags, ...).
    pub refs: Vec<String>,
    /// Commit time as a Unix timestamp in seconds (0 when unknown).
    pub time_unix_secs: i64,
    /// Lane the commit dot sits in.
    pub dot_lane: usize,
    /// Lanes extending into the top half (descending from the row above).
    pub lanes_in: Vec<usize>,
    /// Lanes extending into the bottom half (descending to the row below).
    pub lanes_out: Vec<usize>,
    /// Lanes connected horizontally to the dot.
    pub connectors: Vec<usize>,
}

/// One changed file inside a commit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommitFile {
    pub path: PathBuf,
    pub kind: StatusKind,
    /// Lines added / deleted (binary files are 0/0).
    pub added: usize,
    pub deleted: usize,
}

/// Full detail of a selected commit.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CommitDetail {
    pub oid: String,
    pub short_oid: String,
    pub summary: String,
    pub body: String,
    pub author: String,
    pub email: String,
    pub time_unix_secs: i64,
    pub parents: Vec<String>,
    pub refs: Vec<String>,
    pub files: Vec<CommitFile>,
}

impl CommitDetail {
    pub fn added(&self) -> usize {
        self.files.iter().map(|file| file.added).sum()
    }

    pub fn deleted(&self) -> usize {
        self.files.iter().map(|file| file.deleted).sum()
    }
}

/// One local branch (`git for-each-ref refs/heads`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BranchEntry {
    pub name: String,
    pub oid: String,
    pub upstream: Option<String>,
    pub is_head: bool,
}

/// One tag (`git for-each-ref refs/tags`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TagEntry {
    pub name: String,
    pub oid: String,
    /// Tag message / commit subject (empty for a lightweight tag without one).
    pub message: Option<String>,
}

/// One worktree of the repository (`git worktree list --porcelain`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorktreeEntry {
    pub path: PathBuf,
    pub head: Option<String>,
    pub branch: Option<String>,
    pub bare: bool,
    pub detached: bool,
    /// Present when Git considers the entry removable (`prunable <reason>`).
    pub prunable: Option<String>,
}

/// One stash entry (`git stash list`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StashEntry {
    /// `stash@{0}`.
    pub selector: String,
    /// `WIP on main: ...`.
    pub summary: String,
    /// Commit time in seconds (0 when unknown).
    pub time_unix_secs: i64,
}

/// One annotated line of `git blame`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlameLine {
    /// 1-based line number in the file.
    pub line: usize,
    pub oid: String,
    pub short: String,
    pub author: String,
    pub time_unix_secs: i64,
    pub text: String,
}

/// One commit offered to the interactive rebase planner (oldest first).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RebaseCommit {
    pub oid: String,
    pub short: String,
    pub summary: String,
}
