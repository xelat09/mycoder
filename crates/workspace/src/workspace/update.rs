//! Auto-update state shown by the statusbar chip.

use crate::workspace::*;

/// Auto-update stages (M13). Also drives the statusbar chip.
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum UpdateState {
    /// New version available (click to start updating).
    Available,
    /// Downloading + verifying + replacing (progress arrives in the background; the chip shows a progress bar).
    Installing(updater::UpdateProgress),
    /// Replaced (click to restart).
    Ready,
}

/// Text shown on the updating chip / one line in About (per stage).
pub(crate) fn update_progress_label(progress: updater::UpdateProgress) -> String {
    match progress {
        updater::UpdateProgress::Downloading {
            fraction: Some(fraction),
        } => i18n::t!(
            "update.downloading",
            "percent" => ((fraction * 100.0).round() as u32).to_string()
        ),
        updater::UpdateProgress::Downloading { fraction: None } => i18n::t!("update.installing"),
        updater::UpdateProgress::Verifying => i18n::t!("update.verifying"),
        updater::UpdateProgress::Replacing => i18n::t!("update.replacing"),
    }
}

/// Progress bar fill (0.0..=1.0). Verification and replacement happen after download, so show them full.
pub(crate) fn update_progress_fraction(progress: updater::UpdateProgress) -> f32 {
    match progress {
        updater::UpdateProgress::Downloading { fraction } => fraction.unwrap_or(0.0),
        updater::UpdateProgress::Verifying | updater::UpdateProgress::Replacing => 1.0,
    }
}

pub(crate) struct UpdateController {
    pub(crate) status: Option<(updater::UpdateInfo, UpdateState)>,
}
