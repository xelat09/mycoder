//! Notification history (bell, O13, H02).
//!
//! Agent events (completed / interrupted / failed / awaiting approval / awaiting a question) are announced with toasts (which vanish after a few seconds) and
//! OS notifications (only when you are not looking). Since neither can be reviewed later, we keep a **history** for this window.
//!
//! - The titlebar bell (number of threads not yet seen) → list (newest first). Clicking a row jumps to that thread and marks it read.
//! - ● / ○ at the right of a row marks read / unread. "Mark all read" in the header.
//! - **Automatically read once seen** (UI-SPEC §8): viewing a thread marks its items read and also withdraws
//!   its OS notifications. Events from the thread currently being viewed are stored as read.
//! - Keeps only the newest [`INBOX_LIMIT`] items per window, for the current session only (cleared on restart).
//! - Does not keep events from muted threads (same as toasts and OS notifications).
//!
//! Counting goes through the same single entry point as OS notifications, `post_agent_notification` (both projects and Chat use it).

use crate::workspace::*;
use gpui::WeakEntity;

/// Number of items kept per window.
pub(crate) const INBOX_LIMIT: usize = 100;
const POPOVER_WIDTH: f32 = 380.;

/// One history item.
pub(crate) struct InboxItem {
    /// What happened (e.g. "Done: thread name"; same as the OS notification title).
    pub(crate) title: SharedString,
    /// Where and what (e.g. "Project — last message"; same as the OS notification body).
    pub(crate) body: SharedString,
    /// Thread color (for identification).
    color: Hsla,
    at_ms: i64,
    pub(crate) unread: bool,
    panel: WeakEntity<AgentPanel>,
    thread_id: SharedString,
}

/// State while the list is open (focus that receives Esc, and where to return focus after closing).
pub(crate) struct InboxPopoverState {
    focus: FocusHandle,
    previous_focus: Option<FocusHandle>,
}

/// Adds one item to the history (dropping the oldest).
pub(crate) fn push_inbox_item(items: &mut Vec<InboxItem>, item: InboxItem) {
    items.push(item);
    if items.len() > INBOX_LIMIT {
        let overflow = items.len() - INBOX_LIMIT;
        items.drain(..overflow);
    }
}

impl Workspace {
    /// Records an agent event in the history (from `post_agent_notification`; not called for muted threads).
    pub(crate) fn record_inbox(
        &mut self,
        title: String,
        body: String,
        panel: &Entity<AgentPanel>,
        thread_id: &SharedString,
        cx: &mut Context<Self>,
    ) {
        let color = panel
            .read(cx)
            .thread_color_by_id(thread_id)
            .unwrap_or(self.theme.fg2);
        // Events from the thread currently being viewed have already been seen.
        let unread = !panel.read(cx).is_thread_on_screen(thread_id);
        push_inbox_item(
            &mut self.notifications.inbox,
            InboxItem {
                title: title.into(),
                body: body.into(),
                color,
                at_ms: agent_panel::now_unix_ms(),
                unread,
                panel: panel.downgrade(),
                thread_id: thread_id.clone(),
            },
        );
        cx.notify();
    }

    /// Viewed a thread: marks its items read and withdraws any remaining OS notifications for it.
    pub(crate) fn mark_thread_notifications_read(
        &mut self,
        panel: &Entity<AgentPanel>,
        thread_id: &SharedString,
        cx: &mut Context<Self>,
    ) {
        let weak = panel.downgrade();
        let mut changed = false;
        for item in &mut self.notifications.inbox {
            if item.unread && item.thread_id == *thread_id && item.panel == weak {
                item.unread = false;
                changed = true;
            }
        }
        if changed {
            cx.dismiss_system_notification(
                super::system_notifications::notification_tag(thread_id).as_ref(),
            )
            .detach();
            cx.notify();
        }
    }

    /// Number of threads not yet seen (the bell's number). Counts as 1 no matter how many events a thread has.
    pub(crate) fn inbox_unread_count(&self) -> usize {
        self.notifications
            .inbox
            .iter()
            .filter(|item| item.unread)
            .map(|item| (item.panel.entity_id(), &item.thread_id))
            .collect::<std::collections::HashSet<_>>()
            .len()
    }

    /// Marks all items of that thread as read. Since we count threads, marking just one item read does not reduce the number.
    fn mark_inbox_thread_items_read(
        &mut self,
        panel: &WeakEntity<AgentPanel>,
        thread_id: &SharedString,
    ) {
        for item in &mut self.notifications.inbox {
            if item.panel == *panel && item.thread_id == *thread_id {
                item.unread = false;
            }
        }
    }

    /// Palette "Notifications: Open history" / bell: open the list (close it if already open).
    pub(crate) fn toggle_inbox(
        &mut self,
        _: &ShowInbox,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.overlays.inbox.is_some() {
            self.close_inbox(window, cx);
            return;
        }
        let previous_focus = window.focused(cx);
        let focus = cx.focus_handle();
        focus.focus(window, cx);
        self.overlays.inbox = Some(InboxPopoverState {
            focus,
            previous_focus,
        });
        cx.notify();
    }

    fn close_inbox(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(state) = self.overlays.inbox.take() else {
            return;
        };
        if let Some(previous) = state.previous_focus {
            window.focus(&previous, cx);
        }
        cx.notify();
    }

    /// Clicked a row: mark read and jump to that thread (if the thread is closed, just mark read).
    fn open_inbox_item(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(item) = self.notifications.inbox.get(index) else {
            return;
        };
        let (panel, thread_id) = (item.panel.clone(), item.thread_id.clone());
        self.mark_inbox_thread_items_read(&panel, &thread_id);
        self.close_inbox(window, cx);
        self.jump_to_notified_thread(&panel, &thread_id, window, cx);
    }

    /// Row's ● / ○: marking read also clears that thread's unconfirmed state (no two kinds of unread).
    /// Marking unread only affects this row; a cleared unconfirmed state does not come back.
    fn toggle_inbox_item_read(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(item) = self.notifications.inbox.get_mut(index) else {
            return;
        };
        if !item.unread {
            item.unread = true;
            cx.notify();
            return;
        }
        let (panel, thread_id) = (item.panel.clone(), item.thread_id.clone());
        self.mark_inbox_thread_items_read(&panel, &thread_id);
        cx.dismiss_system_notification(
            super::system_notifications::notification_tag(&thread_id).as_ref(),
        )
        .detach();
        if let Some(panel) = panel.upgrade() {
            panel.update(cx, |panel, cx| {
                panel.mark_thread_viewed_by_id(&thread_id, cx);
            });
        }
        cx.notify();
    }

    /// "Mark all read": clears notifications and unconfirmed items across all workspaces and Chat. Items awaiting your reply remain until answered.
    fn mark_inbox_read(&mut self, cx: &mut Context<Self>) {
        for item in &mut self.notifications.inbox {
            if item.unread {
                item.unread = false;
                cx.dismiss_system_notification(
                    super::system_notifications::notification_tag(&item.thread_id).as_ref(),
                )
                .detach();
            }
        }
        let panels: Vec<_> = self
            .project_sessions
            .sessions()
            .flat_map(|session| session.fleet_agents.iter().cloned())
            .chain(self.chat_panel())
            .collect();
        for panel in panels {
            panel.update(cx, |panel, cx| panel.mark_all_done_seen(cx));
        }
        cx.notify();
    }

    fn on_inbox_key_down(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if event.keystroke.key.as_str() == "escape" {
            self.close_inbox(window, cx);
        }
    }

    /// Titlebar bell. Shows the number of unseen threads (neutral face, no identity colors).
    pub(crate) fn render_inbox_bell(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme.clone();
        let unread = self.inbox_unread_count();
        let tip = if unread > 0 {
            i18n::t!("inbox.bell_tip_unread", "count" => unread)
        } else {
            i18n::t!("inbox.bell_tip")
        };
        let open = self.overlays.inbox.is_some();
        self.chrome_icon_button(
            "titlebar-inbox",
            "icons/bell.svg",
            tip,
            if unread > 0 || open {
                theme.fg0
            } else {
                theme.fg2
            },
            open,
        )
        .relative()
        .when(unread > 0, |bell| {
            bell.child(
                div()
                    .absolute()
                    .top(px(1.))
                    .right(px(1.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .min_w(px(14.))
                    .h(px(14.))
                    .px(px(3.))
                    .rounded(px(7.))
                    .bg(theme.fg0)
                    .text_size(px(9.5))
                    .line_height(px(14.))
                    .font_weight(FontWeight::BOLD)
                    .text_color(theme.bg0)
                    .child(SharedString::from(super::attention::badge_label(unread))),
            )
        })
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(|this, _, window, cx| {
                cx.stop_propagation(); // don't trigger titlebar dragging
                this.toggle_inbox(&ShowInbox, window, cx);
            }),
        )
    }

    /// History list (popover hung from the bottom-right of the titlebar).
    pub(crate) fn render_inbox(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let state = self.overlays.inbox.as_ref()?;
        let theme = self.theme.clone();
        // Unconfirmed items can remain even when the bell is 0 (e.g. after history was cleared by a restart).
        let can_mark_read = self.inbox_unread_count() > 0 || self.attention_totals(cx).unread > 0;
        let header = div()
            .flex()
            .items_center()
            .gap(px(8.))
            .px(px(12.))
            .py(px(8.))
            .border_b_1()
            .border_color(theme.border)
            .child(
                div()
                    .flex_1()
                    .text_size(px(12.))
                    .text_color(theme.fg0)
                    .child(SharedString::from(i18n::t!("inbox.title"))),
            )
            .when(can_mark_read, |header| {
                header.child(
                    div()
                        .id("inbox-mark-all-read")
                        .px(px(7.))
                        .py(px(2.))
                        .rounded(px(4.))
                        .border_1()
                        .border_color(theme.border)
                        .text_size(px(10.5))
                        .text_color(theme.fg1)
                        .cursor_pointer()
                        .hover(|style| style.bg(theme.bg3).text_color(theme.fg0))
                        .child(SharedString::from(i18n::t!("inbox.mark_all_read")))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _, _window, cx| {
                                cx.stop_propagation();
                                this.mark_inbox_read(cx);
                            }),
                        ),
                )
            });

        let mut list = div()
            .id("inbox-list")
            .flex()
            .flex_col()
            .max_h(px(440.))
            .overflow_y_scroll();
        if self.notifications.inbox.is_empty() {
            list = list.child(
                div()
                    .px(px(12.))
                    .py(px(16.))
                    .text_size(px(11.5))
                    .text_color(theme.fg2)
                    .child(SharedString::from(i18n::t!("inbox.empty"))),
            );
        }
        for (index, item) in self.notifications.inbox.iter().enumerate().rev() {
            let unread = item.unread;
            list = list.child(
                div()
                    .id(("inbox-item", index))
                    .flex()
                    .items_start()
                    .gap(px(8.))
                    .px(px(12.))
                    .py(px(7.))
                    .cursor_pointer()
                    .hover(|style| style.bg(theme.bg3))
                    // Thread color (for identification).
                    .child(
                        div()
                            .flex_none()
                            .mt(px(4.))
                            .size(px(8.))
                            .rounded_full()
                            .bg(item.color),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(2.))
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .text_color(if unread { theme.fg0 } else { theme.fg1 })
                                    .when(unread, |title| {
                                        title.font_weight(gpui::FontWeight::SEMIBOLD)
                                    })
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .child(item.title.clone()),
                            )
                            .when(!item.body.is_empty(), |text| {
                                text.child(
                                    div()
                                        .text_size(px(11.))
                                        .text_color(theme.fg2)
                                        .line_clamp(2)
                                        .child(item.body.clone()),
                                )
                            }),
                    )
                    .child(
                        div()
                            .flex_none()
                            .text_size(px(10.5))
                            .text_color(theme.fg2)
                            .child(agent_panel::relative_time_label(item.at_ms)),
                    )
                    // Unread ● / read ○ (click to toggle). Color is neutral.
                    .child(
                        div()
                            .id(("inbox-item-read", index))
                            .flex_none()
                            .size(px(16.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(px(4.))
                            .hover(|style| style.bg(theme.bg2))
                            .child(
                                div()
                                    .size(px(7.))
                                    .rounded_full()
                                    .border_1()
                                    .border_color(theme.fg2)
                                    .when(unread, |dot| dot.bg(theme.fg1)),
                            )
                            .tooltip(Tooltip::text(
                                if unread {
                                    i18n::t!("inbox.mark_read")
                                } else {
                                    i18n::t!("inbox.mark_unread")
                                },
                                theme.clone(),
                            ))
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |this, _, _window, cx| {
                                    cx.stop_propagation();
                                    this.toggle_inbox_item_read(index, cx);
                                }),
                            ),
                    )
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, window, cx| {
                            cx.stop_propagation();
                            this.open_inbox_item(index, window, cx);
                        }),
                    ),
            );
        }
        let footer = div()
            .px(px(12.))
            .py(px(6.))
            .border_t_1()
            .border_color(theme.border)
            .text_size(px(10.))
            .text_color(theme.fg2)
            .child(SharedString::from(
                i18n::t!("inbox.note", "count" => INBOX_LIMIT),
            ));
        let card = div()
            .absolute()
            .top(px(TITLEBAR_HEIGHT + 4.))
            .right(px(8.))
            .w(px(POPOVER_WIDTH))
            .flex()
            .flex_col()
            .bg(theme.bg2)
            .border_1()
            .border_color(theme.border)
            .rounded(px(8.))
            .overflow_hidden()
            .shadow(vec![gpui::BoxShadow::new(
                px(0.),
                px(6.),
                gpui::hsla(0., 0., 0., 0.4),
            )
            .blur_radius(px(16.))])
            .track_focus(&state.focus)
            .on_key_down(cx.listener(Self::on_inbox_key_down))
            // Don't let clicks inside the card propagate to the background's "close".
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(header)
            .child(list)
            .child(footer);
        // Transparent background (click outside to close).
        Some(
            div()
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, window, cx| this.close_inbox(window, cx)),
                )
                .child(card)
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_inbox_keeps_only_the_newest_items() {
        let mut items = Vec::new();
        for number in 0..(INBOX_LIMIT + 5) {
            push_inbox_item(
                &mut items,
                InboxItem {
                    title: SharedString::from(format!("Done: {number}")),
                    body: SharedString::default(),
                    color: gpui::hsla(0., 0., 0., 1.),
                    at_ms: number as i64,
                    unread: true,
                    panel: WeakEntity::new_invalid(),
                    thread_id: SharedString::default(),
                },
            );
        }
        assert_eq!(items.len(), INBOX_LIMIT);
        assert_eq!(items[0].title.as_ref(), "Done: 5", "Drops the oldest");
    }

    /// Automatically clears on view: only that thread's notifications become read, and events from the currently viewed thread are stored as read.
    #[gpui::test]
    fn viewing_a_thread_reads_only_its_own_notifications(cx: &mut gpui::TestAppContext) {
        use super::super::system_notifications::AgentAlert;
        let root = std::env::temp_dir().join(format!("mycoder_inbox_view_{}", std::process::id()));
        std::fs::remove_dir_all(&root).ok();
        let project = root.join("project");
        std::fs::create_dir_all(&project).expect("Could not create working folder");
        let settings_path = root.join("settings.json");
        std::fs::write(
            &settings_path,
            r#"{"onboarded":true,"agent_prewarm":false,"system_notifications":false}"#,
        )
        .expect("Could not write settings");
        cx.update(|cx| {
            settings::init(Some(settings_path), None, cx);
        });
        let (workspace, cx) = cx.add_window_view(|_window, cx| {
            Workspace::new(vec![project.clone()], Theme::dark(), None, cx)
        });
        let panel = workspace.read_with(cx, |workspace, _| {
            workspace.active_session().agent_panel.clone()
        });
        panel.update(cx, |panel, cx| {
            panel.new_thread(cx);
            panel.new_thread(cx);
        });
        let id_of = |index: usize, cx: &mut gpui::VisualTestContext| {
            panel
                .read_with(cx, |panel, _| panel.thread_id(index))
                .expect("Has a thread")
        };
        let (first, second) = (id_of(0, cx), id_of(1, cx));
        let name = SharedString::from("parser");
        workspace.update_in(cx, |workspace, _window, cx| {
            for thread in [&first, &second] {
                workspace.post_agent_notification(
                    AgentAlert::Done,
                    &panel,
                    thread,
                    &name,
                    "mycoder",
                    "Fixed it",
                    false,
                    cx,
                );
            }
            assert_eq!(workspace.inbox_unread_count(), 2);
        });
        panel.update(cx, |panel, cx| panel.mark_thread_viewed(0, cx));
        cx.run_until_parked();
        workspace.read_with(cx, |workspace, _| {
            assert_eq!(
                workspace.inbox_unread_count(),
                1,
                "Only the viewed thread is cleared"
            );
            let remaining = workspace
                .notifications
                .inbox
                .iter()
                .find(|item| item.unread)
                .expect("Still present");
            assert_eq!(remaining.thread_id, second);
        });
        std::fs::remove_dir_all(&root).ok();
    }

    #[gpui::test]
    fn agent_alerts_stay_in_the_inbox_until_read(cx: &mut gpui::TestAppContext) {
        use super::super::system_notifications::AgentAlert;
        let root = std::env::temp_dir().join(format!("mycoder_inbox_{}", std::process::id()));
        std::fs::remove_dir_all(&root).ok();
        let project = root.join("project");
        std::fs::create_dir_all(&project).expect("Could not create working folder");
        let settings_path = root.join("settings.json");
        std::fs::write(
            &settings_path,
            r#"{"onboarded":true,"agent_prewarm":false,"system_notifications":false}"#,
        )
        .expect("Could not write settings");
        cx.update(|cx| {
            settings::init(Some(settings_path), None, cx);
        });
        let (workspace, cx) = cx.add_window_view(|_window, cx| {
            Workspace::new(vec![project.clone()], Theme::dark(), None, cx)
        });
        let panel = workspace.read_with(cx, |workspace, _| {
            workspace.active_session().agent_panel.clone()
        });
        if panel.read_with(cx, |panel, _| panel.thread_id(0)).is_none() {
            panel.update(cx, |panel, cx| panel.new_thread(cx));
        }
        let thread_id = panel
            .read_with(cx, |panel, _| panel.thread_id(0))
            .expect("Has a thread");
        let name = SharedString::from("parser");
        workspace.update_in(cx, |workspace, window, cx| {
            // Events stay in the history even with OS notifications disabled or while you are watching. Muted threads are not kept.
            workspace.post_agent_notification(
                AgentAlert::Done,
                &panel,
                &thread_id,
                &name,
                "mycoder",
                "Fixed it",
                false,
                cx,
            );
            workspace.post_agent_notification(
                AgentAlert::Permission,
                &panel,
                &thread_id,
                &name,
                "mycoder",
                "Bash",
                true,
                cx,
            );
            assert_eq!(workspace.notifications.inbox.len(), 1);
            assert_eq!(workspace.inbox_unread_count(), 1);
            let item = &workspace.notifications.inbox[0];
            assert!(item.title.contains("parser"), "{}", item.title);
            assert_eq!(item.body.as_ref(), "mycoder — Fixed it");

            workspace.toggle_inbox(&ShowInbox, window, cx);
            assert!(workspace.overlays.inbox.is_some());
            // Click = mark read, close, and go to that thread.
            workspace.open_inbox_item(0, window, cx);
            assert_eq!(workspace.inbox_unread_count(), 0);
            assert!(workspace.overlays.inbox.is_none());
            // Mark unread / mark all read.
            workspace.toggle_inbox_item_read(0, cx);
            assert_eq!(workspace.inbox_unread_count(), 1);
            workspace.mark_inbox_read(cx);
            assert_eq!(workspace.inbox_unread_count(), 0);
        });
        std::fs::remove_dir_all(&root).ok();
    }

    /// The bell counts threads. Marking read also clears unconfirmed items; items awaiting your reply remain.
    #[gpui::test]
    fn the_bell_counts_threads_and_reading_clears_unread(cx: &mut gpui::TestAppContext) {
        use super::super::system_notifications::AgentAlert;
        let root = std::env::temp_dir().join(format!("mycoder_inbox_bell_{}", std::process::id()));
        std::fs::remove_dir_all(&root).ok();
        let project = root.join("project");
        std::fs::create_dir_all(&project).expect("Could not create working folder");
        let settings_path = root.join("settings.json");
        std::fs::write(
            &settings_path,
            r#"{"onboarded":true,"agent_prewarm":false,"system_notifications":false}"#,
        )
        .expect("Could not write settings");
        cx.update(|cx| {
            settings::init(Some(settings_path), None, cx);
        });
        let (workspace, cx) = cx.add_window_view(|_window, cx| {
            Workspace::new(vec![project.clone()], Theme::dark(), None, cx)
        });
        let panel = workspace.read_with(cx, |workspace, _| {
            workspace.active_session().agent_panel.clone()
        });
        panel.update(cx, |panel, cx| {
            panel.new_thread(cx);
            panel.new_thread(cx);
            panel.debug_set_state(2, cx);
        });
        let id_of = |index: usize, cx: &mut gpui::VisualTestContext| {
            panel
                .read_with(cx, |panel, _| panel.thread_id(index))
                .expect("Has a thread")
        };
        let (first, second) = (id_of(0, cx), id_of(1, cx));
        let name = SharedString::from("parser");
        workspace.update_in(cx, |workspace, _window, cx| {
            for thread in [&first, &first, &second] {
                workspace.post_agent_notification(
                    AgentAlert::Done,
                    &panel,
                    thread,
                    &name,
                    "mycoder",
                    "Fixed it",
                    false,
                    cx,
                );
            }
            assert_eq!(
                workspace.notifications.inbox.len(),
                3,
                "Keeps all history items"
            );
            assert_eq!(workspace.inbox_unread_count(), 2, "Bell shows 2 threads");
            assert_eq!(workspace.attention_totals(cx).unread, 1);

            // Marking a row read clears all items of that thread and its unconfirmed state.
            workspace.toggle_inbox_item_read(0, cx);
            assert_eq!(workspace.inbox_unread_count(), 1);
            assert_eq!(workspace.notifications.inbox.len(), 3);
            assert_eq!(workspace.attention_totals(cx).unread, 0);

            // Mark all read: unconfirmed items clear; items awaiting your reply remain until answered.
            panel.update(cx, |panel, cx| {
                panel.debug_set_state(2, cx);
                panel.focus_thread(1, cx);
                panel.debug_ask_question(cx);
            });
            assert_eq!(workspace.attention_totals(cx).unread, 1);
            assert_eq!(workspace.attention_totals(cx).waiting, 1);
            workspace.mark_inbox_read(cx);
            assert_eq!(workspace.inbox_unread_count(), 0);
            assert_eq!(workspace.attention_totals(cx).unread, 0);
            assert_eq!(workspace.attention_totals(cx).waiting, 1);
        });
        std::fs::remove_dir_all(&root).ok();
    }
}
