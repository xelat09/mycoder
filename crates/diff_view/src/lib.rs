//! A reusable model for unified diff patches.
//!
//! The parser keeps both file sides addressable (old/new line numbers, hunks
//! with their own patch text for staging) and provides the projections a viewer
//! needs: side-by-side alignment and foldable context gaps. Pure Rust, no GPUI.

mod model;
mod moved;
mod split;

pub use model::{context_gaps, parse, DiffDocument, DiffFile, DiffHunk, DiffLine, LineKind};
pub use moved::{moved_blocks, MovedBlock, MIN_MOVED_LINES};
pub use split::{split_rows, SplitRow};
