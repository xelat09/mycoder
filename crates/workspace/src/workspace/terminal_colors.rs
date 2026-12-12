//! Reading terminal color schemes (O25/C11). Reads the file at the path in `terminal_color_scheme` (settings.json)
//! and extracts the ANSI 16 colors plus text/background colors into [`terminal_view::TerminalColors`].
//!
//! Four formats are supported, distinguished by content rather than extension:
//! - **iTerm2 `.itermcolors`** (plist XML): `Ansi 0 Color` through `Ansi 15 Color`, `Background Color`,
//!   `Foreground Color` (components are real numbers from 0 to 1)
//! - **Windows Terminal scheme** (JSON starting with `{`): `black` through `brightWhite` (purple is `purple` /
//!   `magenta`), `background`, `foreground`. If the whole settings.json is passed, use the first `schemes` entry
//! - **Warp theme** (YAML with `terminal_colors:` at top level): `black` through `white`, `background`, and
//!   `foreground` under `terminal_colors` `normal` / `bright`. Gradients (`top` / `bottom`, `left` / `right`) use
//!   the first color
//! - **Ghostty theme** (`key = value`): `palette = 0=#1d1f21`, `background`, `foreground`
//!
//! Only colors are read. The cursor color is not imported (the caret uses the project identity color, UI-SPEC).

use crate::workspace::*;
use terminal_view::TerminalColors;

type Rgb = (u8, u8, u8);

/// Keys of a Windows Terminal scheme (in ANSI number order). `purple` is canonical, but `magenta` is accepted too.
const WINDOWS_TERMINAL_KEYS: [(&str, &str); 16] = [
    ("black", "black"),
    ("red", "red"),
    ("green", "green"),
    ("yellow", "yellow"),
    ("blue", "blue"),
    ("purple", "magenta"),
    ("cyan", "cyan"),
    ("white", "white"),
    ("brightBlack", "brightBlack"),
    ("brightRed", "brightRed"),
    ("brightGreen", "brightGreen"),
    ("brightYellow", "brightYellow"),
    ("brightBlue", "brightBlue"),
    ("brightPurple", "brightMagenta"),
    ("brightCyan", "brightCyan"),
    ("brightWhite", "brightWhite"),
];

/// ANSI names in a Warp theme (inside `normal` and `bright`, in number order).
const WARP_NAMES: [&str; 8] = [
    "black", "red", "green", "yellow", "blue", "magenta", "cyan", "white",
];

/// Read a color scheme file. Errors if not a single color can be read (never silently falls back to defaults on a format mismatch).
pub(crate) fn parse_color_scheme(text: &str) -> anyhow::Result<TerminalColors> {
    let head = text.trim_start();
    let colors = if head.starts_with("<?xml") || head.starts_with("<plist") {
        parse_itermcolors(text)
    } else if head.starts_with('{') {
        parse_windows_terminal(text)?
    } else if text
        .lines()
        .any(|line| line.starts_with("terminal_colors:"))
    {
        parse_warp(text)?
    } else {
        parse_ghostty(text)
    };
    if colors == TerminalColors::default() {
        anyhow::bail!("no colors could be read (check that it is a Ghostty / Windows Terminal / iTerm2 / Warp color scheme file)");
    }
    Ok(colors)
}

/// Read from the configured path (empty = default). Unreadable or wrong-format files become defaults, with the reason logged (the terminal still opens).
pub(crate) fn load_color_scheme(path: &str) -> TerminalColors {
    let path = path.trim();
    if path.is_empty() {
        return TerminalColors::default();
    }
    let expanded = match path.strip_prefix("~/") {
        Some(rest) => paths::home_dir()
            .map(|home| home.join(rest))
            .unwrap_or_else(|| PathBuf::from(path)),
        None => PathBuf::from(path),
    };
    let loaded = std::fs::read_to_string(&expanded)
        .map_err(anyhow::Error::from)
        .and_then(|text| parse_color_scheme(&text));
    match loaded {
        Ok(colors) => colors,
        Err(error) => {
            eprintln!(
                "cannot read terminal colors (keeping defaults): {}: {error:#}",
                expanded.display()
            );
            TerminalColors::default()
        }
    }
}

/// `#1d1f21` / `1d1f21` (six hexadecimal digits).
fn hex_color(value: &str) -> Option<Rgb> {
    let hex = value.trim().trim_matches('"').trim_start_matches('#');
    if hex.len() != 6 || !hex.chars().all(|character| character.is_ascii_hexdigit()) {
        return None;
    }
    let channel = |range: std::ops::Range<usize>| u8::from_str_radix(&hex[range], 16).ok();
    Some((channel(0..2)?, channel(2..4)?, channel(4..6)?))
}

fn parse_ghostty(text: &str) -> TerminalColors {
    let mut colors = TerminalColors::default();
    for line in text.lines() {
        let line = line.trim();
        // Lines starting with `#` are comments (the `#` in a color value only appears to the right of `=`).
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        match key.trim() {
            "palette" => {
                let Some((index, color)) = value.split_once('=') else {
                    continue;
                };
                let index = index
                    .trim()
                    .parse::<usize>()
                    .ok()
                    .filter(|index| *index < 16);
                if let (Some(index), Some(color)) = (index, hex_color(color)) {
                    colors.palette[index] = Some(color);
                }
            }
            "background" => colors.background = hex_color(value).or(colors.background),
            "foreground" => colors.foreground = hex_color(value).or(colors.foreground),
            _ => {}
        }
    }
    colors
}

fn parse_windows_terminal(text: &str) -> anyhow::Result<TerminalColors> {
    let value: serde_json::Value = serde_json::from_str(text)?;
    // If the whole settings.json is passed, read the first `schemes` entry.
    let scheme = match value.get("schemes").and_then(serde_json::Value::as_array) {
        Some(schemes) => schemes
            .first()
            .cloned()
            .ok_or_else(|| anyhow::anyhow!("schemes is empty"))?,
        None => value,
    };
    let color = |key: &str| {
        scheme
            .get(key)
            .and_then(serde_json::Value::as_str)
            .and_then(hex_color)
    };
    let mut colors = TerminalColors::default();
    for (index, (key, alternative)) in WINDOWS_TERMINAL_KEYS.iter().enumerate() {
        colors.palette[index] = color(key).or_else(|| color(alternative));
    }
    colors.background = color("background");
    colors.foreground = color("foreground");
    Ok(colors)
}

fn parse_warp(text: &str) -> anyhow::Result<TerminalColors> {
    // YAML into serde_json::Value: serde-saphyr has no dynamic Value type of its own, and JSON's
    // map/string shape covers everything Warp themes use.
    let theme: serde_json::Value = serde_saphyr::from_str(text)?;
    let terminal = theme.get("terminal_colors");
    let mut colors = TerminalColors::default();
    for (offset, group) in [(0, "normal"), (8, "bright")] {
        for (index, name) in WARP_NAMES.iter().enumerate() {
            colors.palette[offset + index] = terminal
                .and_then(|terminal| terminal.get(group))
                .and_then(|group| group.get(name))
                .and_then(warp_color);
        }
    }
    colors.background = theme.get("background").and_then(warp_color);
    colors.foreground = theme.get("foreground").and_then(warp_color);
    Ok(colors)
}

/// A Warp color (`'#rrggbb'`). Gradients use the first color (`top` or `left`).
fn warp_color(value: &serde_json::Value) -> Option<Rgb> {
    match value {
        serde_json::Value::String(text) => hex_color(text),
        serde_json::Value::Object(_) => ["top", "left"]
            .into_iter()
            .find_map(|key| value.get(key))
            .and_then(warp_color),
        _ => None,
    }
}

fn parse_itermcolors(text: &str) -> TerminalColors {
    let mut colors = TerminalColors::default();
    for (index, color) in colors.palette.iter_mut().enumerate() {
        *color = itermcolors_entry(text, &format!("Ansi {index} Color"));
    }
    colors.background = itermcolors_entry(text, "Background Color");
    colors.foreground = itermcolors_entry(text, "Foreground Color");
    colors
}

/// Read `Red / Green / Blue Component` (0..1) from the `<dict>…</dict>` immediately after `<key>{name}</key>`.
fn itermcolors_entry(text: &str, name: &str) -> Option<Rgb> {
    let key = format!("<key>{name}</key>");
    let after = &text[text.find(&key)? + key.len()..];
    let body = &after[after.find("<dict>")?..];
    let body = &body[..body.find("</dict>")?];
    let component = |component: &str| -> Option<u8> {
        let key = format!("<key>{component} Component</key>");
        let rest = &body[body.find(&key)? + key.len()..];
        let open = rest.find('>')? + 1;
        let close = rest.find("</")?;
        let value: f32 = rest.get(open..close)?.trim().parse().ok()?;
        Some((value.clamp(0.0, 1.0) * 255.0).round() as u8)
    };
    Some((component("Red")?, component("Green")?, component("Blue")?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ghostty_themes_are_read() {
        let colors = parse_color_scheme(
            "# Tomorrow Night\npalette = 0=#1d1f21\npalette = 9=cc6666\npalette = 200=#ffffff\nbackground = 1d1f21\nforeground = #c5c8c6\ncursor-color = #ffffff\n",
        )
        .unwrap();
        assert_eq!(colors.palette[0], Some((0x1d, 0x1f, 0x21)));
        assert_eq!(colors.palette[9], Some((0xcc, 0x66, 0x66)));
        assert_eq!(colors.palette[1], None, "unwritten indices stay at default");
        assert_eq!(colors.background, Some((0x1d, 0x1f, 0x21)));
        assert_eq!(colors.foreground, Some((0xc5, 0xc8, 0xc6)));
    }

    #[test]
    fn windows_terminal_schemes_are_read() {
        let scheme = r##"{ "name": "Campbell", "black": "#0C0C0C", "purple": "#881798",
            "brightMagenta": "#B4009E", "background": "#0C0C0C", "foreground": "#CCCCCC" }"##;
        let colors = parse_color_scheme(scheme).unwrap();
        assert_eq!(colors.palette[0], Some((0x0c, 0x0c, 0x0c)));
        assert_eq!(
            colors.palette[5],
            Some((0x88, 0x17, 0x98)),
            "purple is read from `purple`"
        );
        assert_eq!(
            colors.palette[13],
            Some((0xb4, 0x00, 0x9e)),
            "`magenta` is also read"
        );
        assert_eq!(colors.foreground, Some((0xcc, 0xcc, 0xcc)));
        let settings = format!(r#"{{ "profiles": {{}}, "schemes": [{scheme}] }}"#);
        assert_eq!(
            parse_color_scheme(&settings).unwrap(),
            colors,
            "works with the whole settings.json too"
        );
    }

    #[test]
    fn itermcolors_are_read() {
        let plist = r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0">
<dict>
	<key>Ansi 1 Color</key>
	<dict>
		<key>Alpha Component</key>
		<real>1</real>
		<key>Blue Component</key>
		<real>0.4</real>
		<key>Color Space</key>
		<string>sRGB</string>
		<key>Green Component</key>
		<real>0.4</real>
		<key>Red Component</key>
		<real>0.8</real>
	</dict>
	<key>Background Color</key>
	<dict>
		<key>Blue Component</key>
		<real>0</real>
		<key>Green Component</key>
		<real>0</real>
		<key>Red Component</key>
		<integer>1</integer>
	</dict>
</dict>
</plist>"#;
        let colors = parse_color_scheme(plist).unwrap();
        assert_eq!(colors.palette[1], Some((204, 102, 102)));
        assert_eq!(colors.background, Some((255, 0, 0)));
        assert_eq!(colors.palette[0], None);
    }

    #[test]
    fn warp_themes_are_read() {
        let theme = "# Solarized Dark\nname: Solarized Dark\naccent: '#268bd2'\nbackground: '#002b36'\ndetails: darker\nforeground: '#839496'\nterminal_colors:\n  bright:\n    black: '#002b36'\n    magenta: \"#6c71c4\"\n  normal:\n    black: '#073642' # \u{9ed2}\n    red: '#dc322f'\n    white: '#eee8d5'\n";
        let colors = parse_color_scheme(theme).unwrap();
        assert_eq!(colors.palette[0], Some((0x07, 0x36, 0x42)));
        assert_eq!(colors.palette[1], Some((0xdc, 0x32, 0x2f)));
        assert_eq!(colors.palette[7], Some((0xee, 0xe8, 0xd5)));
        assert_eq!(
            colors.palette[8],
            Some((0x00, 0x2b, 0x36)),
            "bright starts at index 8"
        );
        assert_eq!(colors.palette[13], Some((0x6c, 0x71, 0xc4)));
        assert_eq!(colors.palette[2], None, "unwritten colors stay at default");
        assert_eq!(colors.background, Some((0x00, 0x2b, 0x36)));
        assert_eq!(colors.foreground, Some((0x83, 0x94, 0x96)));
        let gradient = "background:\n  top: '#474747'\n  bottom: '#000000'\nterminal_colors:\n  normal:\n    red: '#ff0000'\n";
        assert_eq!(
            parse_color_scheme(gradient).unwrap().background,
            Some((0x47, 0x47, 0x47)),
            "gradients use the first color"
        );
    }

    #[test]
    fn files_without_colors_are_refused() {
        assert!(parse_color_scheme("font-size = 14\n").is_err());
        assert!(parse_color_scheme("terminal_colors:\n  normal: {}\n").is_err());
        assert!(parse_color_scheme("terminal_colors:\n  normal: [\n").is_err());
        assert!(parse_color_scheme("{ \"name\": \"x\" }").is_err());
        assert!(parse_color_scheme("{ broken").is_err());
        assert_eq!(load_color_scheme(""), TerminalColors::default());
        assert_eq!(
            load_color_scheme("/definitely/not/here.itermcolors"),
            TerminalColors::default(),
            "unreadable means default"
        );
    }
}
