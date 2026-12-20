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

mod ai;
mod diff;
mod git;
mod local_fs;
mod merge;
mod merge_changes;
mod task;
mod task_setup;
mod tree;
mod watch;

#[cfg(test)]
mod test_support;

pub use ai::*;
pub use diff::*;
pub use git::*;
pub use local_fs::*;
pub use merge::*;
pub use merge_changes::*;
pub use task::*;
pub use task_setup::*;
pub use tree::*;
pub use watch::*;
