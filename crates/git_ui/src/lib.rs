//! Workspace-independent Git panel state and typed shell events.

use editor_view::EditorView;
use gpui::{
    div, Context, Entity, EventEmitter, FocusHandle, IntoElement, Pixels, Point, Render,
    SharedString, Window,
};
use project::{DiffHunk, GitWorktree, GraphCommit, WorkingChange};
use std::path::PathBuf;

#[derive(Clone)]
pub struct BranchMenu {
    pub position: Point<Pixels>,
    pub current: Option<String>,
    pub branches: Vec<String>,
    pub worktrees: Vec<GitWorktree>,
}

#[derive(Clone, Default)]
pub struct RepositorySnapshot {
    pub changes: Vec<WorkingChange>,
    pub history: Vec<GraphCommit>,
    pub github_slug: Option<String>,
}

pub enum GitPanelEvent {
    RepositoryChanged,
    OpenDiff(PathBuf),
    OpenWorktree {
        path: PathBuf,
        branch: Option<String>,
    },
    Toast {
        message: SharedString,
    },
    StageHunk(DiffHunk),
}

/// Git UI state belonging to one ProjectSession.
pub struct GitPanel {
    pub open: bool,
    /// Commit message input (a proper flat `EditorView` for IME: ⌘V, undo, and Japanese input work.
    /// Enter inserts a newline; ⌘⏎ commits).
    pub message: Entity<EditorView>,
    /// New branch name input (present only while ＋ is pressed. ⏎ creates; Esc cancels).
    pub branch_name: Option<Entity<EditorView>>,
    pub focus: FocusHandle,
    pub busy: bool,
    pub branch_menu: Option<BranchMenu>,
    snapshot: RepositorySnapshot,
}

impl GitPanel {
    /// `message` = commit message field (created and passed by the shell, which knows the theme and colors).
    pub fn new(message: Entity<EditorView>, cx: &mut Context<Self>) -> Self {
        Self {
            open: false,
            message,
            branch_name: None,
            focus: cx.focus_handle(),
            busy: false,
            branch_menu: None,
            snapshot: RepositorySnapshot::default(),
        }
    }

    pub fn snapshot(&self) -> RepositorySnapshot {
        self.snapshot.clone()
    }

    pub fn set_snapshot(&mut self, snapshot: RepositorySnapshot, cx: &mut Context<Self>) {
        self.snapshot = snapshot;
        cx.notify();
    }

    pub fn clear_snapshot(&mut self, cx: &mut Context<Self>) {
        self.snapshot = RepositorySnapshot::default();
        cx.notify();
    }

    pub fn set_open(&mut self, open: bool, cx: &mut Context<Self>) {
        self.open = open;
        if !open {
            self.branch_name = None;
        }
        cx.notify();
    }

    pub fn set_busy(&mut self, busy: bool, cx: &mut Context<Self>) {
        self.busy = busy;
        cx.notify();
    }
}

impl EventEmitter<GitPanelEvent> for GitPanel {}

impl Render for GitPanel {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repository_snapshot_defaults_empty() {
        let snapshot = RepositorySnapshot::default();
        assert!(snapshot.changes.is_empty());
        assert!(snapshot.history.is_empty());
        assert!(snapshot.github_slug.is_none());
    }
}
