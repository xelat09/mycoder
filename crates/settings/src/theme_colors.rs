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
    MouseMoveEvent, MouseUpEvent, Pixels, Point, SharedString, Window,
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

impl SettingsView {
    /// "Change individual colors" placed under the theme chip. When open, shows the selected theme's colors grouped by category.
    pub(crate) fn theme_details(&self, settings: &Settings, cx: &mut Context<Self>) -> Div {
        let theme = self.theme.clone();
        let open = self.theme_details_open;
        let overridden: Vec<String> = settings
            .theme_override_pairs(theme.name.as_ref())
            .into_iter()
            .map(|(key, _)| key)
            .collect();
        let toggle = div()
            .id("theme-details-toggle")
            .flex()
            .items_center()
            .gap(px(4.))
            .text_size(px(11.5))
            .text_color(theme.fg1)
            .cursor_pointer()
            .hover(|style| style.text_color(theme.fg0))
            // ▸ and ▾ have different advance widths, so text shifts when toggling. Use fixed-width icons.
            .child(
                svg()
                    .path(if open {
                        "icons/chevron-down.svg"
                    } else {
                        "icons/chevron-right.svg"
                    })
                    .size(px(12.))
                    .flex_none()
                    .text_color(theme.fg2),
            )
            .child(SharedString::from(i18n::t!("settings.theme_details")))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|view, _, _window, cx| {
                    view.theme_details_open = !view.theme_details_open;
                    if !view.theme_details_open {
                        view.color_editor = None;
                        view.theme_save = None;
                    }
                    cx.notify();
                }),
            );
        let mut details = div().flex().flex_col().gap(px(8.)).child(toggle);
        if !open {
            return details;
        }
        for group in GROUPS {
            let mut rows = div().flex().flex_col().gap(px(2.)).child(
                div()
                    .text_size(px(10.5))
                    .text_color(theme.fg2)
                    .child(SharedString::from(group_label(group))),
            );
            for token in ThemeToken::ALL
                .into_iter()
                .filter(|token| token_group(*token) == group)
            {
                let is_overridden = overridden.iter().any(|key| key == token.key());
                rows = rows.child(self.token_row(token, is_overridden, cx));
                if let Some(editor) = self
                    .color_editor
                    .as_ref()
                    .filter(|editor| editor.token == token)
                {
                    rows = rows.child(self.render_color_editor(editor, cx));
                }
            }
            details = details.child(rows);
        }
        let reset_all = div()
            .id("theme-reset-all")
            .px(px(8.))
            .py(px(3.))
            .rounded(px(5.))
            .border_1()
            .border_color(theme.border)
            .text_size(px(11.))
            .when(overridden.is_empty(), |element| {
                element.text_color(theme.fg2)
            })
            .when(!overridden.is_empty(), |element| {
                element
                    .text_color(theme.fg1)
                    .cursor_pointer()
                    .hover(|style| style.bg(theme.bg3).text_color(theme.fg0))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|view, _, _window, cx| view.reset_all_colors(cx)),
                    )
            })
            .child(SharedString::from(i18n::t!("settings.theme_reset_all")));
        let saving = self.theme_save.is_some();
        let save_as = div()
            .id("theme-save-as")
            .px(px(8.))
            .py(px(3.))
            .rounded(px(5.))
            .border_1()
            .border_color(theme.border)
            .text_size(px(11.))
            .text_color(if saving { theme.fg0 } else { theme.fg1 })
            .when(saving, |element| element.bg(theme.bg3))
            .cursor_pointer()
            .hover(|style| style.bg(theme.bg3).text_color(theme.fg0))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|view, _, window, cx| view.toggle_theme_save(window, cx)),
            )
            .child(SharedString::from(i18n::t!("settings.theme_save_as")));
        details = details.child(div().flex().gap(px(6.)).child(save_as).child(reset_all));
        if let Some(form) = self.theme_save.as_ref() {
            details = details.child(self.render_theme_save(form, cx));
        }
        details
    }

    /// Chip for the current theme (display name, source). Built-ins use the id; for others the display name equals the theme name.
    fn current_theme_entry(&self) -> Option<(SharedString, ThemeSource)> {
        let name = self.theme_base.name.as_ref();
        self.themes
            .iter()
            .find(|(display, source)| {
                display.as_ref() == name
                    || matches!(source, ThemeSource::BuiltIn(id) if *id == name)
            })
            .cloned()
    }

    /// Open the "Save as My Theme" name input (press again to close). When using one of your own themes,
    /// start with that name (saving as-is rewrites that theme). Otherwise start with "<theme name> Custom".
    fn toggle_theme_save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.theme_save.take().is_some() {
            cx.notify();
            return;
        }
        let initial = match self.current_theme_entry() {
            Some((display, ThemeSource::User(_))) => display.to_string(),
            Some((display, ThemeSource::BuiltIn(_))) => {
                i18n::t!("settings.theme_save_default_name", "name" => display.as_ref())
            }
            None => i18n::t!(
                "settings.theme_save_default_name",
                "name" => self.theme_base.name.as_ref()
            ),
        };
        let theme = self.theme.clone();
        let accent = self.accent;
        let name = cx.new(|cx| {
            let mut input = EditorView::plain(theme, accent, true, cx);
            input.set_plain_text(&initial, cx);
            input
        });
        cx.subscribe(&name, |view, _input, event, cx| {
            if matches!(event, ComposerEvent::Submit) {
                view.save_theme_as(cx);
            }
        })
        .detach();
        window.focus(&name.read(cx).focus_handle(cx), cx);
        self.theme_save = Some(ThemeSaveForm { name, error: None });
        cx.notify();
    }

    /// Name input row: field + Save + Cancel (Enter saves, Esc closes). If the name is unusable, show the reason below.
    fn render_theme_save(&self, form: &ThemeSaveForm, cx: &mut Context<Self>) -> gpui::AnyElement {
        let theme = self.theme.clone();
        let accent = self.accent;
        let button = |id: &'static str, text: String, primary: bool| {
            div()
                .id(id)
                .px(px(10.))
                .py(px(3.))
                .rounded(px(5.))
                .border_1()
                .border_color(if primary { accent } else { theme.border })
                .when(primary, |element| element.bg(accent.alpha(0.16)))
                .text_size(px(11.))
                .text_color(if primary { accent } else { theme.fg1 })
                .cursor_pointer()
                .hover(|style| style.bg(theme.bg3))
                .child(SharedString::from(text))
        };
        let field = div()
            .w(px(240.))
            .h(px(30.))
            .px(px(8.))
            .py(px(4.))
            .rounded(px(6.))
            .border_1()
            .border_color(theme.border)
            .bg(theme.bg0)
            .overflow_hidden()
            .child(form.name.clone());
        div()
            .flex()
            .flex_col()
            .gap(px(4.))
            .capture_key_down(cx.listener(|view, event: &KeyDownEvent, _window, cx| {
                if event.keystroke.key == "escape" {
                    view.theme_save = None;
                    cx.stop_propagation();
                    cx.notify();
                }
            }))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .child(field)
                    .child(
                        button(
                            "theme-save-confirm",
                            i18n::t!("settings.theme_save_confirm"),
                            true,
                        )
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|view, _, _window, cx| view.save_theme_as(cx)),
                        ),
                    )
                    .child(
                        button(
                            "theme-save-cancel",
                            i18n::t!("settings.theme_save_cancel"),
                            false,
                        )
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|view, _, _window, cx| {
                                view.theme_save = None;
                                cx.notify();
                            }),
                        ),
                    ),
            )
            .when_some(form.error.clone(), |element, error| {
                element.child(
                    div()
                        .text_size(px(11.))
                        .text_color(theme.err)
                        .child(SharedString::from(error)),
                )
            })
            .into_any_element()
    }

    /// Write the current colors (theme with overrides) to themes/ as a user theme with the entered name and switch to it.
    /// Remove the overrides on the original theme (don't keep the same colors in two places; restore the original theme's colors). The name must not
    /// duplicate another theme. If it matches the current user theme's name, rewrite that file.
    fn save_theme_as(&mut self, cx: &mut Context<Self>) {
        let Some(form) = self.theme_save.as_ref() else {
            return;
        };
        let name = form.name.read(cx).plain_text().trim().to_string();
        if name.is_empty() {
            self.show_theme_save_error(i18n::t!("settings.theme_save_name_empty"), cx);
            return;
        }
        let Some(dir) = user_themes_dir(cx) else {
            return;
        };
        let mut theme = self.theme.clone();
        theme.name = name.clone().into();
        let result = match self.current_theme_entry() {
            Some((display, ThemeSource::User(path))) if display.as_ref() == name => {
                theme_core::write_user_theme(&path, &theme).map(|()| path)
            }
            _ if theme_core::theme_name_taken(&name, Some(&dir)) => {
                self.show_theme_save_error(i18n::t!("settings.theme_save_name_taken"), cx);
                return;
            }
            _ => theme_core::save_new_user_theme(&dir, &theme),
        };
        let path = match result {
            Ok(path) => path,
            Err(error) => {
                cx.emit(SettingsViewEvent::SaveFailed(save_failure_message(&error)));
                return;
            }
        };
        let previous = self.theme.name.to_string();
        let forgotten = forget_theme_overrides(cx, &previous);
        self.report_save(forgotten, cx);
        self.theme_save = None;
        self.color_editor = None;
        self.themes = theme_core::available_themes(Some(&dir));
        cx.emit(SettingsViewEvent::SelectTheme(ThemeSource::User(path)));
        cx.notify();
    }

    /// For development (isolated offscreen capture): on the Appearance page, open "Change individual colors" and the name input, then enter `name`.
    #[cfg(debug_assertions)]
    pub fn debug_open_theme_save(
        &mut self,
        name: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.select_page(crate::SettingsPage::Appearance, cx);
        self.theme_details_open = true;
        self.theme_save = None;
        self.toggle_theme_save(window, cx);
        if !name.is_empty() {
            if let Some(form) = self.theme_save.as_ref() {
                form.name
                    .update(cx, |input, cx| input.set_plain_text(name, cx));
            }
        }
        self.page_scroll.scroll_to_bottom();
    }

    /// For development (isolated offscreen capture): press "Save" in the name input.
    #[cfg(debug_assertions)]
    pub fn debug_submit_theme_save(&mut self, cx: &mut Context<Self>) {
        self.save_theme_as(cx);
    }

    fn show_theme_save_error(&mut self, error: String, cx: &mut Context<Self>) {
        if let Some(form) = self.theme_save.as_mut() {
            form.error = Some(error);
        }
        cx.notify();
    }

    /// One token row: swatch + name + hex + "Reset" (if overridden). Clicking toggles the picker.
    fn token_row(
        &self,
        token: ThemeToken,
        is_overridden: bool,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let theme = self.theme.clone();
        let swatch_color = token.effective(&theme);
        let editing = self
            .color_editor
            .as_ref()
            .is_some_and(|editor| editor.token == token);
        div()
            .id(("theme-token", token as usize))
            .flex()
            .items_center()
            .gap(px(8.))
            .px(px(6.))
            .py(px(3.))
            .rounded(px(5.))
            .cursor_pointer()
            .when(editing, |element| element.bg(theme.bg3))
            .hover(|style| style.bg(theme.bg3))
            .child(
                div()
                    .size(px(16.))
                    .flex_none()
                    .rounded(px(4.))
                    .border_1()
                    .border_color(theme.border)
                    .bg(swatch_color),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_size(px(12.))
                    .text_color(theme.fg0)
                    .child(SharedString::from(token_label(token))),
            )
            .child(
                div()
                    .w(px(70.))
                    .flex_none()
                    .text_size(px(11.))
                    .font_family(ui::code_font(cx))
                    .text_color(theme.fg2)
                    .child(SharedString::from(theme_core::hex_string(swatch_color))),
            )
            // Keep the Reset column empty on non-overridden rows too (so hex doesn't shift when it appears/disappears).
            .child(
                div()
                    .id(("theme-token-reset", token as usize))
                    .w(px(52.))
                    .flex_none()
                    .flex()
                    .justify_center()
                    .py(px(1.))
                    .rounded(px(4.))
                    .text_size(px(10.5))
                    .when(is_overridden, |element| {
                        element
                            .text_color(theme.fg1)
                            .hover(|style| style.bg(theme.bg2).text_color(theme.fg0))
                            .child(SharedString::from(i18n::t!("settings.theme_reset_one")))
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |view, _, _window, cx| {
                                    cx.stop_propagation();
                                    view.reset_color(token, cx);
                                }),
                            )
                    }),
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |view, _, window, cx| view.toggle_color_editor(token, window, cx)),
            )
            .into_any_element()
    }

    /// Open a token's picker (click the same row again to close). Focus the hex input.
    fn toggle_color_editor(
        &mut self,
        token: ThemeToken,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self
            .color_editor
            .as_ref()
            .is_some_and(|editor| editor.token == token)
        {
            self.color_editor = None;
            cx.notify();
            return;
        }
        // Theme with just this token reset. A chat token's "don't paint" setting is represented by the chat surface color
        // with other overrides applied, so don't read it from the unoverridden theme.
        let mut restored = self.theme.clone();
        token.restore(&self.theme_base, &mut restored);
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        self.color_editor = Some(ColorEditor::new(
            token,
            token.effective(&self.theme),
            token.effective(&restored),
            focus,
        ));
        cx.notify();
    }

    /// Picker body (bordered card): saturation/value square + hue bar + preview (left = theme default,
    /// right = current color) + hex input + × in the top-right.
    fn render_color_editor(
        &self,
        editor: &ColorEditor,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let theme = self.theme.clone();
        let pure_hue = gpui::hsla(editor.hue, 1., 0.5, 1.);
        let white = gpui::hsla(0., 0., 1., 1.);
        let black = gpui::hsla(0., 0., 0., 1.);
        let square_bounds = editor.square_bounds.clone();
        let hue_bounds = editor.hue_bounds.clone();
        let marker_x = editor.saturation * SQUARE_WIDTH;
        let marker_y = (1. - editor.value) * SQUARE_HEIGHT;
        let hue_x = editor.hue * SQUARE_WIDTH;
        let dragging = editor.dragging.is_some();
        let view = cx.entity();
        // Only during a drag do we receive mouse move/up across the whole window. An element's on_mouse_move fires only
        // when that element is judged to be under the mouse, so the settings pane couldn't receive moves.
        let drag_listener = canvas(
            |_, _, _| {},
            move |_, _, window, _| {
                if !dragging {
                    return;
                }
                let move_view = view.clone();
                window.on_mouse_event(move |event: &MouseMoveEvent, phase, _window, cx| {
                    if phase == DispatchPhase::Bubble {
                        move_view.update(cx, |view, cx| view.on_color_drag_move(event, cx));
                    }
                });
                window.on_mouse_event(move |event: &MouseUpEvent, phase, _window, cx| {
                    if phase == DispatchPhase::Bubble && event.button == MouseButton::Left {
                        view.update(cx, |view, cx| view.finish_color_drag(cx));
                    }
                });
            },
        )
        .absolute()
        .size_0();
        let square = div()
            .id("theme-color-square")
            .relative()
            .w(px(SQUARE_WIDTH))
            .h(px(SQUARE_HEIGHT))
            .rounded(px(4.))
            .overflow_hidden()
            .bg(pure_hue)
            .cursor_pointer()
            // Left → right: white to pure color; top → bottom: transparent to black (HSV saturation and value).
            .child(div().absolute().size_full().bg(linear_gradient(
                90.,
                linear_color_stop(white, 0.),
                linear_color_stop(white.alpha(0.), 1.),
            )))
            .child(div().absolute().size_full().bg(linear_gradient(
                180.,
                linear_color_stop(black.alpha(0.), 0.),
                linear_color_stop(black, 1.),
            )))
            .child(
                canvas(
                    move |bounds, _, _| square_bounds.set(Some(bounds)),
                    |_, _, _, _| {},
                )
                .absolute()
                .size_full(),
            )
            .child(
                div()
                    .absolute()
                    .left(px(marker_x - 5.))
                    .top(px(marker_y - 5.))
                    .size(px(10.))
                    .rounded(px(5.))
                    .border_2()
                    .border_color(white),
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|view, event: &gpui::MouseDownEvent, _window, cx| {
                    cx.stop_propagation();
                    view.start_color_drag(DragTarget::Square, event.position, cx);
                }),
            );
        // The hue bar joins six two-color gradient segments (gpui linear gradients support only two colors).
        let mut hue_bar = div()
            .id("theme-color-hue")
            .relative()
            .flex()
            .w(px(SQUARE_WIDTH))
            .h(px(HUE_HEIGHT))
            .rounded(px(3.))
            .overflow_hidden()
            .cursor_pointer();
        for segment in 0..6 {
            let from = gpui::hsla(segment as f32 / 6., 1., 0.5, 1.);
            let to = gpui::hsla(((segment + 1) as f32 / 6.).min(0.9999), 1., 0.5, 1.);
            hue_bar = hue_bar.child(div().flex_1().h_full().bg(linear_gradient(
                90.,
                linear_color_stop(from, 0.),
                linear_color_stop(to, 1.),
            )));
        }
        let hue_bar = hue_bar
            .child(
                canvas(
                    move |bounds, _, _| hue_bounds.set(Some(bounds)),
                    |_, _, _, _| {},
                )
                .absolute()
                .size_full(),
            )
            .child(
                div()
                    .absolute()
                    .left(px(hue_x - 2.))
                    .top(px(-1.))
                    .w(px(4.))
                    .h(px(HUE_HEIGHT + 2.))
                    .rounded(px(2.))
                    .border_1()
                    .border_color(white),
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|view, event: &gpui::MouseDownEvent, _window, cx| {
                    cx.stop_propagation();
                    view.start_color_drag(DragTarget::Hue, event.position, cx);
                }),
            );
        // While not typing, show the current color dimmed (replaced from the first typed digit).
        let (hex_text, hex_color) = if editor.typed.is_empty() {
            let current = theme_core::hex_string(editor.color());
            (current.trim_start_matches('#').to_string(), theme.fg2)
        } else {
            (editor.typed.clone(), theme.fg0)
        };
        let hex_field = div()
            .id("theme-color-hex")
            .track_focus(&editor.focus)
            .on_key_down(cx.listener(Self::on_color_editor_key_down))
            .flex()
            .items_center()
            .w(px(SIDE_WIDTH))
            .h(px(26.))
            .px(px(8.))
            .rounded(px(6.))
            .bg(theme.bg0)
            .border_1()
            .border_color(theme.border)
            .font_family(ui::code_font(cx))
            .text_size(px(12.))
            .child(div().text_color(theme.fg2).child("#"))
            .when(!editor.typed.is_empty(), |field| {
                field.child(
                    div()
                        .text_color(hex_color)
                        .child(SharedString::from(hex_text.clone())),
                )
            })
            .child(div().w(px(1.)).h(px(13.)).bg(self.accent))
            .when(editor.typed.is_empty(), |field| {
                field.child(
                    div()
                        .text_color(hex_color)
                        .child(SharedString::from(hex_text)),
                )
            });
        // Split the preview in two: left = theme default (click to reset), right = current color.
        let token = editor.token;
        let preview = div()
            .flex()
            .w(px(SIDE_WIDTH))
            .h(px(36.))
            .rounded(px(6.))
            .overflow_hidden()
            .border_1()
            .border_color(theme.border)
            .child(
                div()
                    .id("theme-color-default")
                    .flex_1()
                    .h_full()
                    .bg(editor.default)
                    .cursor_pointer()
                    .tooltip(ui::Tooltip::text(
                        i18n::t!("settings.theme_color_default"),
                        theme.clone(),
                    ))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |view, _, _window, cx| view.reset_color(token, cx)),
                    ),
            )
            .child(div().flex_1().h_full().bg(editor.color()));
        let close = div()
            .id("theme-color-close")
            .absolute()
            .top(px(6.))
            .right(px(6.))
            .size(px(20.))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(4.))
            .group("theme-color-close")
            .cursor_pointer()
            .hover(|style| style.bg(theme.bg3))
            .tooltip(ui::Tooltip::text(
                i18n::t!("settings.theme_color_close"),
                theme.clone(),
            ))
            // SVG doesn't inherit the parent's text color (it won't draw without its own text_color).
            .child(
                svg()
                    .path("icons/x.svg")
                    .size(px(12.))
                    .text_color(theme.fg2)
                    .group_hover("theme-color-close", |style| style.text_color(theme.fg0)),
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|view, _, _window, cx| {
                    view.color_editor = None;
                    cx.notify();
                }),
            );
        div()
            .relative()
            .flex()
            // When narrow, wrap the preview and hex input below the square.
            .flex_wrap()
            .gap_x(px(14.))
            .gap_y(px(10.))
            .ml(px(30.))
            .mt(px(4.))
            .mb(px(8.))
            .p(px(12.))
            .pr(px(36.))
            .rounded(px(8.))
            .bg(theme.bg1)
            .border_1()
            .border_color(theme.border)
            .child(drag_listener)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(10.))
                    .child(square)
                    .child(hue_bar),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(preview)
                    .child(hex_field),
            )
            .child(close)
            .into_any_element()
    }

    fn start_color_drag(
        &mut self,
        target: DragTarget,
        position: Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        if let Some(editor) = self.color_editor.as_mut() {
            editor.dragging = Some(target);
            editor.pick_at(target, position);
            cx.notify();
        }
    }

    /// Movement during a drag (received across the whole window = follows even outside the square). Move only the preview and
    /// save once on release (don't write settings.json on every move).
    fn on_color_drag_move(&mut self, event: &MouseMoveEvent, cx: &mut Context<Self>) {
        let Some(target) = self
            .color_editor
            .as_ref()
            .and_then(|editor| editor.dragging)
        else {
            return;
        };
        // A move arriving after release outside the window is treated as a release.
        if event.pressed_button != Some(MouseButton::Left) {
            self.finish_color_drag(cx);
            return;
        }
        if let Some(editor) = self.color_editor.as_mut() {
            editor.pick_at(target, event.position);
            cx.notify();
        }
    }

    /// End of a drag (delivered wherever in the window the button is released). Save the resulting color.
    fn finish_color_drag(&mut self, cx: &mut Context<Self>) {
        let dragging = self
            .color_editor
            .as_mut()
            .and_then(|editor| editor.dragging.take())
            .is_some();
        if dragging {
            self.commit_color(cx);
        }
    }

    /// Keys for the hex field: hex digits up to 8, ⌘V to paste, Enter to save, Esc to close.
    fn on_color_editor_key_down(
        &mut self,
        event: &KeyDownEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(editor) = self.color_editor.as_mut() else {
            return;
        };
        let modifiers = event.keystroke.modifiers;
        match event.keystroke.key.as_str() {
            "escape" => self.color_editor = None,
            "enter" => {
                // Save only when 6 or 8 digits are complete (don't accept 3-digit shorthand or partial input).
                if let Some(color) = editor.typed_color() {
                    editor.show_color(color);
                    self.commit_color(cx);
                }
            }
            "backspace" => {
                editor.typed.pop();
            }
            "v" if modifiers.secondary(cx) => {
                if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
                    editor.typed.clear();
                    editor.type_digits(&text);
                }
            }
            _ => {
                if modifiers.platform || modifiers.control || modifiers.function {
                    return;
                }
                // Keystrokes without key_char (e.g., synthetic test keystrokes) treat a one-character key name as the character.
                let text = match &event.keystroke.key_char {
                    Some(text) => text.clone(),
                    None if event.keystroke.key.chars().count() == 1 => event.keystroke.key.clone(),
                    None => return,
                };
                editor.type_digits(&text);
            }
        }
        cx.stop_propagation();
        cx.notify();
    }

    /// Save the picker color to `theme_overrides.<theme name>.<token>` (applies to all views immediately).
    /// If it matches the theme default, remove the override (don't leave a "Reset" for an identical color).
    fn commit_color(&mut self, cx: &mut Context<Self>) {
        let Some(editor) = self.color_editor.as_mut() else {
            return;
        };
        editor.typed.clear();
        let color = theme_core::hex_string(editor.color());
        let value = (color != theme_core::hex_string(editor.default)).then_some(color);
        let key = editor.token.key();
        let theme_name = self.theme.name.to_string();
        let result = set_theme_override(cx, &theme_name, key, value.as_deref());
        self.report_save(result, cx);
        cx.notify();
    }

    /// Reset one token to the theme default. If that token's picker is open, align it with the default color.
    fn reset_color(&mut self, token: ThemeToken, cx: &mut Context<Self>) {
        let theme_name = self.theme.name.to_string();
        let result = set_theme_override(cx, &theme_name, token.key(), None);
        self.report_save(result, cx);
        if let Some(editor) = self
            .color_editor
            .as_mut()
            .filter(|editor| editor.token == token)
        {
            let default = editor.default;
            editor.show_color(default);
        }
        cx.notify();
    }

    /// Reset all colors of the selected theme to their defaults.
    fn reset_all_colors(&mut self, cx: &mut Context<Self>) {
        let theme_name = self.theme.name.to_string();
        let result = forget_theme_overrides(cx, &theme_name);
        self.report_save(result, cx);
        self.color_editor = None;
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{point, size, Modifiers};
    use theme_core::Theme;

    /// Create a settings view with the ChatStepBg picker open on the Appearance page (user settings use a temp file).
    fn open_picker<'a>(
        cx: &'a mut gpui::TestAppContext,
        root: &std::path::Path,
    ) -> (
        gpui::Entity<SettingsView>,
        &'a mut gpui::VisualTestContext,
        std::path::PathBuf,
    ) {
        std::fs::remove_dir_all(root).ok();
        std::fs::create_dir_all(root).expect("can create");
        let user = root.join("settings.json");
        std::fs::write(&user, r#"{ "onboarded": true }"#).expect("can write");
        cx.update(|cx| crate::init(Some(user.clone()), None, cx));
        let (view, cx) = cx.add_window_view(|_window, cx| {
            let mut view = SettingsView::new(Theme::dark(), gpui::red(), cx);
            view.availability_pending = false;
            view.page = crate::SettingsPage::Appearance;
            view.theme_details_open = true;
            view
        });
        cx.simulate_resize(size(px(1400.), px(4000.)));
        view.update_in(cx, |view, window, cx| {
            view.toggle_color_editor(ThemeToken::ChatStepBg, window, cx)
        });
        cx.run_until_parked();
        (view, cx, user)
    }

    fn temp_root(name: &str) -> std::path::PathBuf {
        std::env::temp_dir().join(format!(
            "mycoder-theme-colors-{name}-{}",
            std::process::id()
        ))
    }

    fn written_override(user: &std::path::Path) -> Option<String> {
        let written: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(user).expect("can read")).expect("JSON");
        written["theme_overrides"]["mycoder-dark"]["chat_step_bg"]
            .as_str()
            .map(str::to_string)
    }

    #[gpui::test]
    fn dragging_in_the_square_moves_the_marker_and_saves_on_release(cx: &mut gpui::TestAppContext) {
        let root = temp_root("square");
        let (view, cx, user) = open_picker(cx, &root);
        let bounds = view
            .read_with(cx, |view, _| {
                view.color_editor
                    .as_ref()
                    .and_then(|editor| editor.square_bounds.get())
            })
            .expect("the square is drawn");
        let start = bounds.origin + point(px(10.), px(10.));
        let end = bounds.origin + point(bounds.size.width - px(10.), bounds.size.height - px(10.));
        cx.simulate_mouse_down(start, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_move(end, MouseButton::Left, Modifiers::none());
        let (saturation, value) = view.read_with(cx, |view, _| {
            let editor = view.color_editor.as_ref().expect("open");
            (editor.saturation, editor.value)
        });
        assert!(
            saturation > 0.9,
            "dragging right increases saturation: {saturation}"
        );
        assert!(value < 0.1, "dragging down decreases value: {value}");
        assert_eq!(written_override(&user), None, "don't save during drag");
        cx.simulate_mouse_up(end, MouseButton::Left, Modifiers::none());
        cx.run_until_parked();
        assert!(written_override(&user).is_some(), "save on release");
        std::fs::remove_dir_all(&root).ok();
    }

    #[gpui::test]
    fn dragging_the_hue_bar_changes_the_hue(cx: &mut gpui::TestAppContext) {
        let root = temp_root("hue");
        let (view, cx, user) = open_picker(cx, &root);
        let bounds = view
            .read_with(cx, |view, _| {
                view.color_editor
                    .as_ref()
                    .and_then(|editor| editor.hue_bounds.get())
            })
            .expect("the hue bar is drawn");
        let middle_y = bounds.size.height / 2.;
        cx.simulate_mouse_down(
            bounds.origin + point(px(2.), middle_y),
            MouseButton::Left,
            Modifiers::none(),
        );
        cx.simulate_mouse_move(
            bounds.origin + point(bounds.size.width / 2., middle_y),
            MouseButton::Left,
            Modifiers::none(),
        );
        let hue = view.read_with(cx, |view, _| {
            view.color_editor.as_ref().expect("open").hue
        });
        assert!(
            (hue - 0.5).abs() < 0.05,
            "dragging to the middle gives half hue: {hue}"
        );
        cx.simulate_mouse_up(
            bounds.origin + point(bounds.size.width / 2., middle_y),
            MouseButton::Left,
            Modifiers::none(),
        );
        cx.run_until_parked();
        assert!(written_override(&user).is_some(), "save on release");
        std::fs::remove_dir_all(&root).ok();
    }

    #[gpui::test]
    fn typing_a_hex_replaces_the_shown_color_and_saves_on_enter(cx: &mut gpui::TestAppContext) {
        let root = temp_root("typing");
        let (view, cx, user) = open_picker(cx, &root);
        cx.simulate_keystrokes("1 2 3 4 5 6 enter");
        assert_eq!(written_override(&user).as_deref(), Some("#123456"));
        // Typing the theme default color removes the override.
        let default = view.read_with(cx, |view, _| {
            theme_core::hex_string(view.color_editor.as_ref().expect("open").default)
        });
        let digits: Vec<String> = default
            .trim_start_matches('#')
            .chars()
            .map(|character| character.to_string())
            .collect();
        cx.simulate_keystrokes(&format!("{} enter", digits.join(" ")));
        assert_eq!(written_override(&user), None);
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn hsv_round_trips_through_hsla() {
        for hex in [
            0x0f1a24_u32,
            0x1c1a14,
            0xff5252,
            0xffffff,
            0x000000,
            0x7d9bd8,
        ] {
            let color = theme_core::color_from_hex(hex);
            let (hue, saturation, value) = hsv_from_color(color);
            let back = color_from_hsv(hue, saturation, value);
            assert_eq!(theme_core::hex_from_color(back), hex, "{hex:06x}");
        }
    }

    #[test]
    fn hsv_corners_are_white_black_and_pure_hue() {
        assert_eq!(
            theme_core::hex_from_color(color_from_hsv(0.3, 0., 1.)),
            0xffffff
        );
        assert_eq!(
            theme_core::hex_from_color(color_from_hsv(0.3, 1., 0.)),
            0x000000
        );
        assert_eq!(
            theme_core::hex_from_color(color_from_hsv(0., 1., 1.)),
            0xff0000
        );
    }

    #[test]
    fn every_token_belongs_to_a_shown_group() {
        for token in ThemeToken::ALL {
            assert!(GROUPS.contains(&token_group(token)), "{token:?}");
        }
    }

    /// Collect "theme selected" events from the settings view (stands in for Workspace).
    fn selected_themes(
        view: &gpui::Entity<SettingsView>,
        cx: &mut gpui::VisualTestContext,
    ) -> Rc<std::cell::RefCell<Vec<ThemeSource>>> {
        let selected = Rc::new(std::cell::RefCell::new(Vec::new()));
        let sink = selected.clone();
        cx.update(|_window, cx| {
            cx.subscribe(view, move |_view, event: &SettingsViewEvent, _cx| {
                if let SettingsViewEvent::SelectTheme(source) = event {
                    sink.borrow_mut().push(source.clone());
                }
            })
            .detach();
        });
        selected
    }

    fn type_theme_name(
        view: &gpui::Entity<SettingsView>,
        cx: &mut gpui::VisualTestContext,
        name: &str,
    ) {
        view.update(cx, |view, cx| {
            let form = view.theme_save.as_ref().expect("the name input is open");
            form.name
                .update(cx, |input, cx| input.set_plain_text(name, cx));
        });
    }

    /// Export the overridden colors as a user theme, remove the original theme's overrides, and select the new theme.
    #[gpui::test]
    fn save_as_writes_the_colors_and_moves_the_overrides(cx: &mut gpui::TestAppContext) {
        let root = temp_root("save-as");
        let (view, cx, user) = open_picker(cx, &root);
        let selected = selected_themes(&view, cx);
        cx.update(|_window, cx| {
            set_theme_override(cx, "mycoder-dark", "bg1", Some("#101010")).expect("saved");
        });
        view.update_in(cx, |view, window, cx| {
            let mut theme = Theme::dark();
            ThemeToken::Bg1.set(&mut theme, theme_core::color_from_hex(0x101010));
            view.set_visuals(theme, Theme::dark(), gpui::red());
            view.toggle_theme_save(window, cx);
            let form = view.theme_save.as_ref().expect("open");
            assert!(
                form.name.read(cx).plain_text().contains("mycoder Dark"),
                "starts with the original theme's name"
            );
        });
        type_theme_name(&view, cx, "Night Sea");
        view.update(cx, |view, cx| view.save_theme_as(cx));
        cx.run_until_parked();

        let path = root.join("themes").join("Night Sea.json");
        let saved = Theme::load(&ThemeSource::User(path.clone())).expect("written");
        assert_eq!(saved.name.as_ref(), "Night Sea");
        assert_eq!(saved.bg1, theme_core::color_from_hex(0x101010));
        let written: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&user).expect("can read")).expect("JSON");
        assert!(
            written.get("theme_overrides").is_none(),
            "the original theme's overrides are removed"
        );
        assert_eq!(*selected.borrow(), vec![ThemeSource::User(path)]);
        view.read_with(cx, |view, _| {
            assert!(view.theme_save.is_none(), "closes after saving");
            assert!(view
                .themes
                .iter()
                .any(|(display, _)| display.as_ref() == "Night Sea"));
        });
        std::fs::remove_dir_all(&root).ok();
    }

    /// Don't save with a name that duplicates another theme or is empty (show a reason and keep the input open).
    #[gpui::test]
    fn save_as_refuses_taken_and_empty_names(cx: &mut gpui::TestAppContext) {
        let root = temp_root("save-taken");
        let (view, cx, _user) = open_picker(cx, &root);
        let selected = selected_themes(&view, cx);
        view.update_in(cx, |view, window, cx| view.toggle_theme_save(window, cx));
        for name in ["solarized dark", "  "] {
            type_theme_name(&view, cx, name);
            view.update(cx, |view, cx| view.save_theme_as(cx));
            view.read_with(cx, |view, _| {
                let form = view.theme_save.as_ref().expect("still open");
                assert!(form.error.is_some(), "{name:?} shows a reason");
            });
        }
        assert!(!root.join("themes").exists(), "write nothing");
        assert!(selected.borrow().is_empty());
        std::fs::remove_dir_all(&root).ok();
    }

    /// When using one of your own themes, saving under the same name rewrites that file (no new file).
    #[gpui::test]
    fn save_as_with_the_same_name_rewrites_my_theme(cx: &mut gpui::TestAppContext) {
        let root = temp_root("save-rewrite");
        // open_picker recreates root, so place the theme afterwards.
        let (view, cx, _user) = open_picker(cx, &root);
        let themes = root.join("themes");
        std::fs::create_dir_all(&themes).expect("can create");
        let path = themes.join("mine.json");
        std::fs::write(&path, r##"{ "name": "Mine", "bg0": "#000000" }"##).expect("can write");
        view.update_in(cx, |view, window, cx| {
            view.refresh_lists(cx);
            let base = Theme::load(&ThemeSource::User(path.clone())).expect("can read");
            let mut theme = base.clone();
            ThemeToken::Bg0.set(&mut theme, theme_core::color_from_hex(0x222222));
            view.set_visuals(theme, base, gpui::red());
            view.toggle_theme_save(window, cx);
            let form = view.theme_save.as_ref().expect("open");
            assert_eq!(
                form.name.read(cx).plain_text(),
                "Mine",
                "starts with the user theme's name"
            );
        });
        view.update(cx, |view, cx| view.save_theme_as(cx));
        let saved = Theme::load(&ThemeSource::User(path)).expect("can read");
        assert_eq!(saved.bg0, theme_core::color_from_hex(0x222222));
        assert_eq!(std::fs::read_dir(&themes).expect("can read").count(), 1);
        std::fs::remove_dir_all(&root).ok();
    }
}
