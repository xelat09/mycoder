//! search — **searching within the transcript** (⌘F).
//!
//! This is separate from searching the chat list (`chat.rs`, which finds a conversation): here we search
//! **inside the currently open conversation**. A tool for finding "where was that step from earlier" in a long chat.
//!
//! Three parts:
//!
//! 1. **Match highlighting** is added in one place, [`AgentPanel::push_selectable_with_links`]. All transcript
//!    text passes through it, so body text, code, tool output, and diffs all light up the same way.
//! 2. **Navigation is by entry** (⏎ / ⇧⏎, ↑↓ buttons). It does not track which occurrence within one entry;
//!    only matches in **the current entry** are shown darker, to indicate "where you are looking".
//! 3. Matches are counted from the entry's **raw text** (rendering only walks the visible range, so counting
//!    from rendered output would drop off-screen matches).
//!
//! Case is ignored for **ASCII only**. `to_lowercase()` changes byte length for some characters, which shifts
//! the byte ranges used for highlighting (Japanese has no case, so this is sufficient in practice).

use super::*;

/// Search bar state. `None` = closed.
pub(crate) struct TranscriptSearch {
    /// Input field (a proper IME-aware `EditorView::plain`).
    pub(crate) input: Entity<EditorView>,
    /// Current search term (a copy of the input field; not re-read on every render).
    pub(crate) query: String,
    /// Indices of entries containing matches (ascending).
    pub(crate) entries: Vec<usize>,
    /// Total number of matches (occurrences, not entry count).
    pub(crate) total: usize,
    /// Current position within `entries`.
    pub(crate) current: usize,
}

impl AgentPanel {
    /// ⌘F. Open and focus the input field. If already open, reselect the field (pressing again re-runs the search).
    pub(crate) fn open_transcript_search(
        &mut self,
        _: &FindInTranscript,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.transcript_search.is_none() {
            let theme = self.theme.clone();
            let color = self.active_color();
            let input = cx.new(|cx| EditorView::plain(theme, color, true, cx));
            // Recount on every input (results change as you type).
            cx.observe(&input, |panel, _, cx| panel.refresh_transcript_search(cx))
                .detach();
            // Enter in the input field means "next match" (not send).
            cx.subscribe(&input, |panel, _, event: &ComposerEvent, cx| {
                if matches!(event, ComposerEvent::Submit) {
                    panel.step_transcript_match(1, cx);
                }
            })
            .detach();
            self.transcript_search = Some(TranscriptSearch {
                input,
                query: String::new(),
                entries: Vec::new(),
                total: 0,
                current: 0,
            });
        }
        if let Some(search) = &self.transcript_search {
            let handle = search.input.read(cx).focus_handle(cx);
            window.focus(&handle, cx);
        }
        cx.notify();
    }

    /// For development (offscreen checks): open the search bar and set a term. Also used by tests (so release tests can build it).
    #[cfg(any(test, debug_assertions))]
    pub fn debug_find_in_transcript(
        &mut self,
        query: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_transcript_search(&FindInTranscript, window, cx);
        if let Some(search) = &self.transcript_search {
            search
                .input
                .update(cx, |input, cx| input.set_plain_text(query, cx));
        }
        self.refresh_transcript_search(cx);
    }

    /// Jump to a match from the history view's full-text search (O15): open the bar with `query` and show the **last**
    /// matching entry (the DB search returns the newest match in that thread). If there is no match, just open.
    pub fn reveal_transcript_match(
        &mut self,
        query: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_transcript_search(&FindInTranscript, window, cx);
        if let Some(search) = &self.transcript_search {
            search
                .input
                .update(cx, |input, cx| input.set_plain_text(query, cx));
        }
        self.refresh_transcript_search(cx);
        let Some(search) = &mut self.transcript_search else {
            return;
        };
        let Some(last) = search.entries.len().checked_sub(1) else {
            return;
        };
        search.current = last;
        let entry = search.entries[last];
        self.transcript_list.scroll_to_reveal_item(entry);
        cx.notify();
    }

    /// Close (Esc or ✕). Closing also clears the highlights.
    pub(crate) fn close_transcript_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.transcript_search.take().is_some() {
            self.focus_composer(window, cx);
            cx.notify();
        }
    }

    pub(crate) fn transcript_search_open(&self) -> bool {
        self.transcript_search.is_some()
    }

    /// Input changed / thread changed / conversation grew → recount.
    pub(crate) fn refresh_transcript_search(&mut self, cx: &mut Context<Self>) {
        let Some(search) = &self.transcript_search else {
            return;
        };
        let query = search.input.read(cx).plain_text();
        let previous = search.entries.get(search.current).copied();
        let (entries, total) = self.count_transcript_matches(&query);
        // Even after recounting, keep "the entry currently being viewed" (do not jump back to the first on each keystroke).
        let current = previous
            .and_then(|entry| entries.iter().position(|candidate| *candidate >= entry))
            .unwrap_or(0);
        let Some(search) = &mut self.transcript_search else {
            return;
        };
        search.query = query;
        search.entries = entries;
        search.total = total;
        search.current = current.min(search.entries.len().saturating_sub(1));
        cx.notify();
    }

    fn count_transcript_matches(&self, query: &str) -> (Vec<usize>, usize) {
        let query = query.trim();
        if query.is_empty() {
            return (Vec::new(), 0);
        }
        let Some(thread) = self.threads.get(self.active) else {
            return (Vec::new(), 0);
        };
        let mut entries = Vec::new();
        let mut total = 0;
        for (index, entry) in thread.entries.iter().enumerate() {
            let count = match_ranges(&entry_plain_text(entry), query).len();
            if count > 0 {
                entries.push(index);
                total += count;
            }
        }
        (entries, total)
    }

    /// Move to the next / previous match (`delta` = +1 / -1). Wraps at the ends.
    pub(crate) fn step_transcript_match(&mut self, delta: isize, cx: &mut Context<Self>) {
        let Some(search) = &mut self.transcript_search else {
            return;
        };
        let count = search.entries.len();
        if count == 0 {
            return;
        }
        let next = (search.current as isize + delta).rem_euclid(count as isize) as usize;
        search.current = next;
        let entry = search.entries[next];
        // Sub-agent steps are folded into the parent (O17). Open the parent and move to the parent's line.
        let item = self.reveal_subagent_step(entry);
        self.transcript_list.scroll_to_reveal_item(item);
        cx.notify();
    }

    /// Entry to highlight now (the darker one). Sub-agent steps are counted at the parent line that renders them.
    fn current_search_entry(&self) -> Option<usize> {
        let search = self.transcript_search.as_ref()?;
        let entry = search.entries.get(search.current).copied()?;
        let thread = self.threads.get(self.active)?;
        Some(
            subagent_ancestry(&thread.entries, entry)
                .last()
                .copied()
                .unwrap_or(entry),
        )
    }

    /// If `entry` is a sub-agent step, open its parent (all the way up when nested) and return the index of the rendered line.
    pub(crate) fn reveal_subagent_step(&mut self, entry: usize) -> usize {
        let Some(thread) = self.threads.get(self.active) else {
            return entry;
        };
        let ancestors = subagent_ancestry(&thread.entries, entry);
        let thread_id = thread.id.clone();
        for parent in &ancestors {
            self.expanded_subagents.insert((thread_id.clone(), *parent));
        }
        ancestors.last().copied().unwrap_or(entry)
    }

    /// Search highlighting for one section of the transcript. `item` is the index of the entry being rendered.
    pub(crate) fn transcript_search_highlights(
        &self,
        item: usize,
        text: &str,
    ) -> Vec<(Range<usize>, HighlightStyle)> {
        let Some(search) = &self.transcript_search else {
            return Vec::new();
        };
        let query = search.query.trim();
        if query.is_empty() {
            return Vec::new();
        }
        // Only the current entry is dark (thread color); others get a faint background (just enough to show where they are).
        let color = if self.current_search_entry() == Some(item) {
            self.active_color().alpha(0.45)
        } else {
            self.theme.fg2.alpha(0.28)
        };
        match_ranges(text, query)
            .into_iter()
            .map(|range| {
                (
                    range,
                    HighlightStyle {
                        background_color: Some(color),
                        ..Default::default()
                    },
                )
            })
            .collect()
    }

    pub(crate) fn render_transcript_search(
        &self,
        cx: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
        let search = self.transcript_search.as_ref()?;
        let theme = self.theme.clone();
        let has_query = !search.query.trim().is_empty();
        let count: SharedString = if !has_query {
            SharedString::default()
        } else if search.total == 0 {
            i18n::t!("agent.search_none").into()
        } else {
            i18n::t!(
                "agent.search_count",
                "position" => search.current + 1,
                "entries" => search.entries.len(),
                "total" => search.total
            )
            .into()
        };
        let step_button = |id: &'static str, glyph: &'static str, tip: String, delta: isize| {
            div()
                .id(id)
                .size(px(20.))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(4.))
                .text_size(px(11.))
                .text_color(theme.fg2)
                .cursor_pointer()
                .hover(|style| style.bg(theme.bg3).text_color(theme.fg0))
                .child(glyph)
                .tooltip(Tooltip::text(tip, theme.clone()))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |panel, _, _window, cx| {
                        cx.stop_propagation();
                        panel.step_transcript_match(delta, cx);
                    }),
                )
        };
        Some(
            div()
                .flex_none()
                .flex()
                .items_center()
                .gap(px(6.))
                .px(px(12.))
                .py(px(5.))
                .bg(theme.bg1)
                .border_b_1()
                .border_color(theme.border)
                .text_size(px(11.5))
                .child(div().flex_none().text_color(theme.fg2).child("⌕"))
                .child(
                    div()
                        .relative()
                        .flex_1()
                        .min_w_0()
                        // Without a height, it collapses to one line and text will not appear (same as the chat list search field).
                        .h(px(18.))
                        .child(search.input.clone())
                        .when(!has_query, |field| {
                            field.child(
                                div()
                                    .absolute()
                                    .top(px(0.))
                                    .left(px(1.))
                                    .text_color(theme.fg2)
                                    .child(SharedString::from(i18n::t!(
                                        "agent.search_placeholder"
                                    ))),
                            )
                        }),
                )
                .child(div().flex_none().text_color(theme.fg2).child(count))
                .child(step_button(
                    "transcript-search-prev",
                    "↑",
                    i18n::t!("agent.search_prev"),
                    -1,
                ))
                .child(step_button(
                    "transcript-search-next",
                    "↓",
                    i18n::t!("agent.search_next", "key" => keymap_core::keystroke_label("enter")),
                    1,
                ))
                .child(
                    div()
                        .id("transcript-search-close")
                        .size(px(20.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(px(4.))
                        .text_size(px(11.))
                        .text_color(theme.fg2)
                        .cursor_pointer()
                        .hover(|style| style.bg(theme.bg3).text_color(theme.fg0))
                        .child("✕")
                        .tooltip(Tooltip::text(i18n::t!("agent.search_close"), theme.clone()))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |panel, _, window, cx| {
                                cx.stop_propagation();
                                panel.close_transcript_search(window, cx);
                            }),
                        ),
                )
                .into_any_element(),
        )
    }
}

/// Occurrences of `needle` in `haystack` (byte ranges, ascending, non-overlapping).
///
/// Case is ignored for **ASCII only** (byte lengths do not change, so ranges do not shift).
/// Reject positions that are not character boundaries (filters out false matches in the middle of a multibyte character).
fn match_ranges(haystack: &str, needle: &str) -> Vec<Range<usize>> {
    if needle.is_empty() || needle.len() > haystack.len() {
        return Vec::new();
    }
    let hay = haystack.as_bytes().to_ascii_lowercase();
    let pin = needle.as_bytes().to_ascii_lowercase();
    let mut ranges = Vec::new();
    let mut start = 0;
    while start + pin.len() <= hay.len() {
        if hay[start..start + pin.len()] == pin[..]
            && haystack.is_char_boundary(start)
            && haystack.is_char_boundary(start + pin.len())
        {
            ranges.push(start..start + pin.len());
            start += pin.len();
        } else {
            start += 1;
        }
    }
    ranges
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_ignore_ascii_case_and_keep_byte_ranges_exact() {
        assert_eq!(match_ranges("Hello hello", "hello"), vec![0..5, 6..11]);
        // Japanese (no case). Byte ranges can be used as-is.
        let text = "\u{30bf}\u{30a4}\u{30de}\u{30fc}\u{3068}\u{30bf}\u{30a4}\u{30de}\u{30fc}";
        assert_eq!(
            match_ranges(text, "\u{30bf}\u{30a4}\u{30de}\u{30fc}"),
            vec![0..12, 15..27]
        );
        for range in match_ranges(text, "\u{30bf}\u{30a4}\u{30de}\u{30fc}") {
            assert_eq!(&text[range], "\u{30bf}\u{30a4}\u{30de}\u{30fc}");
        }
        // No overlapping matches (one `aa` inside `aa`).
        assert_eq!(match_ranges("aaa", "aa"), vec![0..2]);
        assert!(match_ranges("abc", "").is_empty());
        assert!(match_ranges("abc", "abcd").is_empty());
    }

    /// Byte ranges in the middle of a multibyte character are not matches (highlighting does not split characters).
    #[test]
    fn a_match_inside_a_multibyte_character_is_rejected() {
        // The prolonged sound mark is E3 83 BC and "so" is E3 82 BD. Continuation bytes inside a sequence must not be hit.
        let text = "\u{30bd}\u{30fc}\u{30c0}";
        for range in match_ranges(text, "\u{30fc}") {
            assert!(text.is_char_boundary(range.start) && text.is_char_boundary(range.end));
            assert_eq!(&text[range], "\u{30fc}");
        }
    }

    #[gpui::test]
    fn the_search_counts_entries_and_occurrences_and_walks_them(cx: &mut gpui::TestAppContext) {
        let path = std::env::temp_dir().join(format!(
            "mycoder_agent_search_{}_{}.json",
            std::process::id(),
            now_unix_ms()
        ));
        std::fs::write(&path, r#"{"onboarded":true,"agent_prewarm":false}"#).unwrap();
        cx.update(|cx| settings::init(Some(path.clone()), None, cx));
        let (panel, cx) = cx.add_window_view(|_window, cx| AgentPanel::new(Theme::dark(), cx));
        panel.update_in(cx, |panel, window, cx| {
            let active = panel.active;
            panel.threads[active].entries = vec![
                Entry::User("\u{30bf}\u{30a4}\u{30de}\u{30fc}\u{3092}\u{4f5c}\u{3063}\u{3066}".into()),
                Entry::Agent("\u{95a2}\u{4fc2}\u{306e}\u{306a}\u{3044}\u{8fd4}\u{4e8b}".into()),
                Entry::Agent("\u{30bf}\u{30a4}\u{30de}\u{30fc}\u{3092}\u{4f5c}\u{308a}\u{307e}\u{3057}\u{305f}\u{3002}\u{30bf}\u{30a4}\u{30de}\u{30fc}\u{306f} 25 \u{5206}\u{3067}\u{3059}".into()),
            ];
            panel.open_transcript_search(&FindInTranscript, window, cx);
            let input = panel.transcript_search.as_ref().unwrap().input.clone();
            input.update(cx, |input, cx| input.set_plain_text("\u{30bf}\u{30a4}\u{30de}\u{30fc}", cx));
            panel.refresh_transcript_search(cx);

            let search = panel.transcript_search.as_ref().unwrap();
            assert_eq!(search.entries, vec![0, 2], "entries with matches");
            assert_eq!(search.total, 3, "total number of occurrences");
            assert_eq!(search.current, 0);

            // Highlighting: current entry dark, others faint. No highlight on entries without a match.
            let strong = panel.transcript_search_highlights(0, "\u{30bf}\u{30a4}\u{30de}\u{30fc}\u{3092}\u{4f5c}\u{3063}\u{3066}");
            let faint = panel.transcript_search_highlights(2, "\u{30bf}\u{30a4}\u{30de}\u{30fc}\u{3092}\u{4f5c}\u{308a}\u{307e}\u{3057}\u{305f}");
            assert_eq!(strong.len(), 1);
            assert_eq!(faint.len(), 1);
            assert_ne!(strong[0].1.background_color, faint[0].1.background_color);
            assert!(panel
                .transcript_search_highlights(1, "\u{95a2}\u{4fc2}\u{306e}\u{306a}\u{3044}\u{8fd4}\u{4e8b}")
                .is_empty());

            // Navigation wraps at the ends.
            panel.step_transcript_match(1, cx);
            assert_eq!(panel.transcript_search.as_ref().unwrap().current, 1);
            panel.step_transcript_match(1, cx);
            assert_eq!(panel.transcript_search.as_ref().unwrap().current, 0);
            panel.step_transcript_match(-1, cx);
            assert_eq!(panel.transcript_search.as_ref().unwrap().current, 1);

            // Closing also clears the highlights.
            panel.close_transcript_search(window, cx);
            assert!(!panel.transcript_search_open());
            assert!(panel
                .transcript_search_highlights(0, "\u{30bf}\u{30a4}\u{30de}\u{30fc}\u{3092}\u{4f5c}\u{3063}\u{3066}")
                .is_empty());
        });
        let _ = std::fs::remove_file(path);
    }
}
