//! Which surface is in front, and where a Task rename input is drawn.

use crate::workspace::*;

/// Input field while renaming a Task (worktree) display name by double-click.
/// Keeping **where editing is happening** (herd heading / cell header) is necessary because in Fleet mode the herd sidebar and
/// the cell grid are visible at once, and drawing the same input Entity in two places would double-render it.
/// `index` is the rail slot index of the project being renamed. Renaming changes only the display name (`TaskSpace.title`);
/// the git branch `task/<n>` and worktree folder stay as they are (display and git identity are separate).
pub(crate) struct TaskRenaming {
    pub(crate) index: usize,
    pub(crate) site: RenameSite,
    pub(crate) editor: Entity<EditorView>,
}

/// Which surface is currently selected in the main pane. The permanent Agents tab and file tabs are exclusive,
/// so this is the single source of truth (`agent_active` is a mirror derived from it).
/// It does **not hold a file-tab index** — `active_tab` holds that, so the two indices cannot drift apart,
/// structurally (the selection stays intact when `active_tab` moves due to insertion, reordering or closing).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SurfaceSelection {
    /// Permanent Agents tab (in Chat mode, the conversation itself).
    Agent,
    /// Closable file tabs (`active_tab` points at one of them).
    Editor,
}

impl SurfaceSelection {
    pub(crate) fn is_agent(self) -> bool {
        matches!(self, Self::Agent)
    }
}

/// Where to draw the rename input. Used as an identity to avoid double-rendering the same input Entity.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum RenameSite {
    /// Task heading in the herd (Fleet) sidebar.
    Herd,
    /// Title in a Fleet grid cell header.
    Cell,
}
