//! Project identity (color / icon) and file-type icons.

use crate::workspace::*;

/// Project appearance read from `.mycoder/settings.json` (M12-11; image icons added 2026-08-30).
#[derive(Default)]
pub(crate) struct ProjectIdentity {
    pub(crate) color: Option<Hsla>,
    /// Emoji icon (drawn as text).
    pub(crate) icon: Option<SharedString>,
    /// Image icon (drawn with `img` on the rail). Both when settings' `icon` is an image path and
    /// when the conventional `.mycoder/icon.png` is auto-detected land here.
    pub(crate) icon_image: Option<PathBuf>,
}

/// Reads `color` ("#rrggbb") and `icon` (emoji or image path, UI-SPEC §3) from `.mycoder/settings.json`.
/// An `icon` is treated as an **image if it points to an existing image file**, otherwise as emoji. Even if settings
/// specify nothing, an existing `.mycoder/icon.png` (the conventional path) makes it an image icon.
pub(crate) fn read_project_identity(root: &Path) -> ProjectIdentity {
    let mut identity = ProjectIdentity::default();
    if let Ok(text) = std::fs::read_to_string(root.join(".mycoder/settings.json")) {
        if let Ok(value) = serde_json::from_str::<serde_json::Value>(&text) {
            identity.color = value
                .get("color")
                .and_then(|color| color.as_str())
                .and_then(parse_hex_color);
            if let Some(icon) = value
                .get("icon")
                .and_then(|icon| icon.as_str())
                .filter(|icon| !icon.is_empty())
            {
                match resolve_icon_image(root, icon) {
                    Some(path) => identity.icon_image = Some(path),
                    None => identity.icon = Some(SharedString::from(icon.to_string())),
                }
            }
        }
    }
    // Conventional path: if nothing is specified, pick up `.mycoder/icon.<ext>` (just placing the file works).
    if identity.icon.is_none() && identity.icon_image.is_none() {
        identity.icon_image = ICON_IMAGE_EXTENSIONS
            .iter()
            .map(|ext| root.join(".mycoder").join(format!("icon.{ext}")))
            .find(|path| path.is_file());
    }
    identity
}

/// Raster extensions drawable with `img()` (decoded by the image crate). SVG is excluded because it uses a different text-color rendering path.
const ICON_IMAGE_EXTENSIONS: [&str; 4] = ["png", "jpg", "jpeg", "webp"];

/// Resolves the settings `icon` string as an image path (relative to the project root).
/// Returns None unless it is an existing raster image file (= treat as emoji).
fn resolve_icon_image(root: &Path, icon: &str) -> Option<PathBuf> {
    let has_image_extension = Path::new(icon)
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| {
            ICON_IMAGE_EXTENSIONS
                .iter()
                .any(|known| known.eq_ignore_ascii_case(ext))
        });
    if !has_image_extension {
        return None;
    }
    let candidate = if Path::new(icon).is_absolute() {
        PathBuf::from(icon)
    } else {
        root.join(icon)
    };
    candidate.is_file().then_some(candidate)
}

/// "#rrggbb" → Hsla.
pub(crate) fn parse_hex_color(hex: &str) -> Option<Hsla> {
    let hex = hex.strip_prefix('#')?;
    if hex.len() != 6 {
        return None;
    }
    let value = u32::from_str_radix(hex, 16).ok()?;
    let r = ((value >> 16) & 0xff) as f32 / 255.0;
    let g = ((value >> 8) & 0xff) as f32 / 255.0;
    let b = (value & 0xff) as f32 / 255.0;
    // RGB → HSL (gpui uses hsla).
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let lightness = (max + min) / 2.0;
    let delta = max - min;
    let saturation = if delta == 0.0 {
        0.0
    } else {
        delta / (1.0 - (2.0 * lightness - 1.0).abs())
    };
    let hue = if delta == 0.0 {
        0.0
    } else if max == r {
        ((g - b) / delta).rem_euclid(6.0) / 6.0
    } else if max == g {
        ((b - r) / delta + 2.0) / 6.0
    } else {
        ((r - g) / delta + 4.0) / 6.0
    };
    Some(gpui::hsla(hue, saturation, lightness, 1.0))
}

/// Whether two colors are nearly the same (compares each HSLA component with a small tolerance). Used for rail color-collision checks.
pub(crate) fn colors_close(a: Hsla, b: Hsla) -> bool {
    const EPSILON: f32 = 0.01;
    (a.h - b.h).abs() < EPSILON
        && (a.s - b.s).abs() < EPSILON
        && (a.l - b.l).abs() < EPSILON
        && (a.a - b.a).abs() < EPSILON
}

/// Icon colors by extension (for identification; reuses the theme's syntax palette = color-based orientation).
fn file_type_color(name: &str, theme: &Theme) -> Hsla {
    let extension = name.rsplit('.').next().unwrap_or("").to_lowercase();
    let syntax = &theme.syntax;
    match lang::language_for_name(name) {
        Some(lang::LanguageId::Rust) => syntax.number,
        Some(lang::LanguageId::Toml | lang::LanguageId::Yaml | lang::LanguageId::Json) => {
            syntax.function
        }
        Some(lang::LanguageId::Markdown) => theme.fg2,
        Some(
            lang::LanguageId::TypeScript | lang::LanguageId::Tsx | lang::LanguageId::JavaScript,
        ) => syntax.type_,
        Some(lang::LanguageId::Python | lang::LanguageId::Go | lang::LanguageId::Bash) => {
            syntax.string
        }
        Some(lang::LanguageId::Html | lang::LanguageId::Css) => syntax.keyword,
        Some(lang::LanguageId::C | lang::LanguageId::Cpp) => syntax.type_,
        // Highlight languages added in O30 keep the default color until dedicated icons are provided.
        Some(
            lang::LanguageId::Java
            | lang::LanguageId::Ruby
            | lang::LanguageId::Php
            | lang::LanguageId::Sql
            | lang::LanguageId::Dockerfile
            | lang::LanguageId::Lua
            | lang::LanguageId::Elixir
            | lang::LanguageId::Zig
            | lang::LanguageId::Make
            | lang::LanguageId::CMake
            | lang::LanguageId::Protobuf
            | lang::LanguageId::GraphQl,
        ) => theme.fg1,
        None if matches!(
            extension.as_str(),
            "png" | "jpg" | "jpeg" | "gif" | "svg" | "webp" | "ico"
        ) =>
        {
            syntax.macro_
        }
        None if matches!(extension.as_str(), "txt" | "log") => theme.fg2,
        None => theme.fg1,
    }
}

/// Gets an SVG icon path from a file name (and whether it is a directory). Language logos = Simple Icons (CC0),
/// folders/generic = Lucide (ISC). Extension detection follows `lang`'s language table; only things identifiable by name
/// (Dockerfile, .git*) are picked up first. Unknown extensions fall back to the generic file icon.
fn file_icon_path(name: &str, is_dir: bool, is_expanded: bool) -> &'static str {
    if is_dir {
        return if is_expanded {
            "icons/folder-open.svg"
        } else {
            "icons/folder.svg"
        };
    }
    let lower = name.to_ascii_lowercase();
    if lower == "dockerfile" || lower.starts_with("dockerfile.") || lower.ends_with(".dockerfile") {
        return "icons/file-docker.svg";
    }
    if lower.starts_with(".git") {
        // .gitignore / .gitattributes / .gitmodules etc. (git files without an extension).
        return "icons/file-git.svg";
    }
    let extension = lower.rsplit('.').next().unwrap_or("");
    match lang::language_for_name(name) {
        Some(lang::LanguageId::Rust) => "icons/file-rust.svg",
        Some(lang::LanguageId::JavaScript) => "icons/file-javascript.svg",
        Some(lang::LanguageId::TypeScript) => "icons/file-typescript.svg",
        Some(lang::LanguageId::Tsx) => "icons/file-tsx.svg",
        Some(lang::LanguageId::Python) => "icons/file-python.svg",
        Some(lang::LanguageId::Go) => "icons/file-go.svg",
        Some(lang::LanguageId::Json) => "icons/file-json.svg",
        Some(lang::LanguageId::Yaml) => "icons/file-yaml.svg",
        Some(lang::LanguageId::Toml) => "icons/file-toml.svg",
        Some(lang::LanguageId::Html) => "icons/file-html.svg",
        Some(lang::LanguageId::Css) => "icons/file-css.svg",
        Some(lang::LanguageId::Markdown) => "icons/file-markdown.svg",
        Some(lang::LanguageId::Bash) => "icons/file-shell.svg",
        Some(lang::LanguageId::C) => "icons/file-c.svg",
        Some(lang::LanguageId::Cpp) => "icons/file-cpp.svg",
        Some(lang::LanguageId::Dockerfile) => "icons/file-docker.svg",
        // Highlight languages added in O30 fall back to the generic file icon until dedicated icons are provided.
        Some(
            lang::LanguageId::Java
            | lang::LanguageId::Ruby
            | lang::LanguageId::Php
            | lang::LanguageId::Sql
            | lang::LanguageId::Lua
            | lang::LanguageId::Elixir
            | lang::LanguageId::Zig
            | lang::LanguageId::Make
            | lang::LanguageId::CMake
            | lang::LanguageId::Protobuf
            | lang::LanguageId::GraphQl,
        ) => "icons/file-generic.svg",
        None if matches!(
            extension,
            "png" | "jpg" | "jpeg" | "gif" | "svg" | "webp" | "ico" | "bmp" | "avif"
        ) =>
        {
            "icons/file-image.svg"
        }
        None if matches!(extension, "txt" | "log" | "text") => "icons/file-text.svg",
        None => "icons/file-generic.svg",
    }
}

/// Explorer file/folder icon (SVG, monochrome mask). Shape distinguishes the type; color is
/// applied subtly via `file_type_color` (folders use the folder color). Placed in a fixed-width slot to align names.
pub(crate) fn file_icon(
    name: &str,
    is_dir: bool,
    is_expanded: bool,
    theme: &Theme,
) -> impl IntoElement {
    let color = if is_dir {
        theme.folder_icon()
    } else {
        file_type_color(name, theme)
    };
    div()
        .flex_none()
        .w(px(16.))
        .flex()
        .items_center()
        .justify_center()
        .child(
            svg()
                .path(file_icon_path(name, is_dir, is_expanded))
                .size(px(14.))
                .text_color(color),
        )
}

/// Larger icon for the icon grid (about twice [`file_icon`]).
pub(crate) fn icon_large(name: &str, is_dir: bool, theme: &Theme) -> impl IntoElement {
    let color = if is_dir {
        theme.folder_icon()
    } else {
        file_type_color(name, theme)
    };
    div().flex().items_center().justify_center().child(
        svg()
            .path(file_icon_path(name, is_dir, false))
            .size(px(30.))
            .text_color(color),
    )
}
