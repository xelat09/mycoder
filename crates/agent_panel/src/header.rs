use super::*;

/// Ghost of a thread tab being dragged (for Chrome-style reordering, a small chip that follows the pointer).
#[derive(Clone)]
pub(crate) struct DraggedThreadTab {
    pub(crate) index: usize,
    pub(crate) name: SharedString,
    pub(crate) color: Hsla,
    pub(crate) theme: Theme,
}

impl Render for DraggedThreadTab {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .px(px(12.))
            .py(px(4.))
            .rounded(px(6.))
            .bg(self.theme.bg2)
            .border_1()
            .border_color(self.color)
            .text_size(px(12.))
            .text_color(self.theme.fg0)
            .child(self.name.clone())
    }
}

impl AgentPanel {
    /// Workbench fused header band (spec "fused header band"): thread tabs + history + ＋ +
    /// drawer (☰) + gutter (◫) + mascot + token meter (/compact chip) + full-screen button all fit
    /// in **one row**. The old meta row (status text + mascot + tokens, 52px, render_meta) was
    /// dismantled: the meter and compact moved to this band, running state (elapsed seconds, live digest) to the composer's
    /// working line, and thread state is carried by tab dots and attention surfaces. Even with overflowing tabs the band height
    /// never grows (horizontal scroll and the ☰ all-threads drawer provide the list).
    pub(crate) fn render_header_band(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let theme = self.theme.clone();
        let (shown, max) = self
            .threads
            .get(self.active)
            .map(|thread| (thread.tokens_shown, thread.tokens_max))
            .unwrap_or((0.0, 0));
        let used = shown.round().max(0.0) as u32; // display the interpolated value (count-up effect)
        let can_compact = self
            .threads
            .get(self.active)
            .is_some_and(Thread::can_compact);
        let ratio = if max == 0 {
            0.0
        } else {
            (shown / max as f32).clamp(0.0, 1.0)
        };
        let color = self.active_color();
        div()
            .flex()
            .items_stretch()
            .w_full()
            .h(px(THREAD_TABS_HEIGHT))
            .flex_none()
            .bg(theme.bg0)
            .border_b_1()
            .border_color(theme.border)
            .child(self.render_thread_tabs_strip(cx))
            // Pending work (running + queued + waiting) across threads, right after the tabs.
            .children(self.render_pending_work_chip(cx))
            // History (🕘) and New (＋) stay pinned to the right end as in the old tab row.
            .child(
                div()
                    .id("copy-thread")
                    .flex()
                    .items_center()
                    .justify_center()
                    .flex_none()
                    .w(px(30.))
                    .h_full()
                    .text_color(theme.fg2)
                    .text_size(px(13.))
                    .cursor_pointer()
                    .hover(|style| style.text_color(theme.fg0).bg(theme.bg1))
                    .child('⎘'.to_string())
                    .tooltip(Tooltip::text(i18n::t!("agent.copy_thread_tip"), theme.clone()))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, _window, cx| {
                            let markdown = this
                                .threads
                                .get(this.active)
                                .map(|thread| thread_to_markdown(&thread.entries))
                                .unwrap_or_default();
                            if !markdown.is_empty() {
                                cx.write_to_clipboard(ClipboardItem::new_string(markdown));
                            }
                        }),
                    ),
            )
            .child(
                div()
                    .id("thread-history")
                    .flex()
                    .items_center()
                    .justify_center()
                    .flex_none()
                    .w(px(30.))
                    .h_full()
                    .cursor_pointer()
                    .hover(|style| style.text_color(theme.fg0).bg(theme.bg1))
                    // Outline icon like its neighbors: the 🕘 emoji was the one solid disc in the row.
                    .child(
                        svg()
                            .path("icons/history.svg")
                            .size(px(14.))
                            .text_color(theme.fg2),
                    )
                    .tooltip(Tooltip::text(i18n::t!("agent.history_tip"), theme.clone()))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|_this, _, _window, cx| {
                            cx.emit(PanelEvent::OpenHistoryRequest)
                        }),
                    ),
            )
            .child(
                div()
                    .id("add-thread")
                    .flex()
                    .items_center()
                    .justify_center()
                    .flex_none()
                    .w(px(32.))
                    .h_full()
                    .text_color(theme.fg2)
                    .cursor_pointer()
                    .hover(|style| style.text_color(theme.fg0).bg(theme.bg1))
                    .child("＋")
                    .tooltip(Tooltip::text(
                        i18n::t!("agent.new_thread_tip", "key" => keymap_core::keystroke_label("ctrl-shift-a")),
                        theme.clone(),
                    ))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, _window, cx| this.add_thread(cx)),
                    ),
            )
            .child(self.render_drawer_toggle(cx))
            .child(self.render_gutter_toggle(cx))
            // Mascot (moved from the old meta row), small enough for the band. State (thinking/typing/
            // praying/celebrating) was already updated at the start of render().
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .px(px(4.))
                    .child(
                        self.mascot.clone().cached(
                            StyleRefinement::default()
                                .w(px(BAND_MASCOT_HEIGHT * 60.0 / 72.0))
                                .h(px(BAND_MASCOT_HEIGHT)),
                        ),
                    ),
            )
            // Tokens are always visible (a pain point with Zed+ACP) plus the /compact chip.
            .child(self.render_token_cluster(used, max, ratio, can_compact, color, cx))
            .child(self.render_full_screen_toggle(cx))
            .into_any_element()
    }

    /// Token cluster at the right end of the band (meter + n/max + /compact). Same as the right cluster of [`Self::render_meta`]
    /// (meter 48 + 6 + tokens 64 + 6 + compact 56),
    /// moved here to fit the band height.
    pub(crate) fn render_token_cluster(
        &self,
        used: u32,
        max: u32,
        ratio: f32,
        can_compact: bool,
        color: gpui::Hsla,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = self.theme.clone();
        div()
            .flex()
            .items_center()
            .gap(px(6.))
            // Keep the right cluster fixed-width. Otherwise digit count or the compact button appearing would make the cat on the left
            // jump sideways for a frame, forcing a relayout of the whole parent surface, so reserve all slots at all times.
            .w(px(180.))
            .flex_none()
            .child(
                div()
                    .w(px(48.))
                    .h(px(4.))
                    .rounded(px(2.))
                    .bg(theme.bg3)
                    .overflow_hidden()
                    .child(div().h_full().w(px(48.0 * ratio)).bg(color)),
            )
            .child(
                div()
                    .w(px(64.))
                    .flex_none()
                    .text_size(px(10.5))
                    .text_color(theme.fg2)
                    .font_family(ui::code_font(cx))
                    .child(format!("{}/{}", human_tokens(used), human_tokens(max))),
            )
            // Compact (/compact) button: **always** right next to the tokens. While working, pressing queues it
            // (same as composer send). Disabled for threads with no conversation (faint, no cursor).
            .child({
                let theme = theme.clone();
                let tip = if !can_compact {
                    i18n::t!("agent.compact_none_tip")
                } else if self
                    .threads
                    .get(self.active)
                    .is_some_and(|thread| thread.running)
                {
                    i18n::t!("agent.compact_queued_tip")
                } else {
                    i18n::t!("agent.compact_tip")
                };
                div()
                    .id("compact-context")
                    .flex()
                    .items_center()
                    .justify_center()
                    .flex_none()
                    .w(px(56.))
                    .h(px(18.))
                    .rounded(px(5.))
                    .border_1()
                    .border_color(theme.border)
                    .text_size(px(10.5))
                    .text_color(if can_compact { theme.fg1 } else { theme.fg2 })
                    .font_family(ui::code_font(cx))
                    .child(SharedString::from(i18n::t!("agent.compact")))
                    .tooltip(Tooltip::text(tip, theme.clone()))
                    .when(can_compact, |chip| {
                        chip.cursor_pointer()
                            .hover(|style| style.bg(theme.bg3).text_color(theme.fg0))
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, _, _window, cx| this.compact_context(cx)),
                            )
                    })
                    .into_any_element()
            })
    }

    /// All-threads drawer (☰, successor to the old List view). Opens over the area below the band and lists all threads with
    /// state dot + agent badge + name + digest. Row actions (switch / rename /
    /// close / right-click menu / drag reorder) are the same as tabs. Even when open, the band height
    /// does not change (absolute positioning, spec "the drawer is a full thread surface").
    pub(crate) fn render_drawer_toggle(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme.clone();
        div()
            .id("drawer-toggle")
            .group("drawer-toggle")
            .flex()
            .items_center()
            .justify_center()
            .flex_none()
            .w(px(28.))
            .h_full()
            .cursor_pointer()
            .hover(|style| style.bg(theme.bg1))
            .when(self.drawer_open, |element| element.bg(theme.bg1))
            .child(
                svg()
                    .path("icons/list.svg")
                    .size(px(14.))
                    .text_color(theme.fg2)
                    .group_hover("drawer-toggle", |style| style.text_color(theme.fg0)),
            )
            .tooltip(Tooltip::text(i18n::t!("agent.drawer_tip"), theme.clone()))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _window, cx| {
                    cx.stop_propagation(); // do not bubble to the root (which closes on outside click)
                    this.drawer_open = !this.drawer_open;
                    cx.notify();
                }),
            )
    }

    /// Work gutter (◫) toggle. Flip the open state immediately (in a narrow pane, render's width check
    /// auto-collapses it, so the toggle stores the intent "show it when the pane widens next").
    pub(crate) fn render_gutter_toggle(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme.clone();
        div()
            .id("gutter-toggle")
            .group("gutter-toggle")
            .flex()
            .items_center()
            .justify_center()
            .flex_none()
            .w(px(28.))
            .h_full()
            .cursor_pointer()
            .hover(|style| style.bg(theme.bg1))
            .when(self.gutter_open, |element| element.bg(theme.bg1))
            .child(
                svg()
                    .path("icons/columns-2.svg")
                    .size(px(14.))
                    .text_color(theme.fg2)
                    .group_hover("gutter-toggle", |style| style.text_color(theme.fg0)),
            )
            .tooltip(Tooltip::text(i18n::t!("agent.gutter_tip"), theme.clone()))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _window, cx| {
                    cx.stop_propagation();
                    this.gutter_open = !this.gutter_open;
                    cx.notify();
                }),
            )
    }

    pub(crate) fn render_thread_tabs_strip(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme.clone();
        let active = self.active;
        div()
            .id("thread-tabs-scroll")
            .flex()
            .items_stretch()
            .flex_1()
            .min_w_0()
            .h_full()
            .overflow_x_scroll()
            .track_scroll(&self.tabs_scroll)
            .children(self.threads.iter().enumerate().map(|(index, thread)| {
                        let is_active = index == active;
                        let color = thread.color;
                        let drop_highlight = theme.bg2;
                        let tab_name = thread.name.clone();
                        let activity = thread.activity();
                        let state_layers = thread_state_layers(
                            format!("thread-tab-state-{index}"),
                            &theme,
                            color,
                            activity,
                            thread
                                .done_at
                                .is_some_and(|at| at.elapsed() < attention::FINISH_FLASH),
                            StateEdge::Top,
                            self.window_active && !cx.reduce_motion(),
                        );
                        div()
                            .id(("thread-tab", index))
                            .relative()
                            .overflow_hidden()
                            .flex()
                            .flex_col()
                            .flex_none() // do not shrink in the scroll area; keep natural width (overflow and scroll when the count grows)
                            .h_full()
                            .border_r_1()
                            .border_color(theme.border)
                            .cursor_pointer()
                            // Zed-style instant hover (bg1). Active is always bg1. The id guarantees hover redraws.
                            .hover(|style| style.bg(theme.bg1))
                            .when(is_active, |element| element.bg(theme.bg1))
                            // Active thread tab top line = thread color (UI-SPEC §6)
                            .child(div().h(px(2.)).w_full().bg(if is_active {
                                color
                            } else {
                                theme.bg0
                            }))
                            .children(state_layers)
                            .child(
                                div()
                                    .flex_1()
                                    .flex()
                                    .items_center()
                                    .gap(px(6.))
                                    .px(px(10.))
                                    .text_size(px(12.))
                                    .text_color(if is_active || wants_attention(activity) {
                                        theme.fg0
                                    } else if activity == ThreadActivity::Idle {
                                        theme.fg2
                                    } else {
                                        theme.fg1
                                    })
                                    .when(wants_attention(activity), |element| {
                                        element.font_weight(FontWeight::BOLD)
                                    })
                                    .child(activity_dot(
                                        ("thtab-dot", index),
                                        8.0,
                                        color,
                                        thread.activity(),
                                    ))
                                    // Which agent is speaking (Claude/Codex…) shown as an icon (same stock as the settings screen).
                                    .child(agent_badge(&thread.agent, 14.0))
                                    .child(thread.name.clone())
                                    // × close (even the last tab can be closed → empty state). Do not propagate the click to tab switching.
                                    .child(
                                        div()
                                            .id(("thtab-close", index))
                                            .flex_none()
                                            .px(px(3.))
                                            .rounded(px(4.))
                                            .text_color(theme.fg2)
                                            .cursor_pointer()
                                            .hover(|style| {
                                                style.text_color(theme.fg0).bg(theme.bg2)
                                            })
                                            .child("×")
                                            .tooltip(Tooltip::text(
                                                i18n::t!("agent.close_thread_tip", "key" => keymap_core::keystroke_label("ctrl-w")),
                                                theme.clone(),
                                            ))
                                            .on_mouse_down(
                                                MouseButton::Left,
                                                cx.listener(move |this, _, _window, cx| {
                                                    cx.stop_propagation();
                                                    this.remove_thread(index, cx);
                                                }),
                                            ),
                                    ),
                            )
                            // Single click = switch / double click = rename modal (#4). Detection uses on_mouse_down, which fires on press,
                            // because the 2px threshold of the co-located on_drag swallows synthesized clicks,
                            // so going through on_click would miss double clicks (div.rs's pending_mouse_down).
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                                    if this
                                        .renaming
                                        .as_ref()
                                        .is_some_and(|(editing, _)| *editing == index)
                                    {
                                        return; // while renaming, do not switch or move focus on click (do not disturb typing)
                                    }
                                    if event.click_count == 2 {
                                        this.start_rename(index, window, cx);
                                        return; // do not move focus to the composer when starting a rename
                                    }
                                    this.switch_thread(index, cx);
                                    this.mark_thread_viewed(index, cx); // deliberately opened = seen
                                    this.focus_composer(window, cx); // focus the composer so ⌘W affects the Agent
                                }),
                            )
                            // Right-click = thread menu (Rename / Continue in a new session / Close, O15).
                            .on_mouse_down(
                                MouseButton::Right,
                                cx.listener(move |this, event: &MouseDownEvent, _window, cx| {
                                    cx.stop_propagation();
                                    this.open_thread_menu(index, event.position, cx);
                                }),
                            )
                            // Tooltip = digest (spec "live thread digests", grasp state without switching)
                            // plus the rename hint (double-click).
                            .tooltip(Tooltip::text(
                                SharedString::from(format!(
                                    "{}\n{}",
                                    thread.digest_line(),
                                    i18n::t!("agent.rename_thread_tip")
                                )),
                                theme.clone(),
                            ))
                            // Chrome-style drag reorder: grab a tab and release it over another to swap their order.
                            .on_drag(
                                DraggedThreadTab {
                                    index,
                                    name: tab_name,
                                    color,
                                    theme: theme.clone(),
                                },
                                |dragged, _offset, _window, cx| cx.new(|_| dragged.clone()),
                            )
                            .drag_over::<DraggedThreadTab>(move |style, _dragged, _window, _cx| {
                                style.bg(drop_highlight)
                            })
                            .on_drop(cx.listener(
                                move |this, dragged: &DraggedThreadTab, _window, cx| {
                                    this.move_thread(dragged.index, index, cx);
                                },
                            ))
                    }))
    }

    /// Drawer (☰) body: rows for all threads (state dot + agent badge + name + digest +
    /// ×). The old render_thread_list rows moved to an absolutely positioned overlay. Actions are the same as tabs
    /// (switch / double-click rename / × close / right-click menu / drag reorder).
    /// Draw nothing while hidden (do not move the band or the surface below at all).
    pub(crate) fn render_drawer(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let theme = self.theme.clone();
        let active = self.active;
        let rows = self.threads.iter().enumerate().map(|(index, thread)| {
            let is_active = index == active;
            let color = thread.color;
            let group_name = SharedString::from(format!("drawer-row-{index}"));
            let activity = thread.activity();
            let state_layers = thread_state_layers(
                format!("drawer-row-state-{index}"),
                &theme,
                color,
                activity,
                thread
                    .done_at
                    .is_some_and(|at| at.elapsed() < attention::FINISH_FLASH),
                StateEdge::Left,
                self.window_active && !cx.reduce_motion(),
            );
            let digest = thread.digest_line();
            div()
                .id(("drawer-row", index))
                .relative()
                .overflow_hidden()
                .group(group_name.clone())
                .flex()
                .items_center()
                .gap(px(7.))
                .h(px(28.))
                .px(px(8.))
                .rounded(px(5.))
                .cursor_pointer()
                .when(is_active, |element| element.bg(theme.bg3))
                .hover(|style| style.bg(theme.bg3))
                .children(state_layers)
                // Active row's left 2px = thread color (per UI-SPEC's selection bar, same as demo B's wdRow).
                .child(div().w(px(2.)).h(px(16.)).rounded(px(1.)).flex_none().bg(
                    if is_active { color } else { theme.bg0 },
                ))
                .child(activity_dot(("drawer-dot", index), 8.0, color, activity))
                .child(agent_badge(&thread.agent, 14.0))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_size(px(12.))
                        .text_color(if is_active || wants_attention(activity) {
                            theme.fg0
                        } else if activity == ThreadActivity::Idle {
                            theme.fg2
                        } else {
                            theme.fg1
                        })
                        .when(wants_attention(activity), |element| {
                            element.font_weight(FontWeight::BOLD)
                        })
                        .child(thread.name.clone()),
                )
                // Digest on the right in one line (same as demo B's wdRow; the row never grows even if long).
                .child(
                    div()
                        .flex_none()
                        .max_w(px(180.))
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_size(px(10.))
                        .text_color(theme.fg2)
                        .child(digest),
                )
                .child(
                    div()
                        .id(("drawer-close", index))
                        .flex_none()
                        .px(px(3.))
                        .rounded(px(4.))
                        .text_color(theme.fg2)
                        .invisible()
                        .group_hover(group_name.clone(), |style| style.visible())
                        .cursor_pointer()
                        .hover(|style| style.text_color(theme.fg0).bg(theme.bg2))
                        .child("×")
                        .tooltip(Tooltip::text(
                            i18n::t!("agent.close_thread_tip", "key" => keymap_core::keystroke_label("ctrl-w")),
                            theme.clone(),
                        ))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, _, _window, cx| {
                                cx.stop_propagation(); // keep the drawer open (so another row can also be acted on)
                                this.remove_thread(index, cx);
                            }),
                        ),
                )
                // Single click = switch + close drawer / double click = rename (keep it open).
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                        if event.click_count == 2 {
                            this.start_rename(index, window, cx);
                            return;
                        }
                        this.drawer_open = false;
                        this.switch_thread(index, cx);
                        this.mark_thread_viewed(index, cx);
                        this.focus_composer(window, cx);
                    }),
                )
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(move |this, event: &MouseDownEvent, _window, cx| {
                        cx.stop_propagation();
                        this.open_thread_menu(index, event.position, cx);
                    }),
                )
                // Chrome-style drag reorder (same as tabs; the selection follows the moved thread).
                .on_drag(
                    DraggedThreadTab {
                        index,
                        name: thread.name.clone(),
                        color,
                        theme: theme.clone(),
                    },
                    |dragged, _offset, _window, cx| cx.new(|_| dragged.clone()),
                )
                .drag_over::<DraggedThreadTab>(move |style, _dragged, _window, _cx| {
                    style.bg(theme.bg2)
                })
                .on_drop(cx.listener(
                    move |this, dragged: &DraggedThreadTab, _window, cx| {
                        this.move_thread(dragged.index, index, cx);
                    },
                ))
        });
        // Do not leak presses inside the drawer to the outside (root's focus-composer = toggle handling).
        // The row's own handler runs first and explicitly sets drawer_open = false only when switching.
        div()
            .id("thread-drawer")
            .absolute()
            .left_0()
            .right_0()
            .top(px(THREAD_TABS_HEIGHT))
            .flex_none()
            .max_h(px(300.))
            .overflow_y_scroll()
            .track_scroll(&self.thread_list_scroll)
            .bg(theme.bg0)
            .border_1()
            .border_t_0()
            .border_color(theme.border)
            .rounded_b(px(10.))
            .p(px(4.))
            // If the pointer is over this surface, send PageUp / ⌃↑ etc. to the list rather than the transcript.
            .on_hover(cx.listener(|this, hovered: &bool, _window, cx| {
                this.thread_list_hovered = *hovered;
                cx.notify();
            }))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .relative()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .children(rows)
                    .child(ui::scrollbar(
                        "thread-drawer-scrollbar",
                        ui::ScrollTarget::Div(self.thread_list_scroll.clone()),
                        &self.thread_list_scrollbar,
                        &theme,
                        window,
                    )),
            )
            .into_any_element()
    }

    /// ⤢ = full-screen AI panel (same as ⌘⇧⏎). Do not hide this entry point behind a keybinding only;
    /// people who "vibe code without looking at files" need it visible. The actual switch is done by workspace (layout owner).
    pub(crate) fn render_full_screen_toggle(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme.clone();
        div()
            .id("agent-fullscreen")
            .group("agent-fullscreen")
            .flex()
            .items_center()
            .justify_center()
            .flex_none()
            .w(px(28.))
            .h_full()
            .cursor_pointer()
            .hover(|style| style.bg(theme.bg1))
            .child(
                svg()
                    .path("icons/maximize.svg")
                    .size(px(14.))
                    .text_color(theme.fg2)
                    .group_hover("agent-fullscreen", |style| style.text_color(theme.fg0)),
            )
            .tooltip(Tooltip::text(
                i18n::t!("agent.full_screen_tip", "key" => keymap_core::keystroke_label("ctrl-shift-enter")),
                theme.clone(),
            ))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|_this, _, _window, cx| cx.emit(PanelEvent::ToggleFullScreenRequest)),
            )
    }

    pub(crate) fn current_mascot_motion(&self) -> MascotMotion {
        if cfg!(debug_assertions) {
            if let Ok(value) = std::env::var("MYCODER_MASCOT") {
                if let Some(motion) = match value.as_str() {
                    "plead" => Some(MascotMotion::Plead),
                    "worry" => Some(MascotMotion::Worry),
                    "typing" => Some(MascotMotion::Typing),
                    "think" => Some(MascotMotion::Think),
                    "celebrate" => Some(MascotMotion::Celebrate),
                    "idle" => Some(MascotMotion::Idle),
                    _ => None,
                } {
                    return motion;
                }
            }
        }
        let Some(thread) = self.threads.get(self.active) else {
            return MascotMotion::Idle;
        };
        if let Some(pending) = thread.pending_permission.as_ref() {
            return if pending.since.elapsed().as_secs() >= 15 {
                MascotMotion::Worry
            } else {
                MascotMotion::Plead
            };
        }
        if thread.running {
            return if thread
                .entries
                .last()
                .is_some_and(|entry| matches!(entry, Entry::Thinking(_)))
            {
                MascotMotion::Think
            } else {
                MascotMotion::Typing
            };
        }
        if self.celebrating {
            MascotMotion::Celebrate
        } else {
            MascotMotion::Idle
        }
    }
}
