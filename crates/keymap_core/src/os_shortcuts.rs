//! Shortcuts claimed by the OS first (O27, H26). A table to surface, in the ⌘K ⌘S listing, keys
//! that will never reach mycoder (or will clash with an OS feature) even if written in the keymap.
//!
//! Written the same way as the keymap (`ctrl-alt-t`, in the ordering of
//! [`crate::user_keymap::canonical`]). `cmd` means the platform key, which on Linux is Super;
//! Super combinations are treated as OS-owned. The table only covers well-known **default**
//! bindings (GNOME; KDE mostly matches), including ones that can be disabled in OS settings (if
//! disabled, the key does reach us — hence the UI says "may not reach mycoder"). Names such as
//! `terminal_launcher` are looked up by the caller as i18n key `key.os.<name>`.

use crate::user_keymap::canonical;

/// Linux (GNOME defaults; KDE mostly matches).
const LINUX: &[(&str, &str)] = &[
    ("alt-tab", "app_switcher"),
    ("alt-shift-tab", "app_switcher"),
    ("ctrl-alt-t", "terminal_launcher"),
    ("ctrl-alt-delete", "log_out"),
    ("ctrl-alt-up", "workspaces"),
    ("ctrl-alt-down", "workspaces"),
    ("ctrl-alt-left", "workspaces"),
    ("ctrl-alt-right", "workspaces"),
    ("alt-f2", "run_command"),
];

/// If any stroke in `keys` (keymap notation; sequences such as `ctrl-k ctrl-s` are allowed) is
/// claimed by the OS first, return the name of that OS feature. For a sequence, any one stroke
/// being intercepted means the binding does not reach us.
pub fn os_shortcut(keys: &str) -> Option<&'static str> {
    canonical(keys).split_whitespace().find_map(|stroke| {
        if let Some((_, name)) = LINUX.iter().find(|(reserved, _)| *reserved == stroke) {
            return Some(*name);
        }
        // Super combinations belong to the OS (shell / desktop).
        stroke.starts_with("cmd-").then_some("super_key")
    })
}

/// All names in the table (to verify the i18n keys are complete).
pub fn names() -> Vec<&'static str> {
    let mut names: Vec<&'static str> = LINUX
        .iter()
        .map(|(_, name)| *name)
        .chain(["super_key"])
        .collect();
    names.sort_unstable();
    names.dedup();
    names
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{default_keymap_json, parse};

    #[test]
    fn the_table_is_written_the_canonical_way() {
        for (keys, _) in LINUX {
            assert_eq!(canonical(keys), *keys, "normalized for comparison");
        }
    }

    #[test]
    fn reserved_keys_are_found_in_any_spelling_and_in_sequences() {
        assert_eq!(os_shortcut("ctrl-alt-t"), Some("terminal_launcher"));
        assert_eq!(os_shortcut("super-a"), Some("super_key"));
        assert_eq!(os_shortcut("ctrl-shift-p"), None);
        assert_eq!(os_shortcut("alt-tab"), Some("app_switcher"));
        assert_eq!(os_shortcut("ctrl-k alt-tab"), Some("app_switcher"));
    }

    /// Default keymap entries that clash with the OS (the UI shows a ⚠). New ones are caught here.
    #[test]
    fn default_keymap_collides_with_the_os_only_where_known() {
        let sections = parse(&default_keymap_json()).expect("default keymap");
        let mut found: Vec<(String, &str)> = sections
            .iter()
            .flat_map(|section| section.bindings.keys())
            .filter_map(|keys| os_shortcut(keys).map(|name| (keys.clone(), name)))
            .collect();
        found.sort();
        found.dedup();
        // Multiple cursors and thread switching use ctrl-alt combos, which GNOME uses for
        // workspace switching (they reach us if it is disabled).
        let mut expected: Vec<(String, &str)> = [
            ("ctrl-alt-down", "workspaces"),
            ("ctrl-alt-left", "workspaces"),
            ("ctrl-alt-right", "workspaces"),
            ("ctrl-alt-up", "workspaces"),
        ]
        .into_iter()
        .map(|(keys, name)| (keys.to_string(), name))
        .collect();
        expected.sort();
        assert_eq!(found, expected);
    }
}
