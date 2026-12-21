//! theme_core — the foundation for mycoder's "theming".
//!
//! Types mirroring the design tokens of UI-SPEC §1. This is the "whole interface of a theme"
//! (UI-SPEC §1.1, "theming contract"); a user-defined theme is a single JSON file that overrides these tokens
//! (loading arrives in M3).
//!
//! Two independent axes are kept separate (UI-SPEC §1.1 / §1.2):
//! - **Theme**: the colors of surfaces and text ([`Theme`]); dark and light are built in.
//! - **Project color / thread color**: rotating palettes for identification ([`project_color`] / [`thread_color`]).
//!   They rotate independently of any theme.
//!
//! Dependency direction (ARCHITECTURE §1): the foundation layer. Depends only on external gpui and is referenced by higher crates.

use anyhow::{Context as _, Result};
use gpui::{rgb, Hsla, Rgba, SharedString};
use serde::Deserialize;
use std::path::{Path, PathBuf};

/// Whether a surface is light or dark. Used to choose the default theme and as a premise for syn-* tokens.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Appearance {
    Dark,
    Light,
}

/// Syntax tokens from UI-SPEC §1.1 (syn-*).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SyntaxColors {
    pub keyword: Hsla,     // syn-kw
    pub function: Hsla,    // syn-fn
    pub type_: Hsla,       // syn-type
    pub string: Hsla,      // syn-str
    pub number: Hsla,      // syn-num
    pub comment: Hsla,     // syn-cmt (rendering italics is the renderer's job)
    pub macro_: Hsla,      // syn-mac
    pub punctuation: Hsla, // syn-punct
}

/// The full set of design tokens from UI-SPEC §1.1 (for one theme). Fields correspond 1:1 to the token table.
#[derive(Clone, Debug, PartialEq)]
pub struct Theme {
    pub name: SharedString,
    pub appearance: Appearance,

    pub bg0: Hsla, // window chrome, dock
    pub bg1: Hsla, // editor surface, chat surface
    pub bg2: Hsla, // cards, palettes, input boxes
    pub bg3: Hsla, // hover and neutral selection surfaces

    pub fg0: Hsla, // primary text
    pub fg1: Hsla, // secondary text
    pub fg2: Hsla, // muted text, line numbers

    pub border: Hsla, // all rules (1px)

    pub ok: Hsla,   // diagnostics and git (success / addition)
    pub warn: Hsla, // diagnostics and git (warning / modification)
    pub err: Hsla,  // diagnostics and git (error)

    /// Surface for Agent panel steps (⏺ tool rows). `None` = do not paint (keep the chat surface's bg1).
    pub chat_step_bg: Option<Hsla>,
    /// Surface for agent replies in the Agent panel. `None` = do not paint (keep the chat surface's bg1).
    pub chat_agent_bg: Option<Hsla>,
    /// Surface for user prompts in the Agent panel. `None` = bg2.
    pub chat_user_bg: Option<Hsla>,

    pub syntax: SyntaxColors,
}

/// The name of the built-in dark theme.
pub const DARK_THEME_NAME: &str = "mycoder-dark";
/// The name of the built-in light theme.
pub const LIGHT_THEME_NAME: &str = "mycoder-light";

impl Theme {
    /// The dark theme (default). Values are from the dark column of UI-SPEC §1.1.
    pub fn dark() -> Theme {
        Theme {
            name: DARK_THEME_NAME.into(),
            appearance: Appearance::Dark,
            bg0: hex(0x16181e),
            bg1: hex(0x1b1e25),
            bg2: hex(0x232733),
            bg3: hex(0x2b3040),
            fg0: hex(0xd7dae3),
            fg1: hex(0x9aa1b2),
            // Muted text still meets WCAG AA (4.5:1) on every surface, including bg3 (P3 contrast pass).
            fg2: hex(0x9197a9),
            border: hex(0x262b36),
            ok: hex(0x7bc96f),
            warn: hex(0xe5c07b),
            err: hex(0xe06c75),
            chat_step_bg: None,
            chat_agent_bg: None,
            chat_user_bg: None,
            syntax: SyntaxColors {
                keyword: hex(0xc678dd),
                function: hex(0x61afef),
                type_: hex(0xe5c07b),
                string: hex(0x98c379),
                number: hex(0xd19a66),
                comment: hex(0x5f6672),
                macro_: hex(0x56b6c2),
                punctuation: hex(0xabb2bf),
            },
        }
    }

    /// The light theme. Values are from the light column of UI-SPEC §1.1.
    /// As of M2 the values are only prepared (the theme selector and live preview arrive in M3).
    pub fn light() -> Theme {
        Theme {
            name: LIGHT_THEME_NAME.into(),
            appearance: Appearance::Light,
            bg0: hex(0xf0f1f4),
            bg1: hex(0xffffff),
            bg2: hex(0xffffff),
            bg3: hex(0xe7eaf0),
            fg0: hex(0x333845),
            fg1: hex(0x5c6370),
            // Muted text still meets WCAG AA (4.5:1) on every surface, including bg3 (P3 contrast pass).
            fg2: hex(0x626a78),
            border: hex(0xd8dce3),
            ok: hex(0x3e9d32),
            warn: hex(0xbf8803),
            err: hex(0xe45649),
            chat_step_bg: None,
            chat_agent_bg: None,
            chat_user_bg: None,
            syntax: SyntaxColors {
                keyword: hex(0xa626a4),
                function: hex(0x4078f2),
                type_: hex(0xc18401),
                string: hex(0x50a14f),
                number: hex(0x986801),
                comment: hex(0xa3a6ae),
                macro_: hex(0x0184bc),
                punctuation: hex(0x383a42),
            },
        }
    }

    /// Look up a built-in theme by name. Besides dark and light, bundled themes ([`embedded_themes`]) can also be looked up
    /// by either id (e.g. `solarized-dark`) or display name (e.g. `Solarized Dark`). Unknown names return `None`.
    pub fn builtin(name: &str) -> Option<Theme> {
        match name {
            DARK_THEME_NAME => Some(Theme::dark()),
            LIGHT_THEME_NAME => Some(Theme::light()),
            _ => embedded_themes()
                .iter()
                .find(|(id, theme)| *id == name || theme.name.as_ref() == name)
                .map(|(_, theme)| theme.clone()),
        }
    }

    /// Load a theme from a [`ThemeSource`].
    /// A user theme is a single "token override JSON" file (missing keys fall back to the built-in matching `appearance`).
    pub fn load(source: &ThemeSource) -> Result<Theme> {
        match source {
            ThemeSource::BuiltIn(name) => Theme::builtin(name)
                .with_context(|| format!("built-in theme does not exist: {name}")),
            ThemeSource::User(path) => load_user_theme(path),
        }
    }

    /// Fill for folder icons (a fixed color from UI-SPEC §1.1).
    /// Blend the base `#7d9bd8` 55% into the current bg3, **independent of the accent** (mock: `color-mix in srgb`).
    /// Because bg3 is a theme surface, folder colors blend in across themes.
    pub fn folder_icon(&self) -> Hsla {
        mix_srgb(rgb(FOLDER_ICON_BASE), self.bg3.to_rgb(), 0.55).into()
    }
}

/// Where a theme comes from: built-in or user JSON (ARCHITECTURE §3).
#[derive(Clone, Debug, PartialEq)]
pub enum ThemeSource {
    BuiltIn(&'static str),
    User(PathBuf),
}

// ── bundled themes (JSON embedded in the binary) ──

/// The list of bundled themes (id, JSON body). The format is **identical** to user themes: a "token override JSON",
/// so the bundled files are examples of custom themes. The ids are fixed names usable as theme names in settings.json.
/// Palette provenance (values only, no code ported): Solarized = Ethan Schoonover (MIT) /
/// Gruvbox = morhetz (MIT) / Catppuccin Mocha = Catppuccin project (MIT) / High Contrast is our own.
const EMBEDDED_THEME_JSONS: &[(&str, &str)] = &[
    (
        "solarized-dark",
        include_str!("../themes/solarized-dark.json"),
    ),
    (
        "solarized-light",
        include_str!("../themes/solarized-light.json"),
    ),
    ("gruvbox-dark", include_str!("../themes/gruvbox-dark.json")),
    (
        "catppuccin-mocha",
        include_str!("../themes/catppuccin-mocha.json"),
    ),
    (
        "high-contrast-dark",
        include_str!("../themes/high-contrast-dark.json"),
    ),
];

/// Parse the bundled themes once and return them. The JSON is embedded at build time; breakage is
/// caught by the `embedded_themes_parse` test (at runtime, only the bad theme is dropped and we continue).
fn embedded_themes() -> &'static [(&'static str, Theme)] {
    static CELL: std::sync::OnceLock<Vec<(&'static str, Theme)>> = std::sync::OnceLock::new();
    CELL.get_or_init(|| {
        EMBEDDED_THEME_JSONS
            .iter()
            .filter_map(|(id, json)| match parse_theme_json(json) {
                Ok(theme) => Some((*id, theme)),
                Err(error) => {
                    eprintln!("bundled theme is broken (skipping): {id}: {error:#}");
                    None
                }
            })
            .collect()
    })
}

// ── user theme JSON (token overrides) ──

/// Read a user theme JSON, starting from `appearance` (dark/light) and overriding the specified tokens.
/// Missing keys keep the base value = "override JSON" (UI-SPEC §1.1 "theming contract").
fn load_user_theme(path: &Path) -> Result<Theme> {
    let text = std::fs::read_to_string(path)
        .with_context(|| format!("cannot read theme JSON: {}", path.display()))?;
    parse_theme_json(&text)
        .with_context(|| format!("failed to parse theme JSON: {}", path.display()))
}

/// Parse theme JSON content (shared by bundled and user themes).
fn parse_theme_json(text: &str) -> Result<Theme> {
    let overrides: ThemeOverrides =
        serde_json::from_str(text).context("invalid theme JSON format")?;
    Ok(overrides.into_theme())
}

/// Token override JSON (all fields optional). Colors are `#rrggbb` / `#rrggbbaa`.
#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct ThemeOverrides {
    name: Option<String>,
    appearance: Option<String>,
    bg0: Option<String>,
    bg1: Option<String>,
    bg2: Option<String>,
    bg3: Option<String>,
    fg0: Option<String>,
    fg1: Option<String>,
    fg2: Option<String>,
    border: Option<String>,
    ok: Option<String>,
    warn: Option<String>,
    err: Option<String>,
    chat_step_bg: Option<String>,
    chat_agent_bg: Option<String>,
    chat_user_bg: Option<String>,
    syntax: Option<SyntaxOverrides>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct SyntaxOverrides {
    keyword: Option<String>,
    function: Option<String>,
    #[serde(rename = "type")]
    type_: Option<String>,
    string: Option<String>,
    number: Option<String>,
    comment: Option<String>,
    #[serde(rename = "macro")]
    macro_: Option<String>,
    punctuation: Option<String>,
}

impl ThemeOverrides {
    fn into_theme(self) -> Theme {
        // Choose the base by appearance (default dark).
        let mut theme = match self.appearance.as_deref() {
            Some("light") => Theme::light(),
            _ => Theme::dark(),
        };
        if let Some(name) = self.name {
            theme.name = name.into();
        }
        override_color(&mut theme.bg0, self.bg0);
        override_color(&mut theme.bg1, self.bg1);
        override_color(&mut theme.bg2, self.bg2);
        override_color(&mut theme.bg3, self.bg3);
        override_color(&mut theme.fg0, self.fg0);
        override_color(&mut theme.fg1, self.fg1);
        override_color(&mut theme.fg2, self.fg2);
        override_color(&mut theme.border, self.border);
        override_color(&mut theme.ok, self.ok);
        override_color(&mut theme.warn, self.warn);
        override_color(&mut theme.err, self.err);
        override_optional_color(&mut theme.chat_step_bg, self.chat_step_bg);
        override_optional_color(&mut theme.chat_agent_bg, self.chat_agent_bg);
        override_optional_color(&mut theme.chat_user_bg, self.chat_user_bg);
        if let Some(syntax) = self.syntax {
            override_color(&mut theme.syntax.keyword, syntax.keyword);
            override_color(&mut theme.syntax.function, syntax.function);
            override_color(&mut theme.syntax.type_, syntax.type_);
            override_color(&mut theme.syntax.string, syntax.string);
            override_color(&mut theme.syntax.number, syntax.number);
            override_color(&mut theme.syntax.comment, syntax.comment);
            override_color(&mut theme.syntax.macro_, syntax.macro_);
            override_color(&mut theme.syntax.punctuation, syntax.punctuation);
        }
        theme
    }
}

/// Override `field` if `value` is valid hex (invalid or missing keeps the base).
fn override_color(field: &mut Hsla, value: Option<String>) {
    if let Some(color) = value.as_deref().and_then(parse_hex) {
        *field = color;
    }
}

/// For tokens that are not painted by default (`None`). Override `field` with `Some` if `value` is valid hex.
fn override_optional_color(field: &mut Option<Hsla>, value: Option<String>) {
    if let Some(color) = value.as_deref().and_then(parse_hex) {
        *field = Some(color);
    }
}

/// Convert `#rrggbb` / `#rrggbbaa` (with or without `#`) to [`Hsla`]. Invalid returns `None`.
pub fn parse_hex(value: &str) -> Option<Hsla> {
    let body = value.trim().trim_start_matches('#');
    match body.len() {
        6 => u32::from_str_radix(body, 16)
            .ok()
            .map(|rgb_value| rgb(rgb_value).into()),
        8 => u32::from_str_radix(body, 16).ok().map(|rgba_value| {
            let [red, green, blue, alpha] = rgba_value.to_be_bytes();
            Rgba {
                r: red as f32 / 255.0,
                g: green as f32 / 255.0,
                b: blue as f32 / 255.0,
                a: alpha as f32 / 255.0,
            }
            .into()
        }),
        _ => None,
    }
}

/// The list of themes offered as choices (2 built-ins + bundled themes + `*.json` directly under `themes_dir`).
/// Each entry is (display name, source). For a user theme the display name is the JSON's `name`, or the filename if absent.
pub fn available_themes(themes_dir: Option<&Path>) -> Vec<(SharedString, ThemeSource)> {
    let mut themes = vec![
        (
            SharedString::from("mycoder Dark"),
            ThemeSource::BuiltIn(DARK_THEME_NAME),
        ),
        (
            SharedString::from("mycoder Light"),
            ThemeSource::BuiltIn(LIGHT_THEME_NAME),
        ),
    ];
    themes.extend(
        embedded_themes()
            .iter()
            .map(|(id, theme)| (theme.name.clone(), ThemeSource::BuiltIn(id))),
    );
    if let Some(dir) = themes_dir {
        if let Ok(read) = std::fs::read_dir(dir) {
            let mut users: Vec<(SharedString, ThemeSource)> = Vec::new();
            for entry in read.flatten() {
                let path = entry.path();
                if path.extension().and_then(|extension| extension.to_str()) != Some("json") {
                    continue;
                }
                let display = load_user_theme(&path)
                    .map(|theme| theme.name.to_string())
                    .ok()
                    .or_else(|| {
                        path.file_stem()
                            .map(|stem| stem.to_string_lossy().to_string())
                    })
                    .unwrap_or_else(|| path.display().to_string());
                users.push((SharedString::from(display), ThemeSource::User(path)));
            }
            users.sort_by(|left, right| left.0.cmp(&right.0));
            themes.extend(users);
        }
    }
    themes
}

/// Resolve a theme name from settings into a [`Theme`]: built-in name → user theme in `themes_dir`
/// (matching `name` or filename stem) → dark, in that order (used at startup).
pub fn resolve(name: &str, themes_dir: Option<&Path>) -> Theme {
    if let Some(theme) = Theme::builtin(name) {
        return theme;
    }
    if let Some(dir) = themes_dir {
        if let Ok(read) = std::fs::read_dir(dir) {
            for entry in read.flatten() {
                let path = entry.path();
                if path.extension().and_then(|extension| extension.to_str()) != Some("json") {
                    continue;
                }
                let stem_match = path
                    .file_stem()
                    .map(|stem| stem.to_string_lossy() == name)
                    .unwrap_or(false);
                if let Ok(theme) = load_user_theme(&path) {
                    if stem_match || theme.name.as_ref() == name {
                        return theme;
                    }
                }
            }
        }
    }
    Theme::dark()
}

// ── save as your own theme (write a JSON file into themes/) ──

/// Serialize a theme into "token override JSON" content. All tokens are written (so even if the source theme changes later,
/// the saved colors stay fixed). Chat tokens are written only when painted (omitted = not painted).
pub fn theme_json(theme: &Theme) -> Result<String> {
    let mut root = serde_json::Map::new();
    root.insert("name".into(), theme.name.to_string().into());
    let appearance = match theme.appearance {
        Appearance::Dark => "dark",
        Appearance::Light => "light",
    };
    root.insert("appearance".into(), appearance.into());
    let mut syntax = serde_json::Map::new();
    for token in ThemeToken::ALL {
        let color = match token {
            ThemeToken::ChatStepBg => theme.chat_step_bg,
            ThemeToken::ChatAgentBg => theme.chat_agent_bg,
            ThemeToken::ChatUserBg => theme.chat_user_bg,
            token => Some(token.effective(theme)),
        };
        let Some(color) = color else {
            continue;
        };
        let value = serde_json::Value::String(hex_string(color));
        match token.key().strip_prefix("syntax.") {
            Some(key) => syntax.insert(key.to_string(), value),
            None => root.insert(token.key().to_string(), value),
        };
    }
    root.insert("syntax".into(), syntax.into());
    let text = serde_json::to_string_pretty(&serde_json::Value::Object(root))
        .context("cannot write theme JSON")?;
    Ok(text + "\n")
}

/// Whether a name collides with an existing theme (built-in id, display name, or a filename in themes/). Case-insensitive.
/// [`resolve`] accepts both names and filenames, so a collision would open a different theme.
pub fn theme_name_taken(name: &str, themes_dir: Option<&Path>) -> bool {
    let name = name.trim();
    let same = |other: &str| other.trim().eq_ignore_ascii_case(name);
    available_themes(themes_dir)
        .iter()
        .any(|(display, source)| {
            same(display)
                || match source {
                    ThemeSource::BuiltIn(id) => same(id),
                    ThemeSource::User(path) => path
                        .file_stem()
                        .is_some_and(|stem| same(&stem.to_string_lossy())),
                }
        })
}

/// Write a theme to `themes_dir` as a new file and return its path. The filename is derived from the name, and
/// if a file with that name already exists, suffix `-2`, etc. (never overwrite another theme's file).
pub fn save_new_user_theme(themes_dir: &Path, theme: &Theme) -> Result<PathBuf> {
    std::fs::create_dir_all(themes_dir)
        .with_context(|| format!("cannot create the themes folder: {}", themes_dir.display()))?;
    let stem = theme_file_stem(&theme.name);
    let mut path = themes_dir.join(format!("{stem}.json"));
    let mut number = 2;
    while path.exists() {
        path = themes_dir.join(format!("{stem}-{number}.json"));
        number += 1;
    }
    write_user_theme(&path, theme)?;
    Ok(path)
}

/// Write a theme to `path` (also used when re-saving your own theme under the same name).
pub fn write_user_theme(path: &Path, theme: &Theme) -> Result<()> {
    std::fs::write(path, theme_json(theme)?)
        .with_context(|| format!("cannot write theme JSON: {}", path.display()))
}

/// Build a filename (without extension) from a theme name. Characters unusable on any OS become `-`, and
/// Windows reserved names (CON, etc.) and empty names are avoided. Non-ASCII characters are kept as-is.
fn theme_file_stem(name: &str) -> String {
    let replaced: String = name
        .trim()
        .chars()
        .map(|character| {
            if character.is_control()
                || matches!(
                    character,
                    '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|'
                )
            {
                '-'
            } else {
                character
            }
        })
        .collect();
    let stem =
        replaced.trim_matches(|character: char| character == '.' || character.is_whitespace());
    const RESERVED: [&str; 22] = [
        "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8",
        "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
    ];
    if stem.is_empty() {
        "theme".to_string()
    } else if RESERVED
        .iter()
        .any(|reserved| reserved.eq_ignore_ascii_case(stem))
    {
        format!("{stem}-theme")
    } else {
        stem.to_string()
    }
}

// ── individual overrides from Appearance settings (theme_overrides in settings.json) ──

/// Color tokens that can be overridden individually in Appearance settings. [`ThemeToken::key`] is the key in settings.json's
/// `theme_overrides.<theme name>` (syntax colors are dotted, e.g. `syntax.keyword`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ThemeToken {
    Bg0,
    Bg1,
    Bg2,
    Bg3,
    Fg0,
    Fg1,
    Fg2,
    Border,
    Ok,
    Warn,
    Err,
    SyntaxKeyword,
    SyntaxFunction,
    SyntaxType,
    SyntaxString,
    SyntaxNumber,
    SyntaxComment,
    SyntaxMacro,
    SyntaxPunctuation,
    ChatStepBg,
    ChatAgentBg,
    ChatUserBg,
}

impl ThemeToken {
    /// All overridable tokens (Appearance settings lay out each group in this order).
    pub const ALL: [ThemeToken; 22] = [
        ThemeToken::Bg0,
        ThemeToken::Bg1,
        ThemeToken::Bg2,
        ThemeToken::Bg3,
        ThemeToken::Border,
        ThemeToken::Fg0,
        ThemeToken::Fg1,
        ThemeToken::Fg2,
        ThemeToken::Ok,
        ThemeToken::Warn,
        ThemeToken::Err,
        ThemeToken::SyntaxKeyword,
        ThemeToken::SyntaxFunction,
        ThemeToken::SyntaxType,
        ThemeToken::SyntaxString,
        ThemeToken::SyntaxNumber,
        ThemeToken::SyntaxComment,
        ThemeToken::SyntaxMacro,
        ThemeToken::SyntaxPunctuation,
        ThemeToken::ChatUserBg,
        ThemeToken::ChatStepBg,
        ThemeToken::ChatAgentBg,
    ];

    /// The key used in settings.json's `theme_overrides.<theme name>`.
    pub fn key(self) -> &'static str {
        match self {
            ThemeToken::Bg0 => "bg0",
            ThemeToken::Bg1 => "bg1",
            ThemeToken::Bg2 => "bg2",
            ThemeToken::Bg3 => "bg3",
            ThemeToken::Fg0 => "fg0",
            ThemeToken::Fg1 => "fg1",
            ThemeToken::Fg2 => "fg2",
            ThemeToken::Border => "border",
            ThemeToken::Ok => "ok",
            ThemeToken::Warn => "warn",
            ThemeToken::Err => "err",
            ThemeToken::SyntaxKeyword => "syntax.keyword",
            ThemeToken::SyntaxFunction => "syntax.function",
            ThemeToken::SyntaxType => "syntax.type",
            ThemeToken::SyntaxString => "syntax.string",
            ThemeToken::SyntaxNumber => "syntax.number",
            ThemeToken::SyntaxComment => "syntax.comment",
            ThemeToken::SyntaxMacro => "syntax.macro",
            ThemeToken::SyntaxPunctuation => "syntax.punctuation",
            ThemeToken::ChatStepBg => "chat_step_bg",
            ThemeToken::ChatAgentBg => "chat_agent_bg",
            ThemeToken::ChatUserBg => "chat_user_bg",
        }
    }

    /// Reverse lookup of [`ThemeToken::key`]. Unknown keys return `None`.
    pub fn from_key(key: &str) -> Option<ThemeToken> {
        ThemeToken::ALL.into_iter().find(|token| token.key() == key)
    }

    /// The color drawn on screen. If a chat token is unset, return the color of the surface drawn instead.
    pub fn effective(self, theme: &Theme) -> Hsla {
        match self {
            ThemeToken::Bg0 => theme.bg0,
            ThemeToken::Bg1 => theme.bg1,
            ThemeToken::Bg2 => theme.bg2,
            ThemeToken::Bg3 => theme.bg3,
            ThemeToken::Fg0 => theme.fg0,
            ThemeToken::Fg1 => theme.fg1,
            ThemeToken::Fg2 => theme.fg2,
            ThemeToken::Border => theme.border,
            ThemeToken::Ok => theme.ok,
            ThemeToken::Warn => theme.warn,
            ThemeToken::Err => theme.err,
            ThemeToken::SyntaxKeyword => theme.syntax.keyword,
            ThemeToken::SyntaxFunction => theme.syntax.function,
            ThemeToken::SyntaxType => theme.syntax.type_,
            ThemeToken::SyntaxString => theme.syntax.string,
            ThemeToken::SyntaxNumber => theme.syntax.number,
            ThemeToken::SyntaxComment => theme.syntax.comment,
            ThemeToken::SyntaxMacro => theme.syntax.macro_,
            ThemeToken::SyntaxPunctuation => theme.syntax.punctuation,
            ThemeToken::ChatStepBg => theme.chat_step_bg.unwrap_or(theme.bg1),
            ThemeToken::ChatAgentBg => theme.chat_agent_bg.unwrap_or(theme.bg1),
            ThemeToken::ChatUserBg => theme.chat_user_bg.unwrap_or(theme.bg2),
        }
    }

    /// Set this token of `theme` to `color` (chat tokens switch to being painted).
    pub fn set(self, theme: &mut Theme, color: Hsla) {
        match self {
            ThemeToken::Bg0 => theme.bg0 = color,
            ThemeToken::Bg1 => theme.bg1 = color,
            ThemeToken::Bg2 => theme.bg2 = color,
            ThemeToken::Bg3 => theme.bg3 = color,
            ThemeToken::Fg0 => theme.fg0 = color,
            ThemeToken::Fg1 => theme.fg1 = color,
            ThemeToken::Fg2 => theme.fg2 = color,
            ThemeToken::Border => theme.border = color,
            ThemeToken::Ok => theme.ok = color,
            ThemeToken::Warn => theme.warn = color,
            ThemeToken::Err => theme.err = color,
            ThemeToken::SyntaxKeyword => theme.syntax.keyword = color,
            ThemeToken::SyntaxFunction => theme.syntax.function = color,
            ThemeToken::SyntaxType => theme.syntax.type_ = color,
            ThemeToken::SyntaxString => theme.syntax.string = color,
            ThemeToken::SyntaxNumber => theme.syntax.number = color,
            ThemeToken::SyntaxComment => theme.syntax.comment = color,
            ThemeToken::SyntaxMacro => theme.syntax.macro_ = color,
            ThemeToken::SyntaxPunctuation => theme.syntax.punctuation = color,
            ThemeToken::ChatStepBg => theme.chat_step_bg = Some(color),
            ThemeToken::ChatAgentBg => theme.chat_agent_bg = Some(color),
            ThemeToken::ChatUserBg => theme.chat_user_bg = Some(color),
        }
    }

    /// Restore only this token of `to` to the value from `from` (chat tokens are copied, including "not painted").
    /// Restoring from the pre-override theme lets [`Self::effective`] give the color shown when this token is reverted.
    pub fn restore(self, from: &Theme, to: &mut Theme) {
        match self {
            ThemeToken::ChatStepBg => to.chat_step_bg = from.chat_step_bg,
            ThemeToken::ChatAgentBg => to.chat_agent_bg = from.chat_agent_bg,
            ThemeToken::ChatUserBg => to.chat_user_bg = from.chat_user_bg,
            token => token.set(to, token.effective(from)),
        }
    }
}

/// Apply settings.json's `theme_overrides.<theme name>` (key → `#rrggbb`) to a theme.
/// Skip unknown keys and unreadable colors (so a hand-editing mistake does not break the whole appearance).
pub fn apply_overrides<'a>(
    theme: &mut Theme,
    overrides: impl IntoIterator<Item = (&'a str, &'a str)>,
) {
    for (key, value) in overrides {
        if let (Some(token), Some(color)) = (ThemeToken::from_key(key), parse_hex(value)) {
            token.set(theme, color);
        }
    }
}

/// Convert Hsla to a `#rrggbb` (opaque) or `#rrggbbaa` (with alpha) string. Used when writing settings.json.
pub fn hex_string(color: Hsla) -> String {
    let rgba = Rgba::from(color);
    let channel = |value: f32| (value.clamp(0.0, 1.0) * 255.0).round() as u8;
    let (red, green, blue, alpha) = (
        channel(rgba.r),
        channel(rgba.g),
        channel(rgba.b),
        channel(rgba.a),
    );
    if alpha == u8::MAX {
        format!("#{red:02x}{green:02x}{blue:02x}")
    } else {
        format!("#{red:02x}{green:02x}{blue:02x}{alpha:02x}")
    }
}

/// Project identity (flows to rail items, pill left edges, etc.). UI-SPEC §1.2 / §2.
/// Color priority: `color` in `.mycoder/settings.json` > manual choice > palette rotation (resolution in M3).
#[derive(Clone, Debug, PartialEq)]
pub struct ProjectIdentity {
    pub color: Hsla,
    pub icon: IconSource,
}

/// Source of the glyph shown for a rail item. Priority: `icon` in `.mycoder/settings.json` > first letter of the project name (UI-SPEC §2).
#[derive(Clone, Debug, PartialEq)]
pub enum IconSource {
    Monogram(char), // the first letter of the project name (e.g. a monogram)
    Emoji(String),
    Image(PathBuf),
}

// ── fixed colors independent of the theme (UI-SPEC §1.1); the same in every theme ──

/// Base color of the editor selection surface (`#7d9bd8`). The actual fill is [`editor_selection`].
pub const EDITOR_SELECTION_BASE: u32 = 0x7d9bd8;
/// Base color of folder icons (`#7d9bd8`). Mixed with bg3 (see [`Theme::folder_icon`]).
pub const FOLDER_ICON_BASE: u32 = 0x7d9bd8;
/// Terracotta for the Claude bullet (⏺) (`#d97757`). Not used outside the bullet (UI-SPEC §1.3).
pub const CLAUDE_BULLET: u32 = 0xd97757;

/// The editor selection surface. Fill with the base `#7d9bd8` at alpha 0.28 (theme-independent).
pub fn editor_selection() -> Hsla {
    hex(EDITOR_SELECTION_BASE).alpha(0.28)
}

/// The Claude bullet color.
pub fn claude_bullet() -> Hsla {
    hex(CLAUDE_BULLET)
}

// ── rotating identity palettes (UI-SPEC §1.2), the second axis independent of themes ──

/// Project color palette (auto-rotating): five vivid colors, red → green → blue → orange → violet.
/// In M13 these moved from low-saturation to vivid to match the titlebar/statusbar tint (Peacock); they show better as surfaces than as lines.
pub const PROJECT_COLOR_HEXES: [u32; 5] = [0xef4444, 0x22c55e, 0x3b82f6, 0xf97316, 0xa855f7];
/// Thread color palette (auto-rotating), independent of project colors.
pub const THREAD_COLOR_HEXES: [u32; 3] = [0x61afef, 0xe5c07b, 0xc678dd];

/// Identity colors offered by the color picker (UI-SPEC §1.2). In M13 changed to **vivid** colors (they look better as filled surfaces).
/// The first five match [`PROJECT_COLOR_HEXES`] (the auto-rotating colors), so rotating colors can also be picked manually.
/// Trade-off: vivid colors come closer to the thread colors (`#61afef` / `#e5c07b` / `#c678dd`) — acceptable because they are used as surfaces, not 2px lines.
/// Arbitrary hex input is an escape hatch that allows colors outside this set (UI-SPEC §1.2).
pub const IDENTITY_PALETTE_HEXES: [u32; 10] = [
    0xef4444, 0x22c55e, 0x3b82f6, 0xf97316,
    0xa855f7, // the five rotating colors (red/green/blue/orange/violet)
    0x06b6d4, // cyan
    0xec4899, // pink
    0xeab308, // yellow
    0x14b8a6, // teal
    0xd946ef, // fuchsia
];

/// The `index`-th project color (cycling through the palette). The lowest-priority source of color (auto-rotation).
pub fn project_color(index: usize) -> Hsla {
    hex(PROJECT_COLOR_HEXES[index % PROJECT_COLOR_HEXES.len()])
}

/// Convert 0xRRGGBB to Hsla (storage holds project colors as u32).
pub fn color_from_hex(value: u32) -> Hsla {
    hex(value)
}

/// Convert Hsla to 0xRRGGBB (the inverse of [`color_from_hex`]; discards alpha). Used when baking into the DB.
pub fn hex_from_color(color: Hsla) -> u32 {
    let rgba = Rgba::from(color);
    let channel = |value: f32| (value.clamp(0.0, 1.0) * 255.0).round() as u32;
    (channel(rgba.r) << 16) | (channel(rgba.g) << 8) | channel(rgba.b)
}

/// The `index`-th thread color (cycling through the palette).
pub fn thread_color(index: usize) -> Hsla {
    hex(THREAD_COLOR_HEXES[index % THREAD_COLOR_HEXES.len()])
}

/// A faint surface tinted with the accent (project / thread color). UI-SPEC §1.2: 16% opacity.
/// Used only for palette selection surfaces and tile selection outlines (allowlist §1.3).
pub fn accent_dim(accent: Hsla) -> Hsla {
    accent.alpha(0.16)
}

// ── internal helpers ──

/// Convert an RGB hex (`0xRRGGBB`) to an opaque [`Hsla`].
fn hex(value: u32) -> Hsla {
    rgb(value).into()
}

/// Linear interpolation between two colors in sRGB space (equivalent to CSS `color-mix(in srgb, a `ratio`, b)`).
/// `ratio` is the proportion of `a`. The result is opaque.
fn mix_srgb(a: Rgba, b: Rgba, ratio: f32) -> Rgba {
    let inverse = 1.0 - ratio;
    Rgba {
        r: a.r * ratio + b.r * inverse,
        g: a.g * ratio + b.g * inverse,
        b: a.b * ratio + b.b * inverse,
        a: 1.0,
    }
}

#[cfg(test)]
mod tests;
