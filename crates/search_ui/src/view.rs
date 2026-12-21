//! The search tab's drawing: query row (a real single-line `EditorView`, scope chip, `Aa` /
//! `.*` toggles), summary line, the virtualized grouped result list and footer hints. It
//! fills the tab body (no backdrop, no floating card); state and the search lifecycle live
//! in `lib.rs` and `stream.rs`, the row model in `rows.rs`.

use crate::{scope_label, Row, SearchPanel, MAX_LINES_PER_FILE};
use editor_view::{
    Backspace, Cancel, InsertNewline, MoveDown, MoveUp, Newline, Outdent, Paste, TabIndent,
};
use gpui::{
    div, prelude::*, px, Context, FontWeight, IntoElement, MouseButton, Render, SharedString,
    Window,
};
use std::ops::Range;
use ui::{scrollbar, ScrollPageDown, ScrollPageUp, ScrollToBottom, ScrollToTop, Tooltip};

impl Render for SearchPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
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

        let rows_len = self.rows.len();
        let list = gpui::uniform_list(
            "search-results",
            rows_len,
            cx.processor(move |this, range: Range<usize>, _window, cx| {
                range
                    .map(|index| this.render_row(index, cx))
                    .collect::<Vec<_>>()
            }),
        )
        .track_scroll(&self.list_scroll)
        .size_full();

        let focus = self.focus.clone();
        div()
            .id("search-tab")
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .bg(theme.bg1)
            .text_size(px(12.))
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
            .capture_action(cx.listener(|this, _: &ScrollPageUp, _, cx| {
                cx.stop_propagation();
                this.select_page(-1, cx);
            }))
            .capture_action(cx.listener(|this, _: &ScrollPageDown, _, cx| {
                cx.stop_propagation();
                this.select_page(1, cx);
            }))
            .capture_action(cx.listener(|this, _: &ScrollToTop, _, cx| {
                cx.stop_propagation();
                this.select_edge(false, cx);
            }))
            .capture_action(cx.listener(|this, _: &ScrollToBottom, _, cx| {
                cx.stop_propagation();
                this.select_edge(true, cx);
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
            // Query row: icon, scope chip, the real input, case / regex toggles.
            .child(
                div()
                    .flex_none()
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
                                    )
                            )
                        },
                    )
                    // Real single-line input (IME, caret, paste and selection work here).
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
                            .border_color(theme.border)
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
            // Summary line (live while searching, then the final count plus notices).
            .child(
                div()
                    .flex_none()
                    .px_3()
                    .py(px(4.))
                    .text_size(px(11.))
                    .text_color(summary_color)
                    .child(summary),
            )
            // Results fill the rest of the tab, virtualized: one frame's work is
            // proportional to the visible rows (D25, like the Explorer tree).
            .child(
                div()
                    .id("search-results-area")
                    .flex_1()
                    .min_h_0()
                    .relative()
                    .child(list)
                    .child(scrollbar(
                        "search-scrollbar",
                        ui::ScrollTarget::Div(self.list_scroll.0.borrow().base_handle.clone()),
                        &self.list_scrollbar,
                        &theme,
                        window,
                    )),
            )
            .child(
                div()
                    .flex_none()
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
            )
    }
}

impl SearchPanel {
    /// One element per row in `index` (called by the `uniform_list` for visible rows only).
    fn render_row(&mut self, index: usize, cx: &mut Context<Self>) -> gpui::AnyElement {
        let theme = self.theme.clone();
        let accent = self.accent;
        let Some(row) = self.rows.get(index) else {
            return div().into_any_element();
        };
        match row {
            Row::File { file } => {
                let file = *file;
                let Some(file_match) = self.results.get(file) else {
                    return div().into_any_element();
                };
                let collapsed = self.collapsed.contains(&file);
                let relative = file_match
                    .path
                    .strip_prefix(&self.root)
                    .unwrap_or(file_match.path.as_path())
                    .to_string_lossy()
                    .to_string();
                let (dir, name) = match relative.rsplit_once('/') {
                    Some((dir, name)) => (format!("{dir}/"), name.to_string()),
                    None => (String::new(), relative.clone()),
                };
                div()
                    .id(("search-file-row", file))
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .h(ui::row_height(cx, 20.))
                    .px(px(12.))
                    .mt(px(4.))
                    .rounded(px(4.))
                    .cursor_pointer()
                    .hover(|style| style.bg(theme.bg3))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, _window, cx| {
                            this.toggle_collapse(file, cx);
                        }),
                    )
                    .child(
                        div()
                            .flex_none()
                            .w(px(12.))
                            .text_size(px(10.))
                            .text_color(theme.fg2)
                            .child(if collapsed { "▸" } else { "▾" }),
                    )
                    .child(
                        div()
                            .flex_none()
                            .text_size(px(11.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.fg1)
                            .child(SharedString::from(name)),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .overflow_hidden()
                            .text_ellipsis()
                            .whitespace_nowrap()
                            .text_size(px(10.5))
                            .text_color(theme.fg2)
                            .child(SharedString::from(dir)),
                    )
                    .child(
                        div()
                            .ml_auto()
                            .flex_none()
                            .text_size(px(10.5))
                            .text_color(theme.fg2)
                            .child(SharedString::from(file_match.matches.len().to_string())),
                    )
                    .tooltip(Tooltip::text(file_match.path.display().to_string(), theme))
                    .into_any_element()
            }
            Row::Match { file, hits } => {
                let file = *file;
                let Some(file_match) = self.results.get(file) else {
                    return div().into_any_element();
                };
                let anchors: Vec<&search::Match> = hits
                    .iter()
                    .filter_map(|hit| file_match.matches.get(*hit))
                    .collect();
                let Some(first) = anchors.first() else {
                    return div().into_any_element();
                };
                let line_text = first.line_text.trim_end();
                let runs = hit_runs(anchors.iter().copied(), line_text.len());
                let selected = index == self.selected;
                let mut row = div()
                    .id(("search-hit", index))
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .h(ui::row_height(cx, 20.))
                    .pl(px(30.))
                    .pr(px(12.))
                    .rounded(px(4.))
                    .cursor_pointer()
                    .when(selected, |element| element.bg(accent.alpha(0.16)))
                    .hover(|style| style.bg(theme.bg3))
                    .child(
                        div()
                            .flex_none()
                            .min_w(px(34.))
                            .text_size(px(10.5))
                            .text_color(theme.fg2)
                            .child(SharedString::from((first.line + 1).to_string())),
                    )
                    .child(
                        div()
                            .flex_1()
                            .flex()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_size(px(12.))
                            .text_color(theme.fg1),
                    );
                for (is_match, text) in line_segments(line_text, &runs) {
                    let segment = if is_match {
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(accent)
                            .child(SharedString::from(text.to_string()))
                    } else {
                        div().child(SharedString::from(text.to_string()))
                    };
                    row = row.child(segment);
                }
                row.on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, _window, cx| {
                        this.selected = index;
                        this.open_selected(cx);
                    }),
                )
                .into_any_element()
            }
            Row::More { file, hidden } => {
                let file = *file;
                let hidden = *hidden;
                div()
                    .id(("search-more", file))
                    .flex()
                    .items_center()
                    .h(ui::row_height(cx, 20.))
                    .pl(px(30.))
                    .rounded(px(4.))
                    .cursor_pointer()
                    .text_size(px(10.5))
                    .text_color(theme.fg2)
                    .hover(|style| style.bg(theme.bg3).text_color(theme.fg0))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, _window, cx| {
                            this.expand_more(file, cx);
                        }),
                    )
                    .child(SharedString::from(i18n::t!(
                        "searchpanel.more_in_file",
                        "n" => hidden,
                        "cap" => MAX_LINES_PER_FILE
                    )))
                    .into_any_element()
            }
        }
    }
}

/// Merge the (clipped) hit ranges of one line into sorted, non-overlapping runs.
fn hit_runs<'a>(
    hits: impl Iterator<Item = &'a search::Match> + 'a,
    excerpt_len: usize,
) -> Vec<(usize, usize)> {
    let mut runs: Vec<(usize, usize)> = hits
        .map(|found| {
            let start = found.column.min(excerpt_len);
            let end = (found.column + found.byte_range.len()).clamp(start, excerpt_len);
            (start, end)
        })
        .filter(|(start, end)| end > start)
        .collect();
    runs.sort();
    let mut merged: Vec<(usize, usize)> = Vec::new();
    for (start, end) in runs {
        match merged.last_mut() {
            Some(last) if start <= last.1 => last.1 = last.1.max(end),
            _ => merged.push((start, end)),
        }
    }
    merged
}

/// Split `line_text` into (is_match, text) segments along the merged hit runs.
fn line_segments<'a>(line_text: &'a str, runs: &[(usize, usize)]) -> Vec<(bool, &'a str)> {
    let mut segments = Vec::new();
    let mut cursor = 0;
    for (start, end) in runs {
        if *start > cursor {
            segments.push((false, &line_text[cursor..*start]));
        }
        segments.push((true, &line_text[*start..*end]));
        cursor = *end;
    }
    if cursor < line_text.len() {
        segments.push((false, &line_text[cursor..]));
    }
    segments
}
