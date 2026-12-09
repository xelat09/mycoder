//! Wraps the PTY read path and stops pushes before the kitty keyboard mode stack overflows.
//!
//! ## Why this is needed (a bug in alacritty_terminal 0.26.0)
//!
//! `Term::push_keyboard_mode` (`term/mod.rs` 1295-1296) calls `remove(0)` on the **title stack rather than the
//! keyboard stack** when the stack reaches its limit of 4096. If the title stack is empty, `Vec::remove` panics,
//! the PTY read thread dies (the terminal freezes and leaves a crash log). Emitting `CSI > 1 u` 4097 times is
//! enough to trigger it, so merely `cat`-ing a crafted file reproduces it (`tests::the_library_panics_without_the_guard`
//! proves this). Before kitty keyboard is enabled, pushes are ignored, so this path was closed.
//!
//!
//! ## The fix
//!
//! Run **the same vte parser in the shadow** ahead of the real parser (inside EventLoop, untouchable) to count
//! stack depth. For a push that exceeds the limit ([`STACK_LIMIT`]), rewrite the final byte `u` to `~`, turning it
//! into an unsupported but harmless sequence (`CSI > … ~`). A push is committed the moment the final `u` is read,
//! so if bytes are split at each `u` and fed to the shadow, the byte to rewrite is always in the chunk just read
//! (no need to undo a previous chunk).
//!
//! The shadow parser does not buffer synchronous updates (`CSI ? 2026 h`) either ([`NoSyncTimeout`]). The real parser
//! may buffer them but processes them in the same order in the end, so the order of push / pop / screen switches and the sequence of depths match.
//!
//! ## Shell marks (OSC 133, O25 / C20)
//!
//! The same read path also picks up shell command marks (OSC 133 and VS Code's OSC 633 A–D). The real parser silently
//! discards OSC 133, so this is the only place to observe it without modifying EventLoop. What we learn is whether
//! a command is running now and the last exit code ([`ShellActivity`]). This lets terminals that cannot inspect the
//! foreground process (Windows ConPTY, over SSH) check it before closing.
//! Marks are emitted by the shell (Oh My Posh shell integration, a custom precmd, etc. — see the manual).

use std::io;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use alacritty_terminal::event::{OnResize, WindowSize};
use alacritty_terminal::tty::{ChildEvent, EventedPty, EventedReadWrite};
use alacritty_terminal::vte::ansi::{
    Handler, KeyboardModes, NamedPrivateMode, PrivateMode, Processor, Timeout,
};
use polling::{Event, PollMode, Poller};

/// Push limit per screen. Real applications nest only a few levels, so this is generous and far below the library's
/// 4096. Pushes beyond it are dropped (the mode stays whatever was on top at the time).
pub(crate) const STACK_LIMIT: usize = 64;

/// The shadow parser does not buffer synchronous updates (it processes them immediately in arrival order).
#[derive(Default)]
struct NoSyncTimeout;

impl Timeout for NoSyncTimeout {
    fn set_timeout(&mut self, _duration: Duration) {}

    fn clear_timeout(&mut self) {}

    fn pending_timeout(&self) -> bool {
        false
    }
}

/// Handler called by the shadow parser. It mimics only the parts of `Term` relevant to stack depth using the same
/// rules (push / pop, stacks swapped when switching between main and alternate screen, cleared by RIS).
#[derive(Default)]
struct StackShadow {
    depth: usize,
    inactive_depth: usize,
    alternate_screen: bool,
    /// The last push exceeded the limit (the caller rewrites the final byte).
    rejected_push: bool,
}

impl StackShadow {
    fn swap_screens(&mut self) {
        std::mem::swap(&mut self.depth, &mut self.inactive_depth);
        self.alternate_screen = !self.alternate_screen;
    }
}

impl Handler for StackShadow {
    fn push_keyboard_mode(&mut self, _mode: KeyboardModes) {
        if self.depth >= STACK_LIMIT {
            self.rejected_push = true;
        } else {
            self.depth += 1;
        }
    }

    fn pop_keyboard_modes(&mut self, to_pop: u16) {
        self.depth = self.depth.saturating_sub(usize::from(to_pop));
    }

    fn set_private_mode(&mut self, mode: PrivateMode) {
        let swap = matches!(
            mode,
            PrivateMode::Named(NamedPrivateMode::SwapScreenAndSetRestoreCursor)
        );
        if swap && !self.alternate_screen {
            self.swap_screens();
        }
    }

    fn unset_private_mode(&mut self, mode: PrivateMode) {
        let swap = matches!(
            mode,
            PrivateMode::Named(NamedPrivateMode::SwapScreenAndSetRestoreCursor)
        );
        if swap && self.alternate_screen {
            self.swap_screens();
        }
    }

    fn reset_state(&mut self) {
        *self = Self::default();
    }
}

/// See PTY output before the real parser and neutralize only pushes that would overflow.
#[derive(Default)]
pub(crate) struct KeyboardStackGuard {
    parser: Processor<NoSyncTimeout>,
    shadow: StackShadow,
}

impl KeyboardStackGuard {
    /// Rewrite the chunk in place (length does not change).
    pub(crate) fn filter(&mut self, bytes: &mut [u8]) {
        let mut start = 0;
        while start < bytes.len() {
            let end = bytes[start..]
                .iter()
                .position(|&byte| byte == b'u')
                .map_or(bytes.len(), |offset| start + offset + 1);
            self.parser.advance(&mut self.shadow, &bytes[start..end]);
            if std::mem::take(&mut self.shadow.rejected_push) {
                bytes[end - 1] = b'~';
            }
            start = end;
        }
    }
}

/// Kinds of shell marks (OSC 133 / 633).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ShellMark {
    /// A: beginning of the prompt.
    PromptStart,
    /// B: end of the prompt (the user starts typing here).
    CommandStart,
    /// C: a command started running (output begins here).
    CommandExecuted,
    /// D: the command ended (with its exit code, if provided).
    CommandFinished(Option<i32>),
}

/// Value indicating that there is no exit code ([`ShellActivity::exit`]).
const NO_EXIT: i64 = i64::MIN;

/// State of the shell inside the terminal, learned from shell marks. Written by the PTY read thread and read by the screen side.
#[derive(Debug)]
pub(crate) struct ShellActivity {
    /// Whether a mark has been seen at least once (the shell emits OSC 133 / 633).
    seen: AtomicBool,
    /// A command is running (after C and before D or the next prompt, A / B).
    running: AtomicBool,
    /// Exit code of the most recently finished command ([`NO_EXIT`] = unknown).
    exit: AtomicI64,
}

impl Default for ShellActivity {
    fn default() -> Self {
        Self {
            seen: AtomicBool::new(false),
            running: AtomicBool::new(false),
            exit: AtomicI64::new(NO_EXIT),
        }
    }
}

impl ShellActivity {
    pub(crate) fn seen(&self) -> bool {
        self.seen.load(Ordering::Relaxed)
    }

    pub(crate) fn running(&self) -> bool {
        self.running.load(Ordering::Relaxed)
    }

    pub(crate) fn last_exit(&self) -> Option<i32> {
        i32::try_from(self.exit.load(Ordering::Relaxed)).ok()
    }

    pub(crate) fn apply(&self, mark: ShellMark) {
        self.seen.store(true, Ordering::Relaxed);
        match mark {
            // A new prompt appeared = the previous command has ended (some shells do not emit D).
            ShellMark::PromptStart | ShellMark::CommandStart => {
                self.running.store(false, Ordering::Relaxed);
            }
            ShellMark::CommandExecuted => self.running.store(true, Ordering::Relaxed),
            ShellMark::CommandFinished(code) => {
                self.running.store(false, Ordering::Relaxed);
                self.exit
                    .store(code.map_or(NO_EXIT, i64::from), Ordering::Relaxed);
            }
        }
    }
}

/// Upper bound on buffered OSC head bytes (enough for `133;D;<exit code>`; trailing arguments are discarded).
const OSC_HEAD_LIMIT: usize = 24;

/// A small state machine that picks up only OSC 133 / 633 marks from a byte stream. It continues across read chunk
/// boundaries. Other OSCs (links, clipboard, title, etc.) are skipped without buffering their contents.
#[derive(Default)]
pub(crate) struct ShellMarkScanner {
    state: MarkState,
    /// The first few bytes after `ESC ]`.
    head: Vec<u8>,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
enum MarkState {
    #[default]
    Ground,
    /// Read an ESC.
    Escape,
    /// After `ESC ]` (buffer the head while it might still be a mark).
    Osc,
    /// A non-mark OSC (skip to the end).
    OtherOsc,
    /// Read an ESC inside an OSC (if the next byte is `\`, that is ST = end). `relevant` = the OSC was a mark.
    OscEscape { relevant: bool },
}

impl ShellMarkScanner {
    /// Read `bytes` and pass each mark found to `on_mark` in order.
    pub(crate) fn scan(&mut self, bytes: &[u8], mut on_mark: impl FnMut(ShellMark)) {
        for &byte in bytes {
            self.state = match self.state {
                MarkState::Ground | MarkState::Escape if byte == 0x1b => MarkState::Escape,
                MarkState::Ground => MarkState::Ground,
                MarkState::Escape if byte == b']' => self.start_osc(),
                MarkState::Escape => MarkState::Ground,
                MarkState::Osc | MarkState::OtherOsc => match byte {
                    // Ended with BEL. CAN / SUB cancel.
                    0x07 => {
                        if self.state == MarkState::Osc {
                            self.finish(&mut on_mark);
                        }
                        MarkState::Ground
                    }
                    0x18 | 0x1a => MarkState::Ground,
                    0x1b => MarkState::OscEscape {
                        relevant: self.state == MarkState::Osc,
                    },
                    _ if self.state == MarkState::OtherOsc => MarkState::OtherOsc,
                    _ => {
                        if self.head.len() < OSC_HEAD_LIMIT {
                            self.head.push(byte);
                        }
                        if self.may_be_mark() {
                            MarkState::Osc
                        } else {
                            MarkState::OtherOsc
                        }
                    }
                },
                MarkState::OscEscape { relevant } => match byte {
                    b'\\' => {
                        if relevant {
                            self.finish(&mut on_mark);
                        }
                        MarkState::Ground
                    }
                    // The next sequence started before this one ended (the previous OSC is discarded).
                    b']' => self.start_osc(),
                    0x1b => MarkState::Escape,
                    _ => MarkState::Ground,
                },
            };
        }
    }

    fn start_osc(&mut self) -> MarkState {
        self.head.clear();
        MarkState::Osc
    }

    /// Whether the buffered head could still become a `133;` / `633;` mark.
    fn may_be_mark(&self) -> bool {
        [b"133;", b"633;"].iter().any(|prefix| {
            let length = self.head.len().min(prefix.len());
            self.head[..length] == prefix[..length]
        })
    }

    fn finish(&mut self, on_mark: &mut impl FnMut(ShellMark)) {
        if let Some(mark) = parse_shell_mark(&self.head) {
            on_mark(mark);
        }
        self.head.clear();
    }
}

/// Read an OSC payload (`133;A`, `133;D;1`, `633;C`, …) as a mark. Other kinds (`633;E`, etc.) give `None`.
fn parse_shell_mark(head: &[u8]) -> Option<ShellMark> {
    let rest = head
        .strip_prefix(b"133;")
        .or_else(|| head.strip_prefix(b"633;"))?;
    let (&kind, parameters) = rest.split_first()?;
    let parameters = match parameters {
        [] => None,
        [b';', parameters @ ..] => Some(parameters),
        // Something that is not one byte, such as `133;AB`, is not a mark.
        _ => return None,
    };
    match kind {
        b'A' => Some(ShellMark::PromptStart),
        b'B' => Some(ShellMark::CommandStart),
        b'C' => Some(ShellMark::CommandExecuted),
        b'D' => {
            let code = parameters.and_then(|parameters| {
                let first = parameters.split(|&byte| byte == b';').next()?;
                std::str::from_utf8(first).ok()?.parse::<i32>().ok()
            });
            Some(ShellMark::CommandFinished(code))
        }
        _ => None,
    }
}

/// A PTY that wraps [`KeyboardStackGuard`] and mirrors shell marks into [`ShellActivity`]. Everything other than
/// reading (writing, registration, resize, child exit) passes through unchanged.
pub(crate) struct GuardedPty<P> {
    pty: P,
    guard: KeyboardStackGuard,
    marks: ShellMarkScanner,
    activity: Arc<ShellActivity>,
}

impl<P> GuardedPty<P> {
    pub(crate) fn new(pty: P, activity: Arc<ShellActivity>) -> Self {
        Self {
            pty,
            guard: KeyboardStackGuard::default(),
            marks: ShellMarkScanner::default(),
            activity,
        }
    }
}

impl<P: EventedReadWrite> io::Read for GuardedPty<P> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let count = self.pty.reader().read(buffer)?;
        self.guard.filter(&mut buffer[..count]);
        let activity = &self.activity;
        self.marks
            .scan(&buffer[..count], |mark| activity.apply(mark));
        Ok(count)
    }
}

impl<P: EventedReadWrite> EventedReadWrite for GuardedPty<P> {
    type Reader = Self;
    type Writer = P::Writer;

    unsafe fn register(
        &mut self,
        poll: &Arc<Poller>,
        interest: Event,
        mode: PollMode,
    ) -> io::Result<()> {
        // SAFETY: delegate registration of the wrapped PTY as-is. The registered source is owned by the wrapped PTY
        // and lives as long as this value, so the caller's (EventLoop's) guarantee holds unchanged.
        unsafe { self.pty.register(poll, interest, mode) }
    }

    fn reregister(
        &mut self,
        poll: &Arc<Poller>,
        interest: Event,
        mode: PollMode,
    ) -> io::Result<()> {
        self.pty.reregister(poll, interest, mode)
    }

    fn deregister(&mut self, poll: &Arc<Poller>) -> io::Result<()> {
        self.pty.deregister(poll)
    }

    fn reader(&mut self) -> &mut Self::Reader {
        self
    }

    fn writer(&mut self) -> &mut Self::Writer {
        self.pty.writer()
    }
}

impl<P: EventedPty> EventedPty for GuardedPty<P> {
    fn next_child_event(&mut self) -> Option<ChildEvent> {
        self.pty.next_child_event()
    }
}

impl<P: OnResize> OnResize for GuardedPty<P> {
    fn on_resize(&mut self, window_size: WindowSize) {
        self.pty.on_resize(window_size);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alacritty_terminal::event::VoidListener;
    use alacritty_terminal::grid::Dimensions;
    use alacritty_terminal::term::{Config, Term, TermMode};

    struct Size;

    impl Dimensions for Size {
        fn total_lines(&self) -> usize {
            24
        }
        fn screen_lines(&self) -> usize {
            24
        }
        fn columns(&self) -> usize {
            80
        }
    }

    fn kitty_term() -> Term<VoidListener> {
        let config = Config {
            kitty_keyboard: true,
            ..Config::default()
        };
        Term::new(config, &Size, VoidListener)
    }

    fn pushes(count: usize) -> Vec<u8> {
        b"\x1b[>1u".repeat(count)
    }

    fn marks(chunks: &[&[u8]]) -> Vec<ShellMark> {
        let mut scanner = ShellMarkScanner::default();
        let mut found = Vec::new();
        for chunk in chunks {
            scanner.scan(chunk, |mark| found.push(mark));
        }
        found
    }

    /// O25/C20: pick up OSC 133 / 633 A–D whether terminated by BEL or ST and even when split across read chunks.
    #[test]
    fn shell_marks_are_found_in_the_byte_stream() {
        assert_eq!(
            marks(&[b"\x1b]133;A\x07$ \x1b]133;B\x07ls\r\n\x1b]133;C\x07a b\r\n\x1b]133;D;0\x07"]),
            [
                ShellMark::PromptStart,
                ShellMark::CommandStart,
                ShellMark::CommandExecuted,
                ShellMark::CommandFinished(Some(0)),
            ]
        );
        // Works with one-byte-at-a-time delivery, ST (ESC \) termination, and VS Code's 633.
        let split: Vec<&[u8]> = b"\x1b]633;C\x1b\\\x1b]133;D;127\x1b\\".chunks(1).collect();
        assert_eq!(
            marks(&split),
            [
                ShellMark::CommandExecuted,
                ShellMark::CommandFinished(Some(127))
            ]
        );
        // Trailing arguments (fish / kitty `;click_events=1`, etc.) are ignored. Some D marks have no exit code.
        assert_eq!(
            marks(&[
                b"\x1b]133;A;click_events=1;aid=1234567890abcdef\x07",
                b"\x1b]133;D\x07",
                b"\x1b]133;D;;aid=1\x07",
            ]),
            [
                ShellMark::PromptStart,
                ShellMark::CommandFinished(None),
                ShellMark::CommandFinished(None),
            ]
        );
    }

    /// Do not pick up other OSCs (title, link, long clipboard) or non-mark 133 sequences. Also do not mistakenly pick
    /// up sequences canceled mid-way (CAN) or ones where the next OSC started before this one ended.
    #[test]
    fn other_sequences_are_not_taken_for_shell_marks() {
        let clipboard = [b"\x1b]52;c;".as_slice(), &[b'Q'; 10_000], b"\x07"].concat();
        assert_eq!(
            marks(&[
                b"\x1b]0;133;C\x07",
                b"\x1b]8;;https://example.com/133;C\x1b\\link\x1b]8;;\x1b\\",
                &clipboard,
                b"\x1b]133;E;ls\x07\x1b]633;P;Cwd=/tmp\x07\x1b]133;AB\x07",
                b"\x1b]133;C\x18",
                b"133;C\x07 plain text \x07",
            ]),
            []
        );
        // If the next OSC starts before this one ends, discard the previous and read the new one.
        assert_eq!(
            marks(&[b"\x1b]133;C\x1b]133;D;2\x07"]),
            [ShellMark::CommandFinished(Some(2))]
        );
        let mut scanner = ShellMarkScanner::default();
        scanner.scan(&clipboard, |_| {});
        assert!(
            scanner.head.len() <= OSC_HEAD_LIMIT,
            "do not buffer long OSCs"
        );
    }

    /// Running after C, stopped at D or the next prompt. Exit code comes from D.
    #[test]
    fn shell_activity_follows_the_marks() {
        let activity = ShellActivity::default();
        assert!(!activity.seen() && !activity.running());
        assert_eq!(activity.last_exit(), None);
        activity.apply(ShellMark::CommandExecuted);
        assert!(activity.seen() && activity.running());
        activity.apply(ShellMark::CommandFinished(Some(3)));
        assert!(!activity.running());
        assert_eq!(activity.last_exit(), Some(3));
        activity.apply(ShellMark::CommandExecuted);
        activity.apply(ShellMark::PromptStart);
        assert!(
            !activity.running(),
            "a shell that emits no D is still stopped at the next prompt"
        );
        activity.apply(ShellMark::CommandFinished(None));
        assert_eq!(activity.last_exit(), None);
    }

    /// Proof of the library bug. **If this test fails (meaning the library fixed it), the guard can be removed.**
    #[test]
    #[should_panic(expected = "removal index")]
    fn the_library_panics_without_the_guard() {
        let mut term = kitty_term();
        let mut parser: Processor = Processor::new();
        parser.advance(&mut term, &pushes(4097));
    }

    #[test]
    fn the_guard_keeps_the_stack_bounded() {
        let mut term = kitty_term();
        let mut parser: Processor = Processor::new();
        let mut guard = KeyboardStackGuard::default();
        let mut bytes = pushes(10_000);
        guard.filter(&mut bytes);
        parser.advance(&mut term, &bytes);
        // Pushes up to the limit take effect (the mode stays at the last accepted push).
        assert!(term.mode().contains(TermMode::DISAMBIGUATE_ESC_CODES));
        // Number of discarded pushes: 10_000 - limit.
        let rejected = bytes.windows(4).filter(|window| *window == b"[>1~").count();
        assert_eq!(rejected, 10_000 - STACK_LIMIT);
    }

    #[test]
    fn sequences_split_across_reads_are_still_counted() {
        let mut term = kitty_term();
        let mut parser: Processor = Processor::new();
        let mut guard = KeyboardStackGuard::default();
        // Even with one byte at a time (`ESC [ >` and `u` arriving in separate reads), stopping at the limit works.
        for mut byte in pushes(5_000).into_iter().map(|byte| [byte]) {
            guard.filter(&mut byte);
            parser.advance(&mut term, &byte);
        }
        assert!(term.mode().contains(TermMode::DISAMBIGUATE_ESC_CODES));
    }

    #[test]
    fn ordinary_push_and_pop_pass_through_untouched() {
        let mut term = kitty_term();
        let mut parser: Processor = Processor::new();
        let mut guard = KeyboardStackGuard::default();
        let original = b"hello \x1b[>1u world \x1b[<u done".to_vec();
        let mut bytes = original.clone();
        guard.filter(&mut bytes);
        assert_eq!(bytes, original, "no byte changes within the limit");
        parser.advance(&mut term, &bytes[..11]);
        assert!(term.mode().contains(TermMode::DISAMBIGUATE_ESC_CODES));
        parser.advance(&mut term, &bytes[11..]);
        assert!(!term.mode().intersects(TermMode::KITTY_KEYBOARD_PROTOCOL));
    }

    #[test]
    fn each_screen_has_its_own_stack() {
        let mut guard = KeyboardStackGuard::default();
        // Fill the main screen to the limit → the alternate screen (1049h) has a separate stack so it can fill → returning finds the main screen full.
        let mut main = pushes(STACK_LIMIT);
        guard.filter(&mut main);
        let mut alternate = [b"\x1b[?1049h".as_slice(), &pushes(1)].concat();
        guard.filter(&mut alternate);
        assert!(
            alternate.ends_with(b"[>1u"),
            "pushes on the alternate screen are accepted"
        );
        let mut back = [b"\x1b[?1049l".as_slice(), &pushes(1)].concat();
        guard.filter(&mut back);
        assert!(back.ends_with(b"[>1~"), "the main screen stays full");
        // RIS (ESC c) clears both.
        let mut reset = [b"\x1bc".as_slice(), &pushes(1)].concat();
        guard.filter(&mut reset);
        assert!(reset.ends_with(b"[>1u"));
    }
}
