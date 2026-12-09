//! Terminal appearance settings (O25) — font size, font, scrollback, and cursor shape.
//!
//! terminal_view does not know the settings crate (dependency direction). workspace builds
//! [`TerminalAppearance`] from settings.json, puts it in a global, and replaces it on change. Open terminals
//! watch the global and redraw in place (scrollback and cursor are re-applied to term).
//! Without a global, defaults apply (the same look as before settings existed).

use alacritty_terminal::vte::ansi::{CursorShape, CursorStyle};
use gpui::{App, Global, SharedString};

/// Default font size (pt). Slightly smaller than the editor.
pub const DEFAULT_FONT_SIZE: f32 = 12.5;
/// Default font (bundled code font, monospace). workspace passes the code-font setting here, so
/// this only takes effect when there is no setting.
pub const DEFAULT_FONT_FAMILY: &str = ui::fonts::DEFAULT_CODE_FONT;
/// Default number of scrollable lines.
pub const DEFAULT_SCROLLBACK: usize = 10_000;
/// Font size range (the ± buttons in settings and rounding of hand-written values).
pub const MIN_FONT_SIZE: f32 = 8.0;
pub const MAX_FONT_SIZE: f32 = 32.0;
/// scrollback limit (each line holds cells, so too large a value eats memory).
pub const MAX_SCROLLBACK: usize = 100_000;
/// Line height ÷ font size (same ratio as the default 12.5pt → 17px).
const LINE_HEIGHT_RATIO: f32 = 17.0 / DEFAULT_FONT_SIZE;

/// Default cursor shape. An application (vim or shell config) specifying DECSCUSR wins.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TerminalCursor {
    #[default]
    Block,
    Bar,
    Underline,
}

impl TerminalCursor {
    /// From a setting value (`block` / `bar` / `underline`). Unknown values fall back to the default.
    pub fn from_setting(value: &str) -> Self {
        match value {
            "bar" => Self::Bar,
            "underline" => Self::Underline,
            _ => Self::Block,
        }
    }

    fn shape(self) -> CursorShape {
        match self {
            Self::Block => CursorShape::Block,
            Self::Bar => CursorShape::Beam,
            Self::Underline => CursorShape::Underline,
        }
    }
}

/// Imported color scheme (O25; workspace reads Ghostty / Windows Terminal / iTerm2 scheme files).
/// Colors that are `None` stay at their defaults (ANSI uses the VSCode-style 16 colors; text and background come from the app theme). The cursor color is
/// not imported (the caret uses the project identity color, UI-SPEC).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TerminalColors {
    /// ANSI 0–15 (8 normal + 8 bright).
    pub palette: [Option<(u8, u8, u8)>; 16],
    pub foreground: Option<(u8, u8, u8)>,
    pub background: Option<(u8, u8, u8)>,
}

/// Terminal appearance (global built by workspace from settings).
#[derive(Clone, Debug, PartialEq)]
pub struct TerminalAppearance {
    pub font_size: f32,
    pub font_family: SharedString,
    pub scrollback: usize,
    pub cursor: TerminalCursor,
    /// Imported color scheme (default if absent).
    pub colors: TerminalColors,
}

impl Global for TerminalAppearance {}

impl Default for TerminalAppearance {
    fn default() -> Self {
        Self {
            font_size: DEFAULT_FONT_SIZE,
            font_family: SharedString::new_static(DEFAULT_FONT_FAMILY),
            scrollback: DEFAULT_SCROLLBACK,
            cursor: TerminalCursor::default(),
            colors: TerminalColors::default(),
        }
    }
}

impl TerminalAppearance {
    /// Build from setting values. Out-of-range values are clamped to the ends; an empty font becomes the default (hand-written values cannot break things).
    pub fn new(font_size: f32, font_family: &str, scrollback: usize, cursor: &str) -> Self {
        let font_size = if font_size.is_finite() {
            font_size.clamp(MIN_FONT_SIZE, MAX_FONT_SIZE)
        } else {
            DEFAULT_FONT_SIZE
        };
        let font_family = match font_family.trim() {
            "" => SharedString::new_static(DEFAULT_FONT_FAMILY),
            family => SharedString::from(family.to_string()),
        };
        Self {
            font_size,
            font_family,
            scrollback: scrollback.min(MAX_SCROLLBACK),
            cursor: TerminalCursor::from_setting(cursor),
            colors: TerminalColors::default(),
        }
    }

    /// Apply an imported color scheme.
    pub fn with_colors(mut self, colors: TerminalColors) -> Self {
        self.colors = colors;
        self
    }

    /// Line height (px, rounded to an integer so line boundaries do not blur).
    pub fn line_height(&self) -> f32 {
        (self.font_size * LINE_HEIGHT_RATIO).round()
    }

    /// Current appearance (defaults if there is no global).
    pub fn current(cx: &App) -> Self {
        cx.try_global::<Self>().cloned().unwrap_or_default()
    }

    /// Form for putting into term (scrollback and cursor defaults).
    pub(crate) fn cursor_style(&self) -> CursorStyle {
        CursorStyle {
            shape: self.cursor.shape(),
            blinking: false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_default_looks_like_before() {
        let appearance = TerminalAppearance::default();
        assert_eq!(appearance.font_size, 12.5);
        assert_eq!(
            appearance.line_height(),
            17.0,
            "line height before settings exist"
        );
        assert_eq!(appearance.font_family.as_ref(), "Guguru Sans Code");
        assert_eq!(appearance.scrollback, 10_000);
        assert_eq!(appearance.cursor, TerminalCursor::Block);
    }

    #[test]
    fn written_values_are_kept_in_range() {
        let appearance = TerminalAppearance::new(200.0, "  ", 5_000_000, "bar");
        assert_eq!(appearance.font_size, MAX_FONT_SIZE);
        assert_eq!(
            appearance.font_family.as_ref(),
            DEFAULT_FONT_FAMILY,
            "empty means default"
        );
        assert_eq!(appearance.scrollback, MAX_SCROLLBACK);
        assert_eq!(appearance.cursor, TerminalCursor::Bar);
        assert_eq!(
            TerminalAppearance::new(1.0, "Menlo", 0, "?").font_size,
            MIN_FONT_SIZE
        );
        assert_eq!(
            TerminalAppearance::new(f32::NAN, "Menlo", 0, "underline").font_size,
            DEFAULT_FONT_SIZE
        );
        assert_eq!(TerminalAppearance::new(16.0, "", 0, "").line_height(), 22.0);
    }
}
