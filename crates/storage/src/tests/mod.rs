//! Unit tests for the storage crate, grouped by domain.

use std::path::PathBuf;

mod checkpoints;
mod colors;
mod fleet;
mod hot_exit;
mod proposals;
mod review_notes;
mod search;
mod search_history;
mod threads;
mod usage;
mod windows;

pub(crate) fn temp_db(tag: &str) -> PathBuf {
    std::env::temp_dir().join(format!("mycoder_storage_{}_{}.db", tag, std::process::id()))
}
