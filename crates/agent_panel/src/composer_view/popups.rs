//! `/` command and `@` mention popups anchored above the composer input (O2).
//!
//! Split out of `composer_view.rs`, which was over the file-size cap. The popups read the
//! completion state (`composer/completions.rs`) and are positioned by the composer's input card.

use super::*;

impl AgentPanel {
    /// Composer `/` completion (O2), overlaid just above the composer. Surface matches the ＋context and selector-pill menus
    /// (bg2, 1px border, radius 8, shadow), with **neutral colors** (selected row bg3, no identity color, §1.3).
    /// While typing a command name, show candidates (name, argument hint, description); once `/name ` is typed with the argument
    /// still empty, show only that command's argument hint on one line.
    pub(crate) fn render_slash_popup(
        &self,
        composer_focused: bool,
        cx: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
        if !composer_focused || self.slash.input == SlashInput::Inactive {
            return None;
        }
        let theme = self.theme.clone();
        let commands = self.slash_commands(cx);
        let display_name = |name: &str| -> SharedString {
            if name.starts_with('$') {
                SharedString::from(name.to_string())
            } else {
                SharedString::from(format!("/{name}"))
            }
        };
        let card = || {
            div()
                .id("slash-popup")
                .role(Role::ListBox)
                .flex()
                .flex_col()
                .w_full()
                .bg(theme.bg2)
                .border_1()
                .border_color(theme.border)
                .rounded(px(8.))
                .p(px(4.))
                .shadow(vec![gpui::BoxShadow::new(
                    px(0.),
                    px(6.),
                    gpui::hsla(0., 0., 0., 0.4),
                )
                .blur_radius(px(16.))])
                // Do not pass clicks or wheel events through to the transcript below.
                .occlude()
        };
        let body = match &self.slash.input {
            SlashInput::Query(_) => {
                let items = self.slash_popup_items(cx);
                if items.is_empty() {
                    return None;
                }
                let selected = self.slash.selected.min(items.len() - 1);
                // Scroll the window so the selected row is always visible.
                let start = selected.saturating_sub(SLASH_POPUP_ROWS - 1);
                let rows = items
                    .iter()
                    .enumerate()
                    .skip(start)
                    .take(SLASH_POPUP_ROWS)
                    .filter_map(|(position, &command_index)| {
                        let command = commands.get(command_index)?;
                        let is_selected = position == selected;
                        let name = display_name(&command.name);
                        Some(
                            div()
                                .id(("slash-command", position))
                                .role(Role::ListBoxOption)
                                .aria_label(name.clone())
                                .aria_selected(is_selected)
                                .aria_position_in_set(position + 1)
                                .aria_size_of_set(items.len())
                                .flex()
                                .items_center()
                                .gap(px(8.))
                                .px(px(9.))
                                .py(px(4.))
                                .rounded(px(5.))
                                .cursor_pointer()
                                .when(is_selected, |row| row.bg(theme.bg3))
                                .hover(|style| style.bg(theme.bg3))
                                .child(
                                    div()
                                        .flex_none()
                                        .text_size(px(12.))
                                        .text_color(if is_selected { theme.fg0 } else { theme.fg1 })
                                        .child(name),
                                )
                                // Italicize the argument hint to distinguish it from the description (both fg2; no new colors).
                                .children(command.hint.clone().map(|hint| {
                                    div()
                                        .flex_none()
                                        .max_w(px(200.))
                                        .truncate()
                                        .italic()
                                        .text_size(px(11.))
                                        .text_color(theme.fg2)
                                        .child(hint)
                                }))
                                // Cut the description to one line in the remaining width (wrapping body in a flex row uses flex_1 + min_w_0).
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .truncate()
                                        .text_size(px(11.))
                                        .text_color(theme.fg2)
                                        .child(command.description.clone()),
                                )
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(move |this, _, _window, cx| {
                                        this.accept_slash_command(command_index, cx);
                                        cx.notify();
                                    }),
                                ),
                        )
                    })
                    .collect::<Vec<_>>();
                card().children(rows).child(
                    div()
                        .mt(px(2.))
                        .px(px(9.))
                        .pt(px(4.))
                        .pb(px(2.))
                        .border_t_1()
                        .border_color(theme.border)
                        .text_size(px(10.))
                        .text_color(theme.fg2)
                        .child(SharedString::from(i18n::t!(
                            "agent.slash_footer",
                            "count" => items.len()
                        ))),
                )
            }
            SlashInput::AwaitingArgs(name) => {
                let hint = commands
                    .iter()
                    .find(|command| command.name == *name)
                    .and_then(|command| command.hint.clone())?;
                card().child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .px(px(9.))
                        .py(px(4.))
                        .child(
                            div()
                                .flex_none()
                                .text_size(px(12.))
                                .text_color(theme.fg1)
                                .child(display_name(name)),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .italic()
                                .text_size(px(11.))
                                .text_color(theme.fg2)
                                .child(hint),
                        ),
                )
            }
            SlashInput::Inactive => return None,
        };
        Some(
            div()
                .absolute()
                .left(px(12.))
                .right(px(12.))
                // Attach to the top of the composer (which auto-grows, so do not fix in px). Float 4px above.
                .bottom(relative(1.))
                .pb(px(4.))
                .child(body)
                .into_any_element(),
        )
    }

    /// Composer `@` completion. Uses the same candidates and order as the ＋context modal picker (`file_candidates`),
    /// with rows styled as filename + folder. The input is the composer itself, so completion is inline.
    pub(crate) fn render_mention_popup(
        &self,
        composer_focused: bool,
        cx: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
        if !composer_focused || !self.mention.open() {
            return None;
        }
        let theme = self.theme.clone();
        let accent = self.active_color();
        let selected = self
            .mention
            .selected
            .min(self.mention.candidates.len().saturating_sub(1));
        let attached: Vec<SharedString> = self
            .threads
            .get(self.active)
            .map(|thread| thread.context.clone())
            .unwrap_or_default();
        let candidate_count = self.mention.candidates.len();
        let rows = self
            .mention
            .candidates
            .iter()
            .enumerate()
            .map(|(index, path)| {
                let (name, directory) = split_file_label(path);
                let is_selected = index == selected;
                let already = attached.contains(path);
                div()
                    .id(("mention-file", index))
                    .role(Role::ListBoxOption)
                    .aria_label(name.clone())
                    .aria_description(directory.clone())
                    .aria_selected(is_selected)
                    .aria_position_in_set(index + 1)
                    .aria_size_of_set(candidate_count)
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .px(px(9.))
                    .py(px(4.))
                    .rounded(px(5.))
                    .cursor_pointer()
                    .when(is_selected, |row| row.bg(theme.bg3))
                    .hover(|style| style.bg(theme.bg3))
                    .child(
                        div()
                            .flex_none()
                            .text_size(px(11.))
                            .text_color(if already {
                                accent
                            } else if is_selected {
                                theme.fg0
                            } else {
                                theme.fg1
                            })
                            .child(if already { "✓" } else { "↗" }),
                    )
                    .child(
                        div()
                            .flex_none()
                            .text_size(px(12.))
                            .text_color(if is_selected { theme.fg0 } else { theme.fg1 })
                            .child(name),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(11.))
                            .text_color(theme.fg2)
                            .child(directory),
                    )
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, _, cx| {
                            this.accept_mention(index, cx);
                            cx.notify();
                        }),
                    )
            });
        Some(
            div()
                .absolute()
                .left(px(12.))
                .right(px(12.))
                // Attach to the top of the composer like `/` completion (which auto-grows, so do not fix in px).
                .bottom(relative(1.))
                .pb(px(4.))
                .child(
                    div()
                        .id("mention-popup")
                        .role(Role::ListBox)
                        .flex()
                        .flex_col()
                        .w_full()
                        .bg(theme.bg2)
                        .border_1()
                        .border_color(theme.border)
                        .rounded(px(8.))
                        .p(px(4.))
                        .shadow(vec![gpui::BoxShadow::new(
                            px(0.),
                            px(6.),
                            gpui::hsla(0., 0., 0., 0.4),
                        )
                        .blur_radius(px(16.))])
                        .occlude()
                        .children(rows)
                        .child(
                            div()
                                .mt(px(2.))
                                .px(px(9.))
                                .pt(px(4.))
                                .pb(px(2.))
                                .border_t_1()
                                .border_color(theme.border)
                                .text_size(px(10.))
                                .text_color(theme.fg2)
                                .child(SharedString::from(i18n::t!("agent.mention_footer"))),
                        ),
                )
                .into_any_element(),
        )
    }
}
