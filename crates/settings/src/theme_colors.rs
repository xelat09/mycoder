//! Appearance › Theme "Change individual colors": override the selected theme's colors token by token (in settings.json,
//! `theme_overrides.<theme name>`). No new theme files are created; colors that aren't overridden keep the theme's values.
//! "Save as My Theme" exports the theme with its overrides to a single JSON file in themes/ and switches to it.

use crate::{
    forget_theme_overrides, save_failure_message, set_theme_override, user_themes_dir,
    SettingsView, SettingsViewEvent,
};
use editor_view::{ComposerEvent, EditorView};
use gpui::{
    canvas, div, linear_color_stop, linear_gradient, prelude::*, px, svg, Bounds, Context,
    DispatchPhase, Div, Entity, FocusHandle, Focusable, Hsla, KeyDownEvent, MouseButton,
    MouseMoveEvent, MouseUpEvent, Pixels, Point, Role, SharedString, Window,
};
use settings_core::Settings;
use std::cell::Cell;
use std::rc::Rc;
use theme_core::{ThemeSource, ThemeToken};

/// Size of the saturation/brightness square.
const SQUARE_WIDTH: f32 = 220.;
const SQUARE_HEIGHT: f32 = 132.;
/// Height of the hue bar (width matches the square).
const HUE_HEIGHT: f32 = 12.;
/// Width of the picker's right column (preview and hex input).
const SIDE_WIDTH: f32 = 112.;
/// Digits allowed in the hex input (`#rrggbb` / `#rrggbbaa`).
const HEX_DIGITS: [usize; 2] = [6, 8];

/// Groups listed in Appearance settings (in this order; within a group, [`ThemeToken::ALL`] order).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TokenGroup {
    Chat,
    Surface,
    Text,
    Status,
    Syntax,
}

const GROUPS: [TokenGroup; 5] = [
    TokenGroup::Chat,
    TokenGroup::Surface,
    TokenGroup::Text,
    TokenGroup::Status,
    TokenGroup::Syntax,
];

fn token_group(token: ThemeToken) -> TokenGroup {
    match token {
        ThemeToken::ChatUserBg | ThemeToken::ChatStepBg | ThemeToken::ChatAgentBg => {
            TokenGroup::Chat
        }
        ThemeToken::Bg0
        | ThemeToken::Bg1
        | ThemeToken::Bg2
        | ThemeToken::Bg3
        | ThemeToken::Border => TokenGroup::Surface,
        ThemeToken::Fg0 | ThemeToken::Fg1 | ThemeToken::Fg2 => TokenGroup::Text,
        ThemeToken::Ok | ThemeToken::Warn | ThemeToken::Err => TokenGroup::Status,
        ThemeToken::SyntaxKeyword
        | ThemeToken::SyntaxFunction
        | ThemeToken::SyntaxType
        | ThemeToken::SyntaxString
        | ThemeToken::SyntaxNumber
        | ThemeToken::SyntaxComment
        | ThemeToken::SyntaxMacro
        | ThemeToken::SyntaxPunctuation => TokenGroup::Syntax,
    }
}

/// Group heading (i18n).
fn group_label(group: TokenGroup) -> String {
    match group {
        TokenGroup::Chat => i18n::t!("settings.theme_group_chat"),
        TokenGroup::Surface => i18n::t!("settings.theme_group_surface"),
        TokenGroup::Text => i18n::t!("settings.theme_group_text"),
        TokenGroup::Status => i18n::t!("settings.theme_group_status"),
        TokenGroup::Syntax => i18n::t!("settings.theme_group_syntax"),
    }
}

/// Token display name (i18n).
fn token_label(token: ThemeToken) -> String {
    match token {
        ThemeToken::Bg0 => i18n::t!("settings.theme_token_bg0"),
        ThemeToken::Bg1 => i18n::t!("settings.theme_token_bg1"),
        ThemeToken::Bg2 => i18n::t!("settings.theme_token_bg2"),
        ThemeToken::Bg3 => i18n::t!("settings.theme_token_bg3"),
        ThemeToken::Border => i18n::t!("settings.theme_token_border"),
        ThemeToken::Fg0 => i18n::t!("settings.theme_token_fg0"),
        ThemeToken::Fg1 => i18n::t!("settings.theme_token_fg1"),
        ThemeToken::Fg2 => i18n::t!("settings.theme_token_fg2"),
        ThemeToken::Ok => i18n::t!("settings.theme_token_ok"),
        ThemeToken::Warn => i18n::t!("settings.theme_token_warn"),
        ThemeToken::Err => i18n::t!("settings.theme_token_err"),
        ThemeToken::SyntaxKeyword => i18n::t!("settings.theme_token_syntax_keyword"),
        ThemeToken::SyntaxFunction => i18n::t!("settings.theme_token_syntax_function"),
        ThemeToken::SyntaxType => i18n::t!("settings.theme_token_syntax_type"),
        ThemeToken::SyntaxString => i18n::t!("settings.theme_token_syntax_string"),
        ThemeToken::SyntaxNumber => i18n::t!("settings.theme_token_syntax_number"),
        ThemeToken::SyntaxComment => i18n::t!("settings.theme_token_syntax_comment"),
        ThemeToken::SyntaxMacro => i18n::t!("settings.theme_token_syntax_macro"),
        ThemeToken::SyntaxPunctuation => i18n::t!("settings.theme_token_syntax_punctuation"),
        ThemeToken::ChatStepBg => i18n::t!("settings.theme_token_chat_step_bg"),
        ThemeToken::ChatAgentBg => i18n::t!("settings.theme_token_chat_agent_bg"),
        ThemeToken::ChatUserBg => i18n::t!("settings.theme_token_chat_user_bg"),
    }
}

/// State for one token being edited (view memory; not persisted).
pub(crate) struct ColorEditor {
    token: ThemeToken,
    /// Hue, saturation, value (HSV, all 0–1). To keep a hue even for gray, read from the color only when set externally.
    hue: f32,
    saturation: f32,
    value: f32,
    /// Alpha. The picker doesn't change it, and re-saving the theme's `#rrggbbaa` doesn't drop it.
    alpha: f32,
    /// Digits currently typed in the hex field (without `#`). While empty, show the current color dimmed.
    typed: String,
    /// Color shown when this token alone is reset to the theme default. Displayed in the left half of the preview; click to reset.
    default: Hsla,
    focus: FocusHandle,
    square_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    hue_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    dragging: Option<DragTarget>,
}

/// Name input for "Save as My Theme" (view memory; not persisted).
pub(crate) struct ThemeSaveForm {
    name: Entity<EditorView>,
    /// Reason the name is unusable (empty or duplicates another theme). On success, close the input entirely.
    error: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DragTarget {
    Square,
    Hue,
}

impl ColorEditor {
    fn new(token: ThemeToken, color: Hsla, default: Hsla, focus: FocusHandle) -> Self {
        let mut editor = ColorEditor {
            token,
            hue: 0.,
            saturation: 0.,
            value: 0.,
            alpha: 1.,
            typed: String::new(),
            default,
            focus,
            square_bounds: Rc::new(Cell::new(None)),
            hue_bounds: Rc::new(Cell::new(None)),
            dragging: None,
        };
        editor.show_color(color);
        editor
    }

    fn color(&self) -> Hsla {
        color_from_hsv(self.hue, self.saturation, self.value).alpha(self.alpha)
    }

    /// Set the picker to `color` and discard any half-typed hex (when the color is set externally by hex commit or reset).
    fn show_color(&mut self, color: Hsla) {
        let (hue, saturation, value) = hsv_from_color(color);
        self.hue = hue;
        self.saturation = saturation;
        self.value = value;
        self.alpha = color.a;
        self.typed.clear();
    }

    /// Determine the color from a position on the square or hue bar (clamp outside the edges).
    fn pick_at(&mut self, target: DragTarget, position: Point<Pixels>) {
        let bounds = match target {
            DragTarget::Square => self.square_bounds.get(),
            DragTarget::Hue => self.hue_bounds.get(),
        };
        let Some(bounds) = bounds else {
            return;
        };
        let horizontal = ((position.x - bounds.origin.x) / bounds.size.width).clamp(0., 1.);
        let vertical = ((position.y - bounds.origin.y) / bounds.size.height).clamp(0., 1.);
        match target {
            DragTarget::Square => {
                self.saturation = horizontal;
                self.value = 1. - vertical;
            }
            DragTarget::Hue => self.hue = horizontal,
        }
        self.typed.clear();
    }

    /// Append a typed digit (hex only, up to 8 digits; skip `#`).
    fn type_digits(&mut self, text: &str) {
        for character in text.chars().filter(char::is_ascii_hexdigit) {
            if self.typed.len() >= HEX_DIGITS[1] {
                break;
            }
            self.typed.push(character.to_ascii_lowercase());
        }
    }

    /// The color if the typed digits form `#rrggbb` or `#rrggbbaa`.
    fn typed_color(&self) -> Option<Hsla> {
        if HEX_DIGITS.contains(&self.typed.len()) {
            theme_core::parse_hex(&self.typed)
        } else {
            None
        }
    }
}

/// Convert gpui Hsla (HSL) to HSV (hue, saturation, value).
fn hsv_from_color(color: Hsla) -> (f32, f32, f32) {
    let value = color.l + color.s * color.l.min(1. - color.l);
    let saturation = if value <= 0. {
        0.
    } else {
        2. * (1. - color.l / value)
    };
    (color.h, saturation.clamp(0., 1.), value.clamp(0., 1.))
}

/// Convert HSV (hue, saturation, value) to opaque Hsla.
fn color_from_hsv(hue: f32, saturation: f32, value: f32) -> Hsla {
    let lightness = value * (1. - saturation / 2.);
    let hsl_saturation = if lightness <= 0. || lightness >= 1. {
        0.
    } else {
        (value - lightness) / lightness.min(1. - lightness)
    };
    gpui::hsla(
        hue,
        hsl_saturation.clamp(0., 1.),
        lightness.clamp(0., 1.),
        1.,
    )
}

mod save;

mod picker;

mod appearance;

#[cfg(test)]
mod tests;
