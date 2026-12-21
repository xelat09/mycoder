use super::*;

use gpui::Role;

impl AgentPanel {
    /// Draw markdown text into a list of blocks (GPUI elements). Each block = one selection region (M13;
    /// one per table cell), and decorations are safely combined with the selection background via `combine_highlights`. Inline code is
    /// not mono (`HighlightStyle` has no font-family), so it is shown with syn-mac color + a faint background. Quote styling follows.
    pub(crate) fn render_markdown(
        &self,
        entry_index: usize,
        text: &str,
        cx: &mut Context<Self>,
    ) -> Vec<gpui::AnyElement> {
        let theme = &self.theme;
        let blocks = self.markdown_cache.borrow_mut().parse(text);
        blocks
            .iter()
            .cloned()
            .enumerate()
            .map(|(block_index, block)| match block {
                markdown::Block::Heading { level, text, spans } => {
                    let size = self.transcript_font_sizes.1
                        + match level {
                            1 => 3.5,
                            2 => 2.0,
                            3 => 1.0,
                            _ => 0.0,
                        };
                    div()
                        .pt(px(2.))
                        .text_size(px(size))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.fg0)
                        .child(self.push_markdown_text(text, &spans, cx))
                        .into_any_element()
                }
                markdown::Block::Paragraph { text, spans } => div()
                    .child(self.push_markdown_text(text, &spans, cx))
                    .into_any_element(),
                markdown::Block::Code { lang, text } => {
                    let language = lang.as_deref().and_then(lang::LanguageId::from_name);
                    let total_lines = text.lines().count();
                    let collapsible = total_lines > CODE_COLLAPSE_MIN_LINES;
                    let expanded = self.is_code_expanded(entry_index, block_index);
                    // Long code shows only the first CODE_COLLAPSE_HEAD_LINES lines by default; the rest is toggleable.
                    let shown_text: SharedString = if !collapsible || expanded {
                        text.clone().into()
                    } else {
                        text.lines()
                            .take(CODE_COLLAPSE_HEAD_LINES)
                            .collect::<Vec<_>>()
                            .join("\n")
                            .into()
                    };
                    let highlights = self.syntax_highlights(language, shown_text.as_ref());
                    // Copy per code block (appears top-right on hover). Copies the **full text** even when collapsed.
                    // Place this at the top-right inside the block so it does not overlap the entry's ⧉ at the top-right.
                    let copy_source = text.clone();
                    let copy_button = div()
                        .id(("code-copy", entry_index * 256 + block_index))
                        .role(Role::Button)
                        .aria_label(i18n::t!("agent.code_copy_tip"))
                        .absolute()
                        .top(px(4.))
                        .right(px(4.))
                        .invisible()
                        .group_hover("code-block", |style| style.visible())
                        .size(px(22.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(px(5.))
                        .border_1()
                        .border_color(theme.border)
                        .bg(theme.bg1)
                        .font_family(ui::ui_font(cx))
                        .text_size(px(12.5))
                        .text_color(theme.fg2)
                        .cursor_pointer()
                        .hover(|style| style.text_color(theme.fg0).bg(theme.bg3))
                        .child("⧉")
                        .tooltip(Tooltip::text(
                            i18n::t!("agent.code_copy_tip"),
                            theme.clone(),
                        ))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |_this, _, _window, cx| {
                                cx.stop_propagation();
                                cx.write_to_clipboard(ClipboardItem::new_string(
                                    copy_source.clone(),
                                ));
                            }),
                        );
                    let mut card = div()
                        .relative()
                        .group("code-block")
                        .flex()
                        .flex_col()
                        .gap(px(4.))
                        .rounded(px(6.))
                        .bg(theme.bg2)
                        .border_1()
                        .border_color(theme.border)
                        .px(px(9.))
                        .py(px(7.))
                        .font_family(ui::code_font(cx))
                        .text_size(px(11.5))
                        .text_color(theme.fg0)
                        .child(self.push_selectable(shown_text, highlights, cx))
                        .child(copy_button);
                    if collapsible {
                        let hidden = total_lines.saturating_sub(CODE_COLLAPSE_HEAD_LINES);
                        let (glyph, label) = if expanded {
                            ("▾", SharedString::from(i18n::t!("agent.code_collapse")))
                        } else {
                            (
                                "▸",
                                SharedString::from(i18n::t!("agent.code_show_more", "n" => hidden)),
                            )
                        };
                        card = card.child(
                            div()
                                .id(("code-fold", entry_index * 256 + block_index))
                                .role(Role::Button)
                                .aria_label(label.clone())
                                .aria_expanded(expanded)
                                .flex()
                                .items_center()
                                .gap(px(5.))
                                .pt(px(1.))
                                .cursor_pointer()
                                .text_size(px(11.))
                                .text_color(theme.fg2)
                                .child(glyph)
                                .child(label)
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(move |this, _, _window, cx| {
                                        cx.stop_propagation();
                                        this.toggle_code(entry_index, block_index, cx);
                                    }),
                                ),
                        );
                    }
                    card.into_any_element()
                }
                markdown::Block::ListItem {
                    depth,
                    marker,
                    text,
                    spans,
                } => {
                    let bullet: SharedString = match marker {
                        markdown::ListMarker::Bullet => "•".into(),
                        markdown::ListMarker::Ordered(number) => format!("{number}.").into(),
                        markdown::ListMarker::Task(true) => "☑".into(),
                        markdown::ListMarker::Task(false) => "☐".into(),
                    };
                    div()
                        .flex()
                        .gap(px(7.))
                        .pl(px(2.0 + depth as f32 * 16.0))
                        .child(div().flex_none().text_color(theme.fg2).child(bullet))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .child(self.push_markdown_text(text, &spans, cx)),
                        )
                        .into_any_element()
                }
                markdown::Block::Rule => div()
                    .my(px(2.))
                    .h(px(1.))
                    .bg(theme.border)
                    .into_any_element(),
                // The transcript is tied to the selection-region mechanism (M13), so v1 stays a text representation
                // (paths/URLs being copyable with ⌘C is more useful; inline image drawing belongs to the .md preview).
                markdown::Block::Image { source, alt } => {
                    let label: SharedString = if alt.is_empty() {
                        source.into()
                    } else {
                        format!("{alt} — {source}").into()
                    };
                    let link = (
                        0..label.len(),
                        HighlightStyle {
                            color: Some(theme.syntax.function),
                            ..Default::default()
                        },
                    );
                    div()
                        .flex()
                        .gap(px(7.))
                        .child(div().flex_none().text_color(theme.fg2).child("🖼"))
                        .child(div().flex_1().min_w_0().child(self.push_selectable(
                            label,
                            vec![link],
                            cx,
                        )))
                        .into_any_element()
                }
                markdown::Block::Table {
                    alignments,
                    head,
                    rows,
                } => self.render_markdown_table(alignments, head, rows, cx),
            })
            .collect()
    }

    /// GFM table (for transcript). Layout follows the same conventions as the `.md` preview's `render_table`
    /// (column widths by content ratio, rules = border, header bg2), but lives here because it pushes a selection region per cell.
    pub(crate) fn render_markdown_table(
        &self,
        alignments: Vec<markdown::TableAlign>,
        head: Vec<markdown::TableCell>,
        rows: Vec<Vec<markdown::TableCell>>,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let theme = &self.theme;
        let layout = markdown::table_columns(&head, &rows);
        let columns = layout.len();
        // One display-width unit → px (one ASCII char ≈ 0.75em of body size, including wrap slack).
        let unit = self.transcript_font_sizes.1 * 0.75;
        let render_row =
            |mut cells: Vec<markdown::TableCell>, header: bool, cx: &mut Context<Self>| {
                cells.resize_with(columns, || markdown::TableCell {
                    text: String::new(),
                    spans: Vec::new(),
                });
                div()
                    .flex()
                    .w_full()
                    .when(header, |row| {
                        row.bg(theme.bg2)
                            .rounded_t(px(5.))
                            .font_weight(FontWeight::SEMIBOLD)
                    })
                    .when(!header, |row| row.border_t_1().border_color(theme.border))
                    .children(cells.into_iter().zip(&layout).enumerate().map(
                        |(index, (cell, column))| {
                            let mut element = div()
                                .w(relative(column.fraction))
                                .min_w(px(column.min_units * unit + 14.))
                                .px(px(7.))
                                .py(px(4.))
                                .when(index > 0, |cell| {
                                    cell.border_l_1().border_color(theme.border)
                                });
                            element = match alignments.get(index) {
                                Some(markdown::TableAlign::Center) => element.text_center(),
                                Some(markdown::TableAlign::Right) => element.text_right(),
                                _ => element,
                            };
                            element.child(self.push_markdown_text(cell.text, &cell.spans, cx))
                        },
                    ))
            };
        div()
            .my(px(2.))
            .rounded(px(6.))
            .border_1()
            .border_color(theme.border)
            .child(render_row(head, true, cx))
            .children(
                rows.into_iter()
                    .map(|cells| render_row(cells, false, cx))
                    .collect::<Vec<_>>(),
            )
            .into_any_element()
    }
}
