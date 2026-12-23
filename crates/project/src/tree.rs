//! The project file tree: lazy directory reads, gitignore matching and natural ordering.

use anyhow::{Context as _, Result};
use host::{Host, LocalHost};
use ignore::gitignore::{Gitignore, GitignoreBuilder};
use std::cell::RefCell;
use std::cmp::Ordering;
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// paths cannot be confused by the workspace shell.
#[derive(Clone)]
pub struct ProjectSource {
    host: Arc<dyn Host>,
    root: PathBuf,
    restored: bool,
}

impl ProjectSource {
    pub fn local(root: PathBuf) -> Self {
        Self {
            host: LocalHost::shared(),
            root,
            restored: false,
        }
    }

    pub fn new(host: Arc<dyn Host>, root: PathBuf) -> Self {
        Self {
            host,
            root,
            restored: false,
        }
    }

    /// Restore from the root we saved ourselves at the previous shutdown. Since root is exactly the spelling returned by the host,
    /// don't re-ask for the canonical spelling or directory check when opening (so startup doesn't stall).
    pub fn restored(host: Arc<dyn Host>, root: PathBuf) -> Self {
        Self {
            host,
            root,
            restored: true,
        }
    }

    /// Whether this is a restore from a saved root (i.e., we may open without asking the host).
    pub fn is_restored(&self) -> bool {
        self.restored
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn host(&self) -> &Arc<dyn Host> {
        &self.host
    }

    pub fn into_parts(self) -> (Arc<dyn Host>, PathBuf) {
        (self.host, self.root)
    }

    pub fn into_parts_with_trust(self) -> (Arc<dyn Host>, PathBuf, bool) {
        (self.host, self.root, self.restored)
    }
}

/// One directory entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub path: PathBuf,
    pub name: String,
    pub is_dir: bool,
    /// Whether it's gitignored (shown dimmed in the tree; `.git` isn't enumerated, so always false).
    pub ignored: bool,
}

/// One project's file tree (root + gitignore matcher).
pub struct Worktree {
    pub(crate) host: Arc<dyn Host>,
    pub(crate) root: PathBuf,
    /// For lazy restore at startup, **start empty and replace later** (`.gitignore` loading is
    /// finished before opening. Worktree is `Rc` and main-thread-only, so interior mutability is enough).
    ignore: RefCell<Gitignore>,
}

impl Worktree {
    /// Open the root and load the `.gitignore` directly under it.
    pub fn new(root: impl AsRef<Path>) -> Result<Worktree> {
        Self::with_host(LocalHost::shared(), root)
    }

    /// Open the root on a host.
    pub fn with_host(host: Arc<dyn Host>, root: impl AsRef<Path>) -> Result<Worktree> {
        let root = host.canonicalize(root.as_ref())?;
        anyhow::ensure!(
            host.metadata(&root)?.is_dir,
            "not a directory: {}",
            root.display()
        );

        let mut builder = GitignoreBuilder::new(&root);
        let ignore_path = root.join(".gitignore");
        // Add each line read from the host to the matcher.
        if let Ok(contents) = host.read_file(&ignore_path) {
            if let Ok(contents) = String::from_utf8(contents.bytes) {
                for line in contents.lines() {
                    let _invalid_pattern = builder.add_line(Some(ignore_path.clone()), line);
                }
            }
        }
        let ignore = builder.build().unwrap_or_else(|_| Gitignore::empty());

        Ok(Worktree {
            host,
            root,
            ignore: RefCell::new(ignore),
        })
    }

    /// Open the given root **as-is, trusting it** (for startup restore).
    ///
    /// [`Self::with_host`] makes three round trips to the host: canonical spelling of root, directory check, and `.gitignore`
    /// loading. The root passed during restore is exactly the spelling the host returned last time,
    /// so there's no need to ask again. Ignore rules start empty, so put them back with [`Self::set_ignore_source`].
    pub fn trusted(host: Arc<dyn Host>, root: PathBuf) -> Worktree {
        Worktree {
            host,
            root,
            ignore: RefCell::new(Gitignore::empty()),
        }
    }

    /// Rebuild ignore rules from the contents of `.gitignore` (insert content read in the background later).
    pub fn set_ignore_source(&self, contents: &str) {
        let ignore_path = self.root.join(".gitignore");
        let mut builder = GitignoreBuilder::new(&self.root);
        for line in contents.lines() {
            let _invalid_pattern = builder.add_line(Some(ignore_path.clone()), line);
        }
        if let Ok(ignore) = builder.build() {
            *self.ignore.borrow_mut() = ignore;
        }
    }

    pub fn host(&self) -> &Arc<dyn Host> {
        &self.host
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Root directory name (used for the rail / project name).
    pub fn name(&self) -> String {
        self.root
            .file_name()
            .map(|name| name.to_string_lossy().to_string())
            .unwrap_or_else(|| self.root.display().to_string())
    }

    /// Enumerate immediate children of the root.
    pub fn read_root(&self) -> Result<Vec<Entry>> {
        let root = self.root.clone();
        self.read_dir(&root)
    }

    /// Recursively enumerate all files under the root (respecting gitignore, excluding `.git`). For the file finder.
    /// Each item is (absolute path, root-relative display string). Truncated at `limit` items.
    pub fn all_files(&self, limit: usize) -> Vec<(PathBuf, String)> {
        all_files_on(self.host.as_ref(), &self.root, limit)
    }

    /// Enumerate an arbitrary directory (for browsing outside the root, e.g., into a neighboring repo).
    /// Under the root, delegate to [`Self::read_dir`] (gitignore-aware). Outside the root, don't apply gitignore
    /// (the root's matcher only applies to its subtree); exclude `.git` and hidden files, return directories first, then name order.
    pub fn read_any_dir(&self, dir: &Path) -> Result<Vec<Entry>> {
        read_any_dir_on(self.host.as_ref(), &self.root, &self.ignore.borrow(), dir)
    }

    /// Whether a path is gitignored (for filtering watch-event noise. If directory status is unknown, treat as false and ask).
    /// Watch paths come from files under ignored directories (`target/debug/x.d`), so walk parents too.
    /// `matched_path_or_any_parents` panics on paths outside the root, so check subtree membership first.
    pub fn is_ignored(&self, path: &Path) -> bool {
        if !path.starts_with(&self.root) {
            return false;
        }
        let ignore = self.ignore.borrow();
        ignore.matched_path_or_any_parents(path, false).is_ignore()
            || ignore.matched_path_or_any_parents(path, true).is_ignore()
    }

    /// Snapshot of ignore rules. Since `Worktree` is `Rc` and can't be sent to a background thread,
    /// take `host` + `root` + this snapshot when dispatching remote tree reads to the background.
    pub fn ignore_snapshot(&self) -> Gitignore {
        self.ignore.borrow().clone()
    }

    /// Enumerate immediate children of `dir` (excluding `.git`. Gitignored entries are **not excluded** but shown dimmed with `ignored=true`.
    /// Like VSCode: "ignored files are visible but faint" = git-tracked status is obvious at a glance. Directories first, then name order.)
    pub fn read_dir(&self, dir: &Path) -> Result<Vec<Entry>> {
        read_dir_on(self.host.as_ref(), &self.ignore.borrow(), dir)
    }
}

/// Body of [`Worktree::read_dir`] (callable from a background thread without a `Worktree`).
pub fn read_dir_on(host: &dyn Host, ignore: &Gitignore, dir: &Path) -> Result<Vec<Entry>> {
    let mut entries = Vec::new();
    for dir_entry in host.read_dir(dir)? {
        let name = dir_entry.name;
        if name == ".git" {
            continue;
        }
        let path = dir_entry.path;
        let is_dir = dir_entry.is_dir;
        let ignored = ignore.matched(&path, is_dir).is_ignore();
        entries.push(Entry {
            path,
            name,
            is_dir,
            ignored,
        });
    }
    sort_entries(&mut entries);
    Ok(entries)
}

/// Body of [`Worktree::read_any_dir`] (callable from a background thread without a `Worktree`).
pub fn read_any_dir_on(
    host: &dyn Host,
    root: &Path,
    ignore: &Gitignore,
    dir: &Path,
) -> Result<Vec<Entry>> {
    if dir.starts_with(root) {
        return read_dir_on(host, ignore, dir);
    }
    let mut entries = Vec::new();
    for dir_entry in host.read_dir(dir)? {
        let name = dir_entry.name;
        if name == ".git" || name.starts_with('.') {
            continue;
        }
        let path = dir_entry.path;
        let is_dir = dir_entry.is_dir;
        entries.push(Entry {
            path,
            name,
            is_dir,
            ignored: false,
        });
    }
    sort_entries(&mut entries);
    Ok(entries)
}

fn sort_entries(entries: &mut [Entry]) {
    entries.sort_by(|a, b| {
        b.is_dir
            .cmp(&a.is_dir)
            .then_with(|| natural_name_cmp(&a.name, &b.name))
    });
}

/// Natural ordering of names (D16). Digit runs are compared numerically (`file2` < `file10`, `9` < `99` < `100`),
/// letters are compared case-insensitively. Equal numbers are ordered by fewer leading zeros, with the original spelling as
/// the final tie-break (a total order so the order doesn't shift on every reload).
pub fn natural_name_cmp(left: &str, right: &str) -> Ordering {
    let (mut left_rest, mut right_rest) = (left, right);
    while let (Some(left_char), Some(right_char)) =
        (left_rest.chars().next(), right_rest.chars().next())
    {
        if left_char.is_ascii_digit() && right_char.is_ascii_digit() {
            let left_end = digit_run_end(left_rest);
            let right_end = digit_run_end(right_rest);
            let ordering = compare_digit_runs(&left_rest[..left_end], &right_rest[..right_end]);
            if ordering.is_ne() {
                return ordering;
            }
            left_rest = &left_rest[left_end..];
            right_rest = &right_rest[right_end..];
            continue;
        }
        let ordering = left_char.to_lowercase().cmp(right_char.to_lowercase());
        if ordering.is_ne() {
            return ordering;
        }
        left_rest = &left_rest[left_char.len_utf8()..];
        right_rest = &right_rest[right_char.len_utf8()..];
    }
    // One run exhausted = the shorter one comes first. Both exhausted = decide by original spelling.
    left_rest
        .len()
        .cmp(&right_rest.len())
        .then_with(|| left.cmp(right))
}

/// End (byte offset) of the run of ASCII digits at the start.
fn digit_run_end(text: &str) -> usize {
    text.find(|character: char| !character.is_ascii_digit())
        .unwrap_or(text.len())
}

/// Compare two digit runs as numbers (no digit limit = works even beyond u64).
fn compare_digit_runs(left: &str, right: &str) -> Ordering {
    let left_digits = left.trim_start_matches('0');
    let right_digits = right.trim_start_matches('0');
    left_digits
        .len()
        .cmp(&right_digits.len())
        .then_with(|| left_digits.cmp(right_digits))
        .then_with(|| left.len().cmp(&right.len()))
}

/// Directory → list of immediate children. The cache shape the explorer renders from.
pub type DirListings = HashMap<PathBuf, Vec<Entry>>;

/// Enumerate multiple directories at once (for rebuilding the explorer tree; intended for background threads).
///
/// A failure for an individual directory (deleted, permissions) becomes an empty list (same as the old display).
/// **Only an unreadable root returns `Err`** — that signals a dropped connection, and blanking the tree with that result
/// is worse than keeping what we already show.
pub fn read_listings_on(
    host: &dyn Host,
    root: &Path,
    ignore: &Gitignore,
    directories: &[PathBuf],
) -> Result<DirListings> {
    let mut listings = DirListings::with_capacity(directories.len());
    for directory in directories {
        match read_any_dir_on(host, root, ignore, directory) {
            Ok(entries) => {
                listings.insert(directory.clone(), entries);
            }
            Err(error) if directory == root => {
                return Err(error)
                    .with_context(|| format!("can't enumerate root: {}", root.display()));
            }
            Err(_unreadable) => {
                listings.insert(directory.clone(), Vec::new());
            }
        }
    }
    Ok(listings)
}

/// Direct-host version of [`Worktree::all_files`] (for background threads; Worktree is Rc and not Send).
/// Root-relative display string (`/` separators) for display and filtering.
///
/// This string appears in ⌘P filtering, tab labels, and search-result headings.
fn relative_display(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

pub fn all_files_on(host: &dyn Host, root: &Path, limit: usize) -> Vec<(PathBuf, String)> {
    let mut files = host
        .list_files(root, limit)
        .unwrap_or_default()
        .into_iter()
        .map(|path| {
            let relative = relative_display(path.strip_prefix(root).unwrap_or(&path));
            (path, relative)
        })
        .collect::<Vec<_>>();
    // Same natural order as the tree (`item2` < `item10`, D16). This matches ⌘P's empty-query ordering.
    files.sort_by(|a, b| natural_name_cmp(&a.1, &b.1));
    files
}

/// ⌘P's second pass (D19): collect files [`all_files_on`] didn't return (mostly gitignored ones),
/// **shallowest first** (breadth-first), up to `limit`. `listed` = paths from the first pass (excluded).
///
/// Walking deep into huge ignored folders like `node_modules` / `target` with equal weight uses up the limit before reaching
/// "occasionally needed" files like those directly under `build/` or `.env`, so we go by depth.
/// Don't follow `.git` or symlinks (avoid cycles). Local only.
pub fn ignored_files_local(
    root: &Path,
    listed: &HashSet<PathBuf>,
    limit: usize,
) -> Vec<(PathBuf, String)> {
    let mut found = Vec::new();
    let mut queue = VecDeque::from([root.to_path_buf()]);
    while let Some(directory) = queue.pop_front() {
        let Ok(entries) = std::fs::read_dir(&directory) else {
            continue; // skip unreadable folders (permissions, etc.)
        };
        let mut entries = entries.flatten().collect::<Vec<_>>();
        entries.sort_by(|left, right| {
            natural_name_cmp(
                &left.file_name().to_string_lossy(),
                &right.file_name().to_string_lossy(),
            )
        });
        for entry in entries {
            if entry.file_name() == ".git" {
                continue;
            }
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            let path = entry.path();
            if kind.is_dir() {
                queue.push_back(path);
            } else if kind.is_file() && !listed.contains(&path) {
                let relative = relative_display(path.strip_prefix(root).unwrap_or(&path));
                found.push((path, relative));
                if found.len() >= limit {
                    return found;
                }
            }
        }
    }
    found
}

#[cfg(test)]
mod tests;
