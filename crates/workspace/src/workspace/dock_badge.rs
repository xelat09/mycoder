//! Attention-needed badge on the Dock icon (O12).
//!
//! Sums the count of things waiting for you across **all windows**
//! ([`Workspace::attention_badge_count`] = threads awaiting approval or a question + failed
//! tasks + Captain's breakdown proposals; includes Chat). Unseen items are not counted. A count of
//! zero clears the badge. When hidden or when another app is active, the Dock alone tells you that
//! you are being called.
//!
//! GPUI has no Dock badge API, and this was written with AppKit on macOS only. With the move to
//! Linux-only there is nowhere to write the badge, so only the cross-window total remains (for a
//! future implementation).

use crate::workspace::*;

/// Badge text. Nothing is shown for zero (`None` = clear).
pub(crate) fn dock_badge_label(total: usize) -> Option<String> {
    (total > 0).then(|| total.to_string())
}

/// Text currently shown on the Dock (if unchanged, don't call AppKit).
#[derive(Default)]
struct DockBadge {
    shown: Option<String>,
}

impl gpui::Global for DockBadge {}

/// Recount attention-needed items across all windows and update the Dock only when it changes.
/// Call whenever the thread status ledger (`RunningRegistry`) changes and when a task's phase changes.
///
/// Because it reads Workspaces, call it after stepping out of the Workspace update via `cx.defer`.
pub(crate) fn refresh_dock_badge(cx: &mut App) {
    let total: usize = cx
        .windows()
        .into_iter()
        .filter_map(|window| window.downcast::<Workspace>())
        .filter_map(|handle| {
            handle
                .read(cx)
                .ok()
                .map(|workspace| workspace.attention_badge_count(cx))
        })
        .sum();
    let label = dock_badge_label(total);
    let badge = cx.default_global::<DockBadge>();
    if badge.shown == label {
        return;
    }
    badge.shown = label.clone();
    show_on_dock(label.as_deref());
}

/// There is nowhere to put a badge on Linux (the macOS AppKit implementation was removed when
/// the project became Linux-only).
fn show_on_dock(_label: Option<&str>) {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zero_clears_the_badge() {
        assert_eq!(dock_badge_label(0), None);
        assert_eq!(dock_badge_label(3).as_deref(), Some("3"));
    }
}
