//! Persistence of window session (open project row, open tab row for each project, active).
//!
//! The save destination is `window_sessions` of mycoder.db (1 window = 1 line, payload = JSON defined here).
//! The old `state.json` (overwriting the entire file shared by all windows) is ``the last window written wins'', so
//! Closed tabs were restored on next startup (2026-09-03). Does not have a compatible path = `state.json` does not read or write.
//!
//! Writes [`WindowSessionWriter`] for each window **merged**: UI thread sends the latest payload to the mailbox
//! Just by placing it, one writer of the background will send only the ``latest one at that point'' to the DB. With parallel spawn
//! Since the old payload can overtake and overwrite the new one (a repeat of the same accident of closed tabs returning),
//! Order is guaranteed here.

use gpui::{App, BackgroundExecutor, Window};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct PersistedProject {
    pub(crate) root: PathBuf,
    #[serde(default)]
    pub(crate) open_files: Vec<PathBuf>,
    #[serde(default)]
    pub(crate) active_file: usize,
    /// Pinned tab (O26). Skip the old edition as an unknown column.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) pinned_files: Vec<PathBuf>,
}

/// Payload for one window (JSON of `window_sessions.payload`).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub(crate) struct PersistedState {
    pub(crate) projects: Vec<PersistedProject>,
    #[serde(default)]
    pub(crate) active: usize,
    #[serde(default)]
    pub(crate) fleet_mode: bool,
    /// Closed in Chat mode (`docs/CHAT.md` §4.3 "Return to the last side you were on").
    #[serde(default)]
    pub(crate) chat_mode: bool,
    /// Last chat viewed (return to when opening Chat).
    #[serde(default)]
    pub(crate) chat_active: Option<String>,
    /// Width of left dock (shared in Explorer, Git, Todo, Fleet sidebar, chat list).
    /// `0` is unsaved = default width.
    #[serde(default)]
    pub(crate) left_dock_width: f32,
    /// Task pinned to the Fleet stage (space id, from left, maximum 3, O21). If I don't have it, I won't write it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) stage_pinned: Vec<String>,
    /// Number of stage rows 1..=3 (`0` is not saved = default).
    #[serde(default)]
    pub(crate) stage_columns: usize,
    /// The selected side before closing (true = permanent Agents / false = File tab).
    /// To restore the tab column (`restore_open_file` → `open_slot_files` → `select_tab`), move the selection to Editor
    /// This value will be overwritten later with `restore_window_state`. The old payload is Unknown
    /// is read as false, but in that case, if there is no tab, it will be normalized to Agent.
    #[serde(default)]
    pub(crate) selected_surface_agent: bool,
}

#[derive(Debug, Clone)]
pub struct SavedProject {
    pub root: PathBuf,
    pub open_files: Vec<PathBuf>,
    pub active_file: usize,
    pub pinned_files: Vec<PathBuf>,
}

#[derive(Debug, Clone, Default)]
pub struct RestoredTabs {
    pub files: Vec<PathBuf>,
    pub active: usize,
    /// `files` that was pinned (O26).
    pub pinned: Vec<PathBuf>,
}

impl RestoredTabs {
    pub fn single(file: PathBuf) -> Self {
        Self {
            files: vec![file],
            active: 0,
            pinned: Vec::new(),
        }
    }
}

/// Persistence handle for one window. If `window_id` is None, use DB but do not write window session
/// (offscreen shooting/probing: does not pollute the user's normal session).
#[derive(Clone)]
pub struct WindowPersistence {
    /// For `None`, the caller has already determined that "DB is unavailable/will not be used."
    /// None outside `Option<WindowPersistence>` is compatible with the old API and means "open it yourself if necessary."
    pub storage: Option<storage::Storage>,
    pub window_id: Option<String>,
    /// `project_colors` rows already read before the UI thread was registered. `None` = read them
    /// when the window is built (fine off the UI thread, e.g. tests).
    pub project_colors: Option<std::collections::HashMap<(String, String), u32>>,
}

/// ID of the new window. There should be no collision across processes (time + intra-process random number).
pub fn new_window_session_id() -> String {
    use std::hash::{BuildHasher, Hasher};
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_millis())
        .unwrap_or(0);
    let random = std::collections::hash_map::RandomState::new()
        .build_hasher()
        .finish();
    format!("{now:x}-{random:016x}")
}

/// Open the local DB (overwrite path with MYCODER_DB/do not open in test). Failures are output to standard error and None.
pub fn open_default_storage() -> Option<storage::Storage> {
    let db_path = std::env::var("MYCODER_DB")
        .map(PathBuf::from)
        .ok()
        .or_else(|| (!cfg!(test)).then(storage::default_db_path).flatten())?;
    match storage::Storage::open(&db_path) {
        Ok(storage) => Some(storage),
        Err(error) => {
            eprintln!("Unable to open local DB (hot exit/window session invalid): {error:#}");
            None
        }
    }
}

/// Split a window persistence handle into the DB, the window row id, and the project-color rows
/// (preloaded before the UI thread was registered, or None to read them on demand).
pub(crate) fn window_storage(
    window_persistence: Option<WindowPersistence>,
) -> (
    Option<storage::Storage>,
    Option<String>,
    Option<std::collections::HashMap<(String, String), u32>>,
) {
    match window_persistence {
        Some(WindowPersistence {
            storage,
            window_id,
            project_colors,
        }) => (storage, window_id, project_colors),
        None => (open_default_storage(), None, None),
    }
}

/// Make `window_sessions.payload` into a restoring type. If broken, None (discard that line).
pub fn decode_window_session(payload: &str) -> Option<(Vec<SavedProject>, usize)> {
    let state: PersistedState = serde_json::from_str(payload).ok()?;
    if state.projects.is_empty() {
        return None;
    }
    let projects = state
        .projects
        .into_iter()
        .map(|project| SavedProject {
            root: project.root,
            open_files: project.open_files,
            active_file: project.active_file,
            pinned_files: project.pinned_files,
        })
        .collect();
    Some((projects, state.active))
}

pub(crate) fn encode_window_session(state: &PersistedState) -> Option<String> {
    match serde_json::to_string(state) {
        Ok(payload) => Some(payload),
        Err(error) => {
            eprintln!("Unable to convert windows session to JSON: {error}");
            None
        }
    }
}

/// ⌘Q Inside? When exiting, the OS closes the window, but it does not indicate that the window has been closed by the user, so it does not mark it as closed.
/// (If attached, nothing will return on next startup).
static QUITTING: AtomicBool = AtomicBool::new(false);

pub fn mark_quitting() {
    QUITTING.store(true, Ordering::SeqCst);
}

pub fn is_quitting() -> bool {
    QUITTING.load(Ordering::SeqCst)
}

/// Confluence writers for window sessions (one window per window).
pub(crate) struct WindowSessionWriter {
    storage: storage::Storage,
    window_id: String,
    /// Mailbox for latest payload. The writer only writes what is ``latest at that time'' extracted from here.
    mailbox: Arc<Mutex<Option<String>>>,
    /// Is the writer running (avoid double startup)?
    running: Arc<AtomicBool>,
    /// Do not write after the window is closed (do not overwrite late after the close mark).
    closed: Arc<AtomicBool>,
    /// Fix the order of background save and exit flush.
    write_gate: Arc<Mutex<()>>,
}

impl WindowSessionWriter {
    pub(crate) fn window_id(&self) -> &str {
        &self.window_id
    }

    pub(crate) fn new(storage: storage::Storage, window_id: String) -> Self {
        Self {
            storage,
            window_id,
            mailbox: Arc::new(Mutex::new(None)),
            running: Arc::new(AtomicBool::new(false)),
            closed: Arc::new(AtomicBool::new(false)),
            write_gate: Arc::new(Mutex::new(())),
        }
    }

    /// Place the latest payload and wake it up in the background if there is no writer. Don't wait for DB on UI thread.
    pub(crate) fn save(&self, payload: String, executor: &BackgroundExecutor) {
        if self.closed.load(Ordering::SeqCst) {
            return;
        }
        *lock_mailbox(&self.mailbox) = Some(payload);
        if self.running.swap(true, Ordering::SeqCst) {
            return; // A running writer picks up the latest in the mailbox
        }
        let storage = self.storage.clone();
        let window_id = self.window_id.clone();
        let mailbox = self.mailbox.clone();
        let running = self.running.clone();
        let closed = self.closed.clone();
        let write_gate = self.write_gate.clone();
        executor
            .spawn(async move {
                loop {
                    let next = lock_mailbox(&mailbox).take();
                    let Some(payload) = next else {
                        running.store(false, Ordering::SeqCst);
                        // Do not miss the portion placed immediately after looking at the sky (the side that placed it has returned after seeing running=true).
                        if lock_mailbox(&mailbox).is_some() && !running.swap(true, Ordering::SeqCst)
                        {
                            continue;
                        }
                        break;
                    };
                    let _write_guard = write_gate
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                    if closed.load(Ordering::SeqCst) {
                        running.store(false, Ordering::SeqCst);
                        break;
                    }
                    if let Err(error) = storage.upsert_window_session(&window_id, &payload) {
                        eprintln!("Unable to save windows session: {error:#}");
                    }
                }
            })
            .detach();
    }

    /// ⌘Q / Just before reboot, synchronize and save the complete payload at that moment.
    ///
    /// Detached background tasks cannot be guaranteed to complete before the process ends. Set up `closed` first,
    /// By writing the latest value last after merging with the current write at the gate, it also prevents overtaking of the old payload.
    pub(crate) fn flush_for_quit(&self, payload: String) {
        // Must be durable before the process exits: blocking on the DB is intended (§9 exception).
        let _blocking = storage::AllowBlockingStorage::new();
        self.closed.store(true, Ordering::SeqCst);
        lock_mailbox(&self.mailbox).take();
        let _write_guard = self
            .write_gate
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Err(error) = self
            .storage
            .upsert_window_session(&self.window_id, &payload)
        {
            eprintln!("Unable to save windows session on exit: {error:#}");
        }
    }

    /// User closes window: Stops further writing and marks the line as closed (no-op from second time onwards).
    /// Write this synchronously so that the mark remains even if ⌘Q is performed immediately after closing the window (1 UPDATE/§9 exception).
    ///
    /// **Write out the last state of the window before marking it closed**. `final_payload` at the moment you close the window
    /// The complete payload created by Workspace (if None, the latest one in your mailbox). If I leave this place
    /// "Close the tab and immediately close the window" means that the last tab operation was not performed, and it will be restored on the next startup.
    pub(crate) fn close(&self, final_payload: Option<String>) {
        // The last state and the closed mark must be durable before the window goes away:
        // blocking on the DB is intended (§9 exception).
        let _blocking = storage::AllowBlockingStorage::new();
        if self.closed.swap(true, Ordering::SeqCst) {
            return;
        }
        let queued = lock_mailbox(&self.mailbox).take();
        let pending = final_payload.or(queued);
        // Write after merging with the running writer (don't be overtaken by the old payload).
        // The writer who took the gate sees `closed` and discards his portion).
        let _write_guard = self
            .write_gate
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(payload) = pending {
            if let Err(error) = self
                .storage
                .upsert_window_session(&self.window_id, &payload)
            {
                eprintln!(
                    "Unable to save the window session just before closing the window: {error:#}"
                );
            }
        }
        if let Err(error) = self.storage.mark_window_session_closed(&self.window_id) {
            eprintln!("Unable to mark windows session closed: {error:#}");
        }
    }
}

fn lock_mailbox(mailbox: &Mutex<Option<String>>) -> std::sync::MutexGuard<'_, Option<String>> {
    mailbox
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Register the hook for closing the window (call it immediately after opening the window). The path taken by the OS close button / ⌘⇧W.
///
/// 1. **If an agent or terminal is running in this window, issue a confirmation without closing it** (O4/R04/
///    `intercept_window_close`). GPUI's should-close can only have one per window, so
///    This hook itself must be included even if the window is not permanent (offscreen shooting).
/// 2. To close, mark your row in the DB as closed. It is not attached when destroying the window with ⌘Q ([`mark_quitting`]).
///
/// The × in your own titlebar does not go through here by hitting `remove_window()` directly, so it is the same checkpoint
/// Call (`Workspace::guard_window_close`) and `Workspace::mark_window_closed` yourself.
pub fn install_window_close_hook(window: &Window, cx: &App, persistence: &WindowPersistence) {
    let writer = match (persistence.storage.clone(), persistence.window_id.clone()) {
        (Some(storage), Some(window_id)) => Some(WindowSessionWriter::new(storage, window_id)),
        _ => None,
    };
    window.on_window_should_close(cx, move |window, cx| {
        if is_quitting() {
            return true;
        }
        if crate::workspace::intercept_window_close(window, cx) {
            return false;
        }
        // You cannot touch the Workspace writer here (this window is currently being updated,
        // `WindowHandle::update` flips nesting with Err). Add only the closed mark and close it on the Workspace side.
        // Let the writer live as is = what is left in the mailbox will be washed away by the background writer
        // (`upsert_window_session` does not touch closed_at, so the mark does not disappear).
        if let Some(writer) = &writer {
            writer.close(None);
        }
        true
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn window_session_payload_round_trip() {
        let state = PersistedState {
            projects: vec![
                PersistedProject {
                    root: PathBuf::from("/tmp/one"),
                    open_files: vec![
                        PathBuf::from("/tmp/one/a.rs"),
                        PathBuf::from("/tmp/one/b.rs"),
                    ],
                    active_file: 1,
                    pinned_files: vec![PathBuf::from("/tmp/one/a.rs")],
                },
                PersistedProject {
                    root: PathBuf::from("/tmp/two"),
                    open_files: Vec::new(),
                    active_file: 0,
                    pinned_files: Vec::new(),
                },
            ],
            active: 1,
            ..Default::default()
        };
        let payload = encode_window_session(&state).expect("Can be made into JSON");
        let (projects, active) = decode_window_session(&payload).expect("Can be restored");
        assert_eq!(active, 1);
        assert_eq!(projects.len(), 2);
        assert_eq!(projects[0].open_files, state.projects[0].open_files);
        assert_eq!(projects[0].active_file, 1);
        assert_eq!(projects[0].pinned_files, state.projects[0].pinned_files);
        assert!(
            !payload.contains("\"pinned_files\":[]"),
            "\u{30d4}\u{30f3}\u{7559}\u{3081}\u{304c}\u{7121}\u{3044}\u{6642}\u{306f}\u{66f8}\u{304b}\u{306a}\u{3044}\u{ff08}\u{53e4}\u{3044}\u{7248}\u{306e} payload \u{3068}\u{540c}\u{3058}\u{5f62}\u{ff09}"
        );
    }

    /// Fleet stage pin and row number (O21) remain in the window session. If it does not exist, do not write it (same form as payload in the old version).
    #[test]
    fn stage_pins_round_trip_through_the_window_session() {
        let state = PersistedState {
            stage_pinned: vec!["space-a".to_string(), "space-b".to_string()],
            stage_columns: 2,
            ..Default::default()
        };
        let payload = encode_window_session(&state).expect("Can be made into JSON");
        let restored: PersistedState = serde_json::from_str(&payload).expect("Readable");
        assert_eq!(restored.stage_pinned, state.stage_pinned);
        assert_eq!(restored.stage_columns, 2);
        let empty =
            encode_window_session(&PersistedState::default()).expect("Can be made into JSON");
        assert!(!empty.contains("stage_pinned"), "{empty}");
        let old: PersistedState = serde_json::from_str(r#"{"projects":[],"fleet_mode":true}"#)
            .expect("I can read old forms.");
        assert!(old.stage_pinned.is_empty());
        assert_eq!(old.stage_columns, 0);
    }

    /// The last selected side (Agents / File tab) also remains in the window session (A6/A30).
    /// Can be read even if the old payload has no fields (default is Editor = normalized to Agent if there is no tab).
    #[test]
    fn selected_surface_round_trips_through_the_window_session() {
        for agent in [true, false] {
            let state = PersistedState {
                selected_surface_agent: agent,
                ..Default::default()
            };
            let payload = encode_window_session(&state).expect("Can be made into JSON");
            assert!(
                payload.contains(&format!("\"selected_surface_agent\":{agent}")),
                "{payload}"
            );
            let restored: PersistedState = serde_json::from_str(&payload).unwrap();
            assert_eq!(restored.selected_surface_agent, agent);
        }
        let old: PersistedState = serde_json::from_str(r#"{"projects":[],"fleet_mode":true}"#)
            .expect("I can read old forms.");
        assert!(!old.selected_surface_agent);
    }

    #[test]
    fn empty_or_broken_payload_is_dropped() {
        assert!(decode_window_session(r#"{"projects":[],"active":0}"#).is_none());
        assert!(decode_window_session("not json").is_none());
    }

    #[test]
    fn window_session_ids_do_not_collide() {
        let first = new_window_session_id();
        let second = new_window_session_id();
        assert_ne!(first, second);
    }

    #[test]
    fn quit_flush_persists_the_latest_window_session_synchronously() {
        let suffix = new_window_session_id();
        let db_path = std::env::temp_dir().join(format!("mycoder-quit-flush-{suffix}.db"));
        let storage = storage::Storage::open(&db_path).unwrap();
        let writer = WindowSessionWriter::new(storage.clone(), "window-1".to_string());
        let payload = r#"{"projects":[{"root":"/tmp/latest"}]}"#.to_string();

        writer.flush_for_quit(payload.clone());

        assert_eq!(
            storage.claim_window_sessions().unwrap(),
            vec![("window-1".to_string(), payload)]
        );
        drop(writer);
        drop(storage);
        let _ = std::fs::remove_file(db_path);
    }
}
