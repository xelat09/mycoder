//! local/remote common host boundary.
//!
//! Isolate `std::fs` / `std::process` from the UI/project model. The same API used to be available over SSH.
//! It was also suitable for `mycoder-remote-server`, but Remote SSH was removed (2026-11).

use anyhow::{bail, Context as _, Result};
use ignore::WalkBuilder;
use regex::RegexBuilder;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs::OpenOptions;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::thread;
use std::time::Duration;

/// How the process ends (exit code or signal).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProcessExit {
    pub code: Option<i32>,
    pub signal: Option<i32>,
}

impl ProcessExit {
    /// I don't know how it ends.
    pub const UNKNOWN: Self = Self {
        code: None,
        signal: None,
    };

    pub fn code(&self) -> Option<i32> {
        self.code
    }

    pub fn signal(&self) -> Option<i32> {
        self.signal
    }

    pub fn success(&self) -> bool {
        self.code == Some(0)
    }

    pub(crate) fn from_status(status: std::process::ExitStatus) -> Self {
        #[cfg(unix)]
        let signal = std::os::unix::process::ExitStatusExt::signal(&status);
        #[cfg(not(unix))]
        let signal = None;
        Self {
            code: status.code(),
            signal,
        }
    }
}

/// Revision of the unique path within the Host. Since it includes the content hash, external changes with the same mtime/size are also detected.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileRevision {
    pub len: u64,
    pub modified_ns: u128,
    pub content_hash: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileContent {
    pub bytes: Vec<u8>,
    pub revision: FileRevision,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum WriteCondition {
    /// Existing state does not matter. For explicit overwrite/save-as.
    Any,
    /// New creation. Conflict if it already exists.
    NotExists,
    /// Save only if it matches the revision at the time of loading.
    Matches(FileRevision),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostMetadata {
    pub is_file: bool,
    pub is_dir: bool,
    pub is_symlink: bool,
    pub len: u64,
    pub modified_ns: u128,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostEntry {
    pub path: PathBuf,
    pub name: String,
    pub is_dir: bool,
    pub is_symlink: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommandSpec {
    pub program: String,
    pub args: Vec<String>,
    pub cwd: PathBuf,
    pub env: HashMap<String, String>,
}

/// Spec to run a one-line script in POSIX shell. **Remote host is always this** (the other party is Linux).
pub fn posix_shell_script(script: &str, cwd: &Path) -> CommandSpec {
    CommandSpec::new("sh", cwd).args(["-c", script])
}

impl CommandSpec {
    pub fn new(program: impl Into<String>, cwd: impl Into<PathBuf>) -> Self {
        Self {
            program: program.into(),
            args: Vec::new(),
            cwd: cwd.into(),
            env: HashMap::new(),
        }
    }

    pub fn args(mut self, args: impl IntoIterator<Item = impl Into<String>>) -> Self {
        self.args.extend(args.into_iter().map(Into::into));
        self
    }

    /// Accumulate environment variables (add to env of child process; do not delete existing env).
    pub fn envs(
        mut self,
        env: impl IntoIterator<Item = (impl Into<String>, impl Into<String>)>,
    ) -> Self {
        self.env.extend(
            env.into_iter()
                .map(|(key, value)| (key.into(), value.into())),
        );
        self
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandOutput {
    pub status_code: Option<i32>,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

/// Long-life stdio process such as LSP/ACP. Make sure to fold the child when dropping.
pub struct HostProcess {
    child: Child,
    stdin: Option<Box<dyn Write + Send>>,
    stdout: Option<Box<dyn Read + Send>>,
    stderr: StderrTail,
}

impl HostProcess {
    pub fn take_stdin(&mut self) -> Result<Box<dyn Write + Send>> {
        self.stdin.take().context("process stdin already obtained")
    }

    pub fn take_stdout(&mut self) -> Result<Box<dyn Read + Send>> {
        self.stdout
            .take()
            .context("process stdout already obtained")
    }

    /// Is the process still alive?
    pub fn is_alive(&mut self) -> bool {
        self.try_exit_status().is_none()
    }

    /// If it's finished, how it ended (if it's still running, `None`).
    pub fn try_exit_status(&mut self) -> Option<ProcessExit> {
        self.child
            .try_wait()
            .ok()
            .flatten()
            .map(ProcessExit::from_status)
    }

    /// The end of stderr ([`StderrTail`]).
    pub fn stderr_tail(&self) -> StderrTail {
        self.stderr.clone()
    }
}

/// End of stderr of long-lived child (ACP agent/language server). Show the reason why the child fell immediately after starting
/// have for. **Place only in memory with a limit, do not write to files or logs** (Secrets may be mixed in, so
/// The caller decides whether to show it and how to hide it.) The reader should continue reading until the end so that the child does not stop.
/// Discard old lines first. Control characters such as colors are removed.
#[derive(Clone, Default)]
pub struct StderrTail {
    shared: Arc<(Mutex<StderrTailState>, std::sync::Condvar)>,
}

#[derive(Default)]
struct StderrTailState {
    lines: std::collections::VecDeque<String>,
    /// The child has closed (done) stderr.
    closed: bool,
}

impl StderrTail {
    /// Number of rows to keep (oldest rows are discarded).
    pub const MAX_LINES: usize = 40;
    /// Number of bytes to have in one line (discard the excess and add `…`). Long output without line breaks and does not consume memory.
    pub const MAX_LINE_BYTES: usize = 1000;

    /// Current rows (oldest first).
    pub fn lines(&self) -> Vec<String> {
        let (state, _) = &*self.shared;
        state
            .lock()
            .map(|state| state.lines.iter().cloned().collect())
            .unwrap_or_default()
    }

    /// Wait up to `timeout` until the child closes stderr (once it closes, `true`). The last line of the child who fell right away,
    /// To avoid missing something before the reader can catch up.
    pub fn wait_closed(&self, timeout: Duration) -> bool {
        let (state, closed) = &*self.shared;
        let Ok(guard) = state.lock() else {
            return false;
        };
        closed
            .wait_timeout_while(guard, timeout, |state| !state.closed)
            .map(|(state, _)| state.closed)
            .unwrap_or(false)
    }

    fn push(&self, line: String) {
        let (state, _) = &*self.shared;
        if let Ok(mut state) = state.lock() {
            if state.lines.len() == Self::MAX_LINES {
                state.lines.pop_front();
            }
            state.lines.push_back(line);
        }
    }

    fn close(&self) {
        let (state, closed) = &*self.shared;
        if let Ok(mut state) = state.lock() {
            state.closed = true;
        }
        closed.notify_all();
    }

    /// Read `pipe` to the end in another thread and have the end.
    fn capture(mut pipe: impl Read + Send + 'static) -> StderrTail {
        let tail = StderrTail::default();
        let writer = tail.clone();
        let spawned = thread::Builder::new()
            .name("stderr-tail".to_string())
            .spawn(move || {
                // Read 8 KB at a time (check the line breaks yourself = even long output without line breaks will only last one line).
                let mut chunk = [0u8; 8192];
                let mut line: Vec<u8> = Vec::new();
                let mut truncated = false;
                loop {
                    let read = match pipe.read(&mut chunk) {
                        Ok(0) | Err(_) => break,
                        Ok(read) => read,
                    };
                    for &byte in &chunk[..read] {
                        if byte == b'\n' {
                            writer.push(stderr_line(&line, truncated));
                            line.clear();
                            truncated = false;
                        } else if line.len() < Self::MAX_LINE_BYTES {
                            line.push(byte);
                        } else {
                            truncated = true;
                        }
                    }
                }
                if !line.is_empty() {
                    writer.push(stderr_line(&line, truncated));
                }
                writer.close();
            });
        if let Err(error) = spawned {
            eprintln!("Unable to create thread to read stderr: {error}");
            tail.close();
        }
        tail
    }
}

/// Make one line of stderr visible (convert to UTF-8 and remove control characters and escape strings such as colors).
fn stderr_line(bytes: &[u8], truncated: bool) -> String {
    let text = String::from_utf8_lossy(bytes);
    let mut line = String::with_capacity(text.len());
    let mut characters = text.chars().peekable();
    while let Some(character) = characters.next() {
        match character {
            // ESC [ …Terminal (CSI/color)/ESC] …BEL or ESC \(OSC/title)/ESC and the next character.
            '\u{1b}' => match characters.next() {
                Some('[') => {
                    for next in characters.by_ref() {
                        if ('\u{40}'..='\u{7e}').contains(&next) {
                            break;
                        }
                    }
                }
                Some(']') => {
                    while let Some(next) = characters.next() {
                        if next == '\u{7}' {
                            break;
                        }
                        if next == '\u{1b}' {
                            characters.next_if_eq(&'\\');
                            break;
                        }
                    }
                }
                _ => {}
            },
            '\t' => line.push(' '),
            character if character.is_control() => {}
            character => line.push(character),
        }
    }
    if truncated {
        line.push('…');
    }
    line
}

impl Drop for HostProcess {
    fn drop(&mut self) {
        let _kill = self.child.kill();
        let _wait = self.child.wait();
    }
}

/// How to wake up the terminal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TerminalLaunch {
    /// A program to be started in the local PTY (such as specifying the default shell for Windows).
    Program(TerminalProgram),
}

/// Program and arguments to be started in the local PTY.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TerminalProgram {
    pub program: String,
    pub args: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TextSearchSpec {
    pub pattern: String,
    pub is_regex: bool,
    pub case_sensitive: bool,
    pub max_matches: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TextSearchHit {
    pub path: PathBuf,
    pub line: usize,
    pub column: usize,
    pub byte_start: usize,
    pub byte_end: usize,
    pub line_text: String,
}

impl CommandOutput {
    pub fn success(&self) -> bool {
        self.status_code == Some(0)
    }
}

/// One output captured with upper limit ([`Host::run_user_command`]). leave the head and buttocks and discard the space
/// (Same idea as the transcript tool result without dropping the head of `cat` or the butt of `cargo build`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CapturedOutput {
    /// From the beginning (up to half of the upper limit). If you don't waste time, it's all here.
    pub head: Vec<u8>,
    /// Trailing (up to the remaining half of the limit). If you don't waste time, it's empty.
    pub tail: Vec<u8>,
    /// Number of bytes discarded between `head` and `tail` (0 = have all).
    pub omitted: u64,
}

impl CapturedOutput {
    /// Round all the output you have (remote results) to the same upper limit.
    fn from_bytes(bytes: &[u8], limit: usize) -> Self {
        let mut buffer = CaptureBuffer::new(limit);
        buffer.push(bytes);
        buffer.take()
    }
}

/// Result for [`Host::run_user_command`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UserCommandOutput {
    /// Exit code. `None` when it ends/stops/does not run at the signal.
    pub status_code: Option<i32>,
    pub stdout: CapturedOutput,
    pub stderr: CapturedOutput,
    /// Stopped by canceling (output until stopped). If it's canceled before you start, you're not running anything.
    pub cancelled: bool,
}

impl UserCommandOutput {
    /// Canceled before starting (not even started).
    fn not_started() -> Self {
        Self {
            status_code: None,
            stdout: CapturedOutput::default(),
            stderr: CapturedOutput::default(),
            cancelled: true,
        }
    }
}

/// The end of the output while running (shown on the `!` line in the agent panel - #37).
///
/// Apart from importing ([`CapturedOutput`], returning after completion), **just for display** the last
/// Has [`LIVE_OUTPUT_BYTES`]. Arrange stdout and stderr into one line in the order they arrive (same as the terminal).
/// Clone points to the same content as it is shared between the reader thread and the UI.
#[derive(Clone, Default)]
pub struct LiveOutput(Arc<Mutex<LiveTail>>);

#[derive(Default)]
struct LiveTail {
    bytes: std::collections::VecDeque<u8>,
    received: u64,
}

/// The size of the tail of [`LiveOutput`] (sufficient since it only displays a few lines on the screen).
const LIVE_OUTPUT_BYTES: usize = 16 * 1024;

impl LiveOutput {
    fn push(&self, chunk: &[u8]) {
        let mut tail = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        tail.received += chunk.len() as u64;
        tail.bytes.extend(chunk);
        let excess = tail.bytes.len().saturating_sub(LIVE_OUTPUT_BYTES);
        tail.bytes.drain(..excess);
    }

    /// Number of bytes received so far (to redraw only when it increases).
    pub fn received(&self) -> u64 {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .received
    }

    /// The end of the received output (maximum [`LIVE_OUTPUT_BYTES`], the beginning can start in the middle of a character).
    pub fn tail(&self) -> Vec<u8> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .bytes
            .iter()
            .copied()
            .collect()
    }
}

/// An inlet with only a head and a tail (make [`CapturedOutput`]). Shared between the reader's thread and the retriever.
struct CaptureBuffer {
    head: Vec<u8>,
    tail: std::collections::VecDeque<u8>,
    head_limit: usize,
    tail_limit: usize,
    omitted: u64,
    /// After ejecting ([`Self::take`]). Even if the reader is still alive (`&`'s grandson is holding the pipe), it will be discarded after that.
    taken: bool,
}

impl CaptureBuffer {
    fn new(limit: usize) -> Self {
        let head_limit = limit / 2;
        Self {
            head: Vec::new(),
            tail: std::collections::VecDeque::new(),
            head_limit,
            tail_limit: limit - head_limit,
            omitted: 0,
            taken: false,
        }
    }

    fn push(&mut self, mut bytes: &[u8]) {
        if self.taken {
            return;
        }
        let room = self.head_limit.saturating_sub(self.head.len());
        if room > 0 {
            let taken = room.min(bytes.len());
            self.head.extend_from_slice(&bytes[..taken]);
            bytes = &bytes[taken..];
        }
        if bytes.is_empty() {
            return;
        }
        if bytes.len() >= self.tail_limit {
            // Exceeding the butt limit in one go: All the butt is pushed out.
            self.omitted += (self.tail.len() + bytes.len() - self.tail_limit) as u64;
            self.tail.clear();
            self.tail.extend(&bytes[bytes.len() - self.tail_limit..]);
            return;
        }
        let overflow = (self.tail.len() + bytes.len()).saturating_sub(self.tail_limit);
        self.tail.drain(..overflow);
        self.omitted += overflow as u64;
        self.tail.extend(bytes);
    }

    fn take(&mut self) -> CapturedOutput {
        self.taken = true;
        let mut head = std::mem::take(&mut self.head);
        let mut tail: Vec<u8> = std::mem::take(&mut self.tail).into();
        let omitted = std::mem::take(&mut self.omitted);
        if omitted == 0 {
            // No space left = head and buttocks are connected to the ground. Return it in one piece.
            head.append(&mut tail);
        }
        CapturedOutput {
            head,
            tail,
            omitted,
        }
    }
}

/// OS boundaries used by Project/workspace. Since it is a blocking API, it is not called on the UI thread but placed on the background executor.
pub trait Host: Send + Sync {
    fn id(&self) -> &str;
    fn display_name(&self) -> &str;
    /// Open another project root with the same connection destination. Used to display worktree in a separate window.
    fn host_for_project(&self, path: &Path) -> Result<Arc<dyn Host>>;
    fn canonicalize(&self, path: &Path) -> Result<PathBuf>;
    fn metadata(&self, path: &Path) -> Result<HostMetadata>;
    fn read_dir(&self, path: &Path) -> Result<Vec<HostEntry>>;
    fn read_file(&self, path: &Path) -> Result<FileContent>;
    fn write_file(
        &self,
        path: &Path,
        bytes: &[u8],
        condition: WriteCondition,
    ) -> Result<FileRevision>;
    fn list_files(&self, root: &Path, limit: usize) -> Result<Vec<PathBuf>>;
    fn search_project(
        &self,
        root: &Path,
        spec: &TextSearchSpec,
        file_limit: usize,
    ) -> Result<Vec<TextSearchHit>>;
    fn run_command(&self, spec: &CommandSpec) -> Result<CommandOutput>;
    /// If `cancel` is set, return `Ok(None)` as the result is not required command (change review
    /// Like `git diff`, it becomes useless if you close the screen or change the criteria). **Nothing happens if you stop midway
    /// Use only for unbreakable read-only commands** (for git, add `--no-optional-locks`).
    /// Look at `cancel` while waiting for the child's output, and stop the child when it stands (do not calculate the rest).
    fn run_command_cancellable(
        &self,
        spec: &CommandSpec,
        cancel: &AtomicBool,
    ) -> Result<Option<CommandOutput>> {
        if cancel.load(Ordering::Acquire) {
            return Ok(None);
        }
        let output = self.run_command(spec)?;
        Ok((!cancel.load(Ordering::Acquire)).then_some(output))
    }
    /// Stream the shell command typed by the person (`!`, #37 on the agent panel).
    /// Unlike [`Self::run_command_cancellable`], it is assumed to be used for a command with side effects, and stopping is
    /// Only human operations (esc / ■). stdin is empty (no interaction).
    ///
    /// - Output has up to `output_limit` bytes for each stream, head to tail, and the rest are discarded
    ///   (The child will not stop). Don't eat up memory with huge `cat` or non-stop output
    /// - Stop when `cancel` is set and return output up to that point with `cancelled`
    ///
    /// - Output while running is sent to `live` (the end for display purposes, separate from the upper limit of import)
    ///
    /// The default is one round trip of `run_command`, and there is no way to stop or output in the middle (even if it is canceled, it will continue until the end)
    /// Run and return results).
    fn run_user_command(
        &self,
        spec: &CommandSpec,
        cancel: &AtomicBool,
        output_limit: usize,
        live: &LiveOutput,
    ) -> Result<UserCommandOutput> {
        if cancel.load(Ordering::Acquire) {
            return Ok(UserCommandOutput::not_started());
        }
        let output = self.run_command(spec)?;
        live.push(&output.stdout);
        live.push(&output.stderr);
        Ok(UserCommandOutput {
            status_code: output.status_code,
            stdout: CapturedOutput::from_bytes(&output.stdout, output_limit),
            stderr: CapturedOutput::from_bytes(&output.stderr, output_limit),
            cancelled: false,
        })
    }
    /// Configure [`CommandSpec`] to run a one-line script on this host.
    ///
    /// **Branch key is "this host's OS", not `cfg!(target_os)`**
    /// (WINDOWS-PORT.md §D3). `run_command` makes the same call both locally and remotely, so
    /// Branching at the compilation destination **sends `cmd.exe` from Windows client to remote Linux**
    /// It happens. The default is POSIX (this is correct since the remote is always unix).
    fn shell_script(&self, script: &str, cwd: &Path) -> CommandSpec {
        posix_shell_script(script, cwd)
    }
    /// Can POSIX shells (`sh` and `head` / `grep`, etc.) be used on this host?
    ///
    /// **`false` for Windows localhost only**. The remote is always Linux, so `true`.
    /// The function to run a script written in POSIX syntax is to check this before execution and check that it is not supported on Windows.
    /// To explicitly refuse. If you pass it plainly to `cmd.exe`, you will only get a mysterious error and no one will benefit.
    fn has_posix_shell(&self) -> bool {
        true
    }
    fn spawn_process(&self, spec: &CommandSpec) -> Result<HostProcess>;
    fn terminal_launch(&self, cwd: &Path) -> Result<Option<TerminalLaunch>>;
}

#[derive(Debug, Default)]
pub struct LocalHost;

impl LocalHost {
    pub fn shared() -> Arc<dyn Host> {
        Arc::new(Self)
    }
}

impl Host for LocalHost {
    fn id(&self) -> &str {
        "local"
    }

    fn display_name(&self) -> &str {
        "Local"
    }

    fn shell_script(&self, script: &str, cwd: &Path) -> CommandSpec {
        posix_shell_script(script, cwd)
    }

    fn has_posix_shell(&self) -> bool {
        true
    }

    fn host_for_project(&self, path: &Path) -> Result<Arc<dyn Host>> {
        let path = paths::canonicalize(path)?;
        if !path.is_dir() {
            bail!("project root is not directory: {}", path.display());
        }
        Ok(Self::shared())
    }

    fn canonicalize(&self, path: &Path) -> Result<PathBuf> {
        paths::canonicalize(path)
            .with_context(|| format!("Unable to resolve path: {}", path.display()))
    }

    fn metadata(&self, path: &Path) -> Result<HostMetadata> {
        metadata_for(path)
    }

    fn read_dir(&self, path: &Path) -> Result<Vec<HostEntry>> {
        let read =
            std::fs::read_dir(path).with_context(|| format!("Unreadable: {}", path.display()))?;
        let mut entries = Vec::new();
        for entry in read {
            let entry = entry?;
            let file_type = entry.file_type()?;
            entries.push(HostEntry {
                path: entry.path(),
                name: entry.file_name().to_string_lossy().to_string(),
                is_dir: file_type.is_dir(),
                is_symlink: file_type.is_symlink(),
            });
        }
        Ok(entries)
    }

    fn read_file(&self, path: &Path) -> Result<FileContent> {
        read_file_local(path)
    }

    fn write_file(
        &self,
        path: &Path,
        bytes: &[u8],
        condition: WriteCondition,
    ) -> Result<FileRevision> {
        write_file_local(path, bytes, condition)
    }

    fn list_files(&self, root: &Path, limit: usize) -> Result<Vec<PathBuf>> {
        list_files_local(root, limit)
    }

    fn search_project(
        &self,
        root: &Path,
        spec: &TextSearchSpec,
        file_limit: usize,
    ) -> Result<Vec<TextSearchHit>> {
        search_project_local(root, spec, file_limit)
    }

    fn run_command(&self, spec: &CommandSpec) -> Result<CommandOutput> {
        run_command_local(spec)
    }

    fn run_command_cancellable(
        &self,
        spec: &CommandSpec,
        cancel: &AtomicBool,
    ) -> Result<Option<CommandOutput>> {
        run_command_cancellable_local(spec, cancel)
    }

    fn run_user_command(
        &self,
        spec: &CommandSpec,
        cancel: &AtomicBool,
        output_limit: usize,
        live: &LiveOutput,
    ) -> Result<UserCommandOutput> {
        run_user_command_local(spec, cancel, output_limit, live)
    }

    fn spawn_process(&self, spec: &CommandSpec) -> Result<HostProcess> {
        spawn_process_local(spec)
    }

    fn terminal_launch(&self, _cwd: &Path) -> Result<Option<TerminalLaunch>> {
        // Leave the terminal to alacritty's default (`$SHELL` / passwd).
        Ok(None)
    }
}

/// A word to be sent to the terminal before and after the command to be streamed (Settings "Installation" "Login" / 2026-10-19).
///
/// Previously, the terminal would suddenly open and only the output of the command would flow, showing what was executed, whether it was completed, and whether it failed.
/// It wasn't on the screen (first-time users were wondering, "I opened it, but nothing happens?" - #69).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CommandNotes {
    /// Before running (e.g. “▶ Run the following command: …”).
    pub start: String,
    /// After exit code 0.
    pub success: String,
    /// After failure.
    pub failure: String,
}

/// After running `command`, start the terminal that remains in the interactive shell (program, arguments).
/// Used by the settings ``Install'', ``Login'', and ``Run in Terminal''. If you have `notes`, say a word before and after.
///
pub fn command_then_shell(command: &str, notes: Option<&CommandNotes>) -> (String, Vec<String>) {
    let script = match notes {
        Some(notes) => sh_script_with_notes(command, notes),
        None => command.to_string(),
    };
    (
        "/bin/sh".to_string(),
        vec![
            "-lc".to_string(),
            format!("{script}; exec \"${{SHELL:-/bin/zsh}}\" -l"),
        ],
    )
}

/// String of sh single quotes (`'` inside should be closed, released, and reopened).
fn sh_quote(text: &str) -> String {
    format!("'{}'", text.replace('\'', "'\\''"))
}

/// One word before → Command → One word for success or failure (sh).
fn sh_script_with_notes(command: &str, notes: &CommandNotes) -> String {
    format!(
        "printf '%s\\n\\n' {start}; {command}; mycoder_status=$?; printf '\\n'; \
         if [ \"$mycoder_status\" -eq 0 ]; then printf '%s\\n' {success}; \
         else printf '%s\\n' {failure}; fi",
        start = sh_quote(&notes.start),
        success = sh_quote(&notes.success),
        failure = sh_quote(&notes.failure),
    )
}

/// Suggestions for file names to look for. Linux is always 1 candidate (just the name).
pub fn executable_names(binary: &str) -> Vec<String> {
    vec![binary.to_string()]
}

/// Search for the executable file from PATH (Windows also tries an extension equivalent to `PATHEXT`).
pub fn find_in_path(binary: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    find_in_search_path(binary, &path)
}

fn find_in_search_path(binary: &str, path: &std::ffi::OsStr) -> Option<PathBuf> {
    let names = executable_names(binary);
    std::env::split_paths(path).find_map(|directory| {
        names
            .iter()
            .map(|name| directory.join(name))
            .find(|candidate| candidate.is_file())
    })
}

/// Pick up system/user PATH that has changed since startup (old Windows registry implementation
/// Removed due to Linux exclusive use). On Linux, the PATH is inherited from the parent process, so it is always `None`.
/// Called at startup and every time the agent's readiness status is reread.
pub fn refresh_search_path() -> Option<String> {
    None
}

/// The place where mycoder searches for the tools he installed (Node.js, agent CLI) (returns them whether they exist or not, and the order in which they are used).
/// The storage location is [`paths::toolchain_dir`]. The official Node.js distribution is `bin/node`, npm is `bin/`
/// Place the executable file.
pub fn toolchain_search_dirs() -> Vec<PathBuf> {
    paths::toolchain_dir()
        .map(|root| toolchain_search_dirs_in(&root, false))
        .unwrap_or_default()
}

/// The body of [`toolchain_search_dirs`] (you can pass the location and OS = you can test on any platform).
pub fn toolchain_search_dirs_in(root: &Path, windows: bool) -> Vec<PathBuf> {
    if windows {
        vec![root.join("node"), root.join("npm")]
    } else {
        vec![root.join("node").join("bin"), root.join("npm").join("bin")]
    }
}

/// Only once at startup (**before the window opens = at the beginning of main, which is essentially single-threaded**): Add mycoder's toolbox to PATH.
/// Add to **end**. Add it even if you haven't added anything yet — Anything you add later using "Install" will be
/// It can be found as is without rewriting the environment (because it does not `set_var` while running on mac / Linux).
/// Since it is at the end, node and CLI installed on the computer are used first. Terminal, agent, LSP, etc.
/// Child processes spawned by mycoder also inherit this PATH.
pub fn append_toolchain_to_path() {
    let current = std::env::var_os("PATH").unwrap_or_default();
    let mut directories: Vec<PathBuf> = std::env::split_paths(&current).collect();
    let before = directories.len();
    for directory in toolchain_search_dirs() {
        if !directories.contains(&directory) {
            directories.push(directory);
        }
    }
    if directories.len() == before {
        return;
    }
    match std::env::join_paths(directories) {
        Ok(joined) => std::env::set_var("PATH", joined),
        Err(error) => eprintln!("Unable to add mycoder toolbox to PATH: {error}"),
    }
}

fn metadata_for(path: &Path) -> Result<HostMetadata> {
    let metadata = std::fs::symlink_metadata(path)
        .with_context(|| format!("Unable to read metadata: {}", path.display()))?;
    Ok(HostMetadata {
        is_file: metadata.is_file(),
        is_dir: metadata.is_dir(),
        is_symlink: metadata.file_type().is_symlink(),
        len: metadata.len(),
        modified_ns: modified_ns(&metadata),
    })
}

fn modified_ns(metadata: &std::fs::Metadata) -> u128 {
    metadata
        .modified()
        .ok()
        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|duration| duration.as_nanos())
        .unwrap_or(0)
}

fn content_hash(bytes: &[u8]) -> u64 {
    // FNV-1a is not for cryptographic purposes, but for collision detection of external changes. Fast and fixed implementation.
    let mut hash = 0xcbf29ce484222325u64;
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash
}

fn revision_for(metadata: &std::fs::Metadata, bytes: &[u8]) -> FileRevision {
    FileRevision {
        len: metadata.len(),
        modified_ns: modified_ns(metadata),
        content_hash: content_hash(bytes),
    }
}

fn read_file_local(path: &Path) -> Result<FileContent> {
    let bytes =
        std::fs::read(path).with_context(|| format!("Unable to read file: {}", path.display()))?;
    let metadata = std::fs::metadata(path)
        .with_context(|| format!("Unable to read metadata: {}", path.display()))?;
    Ok(FileContent {
        revision: revision_for(&metadata, &bytes),
        bytes,
    })
}

fn write_file_local(path: &Path, bytes: &[u8], condition: WriteCondition) -> Result<FileRevision> {
    match condition {
        WriteCondition::Any => {}
        WriteCondition::NotExists => {
            if path.exists() {
                bail!("Save conflict: Already exists: {}", path.display());
            }
        }
        WriteCondition::Matches(expected) => {
            // External deletion does not cause conflicts (no one destroys it by overwriting): Recreate with ⌘S = unsaved
            // You can rescue your work (such as saving while git checkout deletes a file. Same behavior as VSCode).
            // If it cannot be read (permissions, etc./exists), it cannot be determined → Set it to the side that does not overwrite.
            if path.exists() {
                let current = read_file_local(path).with_context(|| {
                    format!("Failed to determine save conflict: {}", path.display())
                })?;
                if current.revision != expected {
                    bail!("Save conflict: Externally modified: {}", path.display());
                }
            }
        }
    }

    let parent = path
        .parent()
        .context("There is no parent directory in the save destination")?;
    std::fs::create_dir_all(parent).with_context(|| {
        format!(
            "Unable to create destination directory: {}",
            parent.display()
        )
    })?;
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("buffer");
    static NEXT_TEMP: AtomicU64 = AtomicU64::new(1);
    let temp = parent.join(format!(
        ".{name}.mycoder-{}-{}.tmp",
        std::process::id(),
        NEXT_TEMP.fetch_add(1, Ordering::Relaxed)
    ));

    let result = (|| -> Result<()> {
        let mut file = OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(&temp)
            .with_context(|| format!("Unable to create temporary file: {}", temp.display()))?;
        if let Ok(metadata) = std::fs::metadata(path) {
            file.set_permissions(metadata.permissions())?;
        }
        file.write_all(bytes)?;
        file.sync_all()?;
        std::fs::rename(&temp, path).with_context(|| {
            format!(
                "Unable to replace temporary file to destination: {}",
                path.display()
            )
        })?;
        Ok(())
    })();
    if result.is_err() {
        let _cleanup = std::fs::remove_file(&temp);
    }
    result?;
    read_file_local(path).map(|content| content.revision)
}

fn list_files_local(root: &Path, limit: usize) -> Result<Vec<PathBuf>> {
    let mut files = Vec::new();
    let walker = WalkBuilder::new(root)
        .hidden(false)
        .git_ignore(true)
        .git_global(false)
        // Only the opened project's own ignore rules apply. By default the walker also
        // reads .gitignore files in parent directories, so a catch-all rule above the
        // project (e.g. `*` in ~/.gitignore) would hide every file from search and ⌘P.
        // This matches Worktree, which reads only the project root's .gitignore.
        .parents(false)
        .require_git(false)
        .filter_entry(|entry| entry.file_name() != ".git")
        .build();
    for result in walker {
        if files.len() >= limit {
            break;
        }
        let entry = result?;
        if entry.file_type().is_some_and(|kind| kind.is_file()) {
            files.push(entry.into_path());
        }
    }
    files.sort_by(|left, right| left.to_string_lossy().cmp(&right.to_string_lossy()));
    Ok(files)
}

fn search_project_local(
    root: &Path,
    spec: &TextSearchSpec,
    file_limit: usize,
) -> Result<Vec<TextSearchHit>> {
    if spec.pattern.is_empty() || spec.max_matches == 0 {
        return Ok(Vec::new());
    }
    let pattern = if spec.is_regex {
        spec.pattern.clone()
    } else {
        regex::escape(&spec.pattern)
    };
    let regex = RegexBuilder::new(&pattern)
        .case_insensitive(!spec.case_sensitive)
        .build()
        .context("invalid search pattern")?;
    let mut hits = Vec::new();
    for path in list_files_local(root, file_limit)? {
        let Ok(bytes) = std::fs::read(&path) else {
            continue;
        };
        let Ok(text) = String::from_utf8(bytes) else {
            continue;
        };
        let mut line_start = 0usize;
        for (line, raw_line) in text.split_inclusive('\n').enumerate() {
            let content = raw_line
                .strip_suffix('\n')
                .map(|line| line.strip_suffix('\r').unwrap_or(line))
                .unwrap_or(raw_line);
            for found in regex.find_iter(content) {
                hits.push(TextSearchHit {
                    path: path.clone(),
                    line,
                    column: found.start(),
                    byte_start: line_start + found.start(),
                    byte_end: line_start + found.end(),
                    line_text: content.to_string(),
                });
                if hits.len() >= spec.max_matches {
                    return Ok(hits);
                }
            }
            line_start += raw_line.len();
        }
    }
    Ok(hits)
}

fn run_command_local(spec: &CommandSpec) -> Result<CommandOutput> {
    let output = child_process::command(&spec.program)
        .args(&spec.args)
        .current_dir(&spec.cwd)
        .envs(&spec.env)
        .stdin(Stdio::null())
        .output()
        .with_context(|| format!("Unable to start process: {}", spec.program))?;
    Ok(CommandOutput {
        status_code: output.status.code(),
        stdout: output.stdout,
        stderr: output.stderr,
    })
}

/// Interval between checking undo marks ([`run_command_cancellable_local`]). It will wake up as soon as the output is delivered, so
/// Normal command will not be delayed by this amount (interval between patrols while silently calculating).
const CANCEL_POLL_INTERVAL: Duration = Duration::from_millis(20);

/// Local implementation of [`Host::run_command_cancellable`]. stdout and stderr are read in separate threads
/// (The child will stop when one pipe is filled.) If `cancel` stands up while waiting, stop the child, collect it, and return `None`.
/// The reader thread does not wait (it ends naturally when the child stops and the pipe closes).
fn run_command_cancellable_local(
    spec: &CommandSpec,
    cancel: &AtomicBool,
) -> Result<Option<CommandOutput>> {
    if cancel.load(Ordering::Acquire) {
        return Ok(None);
    }
    let mut child = child_process::command(&spec.program)
        .args(&spec.args)
        .current_dir(&spec.cwd)
        .envs(&spec.env)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .with_context(|| format!("Unable to start process: {}", spec.program))?;
    let pipes = child
        .stdout
        .take()
        .zip(child.stderr.take())
        .context("process stdout / stderr is missing");
    let (sender, receiver) = mpsc::channel();
    let started = pipes.and_then(|(stdout, stderr)| {
        read_pipe_in_background(stdout, 0, sender.clone())?;
        read_pipe_in_background(stderr, 1, sender)
    });
    if let Err(error) = started {
        stop_child(&mut child);
        return Err(error);
    }
    // [stdout, stderr]. Wait until both have finished reading (= the child has finished writing).
    let mut outputs: [Option<Vec<u8>>; 2] = [None, None];
    while outputs.iter().any(Option::is_none) {
        match receiver.recv_timeout(CANCEL_POLL_INTERVAL) {
            Ok((slot, Ok(bytes))) => outputs[slot] = Some(bytes),
            Ok((_, Err(error))) => {
                stop_child(&mut child);
                return Err(error).context("Unable to read process output");
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {
                if cancel.load(Ordering::Acquire) {
                    stop_child(&mut child);
                    return Ok(None);
                }
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                stop_child(&mut child);
                bail!("The thread reading the output of process died");
            }
        }
    }
    let status = child.wait().context("Cannot wait for process to finish")?;
    let [Some(stdout), Some(stderr)] = outputs else {
        bail!("The output of process is not aligned");
    };
    Ok(Some(CommandOutput {
        status_code: status.code(),
        stdout,
        stderr,
    }))
}

/// Read the pipe to the end and create a thread to pass it to `sender` along with `slot` (0 = stdout / 1 = stderr).
fn read_pipe_in_background(
    mut pipe: impl Read + Send + 'static,
    slot: usize,
    sender: mpsc::Sender<(usize, std::io::Result<Vec<u8>>)>,
) -> Result<()> {
    thread::Builder::new()
        .name("mycoder-command-output".to_string())
        .spawn(move || {
            let mut bytes = Vec::new();
            let read = pipe.read_to_end(&mut bytes).map(|_| bytes);
            // If the recipient leaves first, you don't need the part you read (cancelled).
            let _unwanted = sender.send((slot, read));
        })
        .context("Unable to start thread to read process output")?;
    Ok(())
}

/// Stop and collect the canceled child (no zombies left). If it's already finished, kill will fail, but that's fine.
fn stop_child(child: &mut Child) {
    let _already_exited = child.kill();
    if let Err(error) = child.wait() {
        eprintln!("Unable to retrieve stopped process: {error}");
    }
}

/// When stopping a command entered by someone, first gracefully finish it (SIGTERM). When receiving git etc.
/// Finish after cleaning up lock. If the child is still alive, SIGKILL the whole group.
const USER_COMMAND_STOP_GRACE: Duration = Duration::from_secs(2);

/// Upper limit to wait for the output pipe to close after the child is finished. In `&`, the grandson in the background is still holding the pipe.
/// It won't close forever, so abort here and return the result (grandchild doesn't stop = same as when adding `&` on the terminal).
const USER_COMMAND_PIPE_GRACE: Duration = Duration::from_millis(300);

/// Local implementation of [`Host::run_user_command`].
///
/// The child is woken up in its own process group (unix). If you send a signal to each group when stopping,
/// Stops the downstream stage of the pipe and `rustc` caused by `cargo` (if you stop only the child, the grandchildren will remain, and the output pipe will also stop)
/// not closed). stdout and stderr are read in separate threads with a limit (children stop when one is full),
/// While waiting, check the end of child and cancellation mark every [`CANCEL_POLL_INTERVAL`].
fn run_user_command_local(
    spec: &CommandSpec,
    cancel: &AtomicBool,
    output_limit: usize,
    live: &LiveOutput,
) -> Result<UserCommandOutput> {
    if cancel.load(Ordering::Acquire) {
        return Ok(UserCommandOutput::not_started());
    }
    let mut command = child_process::command(&spec.program);
    command
        .args(&spec.args)
        .current_dir(&spec.cwd)
        .envs(&spec.env)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt as _;
        command.process_group(0);
        // SAFETY: Runs as a child between fork and exec. Only async-signal-safe functions are called inside.
        // Do not allocate memory with (sigemptyset, sigprocmask, signal).
        unsafe {
            command.pre_exec(reset_child_signals);
        }
    }
    let mut child = command
        .spawn()
        .with_context(|| format!("Unable to start process: {}", spec.program))?;
    let buffers = [
        Arc::new(Mutex::new(CaptureBuffer::new(output_limit))),
        Arc::new(Mutex::new(CaptureBuffer::new(output_limit))),
    ];
    let (sender, receiver) = mpsc::channel::<()>();
    let pipes = child
        .stdout
        .take()
        .zip(child.stderr.take())
        .context("process stdout / stderr is missing");
    let started = pipes.and_then(|(stdout, stderr)| {
        capture_pipe_in_background(stdout, buffers[0].clone(), live.clone(), sender.clone())?;
        capture_pipe_in_background(stderr, buffers[1].clone(), live.clone(), sender)
    });
    if let Err(error) = started {
        stop_user_command(&mut child);
        return Err(error);
    }
    let mut open_pipes = 2usize;
    let mut status: Option<std::process::ExitStatus> = None;
    let mut exited_at: Option<std::time::Instant> = None;
    let mut stop_started_at: Option<std::time::Instant> = None;
    let mut killed = false;
    loop {
        match receiver.recv_timeout(CANCEL_POLL_INTERVAL) {
            Ok(()) => open_pipes = open_pipes.saturating_sub(1),
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => open_pipes = 0,
        }
        if status.is_none() {
            match child.try_wait() {
                Ok(Some(exit)) => {
                    status = Some(exit);
                    exited_at = Some(std::time::Instant::now());
                }
                Ok(None) => {}
                Err(error) => {
                    stop_user_command(&mut child);
                    return Err(error).context("Unable to confirm process termination");
                }
            }
        }
        // Send the signal only while the child has not yet been retrieved (after which the group's id can be reused).
        if status.is_none() && cancel.load(Ordering::Acquire) {
            match stop_started_at {
                None => {
                    signal_process_group(&mut child, StopSignal::Terminate);
                    stop_started_at = Some(std::time::Instant::now());
                }
                Some(started) if !killed && started.elapsed() >= USER_COMMAND_STOP_GRACE => {
                    signal_process_group(&mut child, StopSignal::Kill);
                    killed = true;
                }
                Some(_) => {}
            }
        }
        if let Some(exited_at) = exited_at {
            if open_pipes == 0 || exited_at.elapsed() >= USER_COMMAND_PIPE_GRACE {
                break;
            }
        }
    }
    let take = |buffer: &Arc<Mutex<CaptureBuffer>>| {
        buffer
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
    };
    Ok(UserCommandOutput {
        status_code: status.and_then(|status| status.code()),
        stdout: take(&buffers[0]),
        stderr: take(&buffers[1]),
        cancelled: stop_started_at.is_some(),
    })
}

fn capture_pipe_in_background(
    mut pipe: impl Read + Send + 'static,
    buffer: Arc<Mutex<CaptureBuffer>>,
    live: LiveOutput,
    done: mpsc::Sender<()>,
) -> Result<()> {
    thread::Builder::new()
        .name("mycoder-command-output".to_string())
        .spawn(move || {
            let mut chunk = [0u8; 16 * 1024];
            loop {
                match pipe.read(&mut chunk) {
                    Ok(0) => break,
                    Ok(read) => {
                        buffer
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner)
                            .push(&chunk[..read]);
                        live.push(&chunk[..read]);
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
                    Err(error) => {
                        eprintln!("Unable to read command output: {error}");
                        break;
                    }
                }
            }
            // If the receiver dropped out first (aborted and returned the result), no notification is needed.
            let _unwanted = done.send(());
        })
        .context("Unable to start thread to read process output")?;
    Ok(())
}

/// Return the state of the child's signal to the default (runs in the child after `pre_exec`/fork and before exec).
///
/// The background executor thread (GCD on macOS) is **blocking** asynchronous signals, and Rust's
/// `Command` inherits the mask as is to the child (it only fixes the std specifications and handling of SIGPIPE). If it stays as it is
/// The child cannot receive SIGTERM or SIGINT, and the stop operation does not take effect until a SIGKILL after the grace period (if git has set the lock
/// Can't clean up/SIGTERM at end doesn't arrive and child remains). Human commands are in the same default state as the terminal.
/// Since I want to run it, I empty the mask and return the ignore settings to their defaults (the same faces as the terminal's PTY children).
#[cfg(unix)]
fn reset_child_signals() -> std::io::Result<()> {
    // SAFETY: Just call any async-signal-safe libc function with the arguments as declared.
    // `mask` is read after sigemptyset is initialized.
    unsafe {
        let mut mask = std::mem::MaybeUninit::<libc::sigset_t>::uninit();
        if libc::sigemptyset(mask.as_mut_ptr()) != 0
            || libc::sigprocmask(libc::SIG_SETMASK, mask.as_ptr(), std::ptr::null_mut()) != 0
        {
            return Err(std::io::Error::last_os_error());
        }
        for signal in [
            libc::SIGCHLD,
            libc::SIGHUP,
            libc::SIGINT,
            libc::SIGQUIT,
            libc::SIGTERM,
            libc::SIGALRM,
        ] {
            if libc::signal(signal, libc::SIG_DFL) == libc::SIG_ERR {
                return Err(std::io::Error::last_os_error());
            }
        }
    }
    Ok(())
}

#[derive(Clone, Copy)]
enum StopSignal {
    /// SIGTERM (finish gracefully).
    Terminate,
    /// SIGKILL.
    Kill,
}

/// Send a signal to the entire child process group. **Call only while the child has not been retrieved**
/// (Before collection, the group's id is not reused by other processes).
#[cfg(unix)]
fn signal_process_group(child: &mut Child, signal: StopSignal) {
    let signal = match signal {
        StopSignal::Terminate => libc::SIGTERM,
        StopSignal::Kill => libc::SIGKILL,
    };
    let Ok(group) = libc::pid_t::try_from(child.id()) else {
        // There is no chance that pid won't fit in pid_t, but if it doesn't fit, stop even just the child.
        let _already_exited = child.kill();
        return;
    };
    // SAFETY: killpg only sends a signal and does not touch memory. The other party woke up with `process_group(0)`
    // Children's group (id = child's pid), only called before collecting children.
    let result = unsafe { libc::killpg(group, signal) };
    if result != 0 {
        let error = std::io::Error::last_os_error();
        // ESRCH = Group is already empty (everyone is finished). That's fine.
        if error.raw_os_error() != Some(libc::ESRCH) {
            eprintln!("Unable to stop process group for command: {error}");
        }
    }
}

/// Windows has no way to stop by group (grandchildren remain). Stop only the child.
#[cfg(not(unix))]
fn signal_process_group(child: &mut Child, _signal: StopSignal) {
    if let Err(error) = child.kill() {
        eprintln!("Unable to stop command: {error}");
    }
}

/// Stop and collect the group of children that failed during startup (no zombies or grandchildren are left behind).
fn stop_user_command(child: &mut Child) {
    signal_process_group(child, StopSignal::Kill);
    if let Err(error) = child.wait() {
        eprintln!("Unable to retrieve stopped process: {error}");
    }
}

fn spawn_process_local(spec: &CommandSpec) -> Result<HostProcess> {
    let mut child = child_process::command(&spec.program)
        .args(&spec.args)
        .current_dir(&spec.cwd)
        .envs(&spec.env)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        // Has only the last part (Shows the reason why the child fell immediately, [`StderrTail`]). The reader continues reading until the end.
        .stderr(Stdio::piped())
        .spawn()
        .with_context(|| format!("Unable to start process: {}", spec.program))?;
    let stdin = child.stdin.take().context("process stdin is missing")?;
    let stdout = child.stdout.take().context("process stdout is missing")?;
    let stderr = child.stderr.take().context("process stderr is missing")?;
    Ok(HostProcess {
        child,
        stdin: Some(Box::new(stdin)),
        stdout: Some(Box::new(stdout)),
        stderr: StderrTail::capture(stderr),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A parent directory's catch-all .gitignore must not hide files from an opened project.
    /// The project's own ignore rules still apply.
    #[test]
    fn project_listing_ignores_parent_gitignore_but_keeps_project_rules() {
        let base =
            std::env::temp_dir().join(format!("mycoder_host_parent_ignore_{}", std::process::id()));
        let project = base.join("project");
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(project.join("src")).expect("create project tree");
        std::fs::write(base.join(".gitignore"), "*\n").expect("parent ignore");
        std::fs::write(project.join(".gitignore"), "ignored.rs\n").expect("project ignore");
        std::fs::write(project.join("src/main.rs"), "fn main() {}\n").expect("source file");
        std::fs::write(project.join("src/ignored.rs"), "fn hidden() {}\n").expect("ignored file");

        let files = LocalHost.list_files(&project, 100).expect("list files");
        assert!(
            files.contains(&project.join("src/main.rs")),
            "files under the project are listed even when a parent .gitignore has `*`"
        );
        assert!(
            !files.iter().any(|path| path.ends_with("ignored.rs")),
            "the project's own .gitignore is still honored"
        );

        let spec = TextSearchSpec {
            pattern: "fn main".into(),
            is_regex: false,
            case_sensitive: false,
            max_matches: 10,
        };
        let hits = LocalHost
            .search_project(&project, &spec, 100)
            .expect("search project");
        assert_eq!(hits.len(), 1, "the visible file is searched");
        assert_eq!(hits[0].path, project.join("src/main.rs"));

        let _ = std::fs::remove_dir_all(&base);
    }

    /// End of stderr of long-lived child: The last line and ending of the child that fell immediately can be retrieved (until the reader catches up)
    /// I can wait). stdout remains intact for ACP.
    #[cfg(unix)]
    #[test]
    fn a_process_keeps_the_tail_of_its_stderr() {
        let spec = CommandSpec::new("sh", std::env::temp_dir()).args([
            "-c",
            "echo 'first line' >&2; printf '\\033[31mDEEPSEEK_API_KEY is not set\\033[0m\\n' >&2; exit 3",
        ]);
        let mut process = LocalHost.spawn_process(&spec).expect("Can be started");
        let tail = process.stderr_tail();
        assert!(
            tail.wait_closed(Duration::from_secs(5)),
            "\u{5b50}\u{304c}\u{9589}\u{3058}\u{308b}\u{307e}\u{3067}\u{5f85}\u{3066}\u{308b}"
        );
        assert_eq!(
            tail.lines(),
            vec![
                "first line".to_string(),
                "DEEPSEEK_API_KEY is not set".to_string()
            ],
            "\u{8272}\u{306e}\u{30a8}\u{30b9}\u{30b1}\u{30fc}\u{30d7}\u{5217}\u{306f}\u{843d}\u{3068}\u{3059}"
        );
        let mut status = None;
        for _ in 0..100 {
            status = process.try_exit_status();
            if status.is_some() {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(status.and_then(|status| status.code()), Some(3));
    }

    /// The end has an upper limit: the number of lines is the last [`StderrTail::MAX_LINES`] line and the first line is [`StderrTail::MAX_LINE_BYTES`]
    /// Until  (long output without line breaks does not take up memory). Drop control characters and leave tabs blank.
    #[test]
    fn the_stderr_tail_is_bounded() {
        let mut text = String::new();
        for number in 0..(StderrTail::MAX_LINES + 10) {
            text.push_str(&format!("line {number}\n"));
        }
        text.push_str(&"x".repeat(StderrTail::MAX_LINE_BYTES * 3));
        let tail = StderrTail::capture(std::io::Cursor::new(text.into_bytes()));
        assert!(tail.wait_closed(Duration::from_secs(5)));
        let lines = tail.lines();
        assert_eq!(lines.len(), StderrTail::MAX_LINES);
        assert_eq!(lines[0], "line 11", "Discard old rows first");
        let last = lines.last().expect("Last line");
        assert_eq!(last.chars().count(), StderrTail::MAX_LINE_BYTES + 1);
        assert!(last.ends_with('…'), "Cut mark");
        assert_eq!(stderr_line(b"a\tb\x07c\r", false), "a bc");
        assert_eq!(
            stderr_line(b"\x1b]0;title\x07done", false),
            "done",
            "\u{984c}\u{540d}\u{306e} OSC \u{3082}\u{843d}\u{3068}\u{3059}"
        );
    }

    /// Can be canceled command (local): returns output and ending if not canceled. If you cancel while waiting
    /// Stop the child and return immediately (do not run to the end). If it is canceled before starting, it will not start.
    #[cfg(unix)]
    #[test]
    fn cancellable_command_stops_the_child_when_cancelled() {
        let cancel = Arc::new(AtomicBool::new(false));
        let short = CommandSpec::new("sh", std::env::temp_dir())
            .args(["-c", "printf abc; echo oops >&2; exit 3"]);
        let output = LocalHost
            .run_command_cancellable(&short, &cancel)
            .expect("Can be started")
            .expect("Not canceled");
        assert_eq!(output.stdout, b"abc");
        assert_eq!(output.stderr, b"oops\n");
        assert_eq!(output.status_code, Some(3));

        // Cancel the child sleeping for 30 seconds after 100ms (`exec` = the person to be stopped is sleep itself).
        let flag = cancel.clone();
        let canceller = thread::spawn(move || {
            thread::sleep(Duration::from_millis(100));
            flag.store(true, Ordering::Release);
        });
        let started = std::time::Instant::now();
        let sleeper = CommandSpec::new("sh", std::env::temp_dir()).args(["-c", "exec sleep 30"]);
        let output = LocalHost
            .run_command_cancellable(&sleeper, &cancel)
            .expect("Can be started");
        assert!(output.is_none(), "Cancelled results will not be returned");
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "\u{5b50}\u{3092}\u{6b62}\u{3081}\u{3066}\u{3059}\u{3050}\u{623b}\u{308b}: {:?}",
            started.elapsed()
        );
        canceller.join().expect("Canceller thread");

        // If it has been canceled, it will not start (the marked file will not be created).
        let marker =
            std::env::temp_dir().join(format!("mycoder_cancelled_command_{}", std::process::id()));
        let touch = CommandSpec::new("touch", std::env::temp_dir())
            .args([marker.to_string_lossy().to_string()]);
        let output = LocalHost
            .run_command_cancellable(&touch, &cancel)
            .expect("Return without starting");
        assert!(output.is_none());
        assert!(!marker.exists(), "Do not run command after canceling");
    }

    #[test]
    fn live_output_keeps_only_the_tail() {
        let live = LiveOutput::default();
        live.push(&vec![b'a'; LIVE_OUTPUT_BYTES]);
        live.push(b"end");
        assert_eq!(live.received(), LIVE_OUTPUT_BYTES as u64 + 3);
        let tail = live.tail();
        assert_eq!(tail.len(), LIVE_OUTPUT_BYTES);
        assert!(tail.ends_with(b"end"));
    }

    /// Command entered by a person (`!`, #37 on the agent panel): Returns the output and exit code as is.
    /// If the output exceeds the upper limit, leave the beginning and end and discard the rest (children do not stop = read to the end).
    #[cfg(unix)]
    #[test]
    fn user_command_returns_output_and_keeps_head_and_tail() {
        let cancel = AtomicBool::new(false);
        let short = CommandSpec::new("sh", std::env::temp_dir())
            .args(["-c", "printf abc; echo oops >&2; exit 3"]);
        let output = LocalHost
            .run_user_command(&short, &cancel, 1_000, &LiveOutput::default())
            .expect("Can be started");
        assert_eq!(output.stdout.head, b"abc");
        assert_eq!(output.stdout.omitted, 0);
        assert_eq!(output.stderr.head, b"oops\n");
        assert_eq!(output.status_code, Some(3));
        assert!(!output.cancelled);

        let long = CommandSpec::new("sh", std::env::temp_dir()).args(["-c", "seq 1 100000"]);
        let output = LocalHost
            .run_user_command(&long, &cancel, 1_000, &LiveOutput::default())
            .expect("Can be started");
        assert_eq!(output.status_code, Some(0));
        assert_eq!(output.stdout.head.len(), 500);
        assert_eq!(output.stdout.tail.len(), 500);
        assert!(output.stdout.head.starts_with(b"1\n2\n3\n"));
        assert!(output.stdout.tail.ends_with(b"99999\n100000\n"));
        let total: u64 = (1..=100_000u64)
            .map(|n| n.to_string().len() as u64 + 1)
            .sum();
        assert_eq!(
            output.stdout.omitted,
            total - 1_000,
            "Count the amount you throw away"
        );

        // Round remote (default implementation) to the same upper limit.
        let captured = CapturedOutput::from_bytes(b"0123456789", 4);
        assert_eq!(
            (captured.head, captured.tail, captured.omitted),
            (b"01".to_vec(), b"89".to_vec(), 6)
        );
        let captured = CapturedOutput::from_bytes(b"0123", 4);
        assert_eq!(
            (captured.head, captured.tail, captured.omitted),
            (b"0123".to_vec(), Vec::new(), 0)
        );
    }

    /// If you stop it, the entire process group will stop: The grandchild (`sleep`) that was started by `&` will not remain either. until it stops
    /// Returns the output. If it is canceled before it starts, it will not run.
    #[cfg(unix)]
    #[test]
    fn stopping_a_user_command_takes_down_its_process_group() {
        let scratch =
            std::env::temp_dir().join(format!("mycoder_user_command_{}", std::process::id()));
        std::fs::create_dir_all(&scratch).expect("You can create a temporary directory");
        let pid_file = scratch.join("sleeper.pid");
        let cancel = Arc::new(AtomicBool::new(false));
        let flag = cancel.clone();
        let watched = pid_file.clone();
        let canceller = thread::spawn(move || {
            // Stop after the grandchild writes out the pid (if you stop before writing, there will be no one to check).
            for _ in 0..500 {
                if std::fs::read_to_string(&watched).is_ok_and(|pid| pid.ends_with('\n')) {
                    break;
                }
                thread::sleep(Duration::from_millis(10));
            }
            flag.store(true, Ordering::Release);
        });
        let spec = CommandSpec::new("sh", &scratch).args([
            "-c",
            "echo started; sleep 30 & echo $! > sleeper.pid; wait; echo never",
        ]);
        let started = std::time::Instant::now();
        let output = LocalHost
            .run_user_command(&spec, &cancel, 1_000, &LiveOutput::default())
            .expect("Can be started");
        canceller.join().expect("Canceller thread");
        assert!(output.cancelled);
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "\u{6b62}\u{3081}\u{305f}\u{3089}\u{3059}\u{3050}\u{623b}\u{308b}: {:?}",
            started.elapsed()
        );
        assert_eq!(
            output.stdout.head, b"started\n",
            "Returns output until stopped"
        );
        let pid: libc::pid_t = std::fs::read_to_string(&pid_file)
            .expect("Grandchild's pid")
            .trim()
            .parse()
            .expect("pid is a number");
        // The grandchild will stop at the signal to the group (it will remain as a zombie for a moment until it is collected by its parent, so it will wait for a while).
        let alive = |pid: libc::pid_t| {
            // SAFETY: Don't send signal 0, just check for existence.
            unsafe { libc::kill(pid, 0) == 0 }
        };
        let mut gone = false;
        for _ in 0..200 {
            if !alive(pid) {
                gone = true;
                break;
            }
            thread::sleep(Duration::from_millis(10));
        }
        if !gone {
            // Clean up (don't leave your grandchildren behind even if you fail).
            // SAFETY: The grandchild's pid that I woke up.
            unsafe { libc::kill(pid, libc::SIGKILL) };
        }
        assert!(
            gone,
            "Grandchildren's sleep(pid {pid}) stops for the whole group"
        );

        // Commands that ignore SIGTERM also stop with SIGKILL after grace (ignoring is inherited by grandchild sleep).
        let stubborn = CommandSpec::new("sh", &scratch)
            .args(["-c", "trap '' TERM; echo started; sleep 30; echo never"]);
        let cancel_stubborn = Arc::new(AtomicBool::new(false));
        let flag = cancel_stubborn.clone();
        let canceller = thread::spawn(move || {
            thread::sleep(Duration::from_millis(200));
            flag.store(true, Ordering::Release);
        });
        let started = std::time::Instant::now();
        let output = LocalHost
            .run_user_command(&stubborn, &cancel_stubborn, 1_000, &LiveOutput::default())
            .expect("Can be started");
        canceller.join().expect("Canceller thread");
        assert!(output.cancelled);
        assert!(
            started.elapsed() >= USER_COMMAND_STOP_GRACE
                && started.elapsed() < USER_COMMAND_STOP_GRACE + Duration::from_secs(5),
            "SIGTERM \u{3092}\u{7121}\u{8996}\u{3055}\u{308c}\u{305f}\u{3089}\u{7336}\u{4e88}\u{306e}\u{5f8c}\u{306b} SIGKILL: {:?}",
            started.elapsed()
        );
        assert_eq!(output.stdout.head, b"started\n");

        // If it has been canceled, it will not start (the marked file will not be created).
        let marker = scratch.join("never-started");
        let touch =
            CommandSpec::new("touch", &scratch).args([marker.to_string_lossy().to_string()]);
        let output = LocalHost
            .run_user_command(&touch, &cancel, 1_000, &LiveOutput::default())
            .expect("Return without starting");
        assert!(output.cancelled && output.status_code.is_none());
        assert!(!marker.exists(), "Do not run command after canceling");
        std::fs::remove_dir_all(&scratch).ok();
    }

    /// The background executor thread (GCD on macOS) is blocking the signal, and Rust's `Command` is
    /// Pass the mask on to your child. Even so, the child runs in the default state = SIGTERM stops without waiting for a grace period (SIGKILL).
    /// Actual damage: If it was inherited, SIGTERM would not arrive, it would wait 2 seconds every time it was stopped, and SIGTERM remained when it was finished.
    #[cfg(unix)]
    #[test]
    fn a_user_command_does_not_inherit_the_callers_blocked_signals() {
        let runner = thread::spawn(|| {
            // Like GCD workers, block SIGTERM etc. in the calling thread.
            // SAFETY: Just change the signal mask for this thread. `blocked` is initialized by sigemptyset.
            unsafe {
                let mut blocked = std::mem::MaybeUninit::<libc::sigset_t>::uninit();
                libc::sigemptyset(blocked.as_mut_ptr());
                for signal in [libc::SIGTERM, libc::SIGINT, libc::SIGHUP] {
                    libc::sigaddset(blocked.as_mut_ptr(), signal);
                }
                libc::pthread_sigmask(libc::SIG_BLOCK, blocked.as_ptr(), std::ptr::null_mut());
            }
            let cancel = Arc::new(AtomicBool::new(false));
            let flag = cancel.clone();
            let canceller = thread::spawn(move || {
                thread::sleep(Duration::from_millis(200));
                flag.store(true, Ordering::Release);
            });
            let spec = CommandSpec::new("sh", std::env::temp_dir())
                .args(["-c", "echo started; sleep 30; echo never"]);
            let started = std::time::Instant::now();
            let output = LocalHost.run_user_command(&spec, &cancel, 1_000, &LiveOutput::default());
            let elapsed = started.elapsed();
            canceller.join().expect("Canceller thread");
            (output, elapsed)
        });
        let (output, elapsed) = runner.join().expect("calling thread");
        let output = output.expect("Can be started");
        assert!(output.cancelled);
        assert_eq!(output.stdout.head, b"started\n");
        assert!(
            elapsed < Duration::from_millis(1_500),
            "SIGTERM \u{3067}\u{6b62}\u{307e}\u{308b}\u{ff08}SIGKILL \u{306e}\u{7336}\u{4e88}\u{3092}\u{5f85}\u{305f}\u{306a}\u{3044}\u{ff09}: {elapsed:?}"
        );
    }

    /// Even if the grandchild you put in the background with `&` is holding the pipe, don't wait too long to return it as soon as the child finishes (the grandson won't stop =
    /// Same as adding `&` on the terminal).
    #[cfg(unix)]
    #[test]
    fn a_user_command_returns_even_if_a_background_job_holds_the_pipe() {
        let scratch =
            std::env::temp_dir().join(format!("mycoder_user_command_bg_{}", std::process::id()));
        std::fs::create_dir_all(&scratch).expect("You can create a temporary directory");
        let cancel = AtomicBool::new(false);
        let spec = CommandSpec::new("sh", &scratch)
            .args(["-c", "sleep 30 & echo $! > sleeper.pid; echo done"]);
        let started = std::time::Instant::now();
        let output = LocalHost
            .run_user_command(&spec, &cancel, 1_000, &LiveOutput::default())
            .expect("Can be started");
        let pid: Option<libc::pid_t> = std::fs::read_to_string(scratch.join("sleeper.pid"))
            .ok()
            .and_then(|pid| pid.trim().parse().ok());
        if let Some(pid) = pid {
            // Clean up: I will stop my grandchild from going into the background.
            // SAFETY: The grandchild's pid that I woke up.
            unsafe { libc::kill(pid, libc::SIGKILL) };
        }
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "\u{5b6b}\u{3092}\u{5f85}\u{305f}\u{305a}\u{306b}\u{8fd4}\u{3059}: {:?}",
            started.elapsed()
        );
        assert!(!output.cancelled);
        assert_eq!(output.status_code, Some(0));
        assert_eq!(output.stdout.head, b"done\n");
        assert!(pid.is_some(), "My grandchild's pid is written.");
        std::fs::remove_dir_all(&scratch).ok();
    }

    fn scratch(tag: &str) -> PathBuf {
        let path = std::env::temp_dir().join(format!(
            "mycoder-host-{tag}-{}-{}",
            std::process::id(),
            NEXT_TEST.fetch_add(1, Ordering::Relaxed)
        ));
        let _removed = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).unwrap();
        path
    }

    static NEXT_TEST: AtomicU64 = AtomicU64::new(1);

    #[test]
    fn local_atomic_write_detects_external_change() {
        let root = scratch("conflict");
        let path = root.join("file.txt");
        std::fs::write(&path, "one").unwrap();
        let first = read_file_local(&path).unwrap();
        std::fs::write(&path, "two").unwrap();
        let error =
            write_file_local(&path, b"mine", WriteCondition::Matches(first.revision)).unwrap_err();
        assert!(error.to_string().contains("Save conflict"));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "two");
        let _removed = std::fs::remove_dir_all(root);
    }

    #[test]
    fn local_atomic_write_recreates_externally_deleted_file() {
        // External deletion does not cause conflicts (there is no one to destroy it by overwriting) = Unsaved work can be rescued with ⌘S.
        let root = scratch("recreate");
        let path = root.join("file.txt");
        std::fs::write(&path, "one").unwrap();
        let first = read_file_local(&path).unwrap();
        std::fs::remove_file(&path).unwrap();

        let revision =
            write_file_local(&path, b"rescued", WriteCondition::Matches(first.revision)).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "rescued");
        // The continuation can be saved with the revised revision (return to normal editing loop).
        write_file_local(&path, b"rescued again", WriteCondition::Matches(revision)).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "rescued again");
        let _removed = std::fs::remove_dir_all(root);
    }
}

/// The Task environment file is not evaluated as a shell. The value `=` and spaces are passed to the child as is.
pub fn task_environment(host: &dyn Host, root: &Path) -> Result<HashMap<String, String>> {
    let path = root.join(".mycoder/task.env");
    if host.metadata(&path).is_err() {
        return Ok(HashMap::new());
    }
    let content = host.read_file(&path)?;
    let text = std::str::from_utf8(&content.bytes)?;
    let mut environment = HashMap::new();
    for (index, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let (key, value) = line
            .split_once('=')
            .with_context(|| format!("task.env:{}: KEY=VALUE required", index + 1))?;
        let valid = !key.is_empty()
            && key.chars().enumerate().all(|(index, c)| {
                c == '_' || c.is_ascii_alphabetic() || (index > 0 && c.is_ascii_digit())
            });
        anyhow::ensure!(
            valid,
            "task.env:{}: \u{7121}\u{52b9}\u{306a}\u{30ad}\u{30fc}",
            index + 1
        );
        environment.insert(key.to_string(), value.to_string());
    }
    Ok(environment)
}

#[cfg(test)]
mod task_environment_tests {
    use super::*;

    fn temp_root(name: &str) -> PathBuf {
        let root =
            std::env::temp_dir().join(format!("mycoder_task_env_{name}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join(".mycoder"))
            .expect("Unable to create temporary directory");
        root
    }

    #[test]
    fn task_env_is_key_value_lines_not_shell() {
        let root = temp_root("parse");
        std::fs::write(
            root.join(".mycoder/task.env"),
            "# comment\n\nCARGO_TARGET_DIR=/main/target\nURL=http://x?a=1=2\n",
        )
        .unwrap();
        let environment = task_environment(LocalHost::shared().as_ref(), &root).unwrap();
        assert_eq!(environment["CARGO_TARGET_DIR"], "/main/target");
        // Only the first '=' is the delimiter. The value '=' is passed to the child as is (it is not evaluated by the shell).
        assert_eq!(environment["URL"], "http://x?a=1=2");
        assert_eq!(environment.len(), 2);
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn missing_task_env_is_empty_and_bad_lines_are_errors() {
        let root = temp_root("missing");
        assert!(task_environment(LocalHost::shared().as_ref(), &root)
            .unwrap()
            .is_empty());
        std::fs::write(root.join(".mycoder/task.env"), "1BAD=x\n").unwrap();
        assert!(
            task_environment(LocalHost::shared().as_ref(), &root).is_err(),
            "\u{6570}\u{5b57}\u{59cb}\u{307e}\u{308a}\u{306e}\u{30ad}\u{30fc}\u{306f}\u{62d2}\u{5426}"
        );
        std::fs::write(root.join(".mycoder/task.env"), "NOEQUALS\n").unwrap();
        assert!(
            task_environment(LocalHost::shared().as_ref(), &root).is_err(),
            "KEY=VALUE \u{3067}\u{306a}\u{3044}\u{884c}\u{306f}\u{62d2}\u{5426}"
        );
        std::fs::remove_dir_all(&root).unwrap();
    }
}
