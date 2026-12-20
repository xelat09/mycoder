use super::*;

/// The highlight span that was recently queried by prepaint for the visible range. It has a version of buffer and a byte range,
/// Reuse hit tests only when they are the same version and cover the entire range (otherwise, ask again).
#[derive(Default)]
pub(crate) struct VisibleHighlights {
    pub(crate) version: u64,
    pub(crate) range: Range<usize>,
    pub(crate) spans: Vec<lang::HighlightSpan>,
}

impl VisibleHighlights {
    /// If `version`'s buffer completely covers `range`, return the span column.
    pub(crate) fn spans_covering(
        &self,
        version: u64,
        range: &Range<usize>,
    ) -> Option<&[lang::HighlightSpan]> {
        let covers = self.version == version
            && self.range.start <= range.start
            && range.end <= self.range.end;
        covers.then_some(self.spans.as_slice())
    }
}

/// Shape one line of text (one segment during wrap) for each run configuration.
/// Both drawing (prepaint) and hit test (coordinates → offset) pass through here, so the width measurements match.
/// If the font or run of Bold/Italic is different on one side, the click position and caret will be misaligned (fixed on 2026-09-05).
#[allow(clippy::too_many_arguments)]
pub(crate) fn shape_body_line(
    text: &str,
    line_start: usize,
    line_spans: &[lang::HighlightSpan],
    marked: Option<Range<usize>>,
    default_color: gpui::Hsla,
    syntax: &SyntaxColors,
    text_font: &gpui::Font,
    font_size: f32,
    window: &mut Window,
) -> ShapedLine {
    let runs = build_line_runs(
        text,
        line_start,
        line_spans,
        marked,
        default_color,
        syntax,
        text_font,
    );
    window.text_system().shape_line(
        SharedString::from(text.to_string()),
        px(font_size),
        &runs,
        None,
    )
}

/// Assemble the TextRun column for the row. Syntax highlighting color ([`lang::HighlightSpan`]) + Composite underline during IME conversion.
/// `line_spans` is the span that overlaps this line (non-overlapping, start ascending order). Consecutive identical styles are concatenated into 1 run.
pub(crate) fn build_line_runs(
    text: &str,
    line_start: usize,
    line_spans: &[lang::HighlightSpan],
    marked: Option<Range<usize>>,
    default_color: gpui::Hsla,
    syntax: &SyntaxColors,
    text_font: &gpui::Font,
) -> Vec<TextRun> {
    let mut runs: Vec<TextRun> = Vec::new();
    let mut byte = 0usize;
    for character in text.chars() {
        let absolute = line_start + byte;
        let kind = line_spans
            .iter()
            .find(|span| span.range.start <= absolute && absolute < span.range.end)
            .map(|span| span.kind);
        let color = kind
            .map(|kind| syntax_color(kind, syntax))
            .unwrap_or(default_color);
        let mut font = text_font.clone();
        match kind {
            Some(lang::HighlightKind::Heading | lang::HighlightKind::Strong) => {
                font.weight = gpui::FontWeight::BOLD;
            }
            Some(lang::HighlightKind::Emphasis) => {
                font.style = gpui::FontStyle::Italic;
            }
            _ => {}
        }
        let background_color =
            matches!(kind, Some(lang::HighlightKind::Code)).then(|| syntax.string.alpha(0.10));
        let underlined = marked
            .as_ref()
            .is_some_and(|range| absolute >= range.start && absolute < range.end);
        let underline = if underlined || matches!(kind, Some(lang::HighlightKind::Link)) {
            Some(UnderlineStyle {
                color: Some(color),
                thickness: px(1.0),
                wavy: false,
            })
        } else {
            None
        };
        let char_len = character.len_utf8();
        match runs.last_mut() {
            Some(run)
                if run.color == color
                    && run.font == font
                    && run.background_color == background_color
                    && run.underline == underline =>
            {
                run.len += char_len;
            }
            _ => runs.push(TextRun {
                len: char_len,
                font,
                color,
                background_color,
                underline,
                strikethrough: None,
            }),
        }
        byte += char_len;
    }
    runs
}

/// Map [`lang::HighlightKind`] to theme's syn-* colors (UI-SPEC §1.1).
/// Change review (`review_view`) also uses the same mapping = colors will not be split between editor and diff.
pub fn syntax_color(kind: lang::HighlightKind, syntax: &SyntaxColors) -> gpui::Hsla {
    match kind {
        lang::HighlightKind::Keyword => syntax.keyword,
        lang::HighlightKind::Function => syntax.function,
        lang::HighlightKind::Type => syntax.type_,
        lang::HighlightKind::String => syntax.string,
        lang::HighlightKind::Number => syntax.number,
        lang::HighlightKind::Comment => syntax.comment,
        lang::HighlightKind::Macro => syntax.macro_,
        lang::HighlightKind::Punctuation => syntax.punctuation,
        lang::HighlightKind::Heading => syntax.keyword,
        lang::HighlightKind::Link => syntax.function,
        lang::HighlightKind::Strong => syntax.type_,
        lang::HighlightKind::Emphasis => syntax.macro_,
        lang::HighlightKind::Code => syntax.string,
    }
}

/// Shape one single color line (for line number/gutter measurement). The font is the window's resolved font =
/// **Matches the body only during drawing (prepaint/paint)**. When called from an event handler, it becomes the OS default font.
/// Therefore, for hit testing, pass the drawing font ([`EditorView::text_font`]) to [`shape_body_line`].
pub(crate) fn shape_plain(
    text: &str,
    color: gpui::Hsla,
    font_size: f32,
    window: &mut Window,
) -> ShapedLine {
    let text_font = window.text_style().font();
    shape_with_font(text, &text_font, color, font_size, window)
}

/// Shape one single color line using the specified font.
pub(crate) fn shape_with_font(
    text: &str,
    font: &gpui::Font,
    color: gpui::Hsla,
    font_size: f32,
    window: &mut Window,
) -> ShapedLine {
    let run = TextRun {
        len: text.len(),
        font: font.clone(),
        color,
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    window.text_system().shape_line(
        SharedString::from(text.to_string()),
        px(font_size),
        &[run],
        None,
    )
}
