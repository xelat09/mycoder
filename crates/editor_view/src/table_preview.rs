//! View CSV/TSV as a table (O29) — ⌘⇧V toggles body ⇄ table (same as Markdown's formatted preview).
//!
//! How to read is RFC 4180 (separator/line break in the field enclosed by `"` \u{3067}\u{56f2}\u{3093}\u{3060}\u{6b04}\u{306e}\u{4e2d}\u{306e}\u{533a}\u{5207}\u{308a}\u{30fb}\u{6539}\u{884c}\u{30fb}`""` = one `"`). TSV is also read using the same rules.
//! Just read the table (edit in the main text). Lines are drawn using a virtual list, so even large files are not condensed, but reading them is
//! Up to the first [`MAX_ROWS`] lines (any more will print "Only the first N lines"). Column width is determined by the number of characters from the first row,
//! Cut long columns. No color is used (heading rows are bold, bottom lines, and line numbers are fg2).

use gpui::{
    div, prelude::*, px, uniform_list, AnyElement, FontWeight, SharedString,
    UniformListScrollHandle,
};
use std::path::Path;
use std::rc::Rc;
use theme_core::Theme;
use unicode_width::UnicodeWidthStr;

/// Upper limit on number of lines to read (including heading lines).
pub(crate) const MAX_ROWS: usize = 20_000;
/// Number of rows to look at to determine column width.
const WIDTH_SAMPLE_ROWS: usize = 500;
/// Lower and upper bounds for column width (number of characters). Cut out long columns (the entire text should be in the main text).
const MIN_COLUMN_CHARS: usize = 3;
const MAX_COLUMN_CHARS: usize = 40;

/// Delimiter if the file can be read as a table (`.csv` = `,` / `.tsv` = tab).
pub(crate) fn table_delimiter(path: &Path) -> Option<char> {
    let extension = path.extension()?.to_str()?.to_ascii_lowercase();
    match extension.as_str() {
        "csv" => Some(','),
        "tsv" => Some('\t'),
        _ => None,
    }
}

/// Read table.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct ParsedTable {
    pub(crate) rows: Vec<Vec<String>>,
    /// Aborted at [`MAX_ROWS`] (continued).
    pub(crate) truncated: bool,
}

impl ParsedTable {
    /// Number of columns (fits the longest row).
    pub(crate) fn columns(&self) -> usize {
        self.rows.iter().map(Vec::len).max().unwrap_or(0)
    }

    /// Width for each column (number of characters, maximum of first [`WIDTH_SAMPLE_ROWS`] row, rounded to upper and lower limits).
    pub(crate) fn column_chars(&self) -> Vec<usize> {
        let mut widths = vec![MIN_COLUMN_CHARS; self.columns()];
        for row in self.rows.iter().take(WIDTH_SAMPLE_ROWS) {
            for (column, cell) in row.iter().enumerate() {
                let width = display_width(cell).clamp(MIN_COLUMN_CHARS, MAX_COLUMN_CHARS);
                if width > widths[column] {
                    widths[column] = width;
                }
            }
        }
        widths
    }
}

/// The visual width of the field (2 for full-width characters, and only the first line for line breaks in the field).
fn display_width(cell: &str) -> usize {
    cell.lines().next().unwrap_or("").width()
}

/// Read separated by delimiter (RFC 4180). `"` treats only the beginning of a column as the start of a box;
/// Breaks and line breaks enter the field as is. CR is discarded (CRLF at the end of the line). Skip empty flights.
pub(crate) fn parse_delimited(text: &str, delimiter: char, max_rows: usize) -> ParsedTable {
    let mut rows: Vec<Vec<String>> = Vec::new();
    let mut row: Vec<String> = Vec::new();
    let mut field = String::new();
    let mut in_quotes = false;
    // The current column started with `"` \u{3067}\u{59cb}\u{307e}\u{3063}\u{305f}\u{ff08}\u{9589}\u{3058}\u{305f}\u{5f8c}\u{306e} `"` after closing for a new box; don't leave a column containing only `""` blank).
    let mut quoted = false;
    let mut chars = text.chars().peekable();
    while let Some(character) = chars.next() {
        if in_quotes {
            if character == '"' {
                if chars.peek() == Some(&'"') {
                    field.push('"');
                    chars.next();
                } else {
                    in_quotes = false;
                }
            } else {
                field.push(character);
            }
            continue;
        }
        match character {
            '"' if field.is_empty() && !quoted => {
                in_quotes = true;
                quoted = true;
            }
            '\r' => {}
            '\n' => {
                let blank = row.is_empty() && field.is_empty() && !quoted;
                row.push(std::mem::take(&mut field));
                quoted = false;
                let line = std::mem::take(&mut row);
                if blank {
                    continue; // Skip empty lines
                }
                rows.push(line);
                if rows.len() >= max_rows {
                    let truncated = chars.peek().is_some();
                    return ParsedTable { rows, truncated };
                }
            }
            character if character == delimiter => {
                row.push(std::mem::take(&mut field));
                quoted = false;
            }
            character => field.push(character),
        }
    }
    // Lines without a final newline.
    if !field.is_empty() || !row.is_empty() || quoted {
        row.push(field);
        rows.push(row);
    }
    ParsedTable {
        rows,
        truncated: false,
    }
}

/// Draw a table. Use the first row as a heading and fix it at the top, and draw the rest as a virtual list. The width is the total width of the column, and it extends beyond the column.
/// Scroll horizontally for minutes.
pub(crate) fn render_table(
    table: Rc<ParsedTable>,
    theme: &Theme,
    code_font: SharedString,
    font_size: f32,
    scroll: &UniformListScrollHandle,
    truncated_label: Option<SharedString>,
) -> AnyElement {
    let cell_width = font_size * 0.62;
    let column_widths: Rc<Vec<f32>> = Rc::new(
        table
            .column_chars()
            .into_iter()
            .map(|chars| chars as f32 * cell_width + 16.)
            .collect(),
    );
    let body_rows = table.rows.len().saturating_sub(1);
    let number_width = (body_rows.max(1).to_string().len() as f32) * cell_width + 16.;
    let total_width: f32 = number_width + column_widths.iter().sum::<f32>();
    let row_height = (font_size * 1.7).round();
    let header = table.rows.first().cloned().unwrap_or_default();
    let header_row = table_row(
        None,
        &header,
        &column_widths,
        number_width,
        row_height,
        theme,
        true,
    );
    let list = {
        let table = table.clone();
        let column_widths = column_widths.clone();
        let theme = theme.clone();
        uniform_list(
            "table-preview-rows",
            body_rows,
            move |range, _window, _cx| {
                range
                    .map(|index| {
                        let cells = table.rows.get(index + 1).cloned().unwrap_or_default();
                        table_row(
                            Some(index + 1),
                            &cells,
                            &column_widths,
                            number_width,
                            row_height,
                            &theme,
                            false,
                        )
                    })
                    .collect::<Vec<_>>()
            },
        )
        .track_scroll(scroll)
        .flex_1()
    };
    div()
        .id("table-preview")
        .size_full()
        .flex()
        .flex_col()
        .bg(theme.bg1)
        .font_family(code_font)
        .text_size(px(font_size))
        .when_some(truncated_label, |element, label| {
            element.child(
                div()
                    .flex_none()
                    .px(px(10.))
                    .py(px(4.))
                    .text_size(px(11.))
                    .text_color(theme.fg2)
                    .child(label),
            )
        })
        .child(
            div()
                .id("table-preview-scroll-x")
                .flex_1()
                .min_h_0()
                .overflow_x_scroll()
                .child(
                    div()
                        .w(px(total_width))
                        .h_full()
                        .flex()
                        .flex_col()
                        .child(header_row)
                        .child(list),
                ),
        )
        .into_any_element()
}

/// 1 line (line number + column). Heading rows are bold and lined below.
fn table_row(
    number: Option<usize>,
    cells: &[String],
    column_widths: &[f32],
    number_width: f32,
    row_height: f32,
    theme: &Theme,
    header: bool,
) -> AnyElement {
    let mut row = div()
        .flex()
        .flex_none()
        .h(px(row_height))
        .items_center()
        .when(header, |row| {
            row.font_weight(FontWeight::SEMIBOLD)
                .bg(theme.bg2)
                .border_b_1()
                .border_color(theme.border)
        })
        .child(
            div()
                .flex_none()
                .w(px(number_width))
                .px(px(8.))
                .text_color(theme.fg2)
                .text_right()
                .child(SharedString::from(
                    number.map(|number| number.to_string()).unwrap_or_default(),
                )),
        );
    for (column, width) in column_widths.iter().enumerate() {
        let text = cells
            .get(column)
            .map(|cell| cell.lines().next().unwrap_or("").to_string())
            .unwrap_or_default();
        row = row.child(
            div()
                .flex_none()
                .w(px(*width))
                .px(px(8.))
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .border_l_1()
                .border_color(theme.border)
                .text_color(if header { theme.fg0 } else { theme.fg1 })
                .child(SharedString::from(text)),
        );
    }
    row.into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rows(table: &ParsedTable) -> Vec<Vec<&str>> {
        table
            .rows
            .iter()
            .map(|row| row.iter().map(String::as_str).collect())
            .collect()
    }

    #[test]
    fn csv_and_tsv_files_are_tables() {
        assert_eq!(table_delimiter(Path::new("data/a.csv")), Some(','));
        assert_eq!(table_delimiter(Path::new("B.TSV")), Some('\t'));
        assert_eq!(table_delimiter(Path::new("a.txt")), None);
        assert_eq!(table_delimiter(Path::new("csv")), None);
    }

    #[test]
    fn quoted_fields_keep_delimiters_newlines_and_quotes() {
        let text = "name,note\r\n\"Doe, Jane\",\"said \"\"hi\"\"\"\nplain,\"two\nlines\"\n";
        let table = parse_delimited(text, ',', MAX_ROWS);
        assert_eq!(
            rows(&table),
            vec![
                vec!["name", "note"],
                vec!["Doe, Jane", "said \"hi\""],
                vec!["plain", "two\nlines"],
            ]
        );
        assert!(!table.truncated);
    }

    #[test]
    fn empty_fields_blank_lines_and_a_missing_last_newline() {
        let table = parse_delimited("a,,c\n\n,b,\nx,y,z", ',', MAX_ROWS);
        assert_eq!(
            rows(&table),
            vec![vec!["a", "", "c"], vec!["", "b", ""], vec!["x", "y", "z"]],
            "\u{7a7a}\u{884c}\u{306f}\u{98db}\u{3070}\u{3057}\u{3001}\u{6700}\u{5f8c}\u{306e}\u{6539}\u{884c}\u{304c}\u{7121}\u{304f}\u{3066}\u{3082}\u{6700}\u{5f8c}\u{306e}\u{884c}\u{3092}\u{8aad}\u{3080}"
        );
        assert_eq!(
            rows(&parse_delimited("\"\"\n", ',', MAX_ROWS)),
            vec![vec![""]]
        );
    }

    #[test]
    fn tabs_split_tsv_and_a_quote_inside_a_field_is_kept() {
        let table = parse_delimited("id\tname\n1\t5\" floppy\n", '\t', MAX_ROWS);
        assert_eq!(
            rows(&table),
            vec![vec!["id", "name"], vec!["1", "5\" floppy"]]
        );
    }

    #[test]
    fn reading_stops_at_the_row_limit() {
        let text: String = (0..10).map(|index| format!("{index}\n")).collect();
        let table = parse_delimited(&text, ',', 3);
        assert_eq!(table.rows.len(), 3);
        assert!(table.truncated);
        let exact = parse_delimited("1\n2\n3\n", ',', 3);
        assert!(
            !exact.truncated,
            "If it's just the upper limit, there's no continuation."
        );
    }

    #[test]
    fn column_widths_follow_the_longest_cell_within_bounds() {
        let long = "x".repeat(100);
        let table = parse_delimited(
            &format!("a,\u{65e5}\u{672c}\u{8a9e},{long}\nb,c\n"),
            ',',
            MAX_ROWS,
        );
        assert_eq!(table.columns(), 3);
        assert_eq!(
            table.column_chars(),
            vec![MIN_COLUMN_CHARS, 6, MAX_COLUMN_CHARS],
            "\u{5168}\u{89d2}\u{306f} 2\u{30fb}\u{4e0b}\u{9650} 3\u{30fb}\u{4e0a}\u{9650} 40"
        );
    }
}
