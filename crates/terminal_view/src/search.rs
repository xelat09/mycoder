//! Searching inside a terminal (⌘F).
//!
//! Uses alacritty's `RegexSearch` / `RegexIter` to search everything including scrollback, for the match count
//! and next/previous navigation. Matches in the visible area are painted on every render (`sync` re-searches only
//! the visible range, so positions do not drift while output streams). Global recounts are throttled while output keeps arriving ([`REFRESH_INTERVAL`]).
//!
//! The look matches the editor's ⌘F bar (workspace's `render_buffer_search_bar`) in size. No replace row.
//!
//! The input field is a proper one-line IME input (`EditorView::plain`, built like the settings search field or
//! the Todo add field, R12): Japanese conversion, paste, replace-selection, and cursor movement all work. Key
//! handling (gpui binds keymap actions first and falls back to `on_key_down` only when nobody handled the key):
//!
//! - ⏎ / ⇧⏎ = next / previous. Handled before the input field's newline (`editor::Newline` / `InsertNewline`). If
//!   delivered during conversion, do nothing — ⏎ during conversion only commits it
//! - esc = return to the position where the bar was opened and close (`editor::Cancel` flowing up from the field)
//! - Do not re-search while converting (while uncommitted characters exist). Search when committed
//! - Terminal's own bindings (⌘F, ⌘K, ⌘T, ⌘W, ⌘\) stay terminal bindings even inside the input field ([`intercept_terminal_keys`])

use std::time::Duration;

use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::index::{Column, Direction, Line, Point as AlacPoint};
use alacritty_terminal::term::search::{Match, RegexIter, RegexSearch};
use alacritty_terminal::term::Term;
use editor_view::EditorView;
use gpui::{
    div, prelude::*, px, Action, AnyElement, App, Context, Entity, Focusable, MouseButton,
    SharedString, Subscription, Window,
};
use ui::Tooltip;

use crate::{actions, TerminalView};

/// Upper limit on total matches. When exceeded, the count gets a `+` and the search stops.
const MAX_MATCHES: usize = 1000;

/// Interval for global recounts while output keeps arriving.
pub(crate) const REFRESH_INTERVAL: Duration = Duration::from_millis(200);

/// Input field font size (12px, same as the bar's count and placeholder).
const FIELD_FONT_SIZE: f32 = 12.0;

/// Search bar state. `None` = closed.
pub(crate) struct TerminalSearch {
    /// Input field (a proper IME-aware `EditorView::plain`).
    pub(crate) input: Entity<EditorView>,
    /// Term currently being searched (a copy of the input field; stays at the previous term until conversion commits).
    pub(crate) query: String,
    pub(crate) case_sensitive: bool,
    pub(crate) is_regex: bool,
    /// Regex built from the current term (`None` if the term is empty or invalid).
    pub(crate) regex: Option<RegexSearch>,
    /// All matches (top to bottom, at most [`MAX_MATCHES`]).
    pub(crate) matches: Vec<Match>,
    pub(crate) truncated: bool,
    /// Match currently viewed (index into `matches`).
    pub(crate) current: Option<usize>,
    /// Regex error.
    pub(crate) invalid: bool,
    /// Display position when opened (Esc returns here).
    pub(crate) saved_offset: usize,
    /// A recount has been scheduled for after output grows.
    pub(crate) refresh_scheduled: bool,
    /// Subscription to the input field (search on every keystroke) and receiver for terminal bindings. Both drop when it closes.
    _subscriptions: Vec<Subscription>,
}

impl TerminalSearch {
    fn new(
        input: Entity<EditorView>,
        query: String,
        saved_offset: usize,
        subscriptions: Vec<Subscription>,
    ) -> Self {
        Self {
            input,
            query,
            case_sensitive: false,
            is_regex: false,
            regex: None,
            matches: Vec::new(),
            truncated: false,
            current: None,
            invalid: false,
            saved_offset,
            refresh_scheduled: false,
            _subscriptions: subscriptions,
        }
    }

    /// Rebuild the regex from the term and toggles.
    pub(crate) fn rebuild_regex(&mut self) {
        self.invalid = false;
        self.regex = None;
        if self.query.is_empty() {
            return;
        }
        match RegexSearch::new(&search_pattern(
            &self.query,
            self.is_regex,
            self.case_sensitive,
        )) {
            Ok(regex) => self.regex = Some(regex),
            Err(_) => self.invalid = true,
        }
    }
}

/// Search term → alacritty regex. If it is not a regex, escape metacharacters. Case sensitivity comes from the toggle,
/// overriding alacritty's default of "case-sensitive if it contains uppercase" with an inline flag.
pub(crate) fn search_pattern(query: &str, is_regex: bool, case_sensitive: bool) -> String {
    let flag = if case_sensitive { "(?-i)" } else { "(?i)" };
    if is_regex {
        return format!("{flag}{query}");
    }
    let mut pattern = String::from(flag);
    for character in query.chars() {
        if matches!(
            character,
            '\\' | '.'
                | '+'
                | '*'
                | '?'
                | '('
                | ')'
                | '|'
                | '['
                | ']'
                | '{'
                | '}'
                | '^'
                | '$'
                | '#'
                | '&'
                | '-'
                | '~'
        ) {
            pattern.push('\\');
        }
        pattern.push(character);
    }
    pattern
}

/// Collect all matches (including scrollback) from the top.
pub(crate) fn find_all<T>(term: &Term<T>, regex: &mut RegexSearch) -> (Vec<Match>, bool) {
    let start = AlacPoint::new(term.topmost_line(), Column(0));
    let end = AlacPoint::new(term.bottommost_line(), term.last_column());
    let mut matches = Vec::new();
    for found in RegexIter::new(start, end, Direction::Right, term, regex) {
        if matches.len() == MAX_MATCHES {
            return (matches, true);
        }
        matches.push(found);
    }
    (matches, false)
}

/// Matches in the visible range (`display_offset` through `screen_lines` rows). Used for render highlighting.
pub(crate) fn find_visible<T>(term: &Term<T>, regex: &mut RegexSearch) -> Vec<Match> {
    let display_offset = term.grid().display_offset() as i32;
    let top = Line(-display_offset);
    let bottom = Line(term.screen_lines() as i32 - 1 - display_offset);
    let start = AlacPoint::new(top, Column(0));
    let end = AlacPoint::new(bottom, term.last_column());
    RegexIter::new(start, end, Direction::Right, term, regex)
        .take(MAX_MATCHES)
        .collect()
}

/// Match to view after a recount: the lowest one above the bottom of the visible range (closest to where you are
/// now). If none is above the bottom, use the first.
pub(crate) fn nearest_match(matches: &[Match], viewport_bottom: Line) -> Option<usize> {
    matches
        .iter()
        .rposition(|found| found.start().line <= viewport_bottom)
        .or_else(|| (!matches.is_empty()).then_some(0))
}

/// Bindings for the terminal itself (open search, clear, open/close tab, split). Input-field operations
/// (copy, paste, select all) are not included — inside the search field those belong to the input field.
fn is_terminal_action(action: &dyn Action) -> bool {
    let action = action.as_any();
    action.is::<actions::Find>()
        || action.is::<actions::Clear>()
        || action.is::<actions::NewTab>()
        || action.is::<actions::CloseTab>()
        || action.is::<actions::Split>()
}

/// While the search field has focus, match terminal's own bindings ([`is_terminal_action`]) before generic matching and route them to the terminal.
///
/// The search field (`Editor`) is one level deeper than `Terminal`. gpui places context-free bindings at the same
/// depth as the deepest context, so inside the field the global bindings (⌘F = buffer search, ⌘W = close editor tab,
/// ⌘\ = split editor) and `Editor` bindings (⌘T = symbols) would match before the terminal's and affect the editor
/// behind it. Re-resolve the pressed key in "the context used when the terminal has focus" (the context without the
/// input `Editor`); if it matches a terminal binding, handle it in the terminal (same result as before opening search). Characters, arrows, and ⌘C / ⌘V / ⌘A go straight to the input field.
fn intercept_terminal_keys(cx: &mut Context<TerminalView>) -> Subscription {
    let terminal = cx.entity().downgrade();
    cx.intercept_keystrokes(move |event, window, cx| {
        let Some(terminal) = terminal.upgrade() else {
            return;
        };
        let focus = {
            let view = terminal.read(cx);
            view.search.as_ref().map(|search| {
                (
                    search.input.read(cx).focus_handle(cx),
                    view.focus_handle.clone(),
                )
            })
        };
        let Some((input_focus, terminal_focus)) = focus else {
            return;
        };
        // A binding in progress (e.g. after ⌘K) is left to gpui's matching.
        if !input_focus.is_focused(window) || window.has_pending_keystrokes() {
            return;
        }
        let mut context_stack = event.context_stack.clone();
        if context_stack
            .last()
            .is_some_and(|context| context.contains("Editor"))
        {
            context_stack.pop();
        }
        let action = {
            let keymap = cx.key_bindings();
            let keymap = keymap.borrow();
            let (bindings, pending) =
                keymap.bindings_for_input(std::slice::from_ref(&event.keystroke), &context_stack);
            if pending {
                return;
            }
            bindings
                .first()
                .map(|binding| binding.action().boxed_clone())
        };
        let Some(action) = action.filter(|action| is_terminal_action(action.as_ref())) else {
            return;
        };
        // Where there is no receiver (places that do not put the terminal in a tab), fall through to the input field's bindings.
        if !window.is_action_available_in(action.as_ref(), &terminal_focus, cx) {
            return;
        }
        terminal_focus.dispatch_action(action.as_ref(), window, cx);
        cx.stop_propagation();
    })
}

impl TerminalView {
    /// Open the ⌘F bar (`query` = initial term). Create the input field and subscribe so typing re-runs the search.
    pub(crate) fn open_search(&mut self, query: String, cx: &mut Context<Self>) {
        let theme = self.theme.clone();
        let accent = self.accent;
        let input = cx.new(|cx| {
            let mut input = EditorView::plain(theme, accent, true, cx);
            // Keep the default tab width (4).
            input.set_typography(FIELD_FONT_SIZE, 4, cx);
            // A terminal does not redraw without output (idle 0%). Keep the caret always visible, without blinking.
            input.set_caret_blink_enabled(false, cx);
            input.set_plain_text(&query, cx);
            input
        });
        let subscriptions = vec![
            cx.observe(&input, |view, _input, cx| view.on_search_input_changed(cx)),
            intercept_terminal_keys(cx),
        ];
        self.search = Some(TerminalSearch::new(
            input,
            query,
            self.content.display_offset,
            subscriptions,
        ));
        self.refresh_search(true, cx);
    }

    /// Input field changed (keystroke, paste, undo, conversion commit). While converting, wait for the commit instead
    /// of re-searching (do not scan all of scrollback for a mid-romaji/kana term and jump the view to a match).
    fn on_search_input_changed(&mut self, cx: &mut Context<Self>) {
        let Some(search) = self.search.as_mut() else {
            return;
        };
        let input = search.input.read(cx);
        if input.has_marked_text() {
            return;
        }
        let query = input.plain_text();
        // A notify such as caret blinking (the term did not change).
        if query == search.query {
            return;
        }
        search.query = query;
        self.refresh_search(true, cx);
    }

    /// Whether conversion is in progress in the search field (uncommitted characters exist).
    fn search_composing(&self, cx: &App) -> bool {
        self.search
            .as_ref()
            .is_some_and(|search| search.input.read(cx).has_marked_text())
    }

    /// Whether the search field has focus.
    pub(crate) fn search_input_focused(&self, window: &Window, cx: &App) -> bool {
        self.search
            .as_ref()
            .is_some_and(|search| search.input.read(cx).focus_handle(cx).is_focused(window))
    }

    /// ⏎ / ⇧⏎ in the input field. Do nothing while converting (committing ⏎ only commits; it does not advance).
    fn step_search_from_field(&mut self, delta: isize, cx: &mut Context<Self>) {
        if self.search_composing(cx) {
            return;
        }
        self.step_search(delta, cx);
    }

    /// Paste into the search field. Only the first line (a term containing newlines cannot match across terminal lines); the selection is replaced.
    pub(crate) fn paste_into_search(&mut self, text: &str, cx: &mut Context<Self>) {
        let Some(search) = self.search.as_ref() else {
            return;
        };
        let line = text.lines().next().unwrap_or_default();
        search
            .input
            .update(cx, |input, cx| input.insert_text(line, cx));
    }

    /// ⌘F bar (only while open). Same size as the editor's ⌘F bar (no replace row), with only the input field as an EditorView.
    pub(crate) fn render_search_bar(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let search = self.search.as_ref()?;
        let theme = self.theme.clone();
        let accent = self.accent;
        let (input_focus, input_empty) = {
            let input = search.input.read(cx);
            (input.focus_handle(cx), input.buffer().len_bytes() == 0)
        };
        let focused = input_focus.is_focused(window);

        let (counter, counter_color) = if search.invalid {
            (
                SharedString::from(i18n::t!("terminal.search_invalid_regex")),
                theme.err,
            )
        } else if search.matches.is_empty() {
            let text = if search.query.is_empty() {
                SharedString::default()
            } else {
                SharedString::from(i18n::t!("search.no_results"))
            };
            (text, theme.fg2)
        } else {
            let text = format!(
                "{}/{}{}",
                search.current.map_or(0, |current| current + 1),
                search.matches.len(),
                if search.truncated { "+" } else { "" }
            );
            (SharedString::from(text), theme.fg2)
        };

        let field = div()
            .id("tsearch-query")
            .relative()
            .flex_1()
            .min_w_0()
            .flex()
            .items_center()
            .h(px(24.))
            .px(px(8.))
            .rounded(px(6.))
            .bg(theme.bg1)
            .border_1()
            .border_color(if focused { accent } else { theme.border })
            .overflow_hidden()
            .cursor(gpui::CursorStyle::IBeam)
            .text_size(px(12.))
            // ⏎ / ⇧⏎ = next / previous. Handled before the field's newline (no newline goes into a one-line field).
            .capture_action(cx.listener(|this, _: &editor_view::Newline, _window, cx| {
                cx.stop_propagation();
                this.step_search_from_field(1, cx);
            }))
            .capture_action(
                cx.listener(|this, _: &editor_view::InsertNewline, _window, cx| {
                    cx.stop_propagation();
                    this.step_search_from_field(-1, cx);
                }),
            )
            // ⌘V pastes only the first line (as before).
            .capture_action(cx.listener(|this, _: &editor_view::Paste, _window, cx| {
                cx.stop_propagation();
                if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
                    this.paste_into_search(&text, cx);
                }
            }))
            // esc = return to the opening position and close (the field passes `editor::Cancel` up to the parent
            // unless it is collapsing multiple cursors). Esc during conversion cancels the conversion (IME's own).
            .on_action(cx.listener(|this, _: &editor_view::Cancel, window, cx| {
                if !this.search_composing(cx) {
                    this.close_search(true, window, cx);
                }
            }))
            // The input field fills this bar (height 24). If the parent does not set a height, it collapses to 0.
            .child(search.input.clone())
            .when(input_empty, |field| {
                // Start to the right of an empty field's caret (column 0, 2px wide) so they do not overlap.
                field.child(
                    div()
                        .absolute()
                        .inset_0()
                        .pl(px(10.))
                        .pr(px(8.))
                        .flex()
                        .items_center()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_color(theme.fg2)
                        .child(SharedString::from(i18n::t!("search.find_placeholder"))),
                )
            });

        let chip = |id: &'static str, label: &'static str, active: bool, tip: SharedString| {
            div()
                .id(id)
                .flex()
                .flex_none()
                .items_center()
                .justify_center()
                .size(px(22.))
                .rounded(px(5.))
                .text_size(px(11.))
                .text_color(if active { theme.fg0 } else { theme.fg2 })
                .cursor_pointer()
                .when(active, |element| element.bg(accent.alpha(0.16)))
                .hover(|style| style.bg(theme.bg3).text_color(theme.fg0))
                .child(label)
                .tooltip(Tooltip::text(tip, theme.clone()))
        };

        let row = div()
            .flex()
            .items_center()
            .gap(px(4.))
            .child(field)
            .child(
                div()
                    .flex_none()
                    .max_w(px(150.))
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_size(px(11.))
                    .text_color(counter_color)
                    .child(counter),
            )
            .child(
                chip(
                    "tsearch-case",
                    "Aa",
                    search.case_sensitive,
                    SharedString::from(i18n::t!("search.case_sensitive")),
                )
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, _window, cx| {
                        if let Some(search) = this.search.as_mut() {
                            search.case_sensitive = !search.case_sensitive;
                        }
                        this.refresh_search(true, cx);
                    }),
                ),
            )
            .child(
                chip(
                    "tsearch-regex",
                    ".*",
                    search.is_regex,
                    SharedString::from(i18n::t!("search.use_regex")),
                )
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, _window, cx| {
                        if let Some(search) = this.search.as_mut() {
                            search.is_regex = !search.is_regex;
                        }
                        this.refresh_search(true, cx);
                    }),
                ),
            )
            .child(
                chip(
                    "tsearch-prev",
                    "‹",
                    false,
                    SharedString::from(i18n::t!("search.previous", "key" => keymap_core::keystroke_label("shift-enter"))),
                )
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, _window, cx| this.step_search(-1, cx)),
                ),
            )
            .child(
                chip(
                    "tsearch-next",
                    "›",
                    false,
                    SharedString::from(i18n::t!("search.next")),
                )
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, _window, cx| this.step_search(1, cx)),
                ),
            )
            .child(
                chip(
                    "tsearch-close",
                    "×",
                    false,
                    SharedString::from(i18n::t!("search.close")),
                )
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, window, cx| this.close_search(false, window, cx)),
                ),
            );

        Some(
            div()
                .id("terminal-search-bar")
                .absolute()
                .top(px(8.))
                .right(px(14.))
                .w(px(380.))
                .max_w_full()
                .p(px(6.))
                .bg(theme.bg2)
                .rounded(px(8.))
                .border_1()
                .border_color(theme.border)
                .shadow(vec![gpui::BoxShadow::new(
                    px(0.),
                    px(6.),
                    gpui::hsla(0., 0., 0., 0.35),
                )
                .blur_radius(px(18.))])
                // The terminal itself is monospace, but the bar uses the editor's ⌘F bar UI font.
                .font_family(ui::ui_font(cx))
                .cursor(gpui::CursorStyle::Arrow)
                // Clicks inside the bar do not pass to the terminal (selection / mouse reporting); focus returns to the input field.
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |_this, _, window, cx| {
                        cx.stop_propagation();
                        window.focus(&input_focus, cx);
                    }),
                )
                .child(row)
                .into_any_element(),
        )
    }

    /// Schedule a throttled global recount when output grows (do not run immediately).
    pub(crate) fn schedule_search_refresh(&mut self, cx: &mut Context<Self>) {
        let Some(search) = self.search.as_mut() else {
            return;
        };
        if search.refresh_scheduled || search.regex.is_none() {
            return;
        }
        search.refresh_scheduled = true;
        cx.spawn(async move |view, cx| {
            cx.background_executor().timer(REFRESH_INTERVAL).await;
            if view
                .update(cx, |view, cx| {
                    if let Some(search) = view.search.as_mut() {
                        search.refresh_scheduled = false;
                    }
                    view.refresh_search(false, cx);
                })
                .is_err()
            {
                // The terminal closed first. There is simply nothing left to recount.
            }
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alacritty_terminal::event::VoidListener;
    use alacritty_terminal::term::Config;
    use alacritty_terminal::vte::ansi::{Processor, StdSyncHandler};

    struct Size;

    impl Dimensions for Size {
        fn total_lines(&self) -> usize {
            5
        }
        fn screen_lines(&self) -> usize {
            5
        }
        fn columns(&self) -> usize {
            40
        }
    }

    fn term_with(text: &str) -> Term<VoidListener> {
        let mut term = Term::new(Config::default(), &Size, VoidListener);
        let mut parser = Processor::<StdSyncHandler>::new();
        parser.advance(&mut term, text.as_bytes());
        term
    }

    fn count(term: &Term<VoidListener>, query: &str, is_regex: bool, case: bool) -> usize {
        let mut regex =
            RegexSearch::new(&search_pattern(query, is_regex, case)).expect("valid regex");
        find_all(term, &mut regex).0.len()
    }

    #[test]
    fn plain_queries_escape_regex_syntax_and_toggles_control_case() {
        let term = term_with("a.b axb\r\nError error ERROR\r\n");
        // When it is not a regex, `.` is literal.
        assert_eq!(count(&term, "a.b", false, false), 1);
        assert_eq!(count(&term, "a.b", true, false), 2);
        // Case: insensitive by default (even when the term has uppercase) — the toggle makes it sensitive.
        assert_eq!(count(&term, "Error", false, false), 3);
        assert_eq!(count(&term, "Error", false, true), 1);
        assert_eq!(count(&term, "error", false, true), 1);
        // An invalid regex cannot be built (the bar shows the error where the count goes).
        assert!(RegexSearch::new(&search_pattern("(", true, false)).is_err());
        assert!(RegexSearch::new(&search_pattern("(", false, false)).is_ok());
    }

    #[test]
    fn matches_in_scrollback_are_found_and_the_nearest_is_the_newest() {
        // 12 lines on a 5-line screen = the top 7 lines are scrollback.
        let text: String = (0..12)
            .map(|index| format!("line {index} hit\r\n"))
            .collect();
        let term = term_with(&text);
        let mut regex =
            RegexSearch::new(&search_pattern("hit", false, false)).expect("valid regex");
        let (matches, truncated) = find_all(&term, &mut regex);
        assert_eq!(matches.len(), 12);
        assert!(!truncated);
        assert!(
            matches[0].start().line < Line(0),
            "scrollback matches are included"
        );
        // Only matches in the visible range (the bottom row is empty).
        assert_eq!(find_visible(&term, &mut regex).len(), 4);
        // The match to view right after opening is the one nearest the bottom of the visible range (the newest).
        assert_eq!(nearest_match(&matches, Line(4)), Some(11));
        assert_eq!(nearest_match(&[], Line(4)), None);
    }
}

/// Key handling for the search field (EditorView). Bindings are installed in the same order as the default keymap (input field → global → terminal).
#[cfg(test)]
mod field_tests {
    use super::*;
    use alacritty_terminal::index::Side;
    use alacritty_terminal::selection::{Selection, SelectionType};
    use gpui::{ClipboardItem, EntityInputHandler, KeyBinding, TestAppContext, VisualTestContext};
    use theme_core::Theme;

    // Stand-in for workspace's global bindings (⌘F = buffer search, ⌘W = close tab).
    gpui::actions!(search_field_test, [GlobalFind, GlobalClose]);

    /// A surface holding the terminal (instead of the dock or workspace): counts terminal ⌘W and how many global bindings reach it.
    struct Host {
        terminal: Entity<TerminalView>,
        closed: usize,
        global_find: usize,
        global_close: usize,
    }

    impl Render for Host {
        fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            div()
                .size_full()
                .on_action(cx.listener(|host, _: &actions::CloseTab, _window, _cx| {
                    host.closed += 1;
                }))
                .on_action(cx.listener(|host, _: &GlobalFind, _window, _cx| {
                    host.global_find += 1;
                }))
                .on_action(cx.listener(|host, _: &GlobalClose, _window, _cx| {
                    host.global_close += 1;
                }))
                // Roughly the height of a bottom dock (a dozen lines). The upper output goes into scrollback.
                .child(div().w(px(800.)).h(px(240.)).child(self.terminal.clone()))
        }
    }

    /// A window focused on a terminal that printed `item0 hit` through `item39 hit` (upper lines are scrollback).
    fn fixture(
        cx: &mut TestAppContext,
    ) -> (Entity<Host>, Entity<TerminalView>, &mut VisualTestContext) {
        cx.update(|cx| {
            cx.bind_keys([
                KeyBinding::new("enter", editor_view::Newline, Some("Editor")),
                KeyBinding::new("shift-enter", editor_view::InsertNewline, Some("Editor")),
                KeyBinding::new("escape", editor_view::Cancel, Some("Editor")),
                KeyBinding::new("backspace", editor_view::Backspace, Some("Editor")),
                KeyBinding::new("left", editor_view::MoveLeft, Some("Editor")),
                KeyBinding::new("cmd-a", editor_view::SelectAll, Some("Editor")),
                KeyBinding::new("cmd-c", editor_view::Copy, Some("Editor")),
                KeyBinding::new("cmd-v", editor_view::Paste, Some("Editor")),
                KeyBinding::new("cmd-f", GlobalFind, None),
                KeyBinding::new("cmd-w", GlobalClose, None),
                KeyBinding::new("cmd-a", actions::SelectAll, Some("Terminal")),
                KeyBinding::new("cmd-c", actions::Copy, Some("Terminal")),
                KeyBinding::new("cmd-v", actions::Paste, Some("Terminal")),
                KeyBinding::new("cmd-f", actions::Find, Some("Terminal")),
                KeyBinding::new("cmd-k", actions::Clear, Some("Terminal")),
                KeyBinding::new("cmd-w", actions::CloseTab, Some("Terminal")),
            ]);
        });
        let (host, cx) = cx.add_window_view(|_window, cx| Host {
            terminal: cx.new(|cx| TerminalView::new_test(Theme::dark(), cx)),
            closed: 0,
            global_find: 0,
            global_close: 0,
        });
        let terminal = host.read_with(cx, |host, _| host.terminal.clone());
        terminal.update_in(cx, |terminal, window, cx| {
            let output: String = (0..40)
                .map(|index| format!("item{index} hit\r\n"))
                .collect();
            terminal.feed_output_for_test(output.as_bytes());
            terminal.sync(cx);
            window.focus(&terminal.focus_handle, cx);
        });
        (host, terminal, cx)
    }

    fn query(terminal: &Entity<TerminalView>, cx: &mut VisualTestContext) -> String {
        terminal.read_with(cx, |terminal, _| {
            terminal
                .search
                .as_ref()
                .map(|search| search.query.clone())
                .unwrap_or_default()
        })
    }

    fn field_text(terminal: &Entity<TerminalView>, cx: &mut VisualTestContext) -> String {
        terminal.read_with(cx, |terminal, cx| {
            terminal
                .search
                .as_ref()
                .map(|search| search.input.read(cx).plain_text())
                .unwrap_or_default()
        })
    }

    fn match_state(
        terminal: &Entity<TerminalView>,
        cx: &mut VisualTestContext,
    ) -> (usize, Option<usize>) {
        terminal.read_with(cx, |terminal, _| {
            terminal
                .search
                .as_ref()
                .map(|search| (search.matches.len(), search.current))
                .unwrap_or_default()
        })
    }

    fn display_offset(terminal: &Entity<TerminalView>, cx: &mut VisualTestContext) -> usize {
        terminal.read_with(cx, |terminal, _| {
            terminal.term.lock().grid().display_offset()
        })
    }

    fn field_focused(terminal: &Entity<TerminalView>, cx: &mut VisualTestContext) -> bool {
        terminal.update_in(cx, |terminal, window, cx| {
            terminal.search_input_focused(window, cx)
        })
    }

    /// Matches update on every keystroke. Replace-selection, cursor movement, and paste (first line only) also work
    /// in the input field, and no character flows to the PTY.
    #[gpui::test]
    fn typing_in_the_field_updates_the_matches(cx: &mut TestAppContext) {
        let (_host, terminal, cx) = fixture(cx);
        cx.simulate_keystrokes("cmd-f");
        assert!(
            field_focused(&terminal, cx),
            "⌘F opens and focuses the input field"
        );
        cx.simulate_input("hit");
        assert_eq!(query(&terminal, cx), "hit");
        assert_eq!(
            match_state(&terminal, cx),
            (40, Some(39)),
            "match nearest the opening position"
        );
        // Select with ⌘A and type to replace.
        cx.simulate_keystrokes("cmd-a");
        cx.simulate_input("item3");
        assert_eq!(query(&terminal, cx), "item3");
        assert_eq!(match_state(&terminal, cx).0, 11, "item3 and item30–39");
        // ← moves back to where we were.
        cx.simulate_keystrokes("left");
        cx.simulate_input("1");
        assert_eq!(query(&terminal, cx), "item13");
        assert_eq!(match_state(&terminal, cx).0, 1);
        cx.simulate_keystrokes("backspace");
        assert_eq!(query(&terminal, cx), "item3");
        // Paste only the first line (replacing the selection).
        cx.update(|_window, cx| {
            cx.write_to_clipboard(ClipboardItem::new_string("item25 hit\nsecond line".into()))
        });
        cx.simulate_keystrokes("cmd-a cmd-v");
        assert_eq!(field_text(&terminal, cx), "item25 hit");
        assert_eq!(match_state(&terminal, cx).0, 1);
        assert!(
            terminal.read_with(cx, |terminal, _| terminal.debug_written_input().is_empty()),
            "typing in the search field does not reach the PTY"
        );
    }

    /// ⏎ / ⇧⏎ move next / previous (wrapping at the ends; no newline goes into the field). Esc closes and returns to
    /// the opening position; keystrokes go back to the terminal.
    #[gpui::test]
    fn enter_steps_and_escape_returns_to_where_it_opened(cx: &mut TestAppContext) {
        let (_host, terminal, cx) = fixture(cx);
        cx.simulate_keystrokes("cmd-f");
        cx.simulate_input("hit");
        assert_eq!(match_state(&terminal, cx), (40, Some(39)));
        cx.simulate_keystrokes("shift-enter");
        assert_eq!(match_state(&terminal, cx).1, Some(38), "⇧⏎ = previous");
        cx.simulate_keystrokes("enter");
        assert_eq!(match_state(&terminal, cx).1, Some(39), "⏎ = next");
        cx.simulate_keystrokes("enter");
        assert_eq!(
            match_state(&terminal, cx).1,
            Some(0),
            "wrap to first at the end"
        );
        assert!(
            display_offset(&terminal, cx) > 0,
            "go back to scrollback matches"
        );
        assert_eq!(field_text(&terminal, cx), "hit", "no newline in the field");
        assert!(field_focused(&terminal, cx));

        cx.simulate_keystrokes("escape");
        assert!(!terminal.read_with(cx, |terminal, _| terminal.search_open()));
        assert_eq!(
            display_offset(&terminal, cx),
            0,
            "returns to the opening position"
        );
        let terminal_focused = terminal.update_in(cx, |terminal, window, _cx| {
            terminal.focus_handle.is_focused(window)
        });
        assert!(
            terminal_focused,
            "after closing, keystrokes return to the terminal"
        );
        assert!(terminal.read_with(cx, |terminal, _| terminal.debug_written_input().is_empty()));
    }

    /// Do not re-search while converting (uncommitted characters exist); search when committed. ⏎ / ⇧⏎ delivered
    /// during conversion do nothing (no advance and no newline). Esc does not close during conversion (cancel belongs to IME).
    #[gpui::test]
    fn composition_is_searched_only_when_confirmed(cx: &mut TestAppContext) {
        let (_host, terminal, cx) = fixture(cx);
        terminal.update_in(cx, |terminal, _window, cx| {
            terminal.feed_output_for_test(
                "\u{732b}\u{306e} hit\r\n\u{72ac}\r\n\u{732b}\r\n".as_bytes(),
            );
            terminal.sync(cx);
        });
        cx.simulate_keystrokes("cmd-f");
        cx.simulate_input("hit");
        assert_eq!(match_state(&terminal, cx), (41, Some(40)));
        let input = terminal.read_with(cx, |terminal, _| {
            terminal
                .search
                .as_ref()
                .map(|search| search.input.clone())
                .expect("open")
        });
        // Select the term and put it in mid-conversion as "neko" (the previous term "hit" stays until committed).
        cx.simulate_keystrokes("cmd-a");
        input.update_in(cx, |input, window, cx| {
            input.replace_and_mark_text_in_range(None, "\u{306d}\u{3053}", None, window, cx)
        });
        cx.run_until_parked();
        assert_eq!(field_text(&terminal, cx), "\u{306d}\u{3053}");
        assert_eq!(
            query(&terminal, cx),
            "hit",
            "no re-search during conversion"
        );
        assert_eq!(match_state(&terminal, cx), (41, Some(40)));
        for key in ["enter", "shift-enter", "escape"] {
            cx.simulate_keystrokes(key);
            assert_eq!(
                match_state(&terminal, cx),
                (41, Some(40)),
                "{key} during conversion does not advance"
            );
            assert_eq!(
                field_text(&terminal, cx),
                "\u{306d}\u{3053}",
                "no newline in the field"
            );
        }
        assert!(
            terminal.read_with(cx, |terminal, _| terminal.search_open()),
            "esc during conversion does not close"
        );

        // Commit (IME's commit ⏎ arrives through this path). Search after commit, but do not advance.
        input.update_in(cx, |input, window, cx| {
            input.replace_text_in_range(None, "\u{732b}", window, cx)
        });
        cx.run_until_parked();
        assert_eq!(query(&terminal, cx), "\u{732b}");
        assert_eq!(
            match_state(&terminal, cx),
            (2, Some(1)),
            "view the newest match (commit does not advance)"
        );
        cx.simulate_keystrokes("shift-enter");
        assert_eq!(
            match_state(&terminal, cx).1,
            Some(0),
            "⇧⏎ after commit goes back"
        );
    }

    /// Terminal's own bindings work even inside the input field: ⌘F stays in the field instead of being taken by the
    /// global binding (buffer search), ⌘K clears the screen, and ⌘W closes the terminal (not the tab behind it).
    #[gpui::test]
    fn terminal_keys_stay_with_the_terminal_in_the_field(cx: &mut TestAppContext) {
        let (host, terminal, cx) = fixture(cx);
        cx.simulate_keystrokes("cmd-f");
        cx.simulate_input("hit");
        cx.simulate_keystrokes("cmd-f");
        assert!(
            field_focused(&terminal, cx),
            "⌘F only returns to the input field"
        );
        assert_eq!(query(&terminal, cx), "hit");
        cx.simulate_keystrokes("cmd-k");
        assert_eq!(
            terminal.read_with(cx, |terminal, _| terminal.term.lock().grid().history_size()),
            0,
            "⌘K clears the terminal"
        );
        cx.simulate_keystrokes("cmd-w");
        host.read_with(cx, |host, _| {
            assert_eq!(host.closed, 1, "⌘W closes the terminal");
            assert_eq!(host.global_find, 0, "⌘F is not taken by the global binding");
            assert_eq!(host.global_close, 0, "⌘W does not turn into the global one");
        });
        // Same when the terminal itself has focus (behavior from before search was opened).
        terminal.update_in(cx, |terminal, window, cx| {
            window.focus(&terminal.focus_handle, cx);
        });
        cx.simulate_keystrokes("cmd-w");
        host.read_with(cx, |host, _| {
            assert_eq!(host.closed, 2);
            assert_eq!(host.global_close, 0);
        });
        // ⌘A in the input field belongs to the field (does not select all in the terminal).
        cx.simulate_keystrokes("cmd-f cmd-a");
        assert!(terminal.read_with(cx, |terminal, _| terminal.term.lock().selection.is_none()));
    }

    /// ⌘C inside the field copies the field's selection; if the field has no selection, it copies the terminal's.
    #[gpui::test]
    fn copy_in_the_field_prefers_the_field_selection(cx: &mut TestAppContext) {
        let (_host, terminal, cx) = fixture(cx);
        cx.simulate_keystrokes("cmd-f");
        cx.simulate_input("item7");
        cx.simulate_keystrokes("cmd-a cmd-c");
        let copied = cx.update(|_window, cx| cx.read_from_clipboard().and_then(|item| item.text()));
        assert_eq!(copied.as_deref(), Some("item7"), "the field's selection");

        // Clear the field's selection and select one terminal line.
        cx.simulate_keystrokes("left");
        terminal.update(cx, |terminal, _cx| {
            let start = AlacPoint::new(Line(0), Column(0));
            let mut selection = Selection::new(SelectionType::Simple, start, Side::Left);
            selection.update(AlacPoint::new(Line(0), Column(9)), Side::Right);
            terminal.term.lock().selection = Some(selection);
        });
        cx.simulate_keystrokes("cmd-c");
        let copied = cx.update(|_window, cx| cx.read_from_clipboard().and_then(|item| item.text()));
        let expected =
            terminal.read_with(cx, |terminal, _| terminal.term.lock().selection_to_string());
        assert!(expected.as_deref().is_some_and(|text| !text.is_empty()));
        assert_eq!(
            copied, expected,
            "terminal selection when the field has none"
        );
        assert!(
            field_focused(&terminal, cx),
            "still focused on the input field after copy"
        );
    }
}
