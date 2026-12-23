//! Filesystem watching for a worktree.

use crate::tree::Worktree;
use anyhow::{Context as _, Result};
use host::Host;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

// ── File watching (watch foundation, M10) ──

/// Recursive watch handle for a worktree. Dropping it stops watching (notify watchers stop on drop).
pub struct Watch {
    /// The notify watcher stops on drop, so just hold it (never read it).
    _watcher: notify::RecommendedWatcher,
}

/// Whether a notify event is a real change, rather than someone merely reading the tree.
///
/// notify's Linux backend watches with `OPEN` and `ATTRIB` in its inotify mask
/// (`notify-8.2.2/src/inotify.rs`), so an explorer rescan of a large project
/// produces thousands of `Access(Open)` events. Forwarding those lets the
/// watcher trigger another rescan, which produces another batch: a self-sustaining
/// loop that pins the UI thread on gitignore matching. Zed's worktree filters
/// events by kind for the same reason.
fn is_watch_event_relevant(kind: &notify::EventKind) -> bool {
    !matches!(kind, notify::EventKind::Access(_))
}

/// Gitignore-aware check with a per-batch cache of top-level ignored entries.
///
/// A watch batch from a project with build output can hold tens of thousands of
/// paths under `target/`. Calling [`Worktree::is_ignored`] for every one of them
/// re-walks the ancestors of each path twice (once as file, once as directory).
/// Checking the first component under the root once per batch collapses that to
/// a handful of matcher calls; the exact path is still checked when its top-level
/// entry is not ignored.
pub fn is_ignored_for_watch(
    worktree: &Worktree,
    path: &Path,
    ignored_top: &mut HashMap<PathBuf, bool>,
) -> bool {
    if let Ok(relative) = path.strip_prefix(worktree.root()) {
        if let Some(first) = relative.components().next() {
            let prefix = worktree.root().join(first.as_os_str());
            let ignored = *ignored_top
                .entry(prefix.clone())
                .or_insert_with(|| worktree.is_ignored(&prefix));
            if ignored {
                return true;
            }
        }
    }
    worktree.is_ignored(path)
}

/// Recursively watch `root` and pass changed paths (**absolute**) to the callback.
/// Uses notify (FSEvents on macOS). Called on the watcher thread.
/// Non-mutating access events (opens/reads/closes) are dropped; the UI receives
/// via a channel and forwards to the executor.
pub fn watch_root(
    _host: &Arc<dyn Host>,
    root: &Path,
    on_paths: impl Fn(Vec<PathBuf>) + Send + 'static,
) -> Result<Watch> {
    use notify::Watcher as _;
    let debug = std::env::var_os("MYCODER_WATCH_DEBUG").is_some();
    let mut watcher = notify::recommended_watcher(move |result: notify::Result<notify::Event>| {
        if let Ok(event) = result {
            if is_watch_event_relevant(&event.kind) && !event.paths.is_empty() {
                if debug {
                    eprintln!(
                        "watch: relevant event {:?} for {} path(s)",
                        event.kind,
                        event.paths.len()
                    );
                }
                on_paths(event.paths);
            }
        }
    })
    .context("failed to initialize file watching")?;
    watcher
        .watch(root, notify::RecursiveMode::Recursive)
        .with_context(|| format!("can't start file watching: {}", root.display()))?;
    Ok(Watch { _watcher: watcher })
}

#[cfg(test)]
mod tests;
