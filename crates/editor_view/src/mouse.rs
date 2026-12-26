use super::*;
use crate::shaping::shape_body_line;

/// Hover dwell determination time.
pub(crate) const HOVER_DWELL_MS: u64 = 500;
/// Delete hover when moving beyond this distance (Manhattan) from the dwell position.
pub(crate) const HOVER_CANCEL_DISTANCE: f32 = 30.0;

impl EditorView {
    // ── Mouse ──

    pub(crate) fn on_mouse_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.blink_visible = true; // Materializes immediately after placing the caret by clicking
        self.cancel_hover(cx);
        let offset = self.offset_for_position(event.position, window);
        if !self.plain {
            if let Some(origin) = self.content_origin {
                let snapshot = self.buffer.snapshot();
                let relative_y = (event.position.y - origin.y + self.scroll_top).max(px(0.));
                let display_row =
                    (f32::from(relative_y) / self.line_height_value()).floor() as usize;
                let clamped_display_row =
                    display_row.min(self.wrap_map.total_display_rows().saturating_sub(1));
                let (row, _) = if self.wrap_map.key.0 == snapshot.version() {
                    self.wrap_map.display_to_logical(clamped_display_row)
                } else {
                    (display_row.min(snapshot.line_count().saturating_sub(1)), 0)
                };
                // Fold marker (right edge of the gutter): toggle the fold starting at that line.
                if event.position.x >= origin.x - px(FOLD_MARKER_WIDTH)
                    && event.position.x < origin.x
                    && self.folds.range_starting_at(row).is_some()
                {
                    self.toggle_fold_at_line(row, cx);
                    self.focus_handle.focus(window, cx);
                    return;
                }
                // Click on gutter's diff bar area (left edge ~10px) → hunk operation popover (M11-10).
                let gutter_left = origin.x - self.gutter_width;
                if event.position.x >= gutter_left && event.position.x < gutter_left + px(10.) {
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
        // ⌥Click = add caret / ⌥Drag = rectangular selection (multi-cursor, M10-10).
        // The two are indistinguishable until the pointer moves, so defer: a plain click on
        // mouse up adds the caret (`on_mouse_up`), the first drag move starts the box.
        if event.modifiers.alt {
            self.drag_select = DragSelectMode::ColumnPending { offset };
            self.is_selecting = true;
            self.marked_range = None;
            self.focus_handle.focus(window, cx);
            cx.notify();
            return;
        }
        self.clear_column_selection();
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
            // Alt: the gesture is deferred — a click adds its caret on mouse up, a drag
            // starts the box on the first move. The current selections stay until then.
            DragSelectMode::ColumnPending { .. } | DragSelectMode::Column { .. } => {}
        }
        self.marked_range = None;
        self.focus_handle.focus(window, cx);
        cx.notify();
    }

    /// `row` Line selection range (including the trailing newline; the last line extends to the end of the buffer).
    /// Used by triple-click and its drag extension.
    pub(crate) fn line_selection_range(&self, row: usize) -> Range<usize> {
        let snapshot = self.buffer.snapshot();
        let start = snapshot.point_to_byte(BufferPoint::new(row, 0));
        let end = if row + 1 < snapshot.line_count() {
            snapshot.point_to_byte(BufferPoint::new(row + 1, 0))
        } else {
            snapshot.len_bytes()
        };
        start..end
    }

    pub(crate) fn on_mouse_up(&mut self, _: &MouseUpEvent, _: &mut Window, cx: &mut Context<Self>) {
        // Alt pressed and released without dragging: the deferred gesture was a plain click.
        if let DragSelectMode::ColumnPending { offset } = self.drag_select {
            self.buffer.add_cursor_at(offset);
            self.marked_range = None;
            self.drag_select = DragSelectMode::Char;
        }
        self.is_selecting = false;
        self.drag_position = None;
        cx.notify();
    }

    /// Selection extension while dragging (up to position at current drag_select granularity).
    pub(crate) fn extend_drag_selection(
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
            // Alt+drag: the first move turns the deferred gesture into a rectangular box
            // anchored at the mouse-down point.
            DragSelectMode::ColumnPending { offset: pending } => {
                let snapshot = self.buffer.snapshot();
                let anchor = columns::column_point(&snapshot, pending);
                self.drag_select = DragSelectMode::Column { anchor };
                self.extend_column_box(anchor, offset, cx);
                return;
            }
            DragSelectMode::Column { anchor } => {
                self.extend_column_box(anchor, offset, cx);
                return;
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
    pub(crate) fn on_drag_selection_move(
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
    pub(crate) fn drag_overshoot(&self, position: Point<Pixels>) -> f32 {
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
    pub(crate) fn start_drag_autoscroll(&mut self, window: &Window, cx: &mut Context<Self>) {
        if self.drag_autoscroll_running {
            return;
        }
        self.drag_autoscroll_running = true;
        cx.spawn_in(window, async move |editor, cx| loop {
            cx.background_executor()
                .timer(Duration::from_millis(33))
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
    pub(crate) fn drag_autoscroll_tick(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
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

    pub(crate) fn on_mouse_move(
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
                .timer(Duration::from_millis(HOVER_DWELL_MS))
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
    pub(crate) fn cancel_hover(&mut self, cx: &mut Context<Self>) {
        self.hover_generation = self.hover_generation.wrapping_add(1);
        if self.last_dwell_anchor.take().is_some() {
            cx.emit(EditorHoverEvent::Cancel);
        }
    }

    pub(crate) fn offset_for_position(
        &self,
        position: Point<Pixels>,
        window: &mut Window,
    ) -> usize {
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
            .unwrap_or(line_text.as_str());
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
                recomputed_spans = self.highlight_spans(&snapshot, line_start..line_end);
                &recomputed_spans
            }
        };
        let shaped = shape_body_line(
            segment_text,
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
    pub(crate) fn font_family(&self) -> SharedString {
        if self.plain {
            self.fonts.ui.clone()
        } else {
            self.fonts.code.clone()
        }
    }
}
