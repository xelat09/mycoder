//! i18n — Translation platform for mycoder.
//!
//! Implement the discipline of ARCHITECTURE §6 / UI-SPEC §10: **All UI strings go through [`t!`]**,
//! The key is `area.key`, and the included locale is one of `en` (Japanese UI will be abolished on 2026-11-26.
//! Language settings and OS automatic selection are also deleted. Past multilingual support is available in docs/comet.
//! See english-only-ui change).
//!
//! Implementation note: rust-i18n has macros closed to the `crate::` scope, and layered multiple crates.
//! It doesn't match the configuration (ui / editor_view / workspace / agent_panel each use `t!`).
//! Therefore, according to "Libraries can be replaced as long as `t!` boundaries are respected" (ARCHITECTURE §6),
//! Made a thin implementation that can be uniformly called with `i18n::t!` from within the workspace. If you need advanced plural forms etc.
//! Replace with fluent-rs etc. in this crate (the caller remains unchanged).

use std::collections::HashMap;
use std::sync::LazyLock;

/// Included locale (flattened to `area.key` → string). TOML is embedded at compile time.
static STRINGS: LazyLock<HashMap<String, String>> =
    LazyLock::new(|| parse_or_empty(include_str!("../../../locales/en.toml")));

/// Translate the keys. If not, returns the key itself (the screen will not become empty).
pub fn translate(key: &str) -> String {
    STRINGS.get(key).cloned().unwrap_or_else(|| key.to_string())
}

/// Is the key in the bundled locale (to check the existence of the auxiliary table; use [`translate`] for translation).
pub fn has_key(key: &str) -> bool {
    STRINGS.contains_key(key)
}

fn parse_or_empty(text: &str) -> HashMap<String, String> {
    match parse_locale(text) {
        Ok(map) => map,
        Err(error) => {
            // Detect corruption in embedded TOML with parse tests. At runtime, save to an empty map,
            // t! returns the key name (screen breaks but doesn't fall). Don't shut up and crush it, just leave it on standard error.
            eprintln!("i18n: Failed to parse locale TOML (replaced by key name): {error}");
            HashMap::new()
        }
    }
}

fn parse_locale(text: &str) -> Result<HashMap<String, String>, toml::de::Error> {
    let root: toml::Value = toml::from_str(text)?;
    let mut flattened = HashMap::new();
    flatten("", &root, &mut flattened);
    Ok(flattened)
}

/// Flatten the nested TOML map into a dot join of `area.key`. Only scalars are used for leaves.
/// (TOML table keys are always strings, unlike YAML's, so nothing is skipped on the key side.)
fn flatten(prefix: &str, value: &toml::Value, out: &mut HashMap<String, String>) {
    match value {
        toml::Value::Table(map) => {
            for (segment, child) in map {
                let key = if prefix.is_empty() {
                    segment.clone()
                } else {
                    format!("{prefix}.{segment}")
                };
                flatten(&key, child, out);
            }
        }
        toml::Value::String(text) => {
            out.insert(prefix.to_string(), text.clone());
        }
        toml::Value::Integer(number) => {
            out.insert(prefix.to_string(), number.to_string());
        }
        toml::Value::Float(number) => {
            out.insert(prefix.to_string(), number.to_string());
        }
        toml::Value::Boolean(flag) => {
            out.insert(prefix.to_string(), flag.to_string());
        }
        _ => {}
    }
}

/// Pull the UI string. Replace `t!("\u{9818}\u{57df}.\u{30ad}\u{30fc}")` or `%{name}` with `t!("\u{9818}\u{57df}.\u{30ad}\u{30fc}", "\u{540d}\u{524d}" => value)`.
///
/// ```
/// assert_eq!(i18n::t!("app.name"), "mycoder");
/// ```
#[macro_export]
macro_rules! t {
    ($key:expr $(,)?) => {
        $crate::translate($key)
    };
    ($key:expr, $($name:literal => $value:expr),+ $(,)?) => {{
        let mut translated = $crate::translate($key);
        $(
            translated = translated.replace(
                ::std::concat!("%{", $name, "}"),
                &::std::string::ToString::to_string(&$value),
            );
        )+
        translated
    }};
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn en_locale_parses() {
        assert!(parse_locale(include_str!("../../../locales/en.toml")).is_ok());
    }

    /// The only replacement spelling is `%{name}`. The `{name}` that dropped `%` appears on the UI as is,
    /// Since it bypasses the test that only looks at key matches, I play it as a way to write the value.
    #[test]
    fn placeholders_are_written_with_percent() {
        let map = parse_locale(include_str!("../../../locales/en.toml")).expect("Can be analyzed");
        for (key, value) in &map {
            let bytes: Vec<char> = value.chars().collect();
            for (index, character) in bytes.iter().enumerate() {
                if *character != '{' || (index > 0 && bytes[index - 1] == '%') {
                    continue;
                }
                let name: String = bytes[index + 1..]
                    .iter()
                    .take_while(|candidate| **candidate != '}')
                    .collect();
                assert!(
                    name.is_empty()
                        || !name
                            .chars()
                            .all(|candidate| candidate.is_ascii_lowercase() || candidate == '_'),
                    "en.toml \u{306e} {key} \u{304c} `{{{name}}}` \u{3092}\u{66f8}\u{3044}\u{3066}\u{3044}\u{308b}\u{ff08}`%{{{name}}}` \u{304c}\u{6b63}\u{3057}\u{3044}\u{7db4}\u{308a}\u{ff09}"
                );
            }
        }
    }

    /// Do not write mac key symbols directly into locale. It will appear on Windows/Linux as is, so
    /// After receiving `%{key}`, the caller inserts `keymap_core::keystroke_label("cmd-w")`
    /// (WINDOWS-PORT.md "mac symbol buried in locale", 2026-10-19).
    #[test]
    fn no_mac_key_symbols_in_the_locale() {
        let map = parse_locale(include_str!("../../../locales/en.toml")).expect("Can be analyzed");
        for (key, value) in &map {
            assert!(
                !value.contains(['⌘', '⌃', '⌥', '⇧', '⏎', '↵', '⌫']),
                "en.toml \u{306e} {key} \u{306b} mac \u{306e}\u{30ad}\u{30fc}\u{8a18}\u{53f7}\u{304c}\u{76f4}\u{66f8}\u{304d}\u{3055}\u{308c}\u{3066}\u{3044}\u{308b}\u{ff08}`%{{key}}` + keystroke_label \u{3067}\u{5dee}\u{3057}\u{8fbc}\u{3080}\u{ff09}: {value}"
            );
        }
    }

    #[test]
    fn nested_keys_flatten_to_dotted() {
        let text = "[explorer.context]\nopen = \"Open\"\n";
        let map = parse_locale(text).expect("Can be analyzed");
        assert_eq!(
            map.get("explorer.context.open").map(String::as_str),
            Some("Open")
        );
    }

    #[test]
    fn translate_returns_english_and_falls_back_to_the_key() {
        assert_eq!(translate("app.name"), "mycoder");
        assert_eq!(t!("app.name"), "mycoder");

        // Unknown keys return the key itself (screen does not become empty)
        assert_eq!(translate("nope.missing"), "nope.missing");
        assert!(!has_key("nope.missing"));
        assert!(has_key("app.name"));

        // Interpolation arm: replace %{a} in unknown key (=key itself)
        assert_eq!(t!("x %{a}", "a" => 1), "x 1");
    }
}
