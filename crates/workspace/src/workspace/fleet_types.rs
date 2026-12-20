//! Types shared by the Fleet grid, stage and bottom strip.

use crate::workspace::*;

/// One surface of the Fleet grid. ACP and terminals each reference their own independent entity.
/// A Task is the initial panel. Added panels are also owned by ProjectSession, and rearranging does not recreate conversations.
/// Editor/Diff/Tests were removed from the ＋ tile entry on 2026-07-24 (＋ = simplified to one agent choice).
/// The functionality remains (to be reconnected via a subtler entry later), so dead_code is allowed.
#[derive(Clone, PartialEq)]
#[allow(dead_code)]
pub(crate) enum FleetPane {
    Task {
        space: SpaceId,
    },
    Agent {
        space: SpaceId,
        panel: Entity<AgentPanel>,
    },
    Shell {
        space: SpaceId,
        id: u64,
    },
    Terminal {
        space: SpaceId,
    },
    Editor {
        space: SpaceId,
    },
    Diff {
        space: SpaceId,
    },
    Tests {
        space: SpaceId,
    },
    /// The bridge (integration card)'s side pane: fleet diagram (hub / fan / tree / cards).
    Formation {
        space: SpaceId,
    },
    /// The bridge's side pane: Captain's directive log.
    CaptainLog {
        space: SpaceId,
    },
}

/// Lineage graph views (M14 #4). Fan = branches radiate from the base / tree = branches split top to bottom /
/// cards = base → curves → readable cards / hub = center = repository hub-and-spoke. Switch with the header control.
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum GraphView {
    Fan,
    Tree,
    Card,
    Hub,
}

/// Fleet bottom tabs (2026-07-27). News = mirror of task_events / terminal = the active Task's real shell.
/// Minimal answer to the user request "news is nice, but I want a terminal there too" —
/// without adding a surface: share one strip's height between two uses (same idea as VSCode's bottom dock).
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum FleetBottomView {
    News,
    Terminal,
}
