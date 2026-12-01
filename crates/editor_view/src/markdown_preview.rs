//! markdown_preview — formatted preview of `.md` (the rendered side of the source ⇄ rendered toggle, ⌘⇧V).
//!
//! Parsing lives in the shared [`markdown`] crate (model layer, GPUI-independent); only rendering (Block → GPUI) lives here.
//! Align the **visual vocabulary** with `agent_panel`'s transcript renderer (`render_streaming_markdown`), but that one is
//! coupled to the selection-region machinery (M13), so no code is shared; use a lightweight reading-focused version instead (reuse only
//! the visual tokens — no licensing implications from reusing hand-written code). Quote decoration comes later.
//!
//! Design principle: concentrate color on identification (UI-SPEC). Show heading levels with **size and weight only**; do not add
//! color or rule decorations. Only syn-* tokens (code blocks), inline code and links are colored.

use gpui::{
    div, img, prelude::*, px, relative, AnyElement, App, FontStyle, FontWeight, HighlightStyle,
    ImageSource, InteractiveText, ObjectFit, ScrollHandle, SharedString, StrikethroughStyle,
    StyledText, UnderlineStyle, Window,
};
use std::cell::Cell;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use theme_core::Theme;

/// Handler for clicked links (the destination is passed exactly as written in the Markdown). Interpretation (URL vs file) is
/// decided by the parent editor — this crate knows nothing about web tabs or opening files.
pub(crate) type LinkHandler = Rc<dyn Fn(String, &mut Window, &mut App)>;

/// Element ids assigned in a single paint to texts with links (`InteractiveText` keeps state by id).
struct Links {
    on_click: LinkHandler,
    next_id: Cell<usize>,
}

impl Links {
    fn next_id(&self) -> usize {
        let id = self.next_id.get();
        self.next_id.set(id + 1);
        id
    }
}

/// Heading level → font size (larger than chat for reading; levels shown with size and weight only).
fn heading_size(level: u8) -> f32 {
    match level {
        1 => 24.0,
        2 => 19.0,
        3 => 16.5,
        4 => 15.0,
        _ => 14.0,
    }
}

/// Compose the block list as a vertically scrollable document. `scroll` is held by the caller (EditorView) and is
/// a separate scroll position (independent of EditorElement's vertical scroll).
/// `base_dir` is the base for resolving relative-path images (= the `.md`'s parent directory; None for an untitled buffer).
#[allow(clippy::too_many_arguments)]
pub(crate) fn render_preview(
    blocks: &[markdown::Block],
    front_matter: Option<&markdown::FrontMatter>,
    theme: &Theme,
    font_size: f32,
    code_font: SharedString,
    scroll: &ScrollHandle,
    base_dir: Option<&Path>,
    on_link: LinkHandler,
) -> AnyElement {
    let links = Links {
        on_click: on_link,
        next_id: Cell::new(0),
    };
    let prose = font_size + 1.0; // body text slightly larger than code (for reading)
                                 // Place blocks as **direct children** of the scrolling element (so the TOC can jump with `scroll_to_top_of_item`).
                                 // Limit line length with each child's max_w (no left alignment or centering).
    let front_matter = front_matter.filter(|front_matter| !front_matter.entries.is_empty());
    let first_block = usize::from(front_matter.is_some());
    let contents = toc_entries(blocks, first_block);
    let column = |element: AnyElement| div().max_w(px(860.)).child(element);
    div()
        .id("markdown-preview")
        .size_full()
        .overflow_y_scroll()
        .track_scroll(scroll)
        .px(px(32.))
        .py(px(22.))
        .flex()
        .flex_col()
        .gap(px(11.))
        .text_size(px(prose))
        .line_height(px(prose * 1.65))
        .text_color(theme.fg0)
        .children(
            front_matter
                .map(|front_matter| column(render_front_matter(front_matter, theme, font_size))),
        )
        .children(blocks.iter().cloned().map(|block| {
            let element = match &block {
                markdown::Block::Paragraph { text, .. } if is_toc_marker(text) => {
                    render_toc(&contents, theme, scroll)
                }
                _ => render_block(block, theme, font_size, &code_font, base_dir, &links),
            };
            column(element)
        }))
        .into_any_element()
}

/// The TOC marker (a paragraph containing only `[toc]` / `[[toc]]`, case-insensitive, O29). Match the
/// notation used by Typora and markdown-it.
pub(crate) fn is_toc_marker(text: &str) -> bool {
    let text = text.trim().to_ascii_lowercase();
    text == "[toc]" || text == "[[toc]]"
}

/// One TOC line (`child` = the child's index within the scrolling element).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TocEntry {
    pub(crate) child: usize,
    pub(crate) level: u8,
    pub(crate) text: String,
}

/// A heading to list in the TOC (h1–h4). `first_block` = the first block's child index (offset by one if
/// there is a front matter table).
pub(crate) fn toc_entries(blocks: &[markdown::Block], first_block: usize) -> Vec<TocEntry> {
    blocks
        .iter()
        .enumerate()
        .filter_map(|(index, block)| match block {
            markdown::Block::Heading { level, text, .. } if *level <= 4 => Some(TocEntry {
                child: first_block + index,
                level: *level,
                text: text.clone(),
            }),
            _ => None,
        })
        .collect()
}

/// TOC (O29): list headings with indentation; clicking scrolls that heading to the top. No color
/// (fg1, fg0 on hover). With no headings, show "No headings".
fn render_toc(entries: &[TocEntry], theme: &Theme, scroll: &ScrollHandle) -> AnyElement {
    let top = entries.iter().map(|entry| entry.level).min().unwrap_or(1);
    let (fg0, fg1, fg2) = (theme.fg0, theme.fg1, theme.fg2);
    div()
        .flex()
        .flex_col()
        .gap(px(2.))
        .py(px(4.))
        .child(
            div()
                .text_size(px(11.))
                .text_color(fg2)
                .child(SharedString::from(i18n::t!("editor.toc"))),
        )
        .when(entries.is_empty(), |element| {
            element.child(
                div()
                    .text_color(fg2)
                    .child(SharedString::from(i18n::t!("editor.toc_empty"))),
            )
        })
        .children(entries.iter().map(|entry| {
            let scroll = scroll.clone();
            let child = entry.child;
            div()
                .id(("toc", entry.child))
                .pl(px(f32::from(entry.level - top) * 14.))
                .text_color(fg1)
                .cursor_pointer()
                .hover(move |style| style.text_color(fg0))
                .on_click(move |_, window, _cx| {
                    scroll.scroll_to_top_of_item(child);
                    window.refresh();
                })
                .child(SharedString::from(entry.text.clone()))
        }))
        .into_any_element()
}

/// Front matter table (O29): a framed two-column layout with keys (fg2, fixed width) and values (fg1). Slightly smaller than body text,
/// with no color (concentrated on identification). Long values wrap.
fn render_front_matter(
    front_matter: &markdown::FrontMatter,
    theme: &Theme,
    font_size: f32,
) -> AnyElement {
    let size = font_size - 0.5;
    div()
        .flex()
        .flex_col()
        .gap(px(3.))
        .px(px(11.))
        .py(px(8.))
        .rounded(px(6.))
        .border_1()
        .border_color(theme.border)
        .text_size(px(size))
        .line_height(px(size * 1.5))
        .children(front_matter.entries.iter().map(|(key, value)| {
            div()
                .flex()
                .gap(px(12.))
                .child(
                    div()
                        .flex_none()
                        .w(px(120.))
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .text_color(theme.fg2)
                        .child(SharedString::from(key.clone())),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_color(theme.fg1)
                        .child(SharedString::from(value.clone())),
                )
        }))
        .into_any_element()
}

/// Turn one block into a GPUI element. Uses the same tokens as `render_markdown` (agent_panel).
fn render_block(
    block: markdown::Block,
    theme: &Theme,
    font_size: f32,
    code_font: &SharedString,
    base_dir: Option<&Path>,
    links: &Links,
) -> AnyElement {
    match block {
        markdown::Block::Heading { level, text, spans } => div()
            .when(level <= 2, |element| element.pt(px(6.)))
            .text_size(px(heading_size(level)))
            .font_weight(if level == 1 {
                FontWeight::BOLD
            } else {
                FontWeight::SEMIBOLD
            })
            .text_color(theme.fg0)
            .child(linked_text(text, &spans, theme, links))
            .into_any_element(),
        markdown::Block::Paragraph { text, spans } => div()
            .child(linked_text(text, &spans, theme, links))
            .into_any_element(),
        markdown::Block::Code { lang, text } => {
            let language = lang.as_deref().and_then(lang::LanguageId::from_name);
            let highlights = code_highlights(theme, language, &text);
            div()
                .flex()
                .flex_col()
                .my(px(2.))
                .rounded(px(6.))
                .bg(theme.bg2)
                .border_1()
                .border_color(theme.border)
                .px(px(11.))
                .py(px(9.))
                .font_family(code_font.clone())
                .text_size(px(font_size))
                .line_height(px(font_size * 1.5))
                .text_color(theme.fg0)
                .child(styled_text(text, highlights))
                .into_any_element()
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
                .gap(px(8.))
                .pl(px(2.0 + depth as f32 * 20.0))
                .child(div().flex_none().text_color(theme.fg2).child(bullet))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(linked_text(text, &spans, theme, links)),
                )
                .into_any_element()
        }
        markdown::Block::Rule => div()
            .my(px(6.))
            .h(px(1.))
            .bg(theme.border)
            .into_any_element(),
        markdown::Block::Image { source, alt } => render_image(source, alt, theme, base_dir),
        markdown::Block::Table {
            alignments,
            head,
            rows,
        } => render_table(alignments, head, rows, theme, font_size, links),
    }
}

/// GFM table. Column widths come from content ratios ([`markdown::table_columns`]): `w(relative(..))` plus
/// `min_w` for short columns (GPUI has no table layout). Decoration is limited to rules = theme.border and
/// bg2 on the header row (color is concentrated on identification, UI-SPEC). Rows with fewer cells than columns are padded with empty cells.
fn render_table(
    alignments: Vec<markdown::TableAlign>,
    head: Vec<markdown::TableCell>,
    rows: Vec<Vec<markdown::TableCell>>,
    theme: &Theme,
    font_size: f32,
    links: &Links,
) -> AnyElement {
    let layout = markdown::table_columns(&head, &rows);
    let columns = layout.len();
    // Convert one display-width unit to px (one ASCII character ≈ 0.75em, including wrap allowance). Add left/right padding.
    let unit = font_size * 0.75;
    let render_row = |mut cells: Vec<markdown::TableCell>, header: bool| {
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
            .children(cells.into_iter().enumerate().map(|(index, cell)| {
                let mut element = div()
                    .w(relative(layout[index].fraction))
                    .min_w(px(layout[index].min_units * unit + 18.))
                    .px(px(9.))
                    .py(px(5.))
                    .when(index > 0, |cell| {
                        cell.border_l_1().border_color(theme.border)
                    });
                element = match alignments.get(index) {
                    Some(markdown::TableAlign::Center) => element.text_center(),
                    Some(markdown::TableAlign::Right) => element.text_right(),
                    _ => element,
                };
                element.child(linked_text(cell.text, &cell.spans, theme, links))
            }))
    };
    div()
        .my(px(2.))
        .rounded(px(6.))
        .border_1()
        .border_color(theme.border)
        .child(render_row(head, true))
        .children(rows.into_iter().map(|cells| render_row(cells, false)))
        .into_any_element()
}

/// Image block. For local images, resolve the path against `base_dir`; for http(s), pass the URI straight to `img()`
/// (with the default NullHttpClient a URI fails to load → the fallback shows the alt text, a safe degradation).
/// Unresolvable relative paths (untitled buffer, remote .md) also fall back to alt text.
fn render_image(source: String, alt: String, theme: &Theme, base_dir: Option<&Path>) -> AnyElement {
    let image_source: Option<ImageSource> =
        if source.starts_with("http://") || source.starts_with("https://") {
            Some(source.clone().into())
        } else {
            let path = Path::new(&source);
            let resolved: Option<PathBuf> = if path.is_absolute() {
                Some(path.to_path_buf())
            } else {
                base_dir.map(|base| base.join(path))
            };
            resolved
                .filter(|path| path.is_file())
                .map(ImageSource::from)
        };
    let placeholder = {
        let text: SharedString = if alt.is_empty() {
            source.clone().into()
        } else {
            alt.clone().into()
        };
        let color = theme.fg2;
        move || {
            div()
                .flex()
                .gap(px(6.))
                .text_color(color)
                .child("🖼")
                .child(StyledText::new(text.clone()))
                .into_any_element()
        }
    };
    match image_source {
        Some(image_source) => div()
            .my(px(2.))
            .child(
                // No size specified = fit the image's natural size (preserving aspect_ratio) within max_w.
                // Height follows from width × aspect ratio, so set no cap (a cap would make the element box and drawn
                // ratio diverge, leaving letterbox gaps). Read tall images by scrolling (as in Zed).
                img(image_source)
                    .max_w_full()
                    .object_fit(ObjectFit::ScaleDown)
                    .with_fallback(placeholder),
            )
            .into_any_element(),
        None => placeholder(),
    }
}

/// Inline decoration (byte ranges → HighlightStyle). Same mapping as `streaming_md_highlights` (agent_panel).
fn md_highlights(theme: &Theme, spans: &[markdown::Span]) -> Vec<(Range<usize>, HighlightStyle)> {
    spans
        .iter()
        .map(|span| {
            let style = match &span.kind {
                markdown::SpanKind::Strong => HighlightStyle {
                    font_weight: Some(FontWeight::BOLD),
                    ..Default::default()
                },
                markdown::SpanKind::Emphasis => HighlightStyle {
                    font_style: Some(FontStyle::Italic),
                    ..Default::default()
                },
                markdown::SpanKind::Strikethrough => HighlightStyle {
                    strikethrough: Some(StrikethroughStyle {
                        thickness: px(1.),
                        color: Some(theme.fg2),
                    }),
                    ..Default::default()
                },
                // HighlightStyle has no font-family, so inline code cannot be made monospace;
                // represent it with a color (syn-mac) plus a faint background (same compromise as agent_panel).
                markdown::SpanKind::Code => HighlightStyle {
                    color: Some(theme.syntax.macro_),
                    background_color: Some(theme.bg3),
                    ..Default::default()
                },
                markdown::SpanKind::Link { .. } => HighlightStyle {
                    color: Some(theme.syntax.function),
                    underline: Some(UnderlineStyle {
                        thickness: px(1.),
                        color: Some(theme.syntax.function),
                        wavy: false,
                    }),
                    ..Default::default()
                },
            };
            (span.range.clone(), style)
        })
        .collect()
}

/// tree-sitter highlighting for code blocks (same color mapping as `streaming_syntax_highlights`).
/// No cache (blink is stopped during preview, so there is no idle repaint — rebuild only on toggle/edit).
fn code_highlights(
    theme: &Theme,
    language: Option<lang::LanguageId>,
    text: &str,
) -> Vec<(Range<usize>, HighlightStyle)> {
    let Some(language) = language else {
        return Vec::new();
    };
    let Some(highlighter) = lang::Highlighter::for_language(language) else {
        return Vec::new();
    };
    highlighter
        .highlight(text)
        .into_iter()
        .map(|span| {
            let color = match span.kind {
                lang::HighlightKind::Keyword | lang::HighlightKind::Heading => theme.syntax.keyword,
                lang::HighlightKind::Function | lang::HighlightKind::Link => theme.syntax.function,
                lang::HighlightKind::Type | lang::HighlightKind::Strong => theme.syntax.type_,
                lang::HighlightKind::String | lang::HighlightKind::Code => theme.syntax.string,
                lang::HighlightKind::Number => theme.syntax.number,
                lang::HighlightKind::Comment => theme.syntax.comment,
                lang::HighlightKind::Macro | lang::HighlightKind::Emphasis => theme.syntax.macro_,
                lang::HighlightKind::Punctuation => theme.syntax.punctuation,
            };
            (
                span.range,
                HighlightStyle {
                    color: Some(color),
                    ..Default::default()
                },
            )
        })
        .collect()
}

/// Decorated text element. Overlaps (`***bold italic***` has Strong and Emphasis on the same range; `**`code`**` has
/// Strong containing Code) are folded into non-overlapping, ascending runs with [`gpui::combine_highlights`] before passing them on.
/// Without this, `with_highlights`'s precondition (sorted and non-overlapping) breaks and layout_line aborts at split_at.
/// [`markdown::parse`] already guarantees range endpoints are character boundaries (unit test), so no snapping is needed.
fn styled_text(text: String, highlights: Vec<(Range<usize>, HighlightStyle)>) -> AnyElement {
    build_styled_text(text, highlights).into_any_element()
}

fn build_styled_text(text: String, highlights: Vec<(Range<usize>, HighlightStyle)>) -> StyledText {
    let highlights = gpui::combine_highlights(highlights, std::iter::empty()).collect::<Vec<_>>();
    let mut styled = StyledText::new(SharedString::from(text));
    if !highlights.is_empty() {
        styled = styled.with_highlights(highlights);
    }
    styled
}

/// Body text. Only when it contains a link (`[text](dest)`) make it clickable ([`InteractiveText`], pointing cursor) and
/// pass the clicked destination to the parent. Without links, keep the usual decorated text.
fn linked_text(text: String, spans: &[markdown::Span], theme: &Theme, links: &Links) -> AnyElement {
    let targets: Vec<(Range<usize>, String)> = spans
        .iter()
        .filter_map(|span| match &span.kind {
            markdown::SpanKind::Link { destination } if !span.range.is_empty() => {
                Some((span.range.clone(), destination.clone()))
            }
            _ => None,
        })
        .collect();
    let styled = build_styled_text(text, md_highlights(theme, spans));
    if targets.is_empty() {
        return styled.into_any_element();
    }
    let ranges = targets.iter().map(|(range, _)| range.clone()).collect();
    let destinations: Vec<String> = targets
        .into_iter()
        .map(|(_, destination)| destination)
        .collect();
    let on_click = links.on_click.clone();
    InteractiveText::new(("markdown-link", links.next_id()), styled)
        .on_click(ranges, move |index, window, cx| {
            if let Some(destination) = destinations.get(index) {
                on_click(destination.clone(), window, cx);
            }
        })
        .into_any_element()
}

#[cfg(test)]
mod toc_tests {
    use super::*;

    #[test]
    fn toc_markers_and_entries() {
        assert!(is_toc_marker("[toc]"));
        assert!(is_toc_marker(" [[TOC]] "));
        assert!(!is_toc_marker("[toc] please"));
        let blocks = markdown::parse("# A\n\n[toc]\n\n## B\n\ntext\n\n##### deep\n");
        assert_eq!(
            toc_entries(&blocks, 1),
            vec![
                TocEntry {
                    child: 1,
                    level: 1,
                    text: "A".to_string()
                },
                TocEntry {
                    child: 3,
                    level: 2,
                    text: "B".to_string()
                },
            ],
            "do not include h5; child indices are shifted by the front matter"
        );
    }
}
