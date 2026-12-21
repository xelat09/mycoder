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
