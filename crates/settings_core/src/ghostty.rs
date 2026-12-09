//! Import terminal settings from Ghostty settings (O45/H14).
//!
//! Of the Ghostty settings (`key = value` and `#` are comments), there is a setting with the same meaning in the mycoder terminal.
//! Pick up only:
//! - font (first one of `font-family`, alternate font sequences are not brought)
//! - Size (`font-size`)
//! - Cursor (`cursor-style` and `block_hollow` are `block`)
//! - Color scheme (`theme = name` means the theme file, `light:A,dark:B` means the darker one. No theme
//!   If `palette` / `background` / `foreground` is written, the configuration file itself). The person who reads the color scheme of the terminal
//!   I can only read 6-digit hexadecimal, so I won't bring anything that doesn't have at least one of them (such as only the color name of X11)
//!
//! Scrollback (number of bytes for Ghostty), key, and window settings have different meanings, so they are not included.
//!
//! The settings read by `config-file` are also followed in the same order as Ghostty (after reading the settings, in the order in which they were written).
//! Stack nests at the back). The one read later wins; an empty value resets the item to its default (`font-family`
//! Cancel). No matter where you read it, it will be picked up as the same sequence of lines.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

/// Upper limit on the number of files to follow `config-file` (the loop stops at the visited file).
const MAX_CONFIG_FILES: usize = 32;

/// Things that can be imported (items not found are `None`).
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

/// Location of Ghostty configuration files (in reading order). `ghostty/` of XDG (`$XDG_CONFIG_HOME` or `~/.config`) and
/// A place for macOS apps. The names are new `config.ghostty` and old `config`.
pub fn config_candidates() -> Vec<PathBuf> {
    let mut directories = Vec::new();
    match std::env::var_os("XDG_CONFIG_HOME").filter(|value| !value.is_empty()) {
        Some(xdg) => directories.push(PathBuf::from(xdg).join("ghostty")),
        None => {
            if let Some(home) = paths::home_dir() {
                directories.push(home.join(".config").join("ghostty"));
            }
        }
    }
    directories
        .into_iter()
        .flat_map(|directory| [directory.join("config.ghostty"), directory.join("config")])
        .collect()
}

/// Where to look for the theme name (User Themes → Themes in the app). The user's theme is set
/// `ghostty/themes` next door and XDG (even if the settings are in the macOS app storage, the theme is placed in the XDG).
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

/// Line with `key = value` (excluding comments, blank lines, and lines without `=`). Remove the leading and trailing spaces and `"` from the value.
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

/// Save the value of `config-file` to the file (it doesn't need to be there if it starts with `?`, `~/` is the house, and the relative is next to the written file).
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

/// Settings arranged in order of reading (first `config`, `text`). `config-file`, like Ghostty, reads its settings.
/// After finishing, read in the order written, and load the read settings `config-file` further back. Unable to read/circled
/// Skip the file.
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

/// Pick up from the contents of the settings (`config` = location of the file, `theme_directories` = location to search for the theme).
/// Also read the settings to read with `config-file` (reading order is [`config_files`] - the one read later wins).
pub fn parse(text: &str, config: &Path, theme_directories: &[PathBuf]) -> GhosttyTerminal {
    let files = config_files(text, config);
    let mut imported = GhosttyTerminal::default();
    let mut theme = None;
    for (key, value) in files.iter().flat_map(|(_, text)| config_lines(text)) {
        match key {
            // The first one is the book's font (later rows are alternate fonts). If it is empty, the sequence is canceled (counting starts again from the next line).
            "font-family" => {
                if value.is_empty() {
                    imported.font_family = None;
                } else if imported.font_family.is_none() {
                    imported.font_family = Some(value.to_string());
                }
            }
            // Empty value returns to default (Ghostty convention).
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
    // Prioritize the theme (there are 16 colors. The colors written in the settings usually override some of them). If there is no theme,
    // Since Ghostty's theme and settings have the same format, the settings file that describes the colors itself can be read as a color scheme (readable color
    // Some last file = the one read later wins. The color scheme reader only reads one file).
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

/// Is the terminal color scheme readable by the reader: 6 hexadecimal digits (with or without `#`).
fn readable_color(value: &str) -> bool {
    let hex = value.trim().trim_matches('"').trim_start_matches('#');
    hex.len() == 6 && hex.chars().all(|character| character.is_ascii_hexdigit())
}

/// Is there at least one readable color in the color scheme rows (`palette = N=#rrggbb`, `background`, `foreground`)?
/// `palette` is the same as on the reading side, only 0 to 15 (if the settings are only 16 to 255, the color of the terminal will not change even if it is imported).
fn has_readable_colors(text: &str) -> bool {
    config_lines(text).any(|(key, value)| match key {
        "palette" => value.split_once('=').is_some_and(|(index, color)| {
            index.trim().parse::<usize>().is_ok_and(|index| index < 16) && readable_color(color)
        }),
        "background" | "foreground" => readable_color(value),
        _ => false,
    })
}

/// Save the value of `theme` to the file (`light:A,dark:B` is the darker one, the path remains the same). If not found, `None`.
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
            "\u{6700}\u{521d}\u{306e} 1 \u{3064}"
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
            "\u{7a7a}\u{3067}\u{6570}\u{3048}\u{76f4}\u{3059}"
        );
        let _ = std::fs::remove_dir_all(&directory);
    }

    /// Color scheme: If it is written directly in the settings, that settings file, if `theme = name`, then the theme file (the darker one).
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
            "\u{30c6}\u{30fc}\u{30de}\u{304c}\u{5148}"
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
            "\u{7121}\u{3051}\u{308c}\u{3070}\u{8a2d}\u{5b9a}\u{306e}\u{8272}"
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
            "\u{540d}\u{524d}\u{3060}\u{3051}\u{306e}\u{30c6}\u{30fc}\u{30de}"
        );
        assert!(parse("# \u{7a7a}\n", &config, &[]).is_empty());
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

    /// `config-file` (Review): Read the settings in the order they are written after the settings, and the one read later wins.
    /// (not line position). Relative is next to the written file. `?` does not need to be. Skip the ring. Empty value means that item
    /// Return to default (remove theme with `theme =`, re-count the sequence with `font-family = ""`).
    #[test]
    fn included_config_files_are_read_after_the_config() {
        let directory = scratch("includes");
        let config = directory.join("config");
        let themes = directory.join("themes");
        std::fs::create_dir_all(themes.clone()).unwrap();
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
            "\u{8aad}\u{307f}\u{8fbc}\u{3093}\u{3060}\u{8a2d}\u{5b9a}\u{304c}\u{5f8c}\u{ff08}\u{884c}\u{306e}\u{4f4d}\u{7f6e}\u{3067}\u{306f}\u{306a}\u{3044}\u{ff09}"
        );
        assert_eq!(
            imported.font_family.as_deref(),
            Some("Iosevka"),
            "\u{7a7a}\u{3067}\u{6570}\u{3048}\u{76f4}\u{3057}\u{305f}\u{5f8c}\u{306e}\u{6700}\u{521d}"
        );
        assert_eq!(imported.cursor, Some("bar"));
        assert_eq!(
            imported.color_scheme,
            Some(directory.join("sub").join("colors.conf")),
            "`theme =` \u{3067}\u{5916}\u{308c}\u{3001}\u{8aad}\u{3081}\u{308b}\u{8272}\u{306e}\u{3042}\u{308b}\u{6700}\u{5f8c}\u{306e}\u{30d5}\u{30a1}\u{30a4}\u{30eb}"
        );
        let _ = std::fs::remove_dir_all(&directory);
    }
}
