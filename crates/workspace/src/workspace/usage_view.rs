//! usage_view — usage (O11): the statusbar chip, the popover it opens, and the Stats screen.
//!
//! Values come from `agent_panel::usage::UsageLimits` (the last values reported by agents, global) and
//! the `turn_usage` ledger (storage). This module only draws; it does not query usage limits. The exception is Codex:
//! instead of exposing it over ACP, `refresh_codex_limits` asks the codex binary once when the popover opens.
//!
//! Colors (UI-SPEC §1.3): near the limit (≥80%) = `warn`, limit reached = `err`. Same semantic colors as diagnostic ▲ / ⊗,
//! with the same Lucide icons (don't rely on color alone). Everything else is neutral (fg / bg3); no identity colors.

use crate::workspace::*;
use agent_panel::usage::{self, AgentLimits, CodexRead, LimitStatus, UsageLimits, WindowReading};

/// Width of the popover.
const POPOVER_WIDTH: f32 = 440.0;
/// Number of days shown on the Stats screen (including today).
const STATS_DAYS: i64 = 30;
const DAY_MS: i64 = 86_400_000;

/// Usage popover (opened from the statusbar chip).
pub(crate) struct UsagePopoverState {
    /// Left-edge x (window coordinates). Chosen when opening so it fits within the window width.
    left: f32,
    focus: FocusHandle,
    /// Where focus was before opening (restored on close; otherwise returning to the editor takes another click).
    previous_focus: Option<FocusHandle>,
}

/// Stats screen (palette "Usage: Open stats").
pub(crate) struct UsageStatsState {
    focus: FocusHandle,
    rows: StatsRows,
    /// Where focus was before opening (restored on close).
    previous_focus: Option<FocusHandle>,
}

enum StatsRows {
    Loading,
    Loaded(Vec<storage::DailyUsage>),
    Failed(SharedString),
}

impl Workspace {
    /// Statusbar usage chip: the 5-hour and weekly windows (and windows near the limit) for the current
    /// thread's key (agent + location + auth environment, R08). Hidden when there is no value (never substitute another key's value).
    pub(crate) fn render_usage_chip(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        // If there is no source of values, don't even build the key (avoid extra render work).
        cx.try_global::<UsageLimits>()?;
        let key = self
            .active_session()
            .agent_panel
            .read(cx)
            .active_usage_key(cx)?;
        let limits = cx.try_global::<UsageLimits>()?.get(&key)?.clone();
        let now_secs = agent_panel::now_unix_ms() / 1000;
        let headline = limits.headline(now_secs);
        let blocked = limits.blocked(now_secs);
        if headline.is_empty() && !blocked {
            return None;
        }
        let theme = self.theme.clone();
        let (color, icon) = if blocked {
            (theme.err, Some("icons/circle-x.svg"))
        } else if limits.near_limit(now_secs) {
            (theme.warn, Some("icons/triangle-alert.svg"))
        } else {
            (theme.fg1, None)
        };
        let label = if headline.is_empty() {
            SharedString::from(i18n::t!("usage.status_rejected"))
        } else {
            usage::headline_label(&headline)
        };
        Some(
            div()
                .id("statusbar-usage")
                .flex()
                .items_center()
                .gap(px(4.))
                .px(px(6.))
                .rounded(px(4.))
                .cursor_pointer()
                .text_color(color)
                .hover(|style| style.bg(theme.bg2))
                .when_some(icon, |element, icon| {
                    element.child(svg().path(icon).size(px(12.)).flex_none().text_color(color))
                })
                .child(label)
                .tooltip(Tooltip::text(
                    i18n::t!("usage.chip_tip", "agent" => key.label()),
                    theme.clone(),
                ))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, event: &MouseDownEvent, window, cx| {
                        cx.stop_propagation();
                        this.open_usage_popover(event.position.x, true, window, cx);
                    }),
                )
                .into_any_element(),
        )
    }

    /// Opens the popover. `read_codex` = query Codex's binary (only when opening, O11).
    pub(crate) fn open_usage_popover(
        &mut self,
        anchor_x: gpui::Pixels,
        read_codex: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let viewport = f32::from(window.viewport_size().width);
        // Directly above the chip, extending a bit further right. Does not overflow the window.
        let left = (f32::from(anchor_x) - POPOVER_WIDTH + 64.0)
            .min(viewport - POPOVER_WIDTH - 8.0)
            .max(8.0);
        let previous_focus = window.focused(cx);
        let focus = cx.focus_handle();
        focus.focus(window, cx);
        self.overlays.usage_popover = Some(UsagePopoverState {
            left,
            focus,
            previous_focus,
        });
        if read_codex {
            usage::refresh_codex_limits(false, cx);
        }
        cx.notify();
    }

    /// Palette "Usage: Show rate limits": opens the same popover as the chip, anchored toward the right of the statusbar.
    /// Since the chip is hidden when there is no value, this also serves as an entry point for reading Codex values that ACP does not report.
    pub(crate) fn show_usage_limits(
        &mut self,
        _: &ShowUsageLimits,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let anchor = window.viewport_size().width - px(300.);
        self.open_usage_popover(anchor, true, window, cx);
    }

    fn close_usage_popover(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(popover) = self.overlays.usage_popover.take() else {
            return;
        };
        if let Some(previous) = popover.previous_focus {
            window.focus(&previous, cx);
        }
        cx.notify();
    }

    fn on_usage_popover_key_down(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if event.keystroke.key.as_str() == "escape" {
            self.close_usage_popover(window, cx);
        }
    }

    /// Usage popover: windows, usage percentages, time to reset and time received, per key
    /// (agent + location + auth environment).
    pub(crate) fn render_usage_popover(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let state = self.overlays.usage_popover.as_ref()?;
        let theme = self.theme.clone();
        let now_ms = agent_panel::now_unix_ms();
        let active_key = self
            .active_session()
            .agent_panel
            .read(cx)
            .active_usage_key(cx);
        let (mut agents, codex_read, codex_key, codex_installed) =
            match cx.try_global::<UsageLimits>() {
                Some(limits) => (
                    limits
                        .agents()
                        .map(|(key, limits)| (key.clone(), limits.clone()))
                        .collect::<Vec<_>>(),
                    limits.codex.clone(),
                    limits.codex_key.clone(),
                    limits.codex_installed == Some(true),
                ),
                None => (Vec::new(), CodexRead::Idle, None, false),
            };
        // Put the current thread's key first (keep the rest in key order). Even for the same agent, a different
        // location or auth environment means a separate row (R08).
        agents.sort_by_key(|(key, _)| Some(key) != active_key.as_ref());
        // Codex read status and "Reload" appear only on the row for the key we fetched (local Codex × env passed to codex)
        // (don't attach the current failure to a row with a different location or an old value from another API key).
        let codex_key = codex_key.unwrap_or_else(|| usage::local_codex_key(cx));

        let mut body = div().flex().flex_col().gap(px(12.));
        for (key, limits) in &agents {
            let codex = (key == &codex_key).then_some(&codex_read);
            body =
                body.child(self.render_usage_agent(&key.label(), Some(limits), codex, now_ms, cx));
        }
        if codex_installed && !agents.iter().any(|(key, _)| key == &codex_key) {
            body = body.child(self.render_usage_agent(
                &codex_key.label(),
                None,
                Some(&codex_read),
                now_ms,
                cx,
            ));
        }
        if agents.is_empty() && !codex_installed {
            body = body.child(
                div()
                    .text_size(px(11.5))
                    .text_color(theme.fg2)
                    .child(SharedString::from(i18n::t!("usage.no_values"))),
            );
        }

        let footer = div()
            .flex()
            .flex_col()
            .gap(px(6.))
            .pt(px(10.))
            .border_t_1()
            .border_color(theme.border)
            .child(div().flex().child(
                text_chip("usage-open-stats", i18n::t!("usage.open_stats"), &theme).on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, window, cx| {
                        cx.stop_propagation();
                        this.open_usage_stats(&UsageStats, window, cx);
                    }),
                ),
            ));

        let card = div()
            .absolute()
            .left(px(state.left))
            .bottom(px(STATUSBAR_HEIGHT + 6.))
            .w(px(POPOVER_WIDTH))
            .flex()
            .flex_col()
            .gap(px(12.))
            .p(px(12.))
            .bg(theme.bg2)
            .border_1()
            .border_color(theme.border)
            .rounded(px(8.))
            .shadow(vec![gpui::BoxShadow::new(
                px(0.),
                px(6.),
                gpui::hsla(0., 0., 0., 0.4),
            )
            .blur_radius(px(16.))])
            .track_focus(&state.focus)
            .on_key_down(cx.listener(Self::on_usage_popover_key_down))
            // Don't let clicks inside the card propagate to the background's "close".
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .text_size(px(12.5))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.fg0)
                    .child(SharedString::from(i18n::t!("usage.popover_title"))),
            )
            .child(body)
            .child(footer);

        Some(
            div()
                .absolute()
                .inset_0()
                // Clicking outside (including the statusbar chip) closes it.
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, window, cx| this.close_usage_popover(window, cx)),
                )
                .child(card)
                .into_any_element(),
        )
    }

    /// One key's section in the popover. `label` = [`usage::UsageKey::label`]. `codex` = Codex read status
    /// (only on the row for the key we fetched).
    fn render_usage_agent(
        &self,
        label: &SharedString,
        limits: Option<&AgentLimits>,
        codex: Option<&CodexRead>,
        now_ms: i64,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let theme = self.theme.clone();
        let now_secs = now_ms / 1000;
        let status = limits.and_then(|limits| match limits.status {
            Some(LimitStatus::Rejected) if limits.blocked(now_secs) => Some((
                SharedString::from(i18n::t!("usage.status_rejected")),
                theme.err,
            )),
            Some(LimitStatus::Warning) if limits.near_limit(now_secs) => Some((
                SharedString::from(i18n::t!("usage.status_warning")),
                theme.warn,
            )),
            _ => None,
        });
        let received = limits.map(|limits| {
            SharedString::from(i18n::t!(
                "usage.received",
                "when" => agent_panel::relative_time_label(limits.received_at_ms)
            ))
        });
        // The heading can get long with a location path or "env #… from settings" (R08). To keep it inside the card,
        // shrink only the heading, keeping the identifying two ends (agent name and trailing location/fingerprint) and eliding the middle.
        let header = div()
            .flex()
            .items_center()
            .gap(px(8.))
            .child(
                div()
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis_middle()
                    .text_size(px(12.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.fg0)
                    .child(label.clone()),
            )
            .when_some(status, |element, (text, color)| {
                element.child(
                    div()
                        .flex_none()
                        .text_size(px(10.5))
                        .text_color(color)
                        .child(text),
                )
            })
            .child(div().flex_1())
            .when_some(received, |element, received| {
                element.child(
                    div()
                        .flex_none()
                        .text_size(px(10.5))
                        .text_color(theme.fg2)
                        .child(received),
                )
            })
            .when(codex.is_some(), |element| {
                element.child(
                    text_chip("usage-codex-reload", i18n::t!("usage.reload"), &theme)
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|_, _, _window, cx| {
                                cx.stop_propagation();
                                usage::refresh_codex_limits(true, cx);
                            }),
                        ),
                )
            });

        let mut section = div().flex().flex_col().gap(px(5.)).child(header);
        if let Some(limits) = limits {
            for reading in &limits.windows {
                section = section.child(self.render_usage_window(limits, reading, now_ms));
            }
        }
        let codex_line = match codex {
            Some(CodexRead::Loading) => Some(i18n::t!("usage.codex_loading")),
            Some(CodexRead::Failed(error)) => {
                Some(i18n::t!("usage.codex_failed", "error" => error))
            }
            _ => None,
        };
        if let Some(line) = codex_line {
            section = section.child(
                div()
                    .text_size(px(10.5))
                    .text_color(theme.fg2)
                    .child(SharedString::from(line)),
            );
        }
        section
    }

    /// One window row: name, usage bar, percentage, time to reset (older windows also show when received).
    fn render_usage_window(
        &self,
        limits: &AgentLimits,
        reading: &WindowReading,
        now_ms: i64,
    ) -> gpui::Div {
        let theme = &self.theme;
        let now_secs = now_ms / 1000;
        let reset = reading.is_reset(now_secs);
        let percent = reading.used_percent.filter(|_| !reset);
        let color = match percent {
            Some(percent) if percent >= 100.0 && limits.status == Some(LimitStatus::Rejected) => {
                theme.err
            }
            Some(percent) if usage::is_near_limit(percent) => theme.warn,
            _ => theme.fg1,
        };
        let mut detail = match reading.resets_at {
            Some(_) if reset => i18n::t!("usage.reset_done"),
            Some(resets_at) => usage::resets_in_label(resets_at, now_secs).to_string(),
            None => String::new(),
        };
        // Values older than other windows of the same agent (windows not updated because only a representative window was reported) show their timestamp.
        if reading.received_at_ms + 60_000 < limits.received_at_ms {
            let received = i18n::t!(
                "usage.received",
                "when" => agent_panel::relative_time_label(reading.received_at_ms)
            );
            detail = if detail.is_empty() {
                received
            } else {
                format!("{detail} · {received}")
            };
        }
        let track = 64.0_f32;
        div()
            .flex()
            .items_center()
            .gap(px(8.))
            .text_size(px(11.5))
            .child(
                div()
                    .w(px(104.))
                    .flex_none()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_color(theme.fg1)
                    .child(usage::window_label(&reading.window)),
            )
            // Usage bar (groove bg3, filled side neutral; warn when near the limit / err when blocked).
            .child(
                div()
                    .w(px(track))
                    .h(px(4.))
                    .flex_none()
                    .rounded(px(2.))
                    .bg(theme.bg3)
                    .overflow_hidden()
                    .child(
                        div()
                            .h_full()
                            .w(px(
                                track * (percent.unwrap_or(0.0) as f32 / 100.0).clamp(0.0, 1.0)
                            ))
                            .rounded(px(2.))
                            .bg(color),
                    ),
            )
            .child(
                div()
                    .w(px(36.))
                    .flex_none()
                    .text_right()
                    .text_color(if percent.is_some() { color } else { theme.fg2 })
                    .child(SharedString::from(
                        percent
                            .map(usage::percent_label)
                            .unwrap_or_else(|| "—".to_string()),
                    )),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_size(px(10.5))
                    .text_color(theme.fg2)
                    .child(SharedString::from(detail)),
            )
    }

    /// Palette "Usage: Open stats". Reads the ledger in the background, then shows the table.
    pub(crate) fn open_usage_stats(
        &mut self,
        _: &UsageStats,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // When opened from the popover, return focus to where it was before the popover opened.
        let previous_focus = match self.overlays.usage_popover.take() {
            Some(popover) => popover.previous_focus,
            None => window.focused(cx),
        };
        let focus = cx.focus_handle();
        focus.focus(window, cx);
        let Some(storage) = self.persistence.storage.clone() else {
            self.overlays.usage_stats = Some(UsageStatsState {
                focus,
                rows: StatsRows::Loaded(Vec::new()),
                previous_focus,
            });
            cx.notify();
            return;
        };
        self.overlays.usage_stats = Some(UsageStatsState {
            focus,
            rows: StatsRows::Loading,
            previous_focus,
        });
        cx.notify();
        // Day boundaries are local midnight. The last 30 days, including today.
        let offset_ms = chat_core::date::local_offset_seconds() * 1000;
        let today = (agent_panel::now_unix_ms() + offset_ms).div_euclid(DAY_MS);
        let since_ms = (today - (STATS_DAYS - 1)) * DAY_MS - offset_ms;
        cx.spawn(async move |workspace, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { storage.daily_usage(since_ms, offset_ms) })
                .await;
            let updated = workspace.update(cx, |workspace, cx| {
                if let Some(state) = workspace.overlays.usage_stats.as_mut() {
                    state.rows = match result {
                        Ok(rows) => StatsRows::Loaded(rows),
                        Err(error) => StatsRows::Failed(SharedString::from(format!("{error:#}"))),
                    };
                    cx.notify();
                }
            });
            if let Err(error) = updated {
                eprintln!("Could not show usage stats (window closed): {error:#}");
            }
        })
        .detach();
    }

    fn close_usage_stats(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(stats) = self.overlays.usage_stats.take() else {
            return;
        };
        if let Some(previous) = stats.previous_focus {
            window.focus(&previous, cx);
        }
        cx.notify();
    }

    fn on_usage_stats_key_down(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if event.keystroke.key.as_str() == "escape" {
            self.close_usage_stats(window, cx);
        }
    }

    /// Stats screen: date × agent turn counts, tokens and cost (last 30 days, only what is in mycoder's ledger).
    pub(crate) fn render_usage_stats(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let state = self.overlays.usage_stats.as_ref()?;
        let theme = self.theme.clone();
        let message = |text: String| {
            div()
                .py(px(18.))
                .text_size(px(12.))
                .text_color(theme.fg2)
                .child(SharedString::from(text))
        };
        let content = match &state.rows {
            StatsRows::Loading => message(i18n::t!("usage.stats_loading")),
            StatsRows::Failed(error) => message(i18n::t!("usage.stats_failed", "error" => error)),
            StatsRows::Loaded(rows) if rows.is_empty() => message(i18n::t!("usage.stats_empty")),
            StatsRows::Loaded(rows) => self.render_usage_table(rows),
        };

        let panel = div()
            .w(px(660.))
            .max_h(px(620.))
            .flex()
            .flex_col()
            .bg(theme.bg1)
            .border_1()
            .border_color(theme.border)
            .rounded(px(12.))
            .overflow_hidden()
            .shadow(vec![gpui::BoxShadow::new(
                px(0.),
                px(10.),
                gpui::hsla(0., 0., 0., 0.45),
            )
            .blur_radius(px(28.))])
            .track_focus(&state.focus)
            .on_key_down(cx.listener(Self::on_usage_stats_key_down))
            // Don't let clicks inside the panel propagate to the background's "close".
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|_, _, _window, cx| cx.stop_propagation()),
            )
            .child(
                div()
                    .px(px(18.))
                    .pt(px(16.))
                    .pb(px(10.))
                    .flex()
                    .flex_col()
                    .gap(px(3.))
                    .child(
                        div()
                            .text_size(px(14.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.fg0)
                            .child(SharedString::from(i18n::t!("usage.stats_title"))),
                    )
                    .child(
                        div()
                            .text_size(px(11.))
                            .text_color(theme.fg2)
                            .child(SharedString::from(i18n::t!("usage.stats_subtitle"))),
                    ),
            )
            .child(
                div()
                    .id("usage-stats-body")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .px(px(18.))
                    .child(content),
            )
            .child(
                div()
                    .px(px(18.))
                    .pt(px(10.))
                    .pb(px(14.))
                    .border_t_1()
                    .border_color(theme.border)
                    .text_size(px(10.5))
                    .text_color(theme.fg2)
                    .child(SharedString::from(i18n::t!("usage.stats_note"))),
            );

        Some(
            div()
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .bg(gpui::hsla(0., 0., 0., 0.35))
                // Click the background to close.
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, window, cx| this.close_usage_stats(window, cx)),
                )
                .child(panel)
                .into_any_element(),
        )
    }

    /// Table: 30-day totals (per agent) → per-day rows (newest day first; same day sorted by agent name).
    fn render_usage_table(&self, rows: &[storage::DailyUsage]) -> gpui::Div {
        let theme = &self.theme;
        let totals = usage_totals(rows);
        let max_tokens = rows
            .iter()
            .filter_map(|row| row.total_tokens)
            .max()
            .unwrap_or(0)
            .max(1);
        let header = |text: String, width: Option<f32>, right: bool| {
            let cell = div()
                .text_size(px(10.5))
                .text_color(theme.fg2)
                .when(right, |cell| cell.text_right())
                .child(SharedString::from(text));
            match width {
                Some(width) => cell.w(px(width)).flex_none(),
                None => cell.flex_1().min_w_0(),
            }
        };
        let mut table = div().flex().flex_col().gap(px(2.)).pb(px(12.)).child(
            div()
                .flex()
                .items_center()
                .gap(px(10.))
                .py(px(4.))
                .border_b_1()
                .border_color(theme.border)
                .child(header(i18n::t!("usage.stats_date"), Some(96.), false))
                .child(header(i18n::t!("usage.stats_agent"), None, false))
                .child(header(i18n::t!("usage.stats_turns"), Some(52.), true))
                .child(header(i18n::t!("usage.stats_tokens"), Some(150.), true))
                .child(header(i18n::t!("usage.stats_cost"), Some(76.), true)),
        );
        for (index, total) in totals.iter().enumerate() {
            let label = (index == 0).then(|| i18n::t!("usage.stats_total"));
            table = table.child(self.render_usage_row(label, total, None, true));
        }
        let mut previous_day = None;
        for (index, row) in rows.iter().enumerate() {
            let date = (previous_day != Some(row.day))
                .then(|| chat_core::date::Date::from_unix_utc(row.day * 86_400).to_string());
            let first_of_day = date.is_some();
            previous_day = Some(row.day);
            // Days with no reports get no bar (don't draw a zero-length bar).
            let bar = row
                .total_tokens
                .map(|tokens| tokens as f32 / max_tokens as f32);
            table = table.child(
                self.render_usage_row(date, row, bar, false)
                    .when(first_of_day && index == 0, |element| element.mt(px(6.)))
                    .when(first_of_day && index > 0, |element| {
                        element
                            .mt(px(4.))
                            .pt(px(4.))
                            .border_t_1()
                            .border_color(theme.border)
                    }),
            );
        }
        table
    }

    /// One table row. `bar` = token bar length (as a fraction of the period's maximum; none for total rows or days with no reports).
    /// Unreported values show `—`; totals reported for only some turns show `≥` ([`usage::reported_total_label`], R08).
    fn render_usage_row(
        &self,
        date: Option<String>,
        row: &storage::DailyUsage,
        bar: Option<f32>,
        emphasized: bool,
    ) -> gpui::Div {
        let theme = &self.theme;
        let track = 56.0_f32;
        let text = if emphasized { theme.fg0 } else { theme.fg1 };
        div()
            .flex()
            .items_center()
            .gap(px(10.))
            .py(px(2.))
            .text_size(px(11.5))
            .child(
                div()
                    .w(px(96.))
                    .flex_none()
                    .text_color(theme.fg2)
                    .child(SharedString::from(date.unwrap_or_default())),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_color(text)
                    .child(SharedString::from(row.agent.clone())),
            )
            .child(
                div()
                    .w(px(52.))
                    .flex_none()
                    .text_right()
                    .text_color(text)
                    .child(SharedString::from(row.turns.to_string())),
            )
            .child(
                div()
                    .w(px(150.))
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_end()
                    .gap(px(8.))
                    .when_some(bar, |cell, bar| {
                        // Token bar (groove bg3, filled side fg2. No hue).
                        cell.child(
                            div()
                                .w(px(track))
                                .h(px(4.))
                                .rounded(px(2.))
                                .bg(theme.bg3)
                                .overflow_hidden()
                                .child(
                                    div()
                                        .h_full()
                                        .w(px(track * bar.clamp(0.0, 1.0)))
                                        .rounded(px(2.))
                                        .bg(theme.fg2),
                                ),
                        )
                    })
                    // Align number widths so bars line up in columns.
                    .child(
                        div()
                            .w(px(58.))
                            .flex_none()
                            .text_right()
                            .text_color(if row.total_tokens.is_some() {
                                text
                            } else {
                                theme.fg2
                            })
                            .child(SharedString::from(usage::reported_total_label(
                                row.total_tokens.map(usage::tokens_label),
                                row.token_turns,
                                row.turns,
                            ))),
                    ),
            )
            .child(
                div()
                    .w(px(76.))
                    .flex_none()
                    .text_right()
                    .text_color(if row.cost_usd.is_some() {
                        text
                    } else {
                        theme.fg2
                    })
                    .child(SharedString::from(usage::reported_total_label(
                        row.cost_usd.map(usage::usd_label),
                        row.cost_turns,
                        row.turns,
                    ))),
            )
    }
}

/// Period totals per agent (turns, tokens, estimated cost). Tokens and cost are summed if reported on any day,
/// otherwise `None` (distinguished from 0). Also counts the turns that reported them (used for `≥`, R08).
fn usage_totals(rows: &[storage::DailyUsage]) -> Vec<storage::DailyUsage> {
    fn add<T: std::ops::Add<Output = T>>(left: Option<T>, right: Option<T>) -> Option<T> {
        match (left, right) {
            (Some(left), Some(right)) => Some(left + right),
            (left, right) => left.or(right),
        }
    }
    let mut totals: Vec<storage::DailyUsage> = Vec::new();
    for row in rows {
        match totals.iter_mut().find(|total| total.agent == row.agent) {
            Some(total) => {
                total.turns += row.turns;
                total.total_tokens = add(total.total_tokens, row.total_tokens);
                total.token_turns += row.token_turns;
                total.cost_usd = add(total.cost_usd, row.cost_usd);
                total.cost_turns += row.cost_turns;
            }
            None => totals.push(storage::DailyUsage {
                day: 0,
                ..row.clone()
            }),
        }
    }
    totals.sort_by(|left, right| left.agent.cmp(&right.agent));
    totals
}

/// Small bordered text chip (same style as SSH's "Reconnect"; no icon).
fn text_chip(id: &'static str, label: String, theme: &Theme) -> Stateful<Div> {
    div()
        .id(id)
        .flex_none()
        .px(px(7.))
        .py(px(1.))
        .rounded(px(5.))
        .border_1()
        .border_color(theme.border)
        .text_size(px(10.5))
        .text_color(theme.fg1)
        .cursor_pointer()
        .hover(|style| style.bg(theme.bg3).text_color(theme.fg0))
        .child(SharedString::from(label))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One aggregate row (tokens/cost were reported on at least one turn = `None` means none at all).
    fn daily(
        day: i64,
        agent: &str,
        turns: i64,
        tokens: Option<i64>,
        cost: Option<f64>,
    ) -> storage::DailyUsage {
        storage::DailyUsage {
            day,
            agent: agent.into(),
            turns,
            total_tokens: tokens,
            token_turns: if tokens.is_some() { turns } else { 0 },
            cost_usd: cost,
            cost_turns: if cost.is_some() { turns } else { 0 },
        }
    }

    /// The Stats screen reads the ledger in the background (shows "Loading" right after opening) and returns focus to where it was before opening when closed.
    /// When opened from the popover, also return to where focus was before the popover opened.
    #[gpui::test]
    fn stats_load_in_the_background_and_return_focus_on_close(cx: &mut gpui::TestAppContext) {
        let root = std::env::temp_dir().join(format!(
            "mycoder_workspace_usage_stats_{}_{}",
            std::process::id(),
            agent_panel::now_unix_ms()
        ));
        std::fs::create_dir_all(&root).expect("Could not create working directory");
        let settings_path = root.join("settings.json");
        std::fs::write(&settings_path, r#"{"onboarded":true}"#).expect("Could not write settings");
        cx.update(|cx| settings::init(Some(settings_path), None, cx));
        let storage = storage::Storage::open(&root.join("mycoder.db")).expect("Could not open DB");
        storage
            .record_turn_usage(&storage::TurnUsageRecord {
                thread_id: "thread-1".into(),
                agent: "Claude Code".into(),
                ended_at: agent_panel::now_unix_ms(),
                tokens: Some(storage::TurnTokenCounts {
                    total: 1_000,
                    ..storage::TurnTokenCounts::default()
                }),
                cost_usd: Some(0.5),
                ..storage::TurnUsageRecord::default()
            })
            .expect("Writable");
        let sources = vec![ProjectSource::new(host::LocalHost::shared(), root.clone())];
        let (workspace, cx) = cx.add_window_view(|_window, cx| {
            Workspace::new_sources(sources, Theme::dark(), None, cx)
        });
        cx.run_until_parked();

        workspace.update_in(cx, |workspace, window, cx| {
            workspace.persistence.storage = Some(storage.clone());
            let rail = workspace.chrome.rail_focus.clone();
            window.focus(&rail, cx);
            // Open the popover, then "Open stats" (without querying Codex).
            workspace.open_usage_popover(px(800.), false, window, cx);
            workspace.open_usage_stats(&UsageStats, window, cx);
            assert!(
                workspace.overlays.usage_popover.is_none(),
                "Opening stats closes it"
            );
            assert!(matches!(
                workspace
                    .overlays
                    .usage_stats
                    .as_ref()
                    .map(|stats| &stats.rows),
                Some(StatsRows::Loading)
            ));
        });
        cx.run_until_parked();
        workspace.update_in(cx, |workspace, window, cx| {
            match workspace
                .overlays
                .usage_stats
                .as_ref()
                .map(|stats| &stats.rows)
            {
                Some(StatsRows::Loaded(rows)) => {
                    assert_eq!(rows.len(), 1, "{rows:?}");
                    assert_eq!(rows[0].total_tokens, Some(1_000));
                }
                _ => panic!("Finished reading the ledger"),
            }
            workspace.close_usage_stats(window, cx);
            assert!(workspace.overlays.usage_stats.is_none());
            assert!(
                workspace.chrome.rail_focus.is_focused(window),
                "Returns focus to where it was before the popover opened"
            );
            for session in workspace.project_sessions.sessions_mut() {
                session._watch = None;
                session._watch_pump = None;
            }
        });
        std::fs::remove_dir_all(&root).expect("Could not clean up");
    }

    /// Period totals are per agent. Sum only days that have tokens/cost; if no day has them, there is no total
    /// (distinguished from 0). Also counts the turns that reported them (show `≥` if only some did, R08).
    #[test]
    fn totals_sum_per_agent_and_keep_unknown_values_unknown() {
        let totals = usage_totals(&[
            daily(10, "Claude Code", 2, Some(4_000), Some(0.75)),
            daily(10, "Codex", 1, Some(7_000), None),
            daily(9, "Claude Code", 1, None, None),
            daily(8, "Codex", 3, Some(1_000), None),
            daily(7, "Qwen Code", 2, None, None),
        ]);
        let claude = storage::DailyUsage {
            token_turns: 2,
            cost_turns: 2,
            ..daily(0, "Claude Code", 3, Some(4_000), Some(0.75))
        };
        assert_eq!(
            totals,
            vec![
                claude.clone(),
                daily(0, "Codex", 4, Some(8_000), None),
                daily(0, "Qwen Code", 2, None, None),
            ]
        );
        assert_eq!(
            usage::reported_total_label(
                claude.total_tokens.map(usage::tokens_label),
                claude.token_turns,
                claude.turns
            ),
            "≥ 4.0k",
            "Totals with unreported turns are shown as a lower bound"
        );
        assert_eq!(
            usage::reported_total_label(
                claude.cost_usd.map(usage::usd_label),
                claude.cost_turns,
                claude.turns
            ),
            "≥ $0.75",
            "Same for estimated cost"
        );
        let qwen = &totals[2];
        assert_eq!(
            usage::reported_total_label(
                qwen.total_tokens.map(usage::tokens_label),
                qwen.token_turns,
                qwen.turns
            ),
            "—",
            "With no reports at all, show — rather than 0"
        );
    }
}
