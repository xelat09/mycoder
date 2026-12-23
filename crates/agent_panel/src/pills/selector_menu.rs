use super::*;

use gpui::Role;

impl AgentPanel {
    /// Dropdown for an open selector pill (sets a value on the active thread). Positioned absolutely as a child of the pill,
    /// opening **directly above the pill**. Right-aligned pills (Model/Effort) align to the right edge so they do not overflow the panel.
    /// Fade in and rise slightly once on appearance (with_animation, one-shot, so idle stays at 0%).
    /// The keystrokes are owned by [`Self::on_selector_menu_key`]: typing filters the rows live
    /// (↑/↓ move the highlight, Enter accepts, Esc closes — including by mouse), so long model
    /// lists stay usable from the keyboard.
    pub(crate) fn render_selector_menu(
        &self,
        selector: Selector,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let theme = self.theme.clone();
        let current = self.selector_value(selector);
        // Only real choices advertised by the agent. mycoder does not fabricate candidates.
        let options = self.selector_menu_options(selector, cx);
        let highlighted = self
            .selector_filter
            .as_ref()
            .map(|(_, highlighted)| *highlighted);
        let filter = self
            .selector_filter
            .as_ref()
            .map(|(filter, _)| filter.clone())
            .unwrap_or_default();
        let align_right = matches!(selector, Selector::Model | Selector::Effort);
        let option_count = options.len();
        let menu = div()
            .id("selector-menu")
            .role(Role::Menu)
            .aria_label(i18n::t!(selector.label_key()))
            .absolute()
            .bottom(px(24.)) // open slightly above the pill (~20px tall)
            .when(align_right, |element| element.right(px(0.)))
            .when(!align_right, |element| element.left(px(0.)))
            .w(px(180.))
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
            .p(px(4.))
            // Close when anything else is pressed: tabs, transcript, another pill, or outside the panel.
            .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                this.open_menu = None;
                this.close_selector_menu_state(cx);
            }))
            // Typed filter (empty = everything): a thin header so the state is visible while typing.
            .when(!filter.is_empty(), |element| {
                element.child(
                    div()
                        .flex()
                        .justify_between()
                        .px(px(9.))
                        .py(px(3.))
                        .text_size(px(10.))
                        .text_color(theme.fg2)
                        .child(SharedString::from(format!("⌕ {filter}▏")))
                        .child(SharedString::from(format!(
                            "{}/{}",
                            options.len(),
                            self.selector_choices(selector, cx).len()
                        ))),
                )
            })
            .children(
                options
                    .into_iter()
                    .enumerate()
                    .map(|(option_index, option)| {
                        // Match by **value_id**. Comparing display names would make the selection disappear over spelling differences.
                        let selected = option.value == current;
                        let is_highlighted = highlighted == Some(option_index);
                        div()
                            .id(("selector-option", option_index))
                            .role(Role::MenuItem)
                            .aria_label(option.label.clone())
                            .aria_selected(selected)
                            .aria_position_in_set(option_index + 1)
                            .aria_size_of_set(option_count)
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .px(px(9.))
                            .py(px(5.))
                            .rounded(px(5.))
                            .text_size(px(12.))
                            .text_color(if selected || is_highlighted {
                                theme.fg0
                            } else {
                                theme.fg1
                            })
                            .cursor_pointer()
                            .when(selected || is_highlighted, |element| element.bg(theme.bg3))
                            .hover(|style| style.bg(theme.bg3))
                            // Only agent selection gets a brand badge (Mode/Model/Effort are text-only)
                            .when(selector == Selector::Agent, |element| {
                                element.child(agent_badge(&option.label, 14.))
                            })
                            .child(option.label.clone())
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |this, _, _window, cx| {
                                    cx.stop_propagation(); // prevent the pill's toggle from firing again and reopening
                                    this.select_option(selector, option.value.clone(), cx)
                                }),
                            )
                    }),
            );
        if cx.reduce_motion() {
            menu.into_any_element()
        } else {
            menu.with_animation(
                "selector-menu",
                Animation::new(std::time::Duration::from_millis(120))
                    .with_easing(gpui::ease_out_quint()),
                |element, delta| {
                    element
                        .opacity(delta)
                        .bottom(px(24.0 - 6.0 * (1.0 - delta)))
                },
            )
            .into_any_element()
        }
    }
}

impl AgentPanel {
    /// Selector pills at the bottom of the composer (Zed-style; click to open a dropdown).
    /// Bottom composer selector control. Zed-style "text + chevron" = **no border or fill**,
    /// with a faint surface appearing only on hover. Color the label with the thread color (accent) only while open (not a chip).
    pub(crate) fn render_selector_pill(
        &self,
        selector: Selector,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = self.theme.clone();
        // Build choices once and derive both the label and the inactive state from them (do not build twice per render).
        let choices = self.selector_choices(selector, cx);
        let current = self.selector_value(selector);
        let value = label_for(&choices, &current);
        let (id, kind_key) = match selector {
            Selector::Agent => ("pill-agent", "agent.pill_kind_agent"),
            Selector::Mode => ("pill-mode", "agent.pill_kind_mode"),
            Selector::Model => ("pill-model", "agent.pill_kind_model"),
            Selector::Effort => ("pill-effort", "agent.pill_kind_effort"),
        };
        // An unset pill used to show a bare "—" (it read as broken); the pill's own kind in muted
        // fg says what the control is while still looking unset.
        let unset = value.as_ref() == SELECTOR_UNSET;
        let is_open = self.open_menu == Some(selector);
        // No choices means no advertisements yet. To avoid a **clickable surface that shows nothing**,
        // remove the chevron and do not accept clicks (lesson from JOURNAL 2026-07-27, "a screen that looks clickable but is dead").
        // The Agent pill stays clickable even after conversation starts: choosing another agent opens a new thread
        // (we do not mix into the same transcript). So it is inactive only when there are no advertisements.
        let locked = choices.is_empty();
        let accent = self.active_color();
        let mut tip = i18n::t!(selector.label_key());
        if locked {
            tip = i18n::t!("agent.pill_awaiting_agent");
        } else if selector == Selector::Agent && self.agent_selector_locked() {
            // Make it clear that we keep the current thread and open a new one for the chosen agent.
            tip = i18n::t!("agent.pill_agent_switch_new");
        }
        // Connection (issue #38 H3 / §5-2): do not hide the fact that a third-party connection is plugged into Claude Code. Add the
        // connection name to the agent pill (launch connection for a running session, otherwise the one current settings would use).
        let connection = (selector == Selector::Agent)
            .then(|| self.active_connection_name(cx))
            .flatten();
        if let Some(connection) = &connection {
            tip = format!(
                "{tip}\n{}",
                i18n::t!("agent.pill_connection", "connection" => connection.as_ref())
            );
        }
        let label_color = if is_open {
            accent
        } else if unset {
            theme.fg2
        } else {
            theme.fg1
        };
        let mut pill = div()
            .id(id)
            .role(Role::Button)
            .aria_label(tip.clone())
            .aria_expanded(is_open)
            .aria_disabled(locked)
            .relative() // position the dropdown absolutely relative to this pill (prevents misalignment)
            .flex()
            .items_center()
            .gap(px(3.))
            .px(px(5.))
            .py(px(2.))
            .rounded(px(4.))
            .text_size(px(12.))
            .text_color(label_color)
            .when(is_open, |element| element.bg(theme.bg2))
            // Only the agent pill gets a brand badge (same stock as tab/List rows), so the destination is obvious even when closed.
            .when(selector == Selector::Agent, |element| {
                element.child(agent_badge(&value, 12.))
            })
            .child(if unset {
                SharedString::from(i18n::t!(kind_key))
            } else {
                value.clone()
            })
            .when_some(connection, |element, connection| {
                element.child(
                    div()
                        .text_color(theme.fg2)
                        .child(SharedString::from(format!("· {connection}"))),
                )
            })
            .tooltip(Tooltip::text(tip, theme.clone()));
        if !locked {
            pill = pill
                .cursor_pointer()
                // Faint fill only on hover and open; text brightens slightly on hover.
                .hover(|style| {
                    style
                        .bg(theme.bg2)
                        .text_color(if is_open { accent } else { theme.fg0 })
                })
                .child(div().text_size(px(8.)).text_color(theme.fg2).child("▾"))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, window, cx| {
                        // Even if the menu's mouse-down-out closes first, prevent the previously open pill from reopening.
                        if is_open {
                            this.open_menu = None;
                            this.close_selector_menu_state(cx);
                        } else {
                            this.toggle_menu(selector, window, cx);
                        }
                    }),
                );
        }
        // When open, draw the dropdown directly above this pill (pill-relative, so no misalignment). Draw on top:
        // GPUI draws borders after children, so crossing the border in a short composer (Fleet embed) would show through.
        pill.when(is_open, |element| {
            element.child(gpui::deferred(self.render_selector_menu(selector, cx)).with_priority(1))
        })
    }
}
