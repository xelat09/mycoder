#![cfg_attr(
    not(test),
    deny(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)
)]

use super::*;

impl AgentPanel {
    /// Return the last `max` transcript entries of a thread as (bullet, text) (formation grid's Agent cell, M14 #3).
    /// bullet = ⏺ step/body / ✳ thinking / ▸ user / ⟲ checkpoint. Empty thread yields an empty Vec.
    pub fn transcript_lines(
        &self,
        thread_index: usize,
        max: usize,
    ) -> Vec<(SharedString, SharedString)> {
        let Some(thread) = self.threads.get(thread_index) else {
            return Vec::new();
        };
        let skip = thread.entries.len().saturating_sub(max);
        thread
            .entries
            .iter()
            .skip(skip)
            .map(|entry| {
                let (bullet, text): (&str, SharedString) = match entry {
                    Entry::User(text) => ("▸", text.clone()),
                    Entry::AutoPrompt(auto) => ("◇", auto.text.clone()),
                    Entry::Thinking(text) => ("✳", text.clone()),
                    Entry::Step { tool, result, .. } => {
                        ("⏺", result.clone().unwrap_or_else(|| tool.clone()))
                    }
                    Entry::Agent(text) => ("⏺", text.clone()),
                    Entry::Checkpoint { label, .. } => ("⟲", label.clone()),
                    Entry::Notice(text) => ("—", text.clone()),
                    Entry::Shell(run) => ("!", run.command.clone()),
                };
                (SharedString::from(bullet), text)
            })
            .collect()
    }
}

impl AgentPanel {
    /// Band pinning the most recent user utterance (the current question) at the top of the transcript. Even while scrolling a long answer,
    /// it is a standing reminder of "what was asked"; it also fills the top whitespace that tail-follow tends to leave.
    /// Clicking the body scrolls to the latest (end of answer);
    /// ▸ expands/collapses the full text.
    ///
    /// **Always one line by default**. `truncate()` only collapses horizontal overflow, so a question with newlines used to grow the band
    /// by its line count and push the answer off screen (reported 2026-09-11). Collapsing uses
    /// [`flatten_digest_line`] (first line + …), and even when expanded the band is capped at [`PINNED_PROMPT_MAX_HEIGHT`],
    /// structurally guaranteeing that the band cannot squeeze the answer.
    pub(crate) fn render_pinned_prompt(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let entries = &self.threads.get(self.active)?.entries;
        let last_user = entries
            .iter()
            .rposition(|entry| matches!(entry, Entry::User(_)))?;
        // Show the pinned band only when the recent question is hidden above the viewport top. If it is still visible
        // (a short thread with no top whitespace), do not duplicate the transcript's User entry.
        let top_item = self.transcript_top_item();
        if last_user >= top_item {
            return None;
        }
        let prompt = match entries.get(last_user) {
            Some(Entry::User(text)) => text.clone(),
            _ => return None,
        };
        let theme = self.theme.clone();
        let color = self.active_color();
        // Share the expanded state with the transcript's User entry (same utterance, so do not store it twice).
        let requested = self.is_input_expanded(last_user);
        let (body, foldable) = pinned_prompt_body(&prompt, requested);
        let expanded = foldable && requested;
        Some(
            div()
                .id("pinned-prompt")
                .flex_none()
                .flex()
                .items_center()
                .when(expanded, |element| element.items_start())
                .gap(px(8.))
                .px(px(12.))
                .py(px(6.))
                .bg(theme.bg1)
                .border_b_1()
                .border_color(theme.border)
                .cursor_pointer()
                .hover(|style| style.bg(theme.bg2))
                // The left color bar uses the same identity color as the user utterance (transcript User entry) to mark "your question".
                .child(
                    div()
                        .flex_none()
                        .w(px(2.))
                        .h(px(14.))
                        .rounded(px(1.))
                        .bg(color.alpha(0.7)),
                )
                .children(foldable.then(|| {
                    div()
                        .id("pinned-prompt-fold")
                        .flex_none()
                        .text_size(px(9.))
                        .text_color(theme.fg2)
                        .cursor_pointer()
                        .hover(|style| style.text_color(theme.fg0))
                        .child(if expanded { "▾" } else { "▸" })
                        .tooltip(Tooltip::text(
                            if expanded {
                                i18n::t!("agent.input_collapse_tip")
                            } else {
                                i18n::t!("agent.input_expand_tip")
                            },
                            theme.clone(),
                        ))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, _, _window, cx| {
                                cx.stop_propagation(); // do not trigger the band's "go to latest"
                                this.toggle_input(last_user, cx);
                            }),
                        )
                }))
                .child(
                    div()
                        .id("pinned-prompt-body")
                        .flex_1()
                        .min_w_0()
                        .when(!expanded, |element| element.truncate()) // truncate to one line
                        .when(expanded, |element| {
                            // Do not let the band grow fully even when expanded; scroll the overflow inside it.
                            element
                                .max_h(px(PINNED_PROMPT_MAX_HEIGHT))
                                .overflow_y_scroll()
                        })
                        .text_size(px(11.5))
                        .text_color(theme.fg1)
                        .child(body),
                )
                .tooltip(Tooltip::text(
                    i18n::t!("agent.jump_to_latest"),
                    theme.clone(),
                ))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, _window, cx| {
                        cx.stop_propagation();
                        this.transcript_list.scroll_to_end();
                        cx.notify();
                    }),
                )
                .into_any_element(),
        )
    }

    /// Thin meta row used only when embedded in a Fleet work pane (the Workbench band is not drawn when embedded,
    /// as per spec "fused header band"). Status text + elapsed seconds on the left,
    /// token meter + /compact on the right (same cluster as [`Self::render_token_cluster`]).
    /// Mascot state updates and spinner colors are all done at the start of render().
    pub(crate) fn render_meta(&self, _active: bool, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme.clone();
        let color = self.active_color();
        let thread = self.threads.get(self.active);
        let (shown, max) = thread
            .map(|thread| (thread.tokens_shown, thread.tokens_max))
            .unwrap_or((0.0, 0));
        let used = shown.round().max(0.0) as u32; // display the interpolated value (count-up effect)
                                                  // Compact (/compact): always shown; disabled only when there is no conversation to send to (never launched).
        let can_compact = thread.is_some_and(Thread::can_compact);
        let ratio = if max == 0 {
            0.0
        } else {
            (shown / max as f32).clamp(0.0, 1.0)
        };
        let running = thread.map(|thread| thread.running).unwrap_or(false);
        // Whether the tail is a Thinking block (real ACP state) = thinking.
        let thinking = thread
            .and_then(|thread| thread.entries.last())
            .map(|entry| matches!(entry, Entry::Thinking(_)))
            .unwrap_or(false);
        // Time the pending-approval state began, if any = trigger for the mascot's staged animation.
        let blocked_since = thread.and_then(|thread| {
            thread
                .pending_permission
                .as_ref()
                .map(|pending| pending.since)
        });
        // Left status row (anti-empty-space plus "what is happening"): status text plus elapsed seconds while running.
        let elapsed = running
            .then(|| thread.and_then(|thread| thread.turn_started_at))
            .flatten()
            .map(|start| start.elapsed().as_secs());
        let (status_text, status_dim) = if blocked_since.is_some() {
            (i18n::t!("agent.state_blocked"), false)
        } else if running {
            (
                if thinking {
                    i18n::t!("agent.thinking")
                } else {
                    i18n::t!("agent.generating")
                },
                false,
            )
        } else if self.celebrating {
            (i18n::t!("agent.celebrate"), false)
        } else {
            (i18n::t!("agent.idle"), true)
        };
        let status_row = div()
            .flex()
            .items_center()
            .gap(px(6.))
            .child(
                div()
                    .text_color(if status_dim { theme.fg2 } else { color })
                    .child(status_text),
            )
            .when_some(elapsed, |element, secs| {
                element.child(
                    div()
                        .text_size(px(10.5))
                        .text_color(theme.fg2)
                        .font_family(ui::code_font(cx))
                        .child(human_elapsed(secs)),
                )
            });

        div()
            .flex()
            .items_center()
            .gap(px(8.))
            .px(px(12.))
            .py(px(2.))
            .flex_none()
            .bg(theme.bg1)
            .border_b_1()
            .border_color(theme.border)
            .text_size(px(11.))
            .text_color(theme.fg1)
            .child(status_row)
            .child(div().flex_1())
            // Tokens are always visible (a pain point with Zed+ACP) plus the /compact chip. Same cluster as the band.
            .child(self.render_token_cluster(used, max, ratio, can_compact, color, cx))
    }
}

impl AgentPanel {
    /// "Go to latest" button (floats at the bottom-right only while reading back through the transcript; fades and rises in).
    /// When the agent keeps working and new messages pile up below, return to the bottom (latest) with one tap. Hidden when already at the bottom.
    /// The decision reads the same `ListState` state as `FollowMode::Tail` tail-following.
    pub(crate) fn render_jump_to_latest(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        // Threshold for being far enough from the bottom (wider than follow's 60px; hysteresis prevents flickering).
        let _scrolled_up_threshold = px(140.);
        // ListState holds tail-follow state for variable-height items. Show only when the user has left the bottom.
        let scrolled_up = self.transcript_list.is_scrolled_to_end() == Some(false);
        if !scrolled_up {
            return None;
        }
        let theme = self.theme.clone();
        Some(
            div()
                .absolute()
                .bottom(px(12.))
                // Fixed slot to the left of the "up" (previous instruction) button. Since that button stays put at the edge,
                // showing/hiding this button does not move the up button.
                .right(px(50.))
                .child(
                    // Following the rule that color is reserved for identity, the button itself is neutral (bg2/border/fg1); lift slightly on hover.
                    div()
                        .id("jump-to-latest")
                        .size(px(30.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded_full()
                        .bg(theme.bg2)
                        .border_1()
                        .border_color(theme.border)
                        .shadow(vec![gpui::BoxShadow::new(
                            px(0.),
                            px(3.),
                            gpui::hsla(0., 0., 0., 0.35),
                        )
                        .blur_radius(px(10.))])
                        .cursor_pointer()
                        .hover(|style| style.bg(theme.bg3).text_color(theme.fg0))
                        // A plain down arrow paired with the up button's "↑". The download icon (arrow-down-to-line) would
                        // look like a download and be confusing, so a text arrow plainly means "back to latest".
                        .text_size(px(15.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.fg1)
                        .child("↓")
                        .tooltip(Tooltip::text(
                            i18n::t!("agent.jump_to_latest"),
                            theme.clone(),
                        ))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _, _window, cx| {
                                cx.stop_propagation(); // do not double-fire transcript drag-selection start
                                this.transcript_list.scroll_to_end();
                                cx.notify();
                            }),
                        ),
                )
                .with_animation(
                    "jump-to-latest-in",
                    Animation::new(std::time::Duration::from_millis(140))
                        .with_easing(gpui::ease_out_quint()),
                    |element, delta| {
                        element
                            .opacity(delta)
                            .bottom(px(12.0 - 6.0 * (1.0 - delta)))
                    },
                )
                .into_any_element(),
        )
    }

    /// Message rail (O17): a thin strip at the transcript's right edge with a mark per user utterance. Clicking a mark
    /// jumps to that utterance and hovering shows its beginning. Only the mark for the current instruction uses the thread color (selected mark).
    /// Position is approximate, divided by entry order (heights are not measured). Stop above the floating button below.
    pub(crate) fn render_message_rail(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let thread = self.threads.get(self.active)?;
        let marks = message_rail_marks(&thread.entries, self.transcript_top_item());
        if marks.is_empty() {
            return None;
        }
        let theme = self.theme.clone();
        let color = thread.color;
        let mut rail = div()
            .absolute()
            .top(px(10.))
            .bottom(px(56.))
            .right(px(2.))
            .w(px(12.));
        for mark in marks {
            let preview = match thread.entries.get(mark.entry) {
                Some(Entry::User(text)) => flatten_digest_line(text),
                _ => SharedString::default(),
            };
            let entry = mark.entry;
            rail = rail.child(
                div()
                    .id(("message-rail", entry))
                    .absolute()
                    .top(relative(mark.position))
                    .right(px(0.))
                    .w(px(12.))
                    .h(px(7.))
                    .flex()
                    .items_center()
                    .justify_end()
                    .cursor_pointer()
                    .group("message-rail-mark")
                    .child(
                        div()
                            .w(px(8.))
                            .h(px(3.))
                            .rounded(px(1.))
                            .bg(if mark.current {
                                color
                            } else {
                                theme.fg2.alpha(0.5)
                            })
                            .group_hover("message-rail-mark", |style| style.bg(theme.fg0)),
                    )
                    .tooltip(Tooltip::text(preview, theme.clone()))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, _window, cx| {
                            cx.stop_propagation();
                            this.transcript_list.scroll_to(ListOffset {
                                item_ix: entry,
                                offset_in_item: px(0.),
                            });
                            cx.notify();
                        }),
                    ),
            );
        }
        Some(rail.into_any_element())
    }

    /// "Previous instruction" button. Skip back through long tool output and answers one user utterance at a time.
    pub(crate) fn render_jump_to_previous_user(
        &self,
        cx: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
        let entries = &self.threads.get(self.active)?.entries;
        let target = previous_user_entry_index(entries, self.transcript_top_item());
        target?;

        // Always pinned to the right edge (14px). While repeatedly skipping back, do not let this button shift sideways
        // when the bottom button appears/disappears (the bottom button uses the 50px slot to its left).
        let theme = self.theme.clone();
        Some(
            div()
                .absolute()
                .bottom(px(12.))
                .right(px(14.))
                .child(
                    div()
                        .id("jump-to-previous-user")
                        .size(px(30.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded_full()
                        .bg(theme.bg2)
                        .border_1()
                        .border_color(theme.border)
                        .shadow(vec![gpui::BoxShadow::new(
                            px(0.),
                            px(3.),
                            gpui::hsla(0., 0., 0., 0.35),
                        )
                        .blur_radius(px(10.))])
                        .cursor_pointer()
                        .hover(|style| style.bg(theme.bg3).text_color(theme.fg0))
                        .text_size(px(15.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.fg1)
                        .child("↑")
                        .tooltip(Tooltip::text(
                            i18n::t!("agent.jump_to_previous_user"),
                            theme,
                        ))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _, _window, cx| {
                                cx.stop_propagation();
                                this.jump_to_previous_user_entry(cx);
                            }),
                        ),
                )
                .into_any_element(),
        )
    }

    /// Key scroll target (PageUp / PageDown, ⌃↑ / ⌃↓, Home / End). If the pointer is over the drawer (the all-threads
    /// list), scroll the thread list; otherwise scroll the transcript.
    pub(crate) fn scroll_key_target(&self) -> ui::ScrollTarget {
        if self.drawer_open && self.thread_list_hovered {
            ui::ScrollTarget::Div(self.thread_list_scroll.clone())
        } else {
            ui::ScrollTarget::List(self.transcript_list.clone())
        }
    }

    pub(crate) fn render_transcript(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = self.theme.clone();
        if self.active_thread_running() {
            // Generated body is drawn this frame = advance the typewriter and record the draw time
            // (when hidden, the ticker sees this timestamp is stale and reveals everything immediately).
            self.sync_live_reveal(false, self.window_active && !cx.reduce_motion(), cx);
            self.live_rendered_at = Some(std::time::Instant::now());
        }
        // The variable-height ListState only runs request_layout/prepaint/paint for the visible range. Splice only the count difference and
        // preserve heights and scroll position of already-measured past Entries.
        let item_count = self.transcript_item_count();
        let previous_count = self.transcript_list.item_count();
        if item_count > previous_count {
            self.transcript_list
                .splice(previous_count..previous_count, item_count - previous_count);
        } else if item_count < previous_count {
            self.transcript_list.splice(item_count..previous_count, 0);
        }
        if self.active_thread_running() {
            let last = item_count.saturating_sub(1);
            self.transcript_list.remeasure_items(last..item_count);
        }
        // Rebuild selection regions only for visible Entries each frame. Even with a huge transcript, do not build offscreen
        // StyledText/TextLayout (drag selection targets the current viewport only).
        self.transcript_regions.borrow_mut().clear();
        self.styled_text_cache.borrow_mut().occurrences.clear();
        div()
            .id("agent-transcript")
            // Anchor for absolutely positioning the auto-hiding scrollbar (overlaid at the right edge).
            .relative()
            .track_focus(&self.transcript_focus)
            .flex_1()
            .flex()
            .flex_col()
            .min_h_0()
            .bg(theme.bg1)
            // Pointing hand only over links (the range is part of a line, so a hitbox cannot express it = toggle on hover state).
            .cursor(if self.hovered_link.is_some() {
                CursorStyle::PointingHand
            } else {
                CursorStyle::IBeam
            })
            // List notifies this View after updating the scroll position.
            // Floating buttons update on that draw too, so duplicate notifications from the parent are unnecessary.
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(Self::on_transcript_mouse_down),
            )
            // Right-click over a link = menu of ways to open it (Show in Finder, Copy Path, etc.).
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|this, event: &MouseDownEvent, _window, cx| {
                    if this.open_link_menu_at(event.position, cx) {
                        cx.stop_propagation();
                    }
                }),
            )
            // Handle move at the root (`on_mouse_move` only fires while hovering and stops as soon as the pointer moves over the
            // composer; same approach as composer resizing).
            .on_mouse_up(MouseButton::Left, cx.listener(Self::on_transcript_mouse_up))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::on_transcript_mouse_up))
            .children(self.render_transcript_search(cx))
            // Full-width body: the transcript follows the panel width (no centered readable column).
            .child(div().w_full().flex_1().min_h_0().flex().flex_col().child(
                if self.chat_is_empty() {
                    // A chat with no conversation yet: explain what will happen in three lines (`docs/CHAT.md` §4.3).
                    self.render_chat_empty().into_any_element()
                } else {
                    list(
                        self.transcript_list.clone(),
                        cx.processor(Self::render_transcript_item),
                    )
                    .flex_1()
                    .into_any_element()
                },
            ))
            .child(ui::scrollbar(
                "transcript-scrollbar",
                ui::ScrollTarget::List(self.transcript_list.clone()),
                &self.transcript_scrollbar,
                &theme,
                window,
            ))
    }

    pub(crate) fn render_transcript_item(
        &mut self,
        index: usize,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        // Reset the region id counter for this entry (so drawing the same entry twice yields the same ids).
        self.transcript_region_cursor.set(RegionId {
            item: index,
            sub: 0,
        });
        let theme = self.theme.clone();
        let color = self.active_color();
        let Some(thread) = self.threads.get(self.active) else {
            return div()
                .h(px(180.))
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(12.5))
                .text_color(theme.fg2)
                .child(SharedString::from(
                    i18n::t!("agent.empty", "key" => keymap_core::keystroke_label("cmd-shift-a")),
                ))
                .into_any_element();
        };
        let entry_count = thread.entries.len();
        if index >= entry_count {
            let digest = thread
                .live_digest()
                .unwrap_or_else(|| SharedString::from(i18n::t!("agent.running_thinking")));
            return div()
                .px(px(12.))
                .pt(px(6.))
                .pb(px(12.))
                .flex()
                .items_center()
                .gap(px(8.))
                .text_size(px(12.5))
                .text_color(theme.fg2)
                .child(
                    self.transcript_spinner
                        .clone()
                        .cached(StyleRefinement::default().size(px(14.))),
                )
                .child(digest)
                .into_any_element();
        }

        let Some(entry) = thread.entries.get(index) else {
            return div().into_any_element();
        };
        let live_stream = index + 1 == entry_count
            && thread.running
            && matches!(entry, Entry::Agent(_) | Entry::Thinking(_));
        // Draw subagent steps collapsed inside the parent Step (O17). Their own row has height 0.
        if matches!(
            entry,
            Entry::Step {
                parent: Some(_),
                ..
            }
        ) {
            return div().into_any_element();
        }
        let rendered_entry = self.render_entry(index, entry, color, live_stream, cx);
        // Show "Collapse/Expand" only for long input (other entry types have their own headers for collapsing).
        let foldable_input = match entry {
            Entry::User(text) => user_entry_foldable(text),
            Entry::AutoPrompt(auto) => user_entry_foldable(&auto.text),
            _ => false,
        };
        let input_expanded = self.is_input_expanded(index);
        let fold_button = foldable_input.then(|| {
            div()
                .id(("entry-fold", index))
                .size(px(ENTRY_CONTROL_SIZE))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(6.))
                .border_1()
                .border_color(theme.border)
                .bg(theme.bg2)
                .text_size(px(11.))
                .text_color(theme.fg2)
                .cursor_pointer()
                .hover(|style| style.text_color(theme.fg0).bg(theme.bg3))
                .child(if input_expanded { "▾" } else { "▸" })
                .tooltip(Tooltip::text(
                    if input_expanded {
                        i18n::t!("agent.input_collapse_tip")
                    } else {
                        i18n::t!("agent.input_expand_tip")
                    },
                    theme.clone(),
                ))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, _window, cx| {
                        cx.stop_propagation();
                        this.toggle_input(index, cx);
                    }),
                )
        });
        let response_theme = theme.clone();

        // 28px square. The padding-derived 18x14px was hard to hit, and even 22px kept drawing "too small" complaints.
        // Overlaid on transcript body, so a 1px border outlines the clickable area.
        let copy_button = div()
            .id(("entry-copy", index))
            .size(px(ENTRY_CONTROL_SIZE))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(6.))
            .border_1()
            .border_color(theme.border)
            .bg(theme.bg2)
            .text_size(px(15.))
            .text_color(theme.fg2)
            .cursor_pointer()
            .hover(|style| style.text_color(theme.fg0).bg(theme.bg3))
            .child("⧉")
            .tooltip(Tooltip::text(i18n::t!("agent.copy_tip"), theme))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, _window, cx| {
                    cx.stop_propagation();
                    if let Some(entry) = this
                        .threads
                        .get(this.active)
                        .and_then(|thread| thread.entries.get(index))
                    {
                        cx.write_to_clipboard(ClipboardItem::new_string(entry_plain_text(entry)));
                    }
                }),
            );
        // Copy the whole response around this entry (question + its answer) as Markdown.
        let response_button = div()
            .id(("entry-copy-response", index))
            .size(px(ENTRY_CONTROL_SIZE))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(6.))
            .border_1()
            .border_color(response_theme.border)
            .bg(response_theme.bg2)
            .text_size(px(15.))
            .text_color(response_theme.fg2)
            .cursor_pointer()
            .hover(|style| style.text_color(response_theme.fg0).bg(response_theme.bg3))
            .child('⎘'.to_string())
            .tooltip(Tooltip::text(
                i18n::t!("agent.copy_response_tip"),
                response_theme,
            ))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, _window, cx| {
                    cx.stop_propagation();
                    if let Some(thread) = this.threads.get(this.active) {
                        let markdown = response_to_markdown(&thread.entries, index);
                        if !markdown.is_empty() {
                            cx.write_to_clipboard(ClipboardItem::new_string(markdown));
                        }
                    }
                }),
            );
        // Action row (collapse → entry copy → response copy).
        // one click is enough; full strength on hover over the entry.
        let controls = div()
            .absolute()
            .top(px(0.))
            .right(px(0.))
            .opacity(0.35)
            .group_hover("transcript-entry", |style| style.opacity(1.0))
            .flex()
            .items_center()
            .gap(px(4.))
            .children(fold_button)
            .child(copy_button)
            .child(response_button);
        div()
            .px(px(12.))
            .pt(if index == 0 { px(12.) } else { px(0.) })
            .pb(px(13.))
            .child(
                div()
                    .relative()
                    .group("transcript-entry")
                    .child(rendered_entry)
                    .child(controls)
                    .with_animation(
                        ("transcript-entry", index),
                        Animation::new(std::time::Duration::from_millis(200)),
                        |element, delta| element.opacity(delta),
                    ),
            )
            .into_any_element()
    }

    pub(crate) fn render_entry(
        &self,
        index: usize,
        entry: &Entry,
        color: Hsla,
        live_stream: bool,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let theme = &self.theme;
        match entry {
            // A command run by the human via `!` (#37, `shell.rs`).
            Entry::Shell(run) => self.render_shell_entry(index, run, cx),
            // A mycoder notice (`auto_prompt.rs`): a gray card separated from human utterances.
            Entry::AutoPrompt(auto) => self.render_auto_prompt_entry(index, auto, cx),
            // Conversation boundary (O15): a one-line note between thin rules. Color is neutral (no identity color, UI-SPEC §1.3).
            Entry::Notice(text) => div()
                .flex()
                .items_center()
                .gap(px(8.))
                .py(px(2.))
                .child(div().flex_1().h(px(1.)).bg(theme.border))
                .child(
                    div()
                        .flex_none()
                        .max_w(px(360.))
                        .text_size(px(11.))
                        .text_color(theme.fg2)
                        .child(text.clone()),
                )
                .child(div().flex_1().h(px(1.)).bg(theme.border))
                .into_any_element(),
            // Checkpoint row (⟲ Return to this point, M12-2). Clicking writes all files back from the blob.
            Entry::Checkpoint { id, label } => {
                let checkpoint_id = *id;
                div()
                    .id(("checkpoint-row", checkpoint_id as usize))
                    .flex()
                    .items_center()
                    .gap(px(7.))
                    .px(px(9.))
                    .py(px(4.))
                    .rounded(px(6.))
                    .border_1()
                    .border_color(color.alpha(0.35))
                    .cursor_pointer()
                    .hover(|style| style.bg(color.alpha(0.10)))
                    .child(
                        div()
                            .flex_none()
                            .text_size(px(11.))
                            .text_color(color)
                            .child("⟲"),
                    )
                    .child(
                        div()
                            .flex_1()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_size(px(11.))
                            .text_color(theme.fg2)
                            .child(SharedString::from(
                                i18n::t!("agent.checkpoint_row", "label" => label),
                            )),
                    )
                    .on_mouse_down(
                        gpui::MouseButton::Left,
                        cx.listener(move |panel, _, _window, cx| {
                            panel.restore_checkpoint(checkpoint_id, cx)
                        }),
                    )
                    .into_any_element()
            }
            // Long input is collapsed by default (first 8 lines plus an "all N lines" chip). The expanded state is
            // toggled from both the top-right action button and this chip.
            Entry::User(text) => {
                let foldable = user_entry_foldable(text);
                let expanded = !foldable || self.is_input_expanded(index);
                let shown = if expanded {
                    text.clone()
                } else {
                    user_entry_preview(text)
                };
                let mut column = div()
                    .flex_1()
                    .min_w_0() // allow flex children to wrap (prevents overflow)
                    .px(px(11.))
                    .py(px(8.))
                    .text_size(px(self.transcript_font_sizes.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.fg0)
                    .child(self.selectable_text(shown, cx));
                if foldable && !expanded {
                    column =
                        column.child(self.render_input_fold_chip(index, text.lines().count(), cx));
                }
                div()
                    .flex()
                    .items_stretch()
                    .rounded(px(7.))
                    .overflow_hidden()
                    .bg(theme_core::ThemeToken::ChatUserBg.effective(theme))
                    .border_1()
                    .border_color(theme.border)
                    .child(div().w(px(2.)).flex_none().bg(color.alpha(0.65)))
                    .child(column)
                    .into_any_element()
            }
            // Thinking block (Claude Code style, mark-like): collapsed by default (✳ Thought + one-line preview) and
            // expandable on click at any time. **Never auto-expand while generating** — auto-expanding would collapse it again when switching to the body,
            // making the transcript jump down by that many lines (2026-09-17). While generating, keep the same height and
            // show the "currently written tail" as the preview to convey motion. Expansion is decided only by user action;
            // one opened while generating stays open after completion. Do not add another independent infinite pulse here.
            Entry::Thinking(text) => {
                let live = live_stream;
                let expanded = self.is_thought_expanded(index);
                let star = if live {
                    div()
                        .flex_none()
                        .text_color(color)
                        .child("✳")
                        .into_any_element()
                } else {
                    div()
                        .flex_none()
                        .text_color(color.alpha(0.7))
                        .child("✳")
                        .into_any_element()
                };
                let header = div()
                    .id(("thinking-header", index))
                    .flex()
                    .items_center()
                    .gap(px(5.))
                    .cursor_pointer()
                    .text_size(px(10.5))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(color.alpha(0.85))
                    .child(star)
                    .child(if live { "Thinking…" } else { "Thought" })
                    .child(
                        div()
                            .text_size(px(8.))
                            .text_color(theme.fg2)
                            .child(if expanded { "▾" } else { "▸" }),
                    )
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, _window, cx| {
                            cx.stop_propagation();
                            this.toggle_thought(index, cx);
                        }),
                    );
                let mut column = div()
                    .flex_1()
                    .flex()
                    .flex_col()
                    .min_w_0()
                    .gap(px(3.))
                    .pl(px(11.))
                    .child(header);
                if expanded {
                    // Same selectable path while generating and after; while generating, show only the revealed prefix.
                    let shown = if live {
                        revealed_prefix(text, self.live_reveal)
                    } else {
                        text.clone()
                    };
                    let body = self.push_selectable(shown, Vec::new(), cx);
                    column = column.child(
                        div()
                            .text_size(px(11.5))
                            .italic()
                            .text_color(theme.fg2)
                            .child(body),
                    );
                } else {
                    column = column.child(
                        div()
                            .text_size(px(11.))
                            .italic()
                            .text_color(theme.fg2)
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .child(if live {
                                thought_live_preview(&revealed_prefix(text, self.live_reveal))
                            } else {
                                thought_preview(text)
                            }),
                    );
                }
                div()
                    .flex()
                    .items_stretch()
                    .child(div().w(px(2.)).flex_none().bg(color.alpha(0.45)))
                    .child(column)
                    .into_any_element()
            }
            Entry::Step {
                id,
                tool,
                args,
                result,
                result_lines,
                diffs,
                parent,
                ..
            } => {
                let result_language = infer_language_from_tool_argument(args.as_ref())
                    .or_else(|| infer_language_from_tool_argument(tool.as_ref()));
                let args_language = args
                    .contains('\n')
                    .then(|| infer_language_from_tool_argument(tool.as_ref()))
                    .flatten();
                // Claude's Write/Edit puts the path in the title itself (`Write /very/long/path`), so
                // do not show the same path again as args (prevents the same string appearing twice on one line).
                let show_args = !args.is_empty() && !tool.contains(args.as_ref());
                // Long/multi-line arguments (Bash commands, etc.) are collapsed to one line by default, expanded on click
                // (same as results ⎿). Short paths/commands are shown as-is.
                let args_collapsible = show_args
                    && (args.contains('\n') || args.chars().count() > STEP_ARGS_COLLAPSE_MIN_CHARS);
                // Tool names and paths have no length limit (agent-controlled). To **always fit within the panel**,
                // put exactly one "take the rest and wrap" element on the line (= `flex_1` + `min_w_0`,
                // see "Rules for stretchable text" at the top of this module). Only when the tool name is short and the args need no collapsing
                // put the path right after it (collapsible args go to their own row below).
                let inline_args = show_args
                    && !args_collapsible
                    && tool.chars().count() <= STEP_TITLE_INLINE_MAX_CHARS;
                let title = if inline_args {
                    div().flex_none() // natural width: path comes right after the title
                } else {
                    div().flex_1().min_w_0() // take the remaining width and wrap
                };
                let mut body = div()
                    .flex_1()
                    .flex()
                    .flex_col()
                    .min_w_0()
                    .gap(px(4.))
                    .child(
                        div()
                            .flex()
                            // With baseline alignment, the tool name drops by one line when the path wraps (misaligned with ⏺).
                            .items_start()
                            .gap(px(6.))
                            .child(
                                title
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme.fg0)
                                    .child(self.selectable_text(tool.clone(), cx)),
                            )
                            .when(inline_args, |element| {
                                element.child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .font_family(ui::code_font(cx))
                                        .text_size(px(11.))
                                        .text_color(theme.fg2)
                                        .child(self.linked_text(args.clone(), cx)),
                                )
                            }),
                    );
                // Show arguments on their own row (when they did not fit inline).
                if show_args && !inline_args {
                    if args_collapsible {
                        // Long/multi-line commands collapse to ▸ + one-line preview, expanded on click.
                        let expanded = self.is_args_expanded(index);
                        let header = div()
                            .id(("step-args", index))
                            .flex()
                            .items_center()
                            .gap(px(4.))
                            .cursor_pointer()
                            .font_family(ui::code_font(cx))
                            .text_size(px(11.))
                            .text_color(theme.fg2)
                            .child(div().flex_none().text_size(px(8.)).child(if expanded {
                                "▾"
                            } else {
                                "▸"
                            }))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .child(step_args_preview(tool.as_ref(), args.as_ref())),
                            )
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |this, _, _window, cx| {
                                    cx.stop_propagation();
                                    this.toggle_args(index, cx);
                                }),
                            );
                        let mut column = div()
                            .flex_1()
                            .flex()
                            .flex_col()
                            .min_w_0()
                            .gap(px(3.))
                            .child(header);
                        if expanded {
                            column = column.child(
                                div()
                                    .min_w_0()
                                    .font_family(ui::code_font(cx))
                                    .text_size(px(11.))
                                    .text_color(theme.fg2)
                                    .child(self.push_selectable(
                                        args.clone(),
                                        self.syntax_highlights(args_language, args.as_ref()),
                                        cx,
                                    )),
                            );
                        }
                        body = body.child(column);
                    } else {
                        // A long tool name plus another path does not fit on one line. Drop the path to the next line (do not clip horizontally).
                        body = body.child(
                            div().flex().child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .font_family(ui::code_font(cx))
                                    .text_size(px(11.))
                                    .text_color(theme.fg2)
                                    .child(self.linked_text(args.clone(), cx)),
                            ),
                        );
                    }
                }
                // Edit tools: show the before/after diff inline in the transcript (reuse the approval card's rendering).
                for diff in diffs {
                    body = body.child(render_diff(diff, theme, ui::code_font(cx)));
                }
                // If the written file can be previewed on its own (HTML / Markdown), open a preview with one click.
                // Decide using the **structured path** (the diff's path) + existence + extension,
                // not by parsing the tool's prose (`docs/CHAT.md` §3.3).
                if let Some(path) = self.step_preview_path(diffs) {
                    body = body.child(self.render_preview_chip(index, path, theme, cx));
                }
                // Bash/Read etc.: output on a ⎿ line (already rounded to 100 lines at each end by cap_output). Long output is
                // collapsed by default, expanded by clicking the summary line (so reading code does not scroll the transcript away,
                // same as Thinking).
                if let Some(result) = result {
                    // The summary shows the line count **before rounding**. Recounting from the displayed body would make
                    // 2000 lines look like "201 lines", making the collapse dishonestly smaller.
                    let shown_lines = result.lines().count().max(1);
                    let line_count = (*result_lines).max(shown_lines);
                    let collapsible = shown_lines > STEP_COLLAPSE_MIN_LINES
                        || result.len() > STEP_COLLAPSE_MIN_BYTES;
                    let expanded = self.is_step_expanded(index);
                    // Keep the whole result in one region so multi-line copies preserve the original newlines.
                    let mut row = div()
                        .flex()
                        .items_start()
                        .gap(px(4.))
                        .pt(px(3.))
                        .font_family(ui::code_font(cx))
                        .text_size(px(11.))
                        .text_color(theme.fg2)
                        .child(div().flex_none().child("⎿"));
                    if collapsible {
                        let header = div()
                            .id(("step-result", index))
                            .flex()
                            .items_center()
                            .gap(px(4.))
                            .cursor_pointer()
                            .child(div().flex_none().text_size(px(8.)).child(if expanded {
                                "▾"
                            } else {
                                "▸"
                            }))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .child(step_result_summary(result.as_ref(), line_count)),
                            )
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |this, _, _window, cx| {
                                    cx.stop_propagation();
                                    this.toggle_step(index, cx);
                                }),
                            );
                        let mut column = div()
                            .flex_1()
                            .flex()
                            .flex_col()
                            .min_w_0()
                            .gap(px(3.))
                            .child(header);
                        if expanded {
                            column = column.child(div().min_w_0().child(self.push_selectable(
                                result.clone(),
                                self.syntax_highlights(result_language, result.as_ref()),
                                cx,
                            )));
                        }
                        row = row.child(column);
                    } else {
                        row = row.child(div().flex_1().min_w_0().child(self.push_selectable(
                            result.clone(),
                            self.syntax_highlights(result_language, result.as_ref()),
                            cx,
                        )));
                    }
                    body = body.child(row);
                }
                // Task / Agent tools: collapse the subagent steps they ran under this row (O17).
                if let Some(step_id) = id {
                    body = body.children(self.render_subagent_steps(index, step_id, color, cx));
                }
                div()
                    .flex()
                    .gap(px(8.))
                    .text_size(px(12.5))
                    // Only fill when the theme defines the step surface (chat_step_bg). Default is no fill = previous appearance.
                    // Subagent steps (rows collapsed inside the parent step) are inside the parent's surface, so do not fill them.
                    .when_some(
                        theme.chat_step_bg.filter(|_| parent.is_none()),
                        |element, background| {
                            element
                                .bg(background)
                                .rounded(px(7.))
                                .px(px(10.))
                                .py(px(6.))
                        },
                    )
                    .child(div().flex_none().text_color(claude_bullet()).child("⏺"))
                    .child(body)
                    .into_any_element()
            }
            // Same selectable Markdown path while generating and after (unified equivalent of Zed's Markdown.selection,
            // 2026-08-26). While generating, draw only the revealed prefix and play the typewriter animation.
            Entry::Agent(text) => {
                let shown = if live_stream {
                    hold_back_partial_table_delimiter(revealed_prefix(text, self.live_reveal))
                } else {
                    text.clone()
                };
                div()
                    .flex()
                    .flex_col()
                    .min_w_0()
                    .gap(px(6.))
                    .text_size(px(self.transcript_font_sizes.1))
                    .text_color(theme.fg0)
                    // Only fill when the theme defines the answer surface (chat_agent_bg). Default is no fill = previous appearance.
                    .when_some(theme.chat_agent_bg, |element, background| {
                        element
                            .bg(background)
                            .rounded(px(7.))
                            .px(px(10.))
                            .py(px(6.))
                    })
                    .children(self.render_markdown(index, shown.as_ref(), cx))
                    .into_any_element()
            }
        }
    }

    /// Subagent steps collapsed under a parent Step (`index`, `step_id`) (O17). Returns None if there are none.
    /// While collapsed, show one line: "▸ Subagent · N steps  Latest step" (progress while running).
    /// When open, list the steps in arrival order inside a thin vertical rule (collapsing of results/diffs within each step is per row).
    pub(crate) fn render_subagent_steps(
        &self,
        index: usize,
        step_id: &SharedString,
        color: Hsla,
        cx: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
        let thread = self.threads.get(self.active)?;
        let children = subagent_step_indices(&thread.entries, index, step_id);
        let latest = match thread.entries.get(*children.last()?)? {
            Entry::Step { tool, .. } => flatten_digest_line(tool),
            _ => SharedString::default(),
        };
        let theme = &self.theme;
        let expanded = self.is_subagent_expanded(index);
        let header = div()
            .id(("subagent-steps", index))
            .flex()
            .items_center()
            .gap(px(5.))
            .pt(px(2.))
            .cursor_pointer()
            .text_size(px(11.))
            .text_color(theme.fg2)
            .hover(|style| style.text_color(theme.fg0))
            .child(
                div()
                    .flex_none()
                    .text_size(px(8.))
                    .child(if expanded { "▾" } else { "▸" }),
            )
            .child(div().flex_none().child(SharedString::from(i18n::t!(
                "agent.subagent_steps",
                "count" => children.len()
            ))))
            .when(!expanded, |row| {
                row.child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .font_family(ui::code_font(cx))
                        .child(latest),
                )
            })
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, _window, cx| {
                    cx.stop_propagation();
                    this.toggle_subagent_steps(index, cx);
                }),
            );
        let mut section = div().flex().flex_col().gap(px(6.)).child(header);
        if expanded {
            let mut steps = div()
                .flex()
                .flex_col()
                .gap(px(8.))
                .pl(px(10.))
                .border_l_1()
                .border_color(theme.border);
            for child in children {
                if let Some(entry) = thread.entries.get(child) {
                    steps = steps.child(self.render_entry(child, entry, color, false, cx));
                }
            }
            section = section.child(steps);
        }
        Some(section.into_any_element())
    }

    /// Push one markdown block (body + inline decorations) with link detection.
    pub(crate) fn push_markdown_text(
        &self,
        text: String,
        spans: &[markdown::Span],
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let links = self.transcript_links(&text, spans);
        let highlights =
            gpui::combine_highlights(self.md_highlights(spans), self.link_highlights(&links))
                .collect();
        self.push_selectable_with_links(text.into(), highlights, links, cx)
    }

    /// Draw markdown text into a list of blocks (GPUI elements). Each block = one selection region (M13;
    /// one per table cell), and decorations are safely combined with the selection background via `combine_highlights`. Inline code is
    /// not mono (`HighlightStyle` has no font-family), so it is shown with syn-mac color + a faint background. Quote styling follows.
    pub(crate) fn render_markdown(
        &self,
        entry_index: usize,
        text: &str,
        cx: &mut Context<Self>,
    ) -> Vec<gpui::AnyElement> {
        let theme = &self.theme;
        let blocks = self.markdown_cache.borrow_mut().parse(text);
        blocks
            .iter()
            .cloned()
            .enumerate()
            .map(|(block_index, block)| match block {
                markdown::Block::Heading { level, text, spans } => {
                    let size = self.transcript_font_sizes.1
                        + match level {
                            1 => 3.5,
                            2 => 2.0,
                            3 => 1.0,
                            _ => 0.0,
                        };
                    div()
                        .pt(px(2.))
                        .text_size(px(size))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.fg0)
                        .child(self.push_markdown_text(text, &spans, cx))
                        .into_any_element()
                }
                markdown::Block::Paragraph { text, spans } => div()
                    .child(self.push_markdown_text(text, &spans, cx))
                    .into_any_element(),
                markdown::Block::Code { lang, text } => {
                    let language = lang.as_deref().and_then(lang::LanguageId::from_name);
                    let total_lines = text.lines().count();
                    let collapsible = total_lines > CODE_COLLAPSE_MIN_LINES;
                    let expanded = self.is_code_expanded(entry_index, block_index);
                    // Long code shows only the first CODE_COLLAPSE_HEAD_LINES lines by default; the rest is toggleable.
                    let shown_text: SharedString = if !collapsible || expanded {
                        text.clone().into()
                    } else {
                        text.lines()
                            .take(CODE_COLLAPSE_HEAD_LINES)
                            .collect::<Vec<_>>()
                            .join("\n")
                            .into()
                    };
                    let highlights = self.syntax_highlights(language, shown_text.as_ref());
                    // Copy per code block (appears top-right on hover). Copies the **full text** even when collapsed.
                    // Place this at the top-right inside the block so it does not overlap the entry's ⧉ at the top-right.
                    let copy_source = text.clone();
                    let copy_button = div()
                        .id(("code-copy", entry_index * 256 + block_index))
                        .absolute()
                        .top(px(4.))
                        .right(px(4.))
                        .invisible()
                        .group_hover("code-block", |style| style.visible())
                        .size(px(22.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(px(5.))
                        .border_1()
                        .border_color(theme.border)
                        .bg(theme.bg1)
                        .font_family(ui::ui_font(cx))
                        .text_size(px(12.5))
                        .text_color(theme.fg2)
                        .cursor_pointer()
                        .hover(|style| style.text_color(theme.fg0).bg(theme.bg3))
                        .child("⧉")
                        .tooltip(Tooltip::text(
                            i18n::t!("agent.code_copy_tip"),
                            theme.clone(),
                        ))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |_this, _, _window, cx| {
                                cx.stop_propagation();
                                cx.write_to_clipboard(ClipboardItem::new_string(
                                    copy_source.clone(),
                                ));
                            }),
                        );
                    let mut card = div()
                        .relative()
                        .group("code-block")
                        .flex()
                        .flex_col()
                        .gap(px(4.))
                        .rounded(px(6.))
                        .bg(theme.bg2)
                        .border_1()
                        .border_color(theme.border)
                        .px(px(9.))
                        .py(px(7.))
                        .font_family(ui::code_font(cx))
                        .text_size(px(11.5))
                        .text_color(theme.fg0)
                        .child(self.push_selectable(shown_text, highlights, cx))
                        .child(copy_button);
                    if collapsible {
                        let hidden = total_lines.saturating_sub(CODE_COLLAPSE_HEAD_LINES);
                        let (glyph, label) = if expanded {
                            ("▾", SharedString::from(i18n::t!("agent.code_collapse")))
                        } else {
                            (
                                "▸",
                                SharedString::from(i18n::t!("agent.code_show_more", "n" => hidden)),
                            )
                        };
                        card = card.child(
                            div()
                                .id(("code-fold", entry_index * 256 + block_index))
                                .flex()
                                .items_center()
                                .gap(px(5.))
                                .pt(px(1.))
                                .cursor_pointer()
                                .text_size(px(11.))
                                .text_color(theme.fg2)
                                .child(glyph)
                                .child(label)
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(move |this, _, _window, cx| {
                                        cx.stop_propagation();
                                        this.toggle_code(entry_index, block_index, cx);
                                    }),
                                ),
                        );
                    }
                    card.into_any_element()
                }
                markdown::Block::ListItem {
                    depth,
                    marker,
                    text,
                    spans,
                } => {
                    let bullet: SharedString = match marker {
                        markdown::ListMarker::Bullet => "•".into(),
                        markdown::ListMarker::Ordered(number) => format!("{number}.").into(),
                        markdown::ListMarker::Task(true) => "☑".into(),
                        markdown::ListMarker::Task(false) => "☐".into(),
                    };
                    div()
                        .flex()
                        .gap(px(7.))
                        .pl(px(2.0 + depth as f32 * 16.0))
                        .child(div().flex_none().text_color(theme.fg2).child(bullet))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .child(self.push_markdown_text(text, &spans, cx)),
                        )
                        .into_any_element()
                }
                markdown::Block::Rule => div()
                    .my(px(2.))
                    .h(px(1.))
                    .bg(theme.border)
                    .into_any_element(),
                // The transcript is tied to the selection-region mechanism (M13), so v1 stays a text representation
                // (paths/URLs being copyable with ⌘C is more useful; inline image drawing belongs to the .md preview).
                markdown::Block::Image { source, alt } => {
                    let label: SharedString = if alt.is_empty() {
                        source.into()
                    } else {
                        format!("{alt} — {source}").into()
                    };
                    let link = (
                        0..label.len(),
                        HighlightStyle {
                            color: Some(theme.syntax.function),
                            ..Default::default()
                        },
                    );
                    div()
                        .flex()
                        .gap(px(7.))
                        .child(div().flex_none().text_color(theme.fg2).child("🖼"))
                        .child(div().flex_1().min_w_0().child(self.push_selectable(
                            label,
                            vec![link],
                            cx,
                        )))
                        .into_any_element()
                }
                markdown::Block::Table {
                    alignments,
                    head,
                    rows,
                } => self.render_markdown_table(alignments, head, rows, cx),
            })
            .collect()
    }

    /// GFM table (for transcript). Layout follows the same conventions as the `.md` preview's `render_table`
    /// (column widths by content ratio, rules = border, header bg2), but lives here because it pushes a selection region per cell.
    pub(crate) fn render_markdown_table(
        &self,
        alignments: Vec<markdown::TableAlign>,
        head: Vec<markdown::TableCell>,
        rows: Vec<Vec<markdown::TableCell>>,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let theme = &self.theme;
        let layout = markdown::table_columns(&head, &rows);
        let columns = layout.len();
        // One display-width unit → px (one ASCII char ≈ 0.75em of body size, including wrap slack).
        let unit = self.transcript_font_sizes.1 * 0.75;
        let render_row =
            |mut cells: Vec<markdown::TableCell>, header: bool, cx: &mut Context<Self>| {
                cells.resize_with(columns, || markdown::TableCell {
                    text: String::new(),
                    spans: Vec::new(),
                });
                div()
                    .flex()
                    .w_full()
                    .when(header, |row| {
                        row.bg(theme.bg2)
                            .rounded_t(px(5.))
                            .font_weight(FontWeight::SEMIBOLD)
                    })
                    .when(!header, |row| row.border_t_1().border_color(theme.border))
                    .children(cells.into_iter().zip(&layout).enumerate().map(
                        |(index, (cell, column))| {
                            let mut element = div()
                                .w(relative(column.fraction))
                                .min_w(px(column.min_units * unit + 14.))
                                .px(px(7.))
                                .py(px(4.))
                                .when(index > 0, |cell| {
                                    cell.border_l_1().border_color(theme.border)
                                });
                            element = match alignments.get(index) {
                                Some(markdown::TableAlign::Center) => element.text_center(),
                                Some(markdown::TableAlign::Right) => element.text_right(),
                                _ => element,
                            };
                            element.child(self.push_markdown_text(cell.text, &cell.spans, cx))
                        },
                    ))
            };
        div()
            .my(px(2.))
            .rounded(px(6.))
            .border_1()
            .border_color(theme.border)
            .child(render_row(head, true, cx))
            .children(
                rows.into_iter()
                    .map(|cells| render_row(cells, false, cx))
                    .collect::<Vec<_>>(),
            )
            .into_any_element()
    }

    /// Markdown inline span → GPUI highlight (theme colors; links/code use syntax colors).
    pub(crate) fn md_highlights(
        &self,
        spans: &[markdown::Span],
    ) -> Vec<(Range<usize>, HighlightStyle)> {
        let syntax = &self.theme.syntax;
        spans
            .iter()
            .map(|span| {
                let style = match &span.kind {
                    markdown::SpanKind::Strong => HighlightStyle {
                        font_weight: Some(FontWeight::BOLD),
                        ..Default::default()
                    },
                    markdown::SpanKind::Emphasis => HighlightStyle {
                        font_style: Some(gpui::FontStyle::Italic),
                        ..Default::default()
                    },
                    markdown::SpanKind::Strikethrough => HighlightStyle {
                        strikethrough: Some(gpui::StrikethroughStyle {
                            thickness: px(1.),
                            color: Some(self.theme.fg2),
                        }),
                        ..Default::default()
                    },
                    markdown::SpanKind::Code => HighlightStyle {
                        color: Some(syntax.macro_),
                        background_color: Some(self.theme.bg3),
                        ..Default::default()
                    },
                    markdown::SpanKind::Link { .. } => HighlightStyle {
                        color: Some(syntax.function),
                        underline: Some(gpui::UnderlineStyle {
                            thickness: px(1.),
                            color: Some(syntax.function),
                            wavy: false,
                        }),
                        ..Default::default()
                    },
                };
                (span.range.clone(), style)
            })
            .collect()
    }

    /// Map tree-sitter semantic kinds to the current ACP theme. Results are cached by `(language, body hash)`.
    pub(crate) fn syntax_highlights(
        &self,
        language: Option<lang::LanguageId>,
        text: &str,
    ) -> Vec<(Range<usize>, HighlightStyle)> {
        let Some(language) = language else {
            return Vec::new();
        };
        let syntax = &self.theme.syntax;
        self.syntax_cache
            .borrow_mut()
            .highlight(language, text)
            .into_iter()
            .map(|span| {
                let color = match span.kind {
                    lang::HighlightKind::Keyword | lang::HighlightKind::Heading => syntax.keyword,
                    lang::HighlightKind::Function | lang::HighlightKind::Link => syntax.function,
                    lang::HighlightKind::Type | lang::HighlightKind::Strong => syntax.type_,
                    lang::HighlightKind::String | lang::HighlightKind::Code => syntax.string,
                    lang::HighlightKind::Number => syntax.number,
                    lang::HighlightKind::Comment => syntax.comment,
                    lang::HighlightKind::Macro | lang::HighlightKind::Emphasis => syntax.macro_,
                    lang::HighlightKind::Punctuation => syntax.punctuation,
                };
                (
                    span.range,
                    HighlightStyle {
                        color: Some(color),
                        ..Default::default()
                    },
                )
            })
            .collect()
    }
}

impl AgentPanel {
    /// Whether the active thread is running (used for the Thinking live check).
    pub(crate) fn active_thread_running(&self) -> bool {
        self.threads
            .get(self.active)
            .is_some_and(|thread| thread.running)
    }

    /// Whether this Thinking entry was expanded by the user (keyed by thread.id + entry index).
    pub(crate) fn is_thought_expanded(&self, index: usize) -> bool {
        self.threads
            .get(self.active)
            .is_some_and(|thread| self.expanded_thoughts.contains(&(thread.id.clone(), index)))
    }

    /// Toggle a Thinking entry's fold/expand (header click).
    pub(crate) fn toggle_thought(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(id) = self
            .threads
            .get(self.active)
            .map(|thread| thread.id.clone())
        else {
            return;
        };
        let key = (id, index);
        if !self.expanded_thoughts.remove(&key) {
            self.expanded_thoughts.insert(key);
        }
        cx.notify();
    }

    pub(crate) fn is_input_expanded(&self, index: usize) -> bool {
        self.threads
            .get(self.active)
            .is_some_and(|thread| self.expanded_inputs.contains(&(thread.id.clone(), index)))
    }

    /// Toggle a long user input's fold/expand (top-right button or the text chip below the collapsed body).
    pub(crate) fn toggle_input(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(id) = self
            .threads
            .get(self.active)
            .map(|thread| thread.id.clone())
        else {
            return;
        };
        let key = (id, index);
        if !self.expanded_inputs.remove(&key) {
            self.expanded_inputs.insert(key);
        }
        cx.notify();
    }

    /// **Text chip** shown below a collapsed long input (`▸ Show all N lines`; not icon-only so it looks clickable).
    /// Shared by cards for human utterances and mycoder notices.
    pub(crate) fn render_input_fold_chip(
        &self,
        index: usize,
        lines: usize,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let theme = &self.theme;
        div()
            .id(("user-fold", index))
            .mt(px(6.))
            .flex()
            .items_center()
            .gap(px(4.))
            .text_size(px(11.))
            .font_weight(FontWeight::NORMAL)
            .text_color(theme.fg2)
            .cursor_pointer()
            .hover(|style| style.text_color(theme.fg0))
            .child(div().flex_none().text_size(px(8.)).child("▸"))
            .child(SharedString::from(
                i18n::t!("agent.input_expand", "n" => lines),
            ))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, _window, cx| {
                    cx.stop_propagation();
                    this.toggle_input(index, cx);
                }),
            )
            .into_any_element()
    }

    pub(crate) fn is_step_expanded(&self, index: usize) -> bool {
        self.threads
            .get(self.active)
            .is_some_and(|thread| self.expanded_steps.contains(&(thread.id.clone(), index)))
    }

    /// Toggle a tool result (⎿) fold/expand (summary line click).
    pub(crate) fn toggle_step(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(id) = self
            .threads
            .get(self.active)
            .map(|thread| thread.id.clone())
        else {
            return;
        };
        let key = (id, index);
        if !self.expanded_steps.remove(&key) {
            self.expanded_steps.insert(key);
        }
        cx.notify();
    }

    pub(crate) fn is_subagent_expanded(&self, index: usize) -> bool {
        self.threads.get(self.active).is_some_and(|thread| {
            self.expanded_subagents
                .contains(&(thread.id.clone(), index))
        })
    }

    /// Toggle a subagent step's (under a parent Step) fold/expand (O17).
    pub(crate) fn toggle_subagent_steps(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(id) = self
            .threads
            .get(self.active)
            .map(|thread| thread.id.clone())
        else {
            return;
        };
        let key = (id, index);
        if !self.expanded_subagents.remove(&key) {
            self.expanded_subagents.insert(key);
        }
        cx.notify();
    }

    pub(crate) fn is_args_expanded(&self, index: usize) -> bool {
        self.threads
            .get(self.active)
            .is_some_and(|thread| self.expanded_args.contains(&(thread.id.clone(), index)))
    }

    /// Toggle tool arguments (the ⏺ argument line) fold/expand (argument line click).
    pub(crate) fn toggle_args(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(id) = self
            .threads
            .get(self.active)
            .map(|thread| thread.id.clone())
        else {
            return;
        };
        let key = (id, index);
        if !self.expanded_args.remove(&key) {
            self.expanded_args.insert(key);
        }
        cx.notify();
    }

    pub(crate) fn is_code_expanded(&self, entry_index: usize, block_index: usize) -> bool {
        self.threads.get(self.active).is_some_and(|thread| {
            self.expanded_code
                .contains(&(thread.id.clone(), entry_index, block_index))
        })
    }

    /// Toggle a code block in an AI response fold/expand (footer line click).
    pub(crate) fn toggle_code(
        &mut self,
        entry_index: usize,
        block_index: usize,
        cx: &mut Context<Self>,
    ) {
        let Some(id) = self
            .threads
            .get(self.active)
            .map(|thread| thread.id.clone())
        else {
            return;
        };
        let key = (id, entry_index, block_index);
        if !self.expanded_code.remove(&key) {
            self.expanded_code.insert(key);
        }
        cx.notify();
    }
}

impl AgentPanel {
    /// The laid-out "viewport-top item index". Right after `scroll_to_end` / `reset`,
    /// `logical_scroll_top` is the **tail sentinel (the item count)** and is replaced with the real value at the next prepaint.
    /// Reading the sentinel as-is makes the pinned prompt judge for one frame that "the recent question is hidden above",
    /// causing it to flicker and the whole transcript to jump vertically (2026-09-17). Return the previous real value while it is the sentinel.
    pub(crate) fn transcript_top_item(&self) -> usize {
        let top_item = self.transcript_list.logical_scroll_top().item_ix;
        if top_item < self.transcript_list.item_count() {
            self.transcript_top_item_seen.set(top_item);
        }
        self.transcript_top_item_seen.get()
    }

    /// Whether `logical_scroll_top` is still the sentinel (i.e. not yet laid out).
    ///
    /// With zero items there is no top to determine, so do not wait. gpui keeps returning `item_ix = 0` for an empty list,
    /// so treating `0 >= 0` as "undetermined" would redraw every frame while an empty thread is open
    /// (on first launch on Windows this used about 90% of a core while idle, #69).
    pub(crate) fn transcript_top_item_pending(&self) -> bool {
        let item_count = self.transcript_list.item_count();
        item_count > 0 && self.transcript_list.logical_scroll_top().item_ix >= item_count
    }

    /// Number of virtual list items for the transcript. In addition to Entries, count a generating row as the last
    /// virtual item while the body is still empty (e.g. right after send). The no-thread empty state also draws one item.
    pub(crate) fn transcript_item_count(&self) -> usize {
        let Some(thread) = self.threads.get(self.active) else {
            return 1;
        };
        let tail_is_streaming = thread
            .entries
            .last()
            .is_some_and(|entry| matches!(entry, Entry::Agent(_) | Entry::Thinking(_)));
        thread.entries.len() + usize::from(thread.running && !tail_is_streaming)
    }

    pub(crate) fn reset_transcript_list(&self, scroll_to_end: bool) {
        self.transcript_list.reset(self.transcript_item_count());
        self.transcript_top_item_seen.set(0); // do not carry another thread's top position over
        if scroll_to_end {
            self.transcript_list.scroll_to_end();
        }
    }

    /// Align the previous user instruction to the viewport top from the current position.
    /// Pressing the button repeatedly walks back through the conversation by instruction.
    pub(crate) fn jump_to_previous_user_entry(&mut self, cx: &mut Context<Self>) {
        let top_item = self.transcript_list.logical_scroll_top().item_ix;
        let target = self
            .threads
            .get(self.active)
            .and_then(|thread| previous_user_entry_index(&thread.entries, top_item));
        if let Some(index) = target {
            self.transcript_list.scroll_to(ListOffset {
                item_ix: index,
                offset_in_item: px(0.),
            });
        }
        // scroll_to_top_of_item takes effect in prepaint, so update the button's target on the next draw.
        cx.notify();
    }
}

impl AgentPanel {
    /// Among files written by this Step, the first one mycoder can preview in place.
    /// Check existence once per path and cache it (discarded at turn end), so rendering does not stat every time.
    pub(crate) fn step_preview_path(&self, diffs: &[PermissionDiff]) -> Option<PathBuf> {
        diffs.iter().find_map(|diff| {
            let path = Path::new(&diff.path);
            if !path.is_absolute() || !chat_core::folder::is_previewable(path) {
                return None;
            }
            let exists = *self
                .preview_exists
                .borrow_mut()
                .entry(diff.path.clone())
                .or_insert_with(|| path.is_file());
            exists.then(|| path.to_path_buf())
        })
    }

    pub(crate) fn render_preview_chip(
        &self,
        entry_index: usize,
        path: PathBuf,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let hover_background = theme.bg3;
        let hover_text = theme.fg0;
        div().flex().pt(px(2.)).child(
            div()
                .id(("step-preview", entry_index))
                .flex()
                .items_center()
                .gap(px(5.))
                .px(px(8.))
                .py(px(2.))
                .rounded(px(5.))
                .border_1()
                .border_color(theme.border)
                .text_size(px(11.))
                .text_color(theme.fg1)
                .cursor_pointer()
                .hover(move |style| style.bg(hover_background).text_color(hover_text))
                .child("▣")
                .child(SharedString::from(i18n::t!("chat.preview")))
                .tooltip(ui::Tooltip::text(
                    SharedString::from(i18n::t!("chat.preview_tip")),
                    theme.clone(),
                ))
                .on_mouse_down(
                    gpui::MouseButton::Left,
                    cx.listener(move |_panel, _, _window, cx| {
                        // Do not bubble to transcript drag selection or the root's "focus composer".
                        cx.stop_propagation();
                        cx.emit(PanelEvent::OpenPreviewRequest { path: path.clone() });
                    }),
                ),
        )
    }
}
