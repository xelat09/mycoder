//! Font settings (O27) — UI text and code text (editor, diff, paths, terminal defaults).
//!
//! Callers should not hardcode names; use [`ui_font`] / [`code_font`]. workspace builds
//! [`FontFamilies`] from settings.json (`ui_font_family` / `code_font_family`), puts it in a
//! global, and replaces it when it changes. Without a global, the bundled defaults are used
//! (IBM Plex Sans JP / Guguru Sans Code).
//! If a font is not installed, GPUI renders with a substitute from the OS (no breakage).

use gpui::{App, Global, SharedString};

/// Default UI font (bundled, SIL OFL).
pub const DEFAULT_UI_FONT: &str = "IBM Plex Sans JP";
/// Default code font (bundled, Google Sans Code + IBM Plex Sans JP monospace, SIL OFL).
pub const DEFAULT_CODE_FONT: &str = "Guguru Sans Code";

/// Font settings (a global built by workspace from the settings).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FontFamilies {
    pub ui: SharedString,
    pub code: SharedString,
}

impl Global for FontFamilies {}

impl Default for FontFamilies {
    fn default() -> Self {
        Self {
            ui: SharedString::new_static(DEFAULT_UI_FONT),
            code: SharedString::new_static(DEFAULT_CODE_FONT),
        }
    }
}

impl FontFamilies {
    /// Build from config values (whitespace-only or empty uses the default).
    pub fn new(ui: &str, code: &str) -> Self {
        let pick = |value: &str, fallback: &'static str| match value.trim() {
            "" => SharedString::new_static(fallback),
            family => SharedString::from(family.to_string()),
        };
        Self {
            ui: pick(ui, DEFAULT_UI_FONT),
            code: pick(code, DEFAULT_CODE_FONT),
        }
    }
}

/// One family from the global, or the bundled default.
fn family(
    cx: &App,
    pick: impl FnOnce(&FontFamilies) -> &SharedString,
    fallback: &'static str,
) -> SharedString {
    cx.try_global::<FontFamilies>()
        .map(|fonts| pick(fonts).clone())
        .unwrap_or_else(|| SharedString::new_static(fallback))
}

/// UI font.
pub fn ui_font(cx: &App) -> SharedString {
    family(cx, |fonts| &fonts.ui, DEFAULT_UI_FONT)
}

/// Code font (monospace).
pub fn code_font(cx: &App) -> SharedString {
    family(cx, |fonts| &fonts.code, DEFAULT_CODE_FONT)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_settings_keep_the_bundled_fonts() {
        assert_eq!(FontFamilies::new("", "  "), FontFamilies::default());
        let chosen = FontFamilies::new(" Inter ", "JetBrains Mono");
        assert_eq!(chosen.ui.as_ref(), "Inter");
        assert_eq!(chosen.code.as_ref(), "JetBrains Mono");
    }
}
