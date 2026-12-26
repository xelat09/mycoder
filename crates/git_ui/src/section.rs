//! The Git surface's sections and their switcher metadata (icon, label). The
//! workspace titlebar renders the switcher, the view renders the active one.

/// Sections of the internal sidebar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GitSection {
    Changes,
    History,
    Branches,
    Worktrees,
    Stashes,
    Remotes,
}

impl GitSection {
    pub const ALL: [Self; 6] = [
        Self::Changes,
        Self::History,
        Self::Branches,
        Self::Worktrees,
        Self::Stashes,
        Self::Remotes,
    ];

    /// Icon of the section switcher entry (workspace titlebar).
    pub fn icon(&self) -> &'static str {
        match self {
            Self::Changes => "icons/git-compare.svg",
            Self::History => "icons/rows-2.svg",
            Self::Branches => "icons/git-branch.svg",
            Self::Worktrees => "icons/columns-2.svg",
            Self::Stashes => "icons/inbox.svg",
            Self::Remotes => "icons/server.svg",
        }
    }

    /// Label of the section switcher entry (workspace titlebar).
    pub fn label(&self) -> String {
        match self {
            Self::Changes => i18n::t!("git.changes"),
            Self::History => i18n::t!("git.history"),
            Self::Branches => i18n::t!("git.branches"),
            Self::Worktrees => i18n::t!("git.worktrees"),
            Self::Stashes => i18n::t!("git.stashes"),
            Self::Remotes => i18n::t!("git.remotes"),
        }
    }
}
