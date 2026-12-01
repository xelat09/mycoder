//! shell — run shell commands typed by the user when the composer starts with `!` (shell mode, #37).
//!
//! Same behavior as Claude Code CLI's bash mode: `!git status` isn't sent to the agent; it runs in that thread's
//! working directory (locally `$SHELL -c`, over SSH the Host's `sh -c`), and writes lines to the transcript:
//! `! <command>` and `⎿ output`. It isn't a model turn, so no tokens are used. The result is
//! wrapped in `<bash-input>` / `<bash-stdout>` / `<bash-stderr>` and attached to the **next prompt**; once attached,
//! mark it as consumed (the composer chip shows "will attach" and can be removed with ×).
//!
//! **Only interpret it when a human sends from the composer** ([`AgentPanel::submit`]'s entry point). Phone (remote
//! control), `mycodercli` / MCP (including Captain), Fleet notes, queue / steer, and handoff preambles all
//! go through `send_prompt_*`, so `!` arrives as literal text — no hole for AI or remote callers to run commands without approval.

use super::*;
use host::{CapturedOutput, CommandSpec, LiveOutput, UserCommandOutput};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

/// Output cap for the transcript and next prompt (combined stdout + stderr, in characters). Claude Code's
/// bash default is 30,000 characters. Beyond that, keep the head and tail, omit the middle, and note the omission.
const SHELL_OUTPUT_MAX_CHARS: usize = 30_000;

/// Capture limit per stream on the Host (bytes). Half at the head and half at the tail cover more than half of
/// [`SHELL_OUTPUT_MAX_CHARS`] even for 4-byte characters (the Host always keeps what's shown on screen).
const SHELL_CAPTURE_BYTES: usize = 128 * 1024;

/// Interval for redrawing newly arrived output into the `!` row (only redraw when something arrived).
const SHELL_LIVE_INTERVAL: std::time::Duration = std::time::Duration::from_millis(400);

/// Number of trailing output lines shown while running (everything, including folding rules, is shown when it finishes).
const SHELL_LIVE_TAIL_LINES: usize = 8;

/// Grace period before the runner sends SIGTERM when stopping (waited only on shutdown; [`AgentPanel::new`]).
/// The runner checks the stop flag every 20ms, so it usually arrives within this window.
pub(crate) const SHELL_STOP_ON_QUIT_WAIT: std::time::Duration =
    std::time::Duration::from_millis(60);

/// Whether the composer text is a shell command (returns what follows `!`, trimmed).
///
/// Only when the first character is `!` (input starting with whitespace, like ` !foo`, is still sent as text).
/// If nothing follows `!` (just `!` or whitespace), it isn't a command.
pub(crate) fn shell_command_input(text: &str) -> Option<&str> {
    let command = text.strip_prefix('!')?.trim();
    (!command.is_empty()).then_some(command)
}

/// Spec for running a human's command on this host (the user's shell `$SHELL -c`, or `sh -c` if unset).
fn shell_command_spec(host: &dyn Host, command: &str, cwd: &Path) -> CommandSpec {
    if let Some(shell) = std::env::var_os("SHELL").filter(|shell| !shell.is_empty()) {
        return CommandSpec::new(shell.to_string_lossy(), cwd).args(["-c", command]);
    }
    host.shell_script(command, cwd)
}

/// Shorten local paths relative to home (`~/…`).
fn tilde_path(path: &Path) -> String {
    match paths::home_dir().and_then(|home| path.strip_prefix(&home).ok().map(Path::to_path_buf)) {
        Some(relative) if relative.as_os_str().is_empty() => "~".to_string(),
        Some(relative) => format!("~/{}", relative.display()),
        None => path.display().to_string(),
    }
}

/// Sequence number of the run (key for delivering background results to the right row; row indices shift when history is replayed).
fn next_shell_run_id() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

/// State of a shell row. **No hue** (UI-SPEC §1.3): state is shown with text.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub(crate) enum ShellStatus {
    /// Running. `stopping` = stop flag set, waiting for it to finish (local).
    Running { stopping: bool },
    /// Finished (`None` = terminated by a signal).
    Exited(Option<i32>),
    /// Stopped, or mycoder exited while it was running.
    Interrupted,
    /// Couldn't start.
    Failed(SharedString),
}

/// One command run with `!` (a transcript `Entry::Shell`). Spilled to a temp file when the thread is closed (`ClosedThread`),
/// so it derives serde. Spilling happens after the run finishes, so the stop flag isn't saved.
#[derive(serde::Serialize, serde::Deserialize)]
pub(crate) struct ShellRun {
    pub(crate) id: u64,
    pub(crate) command: SharedString,
    /// Rounded stdout / stderr (terminal control characters removed, middle omitted if over the limit).
    pub(crate) stdout: SharedString,
    pub(crate) stderr: SharedString,
    /// Output shown on screen (stdout then stderr, merged into one stream like a terminal). Not rebuilt on every render.
    pub(crate) output: SharedString,
    pub(crate) status: ShellStatus,
    /// Planned attachment to the next prompt (`false` if attached, removed with ×, or restored). Not saved
    /// (never attached across restarts, same as handoff preambles).
    pub(crate) pending: bool,
    /// Stop flag (only while running).
    #[serde(skip)]
    cancel: Option<Arc<AtomicBool>>,
    /// Trailing output received while running (only while running; rendering peeks at it).
    #[serde(skip)]
    live: Option<LiveOutput>,
    /// Id of the row saved mid-run (when it finishes, rewrite that same row).
    stored_turn: Option<i64>,
}

impl ShellRun {
    fn running(command: &str, cancel: Arc<AtomicBool>, live: LiveOutput) -> ShellRun {
        ShellRun {
            id: next_shell_run_id(),
            command: SharedString::from(command.to_string()),
            stdout: SharedString::default(),
            stderr: SharedString::default(),
            output: SharedString::default(),
            status: ShellStatus::Running { stopping: false },
            pending: true,
            cancel: Some(cancel),
            live: Some(live),
            stored_turn: None,
        }
    }

    pub(crate) fn is_running(&self) -> bool {
        matches!(self.status, ShellStatus::Running { .. })
    }

    /// Last [`SHELL_LIVE_TAIL_LINES`] lines of output received while running (terminal control characters removed).
    fn live_tail(&self) -> Option<String> {
        let live = self.live.as_ref()?;
        let text = normalize_terminal_output(&String::from_utf8_lossy(&live.tail()));
        let lines: Vec<&str> = text
            .lines()
            .filter(|line| !line.trim().is_empty())
            .collect();
        let tail = lines[lines.len().saturating_sub(SHELL_LIVE_TAIL_LINES)..].join("\n");
        (!tail.is_empty()).then_some(tail)
    }

    /// Stop (esc / ■). `true` if running. Set the flag and wait for completion (output up to the stop still arrives).
    fn request_stop(&mut self) -> bool {
        let ShellStatus::Running { stopping } = self.status else {
            return false;
        };
        if let Some(cancel) = &self.cancel {
            cancel.store(true, Ordering::Release);
        }
        if !stopping {
            self.status = ShellStatus::Running { stopping: true };
        }
        true
    }

    /// Apply the background result.
    fn finish(&mut self, result: anyhow::Result<UserCommandOutput>) {
        self.cancel = None;
        self.live = None;
        match result {
            Ok(output) => {
                let (stdout, stderr) = shell_output_texts(&output.stdout, &output.stderr);
                self.set_output(SharedString::from(stdout), SharedString::from(stderr));
                self.status = if output.cancelled {
                    ShellStatus::Interrupted
                } else {
                    ShellStatus::Exited(output.status_code)
                };
            }
            Err(error) => {
                self.status = ShellStatus::Failed(SharedString::from(format!("{error:#}")));
            }
        }
    }

    /// Record the saved row's id (only when saved mid-run = rewrite it when finished).
    pub(crate) fn note_stored(&mut self, turn_id: i64) {
        if self.is_running() {
            self.stored_turn = Some(turn_id);
        }
    }

    /// Holds rounded stdout / stderr and prebuilds the single stream shown on screen ([`Self::output`]).
    fn set_output(&mut self, stdout: SharedString, stderr: SharedString) {
        self.output = match (stdout.is_empty(), stderr.is_empty()) {
            (false, false) => SharedString::from(format!("{stdout}\n{stderr}")),
            (false, true) => stdout.clone(),
            (true, false) => stderr.clone(),
            (true, true) => SharedString::default(),
        };
        self.stdout = stdout;
        self.stderr = stderr;
    }

    /// One-line status (none on success or while running). Shown with **neutral text** (no hue).
    pub(crate) fn status_label(&self) -> Option<String> {
        match &self.status {
            ShellStatus::Running { .. } | ShellStatus::Exited(Some(0)) => None,
            ShellStatus::Exited(Some(code)) => {
                Some(i18n::t!("agent.shell_exit_code", "code" => code))
            }
            ShellStatus::Exited(None) => Some(i18n::t!("agent.shell_signal")),
            ShellStatus::Interrupted => Some(i18n::t!("agent.shell_interrupted")),
            ShellStatus::Failed(message) => {
                Some(i18n::t!("agent.shell_failed", "message" => message.as_ref()))
            }
        }
    }

    /// Text used for copying and in-transcript search.
    pub(crate) fn plain_text(&self) -> String {
        let mut text = format!("! {}", self.command);
        if !self.output.is_empty() {
            text.push('\n');
            text.push_str(&self.output);
        }
        if let Some(label) = self.status_label() {
            text.push('\n');
            text.push_str(&label);
        }
        text
    }

    /// Contents of the DB turn (role `shell`, one JSON object).
    pub(crate) fn stored_content(&self) -> String {
        let (status, code, message) = match &self.status {
            ShellStatus::Running { .. } => ("running", None, None),
            ShellStatus::Exited(code) => ("exited", *code, None),
            ShellStatus::Interrupted => ("interrupted", None, None),
            ShellStatus::Failed(message) => ("failed", None, Some(message.to_string())),
        };
        serde_json::json!({
            "command": self.command.as_ref(),
            "stdout": self.stdout.as_ref(),
            "stderr": self.stderr.as_ref(),
            "status": status,
            "code": code,
            "message": message,
        })
        .to_string()
    }

    /// Restore from a DB turn. **Anything saved mid-run is read as "interrupted"** (a row left when mycoder
    /// exited or crashed). `None` if it can't be read.
    pub(crate) fn from_stored(content: &str) -> Option<ShellRun> {
        let value: serde_json::Value = serde_json::from_str(content).ok()?;
        let text = |key: &str| SharedString::from(value[key].as_str().unwrap_or("").to_string());
        let status = match value["status"].as_str()? {
            "exited" => ShellStatus::Exited(
                value["code"]
                    .as_i64()
                    .and_then(|code| i32::try_from(code).ok()),
            ),
            "failed" => ShellStatus::Failed(text("message")),
            // "running" / "interrupted" / the old remote "detached" are all read as "interrupted".
            _ => ShellStatus::Interrupted,
        };
        let mut run = ShellRun {
            id: next_shell_run_id(),
            command: SharedString::from(value["command"].as_str()?.to_string()),
            stdout: SharedString::default(),
            stderr: SharedString::default(),
            output: SharedString::default(),
            status,
            pending: false,
            cancel: None,
            live: None,
            stored_turn: None,
        };
        run.set_output(text("stdout"), text("stderr"));
        Some(run)
    }
}

/// Something to attach to the next prompt (a finished, not-yet-attached row). `None` if there is none.
/// Returns (text to attach, id of the attached row). The text goes at the end of `context_prefix` (ending with a newline).
pub(crate) fn pending_shell_attachment(entries: &[Entry]) -> Option<(String, Vec<u64>)> {
    let runs: Vec<&ShellRun> = entries
        .iter()
        .filter_map(|entry| match entry {
            Entry::Shell(run) if run.pending && !run.is_running() => Some(run.as_ref()),
            _ => None,
        })
        .collect();
    if runs.is_empty() {
        return None;
    }
    let mut text = i18n::t!("agent.shell_context_intro");
    text.push('\n');
    for run in &runs {
        text.push_str(&format!("<bash-input>{}</bash-input>\n", run.command));
        text.push_str(&format!("<bash-stdout>{}</bash-stdout>\n", run.stdout));
        text.push_str(&format!("<bash-stderr>{}</bash-stderr>\n", run.stderr));
        match &run.status {
            ShellStatus::Exited(Some(0)) | ShellStatus::Running { .. } => {}
            ShellStatus::Exited(Some(code)) => {
                text.push_str(&format!("<bash-exit-code>{code}</bash-exit-code>\n"));
            }
            _ => {
                if let Some(label) = run.status_label() {
                    text.push_str(&format!("<bash-note>{label}</bash-note>\n"));
                }
            }
        }
    }
    Some((text, runs.iter().map(|run| run.id).collect()))
}

/// Mark the attached row as consumed.
pub(crate) fn mark_shell_runs_delivered(entries: &mut [Entry], delivered: &[u64]) {
    for entry in entries {
        if let Entry::Shell(run) = entry {
            if delivered.contains(&run.id) {
                run.pending = false;
            }
        }
    }
}

/// Stop all running commands in the thread. `true` if any were running.
/// `finish_shell_run` delivers the result when each finishes (rewriting the saved row there too).
fn stop_thread_shell_runs(thread: &mut Thread) -> bool {
    let mut stopped = false;
    for entry in &mut thread.entries {
        if let Entry::Shell(run) = entry {
            stopped |= run.request_stop();
        }
    }
    stopped
}

/// Turn captured stdout / stderr into forms for the screen and prompt (remove terminal control characters; if the total
/// exceeds [`SHELL_OUTPUT_MAX_CHARS`], keep the head and tail and omit the middle).
pub(crate) fn shell_output_texts(
    stdout: &CapturedOutput,
    stderr: &CapturedOutput,
) -> (String, String) {
    let stdout = captured_text(stdout);
    let stderr = captured_text(stderr);
    let (stdout_budget, stderr_budget) = split_output_budget(
        stdout.chars().count(),
        stderr.chars().count(),
        SHELL_OUTPUT_MAX_CHARS,
    );
    (
        cut_middle(&stdout, stdout_budget),
        cut_middle(&stderr, stderr_budget),
    )
}

/// Turn the merged output into a string. If the Host omitted the middle ([`CapturedOutput::omitted`]), insert an omission
/// marker between head and tail.
fn captured_text(output: &CapturedOutput) -> String {
    let head = normalize_terminal_output(&decode_head(&output.head));
    if output.omitted == 0 {
        return head.trim_end().to_string();
    }
    let tail = normalize_terminal_output(&decode_tail(&output.tail));
    format!(
        "{}\n{}\n{}",
        head.trim_end(),
        i18n::t!("agent.shell_output_cut"),
        tail.trim().trim_start_matches('\n')
    )
}

/// Read the head as UTF-8; drop only a partial character at the end from truncation (no replacement character).
fn decode_head(bytes: &[u8]) -> String {
    match std::str::from_utf8(bytes) {
        Ok(text) => text.to_string(),
        Err(error) if error.error_len().is_none() => {
            String::from_utf8_lossy(&bytes[..error.valid_up_to()]).into_owned()
        }
        Err(_) => String::from_utf8_lossy(bytes).into_owned(),
    }
}

/// Read the tail as UTF-8; drop continuation bytes of a character cut at the start.
fn decode_tail(bytes: &[u8]) -> String {
    let start = bytes
        .iter()
        .take(3)
        .take_while(|byte| (**byte & 0xC0) == 0x80)
        .count();
    String::from_utf8_lossy(&bytes[start..]).into_owned()
}

/// Strip terminal control sequences: remove color escapes (CSI / OSC / charset selection), convert `\r\n` to newlines, and
/// treat a lone `\r` (progress-line overwrite) as rewriting the line (clear it when the next character arrives =
/// keep lines ending in `\r`). All other control characters besides newline and tab are discarded.
pub(crate) fn normalize_terminal_output(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    // Returned to line start (`\r`). Rewrite this line when the next character arrives.
    let mut carriage_return = false;
    while let Some(character) = chars.next() {
        if carriage_return && !character.is_control() {
            let line_start = out.rfind('\n').map_or(0, |index| index + 1);
            out.truncate(line_start);
            carriage_return = false;
        }
        match character {
            '\u{1b}' => match chars.next() {
                // CSI: parameters (0x30–0x3F) and intermediates (0x20–0x2F), then up to the final byte (0x40–0x7E).
                Some('[') => {
                    for next in chars.by_ref() {
                        if ('\u{40}'..='\u{7e}').contains(&next) {
                            break;
                        }
                    }
                }
                // OSC (title, links): up to BEL or ESC \.
                Some(']') => {
                    while let Some(next) = chars.next() {
                        if next == '\u{7}' {
                            break;
                        }
                        if next == '\u{1b}' {
                            if chars.peek() == Some(&'\\') {
                                chars.next();
                            }
                            break;
                        }
                    }
                }
                // Charset selection (three characters, e.g., `ESC ( B`).
                Some('(' | ')' | '*' | '+' | '-' | '.' | '/') => {
                    chars.next();
                }
                // Any other two-character escape.
                _ => {}
            },
            '\r' => carriage_return = chars.peek() != Some(&'\n'),
            '\n' => {
                carriage_return = false;
                out.push('\n');
            }
            '\t' => out.push('\t'),
            other if other.is_control() => {}
            other => out.push(other),
        }
    }
    out
}

/// Distribute the character budget between stdout and stderr. If one fits in half, give the rest to the other.
fn split_output_budget(stdout: usize, stderr: usize, limit: usize) -> (usize, usize) {
    if stdout + stderr <= limit {
        return (stdout, stderr);
    }
    let half = limit / 2;
    if stdout <= half {
        return (stdout, limit - stdout);
    }
    if stderr <= half {
        return (limit - stderr, stderr);
    }
    (half, limit - half)
}

/// If it exceeds `budget` characters, keep half at the head and half at the tail with an omission marker between.
fn cut_middle(text: &str, budget: usize) -> String {
    let count = text.chars().count();
    if count <= budget {
        return text.to_string();
    }
    let head = budget / 2;
    let tail = budget - head;
    let head_text: String = text.chars().take(head).collect();
    let tail_text: String = text.chars().skip(count - tail).collect();
    format!(
        "{}\n{}\n{}",
        head_text.trim_end(),
        i18n::t!("agent.shell_output_cut"),
        tail_text.trim_start_matches('\n')
    )
}

impl AgentPanel {
    /// Run a `!` command in the thread's working directory (called only from composer submission).
    /// With no working directory (no project selected, or a chat without a folder), don't run it, and keep the composer
    /// text (the hint below the composer explains why).
    pub(crate) fn run_shell_command(
        &mut self,
        thread_index: usize,
        command: &str,
        cx: &mut Context<Self>,
    ) {
        if self.threads.get(thread_index).is_none() {
            return;
        }
        let Some(cwd) = self.shell_cwd(thread_index) else {
            cx.notify();
            return;
        };
        self.composer.update(cx, |composer, cx| composer.clear(cx));
        let host = self.dest_host.clone();
        let spec = shell_command_spec(host.as_ref(), command, &cwd);
        let cancel = Arc::new(AtomicBool::new(false));
        let live = LiveOutput::default();
        let run = ShellRun::running(command, cancel.clone(), live.clone());
        let run_id = run.id;
        let Some(thread) = self.threads.get_mut(thread_index) else {
            return;
        };
        thread.draft.clear();
        thread.entries.push(Entry::Shell(Box::new(run)));
        let thread_id = thread.id.clone();
        // If pending, save as soon as it starts (so a mycoder exit mid-run is read as "interrupted" after restart).
        // Don't save mid-turn (no partial generated text in the DB) = write together at the end of the turn.
        //
        if !thread.running {
            self.persist_thread(thread_index);
        }
        // The Host API is blocking, so wait in the background (don't block the UI). Commands that don't stop (dev servers,
        // `tail -f`) keep one background thread until stopped (same as other Host calls).
        let running_live = live.clone();
        let running = cx.background_executor().spawn(async move {
            host.run_user_command(&spec, &cancel, SHELL_CAPTURE_BYTES, &running_live)
        });
        // While running, redraw arrived output into the row (don't stay silent until it finishes).
        let live_thread_id = thread_id.clone();
        cx.spawn(async move |panel, cx| {
            let mut shown = 0;
            loop {
                cx.background_executor().timer(SHELL_LIVE_INTERVAL).await;
                let received = live.received();
                let changed = received != shown;
                shown = received;
                let still_running = panel
                    .update(cx, |panel, cx| {
                        panel.refresh_shell_live(&live_thread_id, run_id, changed, cx)
                    })
                    .unwrap_or(false);
                if !still_running {
                    return;
                }
            }
        })
        .detach();
        cx.spawn(async move |panel, cx| {
            let result = running.await;
            // If the panel is already gone (window closed), we don't need the result.
            panel
                .update(cx, |panel, cx| {
                    panel.finish_shell_run(&thread_id, run_id, result, cx)
                })
                .ok();
        })
        .detach();
        if self.active == thread_index {
            // Keep the row for a command the user typed visible, even while scrolling back through history.
            self.transcript_list.scroll_to_end();
        }
        cx.notify();
    }

    /// Redraw a running `!` row (only when output arrived). `false` if it's no longer running
    /// (ends the redraw loop).
    fn refresh_shell_live(
        &mut self,
        thread_id: &str,
        run_id: u64,
        changed: bool,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(thread_index) = self.thread_index_by_id(thread_id) else {
            return false; // closed thread (running commands are stopped on close)
        };
        let Some(entry_index) = self.threads[thread_index].entries.iter().position(
            |entry| matches!(entry, Entry::Shell(run) if run.id == run_id && run.is_running()),
        ) else {
            return false;
        };
        if changed && thread_index == self.active {
            self.transcript_list
                .remeasure_items(entry_index..entry_index + 1);
            cx.notify();
        }
        true
    }

    /// Where to run a `!` command. Same as the agent's (Chat uses the chat folder; otherwise the
    /// destination project). An empty chat folder is cleaned up, so recreate it.
    fn shell_cwd(&self, thread_index: usize) -> Option<PathBuf> {
        let cwd = self.session_cwd(thread_index)?;
        if self.chat_mode {
            if let Err(error) = chat_core::folder::ensure(&cwd) {
                eprintln!("Can't prepare the chat folder: {error:#}");
                return None;
            }
        }
        Some(cwd)
    }

    /// Why `!` is unavailable (shown in the composer hint). `None` if available.
    fn shell_unavailable_reason(&self) -> Option<String> {
        if self.session_cwd(self.active).is_some() {
            return None;
        }
        Some(if self.chat_mode {
            i18n::t!("agent.shell_hint_no_folder")
        } else {
            i18n::t!("agent.shell_hint_no_project")
        })
    }

    /// Apply a background result to the row. Also delivers to closed threads (restorable with ⌘⇧T).
    fn finish_shell_run(
        &mut self,
        thread_id: &str,
        run_id: u64,
        result: anyhow::Result<UserCommandOutput>,
        cx: &mut Context<Self>,
    ) {
        let open_index = self.thread_index_by_id(thread_id);
        let thread = match open_index {
            Some(index) => self.threads.get_mut(index),
            // Closed threads don't spill while a row is running (`ClosedThread::spill_entries`), so the
            // content is still in memory.
            None => self
                .closed_threads
                .iter_mut()
                .map(|closed| &mut closed.thread)
                .find(|thread| thread.id == thread_id),
        };
        let Some(thread) = thread else {
            return;
        };
        let Some(entry_index) = thread.entries.iter().position(
            |entry| matches!(entry, Entry::Shell(run) if run.id == run_id && run.is_running()),
        ) else {
            return;
        };
        let Some(Entry::Shell(run)) = thread.entries.get_mut(entry_index) else {
            return;
        };
        run.finish(result);
        let rewrite = run
            .stored_turn
            .take()
            .map(|turn_id| (turn_id, run.stored_content()));
        let unsaved_while_idle =
            rewrite.is_none() && entry_index >= thread.persisted_entries && !thread.running;
        match (rewrite, open_index) {
            // Rewrite a row saved mid-run into its final form.
            (Some((turn_id, content)), _) => self.rewrite_stored_turn(turn_id, content, cx),
            // A row that wasn't saved yet (save failed). If pending, write it now (mid-turn, it's written
            // together at the end of the turn).
            (None, Some(index)) if unsaved_while_idle => self.persist_thread(index),
            _ => {}
        }
        if open_index == Some(self.active) {
            self.transcript_list
                .remeasure_items(entry_index..entry_index + 1);
        }
        cx.notify();
    }

    /// Rewrite a saved turn's contents (in the background; don't block the UI thread on DB).
    fn rewrite_stored_turn(&self, turn_id: i64, content: String, cx: &mut Context<Self>) {
        let Some(storage) = self.storage.clone() else {
            return;
        };
        cx.background_executor()
            .spawn(async move {
                if let Err(error) = storage.update_turn(turn_id, &content) {
                    eprintln!("Can't save the shell result: {error:#}");
                }
            })
            .detach();
    }

    /// Stop a running `!` command in the thread (esc). `true` if one was running.
    pub(crate) fn stop_shell_runs(&mut self, thread_index: usize, cx: &mut Context<Self>) -> bool {
        let Some(thread) = self.threads.get_mut(thread_index) else {
            return false;
        };
        let stopped = stop_thread_shell_runs(thread);
        if stopped {
            cx.notify();
        }
        stopped
    }

    /// Stop just one from a row's ■.
    fn stop_shell_run(&mut self, run_id: u64, cx: &mut Context<Self>) {
        if let Some(thread) = self.threads.get_mut(self.active) {
            for entry in &mut thread.entries {
                if let Entry::Shell(run) = entry {
                    if run.id == run_id {
                        run.request_stop();
                    }
                }
            }
        }
        cx.notify();
    }

    /// Stop running commands in a thread being closed or deleted (tab × / ⌘W, chat deletion).
    pub(crate) fn stop_shell_runs_of(&self, thread: &mut Thread, _cx: &mut Context<Self>) {
        stop_thread_shell_runs(thread);
    }

    /// Stop running commands in all panel threads (including closed ones) when the panel goes away or the app exits.
    /// `true` if any were running. Doesn't rewrite the DB (they'll read as "interrupted" after restart).
    pub(crate) fn stop_all_shell_runs(&mut self) -> bool {
        let mut stopped = false;
        for thread in self.threads.iter_mut().chain(
            self.closed_threads
                .iter_mut()
                .map(|closed| &mut closed.thread),
        ) {
            stopped |= stop_thread_shell_runs(thread);
        }
        stopped
    }

    /// Remove a planned attachment (the composer chip's ×).
    fn discard_shell_result(&mut self, run_id: u64, cx: &mut Context<Self>) {
        if let Some(thread) = self.threads.get_mut(self.active) {
            mark_shell_runs_delivered(&mut thread.entries, &[run_id]);
        }
        cx.notify();
    }

    /// A `!` row in the transcript: a `! <command>` heading (monospace) → `⎿ output` (folded if long, like tool
    /// results) → one-line status (exit code, interruption, etc.; neutral text). While running, the ⎿ line shows
    /// a braille spinner and "Running", with ■ to stop.
    pub(crate) fn render_shell_entry(
        &self,
        index: usize,
        run: &ShellRun,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let theme = self.theme.clone();
        let code_font = ui::code_font(cx);
        let mut body = div()
            .flex_1()
            .flex()
            .flex_col()
            .min_w_0()
            .gap(px(4.))
            // The command looks like inline code (syn-mac text + bg3 surface, §1.3). Only take the text width.
            .child(
                div().flex().child(
                    div()
                        .flex_initial()
                        .min_w_0()
                        .px(px(5.))
                        .rounded(px(4.))
                        .bg(theme.bg3)
                        .font_family(code_font.clone())
                        .text_size(px(12.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.syntax.macro_)
                        .child(self.selectable_text(run.command.clone(), cx)),
                ),
            );
        let result_row = div()
            .flex()
            .items_start()
            .gap(px(4.))
            .pt(px(3.))
            .font_family(code_font.clone())
            .text_size(px(11.))
            .text_color(theme.fg2)
            .child(div().flex_none().child("⎿"));
        if let ShellStatus::Running { stopping } = run.status {
            let run_id = run.id;
            let mut row = result_row
                .items_center()
                .child(working_spinner(("shell-spinner", index), 8.0, theme.fg2))
                .child(SharedString::from(if stopping {
                    i18n::t!("agent.shell_stopping")
                } else {
                    i18n::t!("agent.shell_running")
                }));
            if !stopping {
                row = row.child(
                    div()
                        .id(("shell-stop", index))
                        .ml(px(6.))
                        .px(px(8.))
                        .py(px(1.))
                        .rounded(px(5.))
                        .border_1()
                        .border_color(theme.border)
                        .font_family(ui::ui_font(cx))
                        .text_size(px(10.5))
                        .text_color(theme.fg1)
                        .cursor_pointer()
                        .hover(|style| style.bg(theme.bg3).text_color(theme.fg0))
                        .child(SharedString::from(i18n::t!("agent.shell_stop")))
                        .tooltip(Tooltip::text(
                            i18n::t!("agent.shell_stop_tip"),
                            theme.clone(),
                        ))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |panel, _, _window, cx| {
                                // Don't pass through to transcript drag-selection or the root's "focus the composer" action.
                                cx.stop_propagation();
                                panel.stop_shell_run(run_id, cx);
                            }),
                        ),
                );
            }
            body = body.child(row);
            if let Some(tail) = run.live_tail() {
                body = body.child(
                    div()
                        .pl(px(15.))
                        .min_w_0()
                        .font_family(code_font.clone())
                        .text_size(px(11.))
                        .text_color(theme.fg2)
                        .child(SharedString::from(tail)),
                );
            }
        } else {
            let output = run.output.clone();
            let row = if output.is_empty() {
                result_row.child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(SharedString::from(i18n::t!("agent.shell_no_output"))),
                )
            } else {
                let line_count = output.lines().count().max(1);
                let collapsible =
                    line_count > STEP_COLLAPSE_MIN_LINES || output.len() > STEP_COLLAPSE_MIN_BYTES;
                if collapsible {
                    let expanded = self.is_step_expanded(index);
                    let header = div()
                        .id(("shell-result", index))
                        .flex()
                        .items_center()
                        .gap(px(4.))
                        .cursor_pointer()
                        .child(div().flex_none().text_size(px(8.)).child(if expanded {
                            "▾"
                        } else {
                            "▸"
                        }))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .child(step_result_summary(output.as_ref(), line_count)),
                        )
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |panel, _, _window, cx| {
                                cx.stop_propagation();
                                panel.toggle_step(index, cx);
                            }),
                        );
                    let mut column = div()
                        .flex_1()
                        .flex()
                        .flex_col()
                        .min_w_0()
                        .gap(px(3.))
                        .child(header);
                    if expanded {
                        column = column.child(div().min_w_0().child(self.push_selectable(
                            output,
                            Vec::new(),
                            cx,
                        )));
                    }
                    result_row.child(column)
                } else {
                    result_row.child(div().flex_1().min_w_0().child(self.push_selectable(
                        output,
                        Vec::new(),
                        cx,
                    )))
                }
            };
            body = body.child(row);
            if let Some(label) = run.status_label() {
                body = body.child(
                    div()
                        .pl(px(15.))
                        .text_size(px(11.))
                        .text_color(theme.fg1)
                        .child(SharedString::from(label)),
                );
            }
        }
        div()
            .flex()
            .gap(px(8.))
            .text_size(px(12.5))
            .child(
                div()
                    .flex_none()
                    .font_family(code_font)
                    .font_weight(FontWeight::BOLD)
                    .text_color(theme.syntax.macro_)
                    .child("!"),
            )
            .child(body)
            .into_any_element()
    }

    /// The `! Shell` badge (syn-mac text + bg3 surface = same look as inline code). Shown right of the destination chip.
    pub(crate) fn render_shell_badge(&self) -> gpui::Div {
        div()
            .flex_none()
            .px(px(5.))
            .rounded(px(4.))
            .bg(self.theme.bg3)
            .text_color(self.theme.syntax.macro_)
            .font_weight(FontWeight::SEMIBOLD)
            .child(SharedString::from(i18n::t!("agent.shell_badge")))
    }

    /// Execution location shown in the destination chip in shell mode (`~/path`). When it can't run
    /// (no working directory), `None` (the composer hint below explains why).
    pub(crate) fn shell_place(&self) -> Option<String> {
        let cwd = self.session_cwd(self.active)?;
        Some(tilde_path(&cwd))
    }

    /// Hint below the composer (only while the text starts with `!`): it runs in the shell, isn't sent to the agent,
    /// and the result is attached to the next send. If it can't run, show why.
    pub(crate) fn render_shell_hint(&self, cx: &App) -> Option<gpui::AnyElement> {
        if !self.shell_input {
            return None;
        }
        let theme = &self.theme;
        let text = self
            .shell_unavailable_reason()
            .unwrap_or_else(|| i18n::t!("agent.shell_hint"));
        Some(
            div()
                .flex()
                .items_center()
                .gap(px(6.))
                .pt(px(4.))
                .text_size(px(10.5))
                .text_color(theme.fg2)
                .child(
                    div()
                        .flex_none()
                        .font_family(ui::code_font(cx))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.syntax.macro_)
                        .child("!"),
                )
                .child(div().flex_1().min_w_0().child(SharedString::from(text)))
                .into_any_element(),
        )
    }

    /// Planned result for the next send (same row as composer attachment chips). Remove with ×.
    pub(crate) fn render_shell_chips(&self, cx: &mut Context<Self>) -> Vec<gpui::AnyElement> {
        let Some(thread) = self.threads.get(self.active) else {
            return Vec::new();
        };
        let theme = self.theme.clone();
        let code_font = ui::code_font(cx);
        thread
            .entries
            .iter()
            .filter_map(|entry| match entry {
                Entry::Shell(run) if run.pending && !run.is_running() => {
                    Some((run.id, run.command.clone()))
                }
                _ => None,
            })
            .enumerate()
            .map(|(position, (run_id, command))| {
                div()
                    .id(("shell-chip", position))
                    .flex()
                    .items_center()
                    .gap(px(4.))
                    .px(px(7.))
                    .py(px(2.))
                    .rounded(px(6.))
                    .bg(theme.bg3)
                    .text_size(px(10.5))
                    .text_color(theme.fg1)
                    .child(
                        div()
                            .font_family(code_font.clone())
                            .text_color(theme.syntax.macro_)
                            .child(format!("! {}", ellipsize_middle(&command, 36))),
                    )
                    .tooltip(Tooltip::text(
                        i18n::t!("agent.shell_pending_tip"),
                        theme.clone(),
                    ))
                    .child(
                        div()
                            .id(("shell-chip-x", position))
                            .text_color(theme.fg2)
                            .cursor_pointer()
                            .hover(|style| style.text_color(theme.fg0))
                            .child("×")
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |panel, _, _window, cx| {
                                    cx.stop_propagation();
                                    panel.discard_shell_result(run_id, cx);
                                }),
                            ),
                    )
                    .into_any_element()
            })
            .collect()
    }
}

#[cfg(debug_assertions)]
impl AgentPanel {
    /// For development (`MYCODER_SHELL_PROBE`): run a sample command through the real path (same entry as composer submission),
    /// then capture the `!` row (success, failure, folded long output, running) and the composer hint / planned attachment
    /// chip. With `expanded`, keep long output open. `chat` is a chat without a folder (sending does nothing,
    /// the text remains, and the hint explains why); `chat-folder` runs in a chat with a folder.
    pub fn debug_shell_probe(&mut self, mode: &str, window: &mut Window, cx: &mut Context<Self>) {
        let commands: &[&str] = match mode {
            "chat" => &[],
            "chat-folder" => &["ls -R", "pwd"],
            _ => &[
                "echo hello from mycoder",
                "git status --short --branch",
                "echo 'missing.txt: No such file or directory' >&2; exit 3",
                "seq 1 400",
                // Running row (the trailing output streams in).
                "echo compiling mycoder; seq 1 3; sleep 6",
            ],
        };
        for command in commands {
            self.composer.update(cx, |composer, cx| {
                composer.set_plain_text(&format!("!{command}"), cx)
            });
            self.submit(cx);
        }
        if mode == "expanded" {
            if let Some(thread) = self.threads.get(self.active) {
                // Long output (`seq`) has the second-to-last line from the tail.
                let index = thread.entries.len().saturating_sub(2);
                self.expanded_steps.insert((thread.id.clone(), index));
            }
        }
        let draft = if mode == "chat" {
            "!ls"
        } else {
            "!git log --oneline -3"
        };
        self.composer
            .update(cx, |composer, cx| composer.set_plain_text(draft, cx));
        if mode == "chat" {
            // No folder, so it doesn't run (the text remains).
            self.submit(cx);
        }
        self.focus_composer(window, cx);
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    //! Tests that run real shell commands use POSIX syntax (`;`, `sleep`, `pwd -P`), so unix only
    //! (local Windows uses `cmd.exe /C`). Tests that don't run commands (entry detection, stop wiring, remote SSH interruption) run anywhere.

    use super::*;

    /// Point settings and the working directory at a temp dir (don't touch real locations or documents).
    struct Fixture {
        root: PathBuf,
    }

    impl Fixture {
        fn new(cx: &mut gpui::TestAppContext, label: &str) -> Fixture {
            let root = std::env::temp_dir().join(format!(
                "mycoder_shell_mode_{label}_{}_{}",
                std::process::id(),
                now_unix_ms()
            ));
            std::fs::create_dir_all(root.join("project")).expect("can create the temp directory");
            let settings = root.join("settings.json");
            std::fs::write(
                &settings,
                serde_json::json!({
                    "onboarded": true,
                    // Don't start real agents or CLIs (pre-start, custom naming, ✳ summary).
                    "agent_prewarm": false,
                    "agent_auto_name": false,
                    "tier2_summaries": false,
                    "chat": { "directory": root.join("chats") },
                })
                .to_string(),
            )
            .expect("can write settings");
            cx.update(|cx| settings::init(Some(settings.clone()), None, cx));
            Fixture { root }
        }

        fn project(&self) -> PathBuf {
            self.root.join("project")
        }

        #[cfg(unix)]
        fn storage(&self) -> storage::Storage {
            storage::Storage::open(&self.root.join("mycoder.db")).expect("can open the DB")
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            if let Err(error) = std::fs::remove_dir_all(&self.root) {
                eprintln!("Can't remove the temp directory: {error}");
            }
        }
    }

    /// Inject only a command channel (see the "sent prompt" without starting a real agent).
    fn attach_fake_session(
        panel: &mut AgentPanel,
        index: usize,
    ) -> mpsc::UnboundedReceiver<SessionCommand> {
        let (command_tx, commands) = mpsc::unbounded::<SessionCommand>();
        panel.threads[index].command_tx = Some(command_tx);
        commands
    }

    /// Type into the composer and send (same entry as a human). The command is queued as a background task and, in the test,
    /// runs as a real process under `run_until_parked`.
    fn type_and_submit(panel: &mut AgentPanel, text: &str, cx: &mut Context<AgentPanel>) {
        panel
            .composer
            .update(cx, |composer, cx| composer.set_plain_text(text, cx));
        panel.submit(cx);
    }

    fn shell_runs(panel: &AgentPanel, index: usize) -> Vec<&ShellRun> {
        panel.threads[index]
            .entries
            .iter()
            .filter_map(|entry| match entry {
                Entry::Shell(run) => Some(run.as_ref()),
                _ => None,
            })
            .collect()
    }

    fn prompt_text(commands: &mut mpsc::UnboundedReceiver<SessionCommand>) -> String {
        match commands.try_recv() {
            Ok(SessionCommand::Prompt(text)) => text,
            other => panic!("no prompt was sent: {other:?}"),
        }
    }

    #[test]
    fn only_a_leading_bang_with_a_command_is_a_shell_command() {
        assert_eq!(shell_command_input("!git status"), Some("git status"));
        assert_eq!(shell_command_input("!  ls -la  \n"), Some("ls -la"));
        assert_eq!(
            shell_command_input("!echo a\necho b"),
            Some("echo a\necho b"),
            "multi-line input goes to the shell verbatim"
        );
        assert_eq!(shell_command_input(" !git status"), None, "starts with whitespace");
        assert_eq!(shell_command_input("!"), None, "`!` alone");
        assert_eq!(shell_command_input("!   \n "), None, "whitespace only");
        assert_eq!(shell_command_input(""), None);
        assert_eq!(shell_command_input("git status!"), None);
    }

    #[test]
    fn terminal_controls_are_removed_from_the_output() {
        assert_eq!(
            normalize_terminal_output("\u{1b}[1;31merror\u{1b}[0m: x\r\n"),
            "error: x\n"
        );
        assert_eq!(
            normalize_terminal_output("10%\r50%\r\u{1b}[K100%\ndone"),
            "100%\ndone",
            "progress overwrite keeps only the final form"
        );
        assert_eq!(
            normalize_terminal_output("last line\r"),
            "last line",
            "don't drop a line ending in `\\r`"
        );
        assert_eq!(
            normalize_terminal_output(
                "\u{1b}]0;title\u{7}a\u{1b}]8;;http://x\u{1b}\\b\u{1b}(Bc\u{7}"
            ),
            "abc"
        );
        assert_eq!(normalize_terminal_output("a\tb\u{8}c"), "a\tbc");
    }

    #[test]
    fn long_output_is_cut_in_the_middle_and_says_so() {
        let marker = i18n::t!("agent.shell_output_cut");
        assert_eq!(split_output_budget(10, 20, 100), (10, 20));
        assert_eq!(split_output_budget(10, 200, 100), (10, 90));
        assert_eq!(split_output_budget(200, 10, 100), (90, 10));
        assert_eq!(split_output_budget(200, 300, 100), (50, 50));

        let lines: String = (1..=20_000).map(|number| format!("{number}\n")).collect();
        let captured = CapturedOutput {
            head: lines.into_bytes(),
            tail: Vec::new(),
            omitted: 0,
        };
        let (stdout, stderr) = shell_output_texts(&captured, &CapturedOutput::default());
        assert!(stderr.is_empty());
        assert!(stdout.starts_with("1\n2\n3\n"));
        assert!(stdout.ends_with("19999\n20000"));
        assert!(stdout.contains(&marker), "shows it was truncated");
        assert!(stdout.chars().count() <= SHELL_OUTPUT_MAX_CHARS + marker.chars().count() + 2);

        // If the Host omitted the middle (capture limit), the same marker appears between head and tail. A character cut at the start of
        // the tail, or at the end of the head, is dropped (no replacement character).
        let captured = CapturedOutput {
            head: "éé".as_bytes()[..3].to_vec(),
            tail: "éé".as_bytes()[1..].to_vec(),
            omitted: 1_000,
        };
        let (stdout, _) = shell_output_texts(&captured, &CapturedOutput::default());
        assert_eq!(stdout, format!("é\n{marker}\né"));
    }

    #[test]
    fn a_shell_run_round_trips_through_storage_and_a_running_one_reads_as_interrupted() {
        let cancel = Arc::new(AtomicBool::new(false));
        let mut run = ShellRun::running("cargo test", cancel, LiveOutput::default());
        let running = run.stored_content();
        run.finish(Ok(UserCommandOutput {
            status_code: Some(101),
            stdout: CapturedOutput {
                head: b"test result: FAILED\n".to_vec(),
                tail: Vec::new(),
                omitted: 0,
            },
            stderr: CapturedOutput::default(),
            cancelled: false,
        }));
        let restored = ShellRun::from_stored(&run.stored_content()).expect("can read");
        assert_eq!(restored.command.as_ref(), "cargo test");
        assert_eq!(restored.stdout.as_ref(), "test result: FAILED");
        assert_eq!(restored.status, ShellStatus::Exited(Some(101)));
        assert!(!restored.pending, "don't attach across restarts");

        let interrupted = ShellRun::from_stored(&running).expect("can read");
        assert_eq!(
            interrupted.status,
            ShellStatus::Interrupted,
            "a row saved mid-run is read as interrupted"
        );
        assert!(ShellRun::from_stored("broken line").is_none());
    }

    /// `!echo hi` and `!sh -c 'exit 3'` sent from a human's composer run in the thread's working directory
    /// as shell commands, with output and exit code shown in the row. Nothing is sent to the agent (no turn or tokens
    /// used).
    #[cfg(unix)]
    #[gpui::test]
    fn a_bang_command_runs_in_the_threads_directory(cx: &mut gpui::TestAppContext) {
        let fixture = Fixture::new(cx, "run");
        std::fs::write(fixture.project().join("marker.txt"), "x").expect("can place the marker");
        let (panel, cx) = cx.add_window_view(|_window, cx| AgentPanel::new(Theme::dark(), cx));
        let mut commands = panel.update(cx, |panel, cx| {
            panel.dest_cwd = Some(fixture.project());
            let active = panel.active;
            let commands = attach_fake_session(panel, active);
            type_and_submit(panel, "!echo hi; ls", cx);
            assert_eq!(panel.composer_text(cx), "", "composer is cleared");
            assert!(
                !panel.threads[active].running,
                "don't start an agent turn"
            );
            let runs = shell_runs(panel, active);
            assert_eq!(runs.len(), 1);
            assert!(runs[0].is_running());
            type_and_submit(panel, "!sh -c 'exit 3'", cx);
            commands
        });
        cx.run_until_parked();
        panel.read_with(cx, |panel, _| {
            let runs = shell_runs(panel, panel.active);
            assert_eq!(runs[0].command.as_ref(), "echo hi; ls");
            assert_eq!(
                runs[0].stdout.as_ref(),
                "hi\nmarker.txt",
                "runs in the working directory"
            );
            assert_eq!(runs[0].status, ShellStatus::Exited(Some(0)));
            assert_eq!(runs[0].status_label(), None);
            assert_eq!(runs[1].status, ShellStatus::Exited(Some(3)));
            assert_eq!(
                runs[1].status_label(),
                Some(i18n::t!("agent.shell_exit_code", "code" => 3))
            );
            assert_eq!(panel.threads[panel.active].tokens_used, 0);
        });
        assert!(
            commands.try_recv().is_err(),
            "nothing was sent to the agent"
        );
    }

    /// The result is attached to the next prompt once (not twice). It isn't attached to slash commands, and stays pending
    /// until the next normal send. Anything removed with × isn't attached.
    #[cfg(unix)]
    #[gpui::test]
    fn the_output_goes_with_the_next_prompt_once(cx: &mut gpui::TestAppContext) {
        let fixture = Fixture::new(cx, "attach");
        let (panel, cx) = cx.add_window_view(|_window, cx| AgentPanel::new(Theme::dark(), cx));
        let mut commands = panel.update(cx, |panel, cx| {
            panel.dest_cwd = Some(fixture.project());
            let active = panel.active;
            let commands = attach_fake_session(panel, active);
            type_and_submit(panel, "!echo hi", cx);
            type_and_submit(panel, "!echo dropped", cx);
            assert!(
                panel.render_shell_chips(cx).is_empty(),
                "don't attach while still running"
            );
            commands
        });
        cx.run_until_parked();
        panel.update(cx, |panel, cx| {
            let active = panel.active;
            assert_eq!(
                panel.render_shell_chips(cx).len(),
                2,
                "planned attachment is shown as a chip"
            );
            let dropped = shell_runs(panel, active)[1].id;
            panel.discard_shell_result(dropped, cx);
            assert_eq!(panel.render_shell_chips(cx).len(), 1);

            panel.send_prompt_text("/compact".to_string(), cx);
            panel.threads[active].running = false;
            assert_eq!(prompt_text(&mut commands), "/compact", "don't attach to slash commands");

            type_and_submit(panel, "look at this and fix it", cx);
            panel.threads[active].running = false;
            let prompt = prompt_text(&mut commands);
            assert!(prompt.starts_with(&i18n::t!("agent.shell_context_intro")));
            assert!(prompt.contains(
                "<bash-input>echo hi</bash-input>\n<bash-stdout>hi</bash-stdout>\n<bash-stderr></bash-stderr>\n"
            ));
            assert!(!prompt.contains("dropped"), "don't attach what was removed with ×");
            assert!(prompt.ends_with("\nlook at this and fix it"));
            assert!(
                matches!(panel.threads[active].entries.last(), Some(Entry::User(text)) if text.as_ref() == "look at this and fix it"),
                "transcript keeps the human's text"
            );
            assert!(panel.render_shell_chips(cx).is_empty(), "attaching consumes it");

            type_and_submit(panel, "once more", cx);
            panel.threads[active].running = false;
            assert_eq!(prompt_text(&mut commands), "once more", "don't attach a second time");
        });
    }

    /// Non-composer entry points don't interpret `!`: phone (remote control), `mycodercli` / MCP, Captain's
    /// ledger, Fleet notes, and queue (flushed on turn completion). All reach the agent as literal text, and
    /// nothing runs in the working directory.
    #[gpui::test]
    fn a_bang_from_anywhere_but_the_composer_is_sent_as_text(cx: &mut gpui::TestAppContext) {
        let fixture = Fixture::new(cx, "not_human");
        let (panel, cx) = cx.add_window_view(|_window, cx| AgentPanel::new(Theme::dark(), cx));
        panel.update(cx, |panel, cx| {
            panel.dest_cwd = Some(fixture.project());
            let active = panel.active;
            let mut commands = attach_fake_session(panel, active);
            let mut settle = |panel: &mut AgentPanel| {
                panel.threads[active].running = false;
                prompt_text(&mut commands)
            };

            // `mycodercli` / MCP and dev auto-send (`send_prompt_text`).
            panel.send_prompt_text("!touch pwned-cli".to_string(), cx);
            assert_eq!(settle(panel), "!touch pwned-cli");

            // Batch send of Fleet notes (`send_user_prompt_to`).
            assert!(panel.send_user_prompt_to(active, "!touch pwned-note".to_string(), cx));
            assert_eq!(settle(panel), "!touch pwned-note");

            // mycoder notices (unread Captain ledger entries, `send_auto_prompt_to`). Arrive as text wrapped in markers.
            panel.send_auto_prompt_to(active, "ledger", "!touch pwned-captain".to_string(), cx);
            let sent = settle(panel);
            assert!(
                sent.starts_with("<mycoder-event") && sent.contains("\n!touch pwned-captain\n"),
                "{sent}"
            );

            // Sends queued during generation are flushed as text when the turn completes.
            panel.threads[active].running = true;
            assert!(panel.send_user_prompt_to(active, "!touch pwned-queue".to_string(), cx));
            panel.on_event(
                active,
                AgentEvent::TurnEnded {
                    reason: TurnEnd::Completed,
                },
                cx,
            );
            assert_eq!(settle(panel), "!touch pwned-queue");
            assert!(
                shell_runs(panel, active).is_empty(),
                "no shell rows"
            );
        });
        cx.run_until_parked();
        let stray: Vec<_> = std::fs::read_dir(fixture.project())
            .expect("working directory")
            .flatten()
            .map(|entry| entry.file_name())
            .collect();
        assert!(stray.is_empty(), "nothing was executed: {stray:?}");
    }

    /// Stopping mid-run kills the child (and its grandchildren), keeps output up to the stop, and marks the row "interrupted".
    /// The flag is the same one esc / ■ sets (the test thread waits until the stop, so the flag is set from another
    /// thread).
    #[cfg(unix)]
    #[gpui::test]
    fn stopping_a_running_command_keeps_the_output_so_far(cx: &mut gpui::TestAppContext) {
        let fixture = Fixture::new(cx, "stop_midway");
        let (panel, cx) = cx.add_window_view(|_window, cx| AgentPanel::new(Theme::dark(), cx));
        let cancel = panel.update(cx, |panel, cx| {
            panel.dest_cwd = Some(fixture.project());
            type_and_submit(panel, "!echo started; sleep 30; echo never", cx);
            let active = panel.active;
            shell_runs(panel, active)[0]
                .cancel
                .clone()
                .expect("the flag is set while running")
        });
        let canceller = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(300));
            cancel.store(true, Ordering::Release);
        });
        let started = std::time::Instant::now();
        cx.run_until_parked();
        canceller.join().expect("canceller thread");
        assert!(
            started.elapsed() < std::time::Duration::from_secs(10),
            "ends promptly when stopped: {:?}",
            started.elapsed()
        );
        panel.read_with(cx, |panel, _| {
            let run = shell_runs(panel, panel.active)[0];
            assert_eq!(run.status, ShellStatus::Interrupted);
            assert_eq!(run.stdout.as_ref(), "started", "output up to the stop is kept");
            assert_eq!(
                run.status_label(),
                Some(i18n::t!("agent.shell_interrupted"))
            );
        });
    }

    /// esc (even with focus in the composer; pass the key delivery itself through) first stops a `!` command.
    /// It doesn't stop the agent's turn; a second esc does.
    #[gpui::test]
    fn escape_stops_the_command_before_the_turn(cx: &mut gpui::TestAppContext) {
        let fixture = Fixture::new(cx, "escape");
        cx.update(|cx| {
            let bindings = keymap_core::load_bindings(keymap_core::DEFAULT_KEYMAP_JSON, cx)
                .expect("the default keymap loads");
            cx.bind_keys(bindings);
        });
        let (panel, cx) = cx.add_window_view(|_window, cx| AgentPanel::new(Theme::dark(), cx));
        panel.update_in(cx, |panel, window, cx| {
            panel.dest_cwd = Some(fixture.project());
            panel.focus_composer(window, cx);
        });
        cx.run_until_parked();
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
        });
        cx.run_until_parked();
        panel.update(cx, |panel, cx| {
            // esc arrives while the command is only queued (not yet running) = the stop flag is set first.
            type_and_submit(panel, "!sleep 30", cx);
            // An agent turn is also running (no command channel = stopping it folds locally).
            let active = panel.active;
            panel.threads[active].running = true;
        });
        let started = std::time::Instant::now();
        cx.simulate_keystrokes("escape");
        assert!(
            started.elapsed() < std::time::Duration::from_secs(10),
            "don't run a stopped command: {:?}",
            started.elapsed()
        );
        panel.read_with(cx, |panel, _| {
            assert_eq!(
                shell_runs(panel, panel.active)[0].status,
                ShellStatus::Interrupted
            );
            assert!(
                panel.threads[panel.active].running,
                "the first esc stops only the command"
            );
        });
        cx.simulate_keystrokes("escape");
        assert!(
            !panel.read_with(cx, |panel, _| panel.threads[panel.active].running),
            "the second esc stops the turn"
        );
    }

    /// Rows are saved with the transcript and readable after restart. Saved when the run starts, so if mycoder exits
    /// mid-run, it's read as "interrupted". On completion, rewrite that same row into its final form (no new row).
    #[cfg(unix)]
    #[gpui::test]
    fn shell_rows_are_saved_and_restored(cx: &mut gpui::TestAppContext) {
        let fixture = Fixture::new(cx, "restore");
        let storage = fixture.storage();
        let (panel, cx) = cx.add_window_view(|_window, cx| AgentPanel::new(Theme::dark(), cx));
        let thread_id = panel.update(cx, |panel, cx| {
            panel.set_storage(storage.clone(), cx);
            panel.dest_cwd = Some(fixture.project());
            // Only queued in the background (not yet running) = same DB state as exiting here.
            type_and_submit(panel, "!echo saved", cx);
            panel.threads[panel.active].id.clone()
        });
        let restore = |cx: &mut gpui::VisualTestContext| {
            let restarted = cx.new(|cx| AgentPanel::new(Theme::dark(), cx));
            restarted.update(cx, |restarted, cx| {
                restarted.set_storage(storage.clone(), cx);
                let runs = shell_runs(restarted, restarted.active);
                assert_eq!(runs.len(), 1);
                assert_eq!(runs[0].command.as_ref(), "echo saved");
                assert!(!runs[0].pending, "don't attach across restarts");
                (runs[0].status.clone(), runs[0].stdout.clone())
            })
        };
        assert_eq!(
            restore(cx),
            (
                ShellStatus::Interrupted,
                SharedString::default()
            ),
            "a row saved mid-run reads as interrupted"
        );

        cx.run_until_parked();
        assert_eq!(
            restore(cx),
            (ShellStatus::Exited(Some(0)), SharedString::from("saved")),
            "the final result is written back to the same row"
        );
        let turns = storage.load_recent_turns(&thread_id, 10).expect("can read");
        assert_eq!(turns.len(), 1, "rewriting doesn't add rows");
        assert_eq!(turns[0].0, "shell");
    }

    /// Chat thread: run in the chat folder if it exists; otherwise don't run and keep the text (the hint explains).
    #[cfg(unix)]
    #[gpui::test]
    fn a_chat_runs_in_its_folder_or_explains_why_it_cannot(cx: &mut gpui::TestAppContext) {
        let fixture = Fixture::new(cx, "chat");
        let (panel, cx) = cx.add_window_view(|_window, cx| AgentPanel::new_chat(Theme::dark(), cx));
        panel.update(cx, |panel, cx| type_and_submit(panel, "!ls", cx));
        let folder = fixture.root.join("chats").join("consultation");
        panel.update(cx, |panel, cx| {
            let active = panel.active;
            assert!(
                shell_runs(panel, active).is_empty(),
                "don't run without a folder"
            );
            assert_eq!(panel.composer_text(cx), "!ls", "keep the text");
            assert!(panel.shell_input, "showing the hint");
            assert_eq!(
                panel.shell_unavailable_reason(),
                Some(i18n::t!("agent.shell_hint_no_folder"))
            );

            // The folder created by the first send (recreated even if it was cleaned up while empty).
            panel.threads[active].chat = Some(chat::ChatThreadState {
                dir: Some(folder.clone()),
                ..Default::default()
            });
            assert_eq!(panel.shell_unavailable_reason(), None);
            type_and_submit(panel, "!pwd -P", cx);
            assert!(folder.is_dir());
        });
        cx.run_until_parked();
        let canonical = std::fs::canonicalize(&folder).expect("folder");
        panel.read_with(cx, |panel, _| {
            assert_eq!(
                shell_runs(panel, panel.active)[0].stdout.as_ref(),
                canonical.to_string_lossy()
            );
        });
    }
}
