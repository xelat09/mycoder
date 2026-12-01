//! Shortcuts claimed by the OS first (O27, H26). A table to surface, in the ⌘K ⌘S listing, keys
//! that will never reach mycoder (or will clash with an OS feature) even if written in the keymap.
//!
//! Written the same way as the keymap (`cmd-shift-3`, in the ordering of
//! [`crate::user_keymap::canonical`]). `cmd` means the platform key (mac = ⌘, Windows = ⊞, Linux =
//! Super). The table only covers well-known **default** bindings, including ones that can be
//! disabled in OS settings (if disabled, the key does reach us — hence the UI says "may not reach
//! mycoder"). Names such as `spotlight` are looked up by the caller as i18n key `key.os.<name>`.

use crate::user_keymap::canonical;
use crate::KeymapPlatform;

/// macOS (defaults from System Settings › Keyboard › Keyboard Shortcuts).
const MAC: &[(&str, &str)] = &[
    ("cmd-space", "spotlight"),
    ("cmd-alt-space", "spotlight"),
    ("ctrl-space", "input_source"),
    ("ctrl-alt-space", "input_source"),
    ("cmd-ctrl-space", "character_viewer"),
    ("cmd-tab", "app_switcher"),
    ("cmd-shift-tab", "app_switcher"),
    ("cmd-`", "window_cycle"),
    ("cmd-shift-3", "screenshot"),
    ("cmd-shift-4", "screenshot"),
    ("cmd-shift-5", "screenshot"),
    ("cmd-ctrl-shift-3", "screenshot"),
    ("cmd-ctrl-shift-4", "screenshot"),
    ("ctrl-up", "mission_control"),
    ("ctrl-down", "mission_control"),
    ("ctrl-left", "spaces"),
    ("ctrl-right", "spaces"),
    ("cmd-alt-escape", "force_quit"),
    ("cmd-ctrl-q", "lock_screen"),
    ("cmd-alt-d", "dock"),
];

/// Windows. ⊞ combinations (`cmd-…`) are all treated separately as OS-owned. Alt+F4 is not listed
/// (mycoder uses it with the same meaning as the OS: quit).
const WINDOWS: &[(&str, &str)] = &[
    ("alt-tab", "app_switcher"),
    ("alt-shift-tab", "app_switcher"),
    ("ctrl-alt-delete", "secure_attention"),
    ("ctrl-shift-escape", "task_manager"),
    ("ctrl-escape", "start_menu"),
    ("alt-space", "window_menu"),
];

/// Linux (GNOME defaults; KDE mostly matches). Super combinations (`cmd-…`) are all treated
/// separately as OS-owned.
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

/// OS distinction (keymap notation is shared by Windows and Linux, but the keys claimed by the OS
/// differ).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Os {
    MacOs,
    Windows,
    Linux,
}

impl Os {
    pub fn current() -> Os {
        Os::Linux
    }

    /// Keymap notation for this OS.
    pub fn keymap_platform(self) -> KeymapPlatform {
        match self {
            Os::MacOs => KeymapPlatform::MacOs,
            Os::Windows | Os::Linux => KeymapPlatform::Windows,
        }
    }
}

/// If any stroke in `keys` (keymap notation; sequences such as `cmd-k cmd-s` are allowed) is
/// claimed by the OS first, return the name of that OS feature. For a sequence, any one stroke
/// being intercepted means the binding does not reach us.
pub fn os_shortcut(os: Os, keys: &str) -> Option<&'static str> {
    let table = match os {
        Os::MacOs => MAC,
        Os::Windows => WINDOWS,
        Os::Linux => LINUX,
    };
    canonical(keys).split_whitespace().find_map(|stroke| {
        if let Some((_, name)) = table.iter().find(|(reserved, _)| *reserved == stroke) {
            return Some(*name);
        }
        // Windows ⊞ and Linux Super combinations belong to the OS (shell).
        match os {
            Os::Windows if stroke.starts_with("cmd-") => Some("windows_key"),
            Os::Linux if stroke.starts_with("cmd-") => Some("super_key"),
            _ => None,
        }
    })
}

/// All names in the tables (to verify the i18n keys are complete).
pub fn names() -> Vec<&'static str> {
    let mut names: Vec<&'static str> = MAC
        .iter()
        .chain(WINDOWS)
        .chain(LINUX)
        .map(|(_, name)| *name)
        .chain(["windows_key", "super_key"])
        .collect();
    names.sort_unstable();
    names.dedup();
    names
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_tables_are_written_the_canonical_way() {
        for (keys, _) in MAC.iter().chain(WINDOWS).chain(LINUX) {
            assert_eq!(canonical(keys), *keys, "normalized for comparison");
        }
    }

    #[test]
    fn reserved_keys_are_found_in_any_spelling_and_in_sequences() {
        assert_eq!(os_shortcut(Os::MacOs, "cmd-space"), Some("spotlight"));
        assert_eq!(os_shortcut(Os::MacOs, "shift-cmd-3"), Some("screenshot"));
        assert_eq!(
            os_shortcut(Os::MacOs, "cmd-k ctrl-space"),
            Some("input_source")
        );
        assert_eq!(os_shortcut(Os::MacOs, "cmd-shift-p"), None);
        assert_eq!(os_shortcut(Os::Windows, "win-d"), Some("windows_key"));
        assert_eq!(os_shortcut(Os::Windows, "alt-tab"), Some("app_switcher"));
        assert_eq!(os_shortcut(Os::Windows, "ctrl-shift-p"), None);
        assert_eq!(
            os_shortcut(Os::Linux, "ctrl-alt-t"),
            Some("terminal_launcher")
        );
        assert_eq!(os_shortcut(Os::Linux, "super-a"), Some("super_key"));
    }

    /// Default keymap entries that clash with the OS (awaiting user decision; the UI shows a ⚠).
    /// New ones will be caught here.
    #[test]
    fn default_keymaps_collide_with_the_os_only_where_known() {
        for (os, expected) in [
            (
                Os::MacOs,
                vec![
                    ("ctrl-space", "input_source"),
                    ("cmd-shift-3", "screenshot"),
                    // Scrolling (⌃↑ / ⌃↓, same convention as VSCode) clashes with Mission Control
                    // defaults. It does reach us if disabled in OS settings. Surface it in the ⚠
                    // listing (O27).
                    ("ctrl-down", "mission_control"),
                    ("ctrl-up", "mission_control"),
                ],
            ),
            (Os::Windows, vec![]),
            // Multiple cursors (same as VSCode on Windows) and thread sending. GNOME uses these
            // for workspace switching.
            (
                Os::Linux,
                vec![
                    ("ctrl-alt-down", "workspaces"),
                    ("ctrl-alt-left", "workspaces"),
                    ("ctrl-alt-right", "workspaces"),
                    ("ctrl-alt-up", "workspaces"),
                ],
            ),
        ] {
            let sections = crate::parse(&crate::default_keymap_json(os.keymap_platform()))
                .expect("default keymap");
            let mut found: Vec<(String, &str)> = sections
                .iter()
                .flat_map(|section| section.bindings.keys())
                .filter_map(|keys| os_shortcut(os, keys).map(|name| (keys.clone(), name)))
                .collect();
            found.sort();
            found.dedup();
            let mut expected: Vec<(String, &str)> = expected
                .into_iter()
                .map(|(keys, name)| (keys.to_string(), name))
                .collect();
            expected.sort();
            assert_eq!(found, expected, "{os:?}");
        }
    }
}
