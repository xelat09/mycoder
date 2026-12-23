//! Shared settings-row widgets (switch, stepper, segmented choice, …) used by every page.

use super::*;
use crate::focus::FocusAction;
use gpui::{svg, BoxShadow, Div, FontWeight, MouseButton, Role, Stateful, Toggled};

/// Value written when pressing ± on a numeric setting (−, +). Snap to the step grid (from 12.5,
/// − gives 12 and + gives 13; a value already on the grid moves by one step). Never goes outside the
/// range.
pub(crate) fn stepper_targets(value: f64, min: f64, max: f64, step: f64) -> (f64, f64) {
    let decrease = (((value - step) / step).ceil() * step).max(min);
    let increase = (((value + step) / step).floor() * step).min(max);
    (decrease, increase)
}

impl SettingsView {
    // ── Preferences (applying settings, M13) ──────────────────────────────────────
    // With settings.json as the single source of truth, toggle/adjust individual values directly in
    // the UI. set_user_value handles persistence + observe_global propagation, so changes appear in
    // every view immediately.

    /// Write one preference through the store and redraw its row (shared by the setters below).
    fn apply_pref(&mut self, key: &'static str, value: serde_json::Value, cx: &mut Context<Self>) {
        let result = set_user_value(cx, key, value);
        self.report_save(result, cx);
        cx.notify();
    }

    fn set_pref_bool(&mut self, key: &'static str, value: bool, cx: &mut Context<Self>) {
        self.apply_pref(key, serde_json::Value::Bool(value), cx);
    }

    fn set_pref_int(&mut self, key: &'static str, value: i64, cx: &mut Context<Self>) {
        self.apply_pref(key, serde_json::json!(value), cx);
    }

    fn set_pref_float(&mut self, key: &'static str, value: f64, cx: &mut Context<Self>) {
        self.apply_pref(key, serde_json::json!(value), cx);
    }

    fn set_pref_string(&mut self, key: &'static str, value: &'static str, cx: &mut Context<Self>) {
        // Empty string means "unset" (remove an `Option<String>` setting, e.g. dismissing a
        // Captain). `null` removes the key entirely (`persist_user_values`).
        let json = if value.is_empty() {
            serde_json::Value::Null
        } else {
            serde_json::Value::String(value.to_string())
        };
        self.apply_pref(key, json, cx);
    }

    /// On/off switch (knob slides left/right; on = accent). `label` names it for assistive
    /// technology with its on/off state.
    pub(crate) fn switch(
        &self,
        id: (&'static str, usize),
        on: bool,
        label: impl Into<SharedString>,
    ) -> Stateful<Div> {
        let track = if on { self.accent } else { self.theme.bg3 };
        div()
            .id(id)
            .role(Role::Switch)
            .aria_label(label)
            .aria_toggled(if on { Toggled::True } else { Toggled::False })
            .w(px(34.))
            .h(px(18.))
            .rounded(px(9.))
            .bg(track)
            .flex()
            .items_center()
            .px(px(2.))
            .cursor_pointer()
            .when(on, |element| element.justify_end())
            .child(div().size(px(14.)).rounded(px(7.)).bg(gpui::white()))
    }

    /// Settings row container (left = label + subtitle, right = control).
    ///
    /// Give the left column `flex_1` **together with `min_w_0`** (the GPUI trap described at the top
    /// of this crate). Without `min_w_0`, a long subtitle (an MCP stdio command with an absolute
    /// path can exceed 100 characters) won't shrink and pushes the right control off, **collapsing
    /// the toggle to width 0 so it can't be clicked** (found in offscreen inspection on 2026-09-10).
    /// Also stop the control side from shrinking.
    pub(crate) fn pref_row(
        &self,
        label: String,
        sub: Option<String>,
        control: gpui::AnyElement,
    ) -> Div {
        self.pref_row_with_keywords(&[], label, sub, control)
    }

    /// Body of a settings row. While searching (O27), non-matching rows are **removed from the
    /// layout** (`display: none` doesn't remove the column gap). `keywords` are extra words matched
    /// in search besides the label and subtitle.
    pub(crate) fn pref_row_with_keywords(
        &self,
        keywords: &[&str],
        label: String,
        sub: Option<String>,
        control: gpui::AnyElement,
    ) -> Div {
        if !self.search_admits(keywords, &label, sub.as_deref()) {
            return div().hidden();
        }
        let theme = self.theme.clone();
        div()
            .flex()
            .items_center()
            .gap(px(10.))
            .px(px(12.))
            .py(px(9.))
            .rounded(px(8.))
            .bg(theme.bg2)
            .border_1()
            .border_color(theme.border)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(1.))
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .text_size(px(13.))
                            .text_color(theme.fg0)
                            .child(SharedString::from(label)),
                    )
                    .when_some(sub, |element, sub| {
                        element.child(
                            div()
                                .text_size(px(10.5))
                                .text_color(theme.fg2)
                                .child(SharedString::from(sub)),
                        )
                    }),
            )
            .child(div().flex_shrink_0().child(control))
    }

    /// Settings row container (top = label + subtitle, bottom = control spanning the whole row).
    ///
    /// **Never put a horizontally growing control (a row of chips) inside [`pref_row`]**. Its right
    /// column uses `flex_shrink_0`, so when the chips' total width exceeds the row, only the left
    /// column collapses to width 0; text without spaces wraps one character at a time and the
    /// **label looks vertical** (happened when themes grew to seven, 2026-09-13). Splitting top and
    /// bottom lets the control use the full row and wrap naturally with `flex_wrap`.
    pub(crate) fn pref_stack(
        &self,
        label: String,
        sub: Option<String>,
        control: gpui::AnyElement,
    ) -> Div {
        if !self.search_admits(&[], &label, sub.as_deref()) {
            return div().hidden();
        }
        let theme = self.theme.clone();
        div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .px(px(12.))
            .py(px(9.))
            .rounded(px(8.))
            .bg(theme.bg2)
            .border_1()
            .border_color(theme.border)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(1.))
                    .min_w_0()
                    .child(
                        div()
                            .text_size(px(13.))
                            .text_color(theme.fg0)
                            .child(SharedString::from(label)),
                    )
                    .when_some(sub, |element, sub| {
                        element.child(
                            div()
                                .text_size(px(10.5))
                                .text_color(theme.fg2)
                                .child(SharedString::from(sub)),
                        )
                    }),
            )
            .child(div().w_full().min_w_0().child(control))
    }

    /// Flip a bool preference (the mouse switch and the keyboard dispatch share this).
    pub(crate) fn toggle_pref(&mut self, key: &'static str, value: bool, cx: &mut Context<Self>) {
        self.set_pref_bool(key, !value, cx);
    }

    /// Pick a segmented value.
    pub(crate) fn choose_segment(
        &mut self,
        key: &'static str,
        value: &'static str,
        cx: &mut Context<Self>,
    ) {
        self.set_pref_string(key, value, cx);
    }

    /// Pick a numeric choice.
    pub(crate) fn choose_number(&mut self, key: &'static str, value: i64, cx: &mut Context<Self>) {
        self.set_pref_int(key, value, cx);
    }

    /// Step a numeric preference (the mouse buttons and the keyboard dispatch share this).
    pub(crate) fn step_pref(
        &mut self,
        key: &'static str,
        target: f64,
        is_int: bool,
        cx: &mut Context<Self>,
    ) {
        if is_int {
            self.set_pref_int(key, target as i64, cx)
        } else {
            self.set_pref_float(key, target, cx)
        }
    }

    pub(crate) fn toggle_row(
        &self,
        key: &'static str,
        idx: usize,
        label: String,
        sub: Option<String>,
        value: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let selected = self.focus_stop(FocusAction::Toggle { key, value });
        let control = self
            .focus_ring(selected, self.switch((key, idx), value, label.clone()))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |view, _, _window, cx| view.toggle_pref(key, value, cx)),
            )
            .into_any_element();
        self.pref_row_with_keywords(&[key], label, sub, control)
    }

    fn stepper_button(
        &self,
        key: &'static str,
        id: (&'static str, usize),
        glyph: &'static str,
        target: f64,
        is_int: bool,
        label: &str,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let theme = self.theme.clone();
        let selected = self.focus_stop(FocusAction::Step {
            key,
            target,
            is_int,
        });
        self.focus_ring(
            selected,
            div()
                .id(id)
                .role(Role::Button)
                .aria_label(format!("{label} {glyph}"))
                .size(px(22.))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(5.))
                .border_1()
                .border_color(theme.border)
                .text_size(px(13.))
                .text_color(theme.fg1)
                .cursor_pointer()
                .hover(|style| style.bg(theme.bg3).text_color(theme.fg0))
                .child(glyph)
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |view, _, _window, cx| {
                        view.step_pref(key, target, is_int, cx)
                    }),
                ),
        )
    }

    /// Numeric stepper ([−] value [+], clamped to min/max). Works for ints and floats.
    pub(crate) fn stepper_row(
        &self,
        key: &'static str,
        label: String,
        value: f64,
        min: f64,
        max: f64,
        step: f64,
        is_int: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let (dec, inc) = stepper_targets(value, min, max, step);
        let display = if value.fract() == 0.0 {
            format!("{}", value as i64)
        } else {
            format!("{value:.1}")
        };
        let control = div()
            .flex()
            .items_center()
            .gap(px(6.))
            .child(self.stepper_button(key, (key, 0), "−", dec, is_int, &label, cx))
            .child(
                div()
                    .min_w(px(28.))
                    .text_size(px(12.5))
                    .text_color(self.theme.fg0)
                    .child(SharedString::from(display)),
            )
            .child(self.stepper_button(key, (key, 1), "+", inc, is_int, &label, cx))
            .into_any_element();
        self.pref_row_with_keywords(&[key], label, None, control)
    }

    /// Segmented choice (pick one of several values; selected uses accent).
    pub(crate) fn segmented_row(
        &self,
        key: &'static str,
        label: String,
        options: &[(&'static str, String)],
        current: &str,
        cx: &mut Context<Self>,
    ) -> Div {
        self.segmented_row_with(key, label, None, options, current, cx)
    }

    /// Body of a segmented row.
    pub(crate) fn segmented_row_with(
        &self,
        key: &'static str,
        label: String,
        sub: Option<String>,
        options: &[(&'static str, String)],
        current: &str,
        cx: &mut Context<Self>,
    ) -> Div {
        let theme = self.theme.clone();
        let accent = self.accent;
        // Some rows have many choices, so wrap them (prevents overflow that makes choices
        // unclickable).
        let mut segments = div()
            .flex()
            .flex_wrap()
            .justify_end()
            .items_center()
            .gap(px(4.));
        for (idx, (value, display)) in options.iter().enumerate() {
            let chosen = *value == current;
            let value = *value;
            let focused = self.focus_stop(FocusAction::Segment { key, value });
            segments = segments.child(
                self.focus_ring(
                    focused,
                    div()
                        .id((key, idx))
                        .role(Role::Button)
                        .aria_label(display.clone())
                        .aria_selected(chosen)
                        .px(px(9.))
                        .py(px(3.))
                        .rounded(px(5.))
                        .text_size(px(11.5))
                        .when(chosen, |element| {
                            element.bg(accent.alpha(0.16)).text_color(accent)
                        })
                        .when(!chosen, |element| {
                            element
                                .text_color(theme.fg2)
                                .cursor_pointer()
                                .hover(|style| style.bg(theme.bg3).text_color(theme.fg0))
                        })
                        .child(SharedString::from(display.clone()))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |view, _, _window, cx| {
                                view.choose_segment(key, value, cx)
                            }),
                        ),
                ),
            );
        }
        // Also match choice names, so typing a displayed label lands on its row.
        let keywords: Vec<&str> = std::iter::once(key)
            .chain(options.iter().map(|(_, display)| display.as_str()))
            .collect();
        self.pref_row_with_keywords(&keywords, label, sub, segments.into_any_element())
    }

    /// Numeric choice (for settings whose values are numbers, like `terminal_scrollback`; selected
    /// uses accent). Looks like a segmented row, but segmented rows write string values, so numeric
    /// settings must use this (a string wouldn't type-check and couldn't be read).
    pub(crate) fn number_choice_row(
        &self,
        key: &'static str,
        label: String,
        sub: Option<String>,
        options: &[(i64, String)],
        current: i64,
        cx: &mut Context<Self>,
    ) -> Div {
        let theme = self.theme.clone();
        let accent = self.accent;
        let mut segments = div()
            .flex()
            .flex_wrap()
            .justify_end()
            .items_center()
            .gap(px(4.));
        for (idx, (value, display)) in options.iter().enumerate() {
            let chosen = *value == current;
            let value = *value;
            let focused = self.focus_stop(FocusAction::Number { key, value });
            segments = segments.child(
                self.focus_ring(
                    focused,
                    div()
                        .id((key, idx))
                        .role(Role::Button)
                        .aria_label(display.clone())
                        .aria_selected(chosen)
                        .px(px(9.))
                        .py(px(3.))
                        .rounded(px(5.))
                        .text_size(px(11.5))
                        .when(chosen, |element| {
                            element.bg(accent.alpha(0.16)).text_color(accent)
                        })
                        .when(!chosen, |element| {
                            element
                                .text_color(theme.fg2)
                                .cursor_pointer()
                                .hover(|style| style.bg(theme.bg3).text_color(theme.fg0))
                        })
                        .child(SharedString::from(display.clone()))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |view, _, _window, cx| {
                                view.choose_number(key, value, cx)
                            }),
                        ),
                ),
            );
        }
        let keywords: Vec<&str> = std::iter::once(key)
            .chain(options.iter().map(|(_, display)| display.as_str()))
            .collect();
        self.pref_row_with_keywords(&keywords, label, sub, segments.into_any_element())
    }
    /// Fractional stepper with a subtitle. `stepper_row` can't have one, so use this only for
    /// settings that need an explanation.
    pub(crate) fn stepper_row_with_sub(
        &self,
        key: &'static str,
        label: String,
        sub: String,
        value: f64,
        min: f64,
        max: f64,
        step: f64,
        cx: &mut Context<Self>,
    ) -> Div {
        let control = div()
            .flex()
            .items_center()
            .gap(px(6.))
            .child(self.stepper_button(
                key,
                (key, 0),
                "−",
                (value - step).max(min),
                true,
                &label,
                cx,
            ))
            .child(
                div()
                    .min_w(px(28.))
                    .text_size(px(12.5))
                    .text_color(self.theme.fg0)
                    .child(SharedString::from(format!("{}", value as i64))),
            )
            .child(self.stepper_button(
                key,
                (key, 1),
                "+",
                (value + step).min(max),
                true,
                &label,
                cx,
            ))
            .into_any_element();
        self.pref_row_with_keywords(&[key], label, Some(sub), control)
    }

    /// Shadow under a modal dialog card (the same depth for every dialog).
    pub(crate) fn dialog_shadow() -> Vec<BoxShadow> {
        vec![BoxShadow::new(px(0.), px(12.), gpui::hsla(0., 0., 0., 0.5)).blur_radius(px(28.))]
    }

    /// Full-surface dimmed backdrop for a modal dialog. Clicking outside the card runs `dismiss`.
    pub(crate) fn modal(
        card: impl IntoElement,
        dismiss: impl Fn(&mut SettingsView, &mut Context<SettingsView>) + 'static,
        cx: &mut Context<SettingsView>,
    ) -> gpui::AnyElement {
        div()
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .bg(gpui::hsla(0., 0., 0., 0.25))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |view, _, _window, cx| dismiss(view, cx)),
            )
            .child(card)
            .into_any_element()
    }
}

/// Agent logo (a stock SVG in brand colors, or a rounded monogram if none). Fit in a 26px frame.
pub(crate) fn agent_logo(
    icon: Option<&'static str>,
    monogram: String,
    brand: u32,
) -> gpui::AnyElement {
    match icon {
        Some(path) => div()
            .flex_none()
            .size(px(26.))
            .flex()
            .items_center()
            .justify_center()
            .child(svg().path(path).size(px(20.)).text_color(gpui::rgb(brand)))
            .into_any_element(),
        None => div()
            .flex_none()
            .size(px(26.))
            .rounded(px(7.))
            .flex()
            .items_center()
            .justify_center()
            .bg(gpui::rgb(brand))
            .text_size(px(12.))
            .font_weight(FontWeight::BOLD)
            .text_color(gpui::white())
            .child(SharedString::from(monogram))
            .into_any_element(),
    }
}
