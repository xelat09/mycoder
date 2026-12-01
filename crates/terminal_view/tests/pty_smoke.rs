//! PTY smoke test (WINDOWS-PORT.md §W4).
//!
//! **Without going through the UI at all**, checks whether `alacritty_terminal`'s PTY + EventLoop
//! actually work on this platform (whether a shell starts and the output of a written command reaches `Term`).
//!
//! ## Why this is needed
//!
//! On 2026-08-23, we hit a state on Windows where "the terminal dock opens but its contents are completely black".
//! `powershell.exe` was alive as a child process, so we could not tell **whether the PTY was at fault or the foreground rendering**,
//! and burned a lot of time. If this test is green, **the PTY is innocent** and the suspect is
//! immediately the `TerminalView` pump (`Wakeup` → `sync`) side.
//!
//! The setup mirrors `TerminalView::new_with_shell` (`Config` / `WindowSize` / `EventLoop`).

use alacritty_terminal::event::{Event as AlacEvent, EventListener, Notify, WindowSize};
use alacritty_terminal::event_loop::{EventLoop, Msg, Notifier};
use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::sync::FairMutex;
use alacritty_terminal::term::{Config, Term};
use alacritty_terminal::tty;
use std::collections::HashMap;
use std::sync::mpsc::{channel, Sender};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Time allowed for PTY startup and the first output. First launch of PowerShell can take 1–3s.
const DEADLINE: Duration = Duration::from_secs(45);

/// Marker that signals success when it appears in the output. Use a word that won't collide with shell banners or prompts.
const MARKER: &str = "MYCODER_PTY_OK";

#[derive(Clone, Copy, PartialEq, Eq)]
struct Size {
    columns: usize,
    lines: usize,
}

impl Dimensions for Size {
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

struct Recorder(Sender<AlacEvent>);

impl EventListener for Recorder {
    fn send_event(&self, event: AlacEvent) {
        // Silently drop if the receiver has been folded (normal at test teardown).
        let _ = self.0.send(event);
    }
}

/// Shell to launch in the PTY on this platform. `None` means defer to `$SHELL` (alacritty's default).
fn shell_for_platform() -> Option<tty::Shell> {
    None
}

/// Flattens the visible area of `Term` into a single string.
fn visible_text(term: &Term<Recorder>) -> String {
    term.renderable_content()
        .display_iter
        .map(|indexed| indexed.cell.c)
        .collect()
}

#[test]
fn pty_starts_a_shell_and_delivers_its_output() {
    let size = Size {
        columns: 80,
        lines: 24,
    };
    let (events_tx, events_rx) = channel();
    let listener = Recorder(events_tx);
    let term = Arc::new(FairMutex::new(Term::new(
        Config::default(),
        &size,
        Recorder(listener.0.clone()),
    )));

    let mut env = HashMap::new();
    env.insert("TERM".to_string(), "xterm-256color".to_string());
    let options = tty::Options {
        shell: shell_for_platform(),
        working_directory: None,
        drain_on_exit: true,
        env,
        ..Default::default()
    };
    let window_size = WindowSize {
        num_lines: size.lines as u16,
        num_cols: size.columns as u16,
        cell_width: 8,
        cell_height: 16,
    };

    let pty = tty::new(&options, window_size, 0).expect("Could not create the PTY (ConPTY / posix_openpt)");
    let event_loop =
        EventLoop::new(term.clone(), listener, pty, true, false).expect("Could not create the EventLoop");
    let notifier = Notifier(event_loop.channel());
    let io_thread = event_loop.spawn();

    // Wait a bit for the shell to start and show a prompt before sending the command
    // (Writing during startup can be dropped by ConPTY).
    std::thread::sleep(Duration::from_millis(1500));
    notifier.notify(format!("echo {MARKER}\r\n").into_bytes());

    let deadline = Instant::now() + DEADLINE;
    let mut wakeups = 0_usize;
    let mut found = false;
    while Instant::now() < deadline {
        // When a Wakeup arrives (i.e. the PTY emitted something), peek at the screen.
        match events_rx.recv_timeout(Duration::from_millis(250)) {
            Ok(AlacEvent::Wakeup) => wakeups += 1,
            Ok(_) => {}
            Err(_) => {}
        }
        if visible_text(&term.lock()).contains(MARKER) {
            found = true;
            break;
        }
    }

    let screen = visible_text(&term.lock());
    // Just send Shutdown — **do not join**.
    //
    // On 2026-08-24, CI's test-macos hung on this `join()` (the other 5 jobs were green,
    // and the same test on Windows finished in 1.5s). Apparently **there is a path where the IO thread
    // does not exit while the shell is alive**, so join becomes an unbounded wait.
    // The point of the test is "does the PTY deliver output", not teardown, so just leave it.
    // Rust exits the remaining threads when the test binary's main returns, so it won't linger.
    let _ = notifier.0.send(Msg::Shutdown);
    drop(io_thread);

    assert!(
        found,
        "`{MARKER}` did not appear in the PTY output (Wakeup × {wakeups}).\n\
         The PTY itself is likely not working. Screen contents:\n{}",
        screen.trim_end()
    );
    assert!(
        wakeups > 0,
        "It appears on screen but no Wakeup ever arrived — the EventListener path is broken"
    );
}
