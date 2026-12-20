//! A Fleet work unit tied to one worktree, and its stable id.

use crate::workspace::*;

// ── Workspace proper ──

/// Stable ID for a worktree / TaskSpace. Never use a rail index or on-screen cell position as a persistent ID.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct SpaceId(pub(crate) String);

impl SpaceId {
    pub fn as_str(&self) -> &str {
        &self.0
    }

    fn for_worktree(worktree: &Worktree) -> Self {
        Self(project::stable_worktree_id_on(
            worktree.host().as_ref(),
            worktree.root(),
        ))
    }
}

/// The single definition of Task lifecycle and space kind lives in the storage crate (FLEET-CONTROL-PLAN P0).
/// GUI / CLI / MCP share the same enum; this module only re-exports it.
pub use storage::{SpaceKind, TaskPhase};

/// A Fleet work unit tied to one worktree. In the normal View it is just a project session,
/// while in Fleet it carries task / review / integration state.
#[derive(Clone, Debug)]
pub struct TaskSpace {
    pub id: SpaceId,
    pub repository_id: String,
    pub title: SharedString,
    /// Whether this is Integration (the integration mainline) or a Task (isolated worktree). A separate axis from phase.
    pub kind: SpaceKind,
    pub phase: TaskPhase,
    pub base_oid: Option<String>,
    pub head_oid: Option<String>,
    pub result_summary: Option<SharedString>,
    pub created_at_ms: i64,
    /// Whether it is a linked worktree (not the main worktree). The integration target's `⌂` selects the main worktree
    /// (O21; do not mistake a linked worktree that is not under `task/` in the same repository for the integration target).
    pub linked: bool,
    /// The Task this one was branched from (O21, A07, parent/child). Set when it was created from another Task's branch,
    /// with the ledger (`task_parents`) authoritative and layered back in on restore.
    pub parent: Option<SpaceId>,
    /// Whether this Task was created by approving a Captain breakdown proposal (the sidebar row's `⚑` attribution, FLEET §5.2).
    /// Restored at startup from the ledger's `captain_task`.
    pub captain_origin: bool,
}

/// Facts asked of git about a worktree (the raw material for [`TaskSpace`]). Reading involves I/O, so do it in the background.
pub(crate) struct WorktreeGitFacts {
    repository_id: String,
    head: Option<String>,
    linked: bool,
    /// The Task's branch (`task/*`, or the specified one).
    branch: Option<String>,
}

impl WorktreeGitFacts {
    /// **Performs I/O**. Do not call on the UI thread.
    pub(crate) fn read(host: &dyn host::Host, root: &Path, branch: Option<&str>) -> Self {
        let repository_id = project::repository_id_on(host, root);
        let head = project::git_head_oid_on(host, root);
        // Auto-detection of `task/*` applies only to linked worktrees. An agent temporarily checking out `task/*`
        // on the main checkout was being treated as a Task = disappearing from the rail and, even after reopening with ＋,
        // just switching to a hidden slot (2026-09-26 user report).
        // Linked-ness is also used when choosing the integration target (`linked`), so ask git only once.
        let linked = project::is_linked_worktree_on(host, root);
        let branch = branch.map(str::to_string).or_else(|| {
            linked
                .then(|| project::git_current_branch_on(host, root))
                .flatten()
                .filter(|branch| branch.starts_with("task/"))
        });
        Self {
            repository_id,
            head,
            linked,
            branch,
        }
    }
}

impl TaskSpace {
    pub(crate) fn is_integration(&self) -> bool {
        self.kind == SpaceKind::Integration
    }

    /// The comparison target when viewing this Task's changes: compare with the commit when the Task was branched (`base_oid`), so
    /// committed agent changes also appear (they vanish when comparing with HEAD). Slots without a base
    /// (integration, pre-restore) use HEAD. Pass this when opening a diff from Fleet's "Changes".
    pub fn diff_base(&self) -> project::DiffBase {
        self.base_oid
            .clone()
            .map_or(project::DiffBase::Head, project::DiffBase::Commit)
    }

    /// **Performs I/O** (asks git four times). Do not call on the UI thread; call
    /// [`WorktreeGitFacts::read`] in the background first, then [`Self::from_git_facts`].
    pub(crate) fn for_worktree(worktree: &Worktree, branch: Option<&str>) -> Self {
        let facts = WorktreeGitFacts::read(worktree.host().as_ref(), worktree.root(), branch);
        Self::from_git_facts(worktree, facts)
    }

    /// Builds from [`WorktreeGitFacts::read`] (git facts read in the background). No I/O = safe on the UI thread.
    fn from_git_facts(worktree: &Worktree, facts: WorktreeGitFacts) -> Self {
        let WorktreeGitFacts {
            repository_id,
            head,
            linked,
            branch: detected_branch,
        } = facts;
        let is_task = detected_branch.is_some();
        let title = detected_branch
            .as_deref()
            .map(|branch| {
                let title = branch
                    .strip_prefix("task/")
                    .unwrap_or(branch)
                    .replace(['-', '_'], " ");
                if title.chars().all(|character| character.is_ascii_digit()) {
                    format!("Task {title}")
                } else {
                    title
                }
            })
            .unwrap_or_else(|| worktree.name());
        Self {
            id: SpaceId::for_worktree(worktree),
            repository_id,
            title: SharedString::from(title),
            kind: if is_task {
                SpaceKind::Task
            } else {
                SpaceKind::Integration
            },
            phase: TaskPhase::Planned,
            base_oid: is_task.then(|| head.clone()).flatten(),
            head_oid: head,
            result_summary: None,
            created_at_ms: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|duration| duration.as_millis() as i64)
                .unwrap_or(0),
            linked,
            parent: None,
            captain_origin: false,
        }
    }

    /// Overlays the ledger (`task_spaces`). Lifecycle is authoritative in the ledger; kind comes from worktree reality (branch prefix).
    /// However, a linked worktree taken into Fleet (a branch not under `task/`) treats the ledger's Task as authoritative (O21; do not
    /// revert to integration treatment on restart). Never make the main worktree a Task.
    /// repository_id also comes from worktree reality (git's common dir). The ledger value is used only while git has not yet been asked
    /// (and is empty). A stale old-format value (without `.git`) in the ledger makes the main worktree and the Task belong to different repositories and
    /// drop out of the lineage (2026-10-03 user report). Return value = whether the ledger should be rewritten.
    pub(crate) fn overlay_stored(&mut self, record: &storage::TaskSpaceRecord) -> bool {
        if record.kind == SpaceKind::Task && self.linked {
            self.kind = SpaceKind::Task;
        }
        let stale_repository =
            !self.repository_id.is_empty() && self.repository_id != record.repository_id;
        if self.repository_id.is_empty() {
            self.repository_id = record.repository_id.clone();
        }
        self.title = SharedString::from(record.title.clone());
        self.phase = record.phase;
        self.base_oid = record.base_oid.clone();
        self.head_oid = record.head_oid.clone();
        self.result_summary = record.result_summary.clone().map(SharedString::from);
        self.created_at_ms = record.created_at;
        self.parent = record.parent.clone().map(SpaceId);
        stale_repository
    }

    pub(crate) fn to_record(&self, slot: &ProjectSlot) -> storage::TaskSpaceRecord {
        storage::TaskSpaceRecord {
            id: self.id.0.clone(),
            repository_id: self.repository_id.clone(),
            root: slot.worktree.root().to_path_buf(),
            branch: slot.branch.clone().or_else(|| slot.worktree_branch.clone()),
            title: self.title.to_string(),
            kind: self.kind,
            phase: self.phase,
            base_oid: self.base_oid.clone(),
            head_oid: self.head_oid.clone(),
            result_summary: self.result_summary.as_ref().map(ToString::to_string),
            depends_on: Vec::new(), // Dependencies are authoritative in the ledger (task_deps); not held in GUI memory (P6)
            parent: self.parent.as_ref().map(|parent| parent.0.clone()),
            created_at: self.created_at_ms,
            updated_at: self.created_at_ms,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Even if an old-format repository_id remains in the ledger, do not overwrite the value asked of git (the lineage would not connect).
    /// Use the ledger value only while git has not yet been asked (while it is empty).
    #[test]
    fn stored_repository_id_does_not_override_git() {
        let space = |repository_id: &str| TaskSpace {
            id: SpaceId("space-main".to_string()),
            repository_id: repository_id.to_string(),
            title: SharedString::from("maxwell"),
            kind: SpaceKind::Integration,
            phase: TaskPhase::Planned,
            base_oid: None,
            head_oid: None,
            result_summary: None,
            created_at_ms: 0,
            linked: false,
            parent: None,
            captain_origin: false,
        };
        let record = storage::TaskSpaceRecord {
            id: "space-main".to_string(),
            repository_id: "local:/work/maxwell".to_string(),
            root: PathBuf::from("/work/maxwell"),
            branch: Some("main".to_string()),
            title: "maxwell".to_string(),
            kind: SpaceKind::Task,
            phase: TaskPhase::ReviewReady,
            base_oid: None,
            head_oid: None,
            result_summary: None,
            depends_on: Vec::new(),
            parent: None,
            created_at: 0,
            updated_at: 0,
        };

        let mut hydrated = space("local:/work/maxwell/.git");
        assert!(
            hydrated.overlay_stored(&record),
            "A mismatch should request a ledger rewrite"
        );
        assert_eq!(hydrated.repository_id, "local:/work/maxwell/.git");
        assert!(
            hydrated.is_integration(),
            "Do not make the main worktree a Task"
        );

        let mut restored = space("");
        assert!(
            !restored.overlay_stored(&record),
            "Do not rewrite when git has not been asked"
        );
        assert_eq!(restored.repository_id, "local:/work/maxwell");

        let mut same = space("local:/work/maxwell");
        assert!(
            !same.overlay_stored(&record),
            "Do not rewrite when values match"
        )
    }
}
