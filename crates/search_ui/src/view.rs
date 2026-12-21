//! The search overlay's drawing: the query row (a real single-line `EditorView`), the
//! grouped result list and the footer hints. State and the search lifecycle live in
//! `lib.rs` and `stream.rs`.

use crate::{scope_label, SearchPanel, SearchPanelEvent, MAX_ROWS};
use editor_view::{
    Backspace, Cancel, InsertNewline, MoveDown, MoveUp, Newline, Outdent, Paste, TabIndent,
};
use gpui::{
    div, prelude::*, px, Context, FontWeight, IntoElement, MouseButton, Render, SharedString,
    Window,
};
use ui::Tooltip;

impl Render for SearchPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme.clone();
        let accent = self.accent;
        let placeholder = if self.query.is_empty() && self.scope.is_some() {
            i18n::t!("searchpanel.placeholder_scoped")
        } else if self.query.is_empty() {
            i18n::t!("searchpanel.placeholder")
        } else {
            String::new()
        };
        let toggle = |id, label, active, tip| {
            div()
                .id(id)
                .flex()
                .items_center()
                .justify_center()
                .size(px(22.))
                .rounded(px(5.))
                .text_size(px(11.))
                .text_color(if active { theme.fg0 } else { theme.fg2 })
                .cursor_pointer()
                .when(active, |element| element.bg(accent.alpha(0.16)))
                .hover(|style| style.bg(theme.bg3).text_color(theme.fg0))
                .child(label)
                .tooltip(Tooltip::text(tip, theme.clone()))
        };
        let summary = match &self.error {
            _ if self.running => SharedString::from(i18n::t!("searchpanel.searching")),
            Some(error) => error.clone(),
            None if self.results_query.is_some() => {
                let mut text = i18n::t!(
                    "searchpanel.results",
                    "n" => self.total_matches(),
                    "files" => self.results.len()
                );
                if let Some(summary) = &self.summary {
                    if summary.skipped_binary + summary.skipped_large > 0 {
                        text.push_str(" · ");
                        text.push_str(&i18n::t!(
                            "searchpanel.skipped",
                            "binary" => summary.skipped_binary,
                            "large" => summary.skipped_large
                        ));
                    }
                    if summary.truncated {
                        text.push_str(" · ");
                        text.push_str(&i18n::t!("searchpanel.capped", "n" => summary.matches));
                    }
                    if summary.files_limited {
                        text.push_str(" · ");
                        text.push_str(&i18n::t!(
                            "searchpanel.files_limited",
                            "n" => summary.files_listed
                        ));
                    }
                }
                SharedString::from(text)
            }
            None => SharedString::from(i18n::t!("searchpanel.hint_enter")),
        };
        let summary_color = if self.error.is_some() {
            theme.err
        } else {
            theme.fg2
        };

        let mut rows = Vec::new();
        let mut flat_index = 0usize;
        let mut truncated = false;
        'files: for (file_index, file) in self.results.iter().enumerate() {
            let relative = file
                .path
                .strip_prefix(&self.root)
                .unwrap_or(file.path.as_path())
                .to_string_lossy()
                .to_string();
            rows.push(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .px(px(10.))
                    .pt(px(7.))
                    .pb(px(2.))
                    .child(div().text_color(theme.fg2).child("⌕"))
                    .child(
                        div()
                            .flex_1()
                            .overflow_hidden()
                            .text_size(px(11.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.fg1)
                            .child(SharedString::from(relative)),
                    )
                    .child(
                        div()
                            .flex_none()
                            .text_size(px(10.5))
                            .text_color(theme.fg2)
                            .child(SharedString::from(file.matches.len().to_string())),
                    )
                    .into_any_element(),
            );
            for (match_index, found) in file.matches.iter().enumerate() {
                if flat_index >= MAX_ROWS {
                    truncated = true;
                    break 'files;
                }
                let raw = found.line_text.trim_end();
                let lead = raw.len() - raw.trim_start().len();
                let line = &raw[lead..];
                let start = found.column.saturating_sub(lead).min(line.len());
                let end = (found.column + found.byte_range.len())
                    .saturating_sub(lead)
                    .clamp(start, line.len());
                let (prefix, rest) = line.split_at(start);
                let (matched, suffix) = rest.split_at(end - start);
                let selected = flat_index == self.selected;
                rows.push(
                    div()
                        .id(("search-hit", flat_index))
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .h(ui::row_height(cx, 20.))
                        .pl(px(28.))
                        .pr(px(10.))
                        .rounded(px(4.))
                        .cursor_pointer()
                        .when(selected, |element| element.bg(accent.alpha(0.16)))
                        .hover(|style| style.bg(theme.bg3))
                        .child(
                            div()
                                .flex_none()
                                .w(px(34.))
                                .text_size(px(10.5))
                                .text_color(theme.fg2)
                                .child(SharedString::from((found.line + 1).to_string())),
                        )
                        .child(
                            div()
                                .flex_1()
                                .flex()
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .text_size(px(12.))
                                .text_color(theme.fg1)
                                .child(SharedString::from(prefix.to_string()))
                                .child(
                                    div()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(accent)
                                        .child(SharedString::from(matched.to_string())),
                                )
                                .child(SharedString::from(suffix.to_string())),
                        )
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, _, window, cx| {
                                let Some(file) = this.results.get(file_index) else {
                                    return;
                                };
                                let Some(found) = file.matches.get(match_index) else {
                                    return;
                                };
                                cx.emit(SearchPanelEvent::OpenMatch {
                                    path: file.path.clone(),
                                    line: found.line,
                                    column: found.column,
                                });
                                window.focus(&this.return_focus, cx);
                            }),
                        )
                        .into_any_element(),
                );
                flat_index += 1;
            }
        }
        if truncated {
            rows.push(
                div()
                    .px(px(10.))
                    .py(px(4.))
                    .text_size(px(10.5))
                    .text_color(theme.fg2)
                    .child(SharedString::from(
                        i18n::t!("searchpanel.truncated", "n" => MAX_ROWS),
                    ))
                    .into_any_element(),
            );
        }

        let focus = self.focus.clone();
        div()
            .absolute()
            .inset_0()
            .track_focus(&focus)
            // Capture navigation and Enter before the input editor handles them.
            .capture_action(cx.listener(|this, _: &MoveUp, _, cx| {
                cx.stop_propagation();
                this.select_previous(cx);
            }))
            .capture_action(cx.listener(|this, _: &MoveDown, _, cx| {
                cx.stop_propagation();
                this.select_next(cx);
            }))
            .capture_action(cx.listener(|this, _: &Newline, window, cx| {
                // While an IME is composing, Enter confirms the composition instead.
                if this.composing(cx) {
                    return;
                }
                cx.stop_propagation();
                this.submit(window, cx);
            }))
            .capture_action(cx.listener(|_: &mut Self, _: &InsertNewline, _, cx| {
                cx.stop_propagation();
            }))
            .capture_action(cx.listener(|_: &mut Self, _: &TabIndent, _, cx| {
                cx.stop_propagation();
            }))
            .capture_action(cx.listener(|_: &mut Self, _: &Outdent, _, cx| {
                cx.stop_propagation();
            }))
            .capture_action(cx.listener(|this, _: &Paste, _, cx| {
                cx.stop_propagation();
                this.paste_first_line(cx);
            }))
            .capture_action(cx.listener(|this, _: &Backspace, _, cx| {
                if this.backspace_or_clear_scope(cx) {
                    cx.stop_propagation();
                }
            }))
            .on_action(cx.listener(|this, _: &Cancel, window, cx| {
                if this.composing(cx) {
                    return;
                }
                this.dismiss(window, cx);
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| this.dismiss(window, cx)),
            )
            .flex()
            .flex_col()
            .items_center()
            .pt(px(96.))
            .child(
                div()
                    .w(px(720.))
                    .flex()
                    .flex_col()
                    .bg(theme.bg2)
                    .rounded(px(12.))
                    .border_1()
                    .border_color(theme.border)
                    .shadow(vec![gpui::BoxShadow::new(
                        px(0.),
                        px(10.),
                        gpui::hsla(0., 0., 0., 0.45),
                    )
                    .blur_radius(px(28.))])
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .px_3()
                            .py_2()
                            .border_b_1()
                            .border_color(theme.border)
                            .child(div().flex_none().text_color(theme.fg2).child("⌕"))
                            // Scope chip (Search in folder, D18): cleared by × or by Backspace
                            // on an empty query.
                            .when_some(
                                scope_label(&self.root, self.scope.as_deref()),
                                |row, label| {
                                    row.child(
                                        div()
                                            .id("search-scope")
                                            .flex_none()
                                            .flex()
                                            .items_center()
                                            .gap(px(2.))
                                            .pl(px(7.))
                                            .pr(px(2.))
                                            .rounded(px(5.))
                                            .bg(theme.bg3)
                                            .text_size(px(11.))
                                            .text_color(theme.fg1)
                                            .child(SharedString::from(i18n::t!(
                                                "searchpanel.scope",
                                                "path" => label
                                            )))
                                            .child(
                                                div()
                                                    .id("search-scope-clear")
                                                    .px(px(4.))
                                                    .rounded(px(4.))
                                                    .text_color(theme.fg2)
                                                    .cursor_pointer()
                                                    .hover(|style| style.text_color(theme.fg0))
                                                    .child("×")
                                                    .tooltip(Tooltip::text(
                                                        i18n::t!("searchpanel.scope_clear", "key" => keymap_core::keystroke_label("backspace")),
                                                        theme.clone(),
                                                    ))
                                                    .on_mouse_down(
                                                        MouseButton::Left,
                                                        cx.listener(|this, _, _window, cx| {
                                                            cx.stop_propagation();
                                                            this.set_scope(None, cx);
                                                        }),
                                                    ),
                                            ),
                                    )
                                },
                            )
                            // Real single-line input (IME, caret, paste and selection work here).
                            // Match the terminal search field: a stable id, enough height for the
                            // editor's line, and a placeholder offset past the caret.
                            .child(
                                div()
                                    .id("search-query")
                                    .relative()
                                    .flex()
                                    .items_center()
                                    .flex_1()
                                    .min_w_0()
                                    .h(px(24.))
                                    .px(px(8.))
                                    .rounded(px(6.))
                                    .bg(theme.bg1)
                                    .border_1()
                                    .border_color(accent)
                                    .overflow_hidden()
                                    .cursor(gpui::CursorStyle::IBeam)
                                    .text_size(px(12.))
                                    .child(self.input.clone())
                                    .when(!placeholder.is_empty(), |field| {
                                        field.child(
                                            div()
                                                .absolute()
                                                .inset_0()
                                                .pl(px(10.))
                                                .pr(px(8.))
                                                .flex()
                                                .items_center()
                                                .overflow_hidden()
                                                .whitespace_nowrap()
                                                .text_color(theme.fg2)
                                                .child(placeholder.clone()),
                                        )
                                    }),
                            )
                            .child(
                                toggle(
                                    "search-case",
                                    "Aa",
                                    self.case_sensitive,
                                    i18n::t!("searchpanel.case_tip"),
                                )
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(|this, _, _window, cx| {
                                        cx.stop_propagation();
                                        this.toggle_case(cx);
                                    }),
                                ),
                            )
                            .child(
                                toggle(
                                    "search-regex",
                                    ".*",
                                    self.is_regex,
                                    i18n::t!("searchpanel.regex_tip"),
                                )
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(|this, _, _window, cx| {
                                        cx.stop_propagation();
                                        this.toggle_regex(cx);
                                    }),
                                ),
                            ),
                    )
                    .child(
                        div()
                            .px_3()
                            .py(px(4.))
                            .text_size(px(11.))
                            .text_color(summary_color)
                            .child(summary),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .max_h(px(440.))
                            .overflow_hidden()
                            .pb_1()
                            .children(rows),
                    )
                    .child(
                        div()
                            .flex()
                            .gap(px(12.))
                            .px_3()
                            .py(px(5.))
                            .border_t_1()
                            .border_color(theme.border)
                            .text_size(px(10.5))
                            .text_color(theme.fg2)
                            .child(SharedString::from(i18n::t!("searchpanel.hint_search")))
                            .child(SharedString::from(i18n::t!("searchpanel.hint_select")))
                            .child(SharedString::from(i18n::t!("searchpanel.hint_close"))),
                    ),
            )
    }
}
