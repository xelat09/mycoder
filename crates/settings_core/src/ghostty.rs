//! Import terminal settings from Ghostty's config (O45/H14).
//!
//! Of the Ghostty settings (`key = value`, `#` starts a comment), only those with the same
//! meaning in the mycoder terminal are picked up:
//! - font family (the first `font-family`; alternate fonts are not brought over)
//! - size (`font-size`)
//! - cursor (`cursor-style`; `block_hollow` becomes `block`)
//! - color scheme (`theme = name` resolves to the theme file, `light:A,dark:B` picks the dark
//!   one; without a theme, the config file itself when it writes `palette` / `background` /
//!   `foreground`). The terminal's color-scheme reader only reads 6-digit hexadecimal colors,
//!   so a file without at least one of them (e.g. only X11 color names) is not brought over.
//!
//! Scrollback (Ghostty counts bytes), keybindings and window settings mean something different
//! here, so they are not included.
//!
//! Settings pulled in through `config-file` are read in Ghostty's order too: after the config
//! that names them, in the order written, with included files stacked behind. The one read
//! later wins; an empty value resets that item to its default (`font-family =` cancels it).
//! Wherever a setting was read from, it is applied in the same line order.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

/// Upper limit on the number of config files read while following `config-file`.
const MAX_CONFIG_FILES: usize = 32;

/// Terminal settings that can be imported (fields not found in the config are `None`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct GhosttyTerminal {
    pub font_family: Option<String>,
    pub font_size: Option<f32>,
    /// Value of `terminal_cursor` (`block` / `bar` / `underline`).
    pub cursor: Option<&'static str>,
    /// File placed in `terminal_color_scheme`.
    pub color_scheme: Option<PathBuf>,
}

impl GhosttyTerminal {
    pub fn is_empty(&self) -> bool {
        *self == GhosttyTerminal::default()
    }
}

/// Locations of Ghostty's config files, in reading order: `ghostty/` under XDG
/// (`$XDG_CONFIG_HOME` or `~/.config`), the new `config.ghostty` before the old `config`.
pub fn config_candidates() -> Vec<PathBuf> {
    let directory = match std::env::var_os("XDG_CONFIG_HOME").filter(|value| !value.is_empty()) {
        Some(xdg) => PathBuf::from(xdg).join("ghostty"),
        None => match paths::home_dir() {
            Some(home) => home.join(".config").join("ghostty"),
            None => return Vec::new(),
        },
    };
    vec![directory.join("config.ghostty"), directory.join("config")]
}

/// Where to look for a theme name (User Themes → Themes in the app): `themes/` next to the
/// config, the XDG locations, then the Ghostty resources and system directories. The theme is
/// looked up in XDG even when the config itself lives in the macOS app storage.
fn theme_directories(config: &Path) -> Vec<PathBuf> {
    let mut directories = Vec::new();
    if let Some(parent) = config.parent() {
        directories.push(parent.join("themes"));
    }
    for candidate in config_candidates() {
        if let Some(parent) = candidate.parent() {
            let themes = parent.join("themes");
            if !directories.contains(&themes) {
                directories.push(themes);
            }
        }
    }
    if let Some(resources) =
        std::env::var_os("GHOSTTY_RESOURCES_DIR").filter(|value| !value.is_empty())
    {
        directories.push(PathBuf::from(resources).join("themes"));
    }
    directories.push(PathBuf::from("/usr/share/ghostty/themes"));
    directories.push(PathBuf::from("/usr/local/share/ghostty/themes"));
    directories
}

/// Read the first configuration file found and return what can be imported (if not, `None`).
pub fn read() -> Option<(PathBuf, GhosttyTerminal)> {
    let config = config_candidates()
        .into_iter()
        .find(|path| path.is_file())?;
    let text = std::fs::read_to_string(&config).ok()?;
    let imported = parse(&text, &config, &theme_directories(&config));
    Some((config, imported))
}

/// Lines with `key = value` (comments, blank lines and lines without `=` are skipped).
/// Spaces and `"` around the value are trimmed.
fn config_lines(text: &str) -> impl Iterator<Item = (&str, &str)> {
    text.lines().filter_map(|line| {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            return None;
        }
        let (key, value) = line.split_once('=')?;
        Some((key.trim(), value.trim().trim_matches('"').trim()))
    })
}

/// Path written by `config-file`: a leading `?` marks the file optional, `~/` is the home
/// directory, and a relative path is resolved next to the file that wrote it.
fn include_path(value: &str, from: &Path) -> Option<PathBuf> {
    let value = value.strip_prefix('?').unwrap_or(value).trim();
    if value.is_empty() {
        return None;
    }
    if let Some(rest) = value.strip_prefix("~/") {
        return paths::home_dir().map(|home| home.join(rest));
    }
    let path = Path::new(value);
    Some(if path.is_absolute() {
        path.to_path_buf()
    } else {
        from.parent().unwrap_or(Path::new(".")).join(path)
    })
}

/// The config and every file it includes through `config-file`, in reading order (the config
/// first, then includes in the order written, recursively). Cycles are skipped and at most
/// [`MAX_CONFIG_FILES`] files are read; unreadable files are skipped.
fn config_files(text: &str, config: &Path) -> Vec<(PathBuf, String)> {
    let mut files = vec![(config.to_path_buf(), text.to_string())];
    let mut visited: HashSet<PathBuf> = HashSet::from([paths::canonicalize_or_keep(config)]);
    let mut next = 0;
    while next < files.len() && files.len() < MAX_CONFIG_FILES {
        let (from, text) = files[next].clone();
        next += 1;
        for (key, value) in config_lines(&text) {
            if key != "config-file" || files.len() >= MAX_CONFIG_FILES {
                continue;
            }
            let Some(path) = include_path(value, &from) else {
                continue;
            };
            if !visited.insert(paths::canonicalize_or_keep(&path)) {
                continue;
            }
            if let Ok(included) = std::fs::read_to_string(&path) {
                files.push((path, included));
            }
        }
    }
    files
}

/// Import from config text (`config` = the file's location, `theme_directories` = where to look
/// for a named theme). Files pulled in via `config-file` are read too, in [`config_files`] order
/// (the one read later wins).
pub fn parse(text: &str, config: &Path, theme_directories: &[PathBuf]) -> GhosttyTerminal {
    let files = config_files(text, config);
    let mut imported = GhosttyTerminal::default();
    let mut theme = None;
    for (key, value) in files.iter().flat_map(|(_, text)| config_lines(text)) {
        match key {
            // Only the first family is used (later rows are alternate fonts). An empty value
            // cancels the sequence, so counting restarts at the next row.
            "font-family" => {
                if value.is_empty() {
                    imported.font_family = None;
                } else if imported.font_family.is_none() {
                    imported.font_family = Some(value.to_string());
                }
            }
            // An empty value returns to the default (Ghostty convention).
            "font-size" => {
                if value.is_empty() {
                    imported.font_size = None;
                } else if let Ok(size) = value.parse::<f32>() {
                    if size.is_finite() && size > 0.0 {
                        imported.font_size = Some(size);
                    }
                }
            }
            "cursor-style" => {
                imported.cursor = match value {
                    "" => None,
                    "block" | "block_hollow" => Some("block"),
                    "bar" => Some("bar"),
                    "underline" => Some("underline"),
                    _ => imported.cursor,
                };
            }
            "theme" => theme = (!value.is_empty()).then(|| value.to_string()),
            _ => {}
        }
    }
    // Prefer the theme: it defines all 16 colors, while colors written in the config usually
    // override only some of them. Without a usable theme, fall back to the last config file that
    // has readable colors (a Ghostty theme file has the same format as a config, and the
    // color-scheme reader only reads one file - the last one read wins).
    imported.color_scheme = theme
        .and_then(|theme| resolve_theme(&theme, theme_directories))
        .filter(|path| std::fs::read_to_string(path).is_ok_and(|text| has_readable_colors(&text)))
        .or_else(|| {
            files
                .iter()
                .rev()
                .find(|(_, text)| has_readable_colors(text))
                .map(|(path, _)| path.clone())
        });
    imported
}

/// Whether the color-scheme reader can read this color: 6 hexadecimal digits (with or without `#`).
fn readable_color(value: &str) -> bool {
    let hex = value.trim().trim_matches('"').trim_start_matches('#');
    hex.len() == 6 && hex.chars().all(|character| character.is_ascii_hexdigit())
}

/// Whether at least one color row is readable (`palette = N=#rrggbb` with N 0-15, `background`,
/// `foreground`). The reader only uses palette entries 0-15, so a file with only 16-255 would
/// not change the terminal even if imported.
fn has_readable_colors(text: &str) -> bool {
    config_lines(text).any(|(key, value)| match key {
        "palette" => value.split_once('=').is_some_and(|(index, color)| {
            index.trim().parse::<usize>().is_ok_and(|index| index < 16) && readable_color(color)
        }),
        "background" | "foreground" => readable_color(value),
        _ => false,
    })
}

/// Resolve a `theme` value to a file (`light:A,dark:B` prefers the dark one). `None` if not found.
fn resolve_theme(value: &str, theme_directories: &[PathBuf]) -> Option<PathBuf> {
    let name = if value.contains(':') && value.contains(',') {
        value
            .split(',')
            .find_map(|part| part.trim().strip_prefix("dark:"))
            .or_else(|| {
                value
                    .split(',')
                    .find_map(|part| part.trim().strip_prefix("light:"))
            })
            .unwrap_or(value)
            .trim()
    } else {
        value
    };
    let path = Path::new(name);
    if path.is_absolute() {
        return path.is_file().then(|| path.to_path_buf());
    }
    theme_directories
        .iter()
        .map(|directory| directory.join(name))
        .find(|candidate| candidate.is_file())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(tag: &str) -> PathBuf {
        let directory =
            std::env::temp_dir().join(format!("mycoder_ghostty_{tag}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&directory);
        std::fs::create_dir_all(&directory).unwrap();
        directory
    }

    #[test]
    fn terminal_settings_are_picked_from_a_ghostty_config() {
        let directory = scratch("plain");
        let config = directory.join("config");
        let text = "# my ghostty\nfont-family = \"JetBrains Mono\"\nfont-family = Symbols Nerd Font\nfont-size = 14.5\ncursor-style = block_hollow\nscrollback-limit = 10000000\nkeybind = cmd+t=new_tab\n";
        let imported = parse(text, &config, &[]);
        assert_eq!(
            imported.font_family.as_deref(),
            Some("JetBrains Mono"),
            "the first family wins"
        );
        assert_eq!(imported.font_size, Some(14.5));
        assert_eq!(imported.cursor, Some("block"));
        assert_eq!(
            imported.color_scheme, None,
            "I haven't written the color scheme."
        );
        let reset = parse(
            "font-family = Menlo\nfont-family = \"\"\nfont-family = Iosevka\n",
            &config,
            &[],
        );
        assert_eq!(
            reset.font_family.as_deref(),
            Some("Iosevka"),
            "an empty value restarts the count"
        );
        let _ = std::fs::remove_dir_all(&directory);
    }

    /// Color scheme: written directly in the config → the config file itself; `theme = name` → the theme file (the dark one).
    #[test]
    fn colors_come_from_the_config_itself_or_the_named_theme() {
        let directory = scratch("colors");
        let config = directory.join("config");
        let inline = parse("background = #1d1f21\npalette = 0=#000000\n", &config, &[]);
        assert_eq!(inline.color_scheme.as_deref(), Some(config.as_path()));

        let themes = directory.join("themes");
        std::fs::create_dir_all(&themes).unwrap();
        std::fs::write(themes.join("Dracula"), "background = #282a36\n").unwrap();
        let named = parse("theme = Dracula\n", &config, std::slice::from_ref(&themes));
        assert_eq!(named.color_scheme, Some(themes.join("Dracula")));
        let paired = parse(
            "theme = light:Missing,dark:Dracula\n",
            &config,
            std::slice::from_ref(&themes),
        );
        assert_eq!(
            paired.color_scheme,
            Some(themes.join("Dracula")),
            "The dark one"
        );
        let both = parse(
            "theme = Dracula\nbackground = #000000\n",
            &config,
            std::slice::from_ref(&themes),
        );
        assert_eq!(
            both.color_scheme,
            Some(themes.join("Dracula")),
            "the theme wins"
        );
        let missing = parse("theme = Nowhere\n", &config, std::slice::from_ref(&themes));
        assert_eq!(
            missing.color_scheme, None,
            "We won't bring in names we can't find."
        );
        let fallback = parse(
            "theme = Nowhere\nbackground = #000000\n",
            &config,
            std::slice::from_ref(&themes),
        );
        assert_eq!(
            fallback.color_scheme.as_deref(),
            Some(config.as_path()),
            "colors from the config when the theme is missing"
        );
        // I can't read the X11 color name setting/theme, so I don't bring it in (I'll bring it in if it has one hexadecimal number).
        assert_eq!(
            parse("background = black\nforeground = white\n", &config, &[]).color_scheme,
            None
        );
        assert_eq!(
            parse("background = black\npalette = 1=#cc6666\n", &config, &[])
                .color_scheme
                .as_deref(),
            Some(config.as_path())
        );
        std::fs::write(themes.join("Named"), "background = black\n").unwrap();
        assert_eq!(
            parse("theme = Named\n", &config, &[themes]).color_scheme,
            None,
            "a theme that is only a name (no readable colors)"
        );
        assert!(parse("# empty\n", &config, &[]).is_empty());
        // The reader only reads 0 to 15 of the palette (if only 16 to 255 is imported, the color will not change).
        assert_eq!(
            parse(
                "palette = 16=#ffffff\npalette = 255=#000000\n",
                &config,
                &[]
            )
            .color_scheme,
            None
        );
        assert_eq!(
            parse("palette = 15=#ffffff\n", &config, &[])
                .color_scheme
                .as_deref(),
            Some(config.as_path())
        );
        let _ = std::fs::remove_dir_all(&directory);
    }

    /// `config-file` (review): settings are read after the config, in the order written, and the one read later wins
    /// (not line position). A relative path is next to the file that wrote it, and `?` is optional. Cycles are skipped.
    /// An empty value returns that item to its default (`theme =` removes the theme, `font-family = ""` re-counts the sequence).
    #[test]
    fn included_config_files_are_read_after_the_config() {
        let directory = scratch("includes");
        let config = directory.join("config");
        let themes = directory.join("themes");
        std::fs::create_dir_all(&themes).unwrap();
        std::fs::create_dir_all(directory.join("sub")).unwrap();
        std::fs::write(themes.join("Dracula"), "background = #282a36\n").unwrap();
        std::fs::write(
            directory.join("fonts.conf"),
            "font-size = 16\nfont-family = \"\"\nfont-family = Iosevka\nconfig-file = config\n",
        )
        .unwrap();
        std::fs::write(
            directory.join("sub/colors.conf"),
            "background = #101010\npalette = 1=#cc6666\ntheme =\nconfig-file = ../fonts.conf\n",
        )
        .unwrap();
        let text = "font-family = Menlo\nconfig-file = fonts.conf\nconfig-file = ?missing.conf\nconfig-file = sub/colors.conf\nfont-size = 12\ncursor-style = bar\ntheme = Dracula\n";
        std::fs::write(&config, text).unwrap();
        let imported = parse(text, &config, std::slice::from_ref(&themes));
        assert_eq!(
            imported.font_size,
            Some(16.0),
            "included settings come later (not line position)"
        );
        assert_eq!(
            imported.font_family.as_deref(),
            Some("Iosevka"),
            "the first family after the reset"
        );
        assert_eq!(imported.cursor, Some("bar"));
        assert_eq!(
            imported.color_scheme,
            Some(directory.join("sub").join("colors.conf")),
            "`theme =` cleared it; the last file with readable colors"
        );
        let _ = std::fs::remove_dir_all(&directory);
    }
}
