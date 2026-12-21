//! Diff projection and rendering for the Git workspace.
//!
//! Rows are projected from the `diff_view` document model (folds, split
//! alignment, moved hints), then rendered as a virtualized list with syntax,
//! word-level, find-bar and selection highlights merged per line.

use super::*;

// ── diff rendering (diff_view model) ──

/// Cached projection of one patch + view mode + fold state.
pub(crate) struct DiffCache {
    pub(crate) hash: u64,
    pub(crate) document: std::sync::Arc<DiffDocument>,
    pub(crate) rows: Vec<DiffRow>,
    pub(crate) highlights: std::sync::Arc<HighlightMap>,
    pub(crate) moved: std::collections::HashMap<(usize, usize, usize), (usize, usize, usize)>,
}

fn diff_hash(
    patch: &str,
    split: bool,
    expanded: &std::collections::HashSet<(String, usize, usize)>,
) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    patch.hash(&mut hasher);
    split.hash(&mut hasher);
    let mut keys: Vec<&(String, usize, usize)> = expanded.iter().collect();
    keys.sort();
    for key in keys {
        key.hash(&mut hasher);
    }
    hasher.finish()
}

/// Moved blocks indexed both ways by (file, hunk, line).
fn moved_index(
    document: &DiffDocument,
) -> std::collections::HashMap<(usize, usize, usize), (usize, usize, usize)> {
    let mut moved = std::collections::HashMap::new();
    for block in diff_view::moved_blocks(document) {
        for offset in 0..block.len() {
            let from = (block.from_file, block.from_hunk, block.from_start + offset);
            let to = (block.to_file, block.to_hunk, block.to_start + offset);
            moved.insert(from, to);
            moved.insert(to, from);
        }
    }
    moved
}

/// A projected row of the patch.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum DiffRow {
    File(usize),
    Hunk(usize, usize),
    Line(usize, usize, usize),
    Fold(usize, usize, usize, usize),
    FoldExpanded(usize, usize, usize, usize),
    Split {
        file: usize,
        hunk: usize,
        row: diff_view::SplitRow,
    },
}

/// Minimum context run length worth folding.
const FOLD_MIN: usize = 6;

/// Project the document into a flat row list (uniform row height).
pub(crate) fn build_rows(
    document: &DiffDocument,
    split: bool,
    expanded: &std::collections::HashSet<(String, usize, usize)>,
) -> Vec<DiffRow> {
    let mut rows = Vec::new();
    for (file_index, file) in document.files.iter().enumerate() {
        rows.push(DiffRow::File(file_index));
        for (hunk_index, hunk) in file.hunks.iter().enumerate() {
            rows.push(DiffRow::Hunk(file_index, hunk_index));
            if split {
                for row in diff_view::split_rows(hunk) {
                    rows.push(DiffRow::Split {
                        file: file_index,
                        hunk: hunk_index,
                        row,
                    });
                }
                continue;
            }
            let mut line = 0;
            for gap in diff_view::context_gaps(hunk, FOLD_MIN) {
                for index in line..gap.start {
                    rows.push(DiffRow::Line(file_index, hunk_index, index));
                }
                let key = (file.path.clone(), hunk_index, gap.start);
                if expanded.contains(&key) {
                    rows.push(DiffRow::FoldExpanded(
                        file_index, hunk_index, gap.start, gap.len,
                    ));
                    for index in gap.start..gap.start + gap.len {
                        rows.push(DiffRow::Line(file_index, hunk_index, index));
                    }
                } else {
                    rows.push(DiffRow::Fold(file_index, hunk_index, gap.start, gap.len));
                }
                line = gap.start + gap.len;
            }
            for index in line..hunk.lines.len() {
                rows.push(DiffRow::Line(file_index, hunk_index, index));
            }
        }
    }
    rows
}

/// Row indices matching the query (used by the find bar's next/prev).
pub(crate) fn find_rows(
    document: &DiffDocument,
    split: bool,
    expanded: &std::collections::HashSet<(String, usize, usize)>,
    query: &str,
) -> Vec<usize> {
    build_rows(document, split, expanded)
        .iter()
        .enumerate()
        .filter(|(_, row)| row_contains(document, row, query))
        .map(|(index, _)| index)
        .collect()
}

fn row_contains(document: &DiffDocument, row: &DiffRow, query: &str) -> bool {
    match *row {
        DiffRow::File(file) => document.files[file].path.to_lowercase().contains(query),
        DiffRow::Hunk(file, hunk) => document.files[file].hunks[hunk]
            .header
            .to_lowercase()
            .contains(query),
        DiffRow::Line(file, hunk, line) => document.files[file].hunks[hunk].lines[line]
            .text
            .to_lowercase()
            .contains(query),
        DiffRow::Fold(..) | DiffRow::FoldExpanded(..) => false,
        DiffRow::Split { file, hunk, row } => {
            let entry = &document.files[file].hunks[hunk];
            row.left
                .map(|index| entry.lines[index].text.to_lowercase().contains(query))
                .unwrap_or(false)
                || row
                    .right
                    .map(|index| entry.lines[index].text.to_lowercase().contains(query))
                    .unwrap_or(false)
        }
    }
}

/// Natural width hint (display cells) of one row, for horizontal sizing.
fn row_width_cells(document: &DiffDocument, row: &DiffRow) -> usize {
    match *row {
        DiffRow::Line(file, hunk, line) => {
            document.files[file].hunks[hunk].lines[line].cells as usize + 110
        }
        DiffRow::Split { file, hunk, row } => {
            let entry = &document.files[file].hunks[hunk];
            let left = row
                .left
                .map(|index| entry.lines[index].cells as usize)
                .unwrap_or(0);
            let right = row
                .right
                .map(|index| entry.lines[index].cells as usize)
                .unwrap_or(0);
            left + right + 90
        }
        DiffRow::File(file) => document.files[file].path.len() + 40,
        DiffRow::Hunk(file, hunk) => document.files[file].hunks[hunk].header.len() + 40,
        DiffRow::Fold(..) | DiffRow::FoldExpanded(..) => 40,
    }
}

/// Plain text of a row (used when copying a line selection).
pub(crate) fn row_text(document: &DiffDocument, row: &DiffRow) -> Option<String> {
    match *row {
        DiffRow::File(file) => Some(document.files[file].path.clone()),
        DiffRow::Hunk(file, hunk) => Some(document.files[file].hunks[hunk].header.clone()),
        DiffRow::Line(file, hunk, line) => {
            Some(document.files[file].hunks[hunk].lines[line].text.clone())
        }
        DiffRow::Fold(_, _, _, len) => Some(format!("… {len} unchanged lines …")),
        DiffRow::FoldExpanded(..) => None,
        DiffRow::Split { file, hunk, row } => {
            let entry = &document.files[file].hunks[hunk];
            let left = row.left.map(|index| entry.lines[index].text.clone());
            let right = row.right.map(|index| entry.lines[index].text.clone());
            match (left, right) {
                (Some(left), Some(right)) if left == right => Some(left),
                (Some(left), Some(right)) => Some(format!("{left}  │  {right}")),
                (left, right) => left.or(right),
            }
        }
    }
}

/// File (repo-relative) and line to open from a row.
pub(crate) fn row_open_target(document: &DiffDocument, row: &DiffRow) -> Option<(String, usize)> {
    match *row {
        DiffRow::Line(file, hunk, line) => {
            let entry = &document.files[file].hunks[hunk].lines[line];
            let number = entry.new.or(entry.old)?;
            Some((document.files[file].path.clone(), number as usize))
        }
        DiffRow::Split { file, hunk, row } => {
            let entry = &document.files[file].hunks[hunk];
            let index = row.right.or(row.left)?;
            let line = &entry.lines[index];
            let number = line.new.or(line.old)?;
            Some((document.files[file].path.clone(), number as usize))
        }
        _ => None,
    }
}

type HighlightMap = std::collections::HashMap<(usize, usize, usize), Vec<patch::Segment>>;

/// Pair removed runs with the following added runs so both sides highlight the
/// edited words.
fn word_highlights(document: &DiffDocument) -> HighlightMap {
    let mut highlights = HighlightMap::new();
    for (file_index, file) in document.files.iter().enumerate() {
        for (hunk_index, hunk) in file.hunks.iter().enumerate() {
            let mut index = 0;
            while index < hunk.lines.len() {
                if hunk.lines[index].kind != diff_view::LineKind::Removed {
                    index += 1;
                    continue;
                }
                let mut removed = Vec::new();
                while index < hunk.lines.len()
                    && hunk.lines[index].kind == diff_view::LineKind::Removed
                {
                    removed.push(index);
                    index += 1;
                }
                let mut added = Vec::new();
                while index < hunk.lines.len()
                    && hunk.lines[index].kind == diff_view::LineKind::Added
                {
                    added.push(index);
                    index += 1;
                }
                for (position, old_index) in removed.iter().enumerate() {
                    if let Some(new_index) = added.get(position) {
                        let (old, new) = patch::word_segments(
                            &hunk.lines[*old_index].text,
                            &hunk.lines[*new_index].text,
                        );
                        highlights.insert((file_index, hunk_index, *old_index), old);
                        highlights.insert((file_index, hunk_index, *new_index), new);
                    }
                }
            }
        }
    }
    highlights
}

pub(super) fn patch_body(
    panel: &mut GitPanel,
    patch_text: &str,
    target: Option<(&Path, bool)>,
    cx: &mut Context<GitPanel>,
) -> AnyElement {
    if patch_text.trim().is_empty() {
        return empty_detail(&panel.theme, i18n::t!("git.no_diff"));
    }
    let theme = panel.theme.clone();
    let split = panel.split_diff;
    let query = {
        let query = panel.diff_find.trim().to_lowercase();
        (!query.is_empty()).then_some(query)
    };
    let scroll = panel.diff_scroll.clone();
    let syntax = panel.syntax.clone();
    let selection = panel.diff_selection;
    let accent = panel.accent;
    let selected_count = selection
        .map(|(anchor, cursor)| (anchor as isize - cursor as isize).unsigned_abs() + 1)
        .unwrap_or(0);
    let copy_key = keymap_core::keystroke_label("ctrl-c");
    let find_key = keymap_core::keystroke_label("ctrl-f");
    let mod_key = if cfg!(target_os = "macos") {
        "⌘"
    } else {
        "Ctrl"
    };
    let hint = if panel.text_selection.is_some() {
        format!("Text selected · {copy_key} copies · double-click opens the file")
    } else if selected_count > 0 {
        format!(
            "{selected_count} line(s) selected · {copy_key} copies · double-click opens the file"
        )
    } else {
        format!(
            "Click a line, ⇧-click to extend · {copy_key} copies · double-click selects a word · {mod_key}-double-click opens the file · n/N hunk · {find_key} find"
        )
    };
    // Projection cache: parsing, rows, moved hints and word highlights only change
    // with the patch, the view mode or the fold state, not with every repaint.
    let hash = diff_hash(patch_text, split, &panel.expanded_gaps);
    let cache = match panel
        .diff_cache
        .as_ref()
        .filter(|cache| cache.hash == hash)
        .cloned()
    {
        Some(cache) => cache,
        None => {
            let document = std::sync::Arc::new(diff_view::parse(patch_text));
            let rows = build_rows(&document, split, &panel.expanded_gaps);
            let highlights = std::sync::Arc::new(word_highlights(&document));
            let moved = moved_index(&document);
            let cache = std::sync::Arc::new(DiffCache {
                hash,
                document,
                rows,
                highlights,
                moved,
            });
            panel.diff_cache = Some(cache.clone());
            cache
        }
    };
    let document = cache.document.clone();
    let rows = cache.rows.clone();
    let cache_rows = cache.clone();
    // Selection ranges per line (partial-line selection).
    let mut selection_map: std::collections::HashMap<
        (usize, usize, usize),
        std::ops::Range<usize>,
    > = std::collections::HashMap::new();
    if let Some(text_selection) = panel.text_selection {
        for (file_index, file) in document.files.iter().enumerate() {
            for (hunk_index, hunk) in file.hunks.iter().enumerate() {
                for (line_index, line) in hunk.lines.iter().enumerate() {
                    if let Some(range) = text_selection.range_for(
                        file_index,
                        hunk_index,
                        line_index,
                        line.text.len(),
                    ) {
                        selection_map.insert((file_index, hunk_index, line_index), range);
                    }
                }
            }
        }
    }
    let selection_map = std::sync::Arc::new(selection_map);
    let row_bounds = panel.row_bounds.clone();
    panel.row_bounds.borrow_mut().clear();
    let target = target.map(|(path, staged)| (path.to_path_buf(), staged));
    let code_font = ui::code_font(cx);
    // Widest content line decides the horizontal extent; the list scrolls in both
    // directions instead of clipping long lines.
    let widest_row = rows
        .iter()
        .enumerate()
        .max_by_key(|(_, row)| row_width_cells(&document, row))
        .map(|(index, _)| index);
    // Sticky orientation: file + hunk of the top visible row (one frame behind).
    let top = scroll.0.borrow().base_handle.top_item();
    let sticky = (top > 0 && top < rows.len())
        .then(|| {
            let mut file = None;
            let mut hunk = None;
            for row in rows.iter().take(top + 1) {
                match *row {
                    DiffRow::File(index) => {
                        file = Some(index);
                        hunk = None;
                    }
                    DiffRow::Hunk(index, hunk_index) => {
                        file = Some(index);
                        hunk = Some((index, hunk_index));
                    }
                    _ => {}
                }
            }
            let file = file?;
            let mut bar = div()
                .flex_none()
                .h(px(18.))
                .px(px(8.))
                .flex()
                .items_center()
                .gap(px(6.))
                .bg(theme.bg0)
                .border_b_1()
                .border_color(theme.border)
                .text_size(TEXT_XS)
                .child(
                    svg()
                        .path("icons/file-git.svg")
                        .size(px(9.))
                        .flex_none()
                        .text_color(theme.fg2),
                )
                .child(
                    div()
                        .flex_none()
                        .text_color(theme.fg0)
                        .child(SharedString::from(document.files[file].path.clone())),
                );
            if let Some((_, hunk)) = hunk {
                bar = bar.child(div().flex_1()).child(
                    div()
                        .min_w(px(0.))
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_color(theme.fg2)
                        .child(SharedString::from(
                            document.files[file].hunks[hunk].header.clone(),
                        )),
                );
            }
            Some(bar)
        })
        .flatten();
    let total = rows.len();
    let thumb = scroll_thumb(panel, &theme);
    let ruler = overview_ruler(&rows, &document, total, &theme, thumb);
    let theme_rows = theme.clone();
    let list = gpui::uniform_list(
        "git-patch",
        rows.len(),
        cx.processor(move |_this, range: std::ops::Range<usize>, _window, cx| {
            range
                .filter_map(|index| cache_rows.rows.get(index).map(|row| (index, row)))
                .map(|(index, row)| {
                    let selected = selection.is_some_and(|(anchor, cursor)| {
                        let (start, end) = if anchor <= cursor {
                            (anchor, cursor)
                        } else {
                            (cursor, anchor)
                        };
                        index >= start && index <= end
                    });
                    let selectable = matches!(*row, DiffRow::Line(..) | DiffRow::Split { .. });
                    let element = match *row {
                        DiffRow::File(file) => {
                            file_header_row(&cache_rows.document, file, &theme_rows)
                        }
                        DiffRow::Hunk(file, hunk) => hunk_row(
                            &cache_rows.document,
                            file,
                            hunk,
                            target.as_ref(),
                            &theme_rows,
                            cx,
                        ),
                        DiffRow::Line(file, hunk, line) => line_row(
                            &cache_rows.document,
                            file,
                            hunk,
                            line,
                            cache_rows.highlights.get(&(file, hunk, line)),
                            query.as_deref(),
                            syntax.as_deref(),
                            cache_rows.moved.get(&(file, hunk, line)).copied(),
                            selection_map.get(&(file, hunk, line)),
                            &theme_rows,
                        ),
                        DiffRow::Fold(file, hunk, start, len) => fold_row(
                            &cache_rows.document,
                            file,
                            hunk,
                            start,
                            len,
                            true,
                            &theme_rows,
                            cx,
                        ),
                        DiffRow::FoldExpanded(file, hunk, start, len) => fold_row(
                            &cache_rows.document,
                            file,
                            hunk,
                            start,
                            len,
                            false,
                            &theme_rows,
                            cx,
                        ),
                        DiffRow::Split { file, hunk, row } => split_row(
                            &document,
                            file,
                            hunk,
                            row,
                            &cache_rows.highlights,
                            query.as_deref(),
                            syntax.as_deref(),
                            row.right.or(row.left).and_then(|line| {
                                cache_rows.moved.get(&(file, hunk, line)).copied()
                            }),
                            &selection_map,
                            &theme_rows,
                        ),
                    };
                    // Rows are the deepest hitbox: drive the list handle here so the
                    // wheel works over any row, and stop it before the list double-scrolls.
                    let bounds_map = row_bounds.clone();
                    let probe_index = index;
                    let element = element.relative().child(
                        gpui::canvas(
                            move |_bounds, _window, _cx| {},
                            move |bounds, _state, _window, _cx| {
                                bounds_map.borrow_mut().insert(probe_index, bounds);
                            },
                        )
                        .absolute()
                        .top_0()
                        .left_0()
                        .size_full(),
                    );
                    let element = element.on_scroll(cx.listener(
                        |this, event: &gpui::ScrollEvent, _window, cx| {
                            cx.stop_propagation();
                            this.scroll_diff_by(scroll_delta_y(&event.delta), cx);
                        },
                    ));
                    let element = element.debug_selector(move || format!("diff-row-{index}"));
                    let element = if selected {
                        element.relative().child(
                            div()
                                .absolute()
                                .left_0()
                                .top(px(2.))
                                .bottom(px(2.))
                                .w(px(2.))
                                .rounded(px(1.))
                                .bg(accent),
                        )
                    } else {
                        element
                    };
                    if selectable {
                        element.on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                                window.focus(&this.focus, cx);
                                let bounds = this.row_bounds.borrow().get(&index).copied();
                                let hit = bounds.and_then(|bounds| {
                                    let (document, rows) = this.projected_rows(cx)?;
                                    let row = rows.get(index)?;
                                    let cell = code_cell_width(window, cx);
                                    let position =
                                        position_at(&document, row, bounds, event.position, cell)?;
                                    let text = &document.files[position.file].hunks[position.hunk]
                                        .lines[position.line]
                                        .text;
                                    Some((position, word_bounds(text, position.offset)))
                                });
                                if event.click_count >= 2 {
                                    if event.modifiers.platform || event.modifiers.control {
                                        this.open_diff_row(index, cx);
                                    } else if let Some((position, (start, end))) = hit {
                                        this.text_selection = Some(crate::TextSelection {
                                            anchor: crate::TextPosition {
                                                offset: start,
                                                ..position
                                            },
                                            cursor: crate::TextPosition {
                                                offset: end,
                                                ..position
                                            },
                                        });
                                        cx.notify();
                                    }
                                    return;
                                }
                                if let Some((position, _)) = hit {
                                    if event.modifiers.shift {
                                        let anchor = this
                                            .text_selection
                                            .map(|selection| selection.anchor)
                                            .unwrap_or(position);
                                        this.text_selection = Some(crate::TextSelection {
                                            anchor,
                                            cursor: position,
                                        });
                                    } else {
                                        this.text_selection = Some(crate::TextSelection {
                                            anchor: position,
                                            cursor: position,
                                        });
                                        this.dragging_text = true;
                                    }
                                }
                                this.select_diff_row(index, event.modifiers.shift, cx);
                            }),
                        )
                    } else {
                        element
                    }
                })
                .collect::<Vec<_>>()
        }),
    )
    .with_horizontal_sizing_behavior(gpui::ListHorizontalSizingBehavior::Unconstrained)
    .with_width_from_item(widest_row)
    .track_scroll(&scroll)
    .size_full();
    div()
        .flex_1()
        .min_h_0()
        .flex()
        .flex_col()
        .font_family(code_font)
        .when_some(sticky, |area, bar| area.child(bar))
        .child(
            div()
                .flex_1()
                .min_h_0()
                .flex()
                .child(div().flex_1().min_w(px(0.)).min_h_0().child(list))
                .children(ruler),
        )
        .child(
            div()
                .flex_none()
                .h(px(18.))
                .px(px(8.))
                .flex()
                .items_center()
                .bg(theme.bg0)
                .border_t_1()
                .border_color(theme.border)
                .text_size(TEXT_XS)
                .text_color(theme.fg2)
                .child(SharedString::from(hint)),
        )
        .into_any_element()
}

fn file_header_row(document: &DiffDocument, file: usize, theme: &Theme) -> gpui::Div {
    let entry = &document.files[file];
    let mut added = 0;
    let mut removed = 0;
    for hunk in &entry.hunks {
        for line in &hunk.lines {
            match line.kind {
                diff_view::LineKind::Added => added += 1,
                diff_view::LineKind::Removed => removed += 1,
                _ => {}
            }
        }
    }
    div()
        .h(px(18.))
        .flex()
        .items_center()
        .gap(px(6.))
        .px(px(8.))
        .bg(theme.bg0)
        .border_b_1()
        .border_color(theme.border)
        .text_size(TEXT_SM)
        .child(
            svg()
                .path("icons/file-git.svg")
                .size(px(10.))
                .flex_none()
                .text_color(theme.fg2),
        )
        .child(
            div()
                .flex_1()
                .min_w(px(0.))
                .overflow_hidden()
                .whitespace_nowrap()
                .text_color(theme.fg0)
                .child(SharedString::from(entry.path.clone())),
        )
        .child(
            div()
                .text_color(theme.ok)
                .child(SharedString::from(format!("+{added}"))),
        )
        .child(
            div()
                .text_color(theme.err)
                .child(SharedString::from(format!("−{removed}"))),
        )
}

fn hunk_row(
    document: &DiffDocument,
    file: usize,
    hunk: usize,
    target: Option<&(PathBuf, bool)>,
    theme: &Theme,
    cx: &mut Context<GitPanel>,
) -> gpui::Div {
    let entry = &document.files[file].hunks[hunk];
    let mut bar = div()
        .h(px(18.))
        .flex()
        .items_center()
        .gap(px(6.))
        .px(px(8.))
        .bg(theme.bg3)
        .text_size(TEXT_SM)
        .text_color(theme.warn)
        .overflow_hidden()
        .whitespace_nowrap()
        .child(SharedString::from(entry.header.clone()));
    if let Some((_, reverse)) = target {
        let patch = entry.patch.clone();
        let reverse = *reverse;
        bar = bar.child(div().flex_1()).child(
            div()
                .id(("git-hunk", file * 1000 + hunk))
                .flex()
                .items_center()
                .justify_center()
                .w(px(18.))
                .h(px(14.))
                .rounded(px(3.))
                .cursor_pointer()
                .text_size(TEXT_SM)
                .text_color(theme.fg1)
                .hover(|style| style.bg(theme.bg2).text_color(theme.fg0))
                .child(if reverse { "−" } else { "+" })
                .tooltip(Tooltip::text(
                    if reverse {
                        i18n::t!("git.unstage")
                    } else {
                        i18n::t!("git.stage")
                    },
                    theme.clone(),
                ))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |_this, _, _window, cx| {
                        cx.emit(GitPanelEvent::ApplyHunk {
                            patch: patch.clone(),
                            reverse,
                        });
                    }),
                ),
        );
    }
    bar
}

#[allow(clippy::too_many_arguments)]
fn line_row(
    document: &DiffDocument,
    file: usize,
    hunk: usize,
    line_index: usize,
    segments: Option<&Vec<patch::Segment>>,
    query: Option<&str>,
    syntax: Option<&crate::DiffSyntax>,
    moved_to: Option<(usize, usize, usize)>,
    selection: Option<&std::ops::Range<usize>>,
    theme: &Theme,
) -> gpui::Div {
    let line = &document.files[file].hunks[hunk].lines[line_index];
    let syntax_spans = match syntax {
        Some(syntax) => match line.kind {
            diff_view::LineKind::Removed => syntax.old_line(line.old),
            diff_view::LineKind::Added => syntax.new_line(line.new),
            _ => {
                if line.new.is_some() {
                    syntax.new_line(line.new)
                } else {
                    syntax.old_line(line.old)
                }
            }
        },
        None => &[],
    };
    let (color, background) = diff_colors(theme, line.kind);
    let marker = match line.kind {
        diff_view::LineKind::Added => "+",
        diff_view::LineKind::Removed => "-",
        diff_view::LineKind::Context => " ",
        _ => "",
    };
    let mut row = div()
        .h(px(18.))
        .flex()
        .items_center()
        .text_size(TEXT_MD)
        .text_color(color);
    if let Some(background) = background {
        row = row.bg(background);
    }
    row.child(gutter_number(line.old, theme))
        .child(gutter_number(line.new, theme))
        .child(moved_badge(
            document,
            moved_to,
            theme,
            file * 10_000 + hunk * 100 + line_index,
        ))
        .child(
            div()
                .w(px(14.))
                .flex_none()
                .text_color(color.opacity(0.75))
                .child(SharedString::from(marker)),
        )
        .child(text_view(
            &line.text,
            segments.map(Vec::as_slice),
            query,
            syntax_spans,
            selection.cloned(),
            color,
            theme,
        ))
}

#[allow(clippy::too_many_arguments)]
fn split_row(
    document: &DiffDocument,
    file: usize,
    hunk: usize,
    row: diff_view::SplitRow,
    highlights: &HighlightMap,
    query: Option<&str>,
    syntax: Option<&crate::DiffSyntax>,
    moved_to: Option<(usize, usize, usize)>,
    selection: &std::collections::HashMap<(usize, usize, usize), std::ops::Range<usize>>,
    theme: &Theme,
) -> gpui::Div {
    let entry = &document.files[file].hunks[hunk];
    if let Some(full) = row.full {
        return line_row(
            document,
            file,
            hunk,
            full,
            highlights.get(&(file, hunk, full)),
            query,
            syntax,
            None,
            selection.get(&(file, hunk, full)),
            theme,
        );
    }
    let cell = |index: Option<usize>, old_side: bool| -> gpui::Div {
        let Some(index) = index else {
            return div().flex_1().min_w(px(0.)).h_full();
        };
        let line = &entry.lines[index];
        let (color, background) = diff_colors(theme, line.kind);
        let number = if old_side { line.old } else { line.new };
        let syntax_spans = match syntax {
            Some(syntax) => {
                if old_side {
                    syntax.old_line(line.old)
                } else {
                    syntax.new_line(line.new)
                }
            }
            None => &[],
        };
        let mut cell = div()
            .flex_1()
            .min_w(px(0.))
            .h_full()
            .flex()
            .items_center()
            .text_size(TEXT_MD)
            .text_color(color);
        if let Some(background) = background {
            cell = cell.bg(background);
        }
        cell.child(gutter_number(number, theme)).child(text_view(
            &line.text,
            highlights.get(&(file, hunk, index)).map(Vec::as_slice),
            query,
            syntax_spans,
            selection.get(&(file, hunk, index)).cloned(),
            color,
            theme,
        ))
    };
    div()
        .h(px(18.))
        .flex()
        .items_center()
        .child(moved_badge(
            document,
            moved_to,
            theme,
            file * 10_000 + hunk * 100 + row.left.or(row.right).unwrap_or(0),
        ))
        .child(cell(row.left, true))
        .child(div().w(px(1.)).h_full().bg(theme.border))
        .child(cell(row.right, false))
}

#[allow(clippy::too_many_arguments)]
fn fold_row(
    document: &DiffDocument,
    file: usize,
    hunk: usize,
    start: usize,
    len: usize,
    collapsed: bool,
    theme: &Theme,
    cx: &mut Context<GitPanel>,
) -> gpui::Div {
    let path = document.files[file].path.clone();
    div()
        .h(px(18.))
        .flex()
        .items_center()
        .gap(px(6.))
        .px(px(8.))
        .bg(theme.bg2)
        .text_size(TEXT_SM)
        .text_color(theme.fg2)
        .cursor_pointer()
        .hover(|style| style.bg(theme.bg3).text_color(theme.fg0))
        .child(
            svg()
                .path(if collapsed {
                    "icons/chevron-right.svg"
                } else {
                    "icons/chevron-down.svg"
                })
                .size(px(9.))
                .flex_none()
                .text_color(theme.fg2),
        )
        .child(SharedString::from(format!("{len} unchanged lines")))
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, _, _window, cx| {
                this.diff_selection = None;
                let key = (path.clone(), hunk, start);
                if collapsed {
                    this.expanded_gaps.insert(key);
                } else {
                    this.expanded_gaps.remove(&key);
                }
                cx.notify();
            }),
        )
}

/// Render one line with syntax, word-level and find-bar highlights merged.
fn text_view(
    text: &str,
    segments: Option<&[patch::Segment]>,
    query: Option<&str>,
    syntax: &[(std::ops::Range<usize>, lang::HighlightKind)],
    selection: Option<std::ops::Range<usize>>,
    color: Hsla,
    theme: &Theme,
) -> gpui::Div {
    let matches = query
        .map(|query| match_ranges(text, query))
        .unwrap_or_default();
    if matches.is_empty() && segments.is_none() && syntax.is_empty() && selection.is_none() {
        return div()
            .flex_1()
            .min_w(px(0.))
            .overflow_hidden()
            .whitespace_nowrap()
            .child(SharedString::from(text.to_string()));
    }
    let mut row = div()
        .flex_1()
        .min_w(px(0.))
        .flex()
        .overflow_hidden()
        .whitespace_nowrap();
    for (chunk, word, matched, selected, kind) in
        styled_chunks(text, segments, &matches, syntax, selection.as_ref())
    {
        row = row.child(
            div()
                .text_color(
                    kind.map(|kind| editor_view::syntax_color(kind, &theme.syntax))
                        .unwrap_or(color),
                )
                .when(selected, |part| part.bg(theme.fg0.alpha(0.16)))
                .when(word, |part| part.bg(color.alpha(0.22)))
                .when(matched, |part| {
                    part.bg(theme.warn.alpha(0.30)).text_color(theme.fg0)
                })
                .child(SharedString::from(chunk)),
        );
    }
    row
}

/// Case-insensitive byte ranges of `query` in `text` (char-boundary safe).
fn match_ranges(text: &str, query: &str) -> Vec<std::ops::Range<usize>> {
    let needle = query.to_lowercase();
    if needle.is_empty() {
        return Vec::new();
    }
    let lower = text.to_lowercase();
    let mut ranges = Vec::new();
    let mut start = 0;
    while let Some(position) = lower[start..].find(&needle) {
        let from = start + position;
        let to = from + needle.len();
        if text.is_char_boundary(from) && text.is_char_boundary(to) {
            ranges.push(from..to);
        }
        start = to;
    }
    ranges
}

/// Split a line into runs carrying the three independent layers:
/// `(text, is word change, is find match, syntax kind)`.
fn styled_chunks(
    text: &str,
    segments: Option<&[patch::Segment]>,
    matches: &[std::ops::Range<usize>],
    syntax: &[(std::ops::Range<usize>, lang::HighlightKind)],
    selection: Option<&std::ops::Range<usize>>,
) -> Vec<(String, bool, bool, bool, Option<lang::HighlightKind>)> {
    let mut bounds = vec![0usize, text.len()];
    if let Some(segments) = segments {
        let mut offset = 0;
        for segment in segments {
            offset += segment.text.len();
            bounds.push(offset);
        }
    }
    for range in matches {
        bounds.push(range.start);
        bounds.push(range.end);
    }
    for (range, _) in syntax {
        bounds.push(range.start);
        bounds.push(range.end);
    }
    if let Some(selection) = selection {
        bounds.push(selection.start);
        bounds.push(selection.end);
    }
    bounds.retain(|bound| *bound <= text.len() && text.is_char_boundary(*bound));
    bounds.sort_unstable();
    bounds.dedup();

    let mut chunks: Vec<(String, bool, bool, bool, Option<lang::HighlightKind>)> = Vec::new();
    for pair in bounds.windows(2) {
        let (start, end) = (pair[0], pair[1]);
        if start >= end {
            continue;
        }
        let word = segments.is_some_and(|segments| {
            let mut offset = 0;
            for segment in segments {
                let from = offset;
                offset += segment.text.len();
                if segment.changed && start >= from && end <= offset {
                    return true;
                }
            }
            false
        });
        let matched = matches
            .iter()
            .any(|range| start >= range.start && end <= range.end);
        let kind = syntax
            .iter()
            .find(|(range, _)| start >= range.start && end <= range.end)
            .map(|(_, kind)| *kind);
        let selected = selection.is_some_and(|range| start >= range.start && end <= range.end);
        if let Some(last) = chunks.last_mut() {
            if last.1 == word && last.2 == matched && last.3 == selected && last.4 == kind {
                last.0.push_str(&text[start..end]);
                continue;
            }
        }
        chunks.push((text[start..end].to_string(), word, matched, selected, kind));
    }
    chunks
}

/// Small moved-code marker with the destination in its tooltip.
/// Gutter widths before the code text.
const UNIFIED_TEXT_LEFT: f32 = 38. + 38. + 12. + 14.;
const SPLIT_TEXT_LEFT: f32 = 38.;

/// Advance of one monospace cell at the diff font size.
pub(crate) fn code_cell_width(window: &Window, cx: &gpui::App) -> f32 {
    let font = gpui::font(ui::code_font(cx));
    let font_id = window.text_system().resolve_font(&font);
    window
        .text_system()
        .em_width(font_id, px(11.))
        .map(|width| width.as_f32())
        .unwrap_or(6.6)
}

/// Byte offset of the character nearest to `x` inside `text`.
fn offset_at_x(text: &str, x: f32, cell: f32) -> usize {
    if x <= 0.0 {
        return 0;
    }
    let mut width = 0.0;
    for (byte, ch) in text.char_indices() {
        let columns = if ch == '\t' {
            4
        } else {
            unicode_width::UnicodeWidthChar::width(ch).unwrap_or(0)
        } as f32;
        let advance = columns * cell;
        if width + advance / 2.0 > x {
            return byte;
        }
        width += advance;
    }
    text.len()
}

/// Expand a byte offset to the surrounding word (or the single character).
fn word_bounds(text: &str, offset: usize) -> (usize, usize) {
    let offset = offset.min(text.len());
    let is_word = |ch: char| ch.is_alphanumeric() || ch == '_';
    let mut start = offset;
    while start > 0 {
        match text[..start].char_indices().next_back() {
            Some((index, ch)) if is_word(ch) => start = index,
            _ => break,
        }
    }
    let mut end = offset;
    while end < text.len() {
        match text[end..].char_indices().next() {
            Some((_, ch)) if is_word(ch) => end += ch.len_utf8(),
            _ => break,
        }
    }
    if start == end {
        end = text[end..]
            .char_indices()
            .next()
            .map(|(_, ch)| end + ch.len_utf8())
            .unwrap_or(end);
    }
    (start, end)
}

/// Map a window position inside a row to a caret in the diff.
pub(crate) fn position_at(
    document: &DiffDocument,
    row: &DiffRow,
    bounds: gpui::Bounds<gpui::Pixels>,
    position: gpui::Point<gpui::Pixels>,
    cell: f32,
) -> Option<crate::TextPosition> {
    let x = position.x.as_f32() - bounds.origin.x.as_f32();
    match *row {
        DiffRow::Line(file, hunk, line) => {
            let text = &document.files[file].hunks[hunk].lines[line].text;
            Some(crate::TextPosition {
                file,
                hunk,
                line,
                offset: offset_at_x(text, x - UNIFIED_TEXT_LEFT, cell),
            })
        }
        DiffRow::Split { file, hunk, row } => {
            let entry = &document.files[file].hunks[hunk];
            if let Some(full) = row.full {
                let text = &entry.lines[full].text;
                return Some(crate::TextPosition {
                    file,
                    hunk,
                    line: full,
                    offset: offset_at_x(text, x - UNIFIED_TEXT_LEFT, cell),
                });
            }
            let half = (bounds.size.width.as_f32() - 1.0) / 2.0;
            if x < half {
                let line = row.left?;
                let text = &entry.lines[line].text;
                Some(crate::TextPosition {
                    file,
                    hunk,
                    line,
                    offset: offset_at_x(text, x - SPLIT_TEXT_LEFT, cell),
                })
            } else {
                let line = row.right?;
                let text = &entry.lines[line].text;
                Some(crate::TextPosition {
                    file,
                    hunk,
                    line,
                    offset: offset_at_x(text, x - half - 1.0 - SPLIT_TEXT_LEFT, cell),
                })
            }
        }
        _ => None,
    }
}

fn moved_badge(
    document: &DiffDocument,
    target: Option<(usize, usize, usize)>,
    theme: &Theme,
    id: usize,
) -> AnyElement {
    match target {
        Some((file, hunk, line)) => {
            let line = &document.files[file].hunks[hunk].lines[line];
            let number = line.new.or(line.old).unwrap_or(0);
            let path = document.files[file].path.clone();
            div()
                .id(("moved-badge", id))
                .w(px(12.))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .text_size(TEXT_XS)
                .text_color(theme.warn)
                .child("↪")
                .tooltip(Tooltip::text(
                    format!("Moved to {path}:{number}"),
                    theme.clone(),
                ))
                .into_any_element()
        }
        None => div().w(px(12.)).flex_none().into_any_element(),
    }
}

fn gutter_number(number: Option<u32>, theme: &Theme) -> AnyElement {
    div()
        .w(px(38.))
        .flex_none()
        .flex()
        .justify_end()
        .pr(px(6.))
        .text_size(TEXT_XS)
        .text_color(theme.fg2.opacity(0.8))
        .child(SharedString::from(
            number.map(|number| number.to_string()).unwrap_or_default(),
        ))
        .into_any_element()
}

fn diff_colors(theme: &Theme, kind: diff_view::LineKind) -> (Hsla, Option<Hsla>) {
    use diff_view::LineKind as Kind;
    match kind {
        Kind::Added => (theme.ok, Some(theme.ok.alpha(0.08))),
        Kind::Removed => (theme.err, Some(theme.err.alpha(0.08))),
        Kind::Hunk => (theme.warn, Some(theme.bg3)),
        Kind::Meta => (theme.fg2, None),
        Kind::Context => (theme.fg1, None),
    }
}

/// Change marks for the overview ruler, grouped into contiguous runs.
fn overview_ruler(
    rows: &[DiffRow],
    document: &DiffDocument,
    total: usize,
    theme: &Theme,
    thumb: Option<AnyElement>,
) -> Option<AnyElement> {
    if total == 0 {
        return thumb;
    }
    let mut groups: Vec<(usize, usize, Hsla)> = Vec::new();
    for (index, row) in rows.iter().enumerate() {
        let Some(color) = row_mark(document, row, theme) else {
            continue;
        };
        match groups.last_mut() {
            Some(last) if last.0 + last.1 == index && last.2 == color => last.1 += 1,
            _ => groups.push((index, 1, color)),
        }
    }
    if groups.is_empty() && thumb.is_none() {
        return None;
    }
    let mut ruler = div()
        .w(px(7.))
        .h_full()
        .flex_none()
        .relative()
        .bg(theme.bg0)
        .border_l_1()
        .border_color(theme.border);
    for (start, len, color) in groups {
        let top = start as f32 / total as f32;
        let height = (len as f32 / total as f32).max(0.004);
        ruler = ruler.child(
            div()
                .absolute()
                .left_0()
                .w_full()
                .top(gpui::relative(top))
                .h(gpui::relative(height))
                .bg(color),
        );
    }
    ruler = ruler.children(thumb);
    Some(ruler.into_any_element())
}

/// Scroll position thumb (the list has no native scrollbar).
fn scroll_thumb(panel: &GitPanel, theme: &Theme) -> Option<AnyElement> {
    let base = panel.diff_scroll.0.borrow().base_handle.clone();
    let max = base.max_offset().y.as_f32();
    let viewport = base.bounds().size.height.as_f32();
    if max <= 0. || viewport <= 0. {
        return None;
    }
    let content = max + viewport;
    let height = (viewport / content).clamp(0.02, 1.0);
    let top = ((-base.offset().y.as_f32()) / max).clamp(0., 1. - height);
    Some(
        div()
            .absolute()
            .top(gpui::relative(top))
            .h(gpui::relative(height))
            .right(px(1.))
            .w(px(4.))
            .rounded(px(2.))
            .bg(theme.fg2.opacity(0.5))
            .into_any_element(),
    )
}

fn row_mark(document: &DiffDocument, row: &DiffRow, theme: &Theme) -> Option<Hsla> {
    use diff_view::LineKind as Kind;
    match *row {
        DiffRow::Line(file, hunk, line) => {
            match document.files[file].hunks[hunk].lines[line].kind {
                Kind::Added => Some(theme.ok),
                Kind::Removed => Some(theme.err),
                _ => None,
            }
        }
        DiffRow::Split { file, hunk, row } => {
            let entry = &document.files[file].hunks[hunk];
            let left = row
                .left
                .map(|index| entry.lines[index].kind == Kind::Removed)
                .unwrap_or(false);
            let right = row
                .right
                .map(|index| entry.lines[index].kind == Kind::Added)
                .unwrap_or(false);
            match (left, right) {
                (true, true) => Some(theme.warn),
                (true, false) => Some(theme.err),
                (false, true) => Some(theme.ok),
                (false, false) => None,
            }
        }
        _ => None,
    }
}

fn scroll_delta_y(delta: &gpui::ScrollDelta) -> f32 {
    match delta {
        gpui::ScrollDelta::Pixels(point) => point.y.as_f32(),
        gpui::ScrollDelta::Lines(point) => point.y * 18.0,
        gpui::ScrollDelta::Pages(point) => point.y * 18.0 * 20.0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn offset_at_x_walks_monospace_cells() {
        assert_eq!(offset_at_x("abcdef", -4.0, 10.0), 0);
        assert_eq!(offset_at_x("abcdef", 0.0, 10.0), 0);
        assert_eq!(offset_at_x("abcdef", 25.0, 10.0), 3);
        assert_eq!(offset_at_x("abcdef", 500.0, 10.0), 6);
        // A tab counts as four cells.
        assert_eq!(offset_at_x("\tab", 39.0, 10.0), 1);
    }

    #[test]
    fn word_bounds_expands_and_falls_back() {
        assert_eq!(word_bounds("let x = 1;", 4), (4, 5));
        assert_eq!(word_bounds("hello_world", 3), (0, 11));
        assert_eq!(word_bounds("a + b", 2), (2, 3));
        assert_eq!(word_bounds("abc", 99), (0, 3));
    }

    #[test]
    fn position_at_maps_window_x_into_unified_rows() {
        let document = diff_view::parse(
            "diff --git a/x.txt b/x.txt\n--- a/x.txt\n+++ b/x.txt\n@@ -1 +1 @@\n-abcdef\n+abcXef\n",
        );
        let bounds = gpui::Bounds {
            origin: gpui::point(px(100.), px(50.)),
            size: gpui::size(px(600.), px(18.)),
        };
        let row = DiffRow::Line(0, 0, 1); // the added line
        let position = gpui::point(px(100. + UNIFIED_TEXT_LEFT + 25.), px(59.));
        let caret = position_at(&document, &row, bounds, position, 10.0).expect("a caret");
        assert_eq!((caret.file, caret.hunk, caret.line), (0, 0, 1));
        assert_eq!(caret.offset, 3);
    }
}
