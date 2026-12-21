//! terminal_view — the integrated terminal (M8). A minimal implementation of `alacritty_terminal` on GPUI.
//!
//! The rationale for a standalone implementation is in `docs/research/git-terminal-lsp-design-notes.md`. Key design points:
//! - **The EventLoop owns the reader thread + vte parser** (do not write our own). PTY output → parse → `Term` update →
//!   `EventListener::send_event(Wakeup)`.
//! - **0% idle**: Wakeup only on output → pump (`cx.spawn`) → `sync` (snapshot + notify). **No timers**.
//! - Regular keys use `on_key_down`, IME uses `EntityInputHandler`. Keep pre-edit text and send only committed characters to the PTY.
//! - A mycoder-specific implementation using the public `alacritty_terminal` and GPUI APIs. Zed's terminal code is not copied in.
// Clippy baseline: too_many_arguments: view-construction helpers stay explicit rather than hiding arguments in a struct.
#![allow(clippy::too_many_arguments)]

mod appearance;
mod dock;
mod element;
mod keys;
mod mouse;
mod pty_guard;
mod search;
pub use appearance::{
    TerminalAppearance, TerminalColors, TerminalCursor, MAX_FONT_SIZE, MIN_FONT_SIZE,
};
pub use dock::{
    FloatTerminalDrag, PaneDividerDrag, QuickCommand, QuickCommands, TerminalDock,
    TerminalDockEvent, TerminalLaunch, TerminalShell, MAX_PANES,
};

/// Terminal actions, looked up from the keymap's `Terminal` context (at the end of `keymap_core`'s defaults).
/// ⌘ on mac, Ctrl+Shift on Windows / Linux (⌃ + a character is delivered to the shell).
pub mod actions {
    gpui::actions!(
        terminal,
        [
            /// Copy the selection to the clipboard.
            Copy,
            /// Paste from the clipboard (bracketed paste).
            Paste,
            /// Select everything, including scrollback.
            SelectAll,
            /// Clear the screen and scrollback (keep the current line = the prompt).
            Clear,
            /// Search within the terminal.
            Find,
            /// Open a new terminal tab in the dock (O24, C18).
            NewTab,
            /// Close the current terminal (closes the whole tab unless split; confirm if a foreground process is running, O24, C18).
            CloseTab,
            /// Split the current tab horizontally and open a new terminal (O24, C02).
            Split,
            /// Split the current tab vertically (a new terminal below; ⌘⇧\).
            SplitDown,
            /// Scroll one page up in scrollback (⇧PageUp; plain PageUp goes to the shell / TUI).
            ScrollPageUp,
            /// Scroll one page down in scrollback (⇧PageDown).
            ScrollPageDown,
            /// Increase this terminal's font size (⌘+; per terminal, session-only — ⌘0 resets).
            ZoomIn,
            /// Decrease this terminal's font size (⌘−).
            ZoomOut,
            /// Reset this terminal's font size to the setting (⌘0).
            ZoomReset,
        ]
    );
}

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use alacritty_terminal::event::{Event as AlacEvent, EventListener, Notify, WindowSize};
use alacritty_terminal::event_loop::{EventLoop, Msg, Notifier};
use alacritty_terminal::grid::{Dimensions, Scroll};
use alacritty_terminal::index::{Column, Line, Point as AlacPoint, Side};
use alacritty_terminal::selection::{Selection, SelectionRange, SelectionType};
use alacritty_terminal::sync::FairMutex;
use alacritty_terminal::term::cell::Flags;
use alacritty_terminal::term::search::Match;
use alacritty_terminal::term::{ClipboardType, Config, Osc52, Term, TermMode};
use alacritty_terminal::tty;
use alacritty_terminal::vte::ansi::{Color as AnsiColor, CursorShape, NamedColor, Rgb};

use futures::channel::mpsc::{unbounded, UnboundedSender};
use futures::StreamExt;

use gpui::{
    div, point, prelude::*, px, size, App, Bounds, ClipboardItem, Context, CursorStyle,
    EntityInputHandler, EventEmitter, ExternalPaths, FocusHandle, Focusable, Hsla, IntoElement,
    KeyDownEvent, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, Rgba,
    ScrollEvent, UTF16Selection, Window,
};
use std::ops::Range;
use theme_core::Theme;

/// Notifications from the terminal to the host (workspace).
pub enum TerminalEvent {
    /// A `path:line` link was clicked. The path is kept as printed (the host resolves relative paths against cwd).
    OpenPath { path: String, line: u32 },
    /// A URL was clicked (`http(s)://…`, or a scheme-less `localhost:3000` with `http://` prepended,
    /// or an OSC 8 hyperlink). How to open it is up to the host.
    OpenUrl(String),
    /// The app changed its title (OSC 0 / 2). Redraw the tab name.
    TitleChanged,
}

/// The destination of a link inside the terminal.
#[derive(Clone, PartialEq, Eq, Debug)]
enum TerminalLinkTarget {
    Path { path: String, line: u32 },
    Url(String),
}

/// One visible link (grid line, cell column range, and destination).
#[derive(Clone, PartialEq, Eq, Debug)]
struct TerminalLink {
    line: i32,
    columns: Range<usize>,
    target: TerminalLinkTarget,
}

impl TerminalLink {
    fn contains(&self, point: AlacPoint) -> bool {
        self.line == point.line.0 && self.columns.contains(&point.column.0)
    }
}

/// Which OSC 8 hyperlinks are openable (only http / https; other schemes do nothing when clicked).
fn is_openable_uri(uri: &str) -> bool {
    uri.starts_with("http://") || uri.starts_with("https://")
}

/// Extract links from visible cells. OSC 8 (hyperlinks explicitly set by the app) takes precedence; links detected from text
/// (URLs and `path:line`) are only used where they do not overlap an OSC 8 link.
fn detect_links(cells: &[RenderCell], hyperlinks: &[String]) -> Vec<TerminalLink> {
    let mut links: Vec<TerminalLink> = Vec::new();
    for cell in cells {
        if cell.flags.contains(Flags::WIDE_CHAR_SPACER) {
            continue;
        }
        let Some(uri) = cell
            .hyperlink
            .and_then(|index| hyperlinks.get(index as usize))
            .filter(|uri| is_openable_uri(uri))
        else {
            continue;
        };
        let column = cell.point.column.0;
        let width = if cell.flags.contains(Flags::WIDE_CHAR) {
            2
        } else {
            1
        };
        match links.last_mut() {
            Some(link)
                if link.line == cell.point.line.0
                    && link.columns.end == column
                    && link.target == TerminalLinkTarget::Url(uri.clone()) =>
            {
                link.columns.end = column + width;
            }
            _ => links.push(TerminalLink {
                line: cell.point.line.0,
                columns: column..column + width,
                target: TerminalLinkTarget::Url(uri.clone()),
            }),
        }
    }
    let explicit = links.len();

    let mut rows: std::collections::BTreeMap<i32, Vec<(usize, char)>> =
        std::collections::BTreeMap::new();
    for cell in cells {
        if cell.flags.contains(Flags::WIDE_CHAR_SPACER) {
            continue;
        }
        rows.entry(cell.point.line.0)
            .or_default()
            .push((cell.point.column.0, cell.character));
    }
    for (line, row) in rows {
        let text: String = row.iter().map(|(_, character)| *character).collect();
        // Detection uses `ui::links` (shared with the agent_panel transcript). Since terminals deal with cargo/grep
        // output, only paths **with a line number** become links (stricter because we do not check existence).
        let offsets: Vec<usize> = text.char_indices().map(|(offset, _)| offset).collect();
        for link in ui::links::find_links(&text) {
            let target = match link.target {
                ui::links::LinkTarget::Path {
                    path,
                    line: Some(line_number),
                    ..
                } => TerminalLinkTarget::Path {
                    path,
                    line: line_number,
                },
                ui::links::LinkTarget::Url(url) => TerminalLinkTarget::Url(url),
                ui::links::LinkTarget::Path { line: None, .. } => continue,
            };
            // Byte range → cell columns (go via char indices so wide characters do not shift columns).
            let Ok(first) = offsets.binary_search(&link.range.start) else {
                continue;
            };
            let last = match offsets.binary_search(&link.range.end) {
                Ok(index) => index,
                Err(index) => index,
            };
            let (Some((start_column, _)), Some((end_column, _))) =
                (row.get(first), row.get(last.saturating_sub(1)))
            else {
                continue;
            };
            let columns = *start_column..*end_column + 1;
            let overlaps_explicit = links[..explicit].iter().any(|explicit| {
                explicit.line == line
                    && explicit.columns.start < columns.end
                    && columns.start < explicit.columns.end
            });
            if !overlaps_explicit {
                links.push(TerminalLink {
                    line,
                    columns,
                    target,
                });
            }
        }
    }
    links
}

/// Grid dimensions (satisfying alacritty's [`Dimensions`]).
#[derive(Clone, Copy, PartialEq, Eq)]
struct TerminalSize {
    columns: usize,
    lines: usize,
}

impl Dimensions for TerminalSize {
    fn total_lines(&self) -> usize {
        self.lines
    }
    fn screen_lines(&self) -> usize {
        self.lines
    }
    fn columns(&self) -> usize {
        self.columns
    }
}

/// Development probe: `MYCODER_TERM_PROBE=1` prints PTY → pump → sync → render progress to stderr.
///
/// When "the terminal dock opens but is completely black", **where it is stuck** is invisible from outside
/// (this actually happened on Windows on 2026-08-23). `tests/pty_smoke.rs` covers the PTY itself, so
/// this is only for **the path beyond that**. Off by default = no effect on normal runs.
fn term_probe(stage: &str, detail: impl std::fmt::Display) {
    if std::env::var_os("MYCODER_TERM_PROBE").is_some() {
        eprintln!("[term-probe] {stage}: {detail}");
    }
}

/// Write OSC 52 data to the clipboard. A selection (primary) only exists on Linux.
fn store_clipboard(clipboard: ClipboardType, text: String, cx: &mut Context<TerminalView>) {
    let item = ClipboardItem::new_string(text);
    match clipboard {
        ClipboardType::Clipboard => cx.write_to_clipboard(item),
        #[cfg(any(target_os = "linux", target_os = "freebsd"))]
        ClipboardType::Selection => cx.write_to_primary(item),
        #[cfg(not(any(target_os = "linux", target_os = "freebsd")))]
        ClipboardType::Selection => term_probe("osc52", "discarded: no primary clipboard"),
    }
}

/// The title shown in a tab: first line only, control characters removed, truncated if too long.
fn sanitize_title(title: &str) -> String {
    const MAX_CHARACTERS: usize = 80;
    title
        .lines()
        .next()
        .unwrap_or_default()
        .chars()
        .filter(|character| !character.is_control())
        .take(MAX_CHARACTERS)
        .collect::<String>()
        .trim()
        .to_string()
}

/// Windows shells put **their exe's full path** in the window title (PowerShell 5.1:
/// `C:\WINDOWS\System32\WindowsPowerShell\v1.0\powershell.exe`; cmd: `C:\WINDOWS\system32\cmd.exe`).
/// Only the start of the path fits in a tab, so you cannot tell which terminal it is; a title that is just an exe path
/// is replaced by its name (`powershell` / `cmd`). Other titles are left as-is.
fn program_title(title: &str) -> String {
    // Truncate with `get` (so a title ending in a multibyte character is not cut mid-character).
    let is_exe_path = title.contains(['\\', '/'])
        && title
            .get(title.len().saturating_sub(4)..)
            .is_some_and(|extension| extension.eq_ignore_ascii_case(".exe"));
    if !is_exe_path {
        return title.to_string();
    }
    let name = title.rsplit(['\\', '/']).next().unwrap_or(title);
    name.get(..name.len().saturating_sub(4))
        .filter(|stem| !stem.is_empty())
        .unwrap_or(name)
        .to_string()
}

/// Terminal settings. Scrollback and cursor defaults come from Appearance settings (O25, default 10,000 lines, block cursor).
/// kitty keyboard is accepted; OSC 52 permits writing (copy) only (reading would hand clipboard contents
/// to the app, so it is denied by default).
fn terminal_config(appearance: &TerminalAppearance) -> Config {
    Config {
        scrolling_history: appearance.scrollback,
        default_cursor_style: appearance.cursor_style(),
        kitty_keyboard: true,
        osc52: Osc52::OnlyCopy,
        ..Config::default()
    }
}

/// A bridge that forwards events from alacritty's background thread (EventLoop) to the GPUI foreground.
#[derive(Clone)]
struct Listener(UnboundedSender<AlacEvent>);

impl EventListener for Listener {
    fn send_event(&self, event: AlacEvent) {
        // The receiver (TerminalView) has been dropped = channel closed = normal shutdown. This failure is harmless.
        let _ = self.0.unbounded_send(event);
    }
}

/// One cell extracted for drawing (all Copy; owned copies keep the lock short).
#[derive(Clone, Copy)]
struct RenderCell {
    point: AlacPoint,
    character: char,
    fg: AnsiColor,
    bg: AnsiColor,
    flags: Flags,
    /// Underline color (SGR 58). `None` means the text color.
    underline_color: Option<AnsiColor>,
    /// The OSC 8 hyperlink (an index into the URI list collected by `sync`).
    hyperlink: Option<u32>,
}

/// A display snapshot taken while holding the term lock (readable on the foreground without locking).
#[derive(Default)]
struct TerminalContent {
    cells: Vec<RenderCell>,
    cursor: Option<AlacPoint>,
    /// Cursor shape (DECSCUSR). `Hidden` is not drawn (the app hid it).
    cursor_shape: CursorShape,
    /// Visible links (OSC 8, URL, `path:line`), used for underline drawing and click detection.
    links: Vec<TerminalLink>,
    /// The mouse selection range (grid coordinates), used for highlight drawing and ⌘C copy.
    selection: Option<SelectionRange>,
    /// The scrollback display offset (0 = bottom). Cells keep grid coordinates, so
    /// when drawing we map them with `line + display_offset` to the display line.
    display_offset: usize,
    /// ⌘F search matches that are within the visible range.
    search_matches: Vec<Match>,
    /// The currently viewed search match.
    current_match: Option<Match>,
}

/// The grid geometry of a rendered frame (origin and cell size). Used to map a mouse position to a cell.
#[derive(Clone, Copy)]
struct GridFrame {
    origin: gpui::Point<Pixels>,
    cell_width: Pixels,
    line_height: Pixels,
}

/// A copy of the screen for the CLI (`mycoder terminal read`). Trailing whitespace is stripped.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TerminalScreen {
    /// Scrollback above the screen (oldest first).
    pub scrollback: Vec<String>,
    /// Lines visible on screen (top to bottom).
    pub visible: Vec<String>,
    /// The cursor position (screen row and column, 0-based).
    pub cursor_line: usize,
    pub cursor_column: usize,
    pub exited: bool,
}

/// Turn the term's grid into screen and scrollback text. `Line(0..)` starts at the top of the screen (regardless of the user's
/// scroll position); `Line(-n)` is scrollback. Padding cells after wide characters are skipped.
fn screen_of<T>(term: &Term<T>, scrollback: usize, exited: bool) -> TerminalScreen {
    let grid = term.grid();
    let columns = grid.columns();
    let row_text = |line: Line| {
        let row = &grid[line];
        let mut text = String::new();
        for column in 0..columns {
            let cell = &row[Column(column)];
            if cell
                .flags
                .intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER)
            {
                continue;
            }
            text.push(cell.c);
            if let Some(zerowidth) = cell.zerowidth() {
                text.extend(zerowidth.iter());
            }
        }
        text.trim_end().to_string()
    };
    let history = scrollback.min(grid.history_size());
    let cursor = grid.cursor.point;
    TerminalScreen {
        scrollback: (1..=history)
            .rev()
            .map(|offset| row_text(Line(-(offset as i32))))
            .collect(),
        visible: (0..grid.screen_lines())
            .map(|line| row_text(Line(line as i32)))
            .collect(),
        cursor_line: cursor.line.0.max(0) as usize,
        cursor_column: cursor.column.0,
        exited,
    }
}

/// The latest snapshot for drag selection (pointer position + that frame's grid geometry).
#[derive(Clone, Copy)]
struct DragFrame {
    position: gpui::Point<Pixels>,
    origin: gpui::Point<Pixels>,
    cell_width: Pixels,
    line_height: Pixels,
}

/// The integrated terminal (one entity serving as both model and view).
pub struct TerminalView {
    term: Arc<FairMutex<Term<Listener>>>,
    /// The input / resize sender for the PTY. `None` on creation failure (a dead terminal).
    notifier: Option<Notifier>,
    content: TerminalContent,
    size: TerminalSize,
    /// Terminal modes (APP_CURSOR, kitty keyboard flags, mouse reporting, etc.), refreshed on every sync.
    mode: TermMode,
    /// Cell size in pixels, passed to the PTY's WindowSize (updated with real measurements on each render).
    cell_pixels: (u16, u16),
    /// Pre-edit text returned to the OS as the composition range. Not sent to the PTY until committed.
    marked_text: String,
    marked_selection: Range<usize>,
    #[cfg(any(test, feature = "test-support"))]
    written_input: std::cell::RefCell<Vec<u8>>,
    /// In-terminal search (⌘F). `None` when closed.
    search: Option<search::TerminalSearch>,
    /// The project color (search field border and caret, same as the editor's ⌘F bar).
    accent: Hsla,
    /// When output last arrived from the PTY (used by `terminal wait` to decide that output has been idle for N seconds).
    last_output: std::time::Instant,
    /// Whether the left mouse button is held for drag selection (used to decide whether move extends the range).
    selecting: bool,
    /// The link under the pointer (an index into `content.links`). Drawn with a stronger underline and a pointer cursor.
    hovered_link: Option<usize>,
    /// Where the right-click menu is shown (window coordinates). `None` when closed.
    context_menu: Option<gpui::Point<Pixels>>,
    /// The cell where the left button was pressed (grid coordinates). If released on the same cell, it is a click = open the link.
    mouse_down_cell: Option<AlacPoint>,
    /// The button reported as pressed to the app (the same button is reported on release).
    reported_button: Option<mouse::ReportButton>,
    /// The last reported cell (display coordinates). Movement within the same cell is not reported.
    last_reported_cell: Option<(usize, usize)>,
    /// The grid geometry of the latest rendered frame (used to map a wheel position to a cell).
    grid_frame: Option<GridFrame>,
    /// The last focus state reported to the app (FOCUS_IN_OUT; never send the same state twice).
    reported_focus: Option<bool>,
    /// Subscriptions to focus and window-active changes (installed on the first render).
    focus_subscriptions: Vec<gpui::Subscription>,
    /// Appearance settings (O25: font size, font, scrollback, cursor). Reloaded when the global changes.
    appearance: TerminalAppearance,
    /// Per-terminal font zoom (⌘+ / ⌘− / ⌘0). Multiplies the appearance's font size; session-only.
    font_scale: f32,
    /// Background opacity (1.0 = opaque). The floating terminal lowers it on its terminals
    /// (transparency setting, O25).
    background_alpha: f32,
    _appearance_observer: gpui::Subscription,
    /// The latest pointer position and frame geometry during drag selection, used by the auto-scroll tick to redraw the selection when
    /// dragged outside the view (cleared on pointer up).
    drag_frame: Option<DragFrame>,
    /// Whether the auto-scroll tick loop is running (prevents duplicate spawns).
    drag_autoscroll_running: bool,
    /// Carried-over sub-line wheel fraction (folds trackpad pixel deltas into whole lines).
    scroll_remainder: f32,
    exited: bool,
    /// The title set by the app (OSC 0 / 2).
    title: Option<String>,
    /// A user-given name (double-click the tab, O24). If set, it takes precedence over the app's title.
    custom_title: Option<String>,
    /// A bell rang (on the next render, notify if the window is in the background).
    bell_pending: bool,
    /// The working directory the shell started in (for cwd inheritance when opening new tabs).
    cwd: Option<PathBuf>,
    /// A way to check whether a process other than the shell is running in the foreground (confirm before closing, O4).
    #[cfg(unix)]
    foreground: Option<ForegroundProbe>,
    /// State inferred from the shell's markers (OSC 133 / 633, O25, C20). Written by the PTY reader thread.
    shell_activity: Arc<pty_guard::ShellActivity>,
    theme: Theme,
    focus_handle: FocusHandle,
    // The pump task (woken by PTY output). Stopped on drop. The IO thread itself is detached after spawn and
    // wound down by `Msg::Shutdown` in Drop.
    _pump: Option<gpui::Task<()>>,
}

/// Check whether a process other than the shell (`npm run dev`, `vim`, `claude`, etc.) is running in the terminal's foreground.
///
/// The PTY itself is handed to the EventLoop's thread, so immediately after creation we **duplicate the master fd**
/// and keep it locally (we only call `tcgetpgrp` to read the foreground process group; no I/O).
/// At startup the shell calls `setsid` and becomes the leader of its own process group (alacritty's startup sequence), so
/// if the foreground group differs from the shell's pid, a job is running in the foreground.
#[cfg(unix)]
struct ForegroundProbe {
    master: std::fs::File,
    shell_pid: libc::pid_t,
}

#[cfg(unix)]
impl ForegroundProbe {
    fn new(pty: &tty::Pty) -> Option<Self> {
        let shell_pid = libc::pid_t::try_from(pty.child().id()).ok()?;
        match pty.file().try_clone() {
            Ok(master) => Some(Self { master, shell_pid }),
            Err(error) => {
                eprintln!(
                    "terminal: cannot create the foreground-process probe (skipping the close confirmation): {error}"
                );
                None
            }
        }
    }

    fn has_foreground_job(&self) -> bool {
        use std::os::fd::AsRawFd as _;
        // SAFETY: `master` is the fd of a live File. `tcgetpgrp` only reads the terminal's foreground group.
        let group = unsafe { libc::tcgetpgrp(self.master.as_raw_fd()) };
        foreground_is_busy(group, self.shell_pid)
    }
}

/// Whether the PTY's child is `ssh` (a remote terminal, `ssh -tt …`). Only ssh itself is in the foreground group, so
/// whether a command is running can only be determined from the remote shell's markers (OSC 133).
fn is_ssh_program(program: &str) -> bool {
    let name = program.rsplit(['/', '\\']).next().unwrap_or(program);
    let name = name
        .strip_suffix(".exe")
        .or_else(|| name.strip_suffix(".EXE"))
        .unwrap_or(name);
    name == "ssh"
}

/// Whether to confirm before closing (pure function): for terminals where the foreground group can be checked (`probe` is `Some`), that alone
/// decides it. OSC 133 markers can also come from nested programs (a shell on an ssh host, a `cat`-ed transcript) and
/// can remain at C after the local shell returns to the foreground, so they are not used for local shells. Terminals that cannot be checked use markers.
fn foreground_busy(probe: Option<bool>, marks_running: bool) -> bool {
    probe.unwrap_or(marks_running)
}

/// If the foreground process group `group` is other than the shell (`shell_pid`), "something is running in the foreground".
/// Unreadable (negative), 0, or the shell itself means "not busy" = no confirmation.
#[cfg(unix)]
fn foreground_is_busy(group: libc::pid_t, shell_pid: libc::pid_t) -> bool {
    group > 0 && group != shell_pid
}

impl TerminalView {
    /// Start a shell in `cwd`. On creation failure, return a "dead terminal" rather than crashing.
    pub fn new(cwd: Option<PathBuf>, theme: Theme, cx: &mut Context<Self>) -> Self {
        Self::new_with_shell(cwd, None, theme, cx)
    }

    /// Start a local PTY with an explicit shell command.
    pub fn new_with_shell(
        cwd: Option<PathBuf>,
        shell: Option<(String, Vec<String>)>,
        theme: Theme,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::create(cwd, shell, theme, cx)
    }

    fn create(
        cwd: Option<PathBuf>,
        shell: Option<(String, Vec<String>)>,
        theme: Theme,
        cx: &mut Context<Self>,
    ) -> Self {
        let (events_tx, events_rx) = unbounded::<AlacEvent>();
        let listener = Listener(events_tx);
        let size = TerminalSize {
            columns: 80,
            lines: 24,
        };
        let appearance = TerminalAppearance::current(cx);
        let term = Arc::new(FairMutex::new(Term::new(
            terminal_config(&appearance),
            &size,
            listener.clone(),
        )));
        let font_scale = 1.0;

        let window_size = WindowSize {
            num_lines: size.lines as u16,
            num_cols: size.columns as u16,
            cell_width: 8,
            cell_height: 16,
        };
        let shell_activity = Arc::new(pty_guard::ShellActivity::default());
        #[cfg(unix)]
        let mut foreground = None;
        let started = {
            let mut env = HashMap::new();
            // Pass the Task environment (`.mycoder/task.env`) to the shell on this machine. This also applies when choosing a shell (Settings, the "▾" menu,
            // or PowerShell by name on Windows), except when the chosen shell is `ssh …`.
            let over_ssh = shell
                .as_ref()
                .is_some_and(|(program, _)| is_ssh_program(program));
            if !over_ssh {
                if let Some(root) = &cwd {
                    match host::task_environment(host::LocalHost::shared().as_ref(), root) {
                        Ok(task_env) => env.extend(task_env),
                        Err(error) => eprintln!("terminal task.env: {error:#}"),
                    }
                }
            }
            env.insert("TERM".to_string(), "xterm-256color".to_string());
            env.insert("COLORTERM".to_string(), "truecolor".to_string());
            #[allow(unused_mut)]
            let mut options = tty::Options {
                shell: shell.map(|(program, args)| tty::Shell::new(program, args)),
                working_directory: cwd.clone(),
                drain_on_exit: true,
                env,
            };
            match tty::new(&options, window_size, 0) {
                Ok(pty) => {
                    // The PTY goes to the EventLoop below; keep only the foreground-group probe locally first.
                    #[cfg(unix)]
                    {
                        foreground = if over_ssh {
                            None
                        } else {
                            ForegroundProbe::new(&pty)
                        };
                    }
                    // Prevent the PTY thread from dying from a kitty-keyboard stack overflow (`pty_guard`).
                    Self::spawn_event_loop(
                        term.clone(),
                        listener,
                        pty,
                        shell_activity.clone(),
                        events_rx,
                        cx,
                    )
                }
                Err(error) => {
                    eprintln!("terminal: PTY creation failed: {error}");
                    None
                }
            }
        };
        let (notifier, pump) = started.unzip();

        let exited = notifier.is_none();
        Self {
            term,
            notifier,
            content: TerminalContent::default(),
            size,
            mode: TermMode::default(),
            cell_pixels: (8, 16),
            marked_text: String::new(),
            marked_selection: 0..0,
            #[cfg(any(test, feature = "test-support"))]
            written_input: std::cell::RefCell::new(Vec::new()),
            search: None,
            accent: theme.fg2,
            last_output: std::time::Instant::now(),
            selecting: false,
            hovered_link: None,
            context_menu: None,
            mouse_down_cell: None,
            reported_button: None,
            last_reported_cell: None,
            grid_frame: None,
            reported_focus: None,
            focus_subscriptions: Vec::new(),
            appearance,
            _appearance_observer: cx.observe_global::<TerminalAppearance>(Self::apply_appearance),
            drag_frame: None,
            drag_autoscroll_running: false,
            scroll_remainder: 0.0,
            exited,
            title: None,
            custom_title: None,
            bell_pending: false,
            cwd,
            font_scale,
            background_alpha: 1.0,
            #[cfg(unix)]
            foreground,
            shell_activity,
            theme,
            focus_handle: cx.focus_handle(),
            _pump: pump,
        }
    }

    /// Put a PTY (local or a remote relay) onto alacritty's EventLoop and set up a pump that wakes the foreground
    /// on output. Returns the input sender and pump (`None` if either fails = dead terminal).
    fn spawn_event_loop<P>(
        term: Arc<FairMutex<Term<Listener>>>,
        listener: Listener,
        pty: P,
        shell_activity: Arc<pty_guard::ShellActivity>,
        mut events_rx: futures::channel::mpsc::UnboundedReceiver<AlacEvent>,
        cx: &mut Context<Self>,
    ) -> Option<(Notifier, gpui::Task<()>)>
    where
        P: alacritty_terminal::tty::EventedPty
            + alacritty_terminal::event::OnResize
            + Send
            + 'static,
    {
        // Prevent the PTY thread from dying from a kitty-keyboard stack overflow (`pty_guard`).
        let event_loop = match EventLoop::new(
            term,
            listener,
            pty_guard::GuardedPty::new(pty, shell_activity),
            true,
            false,
        ) {
            Ok(event_loop) => event_loop,
            Err(error) => {
                eprintln!("terminal: EventLoop creation failed: {error}");
                return None;
            }
        };
        let notifier = Notifier(event_loop.channel());
        // Start the IO thread and detach it (no JoinHandle kept; wound down by Shutdown in Drop).
        event_loop.spawn();
        term_probe("pty", "startup");
        // pump: woken only by PTY output (e.g. Wakeup) = 0% idle.
        let pump = cx.spawn(async move |view, cx| {
            let mut received = 0_usize;
            while let Some(event) = events_rx.next().await {
                received += 1;
                term_probe("pump", format_args!("event {received}: {event:?}"));
                let closed = view
                    .update(cx, |view, cx| view.on_alac_event(event, cx))
                    .is_err();
                if closed {
                    break;
                }
            }
            term_probe("pump", format_args!("finished ({received} events total)"));
        });
        Some((notifier, pump))
    }

    /// A terminal that starts no PTY thread, for deterministic verification of the dock's lifecycle.
    ///
    /// `gpui::test`'s scheduler forbids Wakeups from external threads, so this is exposed only
    /// under the test-support feature. It is not part of the production creation path.
    #[cfg(any(test, feature = "test-support"))]
    #[doc(hidden)]
    pub fn new_test(theme: Theme, cx: &mut Context<Self>) -> Self {
        let (events_tx, _events_rx) = unbounded::<AlacEvent>();
        let listener = Listener(events_tx);
        let size = TerminalSize {
            columns: 80,
            lines: 24,
        };
        let appearance = TerminalAppearance::current(cx);
        let term = Arc::new(FairMutex::new(Term::new(
            terminal_config(&appearance),
            &size,
            listener,
        )));
        Self {
            term,
            notifier: None,
            content: TerminalContent::default(),
            size,
            mode: TermMode::default(),
            cell_pixels: (8, 16),
            marked_text: String::new(),
            marked_selection: 0..0,
            #[cfg(any(test, feature = "test-support"))]
            written_input: std::cell::RefCell::new(Vec::new()),
            search: None,
            accent: theme.fg2,
            last_output: std::time::Instant::now(),
            selecting: false,
            hovered_link: None,
            context_menu: None,
            mouse_down_cell: None,
            reported_button: None,
            last_reported_cell: None,
            grid_frame: None,
            reported_focus: None,
            focus_subscriptions: Vec::new(),
            appearance,
            _appearance_observer: cx.observe_global::<TerminalAppearance>(Self::apply_appearance),
            drag_frame: None,
            drag_autoscroll_running: false,
            scroll_remainder: 0.0,
            exited: false,
            title: None,
            custom_title: None,
            bell_pending: false,
            cwd: None,
            font_scale: 1.0,
            background_alpha: 1.0,
            #[cfg(unix)]
            foreground: None,
            shell_activity: Arc::default(),
            theme,
            focus_handle: cx.focus_handle(),
            _pump: None,
        }
    }

    pub fn focus_handle(&self) -> FocusHandle {
        self.focus_handle.clone()
    }

    /// Whether a process other than the shell is running in the foreground (used for the close confirmation, O4).
    ///
    /// The local shell (unix) is decided by the foreground process group ([`foreground_busy`]). Terminals where the foreground cannot be checked
    /// (Windows ConPTY, SSH remotes whose local child is `ssh -tt` so the foreground is always ssh itself) use the shell's markers instead:
    /// if markers (OSC 133 / 633, O25) are emitted, the terminal is busy while a command runs (after C, before D).
    /// With no markers either, return `false` = no confirmation. Finished or failed-to-create terminals also return `false`.
    pub fn has_foreground_process(&self) -> bool {
        if self.exited {
            return false;
        }
        #[cfg(unix)]
        let probe = self
            .foreground
            .as_ref()
            .map(ForegroundProbe::has_foreground_job);
        #[cfg(not(unix))]
        let probe = None;
        foreground_busy(probe, self.shell_activity.running())
    }

    /// Whether the shell emits markers (OSC 133 / 633), i.e. seen at least once (O25).
    pub fn shell_integration(&self) -> bool {
        self.shell_activity.seen()
    }

    /// The exit code of the most recently finished command (if attached to the shell's D marker, O25).
    pub fn last_exit_status(&self) -> Option<i32> {
        self.shell_activity.last_exit()
    }

    /// Theme switch (linked to the theme selector).
    pub fn set_theme(&mut self, theme: Theme, cx: &mut Context<Self>) {
        if let Some(search) = &self.search {
            search
                .input
                .update(cx, |input, cx| input.set_theme(theme.clone(), cx));
        }
        self.theme = theme;
        cx.notify();
    }

    /// The working directory the shell started in (cwd inheritance for new tabs / splits).
    pub fn cwd(&self) -> Option<PathBuf> {
        self.cwd.clone()
    }

    /// The appearance in effect for this terminal: the global settings with this terminal's zoom
    /// applied to the font size (clamped to the same range as the setting, rounded to 0.5pt so
    /// line heights stay crisp).
    pub fn effective_appearance(&self) -> TerminalAppearance {
        let mut appearance = self.appearance.clone();
        let scaled = appearance.font_size * self.font_scale;
        appearance.font_size = ((scaled.clamp(MIN_FONT_SIZE, MAX_FONT_SIZE) * 2.0).round()) / 2.0;
        appearance
    }

    /// ⌘+ / ⌘−: multiply the zoom by `factor`, clamped so the effective size stays in range.
    fn zoom(&mut self, factor: f32, cx: &mut Context<Self>) {
        let next = (self.font_scale * factor).clamp(0.5, 3.0);
        if next == self.font_scale {
            return;
        }
        self.font_scale = next;
        cx.notify();
    }

    /// ⌘0: back to the size from the settings.
    fn zoom_reset(&mut self, cx: &mut Context<Self>) {
        if self.font_scale == 1.0 {
            return;
        }
        self.font_scale = 1.0;
        cx.notify();
    }

    /// The project color (search field border and caret).
    pub fn set_accent(&mut self, accent: Hsla, cx: &mut Context<Self>) {
        if let Some(search) = &self.search {
            search
                .input
                .update(cx, |input, cx| input.set_accent(accent, cx));
        }
        self.accent = accent;
        cx.notify();
    }

    /// Appearance settings changed (O25): font size and font take effect on the next render (grid dimensions are re-measured in
    /// prepaint and propagated to the PTY). Scrollback and cursor defaults are reloaded into the term (when reducing the history,
    /// older lines are discarded first).
    fn apply_appearance(&mut self, cx: &mut Context<Self>) {
        let next = TerminalAppearance::current(cx);
        if next == self.appearance {
            return;
        }
        if next.scrollback != self.appearance.scrollback || next.cursor != self.appearance.cursor {
            self.term.lock().set_options(terminal_config(&next));
        }
        self.appearance = next;
        cx.notify();
    }

    /// The current appearance (for tests).
    #[cfg(any(test, feature = "test-support"))]
    #[doc(hidden)]
    pub fn debug_appearance(&self) -> &TerminalAppearance {
        &self.appearance
    }

    /// For tests: the grid geometry from the last layout (origin x/y, cell width/height in px).
    /// `None` before the first draw — lets a test assert the grid element actually got laid out.
    #[cfg(any(test, feature = "test-support"))]
    #[doc(hidden)]
    pub fn debug_grid_frame(&self) -> Option<(f32, f32, f32, f32)> {
        self.grid_frame.map(|frame| {
            (
                f32::from(frame.origin.x),
                f32::from(frame.origin.y),
                f32::from(frame.cell_width),
                f32::from(frame.line_height),
            )
        })
    }

    /// For tests: the grid size from the last layout (columns, rows). A collapsed container shows
    /// up as 1 row even though cells exist, so tests assert on this, not just on a frame being set.
    #[cfg(any(test, feature = "test-support"))]
    #[doc(hidden)]
    pub fn debug_grid_size(&self) -> (usize, usize) {
        (self.size.columns, self.size.lines)
    }

    /// Whether the in-terminal search bar is open.
    pub fn search_open(&self) -> bool {
        self.search.is_some()
    }

    /// For tests: bytes written to the PTY (recorded even on terminals that start no PTY).
    #[cfg(any(test, feature = "test-support"))]
    #[doc(hidden)]
    pub fn debug_written_input(&self) -> Vec<u8> {
        self.written_input.borrow().clone()
    }

    /// Development (offscreen verification, `MYCODER_TERMINAL_PROBE`): one command for the terminal.
    /// `type:<text>` = type the text and press ⏎ / `select:<row>,<col>-<row>,<col>` = select by display coordinates /
    /// `find:<word>` = open ⌘F and enter the word / `find-toggle:case|regex` = press Aa / `.*` in the ⌘F bar /
    /// `find-mark:<text>` = mark `<text>` as composing in the search field (unconfirmed IME) / `find-confirm:<text>` = commit the composition as
    /// `<text>` / `key:<key>` = press one key (e.g. `shift-enter`) / `menu:<x>,<y>` = show a right-click
    /// menu.
    #[cfg(debug_assertions)]
    #[doc(hidden)]
    pub fn debug_probe(
        &mut self,
        name: &str,
        argument: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match name {
            "type" => {
                let mut bytes = argument.as_bytes().to_vec();
                bytes.push(b'\r');
                self.write_bytes(bytes);
            }
            "select" => {
                let parse = |point: &str| {
                    let (row, column) = point.split_once(',')?;
                    Some((
                        row.trim().parse::<i32>().ok()?,
                        column.trim().parse::<usize>().ok()?,
                    ))
                };
                let Some(((start_row, start_column), (end_row, end_column))) = argument
                    .split_once('-')
                    .and_then(|(start, end)| Some((parse(start)?, parse(end)?)))
                else {
                    eprintln!("TERMINAL_PROBE: invalid select format: {argument:?}");
                    return;
                };
                let mut term = self.term.lock();
                let offset = term.grid().display_offset() as i32;
                let start = AlacPoint::new(Line(start_row - offset), Column(start_column));
                let end = AlacPoint::new(Line(end_row - offset), Column(end_column));
                let mut selection = Selection::new(SelectionType::Simple, start, Side::Left);
                selection.update(end, Side::Right);
                term.selection = Some(selection);
                drop(term);
                self.sync(cx);
            }
            "find" => {
                self.find(&actions::Find, window, cx);
                if let Some(search) = self.search.as_mut() {
                    search
                        .input
                        .update(cx, |input, cx| input.set_plain_text(argument, cx));
                    search.query = argument.to_string();
                }
                self.refresh_search(true, cx);
            }
            "find-mark" | "find-confirm" => {
                let Some(search) = self.search.as_ref() else {
                    eprintln!("TERMINAL_PROBE: open the search bar with find before {name}");
                    return;
                };
                search.input.update(cx, |input, cx| {
                    if name == "find-mark" {
                        input.replace_and_mark_text_in_range(None, argument, None, window, cx);
                    } else {
                        input.replace_text_in_range(None, argument, window, cx);
                    }
                });
            }
            "find-toggle" => {
                let Some(search) = self.search.as_mut() else {
                    eprintln!("TERMINAL_PROBE: open the search bar with find before find-toggle");
                    return;
                };
                match argument {
                    "case" => search.case_sensitive = !search.case_sensitive,
                    "regex" => search.is_regex = !search.is_regex,
                    other => {
                        eprintln!("TERMINAL_PROBE: unknown find-toggle target: {other:?}");
                        return;
                    }
                }
                self.refresh_search(true, cx);
            }
            // Press one key (e.g. `shift-enter`, going through the same encoding as a real keystroke).
            "key" => match gpui::Keystroke::parse_with_os(argument, gpui::OperatingSystem::Linux) {
                Ok(keystroke) => {
                    if let Some(bytes) = keys::keystroke_to_bytes(&keystroke, self.mode, false) {
                        self.write_bytes(bytes);
                    }
                }
                Err(error) => eprintln!("TERMINAL_PROBE: invalid key: {error}"),
            },
            // Show the right-click menu at window coordinates (x, y).
            "menu" => {
                let Some((x, y)) = argument.split_once(',').and_then(|(x, y)| {
                    Some((x.trim().parse::<f32>().ok()?, y.trim().parse::<f32>().ok()?))
                }) else {
                    eprintln!("TERMINAL_PROBE: invalid menu format: {argument:?}");
                    return;
                };
                self.context_menu = Some(point(px(x), px(y)));
                cx.notify();
            }
            other => eprintln!("TERMINAL_PROBE: unknown command {other}"),
        }
    }

    /// Handle an alacritty event (from the foreground / pump). Wakeup triggers a new snapshot.
    fn on_alac_event(&mut self, event: AlacEvent, cx: &mut Context<Self>) {
        match event {
            AlacEvent::Wakeup => {
                self.last_output = std::time::Instant::now();
                self.sync(cx);
                // While searching, recount the matches added by the new output (throttled).
                self.schedule_search_refresh(cx);
            }
            AlacEvent::Exit => {
                self.exited = true;
                cx.notify();
            }
            // The app requests a write-back to the PTY (e.g. a terminal query response).
            AlacEvent::PtyWrite(text) => self.write_bytes(text.into_bytes()),
            // OSC 52 write (`tmux` / `nvim` / an app on an SSH host copying).
            AlacEvent::ClipboardStore(clipboard, text) => store_clipboard(clipboard, text, cx),
            // OSC 52 reads would hand clipboard contents to the app, so do not answer them
            // (`Config.osc52 = OnlyCopy`, so alacritty normally does not emit them either).
            AlacEvent::ClipboardLoad(..) => term_probe("osc52", "rejected a read request"),
            AlacEvent::Title(title) => self.set_title(Some(title), cx),
            AlacEvent::ResetTitle => self.set_title(None, cx),
            // Bell: notify only when the window is in the background (the window is asked during render).
            AlacEvent::Bell => {
                self.bell_pending = true;
                cx.notify();
            }
            // OSC 4 / 10 / 11 / 12 color queries (a TUI inspects the background brightness to pick colors).
            AlacEvent::ColorRequest(index, format) => {
                let rgb = self.color_for_request(index);
                self.write_bytes(format(rgb).into_bytes());
            }
            // A `CSI 14 t` query (character cell size in px).
            AlacEvent::TextAreaSizeRequest(format) => {
                let size = self.window_size();
                self.write_bytes(format(size).into_bytes());
            }
            AlacEvent::MouseCursorDirty
            | AlacEvent::CursorBlinkingChange
            | AlacEvent::ChildExit(_) => {}
        }
    }

    /// The title set by the app (OSC 0 / 2). `None` if absent (the tab falls back to "Terminal N").
    pub fn title(&self) -> Option<&str> {
        self.title.as_deref()
    }

    /// The user-given name (`None` if absent).
    pub fn custom_title(&self) -> Option<&str> {
        self.custom_title.as_deref()
    }

    /// The name shown in the tab: user-given name first, then the app's title (OSC 0 / 2).
    pub fn display_title(&self) -> Option<&str> {
        self.custom_title.as_deref().or(self.title.as_deref())
    }

    /// Set the user-given name (empty or whitespace-only = clear it and return to the app's title, O24).
    pub fn set_custom_title(&mut self, title: Option<String>, cx: &mut Context<Self>) {
        let title = title
            .map(|title| sanitize_title(&title))
            .filter(|title| !title.is_empty());
        if self.custom_title != title {
            self.custom_title = title;
            cx.emit(TerminalEvent::TitleChanged);
            cx.notify();
        }
    }

    fn set_title(&mut self, title: Option<String>, cx: &mut Context<Self>) {
        let title = title
            .map(|title| program_title(&sanitize_title(&title)))
            .filter(|title| !title.is_empty());
        if self.title != title {
            self.title = title;
            cx.emit(TerminalEvent::TitleChanged);
            cx.notify();
        }
    }

    /// The answer to a color query. Use the app's OSC-overridden color if any, otherwise the same color used for drawing,
    /// (0–255 = palette, 256 = text, 257 = background, 258 = cursor).
    fn color_for_request(&self, index: usize) -> Rgb {
        let overridden = (index < alacritty_terminal::term::color::COUNT)
            .then(|| self.term.lock().colors()[index])
            .flatten();
        if let Some(rgb) = overridden {
            return rgb;
        }
        let colors = &self.appearance.colors;
        let color = match index {
            0..=255 => indexed_to_hsla(index as u8, colors),
            257 => background_hsla(&self.theme, colors),
            258 => self.theme.fg1,
            _ => foreground_hsla(&self.theme, colors),
        };
        let rgba = Rgba::from(color);
        let channel = |value: f32| (value.clamp(0., 1.) * 255.).round() as u8;
        Rgb {
            r: channel(rgba.r),
            g: channel(rgba.g),
            b: channel(rgba.b),
        }
    }

    /// Lock the term, take a fresh display snapshot, and request a redraw.
    fn sync(&mut self, cx: &mut Context<Self>) {
        let term = self.term.lock();
        let content = term.renderable_content();
        let display_offset = content.display_offset;
        let cursor_shape = content.cursor.shape;
        let mut hyperlinks: Vec<String> = Vec::new();
        let cells: Vec<RenderCell> = content
            .display_iter
            .map(|indexed| {
                // Deduplicate URIs and refer to them by index (also used to decide link boundaries).
                let hyperlink = indexed.cell.hyperlink().map(|link| {
                    let uri = link.uri();
                    match hyperlinks.iter().rposition(|known| known == uri) {
                        Some(index) => index as u32,
                        None => {
                            hyperlinks.push(uri.to_string());
                            (hyperlinks.len() - 1) as u32
                        }
                    }
                });
                RenderCell {
                    point: indexed.point,
                    character: indexed.cell.c,
                    fg: indexed.cell.fg,
                    bg: indexed.cell.bg,
                    flags: indexed.cell.flags,
                    underline_color: indexed.cell.underline_color(),
                    hyperlink,
                }
            })
            .collect();
        let cursor = Some(content.cursor.point);
        self.mode = *term.mode();
        // Include the selection in the snapshot (so highlights can be drawn on the foreground without locking).
        let selection = term
            .selection
            .as_ref()
            .and_then(|selection| selection.to_range(&term));
        // Re-find search matches only in the visible range (so scrolling output does not shift highlights).
        let (search_matches, current_match) = match self.search.as_mut() {
            Some(search) => (
                search
                    .regex
                    .as_mut()
                    .map(|regex| search::find_visible(&term, regex))
                    .unwrap_or_default(),
                search
                    .current
                    .and_then(|index| search.matches.get(index).cloned()),
            ),
            None => (Vec::new(), None),
        };
        drop(term);
        let links = detect_links(&cells, &hyperlinks);
        // If the link order changes on a redraw, discard the hovered index (it is re-picked on the next move).
        if links != self.content.links {
            self.hovered_link = None;
        }
        self.content = TerminalContent {
            cells,
            cursor,
            cursor_shape,
            links,
            selection,
            display_offset,
            search_matches,
            current_match,
        };
        term_probe(
            "sync",
            format_args!(
                "{} cells ({} non-blank)",
                self.content.cells.len(),
                self.content
                    .cells
                    .iter()
                    .filter(|cell| !cell.character.is_whitespace())
                    .count()
            ),
        );
        cx.notify();
    }

    /// Send input bytes to the PTY.
    fn write_bytes(&self, bytes: Vec<u8>) {
        #[cfg(any(test, feature = "test-support"))]
        self.written_input.borrow_mut().extend_from_slice(&bytes);
        if let Some(notifier) = &self.notifier {
            notifier.notify(bytes);
        }
    }

    /// Send text from outside (⌘I command generation, M12-8) to the PTY as typed input.
    /// Drop newlines = **do not execute** (leave execution to the user's Enter).
    pub fn insert_text(&self, text: &str) {
        let sanitized: String = text.chars().filter(|c| *c != '\n' && *c != '\r').collect();
        if !sanitized.is_empty() {
            self.write_bytes(sanitized.into_bytes());
        }
    }

    /// Send input from the CLI (`mycoder terminal send`) straight to the PTY. Unlike `insert_text`, newlines are also sent
    /// (`\n` is converted to the terminal's Enter, `\r`). Permission is decided by the caller (GUI settings).
    pub fn send_input(&self, text: &str) {
        let bytes = text.replace("\r\n", "\r").replace('\n', "\r").into_bytes();
        if !bytes.is_empty() {
            self.write_bytes(bytes);
        }
    }

    /// Time since output last arrived (for the CLI's `terminal wait`).
    pub fn output_idle(&self) -> std::time::Duration {
        self.last_output.elapsed()
    }

    /// Whether the shell has exited (includes terminals that could not create a PTY).
    pub fn has_exited(&self) -> bool {
        self.exited
    }

    /// Read the visible lines and the scrollback above them (up to `scrollback` lines) as text
    /// (for the CLI's `terminal read`). Even if the user has scrolled back, we read the current screen.
    pub fn read_screen(&self, scrollback: usize) -> TerminalScreen {
        screen_of(&self.term.lock(), scrollback, self.exited)
    }

    /// In tests, feed bytes in place of PTY output (they pass through vte, so they reach the screen like real output).
    #[cfg(any(test, feature = "test-support"))]
    #[doc(hidden)]
    pub fn feed_output_for_test(&mut self, bytes: &[u8]) {
        let mut parser = alacritty_terminal::vte::ansi::Processor::<
            alacritty_terminal::vte::ansi::StdSyncHandler,
        >::new();
        parser.advance(&mut *self.term.lock(), bytes);
        self.last_output = std::time::Instant::now();
    }

    /// For tests: read the input sent to this terminal.
    #[cfg(any(test, feature = "test-support"))]
    #[doc(hidden)]
    pub fn written_input_for_test(&self) -> Vec<u8> {
        self.written_input.borrow().clone()
    }

    /// Resize the term and PTY when the grid size (and cell size) changes (called from prepaint).
    fn resize(&mut self, columns: usize, lines: usize, cell_width: Pixels, line_height: Pixels) {
        let new_size = TerminalSize {
            columns: columns.max(2),
            lines: lines.max(1),
        };
        // Cell size in px passed to the PTY (used for `CSI 14 t` responses and apps that draw images).
        let cell_pixels = (
            f32::from(cell_width).round().max(1.0) as u16,
            f32::from(line_height).round().max(1.0) as u16,
        );
        if new_size == self.size && cell_pixels == self.cell_pixels {
            return;
        }
        let size_changed = new_size != self.size;
        self.size = new_size;
        self.cell_pixels = cell_pixels;
        if size_changed {
            self.term.lock().resize(new_size);
        }
        if let Some(notifier) = &self.notifier {
            let window_size = self.window_size();
            if let Err(error) = notifier.0.send(Msg::Resize(window_size)) {
                eprintln!("terminal: failed to send resize: {error}");
            }
        }
    }

    /// The size reported to the PTY (grid dimensions + cell size in px).
    fn window_size(&self) -> WindowSize {
        WindowSize {
            num_lines: self.size.lines as u16,
            num_cols: self.size.columns as u16,
            cell_width: self.cell_pixels.0,
            cell_height: self.cell_pixels.1,
        }
    }

    fn on_key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        // Keys while the child (the ⌘F bar's input) has focus belong to that field: do not forward them to the PTY and do not stop them
        // (stopping them would prevent typed characters from reaching the field's IME path).
        if !self.focus_handle.is_focused(window) {
            return;
        }
        // Composition-candidate keys belong to the IME; even unhandled keys must not leak to the PTY.
        if !self.marked_text.is_empty() {
            cx.stop_propagation();
            return;
        }
        // Close the right-click menu on any key press (Esc only closes it and is not sent to the terminal).
        if self.context_menu.take().is_some() {
            cx.notify();
            if event.keystroke.key == "escape" {
                cx.stop_propagation();
                return;
            }
        }
        // ⌘C / ⌘V / ⌘A / ⌘K / ⌘F are handled first by the keymap's `Terminal` context (actions).
        if let Some(bytes) = keys::keystroke_to_bytes(&event.keystroke, self.mode, event.is_held) {
            // Typing returns to the bottom (input while viewing scrollback reaches the current line, as terminals do).
            self.scroll_to_bottom(cx);
            self.write_bytes(bytes);
            // Input clears the selection (so old highlights do not linger when output scrolls).
            self.clear_selection(cx);
            cx.stop_propagation();
        }
    }

    /// Browse scrollback with a wheel / trackpad. On the normal screen, move the display offset;
    /// on the alternate screen (less / vim etc., no history), follow ALTERNATE_SCROLL and send equivalent arrow keys.
    fn on_scroll_wheel(
        &mut self,
        event: &ScrollEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let line_height = self.effective_appearance().line_height();
        let delta_y = f32::from(event.delta.pixel_delta(px(line_height)).y);
        let (lines, remainder) = wheel_lines(self.scroll_remainder, delta_y, line_height);
        self.scroll_remainder = remainder;
        if lines == 0 {
            return;
        }
        // If the app requests mouse reporting, report the wheel too (one line = one event).
        if mouse::wants_report(self.mode, event.modifiers) {
            if let Some(frame) = self.grid_frame {
                let cell = self.viewport_point(event.position, frame);
                let button = if lines > 0 {
                    mouse::ReportButton::WheelUp
                } else {
                    mouse::ReportButton::WheelDown
                };
                for _ in 0..lines.unsigned_abs() {
                    self.report_mouse(button, mouse::ReportAction::Press, cell, event.modifiers);
                }
            }
            return;
        }
        let mut term = self.term.lock();
        let mode = *term.mode();
        if mode.contains(TermMode::ALT_SCREEN) {
            drop(term);
            // The alternate screen has no scrollback. If ALTERNATE_SCROLL is set,
            // send ↑ / ↓ for the number of lines so the app (less/vim) scrolls.
            if mode.contains(TermMode::ALTERNATE_SCROLL) {
                let app_cursor = mode.contains(TermMode::APP_CURSOR);
                let code: &[u8] = match (lines > 0, app_cursor) {
                    (true, false) => b"\x1b[A",
                    (true, true) => b"\x1bOA",
                    (false, false) => b"\x1b[B",
                    (false, true) => b"\x1bOB",
                };
                let bytes = code.repeat(lines.unsigned_abs() as usize);
                self.write_bytes(bytes);
            }
        } else {
            term.scroll_display(Scroll::Delta(lines));
            drop(term);
            self.sync(cx);
        }
    }

    /// Collapse scrollback and return to the bottom (current line).
    fn scroll_to_bottom(&mut self, cx: &mut Context<Self>) {
        if self.content.display_offset == 0 {
            return;
        }
        self.term.lock().scroll_display(Scroll::Bottom);
        self.sync(cx);
    }

    /// ⇧PageUp / ⇧PageDown: move scrollback by one page. On the alternate screen (vim / less etc.),
    /// the app owns the screen, so do not scroll; pass the shift-modified key sequence through unchanged
    /// (leave paging to the app).
    fn scroll_page(&mut self, up: bool, cx: &mut Context<Self>) {
        let mut term = self.term.lock();
        if term.mode().contains(TermMode::ALT_SCREEN) {
            drop(term);
            let keystroke = gpui::Keystroke {
                modifiers: gpui::Modifiers {
                    shift: true,
                    ..Default::default()
                },
                key: if up { "pageup" } else { "pagedown" }.to_string(),
                key_char: None,
            };
            if let Some(bytes) = keys::keystroke_to_bytes(&keystroke, self.mode, true) {
                self.write_bytes(bytes);
            }
            return;
        }
        term.scroll_display(if up { Scroll::PageUp } else { Scroll::PageDown });
        drop(term);
        self.sync(cx);
    }

    fn scroll_page_up(
        &mut self,
        _: &actions::ScrollPageUp,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.scroll_page(true, cx);
    }

    fn scroll_page_down(
        &mut self,
        _: &actions::ScrollPageDown,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.scroll_page(false, cx);
    }

    /// Copy the selection to the clipboard (no-op if empty = an idle ⌘C is harmless).
    fn copy_selection(&self, cx: &mut Context<Self>) {
        if let Some(text) = self.term.lock().selection_to_string() {
            if !text.is_empty() {
                cx.write_to_clipboard(ClipboardItem::new_string(text));
            }
        }
    }

    /// Send a string to the PTY as a paste (⌘V, file drop, or right-click paste).
    fn paste_text(&mut self, text: &str, cx: &mut Context<Self>) {
        if text.is_empty() {
            return;
        }
        self.scroll_to_bottom(cx);
        let bracketed = self.term.lock().mode().contains(TermMode::BRACKETED_PASTE);
        self.write_bytes(paste_bytes(text, bracketed));
    }

    // ── actions from the keymap's `Terminal` context ──

    fn copy(&mut self, _: &actions::Copy, _window: &mut Window, cx: &mut Context<Self>) {
        self.copy_selection(cx);
    }

    fn paste(&mut self, _: &actions::Paste, window: &mut Window, cx: &mut Context<Self>) {
        let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) else {
            return;
        };
        // When the search field has focus, paste into it (first line only). In the default keymap, the field's
        // `editor::Paste` matches first and the field forwards it (`search::render_search_bar`).
        if self.search_input_focused(window, cx) {
            self.paste_into_search(&text, cx);
            return;
        }
        self.paste_text(&text, cx);
    }

    fn select_all(&mut self, _: &actions::SelectAll, _window: &mut Window, cx: &mut Context<Self>) {
        let mut term = self.term.lock();
        let start = AlacPoint::new(term.topmost_line(), Column(0));
        let end = AlacPoint::new(term.bottommost_line(), term.last_column());
        let mut selection = Selection::new(SelectionType::Simple, start, Side::Left);
        selection.update(end, Side::Right);
        term.selection = Some(selection);
        drop(term);
        self.sync(cx);
    }

    fn clear(&mut self, _: &actions::Clear, _window: &mut Window, cx: &mut Context<Self>) {
        self.clear_scrollback(cx);
    }

    /// ⌘K: clear scrollback and the screen, keeping the current line (prompt) at the top. On the alternate screen (vim / less /
    /// an agent TUI), the app owns the screen, so leave it alone.
    fn clear_scrollback(&mut self, cx: &mut Context<Self>) {
        let mut term = self.term.lock();
        if term.mode().contains(TermMode::ALT_SCREEN) {
            return;
        }
        let screen_lines = term.screen_lines() as i32;
        let cursor_line = term.grid().cursor.point.line.0.clamp(0, screen_lines - 1);
        if cursor_line > 0 {
            // Push everything above the current line into scrollback, then discard the scrollback.
            let region = Line(0)..Line(screen_lines);
            term.grid_mut()
                .scroll_up::<AnsiColor>(&region, cursor_line as usize);
            term.grid_mut().cursor.point.line = Line(0);
        }
        term.grid_mut().clear_history();
        term.selection = None;
        drop(term);
        self.sync(cx);
    }

    /// ⌘F. Open the search bar and focus its input. If already open, just refocus the input.
    fn find(&mut self, _: &actions::Find, window: &mut Window, cx: &mut Context<Self>) {
        if self.search.is_none() {
            // If there is a single-line selection, use it as the initial query (same as the editor's ⌘F).
            let selection = self.term.lock().selection_to_string();
            let seed = selection
                .as_deref()
                .map(|text| text.trim_end_matches('\n'))
                .filter(|text| !text.is_empty() && !text.contains('\n') && text.len() <= 200)
                .unwrap_or_default()
                .to_string();
            self.open_search(seed, cx);
        }
        if let Some(search) = &self.search {
            let focus = search.input.read(cx).focus_handle(cx);
            window.focus(&focus, cx);
        }
        cx.notify();
    }

    /// Close the search bar. `restore` = return to the position where it was opened (Esc). × leaves the current position.
    fn close_search(&mut self, restore: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(search) = self.search.take() else {
            return;
        };
        if restore {
            let mut term = self.term.lock();
            let current = term.grid().display_offset() as i32;
            term.scroll_display(Scroll::Delta(search.saved_offset as i32 - current));
        }
        self.sync(cx);
        window.focus(&self.focus_handle, cx);
    }

    /// Recount matches. `query_changed` = the query or a toggle changed (rebuild the regex and move to the match closest to the current view).
    /// `false` = only new output arrived (keep the number of the match being viewed).
    fn refresh_search(&mut self, query_changed: bool, cx: &mut Context<Self>) {
        let Some(search) = self.search.as_mut() else {
            return;
        };
        if query_changed {
            search.rebuild_regex();
        }
        let mut term = self.term.lock();
        match search.regex.as_mut() {
            Some(regex) => {
                let (matches, truncated) = search::find_all(&term, regex);
                search.matches = matches;
                search.truncated = truncated;
            }
            None => {
                search.matches.clear();
                search.truncated = false;
            }
        }
        if query_changed {
            let display_offset = term.grid().display_offset() as i32;
            let bottom = Line(term.screen_lines() as i32 - 1 - display_offset);
            search.current = search::nearest_match(&search.matches, bottom);
            if let Some(found) = search.current.and_then(|index| search.matches.get(index)) {
                term.scroll_to_point(*found.start());
            }
        } else {
            let count = search.matches.len();
            search.current = search
                .current
                .filter(|_| count > 0)
                .map(|index| index.min(count - 1));
        }
        drop(term);
        self.sync(cx);
    }

    /// Move to the next (`delta` = 1, newer) / previous (-1) match and scroll it into view.
    fn step_search(&mut self, delta: isize, cx: &mut Context<Self>) {
        // The match list may be stale after new output, so recount before moving.
        self.refresh_search(false, cx);
        let Some(search) = self.search.as_mut() else {
            return;
        };
        let count = search.matches.len();
        if count == 0 {
            return;
        }
        let next = match search.current {
            Some(index) => (index as isize + delta).rem_euclid(count as isize) as usize,
            None if delta > 0 => 0,
            None => count - 1,
        };
        search.current = Some(next);
        let point = *search.matches[next].start();
        self.term.lock().scroll_to_point(point);
        self.sync(cx);
    }

    /// Clear the selection and its highlight (e.g. on input).
    fn clear_selection(&mut self, cx: &mut Context<Self>) {
        let mut term = self.term.lock();
        if term.selection.take().is_some() {
            drop(term);
            self.content.selection = None;
            cx.notify();
        }
    }

    /// Start a drag selection (when the left button is pressed). The pressed position becomes the anchor.
    /// Double-click selects by word (`Semantic`), triple-click by line (`Lines`).
    fn begin_selection(
        &mut self,
        position: gpui::Point<Pixels>,
        frame: GridFrame,
        selection_type: SelectionType,
        cx: &mut Context<Self>,
    ) {
        let (row, column, side) = viewport_cell(
            position,
            frame.origin,
            frame.cell_width,
            frame.line_height,
            self.size,
        );
        self.selecting = true;
        let mut term = self.term.lock();
        let offset = term.grid().display_offset() as i32;
        let point = AlacPoint::new(Line(row - offset), Column(column));
        term.selection = Some(Selection::new(selection_type, point, side));
        let range = term
            .selection
            .as_ref()
            .and_then(|selection| selection.to_range(&term));
        drop(term);
        self.content.selection = range;
        cx.notify();
    }

    /// Extend the drag selection (when the left button is held and the pointer moves).
    fn update_selection(
        &mut self,
        position: gpui::Point<Pixels>,
        origin: gpui::Point<Pixels>,
        cell_width: Pixels,
        line_height: Pixels,
        cx: &mut Context<Self>,
    ) {
        if !self.selecting {
            return;
        }
        let frame = DragFrame {
            position,
            origin,
            cell_width,
            line_height,
        };
        self.drag_frame = Some(frame);
        let (row, column, side) =
            viewport_cell(position, origin, cell_width, line_height, self.size);
        let mut term = self.term.lock();
        let offset = term.grid().display_offset() as i32;
        let point = AlacPoint::new(Line(row - offset), Column(column));
        if let Some(selection) = term.selection.as_mut() {
            selection.update(point, side);
        }
        let range = term
            .selection
            .as_ref()
            .and_then(|selection| selection.to_range(&term));
        drop(term);
        self.content.selection = range;
        // When dragged outside the view, keep scrolling while held (down = newest side, up = history side).
        if drag_overshoot(&frame, self.size) != 0.0 {
            self.start_drag_autoscroll(cx);
        }
        cx.notify();
    }

    /// Start the drag auto-scroll tick loop (no-op if already running).
    /// The alternate screen (less / vim etc.) has no scrollback, so it is excluded.
    fn start_drag_autoscroll(&mut self, cx: &mut Context<Self>) {
        if self.drag_autoscroll_running {
            return;
        }
        if self.term.lock().mode().contains(TermMode::ALT_SCREEN) {
            return;
        }
        self.drag_autoscroll_running = true;
        cx.spawn(async move |view, cx| loop {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(33))
                .await;
            let keep_going = view
                .update(cx, |view, cx| view.drag_autoscroll_tick(cx))
                .unwrap_or(false);
            if !keep_going {
                break;
            }
        })
        .detach();
    }

    /// One auto-scroll tick: move the display according to the overflow and redraw the selection end at the new offset.
    /// Returns `true` to continue (stops naturally when selection ends or the pointer returns into view).
    fn drag_autoscroll_tick(&mut self, cx: &mut Context<Self>) -> bool {
        let overshoot = match self.drag_frame {
            Some(frame) if self.selecting => drag_overshoot(&frame, self.size),
            _ => 0.0,
        };
        if overshoot == 0.0 {
            self.drag_autoscroll_running = false;
            return false;
        }
        let Some(frame) = self.drag_frame else {
            self.drag_autoscroll_running = false;
            return false;
        };
        // Faster the further out you drag (1–5 lines/tick). Negative overflow (above) = toward history = positive Delta.
        let magnitude =
            (1 + (overshoot.abs() / f32::from(frame.line_height).max(1.0)) as i32).min(5);
        let lines = if overshoot < 0.0 {
            magnitude
        } else {
            -magnitude
        };
        self.term.lock().scroll_display(Scroll::Delta(lines));
        self.sync(cx);
        // Redraw the selection end with the new display_offset (it keeps snapping to the end line).
        self.update_selection(
            frame.position,
            frame.origin,
            frame.cell_width,
            frame.line_height,
            cx,
        );
        true
    }

    /// Finish the drag selection (left button released). A click without drag = empty selection is cleared.
    fn end_selection(&mut self, cx: &mut Context<Self>) {
        if !self.selecting {
            return;
        }
        self.selecting = false;
        self.drag_frame = None;
        let mut term = self.term.lock();
        let empty = term
            .selection
            .as_ref()
            .is_none_or(|selection| selection.is_empty());
        if empty {
            term.selection = None;
        }
        let range = term
            .selection
            .as_ref()
            .and_then(|selection| selection.to_range(&term));
        drop(term);
        self.content.selection = range;
        cx.notify();
    }
}

impl TerminalView {
    /// Pixel position → grid coordinates (reflecting the scrollback display offset).
    fn grid_point(&self, position: gpui::Point<Pixels>, frame: GridFrame) -> AlacPoint {
        let (row, column, _) = viewport_cell(
            position,
            frame.origin,
            frame.cell_width,
            frame.line_height,
            self.size,
        );
        AlacPoint::new(
            Line(row - self.content.display_offset as i32),
            Column(column),
        )
    }

    /// Pixel position → a cell in display coordinates (column, row, for reporting; 0-based).
    fn viewport_point(&self, position: gpui::Point<Pixels>, frame: GridFrame) -> (usize, usize) {
        let (row, column, _) = viewport_cell(
            position,
            frame.origin,
            frame.cell_width,
            frame.line_height,
            self.size,
        );
        (column, row.max(0) as usize)
    }

    /// Send one mouse report to the PTY.
    fn report_mouse(
        &mut self,
        button: mouse::ReportButton,
        action: mouse::ReportAction,
        cell: (usize, usize),
        modifiers: gpui::Modifiers,
    ) {
        self.last_reported_cell = Some(cell);
        if let Some(bytes) = mouse::encode(button, action, cell.0, cell.1, modifiers, self.mode) {
            self.write_bytes(bytes);
        }
    }

    /// A button was pressed over the grid (`element.rs`'s paint calls this with this frame's coordinates).
    /// If the app requests mouse reporting, report it (select while ⇧ is held); otherwise
    /// the left button starts a selection and the right button opens the menu.
    fn on_grid_mouse_down(
        &mut self,
        event: &MouseDownEvent,
        frame: GridFrame,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if mouse::wants_report(self.mode, event.modifiers) {
            if let Some(button) = mouse::ReportButton::from_gpui(event.button) {
                let cell = self.viewport_point(event.position, frame);
                self.reported_button = Some(button);
                self.report_mouse(button, mouse::ReportAction::Press, cell, event.modifiers);
            }
            return;
        }
        if event.button == MouseButton::Right {
            window.focus(&self.focus_handle, cx);
            self.context_menu = Some(event.position);
            cx.notify();
            return;
        }
        if event.button != MouseButton::Left {
            return;
        }
        self.mouse_down_cell = Some(self.grid_point(event.position, frame));
        let selection_type = match event.click_count {
            2 => SelectionType::Semantic,
            3.. => SelectionType::Lines,
            _ => SelectionType::Simple,
        };
        self.begin_selection(event.position, frame, selection_type, cx);
    }

    /// The pointer moved. If the left button is held, extend the selection; otherwise track link hover
    /// (redraw only on change = mere movement does not trigger a redraw).
    fn on_grid_mouse_move(
        &mut self,
        event: &MouseMoveEvent,
        frame: GridFrame,
        inside: bool,
        cx: &mut Context<Self>,
    ) {
        // While reporting to the app (movement of a pressed button, or all movement for 1003). Do not report within the same cell.
        // Movement with no button held is reported only over the terminal (not when moving over the editor).
        if self.reported_button.is_some()
            || (inside && mouse::wants_report(self.mode, event.modifiers))
        {
            let held = self.reported_button.is_some();
            if mouse::wants_motion(self.mode, held) {
                let cell = self.viewport_point(event.position, frame);
                if self.last_reported_cell != Some(cell) {
                    let button = self
                        .reported_button
                        .unwrap_or(mouse::ReportButton::NoButton);
                    self.report_mouse(button, mouse::ReportAction::Motion, cell, event.modifiers);
                }
            }
            if held {
                return;
            }
        }
        if event.pressed_button == Some(MouseButton::Left) {
            self.update_selection(
                event.position,
                frame.origin,
                frame.cell_width,
                frame.line_height,
                cx,
            );
            return;
        }
        let hovered = if inside {
            let point = self.grid_point(event.position, frame);
            self.content
                .links
                .iter()
                .position(|link| link.contains(point))
        } else {
            None
        };
        if hovered != self.hovered_link {
            self.hovered_link = hovered;
            cx.notify();
        }
    }

    /// A button was released. If released without moving (a click), open the link (same feel for path:line and URL).
    fn on_grid_mouse_up(&mut self, event: &MouseUpEvent, frame: GridFrame, cx: &mut Context<Self>) {
        // The button reported on press is reported on release too (regardless of ⇧), then the state is cleared.
        if let Some(button) = self.reported_button {
            if mouse::ReportButton::from_gpui(event.button) == Some(button) {
                self.reported_button = None;
                let cell = self.viewport_point(event.position, frame);
                self.report_mouse(button, mouse::ReportAction::Release, cell, event.modifiers);
            }
            return;
        }
        if event.button != MouseButton::Left || (!self.selecting && self.mouse_down_cell.is_none())
        {
            return;
        }
        let up = self.grid_point(event.position, frame);
        let clicked = self.mouse_down_cell.take().filter(|down| *down == up);
        let dragged = self
            .term
            .lock()
            .selection
            .as_ref()
            .is_some_and(|selection| !selection.is_empty());
        self.end_selection(cx);
        if let (Some(point), false) = (clicked, dragged) {
            self.open_link_at(point, cx);
        }
    }

    /// Open the link under the pointer (`hovered_link`, tracked by mouse move). Used by the
    /// context menu's "Open Link" entry.
    fn open_hovered_link(&mut self, cx: &mut Context<Self>) {
        let Some(index) = self.hovered_link else {
            return;
        };
        let Some(link) = self.content.links.get(index) else {
            return;
        };
        match link.target.clone() {
            TerminalLinkTarget::Path { path, line } => {
                cx.emit(TerminalEvent::OpenPath { path, line })
            }
            TerminalLinkTarget::Url(url) => cx.emit(TerminalEvent::OpenUrl(url)),
        }
    }

    /// Open the link in that cell (just notify the host; how to open is up to the host).
    fn open_link_at(&mut self, point: AlacPoint, cx: &mut Context<Self>) {
        let Some(link) = self.content.links.iter().find(|link| link.contains(point)) else {
            return;
        };
        match link.target.clone() {
            TerminalLinkTarget::Path { path, line } => {
                cx.emit(TerminalEvent::OpenPath { path, line })
            }
            TerminalLinkTarget::Url(url) => cx.emit(TerminalEvent::OpenUrl(url)),
        }
    }
}

/// How far the pointer is outside the view vertically (px). Negative = above the top (toward history), positive = below the bottom.
/// `0` when inside the view (also used to decide when auto-scroll stops).
fn drag_overshoot(frame: &DragFrame, size: TerminalSize) -> f32 {
    let top = f32::from(frame.origin.y);
    let bottom = top + size.lines as f32 * f32::from(frame.line_height);
    let y = f32::from(frame.position.y);
    if y < top {
        y - top
    } else if y > bottom {
        y - bottom
    } else {
        0.0
    }
}

/// Pixel position → (grid row i32, column usize, left/right within the cell). Display coordinates (display_offset not applied).
fn viewport_cell(
    position: gpui::Point<Pixels>,
    origin: gpui::Point<Pixels>,
    cell_width: Pixels,
    line_height: Pixels,
    size: TerminalSize,
) -> (i32, usize, Side) {
    let cell_w = f32::from(cell_width).max(1.0);
    let relative_x = f32::from(position.x - origin.x).max(0.0);
    let relative_y = f32::from(position.y - origin.y).max(0.0);
    let column = ((relative_x / cell_w) as usize).min(size.columns.saturating_sub(1));
    let row =
        ((relative_y / f32::from(line_height).max(1.0)) as usize).min(size.lines.saturating_sub(1));
    // Left if in the left half of the cell (rounding the selection end, matching alacritty's selection-boundary convention).
    let side = if relative_x - (column as f32) * cell_w < cell_w / 2.0 {
        Side::Left
    } else {
        Side::Right
    };
    (row as i32, column, side)
}

/// Fold a wheel's pixel delta into whole lines. Carry over less than one line and add it next time
/// (so fine trackpad deltas are not lost, while a fast spin advances lines).
/// Returns (lines consumed this time, new carry-over).
fn wheel_lines(carry: f32, delta_y_pixels: f32, line_height: f32) -> (i32, f32) {
    let total = carry + delta_y_pixels / line_height.max(1.0);
    let lines = total.trunc() as i32;
    (lines, total - lines as f32)
}

impl EventEmitter<TerminalEvent> for TerminalView {}

/// Minimal IME support (M13): send committed text to the PTY. No inline display for the composition (marked) range;
/// the candidate window is provided by the OS. Write only on commit.
impl EntityInputHandler for TerminalView {
    fn text_for_range(
        &mut self,
        range_utf16: Range<usize>,
        actual_range: &mut Option<Range<usize>>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<String> {
        let units: Vec<u16> = self.marked_text.encode_utf16().collect();
        let text = String::from_utf16(units.get(range_utf16.clone())?).ok()?;
        *actual_range = Some(range_utf16);
        Some(text)
    }

    fn selected_text_range(
        &mut self,
        _ignore_disabled_input: bool,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        // An empty selection (equivalent to the caret position). Without `Some`, the IME session does not start.
        Some(UTF16Selection {
            range: self.marked_selection.clone(),
            reversed: false,
        })
    }

    fn marked_text_range(
        &self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Range<usize>> {
        (!self.marked_text.is_empty()).then(|| 0..self.marked_text.encode_utf16().count())
    }

    fn unmark_text(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        self.marked_text.clear();
        self.marked_selection = 0..0;
        cx.notify();
    }

    fn replace_text_in_range(
        &mut self,
        _range_utf16: Option<Range<usize>>,
        new_text: &str,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.marked_text.clear();
        self.marked_selection = 0..0;
        // Strings from IME commit or dictation go to the PTY (ASCII keystrokes go through `on_key_down`).
        if !new_text.is_empty() {
            self.scroll_to_bottom(cx);
            self.write_bytes(new_text.as_bytes().to_vec());
        }
        cx.notify();
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        _range_utf16: Option<Range<usize>>,
        new_text: &str,
        new_selected_range_utf16: Option<Range<usize>>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // If `marked_text_range` is `None`, the OS treats the commit Enter as normal input (#3).
        self.marked_text = new_text.to_owned();
        let length = new_text.encode_utf16().count();
        self.marked_selection = new_selected_range_utf16.unwrap_or(length..length);
        cx.notify();
    }

    fn bounds_for_range(
        &mut self,
        _range_utf16: Range<usize>,
        element_bounds: Bounds<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        // The IME candidate window position = the cursor cell's position. Use the real dimensions from the last rendered frame,
        // or an estimate from the font size if none.
        let cursor = self.content.cursor?;
        let (cell_width, line_height) = match self.grid_frame {
            Some(frame) => (frame.cell_width, frame.line_height),
            None => (
                px(self.appearance.font_size * 0.6),
                px(self.appearance.line_height()),
            ),
        };
        let origin = element_bounds.origin
            + point(
                cell_width * (cursor.column.0 as f32),
                line_height * (cursor.line.0 as f32),
            );
        Some(Bounds::new(origin, size(cell_width, line_height)))
    }

    fn character_index_for_point(
        &mut self,
        _point: gpui::Point<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        None
    }
}

impl Drop for TerminalView {
    fn drop(&mut self) {
        // Stop the EventLoop (IO thread). If the channel is closed, it has already exited.
        if let Some(notifier) = &self.notifier {
            let _ = notifier.0.send(Msg::Shutdown);
        }
    }
}

impl Focusable for TerminalView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl TerminalView {
    /// Report focus changes to the app (FOCUS_IN_OUT, `CSI I` / `CSI O`).
    /// Considered "focused in" when the terminal has focus and the window is active.
    fn report_focus(&mut self, window: &mut Window) {
        let focused = self.focus_handle.is_focused(window) && window.is_window_active();
        if self.reported_focus == Some(focused) {
            return;
        }
        self.reported_focus = Some(focused);
        if self.term.lock().mode().contains(TermMode::FOCUS_IN_OUT) {
            let bytes: &[u8] = if focused { b"\x1b[I" } else { b"\x1b[O" };
            self.write_bytes(bytes.to_vec());
        }
    }

    /// Subscribe to focus and window-active changes (requires a window, installed on the first render).
    fn subscribe_focus_changes(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.focus_subscriptions.is_empty() {
            return;
        }
        // Remember the current state without reporting it (report only changes, like xterm).
        self.reported_focus =
            Some(self.focus_handle.is_focused(window) && window.is_window_active());
        let focus_handle = self.focus_handle.clone();
        self.focus_subscriptions = vec![
            cx.on_focus(&focus_handle, window, |this, window, _cx| {
                this.report_focus(window)
            }),
            cx.on_blur(&focus_handle, window, |this, window, _cx| {
                this.report_focus(window)
            }),
            cx.observe_window_activation(window, |this, window, _cx| this.report_focus(window)),
        ];
    }
}

impl TerminalView {
    /// Insert dropped paths quoted for the shell as a paste (space-separated, with a trailing space).
    fn drop_paths(&mut self, paths: &[PathBuf], window: &mut Window, cx: &mut Context<Self>) {
        if paths.is_empty() {
            return;
        }
        let mut text = paths
            .iter()
            .map(|path| quote_path_for_shell(&path.to_string_lossy()))
            .collect::<Vec<_>>()
            .join(" ");
        text.push(' ');
        self.paste_text(&text, cx);
        window.focus(&self.focus_handle, cx);
    }

    /// The right-click menu (only while open). Uses the same components as the tab / Explorer menus,
    /// with keys added on the right. Copy is disabled when there is no selection.
    fn render_context_menu(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let position = self.context_menu?;
        let theme = self.theme.clone();
        let has_selection = self.content.selection.is_some();
        let item = |id: &'static str, label: String, key: &str, enabled: bool| {
            div()
                .id(id)
                .flex()
                .items_center()
                .justify_between()
                .gap(px(16.))
                .px(px(9.))
                .py(px(5.))
                .rounded(px(5.))
                .text_size(px(12.))
                .text_color(if enabled { theme.fg1 } else { theme.fg2 })
                .when(enabled, |element| {
                    element
                        .cursor_pointer()
                        .hover(|style| style.bg(theme.bg3).text_color(theme.fg0))
                })
                .child(label)
                .child(
                    div()
                        .text_size(px(11.))
                        .text_color(theme.fg2)
                        .child(keymap_core::keystroke_label(key)),
                )
        };
        let separator = || div().h(px(1.)).bg(theme.border).my(px(3.));
        let has_link = self.hovered_link.is_some();
        let menu = div()
            .w(px(220.))
            .bg(theme.bg2)
            .border_1()
            .border_color(theme.border)
            .rounded(px(8.))
            .p(px(4.))
            .shadow(vec![gpui::BoxShadow::new(
                px(0.),
                px(6.),
                gpui::hsla(0., 0., 0., 0.4),
            )
            .blur_radius(px(16.))])
            .font_family(ui::ui_font(cx))
            .on_mouse_down_out(cx.listener(|this, _, _window, cx| {
                this.context_menu = None;
                cx.notify();
            }))
            .child(
                item(
                    "terminal-menu-open-link",
                    i18n::t!("terminal.menu_open_link"),
                    "",
                    has_link,
                )
                .when(has_link, |element| {
                    element.on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, _window, cx| {
                            cx.stop_propagation();
                            this.context_menu = None;
                            this.open_hovered_link(cx);
                            cx.notify();
                        }),
                    )
                }),
            )
            .child(
                item(
                    "terminal-menu-copy",
                    i18n::t!("terminal.menu_copy"),
                    "ctrl-shift-c",
                    has_selection,
                )
                .when(has_selection, |element| {
                    element.on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, _window, cx| {
                            cx.stop_propagation();
                            this.context_menu = None;
                            this.copy_selection(cx);
                            cx.notify();
                        }),
                    )
                }),
            )
            .child(
                item(
                    "terminal-menu-paste",
                    i18n::t!("terminal.menu_paste"),
                    "ctrl-shift-v",
                    true,
                )
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, _window, cx| {
                        cx.stop_propagation();
                        this.context_menu = None;
                        if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
                            this.paste_text(&text, cx);
                        }
                        cx.notify();
                    }),
                ),
            )
            .child(
                item(
                    "terminal-menu-select-all",
                    i18n::t!("terminal.menu_select_all"),
                    "ctrl-shift-a",
                    true,
                )
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, window, cx| {
                        cx.stop_propagation();
                        this.context_menu = None;
                        this.select_all(&actions::SelectAll, window, cx);
                    }),
                ),
            )
            .child(separator())
            .child(
                item(
                    "terminal-menu-clear",
                    i18n::t!("terminal.menu_clear"),
                    "ctrl-shift-k",
                    true,
                )
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, _window, cx| {
                        cx.stop_propagation();
                        this.context_menu = None;
                        this.clear_scrollback(cx);
                        cx.notify();
                    }),
                ),
            )
            .child(
                item(
                    "terminal-menu-find",
                    i18n::t!("terminal.menu_find"),
                    "ctrl-shift-f",
                    true,
                )
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, window, cx| {
                        cx.stop_propagation();
                        this.context_menu = None;
                        this.find(&actions::Find, window, cx);
                    }),
                ),
            )
            .child(separator())
            .child(
                item(
                    "terminal-menu-zoom-in",
                    i18n::t!("terminal.menu_zoom_in"),
                    "ctrl-=",
                    true,
                )
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, _window, cx| {
                        cx.stop_propagation();
                        this.context_menu = None;
                        this.zoom(1.1, cx);
                        cx.notify();
                    }),
                ),
            )
            .child(
                item(
                    "terminal-menu-zoom-out",
                    i18n::t!("terminal.menu_zoom_out"),
                    "ctrl--",
                    true,
                )
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, _window, cx| {
                        cx.stop_propagation();
                        this.context_menu = None;
                        this.zoom(1.0 / 1.1, cx);
                        cx.notify();
                    }),
                ),
            )
            .child(
                item(
                    "terminal-menu-zoom-reset",
                    i18n::t!("terminal.menu_zoom_reset"),
                    "ctrl-0",
                    true,
                )
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, _window, cx| {
                        cx.stop_propagation();
                        this.context_menu = None;
                        this.zoom_reset(cx);
                        cx.notify();
                    }),
                ),
            );
        Some(
            gpui::deferred(
                gpui::anchored()
                    .position(position)
                    .snap_to_window_with_margin(px(8.))
                    .child(menu),
            )
            .with_priority(1)
            .into_any_element(),
        )
    }
}

/// Quote a path for typing into a shell. Leave safe strings as-is; otherwise wrap in single quotes
/// (escaping an inner `'` as `'\''`).
fn quote_path_for_shell(path: &str) -> String {
    let safe = !path.is_empty()
        && path.chars().all(|character| {
            character.is_ascii_alphanumeric()
                || matches!(
                    character,
                    '/' | '.' | '_' | '-' | '+' | '@' | '%' | ':' | ',' | '='
                )
        });
    if safe {
        path.to_string()
    } else {
        format!("'{}'", path.replace('\'', "'\\''"))
    }
}

impl Render for TerminalView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.subscribe_focus_changes(window, cx);
        // Bell: notify only when the window is in the background (enough to bounce the Dock icon). Do nothing when frontmost.
        if std::mem::take(&mut self.bell_pending)
            && !window.is_window_active()
            && self.mode.contains(TermMode::URGENCY_HINTS)
        {
            window.request_attention();
        }
        let search_bar = self.render_search_bar(window, cx);
        let context_menu = self.render_context_menu(cx);
        div()
            .key_context("Terminal")
            .track_focus(&self.focus_handle)
            .on_key_down(cx.listener(Self::on_key_down))
            .on_action(cx.listener(Self::copy))
            .on_action(cx.listener(Self::paste))
            .on_action(cx.listener(Self::select_all))
            .on_action(cx.listener(Self::clear))
            .on_action(cx.listener(Self::find))
            .on_action(cx.listener(Self::scroll_page_up))
            .on_action(cx.listener(Self::scroll_page_down))
            .on_action(cx.listener(|this, _: &actions::ZoomIn, _window, cx| this.zoom(1.1, cx)))
            .on_action(
                cx.listener(|this, _: &actions::ZoomOut, _window, cx| this.zoom(1.0 / 1.1, cx)),
            )
            .on_action(cx.listener(|this, _: &actions::ZoomReset, _window, cx| this.zoom_reset(cx)))
            // A file dropped from Finder etc. / an Explorer row: paste the quoted path.
            .on_drop(cx.listener(|this, paths: &ExternalPaths, window, cx| {
                this.drop_paths(paths.paths(), window, cx)
            }))
            .on_drop(cx.listener(|this, dragged: &ui::DraggedFile, window, cx| {
                this.drop_paths(std::slice::from_ref(&dragged.source), window, cx)
            }))
            .on_scroll(cx.listener(Self::on_scroll_wheel))
            // An I-beam cursor indicates that text can be selected.
            .cursor(CursorStyle::IBeam)
            // Click to focus (so key input is accepted).
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    window.focus(&this.focus_handle, cx);
                    cx.notify();
                }),
            )
            .relative()
            .size_full()
            // The floating terminal's transparency (alpha < 1) is carried by the element's surface
            // alone (it paints the same color at the same alpha): a bg here would stack two
            // translucent layers (0.7 + 0.7 ≈ 0.91) and hide the editor behind the panel.
            .when(self.background_alpha >= 1.0, |view| {
                view.bg(background_hsla(&self.theme, &self.appearance.colors))
            })
            // A terminal needs a monospace font. Inheriting the UI font (IBM Plex Sans JP) would stretch each character and
            // break the layout, so explicitly use the code font (same as the editor by default, configurable, O25).
            // Elements read `text_style().font()`, so specifying it on the container propagates.
            .font_family(self.appearance.font_family.clone())
            .child(element::TerminalElement {
                terminal: cx.entity(),
            })
            .children(search_bar)
            .children(context_menu)
    }
}

/// Bytes to paste. With bracketed paste, wrap them and strip ESC so the sequence cannot be escaped.
/// Without brackets, normalize newlines to CR (same as Enter = executes line by line).
fn paste_bytes(text: &str, bracketed: bool) -> Vec<u8> {
    if bracketed {
        let mut bytes = b"\x1b[200~".to_vec();
        bytes.extend_from_slice(text.replace('\x1b', "").as_bytes());
        bytes.extend_from_slice(b"\x1b[201~");
        bytes
    } else {
        text.replace("\r\n", "\r").replace('\n', "\r").into_bytes()
    }
}

// ── ANSI colors → Hsla (theme fg/bg used as defaults; 16/256 colors use the standard palette) ──

/// A VSCode-style 16-color ANSI palette (8 normal + 8 bright).
const ANSI16: [(u8, u8, u8); 16] = [
    (30, 30, 30),
    (205, 49, 49),
    (13, 188, 121),
    (229, 229, 16),
    (36, 114, 200),
    (188, 63, 188),
    (17, 168, 205),
    (229, 229, 229),
    (102, 102, 102),
    (241, 76, 76),
    (35, 209, 139),
    (245, 245, 67),
    (59, 142, 234),
    (214, 112, 214),
    (41, 184, 219),
    (255, 255, 255),
];

fn rgb_hsla(red: u8, green: u8, blue: u8) -> Hsla {
    Rgba {
        r: red as f32 / 255.0,
        g: green as f32 / 255.0,
        b: blue as f32 / 255.0,
        a: 1.0,
    }
    .into()
}

/// Palette entries 0–15 (the imported color scheme, if any).
fn palette_hsla(index: usize, colors: &TerminalColors) -> Hsla {
    let (red, green, blue) = colors.palette[index].unwrap_or(ANSI16[index]);
    rgb_hsla(red, green, blue)
}

/// The default text color (from the imported scheme if any, otherwise the theme).
fn foreground_hsla(theme: &Theme, colors: &TerminalColors) -> Hsla {
    colors
        .foreground
        .map(|(red, green, blue)| rgb_hsla(red, green, blue))
        .unwrap_or(theme.fg0)
}

/// The surface color (from the imported scheme if any, otherwise the theme).
pub(crate) fn background_hsla(theme: &Theme, colors: &TerminalColors) -> Hsla {
    colors
        .background
        .map(|(red, green, blue)| rgb_hsla(red, green, blue))
        .unwrap_or(theme.bg1)
}

fn named_to_hsla(named: NamedColor, theme: &Theme, colors: &TerminalColors) -> Hsla {
    let index = match named {
        NamedColor::Black => 0,
        NamedColor::Red => 1,
        NamedColor::Green => 2,
        NamedColor::Yellow => 3,
        NamedColor::Blue => 4,
        NamedColor::Magenta => 5,
        NamedColor::Cyan => 6,
        NamedColor::White => 7,
        NamedColor::BrightBlack => 8,
        NamedColor::BrightRed => 9,
        NamedColor::BrightGreen => 10,
        NamedColor::BrightYellow => 11,
        NamedColor::BrightBlue => 12,
        NamedColor::BrightMagenta => 13,
        NamedColor::BrightCyan => 14,
        NamedColor::BrightWhite => 15,
        NamedColor::Foreground => return foreground_hsla(theme, colors),
        NamedColor::Background => return background_hsla(theme, colors),
        NamedColor::Cursor => return theme.fg0,
        _ => return foreground_hsla(theme, colors),
    };
    palette_hsla(index, colors)
}

fn indexed_to_hsla(index: u8, colors: &TerminalColors) -> Hsla {
    match index {
        0..=15 => palette_hsla(index as usize, colors),
        16..=231 => {
            // The 6×6×6 color cube (each component 0 or c*40+55).
            let value = index - 16;
            let convert = |component: u8| -> u8 {
                if component == 0 {
                    0
                } else {
                    component * 40 + 55
                }
            };
            rgb_hsla(
                convert(value / 36),
                convert((value / 6) % 6),
                convert(value % 6),
            )
        }
        _ => {
            // Grayscale (232..255).
            let level = (index - 232) * 10 + 8;
            rgb_hsla(level, level, level)
        }
    }
}

fn ansi_to_hsla(color: AnsiColor, theme: &Theme, colors: &TerminalColors) -> Hsla {
    match color {
        AnsiColor::Named(named) => named_to_hsla(named, theme, colors),
        AnsiColor::Spec(rgb) => rgb_hsla(rgb.r, rgb.g, rgb.b),
        AnsiColor::Indexed(index) => indexed_to_hsla(index, colors),
    }
}

fn is_default_background(color: AnsiColor) -> bool {
    matches!(color, AnsiColor::Named(NamedColor::Background))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Turn a Windows shell's exe-path title into the program name (other titles are untouched).
    #[test]
    fn exe_path_titles_become_the_program_name() {
        assert_eq!(
            program_title(r"C:\WINDOWS\System32\WindowsPowerShell\v1.0\powershell.exe"),
            "powershell"
        );
        assert_eq!(program_title(r"C:\WINDOWS\system32\CMD.EXE"), "CMD");
        assert_eq!(program_title("~/dev/mycoder"), "~/dev/mycoder");
        assert_eq!(program_title("npm"), "npm");
        assert_eq!(
            program_title("vim notes.exe"),
            "vim notes.exe",
            "a non-path is left as-is"
        );
        assert_eq!(
            program_title("C:/\u{4f5c}\u{696d}/\u{30e1}\u{30e2}"),
            "C:/\u{4f5c}\u{696d}/\u{30e1}\u{30e2}",
            "not truncated even when it ends in multibyte characters"
        );
    }

    /// O25, C20: if the shell's markers say "a command is running", a terminal that cannot check the foreground process
    /// (here, a test terminal with no probe) is still subject to the close confirmation.
    #[gpui::test]
    fn shell_marks_count_as_a_running_command(cx: &mut gpui::TestAppContext) {
        let (terminal, cx) = cx.add_window_view(|_, cx| TerminalView::new_test(Theme::dark(), cx));
        terminal.update(cx, |terminal, _cx| {
            assert!(!terminal.has_foreground_process());
            assert!(!terminal.shell_integration());
            terminal
                .shell_activity
                .apply(pty_guard::ShellMark::CommandExecuted);
            assert!(terminal.has_foreground_process(), "busy after C");
            terminal
                .shell_activity
                .apply(pty_guard::ShellMark::CommandFinished(Some(1)));
            assert!(!terminal.has_foreground_process());
            assert!(terminal.shell_integration());
            assert_eq!(terminal.last_exit_status(), Some(1));
        });
    }

    /// The local shell is decided by the foreground group (O25 review): even if a nested program (a shell on an ssh host,
    /// or a `cat`-ed transcript) leaves a C marker, do not confirm if the shell is in the foreground. Only terminals whose foreground cannot be checked
    /// (Windows, SSH remotes) use markers.
    #[test]
    fn a_local_shell_is_judged_by_its_foreground_group() {
        assert!(
            !foreground_busy(Some(false), true),
            "the foreground group takes precedence over a leftover C"
        );
        assert!(foreground_busy(Some(true), false));
        assert!(
            foreground_busy(None, true),
            "unchecked terminals use markers"
        );
        assert!(!foreground_busy(None, false));
        for program in [
            "ssh",
            "/usr/bin/ssh",
            r"C:\Windows\System32\OpenSSH\ssh.exe",
        ] {
            assert!(is_ssh_program(program), "{program}");
        }
        for program in ["zsh", "/bin/bash", "pwsh.exe", "sshd", "/opt/ssh/zsh"] {
            assert!(!is_ssh_program(program), "{program}");
        }
    }

    #[gpui::test]
    fn a_custom_name_wins_over_the_shell_title(cx: &mut gpui::TestAppContext) {
        let (terminal, cx) = cx.add_window_view(|_, cx| TerminalView::new_test(Theme::dark(), cx));
        terminal.update(cx, |terminal, cx| {
            terminal.set_title(Some("vim".to_string()), cx);
            assert_eq!(terminal.display_title(), Some("vim"));
            terminal.set_custom_title(Some("editor".to_string()), cx);
            assert_eq!(terminal.display_title(), Some("editor"));
            assert_eq!(terminal.title(), Some("vim"), "the shell's title is kept");
            terminal.set_custom_title(Some("   ".to_string()), cx);
            assert_eq!(terminal.display_title(), Some("vim"), "empty is removed");
        });
    }

    #[test]
    fn an_imported_scheme_replaces_the_palette_and_the_surface() {
        let theme = Theme::dark();
        let defaults = TerminalColors::default();
        assert_eq!(
            ansi_to_hsla(AnsiColor::Named(NamedColor::Background), &theme, &defaults),
            theme.bg1,
            "the default is the app's theme"
        );
        assert_eq!(
            ansi_to_hsla(AnsiColor::Named(NamedColor::Red), &theme, &defaults),
            rgb_hsla(205, 49, 49)
        );
        let mut colors = TerminalColors::default();
        colors.palette[1] = Some((0xcc, 0x66, 0x66));
        colors.background = Some((0x1d, 0x1f, 0x21));
        colors.foreground = Some((0xc5, 0xc8, 0xc6));
        assert_eq!(
            ansi_to_hsla(AnsiColor::Named(NamedColor::Red), &theme, &colors),
            rgb_hsla(0xcc, 0x66, 0x66)
        );
        assert_eq!(
            ansi_to_hsla(AnsiColor::Indexed(1), &theme, &colors),
            rgb_hsla(0xcc, 0x66, 0x66),
            "256-color entries 0–15 are the same"
        );
        assert_eq!(
            ansi_to_hsla(AnsiColor::Named(NamedColor::Green), &theme, &colors),
            rgb_hsla(13, 188, 121),
            "unwritten colors stay at their defaults"
        );
        assert_eq!(background_hsla(&theme, &colors), rgb_hsla(0x1d, 0x1f, 0x21));
        assert_eq!(
            ansi_to_hsla(AnsiColor::Named(NamedColor::Foreground), &theme, &colors),
            rgb_hsla(0xc5, 0xc8, 0xc6)
        );
    }

    /// Build one line's display cells (columns numbered from 0, with WIDE_CHAR_SPACER inserted after wide characters).
    fn row_cells(line: i32, text: &str) -> Vec<RenderCell> {
        let mut cells = Vec::new();
        let mut column = 0usize;
        for character in text.chars() {
            let wide = !character.is_ascii();
            cells.push(RenderCell {
                point: AlacPoint::new(alacritty_terminal::index::Line(line), Column(column)),
                character,
                fg: AnsiColor::Named(NamedColor::Foreground),
                bg: AnsiColor::Named(NamedColor::Background),
                flags: Flags::empty(),
                underline_color: None,
                hyperlink: None,
            });
            column += 1;
            if wide {
                cells.push(RenderCell {
                    point: AlacPoint::new(alacritty_terminal::index::Line(line), Column(column)),
                    character: ' ',
                    fg: AnsiColor::Named(NamedColor::Foreground),
                    bg: AnsiColor::Named(NamedColor::Background),
                    flags: Flags::WIDE_CHAR_SPACER,
                    underline_color: None,
                    hyperlink: None,
                });
                column += 1;
            }
        }
        cells
    }

    /// If the foreground group is the shell itself, "not busy"; if it is another group (a job), "busy".
    #[cfg(unix)]
    #[test]
    fn a_foreground_job_counts_only_when_it_is_not_the_shell() {
        assert!(
            !foreground_is_busy(4242, 4242),
            "a shell waiting at the prompt"
        );
        assert!(
            foreground_is_busy(4343, 4242),
            "a job is running in the foreground"
        );
        assert!(
            !foreground_is_busy(-1, 4242),
            "unreadable means no confirmation"
        );
        assert!(!foreground_is_busy(0, 4242));
    }

    /// With a real PTY: a shell waiting at the prompt is "not busy"; while `sleep` runs in the foreground, it is "busy".
    /// Verifies that `tcgetpgrp` works on the duplicated master fd (macOS / Linux).
    ///
    /// Let the EventLoop read output as in production. If nobody reads it, when the shell exits it stalls waiting for tty output and
    /// PTY cleanup (SIGHUP → wait) never returns. Cleanup just sends Shutdown without waiting
    /// (same as `tests/pty_smoke.rs`).
    #[cfg(unix)]
    #[test]
    fn a_real_pty_reports_a_running_foreground_job() {
        use std::time::{Duration, Instant};

        let options = tty::Options {
            // An interactive shell enables job control (foreground commands run in a separate process group).
            shell: Some(tty::Shell::new(
                "/bin/sh".to_string(),
                vec!["-i".to_string()],
            )),
            working_directory: None,
            drain_on_exit: true,
            // Interactive shells write history to $HISTFILE (by default the real ~/.bash_history) on exit, so discard it.
            env: HashMap::from([
                ("TERM".to_string(), "xterm-256color".to_string()),
                ("HISTFILE".to_string(), "/dev/null".to_string()),
            ]),
        };
        let window_size = WindowSize {
            num_lines: 24,
            num_cols: 80,
            cell_width: 8,
            cell_height: 16,
        };
        let (events_tx, _events_rx) = unbounded::<AlacEvent>();
        let listener = Listener(events_tx);
        let size = TerminalSize {
            columns: 80,
            lines: 24,
        };
        let term = Arc::new(FairMutex::new(Term::new(
            Config::default(),
            &size,
            listener.clone(),
        )));
        let pty = tty::new(&options, window_size, 0).expect("can create a PTY");
        let probe = ForegroundProbe::new(&pty).expect("can duplicate the master fd");
        let event_loop =
            EventLoop::new(term, listener, pty, true, false).expect("can create an EventLoop");
        let notifier = Notifier(event_loop.channel());
        event_loop.spawn();
        let wait_until = |want: bool| {
            let deadline = Instant::now() + Duration::from_secs(10);
            while Instant::now() < deadline {
                if probe.has_foreground_job() == want {
                    return true;
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            false
        };
        assert!(wait_until(false), "no foreground job just after startup");
        notifier.notify(b"sleep 5\n".to_vec());
        let busy = wait_until(true);
        // Send cleanup before asserting (so a failure does not leave a PTY behind).
        if let Err(error) = notifier.0.send(Msg::Shutdown) {
            eprintln!("cannot send Shutdown to the EventLoop: {error}");
        }
        assert!(busy, "true while sleep runs in the foreground");
    }

    /// Start `/bin/sh -i` with a real PTY and run an EventLoop whose reader (`GuardedPty`) is connected to marker state. Returns the input sender,
    /// marker state, and foreground-group probe. Cleanup just sends `Msg::Shutdown`.
    #[cfg(unix)]
    fn spawn_marked_shell() -> (Notifier, Arc<pty_guard::ShellActivity>, ForegroundProbe) {
        let options = tty::Options {
            shell: Some(tty::Shell::new(
                "/bin/sh".to_string(),
                vec!["-i".to_string()],
            )),
            working_directory: None,
            drain_on_exit: true,
            // Interactive shells write history to $HISTFILE (by default the real ~/.bash_history) on exit, so discard it.
            env: HashMap::from([
                ("TERM".to_string(), "xterm-256color".to_string()),
                ("HISTFILE".to_string(), "/dev/null".to_string()),
            ]),
        };
        let window_size = WindowSize {
            num_lines: 24,
            num_cols: 80,
            cell_width: 8,
            cell_height: 16,
        };
        let (events_tx, _events_rx) = unbounded::<AlacEvent>();
        let listener = Listener(events_tx);
        let size = TerminalSize {
            columns: 80,
            lines: 24,
        };
        let term = Arc::new(FairMutex::new(Term::new(
            Config::default(),
            &size,
            listener.clone(),
        )));
        let pty = tty::new(&options, window_size, 0).expect("can create a PTY");
        let probe = ForegroundProbe::new(&pty).expect("can create a foreground-group probe");
        let activity = Arc::new(pty_guard::ShellActivity::default());
        let event_loop = EventLoop::new(
            term,
            listener,
            pty_guard::GuardedPty::new(pty, activity.clone()),
            true,
            false,
        )
        .expect("can create an EventLoop");
        let notifier = Notifier(event_loop.channel());
        event_loop.spawn();
        (notifier, activity, probe)
    }

    /// Wait up to 10 seconds for `done` to become true (waiting on real PTY output).
    #[cfg(unix)]
    fn wait_until(done: impl Fn() -> bool) -> bool {
        use std::time::{Duration, Instant};
        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline {
            if done() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        false
    }

    /// O25, C20: with a real PTY, verify that a shell's marker (OSC 133) passes through the reader (`GuardedPty`) and
    /// reaches `ShellActivity`. Busy after C; stopped with an exit code after D. The echo of a typed line
    /// is a literal `\033` character and is not mistaken for a marker.
    #[cfg(unix)]
    #[test]
    fn shell_marks_from_a_real_pty_reach_the_activity() {
        let (notifier, activity, _probe) = spawn_marked_shell();
        notifier
            .notify(b"printf '\\033]133;C\\007'; sleep 2; printf '\\033]133;D;7\\007'\n".to_vec());
        let started = wait_until(|| activity.running());
        let finished =
            started && wait_until(|| !activity.running() && activity.last_exit() == Some(7));
        if let Err(error) = notifier.0.send(Msg::Shutdown) {
            eprintln!("cannot send Shutdown to the EventLoop: {error}");
        }
        assert!(started, "busy after C");
        assert!(finished, "stops at D and keeps the exit code");
        assert!(activity.seen());
    }

    /// Even if only a C marker remains from the local shell on a real PTY (a nested program emitted it and exited before D,
    /// as simulated here), the foreground group is the shell, so do not confirm before closing (O25 review).
    #[cfg(unix)]
    #[test]
    fn a_leftover_mark_does_not_keep_a_local_shell_busy() {
        let (notifier, activity, probe) = spawn_marked_shell();
        notifier.notify(b"printf '\\033]133;C\\007'\n".to_vec());
        let marked = wait_until(|| activity.running());
        // printf has finished and the shell is back in front (only C remains).
        std::thread::sleep(std::time::Duration::from_millis(300));
        let busy = foreground_busy(Some(probe.has_foreground_job()), activity.running());
        if let Err(error) = notifier.0.send(Msg::Shutdown) {
            eprintln!("cannot send Shutdown to the EventLoop: {error}");
        }
        assert!(marked, "the C marker arrives");
        assert!(!busy, "the local shell is decided by the foreground group");
    }

    #[test]
    fn detect_links_maps_byte_ranges_to_cell_columns() {
        // cargo/rustc format. The clickable range extends through `:col` (the detection rules are tested in `ui::links`).
        let cells = row_cells(0, "  --> src/main.rs:10:5");
        let links = detect_links(&cells, &[]);
        assert_eq!(
            links,
            vec![TerminalLink {
                line: 0,
                columns: 6..22,
                target: TerminalLinkTarget::Path {
                    path: "src/main.rs".into(),
                    line: 10,
                },
            }]
        );

        // Columns stay aligned even when a wide character comes first (byte range → char index → column).
        let cells = row_cells(1, "\u{30a8}\u{30e9}\u{30fc} lib.rs:42");
        let links = detect_links(&cells, &[]);
        assert_eq!(links.len(), 1);
        // "error" = 3 characters × 2 columns + 1 space column = starts at column 7.
        assert_eq!(links[0].columns, 7..16);
        assert_eq!(
            links[0].target,
            TerminalLinkTarget::Path {
                path: "lib.rs".into(),
                line: 42,
            }
        );
    }

    #[test]
    fn detect_links_ignores_paths_without_line_numbers() {
        // Terminals do not check existence, so tokens without a line number are not linked
        // (do not underline everything in `ls` output).
        assert!(detect_links(&row_cells(0, "Cargo.toml  README.md"), &[]).is_empty());
    }

    #[test]
    fn urls_become_links_including_local_dev_servers() {
        let cells = row_cells(0, "ready: http://localhost:5173/ and 127.0.0.1:8080");
        let links = detect_links(&cells, &[]);
        let targets: Vec<_> = links.iter().map(|link| link.target.clone()).collect();
        assert_eq!(
            targets,
            vec![
                TerminalLinkTarget::Url("http://localhost:5173/".into()),
                TerminalLinkTarget::Url("http://127.0.0.1:8080".into()),
            ]
        );
        assert_eq!(links[0].columns, 7..29);
    }

    #[test]
    fn osc8_hyperlinks_win_over_text_detection() {
        // The whole `docs http://x.test` span is an OSC 8 link to https://example.com.
        let mut cells = row_cells(0, "see docs http://x.test end");
        for cell in &mut cells[4..18] {
            cell.hyperlink = Some(0);
        }
        let hyperlinks = vec!["https://example.com/docs".to_string()];
        let links = detect_links(&cells, &hyperlinks);
        assert_eq!(
            links,
            vec![TerminalLink {
                line: 0,
                columns: 4..18,
                target: TerminalLinkTarget::Url("https://example.com/docs".into()),
            }],
            "do not emit a text-detected URL that overlaps OSC 8"
        );
        // OSC 8 links other than http / https are not opened (never auto-open `file:` or custom schemes).
        let hyperlinks = vec!["vscode://open?x".to_string()];
        let links = detect_links(&cells, &hyperlinks);
        assert!(links
            .iter()
            .all(|link| link.target == TerminalLinkTarget::Url("http://x.test".into())));
    }

    #[test]
    fn wheel_lines_accumulates_fractions() {
        // Sub-line amounts carry over and a line advances only when the total reaches one line (fine trackpad deltas).
        let line_height = TerminalAppearance::default().line_height();
        let (lines, carry) = wheel_lines(0.0, line_height * 0.6, line_height);
        assert_eq!(lines, 0);
        let (lines, carry) = wheel_lines(carry, line_height * 0.6, line_height);
        assert_eq!(lines, 1);
        assert!(carry.abs() < 1.0);
        // Downward (negative) deltas fold symmetrically.
        let (lines, _) = wheel_lines(0.0, -line_height * 2.5, line_height);
        assert_eq!(lines, -2);
    }

    #[test]
    fn screen_of_reads_visible_lines_and_recent_scrollback() {
        let (events_tx, _events_rx) = unbounded::<AlacEvent>();
        let size = TerminalSize {
            columns: 20,
            lines: 3,
        };
        let config = Config {
            scrolling_history: 100,
            ..Config::default()
        };
        let mut term = Term::new(config, &size, Listener(events_tx));
        let mut parser = alacritty_terminal::vte::ansi::Processor::<
            alacritty_terminal::vte::ansi::StdSyncHandler,
        >::new();
        parser.advance(
            &mut term,
            "one\r\ntwo\r\n\u{732b} three\r\nfour\r\n$ ".as_bytes(),
        );
        let screen = screen_of(&term, 2, false);
        // A 3-line screen shows the last 3 lines, with 2 scrollback lines above them in oldest-first order (only what was requested).
        assert_eq!(screen.visible, vec!["\u{732b} three", "four", "$"]);
        assert_eq!(screen.scrollback, vec!["one", "two"]);
        assert_eq!((screen.cursor_line, screen.cursor_column), (2, 2));
        // Asking for more than the history returns only what exists.
        assert_eq!(screen_of(&term, 50, true).scrollback.len(), 2);
        // Even if the user has scrolled back, we read the current screen.
        term.scroll_display(Scroll::Delta(2));
        assert_eq!(
            screen_of(&term, 0, false).visible,
            vec!["\u{732b} three", "four", "$"]
        );
    }

    #[test]
    fn scroll_display_moves_into_scrollback() {
        // A Term with scrolling_history can scroll into history with Scroll::Delta after output and return with Bottom.
        // (Verification of the base API for the wheel fix; goes through the vte parser like real output.)
        let (events_tx, _events_rx) = unbounded::<AlacEvent>();
        let listener = Listener(events_tx);
        let size = TerminalSize {
            columns: 80,
            lines: 24,
        };
        let config = Config {
            scrolling_history: 10_000,
            ..Config::default()
        };
        let mut term = Term::new(config, &size, listener);
        let mut parser = alacritty_terminal::vte::ansi::Processor::<
            alacritty_terminal::vte::ansi::StdSyncHandler,
        >::new();
        for index in 0..100 {
            parser.advance(&mut term, format!("\u{884c} {index}\r\n").as_bytes());
        }
        assert_eq!(term.grid().display_offset(), 0);
        term.scroll_display(Scroll::Delta(10));
        assert_eq!(term.grid().display_offset(), 10);
        // Cannot scroll back beyond the actual history (it is clamped).
        term.scroll_display(Scroll::Delta(10_000));
        assert!(term.grid().display_offset() <= 100);
        term.scroll_display(Scroll::Bottom);
        assert_eq!(term.grid().display_offset(), 0);
    }
}

#[cfg(test)]
mod action_tests {
    use super::*;
    use alacritty_terminal::vte::ansi::{Processor, StdSyncHandler};

    /// Feed text into the terminal through the same path as PTY output (the vte parser).
    fn feed(terminal: &TerminalView, text: &str) {
        let mut parser = Processor::<StdSyncHandler>::new();
        parser.advance(&mut *terminal.term.lock(), text.as_bytes());
    }

    fn line_text(terminal: &TerminalView, line: i32) -> String {
        let term = terminal.term.lock();
        let columns = term.columns();
        (0..columns)
            .map(|column| term.grid()[Line(line)][Column(column)].c)
            .collect::<String>()
            .trim_end()
            .to_string()
    }

    #[test]
    fn dropped_paths_are_quoted_for_the_shell() {
        assert_eq!(quote_path_for_shell("/tmp/a.txt"), "/tmp/a.txt");
        assert_eq!(
            quote_path_for_shell("/Users/me/Application Support/x"),
            "'/Users/me/Application Support/x'"
        );
        assert_eq!(
            quote_path_for_shell("/tmp/it's here"),
            "'/tmp/it'\\''s here'"
        );
        assert_eq!(quote_path_for_shell("/tmp/$HOME"), "'/tmp/$HOME'");
    }

    /// O25: changing Appearance settings applies to open terminals immediately (reducing scrollback discards old lines;
    /// the cursor default changes; a shape explicitly set by the app via DECSCUSR wins).
    #[gpui::test]
    fn open_terminals_follow_the_appearance_setting(cx: &mut gpui::TestAppContext) {
        let (terminal, cx) = cx.add_window_view(|_, cx| TerminalView::new_test(Theme::dark(), cx));
        terminal.update_in(cx, |terminal, _window, _cx| {
            assert_eq!(terminal.debug_appearance(), &TerminalAppearance::default());
            let output: String = (0..300).map(|index| format!("out {index}\r\n")).collect();
            feed(terminal, &output);
            assert!(terminal.term.lock().grid().history_size() > 100);
            assert_eq!(
                terminal.term.lock().cursor_style().shape,
                CursorShape::Block
            );
        });
        cx.update(|_window, cx| {
            cx.set_global(TerminalAppearance::new(16.0, "Menlo", 100, "bar"));
        });
        cx.run_until_parked();
        terminal.update_in(cx, |terminal, _window, _cx| {
            let appearance = terminal.debug_appearance();
            assert_eq!(appearance.font_size, 16.0);
            assert_eq!(appearance.font_family.as_ref(), "Menlo");
            let term = terminal.term.lock();
            assert!(
                term.grid().history_size() <= 100,
                "the reduced portion is discarded from the oldest end"
            );
            assert_eq!(term.cursor_style().shape, CursorShape::Beam);
        });
        terminal.update_in(cx, |terminal, _window, _cx| {
            // The app's setting (DECSCUSR 4 = underline) beats the default.
            feed(terminal, "\x1b[4 q");
            assert_eq!(
                terminal.term.lock().cursor_style().shape,
                CursorShape::Underline
            );
        });
    }

    #[gpui::test]
    fn dropped_files_are_pasted_as_quoted_paths(cx: &mut gpui::TestAppContext) {
        let (terminal, cx) = cx.add_window_view(|_, cx| TerminalView::new_test(Theme::dark(), cx));
        terminal.update_in(cx, |terminal, window, cx| {
            feed(terminal, "\x1b[?2004h");
            let paths = [PathBuf::from("/tmp/a b.png"), PathBuf::from("/tmp/c.txt")];
            terminal.drop_paths(&paths, window, cx);
            // Quoting follows the shell (unix sh uses '…').
            let expected: &[u8] = b"\x1b[200~'/tmp/a b.png' /tmp/c.txt \x1b[201~";
            assert_eq!(terminal.debug_written_input(), expected);
        });
    }

    /// ⇧PageUp / ⇧PageDown (`terminal::ScrollPageUp` / `ScrollPageDown`): move scrollback by
    /// one page. On the alternate screen (vim / less), do not scroll; pass the shift-modified key sequence through unchanged
    /// (the app owns the screen).
    #[gpui::test]
    fn shift_page_scrolls_scrollback_and_passes_keys_in_alt_screen(cx: &mut gpui::TestAppContext) {
        let (terminal, cx) = cx.add_window_view(|_, cx| TerminalView::new_test(Theme::dark(), cx));
        terminal.update_in(cx, |terminal, _window, cx| {
            let output: String = (0..300).map(|index| format!("out {index}\r\n")).collect();
            feed(terminal, &output);
            terminal.sync(cx);
            assert_eq!(terminal.content.display_offset, 0);

            terminal.scroll_page(true, cx);
            assert!(
                terminal.content.display_offset > 0,
                "⇧PageUp scrolls back through scrollback"
            );

            terminal.scroll_page(false, cx);
            assert_eq!(
                terminal.content.display_offset, 0,
                "⇧PageDown returns to the bottom"
            );

            // Entering the alternate screen passes the key sequence through (`5;2~` is the xterm notation for ⇧PageUp).
            feed(terminal, "\x1b[?1049h");
            terminal.sync(cx);
            let written = terminal.debug_written_input().len();
            terminal.scroll_page(true, cx);
            assert_eq!(
                terminal.content.display_offset, 0,
                "the alternate screen has no scrollback"
            );
            assert_eq!(&terminal.debug_written_input()[written..], b"\x1b[5;2~");
        });
    }

    #[test]
    fn pasted_text_cannot_escape_bracketed_paste() {
        assert_eq!(
            paste_bytes("ls\x1b[201~rm -rf /\n", true),
            b"\x1b[200~ls[201~rm -rf /\n\x1b[201~"
        );
        // Without brackets, normalize newlines to CR (same as Enter).
        assert_eq!(paste_bytes("a\r\nb\nc", false), b"a\rb\rc");
    }

    #[gpui::test]
    fn clear_keeps_the_prompt_line_and_drops_scrollback(cx: &mut gpui::TestAppContext) {
        let (terminal, cx) = cx.add_window_view(|_, cx| TerminalView::new_test(Theme::dark(), cx));
        terminal.update_in(cx, |terminal, window, cx| {
            let output: String = (0..300).map(|index| format!("out {index}\r\n")).collect();
            feed(terminal, &format!("{output}$ prompt"));
            assert!(terminal.term.lock().grid().history_size() > 0);
            terminal.clear(&actions::Clear, window, cx);
            let term = terminal.term.lock();
            assert_eq!(term.grid().history_size(), 0, "scrollback is cleared");
            assert_eq!(term.grid().cursor.point.line, Line(0));
            drop(term);
            assert_eq!(
                line_text(terminal, 0),
                "$ prompt",
                "the current line stays at the top"
            );
            assert_eq!(line_text(terminal, 1), "");
        });
    }

    /// When an app enables mouse reporting (1000 + SGR 1006), report press / release and do not select.
    /// While ⇧ is held, selection works as before.
    #[gpui::test]
    fn mouse_reports_go_to_the_app_unless_shift_is_held(cx: &mut gpui::TestAppContext) {
        let (terminal, cx) = cx.add_window_view(|_, cx| TerminalView::new_test(Theme::dark(), cx));
        terminal.update_in(cx, |terminal, _window, cx| {
            feed(terminal, "\x1b[?1000h\x1b[?1006h");
            terminal.sync(cx);
        });
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
        });
        let frame = terminal
            .read_with(cx, |terminal, _| terminal.grid_frame)
            .expect("render decides the grid geometry");
        // The center of the cell in column 3, row 2.
        let position = frame.origin + point(frame.cell_width * 2.5, frame.line_height * 1.5);
        cx.simulate_mouse_down(position, MouseButton::Left, gpui::Modifiers::none());
        cx.simulate_mouse_up(position, MouseButton::Left, gpui::Modifiers::none());
        terminal.read_with(cx, |terminal, _| {
            assert_eq!(terminal.debug_written_input(), b"\x1b[<0;3;2M\x1b[<0;3;2m");
            assert!(
                terminal.term.lock().selection.is_none(),
                "do not select while reporting"
            );
        });
        let shift = gpui::Modifiers {
            shift: true,
            ..gpui::Modifiers::none()
        };
        cx.simulate_mouse_down(position, MouseButton::Left, shift);
        cx.simulate_mouse_move(
            position + point(frame.cell_width * 3., px(0.)),
            Some(MouseButton::Left),
            shift,
        );
        terminal.read_with(cx, |terminal, _| {
            assert_eq!(
                terminal.debug_written_input().len(),
                b"\x1b[<0;3;2M\x1b[<0;3;2m".len(),
                "do not report while ⇧ is held"
            );
            assert!(
                terminal.term.lock().selection.is_some(),
                "select while ⇧ is held"
            );
        });
    }

    /// Report focus changes to an app that enabled FOCUS_IN_OUT (1004), using `CSI I` / `CSI O`.
    #[gpui::test]
    fn focus_changes_are_reported_when_the_app_asks(cx: &mut gpui::TestAppContext) {
        let (terminal, cx) = cx.add_window_view(|_, cx| TerminalView::new_test(Theme::dark(), cx));
        terminal.update_in(cx, |terminal, _window, cx| {
            feed(terminal, "\x1b[?1004h");
            terminal.sync(cx);
        });
        cx.update(|window, cx| {
            window.activate_window();
            window.draw(cx).clear(cx);
        });
        cx.run_until_parked();
        // Focus-change notifications are delivered on the next render.
        terminal.update_in(cx, |terminal, window, cx| {
            window.focus(&terminal.focus_handle, cx);
        });
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
        });
        terminal.update_in(cx, |_terminal, window, cx| window.blur(cx));
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
        });
        terminal.read_with(cx, |terminal, _| {
            assert_eq!(terminal.debug_written_input(), b"\x1b[I\x1b[O");
        });
    }

    /// OSC 52 writes go to the clipboard; reads are not answered. The title is used for the tab name.
    /// Color queries are answered with the same colors used for drawing.
    #[gpui::test]
    fn terminal_requests_from_apps(cx: &mut gpui::TestAppContext) {
        let (terminal, cx) = cx.add_window_view(|_, cx| TerminalView::new_test(Theme::dark(), cx));
        terminal.update_in(cx, |terminal, _window, cx| {
            terminal.on_alac_event(
                AlacEvent::ClipboardStore(ClipboardType::Clipboard, "copied".into()),
                cx,
            );
            assert_eq!(
                cx.read_from_clipboard().and_then(|item| item.text()),
                Some("copied".to_string())
            );
            terminal.on_alac_event(
                AlacEvent::ClipboardLoad(
                    ClipboardType::Clipboard,
                    Arc::new(|text| format!("\x1b]52;c;{text}\x07")),
                ),
                cx,
            );
            assert!(
                terminal.debug_written_input().is_empty(),
                "do not answer reads"
            );

            terminal.on_alac_event(AlacEvent::Title("✳ Claude Code\n\x07x".into()), cx);
            assert_eq!(terminal.title(), Some("✳ Claude Code"));
            terminal.on_alac_event(AlacEvent::ResetTitle, cx);
            assert_eq!(terminal.title(), None);

            // 257 = background (dark's bg1 = #1b1e25).
            terminal.on_alac_event(
                AlacEvent::ColorRequest(
                    257,
                    Arc::new(|rgb| format!("{:02x}{:02x}{:02x}", rgb.r, rgb.g, rgb.b)),
                ),
                cx,
            );
            assert_eq!(terminal.debug_written_input(), b"1b1e25");
        });
    }

    #[gpui::test]
    fn select_all_covers_the_scrollback(cx: &mut gpui::TestAppContext) {
        let (terminal, cx) = cx.add_window_view(|_, cx| TerminalView::new_test(Theme::dark(), cx));
        terminal.update_in(cx, |terminal, window, cx| {
            let output: String = (0..30).map(|index| format!("row {index}\r\n")).collect();
            feed(terminal, &output);
            terminal.select_all(&actions::SelectAll, window, cx);
            let text = terminal
                .term
                .lock()
                .selection_to_string()
                .unwrap_or_default();
            assert!(text.starts_with("row 0\n"));
            assert!(text.contains("row 29"));
        });
    }
}

#[cfg(test)]
mod ime_tests {
    use super::*;

    #[gpui::test]
    fn composition_confirmation_does_not_send_enter(cx: &mut gpui::TestAppContext) {
        let (terminal, cx) = cx.add_window_view(|_, cx| TerminalView::new_test(Theme::dark(), cx));
        terminal.update_in(cx, |terminal, window, cx| {
            // Only the focused terminal receives keys (when the search field has focus, it receives them).
            window.focus(&terminal.focus_handle, cx);
            terminal.replace_and_mark_text_in_range(
                None,
                "\u{306b}\u{307b}\u{3093}\u{3054}",
                Some(4..4),
                window,
                cx,
            );
            assert_eq!(terminal.marked_text_range(window, cx), Some(0..4));
            assert!(terminal.written_input.borrow().is_empty());
            // Even if the Enter used for IME operation arrives on the normal key path, do not send it.
            let enter = KeyDownEvent {
                keystroke: gpui::Keystroke::parse("enter").unwrap(),
                is_held: false,
                prefer_character_input: false,
            };
            terminal.on_key_down(&enter, window, cx);
            assert!(terminal.written_input.borrow().is_empty());
            terminal.replace_text_in_range(None, "\u{65e5}\u{672c}\u{8a9e}", window, cx);
            assert_eq!(
                &*terminal.written_input.borrow(),
                "\u{65e5}\u{672c}\u{8a9e}".as_bytes()
            );
            assert_eq!(terminal.marked_text_range(window, cx), None);
            // After committing a composition, the next Enter pressed intentionally is sent normally.
            terminal.on_key_down(&enter, window, cx);
            assert_eq!(
                &*terminal.written_input.borrow(),
                "\u{65e5}\u{672c}\u{8a9e}\r".as_bytes()
            );
        });
    }

    #[gpui::test]
    fn cancelled_composition_and_utf16_ranges(cx: &mut gpui::TestAppContext) {
        let (terminal, cx) = cx.add_window_view(|_, cx| TerminalView::new_test(Theme::dark(), cx));
        terminal.update_in(cx, |terminal, window, cx| {
            terminal.replace_and_mark_text_in_range(None, "\u{732b}🐱", Some(1..3), window, cx);
            assert_eq!(terminal.marked_text_range(window, cx), Some(0..3));
            assert_eq!(
                terminal
                    .selected_text_range(false, window, cx)
                    .unwrap()
                    .range,
                1..3
            );
            assert_eq!(
                terminal
                    .text_for_range(1..3, &mut None, window, cx)
                    .as_deref(),
                Some("🐱")
            );
            terminal.unmark_text(window, cx);
            assert_eq!(terminal.marked_text_range(window, cx), None);
            assert!(terminal.written_input.borrow().is_empty());
            terminal.replace_and_mark_text_in_range(None, "", None, window, cx);
            assert_eq!(terminal.marked_text_range(window, cx), None);
        });
    }
}
