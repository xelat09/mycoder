//! storage — local persistence (redb, a pure-Rust embedded key-value store, MIT/Apache-2.0).
//!
//! Scope is limited to hot exit / thread persistence / per-turn usage (O11) / checkpoint
//! metadata (**only**); settings and todos.md keep "the file is the truth". Do not let redb
//! types leak outside this crate. redb keeps the store small for binary size: the data is
//! key-value shaped and small, and search is a plain scan.
//!
//! **Threading model**: redb is synchronous, but callers get the same **blocking API** as
//! before, serialized on one dedicated worker thread plus a channel (callers must call from a
//! background executor, never the UI thread, §9). All queries are full/prefix scans in Rust —
//! the tables hold app-state-sized row counts, so scans cost microseconds to low milliseconds.
//!
//! **Encoding**: one redb table per logical table. Keys are strings (`\0`-joined composite
//! keys) or `u64` (autoincrement rows); values are JSON (serde). `NULL` columns are `None`
//! fields (never 0, R08). Autoincrement ids live as counters in the `meta` table, bumped in
//! the same write transaction as the insert (the autoincrement equivalent).
// Clippy baseline: should_implement_trait: these `from_str` helpers intentionally return `Option`, not `FromStr::Result`.
#![allow(clippy::should_implement_trait)]

mod checkpoints;
mod colors;
mod fleet;
mod hot_exit;
mod proposals;
mod review_notes;
mod schema;
mod search;
mod search_history;
mod threads;
mod usage;
mod util;
mod windows;
mod worker;

pub use checkpoints::sha256_hex;
pub use schema::*;
pub use search_history::{SearchHistoryEntry, SEARCH_HISTORY_LIMIT};
pub use worker::{
    default_blobs_dir, default_db_path, is_ui_thread, set_ui_thread, AllowBlockingStorage, Storage,
};

#[cfg(test)]
mod tests;
