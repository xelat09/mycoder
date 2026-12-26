//! The Git workspace: a full-width center tab with an internal sidebar
//! (Changes / History / Branches / Worktrees / Stashes), a list column and a
//! detail column.
//!
//! The view never runs Git. Reads go through [`git_service::GitService`];
//! writes are emitted as [`GitPanelEvent`]s and carried out by the workspace,
//! which owns the busy indicator and the toasts.

mod patch;
mod section;
mod syntax;
mod tokens;
mod view;

pub use section::GitSection;
pub use syntax::DiffSyntax;

use editor_view::EditorView;
use git_core::{
    CommitDetail, ConflictBlock, ConflictChoice, GraphCommit, StatusKind, WorkingChange,
    WorktreeEntry,
};
use git_service::{GitService, RepoKey, RepoSnapshot};
use gpui::{
    AppContext, Context, Entity, EventEmitter, FocusHandle, Focusable, Hsla, IntoElement, Render,
    SharedString, Window,
};
use host::Host;
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use theme_core::Theme;

/// Which remote field is being edited.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RemoteInputKind {
    /// New remote, name step.
    AddName,
    /// New remote, URL step (name already read).
    AddUrl(String),
    /// Change the URL of an existing remote.
    SetUrl(String),
}

/// A caret position in the diff text (byte offset inside one line).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct TextPosition {
    pub file: usize,
    pub hunk: usize,
    pub line: usize,
    pub offset: usize,
}

/// Anchor and cursor of a character-level diff selection.
#[derive(Clone, Copy, Debug)]
pub struct TextSelection {
    pub anchor: TextPosition,
    pub cursor: TextPosition,
}

impl TextSelection {
    /// Start before end, whatever the drag direction.
    pub fn ordered(&self) -> (TextPosition, TextPosition) {
        if self.anchor <= self.cursor {
            (self.anchor, self.cursor)
        } else {
            (self.cursor, self.anchor)
        }
    }

    /// Selected byte range inside one line (clamped to its length).
    pub fn range_for(
        &self,
        file: usize,
        hunk: usize,
        line: usize,
        line_len: usize,
    ) -> Option<Range<usize>> {
        let (start, end) = self.ordered();
        let key = (file, hunk, line);
        let start_key = (start.file, start.hunk, start.line);
        let end_key = (end.file, end.hunk, end.line);
        if key < start_key || key > end_key {
            return None;
        }
        let start_offset = start.offset.min(line_len);
        let end_offset = end.offset.min(line_len);
        let from = if key == start_key { start_offset } else { 0 };
        let to = if key == end_key { end_offset } else { line_len };
        (from < to).then_some(from..to)
    }
}

/// Right-click menu state for a change row.
#[derive(Clone)]
pub struct ChangeContextMenu {
    /// Window coordinates of the click.
    pub position: gpui::Point<gpui::Pixels>,
    pub path: PathBuf,
    pub staged: bool,
    pub untracked: bool,
    pub kind: StatusKind,
}

/// Layout preferences, persisted per project in `<config>/git-layout.json`.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct GitLayout {
    #[serde(default)]
    pub detail_below: bool,
    #[serde(default)]
    pub split_diff: bool,
    #[serde(default = "default_list_width")]
    pub list_width: f32,
    #[serde(default = "default_detail_height")]
    pub detail_height: f32,
    /// Pinned composer height (the minimum editor height; content grows past it).
    #[serde(default = "default_composer_height")]
    pub composer_height: f32,
    /// Pinned refs (branch / tag names), shown first in the ref tree.
    #[serde(default)]
    pub favorites: Vec<String>,
}

fn default_list_width() -> f32 {
    340.
}
fn default_detail_height() -> f32 {
    320.
}
fn default_composer_height() -> f32 {
    COMPOSER_DEFAULT_HEIGHT
}

impl Default for GitLayout {
    fn default() -> Self {
        Self {
            detail_below: false,
            split_diff: false,
            list_width: default_list_width(),
            detail_height: default_detail_height(),
            composer_height: default_composer_height(),
            favorites: Vec::new(),
        }
    }
}

impl GitLayout {
    fn path() -> Option<PathBuf> {
        paths::config_dir().map(|dir| dir.join("git-layout.json"))
    }

    fn read_all() -> HashMap<String, Self> {
        Self::path()
            .and_then(|path| std::fs::read_to_string(path).ok())
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default()
    }

    /// Layout of one project (defaults when nothing was saved).
    pub fn load(root: &Path) -> Self {
        Self::read_all()
            .remove(&root.to_string_lossy().to_string())
            .unwrap_or_default()
    }

    /// Persist this layout for `root`. Best effort: a read-only config dir must
    /// never break the UI.
    pub fn save(&self, root: &Path) {
        let Some(path) = Self::path() else {
            return;
        };
        let mut all = Self::read_all();
        all.insert(root.to_string_lossy().to_string(), self.clone());
        let Ok(text) = serde_json::to_string_pretty(&all) else {
            return;
        };
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let _ = std::fs::write(path, text);
    }
}

/// Which half of the Stash section is shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StashView {
    Stash,
    Shelf,
}

/// One row of the interactive rebase planner.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RebaseAction {
    Pick,
    Squash,
    Fixup,
    Drop,
}

impl RebaseAction {
    pub fn label(self) -> &'static str {
        match self {
            Self::Pick => "pick",
            Self::Squash => "squash",
            Self::Fixup => "fixup",
            Self::Drop => "drop",
        }
    }

    pub fn command(self) -> &'static str {
        self.label()
    }

    /// Next action when clicking the chip. The first commit cannot be squashed
    /// or fixup'd (nothing precedes it).
    pub fn next(self, first: bool) -> Self {
        match (self, first) {
            (Self::Pick, true) => Self::Drop,
            (Self::Pick, false) => Self::Squash,
            (Self::Squash, _) => Self::Fixup,
            (Self::Fixup, _) => Self::Drop,
            (Self::Drop, _) => Self::Pick,
        }
    }
}

/// A planned rebase, oldest commit first (the order the todo file uses).
#[derive(Debug, Clone)]
pub struct RebasePlan {
    pub upstream: String,
    pub rows: Vec<RebaseRow>,
}

#[derive(Debug, Clone)]
pub struct RebaseRow {
    pub oid: String,
    pub short: String,
    pub summary: String,
    pub action: RebaseAction,
}

/// Branch / worktree switcher data (enumerated by the workspace in the
/// background, rendered by the view).
#[derive(Clone)]
pub struct BranchMenu {
    pub current: Option<String>,
    pub branches: Vec<String>,
    pub worktrees: Vec<WorktreeEntry>,
}

/// Intent emitted by the Git workspace. The workspace performs the action.
#[derive(Clone)]
pub enum GitPanelEvent {
    /// Refresh every cached read.
    Refresh,
    OpenDiff(PathBuf),
    OpenWorktree {
        path: PathBuf,
        branch: Option<String>,
    },
    Toast {
        message: SharedString,
    },
    Stage(PathBuf),
    Unstage(PathBuf),
    StageAll,
    UnstageAll,
    Discard {
        path: PathBuf,
        kind: StatusKind,
        untracked: bool,
    },
    Commit,
    CommitAndPush,
    Amend,
    Sync,
    Push,
    Pull,
    /// Pull with an integration strategy: `ff`, `merge` or `rebase`.
    PullStrategy(String),
    /// `git push --force-with-lease`.
    PushForce,
    Fetch,
    ApplyHunk {
        /// One-hunk patch (file header included).
        patch: String,
        /// Unstage instead of stage.
        reverse: bool,
    },
    /// Take one side of a conflicted file and stage it.
    ResolveConflict {
        path: PathBuf,
        ours: bool,
    },
    CreateBranch(String),
    /// Ask the workspace to open the branch-name field.
    NewBranch,
    /// Ask the workspace to load and show the branch/worktree switcher.
    ShowBranches,
    SwitchBranch(String),
    DeleteBranch(String),
    CheckoutTag(String),
    DeleteTag(String),
    PushTag(String),
    MergeBranch(String),
    RebaseBranch(String),
    CherryPick(String),
    CherryPickMany(Vec<String>),
    RevertMany(Vec<String>),
    ResetTo {
        oid: String,
        mode: String,
    },
    ClearCommitSelection,
    AbortOperation(String),
    ContinueOperation(String),
    StashPush(Option<String>),
    StashApply(String),
    StashPop(String),
    StashDrop(String),
    SaveShelf(Option<String>),
    ApplyShelf {
        name: String,
        keep: bool,
    },
    DeleteShelf(String),
    /// Add a remote (`git remote add`).
    AddRemote {
        name: String,
        url: String,
    },
    /// Change a remote's URL.
    SetRemoteUrl {
        name: String,
        url: String,
    },
    RemoveRemote(String),
    /// Open the planner for an upstream branch.
    OpenRebasePlan(String),
    /// Start a planned rebase: upstream + `(action, oid)` todo (oldest first).
    RunInteractiveRebase {
        upstream: String,
        todo: Vec<(String, String)>,
    },
    /// Ask for the push-up-to-commit confirmation strip.
    PreparePushUp(String),
    /// Confirmed: push the upstream branch up to this commit.
    PushUpToCommit(String),
    /// Create a lightweight tag at a commit.
    CreateTag {
        name: String,
        oid: String,
    },
    AddWorktree {
        path: PathBuf,
        branch: String,
        create: bool,
    },
    RemoveWorktree(PathBuf),
    PrepareWorktreeSync(PathBuf),
    CancelWorktreeSync,
    RunWorktreeSync {
        target: PathBuf,
        main_branch: String,
        strategy: String,
    },
    OpenPr,
    CreatePr,
    GenerateMessage,
    /// Open a file at a line from the diff (double click).
    OpenPathAt {
        path: PathBuf,
        line: usize,
    },
    /// Switch the selected change between diff and blame.
    ToggleBlame,
    /// Switch the selected change between diff and its commit history.
    ToggleFileHistory,
    /// Open/close the in-diff find bar.
    ToggleDiffFind,
    /// Re-read the diff with more surrounding context.
    MoreDiffContext,
    /// Open/close the three-way conflict resolver.
    ToggleConflict,
    /// Write the edited merged text and stage it.
    ResolveConflictContent {
        path: PathBuf,
        content: String,
    },
}

/// One Git workspace per project session.
pub struct GitPanel {
    /// Commit message field (a flat `EditorView`: IME, paste and undo work).
    pub message: Entity<EditorView>,
    /// New branch name field, present only while naming.
    pub branch_name: Option<Entity<EditorView>>,
    /// Tag name field (created when "Tag" is pressed on a commit).
    pub tag_name: Option<Entity<EditorView>>,
    /// Commit the pending tag points at.
    pub tag_target: Option<String>,
    pub focus: FocusHandle,
    /// A write is running (disables actions).
    pub busy: bool,
    /// Live line of the running network operation (fetch / pull / push).
    pub remote_progress: Option<String>,
    pub branch_menu: Option<BranchMenu>,
    /// Commit ▾ menu open.
    pub commit_menu: bool,
    /// Unstaged row armed for discard (first click arms, second runs).
    pub discard_pending: Option<PathBuf>,
    /// Last ✨ generation failure, shown under the input.
    pub generation_error: Option<String>,

    pub service: Entity<GitService>,
    pub host: Option<Arc<dyn Host>>,
    pub root: Option<PathBuf>,

    pub section: GitSection,
    pub selected_change: Option<PathBuf>,
    /// Whether the selected change row is the staged side.
    pub selected_change_staged: bool,
    pub selected_commit: Option<String>,
    /// Multi-commit selection (history rows), ordered as selected.
    pub selected_commits: Vec<String>,
    /// Anchor for shift-click range selection.
    pub commit_anchor: Option<String>,
    pub selected_file: Option<PathBuf>,
    pub selected_branch: Option<String>,
    pub selected_tag: Option<String>,
    pub selected_worktree: Option<PathBuf>,
    /// Worktree whose sync preview is open.
    pub worktree_sync_target: Option<PathBuf>,
    pub selected_stash: Option<String>,
    pub selected_shelf: Option<String>,
    /// Selected remote name.
    pub selected_remote: Option<String>,
    /// Open right-click menu of a change row.
    pub change_menu: Option<ChangeContextMenu>,
    /// Remote field being edited (name / URL).
    pub remote_input: Option<Entity<EditorView>>,
    pub remote_input_kind: Option<RemoteInputKind>,
    /// Stash or Shelf half of the Stashes section.
    pub stash_view: StashView,
    /// Upstream waiting for its commit list from the service.
    pub rebase_requested: Option<String>,
    /// Open interactive rebase planner.
    pub rebase_plan: Option<RebasePlan>,
    pub history_filter: String,
    /// Filter for the changed-file list.
    pub changes_filter: String,
    /// Show blame instead of the diff for the selected change.
    pub show_blame: bool,
    /// Show the selected file's commit history instead of the diff.
    pub show_file_history: bool,
    /// Show the three-way conflict resolver for the selected change.
    pub show_conflict: bool,
    /// Editable merged result of the conflict.
    pub conflict_editor: Option<Entity<EditorView>>,
    pub conflict_blocks: Vec<ConflictBlock>,
    pub conflict_choices: Vec<ConflictChoice>,
    /// Path whose conflict data already initialized the resolver.
    pub conflict_for: Option<PathBuf>,
    /// Detail dock under the list instead of on its right.
    pub detail_below: bool,
    /// Middle list width (resizable, persisted).
    pub list_width: f32,
    /// Detail height when docked below (resizable, persisted).
    pub detail_height: f32,
    /// Pinned composer height (persisted): the minimum editor height.
    pub composer_height: f32,
    /// Active horizontal resize: (mouse x at start, width at start).
    pub resizing_list: Option<(f32, f32)>,
    /// Active vertical resize of the detail dock: (mouse y at start, height at start).
    pub resizing_detail: Option<(f32, f32)>,
    /// Active vertical resize of the commit composer: (mouse y at start, height at start).
    pub resizing_composer: Option<(f32, f32)>,
    /// Pinned refs (persisted with the layout).
    pub favorites: Vec<String>,
    /// Context gaps expanded in the diff viewer (path, hunk index, gap start).
    pub expanded_gaps: HashSet<(String, usize, usize)>,
    /// Files marked as viewed (dimmed in the change list).
    pub viewed_files: HashSet<PathBuf>,
    /// In-diff find bar.
    pub diff_find_open: bool,
    pub diff_find: String,
    /// Row indices containing the query (for next/prev).
    pub diff_find_rows: Vec<usize>,
    pub diff_find_current: usize,
    pub diff_scroll: gpui::UniformListScrollHandle,
    /// Syntax spans of the selected file patch (computed in the background).
    pub syntax: Option<Arc<DiffSyntax>>,
    /// Selected diff rows (anchor, cursor).
    pub diff_selection: Option<(usize, usize)>,
    /// Character-level selection inside the diff.
    pub text_selection: Option<TextSelection>,
    /// A text selection drag is in progress.
    pub dragging_text: bool,
    /// Row bounds recorded during paint (row index → bounds on screen).
    pub row_bounds: Rc<RefCell<HashMap<usize, gpui::Bounds<gpui::Pixels>>>>,
    /// Painted bounds of the composer splitter, recorded at paint (the
    /// window-level drag handlers target these; the hitbox cannot be relied on).
    pub strip_bounds: Rc<RefCell<Option<gpui::Bounds<gpui::Pixels>>>>,
    /// Parsed/projected patch cache (invalidated by patch text, mode or folds).
    pub(crate) diff_cache: Option<Arc<crate::view::DiffCache>>,
    /// Image zoom factor (1 = fit).
    pub image_zoom: f32,
    /// Blend (crossfade) mode between the before/after images.
    pub image_blend: bool,
    pub image_blend_alpha: f32,
    /// Active blend drag: (mouse x at start, alpha at start).
    pub image_blend_drag: Option<(f32, f32)>,
    /// Commit waiting for the push-up-to-here confirmation.
    pub push_up_confirm: Option<String>,
    /// Side-by-side diff instead of unified.
    pub split_diff: bool,
    /// Recent commit messages, newest first (this session).
    pub message_history: Vec<String>,
    pub message_history_open: bool,

    pub theme: Theme,
    pub accent: Hsla,
}

impl EventEmitter<GitPanelEvent> for GitPanel {}

impl GitPanel {
    pub fn new(
        message: Entity<EditorView>,
        service: Entity<GitService>,
        theme: Theme,
        accent: Hsla,
        host: Option<Arc<dyn Host>>,
        root: Option<PathBuf>,
        cx: &mut Context<Self>,
    ) -> Self {
        // A service update is the only reason this view repaints (plus local input).
        cx.subscribe(
            &service,
            |panel, _service, _event: &git_service::GitServiceEvent, cx| {
                panel.sync_selection(cx);
                panel.sync_rebase(cx);
                panel.sync_conflict(cx);
                cx.notify();
            },
        )
        .detach();
        let layout = root.as_deref().map(GitLayout::load).unwrap_or_default();
        Self {
            message,
            branch_name: None,
            tag_name: None,
            tag_target: None,
            focus: cx.focus_handle(),
            busy: false,
            remote_progress: None,
            branch_menu: None,
            commit_menu: false,
            discard_pending: None,
            generation_error: None,
            service,
            host,
            root,
            section: GitSection::Changes,
            selected_change: None,
            selected_change_staged: false,
            selected_commit: None,
            selected_commits: Vec::new(),
            commit_anchor: None,
            selected_file: None,
            selected_branch: None,
            selected_tag: None,
            selected_worktree: None,
            worktree_sync_target: None,
            selected_stash: None,
            selected_shelf: None,
            selected_remote: None,
            change_menu: None,
            remote_input: None,
            remote_input_kind: None,
            stash_view: StashView::Stash,
            rebase_requested: None,
            rebase_plan: None,
            history_filter: String::new(),
            changes_filter: String::new(),
            show_blame: false,
            show_file_history: false,
            show_conflict: false,
            conflict_editor: None,
            conflict_blocks: Vec::new(),
            conflict_choices: Vec::new(),
            conflict_for: None,
            detail_below: layout.detail_below,
            list_width: layout.list_width.clamp(240., 640.),
            detail_height: layout.detail_height.clamp(160., 640.),
            composer_height: layout
                .composer_height
                .clamp(crate::COMPOSER_DEFAULT_HEIGHT, crate::COMPOSER_MAX_HEIGHT),
            resizing_list: None,
            resizing_detail: None,
            resizing_composer: None,
            favorites: layout.favorites.clone(),
            expanded_gaps: HashSet::new(),
            viewed_files: HashSet::new(),
            diff_find_open: false,
            diff_find: String::new(),
            diff_find_rows: Vec::new(),
            diff_find_current: 0,
            diff_scroll: gpui::UniformListScrollHandle::new(),
            syntax: None,
            diff_selection: None,
            text_selection: None,
            dragging_text: false,
            row_bounds: Rc::new(RefCell::new(HashMap::new())),
            strip_bounds: Rc::new(RefCell::new(None)),
            diff_cache: None,
            image_zoom: 1.0,
            image_blend: false,
            image_blend_alpha: 0.5,
            image_blend_drag: None,
            push_up_confirm: None,
            split_diff: layout.split_diff,
            message_history: Vec::new(),
            message_history_open: false,
            theme,
            accent,
        }
    }

    /// Write the current layout for the attached checkout.
    pub fn save_layout(&self) {
        if let Some(root) = &self.root {
            self.save_layout_for(root);
        }
    }

    fn save_layout_for(&self, root: &Path) {
        GitLayout {
            detail_below: self.detail_below,
            split_diff: self.split_diff,
            list_width: self.list_width,
            detail_height: self.detail_height,
            composer_height: self.composer_height,
            favorites: self.favorites.clone(),
        }
        .save(root);
    }

    /// Pinned refs (branches / tags) for this checkout.
    pub fn is_favorite(&self, name: &str) -> bool {
        self.favorites.iter().any(|favorite| favorite == name)
    }

    pub fn toggle_favorite(&mut self, name: String, cx: &mut Context<Self>) {
        if let Some(index) = self.favorites.iter().position(|favorite| favorite == &name) {
            self.favorites.remove(index);
        } else {
            self.favorites.push(name);
        }
        self.save_layout();
        cx.notify();
    }

    pub fn set_visuals(&mut self, theme: Theme, accent: Hsla) {
        self.theme = theme;
        self.accent = accent;
    }

    /// Point the view at a checkout. The first call resets the selection; later
    /// calls with the same target only refresh the working snapshot.
    pub fn set_repository(&mut self, host: Arc<dyn Host>, root: PathBuf, cx: &mut Context<Self>) {
        if self.root.as_deref() == Some(root.as_path()) {
            self.service.update(cx, |service, cx| {
                service.refresh(host, root, cx);
            });
            return;
        }
        // Layout is per checkout: save the old one, adopt the new one.
        if let Some(old) = self.root.clone() {
            self.save_layout_for(&old);
        }
        let layout = GitLayout::load(&root);
        self.detail_below = layout.detail_below;
        self.split_diff = layout.split_diff;
        self.list_width = layout.list_width.clamp(240., 640.);
        self.detail_height = layout.detail_height.clamp(160., 640.);
        self.composer_height = layout
            .composer_height
            .clamp(crate::COMPOSER_DEFAULT_HEIGHT, crate::COMPOSER_MAX_HEIGHT);
        self.favorites = layout.favorites;
        self.host = Some(host);
        self.root = Some(root);
        self.selected_change = None;
        self.selected_commit = None;
        self.selected_commits.clear();
        self.commit_anchor = None;
        self.selected_file = None;
        self.selected_branch = None;
        self.selected_tag = None;
        self.selected_worktree = None;
        self.worktree_sync_target = None;
        self.selected_stash = None;
        self.selected_shelf = None;
        self.selected_remote = None;
        self.change_menu = None;
        self.remote_input = None;
        self.remote_input_kind = None;
        self.image_zoom = 1.0;
        self.image_blend = false;
        self.image_blend_alpha = 0.5;
        self.image_blend_drag = None;
        self.viewed_files.clear();
        self.diff_find_open = false;
        self.diff_find.clear();
        self.diff_find_rows.clear();
        self.diff_find_current = 0;
        self.syntax = None;
        self.diff_selection = None;
        self.diff_cache = None;
        self.text_selection = None;
        self.stash_view = StashView::Stash;
        self.rebase_requested = None;
        self.rebase_plan = None;
        self.push_up_confirm = None;
        self.branch_menu = None;
        self.history_filter.clear();
        self.changes_filter.clear();
        self.tag_name = None;
        self.tag_target = None;
        self.show_blame = false;
        self.show_file_history = false;
        self.show_conflict = false;
        self.conflict_for = None;
        self.refresh(cx);
    }

    /// Key of the current repository, when attached to one.
    pub fn repo_key(&self) -> Option<RepoKey> {
        let host = self.host.as_ref()?;
        let root = self.root.clone()?;
        Some(RepoKey::new(host.as_ref(), root))
    }

    /// Host and root of the attached checkout, if any.
    fn checkout(&self) -> Option<(Arc<dyn Host>, PathBuf)> {
        Some((self.host.clone()?, self.root.clone()?))
    }

    pub fn snapshot(&self, cx: &gpui::App) -> Option<RepoSnapshot> {
        let key = self.repo_key()?;
        self.service.read(cx).snapshot(&key).cloned()
    }

    /// Working-tree read plus any lazily loaded section.
    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        let Some((host, root)) = self.checkout() else {
            return;
        };
        self.service.update(cx, |service, cx| {
            service.refresh(host, root, cx);
        });
        self.ensure_loaded(cx);
    }

    /// Load the data of the current section once (history, branches, ...).
    pub fn ensure_loaded(&mut self, cx: &mut Context<Self>) {
        let Some((host, root)) = self.checkout() else {
            return;
        };
        let section = self.section;
        self.service.update(cx, |service, cx| match section {
            GitSection::Changes => {}
            GitSection::History => {
                // The history view also hosts the branch/tag navigator.
                service.load_history(host.clone(), root.clone(), cx);
                service.load_metadata(host, root, cx);
            }
            GitSection::Branches
            | GitSection::Worktrees
            | GitSection::Stashes
            | GitSection::Remotes => service.load_metadata(host, root, cx),
        });
    }

    pub fn set_section(&mut self, section: GitSection, cx: &mut Context<Self>) {
        if self.section != section {
            self.section = section;
            self.ensure_loaded(cx);
            cx.notify();
        }
    }

    /// Select a working-tree row and load its diff.
    pub fn select_change(
        &mut self,
        path: PathBuf,
        staged: bool,
        untracked: bool,
        cx: &mut Context<Self>,
    ) {
        let Some((host, root)) = self.checkout() else {
            return;
        };
        self.selected_change = Some(path.clone());
        self.selected_change_staged = staged;
        self.diff_selection = None;
        self.text_selection = None;
        if is_image(&path) {
            // Binary image: compare old and new bytes instead of asking for a text diff.
            let (old_rev, new_rev) = if untracked {
                (None, None)
            } else if staged {
                (Some("HEAD".to_string()), Some(":0".to_string()))
            } else {
                (Some(":0".to_string()), None)
            };
            let (image_host, image_root, image_path) = (host.clone(), root.clone(), path.clone());
            self.service.update(cx, |service, cx| {
                service.load_image_pair(image_host, image_root, image_path, old_rev, new_rev, cx);
            });
        } else {
            if self.show_blame {
                let (blame_host, blame_root, blame_path) =
                    (host.clone(), root.clone(), path.clone());
                self.service.update(cx, |service, cx| {
                    service.load_blame(blame_host, blame_root, blame_path, cx);
                });
            }
            if self.show_file_history {
                let (history_host, history_root, history_path) =
                    (host.clone(), root.clone(), path.clone());
                self.service.update(cx, |service, cx| {
                    service.load_file_history(history_host, history_root, history_path, cx);
                });
            }
            self.service.update(cx, |service, cx| {
                service.load_file_diff(host, root, path, staged, untracked, cx);
            });
        }
        cx.notify();
    }

    /// Kick off background syntax highlighting for the selected file diff.
    pub fn request_syntax(&mut self, cx: &mut Context<Self>) {
        let Some(path) = self.selected_change.clone() else {
            return;
        };
        let Some(diff) = self
            .snapshot(cx)
            .and_then(|snapshot| snapshot.file_diff)
            .filter(|diff| diff.path == path)
        else {
            return;
        };
        let hash = {
            use std::hash::{Hash, Hasher};
            let mut hasher = std::collections::hash_map::DefaultHasher::new();
            diff.patch.hash(&mut hasher);
            hasher.finish()
        };
        if self
            .syntax
            .as_ref()
            .is_some_and(|syntax| syntax.path == path && syntax.patch_hash == hash)
        {
            return;
        }
        let patch = diff.patch.clone();
        let task_path = path.clone();
        cx.spawn(async move |panel, cx| {
            let syntax = cx
                .background_executor()
                .spawn(async move { syntax::compute(&task_path, &patch, hash) })
                .await;
            let _ = panel.update(cx, |panel, cx| {
                panel.syntax = Some(Arc::new(syntax));
                cx.notify();
            });
        })
        .detach();
    }

    /// Re-read the selected file diff with more surrounding context.
    pub fn more_diff_context(&mut self, cx: &mut Context<Self>) {
        let Some(path) = self.selected_change.clone() else {
            return;
        };
        let Some((host, root)) = self.checkout() else {
            return;
        };
        let snapshot = self.snapshot(cx);
        let current = snapshot
            .as_ref()
            .and_then(|snapshot| snapshot.file_diff.as_ref())
            .map(|diff| diff.context)
            .unwrap_or(8);
        let staged = self.selected_change_staged;
        let untracked = snapshot.as_ref().is_some_and(|snapshot| {
            snapshot
                .changes
                .iter()
                .any(|change| change.path == path && change.unstaged == Some(StatusKind::Untracked))
        });
        self.service.update(cx, |service, cx| {
            service.load_file_diff_with_context(
                host,
                root,
                path,
                staged,
                untracked,
                (current + 24).min(200),
                cx,
            );
        });
        cx.notify();
    }

    /// Toggle the "viewed" mark of a changed file.
    pub fn toggle_viewed(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        if !self.viewed_files.remove(&path) {
            self.viewed_files.insert(path);
        }
        cx.notify();
    }

    pub fn toggle_diff_find(&mut self, cx: &mut Context<Self>) {
        self.diff_find_open = !self.diff_find_open;
        if self.diff_find_open {
            self.recompute_diff_matches(cx);
        }
        cx.notify();
    }

    pub fn close_diff_find(&mut self, cx: &mut Context<Self>) {
        self.diff_find_open = false;
        self.diff_find.clear();
        self.diff_find_rows.clear();
        self.diff_find_current = 0;
        cx.notify();
    }

    /// Re-project the current patch and collect the rows containing the query.
    pub fn recompute_diff_matches(&mut self, cx: &mut Context<Self>) {
        self.diff_find_rows.clear();
        let query = self.diff_find.trim().to_lowercase();
        if query.is_empty() {
            return;
        }
        let Some(patch) = self
            .snapshot(cx)
            .and_then(|snapshot| snapshot.file_diff)
            .map(|diff| diff.patch.clone())
        else {
            return;
        };
        let document = diff_view::parse(&patch);
        self.diff_find_rows =
            crate::view::find_rows(&document, self.split_diff, &self.expanded_gaps, &query);
        if self.diff_find_current >= self.diff_find_rows.len() {
            self.diff_find_current = 0;
        }
        if let Some(row) = self.diff_find_rows.get(self.diff_find_current) {
            self.diff_scroll
                .scroll_to_item(*row, gpui::ScrollStrategy::Center);
        }
    }

    pub fn step_diff_match(&mut self, forward: bool, cx: &mut Context<Self>) {
        if self.diff_find_rows.is_empty() {
            return;
        }
        let len = self.diff_find_rows.len();
        self.diff_find_current = if forward {
            (self.diff_find_current + 1) % len
        } else {
            (self.diff_find_current + len - 1) % len
        };
        if let Some(row) = self.diff_find_rows.get(self.diff_find_current) {
            self.diff_scroll
                .scroll_to_item(*row, gpui::ScrollStrategy::Center);
        }
        cx.notify();
    }

    /// Rows of the current patch, or `None` when no file diff is selected.
    fn projected_rows(
        &self,
        cx: &gpui::App,
    ) -> Option<(diff_view::DiffDocument, Vec<crate::view::DiffRow>)> {
        let patch = self
            .snapshot(cx)
            .and_then(|snapshot| snapshot.file_diff)
            .map(|diff| diff.patch.clone())?;
        let document = diff_view::parse(&patch);
        let rows = crate::view::build_rows(&document, self.split_diff, &self.expanded_gaps);
        Some((document, rows))
    }

    /// Click on a diff row: select it, extend with shift.
    pub fn select_diff_row(&mut self, index: usize, shift: bool, cx: &mut Context<Self>) {
        self.diff_selection = match (self.diff_selection, shift) {
            (Some((anchor, _)), true) => Some((anchor, index)),
            _ => Some((index, index)),
        };
        cx.notify();
    }

    /// Keyboard movement (arrows / j / k) with optional extension.
    pub fn move_diff_selection(&mut self, delta: isize, extend: bool, cx: &mut Context<Self>) {
        let Some((_, rows)) = self.projected_rows(cx) else {
            return;
        };
        if rows.is_empty() {
            return;
        }
        let (anchor, cursor) = self.diff_selection.unwrap_or((0, 0));
        let next = (cursor as isize + delta).clamp(0, rows.len() as isize - 1) as usize;
        self.diff_selection = Some(if extend { (anchor, next) } else { (next, next) });
        self.diff_scroll
            .scroll_to_item(next, gpui::ScrollStrategy::Center);
        cx.notify();
    }

    /// While dragging a text selection, scroll when the pointer leaves the
    /// visible rows and keep the caret at the nearest edge.
    pub fn autoscroll_text_drag(
        &mut self,
        position: gpui::Point<gpui::Pixels>,
        window: &gpui::Window,
        cx: &mut Context<Self>,
    ) -> Option<TextPosition> {
        let (first, last) = {
            let map = self.row_bounds.borrow();
            let first = map
                .iter()
                .min_by_key(|(index, _)| **index)
                .map(|(index, bounds)| (*index, *bounds))?;
            let last = map
                .iter()
                .max_by_key(|(index, _)| **index)
                .map(|(index, bounds)| (*index, *bounds))?;
            (first, last)
        };
        let y = position.y;
        let bottom = last.1.origin.y + last.1.size.height;
        let edge = if y < first.1.origin.y {
            self.scroll_diff_by((first.1.origin.y - y).as_f32().min(80.0) + 40.0, cx);
            Some((first.0, first.1))
        } else if y > bottom {
            self.scroll_diff_by(-((y - bottom).as_f32().min(80.0) + 40.0), cx);
            Some((last.0, last.1))
        } else {
            None
        };
        if let Some((index, bounds)) = edge {
            let (document, rows) = self.projected_rows(cx)?;
            let row = rows.get(index)?;
            let cell = crate::view::code_cell_width(window, cx);
            let clamped = gpui::point(position.x, bounds.origin.y + bounds.size.height / 2.);
            return crate::view::position_at(&document, row, bounds, clamped, cell);
        }
        self.text_position_at(position, window, cx)
    }

    /// Wheel scrolling forwarded from diff rows (their hitboxes are the deepest
    /// target, so they drive the list handle themselves).
    pub fn scroll_diff_by(&mut self, delta_y: f32, cx: &mut Context<Self>) {
        let base = self.diff_scroll.0.borrow().base_handle.clone();
        let current = base.top_item();
        let step = (delta_y / 18.0).round() as isize;
        if step == 0 {
            return;
        }
        let next = (current as isize - step).max(0) as usize;
        base.scroll_to_item(next);
        cx.notify();
    }

    /// Move to the next/previous hunk header and reveal it.
    pub fn step_diff_hunk(&mut self, forward: bool, cx: &mut Context<Self>) {
        let Some((_, rows)) = self.projected_rows(cx) else {
            return;
        };
        let hunks: Vec<usize> = rows
            .iter()
            .enumerate()
            .filter(|(_, row)| matches!(row, crate::view::DiffRow::Hunk(..)))
            .map(|(index, _)| index)
            .collect();
        let (Some(first), Some(last)) = (hunks.first(), hunks.last()) else {
            return;
        };
        let current = self.diff_selection.map(|(_, cursor)| cursor).unwrap_or(0);
        let next = if forward {
            hunks
                .iter()
                .find(|index| **index > current)
                .copied()
                .unwrap_or(*first)
        } else {
            hunks
                .iter()
                .rev()
                .find(|index| **index < current)
                .copied()
                .unwrap_or(*last)
        };
        self.diff_selection = Some((next, next));
        self.diff_scroll
            .scroll_to_item(next, gpui::ScrollStrategy::Center);
        cx.notify();
    }

    /// Jump the diff cursor to the first or last row.
    pub fn jump_diff_selection(&mut self, to_end: bool, cx: &mut Context<Self>) {
        let Some((_, rows)) = self.projected_rows(cx) else {
            return;
        };
        if rows.is_empty() {
            return;
        }
        let index = if to_end { rows.len() - 1 } else { 0 };
        self.diff_selection = Some((index, index));
        self.diff_scroll
            .scroll_to_item(index, gpui::ScrollStrategy::Center);
        cx.notify();
    }

    /// Caret under a window position, using the row bounds recorded during paint.
    pub fn text_position_at(
        &self,
        position: gpui::Point<gpui::Pixels>,
        window: &gpui::Window,
        cx: &gpui::App,
    ) -> Option<TextPosition> {
        let (index, bounds) = {
            let map = self.row_bounds.borrow();
            map.iter()
                .find(|(_, bounds)| bounds.contains(&position))
                .map(|(index, bounds)| (*index, *bounds))?
        };
        let (document, rows) = self.projected_rows(cx)?;
        let row = rows.get(index)?;
        let cell = crate::view::code_cell_width(window, cx);
        crate::view::position_at(&document, row, bounds, position, cell)
    }

    /// Copy the character-level selection, or the selected rows when there is none.
    pub fn copy_text_selection(&mut self, cx: &mut Context<Self>) {
        let Some(selection) = self
            .text_selection
            .filter(|selection| selection.anchor != selection.cursor)
        else {
            self.copy_diff_selection(cx);
            return;
        };
        let Some((document, _rows)) = self.projected_rows(cx) else {
            return;
        };
        let (start, end) = selection.ordered();
        let start_key = (start.file, start.hunk, start.line);
        let end_key = (end.file, end.hunk, end.line);
        let mut lines: Vec<String> = Vec::new();
        for (file_index, file) in document.files.iter().enumerate() {
            for (hunk_index, hunk) in file.hunks.iter().enumerate() {
                for (line_index, line) in hunk.lines.iter().enumerate() {
                    let key = (file_index, hunk_index, line_index);
                    if key < start_key || key > end_key {
                        continue;
                    }
                    let from = if key == start_key {
                        start.offset.min(line.text.len())
                    } else {
                        0
                    };
                    let to = if key == end_key {
                        end.offset.min(line.text.len())
                    } else {
                        line.text.len()
                    };
                    lines.push(line.text[from..to].to_string());
                }
            }
        }
        if !lines.is_empty() {
            cx.write_to_clipboard(gpui::ClipboardItem::new_string(lines.join("\n")));
        }
    }

    /// Copy the selected rows as plain text.
    pub fn copy_diff_selection(&mut self, cx: &mut Context<Self>) {
        let Some((anchor, cursor)) = self.diff_selection else {
            return;
        };
        let Some((document, rows)) = self.projected_rows(cx) else {
            return;
        };
        let (start, end) = if anchor <= cursor {
            (anchor, cursor)
        } else {
            (cursor, anchor)
        };
        let text: Vec<String> = rows[start.min(rows.len())..=end.min(rows.len().saturating_sub(1))]
            .iter()
            .filter_map(|row| crate::view::row_text(&document, row))
            .collect();
        if !text.is_empty() {
            cx.write_to_clipboard(gpui::ClipboardItem::new_string(text.join("\n")));
        }
    }

    /// Open the file of the row at its line in the editor.
    pub fn open_diff_row(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some((document, rows)) = self.projected_rows(cx) else {
            return;
        };
        let Some(row) = rows.get(index) else {
            return;
        };
        let Some((relative, line)) = crate::view::row_open_target(&document, row) else {
            return;
        };
        let path = match &self.root {
            Some(root) => root.join(relative),
            None => PathBuf::from(relative),
        };
        cx.emit(GitPanelEvent::OpenPathAt { path, line });
    }

    pub fn clear_diff_selection(&mut self) {
        self.diff_selection = None;
        self.text_selection = None;
    }

    /// Toggle the blame view for the selected change.
    pub fn toggle_blame(&mut self, cx: &mut Context<Self>) {
        self.show_blame = !self.show_blame;
        if self.show_blame {
            self.show_file_history = false;
            if let (Some((host, root)), Some(path)) =
                (self.checkout(), self.selected_change.clone())
            {
                self.service.update(cx, |service, cx| {
                    service.load_blame(host, root, path, cx);
                });
            }
        }
        cx.notify();
    }

    /// Right-click menu entry: history of a specific change.
    pub fn show_history_for(
        &mut self,
        path: PathBuf,
        staged: bool,
        untracked: bool,
        cx: &mut Context<Self>,
    ) {
        self.show_detail_for(path, staged, untracked, false, cx);
    }

    /// Right-click menu entry: blame of a specific change.
    pub fn show_blame_for(
        &mut self,
        path: PathBuf,
        staged: bool,
        untracked: bool,
        cx: &mut Context<Self>,
    ) {
        self.show_detail_for(path, staged, untracked, true, cx);
    }

    /// Select a change and open its blame (`blame`) or file history.
    fn show_detail_for(
        &mut self,
        path: PathBuf,
        staged: bool,
        untracked: bool,
        blame: bool,
        cx: &mut Context<Self>,
    ) {
        self.select_change(path, staged, untracked, cx);
        self.show_blame = blame;
        self.show_file_history = !blame;
        if let (Some((host, root)), Some(path)) = (self.checkout(), self.selected_change.clone()) {
            self.service.update(cx, |service, cx| {
                if blame {
                    service.load_blame(host, root, path, cx);
                } else {
                    service.load_file_history(host, root, path, cx);
                }
            });
        }
        cx.notify();
    }

    /// Toggle the file history view for the selected change.
    pub fn toggle_file_history(&mut self, cx: &mut Context<Self>) {
        self.show_file_history = !self.show_file_history;
        if self.show_file_history {
            self.show_blame = false;
            if let (Some((host, root)), Some(path)) =
                (self.checkout(), self.selected_change.clone())
            {
                self.service.update(cx, |service, cx| {
                    service.load_file_history(host, root, path, cx);
                });
            }
        }
        cx.notify();
    }

    /// Select a commit and load its detail + patch.
    pub fn select_commit(&mut self, oid: String, cx: &mut Context<Self>) {
        let Some((host, root)) = self.checkout() else {
            return;
        };
        self.selected_commit = Some(oid.clone());
        self.selected_commits = vec![oid.clone()];
        self.diff_selection = None;
        self.text_selection = None;
        self.commit_anchor = Some(oid.clone());
        self.selected_file = None;
        self.service.update(cx, |service, cx| {
            service.load_commit(host, root, oid, cx);
        });
        cx.notify();
    }

    /// History row click: plain = one, shift = range from the anchor,
    /// cmd/ctrl = toggle. More than one selected shows the batch pane.
    pub fn click_commit(
        &mut self,
        oid: String,
        modifiers: gpui::Modifiers,
        cx: &mut Context<Self>,
    ) {
        let snapshot = self.snapshot(cx);
        let rows = snapshot
            .as_ref()
            .map(|snapshot| self.history_rows(snapshot))
            .unwrap_or_default();
        if modifiers.shift {
            if let Some(anchor) = self.commit_anchor.clone() {
                if let (Some(anchor_index), Some(clicked_index)) = (
                    rows.iter().position(|commit| commit.oid == anchor),
                    rows.iter().position(|commit| commit.oid == oid),
                ) {
                    let (start, end) = if anchor_index <= clicked_index {
                        (anchor_index, clicked_index)
                    } else {
                        (clicked_index, anchor_index)
                    };
                    self.selected_commits = rows[start..=end]
                        .iter()
                        .map(|commit| commit.oid.clone())
                        .collect();
                }
            } else {
                self.selected_commits = vec![oid.clone()];
                self.commit_anchor = Some(oid.clone());
            }
        } else if modifiers.platform || modifiers.control {
            if let Some(index) = self
                .selected_commits
                .iter()
                .position(|commit| commit == &oid)
            {
                self.selected_commits.remove(index);
            } else {
                self.selected_commits.push(oid.clone());
            }
            self.commit_anchor = Some(oid.clone());
        } else {
            self.selected_commits = vec![oid.clone()];
            self.commit_anchor = Some(oid.clone());
        }

        match self.selected_commits.len() {
            0 => self.selected_commit = None,
            1 => {
                let only = self.selected_commits[0].clone();
                self.select_commit(only, cx);
                return;
            }
            _ => {
                self.selected_commit = None;
                let oids = self.selected_commits.clone();
                if let Some((host, root)) = self.checkout() {
                    self.service.update(cx, |service, cx| {
                        service.load_batch_patch(host, root, oids, cx);
                    });
                }
            }
        }
        cx.notify();
    }

    /// Drop the multi-commit selection.
    pub fn clear_commit_selection(&mut self, cx: &mut Context<Self>) {
        self.selected_commits.clear();
        self.commit_anchor = None;
        self.selected_commit = None;
        cx.notify();
    }

    /// Keys typed while the panel itself has focus filter the active list.
    /// Returns `true` when the event was consumed.
    pub fn handle_history_filter_key(
        &mut self,
        event: &gpui::KeyDownEvent,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.branch_name.is_some() || !self.focus.is_focused(window) {
            return false;
        }
        let target = match self.section {
            GitSection::History => &mut self.history_filter,
            GitSection::Changes => &mut self.changes_filter,
            _ => return false,
        };
        let key = event.keystroke.key.as_str();
        match key {
            "backspace" => {
                target.pop();
            }
            "escape" => target.clear(),
            "space" => target.push(' '),
            _ if key.chars().count() == 1
                && !event.keystroke.modifiers.control
                && !event.keystroke.modifiers.alt
                && !event.keystroke.modifiers.platform =>
            {
                target.push_str(key);
            }
            _ => return false,
        }
        cx.notify();
        true
    }

    /// Open the tag-name field for a commit and focus it.
    pub fn start_tag(&mut self, oid: String, window: &mut Window, cx: &mut Context<Self>) {
        let theme = self.theme.clone();
        let accent = self.accent;
        let editor = cx.new(|cx| EditorView::plain(theme, accent, false, cx));
        let focus = editor.read(cx).focus_handle(cx);
        self.tag_name = Some(editor);
        self.tag_target = Some(oid);
        window.focus(&focus, cx);
        cx.notify();
    }

    /// Open the sync preview for a linked worktree against the main worktree.
    pub fn start_worktree_sync(&mut self, target: PathBuf, cx: &mut Context<Self>) {
        let (Some(host), Some(main)) = (
            self.host.clone(),
            self.snapshot(cx)
                .and_then(|snapshot| snapshot.worktrees.first().map(|entry| entry.path.clone())),
        ) else {
            return;
        };
        self.worktree_sync_target = Some(target.clone());
        self.service.update(cx, |service, cx| {
            service.load_worktree_sync(host, target, main, cx);
        });
        cx.notify();
    }

    pub fn cancel_worktree_sync(&mut self, cx: &mut Context<Self>) {
        self.worktree_sync_target = None;
        cx.notify();
    }

    /// Cached preview of a worktree sync (stored under the target's repo key).
    pub fn worktree_sync_preview(
        &self,
        cx: &gpui::App,
        target: &Path,
    ) -> Option<git_core::worktrees::WorktreeSyncPreview> {
        let host = self.host.as_ref()?;
        let key = git_service::RepoKey::new(host.as_ref(), target.to_path_buf());
        let snapshot = self.service.read(cx).snapshot(&key)?;
        snapshot
            .worktree_sync
            .as_ref()
            .map(|preview| (**preview).clone())
    }

    /// Open the remote name/URL field and focus it.
    pub fn start_remote_input(
        &mut self,
        kind: RemoteInputKind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.remote_input.is_none() {
            let theme = self.theme.clone();
            let accent = self.accent;
            self.remote_input = Some(cx.new(|cx| EditorView::plain(theme, accent, false, cx)));
        }
        self.remote_input_kind = Some(kind);
        if let Some(editor) = self.remote_input.clone() {
            editor.update(cx, |editor, cx| editor.set_plain_text("", cx));
            let focus = editor.read(cx).focus_handle(cx);
            window.focus(&focus, cx);
        }
        cx.notify();
    }

    /// Consume the remote field. Returns `false` when no field is open (so the
    /// caller can fall through to the tag/branch/commit input).
    pub fn submit_remote_input(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(editor) = self.remote_input.clone() else {
            return false;
        };
        let text = editor.read(cx).plain_text().trim().to_string();
        match self.remote_input_kind.clone() {
            Some(RemoteInputKind::AddName) => {
                if text.is_empty() {
                    return true;
                }
                self.remote_input_kind = Some(RemoteInputKind::AddUrl(text));
                editor.update(cx, |editor, cx| editor.set_plain_text("", cx));
                let focus = editor.read(cx).focus_handle(cx);
                window.focus(&focus, cx);
            }
            Some(RemoteInputKind::AddUrl(name)) => {
                if text.is_empty() {
                    return true;
                }
                self.remote_input = None;
                self.remote_input_kind = None;
                cx.emit(GitPanelEvent::AddRemote { name, url: text });
            }
            Some(RemoteInputKind::SetUrl(name)) => {
                if text.is_empty() {
                    return true;
                }
                self.remote_input = None;
                self.remote_input_kind = None;
                cx.emit(GitPanelEvent::SetRemoteUrl { name, url: text });
            }
            None => self.remote_input = None,
        }
        cx.notify();
        true
    }

    pub fn cancel_remote_input(&mut self, cx: &mut Context<Self>) {
        self.remote_input = None;
        self.remote_input_kind = None;
        cx.notify();
    }

    /// Remember a non-empty commit message (newest first, deduplicated, capped).
    pub fn remember_message(&mut self, cx: &gpui::App) {
        let text = self.message.read(cx).plain_text().trim().to_string();
        if text.is_empty() {
            return;
        }
        self.message_history.retain(|message| message != &text);
        self.message_history.insert(0, text);
        self.message_history.truncate(10);
    }

    /// After the first snapshot arrives, put something useful on screen: the
    /// newest commit in History, the first changed file in Changes. Runs only
    /// while nothing is selected, so it never fights the user's choice.
    pub fn sync_selection(&mut self, cx: &mut Context<Self>) {
        let Some(snapshot) = self.snapshot(cx) else {
            return;
        };
        // A staged/finished file leaves the list: drop a selection that no longer exists.
        if let Some(selected) = self.selected_change.clone() {
            let still_there = snapshot.changes.iter().any(|change| {
                change.path == selected
                    && if self.selected_change_staged {
                        change.staged.is_some()
                    } else {
                        change.unstaged.is_some()
                    }
            });
            if !still_there {
                self.selected_change = None;
            }
        }
        match self.section {
            GitSection::History
                if self.selected_commit.is_none() && self.selected_commits.is_empty() =>
            {
                if let Some(commit) = snapshot.history.first() {
                    self.select_commit(commit.oid.clone(), cx);
                }
            }
            GitSection::Changes if self.selected_change.is_none() => {
                if let Some(change) = snapshot.changes.first() {
                    let staged = change.staged.is_some();
                    let untracked =
                        change.staged.is_none() && change.unstaged == Some(StatusKind::Untracked);
                    self.select_change(change.path.clone(), staged, untracked, cx);
                }
            }
            GitSection::Branches if self.selected_branch.is_none() => {
                if let Some(branch) = snapshot.branches.first() {
                    self.selected_branch = Some(branch.name.clone());
                }
            }
            GitSection::Worktrees if self.selected_worktree.is_none() => {
                if let Some(worktree) = snapshot.worktrees.first() {
                    self.selected_worktree = Some(worktree.path.clone());
                }
            }
            GitSection::Remotes if self.selected_remote.is_none() => {
                if let Some(remote) = snapshot.remotes.first() {
                    self.selected_remote = Some(remote.name.clone());
                }
            }
            GitSection::Stashes if self.selected_stash.is_none() => {
                if let Some(stash) = snapshot.stashes.first() {
                    let selector = stash.selector.clone();
                    self.selected_stash = Some(selector.clone());
                    if let Some((host, root)) = self.checkout() {
                        self.service.update(cx, |service, cx| {
                            service.load_stash_patch(host, root, selector, cx);
                        });
                    }
                }
            }
            _ => {}
        }
        // The resolver closes as soon as the file is no longer conflicted
        // (resolved by us, by Ours/Theirs, or by an external edit).
        if self.show_conflict {
            let still_conflicted = self.selected_change.as_ref().is_some_and(|path| {
                snapshot.changes.iter().any(|change| {
                    &change.path == path
                        && (change.staged == Some(StatusKind::Conflicted)
                            || change.unstaged == Some(StatusKind::Conflicted))
                })
            });
            if !still_conflicted {
                self.show_conflict = false;
                self.conflict_for = None;
            }
        }
        if self.diff_find_open && !self.diff_find.is_empty() {
            self.recompute_diff_matches(cx);
        }
        self.request_syntax(cx);
    }

    /// Ask the service for the commits of `upstream..HEAD`; the planner opens
    /// when they arrive (`sync_rebase`).
    pub fn start_interactive_rebase(&mut self, upstream: String, cx: &mut Context<Self>) {
        self.rebase_requested = Some(upstream.clone());
        if let Some((host, root)) = self.checkout() {
            self.service.update(cx, |service, cx| {
                service.load_rebase_plan(host, root, upstream, cx);
            });
        }
        cx.notify();
    }

    /// Open the planner once its commit list matches the requested upstream.
    pub fn sync_rebase(&mut self, cx: &mut Context<Self>) {
        let Some(requested) = self.rebase_requested.clone() else {
            return;
        };
        let Some(data) = self.snapshot(cx).and_then(|snapshot| snapshot.rebase) else {
            return;
        };
        if data.upstream != requested {
            return;
        }
        self.rebase_requested = None;
        self.rebase_plan = Some(RebasePlan {
            upstream: requested,
            rows: data
                .commits
                .iter()
                .map(|commit| RebaseRow {
                    oid: commit.oid.clone(),
                    short: commit.short.clone(),
                    summary: commit.summary.clone(),
                    action: RebaseAction::Pick,
                })
                .collect(),
        });
        cx.notify();
    }

    pub fn close_rebase(&mut self, cx: &mut Context<Self>) {
        self.rebase_requested = None;
        self.rebase_plan = None;
        self.push_up_confirm = None;
        cx.notify();
    }

    /// Cycle the action chip (pick → squash → fixup → drop).
    pub fn cycle_rebase_action(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(plan) = self.rebase_plan.as_mut() else {
            return;
        };
        let Some(row) = plan.rows.get_mut(index) else {
            return;
        };
        row.action = row.action.next(index == 0);
        cx.notify();
    }

    /// Move a row up (`delta < 0`) or down in the todo order.
    pub fn move_rebase_row(&mut self, index: usize, delta: isize, cx: &mut Context<Self>) {
        let Some(plan) = self.rebase_plan.as_mut() else {
            return;
        };
        let target = index as isize + delta;
        if target < 0 || target as usize >= plan.rows.len() {
            return;
        }
        plan.rows.swap(index, target as usize);
        cx.notify();
    }

    /// Todo list of the open planner (oldest first).
    pub fn rebase_todo(&self) -> Option<Vec<(String, String)>> {
        self.rebase_plan.as_ref().map(|plan| {
            plan.rows
                .iter()
                .map(|row| (row.action.command().to_string(), row.oid.clone()))
                .collect()
        })
    }

    /// Scope the history list to a branch / tag / commit (`None` = HEAD).
    pub fn scope_history(&mut self, revision: Option<String>, cx: &mut Context<Self>) {
        let Some((host, root)) = self.checkout() else {
            return;
        };
        self.selected_commits.clear();
        self.commit_anchor = None;
        self.selected_commit = None;
        self.service.update(cx, |service, cx| {
            service.load_history_for(host, root, revision, cx);
        });
        cx.notify();
    }

    /// Toggle the three-way resolver for the selected change.
    pub fn toggle_conflict(&mut self, cx: &mut Context<Self>) {
        if self.show_conflict {
            self.show_conflict = false;
            cx.notify();
            return;
        }
        let Some(path) = self.selected_change.clone() else {
            return;
        };
        self.show_conflict = true;
        self.show_blame = false;
        self.show_file_history = false;
        if self.conflict_editor.is_none() {
            let theme = self.theme.clone();
            let accent = self.accent;
            self.conflict_editor = Some(cx.new(|cx| EditorView::plain(theme, accent, false, cx)));
        }
        if let Some((host, root)) = self.checkout() {
            self.service.update(cx, |service, cx| {
                service.load_conflict(host, root, path, cx);
            });
        }
        cx.notify();
    }

    /// Conflict data for `path`, once the service has it.
    fn conflict_data(&self, path: &Path, cx: &gpui::App) -> Option<Arc<git_service::ConflictData>> {
        self.snapshot(cx)?
            .conflict
            .filter(|data| data.path.as_path() == path)
    }

    /// Initialize the resolver once its conflict data arrives.
    pub fn sync_conflict(&mut self, cx: &mut Context<Self>) {
        if !self.show_conflict {
            return;
        }
        let Some(path) = self.selected_change.clone() else {
            return;
        };
        if self.conflict_for.as_deref() == Some(path.as_path()) {
            return;
        }
        let Some(data) = self.conflict_data(&path, cx) else {
            return;
        };
        self.conflict_blocks = git_core::conflict::parse_blocks(&data.working);
        self.conflict_choices = vec![ConflictChoice::Ours; self.conflict_blocks.len()];
        self.conflict_for = Some(path);
        self.rewrite_conflict_editor(cx);
    }

    /// Rebuild the merged text from the working file and the current choices.
    fn rewrite_conflict_editor(&mut self, cx: &mut Context<Self>) {
        let Some(editor) = self.conflict_editor.clone() else {
            return;
        };
        let Some(path) = self.selected_change.clone() else {
            return;
        };
        let Some(data) = self.conflict_data(&path, cx) else {
            return;
        };
        let text = git_core::conflict::resolve(
            &data.working,
            &self.conflict_blocks,
            &self.conflict_choices,
        );
        editor.update(cx, |editor, cx| editor.set_plain_text(text.as_str(), cx));
    }

    pub fn set_conflict_choice(
        &mut self,
        index: usize,
        choice: ConflictChoice,
        cx: &mut Context<Self>,
    ) {
        let Some(slot) = self.conflict_choices.get_mut(index) else {
            return;
        };
        *slot = choice;
        self.rewrite_conflict_editor(cx);
        cx.notify();
    }

    pub fn all_conflict_choices(&mut self, choice: ConflictChoice, cx: &mut Context<Self>) {
        self.conflict_choices.fill(choice);
        self.rewrite_conflict_editor(cx);
        cx.notify();
    }

    /// Write the edited merged text and stage the file.
    pub fn apply_conflict(&mut self, cx: &mut Context<Self>) {
        let (Some(editor), Some(path)) =
            (self.conflict_editor.clone(), self.selected_change.clone())
        else {
            return;
        };
        let content = editor.read(cx).plain_text();
        self.show_conflict = false;
        self.conflict_for = None;
        cx.emit(GitPanelEvent::ResolveConflictContent { path, content });
        cx.notify();
    }

    /// Set (or replace) a Conventional Commit prefix on the message.
    pub fn apply_prefix(&mut self, prefix: &str, cx: &mut Context<Self>) {
        let editor = self.message.clone();
        let text = editor.read(cx).plain_text();
        let body = commit_body(&text).to_string();
        let next = if prefix.is_empty() {
            body
        } else {
            format!("{prefix}: {body}")
        };
        editor.update(cx, |editor, cx| {
            editor.set_plain_text(next.trim_start(), cx)
        });
        cx.notify();
    }

    pub fn set_busy(&mut self, busy: bool, cx: &mut Context<Self>) {
        if self.busy != busy {
            self.busy = busy;
            cx.notify();
        }
    }

    pub fn set_generation_error(&mut self, error: Option<String>, cx: &mut Context<Self>) {
        if self.generation_error != error {
            self.generation_error = error;
            cx.notify();
        }
    }

    /// Arms (or disarms) the two-step discard confirmation.
    pub fn toggle_discard_pending(&mut self, path: &Path, cx: &mut Context<Self>) {
        self.discard_pending = match &self.discard_pending {
            Some(pending) if pending == path => None,
            _ => Some(path.to_path_buf()),
        };
        cx.notify();
    }

    pub fn disarm_discard(&mut self, cx: &mut Context<Self>) {
        if self.discard_pending.take().is_some() {
            cx.notify();
        }
    }

    /// The selected commit detail, if it belongs to the selection.
    pub fn commit_detail(&self, cx: &gpui::App) -> Option<CommitDetail> {
        let snapshot = self.snapshot(cx)?;
        let detail = snapshot.commit?;
        (self.selected_commit.as_deref() == Some(detail.oid.as_str())).then(|| (*detail).clone())
    }

    /// History rows for the list, filtered by the search box.
    pub fn history_rows<'a>(&self, snapshot: &'a RepoSnapshot) -> Vec<&'a GraphCommit> {
        let filter = self.history_filter.trim().to_lowercase();
        snapshot
            .history
            .iter()
            .filter(|commit| {
                filter.is_empty()
                    || commit.summary.to_lowercase().contains(&filter)
                    || commit.short_hash.to_lowercase().contains(&filter)
                    || commit
                        .refs
                        .iter()
                        .any(|reference| reference.to_lowercase().contains(&filter))
            })
            .collect()
    }

    /// Changes split into the staged and unstaged groups. A conflict appears on
    /// both index and worktree sides; show it once (in Changes) instead of twice.
    pub fn change_groups(snapshot: &RepoSnapshot) -> (Vec<WorkingChange>, Vec<WorkingChange>) {
        let staged = snapshot
            .changes
            .iter()
            .filter(|change| {
                change.staged.is_some()
                    && !(change.staged == Some(StatusKind::Conflicted)
                        && change.unstaged == Some(StatusKind::Conflicted))
            })
            .cloned()
            .collect();
        let unstaged = snapshot
            .changes
            .iter()
            .filter(|change| change.unstaged.is_some())
            .cloned()
            .collect();
        (staged, unstaged)
    }

    /// Worktree entries with the current checkout first.
    pub fn worktree_rows(snapshot: &RepoSnapshot, root: Option<&Path>) -> Vec<WorktreeEntry> {
        let mut rows = snapshot.worktrees.as_ref().clone();
        rows.sort_by_key(|entry| Some(entry.path.as_path()) != root);
        rows
    }
}

impl Render for GitPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        view::render(self, window, cx)
    }
}

/// Whether the path is an image the diff view can compare visually.
pub(crate) fn is_image(path: &Path) -> bool {
    image_format(path).is_some()
}

/// Conventional Commit prefixes offered by the composer.
pub(crate) const COMMIT_PREFIXES: [&str; 6] = ["feat", "fix", "refactor", "docs", "test", "chore"];

/// Composer sizing: the pinned minimum, the auto-grow cap, and the slack.
pub const COMPOSER_DEFAULT_HEIGHT: f32 = 64.;
pub const COMPOSER_MAX_HEIGHT: f32 = 420.;
pub(crate) const COMPOSER_GROW_SLACK: f32 = 8.;

/// `feat(ui): x` / `fix: y` → the part after the prefix.
pub(crate) fn commit_body(text: &str) -> &str {
    let trimmed = text.trim_start();
    if let Some((head, rest)) = trimmed.split_once(": ") {
        let base = head.split('(').next().unwrap_or(head);
        let valid = !base.is_empty()
            && base.len() <= 12
            && base.chars().all(|ch| ch.is_ascii_lowercase())
            && head.chars().all(|ch| {
                ch.is_ascii_lowercase()
                    || ch.is_ascii_digit()
                    || ch == '('
                    || ch == ')'
                    || ch == '-'
                    || ch == '_'
            });
        if valid {
            return rest;
        }
    }
    trimmed
}

/// The prefix currently applied to a message, if it is one we know.
pub(crate) fn active_prefix(text: &str) -> Option<&str> {
    let trimmed = text.trim_start();
    let (head, _) = trimmed.split_once(": ")?;
    let head = head.split('(').next().unwrap_or(head).trim();
    COMMIT_PREFIXES
        .iter()
        .copied()
        .find(|prefix| *prefix == head)
}

/// Extension → GPUI image format (the decoder lives in GPUI's asset system).
pub(crate) fn image_format(path: &Path) -> Option<gpui::ImageFormat> {
    let extension = path.extension()?.to_str()?.to_ascii_lowercase();
    Some(match extension.as_str() {
        "png" => gpui::ImageFormat::Png,
        "jpg" | "jpeg" => gpui::ImageFormat::Jpeg,
        "gif" => gpui::ImageFormat::Gif,
        "webp" => gpui::ImageFormat::Webp,
        "bmp" => gpui::ImageFormat::Bmp,
        "ico" => gpui::ImageFormat::Ico,
        "tif" | "tiff" => gpui::ImageFormat::Tiff,
        "svg" => gpui::ImageFormat::Svg,
        _ => return None,
    })
}
