use super::*;

impl AgentPanel {
    /// Draw body text as **selectable** (M13, building block of transcript drag selection).
    /// On top of `base_highlights` (markdown decorations, etc.), overlay a background (thread color) on just the selection
    /// via `combine_highlights` (overlaps are collapsed into non-overlapping runs by an endpoint sweep, so nested emphasis is safe).
    /// Register the layout in the registry for mouse hit testing. Region identity is not registration order but
    /// [`RegionId`] (entry index + block sequence number = screen order).
    pub(crate) fn push_selectable(
        &self,
        text: SharedString,
        base_highlights: Vec<(Range<usize>, HighlightStyle)>,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        self.push_selectable_with_links(text, base_highlights, Rc::new(Vec::new()), cx)
    }

    /// Selectable text with links. Byte ranges in `links` are relative to `text` (for click hit testing).
    pub(crate) fn push_selectable_with_links(
        &self,
        text: SharedString,
        base_highlights: Vec<(Range<usize>, HighlightStyle)>,
        links: Rc<Vec<TranscriptLink>>,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let id = self.transcript_region_cursor.get();
        self.transcript_region_cursor.set(RegionId {
            item: id.item,
            sub: id.sub + 1,
        });
        // Add search highlights here (all transcript text passes through this one place). Mix them in before
        // computing the cache key, so a changed search term rebuilds the cached text.
        let mut base_highlights = base_highlights;
        base_highlights.extend(self.transcript_search_highlights(id.item, text.as_ref()));
        let occurrence = {
            let mut cache = self.styled_text_cache.borrow_mut();
            let next = cache.occurrences.entry(id).or_default();
            let occurrence = *next;
            *next += 1;
            occurrence
        };
        let selection = self.region_selection(id, text.len()).map(|range| {
            (
                range,
                HighlightStyle {
                    background_color: Some(self.active_color().alpha(0.30)),
                    ..Default::default()
                },
            )
        });
        let mut style_hasher = DefaultHasher::new();
        base_highlights.hash(&mut style_hasher);
        let key = StyledTextCacheKey {
            content: content_cache_key(text.as_ref()),
            styles_hash: style_hasher.finish(),
            styles_len: base_highlights.len(),
            region: id,
            occurrence,
        };
        let cached = {
            let cache = self.styled_text_cache.borrow();
            if let Some((cached_text, cached_highlights, styled)) = cache.items.get(&key) {
                if cached_text == &text && cached_highlights == &base_highlights {
                    Some(styled.clone())
                } else {
                    None
                }
            } else {
                None
            }
        };
        let styled = cached.unwrap_or_else(|| {
            let styled_text = text.clone();
            let styled_highlights = base_highlights.clone();
            let styled = cx.new(move |_cx| CachedStyledTextView {
                text: styled_text,
                base_highlights: styled_highlights,
                selection: None,
                layout: TextLayout::default(),
            });
            if text.len() > TRANSCRIPT_CACHE_SOURCE_BYTES {
                return styled;
            }
            let mut cache = self.styled_text_cache.borrow_mut();
            while cache.order.len() >= StyledTextEntityCache::CAPACITY
                || cache.order.iter().map(|key| key.content.len).sum::<usize>() + text.len()
                    > TRANSCRIPT_CACHE_SOURCE_BYTES
            {
                if let Some(expired) = cache.order.pop_front() {
                    cache.items.remove(&expired);
                }
            }
            cache.order.push_back(key);
            cache
                .items
                .insert(key, (text.clone(), base_highlights, styled.clone()));
            styled
        });
        styled.update(cx, |styled, cx| {
            styled.set_selection(selection, cx);
        });
        let bounds = Rc::new(Cell::new(None));
        self.transcript_regions.borrow_mut().push(SelectableRegion {
            id,
            text,
            styled: styled.clone(),
            bounds: bounds.clone(),
            links,
        });
        RecordedBounds {
            child: styled.into_any_element(),
            bounds,
        }
        .into_any_element()
    }

    /// Selectable text without decoration (for plain entries).
    pub(crate) fn selectable_text(
        &self,
        text: SharedString,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        self.push_selectable(text, Vec::new(), cx)
    }

    /// Limit on remembered resolution results (beyond it, discard and re-resolve).
    const LINK_RESOLUTION_CAPACITY: usize = 4096;

    /// Plain text with link detection (for one-line text that does not go through markdown, such as tool argument lines).
    pub(crate) fn linked_text(
        &self,
        text: SharedString,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let links = self.transcript_links(text.as_ref(), &[]);
        let highlights = self.link_highlights(&links);
        self.push_selectable_with_links(text, highlights, links, cx)
    }

    /// Pick and resolve links from one block of body text (results cached by body hash).
    ///
    /// Order matters: take **markdown links (`[text](dest)`) first**. In measurements (2026-09-16),
    /// this was the dominant form of agent citation, and only the display text appears in the body, so plain token scanning
    /// alone loses the destination. Add only plain tokens that do not overlap markdown links.
    pub(crate) fn transcript_links(
        &self,
        text: &str,
        spans: &[markdown::Span],
    ) -> Rc<Vec<TranscriptLink>> {
        if text.is_empty() {
            return Rc::new(Vec::new());
        }
        let key = content_cache_key(text);
        if let Some((cached_text, links)) = self.link_cache.borrow().items.get(&key) {
            if cached_text.as_ref() == text {
                return links.clone();
            }
        }
        let mut links: Vec<TranscriptLink> = Vec::new();
        for span in spans {
            let markdown::SpanKind::Link { destination } = &span.kind else {
                continue;
            };
            let Some(target) = ui::links::parse_target(destination) else {
                continue;
            };
            if let Some(destination) = self.resolve_link_target(&target) {
                links.push(TranscriptLink {
                    range: span.range.clone(),
                    destination,
                });
            }
        }
        for found in ui::links::find_links(text) {
            let overlaps = links.iter().any(|link| {
                link.range.start < found.range.end && found.range.start < link.range.end
            });
            if overlaps {
                continue;
            }
            if let Some(destination) = self.resolve_link_target(&found.target) {
                links.push(TranscriptLink {
                    range: found.range,
                    destination,
                });
            }
        }
        links.sort_by_key(|link| link.range.start);
        let links = Rc::new(links);
        if text.len() > TRANSCRIPT_CACHE_SOURCE_BYTES {
            return links;
        }
        let mut cache = self.link_cache.borrow_mut();
        while cache.order.len() >= TranscriptLinkCache::CAPACITY
            || cache.order.iter().map(|key| key.len).sum::<usize>() + text.len()
                > TRANSCRIPT_CACHE_SOURCE_BYTES
        {
            if let Some(expired) = cache.order.pop_front() {
                cache.items.remove(&expired);
            }
        }
        cache.order.push_back(key);
        cache
            .items
            .insert(key, (SharedString::from(text.to_owned()), links.clone()));
        links
    }

    /// Convert a detection into an "openable destination". If unresolved, `None` = not linkified.
    pub(crate) fn resolve_link_target(
        &self,
        target: &ui::links::LinkTarget,
    ) -> Option<LinkDestination> {
        match target {
            ui::links::LinkTarget::Url(url) => Some(LinkDestination::Url(url.clone().into())),
            ui::links::LinkTarget::Path { path, line, column } => Some(LinkDestination::File {
                path: self.resolve_link_path(path)?,
                line: *line,
                column: *column,
            }),
        }
    }

    /// Token → real file (with memo). Cleared via [`Self::forget_link_resolutions`] when the destination changes.
    pub(crate) fn resolve_link_path(&self, token: &str) -> Option<PathBuf> {
        if let Some(cached) = self.link_resolutions.borrow().get(token) {
            return cached.clone();
        }
        let resolved = self.resolve_link_path_uncached(token);
        let mut resolutions = self.link_resolutions.borrow_mut();
        // Typewriter display grows the body one character at a time, so records of unresolved fragments (`crates/agent_pa`)
        // accumulate. Idle memory is also budgeted (CLAUDE.md), so cap it.
        if resolutions.len() >= Self::LINK_RESOLUTION_CAPACITY {
            resolutions.clear();
        }
        resolutions.insert(token.to_string(), resolved.clone());
        resolved
    }

    /// Resolution rules (in order):
    /// 1. Matches **uniquely** in the project index (`context_files`, the same list as @mention)
    ///    — a bare `agent_panel.rs` works here. Do not linkify names with multiple matches like `lib.rs`
    /// 2. Absolute path / `~` — verify existence (files in other projects can be opened here too)
    /// 3. Exists relative to the root — rescues files absent from the index (gitignored or generated)
    pub(crate) fn resolve_link_path_uncached(&self, token: &str) -> Option<PathBuf> {
        let root = self.dest_cwd.as_ref()?;
        let candidate = Path::new(token);
        if candidate.is_absolute() {
            return candidate.is_file().then(|| candidate.to_path_buf());
        }
        if let Some(rest) = token.strip_prefix("~/") {
            let expanded = paths::home_dir()?.join(rest);
            return expanded.is_file().then_some(expanded);
        }
        let suffix = format!("/{token}");
        let mut hit: Option<&SharedString> = None;
        for entry in &self.context_files {
            if entry.as_ref() == token {
                hit = Some(entry);
                break;
            }
            if entry.ends_with(suffix.as_str()) {
                if hit.is_some() {
                    return None; // ambiguous (e.g. four `lib.rs` files) = cannot decide, so do not open
                }
                hit = Some(entry);
            }
        }
        if let Some(hit) = hit {
            return Some(root.join(hit.as_ref()));
        }
        let relative = root.join(token);
        relative.is_file().then_some(relative)
    }

    /// Destination project changed / index arrived = discard resolutions (re-resolve against the new root).
    pub(crate) fn forget_link_resolutions(&self) {
        self.link_resolutions.borrow_mut().clear();
        let mut cache = self.link_cache.borrow_mut();
        cache.items.clear();
        cache.order.clear();
    }

    /// Link appearance. **Do not add colors** — same syn-fn as markdown links plus a 1px underline (UI-SPEC §1.3).
    pub(crate) fn link_highlights(
        &self,
        links: &[TranscriptLink],
    ) -> Vec<(Range<usize>, HighlightStyle)> {
        let color = self.theme.syntax.function;
        links
            .iter()
            .map(|link| {
                (
                    link.range.clone(),
                    HighlightStyle {
                        color: Some(color),
                        underline: Some(gpui::UnderlineStyle {
                            thickness: px(1.),
                            color: Some(color),
                            wavy: false,
                        }),
                        ..Default::default()
                    },
                )
            })
            .collect()
    }

    /// Link directly under a coordinate. Do not pick one when `index_for_position` returns `Err` (outside the text),
    /// i.e. clicking the trailing whitespace of a line does not trigger the last link.
    pub(crate) fn link_at(
        &self,
        position: gpui::Point<gpui::Pixels>,
        cx: &App,
    ) -> Option<(RegionId, Range<usize>, LinkDestination)> {
        // No need to sort by screen order (we only check containment in the rectangle; measure-only duplicates
        // have no bounds and drop out naturally). This runs on every hover, so keep it a simple linear scan.
        let regions = self.transcript_regions.borrow();
        for region in regions.iter() {
            if region.links.is_empty() {
                continue;
            }
            let Some(bounds) = region.bounds.get() else {
                continue;
            };
            if !bounds.contains(&position) {
                continue;
            }
            let layout = &region.styled.read(cx).layout;
            let Ok(offset) = layout.index_for_position(position) else {
                return None;
            };
            return region
                .links
                .iter()
                .find(|link| link.range.contains(&offset))
                .map(|link| (region.id, link.range.clone(), link.destination.clone()));
        }
        None
    }

    /// Open a link. Files are delegated to workspace, which owns tab/jump/default-app decisions.
    pub(crate) fn activate_link(&mut self, destination: LinkDestination, cx: &mut Context<Self>) {
        match destination {
            LinkDestination::Url(url) => cx.emit(PanelEvent::OpenUrlRequest { url }),
            LinkDestination::File { path, line, column } => {
                cx.emit(PanelEvent::OpenPathRequest { path, line, column })
            }
        }
    }

    /// Selection byte range overlapping a region (None if none. Offsets come from hit testing, so they are char-boundary-safe).
    pub(crate) fn region_selection(&self, region: RegionId, len: usize) -> Option<Range<usize>> {
        let (start, end) = self.transcript_selection.as_ref()?.normalized();
        if region < start.region || region > end.region {
            return None;
        };
        let from = if region == start.region {
            start.offset.min(len)
        } else {
            0
        };
        let to = if region == end.region {
            end.offset.min(len)
        } else {
            len
        };
        (from < to).then_some(from..to)
    }

    /// Mouse position → selection point on the transcript. Gaps between regions round to the previous region's end.
    /// Scan in **screen order** (id order) and look only at painted regions: a region `list` drew only to measure height
    /// is nowhere on screen and has no position (stepping on it would crash).
    pub(crate) fn transcript_point_at(
        &self,
        position: gpui::Point<gpui::Pixels>,
        cx: &App,
    ) -> Option<TranscriptPoint> {
        let regions = self.transcript_regions.borrow();
        let mut previous_end: Option<TranscriptPoint> = None;
        for index in ordered_region_indices(&regions) {
            let region = &regions[index];
            let Some(bounds) = region.bounds.get() else {
                continue; // measure-only region = not on screen
            };
            if position.y < bounds.top() {
                // Above this region = the previous region's end (or the start if above the topmost).
                return Some(previous_end.unwrap_or(TranscriptPoint {
                    region: region.id,
                    offset: 0,
                }));
            }
            if position.y <= bounds.bottom() {
                // A region with bounds has been painted, so its TextLayout has been prepainted too.
                let layout = &region.styled.read(cx).layout;
                let offset = match layout.index_for_position(position) {
                    Ok(index) | Err(index) => index.min(region.text.len()),
                };
                return Some(TranscriptPoint {
                    region: region.id,
                    offset,
                });
            }
            previous_end = Some(TranscriptPoint {
                region: region.id,
                offset: region.text.len(),
            });
        }
        previous_end
    }

    /// Join and return the selected text (entries separated by a blank line). Returns None for an empty selection.
    pub(crate) fn transcript_selected_text(&self) -> Option<String> {
        let (start, end) = self.transcript_selection.as_ref()?.normalized();
        if start == end {
            return None;
        }
        let regions = self.transcript_regions.borrow();
        let mut parts = Vec::new();
        for index in ordered_region_indices(&regions) {
            let region = &regions[index];
            if region.id < start.region || region.id > end.region {
                continue;
            }
            let text = region.text.as_ref();
            let from = if region.id == start.region {
                start.offset.min(text.len())
            } else {
                0
            };
            let to = if region.id == end.region {
                end.offset.min(text.len())
            } else {
                text.len()
            };
            if from < to {
                parts.push(text[from..to].to_string());
            }
        }
        if parts.is_empty() {
            None
        } else {
            Some(parts.join("\n\n"))
        }
    }

    /// Range of the "word" containing `point` (within the same region). For double-click selection.
    pub(crate) fn transcript_word_span(
        &self,
        point: TranscriptPoint,
    ) -> (TranscriptPoint, TranscriptPoint) {
        let regions = self.transcript_regions.borrow();
        let Some(region) = regions.iter().find(|region| region.id == point.region) else {
            return (point, point);
        };
        let (start, end) = word_range_in(region.text.as_ref(), point.offset);
        (
            TranscriptPoint {
                region: point.region,
                offset: start,
            },
            TranscriptPoint {
                region: point.region,
                offset: end,
            },
        )
    }

    /// Range of the whole region (i.e. that markdown block/paragraph). For triple-click selection.
    pub(crate) fn transcript_region_span(
        &self,
        region: RegionId,
    ) -> (TranscriptPoint, TranscriptPoint) {
        let regions = self.transcript_regions.borrow();
        let length = regions
            .iter()
            .find(|candidate| candidate.id == region)
            .map(|region| region.text.len())
            .unwrap_or(0);
        (
            TranscriptPoint { region, offset: 0 },
            TranscriptPoint {
                region,
                offset: length,
            },
        )
    }

    pub(crate) fn on_transcript_mouse_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Focus the output area itself. Previously the root after bubbling focused the composer,
        // making ⌘C success depend on the composer's selection state.
        self.transcript_focus.focus(window, cx);
        // Remember that the press was on a link (open on mouse-up; keep the usual drag-selection origin).
        self.pressed_link = self
            .link_at(event.position, cx)
            .filter(|_| event.click_count == 1)
            .map(|(region, range, _)| (region, range));
        let point = self.transcript_point_at(event.position, cx);
        // Double-click selects a word / triple-click selects the block (paragraph), as in editors and browsers (2026-08-18).
        // A single click places the caret as before and starts a drag selection (`selecting = true`).
        // Word/block selection uses `selecting = false` (a confirmed selection, not extended by dragging).
        let selection = point.map(|point| match event.click_count {
            2 => {
                let (start, end) = self.transcript_word_span(point);
                TranscriptSelection {
                    start,
                    end,
                    selecting: false,
                }
            }
            count if count >= 3 => {
                let (start, end) = self.transcript_region_span(point.region);
                TranscriptSelection {
                    start,
                    end,
                    selecting: false,
                }
            }
            _ => TranscriptSelection {
                start: point,
                end: point,
                selecting: true,
            },
        });
        self.transcript_selection = selection;
        // Do not bubble to the root's "focus composer on any click".
        cx.stop_propagation();
        cx.notify();
    }

    pub(crate) fn on_transcript_mouse_move(
        &mut self,
        event: &MouseMoveEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Whether over a link (only for the cursor shape). Notify only on change.
        let hovered = self
            .link_at(event.position, cx)
            .map(|(region, range, _)| (region, range));
        if self.hovered_link != hovered {
            self.hovered_link = hovered;
            cx.notify();
        }
        if !self
            .transcript_selection
            .as_ref()
            .is_some_and(|selection| selection.selecting)
        {
            return;
        }
        self.transcript_drag_position = Some(event.position);
        let point = self.transcript_point_at(event.position, cx);
        if let (Some(selection), Some(point)) = (self.transcript_selection.as_mut(), point) {
            if selection.end != point {
                selection.end = point;
                cx.notify();
            }
        }
        // When dragged outside the view, keep scrolling while held (down = toward the tail, up = toward the head).
        if self.transcript_drag_overshoot(event.position) != gpui::px(0.) {
            self.start_transcript_autoscroll(cx);
        }
    }

    pub(crate) fn on_transcript_mouse_up(
        &mut self,
        event: &MouseUpEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.transcript_drag_position = None;
        let clicked_without_dragging = self
            .transcript_selection
            .as_ref()
            .is_none_or(|selection| selection.start == selection.end);
        if let Some(selection) = self.transcript_selection.as_mut() {
            selection.selecting = false;
            if selection.start == selection.end {
                self.transcript_selection = None; // a plain click = no selection
            }
            cx.notify();
        }
        // Open only when released over the same link that was pressed (do not open on a range-selection drag).
        if let Some((region, range)) = self.pressed_link.take() {
            if clicked_without_dragging {
                let released = self.link_at(event.position, cx);
                if let Some((hit_region, hit_range, destination)) = released {
                    if hit_region == region && hit_range == range {
                        self.activate_link(destination, cx);
                    }
                }
            }
        }
    }

    /// How far the pointer is outside the transcript viewport vertically. 0 when inside (including undrawn areas).
    pub(crate) fn transcript_drag_overshoot(
        &self,
        position: gpui::Point<gpui::Pixels>,
    ) -> gpui::Pixels {
        let viewport = self.transcript_list.viewport_bounds();
        if viewport.size.height <= gpui::px(0.) {
            return gpui::px(0.);
        }
        if position.y < viewport.top() {
            position.y - viewport.top()
        } else if position.y > viewport.bottom() {
            position.y - viewport.bottom()
        } else {
            gpui::px(0.)
        }
    }

    /// Start the drag auto-scroll tick loop (no-op if already running).
    pub(crate) fn start_transcript_autoscroll(&mut self, cx: &mut Context<Self>) {
        if self.transcript_autoscroll_running {
            return;
        }
        self.transcript_autoscroll_running = true;
        cx.spawn(async move |panel, cx| loop {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(33))
                .await;
            let keep_going = panel
                .update(cx, |panel, cx| panel.transcript_autoscroll_tick(cx))
                .unwrap_or(false);
            if !keep_going {
                break;
            }
        })
        .detach();
    }

    /// One auto-scroll tick: scroll the list in proportion to the overflow and move the selection end with it.
    /// The region layer is the previous frame's visible area, so selecting to the edge extends further on the next tick.
    /// Returns true to continue (stops naturally when selection ends or the pointer re-enters the view).
    pub(crate) fn transcript_autoscroll_tick(&mut self, cx: &mut Context<Self>) -> bool {
        let selecting = self
            .transcript_selection
            .as_ref()
            .is_some_and(|selection| selection.selecting);
        let overshoot = match self.transcript_drag_position {
            Some(position) if selecting => self.transcript_drag_overshoot(position),
            _ => gpui::px(0.),
        };
        if overshoot == gpui::px(0.) {
            self.transcript_autoscroll_running = false;
            return false;
        }
        // Faster the farther you drag (up to 48px per tick).
        let step = f32::from(overshoot).clamp(-96.0, 96.0) * 0.5;
        self.transcript_list.scroll_by(gpui::px(step));
        if let Some(position) = self.transcript_drag_position {
            let point = self.transcript_point_at(position, cx);
            if let (Some(selection), Some(point)) = (self.transcript_selection.as_mut(), point) {
                selection.end = point;
            }
        }
        cx.notify();
        true
    }

    /// Transcript selection ⌘C (M13). ⌘C resolves to `editor_view::Copy` in the keymap and reaches the
    /// focused composer **first** (GPUI dispatches actions leaf→root, and actions precede key_down).
    /// The composer yields via `cx.propagate()` when its selection is empty, so with a transcript selection this root handler receives it and
    /// copies it. Without a selection, propagate further up (do not disturb other Copy consumers).
    pub(crate) fn on_copy_selection(
        &mut self,
        _: &editor_view::Copy,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(text) = self.transcript_selected_text() {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
        } else {
            cx.propagate();
        }
    }

    /// ⌘A when the transcript has focus. If the composer has focus, EditorView consumes it first,
    /// so normal select-all in the input field is preserved.
    pub(crate) fn on_select_all_transcript(
        &mut self,
        _: &editor_view::SelectAll,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let regions = self.transcript_regions.borrow();
        let ordered = ordered_region_indices(&regions);
        let (Some(&first), Some(&last)) = (ordered.first(), ordered.last()) else {
            cx.propagate();
            return;
        };
        self.transcript_selection = Some(TranscriptSelection {
            start: TranscriptPoint {
                region: regions[first].id,
                offset: 0,
            },
            end: TranscriptPoint {
                region: regions[last].id,
                offset: regions[last].text.len(),
            },
            selecting: false,
        });
        drop(regions);
        cx.notify();
    }

    /// Panel-wide keys: Esc clears transcript selection / interrupts if running (⌘C is handled by `on_copy_selection`).
    pub(crate) fn on_panel_key_down(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let keystroke = &event.keystroke;
        if keystroke.key == "escape" {
            // If a thread menu is open, close it first (do not stop the turn).
            if self.close_thread_menu(cx) || self.close_link_menu(cx) {
                cx.stop_propagation();
                return;
            }
            // Workbench: next close the all-threads drawer if open (collapse the topmost overlay first).
            if self.drawer_open {
                self.drawer_open = false;
                cx.notify();
                cx.stop_propagation();
                return;
            }
            // If the search bar is open, close it first (collapse what is obstructing reading first).
            if self.transcript_search_open() {
                self.close_transcript_search(window, cx);
                return;
            }
            // Clear the selection first (Esc while reading the transcript must not stop the turn).
            if self.transcript_selection.take().is_some() {
                cx.notify();
                return;
            }
            // If a `!` command is running, stop it first (things the human started take priority).
            // The agent's turn stops on a second Esc).
            if self.stop_shell_runs(self.active, cx) {
                cx.stop_propagation();
                return;
            }
            // If running, Esc = interrupt (same feel as Claude Code / Zed).
            if self
                .threads
                .get(self.active)
                .is_some_and(|thread| thread.running)
            {
                self.cancel_turn(self.active, cx);
                cx.stop_propagation();
            }
        }
    }
}
