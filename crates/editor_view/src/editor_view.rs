//! editor_view — Edit view that draws [`editor_core::Buffer`] with GPUI.
//!
//! Assembled from mycoder's Buffer and requirements using public GPUI API and `gpui/examples/input.rs` as an example of usage.
//! Multi-line version: line virtualization, line number gutter, caret, vertical scrolling, keyboard/mouse, IME.
//! Color is from theme_core, string is via i18n (`t!`) (strictly adheres to the UI-SPEC permission list).
// Clippy baseline: single_range_in_vec_init: the edit APIs take a slice of ranges, so one-element slices are the intended shape.
#![allow(clippy::single_range_in_vec_init)]

use editor_core::{Buffer, BufferSnapshot, LineUtility, Point as BufferPoint, Selection};
use gpui::{
    actions, div, fill, hsla, point, prelude::*, px, relative, size, App, Bounds, ContentMask,
    Context, CursorStyle, DispatchPhase, Element, ElementId, ElementInputHandler, Entity,
    EntityInputHandler, EventEmitter, FocusHandle, Focusable, GlobalElementId, InspectorElementId,
    IntoElement, KeyBinding, LayoutId, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent,
    PaintQuad, Pixels, Point, ScrollEvent, ShapedLine, SharedString, Style, TextAlign, TextRun,
    UTF16Selection, UnderlineStyle, UniformListScrollHandle, Window,
};
use std::ops::Range;
use std::rc::Rc;
use std::time::Duration;
use theme_core::{SyntaxColors, Theme};

/// Formatted preview of .md (Block → GPUI drawing on rendered side). source ⇄ rendered is ⌘⇧V.
mod markdown_preview;
mod table_preview;

mod brackets;
mod columns;
mod cursor;
mod document;
mod edit;
mod element;
mod fold;
mod input;
mod mouse;
mod preview;
mod render;
mod scroll;
mod shaping;
mod snippets;
mod wrap;

#[cfg(test)]
mod tests;

use shaping::VisibleHighlights;
use wrap::WrapMap;

pub use input::bind_default_keys;
pub use shaping::syntax_color;

const FONT_SIZE: f32 = 13.0; // code 13px (default. Overwritten with font_size in settings/M10-13)
const LINE_HEIGHT: f32 = 23.0; // compact line height 23 (stretches or shrinks proportionally to font_size)
const GUTTER_PADDING: f32 = 10.0; // left and right margins of line number
/// Right margin subtracted from composer's wrapping width (2px caret at the end of the line cannot be cut off).
const COMPOSER_WRAP_MARGIN: f32 = 2.0;
const GUTTER_MIN_WIDTH: f32 = 46.0; // UI-SPEC §1.4 Line number gutter 46
/// Width (px) reserved at the right edge of the gutter for the fold marker.
const FOLD_MARKER_WIDTH: f32 = 14.0;
/// Extra margin for maximum horizontal scrolling (px): 2px caret at end of line + Bold/Italic run
/// Advance Absorption of the difference (line width is measured in one run of a single color, so it may be a few pixels different from the drawing).
const H_SCROLL_SLACK: f32 = 16.0;
/// Margin (px) to leave on both ends of horizontal caret visualization.
const CARET_REVEAL_MARGIN: f32 = 32.0;
/// Default tab width (space equivalent) until settings `tab_size` is wired (M10-13).
const DEFAULT_TAB_SIZE: usize = 4;
/// Drag selection granularity from the click point (single = character / double = word / triple or more = line. macOS convention).
/// Determined by mouse down, and expand mouse move with the same granularity (be sure to include the starting word/line).
#[derive(Clone)]
enum DragSelectMode {
    Char,
    Word {
        origin: Range<usize>,
    },
    Line {
        origin_row: usize,
    },
    /// Alt is down but the pointer has not moved yet: a plain click becomes an extra caret,
    /// dragging becomes a rectangular selection (decided on the first move or mouse up).
    ColumnPending {
        offset: usize,
    },
    /// Alt+drag in progress: `anchor` is the fixed corner of the box.
    Column {
        anchor: columns::ColumnPoint,
    },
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
        // ── rectangular (column) selection ──
        SelectColumnUp,
        SelectColumnDown,
        SelectColumnLeft,
        SelectColumnRight,
        // ── matching bracket (⌃⇧\) ──
        MatchBracket,
        // ── soft wrap (M10-12, ⌥Z) ──
        ToggleSoftWrap,
        // ── code folding (P6 E1) ──
        Fold,
        Unfold,
        ToggleFold,
        UnfoldAll,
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
/// Parent decides — editor doesn't know about opening URLs or files (dependency).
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
    /// Code folding state of **this view**. Per view and not persisted: it is dropped with the tab
    /// (the file itself is unchanged by folding). Ranges are recomputed when the buffer changes;
    /// collapsed folds stay until the user unfolds them or the tab closes.
    folds: editor_core::fold::FoldState,
    /// Buffer version [`Self::folds`]' ranges were computed for.
    fold_ranges_version: u64,
    /// Live snippet expansion (Tab-expanded template with navigable placeholders).
    /// Per view; dropped on Escape, undo/redo or a buffer replacement.
    snippets: Option<editor_core::snippet::SnippetSession>,
    /// Rectangular (column) selection in progress (corner points; see `columns`). `None` = the
    /// ordinary selections are authoritative and the box is off.
    column_selection: Option<columns::ColumnSelection>,
    /// Cached matching-bracket lookup (see `brackets::BracketCache`).
    bracket_cache: brackets::BracketCache,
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
            folds: editor_core::fold::FoldState::new(),
            fold_ranges_version: u64::MAX,
            snippets: None,
            column_selection: None,
            bracket_cache: None,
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
                .timer(Duration::from_millis(530))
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

    /// Replace all match highlighting in ⌘F (called by workspace search bar) or the ⌘. Regex
    /// tool. Clear with an empty Vec. Do nothing if the content is the same (to avoid
    /// unnecessary redrawing due to observe reentrant).
    pub fn set_search_ranges(&mut self, ranges: Vec<Range<usize>>, cx: &mut Context<Self>) {
        if self.search_ranges == ranges {
            return;
        }
        self.search_ranges = ranges;
        cx.notify();
    }

    /// The currently highlighted match ranges (see [`Self::set_search_ranges`]).
    pub fn search_ranges(&self) -> &[Range<usize>] {
        &self.search_ranges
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
}
