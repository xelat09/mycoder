//! Workspace-independent Explorer model and interaction Entity.

use gpui::{
    div, Context, EventEmitter, FocusHandle, IntoElement, Pixels, Point, Render, SharedString,
    Window,
};
use project::file_operations::FileOperationHistory;
use project::{DirListings, Worktree};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

#[derive(Clone)]
pub struct TreeRow {
    pub path: PathBuf,
    pub name: SharedString,
    pub is_dir: bool,
    pub depth: usize,
    pub is_expanded: bool,
    pub ignored: bool,
}

#[derive(Clone)]
pub struct ContextMenu {
    pub path: PathBuf,
    pub is_dir: bool,
    /// Clicked outside a row (in the margin). `path` is the contextual folder of that view (tree = root, columns =
    /// that level, icons = current folder, same as the D&D margin), and the menu contains only operations inside the folder
    /// (create new, show in Finder, etc.). Operations on the item itself, such as rename or move to trash, are
    /// not shown (do not let the tree margin delete the root folder).
    pub background: bool,
    pub position: Point<Pixels>,
}

/// Confirmation for "Discard changes" (an irreversible operation, so ask once after the click, D16).
#[derive(Clone)]
pub struct DiscardConfirm {
    pub path: PathBuf,
    /// The git state at the time of the click. Explain in the body that untracked files and files that were only added
    /// (with no git state to restore to) will be moved to the trash.
    pub status: project::StatusKind,
}

#[derive(Clone)]
pub struct Naming {
    pub kind: NamingKind,
    pub parent: PathBuf,
    pub target: Option<PathBuf>,
    pub value: String,
    pub focus: FocusHandle,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum NamingKind {
    NewFile,
    NewDir,
    Rename,
}

impl Naming {
    /// Where to insert the input row in the tree (the form passed to [`tree_display_rows`]).
    pub fn placement(&self) -> NamingPlacement<'_> {
        NamingPlacement {
            kind: self.kind,
            parent: &self.parent,
            target: self.target.as_deref(),
        }
    }
}

/// Placement of the inline naming input row. For a new item, immediately after the parent folder (at the top if the parent is the root);
/// for a rename, it appears in place of the target row.
#[derive(Clone, Copy, Debug)]
pub struct NamingPlacement<'a> {
    pub kind: NamingKind,
    pub parent: &'a Path,
    pub target: Option<&'a Path>,
}

/// One row actually laid out in the tree (D25: count the layout first, since only the visible range is drawn).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TreeDisplayRow {
    /// Index into [`ExplorerProject::rows`].
    Entry(usize),
    /// The inline naming input row.
    Naming { depth: usize },
}

/// The order of tree rows (after inserting the naming input row). Performs no I/O.
pub fn tree_display_rows(
    rows: &[TreeRow],
    naming: Option<NamingPlacement<'_>>,
    root: &Path,
) -> Vec<TreeDisplayRow> {
    let creating = naming.filter(|naming| naming.kind != NamingKind::Rename);
    let renaming = naming
        .filter(|naming| naming.kind == NamingKind::Rename)
        .and_then(|naming| naming.target);
    let mut display = Vec::with_capacity(rows.len() + 1);
    if creating.is_some_and(|naming| naming.parent == root) {
        display.push(TreeDisplayRow::Naming { depth: 0 });
    }
    for (index, row) in rows.iter().enumerate() {
        if renaming == Some(row.path.as_path()) {
            display.push(TreeDisplayRow::Naming { depth: row.depth });
            continue;
        }
        display.push(TreeDisplayRow::Entry(index));
        if row.is_dir && creating.is_some_and(|naming| naming.parent == row.path) {
            display.push(TreeDisplayRow::Naming {
                depth: row.depth + 1,
            });
        }
    }
    display
}

/// The row used to measure horizontal scroll width (D25). With virtualization only visible rows are drawn, so
/// pick the single row with the largest "indent + name length" to measure (one indent level ≈ 2 characters;
/// non-ASCII characters count as 2). `None` if there are no rows.
pub fn widest_display_row(rows: &[TreeRow], display: &[TreeDisplayRow]) -> Option<usize> {
    display
        .iter()
        .enumerate()
        .max_by_key(|(_, row)| match row {
            TreeDisplayRow::Entry(index) => rows.get(*index).map_or(0, |row| {
                row.depth * 2
                    + row
                        .name
                        .chars()
                        .map(|character| if character.is_ascii() { 1 } else { 2 })
                        .sum::<usize>()
            }),
            TreeDisplayRow::Naming { depth } => depth * 2 + 24,
        })
        .map(|(index, _)| index)
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ViewMode {
    Tree,
    Columns,
    Icons,
}

/// Per-Project tree/navigation state. Filesystem reads happen only via `refresh` (synchronous) or
/// `directories_to_read` → [`project::read_listings_on`] in the background → `apply_listings` (asynchronous).
/// Building rows itself performs no I/O.
pub struct ExplorerProject {
    pub expanded: HashSet<PathBuf>,
    pub rows: Vec<TreeRow>,
    pub selected: Option<PathBuf>,
    pub current_dir: Option<PathBuf>,
    /// Undo history for file operations in this project (⌘Z, H30). Kept in memory only.
    pub history: FileOperationHistory,
    /// Recently opened files (newest first, used for ⌘P ordering, D19). Kept in memory only. On startup or
    /// project switch, tabs reopened are added "at the oldest position if not already present" (so the real newest-first order is not disturbed).
    recent: Vec<PathBuf>,
    dir_listings: RefCell<DirListings>,
    /// Generation counter for background rebuilds, preventing stale read results from overwriting newer state.
    refresh_generation: u64,
}

impl Default for ExplorerProject {
    fn default() -> Self {
        Self {
            expanded: HashSet::new(),
            rows: Vec::new(),
            selected: None,
            current_dir: None,
            history: FileOperationHistory::default(),
            recent: Vec::new(),
            dir_listings: RefCell::new(HashMap::new()),
            refresh_generation: 0,
        }
    }
}

impl ExplorerProject {
    /// Synchronous version: read and apply in one go. For local use (finishes instantly). For remote, each directory
    /// costs an SSH round trip, so the controller sends only the read to the background.
    pub fn refresh(&mut self, worktree: &Worktree) {
        let root = worktree.root().to_path_buf();
        let mut listings = DirListings::new();
        for directory in self.directories_to_read(&root) {
            listings.insert(
                directory.clone(),
                worktree.read_any_dir(&directory).unwrap_or_default(),
            );
        }
        self.apply_listings(&root, listings);
    }

    /// Directories needed for display (root, expanded ones, and ancestors in a column chain). Performs no I/O.
    pub fn directories_to_read(&self, root: &Path) -> Vec<PathBuf> {
        let mut directories = self.expanded.iter().cloned().collect::<Vec<_>>();
        directories.push(root.to_path_buf());
        if let Some(current) = &self.current_dir {
            // Finder-style column view draws one column per directory from root → current.
            // Caching only `current` leaves intermediate columns as cache misses at depth 2 or more,
            // making only the selected level look transparent. While keeping the contract of no I/O during render,
            // load all ancestors needed for display together at refresh time.
            let mut directory = current.as_path();
            loop {
                directories.push(directory.to_path_buf());
                if directory == root {
                    break;
                }
                let Some(parent) = directory.parent() else {
                    break;
                };
                if parent.starts_with(root) || parent == root {
                    directory = parent;
                } else {
                    // Browsing outside root does not build a column chain, so `current` alone is enough.
                    break;
                }
            }
        }
        directories.sort();
        directories.dedup();
        directories
    }

    /// Apply read results and rebuild rows. Performs no I/O.
    pub fn apply_listings(&mut self, root: &Path, listings: DirListings) {
        *self.dir_listings.borrow_mut() = listings;
        self.rebuild_rows(root);
    }

    /// Rebuild rows from the local cache only (for immediate expand/collapse feedback).
    /// Directories not yet read stay empty until the read arrives.
    pub fn rebuild_rows(&mut self, root: &Path) {
        let mut rows = Vec::new();
        {
            let listings = self.dir_listings.borrow();
            build_rows(&listings, root, 0, &self.expanded, &mut rows);
        }
        self.rows = rows;
    }

    /// Start one background rebuild. Check the returned generation with [`Self::is_latest_refresh`] before applying
    /// (only the most recently started one is adopted, preventing an older expansion state from winning due to reordering).
    pub fn begin_refresh(&mut self) -> u64 {
        self.refresh_generation += 1;
        self.refresh_generation
    }

    pub fn is_latest_refresh(&self, generation: u64) -> bool {
        self.refresh_generation == generation
    }

    /// How many "recently opened files" to remember.
    pub const RECENT_LIMIT: usize = 20;

    /// Remember that a file was opened (a tab was selected). Move the same file back to the front.
    pub fn note_opened(&mut self, path: &Path) {
        self.recent.retain(|recent| recent != path);
        self.recent.insert(0, path.to_path_buf());
        self.recent.truncate(Self::RECENT_LIMIT);
    }

    /// Remember a reopened tab (startup restore or project switch). If not present, add it at the oldest position
    /// and do not change the order of existing entries.
    pub fn note_reopened(&mut self, path: &Path) {
        if self.recent.len() < Self::RECENT_LIMIT
            && !self.recent.iter().any(|recent| recent == path)
        {
            self.recent.push(path.to_path_buf());
        }
    }

    /// Recently opened files (newest first).
    pub fn recent_files(&self) -> &[PathBuf] {
        &self.recent
    }

    /// Render-safe cache lookup. Missing directories are empty until the controller refreshes.
    pub fn listed_dir(&self, dir: &Path) -> Vec<project::Entry> {
        self.dir_listings
            .borrow()
            .get(dir)
            .cloned()
            .unwrap_or_default()
    }

    /// Reveal `path` in the tree: select it and expand every ancestor folder inside `root`.
    /// Returns whether `expanded` changed (the caller rebuilds rows only then). Paths outside the
    /// project (or the root itself) cannot be rows, so they are left alone.
    pub fn reveal_in_tree(&mut self, root: &Path, path: &Path) -> bool {
        if path == root || !path.starts_with(root) {
            return false;
        }
        self.selected = Some(path.to_path_buf());
        let mut changed = false;
        let mut ancestor = path.parent();
        while let Some(directory) = ancestor {
            if directory == root || !directory.starts_with(root) {
                break;
            }
            changed |= self.expanded.insert(directory.to_path_buf());
            ancestor = directory.parent();
        }
        changed
    }

    /// Reveal `path` in column / icon view: select it and make its containing folder the current
    /// one (`None` = project root). Returns whether `current_dir` changed (the caller rebuilds rows
    /// only then). Paths outside the project (or the root itself) are left alone.
    pub fn reveal_in_folder(&mut self, root: &Path, path: &Path) -> bool {
        if path == root || !path.starts_with(root) {
            return false;
        }
        self.selected = Some(path.to_path_buf());
        let parent = path.parent().unwrap_or(root);
        let desired = if parent == root {
            None
        } else {
            Some(parent.to_path_buf())
        };
        if self.current_dir == desired {
            return false;
        }
        self.current_dir = desired;
        true
    }

    /// Layout index of `path` in the tree (after splicing the inline naming row), for scrolling.
    /// `None` when the path is not currently a row (collapsed ancestor, stale cache, outside the tree).
    pub fn display_index_of(
        &self,
        path: &Path,
        naming: Option<NamingPlacement<'_>>,
        root: &Path,
    ) -> Option<usize> {
        tree_display_rows(&self.rows, naming, root)
            .into_iter()
            .position(|display| match display {
                TreeDisplayRow::Entry(index) => {
                    self.rows.get(index).is_some_and(|row| row.path == path)
                }
                TreeDisplayRow::Naming { .. } => false,
            })
    }
}

fn build_rows(
    listings: &DirListings,
    dir: &Path,
    depth: usize,
    expanded: &HashSet<PathBuf>,
    rows: &mut Vec<TreeRow>,
) {
    let Some(entries) = listings.get(dir) else {
        return;
    };
    for entry in entries {
        let is_expanded = entry.is_dir && expanded.contains(&entry.path);
        rows.push(TreeRow {
            path: entry.path.clone(),
            name: entry.name.clone().into(),
            is_dir: entry.is_dir,
            depth,
            is_expanded,
            ignored: entry.ignored,
        });
        if is_expanded {
            build_rows(listings, &entry.path, depth + 1, expanded, rows);
        }
    }
}

pub enum ExplorerEvent {
    OpenPath(PathBuf),
    FilesChanged,
    Focus,
}

/// Explorer interaction state. Rendering can be migrated independently without changing ownership.
pub struct Explorer {
    view: ViewMode,
    context_menu: Option<ContextMenu>,
    naming: Option<Naming>,
    discard_confirm: Option<DiscardConfirm>,
}

impl Explorer {
    pub fn new(view: ViewMode) -> Self {
        Self {
            view,
            context_menu: None,
            naming: None,
            discard_confirm: None,
        }
    }

    pub fn discard_confirm(&self) -> Option<DiscardConfirm> {
        self.discard_confirm.clone()
    }

    pub fn set_discard_confirm(&mut self, confirm: Option<DiscardConfirm>, cx: &mut Context<Self>) {
        self.discard_confirm = confirm;
        cx.notify();
    }

    pub fn view(&self) -> ViewMode {
        self.view
    }

    pub fn set_view(&mut self, view: ViewMode, cx: &mut Context<Self>) {
        self.view = view;
        cx.notify();
    }

    pub fn context_menu(&self) -> Option<ContextMenu> {
        self.context_menu.clone()
    }

    pub fn show_context_menu(&mut self, menu: ContextMenu, cx: &mut Context<Self>) {
        self.context_menu = Some(menu);
        cx.notify();
    }

    pub fn hide_context_menu(&mut self, cx: &mut Context<Self>) {
        self.context_menu = None;
        cx.notify();
    }

    pub fn naming(&self) -> Option<Naming> {
        self.naming.clone()
    }

    pub fn set_naming(&mut self, naming: Naming, cx: &mut Context<Self>) {
        self.naming = Some(naming);
        cx.notify();
    }

    pub fn take_naming(&mut self, cx: &mut Context<Self>) -> Option<Naming> {
        let naming = self.naming.take();
        cx.notify();
        naming
    }

    pub fn update_naming(&mut self, update: impl FnOnce(&mut Naming), cx: &mut Context<Self>) {
        if let Some(naming) = &mut self.naming {
            update(naming);
            cx.notify();
        }
    }
}

impl EventEmitter<ExplorerEvent> for Explorer {}

impl Render for Explorer {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_directory_cache_is_render_safe() {
        let project = ExplorerProject::default();
        assert!(project.listed_dir(Path::new("/missing")).is_empty());
    }

    #[test]
    fn reveal_in_tree_expands_only_ancestors_inside_the_root() {
        let root = Path::new("/p");
        let file = Path::new("/p/src/nested/main.rs");
        let mut project = ExplorerProject::default();
        assert!(project.reveal_in_tree(root, file));
        assert_eq!(project.selected.as_deref(), Some(file));
        assert!(project.expanded.contains(Path::new("/p/src")));
        assert!(project.expanded.contains(Path::new("/p/src/nested")));
        assert!(!project.expanded.contains(root), "the root is not a row");
        assert!(
            !project.reveal_in_tree(root, file),
            "already expanded = no rebuild"
        );

        // Root and outside paths cannot be rows (and must not move the selection).
        assert!(!project.reveal_in_tree(root, root));
        assert!(!project.reveal_in_tree(root, Path::new("/other/file.rs")));
        assert_eq!(project.selected.as_deref(), Some(file));
    }

    #[test]
    fn reveal_in_folder_follows_the_file() {
        let root = Path::new("/p");
        let mut project = ExplorerProject::default();
        let file = Path::new("/p/a/b.txt");
        assert!(project.reveal_in_folder(root, file));
        assert_eq!(project.selected.as_deref(), Some(file));
        assert_eq!(project.current_dir.as_deref(), Some(Path::new("/p/a")));
        assert!(!project.reveal_in_folder(root, file), "no rebuild");

        // A file directly under the root means "root" (None).
        assert!(project.reveal_in_folder(root, Path::new("/p/c.txt")));
        assert_eq!(project.current_dir, None);
        assert_eq!(
            project.selected.as_deref(),
            Some(Path::new("/p/c.txt")),
            "selection moves even without a folder change"
        );
        assert!(!project.reveal_in_folder(root, Path::new("/elsewhere/c.txt")));
        assert_eq!(project.selected.as_deref(), Some(Path::new("/p/c.txt")));
    }

    fn row(path: &str, depth: usize, is_dir: bool) -> TreeRow {
        TreeRow {
            path: PathBuf::from(path),
            name: SharedString::from(
                Path::new(path)
                    .file_name()
                    .map(|name| name.to_string_lossy().to_string())
                    .unwrap_or_default(),
            ),
            is_dir,
            depth,
            is_expanded: is_dir,
            ignored: false,
        }
    }

    #[test]
    fn recent_files_keep_the_newest_first_without_duplicates() {
        let mut project = ExplorerProject::default();
        for name in ["a.rs", "b.rs", "a.rs"] {
            project.note_opened(Path::new(name));
        }
        assert_eq!(
            project.recent_files(),
            &[PathBuf::from("a.rs"), PathBuf::from("b.rs")]
        );
        for index in 0..ExplorerProject::RECENT_LIMIT + 3 {
            project.note_opened(&PathBuf::from(format!("{index}.rs")));
        }
        assert_eq!(project.recent_files().len(), ExplorerProject::RECENT_LIMIT);

        // Reopened tabs do not disturb the order; if absent, add at the oldest position.
        let mut project = ExplorerProject::default();
        project.note_opened(Path::new("new.rs"));
        project.note_reopened(Path::new("restored.rs"));
        project.note_reopened(Path::new("new.rs"));
        assert_eq!(
            project.recent_files(),
            &[PathBuf::from("new.rs"), PathBuf::from("restored.rs")]
        );
    }

    #[test]
    fn display_rows_splice_the_naming_row() {
        let root = Path::new("/p");
        let rows = vec![
            row("/p/src", 0, true),
            row("/p/src/main.rs", 1, false),
            row("/p/README.md", 0, false),
        ];
        assert_eq!(
            tree_display_rows(&rows, None, root),
            vec![
                TreeDisplayRow::Entry(0),
                TreeDisplayRow::Entry(1),
                TreeDisplayRow::Entry(2)
            ]
        );
        // New (parent = src): an input row one level deeper immediately after the src row.
        let new_in_src = NamingPlacement {
            kind: NamingKind::NewFile,
            parent: Path::new("/p/src"),
            target: None,
        };
        assert_eq!(
            tree_display_rows(&rows, Some(new_in_src), root),
            vec![
                TreeDisplayRow::Entry(0),
                TreeDisplayRow::Naming { depth: 1 },
                TreeDisplayRow::Entry(1),
                TreeDisplayRow::Entry(2)
            ]
        );
        // New (parent = root): at the top.
        let new_at_root = NamingPlacement {
            kind: NamingKind::NewDir,
            parent: root,
            target: None,
        };
        assert_eq!(
            tree_display_rows(&rows, Some(new_at_root), root).first(),
            Some(&TreeDisplayRow::Naming { depth: 0 })
        );
        // Rename: in place of the target row (row count is unchanged).
        let rename = NamingPlacement {
            kind: NamingKind::Rename,
            parent: Path::new("/p/src"),
            target: Some(Path::new("/p/src/main.rs")),
        };
        assert_eq!(
            tree_display_rows(&rows, Some(rename), root),
            vec![
                TreeDisplayRow::Entry(0),
                TreeDisplayRow::Naming { depth: 1 },
                TreeDisplayRow::Entry(2)
            ]
        );
    }

    #[test]
    fn display_index_of_accounts_for_the_naming_row() {
        let root = Path::new("/p");
        let file = Path::new("/p/src/main.rs");
        let project = ExplorerProject {
            rows: vec![
                row("/p/src", 0, true),
                row("/p/src/main.rs", 1, false),
                row("/p/README.md", 0, false),
            ],
            ..ExplorerProject::default()
        };
        assert_eq!(project.display_index_of(file, None, root), Some(1));
        let creating = NamingPlacement {
            kind: NamingKind::NewFile,
            parent: Path::new("/p/src"),
            target: None,
        };
        assert_eq!(
            project.display_index_of(file, Some(creating), root),
            Some(2),
            "the input row below src shifts the file down"
        );
        let renaming = NamingPlacement {
            kind: NamingKind::Rename,
            parent: Path::new("/p/src"),
            target: Some(file),
        };
        assert_eq!(
            project.display_index_of(file, Some(renaming), root),
            None,
            "a rename shows the input row instead of the file row"
        );
        assert_eq!(
            project.display_index_of(Path::new("/p/missing.rs"), None, root),
            None
        );
    }

    #[test]
    fn widest_row_counts_indent_and_wide_characters() {
        let rows = vec![
            row("/p/a_long_file_name.rs", 0, false),
            row("/p/d/e/f/deep.rs", 3, false),
            row("/p/éééééééééé.md", 0, false),
        ];
        let display = tree_display_rows(&rows, None, Path::new("/p"));
        // 19 chars / 3 levels + 7 chars = 13 / 10 non-ASCII chars + 3 = 23 → the last row is the widest.
        assert_eq!(widest_display_row(&rows, &display), Some(2));
        assert_eq!(widest_display_row(&[], &[]), None);
    }

    #[test]
    fn refresh_caches_every_directory_in_column_chain() {
        let root = std::env::temp_dir().join(format!(
            "mycoder_explorer_columns_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("current time")
                .as_nanos()
        ));
        let created_current = root.join("first/second/current");
        std::fs::create_dir_all(&created_current).expect("create the deep directory");
        std::fs::write(created_current.join("leaf.txt"), "test").expect("create the leaf file");
        let worktree = Worktree::new(&root).expect("create the worktree");
        // Worktree normalizes to a real path such as /var → /private/var, so we build `current` with the same
        // root-relative path that the UI holds.
        let first = worktree.root().join("first");
        let second = first.join("second");
        let current = second.join("current");
        let mut project = ExplorerProject {
            current_dir: Some(current.clone()),
            ..ExplorerProject::default()
        };
        project.refresh(&worktree);

        assert_eq!(
            project
                .listed_dir(&first)
                .iter()
                .map(|entry| entry.name.as_str())
                .collect::<Vec<_>>(),
            vec!["second"]
        );
        assert_eq!(
            project
                .listed_dir(&second)
                .iter()
                .map(|entry| entry.name.as_str())
                .collect::<Vec<_>>(),
            vec!["current"]
        );
        assert_eq!(
            project
                .listed_dir(&current)
                .iter()
                .map(|entry| entry.name.as_str())
                .collect::<Vec<_>>(),
            vec!["leaf.txt"]
        );

        std::fs::remove_dir_all(root).expect("remove the test directory");
    }
}
