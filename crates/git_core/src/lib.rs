//! Git domain layer: reading repository state through a [`host::Host`], parsing Git
//! output, and cheap invalidation stamps. No GPUI and no workspace knowledge lives here.
//!
//! The UI never runs Git directly: [`command`] is the single place that builds Git
//! invocations (hardening flags included), and higher layers compose the typed readers
//! from [`status`], [`history`], [`branches`], [`worktrees`], [`stash`], [`diff`] and
//! [`ops`].

pub mod blame;
pub mod branches;
pub mod command;
pub mod conflict;
pub mod diff;
pub mod history;
pub mod ops;
pub mod remotes;
pub mod shelf;
pub mod stamp;
pub mod stash;
pub mod status;
pub mod types;
pub mod worktrees;

pub use conflict::{ConflictBlock, ConflictChoice};
pub use shelf::ShelfEntry;
pub use types::{
    BlameLine, BranchEntry, BranchState, CommitDetail, CommitFile, GraphCommit, RebaseCommit,
    StashEntry, StatusKind, TagEntry, WorkingChange, WorkingSnapshot, WorktreeEntry,
};

/// Helpers shared by the unit tests of this crate.
#[cfg(test)]
pub(crate) mod test_support {
    use std::path::Path;
    use std::process::Output;

    /// Run `git` in `root` with a fixed identity so commits work on any machine.
    /// `None` when git is not installed.
    pub(crate) fn git(root: &Path, args: &[&str]) -> Option<Output> {
        std::process::Command::new("git")
            .current_dir(root)
            .args(args)
            .env("GIT_AUTHOR_NAME", "t")
            .env("GIT_AUTHOR_EMAIL", "t@example.com")
            .env("GIT_COMMITTER_NAME", "t")
            .env("GIT_COMMITTER_EMAIL", "t@example.com")
            .output()
            .ok()
    }

    /// True when git ran the command and it succeeded.
    pub(crate) fn git_ok(root: &Path, args: &[&str]) -> bool {
        git(root, args).is_some_and(|output| output.status.success())
    }
}
