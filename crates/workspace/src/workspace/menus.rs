//! Menu and popover state owned by the workspace shell (rail, tab, Fleet cell, picker, color).

use crate::workspace::*;

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum PickerMode {
    Files,
    Projects,
    Themes,
    /// ⌘⇧O outline (tree-sitter). id is an index into `picker_symbol_rows`.
    Symbols,
    /// ⌘T workspace symbols (LSP). id is an index into `picker_workspace_symbols`.
    WorkspaceSymbols,
    /// ⌘⇧P command palette (M13). id is an index into [`CommandRegistry`].
    Commands,
    /// Unified "＋" open: open actions + recent. id is an index into `picker_open_rows`.
    OpenLauncher,
    /// Choose a font (O27, from the settings "Choose…"). id 0 = restore default, 1.. = index into `picker_fonts` + 1.
    Fonts,
    /// Choose a local terminal shell (O25). id 0 = restore default, 1.. = index into `picker_shells` + 1.
    Shells,
    /// Terminal's "▾": choose a shell and open a new terminal (without changing settings). id = index into `picker_shells`.
    ShellsForNewTerminal,
    /// GitHub pull-request review queue. id = index into `picker_pulls`.
    Pulls,
}

/// Rail item right-click menu (color swatches + new window / remove from rail / delete worktree or branch, M10-2).
pub(crate) struct RailMenuState {
    /// Rail index of the target project.
    pub(crate) project_index: usize,
    /// Popover position (the right-click location).
    pub(crate) position: Point<gpui::Pixels>,
}

/// Editor tab right-click menu (show in Finder / default app / copy path / close actions).
/// A tab is where a file lives, so we provide a bridge to the OS without opening the explorer.
pub(crate) struct TabMenuState {
    /// Index of the target tab in `tabs`.
    pub(crate) index: usize,
    /// Popover position (the right-click location).
    pub(crate) position: Point<gpui::Pixels>,
}

/// Fleet cell's ⋯ menu (2026-07-27). Answers "pressing × doesn't remove it" and "I can't tell removing from hiding apart" —
/// **list all levels in one place and write "what remains" on each row**.
pub(crate) struct FleetCellMenuState {
    /// Index of the target cell in `fleet_cells`.
    pub(crate) cell: usize,
    pub(crate) position: Point<gpui::Pixels>,
}

/// Project color picker state (a curated swatch set for identification + arbitrary hex input).
/// Hex input works like rename (accumulate keystrokes directly into a String).
pub(crate) struct ColorPickerState {
    /// Rail index of the target project.
    pub(crate) project_index: usize,
    /// Popover position (right-click location or the active item's anchor).
    pub(crate) position: Point<gpui::Pixels>,
    /// String being edited for arbitrary hex input (without `#`, 0-9a-fA-F, up to 6 digits).
    pub(crate) hex: String,
    /// Focus for capturing keystrokes.
    pub(crate) focus: FocusHandle,
}
