//! The search tab's drawing: query row (a real single-line `EditorView`, scope chip, `Aa` /
//! `.*` toggles), summary line, the virtualized grouped result list and footer hints. It
//! fills the tab body (no backdrop, no floating card); state and the search lifecycle live
//! in `lib.rs` and `stream.rs`, the row model in `rows.rs`.

use crate::{preview_segments, scope_label, OpenMatchToSide, Row, SearchPanel};
use editor_view::{
    Backspace, Cancel, InsertNewline, MoveDown, MoveUp, Newline, Outdent, Paste, TabIndent,
};
use gpui::{
    div, prelude::*, px, svg, Context, FontWeight, IntoElement, MouseButton, Render, Role,
    SharedString, Window,
};
use std::ops::Range;
use ui::{scrollbar, ScrollPageDown, ScrollPageUp, ScrollToBottom, ScrollToTop, Tooltip};

impl Render for SearchPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme.clone();
        let accent = self.accent;
        let static_mode = self.static_mode;
        let has_query = !self.query.is_empty();
        // A finished search for the current query that found nothing.
        let show_empty = !static_mode
            && !self.running
            && self.error.is_none()
            && has_query
            && self.results.is_empty()
            && self.results_query.as_deref() == Some(self.query.as_str());
        let placeholder = if self.query.is_empty() && self.scope.is_some() {
            i18n::t!("searchpanel.placeholder_scoped")
        } else if self.query.is_empty() {
            i18n::t!("searchpanel.placeholder")
        } else {
            String::new()
        };
        let toggle = |id: &'static str, label: gpui::AnyElement, active: bool, tip: String| {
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
        let showing_history = self.showing_history();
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
            .role(Role::Region)
            .aria_label(i18n::t!("searchpanel.tab_title"))
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .bg(theme.bg1)
            .text_size(px(12.))
            .track_focus(&focus)
            .key_context("SearchTab")
            .on_action(cx.listener(|this, _: &OpenMatchToSide, _, cx| {
                this.open_selected_with(true, cx);
            }))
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
                    .child(
                        svg()
                            .path("icons/search.svg")
                            .size(px(14.))
                            .flex_none()
                            .text_color(theme.fg2),
                    )
                    // Scope chip (Search in folder, D18): cleared by × or by Backspace
                    // on an empty query. References / Diagnostics are project-less.
                    .when_some(
                        scope_label(&self.root, self.scope.as_deref()).filter(|_| !static_mode),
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
                            .role(Role::SearchInput)
                            .aria_label(i18n::t!("searchpanel.tab_title"))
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
                            .when(has_query && !static_mode, |field| {
                                field.child(
                                    div()
                                        .id("search-clear")
                                        .flex_none()
                                        .px(px(4.))
                                        .rounded(px(4.))
                                        .text_color(theme.fg2)
                                        .cursor_pointer()
                                        .hover(|style| style.text_color(theme.fg0).bg(theme.bg3))
                                        .tooltip(Tooltip::text(
                                            i18n::t!("searchpanel.clear_query"),
                                            theme.clone(),
                                        ))
                                        .on_mouse_down(
                                            MouseButton::Left,
                                            cx.listener(|this, _, window, cx| {
                                                cx.stop_propagation();
                                                this.clear_query(window, cx);
                                            }),
                                        )
                                        .child("×"),
                                )
                            })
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
                    // Live-search toggles; a static result set (References / Diagnostics)
                    // has no query to tune.
                    .when(!static_mode, |row| {
                        row.child(
                            toggle(
                                "search-case",
                                "Aa".into_any_element(),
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
                                ".*".into_any_element(),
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
                        )
                        .child(
                            toggle(
                                "search-hidden",
                                svg()
                                    .path("icons/eye.svg")
                                    .size(px(13.))
                                    .into_any_element(),
                                self.include_hidden,
                                i18n::t!("searchpanel.include_hidden_tip"),
                            )
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, _, _window, cx| {
                                    cx.stop_propagation();
                                    let hidden = this.include_hidden;
                                    this.set_include_hidden(!hidden, cx);
                                }),
                            ),
                        )
                    })
                    // Static mode (References / Diagnostics): the field holds a title;
                    // this button hands it back to the live search.
                    .when(static_mode, |row| {
                        row.child(
                            div()
                                .id("search-static-exit")
                                .flex_none()
                                .flex()
                                .items_center()
                                .justify_center()
                                .size(px(22.))
                                .rounded(px(5.))
                                .cursor_pointer()
                                .text_color(theme.fg2)
                                .hover(|style| style.bg(theme.bg3).text_color(theme.fg0))
                                .tooltip(Tooltip::text(
                                    i18n::t!("searchpanel.static_exit"),
                                    theme.clone(),
                                ))
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(|this, _, window, cx| {
                                        cx.stop_propagation();
                                        this.exit_static_mode(window, cx);
                                    }),
                                )
                                .child(svg().path("icons/search.svg").size(px(12.))),
                        )
                    }),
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
                    .role(Role::ListBox)
                    .aria_label(i18n::t!("searchpanel.tab_title"))
                    .flex_1()
                    .min_h_0()
                    .relative()
                    .when(showing_history, |area| area.child(self.render_history(cx)))
                    .when(!showing_history, |area| {
                        area.child(list)
                            .child(scrollbar(
                                "search-scrollbar",
                                ui::ScrollTarget::Div(
                                    self.list_scroll.0.borrow().base_handle.clone(),
                                ),
                                &self.list_scrollbar,
                                &theme,
                                window,
                            ))
                            .when(show_empty, |area| {
                                area.child(
                                    div()
                                        .absolute()
                                        .inset_0()
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .text_size(px(11.5))
                                        .text_color(theme.fg2)
                                        .child(i18n::t!("searchpanel.no_results")),
                                )
                            })
                    }),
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
                    .child(SharedString::from(i18n::t!(
                        "searchpanel.hint_search",
                        "key" => keymap_core::keystroke_label("enter")
                    )))
                    .child(SharedString::from(i18n::t!(
                        "searchpanel.hint_select",
                        "up" => keymap_core::keystroke_label("up"),
                        "down" => keymap_core::keystroke_label("down")
                    )))
                    .child(SharedString::from(i18n::t!(
                        "searchpanel.hint_close",
                        "key" => keymap_core::keystroke_label("escape")
                    ))),
            )
            // Row menu (right click): a backdrop closes it, the anchored box follows the
            // pointer and stays inside the window (same pattern as the Explorer menu).
            .when_some(self.context_menu, |root, (index, position)| {
                root.child(self.render_row_menu(index, position, cx))
            })
    }
}

impl SearchPanel {
    /// The right-click menu of one result row ("Open to the Side"): a full-panel backdrop
    /// that closes it, and the anchored menu box itself.
    fn render_row_menu(
        &mut self,
        index: usize,
        position: gpui::Point<gpui::Pixels>,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let theme = self.theme.clone();
        let close = |this: &mut Self| this.context_menu = None;
        div()
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, _window, cx| {
                    close(this);
                    cx.notify();
                }),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, _, _window, cx| {
                    close(this);
                    cx.notify();
                }),
            )
            .child(
                gpui::anchored()
                    .position(position)
                    .snap_to_window_with_margin(px(8.))
                    .child(
                        div()
                            .w(px(230.))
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
                            .child(
                                div()
                                    .id("search-menu-open-to-side")
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .gap(px(16.))
                                    .px(px(9.))
                                    .py(px(5.))
                                    .rounded(px(5.))
                                    .text_size(px(12.))
                                    .text_color(theme.fg1)
                                    .cursor_pointer()
                                    .hover(|style| style.bg(theme.bg3).text_color(theme.fg0))
                                    .child(i18n::t!("searchpanel.open_to_side"))
                                    .child(
                                        div()
                                            .text_size(px(11.))
                                            .text_color(theme.fg2)
                                            .child(keymap_core::keystroke_label("ctrl-enter")),
                                    )
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(move |this, _, _window, cx| {
                                            cx.stop_propagation();
                                            this.context_menu = None;
                                            this.selected = index;
                                            this.open_selected_with(true, cx);
                                            cx.notify();
                                        }),
                                    ),
                            ),
                    ),
            )
            .into_any_element()
    }

    /// The recent-searches list shown while the query is empty: a header with Clear,
    /// then one row per remembered search (query, case / regex badges, scope, remove).
    fn render_history(&mut self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let theme = self.theme.clone();
        let accent = self.accent;
        let selected = self.history.selected;
        let rows: Vec<gpui::AnyElement> = self
            .history
            .entries
            .iter()
            .enumerate()
            .map(|(index, entry)| {
                let is_selected = index == selected;
                let query = entry.query.clone();
                let mut row = div()
                    .id(("search-history-row", index))
                    .role(Role::ListBoxOption)
                    .aria_label(query.clone())
                    .aria_selected(is_selected)
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .h(ui::row_height(cx, 22.))
                    .mx_1()
                    .px_2()
                    .rounded(px(4.))
                    .cursor_pointer()
                    .when(is_selected, |element| element.bg(accent.alpha(0.16)))
                    .hover(|style| style.bg(theme.bg3))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, _window, cx| this.apply_history(index, cx)),
                    )
                    .child(
                        svg()
                            .path("icons/search.svg")
                            .size(px(12.))
                            .flex_none()
                            .text_color(theme.fg2),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .text_ellipsis()
                            .whitespace_nowrap()
                            .text_size(px(12.))
                            .text_color(theme.fg1)
                            .child(query),
                    );
                for (flag, label) in [(entry.case_sensitive, "Aa"), (entry.is_regex, ".*")] {
                    if flag {
                        row = row.child(
                            div()
                                .flex_none()
                                .px(px(4.))
                                .rounded(px(3.))
                                .bg(theme.bg3)
                                .text_size(px(9.5))
                                .text_color(theme.fg2)
                                .child(label),
                        );
                    }
                }
                if let Some(scope) = &entry.scope {
                    row = row.child(
                        div()
                            .flex_none()
                            .text_size(px(10.5))
                            .text_color(theme.fg2)
                            .child(format!("{scope}/")),
                    );
                }
                row.child(
                    div()
                        .id(("search-history-remove", index))
                        .flex_none()
                        .px(px(5.))
                        .rounded(px(4.))
                        .text_color(theme.fg2)
                        .hover(|style| style.text_color(theme.fg0).bg(theme.bg2))
                        .tooltip(Tooltip::text(
                            i18n::t!("searchpanel.history_remove"),
                            theme.clone(),
                        ))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, _, _window, cx| {
                                cx.stop_propagation();
                                this.forget_history(index, cx);
                            }),
                        )
                        .child("×"),
                )
                .into_any_element()
            })
            .collect();
        div()
            .id("search-history")
            .flex()
            .flex_col()
            .size_full()
            .py(px(4.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .px_3()
                    .pb(px(4.))
                    .child(
                        div()
                            .text_size(px(10.5))
                            .text_color(theme.fg2)
                            .child(i18n::t!("searchpanel.history_title")),
                    )
                    .child(
                        div()
                            .id("search-history-clear")
                            .px(px(4.))
                            .rounded(px(4.))
                            .text_size(px(10.5))
                            .text_color(theme.fg2)
                            .cursor_pointer()
                            .hover(|style| style.text_color(theme.fg0).bg(theme.bg3))
                            .tooltip(Tooltip::text(
                                i18n::t!("searchpanel.history_clear"),
                                theme.clone(),
                            ))
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, _, _window, cx| {
                                    cx.stop_propagation();
                                    this.clear_history(cx);
                                }),
                            )
                            .child(i18n::t!("searchpanel.history_clear")),
                    ),
            )
            .children(rows)
            .into_any_element()
    }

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
                let segments = preview_segments(line_text, &anchors);
                let selected = index == self.selected;
                let mut row = div()
                    .id(("search-hit", index))
                    .role(Role::ListBoxOption)
                    .aria_label(SharedString::from(line_text.to_string()))
                    .aria_selected(selected)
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
                for (is_match, text) in segments {
                    let segment = if is_match {
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(accent)
                            .child(SharedString::from(text))
                    } else {
                        div().child(SharedString::from(text))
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
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(move |this, event: &gpui::MouseDownEvent, _window, cx| {
                        cx.stop_propagation();
                        this.selected = index;
                        this.context_menu = Some((index, event.position));
                        cx.notify();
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
                        "n" => hidden
                    )))
                    .into_any_element()
            }
        }
    }
}
