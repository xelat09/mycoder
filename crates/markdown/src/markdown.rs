//! markdown — a shared parser that reduces CommonMark (+ part of GFM) to a GPUI-independent **block model** ([model] layer).
//!
//! Two consumers. Rendering (into GPUI elements) is each view's job; keep this parser theme-independent and GPUI-independent
//! (the layer where unit tests run fastest):
//! - `agent_panel` transcripts (agent utterances, streaming; selection regions per block, M13)
//! - `editor_view`'s formatted `.md` preview (source ⇄ rendered toggle)
//!
//! The parser borrows permissive **pulldown-cmark** (MIT, CommonMark+GFM). It does not include code from Zed's `markdown`
//! crate and is implemented independently from the CommonMark spec and pulldown-cmark's public API.
//! （DECISIONS §5）。
//!
//! v1 scope: headings / paragraphs / bullet, numbered and task lists (nesting preserved) / fenced code /
//! rules / images (as blocks) / GFM tables / inline (**strong**, *emphasis*, ~~strike~~, `code`, links).
//! Quote decoration comes later.

use std::ops::Range;

/// Inline decoration kinds (concrete colors are applied from the theme by the renderer; the parser stays theme-independent).
///
/// Only `Link` **carries a destination**. The `dest` in `[text](dest)` does not appear in the body text, so unless it is
/// carried here the renderer cannot make it clickable (2026-09-16).
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum SpanKind {
    Strong,
    Emphasis,
    Strikethrough,
    Code,
    /// `destination` is the raw dest string (distinguishing URL / path / anchor is the renderer's job).
    Link {
        destination: String,
    },
}

/// Inline decorations applied to a block's text (byte ranges, relative to the block's text).
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Span {
    pub range: Range<usize>,
    pub kind: SpanKind,
}

/// Marker kind of a list item.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ListMarker {
    Bullet,
    Ordered(u64),
    /// GFM task list (true = done).
    Task(bool),
}

/// GFM table column alignment (`:---` notation; Auto = unspecified, render left-aligned).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum TableAlign {
    Auto,
    Left,
    Center,
    Right,
}

/// A GFM table cell (text + inline decorations, using the same conventions as block text).
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct TableCell {
    pub text: String,
    pub spans: Vec<Span>,
}

/// A parsed block (the renderer turns these, top to bottom, into GPUI elements).
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Block {
    Heading {
        level: u8,
        text: String,
        spans: Vec<Span>,
    },
    Paragraph {
        text: String,
        spans: Vec<Span>,
    },
    /// Fenced/indented code block (`lang` is the first word of the fence's info string).
    Code {
        lang: Option<String>,
        text: String,
    },
    ListItem {
        depth: usize,
        marker: ListMarker,
        text: String,
        spans: Vec<Span>,
    },
    Rule,
    /// An image. Even mid-paragraph it is **broken out into its own block** (v1; GPUI's `StyledText` cannot
    /// interleave non-text content). `alt` is plain text with decorations removed.
    /// Path resolution (relative → absolute, URL detection) is the renderer's job.
    Image {
        source: String,
        alt: String,
    },
    /// A GFM table. `alignments` has one entry per column (derived from the delimiter row `|:---|`). Rows may have
    /// fewer cells than columns (the renderer treats missing ones as empty).
    Table {
        alignments: Vec<TableAlign>,
        head: Vec<TableCell>,
        rows: Vec<Vec<TableCell>>,
    },
}

/// Kind of the leaf block currently being assembled (what `buffer` will become).
#[derive(Clone, Copy)]
enum Pending {
    Paragraph,
    Heading(u8),
    Item { depth: usize, marker: ListMarker },
}

/// List nesting state (numbered lists carry the next number).
struct ListLevel {
    next_number: Option<u64>,
}

/// GFM table being assembled (Some only between Start(Table) and End(Table)).
struct TableState {
    alignments: Vec<TableAlign>,
    head: Vec<TableCell>,
    rows: Vec<Vec<TableCell>>,
    /// Line being assembled (used as a header row inside TableHead).
    row: Vec<TableCell>,
    in_head: bool,
}

/// Parse markdown into a sequence of Blocks (GPUI-independent, so unit-testable).
pub fn parse(source: &str) -> Vec<Block> {
    use pulldown_cmark::{Alignment, CodeBlockKind, Event, Options, Parser, Tag, TagEnd};

    let mut options = Options::empty();
    options.insert(Options::ENABLE_STRIKETHROUGH);
    options.insert(Options::ENABLE_TASKLISTS);
    options.insert(Options::ENABLE_TABLES);

    let mut blocks: Vec<Block> = Vec::new();
    // Leaf block currently being assembled.
    let mut text = String::new();
    let mut spans: Vec<Span> = Vec::new();
    let mut pending: Option<Pending> = None;
    // Open inline decorations (kind and start byte). Closed ones become confirmed Spans.
    let mut inline: Vec<(SpanKind, usize)> = Vec::new();
    // List nesting (push on Start(List), pop on End(List)).
    let mut lists: Vec<ListLevel> = Vec::new();
    // Current item's marker (decided on Start(Item), overwritten by TaskListMarker).
    let mut item_marker = ListMarker::Bullet;
    // Language and text inside a code block (Some = inside a code block).
    let mut code: Option<(Option<String>, String)> = None;
    // While collecting an image (Some = inside `![alt](url)`). Divert body events into alt.
    let mut image: Option<(String, String)> = None;
    // Right after splitting a block on an image, drop leading whitespace/newlines of the remaining body (` after` → `after`).
    let mut strip_leading = false;
    // GFM table being assembled (while Some, text/spans are reused per cell).
    let mut table: Option<TableState> = None;

    // Confirm `buffer` with the pending kind and push it into blocks (drop empty text).
    let flush = |blocks: &mut Vec<Block>,
                 text: &mut String,
                 spans: &mut Vec<Span>,
                 pending: &mut Option<Pending>| {
        let taken = std::mem::take(text);
        let taken_spans = std::mem::take(spans);
        let kind = pending.take();
        let trimmed = taken.trim_end();
        if trimmed.is_empty() {
            return;
        }
        let taken = trimmed.to_string();
        match kind {
            Some(Pending::Heading(level)) => blocks.push(Block::Heading {
                level,
                text: taken,
                spans: taken_spans,
            }),
            Some(Pending::Item { depth, marker }) => blocks.push(Block::ListItem {
                depth,
                marker,
                text: taken,
                spans: taken_spans,
            }),
            _ => blocks.push(Block::Paragraph {
                text: taken,
                spans: taken_spans,
            }),
        }
    };

    let in_item = |pending: &Option<Pending>| matches!(pending, Some(Pending::Item { .. }));

    for event in Parser::new_ext(source, options) {
        match event {
            Event::Start(Tag::Paragraph) => {
                if in_item(&pending) {
                    // Loose list item paragraph: join with a newline to keep one item text.
                    if !text.is_empty() {
                        text.push('\n');
                    }
                } else {
                    flush(&mut blocks, &mut text, &mut spans, &mut pending);
                    pending = Some(Pending::Paragraph);
                }
            }
            Event::End(TagEnd::Paragraph) => {
                if !in_item(&pending) {
                    flush(&mut blocks, &mut text, &mut spans, &mut pending);
                }
            }
            Event::Start(Tag::Heading { level, .. }) => {
                flush(&mut blocks, &mut text, &mut spans, &mut pending);
                pending = Some(Pending::Heading(heading_level(level)));
            }
            Event::End(TagEnd::Heading(_)) => {
                flush(&mut blocks, &mut text, &mut spans, &mut pending);
            }
            Event::Start(Tag::List(first)) => {
                // Confirm the previous paragraph first, then go one level deeper.
                flush(&mut blocks, &mut text, &mut spans, &mut pending);
                lists.push(ListLevel { next_number: first });
            }
            Event::End(TagEnd::List(_)) => {
                flush(&mut blocks, &mut text, &mut spans, &mut pending);
                lists.pop();
            }
            Event::Start(Tag::Item) => {
                flush(&mut blocks, &mut text, &mut spans, &mut pending);
                let depth = lists.len().saturating_sub(1);
                item_marker = match lists.last_mut() {
                    Some(ListLevel {
                        next_number: Some(number),
                    }) => {
                        let current = *number;
                        *number += 1;
                        ListMarker::Ordered(current)
                    }
                    _ => ListMarker::Bullet,
                };
                pending = Some(Pending::Item {
                    depth,
                    marker: item_marker,
                });
            }
            Event::End(TagEnd::Item) => {
                // The marker may have been switched to Task, so update pending before confirming.
                if let Some(Pending::Item { marker, .. }) = &mut pending {
                    *marker = item_marker;
                }
                flush(&mut blocks, &mut text, &mut spans, &mut pending);
            }
            Event::TaskListMarker(checked) => {
                item_marker = ListMarker::Task(checked);
                if let Some(Pending::Item { marker, .. }) = &mut pending {
                    *marker = item_marker;
                }
            }
            Event::Start(Tag::CodeBlock(kind)) => {
                flush(&mut blocks, &mut text, &mut spans, &mut pending);
                let lang = match kind {
                    CodeBlockKind::Fenced(info) => info
                        .split_whitespace()
                        .next()
                        .map(str::to_string)
                        .filter(|s| !s.is_empty()),
                    CodeBlockKind::Indented => None,
                };
                code = Some((lang, String::new()));
            }
            Event::End(TagEnd::CodeBlock) => {
                if let Some((lang, body)) = code.take() {
                    let body = body.strip_suffix('\n').map(str::to_string).unwrap_or(body);
                    blocks.push(Block::Code { lang, text: body });
                }
            }
            // Inside an image, drop decorations in alt (image guard). Their byte positions would point into the body's
            // text and create out-of-range spans (= layout_line abort).
            Event::Start(Tag::Emphasis) if image.is_none() => {
                inline.push((SpanKind::Emphasis, text.len()))
            }
            Event::End(TagEnd::Emphasis) if image.is_none() => {
                close_span(&mut inline, &mut spans, SpanKind::Emphasis, text.len())
            }
            Event::Start(Tag::Strong) if image.is_none() => {
                inline.push((SpanKind::Strong, text.len()))
            }
            Event::End(TagEnd::Strong) if image.is_none() => {
                close_span(&mut inline, &mut spans, SpanKind::Strong, text.len())
            }
            Event::Start(Tag::Strikethrough) if image.is_none() => {
                inline.push((SpanKind::Strikethrough, text.len()))
            }
            Event::End(TagEnd::Strikethrough) if image.is_none() => {
                close_span(&mut inline, &mut spans, SpanKind::Strikethrough, text.len())
            }
            Event::Start(Tag::Link { dest_url, .. }) if image.is_none() => inline.push((
                SpanKind::Link {
                    destination: dest_url.to_string(),
                },
                text.len(),
            )),
            Event::End(TagEnd::Link) if image.is_none() => close_span(
                &mut inline,
                &mut spans,
                SpanKind::Link {
                    destination: String::new(),
                },
                text.len(),
            ),
            Event::Start(Tag::Image { dest_url, .. }) => {
                image = Some((dest_url.to_string(), String::new()));
            }
            Event::End(TagEnd::Image) => {
                if let Some((source, alt)) = image.take() {
                    // Even mid-paragraph/image, break out as its own block (v1). Confirm body so far and
                    // reapply open decorations from the start of the remaining body (=0) so stale offsets into
                    // the old text cannot create out-of-range spans.
                    let restored = pending;
                    flush(&mut blocks, &mut text, &mut spans, &mut pending);
                    for (_, start) in &mut inline {
                        *start = 0;
                    }
                    blocks.push(Block::Image {
                        source,
                        alt: alt.trim().to_string(),
                    });
                    pending = restored;
                    strip_leading = true;
                }
            }
            Event::Start(Tag::Table(column_alignments)) => {
                flush(&mut blocks, &mut text, &mut spans, &mut pending);
                table = Some(TableState {
                    alignments: column_alignments
                        .iter()
                        .map(|alignment| match alignment {
                            Alignment::None => TableAlign::Auto,
                            Alignment::Left => TableAlign::Left,
                            Alignment::Center => TableAlign::Center,
                            Alignment::Right => TableAlign::Right,
                        })
                        .collect(),
                    head: Vec::new(),
                    rows: Vec::new(),
                    row: Vec::new(),
                    in_head: false,
                });
            }
            Event::End(TagEnd::Table) => {
                if let Some(state) = table.take() {
                    if !state.head.is_empty() || !state.rows.is_empty() {
                        blocks.push(Block::Table {
                            alignments: state.alignments,
                            head: state.head,
                            rows: state.rows,
                        });
                    }
                }
            }
            Event::Start(Tag::TableHead) => {
                if let Some(state) = &mut table {
                    state.in_head = true;
                }
            }
            // TableHead has TableCells directly, with no TableRow between them (pulldown-cmark's order).
            Event::End(TagEnd::TableHead) => {
                if let Some(state) = &mut table {
                    state.head = std::mem::take(&mut state.row);
                    state.in_head = false;
                }
            }
            Event::End(TagEnd::TableRow) => {
                if let Some(state) = &mut table {
                    let row = std::mem::take(&mut state.row);
                    state.rows.push(row);
                }
            }
            Event::Start(Tag::TableCell) => {
                // Cell boundary. Drop leftovers from the previous cell (defensive) and half-open decorations.
                text.clear();
                spans.clear();
                inline.clear();
            }
            Event::End(TagEnd::TableCell) => {
                if let Some(state) = &mut table {
                    state.row.push(finish_table_cell(&mut text, &mut spans));
                }
            }
            Event::Text(chunk) => {
                if let Some((_, alt)) = &mut image {
                    alt.push_str(&chunk);
                } else if let Some((_, body)) = &mut code {
                    body.push_str(&chunk);
                } else if strip_leading && text.is_empty() {
                    text.push_str(chunk.trim_start());
                    strip_leading = false;
                } else {
                    text.push_str(&chunk);
                    strip_leading = false;
                }
            }
            Event::Code(chunk) => {
                if let Some((_, alt)) = &mut image {
                    alt.push_str(&chunk);
                    continue;
                }
                // Inline code is one event = take the range as a Code span.
                let start = text.len();
                text.push_str(&chunk);
                spans.push(Span {
                    range: start..text.len(),
                    kind: SpanKind::Code,
                });
            }
            Event::SoftBreak | Event::HardBreak => {
                if let Some((_, alt)) = &mut image {
                    alt.push(' ');
                } else if let Some((_, body)) = &mut code {
                    body.push('\n');
                } else if !(strip_leading && text.is_empty()) {
                    text.push('\n');
                }
            }
            Event::Rule => {
                flush(&mut blocks, &mut text, &mut spans, &mut pending);
                blocks.push(Block::Rule);
            }
            _ => {}
        }
    }
    flush(&mut blocks, &mut text, &mut spans, &mut pending);
    blocks
}

/// Confirm a cell's text/spans buffer into a TableCell. Trim trailing whitespace and clamp spans to the new length
/// so no out-of-range span (= renderer layout_line abort) can survive.
fn finish_table_cell(text: &mut String, spans: &mut Vec<Span>) -> TableCell {
    let mut cell_text = std::mem::take(text);
    let taken_spans = std::mem::take(spans);
    let trimmed_length = cell_text.trim_end().len();
    cell_text.truncate(trimmed_length);
    let spans = taken_spans
        .into_iter()
        .filter_map(|mut span| {
            span.range.end = span.range.end.min(trimmed_length);
            (span.range.start < span.range.end).then_some(span)
        })
        .collect();
    TableCell {
        text: cell_text,
        spans,
    }
}

/// Layout hint for one table column (theme/GPUI-independent, so unit-tested here).
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct TableColumn {
    /// Column width ratio (all columns sum to 1.0). The renderer applies `w(relative(fraction))`.
    pub fraction: f32,
    /// Shortest width to show without wrapping (display units: ASCII=1, CJK=2, capped). The renderer converts it to
    /// `min_w` so short columns like ID/DONE do not collapse to one or two characters under ratio allocation and
    /// end up looking vertical.
    pub min_units: f32,
}

/// Front matter at the start of a document (`---` YAML / `+++` TOML / O29 as in Jekyll, Hugo, Obsidian).
/// The formatted preview shows it as a table and passes only the rest to [`parse`] (this prevents the closing `---` from
/// turning the previous line into a setext heading). Not used for agent utterances (it is a document convention).
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct FrontMatter {
    /// Keys and values one level deep (in written order). Nested objects and lists are folded into one value line (`a, b`).
    pub entries: Vec<(String, String)>,
}

/// Split off leading front matter. Returns `(None, source)` if absent. Only when line 1 is exactly `---` (YAML) or
/// `+++` (TOML) and a closing line exists (`---` or `...` for YAML, `+++` for TOML). Without a closing line it is not
/// treated as front matter (read as a plain rule and paragraph). Allow a leading BOM and CRLF.
pub fn split_front_matter(source: &str) -> (Option<FrontMatter>, &str) {
    let text = source.strip_prefix('\u{feff}').unwrap_or(source);
    let mut lines = text.split_inclusive('\n');
    let Some(first) = lines.next() else {
        return (None, source);
    };
    let (closers, separator): (&[&str], char) = match first.trim_end() {
        "---" => (&["---", "..."], ':'),
        "+++" => (&["+++"], '='),
        _ => return (None, source),
    };
    let mut offset = first.len();
    let mut body = Vec::new();
    for line in lines {
        let end = offset + line.len();
        if closers.contains(&line.trim_end()) {
            let entries = front_matter_entries(&body, separator);
            return (Some(FrontMatter { entries }), &text[end..]);
        }
        body.push(line.trim_end_matches(['\r', '\n']));
        offset = end;
    }
    (None, source)
}

/// Pick key/value pairs from front matter lines. One top-level `key: value` (`key = value` in TOML) per item;
/// indented lines and `- ` list entries append to the previous item's value with `, `. Skip comments, blank lines and TOML `[table]`.
fn front_matter_entries(lines: &[&str], separator: char) -> Vec<(String, String)> {
    let mut entries: Vec<(String, String)> = Vec::new();
    for line in lines {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if separator == '=' && trimmed.starts_with('[') && trimmed.ends_with(']') {
            continue;
        }
        let top_level = !line.starts_with([' ', '\t']) && !trimmed.starts_with("- ");
        if top_level {
            if let Some((key, value)) = line.split_once(separator) {
                entries.push((
                    front_matter_value(key.trim()),
                    front_matter_value(value.trim()),
                ));
                continue;
            }
        }
        let Some((_, value)) = entries.last_mut() else {
            continue;
        };
        let item = front_matter_value(trimmed.strip_prefix("- ").unwrap_or(trimmed).trim());
        if item.is_empty() {
            continue;
        }
        if !value.is_empty() {
            value.push_str(", ");
        }
        value.push_str(&item);
    }
    entries
}

/// Rendered value: strip surrounding quotes and turn `[a, "b"]` lists into `a, b`.
fn front_matter_value(value: &str) -> String {
    let unquote = |text: &str| -> String {
        let text = text.trim();
        let quoted = text.len() >= 2
            && ((text.starts_with('"') && text.ends_with('"'))
                || (text.starts_with('\'') && text.ends_with('\'')));
        if quoted {
            text[1..text.len() - 1].to_string()
        } else {
            text.to_string()
        }
    };
    match value
        .strip_prefix('[')
        .and_then(|inner| inner.strip_suffix(']'))
    {
        Some(inner) => inner
            .split(',')
            .map(unquote)
            .filter(|item| !item.is_empty())
            .collect::<Vec<_>>()
            .join(", "),
        None => unquote(value),
    }
}

/// Table column layout (based on the longest display width of the content). GPUI has no table layout, so approximate
/// with a ratio plus a minimum width: short columns like ID keep enough room not to wrap, while body columns split
/// the remainder by ratio and extremely long columns are capped so they do not crush the others.
pub fn table_columns(head: &[TableCell], rows: &[Vec<TableCell>]) -> Vec<TableColumn> {
    // Display-width estimate: ASCII=1, everything else (mostly CJK)=2. A monospace approximation is enough (only used for ratios and minimums).
    fn display_width(text: &str) -> f32 {
        text.lines()
            .map(|line| {
                line.chars()
                    .map(|c| if c.is_ascii() { 1.0 } else { 2.0 })
                    .sum::<f32>()
            })
            .fold(0.0, f32::max)
    }
    let columns = rows
        .iter()
        .map(Vec::len)
        .fold(head.len(), usize::max)
        .max(1);
    let mut widths = vec![0.0f32; columns];
    for row in std::iter::once(head).chain(rows.iter().map(Vec::as_slice)) {
        for (index, cell) in row.iter().enumerate() {
            widths[index] = widths[index].max(display_width(&cell.text));
        }
    }
    // Lower bound: even empty columns have width / upper bound: one long column cannot crush others to one character.
    let total: f32 = widths.iter().map(|width| width.clamp(3.0, 40.0)).sum();
    widths
        .into_iter()
        .map(|width| TableColumn {
            fraction: width.clamp(3.0, 40.0) / total,
            // Minimum width capped at 16 units (≈16 ASCII chars): this reconciles preventing overflow when the sum of
            // all minimums exceeds the table width with protecting short columns.
            min_units: width.min(16.0),
        })
        .collect()
}

/// Close the innermost open inline decoration of a matching kind to confirm a Span (assumes proper nesting).
/// Close an open inline decoration. `kind` is used **only to match types**; what is actually pushed is the value
/// recorded when it opened (so a `Link`'s destination is not lost).
fn close_span(
    inline: &mut Vec<(SpanKind, usize)>,
    spans: &mut Vec<Span>,
    kind: SpanKind,
    end: usize,
) {
    let wanted = std::mem::discriminant(&kind);
    if let Some(position) = inline
        .iter()
        .rposition(|(open_kind, _)| std::mem::discriminant(open_kind) == wanted)
    {
        let (open_kind, start) = inline.remove(position);
        if start < end {
            spans.push(Span {
                range: start..end,
                kind: open_kind,
            });
        }
    }
}

fn heading_level(level: pulldown_cmark::HeadingLevel) -> u8 {
    use pulldown_cmark::HeadingLevel::*;
    match level {
        H1 => 1,
        H2 => 2,
        H3 => 3,
        H4 => 4,
        H5 => 5,
        H6 => 6,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn front_matter_is_cut_off_and_read_as_properties() {
        let source = "---\ntitle: \"Release notes\"\ndate: 2026-09-26\ntags:\n  - rust\n  - gpui\naliases: [notes, 'changelog']\n# comment\nurl: https://example.com/a\n---\n# Heading\n";
        let (front, body) = split_front_matter(source);
        let entries = front.expect("front matter").entries;
        assert_eq!(
            entries,
            vec![
                ("title".to_string(), "Release notes".to_string()),
                ("date".to_string(), "2026-09-26".to_string()),
                ("tags".to_string(), "rust, gpui".to_string()),
                ("aliases".to_string(), "notes, changelog".to_string()),
                ("url".to_string(), "https://example.com/a".to_string()),
            ]
        );
        assert_eq!(body, "# Heading\n");
        assert!(matches!(
            parse(body).first(),
            Some(Block::Heading { level: 1, .. })
        ));

        let (front, body) = split_front_matter(
            "\u{feff}+++\r\ntitle = \"TOML\"\r\n[extra]\r\ndraft = false\r\n+++\r\nText\r\n",
        );
        assert_eq!(
            front.expect("TOML").entries,
            vec![
                ("title".to_string(), "TOML".to_string()),
                ("draft".to_string(), "false".to_string()),
            ]
        );
        assert_eq!(body, "Text\r\n");
    }

    #[test]
    fn a_rule_without_a_closing_line_is_not_front_matter() {
        let source = "---\ntitle: no end\n\nParagraph\n";
        assert_eq!(split_front_matter(source), (None, source));
        let source = "# Title\n---\nkey: value\n---\n";
        assert_eq!(
            split_front_matter(source),
            (None, source),
            "only read at the start"
        );
        let (front, body) = split_front_matter("---\n---\nbody");
        assert_eq!(
            front,
            Some(FrontMatter::default()),
            "empty is still front matter"
        );
        assert_eq!(body, "body");
    }

    #[test]
    fn link_spans_carry_their_destination() {
        // The citation form Claude uses most in measurements (2026-09-16). Dropping dest makes it unclickable.
        let blocks = parse("[acp_client.rs](/tmp/crates/acp_client/src/acp_client.rs:361) fixed");
        let Some(Block::Paragraph { text, spans }) = blocks.first() else {
            panic!("no paragraph: {blocks:?}");
        };
        assert_eq!(text, "acp_client.rs fixed");
        assert_eq!(spans.len(), 1);
        assert_eq!(&text[spans[0].range.clone()], "acp_client.rs");
        assert_eq!(
            spans[0].kind,
            SpanKind::Link {
                destination: "/tmp/crates/acp_client/src/acp_client.rs:361".into()
            }
        );
    }

    #[test]
    fn nested_decorations_close_without_stealing_the_link_destination() {
        // A link inside strong: closing by kind only must not leak the inner destination to the outer one.
        let blocks = parse("**strong and [link](https://example.invalid) mixed**");
        let Some(Block::Paragraph { spans, .. }) = blocks.first() else {
            panic!("no paragraph: {blocks:?}");
        };
        assert!(spans.iter().any(|span| span.kind
            == SpanKind::Link {
                destination: "https://example.invalid".into()
            }));
        assert!(spans.iter().any(|span| span.kind == SpanKind::Strong));
    }

    /// For every block, span byte ranges must land on character boundaries of `block.text` and stay in range.
    /// Otherwise StyledText → gpui layout_line aborts at `split_at` (reproducing a crash).
    fn assert_spans_valid(source: &str) {
        fn assert_text_spans(text: &str, spans: &[Span], source: &str) {
            for span in spans {
                assert!(
                    span.range.end <= text.len(),
                    "span {:?} out of range (text len {}, source={source:?})",
                    span.range,
                    text.len(),
                );
                assert!(
                    text.is_char_boundary(span.range.start)
                        && text.is_char_boundary(span.range.end),
                    "span {:?} not on a character boundary (text={text:?}, source={source:?})",
                    span.range,
                );
            }
        }
        for block in parse(source) {
            match &block {
                Block::Heading { text, spans, .. }
                | Block::Paragraph { text, spans }
                | Block::ListItem { text, spans, .. } => assert_text_spans(text, spans, source),
                Block::Table { head, rows, .. } => {
                    for cell in head.iter().chain(rows.iter().flatten()) {
                        assert_text_spans(&cell.text, &cell.spans, source);
                    }
                }
                Block::Code { .. } | Block::Rule | Block::Image { .. } => {}
            }
        }
    }

    #[test]
    fn span_ranges_stay_on_char_boundaries() {
        // Trailing decoration + trailing full-width/whitespace → check trim_end in flush does not make spans out-of-range/non-boundary.
        assert_spans_valid("This is **emphasis (at end)** \n");
        assert_spans_valid("trailing code `TextRun (=font run)`   \n");
        assert_spans_valid("- item **bold (=)** \u{3000}\n- next item");
        assert_spans_valid("# heading **(at end)**\u{3000}\n");
        assert_spans_valid("name,color_index,project,branch,model unchanged) `key` \n");
    }

    #[test]
    fn heading_and_inline_strong() {
        let blocks = parse("# Title\n\nHello **world**");
        assert_eq!(
            blocks,
            vec![
                Block::Heading {
                    level: 1,
                    text: "Title".into(),
                    spans: vec![]
                },
                Block::Paragraph {
                    text: "Hello world".into(),
                    spans: vec![Span {
                        range: 6..11,
                        kind: SpanKind::Strong
                    }],
                },
            ]
        );
    }

    #[test]
    fn inline_code_span() {
        let blocks = parse("use `foo` now");
        assert_eq!(
            blocks,
            vec![Block::Paragraph {
                text: "use foo now".into(),
                spans: vec![Span {
                    range: 4..7,
                    kind: SpanKind::Code
                }],
            }]
        );
    }

    #[test]
    fn bullets_and_task_and_ordered() {
        let blocks = parse("- a\n- b");
        assert_eq!(
            blocks,
            vec![
                Block::ListItem {
                    depth: 0,
                    marker: ListMarker::Bullet,
                    text: "a".into(),
                    spans: vec![]
                },
                Block::ListItem {
                    depth: 0,
                    marker: ListMarker::Bullet,
                    text: "b".into(),
                    spans: vec![]
                },
            ]
        );

        let ordered = parse("1. first\n2. second");
        assert_eq!(
            ordered,
            vec![
                Block::ListItem {
                    depth: 0,
                    marker: ListMarker::Ordered(1),
                    text: "first".into(),
                    spans: vec![]
                },
                Block::ListItem {
                    depth: 0,
                    marker: ListMarker::Ordered(2),
                    text: "second".into(),
                    spans: vec![]
                },
            ]
        );

        let task = parse("- [x] done\n- [ ] todo");
        assert_eq!(
            task,
            vec![
                Block::ListItem {
                    depth: 0,
                    marker: ListMarker::Task(true),
                    text: "done".into(),
                    spans: vec![]
                },
                Block::ListItem {
                    depth: 0,
                    marker: ListMarker::Task(false),
                    text: "todo".into(),
                    spans: vec![]
                },
            ]
        );
    }

    #[test]
    fn fenced_code_keeps_body() {
        let blocks = parse("```rust\nlet x = 1;\n```");
        assert_eq!(
            blocks,
            vec![Block::Code {
                lang: Some("rust".into()),
                text: "let x = 1;".into()
            }]
        );
    }

    #[test]
    fn image_becomes_block() {
        let blocks = parse("![cat](images/cat.png)");
        assert_eq!(
            blocks,
            vec![Block::Image {
                source: "images/cat.png".into(),
                alt: "cat".into(),
            }]
        );
    }

    #[test]
    fn inline_image_splits_paragraph() {
        let blocks = parse("before ![alt](x.png) after");
        assert_eq!(
            blocks,
            vec![
                Block::Paragraph {
                    text: "before".into(),
                    spans: vec![]
                },
                Block::Image {
                    source: "x.png".into(),
                    alt: "alt".into()
                },
                Block::Paragraph {
                    text: "after".into(),
                    spans: vec![]
                },
            ]
        );
    }

    #[test]
    fn open_span_across_image_stays_in_bounds() {
        // After splitting a paragraph on an image, open decorations are reapplied from the start of the remaining body
        // (a stale offset would create an out-of-range span → layout_line abort).
        assert_spans_valid("**bold ![a](x.png) tail**");
        let blocks = parse("**bold ![a](x.png) tail**");
        assert_eq!(
            blocks,
            vec![
                Block::Paragraph {
                    text: "bold".into(),
                    spans: vec![],
                },
                Block::Image {
                    source: "x.png".into(),
                    alt: "a".into()
                },
                Block::Paragraph {
                    text: "tail".into(),
                    spans: vec![Span {
                        range: 0..4,
                        kind: SpanKind::Strong
                    }],
                },
            ]
        );
    }

    #[test]
    fn image_alt_drops_formatting() {
        let blocks = parse("![**strong** and `code`](y.png)");
        assert_eq!(
            blocks,
            vec![Block::Image {
                source: "y.png".into(),
                alt: "strong and code".into(),
            }]
        );
    }

    #[test]
    fn image_inside_list_item_keeps_marker() {
        let blocks = parse("- item ![a](x.png)");
        assert_eq!(
            blocks,
            vec![
                Block::ListItem {
                    depth: 0,
                    marker: ListMarker::Bullet,
                    text: "item".into(),
                    spans: vec![]
                },
                Block::Image {
                    source: "x.png".into(),
                    alt: "a".into()
                },
            ]
        );
    }

    #[test]
    fn nested_bullets_track_depth() {
        let blocks = parse("- outer\n  - inner");
        assert_eq!(
            blocks,
            vec![
                Block::ListItem {
                    depth: 0,
                    marker: ListMarker::Bullet,
                    text: "outer".into(),
                    spans: vec![]
                },
                Block::ListItem {
                    depth: 1,
                    marker: ListMarker::Bullet,
                    text: "inner".into(),
                    spans: vec![]
                },
            ]
        );
    }

    #[test]
    fn gfm_table_with_inline_code_and_alignment() {
        let blocks = parse(
            "| ID | Status | Task |\n|:---|:---:|---|\n| P0-1 | DONE | `git init` and README |\n| P0-2 | DONE | uv env |",
        );
        let [Block::Table {
            alignments,
            head,
            rows,
        }] = blocks.as_slice()
        else {
            panic!("expected one table block: {blocks:?}");
        };
        assert_eq!(
            alignments,
            &vec![TableAlign::Left, TableAlign::Center, TableAlign::Auto]
        );
        assert_eq!(
            head.iter()
                .map(|cell| cell.text.as_str())
                .collect::<Vec<_>>(),
            vec!["ID", "Status", "Task"]
        );
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0][0].text, "P0-1");
        // Inline code in a cell stays as a Code span.
        let code_cell = &rows[0][2];
        assert_eq!(code_cell.text, "git init and README");
        assert_eq!(
            code_cell.spans,
            vec![Span {
                range: 0.."git init".len(),
                kind: SpanKind::Code
            }]
        );
        assert_spans_valid("| a | b |\n|---|---|\n| **strong (at end)** | `trailing code` |");
    }

    #[test]
    fn table_between_paragraphs_and_ragged_rows() {
        // Surrounding paragraphs are not swallowed by the table; rows with fewer cells than columns are kept as-is.
        let blocks = parse("before\n\n| a | b |\n|---|---|\n| 1 |\n\nafter");
        assert_eq!(blocks.len(), 3, "{blocks:?}");
        assert!(matches!(&blocks[0], Block::Paragraph { text, .. } if text == "before"));
        let Block::Table { head, rows, .. } = &blocks[1] else {
            panic!("middle should be a table: {blocks:?}");
        };
        assert_eq!(head.len(), 2);
        assert_eq!(rows.len(), 1);
        assert!(matches!(&blocks[2], Block::Paragraph { text, .. } if text == "after"));
    }

    #[test]
    fn table_columns_favor_long_columns_but_protect_short_ones() {
        let blocks = parse("| ID | Long description column |\n|---|---|\n| P0-1 | This is a very long description cell that should be wider than the other column |");
        let Some(Block::Table { head, rows, .. }) = blocks.first() else {
            panic!("expected a table: {blocks:?}");
        };
        let columns = table_columns(head, rows);
        assert_eq!(columns.len(), 2);
        assert!(
            columns[1].fraction > columns[0].fraction,
            "body column is wider: {columns:?}"
        );
        let total: f32 = columns.iter().map(|column| column.fraction).sum();
        assert!((total - 1.0).abs() < 1e-4, "normalized: {columns:?}");
        // Short columns keep a minimum width for their content (P0-1 = 4 units); long columns cap at 16.
        assert_eq!(columns[0].min_units, 4.0);
        assert_eq!(columns[1].min_units, 16.0);
    }
}
