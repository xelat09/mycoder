use super::*;
use crate::shaping::{shape_body_line, shape_with_font};

impl EditorView {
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

    // ── Scroll ──

    pub(crate) fn on_scroll_wheel(
        &mut self,
        event: &ScrollEvent,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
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

    pub(crate) fn max_scroll_top(&self) -> Pixels {
        let snapshot = self.buffer.snapshot();
        let total = self.line_height() * self.total_display_rows(&snapshot) as f32;
        (total - self.viewport_height).max(px(0.))
    }

    /// Maximum amount (px) that can be scrolled horizontally. Always 0 for wrap on/plain (composer).
    pub(crate) fn max_scroll_left(&self) -> Pixels {
        self.max_scroll_left_with(self.content_width)
    }

    pub(crate) fn max_scroll_left_with(&self, content_width: Pixels) -> Pixels {
        if self.plain || self.soft_wrap {
            return px(0.);
        }
        (self.max_line_width + px(H_SCROLL_SLACK) - content_width).max(px(0.))
    }

    /// One page of the keyboard (90% of the viewport, slightly overlapping the front and back). Same step length as ui::scroll.
    pub(crate) fn page_step(&self) -> f32 {
        (f32::from(self.viewport_height) * (1.0 - ui::PAGE_OVERLAP)).max(1.0)
    }

    /// Change the scroll position with a clamp, remove hover and redraw only when it moves.
    /// The caret does not move (only the display area moves).
    pub(crate) fn set_scroll_top(&mut self, value: Pixels, cx: &mut Context<Self>) {
        let next = value.max(px(0.)).min(self.max_scroll_top());
        if (f32::from(next - self.scroll_top)).abs() < 0.5 {
            return;
        }
        self.scroll_top = next;
        self.cancel_hover(cx);
        cx.notify();
    }

    pub(crate) fn set_scroll_left(&mut self, value: Pixels, cx: &mut Context<Self>) {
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

    pub(crate) fn scroll_page_up(
        &mut self,
        _: &ui::ScrollPageUp,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.set_scroll_top(self.scroll_top - px(self.page_step()), cx);
    }

    pub(crate) fn scroll_page_down(
        &mut self,
        _: &ui::ScrollPageDown,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.set_scroll_top(self.scroll_top + px(self.page_step()), cx);
    }

    pub(crate) fn scroll_line_up(
        &mut self,
        _: &ui::ScrollLineUp,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.set_scroll_top(self.scroll_top - self.line_height(), cx);
    }

    pub(crate) fn scroll_line_down(
        &mut self,
        _: &ui::ScrollLineDown,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.set_scroll_top(self.scroll_top + self.line_height(), cx);
    }

    pub(crate) fn scroll_to_top(
        &mut self,
        _: &ui::ScrollToTop,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.set_scroll_top(px(0.), cx);
    }

    pub(crate) fn scroll_to_bottom(
        &mut self,
        _: &ui::ScrollToBottom,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.set_scroll_top(self.max_scroll_top(), cx);
    }

    /// Remeasure the drawing width of all lines of wrap off (materials for maximum horizontal scrolling and horizontal bar dimensions).
    /// A single edit that is one version advanced is only for that line area, other than that (multiple edits, undo/redo/reload, first time)
    /// Remeasure everything (same moderation as full text reparse of highlights. shape is GPUI line layout
    /// It's cached, so even if it's a full text, it's lighter from the second time onwards).
    pub(crate) fn update_line_widths(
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
            && previous_version.is_some_and(|version| version.wrapping_add(1) == snapshot.version())
        {
            let edits = self.buffer.last_change().unwrap();
            let (start, old, new) = (&edits[0].0, edits[0].1.as_str(), edits[0].2.as_str());
            let row = snapshot.byte_to_point(*start).row;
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
    pub(crate) fn reveal_offset_horizontally(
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
        let row = point.row;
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

    pub(crate) fn scroll_caret_into_view(&mut self) {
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
}
