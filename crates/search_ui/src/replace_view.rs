//! Drawing for project-wide replace: the toolbar toggle, the replace row with its
//! preview / confirm / cancel actions, the virtualized preview list and the post-apply
//! skipped-file report. State and lifecycle live in `replace.rs`.

use crate::replace::skip_reason_text;
use crate::{PreviewRow, SearchPanel};
use gpui::{
    div, prelude::*, px, AnyElement, Context, Div, FontWeight, IntoElement, MouseButton, Role,
    SharedString, Stateful, Window,
};
use search::ReplacePreviewEntry;
use std::ops::Range;
use ui::{scrollbar, Tooltip};

impl SearchPanel {
    /// The replace-mode toggle in the query toolbar.
    pub(crate) fn render_replace_toggle(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = self.theme.clone();
        let accent = self.accent;
        let active = self.replace_mode;
        div()
            .id("search-replace-toggle")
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
            .child("⇄")
            .tooltip(Tooltip::text(
                i18n::t!("searchpanel.replace_toggle_tip"),
                theme,
            ))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    cx.stop_propagation();
                    this.toggle_replace_mode(window, cx);
                }),
            )
            .into_any_element()
    }

    /// One text/action button in the replace row.
    fn replace_button(
        &self,
        id: &'static str,
        label: String,
        primary: bool,
        enabled: bool,
        tip: String,
    ) -> Stateful<Div> {
        let theme = self.theme.clone();
        let accent = self.accent;
        let mut button = div()
            .id(id)
            .flex()
            .items_center()
            .justify_center()
            .h(px(24.))
            .px(px(9.))
            .rounded(px(5.))
            .text_size(px(11.))
            .whitespace_nowrap()
            .child(SharedString::from(label))
            .tooltip(Tooltip::text(tip, theme.clone()));
        if primary {
            button = button
                .bg(accent.alpha(if enabled { 1.0 } else { 0.35 }))
                .text_color(if enabled { theme.bg0 } else { theme.fg2 });
        } else {
            button = button
                .bg(theme.bg2)
                .border_1()
                .border_color(theme.border)
                .text_color(if enabled { theme.fg1 } else { theme.fg2 });
        }
        if enabled {
            button = button.cursor_pointer().hover(|style| {
                if primary {
                    style.bg(accent)
                } else {
                    style.bg(theme.bg3).text_color(theme.fg0)
                }
            });
        } else {
            button = button.opacity(0.55);
        }
        button
    }

    /// The replace field row: replacement input plus Preview (before a preview) or
    /// Replace All / Cancel (while a preview is staged or applying).
    pub(crate) fn render_replace_row(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = self.theme.clone();
        let preview_visible = self.replace_preview_visible();
        let can_preview = self.can_request_preview();
        let preview_tip = if self.preview_blocked_by_caps() {
            i18n::t!("searchpanel.preview_blocked_capped")
        } else {
            i18n::t!("searchpanel.preview_button_tip")
        };
        let can_confirm = self.can_confirm_replace();
        let placeholder = if self.replacement.is_empty() {
            i18n::t!("searchpanel.replace_placeholder")
        } else {
            String::new()
        };

        let preview_button = self
            .replace_button(
                "search-replace-preview",
                i18n::t!("searchpanel.preview_button"),
                false,
                can_preview,
                preview_tip,
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _window, cx| {
                    cx.stop_propagation();
                    this.request_preview(cx);
                }),
            );
        let apply_button = self
            .replace_button(
                "search-replace-apply",
                i18n::t!("searchpanel.apply_button"),
                true,
                can_confirm,
                i18n::t!("searchpanel.apply_button_tip"),
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _window, cx| {
                    cx.stop_propagation();
                    this.confirm_replace(cx);
                }),
            );
        let cancel_button = self
            .replace_button(
                "search-replace-cancel",
                i18n::t!("searchpanel.cancel_button"),
                false,
                !self.applying,
                i18n::t!("searchpanel.cancel_button_tip"),
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _window, cx| {
                    cx.stop_propagation();
                    this.cancel_replace_preview(cx);
                }),
            );

        let mut row = div()
            .id("search-replace-row")
            .flex_none()
            .flex()
            .items_center()
            .gap(px(8.))
            .pl(px(34.))
            .pr_3()
            .pb_2()
            .pt(px(2.))
            .child(
                div()
                    .id("search-replace-input")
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
                    .child(self.replace_input.clone())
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
                                .child(placeholder),
                        )
                    }),
            );
        if preview_visible {
            row = row.child(apply_button).child(cancel_button);
        } else {
            row = row.child(preview_button);
        }
        row.into_any_element()
    }

    /// The staged preview list (or the "building preview" notice).
    pub(crate) fn render_preview(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = self.theme.clone();
        if self.preview_pending {
            return div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(11.5))
                .text_color(theme.fg2)
                .child(i18n::t!("searchpanel.previewing"))
                .into_any_element();
        }
        let rows_len = self
            .replace_preview
            .as_ref()
            .map_or(0, |preview| preview.rows.len());
        let list = gpui::uniform_list(
            "search-replace-preview",
            rows_len,
            cx.processor(move |this, range: Range<usize>, _window, cx| {
                range
                    .map(|index| this.render_preview_row(index, cx))
                    .collect::<Vec<_>>()
            }),
        )
        .track_scroll(&self.preview_scroll)
        .size_full();
        let scroll_handle = self.preview_scroll.0.borrow().base_handle.clone();
        div()
            .id("search-replace-preview-area")
            .relative()
            .size_full()
            .when(rows_len == 0, |area| {
                area.child(
                    div()
                        .absolute()
                        .inset_0()
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_size(px(11.5))
                        .text_color(theme.fg2)
                        .child(i18n::t!("searchpanel.preview_none")),
                )
            })
            .when(rows_len > 0, |area| {
                area.child(list).child(scrollbar(
                    "search-replace-scrollbar",
                    ui::ScrollTarget::Div(scroll_handle),
                    &self.preview_scrollbar,
                    &theme,
                    window,
                ))
            })
            .into_any_element()
    }

    /// One row of the preview list: a file header, an old → new line pair, a "+N more"
    /// marker, or a skipped file with its reason. All rows share one height so the
    /// `uniform_list` can virtualize them.
    fn render_preview_row(&self, index: usize, cx: &mut Context<Self>) -> AnyElement {
        let theme = self.theme.clone();
        let Some(state) = self.replace_preview.as_ref() else {
            return div().into_any_element();
        };
        let Some(row) = state.rows.get(index).cloned() else {
            return div().into_any_element();
        };
        let height = ui::row_height(cx, 20.);
        match row {
            PreviewRow::File { entry } => {
                let Some(ReplacePreviewEntry::Ready(preview)) = state.entries.get(entry) else {
                    return div().into_any_element();
                };
                let relative = preview
                    .path
                    .strip_prefix(&self.root)
                    .unwrap_or(preview.path.as_path())
                    .to_string_lossy()
                    .to_string();
                let (dir, name) = match relative.rsplit_once('/') {
                    Some((dir, name)) => (format!("{dir}/"), name.to_string()),
                    None => (String::new(), relative),
                };
                div()
                    .id(("replace-file-row", entry))
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .h(height)
                    .px(px(12.))
                    .rounded(px(4.))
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
                            .child(SharedString::from(preview.edits.len().to_string())),
                    )
                    .tooltip(Tooltip::text(preview.path.display().to_string(), theme))
                    .into_any_element()
            }
            PreviewRow::Line { entry, line } => {
                let Some(ReplacePreviewEntry::Ready(preview)) = state.entries.get(entry) else {
                    return div().into_any_element();
                };
                let Some(preview_line) = preview.lines.get(line) else {
                    return div().into_any_element();
                };
                div()
                    .id(("replace-line", index))
                    .role(Role::ListItem)
                    .aria_label(SharedString::from(preview_line.new.clone()))
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .h(height)
                    .pl(px(30.))
                    .pr(px(12.))
                    .child(
                        div()
                            .flex_none()
                            .min_w(px(34.))
                            .text_size(px(10.5))
                            .text_color(theme.fg2)
                            .child(SharedString::from((preview_line.line + 1).to_string())),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .text_ellipsis()
                            .whitespace_nowrap()
                            .font_family(ui::code_font(cx))
                            .text_size(px(11.5))
                            .text_color(theme.err.alpha(0.85))
                            .child(SharedString::from(preview_line.old.clone())),
                    )
                    .child(
                        div()
                            .flex_none()
                            .text_size(px(11.))
                            .text_color(theme.fg2)
                            .child("→"),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .text_ellipsis()
                            .whitespace_nowrap()
                            .font_family(ui::code_font(cx))
                            .text_size(px(11.5))
                            .text_color(theme.ok)
                            .child(SharedString::from(preview_line.new.clone())),
                    )
                    .into_any_element()
            }
            PreviewRow::More { entry, hidden } => div()
                .id(("replace-more", entry))
                .flex()
                .items_center()
                .h(height)
                .pl(px(30.))
                .pr(px(12.))
                .text_size(px(10.5))
                .text_color(theme.fg2)
                .child(i18n::t!("searchpanel.preview_more_in_file", "n" => hidden))
                .into_any_element(),
            PreviewRow::Skipped { entry } => {
                let Some(ReplacePreviewEntry::Skipped { path, reason }) = state.entries.get(entry)
                else {
                    return div().into_any_element();
                };
                let relative = path
                    .strip_prefix(&self.root)
                    .unwrap_or(path.as_path())
                    .to_string_lossy()
                    .to_string();
                div()
                    .id(("replace-skipped", entry))
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .h(height)
                    .px(px(12.))
                    .rounded(px(4.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .text_ellipsis()
                            .whitespace_nowrap()
                            .text_size(px(11.))
                            .text_color(theme.fg2)
                            .child(SharedString::from(relative)),
                    )
                    .child(
                        div()
                            .flex_none()
                            .text_size(px(10.5))
                            .text_color(theme.warn)
                            .child(SharedString::from(skip_reason_text(reason))),
                    )
                    .tooltip(Tooltip::text(path.display().to_string(), theme.clone()))
                    .into_any_element()
            }
        }
    }

    /// The skipped-file block shown after an apply (above the results).
    pub(crate) fn render_apply_report(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let report = self.apply_report.as_ref()?;
        if report.skipped.is_empty() || self.replace_preview_visible() || self.running {
            return None;
        }
        let theme = self.theme.clone();
        let shown = report.skipped.len().min(8);
        let mut block = div()
            .id("search-apply-report")
            .flex_none()
            .flex()
            .flex_col()
            .gap(px(1.))
            .px_3()
            .pb(px(4.))
            .text_size(px(10.5))
            .child(div().text_color(theme.warn).child(i18n::t!(
                "searchpanel.apply_skipped_title",
                "n" => report.skipped.len()
            )));
        for (path, reason) in report.skipped.iter().take(shown) {
            let relative = path
                .strip_prefix(&self.root)
                .unwrap_or(path.as_path())
                .to_string_lossy()
                .to_string();
            block = block.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .h(ui::row_height(cx, 17.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .text_ellipsis()
                            .whitespace_nowrap()
                            .text_color(theme.fg2)
                            .child(SharedString::from(relative)),
                    )
                    .child(
                        div()
                            .flex_none()
                            .text_color(theme.warn)
                            .child(SharedString::from(skip_reason_text(reason))),
                    ),
            );
        }
        if report.skipped.len() > shown {
            block = block.child(div().text_color(theme.fg2).child(i18n::t!(
                "searchpanel.apply_skipped_more",
                "n" => report.skipped.len() - shown
            )));
        }
        Some(block.into_any_element())
    }
}
