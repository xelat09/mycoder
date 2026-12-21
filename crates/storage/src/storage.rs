//! storage — local persistence (redb, a pure-Rust embedded key-value store, MIT/Apache-2.0).
//!
//! Scope is limited to hot exit / thread persistence / per-turn usage (O11) / checkpoint
//! metadata (**only**); settings and todos.md keep "the file is the truth". Do not let redb
//! types leak outside this crate. Originally turso/SQLite (DECISIONS 2026-07-16); swapped to
//! redb 2026-11-30 for binary size — the data is key-value shaped and small, and search was
//! already a LIKE scan. A legacy SQLite file is renamed to `*.unused-sqlite` on open (not migrated).
//!
//! **Threading model**: redb is synchronous, but callers get the same **blocking API** as
//! before, serialized on one dedicated worker thread plus a channel (callers must call from a
//! background executor, never the UI thread, §9). All queries are full/prefix scans in Rust —
//! the tables hold app-state-sized row counts, so scans cost microseconds to low milliseconds.
//!
//! **Encoding**: one redb table per former SQL table. Keys are strings (`\0`-joined composite
//! keys) or `u64` (autoincrement rows); values are JSON (serde). `NULL` columns are `None`
//! fields (never 0, R08). Autoincrement ids live as counters in the `meta` table, bumped in
//! the same write transaction as the insert (the `last_insert_rowid()` equivalent).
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
mod threads;
mod usage;
mod util;
mod windows;
mod worker;

pub use checkpoints::sha256_hex;
pub use schema::*;
pub use worker::{default_blobs_dir, default_db_path, set_ui_thread, Storage};

#[cfg(test)]
mod tests;
