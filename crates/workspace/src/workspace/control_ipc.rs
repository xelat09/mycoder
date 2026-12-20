//! Live GUI control IPC (FLEET-CONTROL-PLAN P5; the "follow-up" previewed at the top of `mcp.rs`).
//!
//! A running GUI accepts control from a headless CLI/MCP over a Unix socket (`~/.mycoder/gui.sock`, 0600).
//! This removes the **spawn gap** (`fleet_create_task` only created a worktree and could not
//! launch agents), letting supervision (P6) actually drive the fleet.
//!
//! **Single-writer principle (the database uses an exclusive lock)**: while the GUI is alive, all reads/writes of the Task ledger
//! go through the GUI's storage handle (one worker thread). A headless CLI/MCP with the DB
//! locked reads/writes through this socket instead (direct DB as before when the GUI is absent).
//!
//! Design:
//! - Protocol = one request per connection. One line of JSON request → one line of JSON response (`{"ok":bool,...}`).
//! - The accept loop is a std thread. **It does no I/O** (passes task ids straight to the UI; the UI
//!   resolves them in memory and only reads via the background executor + GUI's storage handle when needed.
//!   Discipline: never call Host/DB on the UI thread, ARCHITECTURE §9).
//! - Protected operations (spawn / send / transitions) live only on this socket = **only mycoder's MCP/CLI**
//!   (plan §0-8. We do not provide direct Herdr socket access, which would bypass the ledger and permissions).
//! - digest follows **three-tier compression**: fact layer + Tier1 (+ cached Tier2) only. Never return transcripts.

use crate::workspace::*;
use std::io::{BufRead as _, BufReader, Write as _};
use std::time::Duration;

/// Retry interval after a bind failure (waits for a live owner to disappear; also handles transient errors such as permissions).
const BIND_RETRY: Duration = Duration::from_secs(15);

/// Interval for checking "am I the current owner of this socket". A heartbeat so we can detect — and fix ourselves —
/// a socket file deleted externally or taken over by another process (2026-09-11).
const HEALTH_INTERVAL: Duration = Duration::from_secs(30);

/// GUI control IPC endpoint (overridable with `MYCODER_GUI_SOCK` for tests). Location decided by the `paths` crate.
///
/// - macOS/Linux: Unix domain socket path. Must be short enough for macOS's `SUN_LEN` (~104B).
/// - Windows: **named pipe name** (`\\.\pipe\mycoder-gui-<user>`), not a filesystem path.
pub fn control_socket_path() -> Option<PathBuf> {
    paths::runtime_socket()
}

/// Cap on the scrollback returned by `terminal_read` (terminal history is 10,000 lines).
const TERMINAL_READ_SCROLLBACK_MAX: u64 = 10_000;

/// Per-request wait limit for `terminal_wait`. Shorter than the response wait limit (30 seconds in `serve_connection`),
/// so the CLI repeats the request when it needs to wait longer.
const TERMINAL_WAIT_MAX: Duration = Duration::from_secs(20);

/// Upper bound on how often `terminal_wait` rechecks whether output has stopped.
const TERMINAL_WAIT_TICK: Duration = Duration::from_millis(250);

/// One terminal as seen by the CLI (which project it belongs to and where it is placed).
struct ControlTerminal {
    session_index: usize,
    terminal: Entity<TerminalView>,
    /// `"dock"` = a tab in the bottom dock / `"task"` = a terminal placed on a Fleet Task card.
    place: &'static str,
    /// Terminal addressable as `active` (the active tab of the bottom dock in the selected project).
    active: bool,
}

/// A CLI terminal handle (`t<number>`). It is a GUI entity number, so it is valid only while that GUI is alive
/// (after a restart or closing the terminal, fetch a new one with `mycodercli terminal list`).
fn terminal_handle(terminal: &Entity<TerminalView>) -> String {
    format!("t{}", terminal.entity_id().as_u64())
}

/// `open`'s `positions` (`mycodercli <path>:<line>[:<column>]`, 1-based) → 0-based (path, line, column).
/// Drops entries whose files do not exist (just as non-existent paths are not opened).
fn positions_from_params(params: &serde_json::Value) -> Vec<(PathBuf, usize, usize)> {
    params
        .get("positions")
        .and_then(serde_json::Value::as_array)
        .map(|values| {
            values
                .iter()
                .filter_map(|value| {
                    let path = PathBuf::from(value.get("path")?.as_str()?);
                    let line = value.get("line")?.as_u64()?;
                    let column = value
                        .get("column")
                        .and_then(serde_json::Value::as_u64)
                        .unwrap_or(1);
                    path.is_file().then(|| {
                        (
                            path,
                            line.saturating_sub(1) as usize,
                            column.saturating_sub(1) as usize,
                        )
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

/// One job passed from the accept thread to the UI thread (before I/O, with raw parameters).
pub(crate) struct ControlJob {
    method: String,
    params: serde_json::Value,
    /// Response (one line of JSON). The accept thread waits for it with recv_timeout.
    respond: std::sync::mpsc::Sender<serde_json::Value>,
}

pub(crate) fn ok(value: serde_json::Value) -> serde_json::Value {
    serde_json::json!({ "ok": true, "result": value })
}

pub(crate) fn err(message: impl std::fmt::Display) -> serde_json::Value {
    serde_json::json!({ "ok": false, "error": message.to_string() })
}

fn record_json(record: &storage::TaskSpaceRecord) -> serde_json::Value {
    serde_json::json!({
        "id": record.id,
        "repository_id": record.repository_id,
        "root": record.root,
        "branch": record.branch,
        "title": record.title,
        "kind": record.kind.as_str(),
        "phase": record.phase.as_str(),
        "base_oid": record.base_oid,
        "head_oid": record.head_oid,
        "result_summary": record.result_summary,
        "depends_on": record.depends_on,
        "parent": record.parent,
        "created_at": record.created_at,
        "updated_at": record.updated_at,
    })
}

/// Asks for the pid of the process currently listening on this socket (`control_ping`).
/// `None` if nobody is there, it is broken, or it does not answer.
///
/// `control_ping` is answered immediately by the accept thread (not via the UI thread). This separation avoids
/// mistaking a busy UI for a dead socket and reconnecting; it also underpins the guarantee that **the caller
/// does not get stuck even when waiting with the UI's consumption loop stopped**.
fn socket_owner_pid(path: &Path) -> Option<u32> {
    let mut stream = ControlStream::connect(path).ok()?;
    stream.set_read_timeout(Some(Duration::from_secs(2))).ok()?;
    stream
        .set_write_timeout(Some(Duration::from_secs(2)))
        .ok()?;
    writeln!(
        stream,
        "{}",
        serde_json::json!({ "method": "control_ping" })
    )
    .ok()?;
    stream.flush().ok()?;
    let mut line = String::new();
    BufReader::new(stream).read_line(&mut line).ok()?;
    let response: serde_json::Value = serde_json::from_str(&line).ok()?;
    response["result"]["pid"].as_u64().map(|pid| pid as u32)
}

impl Workspace {
    /// Starts the IPC server (once per window, from main). There is always **exactly one socket owner across
    /// processes/windows**; while a live owner exists, we get AddrInUse and enter periodic retry,
    /// and take over when the owner (a previous process or closed window) disappears. Without this self-healing, the state
    /// "GUI alive but socket dead" would become permanent, and `mycodercli` would incorrectly conclude the GUI is absent and
    /// fall back to launching a new instance (a cli.rs fallback cause, measured 2026-08-30).
    pub fn start_control_ipc(&mut self, cx: &mut Context<Self>) {
        let Some(socket_path) = control_socket_path() else {
            return;
        };
        // A unix socket is a file, so its parent directory must be created. Windows named pipes live in the
        // kernel namespace and have no notion of a parent directory, so nothing is created.
        #[cfg(unix)]
        if let Some(parent) = socket_path.parent() {
            if std::fs::create_dir_all(parent).is_err() {
                return;
            }
        }
        cx.spawn(async move |workspace, cx| {
            use futures::StreamExt as _;
            // The previous message, so the same bind failure is not logged every 15 seconds.
            let mut reported_failure: Option<String> = None;
            loop {
                // Detection of double binds, cleanup of dead socket files, and permissions (0600 /
                // the default DACL) all live in control_transport (WINDOWS-PORT.md §D2).
                let bind_path = socket_path.clone();
                let bound = cx
                    .background_executor()
                    .spawn(async move { ControlListener::bind(&bind_path) })
                    .await;
                let mut listener = match bound {
                    Ok(listener) => {
                        reported_failure = None;
                        listener
                    }
                    // AddrInUse = a live owner (another window/process) is listening. Take over once it disappears.
                    // Do **not** give up on other errors either (cleanup races, permissions, etc.) — returning here would
                    // freeze "GUI alive but socket dead" for the lifetime of the window,
                    // leaving both `mycodercli` and Remote (QR issuance) unable to find the GUI (measured 2026-09-11).
                    Err(error) => {
                        if error.kind() != std::io::ErrorKind::AddrInUse {
                            let text = error.to_string();
                            if reported_failure.as_deref() != Some(text.as_str()) {
                                eprintln!(
                                    "Could not open control IPC (retrying every {} seconds): {error}",
                                    BIND_RETRY.as_secs()
                                );
                                reported_failure = Some(text);
                            }
                        }
                        cx.background_executor().timer(BIND_RETRY).await;
                        if workspace.update(cx, |_, _| {}).is_err() {
                            return; // the window was closed
                        }
                        continue;
                    }
                };
                // stop = a marker that "this window stopped consuming". Since accept is blocking, set it,
                // then connect once to ourselves to wake it and fold up the listener (hand over the socket).
                let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
                let accept_stop = stop.clone();
                let (job_tx, mut job_rx) = futures::channel::mpsc::unbounded::<ControlJob>();
                // Accept loop (std thread): parses and turns requests into jobs. No I/O.
                std::thread::spawn(move || {
                    // Do not give up on transient failures (EINTR, etc.). Fold only after repeated failures,
                    // so we do not spin when Windows can no longer create another pipe instance.
                    let mut consecutive_failures = 0_u32;
                    loop {
                        match listener.accept() {
                            Ok(stream) => {
                                if accept_stop.load(std::sync::atomic::Ordering::Acquire) {
                                    break;
                                }
                                consecutive_failures = 0;
                                let job_tx = job_tx.clone();
                                std::thread::spawn(move || serve_connection(stream, job_tx));
                            }
                            Err(error) => {
                                if accept_stop.load(std::sync::atomic::Ordering::Acquire) {
                                    break;
                                }
                                consecutive_failures += 1;
                                if consecutive_failures >= 16 {
                                    eprintln!(
                                        "Control IPC accept failed repeatedly, folding: {error}"
                                    );
                                    break;
                                }
                            }
                        }
                    }
                });
                // UI-side consumption loop. An exhausted channel = the accept thread died → restart from bind.
                // Also check "am I the current owner" every HEALTH_INTERVAL.
                // If the socket file was deleted externally or taken over by another process, accept is never
                // called again (so the channel never runs dry), so the heartbeat side must detect it.
                let mut window_alive = true;
                loop {
                    let health_tick = Box::pin(cx.background_executor().timer(HEALTH_INTERVAL));
                    match futures::future::select(job_rx.next(), health_tick).await {
                        futures::future::Either::Left((Some(job), _)) => {
                            if workspace
                                .update(cx, |workspace, cx| {
                                    workspace.handle_control_job(job, cx);
                                })
                                .is_err()
                            {
                                window_alive = false; // the window was closed
                                break;
                            }
                        }
                        // The accept thread folded (job_tx was dropped)
                        futures::future::Either::Left((None, _)) => break,
                        futures::future::Either::Right(_) => {
                            let probe_path = socket_path.clone();
                            let owner = cx
                                .background_executor()
                                .spawn(async move { socket_owner_pid(&probe_path) })
                                .await;
                            if owner == Some(std::process::id()) {
                                continue; // healthy
                            }
                            // Nobody is listening (cleaned up) or another process owns it. Reconnect —
                            // if the other side is alive, the next bind will enter the waiting side with AddrInUse.
                            eprintln!(
                                "Lost the control IPC socket (reply pid: {owner:?}). Reconnecting"
                            );
                            break;
                        }
                    }
                }
                stop.store(true, std::sync::atomic::Ordering::Release);
                let _ = ControlStream::connect(&socket_path); // wake accept once so it folds
                if !window_alive {
                    return; // another window's periodic retry will take over the socket
                }
                cx.background_executor()
                    .timer(std::time::Duration::from_secs(1))
                    .await;
            }
        })
        .detach();
    }

    /// One job on the UI thread. Answers in-memory requests immediately; sends DB-dependent ones to the background
    /// (using the GUI's storage handle = single worker, so there is no lock conflict with headless).
    fn handle_control_job(&mut self, job: ControlJob, cx: &mut Context<Self>) {
        let ControlJob {
            method,
            params,
            respond,
        } = job;
        let task_id = params
            .get("task_id")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("")
            .to_string();
        match method.as_str() {
            "open" => {
                // "Open in this window" from the `mycodercli` CLI (cli.rs). Assumes absolute paths (making them
                // absolute is the CLI's job, since it knows the cwd). Non-existent ones are skipped, not opened, so the CLI warns.
                let (paths, skipped): (Vec<PathBuf>, Vec<PathBuf>) = params
                    .get("paths")
                    .and_then(serde_json::Value::as_array)
                    .map(|values| {
                        values
                            .iter()
                            .filter_map(serde_json::Value::as_str)
                            .map(PathBuf::from)
                            .partition(|path| path.exists())
                    })
                    .unwrap_or_default();
                let opened = paths.len();
                self.queue_external_paths(paths);
                // `mycodercli <path>:<line>[:<column>]` (line/column 1-based). The CLI sends `path:line` separately
                // (distinguishing files whose names contain `:12` is the CLI's job, since it can check existence).
                for (path, line, column) in positions_from_params(&params) {
                    self.queue_shell_effect(ShellEffect::OpenExternalGoto { path, line, column });
                }
                // Rendering stops while minimized/hidden. Don't rely only on the queue waiting for a render;
                // restore the window at the end of the effect cycle and consume the request.
                if let Some(handle) = self
                    .window_handle
                    .and_then(|handle| handle.downcast::<Workspace>())
                {
                    cx.defer(move |cx| {
                        if let Err(error) = handle.update(cx, |workspace, window, cx| {
                            window.activate_window();
                            workspace.process_pending_shell_effects(window, cx);
                        }) {
                            eprintln!("Could not handle the CLI open: {error:#}");
                        }
                    });
                }
                // Even with zero paths (bare `mycodercli`), bring the window forward = a way to "call the running mycoder".
                cx.activate(true);
                cx.notify();
                let _ = respond.send(ok(serde_json::json!({
                    "opened": opened,
                    "skipped": skipped,
                })));
            }
            "spawn_agent" => {
                let agent = params
                    .get("agent")
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_string);
                let prompt = params
                    .get("prompt")
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_string);
                // If already open, respond immediately; otherwise resolve the record in the background, then open.
                if let Some(index) = self.session_index_by_task(&task_id) {
                    let result = self.ipc_spawn_into(index, agent, prompt, cx);
                    let _ = respond.send(ok(result));
                    return;
                }
                let Some(storage) = self.persistence.storage.clone() else {
                    let _ = respond.send(err(i18n::t!("ipc.err_no_storage")));
                    return;
                };
                cx.spawn(async move |workspace, cx| {
                    let task_id_for_load = task_id.clone();
                    let record = cx
                        .background_executor()
                        .spawn(async move {
                            storage.load_task_spaces().map(|records| {
                                records
                                    .into_iter()
                                    .find(|record| record.id == task_id_for_load)
                            })
                        })
                        .await;
                    let response = match record {
                        Ok(Some(record)) => workspace
                            .update(cx, |workspace, cx| {
                                workspace.open_folder_in_rail(
                                    host::LocalHost::shared(),
                                    record.root.clone(),
                                    record.branch.clone(),
                                    cx,
                                );
                                match workspace.session_index_by_task(&record.id) {
                                    Some(index) => {
                                        ok(workspace.ipc_spawn_into(index, agent, prompt, cx))
                                    }
                                    None => err(i18n::t!(
                                        "ipc.err_open_worktree",
                                        "path" => record.root.display()
                                    )),
                                }
                            })
                            .unwrap_or_else(|_| err(i18n::t!("ipc.err_gui_gone"))),
                        Ok(None) => err(i18n::t!("ipc.err_task_not_found", "id" => task_id)),
                        Err(error) => err(format!("{error:#}")),
                    };
                    let _ = respond.send(response);
                })
                .detach();
            }
            "send" => {
                let Some(message) = params
                    .get("message")
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_string)
                else {
                    let _ = respond.send(err(i18n::t!("ipc.err_message_required")));
                    return;
                };
                let Some(index) = self.session_index_by_task(&task_id) else {
                    let _ = respond.send(err(i18n::t!("ipc.err_task_not_open_spawn")));
                    return;
                };
                let panel = self.project_sessions.projects[index].session.fleet_agents[0].clone();
                panel.update(cx, |panel, cx| panel.send_prompt_text(message, cx));
                cx.notify();
                let _ = respond.send(ok(serde_json::json!({ "session_index": index })));
            }
            "digest" => {
                let response = match self.session_index_by_task(&task_id) {
                    Some(index) => ok(self.ipc_digest(index, cx)),
                    None => err(i18n::t!("ipc.err_task_not_open")),
                };
                let _ = respond.send(response);
            }
            "task" => {
                // An open slot is freshest in memory (GUI is the sole writer); otherwise read the ledger.
                if let Some(index) = self.session_index_by_task(&task_id) {
                    let slot = &self.project_sessions.projects[index];
                    let record = slot.task_space.to_record(slot);
                    let _ = respond.send(ok(record_json(&record)));
                    return;
                }
                self.respond_from_storage(
                    respond,
                    move |storage| {
                        let record = storage
                            .load_task_spaces()?
                            .into_iter()
                            .find(|record| record.id == task_id)
                            .ok_or_else(|| {
                                anyhow::anyhow!(i18n::t!("ipc.err_task_not_found", "id" => task_id))
                            })?;
                        Ok(record_json(&record))
                    },
                    cx,
                );
            }
            "tasks" => {
                self.respond_from_storage(
                    respond,
                    move |storage| {
                        Ok(serde_json::Value::Array(
                            storage
                                .load_task_spaces()?
                                .into_iter()
                                .map(|record| record_json(&record))
                                .collect(),
                        ))
                    },
                    cx,
                );
            }
            "update_task" => {
                let Some(phase) = params
                    .get("phase")
                    .and_then(serde_json::Value::as_str)
                    .and_then(TaskPhase::from_str)
                else {
                    let _ = respond.send(err(i18n::t!("ipc.err_bad_phase")));
                    return;
                };
                let summary = params
                    .get("summary")
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_string);
                // An open slot goes to the GUI's transition entry point (memory + ledger + news are all available).
                if let Some(index) = self.session_index_by_task(&task_id) {
                    if let Some(slot) = self.project_sessions.projects.get_mut(index) {
                        if let Some(summary) = &summary {
                            slot.task_space.result_summary =
                                Some(SharedString::from(summary.clone()));
                        }
                    }
                    self.transition_task_space(
                        index,
                        phase,
                        "orchestration_api",
                        summary.as_deref(),
                        cx,
                    );
                    let slot = &self.project_sessions.projects[index];
                    let record = slot.task_space.to_record(slot);
                    let _ = respond.send(ok(record_json(&record)));
                    return;
                }
                // A closed Task advances only the ledger (same content as a headless update, via the GUI's handle).
                self.respond_from_storage(
                    respond,
                    move |storage| {
                        let mut record = storage
                            .load_task_spaces()?
                            .into_iter()
                            .find(|record| record.id == task_id)
                            .ok_or_else(|| {
                                anyhow::anyhow!(i18n::t!("ipc.err_task_not_found", "id" => task_id))
                            })?;
                        record.phase = phase;
                        record.result_summary = summary.clone().or(record.result_summary);
                        let payload = serde_json::json!({
                            "phase": phase.as_str(),
                            "source": "orchestration_api_via_gui",
                            "summary": summary,
                        })
                        .to_string();
                        storage.commit_task_transition(&record, &payload)?;
                        Ok(record_json(&record))
                    },
                    cx,
                );
            }
            "adopt_task" => {
                // Puts a Task created by headless `fleet create` on screen like a ＋ Task (slot, Fleet cell,
                // parent/child, launching the owner). The CLI already created the worktree and ran prep scripts. Writing to the ledger
                // also happens here (GUI = sole writer) via `register_created_task`.
                let text = |key: &str| {
                    params
                        .get(key)
                        .and_then(serde_json::Value::as_str)
                        .map(str::to_string)
                };
                let (Some(root), Some(branch)) = (text("root"), text("branch")) else {
                    let _ = respond.send(err(i18n::t!("ipc.err_root_branch_required")));
                    return;
                };
                let root = PathBuf::from(root);
                let title = text("title").unwrap_or_default();
                let prompt = text("prompt").unwrap_or_default();
                let failure = (text("phase").as_deref() == Some(TaskPhase::Failed.as_str()))
                    .then(|| text("result_summary"))
                    .flatten();
                let parent = text("parent").map(SpaceId);
                let task = super::fleet_view::FanoutTask {
                    slug_source: title.clone(),
                    // The CLI decided the name. Do not auto-rename from the thread name (`auto_branch_plan`).
                    branch: Some(branch.clone()),
                    agent: None,
                    title_suffix: None,
                };
                let local: Arc<dyn host::Host> = host::LocalHost::shared();
                let space = self.register_created_task(
                    &local,
                    root.clone(),
                    branch,
                    failure,
                    &prompt,
                    &task,
                    parent,
                    cx,
                );
                let Some(index) =
                    space.and_then(|space| self.session_index_by_task(space.as_str()))
                else {
                    let _ = respond.send(err(i18n::t!(
                        "ipc.err_open_worktree",
                        "path" => root.display()
                    )));
                    return;
                };
                // The name is the caller's title (not the first line of the instruction).
                if !title.trim().is_empty() {
                    self.project_sessions.projects[index].task_space.title = title.into();
                    self.persist_new_task_space(index, cx);
                }
                self.hint_fleet_mode_once(cx);
                cx.notify();
                let slot = &self.project_sessions.projects[index];
                let _ = respond.send(ok(record_json(&slot.task_space.to_record(slot))));
            }
            "record_task" => {
                // Ledger registration for headless `fleet create` (worktree already made by the CLI; GUI = sole writer).
                let record = storage::TaskSpaceRecord {
                    // record JSON uses "id" (the record_json shape); "task_id" is the convention of other methods, so accept both.
                    id: params
                        .get("id")
                        .and_then(serde_json::Value::as_str)
                        .unwrap_or(&task_id)
                        .to_string(),
                    repository_id: params
                        .get("repository_id")
                        .and_then(serde_json::Value::as_str)
                        .unwrap_or_default()
                        .to_string(),
                    root: PathBuf::from(
                        params
                            .get("root")
                            .and_then(serde_json::Value::as_str)
                            .unwrap_or_default(),
                    ),
                    branch: params
                        .get("branch")
                        .and_then(serde_json::Value::as_str)
                        .map(str::to_string),
                    title: params
                        .get("title")
                        .and_then(serde_json::Value::as_str)
                        .unwrap_or_default()
                        .to_string(),
                    kind: if params.get("kind").and_then(serde_json::Value::as_str)
                        == Some("integration")
                    {
                        SpaceKind::Integration
                    } else {
                        SpaceKind::Task
                    },
                    phase: params
                        .get("phase")
                        .and_then(serde_json::Value::as_str)
                        .and_then(TaskPhase::from_str)
                        .unwrap_or(TaskPhase::Planned),
                    base_oid: params
                        .get("base_oid")
                        .and_then(serde_json::Value::as_str)
                        .map(str::to_string),
                    head_oid: params
                        .get("head_oid")
                        .and_then(serde_json::Value::as_str)
                        .map(str::to_string),
                    result_summary: None,
                    depends_on: Vec::new(),
                    parent: params
                        .get("parent")
                        .and_then(serde_json::Value::as_str)
                        .map(str::to_string),
                    created_at: params
                        .get("created_at")
                        .and_then(serde_json::Value::as_i64)
                        .unwrap_or(0),
                    updated_at: params
                        .get("updated_at")
                        .and_then(serde_json::Value::as_i64)
                        .unwrap_or(0),
                };
                if record.id.is_empty() {
                    let _ = respond.send(err(i18n::t!("ipc.err_record_id_required")));
                    return;
                }
                self.respond_from_storage(respond, move |storage| {
                    storage.upsert_task_space(&record)?;
                    storage.append_task_event(
                        &record.id,
                        "task_created",
                        &serde_json::json!({ "source": "orchestration_api_via_gui", "root": record.root })
                            .to_string(),
                    )?;
                    Ok(record_json(&record))
                }, cx);
            }
            // Captain's breakdown proposal (FLEET §5.5). No worktree is made; store the proposal in DB and show it in the action queue.
            // Show it only after it is saved to DB (so a proposal that failed to save does not linger on screen).
            "propose_tasks" => {
                let (tasks, note) = match crate::workspace::validate_proposed_tasks(&params) {
                    Ok(parsed) => parsed,
                    Err(message) => {
                        let _ = respond.send(err(message));
                        return;
                    }
                };
                let root = params
                    .get("root")
                    .and_then(serde_json::Value::as_str)
                    .map(PathBuf::from)
                    .unwrap_or_default();
                let root = paths::canonicalize(&root).unwrap_or(root);
                let Some(integration) = self.project_sessions.projects.iter().position(|slot| {
                    slot.task_space.is_integration()
                        && paths::canonicalize(slot.worktree.root())
                            .unwrap_or_else(|_| slot.worktree.root().to_path_buf())
                            == root
                }) else {
                    let _ = respond.send(err(i18n::t!("captain.proposal_err_no_integration")));
                    return;
                };
                let tasks_json = match serde_json::to_string(&tasks) {
                    Ok(json) => json,
                    Err(error) => {
                        let _ = respond.send(err(error));
                        return;
                    }
                };
                let Some(storage) = self.persistence.storage.clone() else {
                    let _ = respond.send(err(i18n::t!("ipc.err_no_storage")));
                    return;
                };
                let record = storage::CaptainProposalRecord {
                    id: crate::workspace::new_proposal_id(),
                    repository_id: self.project_sessions.projects[integration]
                        .repository_key()
                        .to_string(),
                    root,
                    note,
                    tasks: tasks_json,
                    status: storage::ProposalStatus::Pending,
                    outcome: None,
                    created_at: std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .map(|duration| duration.as_millis() as i64)
                        .unwrap_or(0),
                    resolved_at: None,
                };
                cx.spawn(async move |workspace, cx| {
                    let stored = record.clone();
                    let saved = cx
                        .background_executor()
                        .spawn(async move { storage.insert_captain_proposal(&stored) })
                        .await;
                    let response = match saved {
                        Err(error) => err(format!("{error:#}")),
                        Ok(()) => {
                            let id = record.id.clone();
                            let rows = tasks.len();
                            let _ = workspace.update(cx, |workspace, cx| {
                                workspace.add_captain_proposal(
                                    super::captain_proposals::CaptainProposal {
                                        selected: vec![true; tasks.len()],
                                        tasks,
                                        record,
                                    },
                                    cx,
                                );
                            });
                            ok(serde_json::json!({
                                "proposal_id": id,
                                "status": "pending",
                                "rows": rows,
                                "message": i18n::t!("captain.proposal_pending_reply"),
                            }))
                        }
                    };
                    let _ = respond.send(response);
                })
                .detach();
            }
            // Captain's recommendation (end of FLEET §5.5). Attach only to the current awaiting-approval request; do not reply.
            // A recommendation is meaningful only for the current approval, so it is not stored in DB (without a GUI, the CLI rejects it).
            "recommend" => {
                let response = match self.accept_captain_recommendation(&params, cx) {
                    Ok(value) => ok(value),
                    Err(message) => err(message),
                };
                if let Err(error) = respond.send(response) {
                    eprintln!("Could not reply with a recommendation (the requester disconnected): {error}");
                }
            }
            "set_depends" => {
                let depends_on: Vec<String> = params
                    .get("depends_on")
                    .and_then(serde_json::Value::as_array)
                    .map(|values| {
                        values
                            .iter()
                            .filter_map(serde_json::Value::as_str)
                            .map(str::to_string)
                            .collect()
                    })
                    .unwrap_or_default();
                self.respond_from_storage(
                    respond,
                    move |storage| {
                        storage.set_task_depends(&task_id, &depends_on)?;
                        Ok(serde_json::json!({ "task_id": task_id, "depends_on": depends_on }))
                    },
                    cx,
                );
            }
            "events" => {
                let since = params
                    .get("since_id")
                    .and_then(serde_json::Value::as_i64)
                    .unwrap_or(0);
                self.respond_from_storage(respond, move |storage| {
                    Ok(serde_json::Value::Array(
                        storage
                            .load_task_events_since(since, 200)?
                            .into_iter()
                            .map(|event| {
                                serde_json::json!({
                                    "id": event.id,
                                    "task_id": event.task_id,
                                    "kind": event.kind,
                                    "payload": serde_json::from_str::<serde_json::Value>(&event.payload)
                                        .unwrap_or(serde_json::Value::String(event.payload)),
                                    "created_at": event.created_at,
                                })
                            })
                            .collect(),
                    ))
                }, cx);
            }
            // `mycoder fleet … active`: the Task selected in the GUI (same as Fleet's "selected Task" = the active slot).
            "active_task" => {
                let response = match self.active_slot() {
                    Some(slot) if slot.task_space.is_integration() => err(i18n::t!(
                        "ipc.err_active_is_integration",
                        "title" => slot.task_space.title.as_ref()
                    )),
                    Some(slot) => ok(serde_json::json!({
                        "task_id": slot.task_space.id.as_str(),
                        "title": slot.task_space.title.as_ref(),
                        "branch": slot.branch.clone().or_else(|| slot.worktree_branch.clone()),
                    })),
                    None => err(i18n::t!("ipc.err_no_active_task")),
                };
                let _ = respond.send(response);
            }
            // ── Terminals (`mycoder terminal …`; bottom-dock tabs and terminals on Task cards) ──
            "terminals" => {
                let only_task = params.get("task_id").and_then(serde_json::Value::as_str);
                let terminals: Vec<serde_json::Value> = self
                    .control_terminals(cx)
                    .into_iter()
                    .filter(|entry| {
                        only_task.is_none_or(|task| {
                            self.project_sessions.projects[entry.session_index]
                                .task_space
                                .id
                                .as_str()
                                == task
                        })
                    })
                    .map(|entry| self.terminal_entry_json(&entry, cx))
                    .collect();
                let _ = respond.send(ok(serde_json::Value::Array(terminals)));
            }
            "terminal_read" => {
                let response = match self.find_terminal(&params, cx) {
                    Ok(terminal) => {
                        let scrollback = params
                            .get("scrollback")
                            .and_then(serde_json::Value::as_u64)
                            .unwrap_or(0)
                            .min(TERMINAL_READ_SCROLLBACK_MAX)
                            as usize;
                        let screen = terminal.read(cx).read_screen(scrollback);
                        ok(serde_json::json!({
                            "handle": terminal_handle(&terminal),
                            "scrollback": screen.scrollback,
                            "lines": screen.visible,
                            "cursor": { "line": screen.cursor_line, "column": screen.cursor_column },
                            "exited": screen.exited,
                        }))
                    }
                    Err(message) => err(message),
                };
                let _ = respond.send(response);
            }
            "terminal_send" => {
                // Sent text is executed as-is in that terminal = only when a human enabled it in settings (default off).
                if !settings::get(cx).allow_terminal_send {
                    let _ = respond.send(err(i18n::t!("ipc.err_terminal_send_disabled")));
                    return;
                }
                let terminal = match self.find_terminal(&params, cx) {
                    Ok(terminal) => terminal,
                    Err(message) => {
                        let _ = respond.send(err(message));
                        return;
                    }
                };
                let enter = params
                    .get("enter")
                    .and_then(serde_json::Value::as_bool)
                    .unwrap_or(false);
                let text = params
                    .get("text")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or_default();
                if text.is_empty() && !enter {
                    let _ = respond.send(err(i18n::t!("ipc.err_text_required")));
                    return;
                }
                let input = if enter {
                    format!("{text}\r")
                } else {
                    text.to_string()
                };
                terminal.read(cx).send_input(&input);
                let _ = respond.send(ok(serde_json::json!({
                    "handle": terminal_handle(&terminal),
                    "bytes": input.len(),
                })));
            }
            "terminal_wait" => {
                let terminal = match self.find_terminal(&params, cx) {
                    Ok(terminal) => terminal,
                    Err(message) => {
                        let _ = respond.send(err(message));
                        return;
                    }
                };
                let idle_target = Duration::from_millis(
                    params
                        .get("idle_ms")
                        .and_then(serde_json::Value::as_u64)
                        .unwrap_or(2_000),
                );
                // Cut one request's wait shorter than the response wait limit (30 seconds in serve_connection).
                // The CLI repeats when it needs to wait longer (`idle: false` is returned).
                let wait_limit = Duration::from_millis(
                    params
                        .get("timeout_ms")
                        .and_then(serde_json::Value::as_u64)
                        .unwrap_or(TERMINAL_WAIT_MAX.as_millis() as u64),
                )
                .min(TERMINAL_WAIT_MAX);
                let started = std::time::Instant::now();
                let handle = terminal_handle(&terminal);
                cx.spawn(async move |_workspace, cx| loop {
                    let (idle, exited) = terminal.read_with(cx, |terminal, _| {
                        (terminal.output_idle(), terminal.has_exited())
                    });
                    let reached = idle >= idle_target;
                    if reached || exited || started.elapsed() >= wait_limit {
                        let _ = respond.send(ok(serde_json::json!({
                            "handle": handle,
                            "idle": reached,
                            "idle_ms": idle.as_millis() as u64,
                            "exited": exited,
                        })));
                        return;
                    }
                    let remaining = idle_target.saturating_sub(idle);
                    cx.background_executor()
                        .timer(remaining.clamp(Duration::from_millis(50), TERMINAL_WAIT_TICK))
                        .await;
                })
                .detach();
            }
            // `mycodercli --diff <a> <b>`: opens a diff of two files in the existing diff tab (a read-only transient tab).
            "open_diff" => self.open_diff_from_control(&params, respond, cx),
            other => {
                let _ = respond.send(err(i18n::t!("ipc.err_unknown_method", "name" => other)));
            }
        }
    }

    /// Terminals across all projects (bottom-dock tabs + terminals on Task cards + terminals in editor-area tabs).
    /// Does not start PTYs.
    fn control_terminals(&self, cx: &App) -> Vec<ControlTerminal> {
        let mut terminals = Vec::new();
        for (session_index, session) in self.project_sessions.sessions().enumerate() {
            let dock = session.terminal_dock.read(cx);
            // Editor-area tabs (O24) also carry a dock id, so distinguish them by id.
            let editor_sessions: Vec<u64> = session
                .editor_area
                .tabs
                .iter()
                .filter_map(|tab| tab.terminal().map(|(_, id)| id))
                .collect();
            let (tabs, active_tab) = dock.tab_terminals();
            for (tab_index, terminal) in tabs.iter().enumerate() {
                terminals.push(ControlTerminal {
                    session_index,
                    terminal: terminal.clone(),
                    place: "dock",
                    // `active` refers to the active tab of the bottom dock in the selected project.
                    active: session_index == self.project_sessions.active
                        && tab_index == active_tab,
                });
            }
            for (id, terminal) in dock.placed_terminals() {
                terminals.push(ControlTerminal {
                    session_index,
                    terminal,
                    place: if editor_sessions.contains(&id) {
                        "editor"
                    } else {
                        "task"
                    },
                    active: false,
                });
            }
        }
        terminals
    }

    fn terminal_entry_json(&self, entry: &ControlTerminal, cx: &App) -> serde_json::Value {
        let slot = &self.project_sessions.projects[entry.session_index];
        let terminal = entry.terminal.read(cx);
        serde_json::json!({
            "handle": terminal_handle(&entry.terminal),
            "task_id": slot.task_space.id.as_str(),
            "title": slot.task_space.title.as_ref(),
            "branch": slot.branch.clone().or_else(|| slot.worktree_branch.clone()),
            "place": entry.place,
            "active": entry.active,
            "exited": terminal.has_exited(),
            "idle_ms": terminal.output_idle().as_millis() as u64,
        })
    }

    /// Resolves a request's `terminal` (a handle from `list`, or `active`) to a terminal.
    fn find_terminal(
        &self,
        params: &serde_json::Value,
        cx: &App,
    ) -> Result<Entity<TerminalView>, String> {
        let Some(handle) = params
            .get("terminal")
            .and_then(serde_json::Value::as_str)
            .filter(|handle| !handle.is_empty())
        else {
            return Err(i18n::t!("ipc.err_terminal_required"));
        };
        let terminals = self.control_terminals(cx);
        let found = if handle == "active" {
            terminals.into_iter().find(|entry| entry.active)
        } else {
            terminals
                .into_iter()
                .find(|entry| terminal_handle(&entry.terminal) == handle)
        };
        match found {
            Some(entry) => Ok(entry.terminal),
            None if handle == "active" => Err(i18n::t!("ipc.err_no_active_terminal")),
            None => Err(i18n::t!("ipc.err_terminal_not_found", "handle" => handle)),
        }
    }

    /// Builds a diff of two files in the background and opens it as a diff tab in the selected project (next effect cycle).
    fn open_diff_from_control(
        &mut self,
        params: &serde_json::Value,
        respond: std::sync::mpsc::Sender<serde_json::Value>,
        cx: &mut Context<Self>,
    ) {
        let path = |key: &str| {
            params
                .get(key)
                .and_then(serde_json::Value::as_str)
                .filter(|path| !path.is_empty())
                .map(PathBuf::from)
        };
        let (Some(left), Some(right)) = (path("left"), path("right")) else {
            let _ = respond.send(err(i18n::t!("ipc.err_diff_paths_required")));
            return;
        };
        if self.project_sessions.projects.is_empty() {
            let _ = respond.send(err(i18n::t!("ipc.err_no_project")));
            return;
        }
        cx.spawn(async move |workspace, cx| {
            let read = |path: &Path| -> Result<String, String> {
                if !path.is_file() {
                    return Err(i18n::t!("ipc.err_not_a_file", "path" => path.display()));
                }
                std::fs::read_to_string(path).map_err(|error| {
                    i18n::t!("ipc.err_read_file", "path" => path.display(), "error" => error)
                })
            };
            let (left_for_read, right_for_read) = (left.clone(), right.clone());
            let texts = cx
                .background_executor()
                .spawn(
                    async move { Ok::<_, String>((read(&left_for_read)?, read(&right_for_read)?)) },
                )
                .await;
            let (left_text, right_text) = match texts {
                Ok(texts) => texts,
                Err(message) => {
                    let _ = respond.send(err(message));
                    return;
                }
            };
            let Some(diff_text) = project::unified_diff_labeled(
                &left_text,
                &right_text,
                &left.display().to_string(),
                &right.display().to_string(),
            ) else {
                let _ = respond.send(ok(
                    serde_json::json!({ "opened": false, "identical": true }),
                ));
                return;
            };
            let response = workspace
                .update(cx, |workspace, cx| {
                    let file_name = |path: &Path| {
                        path.file_name()
                            .map(|name| name.to_string_lossy().into_owned())
                            .unwrap_or_default()
                    };
                    let title = left.with_file_name(format!(
                        "{} ⇄ {}",
                        file_name(&left),
                        file_name(&right)
                    ));
                    let mut buffer = Buffer::from_str(&diff_text);
                    buffer.set_read_only(true);
                    let active = workspace.project_sessions.active;
                    let Some(slot) = workspace.project_sessions.projects.get(active) else {
                        return err(i18n::t!("ipc.err_no_project"));
                    };
                    let target = SessionTarget::Slot(slot.task_space.id.clone());
                    workspace.queue_shell_effect(ShellEffect::TransientTab {
                        target,
                        title: title.clone(),
                        buffer: Box::new(buffer),
                    });
                    cx.activate(true);
                    cx.notify();
                    ok(serde_json::json!({ "opened": true, "title": title }))
                })
                .unwrap_or_else(|_| err(i18n::t!("ipc.err_gui_gone")));
            let _ = respond.send(response);
        })
        .detach();
    }

    /// Reads/writes via the GUI's storage handle (single worker) and replies (does not block the UI thread).
    fn respond_from_storage(
        &self,
        respond: std::sync::mpsc::Sender<serde_json::Value>,
        operation: impl FnOnce(&storage::Storage) -> anyhow::Result<serde_json::Value> + Send + 'static,
        cx: &mut Context<Self>,
    ) {
        let Some(storage) = self.persistence.storage.clone() else {
            let _ = respond.send(err(i18n::t!("ipc.err_no_storage")));
            return;
        };
        cx.background_executor()
            .spawn(async move {
                let response = match operation(&storage) {
                    Ok(value) => ok(value),
                    Err(error) => err(format!("{error:#}")),
                };
                let _ = respond.send(response);
            })
            .detach();
    }

    fn session_index_by_task(&self, task_id: &str) -> Option<usize> {
        self.project_sessions
            .projects
            .iter()
            .position(|slot| slot.task_space.id.as_str() == task_id)
    }

    /// Starts a thread assuming the slot is open (reuses an empty thread) and sends the prompt if needed.
    pub(super) fn ipc_spawn_into(
        &mut self,
        index: usize,
        agent: Option<String>,
        prompt: Option<String>,
        cx: &mut Context<Self>,
    ) -> serde_json::Value {
        // Also show it on the Task cell. The IPC launch target is fixed to the initial panel, independent of UI selection.
        let space_id = self.project_sessions.projects[index].task_space.id.clone();
        if !self
            .chrome
            .fleet_cells
            .iter()
            .any(|pane| matches!(pane, FleetPane::Task { space } if *space == space_id))
        {
            self.chrome
                .fleet_cells
                .push(FleetPane::Task { space: space_id });
        }
        let panel = self.project_sessions.projects[index].session.fleet_agents[0].clone();
        let thread_index = panel.update(cx, |panel, cx| {
            let thread_index = panel.acquire_thread(agent, cx);
            if let Some(prompt) = prompt {
                panel.send_prompt_text(prompt, cx); // TurnStarted → ledger moves to working via the existing path
            }
            thread_index
        });
        cx.notify();
        serde_json::json!({ "session_index": index, "thread_index": thread_index })
    }

    /// Fact layer + Tier1 (+ cached Tier2). **Never return the full transcript** (three-tier compression, plan §P5).
    /// For threads awaiting approval, include the request's id and text (to pass to `fleet_recommend`, FLEET §5.5) and any attached recommendation.
    fn ipc_digest(&self, index: usize, cx: &mut Context<Self>) -> serde_json::Value {
        let slot = &self.project_sessions.projects[index];
        let statuses = self.project_sessions.projects[index]
            .session
            .agent_statuses(cx);
        let threads: Vec<serde_json::Value> = statuses
            .iter()
            .map(|(panel, thread_index, status)| {
                let permission = panel.read(cx).permission_card(*thread_index).map(|card| {
                    let recommendation = self
                        .captain_recommendation_for(&slot.task_space.id, &card.id)
                        .map(|recommendation| {
                            serde_json::json!({
                                "verdict": recommendation.verdict.as_str(),
                                "reason": recommendation.reason.as_ref(),
                            })
                        });
                    serde_json::json!({
                        "id": card.id.as_ref(),
                        "title": card.title.as_ref(),
                        "recommendation": recommendation,
                    })
                });
                serde_json::json!({
                    "name": status.name.as_ref(),
                    "activity": match status.activity {
                        agent_panel::ThreadActivity::Idle => "idle",
                        agent_panel::ThreadActivity::Working => "working",
                        agent_panel::ThreadActivity::Blocked => "blocked",
                        agent_panel::ThreadActivity::Done { interrupted: false } => "done",
                        agent_panel::ThreadActivity::Done { interrupted: true } => "interrupted",
                    },
                    "agent": status.agent.as_ref(),
                    "digest": status.digest.as_ref().map(SharedString::as_ref),
                    "tier2": status.tier2.as_ref().map(SharedString::as_ref),
                    "plan_done": status.plan_done,
                    "plan_total": status.plan_total,
                    "files_touched": status.files_touched,
                    "tokens_used": status.tokens_used,
                    "turn_elapsed_secs": status.turn_elapsed_secs,
                    "permission": permission,
                })
            })
            .collect();
        serde_json::json!({
            "task_id": slot.task_space.id.as_str(),
            "title": slot.task_space.title.as_ref(),
            "kind": slot.task_space.kind.as_str(),
            "phase": slot.task_space.phase.as_str(),
            "branch": slot.branch.clone().or_else(|| slot.worktree_branch.clone()),
            "result_summary": slot.task_space.result_summary.as_ref().map(SharedString::as_ref),
            "threads": threads,
        })
    }
}

/// One connection = one request (no I/O; just parse and turn it into a job).
fn serve_connection(
    mut stream: ControlStream,
    job_tx: futures::channel::mpsc::UnboundedSender<ControlJob>,
) {
    let _ = stream.set_read_timeout(Some(std::time::Duration::from_secs(10)));
    let _ = stream.set_write_timeout(Some(std::time::Duration::from_secs(30)));
    // Read the request, then write the response on the same stream (one round trip per connection). We used to clone the
    // read end with `try_clone`, but duplicating a named pipe requires `DuplicateHandle`, and
    // in this shape, where reads and writes never run concurrently, that is unnecessary (borrowing the BufReader contents suffices).
    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    if reader.read_line(&mut line).is_err() {
        return;
    }
    let respond_line = |stream: &mut ControlStream, value: serde_json::Value| {
        let _ = writeln!(stream, "{value}");
        let _ = stream.flush();
    };
    let request: serde_json::Value = match serde_json::from_str(&line) {
        Ok(value) => value,
        Err(error) => {
            respond_line(
                reader.get_mut(),
                err(i18n::t!("ipc.err_bad_json", "detail" => error)),
            );
            return;
        }
    };
    let method = request
        .get("method")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("")
        .to_string();
    let params = request
        .get("params")
        .cloned()
        .unwrap_or(serde_json::json!({}));
    // Only the liveness check is answered **here**. It never goes to the UI thread, so we always know
    // who is listening on this socket even if the UI is stuck (the counterpart of socket_owner_pid).
    if method == "control_ping" {
        respond_line(
            reader.get_mut(),
            ok(serde_json::json!({ "pid": std::process::id() })),
        );
        return;
    }
    let (respond_tx, respond_rx) = std::sync::mpsc::channel();
    if job_tx
        .unbounded_send(ControlJob {
            method,
            params,
            respond: respond_tx,
        })
        .is_err()
    {
        respond_line(reader.get_mut(), err(i18n::t!("ipc.err_gui_gone")));
        return;
    }
    // spawn includes opening a worktree, so wait a little (one UI-thread job; usually instantaneous).
    match respond_rx.recv_timeout(std::time::Duration::from_secs(30)) {
        Ok(response) => respond_line(reader.get_mut(), response),
        Err(_) => respond_line(reader.get_mut(), err(i18n::t!("ipc.err_gui_timeout"))),
    }
}

// ---------------------------------------------------------------------------
// Tests — cover only the foundation of the heartbeat (socket ownership check). Paths requiring a window are out of scope.
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    /// Test listener. Keep the name short (bind fails for long socket paths).
    fn test_endpoint(label: &str) -> PathBuf {
        let unique = format!("nec-c{}-{label}", std::process::id());
        std::env::temp_dir().join(format!("{unique}.sock"))
    }

    /// `control_ping` is answered immediately on the accept side = the pid is returned even without a UI consumption loop.
    /// Being able to identify the socket owner externally is the precondition for heartbeat-based reconnection.
    #[test]
    fn ping_answers_with_our_pid_without_the_ui_loop() {
        let endpoint = test_endpoint("pg");
        let mut listener = ControlListener::bind(&endpoint).expect("Could not bind");
        // Do **not** create a job receiver (UI loop). If ping were routed there, no reply would come.
        let (job_tx, job_rx) = futures::channel::mpsc::unbounded::<ControlJob>();
        drop(job_rx);
        let server = std::thread::spawn(move || {
            let stream = listener.accept().expect("Could not accept");
            serve_connection(stream, job_tx);
        });

        assert_eq!(socket_owner_pid(&endpoint), Some(std::process::id()));

        server.join().expect("The server thread panicked");
        let _ = std::fs::remove_file(&endpoint);
    }

    /// A socket with no listener yields `None`, so the heartbeat can decide to reconnect.
    #[test]
    fn ping_to_a_socket_without_a_listener_is_none() {
        assert_eq!(socket_owner_pid(&test_endpoint("nl")), None);
    }

    // ── CLI terminals, active, diff (`mycoder terminal …` / `fleet … active` / `mycodercli --diff`) ──

    /// Temporary folder for tests (holds the project and settings). Never touches real settings.
    fn scratch(tag: &str) -> PathBuf {
        let directory =
            std::env::temp_dir().join(format!("mycoder_control_{}_{}", tag, std::process::id()));
        if directory.exists() {
            std::fs::remove_dir_all(&directory)
                .expect("Could remove leftovers from a previous run");
        }
        std::fs::create_dir_all(directory.join("project")).expect("Could create");
        std::fs::write(directory.join("settings.json"), r#"{"onboarded":true}"#).expect("Writable");
        directory
    }

    /// Opens a window with one project. Terminals in the bottom dock and on Task cards are made without PTYs.
    fn open_workspace<'a>(
        directory: &Path,
        cx: &'a mut gpui::TestAppContext,
    ) -> (Entity<Workspace>, &'a mut gpui::VisualTestContext) {
        let settings_path = directory.join("settings.json");
        cx.update(|cx| settings::init(Some(settings_path), None, cx));
        let project = directory.join("project");
        cx.add_window_view(|_window, cx| {
            Workspace::new(vec![project], theme_core::Theme::dark(), None, cx)
        })
    }

    /// Passes one request to the UI-thread entry point (`handle_control_job`) and receives the reply (without a socket).
    fn request(
        workspace: &Entity<Workspace>,
        cx: &mut gpui::VisualTestContext,
        method: &str,
        params: serde_json::Value,
    ) -> serde_json::Value {
        let (respond, reply) = std::sync::mpsc::channel();
        workspace.update(cx, |workspace, cx| {
            workspace.handle_control_job(
                ControlJob {
                    method: method.to_string(),
                    params,
                    respond,
                },
                cx,
            )
        });
        cx.run_until_parked();
        reply.try_recv().expect("A reply is available")
    }

    #[gpui::test]
    fn open_request_switches_folder_without_a_render(cx: &mut gpui::TestAppContext) {
        let directory = scratch("open_folder");
        let folder = directory.join("another folder ünicode");
        std::fs::create_dir_all(&folder).expect("Could create the folder");
        let folder = paths::canonicalize_or_keep(folder);
        let (workspace, cx) = open_workspace(&directory, cx);
        workspace.update_in(cx, |workspace, window, _| {
            workspace.window_handle = Some(window.window_handle());
        });
        let response = request(
            &workspace,
            cx,
            "open",
            serde_json::json!({"paths": [folder]}),
        );
        assert_eq!(response["result"]["opened"], 1);
        workspace.read_with(cx, |workspace, _| {
            assert!(!workspace
                .pending_shell_effects
                .iter()
                .any(|effect| matches!(effect, ShellEffect::OpenExternalPaths(_))));
            assert!(!workspace
                .pending_shell_effects
                .iter()
                .any(|effect| matches!(effect, ShellEffect::SwitchProject(_))));
            assert_eq!(workspace.active_slot().unwrap().worktree.root(), folder);
        });
        let _ = std::fs::remove_dir_all(directory);
    }

    /// Creates one bottom-dock tab and one terminal on a Task card, returning (tab, card).
    fn add_terminals(
        workspace: &Entity<Workspace>,
        cx: &mut gpui::VisualTestContext,
    ) -> (Entity<TerminalView>, Entity<TerminalView>) {
        workspace.update(cx, |workspace, cx| {
            let dock = workspace.project_sessions.projects[0]
                .session
                .terminal_dock
                .clone();
            dock.update(cx, |dock, cx| {
                dock.use_test_terminals();
                (dock.ensure_active_test(cx), dock.start_session(7, cx))
            })
        })
    }

    #[gpui::test]
    fn terminals_lists_dock_tabs_and_task_card_terminals(cx: &mut gpui::TestAppContext) {
        let directory = scratch("list");
        let (workspace, cx) = open_workspace(&directory, cx);
        let (tab, card) = add_terminals(&workspace, cx);
        let task_id = workspace.read_with(cx, |workspace, _| {
            workspace.project_sessions.projects[0]
                .task_space
                .id
                .0
                .clone()
        });

        let response = request(&workspace, cx, "terminals", serde_json::json!({}));
        assert_eq!(response["ok"], true, "{response}");
        let terminals = response["result"].as_array().expect("Array");
        assert_eq!(terminals.len(), 2);
        assert_eq!(terminals[0]["handle"], terminal_handle(&tab));
        assert_eq!(terminals[0]["place"], "dock");
        assert_eq!(terminals[0]["active"], true);
        assert_eq!(terminals[0]["task_id"], task_id.as_str());
        assert_eq!(terminals[1]["handle"], terminal_handle(&card));
        assert_eq!(terminals[1]["place"], "task");
        assert_eq!(terminals[1]["active"], false);
        assert!(terminals[0]["idle_ms"].is_u64());

        // Filter by Task (`mycodercli terminal list <task>`).
        let filtered = request(
            &workspace,
            cx,
            "terminals",
            serde_json::json!({ "task_id": task_id }),
        );
        assert_eq!(filtered["result"].as_array().map(Vec::len), Some(2));
        let other = request(
            &workspace,
            cx,
            "terminals",
            serde_json::json!({ "task_id": "other" }),
        );
        assert_eq!(other["result"].as_array().map(Vec::len), Some(0));

        // A terminal in an editor-area tab (O24) is `editor` (even though it has a dock id, it is not on a Task card).
        let editor_terminal = workspace.update_in(cx, |workspace, window, cx| {
            workspace.new_terminal_tab(&NewTerminalTab, window, cx);
            workspace
                .active_session_mut()
                .editor_area
                .tabs
                .last()
                .and_then(EditorTab::terminal)
                .map(|(view, _)| view.clone())
                .expect("Terminal tab")
        });
        let listed = request(&workspace, cx, "terminals", serde_json::json!({}));
        let terminals = listed["result"].as_array().expect("Array");
        assert_eq!(terminals.len(), 3);
        let places: Vec<(&str, &str)> = terminals
            .iter()
            .filter_map(|entry| Some((entry["handle"].as_str()?, entry["place"].as_str()?)))
            .collect();
        assert!(places.contains(&(terminal_handle(&editor_terminal).as_str(), "editor")));
        assert!(places.contains(&(terminal_handle(&card).as_str(), "task")));
        std::fs::remove_dir_all(&directory).expect("Could clean up");
    }

    #[gpui::test]
    fn terminal_read_send_and_wait_round_trip(cx: &mut gpui::TestAppContext) {
        let directory = scratch("rsw");
        let (workspace, cx) = open_workspace(&directory, cx);
        let (tab, card) = add_terminals(&workspace, cx);
        card.update(cx, |terminal, _| {
            terminal.feed_output_for_test(b"first\r\nsecond\r\n$ ")
        });
        let handle = terminal_handle(&card);

        let read = request(
            &workspace,
            cx,
            "terminal_read",
            serde_json::json!({ "terminal": handle, "scrollback": 5 }),
        );
        assert_eq!(read["ok"], true, "{read}");
        let lines: Vec<&str> = read["result"]["lines"]
            .as_array()
            .expect("Array")
            .iter()
            .filter_map(serde_json::Value::as_str)
            .collect();
        assert_eq!(&lines[..3], ["first", "second", "$"]);
        assert_eq!(read["result"]["cursor"]["line"], 2);
        // `active` is the bottom-dock tab of the selected project.
        let active = request(
            &workspace,
            cx,
            "terminal_read",
            serde_json::json!({ "terminal": "active" }),
        );
        assert_eq!(active["result"]["handle"], terminal_handle(&tab));
        let missing = request(
            &workspace,
            cx,
            "terminal_read",
            serde_json::json!({ "terminal": "t0" }),
        );
        assert_eq!(missing["ok"], false);

        // Sending is off by default (writes nothing until enabled in settings).
        let refused = request(
            &workspace,
            cx,
            "terminal_send",
            serde_json::json!({ "terminal": handle, "text": "ls", "enter": true }),
        );
        assert_eq!(refused["ok"], false);
        assert!(card.read_with(cx, |terminal, _| terminal
            .written_input_for_test()
            .is_empty()));
        cx.update(|_, cx| {
            settings::set_user_value(cx, "allow_terminal_send", serde_json::json!(true))
        })
        .expect("Could write test settings");
        let sent = request(
            &workspace,
            cx,
            "terminal_send",
            serde_json::json!({ "terminal": handle, "text": "ls", "enter": true }),
        );
        assert_eq!(sent["ok"], true, "{sent}");
        assert_eq!(sent["result"]["bytes"], 3);
        assert_eq!(
            card.read_with(cx, |terminal, _| terminal.written_input_for_test()),
            b"ls\r".to_vec()
        );

        // If output has stopped, reply immediately; otherwise reply idle=false at the deadline.
        let idle = request(
            &workspace,
            cx,
            "terminal_wait",
            serde_json::json!({ "terminal": handle, "idle_ms": 0 }),
        );
        assert_eq!(idle["result"]["idle"], true, "{idle}");
        let busy = request(
            &workspace,
            cx,
            "terminal_wait",
            serde_json::json!({ "terminal": handle, "idle_ms": 3_600_000, "timeout_ms": 0 }),
        );
        assert_eq!(busy["result"]["idle"], false, "{busy}");
        std::fs::remove_dir_all(&directory).expect("Could clean up");
    }

    #[gpui::test]
    fn active_task_names_the_selected_task_but_not_the_integration_space(
        cx: &mut gpui::TestAppContext,
    ) {
        let directory = scratch("active");
        let (workspace, cx) = open_workspace(&directory, cx);
        // A plain folder counts as the integration target, not an active Task.
        let refused = request(&workspace, cx, "active_task", serde_json::json!({}));
        assert_eq!(refused["ok"], false, "{refused}");
        let task_id = workspace.update(cx, |workspace, _| {
            let slot = &mut workspace.project_sessions.projects[0];
            slot.task_space.kind = SpaceKind::Task;
            slot.task_space.id.0.clone()
        });
        let active = request(&workspace, cx, "active_task", serde_json::json!({}));
        assert_eq!(active["ok"], true, "{active}");
        assert_eq!(active["result"]["task_id"], task_id.as_str());
        std::fs::remove_dir_all(&directory).expect("Could clean up");
    }

    /// Captain's recommendation (FLEET §5.5): `digest` returns the awaiting-approval request's id (how Captain learns the permission_id),
    /// `recommend` attaches only to that request. An attached recommendation also appears in `digest`. Unknown request ids are rejected.
    #[gpui::test]
    fn recommend_attaches_to_the_waiting_request_named_by_digest(cx: &mut gpui::TestAppContext) {
        let directory = scratch("recommend");
        // Captain is appointed; the agent launch command is a non-existent path (does not start a real agent).
        std::fs::write(
            directory.join("settings.json"),
            r#"{"onboarded":true,"agent_prewarm":false,"captain_agent":"Claude Code",
                "tier2_summaries":false,"agent_auto_name":false,
                "agent_servers":{"claude":{"type":"custom","command":"/nonexistent/mycoder-test-agent"}}}"#,
        )
        .expect("Writable");
        let (workspace, cx) = open_workspace(&directory, cx);
        let (task_id, panel) = workspace.update(cx, |workspace, _| {
            let slot = &mut workspace.project_sessions.projects[0];
            slot.task_space.kind = SpaceKind::Task;
            (
                slot.task_space.id.0.clone(),
                workspace.project_sessions.projects[0].session.fleet_agents[0].clone(),
            )
        });
        let _answers = panel.update(cx, |panel, cx| {
            panel.debug_request_permission("Bash: cargo test", cx)
        });
        cx.run_until_parked();

        let digest = request(
            &workspace,
            cx,
            "digest",
            serde_json::json!({ "task_id": task_id }),
        );
        let permission = digest["result"]["threads"][0]["permission"].clone();
        assert_eq!(permission["title"], "Bash: cargo test", "{digest}");
        assert!(permission["recommendation"].is_null());
        let permission_id = permission["id"]
            .as_str()
            .expect("The awaiting-approval id")
            .to_string();

        let accepted = request(
            &workspace,
            cx,
            "recommend",
            serde_json::json!({
                "task_id": task_id, "permission_id": permission_id,
                "verdict": "allow", "reason": "Only reads inside the worktree",
            }),
        );
        assert_eq!(accepted["ok"], true, "{accepted}");
        assert_eq!(accepted["result"]["status"], "shown");
        let digest = request(
            &workspace,
            cx,
            "digest",
            serde_json::json!({ "task_id": task_id }),
        );
        assert_eq!(
            digest["result"]["threads"][0]["permission"]["recommendation"]["verdict"],
            "allow"
        );

        let stale = request(
            &workspace,
            cx,
            "recommend",
            serde_json::json!({
                "task_id": task_id, "permission_id": "0-0", "verdict": "deny", "reason": "r",
            }),
        );
        assert_eq!(stale["ok"], false, "{stale}");
        assert!(
            stale["error"]
                .as_str()
                .is_some_and(|error| error.contains(&permission_id)),
            "Rejecting with the current request's id: {stale}"
        );
        std::fs::remove_dir_all(&directory).expect("Could clean up");
    }

    #[gpui::test]
    fn open_diff_opens_two_files_in_a_diff_tab(cx: &mut gpui::TestAppContext) {
        let directory = scratch("diff");
        let left = directory.join("left.txt");
        let right = directory.join("right.txt");
        std::fs::write(&left, "same\nold\n").expect("Writable");
        std::fs::write(&right, "same\nnew\n").expect("Writable");
        let (workspace, cx) = open_workspace(&directory, cx);

        let opened = request(
            &workspace,
            cx,
            "open_diff",
            serde_json::json!({ "left": left, "right": right }),
        );
        assert_eq!(opened["ok"], true, "{opened}");
        assert_eq!(opened["result"]["opened"], true);
        let title = directory.join("left.txt ⇄ right.txt");
        assert_eq!(opened["result"]["title"], title.display().to_string());
        // It becomes a diff tab on the next effect cycle (if not yet, it is pending).
        let text = workspace.update(cx, |workspace, cx| {
            let pending = workspace
                .pending_shell_effects
                .iter()
                .find_map(|effect| match effect {
                    ShellEffect::TransientTab { title, buffer, .. } => Some((title, buffer)),
                    _ => None,
                });
            if let Some((pending_title, buffer)) = pending {
                assert_eq!(pending_title, &title);
                return buffer.text();
            }
            let session = workspace
                .project_sessions
                .session(workspace.project_sessions.active)
                .expect("session index");
            let tab = session
                .editor_area
                .tabs
                .iter()
                .find(|tab| tab.path == title)
                .expect("There is a diff tab");
            tab.editor()
                .expect("The diff tab is an editor")
                .read(cx)
                .buffer()
                .text()
        });
        assert!(text.contains("-old"), "{text}");
        assert!(text.contains("+new"), "{text}");

        let identical = request(
            &workspace,
            cx,
            "open_diff",
            serde_json::json!({ "left": left, "right": left }),
        );
        assert_eq!(identical["result"]["identical"], true, "{identical}");
        let missing = request(
            &workspace,
            cx,
            "open_diff",
            serde_json::json!({ "left": left, "right": directory.join("nope.txt") }),
        );
        assert_eq!(missing["ok"], false);
        std::fs::remove_dir_all(&directory).expect("Could clean up");
    }

    /// `mycodercli <path>:<line>[:<column>]` positions arrive 1-based and are stored 0-based. Missing files are dropped.
    #[test]
    fn open_positions_become_zero_based_jumps() {
        let directory = scratch("goto");
        let file = directory.join("a.rs");
        std::fs::write(&file, "fn a() {}\n").expect("Writable");
        let positions = positions_from_params(&serde_json::json!({
            "positions": [
                { "path": file, "line": 3, "column": 2 },
                { "path": file, "line": 1 },
                { "path": directory.join("missing.rs"), "line": 9 },
            ]
        }));
        assert_eq!(positions, vec![(file.clone(), 2, 1), (file, 0, 0)]);
        assert!(positions_from_params(&serde_json::json!({})).is_empty());
        std::fs::remove_dir_all(&directory).expect("Could clean up");
    }

    /// Puts a Task (with a parent) created by headless `fleet create` on screen via `adopt_task`: it becomes a slot as a Task
    /// (not shown on the rail), a Fleet cell appears, and the parent and name are kept. An empty prompt does not launch an owner.
    #[gpui::test]
    fn adopt_task_puts_an_agent_created_task_on_the_fleet(cx: &mut gpui::TestAppContext) {
        let directory = scratch("adopt");
        let project = directory.join("project");
        let git = |dir: &Path, args: &[&str]| {
            child_process::command("git")
                .current_dir(dir)
                .args(args)
                .output()
                .expect("Ran git")
        };
        if !git(&project, &["init", "-q", "-b", "main"])
            .status
            .success()
        {
            return; // skip in environments without git
        }
        git(&project, &["config", "user.email", "t@example.com"]);
        git(&project, &["config", "user.name", "tester"]);
        git(&project, &["commit", "-q", "--allow-empty", "-m", "init"]);
        let child = directory.join("project-worktrees").join("child");
        let child_arg = child.to_string_lossy().to_string();
        git(
            &project,
            &["worktree", "add", "-q", "-b", "task/child", &child_arg],
        );
        let child = paths::canonicalize(&child).expect("The worktree exists");

        let (workspace, cx) = open_workspace(&directory, cx);
        let response = request(
            &workspace,
            cx,
            "adopt_task",
            serde_json::json!({
                "root": child,
                "branch": "task/child",
                "title": "child work",
                "phase": "planned",
                "parent": "space-parent",
                "prompt": "",
            }),
        );
        assert_eq!(response["ok"], true, "{response}");
        assert_eq!(response["result"]["kind"], "task");
        assert_eq!(response["result"]["title"], "child work");
        assert_eq!(response["result"]["parent"], "space-parent");

        workspace.read_with(cx, |workspace, _| {
            let slot = workspace
                .project_sessions
                .projects
                .iter()
                .find(|slot| slot.worktree.root() == child.as_path())
                .expect("It became a slot");
            assert!(
                !slot.task_space.is_integration(),
                "A Task not shown on the rail"
            );
            let space = slot.task_space.id.clone();
            assert!(
                workspace
                    .chrome
                    .fleet_cells
                    .iter()
                    .any(|pane| matches!(pane, FleetPane::Task { space: cell } if *cell == space)),
                "A Fleet cell appears"
            );
        });

        let missing = request(&workspace, cx, "adopt_task", serde_json::json!({}));
        assert_eq!(
            missing["ok"], false,
            "Rejects when root and branch are missing"
        );

        let _ = std::fs::remove_dir_all(&directory);
    }
}
