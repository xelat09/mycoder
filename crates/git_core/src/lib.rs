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
