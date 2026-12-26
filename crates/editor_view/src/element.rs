// Clippy baseline: the Element hot path (shaping, layout, paint); no panicking access.
#![cfg_attr(
    not(test),
    deny(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)
)]

use super::shaping::{shape_body_line, shape_plain, shape_with_font, VisibleHighlights};
use super::wrap::{
    compute_wrap_segments, compute_wrap_segments_by_width, ranges_overlapping_line, visible_rows,
    WrapMap,
};
use super::*;

// ── Custom Element (drawing body) ──

pub(crate) struct EditorElement {
    pub(crate) editor: Entity<EditorView>,
}

pub(crate) struct PositionedLine {
    line: ShapedLine,
    origin: Point<Pixels>,
}

/// Paint every shaped line, reporting a failed paint with `what`.
fn paint_lines(
    lines: &mut Vec<PositionedLine>,
    what: &str,
    line_height: Pixels,
    window: &mut Window,
    cx: &mut App,
) {
    for positioned in lines.drain(..) {
        if let Err(error) = positioned.line.paint(
            positioned.origin,
            line_height,
            TextAlign::Left,
            None,
            window,
            cx,
        ) {
            eprintln!("{what} paint failed: {error}");
        }
    }
}

pub(crate) struct EditorPrepaint {
    line_numbers: Vec<PositionedLine>,
    text_lines: Vec<PositionedLine>,
    selections: Vec<PaintQuad>,
    carets: Vec<PaintQuad>,
    current_line: Option<PaintQuad>,
    diff_marks: Vec<PaintQuad>,
    diagnostic_marks: Vec<PaintQuad>,
    search_marks: Vec<PaintQuad>,
    bracket_marks: Vec<PaintQuad>,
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
            // Fold ranges follow the buffer version; collapsed folds also feed the line map below.
            view.ensure_fold_ranges(&snapshot);
            view.clamp_selections_to_folds();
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
                        (digits * cell_width_estimate + GUTTER_PADDING * 2.0 + FOLD_MARKER_WIDTH)
                            .max(GUTTER_MIN_WIDTH);
                    (((f32::from(bounds.size.width) - gutter) / cell_width_estimate).floor()
                        as usize)
                        .max(10)
                }
            } else {
                0
            };
            let key = (snapshot.version(), columns, wrap_on);
            if view.wrap_map.key != key || view.wrap_map.fold_gen != view.folds.generation() {
                let old_rows = view.wrap_map.total_display_rows();
                view.wrap_map = if !key.2 {
                    WrapMap::build(&snapshot, key, &view.folds, |_| vec![0])
                } else if view.plain {
                    // The shape of the same row is stored in GPUI's row layout cache, so each keystroke
                    // Only the edited lines are remeasured.
                    WrapMap::build(&snapshot, key, &view.folds, |line| {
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
                    WrapMap::build(&snapshot, key, &view.folds, |line| {
                        compute_wrap_segments(line, columns)
                    })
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
        // Bracket pair around the primary caret (cached per version + caret + language).
        let bracket_marks = self.editor.update(cx, |view, _| {
            view.matched_bracket()
                .map(|matched| vec![matched.open, matched.close])
                .unwrap_or_default()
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
        let highlights = view.highlight_spans(&snapshot, highlight_range.clone());

        // Gutter width: Measure the maximum row number with shape (flat mode has no gutter).
        let gutter_width = if plain {
            px(0.)
        } else {
            let widest_number = line_count.to_string();
            let sample = shape_plain(&widest_number, theme.fg2, font_size, window);
            px(
                (f32::from(sample.width) + GUTTER_PADDING * 2.0 + FOLD_MARKER_WIDTH)
                    .max(GUTTER_MIN_WIDTH),
            )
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
        let folds = &self.editor.read(cx).folds;

        let mut line_numbers = Vec::new();
        let mut text_lines = Vec::new();
        let mut selection_quads = Vec::new();
        let mut carets = Vec::new();
        let mut current_line = None;
        let mut caret_bounds = None;
        let mut diff_marks = Vec::new();
        let mut diagnostic_marks = Vec::new();
        let mut search_marks = Vec::new();
        let mut bracket_marks_quads = Vec::new();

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
                        // Deleted lines: a small err marker on the top border of the row.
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
                let number_x = bounds.left() + gutter_width
                    - px(GUTTER_PADDING)
                    - px(FOLD_MARKER_WIDTH)
                    - number_line.width;
                line_numbers.push(PositionedLine {
                    line: number_line,
                    origin: point(number_x, y),
                });
            }

            // Fold marker in the gutter: ▾ when expanded, ▸ when collapsed (clickable, see on_mouse_down).
            if !plain && is_first_segment {
                if let Some(fold) = folds.range_starting_at(row) {
                    let folded = folds.is_folded(fold.start_line);
                    let marker = shape_plain(
                        if folded { "▸" } else { "▾" },
                        theme.fg2.alpha(0.8),
                        font_size * 0.9,
                        window,
                    );
                    let marker_x = bounds.left() + gutter_width - marker.width - px(3.);
                    line_numbers.push(PositionedLine {
                        line: marker,
                        origin: point(marker_x, y),
                    });
                }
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

            // Matching-bracket highlight (both brackets get a neutral bg3 surface). Painted
            // below search marks and selections like the other passive marks.
            for range in &bracket_marks {
                if range.end <= line_start || range.start > line_end {
                    continue;
                }
                let visible_start = (range.start.max(line_start) - line_start).min(line_text.len());
                let visible_end = (range.end.min(line_end) - line_start).min(line_text.len());
                let x_start = content_origin.x - scroll_left + shaped.x_for_index(visible_start);
                let x_end = content_origin.x - scroll_left + shaped.x_for_index(visible_end);
                if x_end > x_start {
                    bracket_marks_quads.push(fill(
                        Bounds::from_corners(point(x_start, y), point(x_end, y + line_height)),
                        theme.bg3,
                    ));
                }
            }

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

            // Collapsed fold: a compact "⋯ N lines" placeholder after the header text (last segment,
            // clipped to the content width like the blame annotation).
            if !plain && is_last_segment {
                if let Some(fold) = folds.range_starting_at(row) {
                    if folds.is_folded(fold.start_line) {
                        let label = shape_plain(
                            &format!(
                                "⋯ {}",
                                i18n::t!("agent.result_lines", "n" => fold.hidden_line_count())
                            ),
                            theme.fg2.alpha(0.6),
                            font_size * 0.9,
                            window,
                        );
                        let x = content_origin.x - scroll_left + shaped.width + px(10.);
                        if x + label.width < content_origin.x + content_width {
                            text_lines.push(PositionedLine {
                                line: label,
                                origin: point(x, y),
                            });
                        }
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
            bracket_marks: bracket_marks_quads,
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
        paint_lines(
            &mut prepaint.line_numbers,
            "gutter",
            line_height,
            window,
            cx,
        );
        // Clip the text side (things that move to the left when horizontally scrolling) using content bounds: text
        // Selection/caret/search highlight doesn't extend below the gutter or out of the right edge.
        // The diagnostic underline is a line decoration (fixed position), but in order to maintain the z-order (above the text), it is in the same line.
        let mask_bounds = prepaint.content_bounds;
        window.with_content_mask(
            Some(ContentMask {
                bounds: mask_bounds,
            }),
            |window| {
                // Matching brackets and ⌘F matches sit below the selection surface.
                for quad in prepaint.bracket_marks.drain(..) {
                    window.paint_quad(quad);
                }
                for mark in prepaint.search_marks.drain(..) {
                    window.paint_quad(mark);
                }
                for quad in prepaint.selections.drain(..) {
                    window.paint_quad(quad);
                }
                paint_lines(&mut prepaint.text_lines, "text", line_height, window, cx);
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
