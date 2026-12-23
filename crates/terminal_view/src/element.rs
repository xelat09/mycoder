//! A custom Element that paints the terminal grid.
//!
//! Paint order (later ones on top): surface → non-default backgrounds → search matches → selection → cursor → characters → decorations
//! (underlines, strikethroughs, link underlines). **Selection comes after backgrounds**: painting it first made it invisible
//! over colored backgrounds (`ls --color`, TUI bands) (confirmed on a real screen 2026-09-26).
//!
//! Underlines cover all SGR 4 variants (single, double 4:2, curly 4:3, dotted 4:4, dashed 4:5) plus underline color (SGR 58).
//! GPUI's `UnderlineStyle` only supports single and wavy, so double, dotted and dashed are drawn as thin rectangles.
//! Dotted and dashed lines use a period aligned to the row origin (drawing per cell would still look connected to neighbors).

use alacritty_terminal::index::Point as AlacPoint;
use alacritty_terminal::selection::SelectionRange;
use alacritty_terminal::term::cell::Flags;
use alacritty_terminal::term::search::Match;
use alacritty_terminal::vte::ansi::CursorShape;
use gpui::{
    fill, point, px, size, App, Bounds, CursorStyle, DispatchPhase, Element, ElementId,
    ElementInputHandler, Entity, GlobalElementId, Hitbox, HitboxBehavior, Hsla, InspectorElementId,
    LayoutId, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, SharedString,
    StrikethroughStyle, Style, TextRun, UnderlineStyle, Window,
};
use theme_core::{editor_selection, Theme};

use crate::{
    ansi_to_hsla, background_hsla, is_default_background, term_probe, GridFrame, RenderCell,
    TerminalColors, TerminalLink, TerminalView,
};

/// Opacity of dim (DIM) characters.
const DIM_OPACITY: f32 = 0.66;

pub(crate) struct TerminalElement {
    pub(crate) terminal: Entity<TerminalView>,
}

pub(crate) struct TerminalPrepaint {
    cells: Vec<RenderCell>,
    cursor: Option<AlacPoint>,
    cursor_shape: CursorShape,
    /// Mouse selection range (grid coordinates).
    selection: Option<SelectionRange>,
    /// Scrollback display offset. Grid coordinates → display row is `line + display_offset`.
    display_offset: usize,
    frame: GridFrame,
    /// Distance from the top of a row to the underline / strikethrough (determined from font metrics).
    underline_offset: Pixels,
    strikethrough_offset: Pixels,
    focused: bool,
    theme: Theme,
    /// Imported color scheme (O25; defaults if absent).
    colors: TerminalColors,
    links: Vec<TerminalLink>,
    hovered_link: Option<usize>,
    /// Search matches (visible range) and the currently viewed match.
    search_matches: Vec<Match>,
    current_match: Option<Match>,
    columns: usize,
    /// Font size (appearance settings, O25). Used for shaping each cell.
    font_size: Pixels,
    hitbox: Hitbox,
    /// Surface opacity (the floating terminal's transparency setting; 1.0 = opaque).
    background_alpha: f32,
}

/// Underline kind (SGR 4 subparameters and 21).
#[derive(Clone, Copy, PartialEq, Eq)]
enum UnderlineKind {
    Single,
    Double,
    Curly,
    Dotted,
    Dashed,
}

fn underline_kind(flags: Flags) -> Option<UnderlineKind> {
    if flags.contains(Flags::DOUBLE_UNDERLINE) {
        Some(UnderlineKind::Double)
    } else if flags.contains(Flags::UNDERCURL) {
        Some(UnderlineKind::Curly)
    } else if flags.contains(Flags::DOTTED_UNDERLINE) {
        Some(UnderlineKind::Dotted)
    } else if flags.contains(Flags::DASHED_UNDERLINE) {
        Some(UnderlineKind::Dashed)
    } else if flags.contains(Flags::UNDERLINE) {
        Some(UnderlineKind::Single)
    } else {
        None
    }
}

/// Dotted / dashed: from the row origin, every `period`, draw `on` length across this cell's width.
fn paint_patterned_line(
    window: &mut Window,
    row_origin_x: Pixels,
    x: Pixels,
    y: Pixels,
    width: Pixels,
    on: f32,
    period: f32,
    color: Hsla,
) {
    let start = f32::from(x - row_origin_x);
    let end = start + f32::from(width);
    let mut step = (start / period).floor();
    while step * period < end {
        let segment_start = (step * period).max(start);
        let segment_end = (step * period + on).min(end);
        if segment_end > segment_start {
            window.paint_quad(fill(
                Bounds::new(
                    point(row_origin_x + px(segment_start), y),
                    size(px(segment_end - segment_start), px(1.)),
                ),
                color,
            ));
        }
        step += 1.0;
    }
}

/// An underline for one cell.
fn paint_underline_kind(
    window: &mut Window,
    kind: UnderlineKind,
    row_origin_x: Pixels,
    origin: gpui::Point<Pixels>,
    width: Pixels,
    color: Hsla,
) {
    let solid = UnderlineStyle {
        thickness: px(1.),
        color: Some(color),
        wavy: false,
    };
    match kind {
        UnderlineKind::Single => window.paint_underline(origin, width, &solid),
        UnderlineKind::Double => {
            window.paint_underline(point(origin.x, origin.y - px(1.)), width, &solid);
            window.paint_underline(point(origin.x, origin.y + px(1.)), width, &solid);
        }
        UnderlineKind::Curly => window.paint_underline(
            point(origin.x, origin.y - px(1.)),
            width,
            &UnderlineStyle {
                wavy: true,
                ..solid
            },
        ),
        UnderlineKind::Dotted => paint_patterned_line(
            window,
            row_origin_x,
            origin.x,
            origin.y,
            width,
            1.,
            2.,
            color,
        ),
        UnderlineKind::Dashed => paint_patterned_line(
            window,
            row_origin_x,
            origin.x,
            origin.y,
            width,
            3.,
            5.,
            color,
        ),
    }
}

impl Element for TerminalElement {
    type RequestLayoutState = ();
    type PrepaintState = TerminalPrepaint;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let mut style = Style::default();
        style.size.width = gpui::relative(1.0).into();
        style.size.height = gpui::relative(1.0).into();
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        // Font size and line height come from appearance settings (O25) plus this terminal's zoom
        // (⌘+ / ⌘−). Measure monospace cell width by shaping 'M'.
        let appearance = self.terminal.read(cx).effective_appearance();
        let font_size = px(appearance.font_size);
        let font = window.text_style().font();
        let sample = window.text_system().shape_line(
            SharedString::from("M"),
            font_size,
            &[TextRun {
                len: 1,
                font: font.clone(),
                color: gpui::black(),
                background_color: None,
                underline: None,
                strikethrough: None,
            }],
            None,
        );
        let cell_width = if sample.width > px(0.) {
            sample.width
        } else {
            font_size * 0.6
        };
        let line_height = px(appearance.line_height());
        // Place underlines slightly below the baseline (around where GPUI draws them), low enough for a double underline to fit.
        // Strikethrough sits at the middle of the x-height.
        let font_id = window.text_system().resolve_font(&font);
        let ascent = window.text_system().ascent(font_id, font_size);
        let descent = px(f32::from(window.text_system().descent(font_id, font_size)).abs());
        let x_height = window.text_system().x_height(font_id, font_size);
        let baseline = (line_height - ascent - descent) / 2. + ascent;
        let underline_offset = (baseline + descent * 0.5).min(line_height - px(3.));
        let strikethrough_offset = baseline - x_height / 2.;

        // Compute the grid size and resize the terminal.
        let columns = (f32::from(bounds.size.width) / f32::from(cell_width))
            .floor()
            .max(2.0) as usize;
        let lines = (f32::from(bounds.size.height) / f32::from(line_height))
            .floor()
            .max(1.0) as usize;
        term_probe(
            "layout",
            format_args!(
                "bounds {}x{} / cell {}x{} → {columns} cols {lines} rows",
                f32::from(bounds.size.width),
                f32::from(bounds.size.height),
                f32::from(cell_width),
                f32::from(line_height),
            ),
        );
        let focused = self.terminal.read(cx).focus_handle.is_focused(window);
        let background_alpha = self.terminal.read(cx).background_alpha;
        let hitbox = window.insert_hitbox(bounds, HitboxBehavior::Normal);
        self.terminal.update(cx, |terminal, _cx| {
            terminal.resize(columns, lines, cell_width, line_height);
            let frame = GridFrame {
                origin: bounds.origin,
                cell_width,
                line_height,
            };
            terminal.grid_frame = Some(frame);
            let content = &terminal.content;
            TerminalPrepaint {
                cells: content.cells.clone(),
                cursor: content.cursor,
                cursor_shape: content.cursor_shape,
                selection: content.selection,
                display_offset: content.display_offset,
                frame,
                underline_offset,
                strikethrough_offset,
                focused,
                theme: terminal.theme.clone(),
                colors: appearance.colors.clone(),
                links: content.links.clone(),
                hovered_link: terminal.hovered_link,
                search_matches: content.search_matches.clone(),
                current_match: content.current_match.clone(),
                columns,
                font_size,
                hitbox,
                background_alpha,
            }
        })
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let theme = &prepaint.theme;
        let frame = prepaint.frame;
        let origin = frame.origin;
        let cell_width = frame.cell_width;
        let line_height = frame.line_height;
        let display_offset = prepaint.display_offset;
        // Grid row (can be negative while browsing scrollback) → display y coordinate.
        let row_y = |line: i32| origin.y + line_height * ((line + display_offset as i32) as f32);
        let cell_origin = |cell: AlacPoint| {
            point(
                origin.x + cell_width * (cell.column.0 as f32),
                row_y(cell.line.0),
            )
        };
        let cell_span = |cell: &RenderCell| {
            if cell.flags.contains(Flags::WIDE_CHAR) {
                cell_width * 2.
            } else {
                cell_width
            }
        };
        let font = window.text_style().font();

        // Background for the whole surface (semi-transparent in the floating terminal, O25).
        let colors = &prepaint.colors;
        let surface = background_hsla(theme, colors).opacity(prepaint.background_alpha);
        window.paint_quad(fill(bounds, surface));

        // (1) Rectangles for cells with non-default backgrounds.
        for cell in &prepaint.cells {
            // Inverse (`\e[7m`) paints the foreground color as the background.
            let background = if cell.flags.contains(Flags::INVERSE) {
                cell.fg
            } else {
                cell.bg
            };
            if !is_default_background(background) {
                window.paint_quad(fill(
                    Bounds::new(cell_origin(cell.point), size(cell_width, line_height)),
                    ansi_to_hsla(background, theme, colors),
                ));
            }
        }

        // (2) Search matches (faint warn fill, same as the editor's ⌘F). Overlay the selection color on the current match.
        let lines_visible = (f32::from(bounds.size.height) / f32::from(line_height)).ceil() as i32;
        let paint_match = |found: &Match, color: Hsla, window: &mut Window| {
            let (start, end) = (*found.start(), *found.end());
            for line in start.line.0..=end.line.0 {
                let row = line + display_offset as i32;
                if row < 0 || row >= lines_visible {
                    continue;
                }
                let first = if line == start.line.0 {
                    start.column.0
                } else {
                    0
                };
                let last = if line == end.line.0 {
                    end.column.0
                } else {
                    prepaint.columns.saturating_sub(1)
                };
                if last < first {
                    continue;
                }
                window.paint_quad(fill(
                    Bounds::new(
                        point(origin.x + cell_width * (first as f32), row_y(line)),
                        size(cell_width * ((last - first + 1) as f32), line_height),
                    ),
                    color,
                ));
            }
        };
        for found in &prepaint.search_matches {
            paint_match(found, theme.warn.alpha(0.16), window);
        }
        if let Some(found) = &prepaint.current_match {
            paint_match(found, editor_selection(), window);
        }

        // (3) Selection (same color as the editor's selection). Painted after backgrounds so it is visible over colored ones.
        if let Some(range) = prepaint.selection {
            for cell in &prepaint.cells {
                if range.contains(cell.point) {
                    window.paint_quad(fill(
                        Bounds::new(cell_origin(cell.point), size(cell_width, line_height)),
                        editor_selection(),
                    ));
                }
            }
        }

        // (4) Cursor. Shape as requested by the app (block / underline / beam). When unfocused,
        // draw the block as an outline and thin the line shapes. Do not draw Hidden (hidden by the app).
        // While browsing scrollback the current row can fall below the surface; only draw when inside it.
        let mut filled_cursor = None;
        if let Some(cursor) = prepaint.cursor {
            let position = cell_origin(cursor);
            let inside = position.y >= bounds.origin.y
                && position.y + line_height <= bounds.origin.y + bounds.size.height;
            let width = prepaint
                .cells
                .iter()
                .find(|cell| cell.point == cursor)
                .map_or(cell_width, cell_span);
            let color = if prepaint.focused {
                theme.fg1
            } else {
                theme.fg2
            };
            if inside {
                match prepaint.cursor_shape {
                    CursorShape::Hidden => {}
                    CursorShape::Block if prepaint.focused => {
                        window.paint_quad(fill(
                            Bounds::new(position, size(width, line_height)),
                            theme.fg1,
                        ));
                        filled_cursor = Some(cursor);
                    }
                    CursorShape::Block | CursorShape::HollowBlock => {
                        window.paint_quad(gpui::outline(
                            Bounds::new(position, size(width, line_height)),
                            color,
                            gpui::BorderStyle::default(),
                        ));
                    }
                    CursorShape::Underline => window.paint_quad(fill(
                        Bounds::new(
                            point(position.x, position.y + line_height - px(2.)),
                            size(width, px(2.)),
                        ),
                        color,
                    )),
                    CursorShape::Beam => window.paint_quad(fill(
                        Bounds::new(position, size(px(2.), line_height)),
                        color,
                    )),
                }
            }
        }

        // (5) Cell characters (one shape per cell; v1 has no batching) and decorations (underline / strikethrough).
        for cell in &prepaint.cells {
            if cell.flags.contains(Flags::WIDE_CHAR_SPACER) || cell.flags.contains(Flags::HIDDEN) {
                continue;
            }
            // Inverse (`\e[7m`) swaps foreground and background (a default background becomes the surface color).
            let foreground = if cell.flags.contains(Flags::INVERSE) {
                cell.bg
            } else {
                cell.fg
            };
            let mut color = ansi_to_hsla(foreground, theme, colors);
            if cell.flags.contains(Flags::DIM) {
                color = color.opacity(DIM_OPACITY);
            }
            // Draw characters under a filled cursor in the surface color for legibility.
            if filled_cursor == Some(cell.point) {
                color = surface;
            }
            let position = cell_origin(cell.point);
            if cell.character != ' ' {
                let mut cell_font = font.clone();
                if cell.flags.contains(Flags::BOLD) {
                    cell_font.weight = gpui::FontWeight::BOLD;
                }
                if cell.flags.contains(Flags::ITALIC) {
                    cell_font.style = gpui::FontStyle::Italic;
                }
                let run = TextRun {
                    len: cell.character.len_utf8(),
                    font: cell_font,
                    color,
                    background_color: None,
                    underline: None,
                    strikethrough: None,
                };
                let shaped = window.text_system().shape_line(
                    SharedString::from(cell.character.to_string()),
                    prepaint.font_size,
                    &[run],
                    Some(cell_width),
                );
                if let Err(error) = shaped.paint(
                    position,
                    line_height,
                    gpui::TextAlign::Left,
                    None,
                    window,
                    cx,
                ) {
                    eprintln!("Failed to paint terminal character: {error}");
                }
            }
            let width = cell_span(cell);
            if let Some(kind) = underline_kind(cell.flags) {
                let underline_color = cell
                    .underline_color
                    .map(|underline| ansi_to_hsla(underline, theme, colors))
                    .map(|underline| {
                        if cell.flags.contains(Flags::DIM) {
                            underline.opacity(DIM_OPACITY)
                        } else {
                            underline
                        }
                    })
                    .unwrap_or(color);
                paint_underline_kind(
                    window,
                    kind,
                    origin.x,
                    point(position.x, position.y + prepaint.underline_offset),
                    width,
                    underline_color,
                );
            }
            if cell.flags.contains(Flags::STRIKEOUT) {
                window.paint_strikethrough(
                    point(position.x, position.y + prepaint.strikethrough_offset),
                    width,
                    &StrikethroughStyle {
                        thickness: px(1.),
                        color: Some(color),
                    },
                );
            }
        }

        // (6) Underlines for links (OSC 8, URL, `path:line`). Darken while hovered and show a pointing hand.
        for (index, link) in prepaint.links.iter().enumerate() {
            let hovered = prepaint.hovered_link == Some(index);
            let start = point(
                origin.x + cell_width * (link.columns.start as f32),
                row_y(link.line) + prepaint.underline_offset,
            );
            window.paint_underline(
                start,
                cell_width * (link.columns.len() as f32),
                &UnderlineStyle {
                    thickness: px(1.),
                    color: Some(if hovered { theme.fg0 } else { theme.fg2 }),
                    wavy: false,
                },
            );
        }
        let cursor_style = if prepaint.hovered_link.is_some() {
            CursorStyle::PointingHand
        } else {
            CursorStyle::IBeam
        };
        window.set_cursor_style(cursor_style, &prepaint.hitbox);

        // (7) Mouse (selection and links). TerminalView owns the hit-testing and state; this only passes this frame's coordinates.
        {
            let terminal = self.terminal.clone();
            window.on_mouse_event(move |event: &MouseDownEvent, phase, window, cx| {
                if phase != DispatchPhase::Bubble || !bounds.contains(&event.position) {
                    return;
                }
                terminal.update(cx, |terminal, cx| {
                    terminal.on_grid_mouse_down(event, frame, window, cx)
                });
            });
        }
        {
            let terminal = self.terminal.clone();
            window.on_mouse_event(move |event: &MouseMoveEvent, phase, _window, cx| {
                if phase != DispatchPhase::Bubble {
                    return;
                }
                let inside = bounds.contains(&event.position);
                terminal.update(cx, |terminal, cx| {
                    terminal.on_grid_mouse_move(event, frame, inside, cx)
                });
            });
        }
        {
            let terminal = self.terminal.clone();
            window.on_mouse_event(move |event: &MouseUpEvent, phase, _window, cx| {
                if phase != DispatchPhase::Bubble {
                    return;
                }
                terminal.update(cx, |terminal, cx| {
                    terminal.on_grid_mouse_up(event, frame, cx)
                });
            });
        }

        // (8) IME input handler (M13): allow committed strings (e.g. Japanese) to flow to the PTY.
        window.handle_input(
            &self.terminal.read(cx).focus_handle,
            ElementInputHandler::new(bounds, self.terminal.clone()),
            cx,
        );
    }
}
