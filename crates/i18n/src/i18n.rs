//! UI translations for mycoder: `area.key` strings from the embedded `locales/en.toml`.
//!
//! ARCHITECTURE §6 / UI-SPEC §10 require every UI string to go through [`t!`], and the only
//! bundled locale is `en`. This is a deliberately thin implementation of that boundary:
//! rust-i18n's macros are closed to the `crate::` scope and cannot be layered across
//! ui / editor_view / workspace / agent_panel, so every caller uses `i18n::t!`. A richer
//! backend (fluent-rs for plural forms, say) would replace the body of this crate without
//! changing callers.

use std::collections::HashMap;
use std::sync::LazyLock;

/// Included locale (flattened to `area.key` → string). TOML is embedded at compile time.
static STRINGS: LazyLock<HashMap<String, String>> =
    LazyLock::new(|| parse_or_empty(include_str!("../../../locales/en.toml")));

/// Translate the keys. If not, returns the key itself (the screen will not become empty).
pub fn translate(key: &str) -> String {
    STRINGS.get(key).cloned().unwrap_or_else(|| key.to_string())
}

/// Whether the bundled locale defines `key` (for checking a table key; use [`translate`]
/// to get text).
pub fn has_key(key: &str) -> bool {
    STRINGS.contains_key(key)
}

fn parse_or_empty(text: &str) -> HashMap<String, String> {
    match parse_locale(text) {
        Ok(map) => map,
        Err(error) => {
            // A malformed embedded TOML is a build-time bug the parse tests catch. At
            // runtime keep the app running instead of crashing: an empty map makes t!
            // return key names, and the error still reaches stderr.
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

/// Look up a UI string. `%{name}` placeholders are filled by extra `"name" => value`
/// arguments.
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

    /// The only replacement spelling is `%{name}`. A bare `{name}` shows on screen as-is,
    /// so a test that only matches keys would miss it; this one checks every value.
    #[test]
    fn placeholders_are_written_with_percent() {
        let map = parse_locale(include_str!("../../../locales/en.toml")).expect("en.toml parses");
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
                    "en.toml {key} writes `{{{name}}}` (the correct spelling is `%{{{name}}}`)"
                );
            }
        }
    }

    /// Locale values must not hard-code key symbols: they would not follow a rebind, and
    /// the UI shows the key actually bound. After receiving `%{key}`, the caller inserts
    /// `keymap_core::keystroke_label("ctrl-w")`.
    #[test]
    fn no_mac_key_symbols_in_the_locale() {
        let map = parse_locale(include_str!("../../../locales/en.toml")).expect("en.toml parses");
        for (key, value) in &map {
            assert!(
                !value.contains(['⌘', '⌃', '⌥', '⇧', '⏎', '↵', '⌫']),
                "en.toml {key} hard-codes a mac key symbol (use `%{{key}}` + keystroke_label): {value}"
            );
        }
    }

    #[test]
    fn nested_keys_flatten_to_dotted() {
        let text = "[explorer.context]\nopen = \"Open\"\n";
        let map = parse_locale(text).expect("the test locale parses");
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
