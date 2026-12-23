//! The notice stack directly above the composer input, and the pending-work chip in the tab band.
//!
//! Everything here is **derived at render time** from state the thread already carries (auth, usage
//! limits, the queue, the destination, the handoff preamble). Nothing is stored: one line per
//! source, most urgent first, and the detailed views (the auth card, the gutter's Queued section)
//! stay authoritative - the stack only summarizes and links to them.

use super::*;

/// How urgent a notice is. The ordering is the stack order (most urgent first).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum NoticeSeverity {
    Info,
    Warn,
    Error,
}

/// What a notice's optional button does. Every action reuses an existing panel operation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum NoticeAction {
    /// Send the head of the queue now ([`AgentPanel::send_queued_now`]).
    SendNow,
    /// Discard the handoff recap (clears [`Thread::handoff_preamble`]).
    DismissHandoff,
    /// Reconnect after a sign-in (the auth card's own action, [`AgentPanel::reconnect_after_auth`]).
    SignIn,
}

/// One line in the stack above the composer.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct ComposerNotice {
    /// Stable id used for the element id and in tests.
    pub(crate) id: &'static str,
    pub(crate) icon: &'static str,
    pub(crate) text: SharedString,
    pub(crate) severity: NoticeSeverity,
    pub(crate) action: Option<NoticeAction>,
}

/// Rows drawn before the rest collapse into one count row.
pub(crate) const NOTICE_ROWS: usize = 3;

/// Counts summarized by the pending-work chip (running + queued + waiting across all threads).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct PendingWork {
    pub(crate) running: usize,
    pub(crate) queued: usize,
    pub(crate) waiting: usize,
}

impl PendingWork {
    pub(crate) fn total(self) -> usize {
        self.running + self.queued + self.waiting
    }
}

/// Prompts waiting to be sent: the queue plus the steering turn in flight.
fn queued_count(thread: &Thread) -> usize {
    thread.queued_prompts.len() + usize::from(thread.steering.is_some())
}

/// Split the notices into the rows that fit and the number hidden behind the count row.
pub(crate) fn visible_notices(
    notices: &[ComposerNotice],
    max: usize,
) -> (Vec<&ComposerNotice>, usize) {
    if notices.len() <= max {
        (notices.iter().collect(), 0)
    } else {
        (notices.iter().take(max).collect(), notices.len() - max)
    }
}

impl AgentPanel {
    /// The notice stack content for the active thread, most urgent first.
    ///
    /// Sources, in the order they are pushed (a stable sort by severity keeps this order within a
    /// severity): removed worktree, rate limit / usage, queued prompts, handoff recap, sign-in.
    pub(crate) fn composer_notices(&self, cx: &App) -> Vec<ComposerNotice> {
        let Some(thread) = self.threads.get(self.active) else {
            return Vec::new();
        };
        let mut notices = Vec::new();

        // The open worktree was deleted outside mycoder. The workspace shows the same state in Fleet
        // ("Gone (deleted outside mycoder)"), but no flag is forwarded to the panel, so ask the
        // destination path itself (one stat; only while this composer is drawn).
        if let Some(root) = self.dest_cwd.as_deref() {
            if !root.exists() {
                notices.push(ComposerNotice {
                    id: "worktree-removed",
                    icon: "⚠",
                    text: SharedString::from(i18n::t!(
                        "agent.notice_worktree_removed",
                        "path" => root.display()
                    )),
                    severity: NoticeSeverity::Error,
                    action: None,
                });
            }
        }

        // Rate limit / usage from the values already received over ACP for this thread's key.
        let usage_key = thread
            .usage_key
            .clone()
            .or_else(|| self.active_usage_key(cx));
        if let Some(limits) = usage_key
            .as_ref()
            .and_then(|key| cx.try_global::<usage::UsageLimits>()?.get(key))
        {
            let now_secs = now_unix_ms() / 1000;
            let headline = limits.headline(now_secs);
            if limits.blocked(now_secs) {
                notices.push(ComposerNotice {
                    id: "usage-blocked",
                    icon: "⛔",
                    text: SharedString::from(format!(
                        "{} · {}",
                        i18n::t!("usage.status_rejected"),
                        usage::headline_label(&headline)
                    )),
                    severity: NoticeSeverity::Error,
                    action: None,
                });
            } else if limits.near_limit(now_secs) {
                notices.push(ComposerNotice {
                    id: "usage-warning",
                    icon: "⚠",
                    text: SharedString::from(format!(
                        "{} · {}",
                        i18n::t!("usage.status_warning"),
                        usage::headline_label(&headline)
                    )),
                    severity: NoticeSeverity::Warn,
                    action: None,
                });
            }
        }

        // Queued prompts: summarize here, keep the gutter's Queued section as the detailed view.
        let queued = queued_count(thread);
        if queued > 0 {
            notices.push(ComposerNotice {
                id: "queued",
                icon: "⇥",
                text: SharedString::from(format!(
                    "{} · {}",
                    i18n::t!("agent.gutter_queued"),
                    i18n::t!("agent.gutter_queued_note", "n" => queued)
                )),
                severity: NoticeSeverity::Info,
                // One steering at a time: while it awaits its response there is nothing to send.
                action: thread.steering.is_none().then_some(NoticeAction::SendNow),
            });
        }

        // Handoff recap (continue in a new session): the excerpts ride on the next send until dismissed.
        if thread.handoff_preamble.is_some() {
            notices.push(ComposerNotice {
                id: "handoff",
                icon: "↪",
                text: SharedString::from(i18n::t!("agent.handoff_notice")),
                severity: NoticeSeverity::Info,
                action: Some(NoticeAction::DismissHandoff),
            });
        }

        // Sign-in: the full auth card (methods, reconnect, dismiss) is drawn just above this stack
        // whenever `auth_required`, so a second row would duplicate it. Only a detail that survives
        // without the card gets one compact line, and its button is the card's reconnect action.
        if !thread.auth_required {
            if let Some(detail) = thread
                .auth_detail
                .as_ref()
                .filter(|detail| !detail.trim().is_empty())
            {
                notices.push(ComposerNotice {
                    id: "sign-in",
                    icon: "●",
                    text: SharedString::from(detail.clone()),
                    severity: NoticeSeverity::Error,
                    action: Some(NoticeAction::SignIn),
                });
            }
        }

        notices.sort_by_key(|notice| std::cmp::Reverse(notice.severity));
        notices
    }

    /// Run a notice's button. The operations are the existing ones (no duplicated logic).
    pub(crate) fn run_notice_action(&mut self, action: NoticeAction, cx: &mut Context<Self>) {
        match action {
            NoticeAction::SendNow => self.send_queued_now(0, cx),
            NoticeAction::DismissHandoff => {
                if let Some(thread) = self.threads.get_mut(self.active) {
                    thread.handoff_preamble = None;
                    // The one-line resume note describes the same recap; drop it together so the
                    // dismissal is complete (the divider in the transcript stays as history).
                    if thread.session_note.as_deref()
                        == Some(i18n::t!("agent.handoff_note").as_str())
                    {
                        thread.session_note = None;
                    }
                }
                cx.notify();
            }
            NoticeAction::SignIn => self.reconnect_after_auth(cx),
        }
    }

    /// One compact stack directly above the composer input (never scattered). At most
    /// [`NOTICE_ROWS`] rows; the rest collapse into one count row.
    pub(crate) fn render_composer_notices(
        &self,
        cx: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
        let notices = self.composer_notices(cx);
        if notices.is_empty() {
            return None;
        }
        let theme = self.theme.clone();
        let (shown, hidden) = visible_notices(&notices, NOTICE_ROWS);
        let rows = shown
            .iter()
            .enumerate()
            .map(|(index, notice)| {
                let color = match notice.severity {
                    NoticeSeverity::Info => theme.fg2,
                    NoticeSeverity::Warn => theme.warn,
                    NoticeSeverity::Error => theme.err,
                };
                let action = notice.action.map(|action| {
                    let label = match action {
                        NoticeAction::SendNow => i18n::t!("agent.queue_send_now"),
                        NoticeAction::DismissHandoff => i18n::t!("agent.auth_dismiss"),
                        NoticeAction::SignIn => i18n::t!("agent.auth_reconnect"),
                    };
                    div()
                        .id(("notice-action", index))
                        .flex_none()
                        .px(px(7.))
                        .py(px(2.))
                        .rounded(px(5.))
                        .border_1()
                        .border_color(theme.border)
                        .text_size(px(10.5))
                        .text_color(theme.fg1)
                        .cursor_pointer()
                        .hover(|style| style.bg(theme.bg3).text_color(theme.fg0))
                        .child(SharedString::from(label))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |panel, _, _window, cx| {
                                cx.stop_propagation();
                                panel.run_notice_action(action, cx);
                            }),
                        )
                });
                let notice_id = notice.id;
                div()
                    .id(("composer-notice", index))
                    .debug_selector(move || format!("composer-notice-{notice_id}"))
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .min_w_0()
                    .px(px(8.))
                    .py(px(3.))
                    .rounded(px(6.))
                    .bg(theme.bg2)
                    .border_1()
                    .border_color(color.alpha(0.35))
                    .text_size(px(11.))
                    .child(
                        div()
                            .flex_none()
                            .w(px(12.))
                            .text_color(color)
                            .child(notice.icon),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .text_color(theme.fg1)
                            .child(notice.text.clone()),
                    )
                    .children(action)
            })
            .collect::<Vec<_>>();
        let more = (hidden > 0).then(|| {
            div()
                .debug_selector(|| "composer-notices-more".to_string())
                .px(px(8.))
                .py(px(1.))
                .text_size(px(10.))
                .text_color(theme.fg2)
                .child(SharedString::from(i18n::t!(
                    "agent.notice_more",
                    "count" => hidden
                )))
        });
        Some(
            div()
                .flex()
                .flex_col()
                .gap(px(4.))
                .mb(px(6.))
                .children(rows)
                .children(more)
                .into_any_element(),
        )
    }

    /// Totals for the pending-work chip, split the same way as [`Thread::activity`].
    pub(crate) fn pending_work(&self) -> PendingWork {
        let mut work = PendingWork::default();
        for thread in &self.threads {
            match thread.activity() {
                ThreadActivity::Blocked => work.waiting += 1,
                ThreadActivity::Working => work.running += 1,
                _ => {}
            }
            work.queued += queued_count(thread);
        }
        work
    }

    /// The thread a chip click opens: one waiting for a human first, then a running one, then one
    /// with a queue.
    pub(crate) fn pending_work_target(&self) -> Option<usize> {
        let waiting = |thread: &Thread| {
            thread.pending_permission.is_some() || thread.pending_elicitation.is_some()
        };
        let queued = |thread: &Thread| queued_count(thread) > 0;
        self.threads
            .iter()
            .position(waiting)
            .or_else(|| self.threads.iter().position(|thread| thread.running))
            .or_else(|| self.threads.iter().position(queued))
    }

    /// One chip in the thread tab band: running + queued + waiting counts, a tooltip with the
    /// breakdown, and a click that jumps to the thread that most needs a look. Hidden when idle.
    pub(crate) fn render_pending_work_chip(
        &self,
        cx: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
        let work = self.pending_work();
        if work.total() == 0 {
            return None;
        }
        let target = self.pending_work_target()?;
        let theme = self.theme.clone();
        // Show only the non-zero counts: "▶0 ⇥0 ✋1" carried two zeros that said nothing.
        let mut parts: Vec<String> = Vec::new();
        if work.running > 0 {
            parts.push(i18n::t!("agent.pending_work_running", "n" => work.running));
        }
        if work.queued > 0 {
            parts.push(i18n::t!("agent.pending_work_queued", "n" => work.queued));
        }
        if work.waiting > 0 {
            parts.push(i18n::t!("agent.pending_work_waiting", "n" => work.waiting));
        }
        let label = parts.join(" ");
        let tip = i18n::t!(
            "agent.pending_work_tip",
            "running" => work.running,
            "queued" => work.queued,
            "waiting" => work.waiting
        );
        let chip = div()
            .id("pending-work-chip")
            .debug_selector(|| "pending-work-chip".to_string())
            .flex()
            .items_center()
            .justify_center()
            .flex_none()
            .px(px(7.))
            .h(px(18.))
            .rounded(px(5.))
            .border_1()
            .border_color(theme.border)
            .text_size(px(11.))
            .text_color(theme.fg1)
            .font_family(ui::code_font(cx))
            .cursor_pointer()
            .hover(|style| style.bg(theme.bg3).text_color(theme.fg0))
            .child(SharedString::from(label))
            .tooltip(Tooltip::text(tip, theme.clone()))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |panel, _, window, cx| {
                    cx.stop_propagation();
                    panel.switch_thread(target, cx);
                    panel.mark_thread_viewed(target, cx);
                    panel.focus_composer(window, cx);
                }),
            );
        // The band stretches its children; center the chip in the full height.
        Some(
            div()
                .flex_none()
                .h_full()
                .flex()
                .items_center()
                .px(px(6.))
                .child(chip)
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn notice_ids(notices: &[ComposerNotice]) -> Vec<&'static str> {
        notices.iter().map(|notice| notice.id).collect()
    }

    /// A queued prompt is summarized above the composer and counted by the tab-band chip.
    #[gpui::test]
    fn queued_prompt_shows_a_row_and_the_chip_count(cx: &mut gpui::TestAppContext) {
        let (panel, cx) = cx.add_window_view(|_window, cx| AgentPanel::new(Theme::dark(), cx));
        panel.update(cx, |panel, cx| {
            let active = panel.active;
            panel.threads[active].running = true;
            panel.threads[active].queued_prompts = vec!["next task".into()];
            let notices = panel.composer_notices(cx);
            assert!(
                notice_ids(&notices).contains(&"queued"),
                "{:?}",
                notice_ids(&notices)
            );
            let work = panel.pending_work();
            assert_eq!((work.running, work.queued, work.waiting), (1, 1, 0));
            assert_eq!(panel.pending_work_target(), Some(active));
            cx.notify();
        });
        cx.run_until_parked();
        assert!(
            cx.debug_bounds("composer-notice-queued").is_some(),
            "the queued row is drawn above the composer"
        );
        assert!(
            cx.debug_bounds("pending-work-chip").is_some(),
            "the chip is drawn in the tab band"
        );
    }

    /// The handoff recap is one row with a dismiss action that clears the preamble.
    #[gpui::test]
    fn handoff_recap_shows_and_dismisses(cx: &mut gpui::TestAppContext) {
        let (panel, cx) = cx.add_window_view(|_window, cx| AgentPanel::new(Theme::dark(), cx));
        panel.update(cx, |panel, cx| {
            let active = panel.active;
            panel.threads[active].handoff_preamble = Some("excerpts".into());
            let notices = panel.composer_notices(cx);
            let handoff = notices
                .iter()
                .find(|notice| notice.id == "handoff")
                .expect("handoff row");
            assert_eq!(handoff.action, Some(NoticeAction::DismissHandoff));
            panel.run_notice_action(NoticeAction::DismissHandoff, cx);
            assert!(panel.threads[active].handoff_preamble.is_none());
        });
    }

    /// More than three notices collapse: the first three draw, the rest become one count row.
    #[gpui::test]
    fn more_than_three_notices_collapse(cx: &mut gpui::TestAppContext) {
        use acp_client::usage::{LimitStatus, LimitWindow, RateLimits, WindowUsage};
        let (panel, cx) = cx.add_window_view(|_window, cx| AgentPanel::new(Theme::dark(), cx));
        panel.update(cx, |panel, cx| {
            let active = panel.active;
            // 1) removed worktree (err), 2) usage warning, 3) queued prompt, 4) handoff recap.
            panel.dest_cwd = Some(
                std::env::temp_dir()
                    .join(format!("mycoder-missing-worktree-{}", std::process::id())),
            );
            let key = panel.active_usage_key(cx).expect("usage key");
            let now = now_unix_ms();
            cx.default_global::<usage::UsageLimits>().record(
                key,
                RateLimits {
                    status: Some(LimitStatus::Warning),
                    windows: vec![WindowUsage {
                        window: LimitWindow::FiveHour,
                        used_percent: Some(85.0),
                        resets_at: Some(now / 1000 + 3_600),
                    }],
                },
                now,
            );
            panel.threads[active].queued_prompts = vec!["next task".into()];
            panel.threads[active].handoff_preamble = Some("excerpts".into());
            let notices = panel.composer_notices(cx);
            assert_eq!(
                notice_ids(&notices),
                vec!["worktree-removed", "usage-warning", "queued", "handoff"]
            );
            let (shown, hidden) = visible_notices(&notices, NOTICE_ROWS);
            assert_eq!(shown.len(), NOTICE_ROWS);
            assert_eq!(hidden, 1);
            cx.notify();
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("composer-notices-more").is_some());
        assert!(
            cx.debug_bounds("composer-notice-handoff").is_none(),
            "the fourth row is collapsed into the count"
        );
    }

    /// The auth card is the sign-in UI; the stack must not repeat it.
    #[gpui::test]
    fn no_duplicate_sign_in_row_when_the_auth_card_is_present(cx: &mut gpui::TestAppContext) {
        let (panel, cx) = cx.add_window_view(|_window, cx| AgentPanel::new(Theme::dark(), cx));
        panel.update(cx, |panel, cx| {
            let active = panel.active;
            panel.threads[active].auth_required = true;
            panel.threads[active].auth_detail = Some("API key is not set".into());
            let notices = panel.composer_notices(cx);
            assert!(
                !notice_ids(&notices).contains(&"sign-in"),
                "the full auth card already shows the same state: {:?}",
                notice_ids(&notices)
            );
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("composer-notice-sign-in").is_none());
    }
}
