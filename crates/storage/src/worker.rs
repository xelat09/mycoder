//! The storage handle and its worker: `Storage`, the one-thread job loop every query runs on,
//! opening the DB, and the blocking `run` entry point.

use anyhow::{Context as _, Result};
use redb::Database;
use std::path::{Path, PathBuf};
use std::sync::mpsc;

use crate::schema::*;

/// One job sent to the worker (a closure executed on the DB).
type Job = Box<dyn FnOnce(&Database) + Send>;

/// Handle to the local DB. Clones are cheap (internally just a channel sender).
#[derive(Clone)]
pub struct Storage {
    inner: std::sync::Arc<StorageInner>,
}

struct StorageInner {
    sender: std::mem::ManuallyDrop<mpsc::Sender<Job>>,
    worker: std::sync::Mutex<Option<std::thread::JoinHandle<()>>>,
}

impl Drop for StorageInner {
    fn drop(&mut self) {
        // Close the channel so the worker finishes its loop, then wait for it to exit: the
        // redb file lock is released when the worker's `Database` drops, and callers (tests,
        // quick relaunches) may open the DB again immediately after the last handle drops.
        unsafe { std::mem::ManuallyDrop::drop(&mut self.sender) };
        if let Some(worker) = self.worker.lock().ok().and_then(|mut handle| handle.take()) {
            let _ = worker.join();
        }
    }
}

/// Default DB path. Location decisions are centralized in the `paths` crate (WINDOWS-PORT.md §D1).
/// On Windows use Local, not Roaming (the DB can grow to hundreds of MB).
pub fn default_db_path() -> Option<PathBuf> {
    paths::db_file()
}

/// Default blob directory (content-addressed checkpoint bodies, M12-2).
pub fn default_blobs_dir() -> Option<PathBuf> {
    paths::blobs_dir()
}

/// Create every table up front (the SQL backend did the same with `CREATE TABLE IF NOT EXISTS`),
/// so reads on a fresh store find empty tables instead of missing ones. Idempotent.
fn initialize_schema(db: &Database) -> Result<()> {
    let txn = db.begin_write().context("schema init")?;
    {
        for table in [
            &WINDOW_SESSIONS,
            &THREADS,
            &THREAD_SESSIONS,
            &THREAD_PAST_SESSIONS,
            &THREAD_CHATS,
            &LOCAL_PROJECTS,
            &SEARCH_HISTORY,
            &TASK_SPACES,
            &TASK_PARENTS,
            &CAPTAIN_PROPOSALS,
            &REVIEW_NOTES,
        ] {
            txn.open_table(*table).context("schema init table")?;
        }
        for table in [
            &THREAD_CUSTOM_NAMES,
            &THREAD_MUTES,
            &THREAD_UNSEEN,
            &CAPTAIN_CURSORS,
        ] {
            txn.open_table(*table).context("schema init table")?;
        }
        for table in [&HOT_EXIT, &CHECKPOINT_FILES] {
            txn.open_table(*table).context("schema init table")?;
        }
        for table in [&TURNS_BY_THREAD, &TASK_DEPS] {
            txn.open_table(*table).context("schema init table")?;
        }
        {
            let table = &PROJECT_COLORS;
            txn.open_table(*table).context("schema init table")?;
        }
        for table in [&TURNS, &TURN_USAGE, &TASK_EVENTS, &CHECKPOINTS] {
            txn.open_table(*table).context("schema init table")?;
        }
        txn.open_table(CAPTAIN_PROPOSAL_ROWS)
            .context("schema init table")?;
        let mut meta = txn.open_table(META).context("schema init meta")?;
        meta.insert("schema_version", 1).context("schema version")?;
    }
    txn.commit().context("schema init commit")
}

/// Open the redb store, creating it if absent.
fn open_or_create(path: &Path) -> Result<Database> {
    if !path.exists() {
        return Database::create(path)
            .with_context(|| format!("could not create DB: {}", path.display()));
    }
    Database::open(path).with_context(|| format!("could not open DB: {}", path.display()))
}

impl Storage {
    /// Open the DB (creating it and initializing the schema if absent). Starts one worker thread.
    pub fn open(path: &Path) -> Result<Storage> {
        debug_assert_not_ui_thread();
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .with_context(|| format!("could not create DB directory: {}", parent.display()))?;
        }
        let db = open_or_create(path)?;
        initialize_schema(&db)?;
        let (sender, receiver) = mpsc::channel::<Job>();
        let worker = std::thread::Builder::new()
            .name("mycoder-storage".into())
            .spawn(move || {
                // Job loop (exits when all senders are dropped). The thread owns the Database,
                // so the redb file lock is released when the loop ends and `db` drops.
                while let Ok(job) = receiver.recv() {
                    job(&db);
                }
            })
            .context("could not start the storage worker thread")?;
        Ok(Storage {
            inner: std::sync::Arc::new(StorageInner {
                sender: std::mem::ManuallyDrop::new(sender),
                worker: std::sync::Mutex::new(Some(worker)),
            }),
        })
    }

    /// Run a job on the worker and wait for the result (blocking; call from a background executor).
    pub(crate) fn run<T: Send + 'static>(
        &self,
        job: impl FnOnce(&Database) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        debug_assert_not_ui_thread();
        let (sender, receiver) = mpsc::channel();
        self.inner
            .sender
            .send(Box::new(move |db| {
                let _ = sender.send(job(db));
            }))
            .ok()
            .context("storage worker has stopped")?;
        receiver.recv().context("storage worker did not respond")?
    }
}

/// Id of the UI (main) thread, when the embedding app registers it.
fn ui_thread() -> &'static std::sync::Mutex<Option<std::thread::ThreadId>> {
    static UI_THREAD: std::sync::OnceLock<std::sync::Mutex<Option<std::thread::ThreadId>>> =
        std::sync::OnceLock::new();
    UI_THREAD.get_or_init(|| std::sync::Mutex::new(None))
}

/// Whether the current thread is the registered UI thread (the debug guard's notion).
/// UI code uses this to hand blocking storage work to the background executor.
pub fn is_ui_thread() -> bool {
    ui_thread().lock().ok().and_then(|slot| *slot) == Some(std::thread::current().id())
}

/// Register the UI thread id so debug builds can catch a blocking storage call made from it.
///
/// The API blocks on the worker thread, so callers must run it on a background executor, never
/// the UI thread (§9). Apps call this once at startup with `std::thread::current().id()`.
pub fn set_ui_thread(thread_id: std::thread::ThreadId) {
    if let Ok(mut slot) = ui_thread().lock() {
        *slot = Some(thread_id);
    }
}

/// Marks a short, documented exception where blocking on storage from the UI thread is intended
/// (window close and quit flush: the session must be durable before the process exits).
/// Debug builds only; a no-op in release.
pub struct AllowBlockingStorage {
    #[cfg(debug_assertions)]
    previous: u32,
}

impl AllowBlockingStorage {
    pub fn new() -> Self {
        #[cfg(debug_assertions)]
        {
            let previous =
                BLOCKING_STORAGE_ALLOWED.with(|depth| depth.replace(depth.get().saturating_add(1)));
            Self { previous }
        }
        #[cfg(not(debug_assertions))]
        {
            Self {}
        }
    }
}

impl Default for AllowBlockingStorage {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for AllowBlockingStorage {
    fn drop(&mut self) {
        #[cfg(debug_assertions)]
        BLOCKING_STORAGE_ALLOWED.with(|depth| depth.set(self.previous));
    }
}

#[cfg(debug_assertions)]
thread_local! {
    /// Nesting depth of [`AllowBlockingStorage`] scopes on this thread.
    static BLOCKING_STORAGE_ALLOWED: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

/// Debug-only guard: a blocking call on the registered UI thread is a deadlock risk.
/// Uses `debug_assert` only, so release builds never panic. Calls inside an
/// [`AllowBlockingStorage`] scope are the documented exceptions.
#[cfg(debug_assertions)]
fn debug_assert_not_ui_thread() {
    if BLOCKING_STORAGE_ALLOWED.with(|depth| depth.get() > 0) {
        return;
    }
    debug_assert!(
        ui_thread().lock().ok().and_then(|slot| *slot) != Some(std::thread::current().id()),
        "blocking storage call on the UI thread: call it from a background executor"
    );
}

#[cfg(not(debug_assertions))]
fn debug_assert_not_ui_thread() {}
