//! Design tokens for the Git workspace.
//!
//! One four-step type scale. New UI should use these instead of inline pixel
//! values so the surface stays visually consistent. The scale grows as more
//! shared metrics (radii, row heights) earn their keep.

use gpui::{px, Pixels};

/// Meta text: gutters, badges, hints.
pub const TEXT_XS: Pixels = px(9.5);
/// Secondary labels: group headers, timestamps, captions.
pub const TEXT_SM: Pixels = px(10.5);
/// Body text: rows, diffs, buttons.
pub const TEXT_MD: Pixels = px(11.5);
/// Titles: pane headers, dialog headings.
pub const TEXT_LG: Pixels = px(12.5);
