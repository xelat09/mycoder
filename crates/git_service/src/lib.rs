//! Background Git reads for the whole app.
//!
//! One [`GitService`] owns a slot per repository. Every slot has:
//!
//! - a **generation** and a **cancellation token per read kind**, so a superseded
//!   read neither keeps running nor overwrites newer state;
//! - a **ref stamp** (`git_core::stamp`), so a refresh requested while nothing
//!   ref-facing changed costs a few small file reads instead of subprocesses;
//! - a cached snapshot that views read without touching Git.
//!
//! Views never run Git: they read a snapshot and send intents back to the
//! workspace, which calls this service.

use anyhow::Result;
use git_core::stamp::RefStamp;
use git_core::{
    blame, branches, diff, history, remotes, shelf, stash, status, worktrees, BlameLine,
    BranchEntry, BranchState, CommitDetail, GraphCommit, ShelfEntry, StashEntry, TagEntry,
    WorkingChange, WorktreeEntry,
};
use gpui::{Context, EventEmitter};
use host::Host;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Debounce applied to watcher-driven refreshes. Editor saves arrive in bursts
/// (write + rename + metadata); one read after the burst is enough.
pub const WATCH_DEBOUNCE: Duration = Duration::from_millis(120);
/// How long a ref stamp is trusted before re-asking Git (a missed ref change
/// must not freeze the graph forever).
const STAMP_TRUST: Duration = Duration::from_secs(30);
/// History rows kept in memory per repository.
pub const HISTORY_LIMIT: usize = 200;

/// Identity of one repository inside one host.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct RepoKey {
    pub host_id: String,
    pub root: PathBuf,
}

impl RepoKey {
    pub fn new(host: &dyn Host, root: impl Into<PathBuf>) -> Self {
        Self {
            host_id: host.id().to_string(),
            root: root.into(),
        }
    }
}

/// Everything the Git views display for one repository.
#[derive(Debug, Clone, Default)]
pub struct RepoSnapshot {
    pub root: PathBuf,
    pub branch: BranchState,
    /// Shared with the last read: a snapshot clone is cheap (the view clones one per frame).
    pub changes: Arc<Vec<WorkingChange>>,
    pub history: Arc<Vec<GraphCommit>>,
    /// Revision the history list is scoped to (`None` = HEAD).
    pub history_scope: Option<String>,
    pub branches: Arc<Vec<BranchEntry>>,
    pub tags: Arc<Vec<TagEntry>>,
    pub worktrees: Arc<Vec<WorktreeEntry>>,
    pub stashes: Arc<Vec<StashEntry>>,
    pub shelf: Arc<Vec<ShelfEntry>>,
    pub remotes: Arc<Vec<git_core::remotes::RemoteEntry>>,
    pub github_slug: Option<String>,
    /// Merge / rebase / cherry-pick / revert in progress (conflicts to resolve).
    pub operation: Option<git_core::stamp::Operation>,
    /// Detail of the selected commit (kept while the next one loads).
    pub commit: Option<Arc<CommitDetail>>,
    /// Full patch of [`Self::commit`].
    pub commit_patch: Option<Arc<String>>,
    /// Preview of the selected working-tree file.
    pub file_diff: Option<Arc<FileDiffPreview>>,
    /// Aggregated patch of a multi-commit selection.
    pub batch_patch: Option<Arc<String>>,
    /// Blame of the selected working-tree file.
    pub blame: Option<Arc<BlamePreview>>,
    /// Previewed shelf patch.
    pub shelf_patch: Option<Arc<String>>,
    /// Patch of the selected stash entry.
    pub stash_patch: Option<Arc<StashPatch>>,
    /// Old/new bytes of the selected image.
    pub image_pair: Option<Arc<ImagePair>>,
    /// History of the selected file.
    pub file_history: Option<Arc<FileHistory>>,
    /// Sync preview of a selected linked worktree.
    pub worktree_sync: Option<Arc<worktrees::WorktreeSyncPreview>>,
    /// Candidate commits for an interactive rebase.
    pub rebase: Option<Arc<RebaseData>>,
    /// Three sides of the selected conflicted file.
    pub conflict: Option<Arc<ConflictData>>,
    /// A detail read is in flight (keep the previous content visible).
    pub detail_loading: bool,
    /// A read is in flight (keep the previous rows visible).
    pub loading: bool,
    /// Last failure, cleared by the next successful read.
    pub error: Option<String>,
}

/// Diff shown for one working-tree row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileDiffPreview {
    pub path: PathBuf,
    pub staged: bool,
    pub patch: String,
    /// Context lines the patch was produced with.
    pub context: usize,
}

/// Blame shown for one working-tree file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlamePreview {
    pub path: PathBuf,
    pub lines: Vec<BlameLine>,
}

/// Patch of one stash entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StashPatch {
    pub selector: String,
    pub patch: String,
}

/// Old/new image bytes for the selected working-tree image.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImagePair {
    pub path: PathBuf,
    pub old: Option<Vec<u8>>,
    pub new: Option<Vec<u8>>,
}

/// Commits that touched one file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileHistory {
    pub path: PathBuf,
    pub commits: Vec<GraphCommit>,
}

/// Commits offered to the interactive rebase planner.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RebaseData {
    pub upstream: String,
    pub commits: Vec<git_core::RebaseCommit>,
}

/// The four views of a conflicted file (base / ours / theirs / working text).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConflictData {
    pub path: PathBuf,
    pub base: String,
    pub ours: String,
    pub theirs: String,
    pub working: String,
}

impl RepoSnapshot {
    pub fn dirty(&self) -> bool {
        !self.changes.is_empty()
    }
}

pub enum GitServiceEvent {
    Updated(RepoKey),
}

#[derive(Default)]
struct ReadState {
    generation: u64,
    cancel: Arc<AtomicBool>,
    running: bool,
    /// A request arrived while running: run once more when it ends.
    repeat: bool,
}

impl ReadState {
    fn begin(&mut self) -> (u64, Arc<AtomicBool>) {
        self.generation = self.generation.wrapping_add(1);
        self.cancel = Arc::new(AtomicBool::new(false));
        self.running = true;
        self.repeat = false;
        (self.generation, self.cancel.clone())
    }
}

#[derive(Default)]
struct RepoSlot {
    snapshot: RepoSnapshot,
    working: ReadState,
    history: ReadState,
    metadata: ReadState,
    commit: ReadState,
    file: ReadState,
    batch: ReadState,
    blame: ReadState,
    shelf: ReadState,
    stash_patch: ReadState,
    image: ReadState,
    file_history: ReadState,
    rebase: ReadState,
    conflict: ReadState,
    worktree_sync: ReadState,
    stamp: Option<RefStamp>,
    stamp_at: Option<Instant>,
    history_loaded: bool,
    metadata_loaded: bool,
}

impl RepoSlot {
    /// A recent stamp whose refs are unchanged makes ref-driven reads unnecessary.
    fn stamp_is_fresh(&self, host: &dyn Host, root: &Path) -> bool {
        self.stamp_at.is_some_and(|at| at.elapsed() < STAMP_TRUST)
            && self
                .stamp
                .as_ref()
                .is_some_and(|stamp| stamp.is_unchanged(host, root))
    }
}

/// App-wide Git read service (one entity, many repositories).
#[derive(Default)]
pub struct GitService {
    repos: HashMap<RepoKey, RepoSlot>,
}

impl EventEmitter<GitServiceEvent> for GitService {}

impl GitService {
    /// Cached snapshot for a repository.
    pub fn snapshot(&self, key: &RepoKey) -> Option<&RepoSnapshot> {
        self.repos.get(key).map(|slot| &slot.snapshot)
    }

    /// Snapshot by root, for the common case of one host.
    pub fn snapshot_at(&self, root: &Path) -> Option<&RepoSnapshot> {
        self.repos
            .iter()
            .find(|(key, _)| key.root == root)
            .map(|(_, slot)| &slot.snapshot)
    }

    /// Drop cached state (repository closed, branch switched, ...).
    pub fn forget(&mut self, key: &RepoKey) {
        if let Some(slot) = self.repos.remove(key) {
            for read in [
                &slot.working,
                &slot.history,
                &slot.metadata,
                &slot.commit,
                &slot.file,
                &slot.batch,
                &slot.blame,
                &slot.shelf,
                &slot.stash_patch,
                &slot.image,
                &slot.file_history,
                &slot.rebase,
                &slot.conflict,
                &slot.worktree_sync,
            ] {
                read.cancel.store(true, Ordering::Release);
            }
        }
    }

    pub fn history_loaded(&self, key: &RepoKey) -> bool {
        self.repos.get(key).is_some_and(|slot| slot.history_loaded)
    }

    pub fn metadata_loaded(&self, key: &RepoKey) -> bool {
        self.repos.get(key).is_some_and(|slot| slot.metadata_loaded)
    }

    /// Working-tree refresh after `delay` (watcher-driven bursts coalesce).
    pub fn refresh_after(
        &mut self,
        host: Arc<dyn Host>,
        root: PathBuf,
        delay: Duration,
        cx: &mut Context<Self>,
    ) {
        cx.spawn(async move |service, cx| {
            cx.background_executor().timer(delay).await;
            let _ = service.update(cx, |service, cx| {
                service.refresh(host, root, cx);
            });
        })
        .detach();
    }

    /// Working-tree refresh now.
    pub fn refresh(&mut self, host: Arc<dyn Host>, root: PathBuf, cx: &mut Context<Self>) {
        let key = RepoKey::new(host.as_ref(), root);
        let slot = self.repos.entry(key.clone()).or_default();
        if slot.working.running {
            slot.working.repeat = true;
            return;
        }
        let (generation, cancel) = slot.working.begin();
        slot.snapshot.root = key.root.clone();
        slot.snapshot.loading = true;
        slot.snapshot.error = None;
        cx.notify();

        cx.spawn(async move |service, cx| {
            let result = cx
                .background_executor()
                .spawn({
                    let host = host.clone();
                    let root = key.root.clone();
                    let cancel = cancel.clone();
                    async move {
                        let snapshot = status::read_at_cancellable(
                            host.as_ref(),
                            &root,
                            status::Untracked::All,
                            cancel.as_ref(),
                        )?;
                        let stamp = snapshot
                            .is_some()
                            .then(|| RefStamp::capture(host.as_ref(), &root))
                            .flatten();
                        let operation = git_core::stamp::operation(host.as_ref(), &root);
                        Ok::<_, anyhow::Error>(
                            snapshot.map(|snapshot| (snapshot, stamp, operation)),
                        )
                    }
                })
                .await;
            let _ = service.update(cx, |service, cx| {
                let Some(slot) = service.repos.get_mut(&key) else {
                    return;
                };
                if slot.working.generation != generation {
                    return; // superseded
                }
                slot.working.running = false;
                slot.snapshot.loading = false;
                match result {
                    Ok(Some((snapshot, stamp, operation))) => {
                        slot.snapshot.branch = snapshot.branch;
                        slot.snapshot.changes = Arc::new(snapshot.changes);
                        slot.snapshot.operation = operation;
                        slot.snapshot.error = None;
                        slot.stamp = stamp;
                        slot.stamp_at = Some(Instant::now());
                    }
                    Ok(None) => {} // cancelled
                    Err(error) => slot.snapshot.error = Some(format!("{error:#}")),
                }
                let repeat = std::mem::take(&mut slot.working.repeat);
                cx.emit(GitServiceEvent::Updated(key.clone()));
                cx.notify();
                if repeat {
                    service.refresh(host, key.root.clone(), cx);
                }
            });
        })
        .detach();
    }

    /// Read the commit graph of HEAD.
    pub fn load_history(&mut self, host: Arc<dyn Host>, root: PathBuf, cx: &mut Context<Self>) {
        self.load_history_for(host, root, None, cx);
    }

    /// Read the commit graph of one revision (`None` = HEAD).
    pub fn load_history_for(
        &mut self,
        host: Arc<dyn Host>,
        root: PathBuf,
        revision: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let key = RepoKey::new(host.as_ref(), root);
        let slot = self.repos.entry(key.clone()).or_default();
        if slot.history_loaded
            && slot.snapshot.history_scope == revision
            && slot.stamp_is_fresh(host.as_ref(), &key.root)
        {
            return;
        }
        if slot.history.running {
            slot.history.repeat = true;
            return;
        }
        let (generation, cancel) = slot.history.begin();
        let scope = revision.clone();
        cx.spawn(async move |service, cx| {
            let result = cx
                .background_executor()
                .spawn({
                    let host = host.clone();
                    let root = key.root.clone();
                    async move {
                        history::log_for_cancellable(
                            host.as_ref(),
                            &root,
                            HISTORY_LIMIT,
                            revision.as_deref(),
                            cancel.as_ref(),
                        )
                    }
                })
                .await;
            let _ = service.update(cx, |service, cx| {
                let Some(slot) = service.repos.get_mut(&key) else {
                    return;
                };
                if slot.history.generation != generation {
                    return;
                }
                slot.history.running = false;
                match result {
                    Ok(Some(commits)) => {
                        slot.snapshot.history = Arc::new(commits);
                        slot.snapshot.history_scope = scope.clone();
                        slot.history_loaded = true;
                        slot.snapshot.error = None;
                    }
                    Ok(None) => {}
                    Err(error) => slot.snapshot.error = Some(format!("{error:#}")),
                }
                let repeat = std::mem::take(&mut slot.history.repeat);
                cx.emit(GitServiceEvent::Updated(key.clone()));
                cx.notify();
                if repeat {
                    service.load_history_for(host, key.root.clone(), scope, cx);
                }
            });
        })
        .detach();
    }

    /// Read branches, worktrees, stashes and the origin slug together (the
    /// sidebar sections share one round trip).
    pub fn load_metadata(&mut self, host: Arc<dyn Host>, root: PathBuf, cx: &mut Context<Self>) {
        let key = RepoKey::new(host.as_ref(), root);
        let slot = self.repos.entry(key.clone()).or_default();
        if slot.metadata_loaded && slot.stamp_is_fresh(host.as_ref(), &key.root) {
            return;
        }
        if slot.metadata.running {
            slot.metadata.repeat = true;
            return;
        }
        let (generation, cancel) = slot.metadata.begin();
        cx.spawn(async move |service, cx| {
            let result = cx
                .background_executor()
                .spawn({
                    let host = host.clone();
                    let root = key.root.clone();
                    async move {
                        if cancel.load(Ordering::Acquire) {
                            return None;
                        }
                        let branches = branches::list(host.as_ref(), &root).unwrap_or_default();
                        let tags = branches::list_tags(host.as_ref(), &root).unwrap_or_default();
                        let worktrees = worktrees::list(host.as_ref(), &root).unwrap_or_default();
                        let stashes = stash::list(host.as_ref(), &root).unwrap_or_default();
                        let shelf = shelf::list(host.as_ref(), &root).unwrap_or_default();
                        let remotes = remotes::list(host.as_ref(), &root).unwrap_or_default();
                        let slug = github_slug(host.as_ref(), &root);
                        (!cancel.load(Ordering::Acquire))
                            .then_some((branches, tags, worktrees, stashes, shelf, remotes, slug))
                    }
                })
                .await;
            let _ = service.update(cx, |service, cx| {
                let Some(slot) = service.repos.get_mut(&key) else {
                    return;
                };
                if slot.metadata.generation != generation {
                    return;
                }
                slot.metadata.running = false;
                if let Some((branches, tags, worktrees, stashes, shelf, remotes, slug)) = result {
                    slot.snapshot.branches = Arc::new(branches);
                    slot.snapshot.tags = Arc::new(tags);
                    slot.snapshot.worktrees = Arc::new(worktrees);
                    slot.snapshot.stashes = Arc::new(stashes);
                    slot.snapshot.shelf = Arc::new(shelf);
                    slot.snapshot.remotes = Arc::new(remotes);
                    slot.snapshot.github_slug = slug;
                    slot.metadata_loaded = true;
                }
                let repeat = std::mem::take(&mut slot.metadata.repeat);
                cx.emit(GitServiceEvent::Updated(key.clone()));
                cx.notify();
                if repeat {
                    service.load_metadata(host, key.root.clone(), cx);
                }
            });
        })
        .detach();
    }

    /// Read header, changed files and full patch of one commit.
    pub fn load_commit(
        &mut self,
        host: Arc<dyn Host>,
        root: PathBuf,
        oid: String,
        cx: &mut Context<Self>,
    ) {
        let key = RepoKey::new(host.as_ref(), root);
        let slot = self.repos.entry(key.clone()).or_default();
        // Last selection wins: cancel the previous read and let its generation go stale.
        slot.commit.cancel.store(true, Ordering::Release);
        let (generation, cancel) = slot.commit.begin();
        slot.snapshot.detail_loading = true;
        cx.notify();
        cx.spawn(async move |service, cx| {
            let result = cx
                .background_executor()
                .spawn({
                    let host = host.clone();
                    let root = key.root.clone();
                    let oid = oid.clone();
                    async move {
                        if cancel.load(Ordering::Acquire) {
                            return None;
                        }
                        let detail = history::detail(host.as_ref(), &root, &oid).ok()??;
                        let patch =
                            history::commit_patch(host.as_ref(), &root, &oid).unwrap_or_default();
                        Some((detail, patch))
                    }
                })
                .await;
            let _ = service.update(cx, |service, cx| {
                let Some(slot) = service.repos.get_mut(&key) else {
                    return;
                };
                if slot.commit.generation != generation {
                    return;
                }
                slot.commit.running = false;
                slot.snapshot.detail_loading = false;
                if let Some((detail, patch)) = result {
                    slot.snapshot.commit = Some(Arc::new(detail));
                    slot.snapshot.commit_patch = Some(Arc::new(patch));
                    slot.snapshot.error = None;
                }
                let repeat = std::mem::take(&mut slot.commit.repeat);
                cx.emit(GitServiceEvent::Updated(key.clone()));
                cx.notify();
                if repeat {
                    // A newer selection arrived meanwhile; the view asks again.
                }
            });
        })
        .detach();
    }

    /// Read the diff of one working-tree file (staged or unstaged).
    pub fn load_file_diff(
        &mut self,
        host: Arc<dyn Host>,
        root: PathBuf,
        path: PathBuf,
        staged: bool,
        untracked: bool,
        cx: &mut Context<Self>,
    ) {
        self.load_file_diff_with_context(host, root, path, staged, untracked, 8, cx)
    }

    /// Same as [`Self::load_file_diff`] with an explicit context size.
    #[allow(clippy::too_many_arguments)]
    pub fn load_file_diff_with_context(
        &mut self,
        host: Arc<dyn Host>,
        root: PathBuf,
        path: PathBuf,
        staged: bool,
        untracked: bool,
        context: usize,
        cx: &mut Context<Self>,
    ) {
        let key = RepoKey::new(host.as_ref(), root);
        let slot = self.repos.entry(key.clone()).or_default();
        // Last selection wins: cancel the previous read and let its generation go stale.
        slot.file.cancel.store(true, Ordering::Release);
        let (generation, cancel) = slot.file.begin();
        cx.spawn(async move |service, cx| {
            let result = cx
                .background_executor()
                .spawn({
                    let host = host.clone();
                    let root = key.root.clone();
                    let path = path.clone();
                    async move {
                        if cancel.load(Ordering::Acquire) {
                            return None;
                        }
                        let patch = if untracked && !staged {
                            diff::untracked_file(host.as_ref(), &path).unwrap_or_default()
                        } else {
                            diff::working_file_with_context(
                                host.as_ref(),
                                &root,
                                &path,
                                staged,
                                context,
                            )
                            .unwrap_or_default()
                        };
                        Some(FileDiffPreview {
                            path,
                            staged,
                            patch,
                            context,
                        })
                    }
                })
                .await;
            let _ = service.update(cx, |service, cx| {
                let Some(slot) = service.repos.get_mut(&key) else {
                    return;
                };
                if slot.file.generation != generation {
                    return;
                }
                slot.file.running = false;
                if let Some(preview) = result {
                    slot.snapshot.file_diff = Some(Arc::new(preview));
                }
                let repeat = std::mem::take(&mut slot.file.repeat);
                cx.emit(GitServiceEvent::Updated(key.clone()));
                cx.notify();
                if repeat {
                    // Superseded by a newer selection; it will ask again.
                }
            });
        })
        .detach();
    }

    /// Combined patch for a multi-commit selection (one `git show` process).
    pub fn load_batch_patch(
        &mut self,
        host: Arc<dyn Host>,
        root: PathBuf,
        oids: Vec<String>,
        cx: &mut Context<Self>,
    ) {
        let key = RepoKey::new(host.as_ref(), root);
        let slot = self.repos.entry(key.clone()).or_default();
        slot.batch.cancel.store(true, Ordering::Release);
        let (generation, cancel) = slot.batch.begin();
        cx.spawn(async move |service, cx| {
            let result = cx
                .background_executor()
                .spawn({
                    let host = host.clone();
                    let root = key.root.clone();
                    async move {
                        if cancel.load(Ordering::Acquire) {
                            return None;
                        }
                        diff::commits_patch(host.as_ref(), &root, &oids).ok()
                    }
                })
                .await;
            let _ = service.update(cx, |service, cx| {
                let Some(slot) = service.repos.get_mut(&key) else {
                    return;
                };
                if slot.batch.generation != generation {
                    return;
                }
                slot.batch.running = false;
                if let Some(patch) = result {
                    slot.snapshot.batch_patch = Some(Arc::new(patch));
                }
                cx.emit(GitServiceEvent::Updated(key.clone()));
                cx.notify();
            });
        })
        .detach();
    }

    /// Blame of one working-tree file (cancellable, last selection wins).
    pub fn load_blame(
        &mut self,
        host: Arc<dyn Host>,
        root: PathBuf,
        path: PathBuf,
        cx: &mut Context<Self>,
    ) {
        let key = RepoKey::new(host.as_ref(), root);
        let slot = self.repos.entry(key.clone()).or_default();
        slot.blame.cancel.store(true, Ordering::Release);
        let (generation, cancel) = slot.blame.begin();
        cx.spawn(async move |service, cx| {
            let result = cx
                .background_executor()
                .spawn({
                    let host = host.clone();
                    let root = key.root.clone();
                    let path = path.clone();
                    async move {
                        if cancel.load(Ordering::Acquire) {
                            return None;
                        }
                        blame::read(host.as_ref(), &root, &path)
                            .ok()
                            .map(|lines| BlamePreview { path, lines })
                    }
                })
                .await;
            let _ = service.update(cx, |service, cx| {
                let Some(slot) = service.repos.get_mut(&key) else {
                    return;
                };
                if slot.blame.generation != generation {
                    return;
                }
                slot.blame.running = false;
                if let Some(blame) = result {
                    slot.snapshot.blame = Some(Arc::new(blame));
                }
                cx.emit(GitServiceEvent::Updated(key.clone()));
                cx.notify();
            });
        })
        .detach();
    }

    /// Force a metadata re-read (after a shelf write the ref stamp is unchanged).
    pub fn reload_metadata(&mut self, host: Arc<dyn Host>, root: PathBuf, cx: &mut Context<Self>) {
        let key = RepoKey::new(host.as_ref(), &root);
        if let Some(slot) = self.repos.get_mut(&key) {
            slot.metadata_loaded = false;
            slot.stamp_at = None;
        }
        self.load_metadata(host, root, cx);
    }

    /// Preview one shelf patch.
    pub fn load_shelf_patch(
        &mut self,
        host: Arc<dyn Host>,
        root: PathBuf,
        name: String,
        cx: &mut Context<Self>,
    ) {
        let key = RepoKey::new(host.as_ref(), root);
        let slot = self.repos.entry(key.clone()).or_default();
        slot.shelf.cancel.store(true, Ordering::Release);
        let (generation, cancel) = slot.shelf.begin();
        cx.spawn(async move |service, cx| {
            let result = cx
                .background_executor()
                .spawn({
                    let host = host.clone();
                    let root = key.root.clone();
                    async move {
                        if cancel.load(Ordering::Acquire) {
                            return None;
                        }
                        shelf::read(host.as_ref(), &root, &name).ok()
                    }
                })
                .await;
            let _ = service.update(cx, |service, cx| {
                let Some(slot) = service.repos.get_mut(&key) else {
                    return;
                };
                if slot.shelf.generation != generation {
                    return;
                }
                slot.shelf.running = false;
                if let Some(patch) = result {
                    slot.snapshot.shelf_patch = Some(Arc::new(patch));
                }
                cx.emit(GitServiceEvent::Updated(key.clone()));
                cx.notify();
            });
        })
        .detach();
    }

    /// Old/new bytes of one image. `old_rev` / `new_rev` are Git revisions
    /// (`HEAD`, `:0`, a commit id); `None` for the working tree file.
    pub fn load_image_pair(
        &mut self,
        host: Arc<dyn Host>,
        root: PathBuf,
        path: PathBuf,
        old_rev: Option<String>,
        new_rev: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let key = RepoKey::new(host.as_ref(), root);
        let slot = self.repos.entry(key.clone()).or_default();
        slot.image.cancel.store(true, Ordering::Release);
        let (generation, cancel) = slot.image.begin();
        cx.spawn(async move |service, cx| {
            let result = cx
                .background_executor()
                .spawn({
                    let host = host.clone();
                    let root = key.root.clone();
                    let path = path.clone();
                    async move {
                        if cancel.load(Ordering::Acquire) {
                            return None;
                        }
                        let old = match old_rev {
                            Some(rev) => diff::file_at(host.as_ref(), &root, &rev, &path)
                                .ok()
                                .flatten(),
                            None => None,
                        };
                        let new = match new_rev {
                            Some(rev) => diff::file_at(host.as_ref(), &root, &rev, &path)
                                .ok()
                                .flatten(),
                            None => host.read_file(&path).ok().map(|content| content.bytes),
                        };
                        Some(ImagePair { path, old, new })
                    }
                })
                .await;
            let _ = service.update(cx, |service, cx| {
                let Some(slot) = service.repos.get_mut(&key) else {
                    return;
                };
                if slot.image.generation != generation {
                    return;
                }
                slot.image.running = false;
                if let Some(pair) = result {
                    slot.snapshot.image_pair = Some(Arc::new(pair));
                }
                cx.emit(GitServiceEvent::Updated(key.clone()));
                cx.notify();
            });
        })
        .detach();
    }

    /// Commits that touched one file (for the file history pane).
    pub fn load_file_history(
        &mut self,
        host: Arc<dyn Host>,
        root: PathBuf,
        path: PathBuf,
        cx: &mut Context<Self>,
    ) {
        let key = RepoKey::new(host.as_ref(), root);
        let slot = self.repos.entry(key.clone()).or_default();
        slot.file_history.cancel.store(true, Ordering::Release);
        let (generation, cancel) = slot.file_history.begin();
        cx.spawn(async move |service, cx| {
            let result = cx
                .background_executor()
                .spawn({
                    let host = host.clone();
                    let root = key.root.clone();
                    let path = path.clone();
                    async move {
                        if cancel.load(Ordering::Acquire) {
                            return None;
                        }
                        history::file_log(host.as_ref(), &root, &path, HISTORY_LIMIT)
                            .ok()
                            .map(|commits| FileHistory { path, commits })
                    }
                })
                .await;
            let _ = service.update(cx, |service, cx| {
                let Some(slot) = service.repos.get_mut(&key) else {
                    return;
                };
                if slot.file_history.generation != generation {
                    return;
                }
                slot.file_history.running = false;
                if let Some(history) = result {
                    slot.snapshot.file_history = Some(Arc::new(history));
                }
                cx.emit(GitServiceEvent::Updated(key.clone()));
                cx.notify();
            });
        })
        .detach();
    }

    /// Commits for the interactive rebase planner (`upstream..HEAD`).
    pub fn load_rebase_plan(
        &mut self,
        host: Arc<dyn Host>,
        root: PathBuf,
        upstream: String,
        cx: &mut Context<Self>,
    ) {
        let key = RepoKey::new(host.as_ref(), root);
        let slot = self.repos.entry(key.clone()).or_default();
        slot.rebase.cancel.store(true, Ordering::Release);
        let (generation, cancel) = slot.rebase.begin();
        cx.spawn(async move |service, cx| {
            let result = cx
                .background_executor()
                .spawn({
                    let host = host.clone();
                    let root = key.root.clone();
                    let upstream = upstream.clone();
                    async move {
                        if cancel.load(Ordering::Acquire) {
                            return None;
                        }
                        history::rebase_candidates(host.as_ref(), &root, &upstream)
                            .ok()
                            .map(|commits| RebaseData { upstream, commits })
                    }
                })
                .await;
            let _ = service.update(cx, |service, cx| {
                let Some(slot) = service.repos.get_mut(&key) else {
                    return;
                };
                if slot.rebase.generation != generation {
                    return;
                }
                slot.rebase.running = false;
                if let Some(rebase) = result {
                    slot.snapshot.rebase = Some(Arc::new(rebase));
                }
                cx.emit(GitServiceEvent::Updated(key.clone()));
                cx.notify();
            });
        })
        .detach();
    }

    /// Read base / ours / theirs plus the current working text of a conflicted file.
    pub fn load_conflict(
        &mut self,
        host: Arc<dyn Host>,
        root: PathBuf,
        path: PathBuf,
        cx: &mut Context<Self>,
    ) {
        let key = RepoKey::new(host.as_ref(), root);
        let slot = self.repos.entry(key.clone()).or_default();
        slot.conflict.cancel.store(true, Ordering::Release);
        let (generation, cancel) = slot.conflict.begin();
        cx.spawn(async move |service, cx| {
            let result = cx
                .background_executor()
                .spawn({
                    let host = host.clone();
                    let root = key.root.clone();
                    let path = path.clone();
                    async move {
                        if cancel.load(Ordering::Acquire) {
                            return None;
                        }
                        let side = |stage: u8| {
                            diff::conflict_side(host.as_ref(), &root, &path, stage)
                                .ok()
                                .flatten()
                                .map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
                                .unwrap_or_default()
                        };
                        let working = host
                            .read_file(&path)
                            .map(|content| String::from_utf8_lossy(&content.bytes).into_owned())
                            .unwrap_or_default();
                        let (base, ours, theirs) = (side(1), side(2), side(3));
                        Some(ConflictData {
                            path,
                            base,
                            ours,
                            theirs,
                            working,
                        })
                    }
                })
                .await;
            let _ = service.update(cx, |service, cx| {
                let Some(slot) = service.repos.get_mut(&key) else {
                    return;
                };
                if slot.conflict.generation != generation {
                    return;
                }
                slot.conflict.running = false;
                if let Some(conflict) = result {
                    slot.snapshot.conflict = Some(Arc::new(conflict));
                }
                cx.emit(GitServiceEvent::Updated(key.clone()));
                cx.notify();
            });
        })
        .detach();
    }

    /// Patch of one stash entry (shown under the stash actions).
    pub fn load_stash_patch(
        &mut self,
        host: Arc<dyn Host>,
        root: PathBuf,
        selector: String,
        cx: &mut Context<Self>,
    ) {
        let key = RepoKey::new(host.as_ref(), root);
        let slot = self.repos.entry(key.clone()).or_default();
        slot.stash_patch.cancel.store(true, Ordering::Release);
        let (generation, cancel) = slot.stash_patch.begin();
        cx.spawn(async move |service, cx| {
            let result = cx
                .background_executor()
                .spawn({
                    let host = host.clone();
                    let root = key.root.clone();
                    let selector = selector.clone();
                    async move {
                        if cancel.load(Ordering::Acquire) {
                            return None;
                        }
                        stash::patch(host.as_ref(), &root, &selector)
                            .ok()
                            .map(|patch| StashPatch { selector, patch })
                    }
                })
                .await;
            let _ = service.update(cx, |service, cx| {
                let Some(slot) = service.repos.get_mut(&key) else {
                    return;
                };
                if slot.stash_patch.generation != generation {
                    return;
                }
                slot.stash_patch.running = false;
                if let Some(patch) = result {
                    slot.snapshot.stash_patch = Some(Arc::new(patch));
                }
                cx.emit(GitServiceEvent::Updated(key.clone()));
                cx.notify();
            });
        })
        .detach();
    }

    /// Sync preview for a linked worktree against the main worktree.
    /// Stored under the target worktree's repository key.
    pub fn load_worktree_sync(
        &mut self,
        host: Arc<dyn Host>,
        target: PathBuf,
        main: PathBuf,
        cx: &mut Context<Self>,
    ) {
        let key = RepoKey::new(host.as_ref(), target);
        let slot = self.repos.entry(key.clone()).or_default();
        slot.worktree_sync.cancel.store(true, Ordering::Release);
        let (generation, cancel) = slot.worktree_sync.begin();
        cx.spawn(async move |service, cx| {
            let result = cx
                .background_executor()
                .spawn({
                    let host = host.clone();
                    let target = key.root.clone();
                    async move {
                        if cancel.load(Ordering::Acquire) {
                            return None;
                        }
                        worktrees::sync_preview(host.as_ref(), &target, &main).ok()
                    }
                })
                .await;
            let _ = service.update(cx, |service, cx| {
                let Some(slot) = service.repos.get_mut(&key) else {
                    return;
                };
                if slot.worktree_sync.generation != generation {
                    return;
                }
                slot.worktree_sync.running = false;
                if let Some(preview) = result {
                    slot.snapshot.worktree_sync = Some(Arc::new(preview));
                }
                cx.emit(GitServiceEvent::Updated(key.clone()));
                cx.notify();
            });
        })
        .detach();
    }
}

/// `owner/repo` when `origin` is a GitHub remote (github.com or Enterprise).
pub fn github_slug(host: &dyn Host, dir: &Path) -> Option<String> {
    let output = git_core::command::run(host, dir, &["remote", "get-url", "origin"]).ok()?;
    if !output.success() {
        return None;
    }
    let url = String::from_utf8_lossy(&output.stdout).trim().to_string();
    parse_github_slug(&url)
}

/// Pure URL → slug conversion (https, ssh, git and scp forms; GitHub hosts only).
pub fn parse_github_slug(url: &str) -> Option<String> {
    let stripped = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))
        .or_else(|| url.strip_prefix("ssh://"))
        .or_else(|| url.strip_prefix("git://"));
    let had_scheme = stripped.is_some();
    let rest = stripped.unwrap_or(url);
    let (host, path) = match rest.split_once(':') {
        Some((before, after)) if !had_scheme && !before.contains('/') => (before, after),
        _ => rest.split_once('/')?,
    };
    let host = host.rsplit('@').next().unwrap_or(host);
    let host = host.split(':').next().unwrap_or(host).to_ascii_lowercase();
    if !host.contains("github") && !host.contains("ghe.") {
        return None;
    }
    let mut parts = path
        .trim_end_matches('/')
        .trim_end_matches(".git")
        .split('/');
    let owner = parts.next().filter(|part| !part.is_empty())?;
    let repo = parts.next().filter(|part| !part.is_empty())?;
    parts.next().is_none().then(|| format!("{owner}/{repo}"))
}

/// Repository root helper (callers that need it once can cache it).
pub fn root_of(host: &dyn Host, dir: &Path) -> Option<PathBuf> {
    status::repository_root(host, dir)
}

/// Whether the `.git` layout supports cheap stamps (used for diagnostics/tests).
pub fn stampable(host: &dyn Host, root: &Path) -> bool {
    git_core::stamp::git_dir(host, root).is_some()
}

/// Result type shared by the service's background closures.
pub type ReadResult<T> = Result<T>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_github_remotes() {
        assert_eq!(
            parse_github_slug("https://github.com/o/r.git"),
            Some("o/r".to_string())
        );
        assert_eq!(
            parse_github_slug("git@github.com:o/r.git"),
            Some("o/r".to_string())
        );
        assert_eq!(
            parse_github_slug("ssh://git@ghe.acme.com/o/r"),
            Some("o/r".to_string())
        );
        assert_eq!(parse_github_slug("https://gitlab.com/o/r"), None);
        assert_eq!(parse_github_slug("git@github.com:o/r/extra"), None);
    }

    #[test]
    fn repo_key_separates_hosts() {
        let host = host::LocalHost::shared();
        let key = RepoKey::new(host.as_ref(), "/repo");
        assert_eq!(key.host_id, "local");
        assert_eq!(key.root, PathBuf::from("/repo"));
    }
}
