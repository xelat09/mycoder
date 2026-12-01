//! Row density for lists (O27, `density`, UI-SPEC §1.4). compact = the default height, cozy = 4px taller
//! (23 → 27). Callers should not hard-code heights but fetch them via [`row_height`] / [`row_padding`]. The workspace
//! puts [`RowDensity`] in a global from settings.json's `density` and replaces it when it changes.
//! If there is no global, compact is used.

use gpui::{px, App, Global, Pixels};

/// Row density.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum RowDensity {
    #[default]
    Compact,
    Cozy,
}

impl Global for RowDensity {}

fn density(cx: &App) -> RowDensity {
    cx.try_global::<RowDensity>().copied().unwrap_or_default()
}

/// Row height (`compact` is the height when compact; cozy adds 4px).
pub fn row_height(cx: &App, compact: f32) -> Pixels {
    px(match density(cx) {
        RowDensity::Compact => compact,
        RowDensity::Cozy => compact + 4.0,
    })
}

/// Vertical padding of a row (`compact` is the padding when compact; cozy adds 2px, or 4px total).
pub fn row_padding(cx: &App, compact: f32) -> Pixels {
    px(match density(cx) {
        RowDensity::Compact => compact,
        RowDensity::Cozy => compact + 2.0,
    })
}
