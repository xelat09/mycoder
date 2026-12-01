//! editor_view — Edit view that draws [`editor_core::Buffer`] with GPUI.
//!
//! Assembled from mycoder's Buffer and requirements using public GPUI API and `gpui/examples/input.rs` as an example of usage.
//! Multi-line version: line virtualization, line number gutter, caret, vertical scrolling, keyboard/mouse, IME.
//! Color is from theme_core, string is via i18n (`t!`) (strictly adheres to the UI-SPEC permission list).

use editor_core::{Buffer, BufferSnapshot, Point as BufferPoint, Selection};
use gpui::{
    actions, div, fill, hsla, point, prelude::*, px, relative, size, App, Bounds, ContentMask,
    Context, CursorStyle, DispatchPhase, Element, ElementId, ElementInputHandler, Entity,
    EntityInputHandler, EventEmitter, FocusHandle, Focusable, GlobalElementId, InspectorElementId,
    IntoElement, KeyBinding, LayoutId, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent,
    PaintQuad, Pixels, Point, ScrollEvent, ShapedLine, SharedString, Style, StyleRefinement,
    TextAlign, TextRun, UTF16Selection, UnderlineStyle, UniformListScrollHandle, Window,
};
use std::ops::Range;
use std::rc::Rc;
use theme_core::{SyntaxColors, Theme};

/// Formatted preview of .md (Block → GPUI drawing on rendered side). source ⇄ rendered is ⌘⇧V.
mod markdown_preview;
mod table_preview;

const FONT_SIZE: f32 = 13.0; // code 13px (default. Overwritten with font_size in settings/M10-13)
const LINE_HEIGHT: f32 = 23.0; // compact line height 23 (stretches or shrinks proportionally to font_size)
const GUTTER_PADDING: f32 = 10.0; // left and right margins of line number
/// Right margin subtracted from composer's wrapping width (2px caret at the end of the line cannot be cut off).
const COMPOSER_WRAP_MARGIN: f32 = 2.0;
const GUTTER_MIN_WIDTH: f32 = 46.0; // UI-SPEC §1.4 Line number gutter 46
/// Extra margin for maximum horizontal scrolling (px): 2px caret at end of line + Bold/Italic run
/// Advance Absorption of the difference (line width is measured in one run of a single color, so it may be a few pixels different from the drawing).
const H_SCROLL_SLACK: f32 = 16.0;
/// Margin (px) to leave on both ends of horizontal caret visualization.
const CARET_REVEAL_MARGIN: f32 = 32.0;
/// Default tab width (space equivalent). Temporary values ​​up to `tab_size` wiring (M10-13) in settings.
const DEFAULT_TAB_SIZE: usize = 4;

/// Drag selection granularity from the click point (single = character / double = word / triple or more = line. macOS convention).
/// Determined by mouse down, and expand mouse move with the same granularity (be sure to include the starting word/line).
#[derive(Clone)]
enum DragSelectMode {
    Char,
    Word { origin: Range<usize> },
    Line { origin_row: usize },
}

actions!(
    editor,
    [
        Backspace,
        Delete,
        Newline,
        InsertNewline,
        // ── Editing behavior (M10-9) ──
        MoveWordLeft,
        MoveWordRight,
        SelectWordLeft,
        SelectWordRight,
        DeleteWordBackward,
        DeleteWordForward,
        DeleteToLineStart,
        DeleteToLineEnd,
        MoveToStart,
        MoveToEnd,
        SelectToLineStart,
        SelectToLineEnd,
        SelectToStart,
        SelectToEnd,
        MoveLineUp,
        MoveLineDown,
        DuplicateLineUp,
        DuplicateLineDown,
        DeleteLine,
        ToggleComment,
        TabIndent,
        Indent,
        Outdent,
        // ── multi-cursor(M10-10) ──
        SelectNext,
        AddCursorAbove,
        AddCursorBelow,
        Cancel,
        // ── soft wrap (M10-12, ⌥Z) ──
        ToggleSoftWrap,
        // ── rendered preview (⌘⇧V, Markdown/HTML) ──
        ToggleRenderedMarkdown,
        // ── Horizontal preview (⌘K V, Markdown, O29) ──
        ToggleSidePreview,
        MoveLeft,
        MoveRight,
        MoveUp,
        MoveDown,
        MoveToLineStart,
        MoveToLineEnd,
        SelectLeft,
        SelectRight,
        SelectUp,
        SelectDown,
        SelectAll,
        Copy,
        Cut,
        Paste,
        Undo,
        Redo,
        Save,
    ]
);

/// Delay between importing external changes and rereading the HTML preview (continuous write folding).
const EXTERNAL_PREVIEW_RELOAD_DELAY: std::time::Duration = std::time::Duration::from_millis(450);

/// Event that composer (flat mode) notifies parent (agent_panel).
/// To maintain UI independence, EditorView does not know about "send" and only emits confirmed requests.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ComposerEvent {
    /// Enter is pressed when sending is enabled and IME conversion is not in progress (= parent should send).
    Submit,
    /// wrap The number of displayed lines has changed due to map reconstruction (increase/decrease wrapping during input, change in panel width).
    /// composer's auto-grow (height determined by parent with [`EditorView::content_height`]) in next frame
    /// Issue to follow. This notification is the only cue since the height will remain old unless the parent redraws.
    ContentHeightChanged,
}

/// **Image** pasted in composer (flat mode). Editors cannot have images, so how should they be handled?
/// Parents decide whether to attach it or discard it. Pasting text goes into the buffer as usual.
#[derive(Debug, Clone)]
pub struct PastedImage {
    pub format: gpui::ImageFormat,
    pub bytes: Vec<u8>,
}

/// The formatted preview (Markdown) link was pressed. Interpretation of destination (open URL/file)
/// Parent decides — editor doesn't know about opening web tabs or files (dependency).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreviewLinkClicked {
    /// Destinations as written in Markdown (`https://…` / `./guide.md` / `#anchor`, etc.).
    pub destination: String,
}

/// Confirmed text notification of keyboard input (for automatic completion trigger/M10).
/// **Only fixed input via input handler** Emit (not emitted during IME conversion, paste, undo, and completion application).
/// Workspace subscribes for each tab and auto-trigger completion with identifier /`.`/`::`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EditorInputEvent {
    /// Confirmed text has been inserted (1 character for normal type, multiple characters for IME confirmed).
    Typed(String),
    /// The caret jumped a lot when clicked (Pile in navigation history/M10-11). The value is the byte offset before the move.
    CaretJumped { from: usize },
    /// gutter's diff bar is clicked (hunk operation popover M11-10).
    HunkClicked {
        hunk: project::DiffHunk,
        position: Point<Pixels>,
    },
}

/// Notification when the mouse stayed in the same position for ~500ms (for LSP hover wiring/M10).
/// workspace subscribes and requests `textDocument/hover`.
#[derive(Debug, Clone, PartialEq)]
pub enum EditorHoverEvent {
    /// The position it stayed at. `line`/`character` is the LSP position (UTF-16) and `anchor` is the window coordinate.
    Dwell {
        line: u32,
        character: u32,
        anchor: Point<Pixels>,
    },
    /// Actions that should remove hover (click, scroll, move too far from the dwell position).
    Cancel,
}

/// Hover dwell determination time.
const HOVER_DWELL_MS: u64 = 500;
/// Delete hover when moving beyond this distance (Manhattan) from the dwell position.
const HOVER_CANCEL_DISTANCE: f32 = 30.0;

/// Register the default keymap (call when booting from bin). Context is "Editor".
pub fn bind_default_keys(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("backspace", Backspace, Some("Editor")),
        KeyBinding::new("delete", Delete, Some("Editor")),
        KeyBinding::new("enter", Newline, Some("Editor")),
        KeyBinding::new("shift-enter", InsertNewline, Some("Editor")),
        KeyBinding::new("left", MoveLeft, Some("Editor")),
        KeyBinding::new("right", MoveRight, Some("Editor")),
        KeyBinding::new("up", MoveUp, Some("Editor")),
        KeyBinding::new("down", MoveDown, Some("Editor")),
        KeyBinding::new("home", MoveToLineStart, Some("Editor")),
        KeyBinding::new("end", MoveToLineEnd, Some("Editor")),
        KeyBinding::new("cmd-left", MoveToLineStart, Some("Editor")),
        KeyBinding::new("cmd-right", MoveToLineEnd, Some("Editor")),
        KeyBinding::new("ctrl-a", MoveToLineStart, Some("Editor")),
        KeyBinding::new("ctrl-e", MoveToLineEnd, Some("Editor")),
        KeyBinding::new("shift-left", SelectLeft, Some("Editor")),
        KeyBinding::new("shift-right", SelectRight, Some("Editor")),
        KeyBinding::new("shift-up", SelectUp, Some("Editor")),
        KeyBinding::new("shift-down", SelectDown, Some("Editor")),
        KeyBinding::new("cmd-a", SelectAll, Some("Editor")),
        KeyBinding::new("cmd-z", Undo, Some("Editor")),
        KeyBinding::new("cmd-shift-z", Redo, Some("Editor")),
        KeyBinding::new("cmd-s", Save, Some("Editor")),
    ]);
}

/// Edit view. M2 directly holds 1 buffer (shared later as `Entity<Buffer>`).
pub struct EditorView {
    buffer: Buffer,
    focus_handle: FocusHandle,
    theme: Theme,
    /// Caret/current line accent color (active project color; default is the top of the palette).
    accent: gpui::Hsla,
    /// Flat mode (for composer): gutter, line numbers, no current line highlight, UI font.
    plain: bool,
    /// Send with Enter (only for composer). true = Enter send / Shift+Enter line break,
    /// false = Enter newline (⌘Enter to send). **Do not send during IME conversion (with marked_range)**.
    submit_on_enter: bool,
    scroll_top: Pixels,
    /// Horizontal scroll amount (only for wrap off text; always 0 for wrap on/plain).
    scroll_left: Pixels,
    /// Drawing width of each line of wrap off (px/subscript = logical line). Material for maximum horizontal scrolling and horizontal bar dimensions.
    line_widths: Vec<f32>,
    /// Maximum (px) of [`Self::line_widths`].
    max_line_width: Pixels,
    /// When measuring line_widths (version, font, font size).
    line_widths_key: Option<(u64, gpui::Font, f32)>,
    /// Visible width of the main text (right to right edge of gutter, paint is displayed every frame).
    content_width: Pixels,
    /// The state of the automatically hidden scroll bar (vertical/horizontal). The bar itself is drawn by ui::scrollbar.
    v_scrollbar: ui::ScrollbarState,
    h_scrollbar: ui::ScrollbarState,
    /// The byte range (underlined) of the text being converted by the IME.
    marked_range: Option<Range<usize>>,
    // Cache of the most recent paint (window coordinates). Used for hit testing, IME position, and scrolling.
    content_origin: Option<Point<Pixels>>,
    /// The font (family/weight/features/fallbacks) that the most recent prepaint used for the body shape.
    /// For hit testing, unless you measure the width in the **same font** as the drawing, the click position and caret will be
    /// Misaligned (`window.text_style()` during mouse event is OS default UI font = proportional.
    /// There was a shift of 3 full-width characters in a markdown line containing Japanese + ASCII (2026-09-05).
    text_font: Option<gpui::Font>,
    /// Font (copy of O27, `ui::FontFamilies`). Every time I draw, I start over from global and perform a hit test.
    /// Fallback also sees the same value.
    fonts: ui::FontFamilies,
    /// Highlight span (with version + byte range) for the most recent prepaint visible lines.
    /// Hit test is used to measure width with the same run configuration as drawing (heading/bold = Bold, emphasis = Italic).
    /// Even if advance of Bold/Italic is replaced with a family different from Regular, x→offset does not shift (2026-09-07).
    visible_highlights: VisibleHighlights,
    viewport_height: Pixels,
    gutter_width: Pixels,
    caret_bounds: Option<Bounds<Pixels>>,
    is_selecting: bool,
    /// Latest pointer position during selection dragging (read by out-of-view autoscroll tick).
    drag_position: Option<Point<Pixels>>,
    /// Is the autoscroll tick for out-of-view dragging running (preventing double spawns)?
    drag_autoscroll_running: bool,
    /// Granularity of drag selection (determined by mouse down and read by mouse move).
    drag_select: DragSelectMode,
    // Caret blinking. Runs only during focus and stops with blur (protects idle CPU 0%).
    blink_visible: bool,
    /// Does the parent view allow blinking? Perform visual updates even at the input destination, such as during ACP generation.
    /// Set to false if you do not want to increase it. Inactive windows always stop on the paint side.
    caret_blink_enabled: bool,
    _blink_task: Option<gpui::Task<()>>,
    // Syntax highlighting (only supported extensions/incremental parsing M11-8). Edit with Tree::edit + differential parsing,
    // span queries only the visible range of prepaint (512KB limit removed).
    highlighter: Option<lang::IncrementalHighlighter>,
    /// Highlighted buffer version (determining incremental/full text parsing in prepaint).
    highlight_version: u64,
    /// Pending scrolling (byte offset) for search jumps, etc. Digested after viewport is fixed in next prepaint = one-shot.
    pending_reveal: Option<usize>,
    /// Consume caret visualizations requested by edit/cursor movement in the next prepaint (after rebuilding the wrap_map).
    /// At the time of the edit handler, wrap_map is the old version and `display_row_for_offset` falls back to the logical line,
    /// Because the caret display line of a long wrapped line is incorrect (= stays off the screen), reveal is delayed until prepaint.
    pending_caret_reveal: bool,
    /// gutter diff (HEAD vs current buffer/async computation). plain / Untitled files are always empty.
    diff_hunks: Vec<project::DiffHunk>,
    /// Buffer version for which diff was last scheduled (preventing duplicate launches in prepaint).
    diff_scheduled_version: u64,
    /// generation of diff debounce (invalidate old calculations = fold consecutive edits into one).
    diff_gen: u32,
    /// LSP diagnostics (line number + severity). Used for gutter underlining. workspace pushes.
    diagnostics: Vec<(u32, lang::lsp::Severity)>,
    /// All matches of ⌘F (byte range, start ascending order, non-overlapping). Paint below the selected surface on the warn side.
    /// Workspace's search bar populates (this view doesn't know about search itself).
    search_ranges: Vec<Range<usize>>,
    /// blame annotation (line, text). Display dim at the end of the caret line (M11-11). workspace plugs in.
    line_annotation: Option<(usize, SharedString)>,
    /// Thread color for agent editing (M12-3 live broadcast). During Some, paint the gutter diff bar with this color.
    agent_mark_color: Option<gpui::Hsla>,
    /// An external change came, but it was not automatically reloaded because it was dirty (warning bar was displayed).
    external_changed: bool,
    /// Writing to disk (until background writing of `save_impl` is finished).
    save_in_flight: bool,
    /// While writing, I was asked to save again (after finishing, if it is not saved yet, write again).
    save_queued: bool,
    /// soft wrap (wrapping display/⌥Z / setting `soft_wrap`). Unused in plain (composer).
    soft_wrap: bool,
    /// A formatted preview of `.md` (source ⇄ rendered toggle, ⌘⇧V). plain / Always false for non-md.
    /// While true, do not draw EditorElement and replace it with [`markdown_preview`] (also stops blinking caret).
    rendered_markdown: bool,
    /// ⌘K V: Formatted previews are arranged to the right of the main text (Markdown only/O29).
    side_preview: bool,
    /// Native preview of local `.html`. The WebView itself is not generated until the first preview is drawn.
    html_preview: Option<Entity<webview_view::WebViewView>>,
    rendered_html: bool,
    /// Schedule preview reload after reloading with external changes (consolidate consecutive writes into one).
    preview_reload_task: Option<gpui::Task<()>>,
    /// Is this EditorView actually visible on the parent Workspace? Synchronize by tab/project/mode switching.
    surface_active: bool,
    /// Vertical scroll position of the preview (independent of EditorElement's vertical scroll).
    markdown_scroll: gpui::ScrollHandle,
    /// Cache of parsed blocks. Reparse only when version changes (does not reparse with idle redraw).
    markdown_blocks: Vec<markdown::Block>,
    /// The front matter of the head (if any, put it out in the form of a table, `markdown_blocks` is the only one left / O29).
    markdown_front_matter: Option<markdown::FrontMatter>,
    markdown_blocks_version: u64,
    /// A table when viewing CSV / TSV as a table (recovered in O29 version = not reread every time it is redrawn).
    table: Rc<table_preview::ParsedTable>,
    table_version: u64,
    table_scroll: UniformListScrollHandle,
    /// Code font size (reflected in `font_size`/live in settings). Line height follows the 23/13 ratio.
    font_size: f32,
    /// Tab width (reflects `tab_size`/live in settings).
    tab_size: usize,
    /// Logical row ↔ display row map (rebuilt when prepaint changes (version, columns, on/off)).
    wrap_map: WrapMap,
    /// Hover dwell generation (increases with each mouse move = disables ongoing dwell timer).
    hover_generation: u32,
    /// The position where you most recently emitted Dwell (if you leave from here, you can emit Cancel).
    last_dwell_anchor: Option<Point<Pixels>>,
    /// In-progress dwell timer (replace old task with drop = cancel).
    _hover_task: Option<gpui::Task<()>>,
}

/// Position to save for ⌘F Esc return (select + scroll). The contents can be invalidated by editing.
/// Clipped to buffer length when restoring. Collect with [`EditorView::position_snapshot`].
pub struct PositionSnapshot {
    selections: Vec<Selection>,
    scroll_top: Pixels,
    scroll_left: Pixels,
}

impl EditorView {
    pub fn new(buffer: Buffer, theme: Theme, accent: gpui::Hsla, cx: &mut Context<Self>) -> Self {
        let mut highlighter = buffer
            .path()
            .and_then(lang::IncrementalHighlighter::for_path);
        if let Some(highlighter) = highlighter.as_mut() {
            highlighter.reparse_full(&buffer.text()); // Parse the entire text immediately after opening (incrementally thereafter)
        }
        let highlight_version = buffer.version();
        let html_preview = buffer
            .path()
            .filter(|path| lang::language_for_path(path) == Some(lang::LanguageId::Html))
            .map(|path| {
                let path = path.to_path_buf();
                let preview_theme = theme.clone();
                cx.new(move |_| webview_view::WebViewView::local_file(path, preview_theme))
            });
        Self {
            buffer,
            focus_handle: cx.focus_handle(),
            theme,
            accent,
            plain: false,
            submit_on_enter: false,
            highlighter,
            highlight_version,
            pending_reveal: None,
            pending_caret_reveal: false,
            diff_hunks: Vec::new(),
            diff_scheduled_version: u64::MAX, // Always calculate on first drawing
            diff_gen: 0,
            diagnostics: Vec::new(),
            search_ranges: Vec::new(),
            line_annotation: None,
            agent_mark_color: None,
            external_changed: false,
            save_in_flight: false,
            save_queued: false,
            soft_wrap: false,
            rendered_markdown: false,
            side_preview: false,
            html_preview,
            rendered_html: false,
            preview_reload_task: None,
            surface_active: true,
            markdown_scroll: gpui::ScrollHandle::new(),
            markdown_blocks: Vec::new(),
            markdown_front_matter: None,
            markdown_blocks_version: u64::MAX,
            table: Rc::default(),
            table_version: u64::MAX,
            table_scroll: UniformListScrollHandle::new(),
            font_size: FONT_SIZE,
            tab_size: DEFAULT_TAB_SIZE,
            wrap_map: WrapMap::identity(1, (u64::MAX, 0, false)),
            hover_generation: 0,
            last_dwell_anchor: None,
            _hover_task: None,
            scroll_top: px(0.),
            scroll_left: px(0.),
            line_widths: Vec::new(),
            max_line_width: px(0.),
            line_widths_key: None,
            content_width: px(0.),
            v_scrollbar: ui::ScrollbarState::new(),
            h_scrollbar: ui::ScrollbarState::new(),
            marked_range: None,
            content_origin: None,
            text_font: None,
            fonts: ui::FontFamilies::default(),
            visible_highlights: VisibleHighlights::default(),
            viewport_height: px(0.),
            gutter_width: px(0.),
            caret_bounds: None,
            is_selecting: false,
            drag_position: None,
            drag_autoscroll_running: false,
            drag_select: DragSelectMode::Char,
            blink_visible: true,
            caret_blink_enabled: true,
            _blink_task: None,
        }
    }

    /// Start caret blinking (called at focus). Invert and notify every 530ms.
    /// Replace `_blink_task` = old task will be dropped and stopped. When blur is `_blink_task=None`.
    fn start_blinking(&mut self, cx: &mut Context<Self>) {
        self.blink_visible = true;
        self._blink_task = Some(cx.spawn(async move |editor, cx| loop {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(530))
                .await;
            let alive = editor
                .update(cx, |editor, cx| {
                    editor.blink_visible = !editor.blink_visible;
                    cx.notify();
                })
                .is_ok();
            if !alive {
                break;
            }
        }));
    }

    /// Flat empty editor for composer (gutter, line numbers, no current line, UI font). IME/editing logic is the same.
    /// `submit_on_enter` is the initial value for Enter transmission (sends the setting [`settings_core::Settings::submit_on_enter`]).
    pub fn plain(
        theme: Theme,
        accent: gpui::Hsla,
        submit_on_enter: bool,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut view = Self::new(Buffer::new(), theme, accent, cx);
        view.plain = true;
        view.submit_on_enter = submit_on_enter;
        view
    }

    /// Enter Enable/disable sending (change settings/in-app toggle). For composer only.
    pub fn set_submit_on_enter(&mut self, value: bool, cx: &mut Context<Self>) {
        self.submit_on_enter = value;
        cx.notify();
    }

    /// Is Enter submission currently enabled (used by the parent to display a hint for the submit button)?
    pub fn submit_on_enter(&self) -> bool {
        self.submit_on_enter
    }

    /// Enable/disable only infinite blinking of the caret. The caret itself is always displayed even when disabled.
    /// ACP composer passes false during generation, leaving Editor functions such as input and selection intact.
    pub fn set_caret_blink_enabled(&mut self, enabled: bool, cx: &mut Context<Self>) {
        if self.caret_blink_enabled == enabled {
            return;
        }
        self.caret_blink_enabled = enabled;
        self.blink_visible = true;
        if !enabled {
            self._blink_task = None;
        }
        cx.notify();
    }

    pub fn caret_blink_enabled(&self) -> bool {
        self.caret_blink_enabled
    }

    pub fn buffer(&self) -> &Buffer {
        &self.buffer
    }

    /// Move the caret to the specified (row, column) (starting at 0) and move the target row to the center of the visible range (for search jump).
    /// In order to move even if the viewport is undefined (before the first drawing), the next prepaint is [`Self::pending_reveal`] for actual scrolling.
    /// Decide by digesting  (one-shot=do not redraw after settle=idle 0%).
    pub fn reveal_position(&mut self, row: usize, column: usize, cx: &mut Context<Self>) {
        let snapshot = self.buffer.snapshot();
        let clamped_row = row.min(snapshot.line_count().saturating_sub(1));
        let offset =
            snapshot.clip_offset(snapshot.point_to_byte(BufferPoint::new(clamped_row, column)));
        self.buffer.set_selections(vec![Selection::cursor(offset)]);
        self.blink_visible = true;
        self.pending_reveal = Some(offset);
        cx.notify();
    }

    /// Thread color for agent editing (replace gutter's diff bar color/M12-3). None for normal color.
    pub fn set_agent_mark_color(&mut self, color: Option<gpui::Hsla>, cx: &mut Context<Self>) {
        if self.agent_mark_color != color {
            self.agent_mark_color = color;
            cx.notify();
        }
    }

    /// Replace the blame annotation (calculated and called by workspace/M11-11). Clear with None.
    pub fn set_line_annotation(
        &mut self,
        annotation: Option<(usize, SharedString)>,
        cx: &mut Context<Self>,
    ) {
        if self.line_annotation != annotation {
            self.line_annotation = annotation;
            cx.notify();
        }
    }

    /// Make the buffer read-only (diff tab M11-9).
    pub fn set_read_only(&mut self, read_only: bool) {
        self.buffer.set_read_only(read_only);
    }

    /// Replace all match highlighting in ⌘F (called by workspace search bar). Clear with empty Vec.
    /// Do nothing if the content is the same (to avoid unnecessary redrawing due to observe reentrant).
    pub fn set_search_ranges(&mut self, ranges: Vec<Range<usize>>, cx: &mut Context<Self>) {
        if self.search_ranges == ranges {
            return;
        }
        self.search_ranges = ranges;
        cx.notify();
    }

    /// Select and show byte range (current match of ⌘F). If the line is outside the visible area, scroll to the center.
    pub fn select_byte_range(&mut self, range: Range<usize>, cx: &mut Context<Self>) {
        let snapshot = self.buffer.snapshot();
        let start = snapshot.clip_offset(range.start);
        let end = snapshot.clip_offset(range.end);
        self.buffer.set_selections(vec![Selection::new(start, end)]);
        self.blink_visible = true;
        self.pending_reveal = Some(start);
        cx.notify();
    }

    /// Save the current position (selection + scroll) (collect when opening ⌘F → return with Esc).
    pub fn position_snapshot(&self) -> PositionSnapshot {
        PositionSnapshot {
            selections: self.buffer.selections().to_vec(),
            scroll_top: self.scroll_top,
            scroll_left: self.scroll_left,
        }
    }

    /// Return to position [`Self::position_snapshot`] (⌘F Esc). Clip the parts that are invalidated by editing.
    pub fn restore_position(&mut self, snapshot: &PositionSnapshot, cx: &mut Context<Self>) {
        self.buffer.set_selections(snapshot.selections.clone());
        self.scroll_top = snapshot.scroll_top.max(px(0.)).min(self.max_scroll_top());
        self.scroll_left = snapshot.scroll_left.max(px(0.)).min(self.max_scroll_left());
        self.pending_reveal = None;
        self.blink_visible = true;
        cx.notify();
    }

    /// Replace ranges with the same text (⌘F replacement. Even for multiple ranges, 1 Transaction = 1 undo).
    pub fn replace_ranges(&mut self, ranges: &[Range<usize>], text: &str, cx: &mut Context<Self>) {
        if ranges.is_empty() {
            return;
        }
        self.buffer.edit(ranges, text);
        self.after_edit(cx);
    }

    /// Insert the sentence dropped from outside (Markdown image link O29). `position` (window coordinates) is the main text
    /// If it is the height, go to the place where it was dropped, if it is above the main text (tab/breadcrumbs) or there is no position, go to the caret (selection is replaced).
    /// The caret moves to the back of the inserted sentence (⌘Z returns once).
    pub fn insert_dropped_text(
        &mut self,
        position: Option<Point<Pixels>>,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let over_text = position.filter(|position| {
            self.content_origin
                .is_some_and(|origin| position.y >= origin.y)
        });
        let range = match over_text {
            Some(position) => {
                let offset = self.offset_for_position(position, window);
                offset..offset
            }
            None => self.primary().range(),
        };
        self.replace_ranges(&[range], text, cx);
    }

    /// Apply font_size / tab_size of settings (live reflection/M10-13).
    pub fn set_typography(&mut self, font_size: f32, tab_size: usize, cx: &mut Context<Self>) {
        let font_size = font_size.clamp(8.0, 32.0);
        let tab_size = tab_size.clamp(1, 16);
        if (self.font_size - font_size).abs() > f32::EPSILON || self.tab_size != tab_size {
            self.font_size = font_size;
            self.tab_size = tab_size;
            // Row height changes = No need to rebuild the wrap map even though the number of wrapping columns is the same (columns are based on the number of cells).
            cx.notify();
        }
    }

    /// Soft wrap on/off (apply settings). The next prepaint will rebuild the map.
    /// Since there is no horizontal scrolling from the moment it is turned on, the left offset is also returned.
    pub fn set_soft_wrap(&mut self, enabled: bool, cx: &mut Context<Self>) {
        if self.soft_wrap != enabled {
            self.soft_wrap = enabled;
            if enabled {
                self.scroll_left = px(0.);
            }
            cx.notify();
        }
    }

    /// ⌥Z toggle.
    fn toggle_soft_wrap(&mut self, _: &ToggleSoftWrap, _: &mut Window, cx: &mut Context<Self>) {
        self.soft_wrap = !self.soft_wrap;
        cx.notify();
    }

    /// Is this buffer markdown (preview availability/slash menu)? Untitled/unsupported extension is false.
    pub fn is_markdown(&self) -> bool {
        self.buffer
            .path()
            .map(|path| lang::language_for_path(path) == Some(lang::LanguageId::Markdown))
            .unwrap_or(false)
    }

    /// CSV / TSV (viewed as a table with ⌘⇧V, O29).
    fn is_table(&self) -> bool {
        self.buffer
            .path()
            .and_then(table_preview::table_delimiter)
            .is_some()
    }

    /// Main text ⇄ Is it possible to switch formatting display (Markdown formatting preview/CSV/TSV table)?
    /// Used to determine whether to toggle breadcrumbs.
    pub fn has_text_preview(&self) -> bool {
        self.is_markdown() || self.is_table()
    }

    /// ⌘⇧V: source ⇄ Toggle rendered preview (Markdown / CSV/TSV table / local HTML).
    fn toggle_rendered_markdown(
        &mut self,
        _: &ToggleRenderedMarkdown,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.has_text_preview() {
            self.set_rendered_markdown(!self.rendered_markdown, cx);
        } else if self.html_preview.is_some() {
            self.set_rendered_html(!self.rendered_html, cx);
        }
    }

    /// ⌘K V: Arrange/remove formatted previews to the right of Markdown text (O29).
    fn toggle_side_preview(
        &mut self,
        _: &ToggleSidePreview,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.set_side_preview(!self.side_preview, cx);
    }

    /// On/off of side-by-side preview. ON is ignored unless it is Markdown. When set to ON, only the formatted display is displayed.
    /// Solve (so you can see the text).
    pub fn set_side_preview(&mut self, on: bool, cx: &mut Context<Self>) {
        if on && !self.is_markdown() {
            return;
        }
        if on {
            self.rendered_markdown = false;
        }
        if self.side_preview != on {
            self.side_preview = on;
            cx.notify();
        }
    }

    /// Are you in the horizontal preview mode (read the breadcrumb button in the status display)?
    pub fn side_preview(&self) -> bool {
        self.side_preview
    }

    /// Markdown formatting preview (shared on the entire surface of ⌘⇧V and the right half of ⌘K V). The block picks up with the text version.
    /// (Do not reread on idle redraw).
    fn markdown_preview_element(&mut self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let version = self.buffer.version();
        if self.markdown_blocks_version != version {
            let text = self.buffer.text();
            let (front_matter, body) = markdown::split_front_matter(&text);
            self.markdown_blocks = markdown::parse(body);
            self.markdown_front_matter = front_matter;
            self.markdown_blocks_version = version;
        }
        markdown_preview::render_preview(
            &self.markdown_blocks,
            self.markdown_front_matter.as_ref(),
            &self.theme,
            self.font_size,
            self.fonts.code.clone(),
            &self.markdown_scroll,
            self.buffer.path().and_then(|path| path.parent()),
            {
                let editor = cx.entity().downgrade();
                std::rc::Rc::new(move |destination, _window, cx| {
                    // It doesn't press the preview of a closed tab, but if it's gone, it doesn't do anything.
                    if let Some(editor) = editor.upgrade() {
                        editor.update(cx, |_, cx| cx.emit(PreviewLinkClicked { destination }));
                    }
                })
            },
        )
    }

    /// Is the formatting preview in progress (the toggle button on the chrome side reads the status display)?
    pub fn rendered_markdown(&self) -> bool {
        self.rendered_markdown
    }

    /// On/off of formatted preview (from toggle handler/offscreen probe). ON in non-md is ignored.
    /// With ON, EditorElement is not drawn = the blinking paint side management (should_blink) will not run, so
    /// Explicitly stop the blinking task here to stop idle redrawing (stop blinking = protect idle CPU budget).
    pub fn set_rendered_markdown(&mut self, on: bool, cx: &mut Context<Self>) {
        if on && !self.has_text_preview() {
            return;
        }
        if self.rendered_markdown == on {
            return;
        }
        self.rendered_markdown = on;
        if on {
            self._blink_task = None;
            self.blink_visible = true;
        }
        cx.notify();
    }

    /// Is the HTML OS standard WebView preview selected?
    pub fn rendered_html(&self) -> bool {
        self.rendered_html
    }

    /// Switch local HTML source ⇄ preview. WebView is generated lazily when it is first drawn when ON.
    pub fn set_rendered_html(&mut self, on: bool, cx: &mut Context<Self>) {
        if on && self.html_preview.is_none() {
            return;
        }
        if self.rendered_html == on {
            return;
        }
        self.rendered_html = on;
        if let Some(preview) = &self.html_preview {
            preview.update(cx, |preview, cx| {
                preview.set_active(on && self.surface_active, on && self.surface_active, cx)
            });
        }
        if on {
            self._blink_task = None;
            self.blink_visible = true;
        }
        cx.notify();
    }

    /// Synchronize visibility on parent layout to native child view.
    /// Set `focus` to true only when returning to preview by switching tabs/projects.
    pub fn set_surface_active(&mut self, active: bool, focus: bool, cx: &mut Context<Self>) {
        if self.surface_active == active && !focus {
            return;
        }
        self.surface_active = active;
        if let Some(preview) = &self.html_preview {
            preview.update(cx, |preview, cx| {
                preview.set_active(
                    active && self.rendered_html,
                    focus && self.rendered_html,
                    cx,
                )
            });
        }
    }

    /// Pass/return the OS keyboard focus to the HTML preview (without changing the display state).
    /// `false` is a path that returns Japanese input to composer and search field.
    pub fn set_html_preview_key_focus(&mut self, owns: bool, cx: &mut Context<Self>) {
        let Some(preview) = &self.html_preview else {
            return;
        };
        let owns = owns && self.rendered_html && self.surface_active;
        preview.update(cx, |preview, _| preview.set_key_focus(owns));
    }

    /// Is it assumed that a native child view of the HTML preview is displayed (observing evacuation during overlay)?
    pub fn html_preview_is_active(&self, cx: &App) -> bool {
        self.html_preview
            .as_ref()
            .is_some_and(|preview| preview.read(cx).is_active())
    }

    /// Is the preview supposed to have keyboard focus (request record, not OS truth)?
    pub fn html_preview_wants_key_focus(&self, cx: &App) -> bool {
        self.html_preview
            .as_ref()
            .is_some_and(|preview| preview.read(cx).wants_key_focus())
    }

    /// Relay setting `html_preview_evict_minutes` to WebView preview (`0` = do not automatically destroy).
    pub fn set_html_preview_evict_minutes(&mut self, minutes: u64, cx: &mut Context<Self>) {
        if let Some(preview) = &self.html_preview {
            preview.update(cx, |preview, _| preview.set_evict_minutes(minutes));
        }
    }

    /// Show HTML preview **confined** (for agent-generated HTML/`webview_view::sandbox`).
    /// Distribution is only within `root`, no external communication, and no outward movement. The editor should ask "Why are you locking up?"
    /// I don't know (parents decide). The WebView is not yet generated, so nothing is lost when you replace it.
    pub fn sandbox_html_preview(&mut self, root: std::path::PathBuf, cx: &mut Context<Self>) {
        let Some(path) = self.buffer.path().map(std::path::Path::to_path_buf) else {
            return;
        };
        if self
            .html_preview
            .as_ref()
            .is_none_or(|preview| preview.read(cx).is_sandboxed())
        {
            return;
        }
        let theme = self.theme.clone();
        self.html_preview =
            Some(cx.new(move |_| webview_view::WebViewView::sandboxed(root, path, theme)));
    }

    pub fn html_preview_is_sandboxed(&self, cx: &App) -> bool {
        self.html_preview
            .as_ref()
            .is_some_and(|preview| preview.read(cx).is_sandboxed())
    }

    /// Reload the saved HTML. If it has not been generated, the first display reads the latest file and does nothing.
    pub fn reload_html_preview(&mut self, cx: &mut Context<Self>) {
        self.preview_reload_task = None; // I'm re-reading it now, so I don't need the book I reserved.
        if let Some(preview) = &self.html_preview {
            preview.update(cx, |preview, _| preview.reload());
        }
    }

    /// Reload preview after importing external changes (agent rewrite/save in other apps).
    ///
    /// **Reread only once** after the writing has calmed down. Agents can read the same file in one turn.
    /// Since you edit many times, the page will blink if you reread it each time, and there will be things like timers and forms that are being filled out.
    /// The page state also disappears every time. If the next change occurs during the grace period, the reservation will be rescheduled (Task drop = cancellation).
    fn schedule_html_preview_reload(&mut self, cx: &mut Context<Self>) {
        if self.html_preview.is_none() {
            return;
        }
        self.preview_reload_task = Some(cx.spawn(async move |editor, cx| {
            cx.background_executor()
                .timer(EXTERNAL_PREVIEW_RELOAD_DELAY)
                .await;
            let _ = editor.update(cx, |editor, cx| editor.reload_html_preview(cx));
        }));
    }

    /// **display line** at offset (when wrap is enabled). If the map is old (just before the prepaint), fall back to logical lines.
    fn display_row_for_offset(&self, snapshot: &BufferSnapshot, offset: usize) -> usize {
        let point = snapshot.byte_to_point(offset);
        if self.wrap_map.key.0 == snapshot.version() {
            self.wrap_map.logical_to_display(point.row, point.column)
        } else {
            point.row
        }
    }

    /// Total number of displayed lines (or logical lines if the map is old).
    fn total_display_rows(&self, snapshot: &BufferSnapshot) -> usize {
        if self.wrap_map.key.0 == snapshot.version() {
            self.wrap_map.total_display_rows()
        } else {
            snapshot.line_count()
        }
    }

    /// Vertical movement destination byte for each displayed line (intraline movement during wrap). If the map is old, move the logical line.
    fn vertical_display_target(
        &self,
        snapshot: &BufferSnapshot,
        head: usize,
        delta: isize,
    ) -> usize {
        if self.wrap_map.key.0 != snapshot.version() {
            return vertical(snapshot, head, delta);
        }
        let point = snapshot.byte_to_point(head);
        let display = self.wrap_map.logical_to_display(point.row, point.column);
        let total = self.wrap_map.total_display_rows();
        let target = (display as isize + delta).clamp(0, total.saturating_sub(1) as isize) as usize;
        if target == display {
            return head;
        }
        let (line, segment) = self.wrap_map.display_to_logical(target);
        let line_len = snapshot.line_len_bytes(line);
        let target_range = self.wrap_map.segment_range(line, segment, line_len);
        // Maintain relative bytes within the current segment (mono-width approximation/end-of-line clipping).
        let current_range = {
            let (c_line, c_segment) = self.wrap_map.display_to_logical(display);
            self.wrap_map
                .segment_range(c_line, c_segment, snapshot.line_len_bytes(c_line))
        };
        let relative = point.column.saturating_sub(current_range.start);
        let column = (target_range.start + relative).min(target_range.end);
        snapshot.clip_offset(snapshot.point_to_byte(BufferPoint::new(line, column)))
    }

    /// Replace theme (live preview/switch in theme selector). The next drawing will use the new color scheme.
    pub fn set_theme(&mut self, theme: Theme, cx: &mut Context<Self>) {
        self.theme = theme.clone();
        if let Some(preview) = &self.html_preview {
            preview.update(cx, |preview, _| preview.set_theme(theme));
        }
        cx.notify();
    }

    /// Replace LSP diagnostics (row + severity) (push when workspace receives publishDiagnostics).
    pub fn set_diagnostics(
        &mut self,
        diagnostics: Vec<(u32, lang::lsp::Severity)>,
        cx: &mut Context<Self>,
    ) {
        self.diagnostics = diagnostics;
        cx.notify();
    }

    /// LSP position of the main caret `(line, character)` (character is the number of **UTF-16 code units** from the beginning of the line).
    /// Pass to completion/hover/definition request.
    pub fn cursor_lsp_position(&self) -> (u32, u32) {
        self.lsp_position_for_offset(self.primary().head)
    }

    /// LSP position `(line, character[UTF-16])` at arbitrary byte offset (for hover mouse position).
    pub fn lsp_position_for_offset(&self, offset: usize) -> (u32, u32) {
        let snapshot = self.buffer.snapshot();
        let offset = snapshot.clip_offset(offset);
        let point = snapshot.byte_to_point(offset);
        let line_start = snapshot.point_to_byte(BufferPoint::new(point.row, 0));
        let utf16_line_start = self.buffer.byte_to_utf16(line_start);
        let utf16_offset = self.buffer.byte_to_utf16(offset);
        (point.row as u32, (utf16_offset - utf16_line_start) as u32)
    }

    /// Jump to LSP position `(line, character[UTF-16])` (definition jump landing).
    /// Convert UTF-16 to byte column and delegate to [`Self::reveal_position`].
    pub fn reveal_lsp_position(&mut self, line: u32, character: u32, cx: &mut Context<Self>) {
        let snapshot = self.buffer.snapshot();
        let row = (line as usize).min(snapshot.line_count().saturating_sub(1));
        let line_start = snapshot.point_to_byte(BufferPoint::new(row, 0));
        let utf16_line_start = self.buffer.byte_to_utf16(line_start);
        let target = self
            .buffer
            .utf16_to_byte(utf16_line_start + character as usize);
        let column = target.saturating_sub(line_start);
        self.reveal_position(row, column, cx);
    }

    /// Window coordinates of the main caret (bottom left). Used for the display position of the completion popup. Most recently derived from paint.
    pub fn caret_window_position(&self) -> Option<Point<Pixels>> {
        self.caret_bounds
            .map(|bounds| point(bounds.left(), bounds.bottom()))
    }

    /// Identifier prefix (ASCII alphanumeric or `_` series) immediately before the cursor.
    /// The return value is `(byte offset of the beginning of the word, prefix string)`. `(caret, "")` if it is not in the middle of a word.
    /// Commonly used for applying completion, narrowing down automatic triggers, and determining words for Esc suppression.
    pub fn identifier_prefix_at_caret(&self) -> (usize, String) {
        let head = self.primary().head;
        let all = self.buffer.text();
        let bytes = all.as_bytes();
        let mut start = head;
        while start > 0 {
            let previous = bytes[start - 1];
            if previous.is_ascii_alphanumeric() || previous == b'_' {
                start -= 1;
            } else {
                break;
            }
        }
        (start, all[start..head].to_string())
    }

    /// Up to `max_bytes` bytes of text just before the cursor (for determining trigger characters such as `::`).
    /// From the beginning of the line at the caret to the caret (Check if the Markdown slash menu is at the beginning of the line - O29).
    pub fn line_before_caret(&self) -> String {
        let head = self.primary().head;
        let snapshot = self.buffer.snapshot();
        let row = snapshot.byte_to_point(head).row;
        let line_start = snapshot.point_to_byte(BufferPoint::new(row, 0));
        self.buffer.text_range(line_start..head)
    }

    /// Insert the shape selected in the slash menu (O29): `/` before the caret + replace the typed word with `text`,
    /// Place caret at `caret` (byte position in `text`, if not, at the end). If `/` is crossed out, just the word
    /// Replace. 1 move (⌘Z once returns to `/word`).
    pub fn apply_slash_command(
        &mut self,
        text: &str,
        caret: Option<usize>,
        cx: &mut Context<Self>,
    ) {
        let head = self.primary().head;
        let (word_start, _) = self.identifier_prefix_at_caret();
        let start = if word_start > 0 && self.buffer.text_range(word_start - 1..word_start) == "/" {
            word_start - 1
        } else {
            word_start
        };
        self.buffer.edit(&[start..head], text);
        let cursor = start + caret.unwrap_or(text.len()).min(text.len());
        self.buffer.set_selections(vec![Selection::cursor(cursor)]);
        self.after_edit(cx);
    }

    pub fn text_before_caret(&self, max_bytes: usize) -> String {
        let head = self.primary().head;
        self.buffer.text_range(head.saturating_sub(max_bytes)..head)
    }

    /// Replace the entire buffer (hot exit restoration). 1 Transaction = Undo allows you to return to the state before restoration.
    pub fn replace_all_text(&mut self, text: &str, cx: &mut Context<Self>) {
        let len = self.buffer.len_bytes();
        self.buffer.edit(&[0..len], text);
        self.after_edit(cx);
    }

    /// Backspace once (for type-through of completion popup; same post-processing as via action).
    pub fn delete_backward_char(&mut self, cx: &mut Context<Self>) {
        self.buffer.delete_backward();
        self.after_edit(cx);
    }

    /// Insert text at caret (for type-through in completion popup).
    /// Same post-processing as normal type + emit [`EditorInputEvent::Typed`] (used by automatic trigger to re-narrow down).
    pub fn insert_text(&mut self, text: &str, cx: &mut Context<Self>) {
        if text.is_empty() {
            return;
        }
        self.buffer.insert(text);
        self.after_edit(cx);
        cx.emit(EditorInputEvent::Typed(text.to_string()));
    }

    /// LSP position range (UTF-16 line/char) to byte range (for TextEdit application of format/rename).
    pub fn lsp_range_to_bytes(
        &self,
        start_line: u32,
        start_character: u32,
        end_line: u32,
        end_character: u32,
    ) -> Range<usize> {
        let snapshot = self.buffer.snapshot();
        let to_byte = |line: u32, character: u32| -> usize {
            let row = (line as usize).min(snapshot.line_count().saturating_sub(1));
            let line_start = snapshot.point_to_byte(BufferPoint::new(row, 0));
            let utf16_line_start = self.buffer.byte_to_utf16(line_start);
            self.buffer
                .utf16_to_byte(utf16_line_start + character as usize)
        };
        let start = to_byte(start_line, start_character);
        let end = to_byte(end_line, end_character).max(start);
        start..end
    }

    /// Apply LSP TextEdit group (byte range converted) in 1 Transaction and keep the caret position roughly.
    pub fn apply_lsp_edits(&mut self, edits: Vec<(Range<usize>, String)>, cx: &mut Context<Self>) {
        if edits.is_empty() {
            return;
        }
        // Save the caret (row, column) before editing → clamp it back to the same coordinates after applying.
        let snapshot = self.buffer.snapshot();
        let caret_point = snapshot.byte_to_point(self.primary().head);
        let scroll_top = self.scroll_top;
        self.buffer.edit_batch(&edits);
        let snapshot = self.buffer.snapshot();
        let restored = snapshot.point_to_byte(BufferPoint::new(
            caret_point.row.min(snapshot.line_count().saturating_sub(1)),
            caret_point.column,
        ));
        self.buffer
            .set_selections(vec![Selection::cursor(restored)]);
        self.after_edit(cx);
        // Maintain scrolling so that the screen does not jump due to formatting (clamp only).
        self.scroll_top = scroll_top.max(px(0.)).min(self.max_scroll_top());
    }

    /// Apply completion (replace the identifier prefix before the cursor with `text`).
    pub fn apply_completion(&mut self, text: &str, cx: &mut Context<Self>) {
        let head = self.primary().head;
        let (start, _) = self.identifier_prefix_at_caret();
        self.buffer.edit(&[start..head], text);
        let new_cursor = start + text.len();
        self.buffer
            .set_selections(vec![Selection::cursor(new_cursor)]);
        self.after_edit(cx);
    }

    // ── Tracking external changes (watch platform/M10) ──

    /// Handle the watch event (something happened to this file).
    /// Events caused by own save (revision match) are ignored. Automatic reload if no editing,
    /// If dirty, flag for warning bar (never overwrite).
    pub fn handle_external_change(&mut self, cx: &mut Context<Self>) {
        match self.buffer.disk_probably_unchanged() {
            Some(true) => {
                // Saved by me or already synced.
                if self.external_changed {
                    self.external_changed = false;
                    cx.notify();
                }
            }
            Some(false) if !self.buffer.is_dirty() => self.reload_from_disk(cx),
            Some(false) => {
                self.external_changed = true;
                cx.notify();
            }
            // Deletion/inaccessibility: Warn if dirty (you can save again), do nothing if not edited (v1).
            None => {
                if self.buffer.is_dirty() && self.buffer.path().is_some() {
                    self.external_changed = true;
                    cx.notify();
                }
            }
        }
    }

    /// Remote version of [`Self::handle_external_change`]. Metadata verification and reloading are SSH round trips, so
    /// Don't wait on the UI thread, read in the background and then reflect. When reflecting, "While reading, save
    /// Use revision to check if it has been reloaded, and dirty to check if it has started editing.
    /// Reread from disk (auto reload/'Reload' in warning bar). Clamp while maintaining scrolling.
    pub fn reload_from_disk(&mut self, cx: &mut Context<Self>) {
        if let Err(error) = self.buffer.reload() {
            eprintln!("Failed to reload: {error:#}");
            return;
        }
        self.after_reload(cx);
    }

    /// Rebuild the display after reloading (collapse warning bar, discard IME conversion, highlight and scroll).
    fn after_reload(&mut self, cx: &mut Context<Self>) {
        self.external_changed = false;
        // Only save (`save_impl`) was rereading the preview, and the external change path was missing =
        // Even after the agent rewrote the HTML, the preview remained outdated (ROADMAP M16 C1).
        self.schedule_html_preview_reload(cx);
        self.marked_range = None;
        self.refresh_highlights();
        self.scroll_top = self.scroll_top.max(px(0.)).min(self.max_scroll_top());
        cx.notify();
    }

    /// Warning bar "as is" = Collapse only the warning (conflict detection when saving remains as a last resort).
    pub fn dismiss_external_change(&mut self, cx: &mut Context<Self>) {
        if self.external_changed {
            self.external_changed = false;
            cx.notify();
        }
    }

    /// Should there be a warning bar for external changes?
    pub fn is_externally_changed(&self) -> bool {
        self.external_changed
    }

    /// Recompute gutter diff explicitly (e.g. when watch detects a change in git state).
    pub fn refresh_diff(&mut self, cx: &mut Context<Self>) {
        self.schedule_diff(cx);
    }

    /// Recalculate gutter diff (HEAD vs current buffer). Called from prepaint every time version changes during editing.
    /// Debounce 250ms, git execution in background thread, continuous editing fold into one generation number (keep idle 0%).
    /// plain / Untitled files have no diff.
    fn schedule_diff(&mut self, cx: &mut Context<Self>) {
        let Some(path) = self.buffer.path().map(|path| path.to_path_buf()) else {
            if !self.diff_hunks.is_empty() {
                self.diff_hunks.clear();
                cx.notify();
            }
            return;
        };
        self.diff_gen = self.diff_gen.wrapping_add(1);
        let generation = self.diff_gen;
        let text = self.buffer.text();
        let host = self.buffer.host().clone();
        cx.spawn(async move |editor, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(250))
                .await;
            // Is it still the latest edit (if a subsequent edit has arrived, discard it = debounce).
            let latest = editor
                .update(cx, |editor, _| editor.diff_gen == generation)
                .unwrap_or(false);
            if !latest {
                return;
            }
            // Git calls (blocking) are executed in a background thread.
            let hunks = cx
                .background_executor()
                .spawn(async move { project::buffer_diff_on(host.as_ref(), &path, &text) })
                .await;
            let _ = editor.update(cx, |editor, cx| {
                if editor.diff_gen == generation {
                    editor.diff_hunks = hunks;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// The entire current text (read by composer on send).
    pub fn plain_text(&self) -> String {
        self.buffer.text()
    }

    /// The text of the first line (not including the trailing newline). Used by composer's parent to read `/` at the beginning of the line
    /// (don't duplicate the full text on every change).
    pub fn first_line_text(&self) -> String {
        self.buffer.snapshot().line_text(0)
    }

    /// Is the IME being converted (there are undefined characters)? Whether composer's parent opens completion/preempts Enter
    /// Used to decide (Enter during conversion is confirmation, not selection or submission).
    pub fn has_marked_text(&self) -> bool {
        self.marked_range.is_some()
    }

    /// Replace text (for composer draft pour/development probe).
    pub fn set_plain_text(&mut self, text: &str, cx: &mut Context<Self>) {
        self.buffer = Buffer::from_str(text);
        self.buffer
            .set_selections(vec![Selection::cursor(text.len())]);
        self.marked_range = None;
        self.highlight_version = self.buffer.version();
        self.invalidate_wrap_map();
        self.pending_caret_reveal = true; // Move the trailing caret to the visible range (also when wrapping)
        cx.notify();
    }

    /// After replacing the entire buffer, make sure to recreate the wrapping table in the next prepaint.
    /// The version of the new buffer starts from 0, so the previous buffer also has version 0 (no keys were pressed).
    /// composer/replacement), the table keys match and the old table remains, **only the first row appears**.
    fn invalidate_wrap_map(&mut self) {
        let lines = self.buffer.snapshot().line_count();
        self.wrap_map = WrapMap::identity(lines, (u64::MAX, 0, false));
    }

    /// Return text to empty (after composer send).
    pub fn clear(&mut self, cx: &mut Context<Self>) {
        self.buffer = Buffer::new();
        self.marked_range = None;
        self.highlight_version = self.buffer.version();
        self.invalidate_wrap_map();
        if let Some(highlighter) = self.highlighter.as_mut() {
            highlighter.reparse_full("");
        }
        self.scroll_top = px(0.);
        cx.notify();
    }

    /// Lines covered by the main selection (1 start and end inclusive). If there is no selection, just the caret line. Multiple line selection
    /// If it ends at the beginning of the next line, do not include that line (as it looks when you select the entire line).
    pub fn primary_line_range(&self) -> (usize, usize) {
        let selection = self.primary();
        let snapshot = self.buffer.snapshot();
        let (low, high) = if selection.anchor <= selection.head {
            (selection.anchor, selection.head)
        } else {
            (selection.head, selection.anchor)
        };
        let start = snapshot.byte_to_point(low);
        let end = snapshot.byte_to_point(high);
        selection_line_span((start.row, start.column), (end.row, end.column))
    }

    /// 1 starting cursor position `(row, column)` for statusbar. The column is the number of characters in the row (not bytes).
    pub fn cursor_display(&self) -> (usize, usize) {
        let head = self.primary().head;
        let snapshot = self.buffer.snapshot();
        let point = snapshot.byte_to_point(head);
        let line_text = snapshot.line_text(point.row);
        let column = line_text
            .get(..point.column.min(line_text.len()))
            .map(|prefix| prefix.chars().count())
            .unwrap_or(0);
        (point.row + 1, column + 1)
    }

    /// Language label for statusbar (from extension; unknown extensions are capitalized, no extension is `None`).
    pub fn language_label(&self) -> Option<SharedString> {
        let path = self.buffer.path()?;
        if let Some(language) = lang::language_for_path(path) {
            return Some(SharedString::from(language.label()));
        }
        let extension = path.extension()?.to_str()?;
        let name = if extension.eq_ignore_ascii_case("txt") {
            "Text".to_string()
        } else {
            extension.to_uppercase()
        };
        Some(SharedString::from(name))
    }

    /// Set the caret/current line accent color (use the active project color).
    pub fn set_accent(&mut self, color: gpui::Hsla, cx: &mut Context<Self>) {
        self.accent = color;
        cx.notify();
    }

    /// Current accent color (used to determine whether the parent should "repaint only if it is different from the current color").
    pub fn accent(&self) -> gpui::Hsla {
        self.accent
    }

    fn line_height(&self) -> Pixels {
        px(self.line_height_value())
    }

    /// The display height of the current content (number of visible lines after wrapping x line height). Read by composer's auto-grow.
    /// wrap While the map is old (immediately after editing/before prepaint), use the **number of displayed lines of the previous map**.
    /// If you reduce the number of lines to logical, the number of lines will be drastically reduced due to long sentences during wrapping, and every time you press a key,
    /// Height vibration (flickering) of "shrink → return in next frame" (2026-08-30/Available in AI full screen).
    /// Converges to the next frame via [`ComposerEvent::ContentHeightChanged`] to a positive value.
    pub fn content_height(&self) -> Pixels {
        let snapshot = self.buffer.snapshot();
        // key.2 = wrap on. When set to off, it changes to the number of logical lines only when it is old (it is the same value because it is an identity map).
        let rows = if self.wrap_map.key.0 == snapshot.version() || self.wrap_map.key.2 {
            self.wrap_map.total_display_rows()
        } else {
            snapshot.line_count()
        };
        self.line_height() * rows as f32
    }

    /// Actual value of line height (font_size × 23/13 ratio). Use this for prepaint, hit testing, and scroll calculations.
    fn line_height_value(&self) -> f32 {
        self.font_size * (LINE_HEIGHT / FONT_SIZE)
    }

    fn primary(&self) -> Selection {
        self.buffer
            .selections()
            .first()
            .copied()
            .unwrap_or(Selection::cursor(0))
    }

    // ── Cursor movement ──

    fn apply_cursor<F>(&mut self, extend: bool, compute: F, cx: &mut Context<Self>)
    where
        F: Fn(&BufferSnapshot, &Selection) -> usize,
    {
        let snapshot = self.buffer.snapshot();
        let moved: Vec<Selection> = self
            .buffer
            .selections()
            .iter()
            .map(|selection| {
                let head = compute(&snapshot, selection);
                if extend {
                    Selection::new(selection.anchor, head)
                } else {
                    Selection::cursor(head)
                }
            })
            .collect();
        self.buffer.set_selections(moved);
        self.marked_range = None;
        self.blink_visible = true; // Materialize the caret immediately after moving the cursor
        self.pending_caret_reveal = true;
        cx.notify();
    }

    fn move_left(&mut self, _: &MoveLeft, _: &mut Window, cx: &mut Context<Self>) {
        self.apply_cursor(
            false,
            |snapshot, selection| {
                if selection.is_empty() {
                    snapshot.prev_char_boundary(selection.head)
                } else {
                    selection.start()
                }
            },
            cx,
        );
    }

    fn move_right(&mut self, _: &MoveRight, _: &mut Window, cx: &mut Context<Self>) {
        self.apply_cursor(
            false,
            |snapshot, selection| {
                if selection.is_empty() {
                    snapshot.next_char_boundary(selection.head)
                } else {
                    selection.end()
                }
            },
            cx,
        );
    }

    fn move_up(&mut self, _: &MoveUp, _: &mut Window, cx: &mut Context<Self>) {
        self.move_vertical(-1, false, cx);
    }

    fn move_down(&mut self, _: &MoveDown, _: &mut Window, cx: &mut Context<Self>) {
        self.move_vertical(1, false, cx);
    }

    /// Vertical movement in display line units (soft wrap compatible/M10-12). If off, matches logical lines.
    fn move_vertical(&mut self, delta: isize, extend: bool, cx: &mut Context<Self>) {
        let snapshot = self.buffer.snapshot();
        let len = self.buffer.len_bytes();
        let moved: Vec<Selection> = self
            .buffer
            .selections()
            .iter()
            .map(|selection| {
                let mut head = self.vertical_display_target(&snapshot, selection.head, delta);
                // In flat input (composer, etc.), move the ↑ on the first line and ↓ on the last line to the beginning/end of the document
                // = Standard for chat input. It works only when it cannot move vertically (= reaches the end), so
                // Continue normal line movement for intermediate lines.
                if self.plain && head == selection.head {
                    head = if delta < 0 { 0 } else { len };
                }
                if extend {
                    Selection::new(selection.anchor, head)
                } else {
                    Selection::cursor(head)
                }
            })
            .collect();
        self.buffer.set_selections(moved);
        self.marked_range = None;
        self.blink_visible = true;
        self.pending_caret_reveal = true;
        cx.notify();
    }

    fn move_to_line_start(&mut self, _: &MoveToLineStart, _: &mut Window, cx: &mut Context<Self>) {
        self.apply_cursor(
            false,
            |snapshot, selection| line_edge(snapshot, selection.head, false),
            cx,
        );
    }

    fn move_to_line_end(&mut self, _: &MoveToLineEnd, _: &mut Window, cx: &mut Context<Self>) {
        self.apply_cursor(
            false,
            |snapshot, selection| line_edge(snapshot, selection.head, true),
            cx,
        );
    }

    fn select_left(&mut self, _: &SelectLeft, _: &mut Window, cx: &mut Context<Self>) {
        self.apply_cursor(
            true,
            |snapshot, selection| snapshot.prev_char_boundary(selection.head),
            cx,
        );
    }

    fn select_right(&mut self, _: &SelectRight, _: &mut Window, cx: &mut Context<Self>) {
        self.apply_cursor(
            true,
            |snapshot, selection| snapshot.next_char_boundary(selection.head),
            cx,
        );
    }

    fn select_up(&mut self, _: &SelectUp, _: &mut Window, cx: &mut Context<Self>) {
        self.move_vertical(-1, true, cx);
    }

    fn select_down(&mut self, _: &SelectDown, _: &mut Window, cx: &mut Context<Self>) {
        self.move_vertical(1, true, cx);
    }

    fn select_all(&mut self, _: &SelectAll, _: &mut Window, cx: &mut Context<Self>) {
        let len = self.buffer.len_bytes();
        self.buffer.set_selections(vec![Selection::new(0, len)]);
        self.marked_range = None;
        cx.notify();
    }

    fn copy(&mut self, _: &Copy, _: &mut Window, cx: &mut Context<Self>) {
        let selection = self.primary();
        if selection.is_empty() {
            // Give the empty selection copy to the parent without consuming it. GPUI action flows from leaf→root, so
            // Yielding allows agent_panel to pick up the drag-selected copy of transcript (M13).
            cx.propagate();
            return;
        }
        let text = self.buffer.text_range(selection.range());
        cx.write_to_clipboard(gpui::ClipboardItem::new_string(text));
    }

    fn cut(&mut self, _: &Cut, _: &mut Window, cx: &mut Context<Self>) {
        let selection = self.primary();
        if selection.is_empty() {
            return;
        }
        let text = self.buffer.text_range(selection.range());
        cx.write_to_clipboard(gpui::ClipboardItem::new_string(text));
        self.buffer.insert(""); // Replace selection with empty = delete
        self.after_edit(cx);
    }

    /// For development: Causes paste directly from clipboard (offscreen validation, same path as real ⌘V).
    #[cfg(debug_assertions)]
    pub fn debug_paste(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.paste(&Paste, window, cx);
    }

    fn paste(&mut self, _: &Paste, _window: &mut Window, cx: &mut Context<Self>) {
        let Some(item) = cx.read_from_clipboard() else {
            return;
        };
        // Paste the text if it is available (copying from the web will include both text and images.
        // What I want in the input field is characters). If it is just an image (screenshot), composer will pass it to the parent.
        if let Some(text) = item.text() {
            self.buffer.insert(&text);
            self.after_edit(cx);
            return;
        }
        if !self.plain {
            return;
        }
        for entry in item.into_entries() {
            if let gpui::ClipboardEntry::Image(image) = entry {
                cx.emit(PastedImage {
                    format: image.format,
                    bytes: image.bytes,
                });
            }
        }
    }

    // ── Edit ──

    fn backspace(&mut self, _: &Backspace, _: &mut Window, cx: &mut Context<Self>) {
        self.buffer.delete_backward();
        self.after_edit(cx);
    }

    fn delete(&mut self, _: &Delete, _: &mut Window, cx: &mut Context<Self>) {
        self.buffer.delete_forward();
        self.after_edit(cx);
    }

    // ── Editing gestures (M10-9): Word movement/deletion, line operations, comments, indentation ──

    fn move_word_left(&mut self, _: &MoveWordLeft, _: &mut Window, cx: &mut Context<Self>) {
        self.apply_cursor(
            false,
            |snapshot, selection| snapshot.prev_word_boundary(selection.head),
            cx,
        );
    }

    fn move_word_right(&mut self, _: &MoveWordRight, _: &mut Window, cx: &mut Context<Self>) {
        self.apply_cursor(
            false,
            |snapshot, selection| snapshot.next_word_boundary(selection.head),
            cx,
        );
    }

    fn select_word_left(&mut self, _: &SelectWordLeft, _: &mut Window, cx: &mut Context<Self>) {
        self.apply_cursor(
            true,
            |snapshot, selection| snapshot.prev_word_boundary(selection.head),
            cx,
        );
    }

    fn select_word_right(&mut self, _: &SelectWordRight, _: &mut Window, cx: &mut Context<Self>) {
        self.apply_cursor(
            true,
            |snapshot, selection| snapshot.next_word_boundary(selection.head),
            cx,
        );
    }

    fn delete_word_backward(
        &mut self,
        _: &DeleteWordBackward,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.buffer.delete_word_backward();
        self.after_edit(cx);
    }

    fn move_to_start(&mut self, _: &MoveToStart, _: &mut Window, cx: &mut Context<Self>) {
        self.apply_cursor(false, |_, _| 0, cx);
    }

    fn move_to_end(&mut self, _: &MoveToEnd, _: &mut Window, cx: &mut Context<Self>) {
        self.apply_cursor(false, |snapshot, _| snapshot.len_bytes(), cx);
    }

    // ── Selection and deletion of start/end of line/beginning/end of document (mac standard text editing/2026-09-05) ──

    fn select_to_line_start(
        &mut self,
        _: &SelectToLineStart,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.apply_cursor(
            true,
            |snapshot, selection| line_edge(snapshot, selection.head, false),
            cx,
        );
    }

    fn select_to_line_end(&mut self, _: &SelectToLineEnd, _: &mut Window, cx: &mut Context<Self>) {
        self.apply_cursor(
            true,
            |snapshot, selection| line_edge(snapshot, selection.head, true),
            cx,
        );
    }

    fn select_to_start(&mut self, _: &SelectToStart, _: &mut Window, cx: &mut Context<Self>) {
        self.apply_cursor(true, |_, _| 0, cx);
    }

    fn select_to_end(&mut self, _: &SelectToEnd, _: &mut Window, cx: &mut Context<Self>) {
        self.apply_cursor(true, |snapshot, _| snapshot.len_bytes(), cx);
    }

    fn delete_word_forward(
        &mut self,
        _: &DeleteWordForward,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.buffer.delete_word_forward();
        self.after_edit(cx);
    }

    fn delete_to_line_start(
        &mut self,
        _: &DeleteToLineStart,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.buffer.delete_to_line_start();
        self.after_edit(cx);
    }

    fn delete_to_line_end(&mut self, _: &DeleteToLineEnd, _: &mut Window, cx: &mut Context<Self>) {
        self.buffer.delete_to_line_end();
        self.after_edit(cx);
    }

    fn move_line_up(&mut self, _: &MoveLineUp, _: &mut Window, cx: &mut Context<Self>) {
        if self.buffer.move_lines(false).is_some() {
            self.after_edit(cx);
        }
    }

    fn move_line_down(&mut self, _: &MoveLineDown, _: &mut Window, cx: &mut Context<Self>) {
        if self.buffer.move_lines(true).is_some() {
            self.after_edit(cx);
        }
    }

    fn duplicate_line_up(&mut self, _: &DuplicateLineUp, _: &mut Window, cx: &mut Context<Self>) {
        self.buffer.duplicate_lines(false);
        self.after_edit(cx);
    }

    fn duplicate_line_down(
        &mut self,
        _: &DuplicateLineDown,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.buffer.duplicate_lines(true);
        self.after_edit(cx);
    }

    fn delete_line(&mut self, _: &DeleteLine, _: &mut Window, cx: &mut Context<Self>) {
        self.buffer.delete_lines();
        self.after_edit(cx);
    }

    /// ⌘/ Comment toggle (language-specific prefix/supported languages only).
    fn toggle_comment(&mut self, _: &ToggleComment, _: &mut Window, cx: &mut Context<Self>) {
        let Some(prefix) = self
            .buffer
            .path()
            .and_then(|path| path.extension())
            .and_then(|extension| extension.to_str())
            .and_then(lang::comment_prefix)
        else {
            return;
        };
        self.buffer.toggle_comment(prefix);
        self.after_edit(cx);
    }

    /// Tab: If there is a selection, line indentation, otherwise insert a blank space (`DEFAULT_TAB_SIZE`. Setting wiring is M10-13).
    fn tab_indent(&mut self, _: &TabIndent, _: &mut Window, cx: &mut Context<Self>) {
        let any_selection = self
            .buffer
            .selections()
            .iter()
            .any(|selection| !selection.is_empty());
        if any_selection {
            self.buffer.indent_lines(self.tab_size);
        } else {
            self.buffer.insert(&" ".repeat(self.tab_size));
        }
        self.after_edit(cx);
    }

    fn indent(&mut self, _: &Indent, _: &mut Window, cx: &mut Context<Self>) {
        self.buffer.indent_lines(self.tab_size);
        self.after_edit(cx);
    }

    fn outdent(&mut self, _: &Outdent, _: &mut Window, cx: &mut Context<Self>) {
        self.buffer.outdent_lines(self.tab_size);
        self.after_edit(cx);
    }

    // ── multi-cursor(M10-10) ──

    /// ⌘D. Select Word → Add Next Match. Scroll to see new selection.
    fn select_next(&mut self, _: &SelectNext, _: &mut Window, cx: &mut Context<Self>) {
        if self.buffer.select_next_occurrence() {
            if let Some(last) = self.buffer.selections().iter().map(|s| s.end()).max() {
                self.pending_reveal = Some(last);
            }
            self.blink_visible = true;
            cx.notify();
        }
    }

    fn add_cursor_above(&mut self, _: &AddCursorAbove, _: &mut Window, cx: &mut Context<Self>) {
        if self.buffer.add_cursor_vertically(false) {
            self.blink_visible = true;
            cx.notify();
        }
    }

    fn add_cursor_below(&mut self, _: &AddCursorBelow, _: &mut Window, cx: &mut Context<Self>) {
        if self.buffer.add_cursor_vertically(true) {
            self.blink_visible = true;
            cx.notify();
        }
    }

    /// Esc. Collapse multiple selections into one (does nothing if it's single = doesn't interfere with other overlay Escs).
    ///
    /// **The key is not to crush it when it is not folded**. GPUI uses propagation before calling action listener.
    /// Because it stops (`Window::dispatch_action_on_node`), `cx.propagate()` can be executed without doing anything.
    /// Esc dies here unless you say so. The default keymap is `escape` in `Editor` context.
    /// Assigned to `editor::Cancel` = When the input field has focus, the parent's Esc
    /// (Agent panel turn interruption, etc.) could not be reached (2026-09-11).
    fn cancel(&mut self, _: &Cancel, _: &mut Window, cx: &mut Context<Self>) {
        if self.buffer.collapse_to_primary() {
            self.blink_visible = true;
            cx.notify();
            return;
        }
        cx.propagate();
    }

    fn newline(&mut self, _: &Newline, _: &mut Window, cx: &mut Context<Self>) {
        // Enter If sending is enabled, leave sending to parent. However, **Do not send during IME conversion (with marked_range)**
        // = The key to not sending the wrong message when pressing Enter to confirm the Japanese conversion (the pain point of `docs/JOURNAL.md`).
        if self.submit_on_enter && self.marked_range.is_none() {
            cx.emit(ComposerEvent::Submit);
            return;
        }
        if self.plain {
            self.buffer.insert("\n");
        } else {
            // Automatic indentation (previous line inheritance + 1 column at block start. M10-9).
            self.buffer.insert_newline_indented(self.tab_size);
        }
        self.after_edit(cx);
    }

    /// Always insert a line break (when you want to insert a line break even if Enter sending is enabled = Shift+Enter). Never send it.
    fn insert_newline(&mut self, _: &InsertNewline, _: &mut Window, cx: &mut Context<Self>) {
        self.buffer.insert("\n");
        self.after_edit(cx);
    }

    fn undo(&mut self, _: &Undo, _: &mut Window, cx: &mut Context<Self>) {
        self.buffer.undo();
        self.after_edit(cx);
    }

    fn redo(&mut self, _: &Redo, _: &mut Window, cx: &mut Context<Self>) {
        self.buffer.redo();
        self.after_edit(cx);
    }

    /// ⌘S Save. Writes to background thread (remote can block for 30s — ARCHITECTURE §9).
    /// If edited while saving, it remains dirty (version comparison of `complete_save`).
    /// Save (background writing). Public version called from workspace's SaveActive / save format.
    pub fn save_now(&mut self, cx: &mut Context<Self>) {
        self.save_impl(cx);
    }

    fn save(&mut self, _: &Save, _: &mut Window, cx: &mut Context<Self>) {
        self.save_impl(cx);
    }

    fn save_impl(&mut self, cx: &mut Context<Self>) {
        if self.save_in_flight {
            // I was asked again while writing (this overlapped with the repeated pressing of ⌘S and auto-save). If you write two books at the same time,
            // I tried to write the latter part using the revision at the time of reading, and saw the previous post as ``changed outside''.
            // Rejected. After it's finished, if it's not saved yet, I'll write it again.
            self.save_queued = true;
            return;
        }
        let Some(pending) = self.buffer.prepare_save() else {
            eprintln!("Save destination not set (untitled buffer)");
            return;
        };
        let saved_version = pending.version;
        self.save_in_flight = true;
        cx.spawn(async move |editor, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { pending.write() })
                .await;
            // Err = Tab closed while writing (writing itself has already been completed).
            editor
                .update(cx, |editor, cx| {
                    editor.save_in_flight = false;
                    let queued = std::mem::take(&mut editor.save_queued);
                    match result {
                        Ok(revision) => {
                            editor.buffer.complete_save(revision, saved_version);
                            editor.reload_html_preview(cx);
                            if queued && editor.buffer.is_dirty() {
                                editor.save_impl(cx);
                            }
                        }
                        Err(error) => eprintln!("Failed to save: {error:#}"),
                    }
                    cx.notify();
                })
                .ok();
        })
        .detach();
        cx.notify();
    }

    fn after_edit(&mut self, cx: &mut Context<Self>) {
        self.marked_range = None;
        self.blink_visible = true; // Materialize the caret immediately after editing (so that it does not disappear when the blinking is OFF)
        self.refresh_highlights();
        self.pending_caret_reveal = true;
        cx.notify();
    }

    /// Highlight tracking is done by prepaint (incremental parsing/M11-8). Only when needed for version comparison.
    fn refresh_highlights(&mut self) {
        // Do nothing (retained for compatibility. Parse using sync_highlight_tree in prepaint).
    }

    /// Call prepaint at the beginning: If buffer version is ahead, make Tree follow it.
    /// Single edit is incremental (Tree::edit + differential parsing), other (multiple edits/undo/redo/reload) is full text.
    fn sync_highlight_tree(&mut self) {
        let version = self.buffer.version();
        if version == self.highlight_version {
            return;
        }
        self.highlight_version = version;
        let Some(highlighter) = self.highlighter.as_mut() else {
            return;
        };
        let text = self.buffer.text();
        match self.buffer.last_change() {
            Some(edits) if edits.len() == 1 => {
                let (start, old, new) = (&edits[0].0, &edits[0].1, &edits[0].2);
                highlighter.apply_edit(&text, *start, old, new);
            }
            _ => highlighter.reparse_full(&text),
        }
    }

    // ── Scroll ──

    fn on_scroll_wheel(&mut self, event: &ScrollEvent, _: &mut Window, cx: &mut Context<Self>) {
        let delta = event.delta.pixel_delta(self.line_height());
        let delta_y = f32::from(delta.y);
        // Horizontal: Horizontal tilt of the wheel, horizontal pan of the trackpad, ⇧+wheel when the OS does not convert.
        let mut delta_x = f32::from(delta.x);
        if delta_x == 0.0 && event.modifiers.shift {
            delta_x = delta_y;
        }
        let before = (self.scroll_top, self.scroll_left);
        self.scroll_top = (self.scroll_top - px(delta_y))
            .max(px(0.))
            .min(self.max_scroll_top());
        self.scroll_left = (self.scroll_left - px(delta_x))
            .max(px(0.))
            .min(self.max_scroll_left());
        if (self.scroll_top, self.scroll_left) != before {
            self.cancel_hover(cx); // Anchor shifts when scrolling → Hover disappears
        }
        cx.notify();
    }

    fn max_scroll_top(&self) -> Pixels {
        let snapshot = self.buffer.snapshot();
        let total = self.line_height() * self.total_display_rows(&snapshot) as f32;
        (total - self.viewport_height).max(px(0.))
    }

    /// Maximum amount (px) that can be scrolled horizontally. Always 0 for wrap on/plain (composer).
    fn max_scroll_left(&self) -> Pixels {
        self.max_scroll_left_with(self.content_width)
    }

    fn max_scroll_left_with(&self, content_width: Pixels) -> Pixels {
        if self.plain || self.soft_wrap {
            return px(0.);
        }
        (self.max_line_width + px(H_SCROLL_SLACK) - content_width).max(px(0.))
    }

    /// One page of the keyboard (90% of the viewport, slightly overlapping the front and back). Same step length as ui::scroll.
    fn page_step(&self) -> f32 {
        (f32::from(self.viewport_height) * (1.0 - ui::PAGE_OVERLAP)).max(1.0)
    }

    /// Change the scroll position with a clamp, remove hover and redraw only when it moves.
    /// The caret does not move (only the display area moves).
    fn set_scroll_top(&mut self, value: Pixels, cx: &mut Context<Self>) {
        let next = value.max(px(0.)).min(self.max_scroll_top());
        if (f32::from(next - self.scroll_top)).abs() < 0.5 {
            return;
        }
        self.scroll_top = next;
        self.cancel_hover(cx);
        cx.notify();
    }

    fn set_scroll_left(&mut self, value: Pixels, cx: &mut Context<Self>) {
        let next = value.max(px(0.)).min(self.max_scroll_left());
        if (f32::from(next - self.scroll_left)).abs() < 0.5 {
            return;
        }
        self.scroll_left = next;
        self.cancel_hover(cx);
        cx.notify();
    }

    // ── Keyboard scroll (PageUp/PageDown, ⌃↑/⌃↓, ⌃Home/⌃End, Shared ui action)──
    // Binding is keymap's Editor context. plain(composer) does not pick up these =
    // The action bubbles to the parent surface (transcript, etc.) and maintains the previous behavior.

    fn scroll_page_up(&mut self, _: &ui::ScrollPageUp, _: &mut Window, cx: &mut Context<Self>) {
        self.set_scroll_top(self.scroll_top - px(self.page_step()), cx);
    }

    fn scroll_page_down(&mut self, _: &ui::ScrollPageDown, _: &mut Window, cx: &mut Context<Self>) {
        self.set_scroll_top(self.scroll_top + px(self.page_step()), cx);
    }

    fn scroll_line_up(&mut self, _: &ui::ScrollLineUp, _: &mut Window, cx: &mut Context<Self>) {
        self.set_scroll_top(self.scroll_top - self.line_height(), cx);
    }

    fn scroll_line_down(&mut self, _: &ui::ScrollLineDown, _: &mut Window, cx: &mut Context<Self>) {
        self.set_scroll_top(self.scroll_top + self.line_height(), cx);
    }

    fn scroll_to_top(&mut self, _: &ui::ScrollToTop, _: &mut Window, cx: &mut Context<Self>) {
        self.set_scroll_top(px(0.), cx);
    }

    fn scroll_to_bottom(&mut self, _: &ui::ScrollToBottom, _: &mut Window, cx: &mut Context<Self>) {
        self.set_scroll_top(self.max_scroll_top(), cx);
    }

    /// Remeasure the drawing width of all lines of wrap off (materials for maximum horizontal scrolling and horizontal bar dimensions).
    /// A single edit that is one version advanced is only for that line area, other than that (multiple edits, undo/redo/reload, first time)
    /// Remeasure everything (same moderation as full text reparse of highlights. shape is GPUI line layout
    /// It's cached, so even if it's a full text, it's lighter from the second time onwards).
    fn update_line_widths(
        &mut self,
        snapshot: &BufferSnapshot,
        font: &gpui::Font,
        window: &mut Window,
    ) {
        let font_size = self.font_size;
        let mut width_of = |text: &str| {
            f32::from(shape_with_font(text, font, gpui::black(), font_size, window).width)
        };
        // For width measurement with single color 1 run, drawing is done with highlight run (Bold/Italic).
        // Use H_SCROLL_SLACK of max_scroll_left to compensate for the difference in advance by a few pixels.
        let previous_version = self.line_widths_key.as_ref().map(|key| key.0);
        // Incremental update is valid when "exactly one version has advanced since the previous measurement and there is one edit"
        // Time only (version +1 for one edit). Remeasure everything else.
        let single_edit = self
            .buffer
            .last_change()
            .is_some_and(|edits| edits.len() == 1);
        let splice = if single_edit
            && !self.line_widths.is_empty()
            && previous_version.map_or(false, |version| {
                version.wrapping_add(1) == snapshot.version()
            }) {
            let edits = self.buffer.last_change().unwrap();
            let (start, old, new) = (&edits[0].0, edits[0].1.as_str(), edits[0].2.as_str());
            let row = snapshot.byte_to_point(*start).row as usize;
            // Even if the text is empty, it means that you have rewritten that line, so at least one line.
            let old_lines = if old.is_empty() {
                1
            } else {
                old.split('\n').count()
            };
            let new_lines = if new.is_empty() {
                1
            } else {
                new.split('\n').count()
            };
            Some((row, old_lines, new_lines))
        } else {
            None
        };
        match splice {
            Some((row, old_lines, new_lines)) => {
                let row = row.min(self.line_widths.len().saturating_sub(1));
                let end = (row + old_lines).min(self.line_widths.len());
                let line_count = snapshot.line_count();
                let replacement: Vec<f32> = (row..(row + new_lines).min(line_count))
                    .map(|r| width_of(&snapshot.line_text(r)))
                    .collect();
                self.line_widths.splice(row..end, replacement);
            }
            None => {
                self.line_widths = (0..snapshot.line_count())
                    .map(|r| width_of(&snapshot.line_text(r)))
                    .collect();
            }
        }
        self.max_line_width = px(self.line_widths.iter().copied().fold(0.0, f32::max));
    }

    /// Visualize the caret (or search jump destination) horizontally: measure the line with the same shape as the drawing,
    /// If it protrudes from the display area, send the minimum amount to either the left or right (same moderation as vertical reveal).
    fn reveal_offset_horizontally(
        &mut self,
        snapshot: &BufferSnapshot,
        offset: usize,
        content_width: Pixels,
        font: &gpui::Font,
        window: &mut Window,
    ) {
        if content_width <= px(0.) || self.plain || self.soft_wrap {
            return;
        }
        let point = snapshot.byte_to_point(offset);
        let row = point.row as usize;
        let line_text = snapshot.line_text(row);
        let line_start = snapshot.point_to_byte(BufferPoint::new(row, 0));
        let line_end = line_start + line_text.len();
        let spans: Vec<lang::HighlightSpan> = self
            .highlighter
            .as_ref()
            .map(|highlighter| highlighter.spans(&snapshot.text(), line_start..line_end))
            .unwrap_or_default();
        let shaped = shape_body_line(
            &line_text,
            line_start,
            &spans,
            self.marked_range.clone(),
            self.theme.fg0,
            &self.theme.syntax,
            font,
            self.font_size,
            window,
        );
        let caret_x = f32::from(shaped.x_for_index(offset.saturating_sub(line_start)));
        let viewport = f32::from(content_width);
        let current = f32::from(self.scroll_left);
        let margin = CARET_REVEAL_MARGIN;
        let target = if caret_x < current + margin {
            (caret_x - margin).max(0.0)
        } else if caret_x > current + viewport - margin {
            caret_x + margin - viewport
        } else {
            return; // already visible
        };
        let max_left = f32::from(self.max_scroll_left_with(content_width));
        self.scroll_left = px(target.clamp(0.0, max_left));
    }

    fn scroll_caret_into_view(&mut self) {
        if self.viewport_height <= px(0.) {
            return;
        }
        let snapshot = self.buffer.snapshot();
        let row = self.display_row_for_offset(&snapshot, self.primary().head);
        let line_height = self.line_height();
        let caret_top = line_height * row as f32;
        let caret_bottom = caret_top + line_height;
        if caret_top < self.scroll_top {
            self.scroll_top = caret_top;
        } else if caret_bottom > self.scroll_top + self.viewport_height {
            self.scroll_top = caret_bottom - self.viewport_height;
        }
        self.scroll_top = self.scroll_top.max(px(0.)).min(self.max_scroll_top());
    }

    // ── Mouse ──

    fn on_mouse_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.blink_visible = true; // Materializes immediately after placing the caret by clicking
        self.cancel_hover(cx);
        let offset = self.offset_for_position(event.position, window);
        // Click on gutter's diff bar area (left edge ~10px) → hunk operation popover (M11-10).
        if !self.plain {
            if let Some(origin) = self.content_origin {
                let gutter_left = origin.x - self.gutter_width;
                if event.position.x >= gutter_left && event.position.x < gutter_left + px(10.) {
                    let snapshot = self.buffer.snapshot();
                    let relative_y = (event.position.y - origin.y + self.scroll_top).max(px(0.));
                    let display_row =
                        (f32::from(relative_y) / self.line_height_value()).floor() as usize;
                    let (row, _) = if self.wrap_map.key.0 == snapshot.version() {
                        self.wrap_map.display_to_logical(display_row)
                    } else {
                        (display_row.min(snapshot.line_count().saturating_sub(1)), 0)
                    };
                    let row32 = row as u32;
                    if let Some(hunk) = self
                        .diff_hunks
                        .iter()
                        .find(|hunk| {
                            hunk.new_range.contains(&row32) || hunk.new_range.start == row32
                        })
                        .cloned()
                    {
                        cx.emit(EditorInputEvent::HunkClicked {
                            hunk,
                            position: event.position,
                        });
                        return;
                    }
                }
            }
        }
        // ⌥Click = add caret (multi-cursor, M10-10). Drag selection does not start.
        if event.modifiers.alt {
            self.buffer.add_cursor_at(offset);
            self.marked_range = None;
            self.focus_handle.focus(window, cx);
            cx.notify();
            return;
        }
        self.is_selecting = true;
        // Decide the selection granularity by the number of clicks (single = caret / double = word / triple or more = line).
        // Drag expansion (on_mouse_move) is also performed at the same granularity, so maintain mode.
        self.drag_select = if event.modifiers.shift || event.click_count < 2 {
            DragSelectMode::Char
        } else if event.click_count == 2 {
            match self.buffer.snapshot().word_range_at(offset) {
                Some(origin) => DragSelectMode::Word { origin },
                // Flow outside words (spaces/symbols) to normal caret placement.
                None => DragSelectMode::Char,
            }
        } else {
            let origin_row = self.buffer.snapshot().byte_to_point(offset).row;
            DragSelectMode::Line { origin_row }
        };
        match self.drag_select.clone() {
            DragSelectMode::Char => {
                if event.modifiers.shift {
                    let anchor = self.primary().anchor;
                    self.buffer
                        .set_selections(vec![Selection::new(anchor, offset)]);
                } else {
                    // If you jump over 50 lines, go to navigation history (⌃- to return/M10-11).
                    let snapshot = self.buffer.snapshot();
                    let previous = self.primary().head;
                    let distance = snapshot
                        .byte_to_point(previous)
                        .row
                        .abs_diff(snapshot.byte_to_point(offset).row);
                    if distance >= 50 {
                        cx.emit(EditorInputEvent::CaretJumped { from: previous });
                    }
                    self.buffer.set_selections(vec![Selection::cursor(offset)]);
                }
            }
            DragSelectMode::Word { origin } => {
                self.buffer
                    .set_selections(vec![Selection::new(origin.start, origin.end)]);
            }
            DragSelectMode::Line { origin_row } => {
                let range = self.line_selection_range(origin_row);
                self.buffer
                    .set_selections(vec![Selection::new(range.start, range.end)]);
            }
        }
        self.marked_range = None;
        self.focus_handle.focus(window, cx);
        cx.notify();
    }

    /// `row` Line selection range (including the trailing newline; the last line extends to the end of the buffer).
    /// Used by triple-click and its drag extension.
    fn line_selection_range(&self, row: usize) -> Range<usize> {
        let snapshot = self.buffer.snapshot();
        let start = snapshot.point_to_byte(BufferPoint::new(row, 0));
        let end = if row + 1 < snapshot.line_count() {
            snapshot.point_to_byte(BufferPoint::new(row + 1, 0))
        } else {
            snapshot.len_bytes()
        };
        start..end
    }

    fn on_mouse_up(&mut self, _: &MouseUpEvent, _: &mut Window, _: &mut Context<Self>) {
        self.is_selecting = false;
        self.drag_position = None;
    }

    /// Selection extension while dragging (up to position at current drag_select granularity).
    fn extend_drag_selection(
        &mut self,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let offset = self.offset_for_position(position, window);
        match self.drag_select.clone() {
            DragSelectMode::Char => {
                let anchor = self.primary().anchor;
                self.buffer
                    .set_selections(vec![Selection::new(anchor, offset)]);
            }
            // Word/line mode rounds the cursor side to the same granularity and always includes the starting word/line
            // (Forward drag, start point is anchor; backward drag, start end point is anchor).
            DragSelectMode::Word { origin } => {
                let at = self
                    .buffer
                    .snapshot()
                    .word_range_at(offset)
                    .unwrap_or(offset..offset);
                let selection = if at.start < origin.start {
                    Selection::new(origin.end, at.start)
                } else {
                    Selection::new(origin.start, at.end.max(origin.end))
                };
                self.buffer.set_selections(vec![selection]);
            }
            DragSelectMode::Line { origin_row } => {
                let row = self.buffer.snapshot().byte_to_point(offset).row;
                let origin = self.line_selection_range(origin_row);
                let at = self.line_selection_range(row);
                let selection = if at.start < origin.start {
                    Selection::new(origin.end, at.start)
                } else {
                    Selection::new(origin.start, at.end.max(origin.end))
                };
                self.buffer.set_selections(vec![selection]);
            }
        }
        cx.notify();
    }

    /// Move during selection drag (from window global handler registered with paint). div's
    /// `on_mouse_move` only fires while hovering and is interrupted outside the frame, so this is correct during selection.
    /// Extend the selection and trigger automatic scrolling if it extends out of view.
    fn on_drag_selection_move(
        &mut self,
        event: &MouseMoveEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.is_selecting {
            return;
        }
        self.drag_position = Some(event.position);
        self.extend_drag_selection(event.position, window, cx);
        if self.drag_overshoot(event.position) != 0.0 {
            self.start_drag_autoscroll(window, cx);
        }
    }

    /// The amount of vertical protrusion of the pointer (px). Negative = above the top of the view, positive = below the bottom of the view. 0 in view.
    fn drag_overshoot(&self, position: Point<Pixels>) -> f32 {
        let Some(origin) = self.content_origin else {
            return 0.0;
        };
        if self.viewport_height <= px(0.) {
            return 0.0;
        }
        let top = f32::from(origin.y);
        let bottom = top + f32::from(self.viewport_height);
        let y = f32::from(position.y);
        if y < top {
            y - top
        } else if y > bottom {
            y - bottom
        } else {
            0.0
        }
    }

    /// Starts the out-of-view drag autoscroll tick loop (does nothing if it's already running).
    fn start_drag_autoscroll(&mut self, window: &Window, cx: &mut Context<Self>) {
        if self.drag_autoscroll_running {
            return;
        }
        self.drag_autoscroll_running = true;
        cx.spawn_in(window, async move |editor, cx| loop {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(33))
                .await;
            let keep_going = editor
                .update_in(cx, |editor, window, cx| {
                    editor.drag_autoscroll_tick(window, cx)
                })
                .unwrap_or(false);
            if !keep_going {
                break;
            }
        })
        .detach();
    }

    /// Automatic scroll 1 tick: Send scroll_top in proportion to the amount of protrusion to make the selected edge follow.
    /// True to continue (natural stop when selection ends/returns to view).
    fn drag_autoscroll_tick(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let overshoot = match self.drag_position {
            Some(position) if self.is_selecting => self.drag_overshoot(position),
            _ => 0.0,
        };
        if overshoot == 0.0 {
            self.drag_autoscroll_running = false;
            return false;
        }
        // Faster the farther you pull (up to 48px per tick).
        let step = overshoot.clamp(-96.0, 96.0) * 0.5;
        self.scroll_top = (self.scroll_top + px(step))
            .max(px(0.))
            .min(self.max_scroll_top());
        if let Some(position) = self.drag_position {
            self.extend_drag_selection(position, window, cx);
        }
        cx.notify();
        true
    }

    fn on_mouse_move(
        &mut self,
        event: &MouseMoveEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Extending the selection while dragging is handled by the window area handler (on_drag_selection_move).
        if self.is_selecting {
            return;
        }
        // hover dwell: HOVER_DWELL_MS When staying in the same position, emit dwell (disable in generation every time you move).
        // Plain (composer) and untitled files are excluded.
        if self.plain || self.buffer.path().is_none() {
            return;
        }
        // Cancel when the display moves far away from the hover position (on the popup, it doesn't come here with occlude).
        if let Some(anchor) = self.last_dwell_anchor {
            let distance = f32::from(
                (event.position.x - anchor.x).abs() + (event.position.y - anchor.y).abs(),
            );
            if distance > HOVER_CANCEL_DISTANCE {
                self.last_dwell_anchor = None;
                cx.emit(EditorHoverEvent::Cancel);
            }
        }
        self.hover_generation = self.hover_generation.wrapping_add(1);
        let generation = self.hover_generation;
        let offset = self.offset_for_position(event.position, window);
        let anchor = event.position;
        self._hover_task = Some(cx.spawn(async move |editor, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(HOVER_DWELL_MS))
                .await;
            let _ = editor.update(cx, |editor, cx| {
                if editor.hover_generation == generation {
                    let (line, character) = editor.lsp_position_for_offset(offset);
                    editor.last_dwell_anchor = Some(anchor);
                    cx.emit(EditorHoverEvent::Dwell {
                        line,
                        character,
                        anchor,
                    });
                }
            });
        }));
    }

    /// Disable dwell/display of hover and notify Cancel (call from click/scroll).
    fn cancel_hover(&mut self, cx: &mut Context<Self>) {
        self.hover_generation = self.hover_generation.wrapping_add(1);
        if self.last_dwell_anchor.take().is_some() {
            cx.emit(EditorHoverEvent::Cancel);
        }
    }

    fn offset_for_position(&self, position: Point<Pixels>, window: &mut Window) -> usize {
        let Some(origin) = self.content_origin else {
            return self.primary().head;
        };
        let snapshot = self.buffer.snapshot();
        let relative_y = (position.y - origin.y + self.scroll_top).max(px(0.));
        let display_row = ((f32::from(relative_y) / self.line_height_value()).floor() as usize)
            .min(self.total_display_rows(&snapshot).saturating_sub(1));
        // Display line → (logical line, segment). If the map is old, it will be treated as a logical line (it will be fixed in the next frame).
        let (row, segment_range) = if self.wrap_map.key.0 == snapshot.version() {
            let (row, segment) = self.wrap_map.display_to_logical(display_row);
            let line_len = snapshot.line_len_bytes(row);
            (row, self.wrap_map.segment_range(row, segment, line_len))
        } else {
            let row = display_row.min(snapshot.line_count().saturating_sub(1));
            (row, 0..snapshot.line_len_bytes(row))
        };
        let line_text = snapshot.line_text(row);
        let segment_text = line_text
            .get(segment_range.clone())
            .unwrap_or(line_text.as_str())
            .to_string();
        let line_start = snapshot.point_to_byte(BufferPoint::new(row, 0)) + segment_range.start;
        let line_end = line_start + segment_text.len();
        // Measure with the same font and same run configuration as the drawing (prepaint). `window.text_style()` during the event is
        // Outside the element style = OS default font, and the width does not match the monospaced body ([`Self::text_font`]).
        // Heading/bold/emphasis run (Bold/Italic) is also reproduced with the same [`shape_body_line`] as the drawing.
        let font = self
            .text_font
            .clone()
            .unwrap_or_else(|| gpui::font(self.font_family()));
        let recomputed_spans;
        let line_spans: &[lang::HighlightSpan] = match self
            .visible_highlights
            .spans_covering(snapshot.version(), &(line_start..line_end))
        {
            Some(cached) => lang::spans_in_range(cached, line_start, line_end),
            None => {
                // Query only lines that are not covered by the most recent frame, such as dragging outside the viewport or undrawn versions.
                recomputed_spans = self
                    .highlighter
                    .as_ref()
                    .map(|highlighter| highlighter.spans(&snapshot.text(), line_start..line_end))
                    .unwrap_or_default();
                &recomputed_spans
            }
        };
        let shaped = shape_body_line(
            &segment_text,
            line_start,
            line_spans,
            self.marked_range.clone(),
            self.theme.fg0,
            &self.theme.syntax,
            &font,
            self.font_size,
            window,
        );
        // While scrolling horizontally, add scroll_left to the click position to display an x on the text.
        // The gutter area (left of the left edge of content) is treated as the beginning of the line (no wrapping = beginning of the segment).
        let local_x = if position.x < origin.x {
            px(0.)
        } else {
            (position.x - origin.x + self.scroll_left).max(px(0.))
        };
        let column = segment_range.start + shaped.closest_index_for_x(local_x);
        snapshot.point_to_byte(BufferPoint::new(row, column))
    }

    /// Font family for the text. code = code font (default Guguru Sans Code/monospace) / composer(plain) =
    /// UI typeface (default IBM Plex Sans JP). Both can be changed in the settings (O27). render's `font_family` and
    /// Hit test fallback sees the same value.
    fn font_family(&self) -> SharedString {
        if self.plain {
            self.fonts.ui.clone()
        } else {
            self.fonts.code.clone()
        }
    }

    /// Automatic pairing of parentheses/quotes. true if intervened (caller normally skips insert);
    fn handle_pair_input(&mut self, typed: char, cx: &mut Context<Self>) -> bool {
        let selection = self.primary();
        let snapshot = self.buffer.snapshot();
        let previous = if selection.start() > 0 {
            self.buffer
                .text_range(snapshot.prev_char_boundary(selection.start())..selection.start())
                .chars()
                .next()
        } else {
            None
        };
        let next = self
            .buffer
            .text_range(selection.end()..snapshot.next_char_boundary(selection.end()))
            .chars()
            .next();
        match editor_core::classify_pair_input(typed, selection.is_empty(), previous, next) {
            editor_core::PairAction::Insert => false,
            editor_core::PairAction::Pair(close) => {
                let text = format!("{typed}{close}");
                self.buffer.edit(&[selection.range()], &text);
                let cursor = selection.start() + typed.len_utf8();
                self.buffer.set_selections(vec![Selection::cursor(cursor)]);
                self.after_edit(cx);
                cx.emit(EditorInputEvent::Typed(typed.to_string()));
                true
            }
            editor_core::PairAction::Wrap(close) => {
                let inner = self.buffer.text_range(selection.range());
                let text = format!("{typed}{inner}{close}");
                let start = selection.start();
                self.buffer.edit(&[selection.range()], &text);
                // Reselect the inner text (so you can continue working with it).
                self.buffer.set_selections(vec![Selection::new(
                    start + typed.len_utf8(),
                    start + typed.len_utf8() + inner.len(),
                )]);
                self.after_edit(cx);
                true
            }
            editor_core::PairAction::SkipOver => {
                let cursor = snapshot.next_char_boundary(selection.end());
                self.buffer.set_selections(vec![Selection::cursor(cursor)]);
                self.blink_visible = true;
                cx.emit(EditorInputEvent::Typed(typed.to_string()));
                cx.notify();
                true
            }
        }
    }

    /// Input handler range resolution: explicit range → marked → currently selected (all bytes).
    fn resolve_range(&self, range_utf16: Option<Range<usize>>) -> Range<usize> {
        if let Some(range) = range_utf16 {
            self.buffer.utf16_to_byte(range.start)..self.buffer.utf16_to_byte(range.end)
        } else if let Some(marked) = self.marked_range.clone() {
            marked
        } else {
            self.primary().range()
        }
    }
}

impl Focusable for EditorView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

/// Composer can notify [`ComposerEvent`] to the parent (agent_panel) (delegation of Enter transmission).
impl EventEmitter<ComposerEvent> for EditorView {}
impl EventEmitter<PastedImage> for EditorView {}

/// Confirm input notification (used by workspace to auto-trigger completion).
impl EventEmitter<EditorInputEvent> for EditorView {}

/// Hover dwell notification (used by workspace for LSP hover requests).
impl EventEmitter<EditorHoverEvent> for EditorView {}

/// Notification of formatted preview link (workspace opens as URL/file).
impl EventEmitter<PreviewLinkClicked> for EditorView {}

impl Render for EditorView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // The font settings (O27) are reset every time you draw (it takes effect from the next drawing after the settings are changed).
        if let Some(fonts) = cx.try_global::<ui::FontFamilies>() {
            if *fonts != self.fonts {
                self.fonts = fonts.clone();
            }
        }
        // `.html` Native preview: Replace only the editor itself, tabs/breadcrumbs remain GPUI.
        if self.rendered_html {
            if let Some(preview) = self.html_preview.clone() {
                return div()
                    .key_context("Editor")
                    .track_focus(&self.focus_handle(cx))
                    .size_full()
                    .bg(self.theme.bg1)
                    .on_action(cx.listener(Self::toggle_rendered_markdown))
                    .child(preview.cached(StyleRefinement::default().size_full()))
                    .into_any_element();
            }
        }
        // CSV/TSV table (O29): Just read. The table will be restored with the edition (it will not be reread by redrawing the idle).
        if self.rendered_markdown && self.is_table() {
            let version = self.buffer.version();
            if self.table_version != version {
                let delimiter = self
                    .buffer
                    .path()
                    .and_then(table_preview::table_delimiter)
                    .unwrap_or(',');
                self.table = Rc::new(table_preview::parse_delimited(
                    &self.buffer.text(),
                    delimiter,
                    table_preview::MAX_ROWS,
                ));
                self.table_version = version;
            }
            let truncated = self.table.truncated.then(|| {
                SharedString::from(i18n::t!(
                    "editor.table_truncated",
                    "n" => table_preview::MAX_ROWS,
                    "key" => keymap_core::keystroke_label("cmd-shift-v")
                ))
            });
            return div()
                .key_context("Editor")
                .track_focus(&self.focus_handle(cx))
                .size_full()
                .on_action(cx.listener(Self::toggle_rendered_markdown))
                .child(table_preview::render_table(
                    self.table.clone(),
                    &self.theme,
                    self.fonts.code.clone(),
                    self.font_size,
                    &self.table_scroll,
                    truncated,
                ))
                .into_any_element();
        }
        // `.md` Formatting preview (rendered side): Replace EditorElement and do not include the editing handler/mouse.
        // Cache the block with the version key (do not reparse with idle redraw).
        if self.rendered_markdown && self.is_markdown() {
            let preview = self.markdown_preview_element(cx);
            return div()
                .key_context("Editor")
                .track_focus(&self.focus_handle(cx))
                .size_full()
                .bg(self.theme.bg1)
                .text_color(self.theme.fg0)
                .font_family(self.fonts.ui.clone())
                .on_action(cx.listener(Self::toggle_rendered_markdown))
                .on_action(cx.listener(Self::toggle_side_preview))
                .child(preview)
                .into_any_element();
        }
        // ⌘K V: Formatting preview to the right of the main text (catch up every time you type / O29).
        let side_preview =
            (self.side_preview && self.is_markdown()).then(|| self.markdown_preview_element(cx));
        let source = div()
            .key_context("Editor")
            .track_focus(&self.focus_handle(cx))
            .size_full()
            .when(!self.plain, |element| element.bg(self.theme.bg1))
            .text_color(self.theme.fg0)
            // Code / composer(plain) font ([`Self::font_family`], Can be changed in settings, O27)
            .font_family(self.font_family())
            .text_size(px(self.font_size))
            .line_height(px(self.line_height_value()))
            .cursor(CursorStyle::IBeam)
            .on_action(cx.listener(Self::backspace))
            .on_action(cx.listener(Self::delete))
            .on_action(cx.listener(Self::move_word_left))
            .on_action(cx.listener(Self::move_word_right))
            .on_action(cx.listener(Self::select_word_left))
            .on_action(cx.listener(Self::select_word_right))
            .on_action(cx.listener(Self::delete_word_backward))
            .on_action(cx.listener(Self::delete_word_forward))
            .on_action(cx.listener(Self::delete_to_line_start))
            .on_action(cx.listener(Self::delete_to_line_end))
            .on_action(cx.listener(Self::move_to_start))
            .on_action(cx.listener(Self::move_to_end))
            .on_action(cx.listener(Self::select_to_line_start))
            .on_action(cx.listener(Self::select_to_line_end))
            .on_action(cx.listener(Self::select_to_start))
            .on_action(cx.listener(Self::select_to_end))
            .on_action(cx.listener(Self::move_line_up))
            .on_action(cx.listener(Self::move_line_down))
            .on_action(cx.listener(Self::duplicate_line_up))
            .on_action(cx.listener(Self::duplicate_line_down))
            .on_action(cx.listener(Self::delete_line))
            .on_action(cx.listener(Self::toggle_comment))
            .on_action(cx.listener(Self::tab_indent))
            .on_action(cx.listener(Self::indent))
            .on_action(cx.listener(Self::outdent))
            .on_action(cx.listener(Self::select_next))
            .on_action(cx.listener(Self::add_cursor_above))
            .on_action(cx.listener(Self::add_cursor_below))
            .on_action(cx.listener(Self::cancel))
            .on_action(cx.listener(Self::toggle_soft_wrap))
            .on_action(cx.listener(Self::toggle_rendered_markdown))
            .on_action(cx.listener(Self::toggle_side_preview))
            .on_action(cx.listener(Self::newline))
            .on_action(cx.listener(Self::insert_newline))
            .on_action(cx.listener(Self::move_left))
            .on_action(cx.listener(Self::move_right))
            .on_action(cx.listener(Self::move_up))
            .on_action(cx.listener(Self::move_down))
            .on_action(cx.listener(Self::move_to_line_start))
            .on_action(cx.listener(Self::move_to_line_end))
            .on_action(cx.listener(Self::select_left))
            .on_action(cx.listener(Self::select_right))
            .on_action(cx.listener(Self::select_up))
            .on_action(cx.listener(Self::select_down))
            .on_action(cx.listener(Self::select_all))
            .on_action(cx.listener(Self::copy))
            .on_action(cx.listener(Self::cut))
            .on_action(cx.listener(Self::paste))
            .on_action(cx.listener(Self::undo))
            .on_action(cx.listener(Self::redo))
            .on_action(cx.listener(Self::save))
            .on_scroll(cx.listener(Self::on_scroll_wheel))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_mouse_down))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_mouse_move(cx.listener(Self::on_mouse_move))
            // Keyboard scroll (PageUp/PageDown, ⌃↑/⌃↓, ⌃Home/⌃End, shared ui action).
            // plain (composer) is not picked up = action bubbles to parent surface (transcript etc.)
            // Keep the previous behavior (scrolling on the panel side).
            .when(!self.plain, |element| {
                element
                    .on_action(cx.listener(Self::scroll_page_up))
                    .on_action(cx.listener(Self::scroll_page_down))
                    .on_action(cx.listener(Self::scroll_line_up))
                    .on_action(cx.listener(Self::scroll_line_down))
                    .on_action(cx.listener(Self::scroll_to_top))
                    .on_action(cx.listener(Self::scroll_to_bottom))
            })
            .child(EditorElement {
                editor: cx.entity(),
            });
        // Scroll bar that automatically hides (vertical = right edge, horizontal = bottom edge). The value is from the state of the most recent frame.
        // Pass in Delegate target, drag/track press writes back to view.
        // Not in plain(composer). The horizontal side only appears when the main text exceeds the width.
        // (If max is 0, only transparent hit detection will be placed).
        let source = if self.plain {
            source
        } else {
            let entity = cx.entity();
            let v_target = ui::DelegateTarget::new(
                f32::from(self.scroll_top),
                f32::from(self.max_scroll_top()),
                f32::from(self.viewport_height),
                move |offset, cx: &mut App| {
                    entity.update(cx, |view, cx| view.set_scroll_top(px(offset), cx));
                },
            );
            let entity = cx.entity();
            let h_target = ui::DelegateTarget::new(
                f32::from(self.scroll_left),
                f32::from(self.max_scroll_left()),
                f32::from(self.content_width),
                move |offset, cx: &mut App| {
                    entity.update(cx, |view, cx| view.set_scroll_left(px(offset), cx));
                },
            );
            div()
                .relative()
                .size_full()
                .child(source)
                .child(ui::scrollbar(
                    "editor-vscroll",
                    ui::ScrollTarget::Delegate(v_target),
                    &self.v_scrollbar,
                    &self.theme,
                    window,
                ))
                .child(ui::scrollbar_horizontal(
                    "editor-hscroll",
                    ui::ScrollTarget::Delegate(h_target),
                    &self.h_scrollbar,
                    &self.theme,
                    window,
                ))
        };
        match side_preview {
            None => source.into_any_element(),
            Some(preview) => div()
                .size_full()
                .flex()
                .child(div().flex_1().min_w_0().h_full().child(source))
                .child(div().flex_none().w(px(1.)).h_full().bg(self.theme.border))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .h_full()
                        .bg(self.theme.bg1)
                        .text_color(self.theme.fg0)
                        .font_family(self.fonts.ui.clone())
                        .child(preview),
                )
                .into_any_element(),
        }
    }
}

impl EntityInputHandler for EditorView {
    fn text_for_range(
        &mut self,
        range_utf16: Range<usize>,
        actual_range: &mut Option<Range<usize>>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<String> {
        let start = self.buffer.utf16_to_byte(range_utf16.start);
        let end = self.buffer.utf16_to_byte(range_utf16.end);
        actual_range.replace(self.buffer.byte_to_utf16(start)..self.buffer.byte_to_utf16(end));
        Some(self.buffer.text_range(start..end))
    }

    fn selected_text_range(
        &mut self,
        _ignore_disabled_input: bool,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        let selection = self.primary();
        Some(UTF16Selection {
            range: self.buffer.byte_to_utf16(selection.start())
                ..self.buffer.byte_to_utf16(selection.end()),
            reversed: selection.head < selection.anchor,
        })
    }

    fn marked_text_range(
        &self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Range<usize>> {
        let marked = self.marked_range.as_ref()?;
        Some(self.buffer.byte_to_utf16(marked.start)..self.buffer.byte_to_utf16(marked.end))
    }

    fn unmark_text(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        self.marked_range = None;
        cx.notify();
    }

    fn replace_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Automatic pairing of parentheses/quotes (M10-9). Only normal types (no explicit range, non-IME, code only) intervene.
        if !self.plain && range_utf16.is_none() && self.marked_range.is_none() {
            let mut chars = new_text.chars();
            if let (Some(typed), None) = (chars.next(), chars.next()) {
                if self.handle_pair_input(typed, cx) {
                    return;
                }
            }
        }
        let range = self.resolve_range(range_utf16);
        self.buffer.edit(&[range], new_text);
        self.marked_range = None;
        self.refresh_highlights();
        self.pending_caret_reveal = true;
        // Notify parent of confirmed input (automatic completion trigger). Route that is not taken during IME conversion (replace_and_mark).
        if !new_text.is_empty() {
            cx.emit(EditorInputEvent::Typed(new_text.to_string()));
        }
        cx.notify();
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        new_selected_range_utf16: Option<Range<usize>>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = self.resolve_range(range_utf16);
        let start = range.start;
        self.buffer.edit(&[range], new_text);

        self.marked_range = if new_text.is_empty() {
            None
        } else {
            Some(start..start + new_text.len())
        };

        let selection = match new_selected_range_utf16 {
            Some(selected) => Selection::new(
                start + utf16_to_byte_in(new_text, selected.start),
                start + utf16_to_byte_in(new_text, selected.end),
            ),
            None => Selection::cursor(start + new_text.len()),
        };
        self.buffer.set_selections(vec![selection]);
        self.refresh_highlights();
        self.pending_caret_reveal = true;
        cx.notify();
    }

    fn bounds_for_range(
        &mut self,
        _range_utf16: Range<usize>,
        _element_bounds: Bounds<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        // Display the conversion candidate window at the caret position (approximation of M2).
        self.caret_bounds
    }

    fn character_index_for_point(
        &mut self,
        point: Point<Pixels>,
        window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        let byte = self.offset_for_position(point, window);
        Some(self.buffer.byte_to_utf16(byte))
    }
}

// ── Custom Element (drawing body) ──

struct EditorElement {
    editor: Entity<EditorView>,
}

struct PositionedLine {
    line: ShapedLine,
    origin: Point<Pixels>,
}

struct EditorPrepaint {
    line_numbers: Vec<PositionedLine>,
    text_lines: Vec<PositionedLine>,
    selections: Vec<PaintQuad>,
    carets: Vec<PaintQuad>,
    current_line: Option<PaintQuad>,
    diff_marks: Vec<PaintQuad>,
    diagnostic_marks: Vec<PaintQuad>,
    search_marks: Vec<PaintQuad>,
    content_bounds: Bounds<Pixels>,
    gutter_width: Pixels,
    viewport_height: Pixels,
    caret_bounds: Option<Bounds<Pixels>>,
    focused: bool,
}

impl Element for EditorElement {
    type RequestLayoutState = ();
    type PrepaintState = EditorPrepaint;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let mut style = Style::default();
        style.size.width = relative(1.).into();
        style.size.height = relative(1.).into();
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        // Measure the material for the number of wrap columns (equal width cell width/gutter estimate) first (soft wrap/M10-12).
        // In the code (monospace Guguru Sans Code), the 'M' advance is common to all glyphs, so that is the cell width.
        let editor_font_size = self.editor.read(cx).font_size;
        let cell_width_estimate =
            f32::from(shape_plain("M", gpui::black(), editor_font_size, window).width).max(1.0);
        // Composer (proportional Sans) does not have "mono-width cells", so it is not the number of digits, but the actual measurement.
        // Wrap at pixel width** ([`compute_wrap_segments_by_width`]). Previously, half-width = full-width ÷ 2 cells
        // I am counting, and even though the full-width characters are perfect, lines with alphanumeric characters that are wider than half-width cells, such as `m` `W` and numbers, are
        // The characters entered were beyond the right edge before wrapping and were no longer visible (2026-09-17).
        // Font used for body shape (with parent div's font_family = monospace/Sans).
        // Keep it in view so that the hit test can be measured with the same thing.
        let text_font = window.text_style().font();
        // Execute the pending reveal (search jump, etc.) now after the viewport is confirmed (move the target row to the center).
        // Also rebuild the wrap map and recalculate the gutter diff (both only when changing).
        // The horizontal reveal (when the body exceeds the width with wrap off) is done after the content width is determined.
        // Since this is done in (second update below), only the request is received here.
        let mut revealed_offset: Option<usize> = None;
        self.editor.update(cx, |view, cx| {
            if view.text_font.as_ref() != Some(&text_font) {
                view.text_font = Some(text_font.clone());
            }
            let snapshot = view.buffer.snapshot();
            // wrap map: Recreate only when (version, columns, on/off) changes.
            // Plain (composer) **always wraps** (long text does not protrude to the right, there is no horizontal scrolling).
            let wrap_on = view.soft_wrap || view.plain;
            let columns = if wrap_on {
                if view.plain {
                    // composer has no gutter. The key is the wrapping width (px/integer). Leave space at the rightmost caret.
                    ((f32::from(bounds.size.width) - COMPOSER_WRAP_MARGIN).floor() as usize).max(40)
                } else {
                    let digits = snapshot.line_count().to_string().len() as f32;
                    let gutter =
                        (digits * cell_width_estimate + GUTTER_PADDING * 2.0).max(GUTTER_MIN_WIDTH);
                    (((f32::from(bounds.size.width) - gutter) / cell_width_estimate).floor()
                        as usize)
                        .max(10)
                }
            } else {
                0
            };
            let key = (snapshot.version(), columns, wrap_on);
            if view.wrap_map.key != key {
                let old_rows = view.wrap_map.total_display_rows();
                view.wrap_map = if !key.2 {
                    WrapMap::identity(snapshot.line_count(), key)
                } else if view.plain {
                    // The shape of the same row is stored in GPUI's row layout cache, so each keystroke
                    // Only the edited lines are remeasured.
                    WrapMap::build(&snapshot, key, |line| {
                        let shaped = shape_with_font(
                            line,
                            &text_font,
                            gpui::black(),
                            editor_font_size,
                            window,
                        );
                        compute_wrap_segments_by_width(line, columns as f32, |byte| {
                            f32::from(shaped.x_for_index(byte))
                        })
                    })
                } else {
                    WrapMap::build(&snapshot, key, |line| compute_wrap_segments(line, columns))
                };
                // The number of displayed lines has changed = content_height has changed. composer's auto-grow is
                // The parent (agent_panel)'s render determines this, so send a signal to the parent to redraw.
                // Without this, after changing the width (AI full screen switching) or increasing/decreasing wrapping, the parent may
                // The input field height remains the same until it is redrawn/the height trembles with each input.
                if view.wrap_map.total_display_rows() != old_rows {
                    cx.emit(ComposerEvent::ContentHeightChanged);
                }
            }
            // When the width increases and the total wrapping height decreases, scroll_top remains out of bounds and the content is in the viewport
            // It goes all the way up and "looks empty/only the last line appears" (revealed by AI full screen switching)
            // 2026-08-30). When the parent expands the column and only the viewport expands (in composer or source control)
            // Immediately after pasting multiple lines in auto-grow (2026-09-26) is the same, so I recreated the wrapping.
            // Re-clamp with the current total height and height every time, not just once.
            let total_height = view.wrap_map.total_display_rows() as f32 * view.line_height_value();
            let max_scroll = (total_height - f32::from(bounds.size.height)).max(0.0);
            if f32::from(view.scroll_top) > max_scroll {
                view.scroll_top = px(max_scroll);
            }
            if let Some(offset) = view.pending_reveal.take() {
                let line_height = view.line_height_value();
                let row = view.display_row_for_offset(&snapshot, offset) as f32;
                let viewport = f32::from(bounds.size.height);
                let row_top = row * line_height;
                let current_top = f32::from(view.scroll_top);
                // Do not move to a line that is already completely visible (⌘F's incremental cycle does not cause the screen to bounce).
                // If you can't see it, move to the center.
                let fully_visible =
                    row_top >= current_top && row_top + line_height <= current_top + viewport;
                if !fully_visible {
                    let total = view.total_display_rows(&snapshot) as f32 * line_height;
                    let target = row_top - viewport / 2.0 + line_height / 2.0;
                    view.scroll_top = px(target.clamp(0.0, (total - viewport).max(0.0)));
                }
                revealed_offset = Some(offset);
            }
            // Consume caret visualization requested by edit/cursor movement **now** (after wrap_map rebuild).
            // The flag is short-circuited while the viewport is undefined (before the first drawing), and is revealed in the frame after it is confirmed.
            if view.viewport_height > px(0.) && std::mem::take(&mut view.pending_caret_reveal) {
                view.scroll_caret_into_view();
                revealed_offset = Some(view.primary().head);
            }
            if view.buffer.version() != view.diff_scheduled_version {
                view.diff_scheduled_version = view.buffer.version();
                view.schedule_diff(cx);
            }
            // Highlight Tree tracking (incremental or full text/M11-8).
            view.sync_highlight_tree();
        });
        let view = self.editor.read(cx);
        let snapshot = view.buffer.snapshot();
        let theme = view.theme.clone();
        let accent = view.accent;
        let scroll_top = view.scroll_top;
        let marked = view.marked_range.clone();
        let focused = view.focus_handle.is_focused(window);
        let selections = view.buffer.selections().to_vec();

        let diff_hunks = view.diff_hunks.clone();
        let diagnostics = view.diagnostics.clone();
        let search_ranges = view.search_ranges.clone();
        let line_annotation = view.line_annotation.clone();
        let agent_mark_color = view.agent_mark_color;
        let plain = view.plain;
        let blink_visible = view.blink_visible;
        let caret_blink_enabled = view.caret_blink_enabled;
        let primary = selections.first().copied().unwrap_or(Selection::cursor(0));

        let line_count = snapshot.line_count();
        let font_size = view.font_size;
        let line_height_value = view.line_height_value();
        let line_height = px(line_height_value);

        // Virtualization is performed by **display line** (wrap off is identity map = same as before, M10-12).
        // Visible lines and highlights are finalized here (of view's short borrow) and later
        // Avoid conflict with horizontal scroll update (`self.editor.update`).
        let visible = visible_rows(
            f32::from(scroll_top),
            f32::from(bounds.size.height),
            line_height_value,
            view.wrap_map.total_display_rows(),
        );
        // Query highlighting only the byte range that spans the segment of the visible display line (M11-8).
        // The range is stored in the view at the end of the frame (because the hit test sets up runs in the same span).
        let highlight_range: Range<usize> = if visible.is_empty() {
            0..0
        } else {
            let (first_line, first_segment) = view.wrap_map.display_to_logical(visible.start);
            let (last_line, last_segment) = view
                .wrap_map
                .display_to_logical(visible.end.saturating_sub(1));
            let start_byte = snapshot.point_to_byte(BufferPoint::new(first_line, 0))
                + view
                    .wrap_map
                    .segment_range(
                        first_line,
                        first_segment,
                        snapshot.line_len_bytes(first_line),
                    )
                    .start;
            let end_byte = snapshot.point_to_byte(BufferPoint::new(last_line, 0))
                + view
                    .wrap_map
                    .segment_range(last_line, last_segment, snapshot.line_len_bytes(last_line))
                    .end;
            start_byte..end_byte.max(start_byte)
        };
        let highlights: Vec<lang::HighlightSpan> = view
            .highlighter
            .as_ref()
            .map(|highlighter| highlighter.spans(&snapshot.text(), highlight_range.clone()))
            .unwrap_or_default();

        // Gutter width: Measure the maximum row number with shape (flat mode has no gutter).
        let gutter_width = if plain {
            px(0.)
        } else {
            let widest_number = line_count.to_string();
            let sample = shape_plain(&widest_number, theme.fg2, font_size, window);
            px((f32::from(sample.width) + GUTTER_PADDING * 2.0).max(GUTTER_MIN_WIDTH))
        };

        let content_origin = point(bounds.left() + gutter_width, bounds.top());
        let content_width = (bounds.size.width - gutter_width).max(px(0.));
        let content_bounds = Bounds::new(content_origin, size(content_width, bounds.size.height));

        // Horizontal scroll (wrap off body only): Follow line width cache (⌘F jump/caret
        // Also digest horizontal reveal here) and re-clamp. wrap on/plain is always 0/cache is empty.
        {
            let reveal_offset = revealed_offset;
            let font = text_font.clone();
            self.editor.update(cx, |view, _| {
                if !view.plain && !view.soft_wrap {
                    let key = (snapshot.version(), font.clone(), view.font_size);
                    if view.line_widths_key.as_ref() != Some(&key) {
                        view.update_line_widths(&snapshot, &font, window);
                        view.line_widths_key = Some(key);
                    }
                    let max_left = view.max_scroll_left_with(content_width);
                    if f32::from(view.scroll_left) > f32::from(max_left) {
                        view.scroll_left = max_left;
                    }
                    if let Some(offset) = reveal_offset {
                        view.reveal_offset_horizontally(
                            &snapshot,
                            offset,
                            content_width,
                            &font,
                            window,
                        );
                    }
                } else {
                    view.scroll_left = px(0.);
                    view.max_line_width = px(0.);
                    view.line_widths.clear();
                    view.line_widths_key = None;
                }
            });
        }
        let scroll_left = self.editor.read(cx).scroll_left;

        // Wrap map used in row loop (long borrow from here will not conflict with update).
        let wrap_map = &self.editor.read(cx).wrap_map;

        let mut line_numbers = Vec::new();
        let mut text_lines = Vec::new();
        let mut selection_quads = Vec::new();
        let mut carets = Vec::new();
        let mut current_line = None;
        let mut caret_bounds = None;
        let mut diff_marks = Vec::new();
        let mut diagnostic_marks = Vec::new();
        let mut search_marks = Vec::new();

        let primary_point = snapshot.byte_to_point(primary.head);
        let primary_display_row =
            wrap_map.logical_to_display(primary_point.row, primary_point.column);

        for display_row in visible {
            let (row, segment) = wrap_map.display_to_logical(display_row);
            let y = bounds.top() + line_height * (display_row as f32) - scroll_top;
            let is_first_segment = segment == 0;

            // gutter diff mark (thin bar on the left). Plain (composer) does not have gutter, so it does not appear.
            // Only the first segment of the logical line during wrap.
            if !plain && is_first_segment {
                let row32 = row as u32;
                for hunk in &diff_hunks {
                    match hunk.kind {
                        project::HunkKind::Added | project::HunkKind::Modified
                            if hunk.new_range.contains(&row32) =>
                        {
                            // Agent-edited files are in thread color (live broadcast attribution display/M12-3).
                            let color = agent_mark_color.unwrap_or(
                                if hunk.kind == project::HunkKind::Added {
                                    theme.ok
                                } else {
                                    theme.warn
                                },
                            );
                            diff_marks.push(fill(
                                Bounds::new(
                                    point(bounds.left(), y + px(1.)),
                                    size(px(2.5), line_height - px(2.)),
                                ),
                                color,
                            ));
                        }
                        // Deletes a small err marker on the top border of row row.
                        project::HunkKind::Removed if hunk.new_range.start == row32 => {
                            diff_marks.push(fill(
                                Bounds::new(
                                    point(bounds.left(), y - px(1.5)),
                                    size(px(6.), px(3.)),
                                ),
                                theme.err,
                            ));
                        }
                        _ => {}
                    }
                }
            }

            // Diagnostic underline (error=red / warn=amber / info, hint=mute). Draw to the full width of the line's text.
            if !plain && is_first_segment {
                let row32 = row as u32;
                if let Some((_, severity)) = diagnostics.iter().find(|(line, _)| *line == row32) {
                    let color = match severity {
                        lang::lsp::Severity::Error => theme.err,
                        lang::lsp::Severity::Warning => theme.warn,
                        _ => theme.fg2,
                    };
                    diagnostic_marks.push(fill(
                        Bounds::new(
                            point(content_origin.x, y + line_height - px(2.)),
                            size(content_width, px(1.5)),
                        ),
                        color,
                    ));
                }
            }

            let full_line_text = snapshot.line_text(row);
            let segment_range = wrap_map.segment_range(row, segment, full_line_text.len());
            let line_start = snapshot.point_to_byte(BufferPoint::new(row, 0)) + segment_range.start;
            let line_text = full_line_text[segment_range.clone()].to_string();
            let line_end = line_start + line_text.len();
            // Is the caret on this segment? (The offset of the segment boundary is on the next segment side.)
            // Put only the logical end of the line on the final segment).
            let is_last_segment = segment_range.end == full_line_text.len();

            if !plain && display_row == primary_display_row {
                current_line = Some(fill(
                    Bounds::new(point(content_origin.x, y), size(content_width, line_height)),
                    hsla(0., 0., 1., 0.045),
                ));
            }

            // Line number (right alignment, no flat mode, only first segment during wrap)
            if !plain && is_first_segment {
                let number_text = (row + 1).to_string();
                let number_line = shape_plain(&number_text, theme.fg2, font_size, window);
                let number_x =
                    bounds.left() + gutter_width - px(GUTTER_PADDING) - number_line.width;
                line_numbers.push(PositionedLine {
                    line: number_line,
                    origin: point(number_x, y),
                });
            }

            // Body (syntax highlighting + underline during IME conversion)
            let line_spans = lang::spans_in_range(&highlights, line_start, line_end);
            let shaped = shape_body_line(
                &line_text,
                line_start,
                line_spans,
                marked.clone(),
                theme.fg0,
                &theme.syntax,
                &text_font,
                font_size,
                window,
            );

            // Search highlight (⌘F all matches). Paint before the selected surface = lay it below.
            for range in ranges_overlapping_line(&search_ranges, line_start, line_end) {
                if range.start == range.end {
                    continue; // Do not paint zero width (regular expression empty match)
                }
                let visible_start = range.start.max(line_start) - line_start;
                let x_start = content_origin.x - scroll_left + shaped.x_for_index(visible_start);
                let x_end = if range.end > line_end {
                    content_origin.x - scroll_left + content_width
                } else {
                    content_origin.x - scroll_left + shaped.x_for_index(range.end - line_start)
                };
                if x_end > x_start {
                    search_marks.push(fill(
                        Bounds::from_corners(point(x_start, y), point(x_end, y + line_height)),
                        theme.warn.alpha(0.16),
                    ));
                }
            }

            // selection surface
            for selection in &selections {
                if selection.is_empty()
                    || selection.end() <= line_start
                    || selection.start() > line_end
                {
                    continue;
                }
                let visible_start = selection.start().max(line_start) - line_start;
                let x_start = content_origin.x - scroll_left + shaped.x_for_index(visible_start);
                let x_end = if selection.end() > line_end {
                    content_origin.x - scroll_left + content_width
                } else {
                    content_origin.x - scroll_left
                        + shaped.x_for_index(selection.end() - line_start)
                };
                if x_end > x_start {
                    selection_quads.push(fill(
                        Bounds::from_corners(point(x_start, y), point(x_end, y + line_height)),
                        theme_core::editor_selection(),
                    ));
                }
            }

            // Caret (empty selection). The boundary offset is the next segment side and the logical line end is the final segment.
            for (index, selection) in selections.iter().enumerate() {
                let head = selection.head;
                let on_segment = head >= line_start
                    && (head < line_end || (head == line_end && is_last_segment));
                if !selection.is_empty() || !on_segment {
                    continue;
                }
                let caret_x = content_origin.x - scroll_left
                    + shaped.x_for_index(selection.head - line_start);
                let caret_rect = Bounds::new(point(caret_x, y), size(px(2.), line_height));
                carets.push(fill(caret_rect, accent));
                if index == 0 {
                    caret_bounds = Some(caret_rect);
                }
            }

            // Blame annotation (dim at the end of the caret line, final segment only, M11-11).
            if let Some((annotation_row, annotation_text)) = &line_annotation {
                if *annotation_row == row && is_last_segment && !plain {
                    let annotation = shape_plain(
                        annotation_text,
                        theme.fg2.alpha(0.7),
                        font_size * 0.9,
                        window,
                    );
                    let x = content_origin.x - scroll_left + shaped.width + px(32.);
                    if x + annotation.width < content_origin.x + content_width {
                        text_lines.push(PositionedLine {
                            line: annotation,
                            origin: point(x, y),
                        });
                    }
                }
            }

            text_lines.push(PositionedLine {
                line: shaped,
                origin: point(content_origin.x - scroll_left, y),
            });
        }

        // Display the caret only in frames that are in focus and blinking ON.
        if !focused || (caret_blink_enabled && !blink_visible) {
            carets.clear();
        }

        // Preserve highlighting (version + range) of this frame. Hit test (click/drag/hover/IME)
        // Now set up the same run configuration as for drawing and measure the width ([`EditorView::visible_highlights`]).
        self.editor.update(cx, |view, _| {
            view.visible_highlights = VisibleHighlights {
                version: snapshot.version(),
                range: highlight_range,
                spans: highlights,
            };
        });

        EditorPrepaint {
            line_numbers,
            text_lines,
            selections: selection_quads,
            carets,
            current_line,
            diff_marks,
            diagnostic_marks,
            search_marks,
            content_bounds,
            gutter_width,
            viewport_height: bounds.size.height,
            caret_bounds,
            focused,
        }
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let focus_handle = self.editor.read(cx).focus_handle.clone();
        window.handle_input(
            &focus_handle,
            ElementInputHandler::new(prepaint.content_bounds, self.editor.clone()),
            cx,
        );

        // Selection drag move picks up the entire window (div's on_mouse_move picks up only during hover
        // Because it does not fire and is cut off when pulled outside the frame). Only is_selecting views are responsive.
        {
            let editor = self.editor.clone();
            window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
                if phase != DispatchPhase::Bubble || event.pressed_button != Some(MouseButton::Left)
                {
                    return;
                }
                editor.update(cx, |editor, cx| {
                    editor.on_drag_selection_move(event, window, cx)
                });
            });
        }

        if let Some(highlight) = prepaint.current_line.take() {
            window.paint_quad(highlight);
        }
        // gutter diff marks (added = green / modified = amber / deleted = red leftmost bar).
        for mark in prepaint.diff_marks.drain(..) {
            window.paint_quad(mark);
        }
        let line_height = px(self.editor.read(cx).line_height_value());
        for positioned in prepaint.line_numbers.drain(..) {
            if let Err(error) = positioned.line.paint(
                positioned.origin,
                line_height,
                TextAlign::Left,
                None,
                window,
                cx,
            ) {
                eprintln!("gutter paint failed: {error}");
            }
        }
        // Clip the text side (things that move to the left when horizontally scrolling) using content bounds: text
        // Selection/caret/search highlight doesn't extend below the gutter or out of the right edge.
        // The diagnostic underline is a line decoration (fixed position), but in order to maintain the z-order (above the text), it is in the same line.
        let mask_bounds = prepaint.content_bounds;
        window.with_content_mask(
            Some(ContentMask {
                bounds: mask_bounds,
            }),
            |window| {
                // Search highlight (⌘F all matches) is placed below the selection surface.
                for mark in prepaint.search_marks.drain(..) {
                    window.paint_quad(mark);
                }
                for quad in prepaint.selections.drain(..) {
                    window.paint_quad(quad);
                }
                for positioned in prepaint.text_lines.drain(..) {
                    if let Err(error) = positioned.line.paint(
                        positioned.origin,
                        line_height,
                        TextAlign::Left,
                        None,
                        window,
                        cx,
                    ) {
                        eprintln!("text paint failed: {error}");
                    }
                }
                // Diagnostic underlining overlays the text (error=red, etc.).
                for mark in prepaint.diagnostic_marks.drain(..) {
                    window.paint_quad(mark);
                }
                for caret in prepaint.carets.drain(..) {
                    window.paint_quad(caret);
                }
            },
        );

        let content_origin = prepaint.content_bounds.origin;
        let content_width = prepaint.content_bounds.size.width;
        let viewport_height = prepaint.viewport_height;
        let gutter_width = prepaint.gutter_width;
        let caret_bounds = prepaint.caret_bounds;
        let focused = prepaint.focused;
        self.editor.update(cx, |view, cx| {
            view.content_origin = Some(content_origin);
            view.viewport_height = viewport_height;
            view.gutter_width = gutter_width;
            view.content_width = content_width;
            view.caret_bounds = caret_bounds;
            // Link start/stop of blinking to focus, window activation, and parent permission.
            // When stopping, return blink_visible=true and display the caret statically.
            let should_blink = focused && window.is_window_active() && view.caret_blink_enabled;
            if should_blink {
                if view._blink_task.is_none() {
                    view.start_blinking(cx);
                }
            } else if view._blink_task.is_some() {
                view._blink_task = None;
                view.blink_visible = true;
            }
        });
    }
}

// ── free function ──

/// Row range to display (virtualization). Returns only the lines visible from scroll_top and viewport.
fn visible_rows(
    scroll_top: f32,
    viewport_height: f32,
    line_height: f32,
    line_count: usize,
) -> Range<usize> {
    if line_height <= 0.0 {
        return 0..line_count;
    }
    let first = (scroll_top / line_height).floor().max(0.0) as usize;
    let last = ((scroll_top + viewport_height) / line_height).ceil() as usize;
    first.min(line_count)..last.min(line_count)
}

/// Extract the subsequence that overlaps `start..=end` from `ranges` (start ascending order, non-overlapping) using binary search.
/// Used for line-by-line search highlighting (only visible lines are viewed even if there are many matches).
fn ranges_overlapping_line(ranges: &[Range<usize>], start: usize, end: usize) -> &[Range<usize>] {
    let first = ranges.partition_point(|range| range.end < start);
    let mut last = first;
    while last < ranges.len() && ranges[last].start <= end {
        last += 1;
    }
    &ranges[first..last]
}

/// Vertical movement (row ± delta, columns are left unchanged; if it goes beyond the end of the line, it is clipped to the end of the line).
fn vertical(snapshot: &BufferSnapshot, head: usize, delta: isize) -> usize {
    let point = snapshot.byte_to_point(head);
    let target_row = (point.row as isize + delta).max(0) as usize;
    let target_row = target_row.min(snapshot.line_count().saturating_sub(1));
    snapshot.point_to_byte(BufferPoint::new(target_row, point.column))
}

/// Byte offset of start of line / end of line.
fn line_edge(snapshot: &BufferSnapshot, head: usize, end: bool) -> usize {
    let row = snapshot.byte_to_point(head).row;
    let column = if end { usize::MAX } else { 0 };
    snapshot.point_to_byte(BufferPoint::new(row, column))
}

/// The highlight span that was recently queried by prepaint for the visible range. It has a version of buffer and a byte range,
/// Reuse hit tests only when they are the same version and cover the entire range (otherwise, ask again).
#[derive(Default)]
struct VisibleHighlights {
    version: u64,
    range: Range<usize>,
    spans: Vec<lang::HighlightSpan>,
}

impl VisibleHighlights {
    /// If `version`'s buffer completely covers `range`, return the span column.
    fn spans_covering(&self, version: u64, range: &Range<usize>) -> Option<&[lang::HighlightSpan]> {
        let covers = self.version == version
            && self.range.start <= range.start
            && range.end <= self.range.end;
        covers.then_some(self.spans.as_slice())
    }
}

/// Shape one line of text (one segment during wrap) for each run configuration.
/// Both drawing (prepaint) and hit test (coordinates → offset) pass through here, so the width measurements match.
/// If the font or run of Bold/Italic is different on one side, the click position and caret will be misaligned (fixed on 2026-09-05).
#[allow(clippy::too_many_arguments)]
fn shape_body_line(
    text: &str,
    line_start: usize,
    line_spans: &[lang::HighlightSpan],
    marked: Option<Range<usize>>,
    default_color: gpui::Hsla,
    syntax: &SyntaxColors,
    text_font: &gpui::Font,
    font_size: f32,
    window: &mut Window,
) -> ShapedLine {
    let runs = build_line_runs(
        text,
        line_start,
        line_spans,
        marked,
        default_color,
        syntax,
        text_font,
    );
    window.text_system().shape_line(
        SharedString::from(text.to_string()),
        px(font_size),
        &runs,
        None,
    )
}

/// Assemble the TextRun column for the row. Syntax highlighting color ([`lang::HighlightSpan`]) + Composite underline during IME conversion.
/// `line_spans` is the span that overlaps this line (non-overlapping, start ascending order). Consecutive identical styles are concatenated into 1 run.
fn build_line_runs(
    text: &str,
    line_start: usize,
    line_spans: &[lang::HighlightSpan],
    marked: Option<Range<usize>>,
    default_color: gpui::Hsla,
    syntax: &SyntaxColors,
    text_font: &gpui::Font,
) -> Vec<TextRun> {
    let mut runs: Vec<TextRun> = Vec::new();
    let mut byte = 0usize;
    for character in text.chars() {
        let absolute = line_start + byte;
        let kind = line_spans
            .iter()
            .find(|span| span.range.start <= absolute && absolute < span.range.end)
            .map(|span| span.kind);
        let color = kind
            .map(|kind| syntax_color(kind, syntax))
            .unwrap_or(default_color);
        let mut font = text_font.clone();
        match kind {
            Some(lang::HighlightKind::Heading | lang::HighlightKind::Strong) => {
                font.weight = gpui::FontWeight::BOLD;
            }
            Some(lang::HighlightKind::Emphasis) => {
                font.style = gpui::FontStyle::Italic;
            }
            _ => {}
        }
        let background_color =
            matches!(kind, Some(lang::HighlightKind::Code)).then(|| syntax.string.alpha(0.10));
        let underlined = marked
            .as_ref()
            .is_some_and(|range| absolute >= range.start && absolute < range.end);
        let underline = if underlined {
            Some(UnderlineStyle {
                color: Some(color),
                thickness: px(1.0),
                wavy: false,
            })
        } else if matches!(kind, Some(lang::HighlightKind::Link)) {
            Some(UnderlineStyle {
                color: Some(color),
                thickness: px(1.0),
                wavy: false,
            })
        } else {
            None
        };
        let char_len = character.len_utf8();
        match runs.last_mut() {
            Some(run)
                if run.color == color
                    && run.font == font
                    && run.background_color == background_color
                    && run.underline == underline =>
            {
                run.len += char_len;
            }
            _ => runs.push(TextRun {
                len: char_len,
                font,
                color,
                background_color,
                underline,
                strikethrough: None,
            }),
        }
        byte += char_len;
    }
    runs
}

/// Map [`lang::HighlightKind`] to theme's syn-* colors (UI-SPEC §1.1).
/// Change review (`review_view`) also uses the same mapping = colors will not be split between editor and diff.
pub fn syntax_color(kind: lang::HighlightKind, syntax: &SyntaxColors) -> gpui::Hsla {
    match kind {
        lang::HighlightKind::Keyword => syntax.keyword,
        lang::HighlightKind::Function => syntax.function,
        lang::HighlightKind::Type => syntax.type_,
        lang::HighlightKind::String => syntax.string,
        lang::HighlightKind::Number => syntax.number,
        lang::HighlightKind::Comment => syntax.comment,
        lang::HighlightKind::Macro => syntax.macro_,
        lang::HighlightKind::Punctuation => syntax.punctuation,
        lang::HighlightKind::Heading => syntax.keyword,
        lang::HighlightKind::Link => syntax.function,
        lang::HighlightKind::Strong => syntax.type_,
        lang::HighlightKind::Emphasis => syntax.macro_,
        lang::HighlightKind::Code => syntax.string,
    }
}

// ── soft wrap (M10-12): Logical line → display line map. Design: docs/JOURNAL.md 2026-07-16 ──

/// 1 **Segment start byte column** (must start with 0) when logical line is wrapped with cell width `columns`.
/// Monospace assumption: ASCII=1 cell, East Asia full-width=2 cell (unicode-width). Cut with priority given to word boundaries (immediately after spaces),
/// If a word exceeds the width, cut at the character. columns==0 is treated as no wrapping.
fn compute_wrap_segments(line: &str, columns: usize) -> Vec<usize> {
    use unicode_width::UnicodeWidthChar as _;
    if columns == 0 {
        return vec![0];
    }
    // Cumulative number of cells from the beginning of the line (byte position → cell). Since they are of equal width, the position is determined by the sum of the character widths.
    let mut cell_at = vec![0f32; line.len() + 1];
    let mut cells = 0f32;
    for (byte, character) in line.char_indices() {
        cells += character.width().unwrap_or(1).max(1) as f32;
        cell_at[byte + character.len_utf8()] = cells;
    }
    compute_wrap_segments_by_width(line, columns as f32, |byte| cell_at[byte])
}

/// Width-based version of [`compute_wrap_segments`]. `position_at(byte)` is the width from the beginning of the line to `byte`
/// (Called only at character boundaries, units are the same as `max_width`). composer (proportional Sans) is
/// Pass the actual x of the shaped row and wrap at pixels. The folding method is the same: word boundaries (immediately after blanks) are given priority.
/// If one word exceeds the width, cut at the character. Put at least one character in one segment.
fn compute_wrap_segments_by_width(
    line: &str,
    max_width: f32,
    position_at: impl Fn(usize) -> f32,
) -> Vec<usize> {
    let mut starts = vec![0usize];
    if max_width <= 0.0 {
        return starts;
    }
    let mut last_break: Option<usize> = None; // Latest wrapping candidate (byte immediately after blank)
    let mut segment_start = 0usize;
    for (byte, character) in line.char_indices() {
        let end = byte + character.len_utf8();
        if position_at(end) - position_at(segment_start) > max_width && byte > segment_start {
            // Fold at the word boundary if there is one, otherwise at the current position (character boundary).
            let break_at = match last_break {
                Some(candidate) if candidate > segment_start => candidate,
                _ => byte,
            };
            starts.push(break_at);
            segment_start = break_at;
            last_break = None;
        }
        if character == ' ' || character == '\t' {
            last_break = Some(end);
        }
    }
    starts
}

/// Logical line ↔ display line map. Recreate (prepaint) if (buffer version, columns, valid) changes.
struct WrapMap {
    /// Segment start byte column for each logical row. `[0]` when invalid or short lines.
    segments: Vec<Vec<usize>>,
    /// First displayed line (cumulative) of logical line i. len = number of lines + 1, end = total number of displayed lines.
    prefix_rows: Vec<usize>,
    /// Computed this map (buffer version, wrapping width, enabled). The unit of folding width is equal width = number of digits.
    /// composer=px (the same EditorView will never go back and forth between both, so the key is shared).
    key: (u64, usize, bool),
}

impl WrapMap {
    fn identity(line_count: usize, key: (u64, usize, bool)) -> WrapMap {
        WrapMap {
            segments: vec![vec![0]; line_count],
            prefix_rows: (0..=line_count).collect(),
            key,
        }
    }

    /// `segments_for(linetext)` returns the segment start byte column for that line (monospace = number of digits / composer = pixels).
    fn build(
        snapshot: &BufferSnapshot,
        key: (u64, usize, bool),
        mut segments_for: impl FnMut(&str) -> Vec<usize>,
    ) -> WrapMap {
        let line_count = snapshot.line_count();
        let mut segments = Vec::with_capacity(line_count);
        let mut prefix_rows = Vec::with_capacity(line_count + 1);
        let mut total = 0usize;
        for row in 0..line_count {
            prefix_rows.push(total);
            let starts = segments_for(&snapshot.line_text(row));
            total += starts.len();
            segments.push(starts);
        }
        prefix_rows.push(total);
        WrapMap {
            segments,
            prefix_rows,
            key,
        }
    }

    fn total_display_rows(&self) -> usize {
        self.prefix_rows.last().copied().unwrap_or(0).max(1)
    }

    /// Display line → (logical line, segment number).
    fn display_to_logical(&self, display_row: usize) -> (usize, usize) {
        let line = self
            .prefix_rows
            .partition_point(|&first| first <= display_row)
            .saturating_sub(1)
            .min(self.segments.len().saturating_sub(1));
        let segment = display_row.saturating_sub(self.prefix_rows[line]);
        (
            line,
            segment.min(self.segments[line].len().saturating_sub(1)),
        )
    }

    /// (logical row, in-row byte column) → display row.
    fn logical_to_display(&self, line: usize, column: usize) -> usize {
        let line = line.min(self.segments.len().saturating_sub(1));
        let starts = &self.segments[line];
        let segment = starts
            .partition_point(|&start| start <= column)
            .saturating_sub(1);
        self.prefix_rows[line] + segment
    }

    /// Segment byte range of display line (inline relative). end is clipped by the line byte length (passed by the caller).
    fn segment_range(&self, line: usize, segment: usize, line_len: usize) -> Range<usize> {
        let starts = &self.segments[line.min(self.segments.len().saturating_sub(1))];
        let start = starts.get(segment).copied().unwrap_or(0);
        let end = starts.get(segment + 1).copied().unwrap_or(line_len);
        start..end.max(start)
    }
}

/// Shape one single color line (for line number/gutter measurement). The font is the window's resolved font =
/// **Matches the body only during drawing (prepaint/paint)**. When called from an event handler, it becomes the OS default font.
/// Therefore, for hit testing, pass the drawing font ([`EditorView::text_font`]) to [`shape_body_line`].
fn shape_plain(text: &str, color: gpui::Hsla, font_size: f32, window: &mut Window) -> ShapedLine {
    let text_font = window.text_style().font();
    shape_with_font(text, &text_font, color, font_size, window)
}

/// Shape one single color line using the specified font.
fn shape_with_font(
    text: &str,
    font: &gpui::Font,
    color: gpui::Hsla,
    font_size: f32,
    window: &mut Window,
) -> ShapedLine {
    let run = TextRun {
        len: text.len(),
        font: font.clone(),
        color,
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    window.text_system().shape_line(
        SharedString::from(text.to_string()),
        px(font_size),
        &[run],
        None,
    )
}

/// Convert UTF-16 offset in new_text to byte offset (select resolution during conversion).
fn utf16_to_byte_in(text: &str, utf16: usize) -> usize {
    let mut counted_utf16 = 0;
    let mut byte = 0;
    for ch in text.chars() {
        if counted_utf16 >= utf16 {
            break;
        }
        counted_utf16 += ch.len_utf16();
        byte += ch.len_utf8();
    }
    byte
}

/// The row covered by the selection (row/column starts at 0, `start <= end`) (starts at 1, inclusive). Multiple line selection
/// If it ends at the beginning of the next line, do not include that line.
fn selection_line_span(start: (usize, usize), end: (usize, usize)) -> (usize, usize) {
    let last = if end.0 > start.0 && end.1 == 0 {
        end.0 - 1
    } else {
        end.0
    };
    (start.0 + 1, last + 1)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// O29: `.csv` can be drawn as a table with ⌘⇧V (`set_rendered_markdown`), but `.txt` cannot.
    /// If you change the text, read the table again.
    #[gpui::test]
    fn csv_files_toggle_into_a_table(cx: &mut gpui::TestAppContext) {
        let dir = std::env::temp_dir().join(format!("mycoder_table_{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("I can make it");
        let csv = dir.join("data.csv");
        std::fs::write(&csv, "id,name\n1,Alice\n2,\"Bob, Jr.\"\n").expect("I can write");
        let text = dir.join("notes.txt");
        std::fs::write(&text, "id,name\n").expect("I can write");
        let (table_editor, cx) = cx.add_window_view(|_, cx| {
            EditorView::new(
                Buffer::from_file(&csv).expect("Readable"),
                Theme::dark(),
                gpui::red(),
                cx,
            )
        });
        table_editor.update_in(cx, |editor, _window, cx| {
            assert!(editor.has_text_preview());
            editor.set_rendered_markdown(true, cx);
            assert!(editor.rendered_markdown());
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        table_editor.update_in(cx, |editor, _window, _cx| {
            let rows: Vec<Vec<String>> = editor.table.rows.clone();
            assert_eq!(rows.len(), 3);
            assert_eq!(rows[2], vec!["2".to_string(), "Bob, Jr.".to_string()]);
        });
        table_editor.update_in(cx, |editor, _window, cx| {
            editor.set_rendered_markdown(false, cx);
            editor.replace_all_text("id,name\n1,Alice\n2,\"Bob, Jr.\"\n3,Carol\n", cx);
            editor.set_rendered_markdown(true, cx);
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        table_editor.update_in(cx, |editor, _window, _cx| {
            assert_eq!(editor.table.rows.len(), 4, "Reread if the version of the text changes");
        });

        let (text_editor, cx) = cx.add_window_view(|_, cx| {
            EditorView::new(
                Buffer::from_file(&text).expect("Readable"),
                Theme::dark(),
                gpui::red(),
                cx,
            )
        });
        text_editor.update_in(cx, |editor, _window, cx| {
            assert!(!editor.has_text_preview());
            editor.set_rendered_markdown(true, cx);
            assert!(!editor.rendered_markdown(), ".txt is not a table");
        });
        std::fs::remove_dir_all(&dir).ok();
    }

    #[gpui::test]
    fn front_matter_is_shown_as_properties_not_as_a_heading(cx: &mut gpui::TestAppContext) {
        let dir = std::env::temp_dir().join(format!("mycoder_front_matter_{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("I can make it");
        let path = dir.join("post.md");
        let filler: String = (0..80)
            .map(|index| format!("Paragraph {index}\n\n"))
            .collect();
        std::fs::write(
            &path,
            format!("---\ntitle: Hello\ntags: [a, b]\n---\n# Body\n\n[toc]\n\n{filler}## Part\n\nText\n"),
        )
        .expect("I can write");
        let (editor, cx) = cx.add_window_view(|_, cx| {
            EditorView::new(
                Buffer::from_file(&path).expect("Readable"),
                Theme::dark(),
                gpui::red(),
                cx,
            )
        });
        editor.update_in(cx, |editor, _window, cx| {
            editor.set_rendered_markdown(true, cx)
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        editor.update_in(cx, |editor, _window, _cx| {
            let front_matter = editor.markdown_front_matter.clone().expect("front matter");
            assert_eq!(
                front_matter.entries,
                vec![
                    ("title".to_string(), "Hello".to_string()),
                    ("tags".to_string(), "a, b".to_string()),
                ]
            );
            assert!(
                matches!(
                    editor.markdown_blocks.first(),
                    Some(markdown::Block::Heading { level: 1, text, .. }) if text == "Body"
                ),
                "\u{9589}\u{3058}\u{306e} --- \u{3067}\u{898b}\u{51fa}\u{3057}\u{306b}\u{306a}\u{3089}\u{306a}\u{3044}: {:?}",
                editor.markdown_blocks.first()
            );
            // The destination from the table of contents is the immediate child of the scrolling element (the front matter table is number 0).
            let part = markdown_preview::toc_entries(&editor.markdown_blocks, 1)
                .into_iter()
                .find(|entry| entry.text == "Part")
                .expect("Listed in Table of Contents");
            assert_eq!(editor.markdown_scroll.offset().y, px(0.));
            editor.markdown_scroll.scroll_to_top_of_item(part.child);
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        editor.update_in(cx, |editor, _window, _cx| {
            assert!(
                editor.markdown_scroll.offset().y < px(0.),
                "\u{898b}\u{51fa}\u{3057}\u{307e}\u{3067}\u{6d41}\u{308c}\u{308b}: {:?}",
                editor.markdown_scroll.offset()
            );
        });
        std::fs::remove_dir_all(&dir).ok();
    }

    #[gpui::test]
    fn the_side_preview_follows_typing(cx: &mut gpui::TestAppContext) {
        let dir = std::env::temp_dir().join(format!("mycoder_side_preview_{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("I can make it");
        let markdown_path = dir.join("notes.md");
        std::fs::write(&markdown_path, "# Notes\n").expect("I can write");
        let text_path = dir.join("notes.txt");
        std::fs::write(&text_path, "# Notes\n").expect("I can write");
        let (editor, cx) = cx.add_window_view(|_, cx| {
            EditorView::new(
                Buffer::from_file(&markdown_path).expect("Readable"),
                Theme::dark(),
                gpui::red(),
                cx,
            )
        });
        editor.update_in(cx, |editor, _window, cx| {
            editor.set_rendered_markdown(true, cx);
            editor.set_side_preview(true, cx);
            assert!(editor.side_preview());
            assert!(!editor.rendered_markdown(), "Show the main text when arranging them");
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        editor.update_in(cx, |editor, _window, cx| {
            assert!(editor.content_origin.is_some(), "Text is drawn on the left");
            assert_eq!(editor.markdown_blocks.len(), 1, "Preview on the right");
            editor.move_to_end(&MoveToEnd, _window, cx);
            editor.insert_text("\n## Added\n", cx);
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        editor.update_in(cx, |editor, _window, _cx| {
            assert!(
                editor.markdown_blocks.iter().any(|block| matches!(
                    block,
                    markdown::Block::Heading { level: 2, text, .. } if text == "Added"
                )),
                "\u{6253}\u{3063}\u{305f}\u{5206}\u{304c}\u{53f3}\u{306b}\u{51fa}\u{308b}: {:?}",
                editor.markdown_blocks
            );
        });

        let (text_editor, cx) = cx.add_window_view(|_, cx| {
            EditorView::new(
                Buffer::from_file(&text_path).expect("Readable"),
                Theme::dark(),
                gpui::red(),
                cx,
            )
        });
        text_editor.update_in(cx, |editor, _window, cx| {
            editor.set_side_preview(true, cx);
            assert!(!editor.side_preview(), "Do not arrange in .txt");
        });
        std::fs::remove_dir_all(&dir).ok();
    }

    #[gpui::test]
    fn dropped_text_lands_on_the_line_under_the_pointer(cx: &mut gpui::TestAppContext) {
        let (editor, cx) = cx.add_window_view(|_, cx| {
            EditorView::new(
                Buffer::from_str("first\nsecond\nthird\n"),
                Theme::dark(),
                gpui::red(),
                cx,
            )
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        editor.update_in(cx, |editor, window, cx| {
            let origin = editor.content_origin.expect("After drawing, there is an origin for the text.");
            let row_two = gpui::point(origin.x, origin.y + px(editor.line_height_value() * 1.5));
            editor.insert_dropped_text(Some(row_two), "![a](a.png)", window, cx);
            assert_eq!(
                editor.buffer().text(),
                "first\n![a](a.png)second\nthird\n",
                "\u{843d}\u{3068}\u{3057}\u{305f}\u{884c}\u{306e}\u{982d}"
            );
            // If it is above the main text (tab/breadcrumb), move to the caret (after the inserted text).
            let above = gpui::point(origin.x, origin.y - px(4.));
            editor.insert_dropped_text(Some(above), "!", window, cx);
            assert_eq!(editor.buffer().text(), "first\n![a](a.png)!second\nthird\n");
        });
    }

    #[test]
    fn selections_cover_the_lines_they_look_like() {
        assert_eq!(
            selection_line_span((4, 2), (4, 2)),
            (5, 5),
            "\u{30ad}\u{30e3}\u{30ec}\u{30c3}\u{30c8}\u{306f}\u{305d}\u{306e}\u{884c}"
        );
        assert_eq!(selection_line_span((4, 0), (6, 3)), (5, 7));
        assert_eq!(
            selection_line_span((4, 0), (7, 0)),
            (5, 7),
            "\u{6b21}\u{306e}\u{884c}\u{306e}\u{884c}\u{982d}\u{3067}\u{7d42}\u{308f}\u{308b}\u{9078}\u{629e}\u{306f}\u{305d}\u{306e}\u{884c}\u{3092}\u{542b}\u{3081}\u{306a}\u{3044}"
        );
        assert_eq!(selection_line_span((4, 3), (4, 9)), (5, 5));
    }

    #[test]
    fn visible_rows_covers_only_the_window() {
        // 23px line/viewport 230px is exactly 10 lines → 0..10
        assert_eq!(visible_rows(0.0, 230.0, 23.0, 100), 0..10);
        // For odd heights, include the bottom line (ceil)
        assert_eq!(visible_rows(0.0, 240.0, 23.0, 100), 0..11);
        // 230px scroll → from line 10, 10..20
        assert_eq!(visible_rows(230.0, 230.0, 23.0, 100), 10..20);
        // Do not exceed the number of lines (trailing clamp)
        assert_eq!(visible_rows(0.0, 230.0, 23.0, 3), 0..3);
    }

    #[test]
    fn ranges_overlapping_line_slices_by_binary_search() {
        let ranges = vec![0..3, 5..8, 10..20, 25..26];
        // Lines [4, 9]: 5..8 only (10..20 starts on next line)
        assert_eq!(ranges_overlapping_line(&ranges, 4, 9), &[5..8]);
        // Line [12, 15]: only straddles 10..20
        assert_eq!(ranges_overlapping_line(&ranges, 12, 15), &[10..20]);
        // line [21, 24]: does not overlap with any
        assert!(ranges_overlapping_line(&ranges, 21, 24).is_empty());
        // Includes end matches (end == start of line / start == end of line)
        assert_eq!(ranges_overlapping_line(&ranges, 3, 5), &[0..3, 5..8]);
        // empty string
        assert!(ranges_overlapping_line(&[], 0, 100).is_empty());
    }

    #[test]
    fn wrap_segments_break_at_word_boundaries_and_cjk_cells() {
        // 10 cell width, "hello world foo" → "hello" / "world foo" (word boundary priority, last 9 cells fit)
        assert_eq!(compute_wrap_segments("hello world foo", 10), vec![0, 6]);
        // 3 columns for 8 cells wide: "hello" / "world" / "foo"
        assert_eq!(compute_wrap_segments("hello world foo", 8), vec![0, 6, 12]);
        // word exceeds width → cut by character
        assert_eq!(compute_wrap_segments("aaaaaaaaaaaa", 5), vec![0, 5, 10]);
        // Full-width is 2 cells: 4 cells wide "ah ah" → "ah" (4) / "ah"
        assert_eq!(compute_wrap_segments("\u{3042}\u{3042}ah", 4), vec![0, 6]);
        // Do not wrap within the width/columns=0 is invalid
        assert_eq!(compute_wrap_segments("short", 80), vec![0]);
        assert_eq!(compute_wrap_segments("anything at all", 0), vec![0]);
        // blank line
        assert_eq!(compute_wrap_segments("", 8), vec![0]);
    }

    /// Composer's pixel wrapping: Even if the line fits in the number of digits, if the character width is wide, it will be folded by the actual width (it will disappear at the right edge)
    /// Regression, 2026-09-17). Here, we measure with a pseudo font of `m`=10px and others=5px.
    #[test]
    fn wrap_segments_by_width_follow_measured_glyph_widths() {
        let positions = |line: &str| {
            let mut position_at = vec![0f32; line.len() + 1];
            let mut x = 0f32;
            for (byte, character) in line.char_indices() {
                x += if character == 'm' { 10.0 } else { 5.0 };
                position_at[byte + character.len_utf8()] = x;
            }
            position_at
        };
        let wrap = |line: &str, width: f32| {
            let position_at = positions(line);
            compute_wrap_segments_by_width(line, width, |byte| position_at[byte])
        };
        // If 8 characters = number of digits, it will fit in 10 digits, but the actual width of 80px exceeds 50px, so fold every 5 characters.
        assert_eq!(wrap("mmmmmmmm", 50.0), vec![0, 5]);
        // The same 8 characters can fit in 40px if it is a thin font.
        assert_eq!(wrap("iiiiiiii", 50.0), vec![0]);
        // Word boundary priority ("mmm" = 35px, exceeded by next word → fold immediately after blank).
        assert_eq!(wrap("mmm mmm", 50.0), vec![0, 4]);
        // Even if one character exceeds the width, place at least one character (no infinite loop, no empty segment).
        assert_eq!(wrap("mm", 4.0), vec![0, 1]);
        assert_eq!(wrap("anything", 0.0), vec![0]);
    }

    #[test]
    fn wrap_map_round_trips_display_and_logical_rows() {
        let buffer = Buffer::from_str("short\naaaaaaaaaaaa\nx");
        let snapshot = buffer.snapshot();
        let map = WrapMap::build(&snapshot, (0, 5, true), |line| {
            compute_wrap_segments(line, 5)
        });
        // Line 0 = 1seg, line 1 = 3seg (12 characters/5), line 2 = 1seg → total 5 display lines
        assert_eq!(map.total_display_rows(), 5);
        assert_eq!(map.display_to_logical(0), (0, 0));
        assert_eq!(map.display_to_logical(1), (1, 0));
        assert_eq!(map.display_to_logical(2), (1, 1));
        assert_eq!(map.display_to_logical(3), (1, 2));
        assert_eq!(map.display_to_logical(4), (2, 0));
        // inverse mapping
        assert_eq!(map.logical_to_display(1, 0), 1);
        assert_eq!(map.logical_to_display(1, 5), 2);
        assert_eq!(map.logical_to_display(1, 11), 3);
        // segment range
        assert_eq!(map.segment_range(1, 1, 12), 5..10);
        assert_eq!(map.segment_range(1, 2, 12), 10..12);
        // identity map
        let identity = WrapMap::identity(3, (0, 0, false));
        assert_eq!(identity.total_display_rows(), 3);
        assert_eq!(identity.display_to_logical(2), (2, 0));
    }

    #[test]
    fn utf16_to_byte_in_handles_japanese_and_astral() {
        assert_eq!(utf16_to_byte_in("\u{3042}\u{3044}", 0), 0);
        assert_eq!(utf16_to_byte_in("\u{3042}\u{3044}", 1), 3); // "\u{3042}" = 3 bytes
        assert_eq!(utf16_to_byte_in("\u{3042}\u{3044}", 2), 6);
        // "𝔸" is 2 bytes in UTF-16 and 4 bytes in UTF-8
        assert_eq!(utf16_to_byte_in("𝔸x", 2), 4);
    }

    #[test]
    fn build_line_runs_reproduces_heading_bold_and_emphasis_italic() {
        // Drawing and hit testing measure the width using the same run column (shape_body_line). Its run column is as per span
        // Fix face: Heading = Bold / Emphasis = Italic / Other = plain font.
        let font = gpui::font("Guguru Sans Code");
        let syntax = Theme::dark().syntax;
        let spans = vec![
            lang::HighlightSpan {
                range: 10..12,
                kind: lang::HighlightKind::Heading,
            },
            lang::HighlightSpan {
                range: 13..18,
                kind: lang::HighlightKind::Emphasis,
            },
        ];
        // Line "# *foo* bar" at offset 10 at the beginning of the line (span is an absolute byte)
        let runs = build_line_runs(
            "# *foo* bar",
            10,
            &spans,
            None,
            gpui::black(),
            &syntax,
            &font,
        );
        let faces: Vec<(usize, gpui::FontWeight, gpui::FontStyle)> = runs
            .iter()
            .map(|run| (run.len, run.font.weight, run.font.style))
            .collect();
        assert_eq!(
            faces,
            vec![
                (2, gpui::FontWeight::BOLD, gpui::FontStyle::Normal),
                (1, font.weight, gpui::FontStyle::Normal),
                (5, font.weight, gpui::FontStyle::Italic),
                (3, font.weight, gpui::FontStyle::Normal),
            ]
        );
        // Total length of run = byte length of the line (no gaps or overlaps)
        assert_eq!(
            runs.iter().map(|run| run.len).sum::<usize>(),
            "# *foo* bar".len()
        );
    }

    #[test]
    fn visible_highlights_are_reused_only_for_the_same_version_and_covered_range() {
        let cached = VisibleHighlights {
            version: 7,
            range: 100..400,
            spans: vec![lang::HighlightSpan {
                range: 120..130,
                kind: lang::HighlightKind::Keyword,
            }],
        };
        // Within the same version/range → reuse
        assert!(cached.spans_covering(7, &(150..200)).is_some());
        assert!(cached.spans_covering(7, &(100..400)).is_some());
        // Version misalignment (not drawn yet after editing) → Ask again
        assert!(cached.spans_covering(8, &(150..200)).is_none());
        // Out of range (drag outside viewport) → Ask again
        assert!(cached.spans_covering(7, &(50..200)).is_none());
        assert!(cached.spans_covering(7, &(300..401)).is_none());
        // Initial state (undrawn) does not cover anything other than empty lines
        assert!(VisibleHighlights::default()
            .spans_covering(0, &(0..1))
            .is_none());
    }

    /// Verification window: The first line of the text is long and tall enough (can be scrolled both vertically and horizontally).
    fn long_line_text() -> String {
        let long = "0123456789".repeat(40);
        let filler: String = (0..300).map(|index| format!("line {index}\n")).collect();
        format!("{long}\n{filler}short\nshort\n")
    }

    /// Keyboard scrolling: PageDown is 90% of the viewport, ⌃↓ is 1 line, ⌃Home/⌃End is
    /// beginning/end. The caret and selection do not move at all, and are clamped at both ends.
    #[gpui::test]
    fn keyboard_scroll_moves_the_viewport_not_the_caret(cx: &mut gpui::TestAppContext) {
        let text: String = (0..300).map(|index| format!("line {index}\n")).collect();
        let (editor, cx) = cx.add_window_view(|_, cx| {
            EditorView::new(Buffer::from_str(&text), Theme::dark(), gpui::red(), cx)
        });
        cx.simulate_resize(gpui::size(px(800.), px(600.)));
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear(cx));

        let max_top = editor.update_in(cx, |editor, _, _| editor.max_scroll_top());
        editor.update_in(cx, |editor, window, cx| {
            assert_eq!(editor.scroll_top, px(0.), "Start first");
            editor.scroll_page_down(&ui::ScrollPageDown, window, cx);
        });
        editor.update_in(cx, |editor, _, _| {
            assert_eq!(editor.scroll_top, px(540.), "1 page = 90% of 600");
            assert_eq!(
                editor.primary().head,
                0,
                "\u{30ad}\u{30e3}\u{30ec}\u{30c3}\u{30c8}\u{306f}\u{52d5}\u{304b}\u{306a}\u{3044}\u{ff08}\u{8868}\u{793a}\u{57df}\u{3060}\u{3051}\u{304c}\u{52d5}\u{304f}\u{ff09}"
            );
        });
        editor.update_in(cx, |editor, window, cx| {
            editor.scroll_page_down(&ui::ScrollPageDown, window, cx);
            editor.scroll_page_up(&ui::ScrollPageUp, window, cx);
            editor.scroll_line_down(&ui::ScrollLineDown, window, cx);
            editor.scroll_line_up(&ui::ScrollLineUp, window, cx);
        });
        editor.update_in(cx, |editor, _, _| {
            assert_eq!(editor.scroll_top, px(540.), "Page ↑↓ returns, line ↑↓ cancels");
        });
        editor.update_in(cx, |editor, window, cx| {
            editor.scroll_to_bottom(&ui::ScrollToBottom, window, cx);
        });
        editor.update_in(cx, |editor, _, _| {
            assert_eq!(editor.scroll_top, max_top, "⌃End = total height - viewport");
            assert_eq!(editor.primary().head, 0, "Caret hasn't moved yet");
        });
        // It doesn't move even if you send it further at the end (clamp).
        editor.update_in(cx, |editor, window, cx| {
            editor.scroll_page_down(&ui::ScrollPageDown, window, cx);
        });
        editor.update_in(cx, |editor, _, _| {
            assert_eq!(editor.scroll_top, max_top);
        });
        editor.update_in(cx, |editor, window, cx| {
            editor.scroll_to_top(&ui::ScrollToTop, window, cx);
            editor.scroll_page_up(&ui::ScrollPageUp, window, cx);
        });
        editor.update_in(cx, |editor, _, _| {
            assert_eq!(editor.scroll_top, px(0.), "⌃Home doesn't work at the beginning or top");
        });
    }

    /// Wheels: Vertical as before (with clamps). The long line of wrap off moves horizontally,
    /// ⇧+Wheel is also projected sideways. When the wrap is on, the side does not move.
    #[gpui::test]
    fn wheel_scrolls_both_axes_and_clamps(cx: &mut gpui::TestAppContext) {
        let (editor, cx) = cx.add_window_view(|_, cx| {
            EditorView::new(
                Buffer::from_str(&long_line_text()),
                Theme::dark(),
                gpui::red(),
                cx,
            )
        });
        cx.simulate_resize(gpui::size(px(800.), px(600.)));
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let max_left = editor.update_in(cx, |editor, _, _| editor.max_scroll_left());
        assert!(max_left > px(0.), "There are long lines so you can scroll horizontally.");

        let center = gpui::point(px(400.), px(300.));
        // Vertical (traditional behavior): negative y = down.
        cx.simulate_event(gpui::ScrollEvent {
            position: center,
            delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.), px(-120.))),
            ..Default::default()
        });
        cx.run_until_parked();
        editor.update_in(cx, |editor, _, _| {
            assert_eq!(editor.scroll_top, px(120.), "Wheel down = content moves up");
            assert_eq!(editor.scroll_left, px(0.));
        });
        // Horizontal tilt / Horizontal pan of the trackpad.
        cx.simulate_event(gpui::ScrollEvent {
            position: center,
            delta: gpui::ScrollDelta::Pixels(gpui::point(px(-120.), px(0.))),
            ..Default::default()
        });
        cx.run_until_parked();
        editor.update_in(cx, |editor, _, _| {
            assert_eq!(editor.scroll_left, px(120.), "Horizontal component goes sideways");
        });
        // ⇧+wheel (alternative when the OS does not convert to horizontal).
        cx.simulate_event(gpui::ScrollEvent {
            position: center,
            delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.), px(-100.))),
            modifiers: gpui::Modifiers {
                shift: true,
                ..Default::default()
            },
            ..Default::default()
        });
        cx.run_until_parked();
        editor.update_in(cx, |editor, _, _| {
            assert_eq!(editor.scroll_left, px(220.), "⇧+Wheel is projected sideways");
        });
        // Clamp if the feed is too large.
        cx.simulate_event(gpui::ScrollEvent {
            position: center,
            delta: gpui::ScrollDelta::Pixels(gpui::point(px(-100_000.), px(0.))),
            ..Default::default()
        });
        cx.run_until_parked();
        editor.update_in(cx, |editor, _, _| {
            assert_eq!(editor.scroll_left, max_left, "The sides also stop at maximum");
        });
        // If wrap is on, there is no horizontal movement (⇧+ wheel also returns to being treated vertically = does not go horizontal).
        editor.update_in(cx, |editor, _, cx| editor.set_soft_wrap(true, cx));
        cx.update(|window, cx| window.draw(cx).clear(cx));
        editor.update_in(cx, |editor, _, _| {
            assert_eq!(
                editor.scroll_left,
                px(0.),
                "\u{6298}\u{8fd4}\u{3057} on \u{3067}\u{6a2a} offset \u{306f}\u{30ea}\u{30bb}\u{30c3}\u{30c8}"
            );
            assert_eq!(editor.max_scroll_left(), px(0.));
        });
        cx.simulate_event(gpui::ScrollEvent {
            position: center,
            delta: gpui::ScrollDelta::Pixels(gpui::point(px(-120.), px(0.))),
            ..Default::default()
        });
        cx.run_until_parked();
        editor.update_in(cx, |editor, _, _| {
            assert_eq!(editor.scroll_left, px(0.), "Horizontal component is ignored when wrapping on");
        });
    }

    /// Click hit test passes scroll_left: Even at the same screen position, after horizontal scrolling
    /// Matches another character (the expected value is also measured using the same shape as the drawing).
    #[gpui::test]
    fn horizontal_hit_test_follows_the_offset(cx: &mut gpui::TestAppContext) {
        let (editor, cx) = cx.add_window_view(|_, cx| {
            EditorView::new(
                Buffer::from_str(&long_line_text()),
                Theme::dark(),
                gpui::red(),
                cx,
            )
        });
        cx.simulate_resize(gpui::size(px(800.), px(600.)));
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let (origin, font, font_size) = editor.update_in(cx, |editor, _, _| {
            let origin = editor.content_origin.expect("Drawn");
            (
                origin,
                editor.text_font.clone().expect("Body font"),
                editor.font_size,
            )
        });
        let click = gpui::point(origin.x + px(40.), origin.y + px(5.));
        // Expected value: Measure the character at position (40 + scroll_left) with the same shape_body_line as drawing.
        let expected_at = |scroll_left: f32, window: &mut Window| -> usize {
            let line_text = long_line_text();
            let line_text = line_text.lines().next().unwrap_or_default().to_string();
            let shaped = shape_body_line(
                &line_text,
                0,
                &[],
                None,
                gpui::black(),
                &Theme::dark().syntax,
                &font,
                font_size,
                window,
            );
            shaped.closest_index_for_x(px(40. + scroll_left))
        };
        let at_zero = editor.update_in(cx, |editor, window, _| {
            editor.offset_for_position(click, window)
        });
        editor.update_in(cx, |editor, _, _| {
            editor.scroll_left = px(300.);
        });
        let at_scrolled = editor.update_in(cx, |editor, window, _| {
            editor.offset_for_position(click, window)
        });
        assert_ne!(at_zero, at_scrolled, "Historically scrolling hits another character");
        editor.update_in(cx, |editor, window, _| {
            let expected_column = expected_at(300.0, window);
            let snapshot = editor.buffer.snapshot();
            assert_eq!(
                at_scrolled,
                snapshot.point_to_byte(BufferPoint::new(0, expected_column)),
                "\u{30af}\u{30ea}\u{30c3}\u{30af}\u{4f4d}\u{7f6e}\u{306f} scroll_left \u{3092}\u{901a}\u{3057}\u{3066}\u{672c}\u{6587}\u{4e0a}\u{306e} x \u{3078}\u{6620}\u{5c04}\u{3055}\u{308c}\u{308b}"
            );
            let _ = at_zero;
        });
    }

    /// Esc return for ⌘F: Returns both vertical and horizontal scroll position and selection.
    #[gpui::test]
    fn position_snapshot_restores_both_scroll_axes(cx: &mut gpui::TestAppContext) {
        let text: String = (0..300)
            .map(|index| format!("{} {}\n", index, "0123456789".repeat(30)))
            .collect();
        let (editor, cx) = cx.add_window_view(|_, cx| {
            EditorView::new(Buffer::from_str(&text), Theme::dark(), gpui::red(), cx)
        });
        cx.simulate_resize(gpui::size(px(800.), px(600.)));
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let snapshot = editor.update_in(cx, |editor, _, _cx| {
            editor.buffer.set_selections(vec![Selection::cursor(50)]);
            editor.scroll_top = editor.max_scroll_top();
            editor.scroll_left = editor.max_scroll_left();
            editor.position_snapshot()
        });
        editor.update_in(cx, |editor, _, cx| {
            editor.scroll_top = px(0.);
            editor.scroll_left = px(0.);
            editor.buffer.set_selections(vec![Selection::cursor(0)]);
            editor.restore_position(&snapshot, cx);
        });
        editor.update_in(cx, |editor, _, _| {
            assert_eq!(editor.scroll_top, editor.max_scroll_top(), "vertical returns");
            assert_eq!(editor.scroll_left, editor.max_scroll_left(), "The side returns");
            assert_eq!(editor.primary().head, 50, "Selection also returns");
        });
    }

    /// Horizontal caret visualization: In the frame after editing or moving the caret to the right of the display area,
    /// Send it to the side with a small margin until it is visible (with clamp).
    #[gpui::test]
    fn caret_reveal_scrolls_horizontally(cx: &mut gpui::TestAppContext) {
        let (editor, cx) = cx.add_window_view(|_, cx| {
            EditorView::new(
                Buffer::from_str(&long_line_text()),
                Theme::dark(),
                gpui::red(),
                cx,
            )
        });
        cx.simulate_resize(gpui::size(px(800.), px(600.)));
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear(cx));
        // Move caret to end of line (right end of long line) → request reveal → draw.
        editor.update_in(cx, |editor, _, cx| {
            let line_len = long_line_text().lines().next().unwrap().len();
            editor
                .buffer
                .set_selections(vec![Selection::cursor(line_len)]);
            editor.pending_caret_reveal = true;
            cx.notify();
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        editor.update_in(cx, |editor, window, _| {
            let max_left = f32::from(editor.max_scroll_left());
            assert!(max_left > 0.0);
            assert!(
                editor.scroll_left > px(0.),
                "\u{53f3}\u{7aef}\u{306e}\u{30ad}\u{30e3}\u{30ec}\u{30c3}\u{30c8}\u{3078}\u{6a2a}\u{30b9}\u{30af}\u{30ed}\u{30fc}\u{30eb}\u{3059}\u{308b}"
            );
            assert!(f32::from(editor.scroll_left) <= max_left, "clamp");
            // Make sure that the caret x (the same shape as the drawing) is in the display area.
            let snapshot = editor.buffer.snapshot();
            let line_text = snapshot.line_text(0);
            let font = editor.text_font.clone().expect("Body font");
            let spans: Vec<lang::HighlightSpan> = editor
                .highlighter
                .as_ref()
                .map(|highlighter| highlighter.spans(&snapshot.text(), 0..line_text.len()))
                .unwrap_or_default();
            let shaped = shape_body_line(
                &line_text,
                0,
                &spans,
                None,
                editor.theme.fg0,
                &editor.theme.syntax,
                &font,
                editor.font_size,
                window,
            );
            let caret_x = f32::from(shaped.x_for_index(line_text.len()));
            let viewport = f32::from(editor.content_width);
            let left = f32::from(editor.scroll_left);
            assert!(
                caret_x - left <= viewport,
                "\u{30ad}\u{30e3}\u{30ec}\u{30c3}\u{30c8}\u{306f}\u{8868}\u{793a}\u{57df}\u{306e}\u{53f3}\u{7aef}\u{306e}\u{4e2d}: caret_x={caret_x} left={left} viewport={viewport}"
            );
        });
    }

    /// Line width cache: When the line becomes longer due to editing, the maximum width increases, and when wrapping is done, it is updated incrementally.
    /// (Single edit remeasures only that line).
    #[gpui::test]
    fn line_widths_follow_edits(cx: &mut gpui::TestAppContext) {
        let (editor, cx) = cx.add_window_view(|_, cx| {
            EditorView::new(
                Buffer::from_str("short\nshort\n"),
                Theme::dark(),
                gpui::red(),
                cx,
            )
        });
        cx.simulate_resize(gpui::size(px(800.), px(600.)));
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let narrow = editor.update_in(cx, |editor, _, _| {
            // "short\nshort\n" = 2 lines of text + 1 blank line at the end.
            assert_eq!(editor.line_widths.len(), 3);
            editor.max_line_width
        });
        assert!(narrow < px(700.), "Short lines fit in the viewport");
        // Make the second line longer at once (single edit).
        editor.update_in(cx, |editor, _, cx| {
            editor.buffer.set_selections(vec![Selection::cursor(6)]); // start of second line
            editor.buffer.insert(&"0123456789".repeat(40));
            cx.notify();
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        editor.update_in(cx, |editor, _, _| {
            assert_eq!(editor.line_widths.len(), 3, "Same number of lines");
            assert!(
                editor.max_line_width > narrow,
                "\u{9577}\u{304f}\u{3057}\u{305f}\u{884c}\u{3076}\u{3093}\u{3060}\u{3051}\u{6700}\u{5927}\u{3082}\u{5897}\u{3048}\u{308b}"
            );
            assert!(editor.max_scroll_left() > px(0.), "Can scroll horizontally");
        });
    }
}
